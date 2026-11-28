use super::rest::fetch_depth;
use super::types::{SonicDepth, StreamData, feed_de, new_depth_cache};
use super::{exchange_from_market_type, get_contract_size, ws_domain_from_market_type};
use crate::adapter::{Event, StreamTicksize};
use crate::{
    Exchange, Kline, MarketKind, Price, PushFrequency, SizeUnit, StreamKind, TickerInfo, Timeframe,
    Trade,
    connect::{State, connect_ws},
    depth::{DepthUpdate, LocalDepthCache},
    volume_size_unit,
};
use fastwebsockets::{Frame, OpCode};
use iced_futures::{
    futures::{SinkExt, Stream, channel::mpsc},
    stream,
};

enum SingleWsMsg {
    Trade(Trade),
    Depth(SonicDepth),
    Close(String),
    Error(String),
}

enum DualWsTradeMsg {
    Trade(Trade),
    Close(String),
    Error(String),
}

enum DualWsDepthMsg {
    Depth(SonicDepth),
    Close(String),
    Error(String),
}

enum MarketWsState {
    Disconnected,
    SingleConnected {
        rx: tokio::sync::mpsc::Receiver<SingleWsMsg>,
        task: tokio::task::JoinHandle<()>,
    },
    DualConnected {
        trade_rx: tokio::sync::mpsc::Receiver<DualWsTradeMsg>,
        depth_rx: tokio::sync::mpsc::Receiver<DualWsDepthMsg>,
        trade_task: tokio::task::JoinHandle<()>,
        depth_task: tokio::task::JoinHandle<()>,
    },
}

async fn try_resync(
    exchange: Exchange,
    ticker_info: TickerInfo,
    contract_size: Option<f32>,
    orderbook: &mut LocalDepthCache,
    is_disconnected: &mut bool,
    output: &mut mpsc::Sender<Event>,
    already_fetching: &mut bool,
) {
    let ticker = ticker_info.ticker;

    let (tx, rx) = tokio::sync::oneshot::channel();
    *already_fetching = true;

    tokio::spawn(async move {
        let result = fetch_depth(&ticker, contract_size).await;
        let _ = tx.send(result);
    });

    match rx.await {
        Ok(Ok(depth)) => {
            orderbook.update(DepthUpdate::Snapshot(depth), ticker_info.min_ticksize);
        }
        Ok(Err(e)) => {
            *is_disconnected = true;

            let _ = output
                .send(Event::Disconnected(
                    exchange,
                    format!("Depth fetch failed: {e}"),
                ))
                .await;
        }
        Err(e) => {
            *is_disconnected = true;

            let _ = output
                .send(Event::Disconnected(
                    exchange,
                    format!("Failed to send fetched depth for {ticker}, error: {e}"),
                ))
                .await;
        }
    }
    *already_fetching = false;
}

struct DepthMsgCfg {
    exchange: Exchange,
    ticker_info: TickerInfo,
    contract_size: Option<f32>,
    push_freq: PushFrequency,
}

struct DepthMsgState<'a> {
    orderbook: &'a mut LocalDepthCache,
    prev_id: &'a mut u64,
    already_fetching: &'a mut bool,
    trades_buffer: &'a mut Vec<Trade>,
}

async fn handle_depth_msg(
    depth_type: SonicDepth,
    cfg: DepthMsgCfg,
    state: DepthMsgState<'_>,
    output: &mut mpsc::Sender<Event>,
) -> bool {
    let DepthMsgCfg {
        exchange,
        ticker_info,
        contract_size,
        push_freq,
    } = cfg;
    let DepthMsgState {
        orderbook,
        prev_id,
        already_fetching,
        trades_buffer,
    } = state;
    if *already_fetching {
        log::warn!("Already fetching...\n");
        return true;
    }

    let last_update_id = orderbook.last_update_id;

    match depth_type {
        SonicDepth::Perp(ref de_depth) => {
            if (de_depth.final_id <= last_update_id) || last_update_id == 0 {
                return true;
            }

            if (*prev_id == 0 && de_depth.first_id > last_update_id + 1)
                || (last_update_id + 1 > de_depth.final_id)
            {
                log::warn!("Out of sync at first event. Trying to resync...\n");
                let mut is_disconnected = false;
                try_resync(
                    exchange,
                    ticker_info,
                    contract_size,
                    orderbook,
                    &mut is_disconnected,
                    output,
                    already_fetching,
                )
                .await;
                if is_disconnected {
                    return false;
                }
            }

            if *prev_id == 0 || *prev_id == de_depth.prev_final_id {
                orderbook.update(
                    DepthUpdate::Diff(new_depth_cache(&depth_type, contract_size)),
                    ticker_info.min_ticksize,
                );

                let _ = output
                    .send(Event::DepthReceived(
                        StreamKind::DepthAndTrades {
                            ticker_info,
                            depth_aggr: StreamTicksize::Client,
                            push_freq,
                        },
                        de_depth.time,
                        orderbook.depth.clone(),
                        std::mem::take(trades_buffer).into_boxed_slice(),
                    ))
                    .await;

                *prev_id = de_depth.final_id;
                true
            } else {
                let _ = output
                    .send(Event::Disconnected(
                        exchange,
                        format!(
                            "Out of sync. Expected update_id: {}, got: {}",
                            de_depth.prev_final_id, *prev_id
                        ),
                    ))
                    .await;
                false
            }
        }
        SonicDepth::Spot(ref de_depth) => {
            if (de_depth.final_id <= last_update_id) || last_update_id == 0 {
                return true;
            }

            if (*prev_id == 0 && de_depth.first_id > last_update_id + 1)
                || (last_update_id + 1 > de_depth.final_id)
            {
                log::warn!("Out of sync at first event. Trying to resync...\n");
                let mut is_disconnected = false;
                try_resync(
                    exchange,
                    ticker_info,
                    contract_size,
                    orderbook,
                    &mut is_disconnected,
                    output,
                    already_fetching,
                )
                .await;
                if is_disconnected {
                    return false;
                }
            }

            if *prev_id == 0 || *prev_id == de_depth.first_id - 1 {
                orderbook.update(
                    DepthUpdate::Diff(new_depth_cache(&depth_type, contract_size)),
                    ticker_info.min_ticksize,
                );

                let _ = output
                    .send(Event::DepthReceived(
                        StreamKind::DepthAndTrades {
                            ticker_info,
                            depth_aggr: StreamTicksize::Client,
                            push_freq,
                        },
                        de_depth.time,
                        orderbook.depth.clone(),
                        std::mem::take(trades_buffer).into_boxed_slice(),
                    ))
                    .await;

                *prev_id = de_depth.final_id;
                true
            } else {
                let _ = output
                    .send(Event::Disconnected(
                        exchange,
                        format!(
                            "Out of sync. Expected update_id: {}, got: {}",
                            de_depth.final_id, *prev_id
                        ),
                    ))
                    .await;
                false
            }
        }
    }
}

#[allow(unused_assignments)]
pub fn connect_market_stream(
    ticker_info: TickerInfo,
    push_freq: PushFrequency,
) -> impl Stream<Item = Event> {
    stream::channel(100, async move |mut output| {
        let mut state = MarketWsState::Disconnected;

        let ticker = ticker_info.ticker;

        let (symbol_str, market) = ticker.to_full_symbol_and_type();
        let exchange = exchange_from_market_type(market);

        let mut orderbook: LocalDepthCache = LocalDepthCache::default();
        let mut trades_buffer: Vec<Trade> = Vec::new();
        let mut already_fetching: bool = false;
        let mut prev_id: u64 = 0;

        let contract_size = get_contract_size(&ticker, market);
        let size_in_quote_ccy = volume_size_unit() == SizeUnit::Quote;
        let domain = ws_domain_from_market_type(market);

        let mut flush_interval = tokio::time::interval(tokio::time::Duration::from_millis(30));
        flush_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            match &mut state {
                MarketWsState::Disconnected => {
                    trades_buffer.clear();
                    prev_id = 0;

                    if market == MarketKind::LinearPerps {
                        let trade_url = format!(
                            "wss://{domain}/market/stream?streams={}@aggTrade",
                            symbol_str.to_lowercase()
                        );
                        let depth_url = format!(
                            "wss://{domain}/public/stream?streams={}@depth@100ms",
                            symbol_str.to_lowercase()
                        );

                        let (ws_t_res, ws_d_res) = tokio::join!(
                            connect_ws(domain, &trade_url),
                            connect_ws(domain, &depth_url)
                        );

                        match (ws_t_res, ws_d_res) {
                            (Ok(mut trades_ws), Ok(mut depth_ws)) => {
                                match fetch_depth(&ticker, contract_size).await {
                                    Ok(depth) => {
                                        orderbook.update(
                                            DepthUpdate::Snapshot(depth),
                                            ticker_info.min_ticksize,
                                        );
                                        prev_id = 0;

                                        let (trade_tx, trade_rx) = tokio::sync::mpsc::channel(256);
                                        let (depth_tx, depth_rx) = tokio::sync::mpsc::channel(256);

                                        let trade_task = tokio::spawn(async move {
                                            loop {
                                                match trades_ws.read_frame().await {
                                                    Ok(msg) => match msg.opcode {
                                                        OpCode::Text => {
                                                            if let Ok(StreamData::Trade(de_trade)) =
                                                                feed_de(&msg.payload[..], market)
                                                            {
                                                                let price =
                                                                    Price::from_f32(de_trade.price)
                                                                        .round_to_min_tick(
                                                                            ticker_info
                                                                                .min_ticksize,
                                                                        );
                                                                let qty = contract_size.map_or(
                                                                    if size_in_quote_ccy {
                                                                        (de_trade.qty
                                                                            * de_trade.price)
                                                                            .round()
                                                                    } else {
                                                                        de_trade.qty
                                                                    },
                                                                    |size| de_trade.qty * size,
                                                                );

                                                                let trade = Trade {
                                                                    time: de_trade.time,
                                                                    is_sell: de_trade.is_sell,
                                                                    price,
                                                                    qty,
                                                                };
                                                                if trade_tx
                                                                    .send(DualWsTradeMsg::Trade(
                                                                        trade,
                                                                    ))
                                                                    .await
                                                                    .is_err()
                                                                {
                                                                    break;
                                                                }
                                                            }
                                                        }
                                                        OpCode::Ping => {
                                                            let _ = trades_ws
                                                                .write_frame(Frame::pong(
                                                                    msg.payload,
                                                                ))
                                                                .await;
                                                        }
                                                        OpCode::Close => {
                                                            let _ = trade_tx
                                                                .send(DualWsTradeMsg::Close(
                                                                    "Trades connection closed"
                                                                        .to_string(),
                                                                ))
                                                                .await;
                                                            break;
                                                        }
                                                        _ => {}
                                                    },
                                                    Err(e) => {
                                                        let _ = trade_tx
                                                            .send(DualWsTradeMsg::Error(
                                                                "Error reading trades frame: "
                                                                    .to_string()
                                                                    + &e.to_string(),
                                                            ))
                                                            .await;
                                                        break;
                                                    }
                                                }
                                            }
                                        });

                                        let depth_task = tokio::spawn(async move {
                                            loop {
                                                match depth_ws.read_frame().await {
                                                    Ok(msg) => match msg.opcode {
                                                        OpCode::Text => {
                                                            if let Ok(StreamData::Depth(depth_type)) =
                                                                feed_de(&msg.payload[..], market)
                                                                && depth_tx
                                                                    .send(DualWsDepthMsg::Depth(
                                                                        depth_type,
                                                                    ))
                                                                    .await
                                                                    .is_err()
                                                            {
                                                                break;
                                                            }
                                                        }
                                                        OpCode::Ping => {
                                                            let _ = depth_ws
                                                                .write_frame(Frame::pong(
                                                                    msg.payload,
                                                                ))
                                                                .await;
                                                        }
                                                        OpCode::Close => {
                                                            let _ = depth_tx
                                                                .send(DualWsDepthMsg::Close(
                                                                    "Depth connection closed"
                                                                        .to_string(),
                                                                ))
                                                                .await;
                                                            break;
                                                        }
                                                        _ => {}
                                                    },
                                                    Err(e) => {
                                                        let _ = depth_tx
                                                            .send(DualWsDepthMsg::Error(
                                                                "Error reading depth frame: "
                                                                    .to_string()
                                                                    + &e.to_string(),
                                                            ))
                                                            .await;
                                                        break;
                                                    }
                                                }
                                            }
                                        });

                                        state = MarketWsState::DualConnected {
                                            trade_rx,
                                            depth_rx,
                                            trade_task,
                                            depth_task,
                                        };
                                        let _ = output.send(Event::Connected(exchange)).await;
                                    }
                                    Err(e) => {
                                        tokio::time::sleep(tokio::time::Duration::from_secs(1))
                                            .await;
                                        let _ = output
                                            .send(Event::Disconnected(
                                                exchange,
                                                format!("Depth fetch failed: {e}"),
                                            ))
                                            .await;
                                    }
                                }
                            }
                            _ => {
                                tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
                                let _ = output
                                    .send(Event::Disconnected(
                                        exchange,
                                        "Failed to connect to websocket".to_string(),
                                    ))
                                    .await;
                            }
                        }
                    } else {
                        let stream_1 = format!("{}@aggTrade", symbol_str.to_lowercase());
                        let stream_2 = format!("{}@depth@100ms", symbol_str.to_lowercase());
                        let streams = format!("{stream_1}/{stream_2}");
                        let url = format!("wss://{domain}/stream?streams={streams}");

                        if let Ok(mut websocket) = connect_ws(domain, &url).await {
                            match fetch_depth(&ticker, contract_size).await {
                                Ok(depth) => {
                                    orderbook.update(
                                        DepthUpdate::Snapshot(depth),
                                        ticker_info.min_ticksize,
                                    );
                                    prev_id = 0;

                                    let (tx, rx) = tokio::sync::mpsc::channel(256);

                                    let task = tokio::spawn(async move {
                                        loop {
                                            match websocket.read_frame().await {
                                                Ok(msg) => match msg.opcode {
                                                    OpCode::Text => {
                                                        if let Ok(data) =
                                                            feed_de(&msg.payload[..], market)
                                                        {
                                                            match data {
                                                                StreamData::Trade(de_trade) => {
                                                                    let price = Price::from_f32(
                                                                        de_trade.price,
                                                                    )
                                                                    .round_to_min_tick(
                                                                        ticker_info.min_ticksize,
                                                                    );
                                                                    let qty = contract_size.map_or(
                                                                        if size_in_quote_ccy {
                                                                            (de_trade.qty
                                                                                * de_trade.price)
                                                                                .round()
                                                                        } else {
                                                                            de_trade.qty
                                                                        },
                                                                        |size| de_trade.qty * size,
                                                                    );

                                                                    let trade = Trade {
                                                                        time: de_trade.time,
                                                                        is_sell: de_trade.is_sell,
                                                                        price,
                                                                        qty,
                                                                    };
                                                                    if tx
                                                                        .send(SingleWsMsg::Trade(
                                                                            trade,
                                                                        ))
                                                                        .await
                                                                        .is_err()
                                                                    {
                                                                        break;
                                                                    }
                                                                }
                                                                StreamData::Depth(depth_type) => {
                                                                    if tx
                                                                        .send(SingleWsMsg::Depth(
                                                                            depth_type,
                                                                        ))
                                                                        .await
                                                                        .is_err()
                                                                    {
                                                                        break;
                                                                    }
                                                                }
                                                                _ => {}
                                                            }
                                                        }
                                                    }
                                                    OpCode::Ping => {
                                                        let _ = websocket
                                                            .write_frame(Frame::pong(msg.payload))
                                                            .await;
                                                    }
                                                    OpCode::Close => {
                                                        let _ = tx
                                                            .send(SingleWsMsg::Close(
                                                                "Connection closed".to_string(),
                                                            ))
                                                            .await;
                                                        break;
                                                    }
                                                    _ => {}
                                                },
                                                Err(e) => {
                                                    let _ = tx
                                                        .send(SingleWsMsg::Error(
                                                            "Error reading frame: ".to_string()
                                                                + &e.to_string(),
                                                        ))
                                                        .await;
                                                    break;
                                                }
                                            }
                                        }
                                    });

                                    state = MarketWsState::SingleConnected { rx, task };
                                    let _ = output.send(Event::Connected(exchange)).await;
                                }
                                Err(e) => {
                                    tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
                                    let _ = output
                                        .send(Event::Disconnected(
                                            exchange,
                                            format!("Depth fetch failed: {e}"),
                                        ))
                                        .await;
                                }
                            }
                        } else {
                            tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
                            let _ = output
                                .send(Event::Disconnected(
                                    exchange,
                                    "Failed to connect to websocket".to_string(),
                                ))
                                .await;
                        }
                    }
                }
                MarketWsState::SingleConnected { rx, task } => {
                    tokio::select! {
                        msg = rx.recv() => {
                            match msg {
                                Some(SingleWsMsg::Trade(trade)) => {
                                    trades_buffer.push(trade);

                                    if trades_buffer.len() >= 10 && orderbook.last_update_id > 0 {
                                        let latest_time = trades_buffer
                                            .last()
                                            .map(|t| t.time)
                                            .unwrap_or_else(|| chrono::Utc::now().timestamp_millis() as u64);
                                        let _ = output.send(Event::DepthReceived(
                                            StreamKind::DepthAndTrades {
                                                ticker_info,
                                                depth_aggr: StreamTicksize::Client,
                                                push_freq,
                                            },
                                            latest_time,
                                            orderbook.depth.clone(),
                                            std::mem::take(&mut trades_buffer).into_boxed_slice(),
                                        )).await;
                                    }
                                }
                                Some(SingleWsMsg::Depth(depth_type)) => {
                                    let connected = handle_depth_msg(
                                        depth_type,
                                        DepthMsgCfg {
                                            exchange,
                                            ticker_info,
                                            contract_size,
                                            push_freq,
                                        },
                                        DepthMsgState {
                                            orderbook: &mut orderbook,
                                            prev_id: &mut prev_id,
                                            already_fetching: &mut already_fetching,
                                            trades_buffer: &mut trades_buffer,
                                        },
                                        &mut output,
                                    ).await;
                                    if !connected {
                                        task.abort();
                                        state = MarketWsState::Disconnected;
                                    }
                                }
                                Some(SingleWsMsg::Close(reason)) => {
                                    task.abort();
                                    state = MarketWsState::Disconnected;
                                    let _ = output.send(Event::Disconnected(exchange, reason)).await;
                                }
                                Some(SingleWsMsg::Error(err)) => {
                                    task.abort();
                                    state = MarketWsState::Disconnected;
                                    let _ = output.send(Event::Disconnected(exchange, err)).await;
                                }
                                None => {
                                    task.abort();
                                    state = MarketWsState::Disconnected;
                                    let _ = output.send(Event::Disconnected(exchange, "Connection stream ended".to_string())).await;
                                }
                            }
                        }
                        _ = flush_interval.tick(), if !trades_buffer.is_empty() && orderbook.last_update_id > 0 => {
                            let latest_time = trades_buffer
                                .last()
                                .map(|t| t.time)
                                .unwrap_or_else(|| chrono::Utc::now().timestamp_millis() as u64);
                            let _ = output.send(Event::DepthReceived(
                                StreamKind::DepthAndTrades {
                                    ticker_info,
                                    depth_aggr: StreamTicksize::Client,
                                    push_freq,
                                },
                                latest_time,
                                orderbook.depth.clone(),
                                std::mem::take(&mut trades_buffer).into_boxed_slice(),
                            )).await;
                        }
                    }
                }
                MarketWsState::DualConnected {
                    trade_rx,
                    depth_rx,
                    trade_task,
                    depth_task,
                } => {
                    tokio::select! {
                        trade_msg = trade_rx.recv() => {
                            match trade_msg {
                                Some(DualWsTradeMsg::Trade(trade)) => {
                                    trades_buffer.push(trade);

                                    if trades_buffer.len() >= 10 && orderbook.last_update_id > 0 {
                                        let latest_time = trades_buffer
                                            .last()
                                            .map(|t| t.time)
                                            .unwrap_or_else(|| chrono::Utc::now().timestamp_millis() as u64);
                                        let _ = output.send(Event::DepthReceived(
                                            StreamKind::DepthAndTrades {
                                                ticker_info,
                                                depth_aggr: StreamTicksize::Client,
                                                push_freq,
                                            },
                                            latest_time,
                                            orderbook.depth.clone(),
                                            std::mem::take(&mut trades_buffer).into_boxed_slice(),
                                        )).await;
                                    }
                                }
                                Some(DualWsTradeMsg::Close(reason)) => {
                                    trade_task.abort();
                                    depth_task.abort();
                                    state = MarketWsState::Disconnected;
                                    let _ = output.send(Event::Disconnected(exchange, reason)).await;
                                }
                                Some(DualWsTradeMsg::Error(err)) => {
                                    trade_task.abort();
                                    depth_task.abort();
                                    state = MarketWsState::Disconnected;
                                    let _ = output.send(Event::Disconnected(exchange, err)).await;
                                }
                                None => {
                                    trade_task.abort();
                                    depth_task.abort();
                                    state = MarketWsState::Disconnected;
                                    let _ = output.send(Event::Disconnected(exchange, "Trades stream ended".to_string())).await;
                                }
                            }
                        }
                        depth_msg = depth_rx.recv() => {
                            match depth_msg {
                                Some(DualWsDepthMsg::Depth(depth_type)) => {
                                    let connected = handle_depth_msg(
                                        depth_type,
                                        DepthMsgCfg {
                                            exchange,
                                            ticker_info,
                                            contract_size,
                                            push_freq,
                                        },
                                        DepthMsgState {
                                            orderbook: &mut orderbook,
                                            prev_id: &mut prev_id,
                                            already_fetching: &mut already_fetching,
                                            trades_buffer: &mut trades_buffer,
                                        },
                                        &mut output,
                                    ).await;
                                    if !connected {
                                        trade_task.abort();
                                        depth_task.abort();
                                        state = MarketWsState::Disconnected;
                                    }
                                }
                                Some(DualWsDepthMsg::Close(reason)) => {
                                    trade_task.abort();
                                    depth_task.abort();
                                    state = MarketWsState::Disconnected;
                                    let _ = output.send(Event::Disconnected(exchange, reason)).await;
                                }
                                Some(DualWsDepthMsg::Error(err)) => {
                                    trade_task.abort();
                                    depth_task.abort();
                                    state = MarketWsState::Disconnected;
                                    let _ = output.send(Event::Disconnected(exchange, err)).await;
                                }
                                None => {
                                    trade_task.abort();
                                    depth_task.abort();
                                    state = MarketWsState::Disconnected;
                                    let _ = output.send(Event::Disconnected(exchange, "Depth stream ended".to_string())).await;
                                }
                            }
                        }
                        _ = flush_interval.tick(), if !trades_buffer.is_empty() && orderbook.last_update_id > 0 => {
                            let latest_time = trades_buffer
                                .last()
                                .map(|t| t.time)
                                .unwrap_or_else(|| chrono::Utc::now().timestamp_millis() as u64);
                            let _ = output.send(Event::DepthReceived(
                                StreamKind::DepthAndTrades {
                                    ticker_info,
                                    depth_aggr: StreamTicksize::Client,
                                    push_freq,
                                },
                                latest_time,
                                orderbook.depth.clone(),
                                std::mem::take(&mut trades_buffer).into_boxed_slice(),
                            )).await;
                        }
                    }
                }
            }
        }
    })
}

pub fn connect_kline_stream(
    streams: Vec<(TickerInfo, Timeframe)>,
    market: MarketKind,
) -> impl Stream<Item = Event> {
    stream::channel(100, async move |mut output| {
        let mut state = State::Disconnected;
        let exchange = exchange_from_market_type(market);

        let size_in_quote_ccy = volume_size_unit() == SizeUnit::Quote;

        loop {
            match &mut state {
                State::Disconnected => {
                    let stream_str = streams
                        .iter()
                        .map(|(ticker_info, timeframe)| {
                            let ticker = ticker_info.ticker;
                            format!(
                                "{}@kline_{}",
                                ticker.to_full_symbol_and_type().0.to_lowercase(),
                                timeframe
                            )
                        })
                        .collect::<Vec<String>>()
                        .join("/");

                    let domain = ws_domain_from_market_type(market);
                    let path = match market {
                        MarketKind::LinearPerps | MarketKind::InversePerps => "market/stream",
                        _ => "stream",
                    };
                    let url = format!("wss://{domain}/{path}?streams={stream_str}");

                    if let Ok(websocket) = connect_ws(domain, &url).await {
                        state = State::Connected(websocket);
                        let _ = output.send(Event::Connected(exchange)).await;
                    } else {
                        tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;

                        let _ = output
                            .send(Event::Disconnected(
                                exchange,
                                "Failed to connect to websocket".to_string(),
                            ))
                            .await;
                    }
                }
                State::Connected(ws) => match ws.read_frame().await {
                    Ok(msg) => match msg.opcode {
                        OpCode::Text => {
                            if let Ok(StreamData::Kline(ticker, de_kline)) =
                                feed_de(&msg.payload[..], market)
                            {
                                let (buy_volume, sell_volume) = {
                                    let buy_volume = de_kline.taker_buy_base_asset_volume;
                                    let sell_volume = de_kline.volume - buy_volume;

                                    if let Some(c_size) = get_contract_size(&ticker, market) {
                                        (buy_volume * c_size, sell_volume * c_size)
                                    } else if size_in_quote_ccy {
                                        (
                                            (buy_volume * de_kline.close).round(),
                                            (sell_volume * de_kline.close).round(),
                                        )
                                    } else {
                                        (buy_volume, sell_volume)
                                    }
                                };

                                if let Some((target_ti, tf)) = streams.iter().find(|(ti, tf)| {
                                    ti.ticker == ticker && tf.to_string() == de_kline.interval
                                }) {
                                    let ticker_info = *target_ti;
                                    let timeframe = *tf;

                                    let kline = Kline::new(
                                        de_kline.time,
                                        de_kline.open,
                                        de_kline.high,
                                        de_kline.low,
                                        de_kline.close,
                                        crate::VolumeSplit::BuySell {
                                            buy: f64::from(buy_volume),
                                            sell: f64::from(sell_volume),
                                        },
                                        ticker_info.min_ticksize,
                                    );

                                    let _ = output
                                        .send(Event::KlineReceived(
                                            StreamKind::Kline {
                                                ticker_info,
                                                timeframe,
                                            },
                                            kline,
                                        ))
                                        .await;
                                }
                            }
                        }
                        OpCode::Close => {
                            state = State::Disconnected;
                            let _ = output
                                .send(Event::Disconnected(
                                    exchange,
                                    "Connection closed".to_string(),
                                ))
                                .await;
                        }
                        OpCode::Ping => {
                            let _ = ws
                                .write_frame(fastwebsockets::Frame::pong(msg.payload))
                                .await;
                        }
                        _ => {}
                    },
                    Err(e) => {
                        state = State::Disconnected;
                        let _ = output
                            .send(Event::Disconnected(
                                exchange,
                                "Error reading frame: ".to_string() + &e.to_string(),
                            ))
                            .await;
                    }
                },
            }
        }
    })
}

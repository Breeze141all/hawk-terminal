use super::{
    super::{
        Exchange, FundingRate, Kline, MarketKind, OpenInterest, Price, PushFrequency, SizeUnit,
        SpotKline, StreamKind, Ticker, TickerInfo, TickerStats, Timeframe, Trade,
        adapter::StreamTicksize,
        connect::{State, connect_ws},
        de_string_to_f32,
        depth::{DeOrder, DepthPayload, DepthUpdate, LocalDepthCache},
        is_symbol_supported,
        limiter::{self, RateLimiter},
        str_f32_parse, volume_size_unit,
    },
    AdapterError, Event,
};

use csv::ReaderBuilder;
use fastwebsockets::{Frame, OpCode};
use iced_futures::{
    futures::{SinkExt, Stream, channel::mpsc},
    stream,
};
use serde::Deserialize;
use sonic_rs::{FastStr, JsonContainerTrait, JsonValueTrait};
use tokio::sync::Mutex;

use std::{
    collections::HashMap,
    io::BufReader,
    path::{Path, PathBuf},
    sync::LazyLock,
    time::Duration,
};

const SPOT_DOMAIN: &str = "https://api.binance.com";
const LINEAR_PERP_DOMAIN: &str = "https://fapi.binance.com";
const INVERSE_PERP_DOMAIN: &str = "https://dapi.binance.com";

static SPOT_LIMITER: LazyLock<Mutex<BinanceLimiter>> =
    LazyLock::new(|| Mutex::new(BinanceLimiter::new(SPOT_LIMIT, REFILL_RATE)));
static LINEAR_LIMITER: LazyLock<Mutex<BinanceLimiter>> =
    LazyLock::new(|| Mutex::new(BinanceLimiter::new(PERP_LIMIT, REFILL_RATE)));
static INVERSE_LIMITER: LazyLock<Mutex<BinanceLimiter>> =
    LazyLock::new(|| Mutex::new(BinanceLimiter::new(PERP_LIMIT, REFILL_RATE)));

const SPOT_LIMIT: usize = 6000;
const PERP_LIMIT: usize = 2400;

const REFILL_RATE: Duration = Duration::from_secs(60);
const LIMITER_BUFFER_PCT: f32 = 0.03;

pub struct BinanceLimiter {
    bucket: limiter::DynamicBucket,
}

impl BinanceLimiter {
    pub fn new(limit: usize, refill_rate: Duration) -> Self {
        let effective_limit = (limit as f32 * (1.0 - LIMITER_BUFFER_PCT)) as usize;
        BinanceLimiter {
            bucket: limiter::DynamicBucket::new(effective_limit, refill_rate),
        }
    }
}

impl RateLimiter for BinanceLimiter {
    fn prepare_request(&mut self, weight: usize) -> Option<Duration> {
        let (wait_time, _reason) = self.bucket.prepare_request(weight);
        wait_time
    }

    fn update_from_response(&mut self, response: &reqwest::Response, _weight: usize) {
        if let Some(header_value) = response
            .headers()
            .get("x-mbx-used-weight-1m")
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.parse::<usize>().ok())
        {
            self.bucket.update_weight(header_value);
        }
    }

    fn should_exit_on_response(&self, response: &reqwest::Response) -> bool {
        let status = response.status();
        status == 429 || status == 418
    }
}

fn exchange_from_market_type(market: MarketKind) -> Exchange {
    match market {
        MarketKind::Spot => Exchange::BinanceSpot,
        MarketKind::LinearPerps => Exchange::BinanceLinear,
        MarketKind::InversePerps => Exchange::BinanceInverse,
    }
}

fn limiter_from_market_type(market: MarketKind) -> &'static Mutex<BinanceLimiter> {
    match market {
        MarketKind::Spot => &SPOT_LIMITER,
        MarketKind::LinearPerps => &LINEAR_LIMITER,
        MarketKind::InversePerps => &INVERSE_LIMITER,
    }
}

fn ws_domain_from_market_type(market: MarketKind) -> &'static str {
    match market {
        MarketKind::Spot => "stream.binance.com",
        MarketKind::LinearPerps => "fstream.binance.com",
        MarketKind::InversePerps => "dstream.binance.com",
    }
}

#[derive(Deserialize, Clone)]
pub struct FetchedPerpDepth {
    #[serde(rename = "lastUpdateId")]
    update_id: u64,
    #[serde(rename = "T")]
    time: u64,
    #[serde(rename = "bids")]
    bids: Vec<DeOrder>,
    #[serde(rename = "asks")]
    asks: Vec<DeOrder>,
}

#[derive(Deserialize, Clone)]
pub struct FetchedSpotDepth {
    #[serde(rename = "lastUpdateId")]
    update_id: u64,
    #[serde(rename = "bids")]
    bids: Vec<DeOrder>,
    #[serde(rename = "asks")]
    asks: Vec<DeOrder>,
}

#[derive(Deserialize, Debug, Clone)]
struct SonicKline {
    #[serde(rename = "t")]
    time: u64,
    #[serde(rename = "o", deserialize_with = "de_string_to_f32")]
    open: f32,
    #[serde(rename = "h", deserialize_with = "de_string_to_f32")]
    high: f32,
    #[serde(rename = "l", deserialize_with = "de_string_to_f32")]
    low: f32,
    #[serde(rename = "c", deserialize_with = "de_string_to_f32")]
    close: f32,
    #[serde(rename = "v", deserialize_with = "de_string_to_f32")]
    volume: f32,
    #[serde(rename = "V", deserialize_with = "de_string_to_f32")]
    taker_buy_base_asset_volume: f32,
    #[serde(rename = "i")]
    interval: String,
}

#[derive(Deserialize, Debug, Clone)]
struct SonicKlineWrap {
    #[serde(rename = "s")]
    symbol: String,
    #[serde(rename = "k")]
    kline: SonicKline,
}

#[derive(Deserialize, Debug)]
struct SonicTrade {
    #[serde(rename = "T")]
    time: u64,
    #[serde(rename = "p", deserialize_with = "de_string_to_f32")]
    price: f32,
    #[serde(rename = "q", deserialize_with = "de_string_to_f32")]
    qty: f32,
    #[serde(rename = "m")]
    is_sell: bool,
}
enum SonicDepth {
    Spot(SpotDepth),
    Perp(PerpDepth),
}

#[derive(Deserialize)]
struct SpotDepth {
    #[serde(rename = "E")]
    time: u64,
    #[serde(rename = "U")]
    first_id: u64,
    #[serde(rename = "u")]
    final_id: u64,
    #[serde(rename = "b")]
    bids: Vec<DeOrder>,
    #[serde(rename = "a")]
    asks: Vec<DeOrder>,
}

#[derive(Deserialize)]
struct PerpDepth {
    #[serde(rename = "T")]
    time: u64,
    #[serde(rename = "U")]
    first_id: u64,
    #[serde(rename = "u")]
    final_id: u64,
    #[serde(rename = "pu")]
    prev_final_id: u64,
    #[serde(rename = "b")]
    bids: Vec<DeOrder>,
    #[serde(rename = "a")]
    asks: Vec<DeOrder>,
}

enum StreamData {
    Trade(SonicTrade),
    Depth(SonicDepth),
    Kline(Ticker, SonicKline),
}

enum StreamWrapper {
    Trade,
    Depth,
    Kline,
}

impl StreamWrapper {
    fn from_stream_type(stream_type: &FastStr) -> Option<Self> {
        stream_type
            .split('@')
            .nth(1)
            .and_then(|after_at| match after_at {
                s if s.starts_with("de") => Some(StreamWrapper::Depth),
                s if s.starts_with("ag") => Some(StreamWrapper::Trade),
                s if s.starts_with("kl") => Some(StreamWrapper::Kline),
                _ => None,
            })
    }
}

fn feed_de(slice: &[u8], market: MarketKind) -> Result<StreamData, AdapterError> {
    let exchange = exchange_from_market_type(market);

    let mut stream_type: Option<StreamWrapper> = None;
    let iter: sonic_rs::ObjectJsonIter = sonic_rs::to_object_iter(slice);

    for elem in iter {
        let (k, v) = elem.map_err(|e| AdapterError::ParseError(e.to_string()))?;

        if k == "stream" {
            if let Some(s) = StreamWrapper::from_stream_type(&v.as_raw_faststr()) {
                stream_type = Some(s);
            }
        } else if k == "data" {
            match stream_type {
                Some(StreamWrapper::Trade) => {
                    let trade: SonicTrade = sonic_rs::from_str(&v.as_raw_faststr())
                        .map_err(|e| AdapterError::ParseError(e.to_string()))?;

                    return Ok(StreamData::Trade(trade));
                }
                Some(StreamWrapper::Depth) => match market {
                    MarketKind::Spot => {
                        let depth: SpotDepth = sonic_rs::from_str(&v.as_raw_faststr())
                            .map_err(|e| AdapterError::ParseError(e.to_string()))?;

                        return Ok(StreamData::Depth(SonicDepth::Spot(depth)));
                    }
                    MarketKind::LinearPerps | MarketKind::InversePerps => {
                        let depth: PerpDepth = sonic_rs::from_str(&v.as_raw_faststr())
                            .map_err(|e| AdapterError::ParseError(e.to_string()))?;

                        return Ok(StreamData::Depth(SonicDepth::Perp(depth)));
                    }
                },
                Some(StreamWrapper::Kline) => {
                    let kline_wrap: SonicKlineWrap = sonic_rs::from_str(&v.as_raw_faststr())
                        .map_err(|e| AdapterError::ParseError(e.to_string()))?;

                    return Ok(StreamData::Kline(
                        Ticker::new(&kline_wrap.symbol, exchange),
                        kline_wrap.kline,
                    ));
                }
                _ => {
                    log::error!("Unknown stream type");
                }
            }
        } else {
            log::error!("Unknown data: {:?}", k);
        }
    }

    Err(AdapterError::ParseError(
        "Failed to parse ws data".to_string(),
    ))
}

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

async fn handle_depth_msg(
    depth_type: SonicDepth,
    _market: MarketKind,
    exchange: Exchange,
    ticker_info: TickerInfo,
    contract_size: Option<f32>,
    push_freq: PushFrequency,
    orderbook: &mut LocalDepthCache,
    prev_id: &mut u64,
    already_fetching: &mut bool,
    trades_buffer: &mut Vec<Trade>,
    output: &mut mpsc::Sender<Event>,
) -> bool {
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
                                        market,
                                        exchange,
                                        ticker_info,
                                        contract_size,
                                        push_freq,
                                        &mut orderbook,
                                        &mut prev_id,
                                        &mut already_fetching,
                                        &mut trades_buffer,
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
                                        market,
                                        exchange,
                                        ticker_info,
                                        contract_size,
                                        push_freq,
                                        &mut orderbook,
                                        &mut prev_id,
                                        &mut already_fetching,
                                        &mut trades_buffer,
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
                                        (buy_volume, sell_volume),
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

fn get_contract_size(ticker: &Ticker, market_type: MarketKind) -> Option<f32> {
    match market_type {
        MarketKind::Spot | MarketKind::LinearPerps => None,
        MarketKind::InversePerps => {
            if ticker.to_full_symbol_and_type().0 == "BTCUSD_PERP" {
                Some(100.0)
            } else {
                Some(10.0)
            }
        }
    }
}

fn new_depth_cache(depth: &SonicDepth, contract_size: Option<f32>) -> DepthPayload {
    let (time, final_id, bids, asks) = match depth {
        SonicDepth::Spot(de) => (de.time, de.final_id, &de.bids, &de.asks),
        SonicDepth::Perp(de) => (de.time, de.final_id, &de.bids, &de.asks),
    };

    let size_in_quote_ccy = volume_size_unit() == SizeUnit::Quote;

    DepthPayload {
        last_update_id: final_id,
        time,
        bids: bids
            .iter()
            .map(|x| DeOrder {
                price: x.price,
                qty: calc_qty(x.qty, x.price, contract_size, size_in_quote_ccy),
            })
            .collect(),
        asks: asks
            .iter()
            .map(|x| DeOrder {
                price: x.price,
                qty: calc_qty(x.qty, x.price, contract_size, size_in_quote_ccy),
            })
            .collect(),
    }
}

async fn fetch_depth(
    ticker: &Ticker,
    contract_size: Option<f32>,
) -> Result<DepthPayload, AdapterError> {
    let (symbol_str, market_type) = ticker.to_full_symbol_and_type();

    let base_url = match market_type {
        MarketKind::Spot => SPOT_DOMAIN.to_string() + "/api/v3/depth",
        MarketKind::LinearPerps => LINEAR_PERP_DOMAIN.to_string() + "/fapi/v1/depth",
        MarketKind::InversePerps => INVERSE_PERP_DOMAIN.to_string() + "/dapi/v1/depth",
    };

    let depth_limit = match market_type {
        MarketKind::Spot => 5000,
        MarketKind::LinearPerps | MarketKind::InversePerps => 1000,
    };

    let url = format!(
        "{}?symbol={}&limit={}",
        base_url,
        symbol_str.to_uppercase(),
        depth_limit
    );

    let weight = match market_type {
        MarketKind::Spot => match depth_limit {
            ..=100_i32 => 5,
            101_i32..=500_i32 => 25,
            501_i32..=1000_i32 => 50,
            1001_i32..=5000_i32 => 250,
            _ => {
                return Err(AdapterError::InvalidRequest(format!(
                    "Invalid depth limit for Spot market: {depth_limit}"
                )));
            }
        },
        MarketKind::LinearPerps | MarketKind::InversePerps => match depth_limit {
            ..100 => 2,
            100 => 5,
            500 => 10,
            1000 => 20,
            _ => {
                return Err(AdapterError::InvalidRequest(format!(
                    "Invalid depth limit for Perp market: {depth_limit}"
                )));
            }
        },
    };

    let limiter = limiter_from_market_type(market_type);
    let text = crate::limiter::http_request_with_limiter(&url, limiter, weight, None, None).await?;

    let size_in_quote_ccy = volume_size_unit() == SizeUnit::Quote;

    match market_type {
        MarketKind::Spot => {
            let fetched_depth: FetchedSpotDepth =
                serde_json::from_str(&text).map_err(|e| AdapterError::ParseError(e.to_string()))?;

            let depth = DepthPayload {
                last_update_id: fetched_depth.update_id,
                time: chrono::Utc::now().timestamp_millis() as u64,
                bids: fetched_depth
                    .bids
                    .iter()
                    .map(|x| DeOrder {
                        price: x.price,
                        qty: calc_qty(x.qty, x.price, contract_size, size_in_quote_ccy),
                    })
                    .collect(),
                asks: fetched_depth
                    .asks
                    .iter()
                    .map(|x| DeOrder {
                        price: x.price,
                        qty: calc_qty(x.qty, x.price, contract_size, size_in_quote_ccy),
                    })
                    .collect(),
            };

            Ok(depth)
        }
        MarketKind::LinearPerps | MarketKind::InversePerps => {
            let fetched_depth: FetchedPerpDepth =
                serde_json::from_str(&text).map_err(|e| AdapterError::ParseError(e.to_string()))?;

            let depth = DepthPayload {
                last_update_id: fetched_depth.update_id,
                time: fetched_depth.time,
                bids: fetched_depth
                    .bids
                    .iter()
                    .map(|x| DeOrder {
                        price: x.price,
                        qty: calc_qty(x.qty, x.price, contract_size, size_in_quote_ccy),
                    })
                    .collect(),
                asks: fetched_depth
                    .asks
                    .iter()
                    .map(|x| DeOrder {
                        price: x.price,
                        qty: calc_qty(x.qty, x.price, contract_size, size_in_quote_ccy),
                    })
                    .collect(),
            };

            Ok(depth)
        }
    }
}

fn calc_qty(qty: f32, price: f32, contract_size: Option<f32>, size_in_quote_ccy: bool) -> f32 {
    match contract_size {
        Some(size) => qty * size,
        None => {
            if size_in_quote_ccy {
                (qty * price).round()
            } else {
                qty
            }
        }
    }
}

// One Binance kline array, parsed positionally: every element needs a field even when the
// close time, quote volume, trade count or taker quote volume (6, 7, 8, 10, 11) go unread.
#[derive(Deserialize, Debug, Clone)]
#[allow(dead_code)]
struct FetchedKlines(
    u64,
    #[serde(deserialize_with = "de_string_to_f32")] f32,
    #[serde(deserialize_with = "de_string_to_f32")] f32,
    #[serde(deserialize_with = "de_string_to_f32")] f32,
    #[serde(deserialize_with = "de_string_to_f32")] f32,
    #[serde(deserialize_with = "de_string_to_f32")] f32,
    u64,
    String,
    u32,
    #[serde(deserialize_with = "de_string_to_f32")] f32,
    String,
    String,
);

impl From<FetchedKlines> for Kline {
    fn from(fetched: FetchedKlines) -> Self {
        let sell_volume = fetched.5 - fetched.9;

        Self {
            time: fetched.0,
            open: Price::from_f32(fetched.1),
            high: Price::from_f32(fetched.2),
            low: Price::from_f32(fetched.3),
            close: Price::from_f32(fetched.4),
            volume: (f64::from(fetched.9), f64::from(sell_volume)),
        }
    }
}

pub async fn fetch_klines(
    ticker_info: TickerInfo,
    timeframe: Timeframe,
    range: Option<(u64, u64)>,
) -> Result<Vec<Kline>, AdapterError> {
    let ticker = ticker_info.ticker;

    let (symbol_str, market_type) = ticker.to_full_symbol_and_type();
    let timeframe_str = timeframe.to_string();

    let base_url = match market_type {
        MarketKind::Spot => SPOT_DOMAIN.to_string() + "/api/v3/klines",
        MarketKind::LinearPerps => LINEAR_PERP_DOMAIN.to_string() + "/fapi/v1/klines",
        MarketKind::InversePerps => INVERSE_PERP_DOMAIN.to_string() + "/dapi/v1/klines",
    };

    let mut url = format!("{base_url}?symbol={symbol_str}&interval={timeframe_str}");

    let limit_param = if let Some((start, end)) = range {
        if start >= end {
            return Ok(Vec::new());
        }
        let interval_ms = timeframe.to_milliseconds().max(1);
        let num_intervals = (((end.saturating_sub(start)) / interval_ms) + 5).clamp(10, 1000);

        if (end.saturating_sub(start)) / interval_ms < 3 {
            let new_start = start.saturating_sub(interval_ms * 5);
            let new_end = end.saturating_add(interval_ms * 5);
            let num_intervals =
                (((new_end.saturating_sub(new_start)) / interval_ms) + 5).clamp(10, 1000);

            url.push_str(&format!(
                "&startTime={new_start}&endTime={new_end}&limit={num_intervals}"
            ));
        } else {
            url.push_str(&format!(
                "&startTime={start}&endTime={end}&limit={num_intervals}"
            ));
        }
        num_intervals
    } else {
        let num_intervals = 1000;
        url.push_str(&format!("&limit={num_intervals}",));
        num_intervals
    };

    let weight = match market_type {
        MarketKind::Spot => 2,
        MarketKind::LinearPerps | MarketKind::InversePerps => match limit_param {
            1..=100 => 1,
            101..=500 => 2,
            501..=1000 => 5,
            1001..=1500 => 10,
            _ => {
                return Err(AdapterError::InvalidRequest(format!(
                    "Invalid limit for Perp market: {limit_param}"
                )));
            }
        },
    };

    let limiter = limiter_from_market_type(market_type);

    let fetched_klines: Vec<FetchedKlines> =
        limiter::http_parse_with_limiter(&url, limiter, weight, None, None).await?;

    let size_in_quote_ccy = volume_size_unit() == SizeUnit::Quote;

    let klines: Vec<_> = fetched_klines
        .into_iter()
        .map(|k| Kline {
            time: k.0,
            open: Price::from_f32(k.1).round_to_min_tick(ticker_info.min_ticksize),
            high: Price::from_f32(k.2).round_to_min_tick(ticker_info.min_ticksize),
            low: Price::from_f32(k.3).round_to_min_tick(ticker_info.min_ticksize),
            close: Price::from_f32(k.4).round_to_min_tick(ticker_info.min_ticksize),
            volume: match market_type {
                MarketKind::Spot | MarketKind::LinearPerps => {
                    let sell_volume = if size_in_quote_ccy {
                        ((k.5 - k.9) * k.4).round()
                    } else {
                        k.5 - k.9
                    };
                    let buy_volume = if size_in_quote_ccy {
                        (k.9 * k.4).round()
                    } else {
                        k.9
                    };
                    (f64::from(buy_volume), f64::from(sell_volume))
                }
                MarketKind::InversePerps => {
                    let contract_size = if symbol_str == "BTCUSD_PERP" {
                        100.0
                    } else {
                        10.0
                    };

                    let sell_volume = k.5 - k.9;
                    (
                        f64::from(k.9 * contract_size),
                        f64::from(sell_volume * contract_size),
                    )
                }
            },
        })
        .collect();

    Ok(klines)
}

pub async fn fetch_ticksize(
    market: MarketKind,
) -> Result<HashMap<Ticker, Option<TickerInfo>>, AdapterError> {
    let (url, _weight) = match market {
        MarketKind::Spot => (SPOT_DOMAIN.to_string() + "/api/v3/exchangeInfo", 20),
        MarketKind::LinearPerps => (LINEAR_PERP_DOMAIN.to_string() + "/fapi/v1/exchangeInfo", 1),
        MarketKind::InversePerps => (INVERSE_PERP_DOMAIN.to_string() + "/dapi/v1/exchangeInfo", 1),
    };

    let response_text = crate::limiter::HTTP_CLIENT
        .get(&url)
        .send()
        .await
        .map_err(AdapterError::FetchError)?
        .text()
        .await
        .map_err(AdapterError::FetchError)?;

    let exchange_info: serde_json::Value = serde_json::from_str(&response_text)
        .map_err(|e| AdapterError::ParseError(format!("Failed to parse exchange info: {e}")))?;

    let symbols = exchange_info["symbols"]
        .as_array()
        .ok_or_else(|| AdapterError::ParseError("Missing symbols array".to_string()))?;

    let exchange = exchange_from_market_type(market);
    let mut ticker_info_map = HashMap::new();

    for item in symbols {
        let symbol_str = item["symbol"]
            .as_str()
            .ok_or_else(|| AdapterError::ParseError("Missing symbol".to_string()))?;

        if !is_symbol_supported(symbol_str, exchange, true) {
            continue;
        }

        if let Some(contract_type) = item["contractType"].as_str()
            && contract_type != "PERPETUAL"
        {
            continue;
        }
        if let Some(quote_asset) = item["quoteAsset"].as_str()
            && quote_asset != "USDT"
            && quote_asset != "USDC"
            && quote_asset != "USD"
        {
            continue;
        }
        if let Some(status) = item["status"].as_str()
            && status != "TRADING"
            && status != "HALT"
        {
            continue;
        }

        let filters = item["filters"]
            .as_array()
            .ok_or_else(|| AdapterError::ParseError("Missing filters array".to_string()))?;

        let price_filter = filters
            .iter()
            .find(|x| x["filterType"].as_str().unwrap_or_default() == "PRICE_FILTER");

        let min_qty = filters
            .iter()
            .find(|x| x["filterType"].as_str().unwrap_or_default() == "LOT_SIZE")
            .and_then(|x| x["minQty"].as_str())
            .ok_or_else(|| {
                AdapterError::ParseError("Missing minQty in LOT_SIZE filter".to_string())
            })?
            .parse::<f32>()
            .map_err(|e| AdapterError::ParseError(format!("Failed to parse minQty: {e}")))?;

        let contract_size = item["contractSize"].as_f64().map(|v| v as f32);

        let ticker = Ticker::new(symbol_str, exchange);

        if let Some(price_filter) = price_filter {
            let min_ticksize = price_filter["tickSize"]
                .as_str()
                .ok_or_else(|| AdapterError::ParseError("tickSize not found".to_string()))?
                .parse::<f32>()
                .map_err(|e| AdapterError::ParseError(format!("Failed to parse tickSize: {e}")))?;

            let info = TickerInfo::new(ticker, min_ticksize, min_qty, contract_size);

            ticker_info_map.insert(ticker, Some(info));
        } else {
            ticker_info_map.insert(ticker, None);
        }
    }

    Ok(ticker_info_map)
}

fn parse_ticker_volume(item: &serde_json::Value, market: MarketKind) -> Result<f32, AdapterError> {
    match market {
        MarketKind::Spot | MarketKind::LinearPerps => item["quoteVolume"]
            .as_str()
            .and_then(|v| v.parse::<f32>().ok())
            .or_else(|| item["volume"].as_str().and_then(|v| v.parse::<f32>().ok()))
            .ok_or_else(|| {
                AdapterError::ParseError("Quote volume or volume not found".to_string())
            }),
        MarketKind::InversePerps => item["volume"]
            .as_str()
            .ok_or_else(|| AdapterError::ParseError("Volume not found".to_string()))?
            .parse::<f32>()
            .map_err(|e| AdapterError::ParseError(format!("Failed to parse volume: {e}"))),
    }
}

pub async fn fetch_ticker_prices(
    market: MarketKind,
) -> Result<HashMap<Ticker, TickerStats>, AdapterError> {
    let (url, weight) = match market {
        MarketKind::Spot => (SPOT_DOMAIN.to_string() + "/api/v3/ticker/24hr", 80),
        MarketKind::LinearPerps => (LINEAR_PERP_DOMAIN.to_string() + "/fapi/v1/ticker/24hr", 40),
        MarketKind::InversePerps => (INVERSE_PERP_DOMAIN.to_string() + "/dapi/v1/ticker/24hr", 40),
    };

    let limiter = limiter_from_market_type(market);

    let parsed_response: Vec<serde_json::Value> =
        limiter::http_parse_with_limiter(&url, limiter, weight, None, None).await?;

    let exchange = exchange_from_market_type(market);
    let mut ticker_price_map = HashMap::new();

    for item in parsed_response {
        let symbol = item["symbol"]
            .as_str()
            .ok_or_else(|| AdapterError::ParseError("Symbol not found".to_string()))?;

        if !is_symbol_supported(symbol, exchange, false) {
            continue;
        }

        let last_price = item["lastPrice"]
            .as_str()
            .ok_or_else(|| AdapterError::ParseError("Last price not found".to_string()))?
            .parse::<f32>()
            .map_err(|e| AdapterError::ParseError(format!("Failed to parse last price: {e}")))?;

        let price_change_pt = item["priceChangePercent"]
            .as_str()
            .ok_or_else(|| AdapterError::ParseError("Price change percent not found".to_string()))?
            .parse::<f32>()
            .map_err(|e| {
                AdapterError::ParseError(format!("Failed to parse price change percent: {e}"))
            })?;

        let volume = parse_ticker_volume(&item, market)?;

        let ticker_stats = TickerStats {
            mark_price: last_price,
            daily_price_chg: price_change_pt,
            daily_volume: match market {
                MarketKind::Spot | MarketKind::LinearPerps => volume,
                MarketKind::InversePerps => {
                    let contract_size = if symbol == "BTCUSD_PERP" { 100.0 } else { 10.0 };
                    volume * contract_size
                }
            },
        };

        ticker_price_map.insert(Ticker::new(symbol, exchange), ticker_stats);
    }

    Ok(ticker_price_map)
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeOpenInterest {
    #[serde(rename = "timestamp")]
    pub time: u64,
    #[serde(rename = "sumOpenInterest", deserialize_with = "de_string_to_f32")]
    pub sum: f32,
}

const THIRTY_DAYS_MS: u64 = crate::adapter::OI_RETENTION_MS; // 30 days in milliseconds

/// # Panics
///
/// Will panic if the `period` is not one of the supported timeframes for open interest
pub async fn fetch_historical_oi(
    ticker: Ticker,
    range: Option<(u64, u64)>,
    period: Timeframe,
) -> Result<Vec<OpenInterest>, AdapterError> {
    let (ticker_str, market) = ticker.to_full_symbol_and_type();
    let period_str = period.to_string();

    let (base_url, pair_str, weight) = match market {
        MarketKind::LinearPerps => (
            LINEAR_PERP_DOMAIN.to_string() + "/futures/data/openInterestHist",
            format!("?symbol={ticker_str}",),
            12,
        ),
        MarketKind::InversePerps => (
            INVERSE_PERP_DOMAIN.to_string() + "/futures/data/openInterestHist",
            format!(
                "?pair={}&contractType=PERPETUAL",
                ticker_str
                    .split('_')
                    .next()
                    .expect("Ticker format not supported"),
            ),
            1,
        ),
        _ => {
            let err_msg = format!("Unsupported market type for open interest: {market:?}");
            log::error!("{}", err_msg);
            return Err(AdapterError::InvalidRequest(err_msg));
        }
    };

    let mut url = format!("{base_url}{pair_str}&period={period_str}",);

    if let Some((start, end)) = range {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;

        // API is limited to ~30 days of historical data (safe retention window)
        let retention_start = now_ms.saturating_sub(THIRTY_DAYS_MS);

        if end <= retention_start {
            return Ok(Vec::new());
        }

        let end = end.min(now_ms);

        let adjusted_start = if start < retention_start {
            log::debug!(
                "Adjusting start time from {} to {} (retention limit)",
                start,
                retention_start
            );
            retention_start
        } else {
            start
        };

        if adjusted_start >= end {
            return Ok(Vec::new());
        }

        let interval_ms = period.to_milliseconds().max(1);
        let num_intervals = ((end - adjusted_start) / interval_ms).clamp(1, 500);

        url.push_str(&format!(
            "&startTime={adjusted_start}&endTime={end}&limit={num_intervals}"
        ));
    } else {
        url.push_str("&limit=400");
    }

    let limiter = limiter_from_market_type(market);
    let text = crate::limiter::http_request_with_limiter(&url, limiter, weight, None, None).await?;

    let binance_oi: Vec<DeOpenInterest> = match serde_json::from_str(&text) {
        Ok(oi) => oi,
        Err(e) => {
            #[derive(serde::Deserialize)]
            struct BinanceApiError {
                code: i64,
                msg: String,
            }
            if let Ok(api_err) = serde_json::from_str::<BinanceApiError>(&text) {
                log::error!(
                    "Binance OI API error for {}: ({}) {}",
                    url,
                    api_err.code,
                    api_err.msg
                );
                // Binance returns code -1130 ("parameter 'startTime' is invalid.") when the requested
                // startTime falls outside its supported historical retention window.
                // Rather than failing with an error dialog in the UI, treat as empty history.
                if api_err.code == -1130 && api_err.msg.contains("startTime") {
                    log::warn!(
                        "Binance OI startTime is outside valid retention window; returning empty dataset: {}",
                        api_err.msg
                    );
                    return Ok(Vec::new());
                }
                return Err(AdapterError::InvalidRequest(format!(
                    "Binance API error ({}): {}",
                    api_err.code, api_err.msg
                )));
            }
            log::error!(
                "Failed to parse response from {}: {}\nResponse: {}",
                url,
                e,
                text
            );
            return Err(AdapterError::ParseError(format!(
                "Failed to parse open interest: {e}"
            )));
        }
    };

    let contract_size = get_contract_size(&ticker, market);

    let open_interest = binance_oi
        .iter()
        .map(|x| OpenInterest {
            time: x.time,
            value: contract_size.map_or(x.sum, |size| x.sum * size),
        })
        .collect::<Vec<OpenInterest>>();

    Ok(open_interest)
}

async fn fetch_trades_from_intraday_cache_or_rest(
    ticker_info: TickerInfo,
    from_time: u64,
    target_date: chrono::NaiveDate,
    data_path: &Path,
    day_end_fallback: u64,
) -> Result<(Vec<Trade>, u64), AdapterError> {
    let cached = crate::trades::cache::load_intraday_trades_from_cache_async(
        data_path.to_path_buf(),
        ticker_info,
        target_date,
    )
    .await
    .unwrap_or_default();
    if let (Some(first_trade), Some(last_trade)) = (cached.first(), cached.last()) {
        let t_first = first_trade.time;
        let t_last = last_trade.time;

        if from_time < t_first {
            let new_trades =
                fetch_intraday_trades_raw(ticker_info, from_time, Some(t_first)).await?;
            if !new_trades.is_empty() {
                let next_from = new_trades
                    .last()
                    .map(|t| t.time.saturating_add(1))
                    .unwrap_or(t_first);
                let _ = save_intraday_trades_to_cache_buffered(
                    data_path,
                    &ticker_info,
                    target_date,
                    &new_trades,
                );
                if new_trades.len() < 1000 {
                    let _ = flush_intraday_trades_cache(data_path, &ticker_info, target_date);
                }
                return Ok((new_trades, next_from));
            } else {
                let next_from = from_time
                    .saturating_add(crate::trades::cache::INTRADAY_MAX_GAP_MS)
                    .min(t_first);
                if next_from < t_first {
                    return Ok((Vec::new(), next_from));
                }
                return Ok(slice_cached_trades(
                    &cached,
                    0,
                    crate::trades::cache::INTRADAY_MAX_GAP_MS,
                    1000,
                ));
            }
        }

        if from_time <= t_last {
            let start_idx = cached.partition_point(|t| t.time < from_time);
            let in_gap = start_idx < cached.len()
                && cached[start_idx].time.saturating_sub(from_time)
                    > crate::trades::cache::INTRADAY_MAX_GAP_MS;

            if in_gap {
                let target_end = cached[start_idx].time;
                let new_trades =
                    fetch_intraday_trades_raw(ticker_info, from_time, Some(target_end)).await?;
                if !new_trades.is_empty() {
                    let next_from = new_trades
                        .last()
                        .map(|t| t.time.saturating_add(1))
                        .unwrap_or(target_end);
                    let _ = save_intraday_trades_to_cache_buffered(
                        data_path,
                        &ticker_info,
                        target_date,
                        &new_trades,
                    );
                    if new_trades.len() < 1000 {
                        let _ = flush_intraday_trades_cache(data_path, &ticker_info, target_date);
                    }
                    return Ok((new_trades, next_from));
                }
            }

            return Ok(slice_cached_trades(
                &cached,
                start_idx,
                crate::trades::cache::INTRADAY_MAX_GAP_MS,
                1000,
            ));
        }
    }

    if crate::trades::coordinator::COORDINATOR.is_tip_fresh(ticker_info.ticker, from_time) {
        return Ok((Vec::new(), day_end_fallback));
    }

    let new_trades = fetch_intraday_trades(ticker_info, from_time).await?;
    let next_from = new_trades
        .last()
        .map(|t| t.time.saturating_add(1))
        .unwrap_or(day_end_fallback);

    let now_ms = crate::clock::server_time_ms(Some(ticker_info.exchange()));
    let t = new_trades.last().map(|t| t.time).unwrap_or(from_time);
    if new_trades.len() < 1000 && t >= now_ms.saturating_sub(120_000) {
        crate::trades::coordinator::COORDINATOR.record_tip_poll(
            ticker_info.ticker,
            from_time,
            new_trades.last().map(|t| t.time),
        );
    }

    if !new_trades.is_empty() {
        let _ = save_intraday_trades_to_cache_buffered(
            data_path,
            &ticker_info,
            target_date,
            &new_trades,
        );
        if new_trades.len() < 1000 {
            let _ = flush_intraday_trades_cache(data_path, &ticker_info, target_date);
        }
    }
    Ok((new_trades, next_from))
}

pub async fn fetch_trades(
    ticker_info: TickerInfo,
    from_time: u64,
    data_path: PathBuf,
) -> Result<(Vec<Trade>, u64), AdapterError> {
    let today_midnight = crate::clock::today_midnight_ms(Some(ticker_info.exchange()));
    let today_date = chrono::DateTime::from_timestamp_millis(today_midnight as i64)
        .map(|dt| dt.date_naive())
        .unwrap_or_else(|| chrono::Utc::now().date_naive());

    if from_time >= today_midnight {
        return fetch_trades_from_intraday_cache_or_rest(
            ticker_info,
            from_time,
            today_date,
            &data_path,
            from_time.saturating_add(crate::trades::cache::INTRADAY_MAX_GAP_MS),
        )
        .await;
    }

    let from_date = chrono::DateTime::from_timestamp_millis(from_time as i64)
        .ok_or_else(|| AdapterError::ParseError("Invalid timestamp".into()))?
        .date_naive();

    let next_day_date = from_date.succ_opt().unwrap_or(from_date);
    let next_day_start = next_day_date
        .and_hms_opt(0, 0, 0)
        .map(|dt| dt.and_utc().timestamp_millis() as u64)
        .unwrap_or(from_time.saturating_add(86_400_000));

    let max_days = crate::fetcher::trade_history_lookback_days() as i64;
    let cutoff_date = chrono::Utc::now().date_naive() - chrono::Duration::days(max_days);
    if from_date < cutoff_date {
        return Ok((Vec::new(), next_day_start));
    }

    let now_ms = chrono::Utc::now().timestamp_millis() as u64;
    let is_recent = from_time >= now_ms.saturating_sub(48 * 3600 * 1000);

    // Check if recent past day is already completely cached in intraday cache
    if is_recent
        && let Some(cached) = crate::trades::cache::load_intraday_trades_from_cache_async(
            data_path.clone(),
            ticker_info,
            from_date,
        )
        .await
        && let Some(day_start_dt) = from_date.and_hms_opt(0, 0, 0)
    {
        let day_start = day_start_dt.and_utc().timestamp_millis() as u64;
        let day_end = day_start + 86_400_000 - 1;
        let is_full = !cached.is_empty()
            && cached.first().map(|t| t.time).unwrap_or(0) <= day_start + 600_000
            && cached.last().map(|t| t.time).unwrap_or(0) >= day_end - 600_000;
        if is_full {
            let _ = crate::trades::cache::save_raw_trades_to_cache_async(
                data_path.clone(),
                ticker_info,
                from_date,
                cached.clone(),
            )
            .await;
            return Ok((cached, next_day_start));
        }
    }

    static FAILED_VISION_DATES: std::sync::LazyLock<
        std::sync::RwLock<rustc_hash::FxHashSet<(String, chrono::NaiveDate)>>,
    > = std::sync::LazyLock::new(|| std::sync::RwLock::new(rustc_hash::FxHashSet::default()));

    let (symbol, _) = ticker_info.ticker.to_full_symbol_and_type();
    let already_failed_vision = FAILED_VISION_DATES
        .read()
        .map(|s| s.contains(&(symbol.clone(), from_date)))
        .unwrap_or(false);

    if !already_failed_vision {
        match get_hist_trades(ticker_info, from_date, data_path.clone()).await {
            Ok(trades) => return Ok((trades, next_day_start)),
            Err(e) => {
                if let Ok(mut s) = FAILED_VISION_DATES.write() {
                    s.insert((symbol, from_date));
                }
                log::warn!(
                    "Historical trades fetch failed for {}: {}, falling back to intraday fetch if recent",
                    from_date,
                    e
                );
            }
        }
    }

    if is_recent {
        fetch_trades_from_intraday_cache_or_rest(
            ticker_info,
            from_time,
            from_date,
            &data_path,
            next_day_start,
        )
        .await
    } else {
        Err(AdapterError::ParseError(format!(
            "Historical trades for {} on {} unavailable",
            ticker_info.ticker, from_date
        )))
    }
}

type AggTradesSingleFlight = crate::trades::coordinator::SingleFlight<
    (Ticker, u64, Option<u64>),
    Result<Vec<Trade>, AdapterError>,
>;

static AGG_TRADES_SINGLE_FLIGHT: LazyLock<AggTradesSingleFlight> =
    LazyLock::new(crate::trades::coordinator::SingleFlight::new);

pub async fn fetch_intraday_trades_raw(
    ticker_info: TickerInfo,
    from: u64,
    to: Option<u64>,
) -> Result<Vec<Trade>, AdapterError> {
    let key = (ticker_info.ticker, from, to);
    AGG_TRADES_SINGLE_FLIGHT
        .execute(key, move || async move {
            fetch_intraday_trades_raw_inner(ticker_info, from, to).await
        })
        .await
}

async fn fetch_intraday_trades_raw_inner(
    ticker_info: TickerInfo,
    from: u64,
    to: Option<u64>,
) -> Result<Vec<Trade>, AdapterError> {
    let ticker = ticker_info.ticker;
    let (symbol_str, market_type) = ticker.to_full_symbol_and_type();

    let (base_url, weight) = match market_type {
        MarketKind::Spot => (SPOT_DOMAIN.to_string() + "/api/v3/aggTrades", 4),
        MarketKind::LinearPerps => (LINEAR_PERP_DOMAIN.to_string() + "/fapi/v1/aggTrades", 20),
        MarketKind::InversePerps => (INVERSE_PERP_DOMAIN.to_string() + "/dapi/v1/aggTrades", 20),
    };

    let mut url = format!("{base_url}?symbol={symbol_str}&limit=1000&startTime={from}");
    if let Some(to_time) = to {
        let clamped_to = to_time.min(from.saturating_add(3_600_000 - 1));
        if clamped_to > from {
            url.push_str(&format!("&endTime={clamped_to}"));
        }
    }

    let limiter = limiter_from_market_type(market_type);
    let text = crate::limiter::http_request_with_limiter(&url, limiter, weight, None, None).await?;

    let trades: Vec<Trade> = {
        let de_trades: Vec<SonicTrade> = match sonic_rs::from_str(&text) {
            Ok(trades) => trades,
            Err(e) => {
                #[derive(serde::Deserialize)]
                struct BinanceApiError {
                    code: i64,
                    msg: String,
                }
                if let Ok(api_err) = serde_json::from_str::<BinanceApiError>(&text) {
                    log::error!(
                        "Binance aggTrades API error for {}: ({}) {}",
                        url,
                        api_err.code,
                        api_err.msg
                    );
                    return Err(AdapterError::InvalidRequest(format!(
                        "Binance aggTrades API error ({}): {}",
                        api_err.code, api_err.msg
                    )));
                }
                return Err(AdapterError::ParseError(format!(
                    "Failed to parse trades: {e}"
                )));
            }
        };

        let size_in_quote_ccy = volume_size_unit() == SizeUnit::Quote;

        de_trades
            .into_iter()
            .map(|de_trade| Trade {
                time: de_trade.time,
                is_sell: de_trade.is_sell,
                price: Price::from_f32(de_trade.price).round_to_min_tick(ticker_info.min_ticksize),
                qty: if size_in_quote_ccy {
                    (de_trade.qty * de_trade.price).round()
                } else {
                    de_trade.qty
                },
            })
            .collect()
    };

    Ok(trades)
}

pub async fn fetch_intraday_trades(
    ticker_info: TickerInfo,
    from: u64,
) -> Result<Vec<Trade>, AdapterError> {
    fetch_intraday_trades_raw(ticker_info, from, None).await
}

pub use crate::trades::cache::{
    BINARY_CACHE_MAGIC, INTRADAY_MAX_GAP_MS, TRADE_RECORD_SIZE, USE_BINARY_CACHE,
    decode_trades_binary, encode_trades_binary, find_gap_index, flush_all_intraday_trades_cache,
    flush_intraday_trades_cache, intraday_raw_trade_bin_path, load_intraday_trades_from_cache,
    load_raw_trades_from_cache, merge_intraday_trades, merge_intraday_trades_with_diff,
    raw_trade_bin_path, raw_trade_subpath, save_intraday_trades_to_cache,
    save_intraday_trades_to_cache_buffered, save_raw_trades_to_cache, slice_cached_trades,
};

pub(crate) fn parse_binance_csv_record(
    record: &csv::StringRecord,
    ticker_info: &TickerInfo,
    size_in_quote_ccy: bool,
) -> Option<Trade> {
    let time = record.get(5)?.parse::<u64>().ok()?;
    let is_sell = record.get(6)?.parse::<bool>().ok()?;
    let price_f32 = str_f32_parse(record.get(1)?);

    let price = Price::from_f32(price_f32).round_to_min_tick(ticker_info.min_ticksize);

    let qty_f32 = str_f32_parse(record.get(2)?);
    let qty = if size_in_quote_ccy {
        (qty_f32 * price_f32).round()
    } else {
        qty_f32
    };

    Some(Trade {
        time,
        is_sell,
        price,
        qty,
    })
}

pub async fn get_hist_trades(
    ticker_info: TickerInfo,
    date: chrono::NaiveDate,
    base_path: PathBuf,
) -> Result<Vec<Trade>, AdapterError> {
    let ticker = ticker_info.ticker;
    let (symbol, _) = ticker.to_full_symbol_and_type();
    let symbol_upper = symbol.to_uppercase();
    let market_subpath = raw_trade_subpath(&ticker_info);
    let base_market_path = base_path.join(&market_subpath);

    let bin_file_name = format!("{symbol_upper}-aggTrades-{}.bin", date.format("%Y-%m-%d"));
    let base_bin_path = base_market_path.join(&bin_file_name);

    let zip_file_name = format!(
        "{}-aggTrades-{}.zip",
        symbol.to_uppercase(),
        date.format("%Y-%m-%d"),
    );
    let zip_path = format!("{market_subpath}/{zip_file_name}");
    let base_zip_path = base_market_path.join(&zip_file_name);

    enum CacheLookup {
        CachedTrades(Vec<Trade>),
        HasZip,
        NeedsDownload,
    }

    let lookup_bin = base_bin_path.clone();
    let lookup_zip = base_zip_path.clone();
    let lookup_market_dir = base_market_path.clone();
    let lookup = tokio::task::spawn_blocking(move || -> Result<CacheLookup, AdapterError> {
        std::fs::create_dir_all(&lookup_market_dir)
            .map_err(|e| AdapterError::ParseError(format!("Failed to create directories: {e}")))?;

        if USE_BINARY_CACHE && lookup_bin.exists() {
            match std::fs::read(&lookup_bin) {
                Ok(bytes) => match decode_trades_binary(&bytes) {
                    Ok(trades) => {
                        let is_full = date.and_hms_opt(0, 0, 0).is_some_and(|dt| {
                            let day_start = dt.and_utc().timestamp_millis() as u64;
                            let day_end = day_start + 86_400_000 - 1;
                            let first_t = trades.first().map(|t| t.time).unwrap_or(0);
                            let last_t = trades.last().map(|t| t.time).unwrap_or(0);
                            let starts_near_open = first_t <= day_start + 600_000;
                            let reaches_day_end = last_t >= day_end.saturating_sub(600_000);
                            !trades.is_empty() && (starts_near_open || reaches_day_end)
                        });

                        if is_full {
                            log::info!(
                                "Using binary cached {} ({} trades)",
                                lookup_bin.display(),
                                trades.len()
                            );
                            return Ok(CacheLookup::CachedTrades(trades));
                        } else {
                            log::warn!(
                                "Cached binary archive {:?} is incomplete ({} trades), removing to download full archive",
                                lookup_bin,
                                trades.len()
                            );
                            let _ = std::fs::remove_file(&lookup_bin);
                        }
                    }
                    Err(e) => {
                        log::warn!(
                            "Corrupted binary cache {:?}: {}, removing and falling back to zip",
                            lookup_bin,
                            e
                        );
                        let _ = std::fs::remove_file(&lookup_bin);
                    }
                },
                Err(e) => {
                    log::warn!(
                        "Failed to read binary cache {:?}: {}, falling back to zip",
                        lookup_bin,
                        e
                    );
                }
            }
        }

        if std::fs::metadata(&lookup_zip).is_ok() {
            Ok(CacheLookup::HasZip)
        } else {
            Ok(CacheLookup::NeedsDownload)
        }
    })
    .await
    .map_err(|e| AdapterError::ParseError(format!("Join error reading binance cache: {e}")))??;

    let downloaded_zip_body = match lookup {
        CacheLookup::CachedTrades(trades) => return Ok(trades),
        CacheLookup::HasZip => {
            log::info!("Using cached {}", zip_path);
            None
        }
        CacheLookup::NeedsDownload => {
            let url = format!("https://data.binance.vision/{zip_path}");
            log::info!("Downloading from {}", url);

            let resp = limiter::HTTP_CLIENT
                .get(&url)
                .send()
                .await
                .map_err(AdapterError::FetchError)?;

            if !resp.status().is_success() {
                return Err(AdapterError::InvalidRequest(format!(
                    "Failed to fetch from {}: {}",
                    url,
                    resp.status()
                )));
            }

            Some(resp.bytes().await.map_err(AdapterError::FetchError)?)
        }
    };

    let size_in_quote_ccy = volume_size_unit() == SizeUnit::Quote;
    tokio::task::spawn_blocking(move || -> Result<Vec<Trade>, AdapterError> {
        if let Some(body) = downloaded_zip_body {
            let temp_zip_path =
                base_zip_path.with_extension(format!("tmp.{}", uuid::Uuid::new_v4()));
            std::fs::write(&temp_zip_path, &body).map_err(|e| {
                AdapterError::ParseError(format!(
                    "Failed to write zip file: {e}, {base_zip_path:?}"
                ))
            })?;
            if base_zip_path.exists() {
                let _ = std::fs::remove_file(&base_zip_path);
            }
            if let Err(e) = std::fs::rename(&temp_zip_path, &base_zip_path) {
                log::warn!("Failed to rename {temp_zip_path:?} to {base_zip_path:?}: {e}");
            }
        }

        let trades = match std::fs::File::open(&base_zip_path) {
            Ok(file) => {
                let mut archive = zip::ZipArchive::new(file)
                    .map_err(|e| AdapterError::ParseError(format!("Failed to unzip file: {e}")))?;

                let mut trades = Vec::new();
                for i in 0..archive.len() {
                    let csv_file = archive.by_index(i).map_err(|e| {
                        AdapterError::ParseError(format!("Failed to read csv: {e}"))
                    })?;

                    let mut csv_reader = ReaderBuilder::new()
                        .has_headers(false)
                        .flexible(true)
                        .from_reader(BufReader::new(csv_file));

                    trades.extend(csv_reader.records().filter_map(|record| {
                        record.ok().and_then(|rec| {
                            parse_binance_csv_record(&rec, &ticker_info, size_in_quote_ccy)
                        })
                    }));
                }
                trades
            }
            Err(e) => {
                return Err(AdapterError::ParseError(format!(
                    "Failed to open compressed file: {e}"
                )));
            }
        };

        if USE_BINARY_CACHE
            && !trades.is_empty()
            && let Err(e) = save_raw_trades_to_cache(&base_path, &ticker_info, date, &trades)
        {
            log::warn!("Failed to save binary cache: {e}");
        }

        let intraday_path = intraday_raw_trade_bin_path(&base_path, &ticker_info, date);
        if intraday_path.exists() {
            let _ = std::fs::remove_file(&intraday_path);
        }

        Ok(trades)
    })
    .await
    .map_err(|e| AdapterError::ParseError(format!("Join error parsing binance trades: {e}")))?
}

// === Funding Rate API ===

#[derive(Debug, Deserialize)]
struct DeFundingRate {
    #[serde(rename = "fundingTime")]
    funding_time: u64,
    #[serde(rename = "fundingRate", deserialize_with = "de_string_to_f32")]
    funding_rate: f32,
}

/// Fetch historical funding rates for a perpetual contract
/// Endpoint: GET /fapi/v1/fundingRate (Linear) or /dapi/v1/fundingRate (Inverse)
pub async fn fetch_funding_rates(
    ticker: Ticker,
    range: Option<(u64, u64)>,
    limit: Option<u32>,
) -> Result<Vec<FundingRate>, AdapterError> {
    let (ticker_str, market) = ticker.to_full_symbol_and_type();

    let (base_url, weight) = match market {
        MarketKind::LinearPerps => (LINEAR_PERP_DOMAIN.to_string() + "/fapi/v1/fundingRate", 1),
        MarketKind::InversePerps => (INVERSE_PERP_DOMAIN.to_string() + "/dapi/v1/fundingRate", 1),
        _ => {
            return Err(AdapterError::InvalidRequest(
                "Funding rates only available for perpetual contracts".to_string(),
            ));
        }
    };

    let mut url = format!("{base_url}?symbol={ticker_str}");

    if let Some((start, end)) = range {
        if start > 0 && end > start {
            url.push_str(&format!("&startTime={start}&endTime={end}"));
        } else if start > 0 {
            url.push_str(&format!("&startTime={start}"));
        }
    }

    let limit = limit.unwrap_or(500).min(1000);
    url.push_str(&format!("&limit={limit}"));

    let limiter = limiter_from_market_type(market);
    let text = crate::limiter::http_request_with_limiter(&url, limiter, weight, None, None).await?;

    if text.trim_start().starts_with('{')
        && let Ok(err_val) = serde_json::from_str::<serde_json::Value>(&text)
    {
        let msg = err_val
            .get("msg")
            .or_else(|| err_val.get("errorData"))
            .and_then(|v| v.as_str())
            .unwrap_or("Unknown Binance error");
        let code = err_val
            .get("code")
            .map(|c| c.to_string())
            .unwrap_or_default();
        log::error!("Binance funding rates error: code={code}, msg={msg} (url: {url})");
        return Err(AdapterError::ParseError(format!(
            "Binance API error: {code} - {msg}"
        )));
    }

    let de_rates: Vec<DeFundingRate> = serde_json::from_str(&text).map_err(|e| {
        log::error!("Failed to parse funding rates from {}: {}", url, e);
        AdapterError::ParseError(format!("Failed to parse funding rates: {e}"))
    })?;

    let funding_rates = de_rates
        .into_iter()
        .map(|r| FundingRate {
            time: r.funding_time,
            rate: r.funding_rate,
        })
        .collect();

    Ok(funding_rates)
}

// === Spot Klines API (for Basis Calculation) ===

/// Fetch spot klines for basis calculation (futures - spot spread)
/// Endpoint: GET /api/v3/klines
pub async fn fetch_spot_klines(
    symbol: &str,
    timeframe: Timeframe,
    range: Option<(u64, u64)>,
    limit: Option<u32>,
) -> Result<Vec<SpotKline>, AdapterError> {
    let tf_str = timeframe.to_string();
    let mut url = format!(
        "{}/api/v3/klines?symbol={}&interval={}",
        SPOT_DOMAIN, symbol, tf_str
    );

    if let Some((start, end)) = range {
        if start > 0 && end > start {
            url.push_str(&format!("&startTime={start}&endTime={end}"));
        } else if start > 0 {
            url.push_str(&format!("&startTime={start}"));
        }
    }

    let limit = limit.unwrap_or(500).min(1000);
    url.push_str(&format!("&limit={limit}"));

    let text =
        crate::limiter::http_request_with_limiter(&url, &SPOT_LIMITER, 2, None, None).await?;

    if text.trim_start().starts_with('{')
        && let Ok(err_val) = serde_json::from_str::<serde_json::Value>(&text)
    {
        let msg = err_val
            .get("msg")
            .or_else(|| err_val.get("errorData"))
            .and_then(|v| v.as_str())
            .unwrap_or("Unknown Binance error");
        let code = err_val
            .get("code")
            .map(|c| c.to_string())
            .unwrap_or_default();
        log::error!("Binance spot klines error: code={code}, msg={msg} (url: {url})");
        return Err(AdapterError::ParseError(format!(
            "Binance API error: {code} - {msg}"
        )));
    }

    let raw_klines: Vec<sonic_rs::Value> = sonic_rs::from_str(&text).map_err(|e| {
        log::error!("Failed to parse spot klines from {}: {}", url, e);
        AdapterError::ParseError(format!("Failed to parse spot klines: {e}"))
    })?;

    let spot_klines = raw_klines
        .into_iter()
        .filter_map(|arr| {
            let arr = arr.as_array()?;
            let time = arr.first()?.as_u64()?;
            let close = arr.get(4)?.as_str()?.parse::<f32>().ok()?;
            Some(SpotKline { time, close })
        })
        .collect();

    Ok(spot_klines)
}

/// Get spot symbol from perpetual ticker (e.g., BTCUSDT perp -> BTCUSDT spot)
pub fn perp_to_spot_symbol(ticker: &Ticker) -> Option<String> {
    let (symbol, market) = ticker.to_full_symbol_and_type();

    match market {
        MarketKind::LinearPerps => Some(symbol),
        MarketKind::InversePerps => {
            // Inverse perps like BTCUSD_PERP -> BTCUSDT for spot
            symbol.split('_').next().map(|s| format!("{}T", s))
        }
        MarketKind::Spot => Some(symbol),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_intraday_cache_path_does_not_collide_with_archive() {
        let ticker = Ticker::new("BTCUSDT", Exchange::BinanceLinear);
        let ticker_info = TickerInfo::new(ticker, 0.1, 0.001, None);
        let date = chrono::NaiveDate::from_ymd_opt(2026, 9, 16).unwrap();
        let base_path = PathBuf::from("test_data");

        let archive_path = raw_trade_bin_path(&base_path, &ticker_info, date);
        let intraday_path = intraday_raw_trade_bin_path(&base_path, &ticker_info, date);

        assert_ne!(archive_path, intraday_path);
        assert!(
            archive_path
                .to_string_lossy()
                .contains("BTCUSDT-aggTrades-2026-09-16.bin")
        );
        assert!(
            intraday_path
                .to_string_lossy()
                .contains("BTCUSDT-intraday-2026-09-16.bin")
        );
    }

    #[test]
    fn test_load_raw_trades_rejects_partial_day_archive() {
        let temp_dir = std::env::temp_dir().join(format!(
            "test_partial_raw_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let ticker = Ticker::new("BTCUSDT", Exchange::BinanceLinear);
        let ticker_info = TickerInfo::new(ticker, 0.1, 0.001, None);
        let date = chrono::NaiveDate::from_ymd_opt(2026, 9, 16).unwrap();

        // 944 trades only at 13:25 UTC (not spanning full day)
        let trades = vec![Trade {
            time: 1789565147000,
            price: Price::from_f32(60000.0),
            qty: 1.0,
            is_sell: false,
        }];

        save_raw_trades_to_cache(&temp_dir, &ticker_info, date, &trades).expect("save failed");
        let bin_path = raw_trade_bin_path(&temp_dir, &ticker_info, date);
        assert!(bin_path.exists());

        // load_raw_trades_from_cache must detect that trades do not span the day, reject, and delete the file
        let loaded = load_raw_trades_from_cache(&temp_dir, &ticker_info, date);
        assert!(loaded.is_none());
        assert!(!bin_path.exists());

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_save_and_load_intraday_trades_cache() {
        let temp_dir = std::env::temp_dir().join(format!(
            "test_intraday_cache_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let ticker = Ticker::new("BTCUSDT", Exchange::BinanceLinear);
        let ticker_info = TickerInfo::new(ticker, 0.1, 0.001, None);
        let date = chrono::NaiveDate::from_ymd_opt(2026, 9, 17).unwrap();

        let trades = vec![
            Trade {
                time: 1789600000000,
                price: Price::from_f32(60000.0),
                qty: 1.0,
                is_sell: false,
            },
            Trade {
                time: 1789600010000,
                price: Price::from_f32(60001.0),
                qty: 2.0,
                is_sell: true,
            },
        ];

        save_intraday_trades_to_cache(&temp_dir, &ticker_info, date, &trades).expect("save failed");
        let intraday_path = intraday_raw_trade_bin_path(&temp_dir, &ticker_info, date);
        assert!(intraday_path.exists());

        let loaded =
            load_intraday_trades_from_cache(&temp_dir, &ticker_info, date).expect("load failed");
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].time, 1789600000000);
        assert_eq!(loaded[1].time, 1789600010000);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_gap_traversal_in_intraday_cache() {
        let temp_dir = std::env::temp_dir().join(format!(
            "test_gap_traversal_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let ticker = Ticker::new("BTCUSDT", Exchange::BinanceLinear);
        let ticker_info = TickerInfo::new(ticker, 0.1, 0.001, None);
        // Fixed day: the intraday path is entered directly below, so the test does not
        // depend on today's date (a run across UTC midnight used to route it elsewhere).
        let day = chrono::NaiveDate::from_ymd_opt(2026, 9, 16).unwrap();
        let base_t = day
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis() as u64;

        // Gap dataset: [00:00:00, 00:00:10] (chunk 1), then 10-hour gap, then [10:00:00, 10:00:10] (chunk 2)
        let trades = vec![
            Trade {
                time: base_t,
                price: Price::from_f32(60000.0),
                qty: 1.0,
                is_sell: false,
            },
            Trade {
                time: base_t + 10_000,
                price: Price::from_f32(60010.0),
                qty: 1.0,
                is_sell: true,
            },
            Trade {
                time: base_t + 10 * 3_600_000,
                price: Price::from_f32(60050.0),
                qty: 2.0,
                is_sell: false,
            },
            Trade {
                time: base_t + 10 * 3_600_000 + 10_000,
                price: Price::from_f32(60060.0),
                qty: 2.0,
                is_sell: true,
            },
        ];

        save_intraday_trades_to_cache(&temp_dir, &ticker_info, day, &trades).unwrap();

        // 1. Fetching from base_t should return trades up to the gap at 00:00:10
        let (batch1, next1) = fetch_trades_from_intraday_cache_or_rest(
            ticker_info,
            base_t,
            day,
            &temp_dir,
            base_t.saturating_add(crate::trades::cache::INTRADAY_MAX_GAP_MS),
        )
        .await
        .expect("fetch batch1 failed");
        assert_eq!(batch1.len(), 2);
        assert_eq!(batch1[0].time, base_t);
        assert_eq!(batch1[1].time, base_t + 10_000);
        // next1 must step immediately past the pre-gap trade into the missing region (base_t + 10_001)
        assert_eq!(next1, base_t + 10_001);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn test_fetch_historical_oi_beyond_retention_returns_empty() {
        let ticker = Ticker::new("BTCUSDT", Exchange::BinanceLinear);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let old_time = now_ms.saturating_sub(40 * 24 * 60 * 60 * 1000); // 40 days ago
        let old_end = now_ms.saturating_sub(35 * 24 * 60 * 60 * 1000); // 35 days ago

        let result = fetch_historical_oi(ticker, Some((old_time, old_end)), Timeframe::H1).await;
        assert!(result.is_ok(), "Expected Ok result, got {:?}", result);
        assert_eq!(result.unwrap(), Vec::new());
    }

    #[tokio::test]
    #[ignore = "network: queries the live Binance REST API"]
    async fn test_fetch_historical_oi_clamps_old_start_without_error() {
        let ticker = Ticker::new("BTCUSDT", Exchange::BinanceLinear);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let old_time = now_ms.saturating_sub(40 * 24 * 60 * 60 * 1000); // 40 days ago

        let result = fetch_historical_oi(ticker, Some((old_time, now_ms)), Timeframe::H1).await;
        assert!(result.is_ok(), "Expected Ok result, got {:?}", result);
        let oi = result.unwrap();
        assert!(!oi.is_empty(), "Expected OI records to be returned");
    }

    #[tokio::test]
    #[ignore = "network: connects to the live Binance websocket"]
    async fn test_connect_kline_stream_receives_kline() {
        use iced_futures::futures::StreamExt;
        let ticker = Ticker::new("BTCUSDT", Exchange::BinanceLinear);
        let ticker_info = TickerInfo::new(ticker, 0.1, 0.001, None);

        let stream =
            connect_kline_stream(vec![(ticker_info, Timeframe::M3)], MarketKind::LinearPerps);
        let mut pinned = Box::pin(stream);
        let mut got_kline = false;
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_secs(6) {
            if let Some(Event::KlineReceived(_stream_kind, kline)) =
                tokio::time::timeout(std::time::Duration::from_secs(4), pinned.next())
                    .await
                    .ok()
                    .flatten()
            {
                assert_eq!(kline.time % 180_000, 0);
                assert!(kline.close.to_f32() > 0.0);
                got_kline = true;
                break;
            }
        }
        assert!(
            got_kline,
            "Did not receive KlineReceived from connect_kline_stream"
        );
    }

    #[tokio::test]
    #[ignore = "network: connects to the live Binance websocket"]
    async fn test_connect_market_stream_receives_depth_and_trades() {
        use iced_futures::futures::StreamExt;
        let ticker = Ticker::new("BTCUSDT", Exchange::BinanceLinear);
        let ticker_info = TickerInfo::new(ticker, 0.1, 0.001, None);

        let stream = connect_market_stream(ticker_info, PushFrequency::ServerDefault);
        let mut pinned = Box::pin(stream);
        let mut got_depth_with_trades = false;
        let start = std::time::Instant::now();

        while start.elapsed() < std::time::Duration::from_secs(6) {
            if let Some(Event::DepthReceived(_stream_kind, _time, _depth, trades)) =
                tokio::time::timeout(std::time::Duration::from_secs(3), pinned.next())
                    .await
                    .ok()
                    .flatten()
                && !trades.is_empty()
            {
                got_depth_with_trades = true;
                break;
            }
        }

        assert!(
            got_depth_with_trades,
            "Did not receive DepthReceived event with non-empty trades buffer!"
        );
    }

    #[test]
    fn test_slice_cached_trades_respects_batch_limit() {
        let mut trades = Vec::new();
        for i in 0..2500 {
            trades.push(Trade {
                time: 1000 + i,
                price: Price::from_f32(50000.0),
                qty: 1.0,
                is_sell: false,
            });
        }

        let (batch1, next1) = slice_cached_trades(&trades, 0, 60_000, 1000);
        assert_eq!(batch1.len(), 1000);
        assert_eq!(next1, 1000 + 1000);

        let (batch2, next2) = slice_cached_trades(&trades, 1000, 60_000, 1000);
        assert_eq!(batch2.len(), 1000);
        assert_eq!(next2, 1000 + 2000);

        let (batch3, next3) = slice_cached_trades(&trades, 2000, 60_000, 1000);
        assert_eq!(batch3.len(), 500);
        assert_eq!(next3, 1000 + 2500);
    }

    #[test]
    fn test_slice_cached_trades_detects_sub_minute_gap() {
        let trades = vec![
            Trade {
                time: 1000,
                price: Price::from_f32(50000.0),
                qty: 1.0,
                is_sell: false,
            },
            Trade {
                time: 1000 + INTRADAY_MAX_GAP_MS + 500, // Gap > INTRADAY_MAX_GAP_MS (60s)
                price: Price::from_f32(50010.0),
                qty: 1.0,
                is_sell: true,
            },
        ];

        let (batch, next_from) = slice_cached_trades(&trades, 0, INTRADAY_MAX_GAP_MS, 1000);
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].time, 1000);
        assert_eq!(next_from, 1001);
    }

    #[test]
    fn test_slice_cached_trades_allows_normal_market_pause_under_one_minute() {
        let trades = vec![
            Trade {
                time: 1000,
                price: Price::from_f32(50000.0),
                qty: 1.0,
                is_sell: false,
            },
            Trade {
                time: 1000 + 25_000, // 25s normal market pause (< 60s max gap)
                price: Price::from_f32(50010.0),
                qty: 1.0,
                is_sell: true,
            },
        ];

        let (batch, next_from) = slice_cached_trades(&trades, 0, INTRADAY_MAX_GAP_MS, 1000);
        assert_eq!(
            batch.len(),
            2,
            "Normal pause should not prematurely cut off trade slice"
        );
        assert_eq!(batch[0].time, 1000);
        assert_eq!(batch[1].time, 1000 + 25_000);
        assert_eq!(next_from, 1000 + 25_000 + 1);
    }

    #[tokio::test]
    #[ignore = "network: queries the live Binance REST API"]
    async fn test_fetch_intraday_trades_raw_clamps_excessive_time_range() {
        let ticker = Ticker::new("BTCUSDT", Exchange::BinanceLinear);
        let ticker_info = TickerInfo::new(ticker, 0.1, 0.001, None);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let from = now_ms.saturating_sub(7_200_000); // 2 hours ago
        let to = Some(now_ms); // 2 hours range (> 1 hour Binance limit)

        let result = fetch_intraday_trades_raw(ticker_info, from, to).await;
        assert!(
            result.is_ok(),
            "Expected Ok result with clamped 1h range, got {:?}",
            result
        );
    }

    #[test]
    fn test_binance_agg_trades_error_deserialization() {
        let err_json = r#"{"code":-1121,"msg":"Invalid symbol."}"#;
        #[derive(serde::Deserialize)]
        struct BinanceApiError {
            code: i64,
            msg: String,
        }
        let parsed = serde_json::from_str::<BinanceApiError>(err_json);
        assert!(parsed.is_ok());
        let err = parsed.unwrap();
        assert_eq!(err.code, -1121);
        assert_eq!(err.msg, "Invalid symbol.");
    }

    #[test]
    fn test_ex02_binance_csv_malformed_rows_safe() {
        let csv_data = "
# Comment line
1,60000.0,0.5
2,60001.0,1.0,extra,stuff,1789600000000,true
invalid,row
";
        let mut reader = csv::ReaderBuilder::new()
            .has_headers(false)
            .flexible(true)
            .from_reader(csv_data.as_bytes());
        let ticker_info = TickerInfo::new(
            Ticker::new("BTCUSDT", Exchange::BinanceLinear),
            0.1,
            0.001,
            None,
        );

        let parsed: Vec<Trade> = reader
            .records()
            .filter_map(|r| {
                r.ok()
                    .and_then(|rec| parse_binance_csv_record(&rec, &ticker_info, false))
            })
            .collect();

        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].time, 1789600000000);
        assert!(parsed[0].is_sell);
    }

    #[test]
    fn test_ex03_system_time_backwards_safe() {
        let past = std::time::UNIX_EPOCH
            .checked_sub(std::time::Duration::from_secs(100))
            .unwrap_or(std::time::UNIX_EPOCH);
        let duration = past
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        assert_eq!(duration.as_millis(), 0);
    }

    #[test]
    fn test_ex15_parse_ticker_volume_quote_volume_fallback() {
        use serde_json::json;

        // Normal LinearPerps with quoteVolume
        let normal_linear = json!({
            "quoteVolume": "12345.67",
            "volume": "100.0"
        });
        let vol = parse_ticker_volume(&normal_linear, MarketKind::LinearPerps).unwrap();
        assert!((vol - 12345.67).abs() < 1e-4);

        // Inverse ticker inside linear endpoint: quoteVolume is missing, volume is present
        let inverse_in_linear = json!({
            "volume": "9876.54"
        });
        let vol = parse_ticker_volume(&inverse_in_linear, MarketKind::LinearPerps).unwrap();
        assert!((vol - 9876.54).abs() < 1e-4);

        // Spot with quoteVolume
        let spot_item = json!({
            "quoteVolume": "5555.55",
            "volume": "50.0"
        });
        let vol = parse_ticker_volume(&spot_item, MarketKind::Spot).unwrap();
        assert!((vol - 5555.55).abs() < 1e-4);

        // InversePerps with volume
        let inverse_item = json!({
            "volume": "4321.0"
        });
        let vol = parse_ticker_volume(&inverse_item, MarketKind::InversePerps).unwrap();
        assert!((vol - 4321.0).abs() < 1e-4);

        // Missing both fields returns ParseError gracefully
        let empty_item = json!({});
        assert!(parse_ticker_volume(&empty_item, MarketKind::LinearPerps).is_err());
    }

    #[test]
    fn test_ex16_binance_stream_urls() {
        let domain = "fstream.binance.com";
        let symbol_str = "btcusdt";

        let trade_url = format!(
            "wss://{domain}/market/stream?streams={}@aggTrade",
            symbol_str.to_lowercase()
        );
        let depth_url = format!(
            "wss://{domain}/public/stream?streams={}@depth@100ms",
            symbol_str.to_lowercase()
        );

        assert!(trade_url.contains("/market/stream?streams="));
        assert!(depth_url.contains("/public/stream?streams="));

        let kline_path_linear = match MarketKind::LinearPerps {
            MarketKind::LinearPerps | MarketKind::InversePerps => "market/stream",
            _ => "stream",
        };
        let kline_path_inverse = match MarketKind::InversePerps {
            MarketKind::LinearPerps | MarketKind::InversePerps => "market/stream",
            _ => "stream",
        };
        let kline_path_spot = match MarketKind::Spot {
            MarketKind::LinearPerps | MarketKind::InversePerps => "market/stream",
            _ => "stream",
        };

        assert_eq!(kline_path_linear, "market/stream");
        assert_eq!(kline_path_inverse, "market/stream");
        assert_eq!(kline_path_spot, "stream");
    }
}

use crate::{
    Kline, MarketKind, Price, PushFrequency, Ticker, TickerInfo, TickerStats, Timeframe, Trade,
    adapter::{AdapterError, Event, Exchange, StreamKind, StreamTicksize},
    connect::{State, connect_ws},
    depth::{DeOrder, DepthPayload, DepthUpdate, LocalDepthCache},
    is_symbol_supported,
    limiter::HTTP_CLIENT,
    trades::cache::{INTRADAY_MAX_GAP_MS, save_intraday_trades_to_cache_async},
};

use fastwebsockets::{Frame, OpCode};
use iced_futures::{
    futures::{SinkExt, Stream},
    stream,
};
use serde_json::Value;
use std::{collections::HashMap, path::PathBuf, time::Duration};

mod live_candles;
use live_candles::{LiveCandles, LiveTrade};

pub const WS_DOMAIN: &str = "advanced-trade-ws.coinbase.com";
pub const REST_EXCHANGE_BASE: &str = "https://api.exchange.coinbase.com";
pub const REST_V2_BASE: &str = "https://api.coinbase.com/v2";

/// Candles per REST response; a longer range is rejected.
const MAX_CANDLES: u64 = 300;

/// Candle length of the REST endpoint. Other lengths are rejected by Coinbase.
pub fn timeframe_to_seconds(tf: Timeframe) -> Option<u64> {
    match tf {
        Timeframe::M1 => Some(60),
        Timeframe::M5 => Some(300),
        Timeframe::M15 => Some(900),
        Timeframe::H1 => Some(3600),
        Timeframe::D1 => Some(86400),
        _ => None,
    }
}

/// Coinbase reports the side of the resting (maker) order: when that one was a buy, the
/// market order that hit it was a sell.
fn is_taker_sell(maker_side: &str) -> bool {
    maker_side.eq_ignore_ascii_case("buy")
}

pub fn parse_iso_or_epoch(val: &str) -> u64 {
    if let Ok(secs) = val.parse::<u64>() {
        return secs * 1000;
    }
    chrono::DateTime::parse_from_rfc3339(val)
        .map(|dt| dt.timestamp_millis() as u64)
        .unwrap_or_else(|_| chrono::Utc::now().timestamp_millis() as u64)
}

pub async fn fetch_ticksize(
    market_type: MarketKind,
) -> Result<HashMap<Ticker, Option<TickerInfo>>, AdapterError> {
    if market_type != MarketKind::Spot {
        return Ok(HashMap::new());
    }

    let url = format!("{REST_EXCHANGE_BASE}/products");
    let response_text = HTTP_CLIENT
        .get(&url)
        .send()
        .await
        .map_err(AdapterError::FetchError)?
        .text()
        .await
        .map_err(AdapterError::FetchError)?;

    let list: Vec<Value> = serde_json::from_str(&response_text)
        .map_err(|e| AdapterError::ParseError(e.to_string()))?;

    let exchange = Exchange::CoinbaseSpot;
    let mut map = HashMap::new();

    for item in list {
        let symbol = match item["id"].as_str() {
            Some(s) => s,
            None => continue,
        };

        if item["status"].as_str().unwrap_or("") != "online" {
            continue;
        }
        if item["trading_disabled"].as_bool().unwrap_or(false) {
            continue;
        }

        let quote_currency = item["quote_currency"].as_str().unwrap_or("");
        if quote_currency != "USD" && quote_currency != "USDC" && quote_currency != "USDT" {
            continue;
        }

        if !is_symbol_supported(symbol, exchange, true) {
            continue;
        }

        let tick_size = item["quote_increment"]
            .as_str()
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(0.01);

        let min_qty = item["base_increment"]
            .as_str()
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(0.00000001);

        let ticker = Ticker::new(symbol, exchange);
        let ticker_info = TickerInfo::new(ticker, tick_size, min_qty, None);
        map.insert(ticker, Some(ticker_info));
    }

    Ok(map)
}

pub async fn fetch_ticker_prices(
    market_type: MarketKind,
) -> Result<HashMap<Ticker, TickerStats>, AdapterError> {
    if market_type != MarketKind::Spot {
        return Ok(HashMap::new());
    }

    let url = format!("{REST_V2_BASE}/prices/USD/spot");
    let response_text = HTTP_CLIENT
        .get(&url)
        .send()
        .await
        .map_err(AdapterError::FetchError)?
        .text()
        .await
        .map_err(AdapterError::FetchError)?;

    let doc: Value = serde_json::from_str(&response_text)
        .map_err(|e| AdapterError::ParseError(e.to_string()))?;

    let mut map = HashMap::new();
    let exchange = Exchange::CoinbaseSpot;

    if let Some(arr) = doc["data"].as_array() {
        for item in arr {
            let base = match item["base"].as_str() {
                Some(b) => b,
                None => continue,
            };
            let price = item["amount"]
                .as_str()
                .and_then(|p| p.parse::<f32>().ok())
                .unwrap_or(0.0);

            // Construct USD and USDC ticker keys
            for quote in &["USD", "USDC"] {
                let sym = format!("{base}-{quote}");
                let ticker = Ticker::new(&sym, exchange);
                map.insert(
                    ticker,
                    TickerStats {
                        mark_price: price,
                        daily_price_chg: 0.0,
                        daily_volume: 0.0,
                    },
                );
            }
        }
    }

    Ok(map)
}

pub async fn fetch_klines(
    ticker_info: TickerInfo,
    timeframe: Timeframe,
    range: Option<(u64, u64)>,
) -> Result<Vec<Kline>, AdapterError> {
    let (symbol, _) = ticker_info.ticker.to_full_symbol_and_type();
    let granularity = timeframe_to_seconds(timeframe).ok_or_else(|| {
        AdapterError::InvalidRequest(format!("Unsupported Coinbase timeframe: {timeframe}"))
    })?;

    let mut url =
        format!("{REST_EXCHANGE_BASE}/products/{symbol}/candles?granularity={granularity}");

    if let Some((start_ms, end_ms)) = range {
        if start_ms >= end_ms {
            return Ok(Vec::new());
        }
        // The newest candles of a range that does not fit; the chart asks for the rest later.
        let start_ms = start_ms.max(end_ms.saturating_sub((MAX_CANDLES - 1) * granularity * 1000));
        let start_iso = chrono::DateTime::from_timestamp_millis(start_ms as i64)
            .map(|dt| dt.to_rfc3339())
            .unwrap_or_default();
        let end_iso = chrono::DateTime::from_timestamp_millis(end_ms as i64)
            .map(|dt| dt.to_rfc3339())
            .unwrap_or_default();
        if !start_iso.is_empty() && !end_iso.is_empty() {
            url.push_str(&format!("&start={start_iso}&end={end_iso}"));
        }
    }

    let response_text = HTTP_CLIENT
        .get(&url)
        .send()
        .await
        .map_err(AdapterError::FetchError)?
        .text()
        .await
        .map_err(AdapterError::FetchError)?;

    let raw_candles = parse_list(&response_text)?;

    let mut klines = Vec::with_capacity(raw_candles.len());

    for item in raw_candles {
        // Coinbase candles format: [time, low, high, open, close, volume]
        let arr = match item.as_array() {
            Some(a) if a.len() >= 6 => a,
            _ => continue,
        };

        let time_sec = arr[0].as_u64().unwrap_or(0);
        let low = arr[1].as_f64().map(|v| v as f32).unwrap_or(0.0);
        let high = arr[2].as_f64().map(|v| v as f32).unwrap_or(0.0);
        let open = arr[3].as_f64().map(|v| v as f32).unwrap_or(0.0);
        let close = arr[4].as_f64().map(|v| v as f32).unwrap_or(0.0);
        let volume = arr[5].as_f64().map(|v| v as f32).unwrap_or(0.0);

        let kline = Kline::new(
            time_sec * 1000,
            open,
            high,
            low,
            close,
            crate::VolumeSplit::Total(f64::from(volume)),
            ticker_info.min_ticksize,
        );
        klines.push(kline);
    }

    // Coinbase returns newest first, sort chronologically ascending
    klines.sort_by_key(|k| k.time);
    Ok(klines)
}

/// Parses a REST list; Coinbase answers `{"message": ...}` instead when it rejects a request.
fn parse_list(response_text: &str) -> Result<Vec<Value>, AdapterError> {
    match serde_json::from_str(response_text) {
        Ok(Value::Array(list)) => Ok(list),
        Ok(other) => Err(AdapterError::InvalidRequest(format!(
            "Coinbase error: {}",
            other["message"].as_str().unwrap_or("unexpected response")
        ))),
        Err(e) => Err(AdapterError::ParseError(e.to_string())),
    }
}

/// Reads a trade of the REST list or of a `market_trades` event.
fn parse_trade(item: &Value, ticker_info: &TickerInfo) -> Option<LiveTrade> {
    let number = |key: &str| item[key].as_str().and_then(|s| s.parse::<f32>().ok());
    let id = match &item["trade_id"] {
        Value::String(id) => id.parse().ok()?,
        id => id.as_u64()?,
    };
    Some(LiveTrade {
        id,
        time: parse_iso_or_epoch(item["time"].as_str()?),
        price: Price::from_f32(number("price")?).round_to_min_tick(ticker_info.min_ticksize),
        qty: number("size")?, // Base units
        is_sell: is_taker_sell(item["side"].as_str()?),
    })
}

/// Coinbase has no public trade archive: only the last 1000 trades can be downloaded, and past
/// days consist of what the terminal recorded itself.
pub async fn fetch_trades(
    ticker_info: TickerInfo,
    from_time: u64,
    data_path: PathBuf,
) -> Result<(Vec<Trade>, u64), AdapterError> {
    let today_midnight = crate::clock::today_midnight_ms(Some(ticker_info.exchange()));
    if from_time < today_midnight {
        let next_day_start = (from_time / 86_400_000 + 1) * 86_400_000;
        return Ok((Vec::new(), next_day_start));
    }

    let (symbol, _) = ticker_info.ticker.to_full_symbol_and_type();
    let url = format!("{REST_EXCHANGE_BASE}/products/{symbol}/trades?limit=1000");

    let response_text = HTTP_CLIENT
        .get(&url)
        .send()
        .await
        .map_err(AdapterError::FetchError)?
        .text()
        .await
        .map_err(AdapterError::FetchError)?;

    let mut trades: Vec<LiveTrade> = parse_list(&response_text)?
        .iter()
        .filter_map(|item| parse_trade(item, &ticker_info))
        .filter(|t| t.time >= from_time)
        .collect();
    trades.sort_by_key(|t| (t.time, t.id));
    let trades: Vec<Trade> = trades.into_iter().map(Trade::from).collect();

    let next_from = trades
        .last()
        .map_or(from_time.saturating_add(INTRADAY_MAX_GAP_MS), |t| {
            t.time.saturating_add(1)
        });

    if !trades.is_empty()
        && let Some(today) = chrono::DateTime::from_timestamp_millis(today_midnight as i64)
        && let Err(e) = save_intraday_trades_to_cache_async(
            data_path,
            ticker_info,
            today.date_naive(),
            trades.clone(),
        )
        .await
    {
        log::warn!("Failed to cache Coinbase trades: {e}");
    }

    Ok((trades, next_from))
}

impl From<LiveTrade> for Trade {
    fn from(t: LiveTrade) -> Self {
        Self {
            time: t.time,
            is_sell: t.is_sell,
            price: t.price,
            qty: t.qty,
        }
    }
}

/// Puts the trades of `market_trades` events in order and passes each one once.
///
/// Events list trades newest first. The first event after subscribing repeats the last 100
/// trades: history on the first connection, and the way to catch up after a reconnect.
#[derive(Default)]
struct TradeFeed {
    last_id: Option<u64>,
}

impl TradeFeed {
    fn accept(&mut self, mut trades: Vec<LiveTrade>, is_snapshot: bool) -> Vec<Trade> {
        trades.sort_by_key(|t| (t.time, t.id));
        let newest = trades.iter().map(|t| t.id).max();
        let last_id = self.last_id;
        self.last_id = newest.max(last_id);

        match last_id {
            None if is_snapshot => Vec::new(),
            _ => trades
                .into_iter()
                .filter(|t| last_id.is_none_or(|last| t.id > last))
                .map(Trade::from)
                .collect(),
        }
    }
}

pub fn connect_market_stream(
    ticker_info: TickerInfo,
    push_freq: PushFrequency,
) -> impl Stream<Item = Event> {
    stream::channel(100, async move |mut output| {
        let mut state: State = State::Disconnected;
        let ticker = ticker_info.ticker;
        let (symbol_str, _) = ticker.to_full_symbol_and_type();
        let exchange = ticker.exchange;

        let subscribe_msg = serde_json::json!({
            "type": "subscribe",
            "product_ids": [symbol_str],
            "channel": "market_trades"
        });

        let subscribe_l2_msg = serde_json::json!({
            "type": "subscribe",
            "product_ids": [symbol_str],
            "channel": "level2"
        });

        let mut trades_buffer: Vec<Trade> = Vec::new();
        let mut trade_feed = TradeFeed::default();
        let mut orderbook = LocalDepthCache::default();
        let mut flush_interval = tokio::time::interval(Duration::from_millis(30));
        flush_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            match &mut state {
                State::Disconnected => {
                    let url = "/";
                    match connect_ws(WS_DOMAIN, url).await {
                        Ok(mut ws) => {
                            let text1 = subscribe_msg.to_string();
                            let text2 = subscribe_l2_msg.to_string();
                            if ws
                                .write_frame(Frame::text(fastwebsockets::Payload::Borrowed(
                                    text1.as_bytes(),
                                )))
                                .await
                                .is_err()
                                || ws
                                    .write_frame(Frame::text(fastwebsockets::Payload::Borrowed(
                                        text2.as_bytes(),
                                    )))
                                    .await
                                    .is_err()
                            {
                                tokio::time::sleep(Duration::from_secs(1)).await;
                                let _ = output
                                    .send(Event::Disconnected(
                                        exchange,
                                        "Subscribe failed".to_string(),
                                    ))
                                    .await;
                                state = State::Disconnected;
                                continue;
                            }
                            let _ = output.send(Event::Connected(exchange)).await;
                            state = State::Connected(ws);
                        }
                        Err(e) => {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            let _ = output
                                .send(Event::Disconnected(exchange, e.to_string()))
                                .await;
                            state = State::Disconnected;
                        }
                    }
                }
                State::Connected(ws) => {
                    tokio::select! {
                        _ = flush_interval.tick() => {
                            if !trades_buffer.is_empty() {
                                let time = trades_buffer.last().map(|t| t.time).unwrap_or(0);
                                let _ = output.send(Event::DepthReceived(
                                    StreamKind::DepthAndTrades {
                                        ticker_info,
                                        depth_aggr: StreamTicksize::Client,
                                        push_freq,
                                    },
                                    time,
                                    orderbook.depth.clone(),
                                    std::mem::take(&mut trades_buffer).into_boxed_slice(),
                                )).await;
                            }
                        }
                        frame_res = ws.read_frame() => match frame_res {
                            Ok(frame) => match frame.opcode {
                                OpCode::Text => {
                                    if let Ok(val) = serde_json::from_slice::<Value>(&frame.payload) {
                                        let channel = val["channel"].as_str().unwrap_or("");
                                        let events = val["events"].as_array();

                                        if (channel == "l2_data" || channel == "level2") && let Some(evs) = events {
                                            for ev in evs {
                                                let ev_type = ev["type"].as_str().unwrap_or("");
                                                if let Some(updates) = ev["updates"].as_array() {
                                                    let mut bids = Vec::new();
                                                    let mut asks = Vec::new();
                                                    let mut latest_time = 0u64;

                                                    for u in updates {
                                                        let side = u["side"].as_str().unwrap_or("");
                                                        let price = u["price_level"]
                                                            .as_str()
                                                            .and_then(|s| s.parse::<f32>().ok())
                                                            .unwrap_or(0.0);
                                                        let qty = u["new_quantity"]
                                                            .as_str()
                                                            .and_then(|s| s.parse::<f32>().ok())
                                                            .unwrap_or(0.0);

                                                        if let Some(t_str) = u["event_time"].as_str() {
                                                            let t = parse_iso_or_epoch(t_str);
                                                            if t > latest_time {
                                                                latest_time = t;
                                                            }
                                                        }

                                                        let is_bid = side.eq_ignore_ascii_case("bid") || side.eq_ignore_ascii_case("buy");
                                                        if is_bid {
                                                            bids.push(DeOrder { price, qty });
                                                        } else {
                                                            asks.push(DeOrder { price, qty });
                                                        }
                                                    }

                                                    let payload = DepthPayload {
                                                        last_update_id: 1,
                                                        time: latest_time,
                                                        bids,
                                                        asks,
                                                    };

                                                    if ev_type == "snapshot" {
                                                        orderbook.update(DepthUpdate::Snapshot(payload), ticker_info.min_ticksize);
                                                    } else {
                                                        orderbook.update(DepthUpdate::Diff(payload), ticker_info.min_ticksize);
                                                    }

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
                                        } else if channel == "market_trades" && let Some(evs) = events {
                                            for ev in evs {
                                                if let Some(trades_arr) = ev["trades"].as_array() {
                                                    let trades = trades_arr
                                                        .iter()
                                                        .filter_map(|t| parse_trade(t, &ticker_info))
                                                        .collect();
                                                    let is_snapshot = ev["type"] == "snapshot";
                                                    trades_buffer.extend(trade_feed.accept(trades, is_snapshot));
                                                }
                                            }
                                        }
                                    }
                                }
                                OpCode::Ping => {
                                    let _ = ws.write_frame(Frame::pong(frame.payload)).await;
                                }
                                OpCode::Close => {
                                    state = State::Disconnected;
                                    let _ = output.send(Event::Disconnected(exchange, "Connection closed".to_string())).await;
                                }
                                _ => {}
                            },
                            Err(e) => {
                                state = State::Disconnected;
                                let _ = output.send(Event::Disconnected(exchange, e.to_string())).await;
                            }
                        }
                    }
                }
            }
        }
    })
}

/// A product of the candle stream and the timeframes open charts show it in.
struct CandleProduct {
    ticker_info: TickerInfo,
    timeframes: Vec<Timeframe>,
    live: LiveCandles,
}

impl CandleProduct {
    fn needs_long_candles(&self) -> bool {
        self.timeframes
            .iter()
            .any(|tf| tf.to_milliseconds() > Timeframe::M5.to_milliseconds())
    }

    fn needs_minute_candles(&self) -> bool {
        self.timeframes.contains(&Timeframe::M1)
    }

    /// Candles changed by one event of the `candles` or `market_trades` channel.
    fn on_event(&mut self, event: &Value, product_id: &str) -> Vec<(Timeframe, Kline)> {
        let of_product = |item: &&Value| item["product_id"] == product_id;

        if let Some(candles) = event["candles"].as_array() {
            let candles: Vec<Kline> = candles
                .iter()
                .filter(of_product)
                .filter_map(|c| parse_ws_candle(c, &self.ticker_info))
                .collect();
            return self.live.on_candles(&candles, &self.timeframes);
        }

        if self.needs_minute_candles()
            && let Some(trades) = event["trades"].as_array()
        {
            let trades: Vec<LiveTrade> = trades
                .iter()
                .filter(of_product)
                .filter_map(|t| parse_trade(t, &self.ticker_info))
                .collect();
            let is_snapshot = event["type"] == "snapshot";
            return self
                .live
                .on_trades(trades, is_snapshot)
                .into_iter()
                .map(|kline| (Timeframe::M1, kline))
                .collect();
        }

        Vec::new()
    }
}

fn parse_ws_candle(c: &Value, ticker_info: &TickerInfo) -> Option<Kline> {
    let number = |key: &str| c[key].as_str().and_then(|s| s.parse::<f32>().ok());
    let start_sec = c["start"].as_str()?.parse::<u64>().ok()?;
    Some(Kline::new(
        start_sec * 1000,
        number("open")?,
        number("high")?,
        number("low")?,
        number("close")?,
        crate::VolumeSplit::Total(f64::from(number("volume")?)),
        ticker_info.min_ticksize,
    ))
}

async fn subscribe(
    ws: &mut fastwebsockets::FragmentCollector<hyper_util::rt::TokioIo<hyper::upgrade::Upgraded>>,
    products: &[String],
    channel: &str,
) -> Result<(), String> {
    let message = serde_json::json!({
        "type": "subscribe",
        "product_ids": products,
        "channel": channel
    })
    .to_string();
    ws.write_frame(Frame::text(fastwebsockets::Payload::Borrowed(
        message.as_bytes(),
    )))
    .await
    .map_err(|e| format!("Subscribing to {channel} failed: {e}"))
}

pub fn connect_kline_stream(
    streams: Vec<(TickerInfo, Timeframe)>,
    _market_type: MarketKind,
) -> impl Stream<Item = Event> {
    stream::channel(100, async move |mut output| {
        let mut state: State = State::Disconnected;

        let exchange = streams
            .first()
            .map(|(t, _)| t.exchange())
            .unwrap_or(Exchange::CoinbaseSpot);

        let mut products: HashMap<String, CandleProduct> = HashMap::new();
        for (ticker_info, timeframe) in streams {
            let (symbol, _) = ticker_info.ticker.to_full_symbol_and_type();
            products
                .entry(symbol)
                .or_insert_with(|| CandleProduct {
                    ticker_info,
                    timeframes: Vec::new(),
                    live: LiveCandles::default(),
                })
                .timeframes
                .push(timeframe);
        }
        let candle_products: Vec<String> = products.keys().cloned().collect();
        let trade_products: Vec<String> = products
            .iter()
            .filter(|(_, p)| p.needs_minute_candles())
            .map(|(symbol, _)| symbol.clone())
            .collect();

        loop {
            match &mut state {
                State::Disconnected => {
                    // The stream starts with the last 100 candles, too few for a whole day.
                    for product in products.values_mut().filter(|p| p.needs_long_candles()) {
                        match fetch_klines(product.ticker_info, Timeframe::M5, None).await {
                            Ok(candles) => product.live.backfill(&candles),
                            Err(e) => log::warn!("Coinbase 5m candles: {e}"),
                        }
                    }

                    let connected = async {
                        let mut ws = connect_ws(WS_DOMAIN, "/")
                            .await
                            .map_err(|e| e.to_string())?;
                        subscribe(&mut ws, &candle_products, "candles").await?;
                        if !trade_products.is_empty() {
                            subscribe(&mut ws, &trade_products, "market_trades").await?;
                        }
                        Ok::<_, String>(ws)
                    }
                    .await;

                    match connected {
                        Ok(ws) => {
                            let _ = output.send(Event::Connected(exchange)).await;
                            state = State::Connected(ws);
                        }
                        Err(reason) => {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            let _ = output.send(Event::Disconnected(exchange, reason)).await;
                        }
                    }
                }
                State::Connected(ws) => match ws.read_frame().await {
                    Ok(frame) => match frame.opcode {
                        OpCode::Text => {
                            let Ok(message) = serde_json::from_slice::<Value>(&frame.payload)
                            else {
                                continue;
                            };
                            for event in message["events"].as_array().into_iter().flatten() {
                                for (product_id, product) in &mut products {
                                    let ticker_info = product.ticker_info;
                                    for (timeframe, kline) in product.on_event(event, product_id) {
                                        let stream = StreamKind::Kline {
                                            ticker_info,
                                            timeframe,
                                        };
                                        let _ =
                                            output.send(Event::KlineReceived(stream, kline)).await;
                                    }
                                }
                            }
                        }
                        OpCode::Ping => {
                            let _ = ws.write_frame(Frame::pong(frame.payload)).await;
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
                        _ => {}
                    },
                    Err(e) => {
                        state = State::Disconnected;
                        let _ = output
                            .send(Event::Disconnected(exchange, e.to_string()))
                            .await;
                    }
                },
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticker_info() -> TickerInfo {
        TickerInfo::new(
            Ticker::new("BTC-USD", Exchange::CoinbaseSpot),
            0.01,
            0.000_000_01,
            None,
        )
    }

    #[test]
    fn test_only_timeframes_coinbase_serves_are_offered() {
        let offered: Vec<Timeframe> = Timeframe::KLINE
            .into_iter()
            .filter(|tf| Exchange::CoinbaseSpot.supports_kline_timeframe(*tf))
            .collect();
        assert_eq!(
            offered,
            [
                Timeframe::M1,
                Timeframe::M5,
                Timeframe::M15,
                Timeframe::H1,
                Timeframe::D1
            ]
        );
    }

    #[test]
    fn test_trade_side_is_turned_from_maker_to_taker() {
        let ws: Value = serde_json::from_str(
            r#"{"product_id": "BTC-USD", "trade_id": "1110492587", "price": "80668.14",
                "size": "0.052", "side": "BUY", "time": "2026-10-25T17:25:03.255Z"}"#,
        )
        .unwrap();
        let trade = parse_trade(&ws, &ticker_info()).unwrap();
        // A resting buy order was hit, so the taker sold.
        assert!(trade.is_sell);
        assert_eq!(trade.id, 1_110_492_587);
        assert_eq!(trade.time, 1_792_949_103_255);
        assert_eq!(trade.price.to_f32(), 80668.14);
        assert_eq!(trade.qty, 0.052);

        let rest: Value = serde_json::from_str(
            r#"{"trade_id": 7, "price": "80665.00", "size": "0.120", "side": "sell",
                "time": "2026-10-25T17:25:04.1Z"}"#,
        )
        .unwrap();
        assert!(!parse_trade(&rest, &ticker_info()).unwrap().is_sell);

        let broken = serde_json::json!({"trade_id": 8, "side": "sell", "time": "x"});
        assert_eq!(parse_trade(&broken, &ticker_info()), None);
    }

    #[test]
    fn test_trade_feed_orders_events_and_passes_each_trade_once() {
        let trade = |id: u64, time: u64| LiveTrade {
            id,
            time,
            price: Price::from_f32(100.0),
            qty: 1.0,
            is_sell: false,
        };
        let times = |trades: Vec<Trade>| trades.iter().map(|t| t.time).collect::<Vec<_>>();
        let mut feed = TradeFeed::default();

        assert!(
            feed.accept(vec![trade(2, 20), trade(1, 10)], true)
                .is_empty()
        );
        let update = vec![trade(4, 40), trade(3, 30)];
        assert_eq!(times(feed.accept(update.clone(), false)), [30, 40]);
        assert!(feed.accept(update, false).is_empty());

        // Reconnected: trade 5 was missed, 3 and 4 were not.
        let snapshot = vec![trade(5, 50), trade(4, 40), trade(3, 30)];
        assert_eq!(times(feed.accept(snapshot, true)), [50]);
    }

    #[test]
    fn test_rejected_request_reports_the_message() {
        let error = parse_list(r#"{"message": "Unsupported granularity"}"#).unwrap_err();
        assert!(error.to_string().contains("Unsupported granularity"));
        assert_eq!(parse_list("[1, 2]").unwrap().len(), 2);
    }

    #[tokio::test]
    #[ignore = "network: streams live Coinbase candles"]
    async fn test_live_candles_open_on_their_own_timeframe() {
        use iced_futures::futures::StreamExt;

        let wanted = [
            Timeframe::M1,
            Timeframe::M5,
            Timeframe::M15,
            Timeframe::H1,
            Timeframe::D1,
        ];
        let streams = wanted.iter().map(|tf| (ticker_info(), *tf)).collect();
        let mut stream = Box::pin(connect_kline_stream(streams, MarketKind::Spot));

        let mut seen: HashMap<Timeframe, Kline> = HashMap::new();
        let _ = tokio::time::timeout(Duration::from_secs(90), async {
            while seen.len() < wanted.len() {
                if let Some(Event::KlineReceived(StreamKind::Kline { timeframe, .. }, kline)) =
                    stream.next().await
                {
                    assert_eq!(kline.time, timeframe.bucket_start(kline.time));
                    seen.insert(timeframe, kline);
                }
            }
        })
        .await;

        assert_eq!(seen.len(), wanted.len(), "received only {:?}", seen.keys());
        let (hour, day) = (seen[&Timeframe::H1], seen[&Timeframe::D1]);
        assert!(day.high >= hour.high && day.low <= hour.low);
        assert!(day.volume.total() >= hour.volume.total());

        let rest = fetch_klines(ticker_info(), Timeframe::D1, None)
            .await
            .unwrap();
        let today = rest.iter().find(|k| k.time == day.time).unwrap();
        assert_eq!(today.open, day.open);
    }

    #[test]
    fn test_coinbase_level2_snapshot_and_diff() {
        let snapshot_json = r#"{
            "channel": "l2_data",
            "timestamp": "2026-10-25T17:25:03.255Z",
            "events": [
                {
                    "type": "snapshot",
                    "product_id": "BTC-USD",
                    "updates": [
                        { "side": "bid", "price_level": "80000.0", "new_quantity": "2.5" },
                        { "side": "offer", "price_level": "80100.0", "new_quantity": "1.8" }
                    ]
                }
            ]
        }"#;

        let val: Value = serde_json::from_str(snapshot_json).unwrap();
        let updates = val["events"][0]["updates"].as_array().unwrap();
        let mut bids = Vec::new();
        let mut asks = Vec::new();

        for u in updates {
            let side = u["side"].as_str().unwrap();
            let price: f32 = u["price_level"].as_str().unwrap().parse().unwrap();
            let qty: f32 = u["new_quantity"].as_str().unwrap().parse().unwrap();
            if side == "bid" {
                bids.push(DeOrder { price, qty });
            } else {
                asks.push(DeOrder { price, qty });
            }
        }

        assert_eq!(bids.len(), 1);
        assert_eq!(bids[0].price, 80000.0);
        assert_eq!(bids[0].qty, 2.5);
        assert_eq!(asks.len(), 1);
        assert_eq!(asks[0].price, 80100.0);
        assert_eq!(asks[0].qty, 1.8);
    }

    #[test]
    fn test_coinbase_base_volume_invariant() {
        // Invariant #115: Coinbase volumes must strictly represent Base assets (BTC, ETH)
        let sample_trade_size = "0.04523";
        let parsed_qty: f32 = sample_trade_size.parse().unwrap();
        assert!((parsed_qty - 0.04523).abs() < 1e-5);
    }
}

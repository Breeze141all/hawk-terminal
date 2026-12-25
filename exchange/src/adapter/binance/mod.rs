mod rest;
mod types;
mod ws;

#[cfg(test)]
pub(crate) use rest::parse_binance_csv_record;
pub use rest::{
    fetch_funding_rates, fetch_historical_oi, fetch_intraday_trades, fetch_intraday_trades_raw,
    fetch_klines, fetch_spot_klines, fetch_ticker_prices, fetch_ticksize, fetch_trades,
    get_hist_trades, perp_to_spot_symbol,
};
pub use types::{FetchedPerpDepth, FetchedSpotDepth};
pub use ws::{connect_kline_stream, connect_market_stream};

pub use crate::trades::cache::{
    BINARY_CACHE_MAGIC, INTRADAY_MAX_GAP_MS, TRADE_RECORD_SIZE, USE_BINARY_CACHE,
    decode_trades_binary, encode_trades_binary, find_gap_index, flush_all_intraday_trades_cache,
    flush_intraday_trades_cache, intraday_raw_trade_bin_path, load_intraday_trades_from_cache,
    load_raw_trades_from_cache, merge_intraday_trades, merge_intraday_trades_with_diff,
    raw_trade_bin_path, raw_trade_subpath, save_intraday_trades_to_cache,
    save_intraday_trades_to_cache_buffered, save_raw_trades_to_cache, slice_cached_trades,
};

use super::super::{
    Exchange, MarketKind, Ticker,
    limiter::{self, RateLimiter},
};
use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::Mutex;

pub(super) const SPOT_DOMAIN: &str = "https://api.binance.com";
pub(super) const LINEAR_PERP_DOMAIN: &str = "https://fapi.binance.com";
pub(super) const INVERSE_PERP_DOMAIN: &str = "https://dapi.binance.com";

pub(super) static SPOT_LIMITER: LazyLock<Mutex<BinanceLimiter>> =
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

pub(super) fn exchange_from_market_type(market: MarketKind) -> Exchange {
    match market {
        MarketKind::Spot => Exchange::BinanceSpot,
        MarketKind::LinearPerps => Exchange::BinanceLinear,
        MarketKind::InversePerps => Exchange::BinanceInverse,
    }
}

pub(super) fn limiter_from_market_type(market: MarketKind) -> &'static Mutex<BinanceLimiter> {
    match market {
        MarketKind::Spot => &SPOT_LIMITER,
        MarketKind::LinearPerps => &LINEAR_LIMITER,
        MarketKind::InversePerps => &INVERSE_LIMITER,
    }
}

pub(super) fn ws_domain_from_market_type(market: MarketKind) -> &'static str {
    match market {
        MarketKind::Spot => "stream.binance.com",
        MarketKind::LinearPerps => "fstream.binance.com",
        MarketKind::InversePerps => "dstream.binance.com",
    }
}

pub(super) fn get_contract_size(ticker: &Ticker, market_type: MarketKind) -> Option<f32> {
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

pub(super) fn calc_qty(
    qty: f32,
    price: f32,
    contract_size: Option<f32>,
    size_in_quote_ccy: bool,
) -> f32 {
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

#[cfg(test)]
mod tests {
    use super::rest::{fetch_trades_from_intraday_cache_or_rest, parse_ticker_volume};
    use super::*;
    use crate::{Price, PushFrequency, TickerInfo, Timeframe, Trade, adapter::Event};
    use std::path::PathBuf;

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
        let batch = fetch_trades_from_intraday_cache_or_rest(
            ticker_info,
            base_t,
            day,
            &temp_dir,
            base_t.saturating_add(crate::trades::cache::INTRADAY_MAX_GAP_MS),
        )
        .await
        .expect("fetch batch1 failed");
        let (batch1, next1) = (batch.trades, batch.next_from);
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
                r.ok().and_then(|rec| {
                    parse_binance_csv_record(&rec, &ticker_info, crate::SizeUnit::Base)
                })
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

    #[tokio::test]
    #[ignore = "network: pages live Binance aggTrades"]
    async fn test_paged_trades_add_up_to_the_candle_volume() {
        let ticker = Ticker::new("BTCUSDT", Exchange::BinanceLinear);
        let ticker_info = TickerInfo::new(ticker, 0.1, 0.001, None);
        let now = chrono::Utc::now().timestamp_millis() as u64;
        let klines = fetch_klines(
            ticker_info,
            Timeframe::M1,
            Some((now - 6 * 3_600_000, now - 120_000)),
        )
        .await
        .unwrap();
        let busiest = klines
            .iter()
            .max_by(|a, b| a.volume.total().total_cmp(&b.volume.total()))
            .unwrap();

        let end = busiest.time + 60_000;
        let (mut from, mut volume, mut pages) = (busiest.time, 0f64, 0);
        while from < end {
            let page = fetch_intraday_trades_raw(ticker_info, from, Some(end - 1))
                .await
                .unwrap();
            pages += 1;
            volume += page.trades.iter().map(|t| f64::from(t.qty)).sum::<f64>();
            match page.trades.last() {
                Some(last) if page.has_more => from = last.time + 1,
                _ => break,
            }
        }

        let expected = busiest.volume.total();
        assert!(pages > 1, "the minute fits one page, nothing was checked");
        assert!(
            (volume - expected).abs() < expected * 1e-4,
            "{volume} from {pages} pages, the candle says {expected}"
        );
    }

    #[test]
    fn test_spot_archive_rows_with_microseconds() {
        let spot = TickerInfo::new(
            Ticker::new("BTCUSDT", Exchange::BinanceSpot),
            0.01,
            0.00001,
            None,
        );
        let row = |time: &str, is_sell: &str| {
            let record =
                csv::StringRecord::from(vec!["1", "47000.00", "0.5", "1", "1", time, is_sell]);
            parse_binance_csv_record(&record, &spot, crate::SizeUnit::Base)
        };

        let micros = row("1798060080000123", "True").unwrap();
        assert_eq!(micros.time, 1_798_060_080_000);
        assert!(micros.is_sell);

        let millis = row("1700000000123", "false").unwrap();
        assert_eq!(millis.time, 1_700_000_000_123);
        assert!(!millis.is_sell);
    }

    #[test]
    fn test_spot_symbol_of_every_exchange_format() {
        for (symbol, exchange) in [
            ("BTCUSDT", Exchange::BinanceLinear),
            ("BTCUSD_PERP", Exchange::BinanceInverse),
            ("BTCUSDT", Exchange::BybitLinear),
            ("BTCUSD", Exchange::BybitInverse),
            ("BTC-USDT-SWAP", Exchange::OkexLinear),
            ("BTC-USD-SWAP", Exchange::OkexInverse),
            ("BTC_USDT", Exchange::MexcLinear),
            ("BTC", Exchange::HyperliquidLinear),
            ("BTC-USD", Exchange::CoinbaseSpot),
        ] {
            let ticker = Ticker::new(symbol, exchange);
            assert_eq!(
                perp_to_spot_symbol(&ticker).as_deref(),
                Some("BTCUSDT"),
                "{symbol}"
            );
        }
    }
}

use super::types::{
    DeFundingRate, DeOpenInterest, FetchedKlines, FetchedPerpDepth, FetchedSpotDepth, SonicTrade,
};
use super::{
    INVERSE_PERP_DOMAIN, LINEAR_PERP_DOMAIN, SPOT_DOMAIN, SPOT_LIMITER, calc_qty,
    exchange_from_market_type, get_contract_size, limiter_from_market_type,
};
use crate::adapter::{AdapterError, Exchange};
use crate::limiter;
use crate::trades::cache::{
    USE_BINARY_CACHE, decode_trades_binary, flush_intraday_trades_cache,
    intraday_raw_trade_bin_path, is_whole_day, raw_trade_subpath,
    save_intraday_trades_to_cache_buffered, save_raw_trades_to_cache, slice_cached_trades,
};
use crate::trades::{TRADES_PAGE_LIMIT, TradeBatch, trim_partial_millisecond};
use crate::{
    FundingRate, Kline, MarketKind, OpenInterest, Price, SizeUnit, SpotKline, Ticker, TickerInfo,
    TickerStats, Timeframe, Trade,
    depth::{DeOrder, DepthPayload},
    is_symbol_supported, str_f32_parse, volume_size_unit,
};
use csv::ReaderBuilder;
use sonic_rs::{JsonContainerTrait, JsonValueTrait};
use std::collections::HashMap;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub(super) async fn fetch_depth(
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
                    crate::VolumeSplit::BuySell {
                        buy: f64::from(buy_volume),
                        sell: f64::from(sell_volume),
                    }
                }
                MarketKind::InversePerps => {
                    let contract_size = if symbol_str == "BTCUSD_PERP" {
                        100.0
                    } else {
                        10.0
                    };

                    let sell_volume = k.5 - k.9;
                    crate::VolumeSplit::BuySell {
                        buy: f64::from(k.9 * contract_size),
                        sell: f64::from(sell_volume * contract_size),
                    }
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

pub(super) fn parse_ticker_volume(
    item: &serde_json::Value,
    market: MarketKind,
) -> Result<f32, AdapterError> {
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

pub(super) async fn fetch_trades_from_intraday_cache_or_rest(
    ticker_info: TickerInfo,
    from_time: u64,
    target_date: chrono::NaiveDate,
    data_path: &Path,
    day_end_fallback: u64,
) -> Result<TradeBatch, AdapterError> {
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
            let AggTradesPage {
                trades: new_trades,
                has_more,
            } = fetch_intraday_trades_raw(ticker_info, from_time, Some(t_first)).await?;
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
                if !has_more {
                    let _ = flush_intraday_trades_cache(data_path, &ticker_info, target_date);
                }
                return Ok(TradeBatch {
                    trades: new_trades,
                    next_from,
                    has_more,
                });
            } else {
                let next_from = from_time
                    .saturating_add(crate::trades::cache::INTRADAY_MAX_GAP_MS)
                    .min(t_first);
                if next_from < t_first {
                    return Ok((Vec::new(), next_from).into());
                }
                return Ok(slice_cached_trades(
                    &cached,
                    0,
                    crate::trades::cache::INTRADAY_MAX_GAP_MS,
                    TRADES_PAGE_LIMIT,
                )
                .into());
            }
        }

        if from_time <= t_last {
            let start_idx = cached.partition_point(|t| t.time < from_time);
            let in_gap = start_idx < cached.len()
                && cached[start_idx].time.saturating_sub(from_time)
                    > crate::trades::cache::INTRADAY_MAX_GAP_MS;

            if in_gap {
                let target_end = cached[start_idx].time;
                let AggTradesPage {
                    trades: new_trades,
                    has_more,
                } = fetch_intraday_trades_raw(ticker_info, from_time, Some(target_end)).await?;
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
                    if !has_more {
                        let _ = flush_intraday_trades_cache(data_path, &ticker_info, target_date);
                    }
                    return Ok(TradeBatch {
                        trades: new_trades,
                        next_from,
                        has_more,
                    });
                }
            }

            return Ok(slice_cached_trades(
                &cached,
                start_idx,
                crate::trades::cache::INTRADAY_MAX_GAP_MS,
                TRADES_PAGE_LIMIT,
            )
            .into());
        }
    }

    if crate::trades::coordinator::COORDINATOR.is_tip_fresh(ticker_info.ticker, from_time) {
        return Ok((Vec::new(), day_end_fallback).into());
    }

    let AggTradesPage {
        trades: new_trades,
        has_more,
    } = fetch_intraday_trades(ticker_info, from_time).await?;
    let next_from = new_trades
        .last()
        .map(|t| t.time.saturating_add(1))
        .unwrap_or(day_end_fallback);

    let now_ms = crate::clock::server_time_ms(Some(ticker_info.exchange()));
    let t = new_trades.last().map(|t| t.time).unwrap_or(from_time);
    if !has_more && t >= now_ms.saturating_sub(120_000) {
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
        if !has_more {
            let _ = flush_intraday_trades_cache(data_path, &ticker_info, target_date);
        }
    }
    Ok(TradeBatch {
        trades: new_trades,
        next_from,
        has_more,
    })
}

pub async fn fetch_trades(
    ticker_info: TickerInfo,
    from_time: u64,
    data_path: PathBuf,
) -> Result<TradeBatch, AdapterError> {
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
        return Ok((Vec::new(), next_day_start).into());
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
        && is_whole_day(&cached, from_date)
    {
        let _ = crate::trades::cache::save_raw_trades_to_cache_async(
            data_path.clone(),
            ticker_info,
            from_date,
            cached.clone(),
        )
        .await;
        return Ok((cached, next_day_start).into());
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
            Ok(trades) => return Ok((trades, next_day_start).into()),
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

/// One page of `aggTrades`, ending on a whole millisecond.
#[derive(Debug, Clone)]
pub struct AggTradesPage {
    pub trades: Vec<Trade>,
    /// The page was full: the exchange has more trades after it.
    pub has_more: bool,
}

type AggTradesSingleFlight = crate::trades::coordinator::SingleFlight<
    (Ticker, u64, Option<u64>),
    Result<AggTradesPage, AdapterError>,
>;

static AGG_TRADES_SINGLE_FLIGHT: LazyLock<AggTradesSingleFlight> =
    LazyLock::new(crate::trades::coordinator::SingleFlight::new);

pub async fn fetch_intraday_trades_raw(
    ticker_info: TickerInfo,
    from: u64,
    to: Option<u64>,
) -> Result<AggTradesPage, AdapterError> {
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
) -> Result<AggTradesPage, AdapterError> {
    let ticker = ticker_info.ticker;
    let (symbol_str, market_type) = ticker.to_full_symbol_and_type();

    let (base_url, weight) = match market_type {
        MarketKind::Spot => (SPOT_DOMAIN.to_string() + "/api/v3/aggTrades", 4),
        MarketKind::LinearPerps => (LINEAR_PERP_DOMAIN.to_string() + "/fapi/v1/aggTrades", 20),
        MarketKind::InversePerps => (INVERSE_PERP_DOMAIN.to_string() + "/dapi/v1/aggTrades", 20),
    };

    let mut url =
        format!("{base_url}?symbol={symbol_str}&limit={TRADES_PAGE_LIMIT}&startTime={from}");
    if let Some(to_time) = to {
        let clamped_to = to_time.min(from.saturating_add(3_600_000 - 1));
        if clamped_to > from {
            url.push_str(&format!("&endTime={clamped_to}"));
        }
    }

    let limiter = limiter_from_market_type(market_type);
    let text = crate::limiter::http_request_with_limiter(&url, limiter, weight, None, None).await?;

    let mut trades: Vec<Trade> = {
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

    let has_more = trim_partial_millisecond(&mut trades, TRADES_PAGE_LIMIT);
    Ok(AggTradesPage { trades, has_more })
}

pub async fn fetch_intraday_trades(
    ticker_info: TickerInfo,
    from: u64,
) -> Result<AggTradesPage, AdapterError> {
    fetch_intraday_trades_raw(ticker_info, from, None).await
}

pub(crate) fn parse_binance_csv_record(
    record: &csv::StringRecord,
    ticker_info: &TickerInfo,
    size_in_quote_ccy: bool,
) -> Option<Trade> {
    let time = record.get(5)?.parse::<u64>().ok()?;
    // Spot archives have been in microseconds since 2025-01-01.
    let time = if time > 100_000_000_000_000 {
        time / 1000
    } else {
        time
    };
    // "true" in futures archives, "True" in spot ones
    let is_sell = record.get(6)?.to_ascii_lowercase().parse::<bool>().ok()?;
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
                            !trades.is_empty()
                                && last_t <= day_end
                                && (starts_near_open || reaches_day_end)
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
            let volume = arr
                .get(5)
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<f32>().ok())
                .unwrap_or(0.0);
            let buy_volume = arr
                .get(9)
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<f32>().ok())
                .unwrap_or(0.0);
            Some(SpotKline {
                time,
                close,
                volume,
                buy_volume,
            })
        })
        .collect();

    Ok(spot_klines)
}

/// Binance spot symbol of the market a ticker trades (BTCUSDT perp, BTCUSD_PERP,
/// BTC-USDT-SWAP, BTC_USDT and Hyperliquid's BTC all map to BTCUSDT).
pub fn perp_to_spot_symbol(ticker: &Ticker) -> Option<String> {
    let (symbol, _) = ticker.to_full_symbol_and_type();
    if matches!(
        ticker.exchange,
        Exchange::BinanceSpot | Exchange::BinanceLinear
    ) {
        return Some(symbol);
    }

    let pair = symbol
        .trim_end_matches("-SWAP")
        .trim_end_matches("_PERP")
        .replace(['-', '_'], "")
        .to_uppercase();
    Some(if pair.ends_with("USDT") || pair.ends_with("USDC") {
        pair
    } else if pair.ends_with("USD") {
        format!("{pair}T")
    } else {
        format!("{pair}USDT")
    })
}

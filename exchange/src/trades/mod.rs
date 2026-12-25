pub mod cache;
pub mod coordinator;

use crate::adapter::{AdapterError, Exchange};
use crate::{TickerInfo, Trade};
use std::path::PathBuf;

/// Trades per REST page on the exchanges that page through history.
pub const TRADES_PAGE_LIMIT: usize = 1000;

/// One answer of an adapter's trade download.
#[derive(Debug, Clone)]
pub struct TradeBatch {
    pub trades: Vec<Trade>,
    /// Where the next request has to start.
    pub next_from: u64,
    /// The source has more trades right after this batch, so it did not reach the market tip.
    pub has_more: bool,
}

impl From<(Vec<Trade>, u64)> for TradeBatch {
    fn from((trades, next_from): (Vec<Trade>, u64)) -> Self {
        Self {
            has_more: trades.len() >= TRADES_PAGE_LIMIT,
            trades,
            next_from,
        }
    }
}

/// Drops the last millisecond of a full page and returns whether the source has more trades.
///
/// Pages are requested by start time, and a full page usually ends in the middle of a
/// millisecond. Continuing from `last.time + 1` would skip the rest of that millisecond, so it
/// is left out here and the next page brings it whole.
pub fn trim_partial_millisecond(trades: &mut Vec<Trade>, page_limit: usize) -> bool {
    if trades.len() < page_limit {
        return false;
    }
    if let Some(last_time) = trades.last().map(|t| t.time) {
        let cut = trades.partition_point(|t| t.time < last_time);
        // A page that is a single millisecond cannot be continued by time; keep what it has.
        if cut > 0 {
            trades.truncate(cut);
        }
    }
    true
}

pub async fn dispatch_fetch_trades(
    ticker_info: TickerInfo,
    from_time: u64,
    data_path: PathBuf,
) -> Result<TradeBatch, AdapterError> {
    let batch = match ticker_info.exchange() {
        Exchange::BinanceSpot | Exchange::BinanceLinear | Exchange::BinanceInverse => {
            return crate::adapter::binance::fetch_trades(ticker_info, from_time, data_path).await;
        }
        Exchange::BybitSpot | Exchange::BybitLinear | Exchange::BybitInverse => {
            crate::adapter::bybit::fetch_trades(ticker_info, from_time, data_path).await
        }
        Exchange::OkexSpot | Exchange::OkexLinear | Exchange::OkexInverse => {
            crate::adapter::okex::fetch_trades(ticker_info, from_time, data_path).await
        }
        Exchange::HyperliquidSpot | Exchange::HyperliquidLinear => {
            crate::adapter::hyperliquid::fetch_trades(ticker_info, from_time, data_path).await
        }
        Exchange::MexcSpot | Exchange::MexcLinear | Exchange::MexcInverse => {
            crate::adapter::mexc::fetch_trades(ticker_info, from_time, data_path).await
        }
        Exchange::CoinbaseSpot => {
            crate::adapter::coinbase::fetch_trades(ticker_info, from_time, data_path).await
        }
    }?;
    Ok(batch.into())
}

pub async fn fetch_trades(
    ticker_info: TickerInfo,
    from_time: u64,
    data_path: PathBuf,
) -> Result<(Vec<Trade>, u64), AdapterError> {
    let today_midnight = crate::clock::today_midnight_ms(Some(ticker_info.exchange()));
    if from_time >= today_midnight {
        coordinator::COORDINATOR
            .fetch_intraday(
                ticker_info,
                from_time,
                data_path,
                today_midnight,
                dispatch_fetch_trades,
            )
            .await
    } else {
        dispatch_fetch_trades(ticker_info, from_time, data_path)
            .await
            .map(|batch| (batch.trades, batch.next_from))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::Price;

    fn tape(times: &[u64]) -> Vec<Trade> {
        times
            .iter()
            .enumerate()
            .map(|(i, &time)| Trade {
                time,
                price: Price::from_f32(100.0 + i as f32),
                qty: 1.0,
                is_sell: false,
            })
            .collect()
    }

    #[test]
    fn test_paging_by_time_does_not_lose_trades_of_a_split_millisecond() {
        let all = tape(&[1, 1, 2, 3, 3, 3, 3, 4, 5, 5, 6]);
        let page_limit = 5;

        let mut collected = Vec::new();
        let mut from = 0u64;
        loop {
            // What an exchange answers to `startTime=from&limit=page_limit`.
            let mut page: Vec<Trade> = all
                .iter()
                .filter(|t| t.time >= from)
                .take(page_limit)
                .copied()
                .collect();
            let has_more = trim_partial_millisecond(&mut page, page_limit);
            from = page.last().unwrap().time + 1;
            collected.extend(page);
            if !has_more {
                break;
            }
        }

        assert_eq!(collected.len(), all.len());
        assert!(
            collected
                .iter()
                .zip(&all)
                .all(|(a, b)| a.time == b.time && a.price == b.price)
        );
    }

    #[test]
    fn test_trim_keeps_short_pages_and_single_millisecond_pages() {
        let mut short = tape(&[1, 2, 2]);
        assert!(!trim_partial_millisecond(&mut short, 5));
        assert_eq!(short.len(), 3);

        let mut one_ms = tape(&[7, 7, 7]);
        assert!(trim_partial_millisecond(&mut one_ms, 3));
        assert_eq!(one_ms.len(), 3);
    }
}

use exchange::adapter::{AdapterError, StreamKind};
use exchange::{TickerInfo, Trade};
use iced::task::{Straw, sipper};
use std::path::PathBuf;
use std::sync::RwLock;
use uuid::Uuid;

use crate::connector::client::ServerClient;
pub use data::TradeFetchMode;
pub use exchange::fetcher::{
    FetchRange, FetchRequests, FetchSpec, FetchedData, InfoKind, ReqError, RequestHandler,
};

static TRADE_FETCH_MODE: RwLock<TradeFetchMode> = RwLock::new(TradeFetchMode::Off);
static SERVER_CLIENT: RwLock<Option<ServerClient>> = RwLock::new(None);

/// Maximum trades to request per Arrow IPC call to server.
pub const ARROW_LIMIT: usize = 400_000;

/// Override the global trade-fetch mode at runtime.
pub fn set_trade_fetch_mode(mode: TradeFetchMode) {
    if let Ok(mut guard) = TRADE_FETCH_MODE.write() {
        *guard = mode;
    } else {
        log::error!("Trade fetch mode lock poisoned — resetting to Off");
    }
}

/// Return the current global trade-fetch mode.
pub fn trade_fetch_mode() -> TradeFetchMode {
    TRADE_FETCH_MODE
        .read()
        .map(|g| g.clone())
        .unwrap_or(TradeFetchMode::Off)
}

/// Returns `true` when a trade-fetch source (server or exchange API) is active.
pub fn is_trade_fetch_enabled() -> bool {
    trade_fetch_mode() != TradeFetchMode::Off
}

/// Set active server client for Arrow IPC trade streaming.
pub fn set_server_client(client: Option<ServerClient>) {
    if let Ok(mut guard) = SERVER_CLIENT.write() {
        *guard = client;
    } else {
        log::error!("Server client lock poisoned");
    }
}

/// Retrieve active server client.
pub fn active_server_client() -> Option<ServerClient> {
    SERVER_CLIENT.read().ok().and_then(|g| g.clone())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FetchTaskStatus {
    Loading(InfoKind),
    Completed,
}

#[derive(Debug, Clone)]
pub enum FetchUpdate {
    Status {
        pane_id: Uuid,
        status: FetchTaskStatus,
    },
    Data {
        layout_id: Uuid,
        pane_id: Uuid,
        stream: StreamKind,
        data: FetchedData,
    },
    Error {
        pane_id: Uuid,
        error: String,
        req_id: Option<Uuid>,
    },
}

/// What one answered page says about the requested range.
#[derive(Debug, PartialEq, Eq)]
struct PageOutcome {
    /// The source was read up to here.
    covered_until: u64,
    /// Nothing more to ask for.
    is_last: bool,
}

/// `last_received` is the newest trade of the page, `next_from` where the adapter wants to
/// continue.
fn page_outcome(
    cursor: u64,
    to_time: u64,
    now_ms: u64,
    last_received: Option<u64>,
    next_from: u64,
) -> PageOutcome {
    let tip = now_ms.saturating_sub(120_000);
    let reached_tip = last_received.is_none() && (cursor >= tip || next_from >= tip);
    let passed_range = last_received.is_some_and(|t| t >= to_time) || next_from >= to_time;

    if reached_tip || passed_range {
        PageOutcome {
            covered_until: to_time.min(now_ms),
            is_last: true,
        }
    } else {
        PageOutcome {
            covered_until: next_from,
            is_last: next_from <= cursor,
        }
    }
}

/// Fetch trades from the configured source using a single forward-paging
/// loop (oldest → newest).
///
/// When `server` is `Some`, historical trades are streamed over the Apache
/// Arrow IPC endpoint (`GET /trades.arrow`) in batches up to `ARROW_LIMIT`.
/// When `server` is `None`, falls back to direct exchange adapters.
///
/// Returns the time up to which the source was read. Everything before it that did not
/// arrive does not exist, so a candle whose last trade came long before its close still counts
/// as complete. Without a single trade nothing is claimed: the source may lack this history.
pub fn fetch_trades_paged(
    server: Option<ServerClient>,
    ticker_info: TickerInfo,
    from_time: u64,
    to_time: u64,
    data_path: PathBuf,
) -> impl Straw<u64, Vec<Trade>, AdapterError> {
    sipper(async move |mut progress| {
        let mut cursor = from_time;
        let mut covered_until = from_time;
        let mut received_any = false;

        if server.is_none() && exchange::clock::is_sync_needed(ticker_info.exchange(), 60_000) {
            let _ = exchange::clock::ping_server_time(ticker_info.exchange()).await;
        }

        while cursor < to_time {
            let prev_cursor = cursor;

            if let Some(ref client) = server {
                let parsed = client
                    .fetch_trades_arrow(ticker_info, cursor, to_time, ARROW_LIMIT)
                    .await?;

                let is_empty = parsed.raw_row_count == 0;
                if !is_empty && let Some(last_ts) = parsed.last_ts {
                    // The server may run behind the market: only claim what it returned.
                    received_any = true;
                    covered_until = covered_until.max(last_ts);
                    cursor = last_ts.saturating_add(1);
                }
                if !parsed.trades.is_empty() {
                    progress.send(parsed.trades).await;
                }
                if is_empty {
                    break;
                }
            } else {
                let (mut batch, next_trade_t) =
                    match exchange::trades::fetch_trades(ticker_info, cursor, data_path.clone())
                        .await
                    {
                        Ok(res) => res,
                        Err(err) => return Err(err),
                    };

                let batch_len = batch.len();
                let now_ms = exchange::clock::server_time_ms(Some(ticker_info.exchange()));
                let last_received = batch.iter().map(|t| t.time).max();
                let outcome = page_outcome(cursor, to_time, now_ms, last_received, next_trade_t);
                covered_until = covered_until.max(outcome.covered_until);

                batch.retain(|t| t.time < to_time);

                if !batch.is_empty() {
                    received_any = true;
                    progress.send(batch).await;
                }

                if outcome.is_last {
                    break;
                }

                let sleep_ms = match ticker_info.exchange() {
                    exchange::Exchange::OkexSpot
                    | exchange::Exchange::OkexLinear
                    | exchange::Exchange::OkexInverse => 200,
                    exchange::Exchange::BybitSpot
                    | exchange::Exchange::BybitLinear
                    | exchange::Exchange::BybitInverse => 100,
                    _ => 50,
                };

                if (100..=2000).contains(&batch_len) {
                    tokio::time::sleep(std::time::Duration::from_millis(sleep_ms)).await;
                } else if batch_len == 0 {
                    tokio::task::yield_now().await;
                }

                cursor = next_trade_t;
            }

            if cursor <= prev_cursor {
                log::error!(
                    "paging cursor did not advance past {prev_cursor:?} despite a non-empty response; \
                     aborting to avoid an infinite loop (source may be malformed)"
                );
                return Err(AdapterError::ParseError(
                    "Source may be malformed. Check logs for details.".to_string(),
                ));
            }
        }

        Ok(if received_any {
            covered_until
        } else {
            from_time
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ex17_trade_fetch_mode_runtime_toggle() {
        set_trade_fetch_mode(TradeFetchMode::Off);
        assert!(!is_trade_fetch_enabled());
        assert_eq!(trade_fetch_mode(), TradeFetchMode::Off);

        set_trade_fetch_mode(TradeFetchMode::Server);
        assert!(is_trade_fetch_enabled());
        assert_eq!(trade_fetch_mode(), TradeFetchMode::Server);

        set_trade_fetch_mode(TradeFetchMode::Exchange);
        assert!(is_trade_fetch_enabled());
        assert_eq!(trade_fetch_mode(), TradeFetchMode::Exchange);

        // Reset to Off
        set_trade_fetch_mode(TradeFetchMode::Off);
    }

    #[test]
    fn test_quiet_candle_is_covered_to_its_end() {
        let (from, to, now) = (600_000, 660_000, 10_000_000);
        // The minute's last trade came 25 s before its close, the next one minutes later.
        assert_eq!(
            page_outcome(from, to, now, Some(900_000), 900_001),
            PageOutcome {
                covered_until: to,
                is_last: true
            }
        );
        // A page that ends inside the range is read up to where the next one starts.
        assert_eq!(
            page_outcome(from, to, now, Some(635_000), 635_001),
            PageOutcome {
                covered_until: 635_001,
                is_last: false
            }
        );
    }

    #[test]
    fn test_market_tip_covers_only_the_past() {
        let now = 10_000_000;
        assert_eq!(
            page_outcome(now - 5_000, now + 55_000, now, None, now + 55_000),
            PageOutcome {
                covered_until: now,
                is_last: true
            }
        );
        // A source that does not advance ends the download without claiming anything.
        assert_eq!(
            page_outcome(1_000, 5_000, now, Some(1_000), 1_000),
            PageOutcome {
                covered_until: 1_000,
                is_last: true
            }
        );
    }
}

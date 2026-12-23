use crate::adapter::StreamKind;
use crate::{FundingRate, Kline, NetOiDataPoint, OpenInterest, SpotKline, Trade};

use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use uuid::Uuid;

pub const DEFAULT_TRADE_HISTORY_LOOKBACK_DAYS: u32 = 90;
static TRADE_FETCH_ENABLED: AtomicBool = AtomicBool::new(false);
static TRADE_HISTORY_LOOKBACK_DAYS: AtomicU32 = AtomicU32::new(DEFAULT_TRADE_HISTORY_LOOKBACK_DAYS);

pub fn toggle_trade_fetch(value: bool) {
    TRADE_FETCH_ENABLED.store(value, Ordering::Relaxed);
}

pub fn is_trade_fetch_enabled() -> bool {
    TRADE_FETCH_ENABLED.load(Ordering::Relaxed)
}

pub fn set_trade_history_lookback_days(days: u32) {
    TRADE_HISTORY_LOOKBACK_DAYS.store(days.max(1), Ordering::Relaxed);
}

pub fn trade_history_lookback_days() -> u32 {
    TRADE_HISTORY_LOOKBACK_DAYS.load(Ordering::Relaxed)
}

#[derive(Debug, Clone)]
pub enum FetchedData {
    Trades {
        batch: Vec<Trade>,
        until_time: u64,
    },
    Klines {
        data: Vec<Kline>,
        req_id: Option<uuid::Uuid>,
    },
    OI {
        data: Vec<OpenInterest>,
        req_id: Option<uuid::Uuid>,
    },
    FundingRates {
        data: Vec<FundingRate>,
        req_id: Option<uuid::Uuid>,
    },
    SpotKlines {
        data: Vec<SpotKline>,
        req_id: Option<uuid::Uuid>,
    },
    NetOiData {
        data: Vec<NetOiDataPoint>,
        req_id: Option<uuid::Uuid>,
    },
}

#[derive(thiserror::Error, Debug, Clone)]
pub enum ReqError {
    #[error("Request overlaps with an existing request")]
    Overlaps,
}

/// How long a completed request is not repeated.
const COMPLETED_COOLDOWN_MS: u64 = 30_000;
/// A request without an answer for this long is considered lost (its pane or layout was
/// switched away, the download was aborted) and may be sent again.
const PENDING_TIMEOUT_MS: u64 = 120_000;
/// Failed requests are remembered this long, so repeated failures keep backing off.
const FAILED_MEMORY_MS: u64 = 600_000;

/// Pause before a request that failed `attempts` times in a row is sent again.
fn retry_delay_ms(attempts: u32) -> u64 {
    const BASE_MS: u64 = 5_000;
    const MAX_MS: u64 = 60_000;
    BASE_MS
        .saturating_mul(1 << attempts.saturating_sub(1).min(8))
        .min(MAX_MS)
}

fn now_ms() -> u64 {
    chrono::Utc::now().timestamp_millis().max(0) as u64
}

#[derive(PartialEq, Debug, Clone, Copy)]
enum RequestStatus {
    /// Sent at `since`; the same request had failed `attempts` times before.
    Pending {
        since: u64,
        attempts: u32,
    },
    Completed(u64),
    Failed {
        at: u64,
        attempts: u32,
    },
}

pub struct RequestHandler {
    requests: HashMap<Uuid, FetchRequest>,
}

impl RequestHandler {
    pub fn new() -> Self {
        RequestHandler {
            requests: HashMap::new(),
        }
    }

    /// Forget completed requests older than `max_age_ms` and failures nobody retried.
    fn prune_old_requests(&mut self, max_age_ms: u64, now: u64) {
        self.requests.retain(|_, req| match req.status {
            RequestStatus::Pending { .. } => true,
            RequestStatus::Completed(ts) => now.saturating_sub(ts) <= max_age_ms,
            RequestStatus::Failed { at, .. } => now.saturating_sub(at) <= FAILED_MEMORY_MS,
        });
    }

    /// Registers a request and returns its id if it should be sent now.
    ///
    /// `Ok(None)` means the same request was answered or failed recently: completed requests
    /// are repeated after a cooldown (the source may have newer data), failed ones after a
    /// pause that grows with every failure.
    pub fn add_request(&mut self, fetch: FetchRange) -> Result<Option<Uuid>, ReqError> {
        self.add_request_at(fetch, now_ms())
    }

    fn add_request_at(&mut self, fetch: FetchRange, now: u64) -> Result<Option<Uuid>, ReqError> {
        self.prune_old_requests(60_000, now);
        let request = FetchRequest::new(fetch, now);

        let Some((&id, existing)) = self
            .requests
            .iter_mut()
            .find(|(_, req)| req.same_with(&request))
        else {
            let id = Uuid::new_v4();
            self.requests.insert(id, request);
            return Ok(Some(id));
        };

        let attempts = match existing.status {
            RequestStatus::Pending { since, attempts } => {
                if now.saturating_sub(since) <= PENDING_TIMEOUT_MS {
                    return Err(ReqError::Overlaps);
                }
                attempts
            }
            RequestStatus::Completed(ts) => {
                if now.saturating_sub(ts) <= COMPLETED_COOLDOWN_MS {
                    return Ok(None);
                }
                0
            }
            RequestStatus::Failed { at, attempts } => {
                if now.saturating_sub(at) < retry_delay_ms(attempts) {
                    return Ok(None);
                }
                attempts
            }
        };

        existing.status = RequestStatus::Pending {
            since: now,
            attempts,
        };
        Ok(Some(id))
    }

    pub fn mark_completed(&mut self, id: Uuid) {
        if let Some(request) = self.requests.get_mut(&id) {
            request.status = RequestStatus::Completed(now_ms());
        } else {
            log::warn!("Request not found: {:?}", id);
        }
    }

    pub fn mark_failed(&mut self, id: Uuid, error: String) {
        self.mark_failed_at(id, &error, now_ms());
    }

    fn mark_failed_at(&mut self, id: Uuid, error: &str, now: u64) {
        if let Some(request) = self.requests.get_mut(&id) {
            let attempts = match request.status {
                RequestStatus::Pending { attempts, .. }
                | RequestStatus::Failed { attempts, .. } => attempts.saturating_add(1),
                RequestStatus::Completed(_) => 1,
            };
            log::debug!(
                "Request {:?} failed ({attempts} in a row): {error}",
                request.fetch_type
            );
            request.status = RequestStatus::Failed { at: now, attempts };
        } else {
            log::warn!("Request not found: {:?}", id);
        }
    }

    /// Forget trade downloads that were aborted before they could answer.
    pub fn forget_pending_trades(&mut self) {
        self.requests.retain(|_, req| {
            !(matches!(req.fetch_type, FetchRange::Trades(..))
                && matches!(req.status, RequestStatus::Pending { .. }))
        });
    }
}

impl Default for RequestHandler {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(PartialEq, Debug, Clone, Copy)]
pub enum FetchRange {
    Kline(u64, u64),
    OpenInterest(u64, u64),
    Trades(u64, u64),
    FundingRate(u64, u64),
    SpotKline(u64, u64),
    /// Net OI data fetch with days and interval parameters
    NetOiData {
        days: u16,
        interval: NetOiInterval,
    },
}

/// Interval for Net OI data API
#[derive(PartialEq, Debug, Clone, Copy)]
pub enum NetOiInterval {
    M15,
    M30,
    H1,
    H2,
    H4,
    D1,
}

impl NetOiInterval {
    pub fn as_str(&self) -> &'static str {
        match self {
            NetOiInterval::M15 => "15m",
            NetOiInterval::M30 => "30m",
            NetOiInterval::H1 => "1h",
            NetOiInterval::H2 => "2h",
            NetOiInterval::H4 => "4h",
            NetOiInterval::D1 => "1d",
        }
    }

    pub fn from_timeframe(tf: crate::Timeframe) -> Option<Self> {
        match tf {
            crate::Timeframe::M15 => Some(NetOiInterval::M15),
            crate::Timeframe::M30 => Some(NetOiInterval::M30),
            crate::Timeframe::H1 => Some(NetOiInterval::H1),
            crate::Timeframe::H2 => Some(NetOiInterval::H2),
            crate::Timeframe::H4 => Some(NetOiInterval::H4),
            crate::Timeframe::D1 => Some(NetOiInterval::D1),
            _ => None,
        }
    }
}

#[derive(PartialEq, Debug)]
struct FetchRequest {
    fetch_type: FetchRange,
    status: RequestStatus,
}

impl FetchRequest {
    fn new(fetch_type: FetchRange, now: u64) -> Self {
        FetchRequest {
            fetch_type,
            status: RequestStatus::Pending {
                since: now,
                attempts: 0,
            },
        }
    }

    fn same_with(&self, other: &FetchRequest) -> bool {
        self.fetch_type == other.fetch_type
    }
}

pub struct FetchSpec {
    pub req_id: uuid::Uuid,
    pub fetch: FetchRange,
    pub stream: Option<StreamKind>,
}

impl From<(uuid::Uuid, FetchRange, Option<StreamKind>)> for FetchSpec {
    fn from(t: (uuid::Uuid, FetchRange, Option<StreamKind>)) -> Self {
        FetchSpec {
            req_id: t.0,
            fetch: t.1,
            stream: t.2,
        }
    }
}

pub type FetchRequests = SmallVec<[FetchSpec; 1]>;

impl std::fmt::Debug for FetchSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FetchSpec")
            .field("req_id", &self.req_id)
            .field("fetch", &self.fetch)
            .field("stream", &self.stream)
            .finish()
    }
}

impl Clone for FetchSpec {
    fn clone(&self) -> Self {
        FetchSpec {
            req_id: self.req_id,
            fetch: self.fetch,
            stream: self.stream,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InfoKind {
    FetchingKlines,
    FetchingTrades(usize),
    FetchingOI,
    FetchingMarketPulse,
    FetchingNetOi,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_trade_history_lookback_days_getter_and_setter() {
        set_trade_history_lookback_days(180);
        assert_eq!(trade_history_lookback_days(), 180);

        set_trade_history_lookback_days(365);
        assert_eq!(trade_history_lookback_days(), 365);

        // Minimum boundary clamped to 1
        set_trade_history_lookback_days(0);
        assert_eq!(trade_history_lookback_days(), 1);

        // Restore default
        set_trade_history_lookback_days(DEFAULT_TRADE_HISTORY_LOOKBACK_DAYS);
        assert_eq!(
            trade_history_lookback_days(),
            DEFAULT_TRADE_HISTORY_LOOKBACK_DAYS
        );
    }

    const RANGE: FetchRange = FetchRange::Kline(1_000, 2_000);

    #[test]
    fn test_failed_request_is_retried_with_growing_pauses() {
        let mut handler = RequestHandler::new();
        let mut now = 1_000_000;
        let id = handler.add_request_at(RANGE, now).unwrap().unwrap();
        assert!(matches!(
            handler.add_request_at(RANGE, now + 1_000),
            Err(ReqError::Overlaps)
        ));

        for pause in [5_000, 10_000, 20_000, 40_000, 60_000, 60_000] {
            handler.mark_failed_at(id, "offline", now);
            assert!(matches!(
                handler.add_request_at(RANGE, now + pause - 1),
                Ok(None)
            ));
            now += pause;
            assert_eq!(handler.add_request_at(RANGE, now).unwrap(), Some(id));
        }
    }

    #[test]
    fn test_repeated_request_is_sent_once_until_answered() {
        let mut handler = RequestHandler::new();
        let id = handler.add_request(RANGE).unwrap().unwrap();
        handler.mark_completed(id);
        let later = now_ms() + COMPLETED_COOLDOWN_MS + 1_000;

        assert!(matches!(handler.add_request(RANGE), Ok(None)));
        assert_eq!(handler.add_request_at(RANGE, later).unwrap(), Some(id));
        assert!(matches!(
            handler.add_request_at(RANGE, later + 1_000),
            Err(ReqError::Overlaps)
        ));
    }

    #[test]
    fn test_lost_request_expires() {
        let mut handler = RequestHandler::new();
        let id = handler.add_request_at(RANGE, 0).unwrap().unwrap();
        assert!(handler.add_request_at(RANGE, PENDING_TIMEOUT_MS).is_err());
        assert_eq!(
            handler
                .add_request_at(RANGE, PENDING_TIMEOUT_MS + 1)
                .unwrap(),
            Some(id)
        );
    }

    #[test]
    fn test_aborted_trade_download_can_start_again() {
        let mut handler = RequestHandler::new();
        let trades = FetchRange::Trades(1_000, 2_000);
        handler.add_request(trades).unwrap().unwrap();
        handler.add_request(RANGE).unwrap().unwrap();
        assert!(handler.add_request(trades).is_err());

        handler.forget_pending_trades();
        assert!(matches!(handler.add_request(trades), Ok(Some(_))));
        assert!(handler.add_request(RANGE).is_err());
    }
}

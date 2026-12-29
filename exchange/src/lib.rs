pub mod adapter;
pub mod clock;
pub mod connect;
pub mod depth;
pub mod fetcher;
mod limiter;
pub mod liquidation;
pub mod trades;
pub mod util;

pub use crate::util::{ContractSize, MinQtySize, MinTicksize, Price, PriceStep, UnixMs};
pub use adapter::{
    Event, Exchange, ExchangeInclusive, ImportCredentials, ImportExchangeKind, ImportTradeSide,
    ImportedTrade, RawFill, Venue, fetch_exchange_trades, reconstruct_trades_fifo,
};
use adapter::{MarketKind, StreamKind};

pub mod unit {
    pub use crate::util::{ContractSize, MinQtySize, MinTicksize, Price, PriceStep, UnixMs};
    pub use crate::{SizeUnit, volume_size_unit};
}

use rustc_hash::FxHashMap;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{LazyLock, PoisonError, RwLock};
use std::{fmt, hash::Hash};

/// Unit for displaying volume/quantity size values.
///
/// - `Base`: Display in base asset units (e.g., BTC for BTCUSDT)
/// - `Quote`: Display in quote currency value (e.g., USD/USDT equivalent)
///
/// Note: Only applies to linear perpetuals and spot markets.
/// Inverse perpetuals always display in USD regardless of this setting.
#[repr(u8)]
#[derive(Default, Copy, Clone, Debug, Eq, PartialEq, Hash, Deserialize, Serialize)]
pub enum SizeUnit {
    #[default]
    Base = 0,
    Quote = 1,
}

/// What the exchanges say about their tickers, for code that makes up the ticker of another
/// exchange and needs more than its name.
static KNOWN_TICKERS: LazyLock<RwLock<FxHashMap<Ticker, TickerInfo>>> =
    LazyLock::new(RwLock::default);

/// Keeps the tickers of an exchange for `known_ticker_info`.
pub fn remember_ticker_info(info: impl IntoIterator<Item = TickerInfo>) {
    let mut known = KNOWN_TICKERS
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    known.extend(info.into_iter().map(|info| (info.ticker, info)));
}

pub fn known_ticker_info(ticker: &Ticker) -> Option<TickerInfo> {
    let known = KNOWN_TICKERS.read().unwrap_or_else(PoisonError::into_inner);
    known.get(ticker).copied()
}

static SIZE_CALC_UNIT: AtomicU8 = AtomicU8::new(SizeUnit::Base as u8);

pub fn set_preferred_currency(v: SizeUnit) {
    if v != volume_size_unit() {
        // the trades waiting to be written are in the unit used until now
        let _ = trades::cache::flush_all_intraday_trades_cache();
    }
    SIZE_CALC_UNIT.store(v as u8, Ordering::Relaxed);
}

pub fn volume_size_unit() -> SizeUnit {
    match SIZE_CALC_UNIT.load(Ordering::Relaxed) {
        0 => SizeUnit::Base,
        1 => SizeUnit::Quote,
        _ => SizeUnit::default(),
    }
}

/// Desired frequency for orderbook depth updates.
///
/// Maps user-selected update intervals to exchange-specific depth levels.
/// Used for some exchanges that determine push frequency based on subscribed depth level
/// (e.g., Bybit pushes every 300ms for 1000-level depth, 100ms for 200-level).
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize, PartialOrd, Ord,
)]
pub enum PushFrequency {
    #[default]
    ServerDefault,
    Custom(Timeframe),
}

impl std::fmt::Display for PushFrequency {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PushFrequency::ServerDefault => write!(f, "Server Default"),
            PushFrequency::Custom(tf) => write!(f, "{}", tf),
        }
    }
}

impl std::fmt::Display for Timeframe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            match self {
                Timeframe::MS100 => "100ms",
                Timeframe::MS200 => "200ms",
                Timeframe::MS300 => "300ms",
                Timeframe::MS500 => "500ms",
                Timeframe::MS1000 => "1s",
                Timeframe::M1 => "1m",
                Timeframe::M3 => "3m",
                Timeframe::M5 => "5m",
                Timeframe::M15 => "15m",
                Timeframe::M30 => "30m",
                Timeframe::H1 => "1h",
                Timeframe::H2 => "2h",
                Timeframe::H4 => "4h",
                Timeframe::H12 => "12h",
                Timeframe::D1 => "1d",
                Timeframe::W1 => "1w",
                Timeframe::MN1 => "1M",
            }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize, PartialOrd, Ord)]
pub enum Timeframe {
    MS100,
    MS200,
    MS300,
    MS500,
    MS1000,
    M1,
    M3,
    M5,
    M15,
    M30,
    H1,
    H2,
    H4,
    H12,
    D1,
    #[serde(alias = "1w", alias = "1W")]
    W1,
    #[serde(alias = "1M", alias = "1mo", alias = "1Month", alias = "Month1")]
    MN1,
}

impl Timeframe {
    pub const KLINE: [Timeframe; 12] = [
        Timeframe::M1,
        Timeframe::M3,
        Timeframe::M5,
        Timeframe::M15,
        Timeframe::M30,
        Timeframe::H1,
        Timeframe::H2,
        Timeframe::H4,
        Timeframe::H12,
        Timeframe::D1,
        Timeframe::W1,
        Timeframe::MN1,
    ];

    pub const HEATMAP: [Timeframe; 5] = [
        Timeframe::MS100,
        Timeframe::MS200,
        Timeframe::MS300,
        Timeframe::MS500,
        Timeframe::MS1000,
    ];

    /// Returns duration in minutes. For subminute timeframes (`MS100`..`MS1000`), returns 0.
    pub fn to_minutes(self) -> u16 {
        match self {
            Timeframe::M1 => 1,
            Timeframe::M3 => 3,
            Timeframe::M5 => 5,
            Timeframe::M15 => 15,
            Timeframe::M30 => 30,
            Timeframe::H1 => 60,
            Timeframe::H2 => 120,
            Timeframe::H4 => 240,
            Timeframe::H12 => 720,
            Timeframe::D1 => 1440,
            Timeframe::W1 => 10080,
            Timeframe::MN1 => 43200,
            Timeframe::MS100
            | Timeframe::MS200
            | Timeframe::MS300
            | Timeframe::MS500
            | Timeframe::MS1000 => 0,
        }
    }

    /// Returns duration in minutes if the timeframe is at least 1 minute, or `None` for subminute timeframes.
    pub fn try_to_minutes(self) -> Option<u16> {
        match self {
            Timeframe::MS100
            | Timeframe::MS200
            | Timeframe::MS300
            | Timeframe::MS500
            | Timeframe::MS1000 => None,
            _ => Some(self.to_minutes()),
        }
    }

    pub fn to_milliseconds(self) -> u64 {
        match self {
            Timeframe::MS100 => 100,
            Timeframe::MS200 => 200,
            Timeframe::MS300 => 300,
            Timeframe::MS500 => 500,
            Timeframe::MS1000 => 1_000,
            _ => {
                let minutes = self.to_minutes();
                u64::from(minutes) * 60_000
            }
        }
    }

    /// Returns the calendar-aligned starting timestamp (UTC) for the candle bucket containing `timestamp_ms`.
    /// - For `W1`: aligns to Monday 00:00:00.000 UTC via `chrono::Datelike`.
    /// - For `MN1`: aligns to 1st day of the calendar month 00:00:00.000 UTC.
    /// - For intraday/daily: aligns to uniform integer multiples of duration.
    pub fn bucket_start(self, timestamp_ms: u64) -> u64 {
        match self {
            Timeframe::W1 => {
                if let Some(dt) = chrono::DateTime::from_timestamp_millis(timestamp_ms as i64) {
                    use chrono::Datelike;
                    let naive_date = dt.date_naive();
                    let days_from_monday = naive_date.weekday().num_days_from_monday();
                    let monday_date = naive_date - chrono::Duration::days(days_from_monday as i64);
                    monday_date
                        .and_hms_opt(0, 0, 0)
                        .and_then(|t| t.and_utc().timestamp_millis().try_into().ok())
                        .unwrap_or(0)
                } else {
                    let aggr = self.to_milliseconds().max(1);
                    (timestamp_ms / aggr) * aggr
                }
            }
            Timeframe::MN1 => {
                if let Some(dt) = chrono::DateTime::from_timestamp_millis(timestamp_ms as i64) {
                    use chrono::Datelike;
                    let naive_date = dt.date_naive();
                    let first_of_month = naive_date.with_day(1).unwrap_or(naive_date);
                    first_of_month
                        .and_hms_opt(0, 0, 0)
                        .and_then(|t| t.and_utc().timestamp_millis().try_into().ok())
                        .unwrap_or(0)
                } else {
                    let aggr = self.to_milliseconds().max(1);
                    (timestamp_ms / aggr) * aggr
                }
            }
            _ => {
                let aggr = self.to_milliseconds().max(1);
                (timestamp_ms / aggr) * aggr
            }
        }
    }

    /// Returns the calendar-aligned timestamp of the next candle bucket after `bucket_start_ms`.
    pub fn next_bucket_start(self, bucket_start_ms: u64) -> u64 {
        match self {
            Timeframe::W1 => bucket_start_ms.saturating_add(7 * 86_400_000),
            Timeframe::MN1 => {
                if let Some(dt) = chrono::DateTime::from_timestamp_millis(bucket_start_ms as i64) {
                    use chrono::Datelike;
                    let year = dt.year();
                    let month = dt.month();
                    let (next_year, next_month) = if month == 12 {
                        (year + 1, 1)
                    } else {
                        (year, month + 1)
                    };
                    chrono::NaiveDate::from_ymd_opt(next_year, next_month, 1)
                        .and_then(|d| d.and_hms_opt(0, 0, 0))
                        .and_then(|t| t.and_utc().timestamp_millis().try_into().ok())
                        .unwrap_or_else(|| bucket_start_ms.saturating_add(self.to_milliseconds()))
                } else {
                    bucket_start_ms.saturating_add(self.to_milliseconds())
                }
            }
            _ => {
                let aggr = self.to_milliseconds().max(1);
                bucket_start_ms.saturating_add(aggr)
            }
        }
    }

    /// Returns the calendar-aligned timestamp of the previous candle bucket before `bucket_start_ms`.
    pub fn prev_bucket_start(self, bucket_start_ms: u64) -> u64 {
        match self {
            Timeframe::W1 => bucket_start_ms.saturating_sub(7 * 86_400_000),
            Timeframe::MN1 => {
                if let Some(dt) = chrono::DateTime::from_timestamp_millis(bucket_start_ms as i64) {
                    use chrono::Datelike;
                    let year = dt.year();
                    let month = dt.month();
                    let (prev_year, prev_month) = if month == 1 {
                        (year - 1, 12)
                    } else {
                        (year, month - 1)
                    };
                    chrono::NaiveDate::from_ymd_opt(prev_year, prev_month, 1)
                        .and_then(|d| d.and_hms_opt(0, 0, 0))
                        .and_then(|t| t.and_utc().timestamp_millis().try_into().ok())
                        .unwrap_or_else(|| bucket_start_ms.saturating_sub(self.to_milliseconds()))
                } else {
                    bucket_start_ms.saturating_sub(self.to_milliseconds())
                }
            }
            _ => {
                let aggr = self.to_milliseconds().max(1);
                bucket_start_ms.saturating_sub(aggr)
            }
        }
    }

    /// Returns the exact duration in milliseconds of the candle starting at `bucket_start_ms`.
    /// For `MN1`, this accounts for February (28/29 days) and 30/31-day months.
    pub fn candle_duration_ms(self, bucket_start_ms: u64) -> u64 {
        match self {
            Timeframe::MN1 => self
                .next_bucket_start(bucket_start_ms)
                .saturating_sub(bucket_start_ms),
            _ => self.to_milliseconds().max(1),
        }
    }
}

impl From<Timeframe> for f32 {
    fn from(timeframe: Timeframe) -> f32 {
        timeframe.to_milliseconds() as f32
    }
}

impl From<Timeframe> for u64 {
    fn from(timeframe: Timeframe) -> u64 {
        timeframe.to_milliseconds()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidTimeframe(pub u64);

impl fmt::Display for InvalidTimeframe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Invalid milliseconds value for Timeframe: {}", self.0)
    }
}

impl std::error::Error for InvalidTimeframe {}

/// Serializable version of `(Exchange, Ticker)` tuples that is used for keys in maps
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SerTicker {
    pub exchange: Exchange,
    pub ticker: Ticker,
}

impl SerTicker {
    pub fn new(exchange: Exchange, ticker_str: &str) -> Self {
        let ticker = Ticker::new(ticker_str, exchange);
        Self { exchange, ticker }
    }

    pub fn from_parts(ticker: Ticker) -> Self {
        Self {
            exchange: ticker.exchange,
            ticker,
        }
    }

    fn exchange_to_string(exchange: Exchange) -> &'static str {
        match exchange {
            Exchange::BinanceLinear => "BinanceLinear",
            Exchange::BinanceInverse => "BinanceInverse",
            Exchange::BinanceSpot => "BinanceSpot",
            Exchange::BybitLinear => "BybitLinear",
            Exchange::BybitInverse => "BybitInverse",
            Exchange::BybitSpot => "BybitSpot",
            Exchange::HyperliquidLinear => "HyperliquidLinear",
            Exchange::HyperliquidSpot => "HyperliquidSpot",
            Exchange::OkexLinear => "OkexLinear",
            Exchange::OkexInverse => "OkexInverse",
            Exchange::OkexSpot => "OkexSpot",
            Exchange::MexcLinear => "MexcLinear",
            Exchange::MexcInverse => "MexcInverse",
            Exchange::MexcSpot => "MexcSpot",
            Exchange::CoinbaseSpot => "CoinbaseSpot",
        }
    }

    fn string_to_exchange(s: &str) -> Result<Exchange, String> {
        match s {
            "BinanceLinear" => Ok(Exchange::BinanceLinear),
            "BinanceInverse" => Ok(Exchange::BinanceInverse),
            "BinanceSpot" => Ok(Exchange::BinanceSpot),
            "BybitLinear" => Ok(Exchange::BybitLinear),
            "BybitInverse" => Ok(Exchange::BybitInverse),
            "BybitSpot" => Ok(Exchange::BybitSpot),
            "HyperliquidLinear" => Ok(Exchange::HyperliquidLinear),
            "HyperliquidSpot" => Ok(Exchange::HyperliquidSpot),
            "OkexLinear" => Ok(Exchange::OkexLinear),
            "OkexInverse" => Ok(Exchange::OkexInverse),
            "OkexSpot" => Ok(Exchange::OkexSpot),
            "MexcLinear" => Ok(Exchange::MexcLinear),
            "MexcInverse" => Ok(Exchange::MexcInverse),
            "MexcSpot" => Ok(Exchange::MexcSpot),
            "CoinbaseSpot" => Ok(Exchange::CoinbaseSpot),
            _ => Err(format!("Unknown exchange: {}", s)),
        }
    }
}

impl Serialize for SerTicker {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let (ticker_str, _) = self.ticker.to_full_symbol_and_type();
        let exchange_str = Self::exchange_to_string(self.exchange);
        let combined = format!("{}:{}", exchange_str, ticker_str);
        serializer.serialize_str(&combined)
    }
}

impl<'de> Deserialize<'de> for SerTicker {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        let (exchange_str, ticker_str) = s
            .split_once(':')
            .ok_or_else(|| serde::de::Error::custom("expected 'Exchange:Ticker'"))?;

        let exchange = Self::string_to_exchange(exchange_str).map_err(serde::de::Error::custom)?;
        let ticker = Ticker::new(ticker_str, exchange);

        Ok(SerTicker { exchange, ticker })
    }
}

impl fmt::Display for SerTicker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (ticker_str, _) = self.ticker.to_full_symbol_and_type();
        let exchange_str = Self::exchange_to_string(self.exchange);
        write!(f, "{}:{}", exchange_str, ticker_str)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ticker {
    bytes: [u8; Ticker::MAX_LEN as usize],
    pub exchange: Exchange,
    // Optional display symbol for UI, mainly used for Hyperliquid spot markets
    // to show "HYPEUSDC" instead of "@107"
    display_bytes: [u8; Ticker::MAX_LEN as usize],
    has_display_symbol: bool,
}

impl Ticker {
    const MAX_LEN: u8 = 28;

    pub fn new(ticker: &str, exchange: Exchange) -> Self {
        Self::new_with_display(ticker, exchange, None)
    }

    pub fn new_with_display(
        ticker: &str,
        exchange: Exchange,
        display_symbol: Option<&str>,
    ) -> Self {
        assert!(ticker.len() <= Self::MAX_LEN as usize, "Ticker too long");
        assert!(ticker.is_ascii(), "Ticker must be ASCII");
        assert!(!ticker.contains('|'), "Ticker cannot contain '|'");

        let mut bytes = [0u8; Self::MAX_LEN as usize];
        bytes[..ticker.len()].copy_from_slice(ticker.as_bytes());

        let mut display_bytes = [0u8; Self::MAX_LEN as usize];
        let has_display_symbol = if let Some(display) = display_symbol {
            assert!(
                display.len() <= Self::MAX_LEN as usize,
                "Display symbol too long"
            );
            assert!(display.is_ascii(), "Display symbol must be ASCII");
            // Display symbol cannot contain '|' as it's used as delimiter
            assert!(!display.contains('|'), "Display symbol cannot contain '|'");
            display_bytes[..display.len()].copy_from_slice(display.as_bytes());
            true
        } else {
            false
        };

        Ticker {
            bytes,
            exchange,
            display_bytes,
            has_display_symbol,
        }
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        let end = self
            .bytes
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(Self::MAX_LEN as usize);
        std::str::from_utf8(&self.bytes[..end]).unwrap_or("")
    }

    #[inline]
    fn display_as_str(&self) -> &str {
        if self.has_display_symbol {
            let end = self
                .display_bytes
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(Self::MAX_LEN as usize);
            std::str::from_utf8(&self.display_bytes[..end]).unwrap_or("")
        } else {
            self.as_str()
        }
    }

    /// Get the display symbol if it exists, otherwise None
    pub fn display_symbol(&self) -> Option<&str> {
        if self.has_display_symbol {
            Some(self.display_as_str())
        } else {
            None
        }
    }

    pub fn to_full_symbol_and_type(&self) -> (String, MarketKind) {
        (self.as_str().to_owned(), self.market_type())
    }

    pub fn display_symbol_and_type(&self) -> (String, MarketKind) {
        let market_kind = self.market_type();

        let result = if self.has_display_symbol {
            // Use the custom display symbol (e.g., "HYPEUSDC" for Hyperliquid spot or "BTCUSDC" for perps)
            self.display_as_str().to_owned()
        } else {
            self.as_str().to_owned()
        };

        (result, market_kind)
    }

    pub fn market_type(&self) -> MarketKind {
        self.exchange.market_type()
    }

    pub fn symbol_and_exchange_string(&self) -> String {
        format!(
            "{}:{}",
            SerTicker::exchange_to_string(self.exchange),
            self.as_str()
        )
    }
}

impl fmt::Display for Ticker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for Ticker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (sym, kind) = self.display_symbol_and_type();
        let internal_sym = self.as_str();
        if self.has_display_symbol && internal_sym != sym {
            write!(
                f,
                "Ticker({}:{}[{}], {:?})",
                SerTicker::exchange_to_string(self.exchange),
                sym,
                internal_sym,
                kind
            )
        } else {
            write!(
                f,
                "Ticker({}:{}, {:?})",
                SerTicker::exchange_to_string(self.exchange),
                sym,
                kind
            )
        }
    }
}

impl Serialize for Ticker {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let internal = self.as_str();
        let exchange = SerTicker::exchange_to_string(self.exchange);
        let s = if self.has_display_symbol {
            let display = self.display_as_str();
            format!("{exchange}:{internal}|{display}")
        } else {
            format!("{exchange}:{internal}")
        };
        serializer.serialize_str(&s)
    }
}

/// Backwards compatible deserializer for Ticker so it won't break old persistent states
#[derive(Deserialize)]
#[serde(untagged)]
enum TickerDe {
    Str(String),
    // Old packed format
    Old {
        data: [u64; 2],
        len: u8,
        exchange: String,
    },
}

impl<'de> Deserialize<'de> for Ticker {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        match TickerDe::deserialize(deserializer)? {
            TickerDe::Str(s) => {
                let (exchange_str, rest) = s
                    .split_once(':')
                    .ok_or_else(|| serde::de::Error::custom("expected \"Exchange:Symbol\""))?;
                let exchange = SerTicker::string_to_exchange(exchange_str)
                    .map_err(serde::de::Error::custom)?;

                let (symbol, display) = if let Some((sym, disp)) = rest.split_once('|') {
                    (sym, Some(disp))
                } else {
                    (rest, None)
                };
                Ok(Ticker::new_with_display(symbol, exchange, display))
            }
            TickerDe::Old {
                data,
                len,
                exchange,
            } => {
                // Decode old 6-bit packed symbol
                if len as usize > 20 {
                    return Err(serde::de::Error::custom("old Ticker.len > 20"));
                }

                let mut symbol = String::with_capacity(len as usize);
                for i in 0..(len as usize) {
                    let shift = (i % 10) * 6;
                    let v = ((data[i / 10] >> shift) & 0x3F) as u8;
                    let ch = match v {
                        0..=9 => (b'0' + v) as char,
                        10..=35 => (b'A' + (v - 10)) as char,
                        36 => '_',
                        _ => {
                            return Err(serde::de::Error::custom(format!(
                                "invalid old char code {}",
                                v
                            )));
                        }
                    };
                    symbol.push(ch);
                }

                let exchange_enum =
                    SerTicker::string_to_exchange(&exchange).map_err(serde::de::Error::custom)?;

                Ok(Ticker::new(&symbol, exchange_enum))
            }
        }
    }
}

pub enum StreamPairKind {
    SingleSource(TickerInfo),
    MultiSource(Vec<TickerInfo>),
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize, Hash, Eq, PartialOrd, Ord)]
pub struct TickerInfo {
    pub ticker: Ticker,
    #[serde(rename = "tickSize")]
    pub min_ticksize: MinTicksize,
    pub min_qty: MinQtySize,
    pub contract_size: Option<ContractSize>,
}

impl fmt::Display for TickerInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.ticker)
    }
}

impl TickerInfo {
    pub fn new(
        ticker: Ticker,
        min_ticksize: f32,
        min_qty: f32,
        contract_size: Option<f32>,
    ) -> Self {
        Self {
            ticker,
            min_ticksize: MinTicksize::from(min_ticksize),
            min_qty: MinQtySize::from(min_qty),
            contract_size: contract_size.map(ContractSize::from),
        }
    }

    pub fn market_type(&self) -> MarketKind {
        self.ticker.market_type()
    }

    pub fn is_perps(&self) -> bool {
        let market_type = self.ticker.market_type();
        market_type == MarketKind::LinearPerps || market_type == MarketKind::InversePerps
    }

    pub fn exchange(&self) -> Exchange {
        self.ticker.exchange
    }

    pub fn default_contract_size(ticker: &Ticker) -> Option<f32> {
        match ticker.exchange {
            // USD
            Exchange::BinanceInverse | Exchange::OkexInverse => {
                if ticker.to_full_symbol_and_type().0.starts_with("BTC") {
                    Some(100.0)
                } else {
                    Some(10.0)
                }
            }
            // coins; differs from swap to swap, so only a guess
            Exchange::OkexLinear => {
                let sym = ticker.display_symbol_and_type().0;
                if sym.starts_with("BTC") {
                    Some(0.01)
                } else if sym.starts_with("ETH") {
                    Some(0.1)
                } else {
                    Some(1.0)
                }
            }
            _ => None,
        }
    }

    pub fn effective_contract_size(&self) -> Option<f32> {
        self.contract_size
            .map(f32::from)
            .or_else(|| Self::default_contract_size(&self.ticker))
    }

    /// Whether sizes come from the exchange and are kept on disk in contracts worth a fixed
    /// number of USD.
    fn is_inverse(&self) -> bool {
        self.market_type() == MarketKind::InversePerps
    }

    /// What one unit of a trade's size on disk is in the unit sizes are shown in.
    fn shown_factor(&self, price: Price, unit: SizeUnit) -> f64 {
        if self.is_inverse() {
            // always USD; a Bybit contract is 1 USD
            return f64::from(self.effective_contract_size().unwrap_or(1.0));
        }
        match unit {
            SizeUnit::Base => 1.0,
            // its adapter gives coins in either mode
            SizeUnit::Quote if self.exchange() == Exchange::CoinbaseSpot => 1.0,
            SizeUnit::Quote => price.units as f64 / 10f64.powi(Price::PRICE_SCALE),
        }
    }

    /// Whether sizes on disk need no conversion to be shown.
    pub fn is_stored_as_shown(&self, unit: SizeUnit) -> bool {
        unit == SizeUnit::Base && !self.is_inverse()
    }

    /// The size of a trade in the unit sizes are shown in, from the one kept on disk: coins for
    /// linear and spot markets, contracts for inverse ones, which are always shown in USD. Not
    /// rounded, so that `stored_qty` can undo it.
    pub fn shown_qty(&self, stored: f32, price: Price, unit: SizeUnit) -> f32 {
        if self.is_stored_as_shown(unit) {
            return stored;
        }
        (f64::from(stored) * self.shown_factor(price, unit)) as f32
    }

    /// The size to keep on disk from one an exchange gives in contracts.
    pub fn stored_from_contracts(&self, contracts: f32) -> f32 {
        if self.is_inverse() {
            contracts
        } else {
            contracts * self.effective_contract_size().unwrap_or(1.0)
        }
    }

    /// The size of an order or a candle in the unit sizes are shown in, from one an exchange
    /// gives in contracts.
    pub fn contracts_as_shown(&self, contracts: f32, price: f32, unit: SizeUnit) -> f32 {
        let size = contracts * self.effective_contract_size().unwrap_or(1.0);
        if unit == SizeUnit::Quote && !self.is_inverse() {
            size * price
        } else {
            size
        }
    }

    /// The size to keep on disk, whatever unit sizes are shown in: the inverse of `shown_qty`.
    pub fn stored_qty(&self, shown: f32, price: Price, unit: SizeUnit) -> f32 {
        let factor = self.shown_factor(price, unit);
        if self.is_stored_as_shown(unit) || factor <= 0.0 {
            return shown;
        }
        let qty = f64::from(shown) / factor;
        if !qty.is_finite() || qty <= 0.0 {
            return qty as f32;
        }
        // Exchanges give sizes of a few digits: take back the one that lies within the
        // rounding error of an f32, so that it equals the same trade read in base mode.
        let scale = 10f64.powi(5 - qty.log10().floor() as i32);
        let digits = (qty * scale).round() / scale;
        if (digits - qty).abs() <= qty * 3e-7 {
            digits as f32
        } else {
            qty as f32
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
pub struct Trade {
    pub time: u64,
    #[serde(deserialize_with = "bool_from_int")]
    pub is_sell: bool,
    pub price: Price,
    pub qty: f32,
}

impl Trade {
    pub fn normalize_contract_qty(&mut self, contract_size: Option<f32>) {
        if let Some(cs) = contract_size {
            self.qty *= cs;
        }
    }
}

/// Volume representation for a candle: either total volume only (for exchanges whose
/// klines omit taker buy/sell split) or separate `buy` and `sell` volumes in `f64`
/// precision so large candles never drop small trades.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum VolumeSplit {
    Total(f64),
    BuySell { buy: f64, sell: f64 },
}

impl Default for VolumeSplit {
    fn default() -> Self {
        Self::BuySell {
            buy: 0.0,
            sell: 0.0,
        }
    }
}

impl VolumeSplit {
    #[inline]
    pub fn total(self) -> f64 {
        match self {
            Self::Total(v) => v,
            Self::BuySell { buy, sell } => buy + sell,
        }
    }

    #[inline]
    pub fn total_f32(self) -> f32 {
        self.total() as f32
    }

    #[inline]
    pub fn buy_sell(self) -> Option<(f64, f64)> {
        match self {
            Self::Total(_) => None,
            Self::BuySell { buy, sell } => Some((buy, sell)),
        }
    }

    #[inline]
    pub fn buy_sell_f32(self) -> Option<(f32, f32)> {
        self.buy_sell().map(|(b, s)| (b as f32, s as f32))
    }

    #[inline]
    pub fn is_zero(self) -> bool {
        self.total() == 0.0
    }

    #[inline]
    pub fn add_trade(&mut self, qty: f64, is_sell: bool) {
        match self {
            Self::BuySell { buy, sell } => {
                if is_sell {
                    *sell += qty;
                } else {
                    *buy += qty;
                }
            }
            Self::Total(total) => {
                if *total == 0.0 {
                    *self = if is_sell {
                        Self::BuySell {
                            buy: 0.0,
                            sell: qty,
                        }
                    } else {
                        Self::BuySell {
                            buy: qty,
                            sell: 0.0,
                        }
                    };
                } else {
                    *total += qty;
                }
            }
        }
    }

    #[inline]
    pub fn add_buy_sell(&mut self, buy_qty: f64, sell_qty: f64) {
        match self {
            Self::BuySell { buy, sell } => {
                *buy += buy_qty;
                *sell += sell_qty;
            }
            Self::Total(total) => {
                *total += buy_qty + sell_qty;
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Kline {
    pub time: u64,
    pub open: Price,
    pub high: Price,
    pub low: Price,
    pub close: Price,
    /// Candle volume stored as `VolumeSplit` in `f64` precision.
    pub volume: VolumeSplit,
}

impl Kline {
    pub fn new(
        time: u64,
        open: f32,
        high: f32,
        low: f32,
        close: f32,
        volume: VolumeSplit,
        min_ticksize: MinTicksize,
    ) -> Self {
        Self {
            time,
            open: Price::from_f32(open).round_to_min_tick(MinTicksize::from(min_ticksize)),
            high: Price::from_f32(high).round_to_min_tick(MinTicksize::from(min_ticksize)),
            low: Price::from_f32(low).round_to_min_tick(MinTicksize::from(min_ticksize)),
            close: Price::from_f32(close).round_to_min_tick(MinTicksize::from(min_ticksize)),
            volume,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct TickerStats {
    pub mark_price: f32,
    pub daily_price_chg: f32,
    pub daily_volume: f32,
}

pub fn is_symbol_supported(symbol: &str, exchange: Exchange, log: bool) -> bool {
    let valid_symbol = symbol
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');

    if valid_symbol {
        return true;
    } else if log {
        log::warn!("Unsupported ticker: '{}': {:?}", exchange, symbol,);
    }
    false
}

fn bool_from_int<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    if let Some(b) = value.as_bool() {
        return Ok(b);
    }
    match value.as_i64() {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        _ => Err(serde::de::Error::custom("expected bool or 0/1")),
    }
}

fn de_string_to_f32<'de, D>(deserializer: D) -> Result<f32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s: String = serde::Deserialize::deserialize(deserializer)?;
    s.parse::<f32>().map_err(serde::de::Error::custom)
}

fn de_string_to_u64<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s: String = serde::Deserialize::deserialize(deserializer)?;
    s.parse::<u64>().map_err(serde::de::Error::custom)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpenInterest {
    pub time: u64,
    pub value: f32,
}

/// Funding rate data point for perpetual contracts
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FundingRate {
    pub time: u64,
    pub rate: f32,
}

/// Spot kline data for basis and CVD calculation
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SpotKline {
    pub time: u64,
    pub close: f32,
    pub volume: f32,
    pub buy_volume: f32,
}

impl SpotKline {
    pub fn new(time: u64, close: f32) -> Self {
        Self {
            time,
            close,
            volume: 0.0,
            buy_volume: 0.0,
        }
    }

    pub fn with_volumes(time: u64, close: f32, volume: f32, buy_volume: f32) -> Self {
        Self {
            time,
            close,
            volume,
            buy_volume,
        }
    }

    pub fn delta(&self) -> f32 {
        if self.volume > 0.0 {
            let sell_volume = (self.volume - self.buy_volume).max(0.0);
            self.buy_volume - sell_volume
        } else {
            0.0
        }
    }
}

/// Market tension data combining multiple metrics for MTM Tension Index
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MarketTensionData {
    pub time: u64,
    pub volatility: f32, // High - Low (True Range)
    pub volume: f32,     // Raw volume
    pub funding: f32,    // Absolute funding rate
    pub basis: f32,      // Absolute basis (futures - spot)
}

/// Net OI data point from external API (bitcoincounterflow.com)
/// Contains price and open interest for Net Longs/Shorts calculation
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetOiDataPoint {
    pub time: u64,
    pub price: f32,
    pub open_interest: f64,
}

fn str_f32_parse(s: &str) -> f32 {
    s.parse::<f32>().unwrap_or_else(|e| {
        log::error!("Failed to parse float: {}, error: {}", s, e);
        0.0
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Hash, PartialOrd, Ord)]
pub struct TickMultiplier(pub u16);

impl std::fmt::Display for TickMultiplier {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}x", self.0)
    }
}

impl TickMultiplier {
    pub const ALL: [TickMultiplier; 9] = [
        TickMultiplier(1),
        TickMultiplier(2),
        TickMultiplier(5),
        TickMultiplier(10),
        TickMultiplier(25),
        TickMultiplier(50),
        TickMultiplier(100),
        TickMultiplier(200),
        TickMultiplier(500),
    ];

    pub fn is_custom(&self) -> bool {
        !Self::ALL.contains(self)
    }

    pub fn base(&self, scaled_value: f32) -> f32 {
        let decimals = (-scaled_value.log10()).ceil() as i32 + 2;
        let multiplier = 10f32.powi(decimals);

        ((scaled_value * multiplier) / f32::from(self.0)).round() / multiplier
    }

    /// Applies this multiplier to a base step using integer atomic units.
    pub fn multiply_step(&self, base_step: PriceStep) -> PriceStep {
        let units = base_step
            .units
            .checked_mul(i64::from(self.0.max(1)))
            .expect("tick multiplier overflowed PriceStep");
        PriceStep { units }
    }

    /// Returns the final tick step after applying the user selected multiplier.
    pub fn multiply_with_min_tick_step(&self, ticker_info: TickerInfo) -> PriceStep {
        let min_step: PriceStep = ticker_info.min_ticksize.into();
        self.multiply_step(min_step)
    }

    /// Returns the final tick size after applying the user selected multiplier
    ///
    /// Usually used for price steps in chart scales
    pub fn multiply_with_min_tick_size(&self, ticker_info: TickerInfo) -> f32 {
        // MinTicksize is 10^p with p in [-8, 2]
        let power = ticker_info.min_ticksize.power as i32;
        let multiply = self.0 as f32;

        let decimal_places: u32 = if power < 0 { (-power) as u32 } else { 0 };

        let raw = if power >= 0 {
            multiply * 10f32.powi(power)
        } else {
            multiply / 10f32.powi(-power)
        };

        round_to_decimal_places(raw, decimal_places)
    }
}

fn round_to_decimal_places(value: f32, places: u32) -> f32 {
    let factor = 10.0f32.powi(places as i32);
    (value * factor).round() / factor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_trade_serde_roundtrip() {
        let trade = Trade {
            time: 1726210800000,
            is_sell: true,
            price: util::Price {
                units: 5800000000000,
            },
            qty: 1.25,
        };

        let json = serde_json::to_string(&trade).expect("serialize trade");
        let de: Trade = serde_json::from_str(&json).expect("deserialize trade");
        assert_eq!(de.time, trade.time);
        assert_eq!(de.is_sell, trade.is_sell);
        assert_eq!(de.price.units, trade.price.units);
        assert_eq!(de.qty, trade.qty);

        let sonic_bytes = sonic_rs::to_vec(&trade).expect("sonic serialize");
        let sonic_de: Trade = sonic_rs::from_slice(&sonic_bytes).expect("sonic deserialize");
        assert_eq!(sonic_de.time, trade.time);
        assert_eq!(sonic_de.is_sell, trade.is_sell);
        assert_eq!(sonic_de.price.units, trade.price.units);
        assert_eq!(sonic_de.qty, trade.qty);
    }

    #[tokio::test]
    async fn test_get_hist_trades_reads_a_full_day_from_the_binary_cache() {
        // Writes a day file with the production encoder into a temp dir, so the test checks the
        // read path everywhere (it used to read the developer's own cache and skip elsewhere).
        let ticker = Ticker::new("btcusdt", Exchange::BinanceLinear);
        let ticker_info = TickerInfo {
            ticker,
            min_ticksize: util::MinTicksize { power: -1 },
            min_qty: util::MinQtySize { power: -3 },
            contract_size: None,
        };
        let data_path = std::env::temp_dir().join(format!(
            "hawk_hist_trades_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let date = chrono::NaiveDate::from_ymd_opt(2026, 9, 12).unwrap();
        let day_start = 1789171200000u64; // 2026-09-12 00:00:00 UTC
        let trades = vec![
            Trade {
                time: day_start + 1_000,
                is_sell: false,
                price: util::Price::from_f32(60_000.0),
                qty: 0.5,
            },
            Trade {
                time: day_start + 43_200_000,
                is_sell: true,
                price: util::Price::from_f32(60_100.0),
                qty: 1.25,
            },
            Trade {
                time: day_start + 86_399_000,
                is_sell: false,
                price: util::Price::from_f32(59_900.0),
                qty: 0.001,
            },
        ];
        crate::trades::cache::save_raw_trades_to_cache(&data_path, &ticker_info, date, &trades)
            .expect("write fixture");

        let loaded = adapter::binance::get_hist_trades(ticker_info, date, data_path.clone())
            .await
            .expect("read fixture");

        assert_eq!(loaded.len(), trades.len());
        for (got, want) in loaded.iter().zip(&trades) {
            assert_eq!(got.time, want.time);
            assert_eq!(got.is_sell, want.is_sell);
            assert_eq!(got.price.units, want.price.units);
            assert_eq!(got.qty, want.qty);
        }

        let _ = std::fs::remove_dir_all(&data_path);
    }

    #[test]
    fn test_binary_cache_roundtrip() {
        let original_trades = vec![
            Trade {
                time: 1726210800000,
                is_sell: true,
                price: util::Price {
                    units: 5800000000000,
                },
                qty: 1.25,
            },
            Trade {
                time: 1726210800123,
                is_sell: false,
                price: util::Price {
                    units: 5800010000000,
                },
                qty: 0.005,
            },
            Trade {
                time: 1726210801000,
                is_sell: true,
                price: util::Price { units: -100 },
                qty: 100000.0,
            },
        ];

        let encoded = adapter::binance::encode_trades_binary(&original_trades);
        let decoded = adapter::binance::decode_trades_binary(&encoded).expect("decode failed");

        assert_eq!(decoded.len(), original_trades.len());
        for (dec, orig) in decoded.iter().zip(original_trades.iter()) {
            assert_eq!(dec.time, orig.time);
            assert_eq!(dec.is_sell, orig.is_sell);
            assert_eq!(dec.price.units, orig.price.units);
            assert_eq!(dec.qty, orig.qty);
        }
    }

    #[test]
    fn test_binary_cache_corruption_detection() {
        let original_trades = vec![Trade {
            time: 1000,
            is_sell: false,
            price: util::Price { units: 50000 },
            qty: 1.0,
        }];

        let encoded = adapter::binance::encode_trades_binary(&original_trades);

        // 1. Corrupt magic bytes
        let mut corrupted_magic = encoded.clone();
        // Decompress, change magic, recompress
        let mut raw = lz4_flex::decompress_size_prepended(&corrupted_magic).unwrap();
        raw[0] = b'X';
        corrupted_magic = lz4_flex::compress_prepend_size(&raw);
        assert!(adapter::binance::decode_trades_binary(&corrupted_magic).is_err());

        // 2. Corrupt trade count
        let mut corrupted_count = encoded.clone();
        let mut raw = lz4_flex::decompress_size_prepended(&corrupted_count).unwrap();
        raw[4] = 99; // change count
        corrupted_count = lz4_flex::compress_prepend_size(&raw);
        assert!(adapter::binance::decode_trades_binary(&corrupted_count).is_err());

        // 3. Truncated data
        assert!(adapter::binance::decode_trades_binary(&encoded[..4]).is_err());
    }

    #[tokio::test]
    #[ignore = "benchmark: needs a real market cache, set HAWK_MARKET_DATA to its binance dir"]
    async fn test_benchmark_bin_vs_zip() {
        let ticker = Ticker::new("btcusdt", Exchange::BinanceLinear);
        let ticker_info = TickerInfo {
            ticker,
            min_ticksize: util::MinTicksize { power: -1 },
            min_qty: util::MinQtySize { power: -3 },
            contract_size: None,
        };
        let Some(data_path) = std::env::var_os("HAWK_MARKET_DATA").map(std::path::PathBuf::from)
        else {
            eprintln!("HAWK_MARKET_DATA is not set; nothing to benchmark");
            return;
        };
        let date = chrono::NaiveDate::from_ymd_opt(2026, 9, 12).unwrap();

        let t_start_bin = std::time::Instant::now();
        let bin_trades = adapter::binance::get_hist_trades(ticker_info, date, data_path)
            .await
            .expect("read bin cache");
        let bin_duration = t_start_bin.elapsed();

        println!(
            "Binary cache read: {} trades in {:?} ({:.2} ms)",
            bin_trades.len(),
            bin_duration,
            bin_duration.as_secs_f64() * 1000.0
        );

        assert!(!bin_trades.is_empty());
    }

    #[test]
    fn test_find_gap_index() {
        let trades = vec![
            Trade {
                time: 1000,
                is_sell: false,
                price: util::Price { units: 100 },
                qty: 1.0,
            },
            Trade {
                time: 2000,
                is_sell: true,
                price: util::Price { units: 101 },
                qty: 2.0,
            },
            // Gap > 60_000 ms
            Trade {
                time: 100_000,
                is_sell: false,
                price: util::Price { units: 102 },
                qty: 1.5,
            },
            Trade {
                time: 101_000,
                is_sell: true,
                price: util::Price { units: 103 },
                qty: 0.5,
            },
        ];

        // Searching from index 0 should find the gap between index 1 (2000) and index 2 (100_000)
        assert_eq!(
            adapter::binance::find_gap_index(&trades, 0, 60_000),
            Some(1)
        );
        // Searching from index 1 should still find the gap at index 1
        assert_eq!(
            adapter::binance::find_gap_index(&trades, 1, 60_000),
            Some(1)
        );
        // Searching from index 2 should find no gap
        assert_eq!(adapter::binance::find_gap_index(&trades, 2, 60_000), None);
        // Searching past end
        assert_eq!(adapter::binance::find_gap_index(&trades, 3, 60_000), None);
    }

    #[test]
    fn test_bybit_gz_csv_parsing() {
        use flate2::Compression;
        use flate2::write::GzEncoder;
        use std::io::Write;

        let csv_content = b"timestamp,symbol,side,size,price,tickDirection,trdMatchID,grossValue,homeNotional,foreignNotional\n1672531200.123,BTCUSDT,Buy,0.5,60000.5,PlusTick,1,30000,0.5,30000\n1672531201.456,BTCUSDT,Sell,1.25,60001.0,MinusTick,2,75000,1.25,75000\n";
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(csv_content).unwrap();
        let gz_bytes = encoder.finish().unwrap();

        let gz_decoder = flate2::read::GzDecoder::new(&gz_bytes[..]);
        let mut rdr = csv::ReaderBuilder::new()
            .has_headers(true)
            .from_reader(std::io::BufReader::new(gz_decoder));

        let headers = rdr.headers().unwrap().clone();
        let time_col = headers
            .iter()
            .position(|h| h.eq_ignore_ascii_case("timestamp"))
            .unwrap();
        let side_col = headers
            .iter()
            .position(|h| h.eq_ignore_ascii_case("side"))
            .unwrap();
        let size_col = headers
            .iter()
            .position(|h| h.eq_ignore_ascii_case("size"))
            .unwrap();
        let price_col = headers
            .iter()
            .position(|h| h.eq_ignore_ascii_case("price"))
            .unwrap();

        let mut trades = Vec::new();
        for res in rdr.records() {
            let record = res.unwrap();
            let raw_time = &record[time_col];
            let time = (raw_time.parse::<f64>().unwrap() * 1000.0) as u64;
            let is_sell = record[side_col].eq_ignore_ascii_case("sell");
            let price_f32 = record[price_col].parse::<f32>().unwrap();
            let qty = record[size_col].parse::<f32>().unwrap();
            trades.push(Trade {
                time,
                is_sell,
                price: Price::from_f32(price_f32),
                qty,
            });
        }

        assert_eq!(trades.len(), 2);
        assert_eq!(trades[0].time, 1672531200123);
        assert!(!trades[0].is_sell);
        assert_eq!(trades[0].qty, 0.5);
        assert_eq!(trades[1].time, 1672531201456);
        assert!(trades[1].is_sell);
        assert_eq!(trades[1].qty, 1.25);
    }

    #[test]
    fn test_okx_zip_csv_parsing() {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let csv_content = b"tradeId,px,sz,side,ts\n1001,65000.25,1.5,sell,1672531200000\n1002,65001.0,0.8,buy,1672531201000\n";
        let mut zip_buffer = std::io::Cursor::new(Vec::new());
        {
            let mut zip_writer = zip::ZipWriter::new(&mut zip_buffer);
            zip_writer
                .start_file("BTC-USDT-trades.csv", SimpleFileOptions::default())
                .unwrap();
            zip_writer.write_all(csv_content).unwrap();
            zip_writer.finish().unwrap();
        }

        let zip_bytes = zip_buffer.into_inner();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes)).unwrap();
        let file = archive.by_index(0).unwrap();
        let mut rdr = csv::ReaderBuilder::new()
            .has_headers(true)
            .from_reader(std::io::BufReader::new(file));

        let headers = rdr.headers().unwrap().clone();
        let time_col = headers
            .iter()
            .position(|h| h.eq_ignore_ascii_case("ts"))
            .unwrap();
        let side_col = headers
            .iter()
            .position(|h| h.eq_ignore_ascii_case("side"))
            .unwrap();
        let size_col = headers
            .iter()
            .position(|h| h.eq_ignore_ascii_case("sz"))
            .unwrap();
        let price_col = headers
            .iter()
            .position(|h| h.eq_ignore_ascii_case("px"))
            .unwrap();

        let mut trades = Vec::new();
        for res in rdr.records() {
            let record = res.unwrap();
            let time = record[time_col].parse::<u64>().unwrap();
            let is_sell = record[side_col].eq_ignore_ascii_case("sell");
            let price_f32 = record[price_col].parse::<f32>().unwrap();
            let qty = record[size_col].parse::<f32>().unwrap();
            trades.push(Trade {
                time,
                is_sell,
                price: Price::from_f32(price_f32),
                qty,
            });
        }

        assert_eq!(trades.len(), 2);
        assert_eq!(trades[0].time, 1672531200000);
        assert!(trades[0].is_sell);
        assert_eq!(trades[0].qty, 1.5);
        assert_eq!(trades[1].time, 1672531201000);
        assert!(!trades[1].is_sell);
        assert_eq!(trades[1].qty, 0.8);
    }

    #[test]
    fn test_hyperliquid_recent_trades_json() {
        let json_data = r#"[
            {"coin":"BTC","side":"A","sz":"0.015","px":"98450.5","time":1725648785150,"hash":"0xabc","tid":123},
            {"coin":"BTC","side":"B","sz":"0.1","px":"98445.0","time":1725648784900,"hash":"0xdef","tid":122}
        ]"#;

        #[derive(serde::Deserialize)]
        struct Item {
            side: String,
            sz: String,
            px: String,
            time: u64,
        }

        let items: Vec<Item> = serde_json::from_str(json_data).unwrap();
        let trades: Vec<Trade> = items
            .into_iter()
            .map(|it| Trade {
                time: it.time,
                is_sell: it.side == "A",
                price: Price::from_f32(it.px.parse::<f32>().unwrap()),
                qty: it.sz.parse::<f32>().unwrap(),
            })
            .collect();

        assert_eq!(trades.len(), 2);
        assert_eq!(trades[0].time, 1725648785150);
        assert!(trades[0].is_sell); // Ask == Sell
        assert_eq!(trades[0].qty, 0.015);
        assert_eq!(trades[1].time, 1725648784900);
        assert!(!trades[1].is_sell); // Bid == Buy
        assert_eq!(trades[1].qty, 0.1);
    }

    #[test]
    fn test_unified_binary_cache_paths() {
        let base_path = std::path::PathBuf::from("C:/data");
        let date = chrono::NaiveDate::from_ymd_opt(2026, 9, 18).unwrap();

        let binance_ticker = TickerInfo {
            ticker: Ticker::new("btcusdt", Exchange::BinanceLinear),
            min_ticksize: util::MinTicksize { power: -1 },
            min_qty: util::MinQtySize { power: -3 },
            contract_size: None,
        };
        let bybit_ticker = TickerInfo {
            ticker: Ticker::new("BTCUSDT", Exchange::BybitLinear),
            min_ticksize: util::MinTicksize { power: -1 },
            min_qty: util::MinQtySize { power: -3 },
            contract_size: None,
        };

        let binance_path = trades::cache::raw_trade_bin_path(&base_path, &binance_ticker, date);
        assert!(
            binance_path
                .to_str()
                .unwrap()
                .contains("aggTrades-2026-09-18.bin")
        );

        let bybit_path = trades::cache::raw_trade_bin_path(&base_path, &bybit_ticker, date);
        assert!(
            bybit_path
                .to_str()
                .unwrap()
                .contains("trades-2026-09-18.bin")
        );
    }

    #[test]
    fn test_timeframe_subminute_and_minutes() {
        let subminute = [
            Timeframe::MS100,
            Timeframe::MS200,
            Timeframe::MS300,
            Timeframe::MS500,
            Timeframe::MS1000,
        ];
        for tf in subminute {
            assert_eq!(tf.to_minutes(), 0);
            assert_eq!(tf.try_to_minutes(), None);
        }

        assert_eq!(Timeframe::M1.to_minutes(), 1);
        assert_eq!(Timeframe::M1.try_to_minutes(), Some(1));
        assert_eq!(Timeframe::H1.to_minutes(), 60);
        assert_eq!(Timeframe::H1.try_to_minutes(), Some(60));
        assert_eq!(Timeframe::D1.to_minutes(), 1440);
        assert_eq!(Timeframe::D1.try_to_minutes(), Some(1440));
        assert_eq!(Timeframe::W1.to_minutes(), 10080);
        assert_eq!(Timeframe::W1.try_to_minutes(), Some(10080));
        assert_eq!(Timeframe::W1.to_milliseconds(), 604_800_000);
        assert_eq!(Timeframe::W1.to_string(), "1w");

        assert_eq!(Timeframe::MN1.to_minutes(), 43200);
        assert_eq!(Timeframe::MN1.try_to_minutes(), Some(43200));
        assert_eq!(Timeframe::MN1.to_milliseconds(), 2_592_000_000);
        assert_eq!(Timeframe::MN1.to_string(), "1M");

        // Serde aliases
        assert_eq!(
            serde_json::from_str::<Timeframe>("\"W1\"").unwrap(),
            Timeframe::W1
        );
        assert_eq!(
            serde_json::from_str::<Timeframe>("\"1w\"").unwrap(),
            Timeframe::W1
        );
        assert_eq!(
            serde_json::from_str::<Timeframe>("\"1W\"").unwrap(),
            Timeframe::W1
        );

        assert_eq!(
            serde_json::from_str::<Timeframe>("\"MN1\"").unwrap(),
            Timeframe::MN1
        );
        assert_eq!(
            serde_json::from_str::<Timeframe>("\"1M\"").unwrap(),
            Timeframe::MN1
        );
        assert_eq!(
            serde_json::from_str::<Timeframe>("\"1mo\"").unwrap(),
            Timeframe::MN1
        );
    }

    #[test]
    fn test_hyperliquid_hip3_dex_ticker_serde() {
        // HIP-3 DEX symbol with colon
        let ticker = Ticker::new_with_display(
            "xyz:AAPL",
            Exchange::HyperliquidLinear,
            Some("xyz:AAPLUSDC"),
        );
        let ser_ticker = SerTicker::from_parts(ticker);

        let json = serde_json::to_string(&ser_ticker).unwrap();
        assert_eq!(json, "\"HyperliquidLinear:xyz:AAPL\"");

        let deserialized: SerTicker = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.exchange, Exchange::HyperliquidLinear);
        assert_eq!(deserialized.ticker.as_str(), "xyz:AAPL");

        // Ticker roundtrip with display symbol
        let ticker_json = serde_json::to_string(&ticker).unwrap();
        assert_eq!(ticker_json, "\"HyperliquidLinear:xyz:AAPL|xyz:AAPLUSDC\"");
        let deserialized_ticker: Ticker = serde_json::from_str(&ticker_json).unwrap();
        assert_eq!(deserialized_ticker.as_str(), "xyz:AAPL");
        assert_eq!(deserialized_ticker.display_symbol(), Some("xyz:AAPLUSDC"));
        assert_eq!(
            deserialized_ticker.display_symbol_and_type(),
            ("xyz:AAPLUSDC".to_string(), MarketKind::LinearPerps)
        );
    }

    #[test]
    fn test_hyperliquid_ticker_display_no_forced_usdt() {
        // Raw BTC perp without display symbol should display as BTC, not BTCUSDT
        let raw_btc = Ticker::new("BTC", Exchange::HyperliquidLinear);
        let (disp, kind) = raw_btc.display_symbol_and_type();
        assert_eq!(disp, "BTC");
        assert_eq!(kind, MarketKind::LinearPerps);

        // BTC perp with USDC display symbol
        let btc_usdc =
            Ticker::new_with_display("BTC", Exchange::HyperliquidLinear, Some("BTCUSDC"));
        let (disp_usdc, kind_usdc) = btc_usdc.display_symbol_and_type();
        assert_eq!(disp_usdc, "BTCUSDC");
        assert_eq!(kind_usdc, MarketKind::LinearPerps);
    }

    #[test]
    fn test_ter29_timeframe_calendar_alignment_and_bounds() {
        use chrono::{TimeZone, Utc};

        // 1. Weekly (W1) Alignment
        // Wednesday 2026-10-21 14:30:00 UTC
        let wed = Utc
            .with_ymd_and_hms(2026, 10, 21, 14, 30, 0)
            .unwrap()
            .timestamp_millis() as u64;
        let expected_monday = Utc
            .with_ymd_and_hms(2026, 10, 19, 0, 0, 0)
            .unwrap()
            .timestamp_millis() as u64;
        assert_eq!(Timeframe::W1.bucket_start(wed), expected_monday);

        // Sunday 2026-10-25 23:59:59.999 UTC (end of the week)
        let sun = Utc
            .with_ymd_and_hms(2026, 10, 25, 23, 59, 59)
            .unwrap()
            .timestamp_millis() as u64
            + 999;
        assert_eq!(Timeframe::W1.bucket_start(sun), expected_monday);

        // Next Monday 2026-10-26 00:00:00 UTC
        let next_mon = Utc
            .with_ymd_and_hms(2026, 10, 26, 0, 0, 0)
            .unwrap()
            .timestamp_millis() as u64;
        assert_eq!(Timeframe::W1.bucket_start(next_mon), next_mon);
        assert_eq!(Timeframe::W1.next_bucket_start(expected_monday), next_mon);
        assert_eq!(Timeframe::W1.prev_bucket_start(next_mon), expected_monday);
        assert_eq!(
            Timeframe::W1.candle_duration_ms(expected_monday),
            7 * 86_400_000
        );

        // 2. Monthly (MN1) Alignment
        // 2026-10-24 20:00:00 UTC
        let oct_mid = Utc
            .with_ymd_and_hms(2026, 10, 24, 20, 0, 0)
            .unwrap()
            .timestamp_millis() as u64;
        let oct_start = Utc
            .with_ymd_and_hms(2026, 10, 1, 0, 0, 0)
            .unwrap()
            .timestamp_millis() as u64;
        let nov_start = Utc
            .with_ymd_and_hms(2026, 11, 1, 0, 0, 0)
            .unwrap()
            .timestamp_millis() as u64;
        let sep_start = Utc
            .with_ymd_and_hms(2026, 9, 1, 0, 0, 0)
            .unwrap()
            .timestamp_millis() as u64;

        assert_eq!(Timeframe::MN1.bucket_start(oct_mid), oct_start);
        assert_eq!(Timeframe::MN1.next_bucket_start(oct_start), nov_start);
        assert_eq!(Timeframe::MN1.prev_bucket_start(oct_start), sep_start);

        // October has 31 days
        assert_eq!(
            Timeframe::MN1.candle_duration_ms(oct_start),
            31 * 86_400_000
        );
        // September has 30 days
        assert_eq!(
            Timeframe::MN1.candle_duration_ms(sep_start),
            30 * 86_400_000
        );

        // Leap year February (2024 has 29 days)
        let feb24_start = Utc
            .with_ymd_and_hms(2024, 2, 1, 0, 0, 0)
            .unwrap()
            .timestamp_millis() as u64;
        let mar24_start = Utc
            .with_ymd_and_hms(2024, 3, 1, 0, 0, 0)
            .unwrap()
            .timestamp_millis() as u64;
        assert_eq!(Timeframe::MN1.next_bucket_start(feb24_start), mar24_start);
        assert_eq!(
            Timeframe::MN1.candle_duration_ms(feb24_start),
            29 * 86_400_000
        );

        // Non-leap year February (2025 has 28 days)
        let feb25_start = Utc
            .with_ymd_and_hms(2025, 2, 1, 0, 0, 0)
            .unwrap()
            .timestamp_millis() as u64;
        let mar25_start = Utc
            .with_ymd_and_hms(2025, 3, 1, 0, 0, 0)
            .unwrap()
            .timestamp_millis() as u64;
        assert_eq!(Timeframe::MN1.next_bucket_start(feb25_start), mar25_start);
        assert_eq!(
            Timeframe::MN1.candle_duration_ms(feb25_start),
            28 * 86_400_000
        );

        // Year boundary transition (Dec 2025 -> Jan 2026)
        let dec25_start = Utc
            .with_ymd_and_hms(2025, 12, 1, 0, 0, 0)
            .unwrap()
            .timestamp_millis() as u64;
        let jan26_start = Utc
            .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
            .unwrap()
            .timestamp_millis() as u64;
        assert_eq!(Timeframe::MN1.next_bucket_start(dec25_start), jan26_start);
        assert_eq!(Timeframe::MN1.prev_bucket_start(jan26_start), dec25_start);
    }

    #[test]
    fn test_volume_split_high_volume_f64_precision() {
        let mut vol = VolumeSplit::BuySell {
            buy: 1e8,
            sell: 1e8,
        };
        for _ in 0..1_000_000 {
            vol.add_trade(0.001, false);
        }
        let (buy, sell) = vol.buy_sell().expect("BuySell variant expected");
        let delta = buy - sell;
        assert!(
            (delta - 1000.0).abs() < 0.01,
            "expected f64 delta near 1000.0 at 1e8 baseline, got {delta}"
        );

        let mut extreme = VolumeSplit::BuySell {
            buy: 1e12,
            sell: 1e12,
        };
        extreme.add_trade(0.001, false);
        let (b2, s2) = extreme.buy_sell().expect("BuySell variant expected");
        assert!(
            ((b2 - s2) - 0.001).abs() < 1e-3,
            "expected f64 to distinguish 0.001 trade at 1e12 baseline, got {}",
            b2 - s2
        );
    }
}

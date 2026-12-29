use super::{Ticker, Timeframe};
use crate::{
    Kline, OpenInterest, Price, PushFrequency, TickMultiplier, TickerInfo, TickerStats, Trade,
    depth::Depth,
};

use enum_map::{Enum, EnumMap};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, str::FromStr, sync::Arc};

pub mod binance;
pub mod bitcoincounterflow;
pub mod bybit;
pub mod coinbase;
pub mod hyperliquid;
pub mod mexc;
pub mod okex;
pub mod trade_import;
pub mod ws;

pub use trade_import::{
    ImportCredentials, ImportExchangeKind, ImportTradeSide, ImportedTrade, RawFill,
    fetch_exchange_trades, reconstruct_trades_fifo,
};

#[derive(Debug, Clone, PartialEq)]
pub enum ResolvedStream {
    /// Streams that are persisted but needs to be resolved for use
    Waiting(Vec<PersistStreamKind>),
    /// Streams that are active and ready to use, but can't persist
    Ready(Vec<StreamKind>),
}

impl ResolvedStream {
    pub fn matches_stream(&self, stream: &StreamKind) -> bool {
        match self {
            ResolvedStream::Ready(existing) => existing.iter().any(|s| s == stream),
            _ => false,
        }
    }

    pub fn matches_trades(&self, stream: &StreamKind) -> bool {
        match self {
            ResolvedStream::Ready(existing) => {
                let target = stream.ticker_info().ticker;
                existing.iter().any(|s| s.ticker_info().ticker == target)
            }
            _ => false,
        }
    }

    /// Whether these streams have a trade stream of their own for `ticker`.
    pub fn has_trades_of(&self, ticker: Ticker) -> bool {
        match self {
            ResolvedStream::Ready(existing) => existing.iter().any(|s| {
                matches!(s, StreamKind::DepthAndTrades { .. }) && s.ticker_info().ticker == ticker
            }),
            _ => false,
        }
    }

    pub fn ready_iter_mut(&mut self) -> Option<impl Iterator<Item = &mut StreamKind>> {
        match self {
            ResolvedStream::Ready(streams) => Some(streams.iter_mut()),
            _ => None,
        }
    }

    pub fn ready_iter(&self) -> Option<impl Iterator<Item = &StreamKind>> {
        match self {
            ResolvedStream::Ready(streams) => Some(streams.iter()),
            _ => None,
        }
    }

    pub fn find_ready_map<F, T>(&self, f: F) -> Option<T>
    where
        F: FnMut(&StreamKind) -> Option<T>,
    {
        match self {
            ResolvedStream::Ready(streams) => streams.iter().find_map(f),
            _ => None,
        }
    }

    pub fn into_waiting(self) -> Vec<PersistStreamKind> {
        match self {
            ResolvedStream::Waiting(streams) => streams,
            ResolvedStream::Ready(streams) => streams
                .into_iter()
                .map(|s| match s {
                    StreamKind::DepthAndTrades {
                        ticker_info,
                        depth_aggr,
                        push_freq,
                    } => {
                        let persist_depth = PersistDepth {
                            ticker: ticker_info.ticker,
                            depth_aggr,
                            push_freq,
                        };
                        PersistStreamKind::DepthAndTrades(persist_depth)
                    }
                    StreamKind::Kline {
                        ticker_info,
                        timeframe,
                    } => {
                        let persist_kline = PersistKline {
                            ticker: ticker_info.ticker,
                            timeframe,
                        };
                        PersistStreamKind::Kline(persist_kline)
                    }
                })
                .collect(),
        }
    }

    pub fn waiting_to_resolve(&self) -> Option<&[PersistStreamKind]> {
        match self {
            ResolvedStream::Waiting(streams) => Some(streams),
            _ => None,
        }
    }

    pub fn ready_tickers(&self) -> Option<Vec<TickerInfo>> {
        match self {
            ResolvedStream::Ready(streams) => {
                Some(streams.iter().map(|s| s.ticker_info()).collect())
            }
            ResolvedStream::Waiting(_) => None,
        }
    }
}

impl IntoIterator for &ResolvedStream {
    type Item = StreamKind;
    type IntoIter = std::vec::IntoIter<StreamKind>;

    fn into_iter(self) -> Self::IntoIter {
        match self {
            ResolvedStream::Ready(streams) => streams.clone().into_iter(),
            ResolvedStream::Waiting(_) => vec![].into_iter(),
        }
    }
}

#[derive(thiserror::Error, Debug)]
pub enum AdapterError {
    #[error("{0}")]
    FetchError(#[from] reqwest::Error),
    #[error("Parsing: {0}")]
    ParseError(String),
    #[error("Stream: {0}")]
    WebsocketError(String),
    #[error("Invalid request: {0}")]
    InvalidRequest(String),
}

impl Clone for AdapterError {
    fn clone(&self) -> Self {
        match self {
            AdapterError::FetchError(err) => {
                AdapterError::ParseError(format!("Network fetch error: {err}"))
            }
            AdapterError::ParseError(s) => AdapterError::ParseError(s.clone()),
            AdapterError::WebsocketError(s) => AdapterError::WebsocketError(s.clone()),
            AdapterError::InvalidRequest(s) => AdapterError::InvalidRequest(s.clone()),
        }
    }
}

impl AdapterError {
    pub fn to_user_message(&self) -> &'static str {
        match self {
            AdapterError::InvalidRequest(err) => {
                log::error!("Adapter invalid request: {err}");
                "Invalid request made to the exchange. Check logs for details."
            }
            AdapterError::FetchError(err) => {
                log::error!("Adapter fetch error: {err}");
                "Network error while contacting the exchange."
            }
            AdapterError::ParseError(err) => {
                log::error!("Adapter parse error: {err}");
                "Unexpected response from the exchange. Check logs for details."
            }
            AdapterError::WebsocketError(err) => {
                log::error!("Adapter websocket error: {err}");
                "Realtime connection error. Trying to reconnect..."
            }
        }
    }

    pub fn ui_message(&self) -> String {
        self.to_user_message().to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub enum MarketKind {
    Spot,
    LinearPerps,
    InversePerps,
}

impl MarketKind {
    pub const ALL: [MarketKind; 3] = [
        MarketKind::Spot,
        MarketKind::LinearPerps,
        MarketKind::InversePerps,
    ];

    pub fn qty_in_quote_value(&self, qty: f32, price: Price, size_in_quote_ccy: bool) -> f32 {
        match self {
            MarketKind::InversePerps => qty,
            _ => {
                if size_in_quote_ccy {
                    qty
                } else {
                    price.to_f32() * qty
                }
            }
        }
    }
}

impl std::fmt::Display for MarketKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            match self {
                MarketKind::Spot => "Spot",
                MarketKind::LinearPerps => "Linear",
                MarketKind::InversePerps => "Inverse",
            }
        )
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub enum StreamKind {
    Kline {
        ticker_info: TickerInfo,
        timeframe: Timeframe,
    },
    DepthAndTrades {
        ticker_info: TickerInfo,
        #[serde(default = "default_depth_aggr")]
        depth_aggr: StreamTicksize,
        push_freq: PushFrequency,
    },
}

impl StreamKind {
    pub fn ticker_info(&self) -> TickerInfo {
        match self {
            StreamKind::Kline { ticker_info, .. }
            | StreamKind::DepthAndTrades { ticker_info, .. } => *ticker_info,
        }
    }

    pub fn as_depth_stream(&self) -> Option<(TickerInfo, StreamTicksize, PushFrequency)> {
        match self {
            StreamKind::DepthAndTrades {
                ticker_info,
                depth_aggr,
                push_freq,
            } => Some((*ticker_info, *depth_aggr, *push_freq)),
            _ => None,
        }
    }

    pub fn as_kline_stream(&self) -> Option<(TickerInfo, Timeframe)> {
        match self {
            StreamKind::Kline {
                ticker_info,
                timeframe,
            } => Some((*ticker_info, *timeframe)),
            _ => None,
        }
    }
}

#[derive(Debug, Default)]
pub struct UniqueStreams {
    streams: EnumMap<Exchange, Option<FxHashMap<TickerInfo, FxHashSet<StreamKind>>>>,
    specs: EnumMap<Exchange, Option<StreamSpecs>>,
}

impl UniqueStreams {
    pub fn from<'a>(streams: impl Iterator<Item = &'a StreamKind>) -> Self {
        let mut unique_streams = UniqueStreams::default();
        for stream in streams {
            unique_streams.add(*stream);
        }
        unique_streams
    }

    pub fn add(&mut self, stream: StreamKind) {
        let (exchange, ticker_info) = match stream {
            StreamKind::Kline { ticker_info, .. }
            | StreamKind::DepthAndTrades { ticker_info, .. } => {
                (ticker_info.exchange(), ticker_info)
            }
        };

        self.streams[exchange]
            .get_or_insert_with(FxHashMap::default)
            .entry(ticker_info)
            .or_default()
            .insert(stream);

        self.update_specs_for_exchange(exchange);
    }

    pub fn extend<'a>(&mut self, streams: impl IntoIterator<Item = &'a StreamKind>) {
        for stream in streams {
            self.add(*stream);
        }
    }

    fn update_specs_for_exchange(&mut self, exchange: Exchange) {
        let depth_streams = self.depth_streams(Some(exchange));
        let kline_streams = self.kline_streams(Some(exchange));

        self.specs[exchange] = Some(StreamSpecs {
            depth: depth_streams,
            kline: kline_streams,
        });
    }

    /// Collects stream specs in a stable total order.
    ///
    /// Subscription::run_with hashes the chunked StreamConfig to identify a
    /// stream, so the order must depend only on the set of streams.
    fn streams<T, F>(&self, exchange_filter: Option<Exchange>, stream_extractor: F) -> Vec<T>
    where
        F: Fn(Exchange, &StreamKind) -> Option<T>,
        T: Ord,
    {
        let f = &stream_extractor;

        let per_exchange = |exchange| {
            self.streams[exchange]
                .as_ref()
                .into_iter()
                .flat_map(|ticker_map| ticker_map.values().flatten())
                .filter_map(move |stream| f(exchange, stream))
        };

        let mut specs: Vec<T> = match exchange_filter {
            Some(exchange) => per_exchange(exchange).collect(),
            None => Exchange::ALL.into_iter().flat_map(per_exchange).collect(),
        };

        // Specs are unique, so the unstable sort is deterministic.
        specs.sort_unstable();
        specs
    }

    pub fn depth_streams(
        &self,
        exchange_filter: Option<Exchange>,
    ) -> Vec<(TickerInfo, StreamTicksize, PushFrequency)> {
        self.streams(exchange_filter, |_, stream| stream.as_depth_stream())
    }

    /// Whether `stream` is the one whose trades go to panes without a trade stream of their own.
    ///
    /// Bybit and Hyperliquid open a socket per depth setting, and each carries every trade of
    /// the ticker: such a pane must take them from one, or it counts them twice.
    pub fn is_trade_source(&self, stream: &StreamKind) -> bool {
        let Some(spec) = stream.as_depth_stream() else {
            return false;
        };
        let ticker = spec.0.ticker;
        self.depth_streams(Some(ticker.exchange))
            .into_iter()
            .find(|(info, ..)| info.ticker == ticker)
            .is_none_or(|first| first == spec)
    }

    pub fn kline_streams(&self, exchange_filter: Option<Exchange>) -> Vec<(TickerInfo, Timeframe)> {
        self.streams(exchange_filter, |_, stream| stream.as_kline_stream())
    }

    pub fn combined_used(&self) -> impl Iterator<Item = (Exchange, &StreamSpecs)> {
        self.specs
            .iter()
            .filter_map(|(exchange, specs)| specs.as_ref().map(|stream| (exchange, stream)))
    }

    pub fn combined(&self) -> &EnumMap<Exchange, Option<StreamSpecs>> {
        &self.specs
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub enum PersistStreamKind {
    Kline(PersistKline),
    DepthAndTrades(PersistDepth),
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct PersistDepth {
    pub ticker: Ticker,
    #[serde(default = "default_depth_aggr")]
    pub depth_aggr: StreamTicksize,
    #[serde(default = "default_push_freq")]
    pub push_freq: PushFrequency,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct PersistKline {
    pub ticker: Ticker,
    pub timeframe: Timeframe,
}

impl From<StreamKind> for PersistStreamKind {
    fn from(s: StreamKind) -> Self {
        match s {
            StreamKind::Kline {
                ticker_info,
                timeframe,
            } => PersistStreamKind::Kline(PersistKline {
                ticker: ticker_info.ticker,
                timeframe,
            }),
            StreamKind::DepthAndTrades {
                ticker_info,
                depth_aggr,
                push_freq,
            } => PersistStreamKind::DepthAndTrades(PersistDepth {
                ticker: ticker_info.ticker,
                depth_aggr,
                push_freq,
            }),
        }
    }
}

impl PersistStreamKind {
    /// Try to convert into runtime StreamKind. `resolver` should return Some(TickerInfo) for a ticker string,
    /// otherwise the conversion fails (so caller can trigger a refresh / fetch).
    pub fn into_stream_kind<F>(self, mut resolver: F) -> Result<StreamKind, String>
    where
        F: FnMut(&Ticker) -> Option<TickerInfo>,
    {
        match self {
            PersistStreamKind::Kline(k) => resolver(&k.ticker)
                .map(|ti| StreamKind::Kline {
                    ticker_info: ti,
                    timeframe: k.timeframe,
                })
                .ok_or_else(|| format!("TickerInfo not found for {}", k.ticker)),
            PersistStreamKind::DepthAndTrades(d) => resolver(&d.ticker)
                .map(|ti| StreamKind::DepthAndTrades {
                    ticker_info: ti,
                    depth_aggr: d.depth_aggr,
                    push_freq: d.push_freq,
                })
                .ok_or_else(|| format!("TickerInfo not found for {}", d.ticker)),
        }
    }
}

#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize, PartialOrd, Ord,
)]
pub enum StreamTicksize {
    ServerSide(TickMultiplier),
    #[default]
    Client,
}

fn default_depth_aggr() -> StreamTicksize {
    StreamTicksize::Client
}

fn default_push_freq() -> PushFrequency {
    PushFrequency::ServerDefault
}

#[derive(Debug, Clone, Default)]
pub struct StreamSpecs {
    pub depth: Vec<(TickerInfo, StreamTicksize, PushFrequency)>,
    pub kline: Vec<(TickerInfo, Timeframe)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub enum ExchangeInclusive {
    Bybit,
    Binance,
    Hyperliquid,
    Okex,
    Mexc,
    Coinbase,
}

pub type Venue = ExchangeInclusive;

impl ExchangeInclusive {
    pub const ALL: [ExchangeInclusive; 6] = [
        ExchangeInclusive::Bybit,
        ExchangeInclusive::Binance,
        ExchangeInclusive::Hyperliquid,
        ExchangeInclusive::Okex,
        ExchangeInclusive::Mexc,
        ExchangeInclusive::Coinbase,
    ];

    pub fn of(ex: Exchange) -> Self {
        match ex {
            Exchange::BybitLinear | Exchange::BybitInverse | Exchange::BybitSpot => Self::Bybit,
            Exchange::BinanceLinear | Exchange::BinanceInverse | Exchange::BinanceSpot => {
                Self::Binance
            }
            Exchange::HyperliquidLinear | Exchange::HyperliquidSpot => Self::Hyperliquid,
            Exchange::OkexLinear | Exchange::OkexInverse | Exchange::OkexSpot => Self::Okex,
            Exchange::MexcLinear | Exchange::MexcInverse | Exchange::MexcSpot => Self::Mexc,
            Exchange::CoinbaseSpot => Self::Coinbase,
        }
    }
}

impl std::fmt::Display for ExchangeInclusive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            match self {
                ExchangeInclusive::Bybit => "Bybit",
                ExchangeInclusive::Binance => "Binance",
                ExchangeInclusive::Hyperliquid => "Hyperliquid",
                ExchangeInclusive::Okex => "Okex",
                ExchangeInclusive::Mexc => "MEXC",
                ExchangeInclusive::Coinbase => "Coinbase",
            }
        )
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize, Enum, PartialOrd, Ord,
)]
pub enum Exchange {
    BinanceLinear,
    BinanceInverse,
    BinanceSpot,
    BybitLinear,
    BybitInverse,
    BybitSpot,
    HyperliquidLinear,
    HyperliquidSpot,
    OkexLinear,
    OkexInverse,
    OkexSpot,
    MexcLinear,
    MexcInverse,
    MexcSpot,
    CoinbaseSpot,
}

impl std::fmt::Display for Exchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            match self {
                Exchange::BinanceLinear => "Binance Linear",
                Exchange::BinanceInverse => "Binance Inverse",
                Exchange::BinanceSpot => "Binance Spot",
                Exchange::BybitLinear => "Bybit Linear",
                Exchange::BybitInverse => "Bybit Inverse",
                Exchange::BybitSpot => "Bybit Spot",
                Exchange::HyperliquidLinear => "Hyperliquid Linear",
                Exchange::HyperliquidSpot => "Hyperliquid Spot",
                Exchange::OkexLinear => "Okex Linear",
                Exchange::OkexInverse => "Okex Inverse",
                Exchange::OkexSpot => "Okex Spot",
                Exchange::MexcLinear => "Mexc Linear",
                Exchange::MexcInverse => "Mexc Inverse",
                Exchange::MexcSpot => "Mexc Spot",
                Exchange::CoinbaseSpot => "Coinbase Spot",
            }
        )
    }
}

impl FromStr for Exchange {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "Binance Linear" => Ok(Exchange::BinanceLinear),
            "Binance Inverse" => Ok(Exchange::BinanceInverse),
            "Binance Spot" => Ok(Exchange::BinanceSpot),
            "Bybit Linear" => Ok(Exchange::BybitLinear),
            "Bybit Inverse" => Ok(Exchange::BybitInverse),
            "Bybit Spot" => Ok(Exchange::BybitSpot),
            "Hyperliquid Linear" => Ok(Exchange::HyperliquidLinear),
            "Hyperliquid Spot" => Ok(Exchange::HyperliquidSpot),
            "Okex Linear" => Ok(Exchange::OkexLinear),
            "Okex Inverse" => Ok(Exchange::OkexInverse),
            "Okex Spot" => Ok(Exchange::OkexSpot),
            "Mexc Linear" => Ok(Exchange::MexcLinear),
            "Mexc Inverse" => Ok(Exchange::MexcInverse),
            "Mexc Spot" => Ok(Exchange::MexcSpot),
            "Coinbase Spot" => Ok(Exchange::CoinbaseSpot),
            _ => Err(format!("Invalid exchange: {}", s)),
        }
    }
}

impl Exchange {
    pub const ALL: [Exchange; 15] = [
        Exchange::BinanceLinear,
        Exchange::BinanceInverse,
        Exchange::BinanceSpot,
        Exchange::BybitLinear,
        Exchange::BybitInverse,
        Exchange::BybitSpot,
        Exchange::HyperliquidLinear,
        Exchange::HyperliquidSpot,
        Exchange::OkexLinear,
        Exchange::OkexInverse,
        Exchange::OkexSpot,
        Exchange::MexcLinear,
        Exchange::MexcInverse,
        Exchange::MexcSpot,
        Exchange::CoinbaseSpot,
    ];

    pub fn venue(&self) -> Venue {
        ExchangeInclusive::of(*self)
    }

    pub fn market_type(&self) -> MarketKind {
        match self {
            Exchange::BinanceLinear
            | Exchange::BybitLinear
            | Exchange::HyperliquidLinear
            | Exchange::OkexLinear
            | Exchange::MexcLinear => MarketKind::LinearPerps,
            Exchange::BinanceInverse
            | Exchange::BybitInverse
            | Exchange::OkexInverse
            | Exchange::MexcInverse => MarketKind::InversePerps,
            Exchange::BinanceSpot
            | Exchange::BybitSpot
            | Exchange::HyperliquidSpot
            | Exchange::OkexSpot
            | Exchange::MexcSpot
            | Exchange::CoinbaseSpot => MarketKind::Spot,
        }
    }

    pub fn is_depth_client_aggr(&self) -> bool {
        !matches!(
            self,
            Exchange::HyperliquidLinear | Exchange::HyperliquidSpot
        )
    }

    pub fn is_custom_push_freq(&self) -> bool {
        matches!(
            self,
            Exchange::BybitLinear | Exchange::BybitInverse | Exchange::BybitSpot
        )
    }

    pub fn allowed_push_freqs(&self) -> &[PushFrequency] {
        match self {
            Exchange::BybitLinear | Exchange::BybitInverse => &[
                PushFrequency::Custom(Timeframe::MS100),
                PushFrequency::Custom(Timeframe::MS300),
            ],
            Exchange::BybitSpot => &[
                PushFrequency::Custom(Timeframe::MS200),
                PushFrequency::Custom(Timeframe::MS300),
            ],
            _ => &[PushFrequency::ServerDefault],
        }
    }

    pub fn supports_heatmap_timeframe(&self, tf: Timeframe) -> bool {
        match self {
            Exchange::BybitSpot
            | Exchange::MexcSpot
            | Exchange::MexcInverse
            | Exchange::MexcLinear => {
                tf != Timeframe::MS100 && tf != Timeframe::MS300 && tf != Timeframe::MS500
            }
            Exchange::BybitLinear | Exchange::BybitInverse => tf != Timeframe::MS200,
            Exchange::HyperliquidLinear | Exchange::HyperliquidSpot => {
                tf != Timeframe::MS100 && tf != Timeframe::MS200 && tf != Timeframe::MS300
            }
            _ => true,
        }
    }

    pub fn supports_kline_timeframe(&self, tf: Timeframe) -> bool {
        match self.venue() {
            Venue::Binance | Venue::Bybit | Venue::Hyperliquid | Venue::Okex => {
                Timeframe::KLINE.contains(&tf)
            }
            Venue::Coinbase => coinbase::timeframe_to_seconds(tf).is_some(),
            Venue::Mexc => {
                Timeframe::KLINE.contains(&tf)
                    && !matches!(tf, Timeframe::M3 | Timeframe::H2 | Timeframe::H12)
            }
        }
    }

    pub fn is_perps(&self) -> bool {
        matches!(
            self,
            Exchange::BinanceLinear
                | Exchange::BinanceInverse
                | Exchange::BybitLinear
                | Exchange::BybitInverse
                | Exchange::HyperliquidLinear
                | Exchange::OkexLinear
                | Exchange::OkexInverse
                | Exchange::MexcLinear
                | Exchange::MexcInverse
        )
    }

    pub fn stream_ticksize(
        &self,
        multiplier: Option<TickMultiplier>,
        server_fallback: TickMultiplier,
    ) -> StreamTicksize {
        if self.is_depth_client_aggr() {
            StreamTicksize::Client
        } else {
            StreamTicksize::ServerSide(multiplier.unwrap_or(server_fallback))
        }
    }
}

#[derive(Debug, Clone)]
pub enum Event {
    Connected(Exchange),
    Disconnected(Exchange, String),
    DepthReceived(StreamKind, u64, Arc<Depth>, Box<[Trade]>),
    KlineReceived(StreamKind, Kline),
}

#[derive(Debug, Clone, Hash)]
pub struct StreamConfig<I> {
    pub id: I,
    pub market_type: MarketKind,
    pub tick_mltp: Option<TickMultiplier>,
    pub push_freq: PushFrequency,
}

impl<I> StreamConfig<I> {
    pub fn new(
        id: I,
        exchange: Exchange,
        tick_mltp: Option<TickMultiplier>,
        push_freq: PushFrequency,
    ) -> Self {
        let market_type = exchange.market_type();
        Self {
            id,
            market_type,
            tick_mltp,
            push_freq,
        }
    }
}

pub async fn fetch_ticker_info(
    exchange: Exchange,
) -> Result<HashMap<Ticker, Option<TickerInfo>>, AdapterError> {
    let market_type = exchange.market_type();

    match exchange {
        Exchange::BinanceLinear | Exchange::BinanceInverse | Exchange::BinanceSpot => {
            binance::fetch_ticksize(market_type).await
        }
        Exchange::BybitLinear | Exchange::BybitInverse | Exchange::BybitSpot => {
            bybit::fetch_ticksize(market_type).await
        }
        Exchange::HyperliquidLinear | Exchange::HyperliquidSpot => {
            hyperliquid::fetch_ticksize(market_type).await
        }
        Exchange::OkexLinear | Exchange::OkexInverse | Exchange::OkexSpot => {
            okex::fetch_ticksize(market_type).await
        }
        Exchange::MexcLinear | Exchange::MexcInverse | Exchange::MexcSpot => {
            mexc::fetch_ticksize(market_type).await
        }
        Exchange::CoinbaseSpot => coinbase::fetch_ticksize(market_type).await,
    }
}

pub async fn fetch_ticker_prices(
    exchange: Exchange,
) -> Result<HashMap<Ticker, TickerStats>, AdapterError> {
    let market_type = exchange.market_type();

    match exchange {
        Exchange::BinanceLinear | Exchange::BinanceInverse | Exchange::BinanceSpot => {
            binance::fetch_ticker_prices(market_type).await
        }
        Exchange::BybitLinear | Exchange::BybitInverse | Exchange::BybitSpot => {
            bybit::fetch_ticker_prices(market_type).await
        }
        Exchange::HyperliquidLinear | Exchange::HyperliquidSpot => {
            hyperliquid::fetch_ticker_prices(market_type).await
        }
        Exchange::OkexLinear | Exchange::OkexInverse | Exchange::OkexSpot => {
            okex::fetch_ticker_prices(market_type).await
        }
        Exchange::MexcLinear | Exchange::MexcInverse | Exchange::MexcSpot => {
            mexc::fetch_ticker_prices(market_type).await
        }
        Exchange::CoinbaseSpot => coinbase::fetch_ticker_prices(market_type).await,
    }
}

pub async fn fetch_klines(
    ticker_info: TickerInfo,
    timeframe: Timeframe,
    range: Option<(u64, u64)>,
) -> Result<Vec<Kline>, AdapterError> {
    match ticker_info.ticker.exchange {
        Exchange::BinanceLinear | Exchange::BinanceInverse | Exchange::BinanceSpot => {
            binance::fetch_klines(ticker_info, timeframe, range).await
        }
        Exchange::BybitLinear | Exchange::BybitInverse | Exchange::BybitSpot => {
            bybit::fetch_klines(ticker_info, timeframe, range).await
        }
        Exchange::HyperliquidLinear | Exchange::HyperliquidSpot => {
            hyperliquid::fetch_klines(ticker_info, timeframe, range).await
        }
        Exchange::OkexLinear | Exchange::OkexInverse | Exchange::OkexSpot => {
            okex::fetch_klines(ticker_info, timeframe, range).await
        }
        Exchange::MexcLinear | Exchange::MexcInverse | Exchange::MexcSpot => {
            mexc::fetch_klines(ticker_info, timeframe, range).await
        }
        Exchange::CoinbaseSpot => coinbase::fetch_klines(ticker_info, timeframe, range).await,
    }
}

pub async fn fetch_open_interest(
    ticker: Ticker,
    timeframe: Timeframe,
    range: Option<(u64, u64)>,
) -> Result<Vec<OpenInterest>, AdapterError> {
    match ticker.exchange {
        Exchange::BinanceLinear | Exchange::BinanceInverse => {
            binance::fetch_historical_oi(ticker, range, timeframe).await
        }
        Exchange::BybitLinear | Exchange::BybitInverse => {
            bybit::fetch_historical_oi(ticker, range, timeframe).await
        }
        Exchange::OkexLinear | Exchange::OkexInverse => {
            okex::fetch_historical_oi(ticker, range, timeframe).await
        }
        _ => Err(AdapterError::InvalidRequest("Invalid exchange".to_string())),
    }
}

/// Historical Open Interest retention window supported by exchange APIs (29 days in milliseconds to prevent edge-boundary rejections)
pub const OI_RETENTION_MS: u64 = 29 * 24 * 60 * 60 * 1000;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Ticker;

    #[test]
    fn test_matches_trades_ignores_metadata_differences() {
        let ticker = Ticker::new("BTCUSDT", Exchange::BinanceLinear);
        let ti_pane = TickerInfo::new(ticker, 0.1, 0.001, None);
        let ti_stream = TickerInfo::new(ticker, 0.5, 0.01, Some(10.0));

        let resolved = ResolvedStream::Ready(vec![StreamKind::DepthAndTrades {
            ticker_info: ti_pane,
            depth_aggr: StreamTicksize::Client,
            push_freq: PushFrequency::ServerDefault,
        }]);

        let incoming_stream = StreamKind::DepthAndTrades {
            ticker_info: ti_stream,
            depth_aggr: StreamTicksize::Client,
            push_freq: PushFrequency::ServerDefault,
        };

        assert!(resolved.matches_trades(&incoming_stream));

        let other_ticker = Ticker::new("ETHUSDT", Exchange::BinanceLinear);
        let incoming_diff_ticker = StreamKind::DepthAndTrades {
            ticker_info: TickerInfo::new(other_ticker, 0.1, 0.001, None),
            depth_aggr: StreamTicksize::Client,
            push_freq: PushFrequency::ServerDefault,
        };
        assert!(!resolved.matches_trades(&incoming_diff_ticker));
    }

    #[test]
    fn test_unique_streams_deterministic_specs_ordering() {
        let t1 = Ticker::new("SOLUSDT", Exchange::BinanceLinear);
        let ti1 = TickerInfo::new(t1, 0.01, 0.01, None);
        let s1 = StreamKind::DepthAndTrades {
            ticker_info: ti1,
            depth_aggr: StreamTicksize::Client,
            push_freq: PushFrequency::ServerDefault,
        };

        let t2 = Ticker::new("BTCUSDT", Exchange::BinanceLinear);
        let ti2 = TickerInfo::new(t2, 0.1, 0.001, None);
        let s2 = StreamKind::DepthAndTrades {
            ticker_info: ti2,
            depth_aggr: StreamTicksize::Client,
            push_freq: PushFrequency::ServerDefault,
        };

        let t3 = Ticker::new("ETHUSDT", Exchange::BinanceLinear);
        let ti3 = TickerInfo::new(t3, 0.01, 0.001, None);
        let s3 = StreamKind::DepthAndTrades {
            ticker_info: ti3,
            depth_aggr: StreamTicksize::Client,
            push_freq: PushFrequency::ServerDefault,
        };

        // UniqueStreams with order: SOL, BTC, ETH
        let mut u1 = UniqueStreams::default();
        u1.add(s1);
        u1.add(s2);
        u1.add(s3);

        // UniqueStreams with order: ETH, SOL, BTC
        let mut u2 = UniqueStreams::default();
        u2.add(s3);
        u2.add(s1);
        u2.add(s2);

        // UniqueStreams with duplicate popout pane streams
        let mut u3 = UniqueStreams::default();
        u3.add(s2);
        u3.add(s3);
        u3.add(s1);
        u3.add(s2);
        u3.add(s1);

        let d1 = u1.depth_streams(Some(Exchange::BinanceLinear));
        let d2 = u2.depth_streams(Some(Exchange::BinanceLinear));
        let d3 = u3.depth_streams(Some(Exchange::BinanceLinear));

        assert_eq!(
            d1, d2,
            "Stream specs ordering must be deterministic regardless of insertion order"
        );
        assert_eq!(
            d1, d3,
            "Duplicate pane/popout specs must collapse and produce identical stable order"
        );
    }

    type EventStream = std::pin::Pin<Box<dyn iced_futures::futures::Stream<Item = Event> + Send>>;

    fn live_streams(info: TickerInfo) -> (EventStream, EventStream) {
        let market = info.market_type();
        let push = PushFrequency::ServerDefault;
        // Two timeframes on one connection: a candle must come under its own.
        let candles = vec![(info, Timeframe::M5), (info, Timeframe::H1)];
        match info.exchange().venue() {
            Venue::Binance => (
                Box::pin(binance::connect_kline_stream(candles, market)),
                Box::pin(binance::connect_market_stream(info, push)),
            ),
            Venue::Bybit => (
                Box::pin(bybit::connect_kline_stream(candles, market)),
                Box::pin(bybit::connect_market_stream(info, push)),
            ),
            Venue::Okex => (
                Box::pin(okex::connect_kline_stream(candles, market)),
                Box::pin(okex::connect_market_stream(info, push)),
            ),
            Venue::Mexc => (
                Box::pin(mexc::connect_kline_stream(candles, market)),
                Box::pin(mexc::connect_market_stream(info, push)),
            ),
            Venue::Coinbase => (
                Box::pin(coinbase::connect_kline_stream(candles, market)),
                Box::pin(coinbase::connect_market_stream(info, push)),
            ),
            Venue::Hyperliquid => unreachable!("has tests of its own"),
        }
    }

    /// The hourly candle of the stream against the one of the history, and the order book.
    async fn check_live_market(symbol: &str, exchange: Exchange) -> Result<(), String> {
        use iced_futures::futures::StreamExt;
        const HOUR: u64 = 3_600_000;
        const PATIENCE: std::time::Duration = std::time::Duration::from_secs(40);

        let tickers = fetch_ticker_info(exchange)
            .await
            .map_err(|e| e.to_string())?;
        let info = tickers
            .get(&Ticker::new(symbol, exchange))
            .copied()
            .flatten()
            .ok_or("no such ticker")?;
        let (mut candles, mut market) = live_streams(info);

        let live = async {
            while let Some(event) = candles.next().await {
                if let Event::KlineReceived(StreamKind::Kline { timeframe, .. }, kline) = event
                    && timeframe == Timeframe::H1
                {
                    return Ok(kline);
                }
            }
            Err("the candle stream ended")
        };
        let live = tokio::time::timeout(PATIENCE, live)
            .await
            .map_err(|_| "no hourly candle")??;
        let range = Some((live.time - 2 * HOUR, live.time + HOUR));
        let history = fetch_klines(info, Timeframe::H1, range)
            .await
            .map_err(|e| e.to_string())?;
        let same = history
            .iter()
            .find(|k| k.time == live.time)
            .ok_or("the history has no candle of that time")?;
        let ratio = live.volume.total() / same.volume.total();
        if !(0.8..1.25).contains(&ratio) {
            return Err(format!("live {:?}, history {:?}", live.volume, same.volume));
        }

        let book = async {
            while let Some(event) = market.next().await {
                if let Event::DepthReceived(_, _, depth, _) = event
                    && !depth.bids.is_empty()
                    && !depth.asks.is_empty()
                {
                    return Ok(());
                }
            }
            Err("the market stream ended")
        };
        tokio::time::timeout(PATIENCE, book)
            .await
            .map_err(|_| "no order book")??;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "network: compares live candles of every exchange with their history"]
    async fn test_live_candles_have_the_volume_of_the_history() {
        let markets = [
            ("BTCUSDT", Exchange::BinanceLinear),
            ("BTCUSD_PERP", Exchange::BinanceInverse),
            ("BTCUSDT", Exchange::BinanceSpot),
            ("BTCUSDT", Exchange::BybitLinear),
            ("BTCUSD", Exchange::BybitInverse),
            ("BTC-USDT-SWAP", Exchange::OkexLinear),
            ("BTC-USD-SWAP", Exchange::OkexInverse),
            ("BTC_USDT", Exchange::MexcLinear),
            ("BTC_USD", Exchange::MexcInverse),
            ("BTC-USD", Exchange::CoinbaseSpot),
        ];
        let checks = markets.map(|(symbol, exchange)| async move {
            let result = check_live_market(symbol, exchange).await;
            result.err().map(|e| format!("{exchange} {symbol}: {e}"))
        });
        let failed: Vec<String> = iced_futures::futures::future::join_all(checks)
            .await
            .into_iter()
            .flatten()
            .collect();
        assert!(failed.is_empty(), "{failed:#?}");
    }
}

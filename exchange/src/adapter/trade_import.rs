use super::AdapterError;
use ring::hmac;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ImportTradeSide {
    Long,
    Short,
}

impl std::fmt::Display for ImportTradeSide {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Long => write!(f, "LONG"),
            Self::Short => write!(f, "SHORT"),
        }
    }
}

pub fn compute_pnl(
    side: ImportTradeSide,
    entry_price: f64,
    exit_price: f64,
    size: f64,
    fee: f64,
) -> (f64, f64) {
    if entry_price <= 0.0 || size <= 0.0 {
        return (0.0, 0.0);
    }
    let raw_diff = match side {
        ImportTradeSide::Long => exit_price - entry_price,
        ImportTradeSide::Short => entry_price - exit_price,
    };
    let pnl = (raw_diff * size) - fee;
    let pnl_pct = (raw_diff / entry_price) * 100.0;
    (pnl, pnl_pct)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ImportExchangeKind {
    #[default]
    Hyperliquid,
    BinanceFutures,
    BinanceSpot,
    BybitLinear,
    BybitSpot,
    OkexSwap,
    OkexSpot,
}

impl ImportExchangeKind {
    pub const ALL: [Self; 7] = [
        Self::Hyperliquid,
        Self::BinanceFutures,
        Self::BinanceSpot,
        Self::BybitLinear,
        Self::BybitSpot,
        Self::OkexSwap,
        Self::OkexSpot,
    ];

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Hyperliquid => "Hyperliquid (Perps & Spot)",
            Self::BinanceFutures => "Binance (USDT-M Futures)",
            Self::BinanceSpot => "Binance (Spot)",
            Self::BybitLinear => "Bybit (Linear Perpetual)",
            Self::BybitSpot => "Bybit (Spot)",
            Self::OkexSwap => "OKX (Perpetual Swap)",
            Self::OkexSpot => "OKX (Spot)",
        }
    }

    pub fn requires_secret(&self) -> bool {
        !matches!(self, Self::Hyperliquid)
    }

    pub fn requires_passphrase(&self) -> bool {
        matches!(self, Self::OkexSwap | Self::OkexSpot)
    }

    pub fn exchange_name(&self) -> &'static str {
        match self {
            Self::Hyperliquid => "Hyperliquid",
            Self::BinanceFutures => "Binance Linear",
            Self::BinanceSpot => "Binance Spot",
            Self::BybitLinear => "Bybit Linear",
            Self::BybitSpot => "Bybit Spot",
            Self::OkexSwap => "Okex Linear",
            Self::OkexSpot => "Okex Spot",
        }
    }
}

impl std::fmt::Display for ImportExchangeKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.display_name())
    }
}

#[derive(Clone)]
pub struct ImportCredentials {
    pub exchange: ImportExchangeKind,
    pub key_or_address: String,
    pub api_secret: String,
    pub passphrase: String,
    pub symbol: Option<String>,
    pub limit: Option<usize>,
}

impl Drop for ImportCredentials {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.key_or_address.zeroize();
        self.api_secret.zeroize();
        self.passphrase.zeroize();
    }
}

/// Manual impl so API keys, secrets and passphrases never end up in logs via `{:?}`.
impl std::fmt::Debug for ImportCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportCredentials")
            .field("exchange", &self.exchange)
            .field("key_or_address", &"<redacted>")
            .field("api_secret", &"<redacted>")
            .field("passphrase", &"<redacted>")
            .field("symbol", &self.symbol)
            .field("limit", &self.limit)
            .finish()
    }
}

impl Default for ImportCredentials {
    fn default() -> Self {
        Self {
            exchange: ImportExchangeKind::Hyperliquid,
            key_or_address: String::new(),
            api_secret: String::new(),
            passphrase: String::new(),
            symbol: None,
            limit: Some(100),
        }
    }
}

/// What an exchange says about the position a fill met. A history starts in the middle of
/// things: without this, the exit of a position opened earlier looks like a new entry.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Closes {
    #[default]
    Unknown,
    /// It has a realized profit, so at least a part of it closed something.
    Something,
    /// This much of it closed a position; the rest opened one.
    Exactly(f64),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct RawFill {
    pub symbol: String,
    pub timestamp: u64,
    pub is_buy: bool,
    pub price: f64,
    pub size: f64,
    pub fee: f64,
    pub order_id: Option<String>,
    pub trade_id: Option<String>,
    pub closes: Closes,
    /// The position it belongs to when longs and shorts are held side by side (hedge mode).
    pub hedge_side: Option<ImportTradeSide>,
    /// `size` is in USD and the profit in coins (inverse contracts).
    pub is_inverse: bool,
    /// The coin of `fee` when that is neither side of the market, such as BNB.
    pub fee_coin: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImportedTrade {
    pub exchange: String,
    pub ticker: String,
    pub side: ImportTradeSide,
    pub entry_price: f64,
    pub exit_price: f64,
    pub size: f64,
    pub fee: f64,
    pub pnl: f64,
    pub pnl_percent: f64,
    pub timestamp_open: u64,
    pub timestamp_close: u64,
    pub notes: String,
}

#[derive(Debug, Clone)]
struct OpenLot {
    timestamp: u64,
    price: f64,
    size: f64,
    initial_size: f64,
    fee: f64,
}

/// Reconstructs closed trades from raw exchange fills using FIFO matching.
/// Fills are automatically sorted chronologically (oldest to newest) before processing.
/// Asymptotic complexity: O(N log N) sorting + O(N) single-pass FIFO matching = O(N log N) time, O(N) space.
///
/// Exits of positions opened before the first fill are left out: their entry is not known.
pub fn reconstruct_trades_fifo(exchange_name: &str, mut fills: Vec<RawFill>) -> Vec<ImportedTrade> {
    // Most exchanges give the newest first; fills of one millisecond must not swap places.
    if let (Some(first), Some(last)) = (fills.first(), fills.last())
        && first.timestamp > last.timestamp
    {
        fills.reverse();
    }
    fills.sort_by_key(|f| f.timestamp);

    let mut closed_trades = Vec::new();
    // Maps (ticker, side in hedge mode) -> (current_position_is_buy, deque of lots)
    type Position = (String, Option<ImportTradeSide>);
    let mut inventory: HashMap<Position, (bool, VecDeque<OpenLot>)> = HashMap::new();

    for fill in fills {
        if fill.price <= 0.0 || fill.size <= 0.0 {
            continue;
        }

        let symbol = fill.symbol.clone();
        let (is_buy_inv, lots) = inventory
            .entry((symbol.clone(), fill.hedge_side))
            .or_insert_with(|| (fill.is_buy, VecDeque::new()));

        // How much of the fill may open a position, once `closed` of it met a known one.
        let opening = |closed: f64| match fill.closes {
            Closes::Exactly(size) => (fill.size - closed.max(size)).max(0.0),
            Closes::Something if closed <= 0.0 => 0.0,
            Closes::Something | Closes::Unknown => fill.size - closed,
        };
        let lot = |size: f64| OpenLot {
            timestamp: fill.timestamp,
            price: fill.price,
            size,
            initial_size: size,
            fee: fill.fee * (size / fill.size),
        };

        if lots.is_empty() || *is_buy_inv == fill.is_buy {
            *is_buy_inv = fill.is_buy;
            let size = opening(0.0);
            if size > 1e-9 {
                lots.push_back(lot(size));
            }
            continue;
        }

        // Opposing fill: close lots FIFO
        let side = if *is_buy_inv {
            ImportTradeSide::Long
        } else {
            ImportTradeSide::Short
        };

        let mut remaining_to_close = fill.size;
        let mut matched_entry_value = 0.0;
        let mut matched_size_total = 0.0;
        let mut matched_entry_fees = 0.0;
        let mut earliest_open_ts = fill.timestamp;

        while remaining_to_close > 1e-9 {
            let Some(front) = lots.front_mut() else {
                break;
            };
            let take_size = remaining_to_close.min(front.size);

            if earliest_open_ts == fill.timestamp || front.timestamp < earliest_open_ts {
                earliest_open_ts = front.timestamp;
            }

            let entry_fee_portion = if front.initial_size > 0.0 {
                front.fee * (take_size / front.initial_size)
            } else {
                0.0
            };

            matched_entry_value += if fill.is_inverse {
                take_size / front.price
            } else {
                front.price * take_size
            };
            matched_size_total += take_size;
            matched_entry_fees += entry_fee_portion;

            front.size -= take_size;
            remaining_to_close -= take_size;

            if front.size <= 1e-9 {
                lots.pop_front();
            }
        }

        if matched_size_total > 1e-9 {
            let exit_fee_portion = if fill.size > 0.0 {
                fill.fee * (matched_size_total / fill.size)
            } else {
                0.0
            };
            let total_fee = matched_entry_fees + exit_fee_portion;
            // Of an inverse position the size is known in USD and wanted in coins. Bought and
            // sold as coins it makes the same profit in USD, at the price of the exit.
            let (avg_entry_price, coins) = if fill.is_inverse {
                (
                    matched_size_total / matched_entry_value,
                    matched_entry_value,
                )
            } else {
                (matched_entry_value / matched_size_total, matched_size_total)
            };
            let exit_price = fill.price;

            let (pnl, pnl_pct) = compute_pnl(side, avg_entry_price, exit_price, coins, total_fee);

            closed_trades.push(ImportedTrade {
                exchange: exchange_name.to_string(),
                ticker: symbol.clone(),
                side,
                entry_price: avg_entry_price,
                exit_price,
                size: coins,
                fee: total_fee,
                pnl,
                pnl_percent: pnl_pct,
                timestamp_open: earliest_open_ts,
                timestamp_close: fill.timestamp,
                notes: format!(
                    "Imported from {} | Entry: {:.4}, Exit: {:.4}, Size: {:.4}",
                    exchange_name, avg_entry_price, exit_price, coins
                ),
            });
        }

        // If the opposing fill had greater size than existing inventory, reverse position
        if remaining_to_close > 1e-9 {
            *is_buy_inv = fill.is_buy;
            let size = opening(matched_size_total);
            if size > 1e-9 {
                lots.push_back(lot(size));
            }
        }
    }

    closed_trades
}

/// A number of a JSON object, which exchanges give as text.
fn number(item: &Value, key: &str) -> Option<f64> {
    match &item[key] {
        Value::String(text) => text.parse().ok(),
        value => value.as_f64(),
    }
}

fn millis(item: &Value, key: &str) -> u64 {
    match &item[key] {
        Value::String(text) => text.parse().unwrap_or(0),
        value => value.as_u64().unwrap_or(0),
    }
}

/// The base and the quote coin of a symbol such as `BTCUSDT`, `BTC-USDT-SWAP` or `PURR/USDC`.
fn base_and_quote(symbol: &str) -> Option<(&str, &str)> {
    if let Some((base, rest)) = symbol.split_once(['-', '/']) {
        return Some((base, rest.split('-').next().unwrap_or(rest)));
    }
    [
        "FDUSD", "USDT", "USDC", "TUSD", "USD", "EUR", "BTC", "ETH", "BNB",
    ]
    .into_iter()
    .find_map(|quote| Some((symbol.strip_suffix(quote)?, quote)))
    .filter(|(base, _)| !base.is_empty())
}

fn is_dollar(coin: &str) -> bool {
    matches!(coin, "USD" | "USDT" | "USDC" | "FDUSD" | "TUSD" | "BUSD")
}

impl RawFill {
    /// Sets the fee, paid in `coin`, in the currency the profit is counted in.
    fn with_fee(mut self, fee: f64, coin: &str) -> Self {
        let (base, quote) = base_and_quote(&self.symbol).unwrap_or((&self.symbol, "USD"));
        if coin.is_empty() || coin == quote || (is_dollar(coin) && is_dollar(quote)) {
            self.fee = fee;
        } else if coin == base {
            self.fee = fee * self.price;
        } else {
            self.fee = fee;
            self.fee_coin = Some(coin.to_string());
        }
        self
    }

    /// In hedge mode the direction alone tells an entry from an exit.
    fn with_hedge_side(mut self, side: Option<ImportTradeSide>) -> Self {
        if let Some(side) = side {
            let is_entry = self.is_buy == (side == ImportTradeSide::Long);
            self.hedge_side = Some(side);
            self.closes = Closes::Exactly(if is_entry { 0.0 } else { self.size });
        }
        self
    }

    fn is_valid(&self) -> bool {
        self.price > 0.0 && self.size > 0.0
    }
}

fn hedge_side(item: &Value, key: &str) -> Option<ImportTradeSide> {
    match item[key].as_str()? {
        "LONG" | "long" => Some(ImportTradeSide::Long),
        "SHORT" | "short" => Some(ImportTradeSide::Short),
        _ => None,
    }
}

/// Coins cannot be sold short: a spot sale is always the exit of an earlier purchase.
fn spot_closes(is_buy: bool, size: f64) -> Closes {
    Closes::Exactly(if is_buy { 0.0 } else { size })
}

fn realized_closes(item: &Value, key: &str) -> Closes {
    match number(item, key) {
        Some(profit) if profit != 0.0 => Closes::Something,
        _ => Closes::Unknown,
    }
}

fn parse_hyperliquid_fill(item: &Value) -> Option<RawFill> {
    let price = number(item, "px")?;
    let size = number(item, "sz")?;
    let is_buy = item["side"].as_str()? == "B";
    // Signed, before the fill
    let closes = number(item, "startPosition").map_or(Closes::Unknown, |start| {
        let is_opposite = (start < 0.0) == is_buy && start != 0.0;
        Closes::Exactly(if is_opposite {
            start.abs().min(size)
        } else {
            0.0
        })
    });
    let fee = number(item, "fee").unwrap_or(0.0);
    let fee_token = item["feeToken"].as_str().unwrap_or("USDC");
    let fill = RawFill {
        symbol: item["coin"].as_str()?.to_string(),
        timestamp: millis(item, "time"),
        is_buy,
        price,
        size,
        // A purchase on spot is charged in the coin bought
        fee: if fee_token.starts_with("USD") {
            fee
        } else {
            fee * price
        },
        trade_id: item["tid"].as_u64().map(|id| id.to_string()),
        closes,
        ..RawFill::default()
    };
    fill.is_valid().then_some(fill)
}

fn parse_binance_fill(item: &Value, is_futures: bool) -> Option<RawFill> {
    let size = number(item, "qty")?;
    let is_buy = if is_futures {
        item["side"].as_str()?.eq_ignore_ascii_case("BUY")
    } else {
        item["isBuyer"].as_bool()?
    };
    let fill = RawFill {
        symbol: item["symbol"].as_str()?.to_string(),
        timestamp: millis(item, "time"),
        is_buy,
        price: number(item, "price")?,
        size,
        trade_id: item["id"].as_i64().map(|id| id.to_string()),
        closes: if is_futures {
            realized_closes(item, "realizedPnl")
        } else {
            spot_closes(is_buy, size)
        },
        ..RawFill::default()
    }
    .with_fee(
        number(item, "commission").unwrap_or(0.0),
        item["commissionAsset"].as_str().unwrap_or_default(),
    )
    .with_hedge_side(hedge_side(item, "positionSide"));
    fill.is_valid().then_some(fill)
}

fn parse_bybit_fill(item: &Value, is_spot: bool) -> Option<RawFill> {
    // The list also has funding payments, with the size of the position as theirs.
    if matches!(item["execType"].as_str(), Some("Funding" | "Settle")) {
        return None;
    }
    let size = number(item, "execQty")?;
    let is_buy = item["side"].as_str()?.eq_ignore_ascii_case("Buy");
    let fill = RawFill {
        symbol: item["symbol"].as_str()?.to_string(),
        timestamp: millis(item, "execTime"),
        is_buy,
        price: number(item, "execPrice")?,
        size,
        trade_id: item["execId"].as_str().map(str::to_string),
        closes: if is_spot {
            spot_closes(is_buy, size)
        } else {
            number(item, "closedSize").map_or(Closes::Unknown, Closes::Exactly)
        },
        ..RawFill::default()
    }
    .with_fee(
        number(item, "execFee").unwrap_or(0.0),
        item["feeCurrency"].as_str().unwrap_or_default(),
    );
    fill.is_valid().then_some(fill)
}

/// What a contract of an OKX swap is worth.
#[derive(Debug, Clone, Copy, PartialEq)]
struct SwapContract {
    /// In coins, or in USD for an inverse one
    value: f64,
    is_inverse: bool,
}

fn parse_okx_contracts(instruments: &Value) -> HashMap<String, SwapContract> {
    let contract = |item: &Value| {
        let contract = SwapContract {
            value: number(item, "ctVal")? * number(item, "ctMult").unwrap_or(1.0),
            is_inverse: item["ctType"] == "inverse",
        };
        Some((item["instId"].as_str()?.to_string(), contract))
    };
    let items = instruments["data"].as_array();
    items.into_iter().flatten().filter_map(contract).collect()
}

/// `contracts` are those of the swaps, `None` for spot. OKX gives the size of a swap's fill in
/// contracts.
fn parse_okx_fill(
    item: &Value,
    contracts: Option<&HashMap<String, SwapContract>>,
) -> Option<RawFill> {
    let symbol = item["instId"].as_str()?.to_string();
    let is_buy = item["side"].as_str()?.eq_ignore_ascii_case("buy");
    let mut size = number(item, "fillSz")?;
    let (closes, is_inverse) = match contracts {
        None => (spot_closes(is_buy, size), false),
        Some(contracts) => {
            let Some(contract) = contracts.get(&symbol) else {
                log::warn!("OKX import: the contract size of {symbol} is not known, fill skipped");
                return None;
            };
            size *= contract.value;
            (realized_closes(item, "fillPnl"), contract.is_inverse)
        }
    };
    let fill = RawFill {
        symbol,
        timestamp: millis(item, "ts"),
        is_buy,
        price: number(item, "fillPx")?,
        size,
        trade_id: item["tradeId"].as_str().map(str::to_string),
        closes,
        is_inverse,
        ..RawFill::default()
    }
    // Negative when charged, positive for a rebate
    .with_fee(
        -number(item, "fee").unwrap_or(0.0),
        item["feeCcy"].as_str().unwrap_or_default(),
    )
    .with_hedge_side(hedge_side(item, "posSide"));
    fill.is_valid().then_some(fill)
}

/// Turns the fees paid in a third coin into dollars. `prices` are the daily opens of the coins,
/// oldest first; a fee without a price is not counted.
fn value_fees(fills: &mut [RawFill], prices: &HashMap<String, Vec<(u64, f64)>>) {
    for fill in fills {
        let Some(coin) = fill.fee_coin.take() else {
            continue;
        };
        let is_in_dollars = base_and_quote(&fill.symbol).is_none_or(|(_, quote)| is_dollar(quote));
        let price = prices
            .get(&coin)
            .filter(|_| is_in_dollars)
            .and_then(|days| days.iter().rev().find(|(day, _)| *day <= fill.timestamp));
        fill.fee = match price {
            Some((_, price)) => fill.fee * price,
            None => {
                log::warn!("Import: a fee in {coin} on {} is not counted", fill.symbol);
                0.0
            }
        };
    }
}

/// Daily prices of the coins fees were paid in, from Binance.
async fn fetch_fee_coin_prices(fills: &[RawFill]) -> HashMap<String, Vec<(u64, f64)>> {
    const DAY_MS: u64 = 86_400_000;
    let mut since: HashMap<&str, u64> = HashMap::new();
    for fill in fills {
        if let Some(coin) = fill.fee_coin.as_deref() {
            let first = since.entry(coin).or_insert(fill.timestamp);
            *first = fill.timestamp.min(*first);
        }
    }

    let mut prices = HashMap::new();
    for (coin, first) in since {
        let url = format!(
            "https://api.binance.com/api/v3/klines?symbol={coin}USDT&interval=1d&limit=1000&startTime={}",
            first / DAY_MS * DAY_MS
        );
        let rows: Result<Vec<Value>, _> = async {
            let response = crate::limiter::HTTP_CLIENT.get(&url).send().await?;
            response.error_for_status()?.json().await
        }
        .await;
        match rows {
            Ok(rows) => {
                let day = |row: &Value| Some((row[0].as_u64()?, row[1].as_str()?.parse().ok()?));
                prices.insert(coin.to_string(), rows.iter().filter_map(day).collect());
            }
            Err(e) => log::warn!("Import: no price of {coin} for fees: {e}"),
        }
    }
    prices
}

fn sign_hmac_sha256_hex(secret: &str, message: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let signature = hmac::sign(&key, message.as_bytes());
    hex::encode(signature.as_ref())
}

fn sign_hmac_sha256_base64(secret: &str, message: &str) -> String {
    use base64::Engine;
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let signature = hmac::sign(&key, message.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(signature.as_ref())
}

/// Fetches trade history from the configured exchange and reconstructs closed trades.
pub async fn fetch_exchange_trades(
    creds: &ImportCredentials,
) -> Result<Vec<ImportedTrade>, AdapterError> {
    let client = &*crate::limiter::HTTP_CLIENT;

    match creds.exchange {
        ImportExchangeKind::Hyperliquid => {
            let address = creds.key_or_address.trim();
            if address.is_empty() {
                return Err(AdapterError::InvalidRequest(
                    "Wallet address is required for Hyperliquid import".to_string(),
                ));
            }

            let body = serde_json::json!({
                "type": "userFills",
                "user": address
            });

            let resp = client
                .post("https://api.hyperliquid.xyz/info")
                .json(&body)
                .send()
                .await
                .map_err(AdapterError::FetchError)?;

            let status = resp.status();
            if !status.is_success() {
                let err_text = resp.text().await.unwrap_or_default();
                return Err(AdapterError::InvalidRequest(format!(
                    "Hyperliquid API error {status}: {err_text}"
                )));
            }

            let fills_json: Value = resp.json().await.map_err(AdapterError::FetchError)?;
            let fills_array = fills_json.as_array().ok_or_else(|| {
                AdapterError::ParseError(
                    "Expected JSON array of userFills from Hyperliquid".to_string(),
                )
            })?;

            let wanted = creds.symbol.as_deref().map(str::trim).unwrap_or_default();
            let raw_fills = fills_array
                .iter()
                .filter_map(parse_hyperliquid_fill)
                .filter(|fill| wanted.is_empty() || fill.symbol.eq_ignore_ascii_case(wanted))
                .collect();

            Ok(reconstruct_trades_fifo(
                creds.exchange.exchange_name(),
                raw_fills,
            ))
        }

        ImportExchangeKind::BinanceFutures | ImportExchangeKind::BinanceSpot => {
            let api_key = creds.key_or_address.trim();
            let secret = creds.api_secret.trim();
            if api_key.is_empty() || secret.is_empty() {
                return Err(AdapterError::InvalidRequest(
                    "API Key and Secret are required for Binance import".to_string(),
                ));
            }

            let symbol = creds
                .symbol
                .as_deref()
                .map(|s| s.trim().to_uppercase())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "BTCUSDT".to_string());

            let now_ms = chrono::Utc::now().timestamp_millis();
            let limit = creds.limit.unwrap_or(100).min(1000);

            let is_futures = creds.exchange == ImportExchangeKind::BinanceFutures;
            let (url_base, endpoint) = if is_futures {
                ("https://fapi.binance.com", "/fapi/v1/userTrades")
            } else {
                ("https://api.binance.com", "/api/v3/myTrades")
            };

            let query = format!("symbol={symbol}&limit={limit}&timestamp={now_ms}&recvWindow=5000");
            let signature = sign_hmac_sha256_hex(secret, &query);
            let full_url = format!("{url_base}{endpoint}?{query}&signature={signature}");

            let resp = client
                .get(&full_url)
                .header("X-MBX-APIKEY", api_key)
                .send()
                .await
                .map_err(AdapterError::FetchError)?;

            let status = resp.status();
            if !status.is_success() {
                let err_text = resp.text().await.unwrap_or_default();
                return Err(AdapterError::InvalidRequest(format!(
                    "Binance API error {status}: {err_text}"
                )));
            }

            let fills_json: Value = resp.json().await.map_err(AdapterError::FetchError)?;
            let fills_array = fills_json.as_array().ok_or_else(|| {
                AdapterError::ParseError("Expected JSON array of trades from Binance".to_string())
            })?;

            let mut raw_fills: Vec<RawFill> = fills_array
                .iter()
                .filter_map(|item| parse_binance_fill(item, is_futures))
                .collect();
            let prices = fetch_fee_coin_prices(&raw_fills).await;
            value_fees(&mut raw_fills, &prices);

            Ok(reconstruct_trades_fifo(
                creds.exchange.exchange_name(),
                raw_fills,
            ))
        }

        ImportExchangeKind::BybitLinear | ImportExchangeKind::BybitSpot => {
            let api_key = creds.key_or_address.trim();
            let secret = creds.api_secret.trim();
            if api_key.is_empty() || secret.is_empty() {
                return Err(AdapterError::InvalidRequest(
                    "API Key and Secret are required for Bybit import".to_string(),
                ));
            }

            let category = if creds.exchange == ImportExchangeKind::BybitLinear {
                "linear"
            } else {
                "spot"
            };
            let limit = creds.limit.unwrap_or(100).min(100);
            let mut query = format!("category={category}&limit={limit}");
            if let Some(ref sym) = creds.symbol
                && !sym.trim().is_empty()
            {
                query.push_str(&format!("&symbol={}", sym.trim().to_uppercase()));
            }

            let now_ms = chrono::Utc::now().timestamp_millis();
            let recv_window = "5000";
            let sign_payload = format!("{now_ms}{api_key}{recv_window}{query}");
            let signature = sign_hmac_sha256_hex(secret, &sign_payload);

            let full_url = format!("https://api.bybit.com/v5/execution/list?{query}");
            let resp = client
                .get(&full_url)
                .header("X-BAPI-API-KEY", api_key)
                .header("X-BAPI-TIMESTAMP", now_ms.to_string())
                .header("X-BAPI-RECV-WINDOW", recv_window)
                .header("X-BAPI-SIGN", signature)
                .send()
                .await
                .map_err(AdapterError::FetchError)?;

            let status = resp.status();
            if !status.is_success() {
                let err_text = resp.text().await.unwrap_or_default();
                return Err(AdapterError::InvalidRequest(format!(
                    "Bybit API error {status}: {err_text}"
                )));
            }

            let data_json: Value = resp.json().await.map_err(AdapterError::FetchError)?;
            let list = data_json["result"]["list"].as_array().ok_or_else(|| {
                AdapterError::ParseError("Expected result.list array from Bybit".to_string())
            })?;

            let is_spot = creds.exchange == ImportExchangeKind::BybitSpot;
            let mut raw_fills: Vec<RawFill> = list
                .iter()
                .filter_map(|item| parse_bybit_fill(item, is_spot))
                .collect();
            let prices = fetch_fee_coin_prices(&raw_fills).await;
            value_fees(&mut raw_fills, &prices);

            Ok(reconstruct_trades_fifo(
                creds.exchange.exchange_name(),
                raw_fills,
            ))
        }

        ImportExchangeKind::OkexSwap | ImportExchangeKind::OkexSpot => {
            let api_key = creds.key_or_address.trim();
            let secret = creds.api_secret.trim();
            let passphrase = creds.passphrase.trim();
            if api_key.is_empty() || secret.is_empty() || passphrase.is_empty() {
                return Err(AdapterError::InvalidRequest(
                    "API Key, Secret, and Passphrase are required for OKX import".to_string(),
                ));
            }

            let inst_type = if creds.exchange == ImportExchangeKind::OkexSwap {
                "SWAP"
            } else {
                "SPOT"
            };
            let mut query = format!(
                "instType={inst_type}&limit={}",
                creds.limit.unwrap_or(100).min(100)
            );
            if let Some(ref sym) = creds.symbol
                && !sym.trim().is_empty()
            {
                query.push_str(&format!("&instId={}", sym.trim().to_uppercase()));
            }

            let now = chrono::Utc::now();
            let timestamp = now.format("%Y-%m-%dT%H:%M:%S.000Z").to_string();
            let path_and_query = format!("/api/v5/trade/fills-history?{query}");
            let sign_payload = format!("{timestamp}GET{path_and_query}");
            let signature = sign_hmac_sha256_base64(secret, &sign_payload);

            let full_url = format!("https://www.okx.com{path_and_query}");
            let resp = client
                .get(&full_url)
                .header("OK-ACCESS-KEY", api_key)
                .header("OK-ACCESS-SIGN", signature)
                .header("OK-ACCESS-TIMESTAMP", timestamp)
                .header("OK-ACCESS-PASSPHRASE", passphrase)
                .send()
                .await
                .map_err(AdapterError::FetchError)?;

            let status = resp.status();
            if !status.is_success() {
                let err_text = resp.text().await.unwrap_or_default();
                return Err(AdapterError::InvalidRequest(format!(
                    "OKX API error {status}: {err_text}"
                )));
            }

            let data_json: Value = resp.json().await.map_err(AdapterError::FetchError)?;
            let list = data_json["data"].as_array().ok_or_else(|| {
                AdapterError::ParseError("Expected data array from OKX".to_string())
            })?;

            let contracts = if creds.exchange == ImportExchangeKind::OkexSwap {
                let instruments: Value = client
                    .get("https://www.okx.com/api/v5/public/instruments?instType=SWAP")
                    .send()
                    .await
                    .map_err(AdapterError::FetchError)?
                    .json()
                    .await
                    .map_err(AdapterError::FetchError)?;
                let contracts = parse_okx_contracts(&instruments);
                if contracts.is_empty() {
                    return Err(AdapterError::ParseError(
                        "OKX gave no contract sizes".to_string(),
                    ));
                }
                Some(contracts)
            } else {
                None
            };
            let mut raw_fills: Vec<RawFill> = list
                .iter()
                .filter_map(|item| parse_okx_fill(item, contracts.as_ref()))
                .collect();
            let prices = fetch_fee_coin_prices(&raw_fills).await;
            value_fees(&mut raw_fills, &prices);

            Ok(reconstruct_trades_fifo(
                creds.exchange.exchange_name(),
                raw_fills,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_import_credentials_debug_redacts_secrets() {
        let creds = ImportCredentials {
            exchange: ImportExchangeKind::OkexSwap,
            key_or_address: "AKIA-KEY-123".into(),
            api_secret: "SUPER-SECRET-456".into(),
            passphrase: "PASSPHRASE-789".into(),
            symbol: Some("BTC-USDT-SWAP".into()),
            limit: Some(50),
        };
        let rendered = format!("{creds:?} {creds:#?}");
        for secret in ["AKIA-KEY-123", "SUPER-SECRET-456", "PASSPHRASE-789"] {
            assert!(!rendered.contains(secret), "Debug output leaked {secret}");
        }
        assert!(rendered.contains("BTC-USDT-SWAP"));
        assert!(rendered.contains("<redacted>"));
    }

    #[test]
    fn test_fifo_single_long_trade() {
        let fills = vec![
            RawFill {
                symbol: "BTCUSDT".to_string(),
                timestamp: 1000,
                is_buy: true,
                price: 50000.0,
                size: 1.0,
                fee: 10.0,
                order_id: None,
                trade_id: None,
                ..RawFill::default()
            },
            RawFill {
                symbol: "BTCUSDT".to_string(),
                timestamp: 2000,
                is_buy: false,
                price: 55000.0,
                size: 1.0,
                fee: 11.0,
                order_id: None,
                trade_id: None,
                ..RawFill::default()
            },
        ];

        let trades = reconstruct_trades_fifo("Binance Linear", fills);
        assert_eq!(trades.len(), 1);
        let t = &trades[0];
        assert_eq!(t.side, ImportTradeSide::Long);
        assert_eq!(t.entry_price, 50000.0);
        assert_eq!(t.exit_price, 55000.0);
        assert_eq!(t.size, 1.0);
        assert_eq!(t.fee, 21.0);
        assert_eq!(t.pnl, 4979.0); // (55000 - 50000)*1.0 - 21.0
        assert_eq!(t.timestamp_open, 1000);
        assert_eq!(t.timestamp_close, 2000);
    }

    #[test]
    fn test_fifo_partial_fills_and_multiple_entries() {
        let fills = vec![
            RawFill {
                symbol: "ETHUSDT".to_string(),
                timestamp: 100,
                is_buy: true,
                price: 2000.0,
                size: 2.0,
                fee: 2.0,
                order_id: None,
                trade_id: None,
                ..RawFill::default()
            },
            RawFill {
                symbol: "ETHUSDT".to_string(),
                timestamp: 200,
                is_buy: true,
                price: 3000.0,
                size: 2.0,
                fee: 3.0,
                order_id: None,
                trade_id: None,
                ..RawFill::default()
            },
            RawFill {
                symbol: "ETHUSDT".to_string(),
                timestamp: 300,
                is_buy: false,
                price: 2500.0,
                size: 3.0,
                fee: 4.5,
                order_id: None,
                trade_id: None,
                ..RawFill::default()
            },
        ];

        let trades = reconstruct_trades_fifo("Hyperliquid", fills);
        assert_eq!(trades.len(), 1);
        let t = &trades[0];
        assert_eq!(t.side, ImportTradeSide::Long);
        assert_eq!(t.size, 3.0);
        assert!((t.entry_price - 2333.3333333333335).abs() < 1e-6);
        assert_eq!(t.exit_price, 2500.0);
        assert!((t.fee - 8.0).abs() < 1e-6);
        assert!((t.pnl - 492.0).abs() < 1e-6);
        assert_eq!(t.timestamp_open, 100);
        assert_eq!(t.timestamp_close, 300);
    }

    #[test]
    fn test_fifo_position_reversal() {
        let fills = vec![
            RawFill {
                symbol: "BTCUSDT".to_string(),
                timestamp: 10,
                is_buy: true,
                price: 50000.0,
                size: 1.0,
                fee: 1.0,
                order_id: None,
                trade_id: None,
                ..RawFill::default()
            },
            RawFill {
                symbol: "BTCUSDT".to_string(),
                timestamp: 20,
                is_buy: false,
                price: 60000.0,
                size: 2.0,
                fee: 2.0,
                order_id: None,
                trade_id: None,
                ..RawFill::default()
            },
            RawFill {
                symbol: "BTCUSDT".to_string(),
                timestamp: 30,
                is_buy: true,
                price: 55000.0,
                size: 1.0,
                fee: 1.0,
                order_id: None,
                trade_id: None,
                ..RawFill::default()
            },
        ];

        let trades = reconstruct_trades_fifo("Bybit Linear", fills);
        assert_eq!(trades.len(), 2);

        // Trade 1: Long
        assert_eq!(trades[0].side, ImportTradeSide::Long);
        assert_eq!(trades[0].size, 1.0);
        assert_eq!(trades[0].entry_price, 50000.0);
        assert_eq!(trades[0].exit_price, 60000.0);
        assert_eq!(trades[0].fee, 2.0);
        assert_eq!(trades[0].pnl, 9998.0);

        // Trade 2: Short
        assert_eq!(trades[1].side, ImportTradeSide::Short);
        assert_eq!(trades[1].size, 1.0);
        assert_eq!(trades[1].entry_price, 60000.0);
        assert_eq!(trades[1].exit_price, 55000.0);
        assert_eq!(trades[1].fee, 2.0);
        assert_eq!(trades[1].pnl, 4998.0);
    }

    #[test]
    fn test_import_credentials_debug_redacted_and_drop_clean() {
        let creds = ImportCredentials {
            exchange: ImportExchangeKind::BinanceFutures,
            key_or_address: "api-key-12345".to_string(),
            api_secret: "super-secret-xyz".to_string(),
            passphrase: "passphrase-999".to_string(),
            symbol: Some("BTCUSDT".to_string()),
            limit: Some(50),
        };
        let dbg = format!("{creds:?}");
        assert!(!dbg.contains("api-key-12345"));
        assert!(!dbg.contains("super-secret-xyz"));
        assert!(!dbg.contains("passphrase-999"));
        assert!(dbg.contains("<redacted>"));
        drop(creds);
    }

    fn fifo(fills: Vec<RawFill>) -> Vec<ImportedTrade> {
        reconstruct_trades_fifo("Test", fills)
    }

    fn okx_contracts() -> HashMap<String, SwapContract> {
        parse_okx_contracts(&serde_json::json!({ "code": "0", "data": [
            { "instId": "BTC-USDT-SWAP", "ctVal": "0.01", "ctMult": "1", "ctType": "linear" },
            { "instId": "BTC-USD-SWAP", "ctVal": "100", "ctMult": "1", "ctType": "inverse" },
        ]}))
    }

    fn okx_fill(
        symbol: &str,
        side: &str,
        price: &str,
        pnl: &str,
        fee: [&str; 2],
        ts: &str,
    ) -> Value {
        serde_json::json!({
            "instId": symbol, "side": side, "posSide": "net", "fillSz": "2", "fillPx": price,
            "fillPnl": pnl, "fee": fee[0], "feeCcy": fee[1], "ts": ts, "tradeId": "1"
        })
    }

    #[test]
    fn test_okx_contracts_are_turned_into_coins() {
        let contracts = okx_contracts();
        let usdt = "BTC-USDT-SWAP";
        let fills = [
            okx_fill(usdt, "buy", "50000", "0", ["-0.5", "USDT"], "1"),
            okx_fill(usdt, "sell", "51000", "20", ["0.1", "USDT"], "2"),
        ];
        let parse = |f| parse_okx_fill(f, Some(&contracts)).unwrap();
        let trades = fifo(fills.iter().map(parse).collect());
        assert_eq!(trades.len(), 1);
        // 2 contracts of 0.01 BTC; a rebate lowers the fee
        assert!((trades[0].size - 0.02).abs() < 1e-12);
        assert!((trades[0].fee - 0.4).abs() < 1e-9);
        assert!((trades[0].pnl - 19.6).abs() < 1e-9);

        let unknown = okx_fill("OLD-USDT-SWAP", "buy", "1", "0", ["0", "USDT"], "1");
        assert!(parse_okx_fill(&unknown, Some(&contracts)).is_none());
    }

    #[test]
    fn test_an_inverse_swap_makes_its_profit_in_coins() {
        let contracts = okx_contracts();
        let usd = "BTC-USD-SWAP";
        let fills = [
            okx_fill(usd, "buy", "40000", "0", ["-0.00001", "BTC"], "1"),
            okx_fill(usd, "sell", "50000", "0.001", ["0", "BTC"], "2"),
        ];
        let parse = |f| parse_okx_fill(f, Some(&contracts)).unwrap();
        let trades = fifo(fills.iter().map(parse).collect());
        // 200 USD x (1/40000 - 1/50000) = 0.001 BTC, 50 USD at the exit, less 0.4 of the fee
        assert!((trades[0].pnl - 49.6).abs() < 1e-9, "{:?}", trades[0]);
        assert!((trades[0].size - 0.005).abs() < 1e-12);
        assert!((trades[0].entry_price - 40_000.0).abs() < 1e-6);
    }

    #[test]
    fn test_bybit_funding_is_not_a_trade() {
        let exec = |kind: &str, side: &str, closed: &str, ts: &str| {
            serde_json::json!({
                "symbol": "BTCUSDT", "execType": kind, "side": side, "execPrice": "50000",
                "execQty": "1", "closedSize": closed, "execFee": "1", "feeCurrency": "",
                "execTime": ts, "execId": "x"
            })
        };
        let list = [
            exec("Trade", "Buy", "0", "1"),
            exec("Funding", "Sell", "0", "2"),
            exec("Trade", "Sell", "1", "3"),
        ];
        let trades = fifo(
            list.iter()
                .filter_map(|x| parse_bybit_fill(x, false))
                .collect(),
        );
        assert_eq!(trades.len(), 1);
        assert_eq!(
            (trades[0].timestamp_open, trades[0].timestamp_close),
            (1, 3)
        );
    }

    #[test]
    fn test_exit_of_an_older_position_does_not_turn_the_next_trades_over() {
        // Held before the history: 3. It is sold, then 1 is bought and sold with a profit.
        let fill = |is_buy, price, size, start: f64, time| {
            parse_hyperliquid_fill(&serde_json::json!({
                "coin": "ETH", "px": format!("{price}"), "sz": format!("{size}"),
                "side": if is_buy { "B" } else { "A" }, "time": time, "fee": "0",
                "feeToken": "USDC", "startPosition": format!("{start}"), "tid": time
            }))
            .unwrap()
        };
        let trades = fifo(vec![
            fill(false, 2000.0, 3.0, 3.0, 1),
            fill(true, 1900.0, 1.0, 0.0, 2),
            fill(false, 1950.0, 1.0, 1.0, 3),
            // sells 2 with 1 held: closes 1 and opens a short of 1
            fill(true, 1900.0, 1.0, 0.0, 4),
            fill(false, 1950.0, 2.0, 1.0, 5),
            fill(true, 1900.0, 1.0, -1.0, 6),
        ]);
        let sides: Vec<_> = trades.iter().map(|t| (t.side, t.pnl)).collect();
        assert_eq!(
            sides,
            [
                (ImportTradeSide::Long, 50.0),
                (ImportTradeSide::Long, 50.0),
                (ImportTradeSide::Short, 50.0)
            ]
        );
    }

    fn binance_futures(side: &str, position: &str, price: &str, pnl: &str, time: u64) -> RawFill {
        let item = serde_json::json!({
            "symbol": "BTCUSDT", "side": side, "positionSide": position, "price": price,
            "qty": "1", "realizedPnl": pnl, "commission": "0", "commissionAsset": "USDT",
            "time": time, "id": time
        });
        parse_binance_fill(&item, true).unwrap()
    }

    #[test]
    fn test_binance_exit_of_an_older_position_is_seen_by_its_profit() {
        let trades = fifo(vec![
            binance_futures("SELL", "BOTH", "50000", "120", 1),
            binance_futures("BUY", "BOTH", "49000", "0", 2),
            binance_futures("SELL", "BOTH", "49500", "500", 3),
        ]);
        assert_eq!(trades.len(), 1);
        assert_eq!(
            (trades[0].side, trades[0].pnl),
            (ImportTradeSide::Long, 500.0)
        );
    }

    #[test]
    fn test_hedge_mode_keeps_long_and_short_apart() {
        let trades = fifo(vec![
            binance_futures("BUY", "LONG", "50000", "0", 1),
            binance_futures("SELL", "SHORT", "50000", "0", 2),
            binance_futures("SELL", "LONG", "51000", "1000", 3),
            binance_futures("BUY", "SHORT", "49000", "1000", 4),
        ]);
        let result: Vec<_> = trades.iter().map(|t| (t.side, t.pnl)).collect();
        assert_eq!(
            result,
            [
                (ImportTradeSide::Long, 1000.0),
                (ImportTradeSide::Short, 1000.0)
            ]
        );
    }

    fn binance_spot(is_buyer: bool, price: &str, fee: [&str; 2], time: u64) -> RawFill {
        let item = serde_json::json!({
            "symbol": "BTCUSDT", "isBuyer": is_buyer, "price": price, "qty": "1",
            "commission": fee[0], "commissionAsset": fee[1], "time": time, "id": time
        });
        parse_binance_fill(&item, false).unwrap()
    }

    #[test]
    fn test_a_spot_sale_opens_nothing() {
        let trades = fifo(vec![
            binance_spot(false, "50000", ["0", "USDT"], 1),
            binance_spot(true, "49000", ["0", "USDT"], 2),
        ]);
        assert!(trades.is_empty(), "{trades:?}");
    }

    #[test]
    fn test_fees_in_coins_are_counted_in_dollars() {
        const DAY: u64 = 86_400_000;
        let mut fills = vec![
            binance_spot(true, "50000", ["0.001", "BTC"], DAY + 5),
            binance_spot(false, "50000", ["0.1", "BNB"], 2 * DAY + 5),
            binance_spot(false, "50000", ["7", "XYZ"], 2 * DAY + 5),
        ];
        let bnb = vec![(DAY, 600.0), (2 * DAY, 700.0), (3 * DAY, 800.0)];
        value_fees(&mut fills, &HashMap::from([("BNB".to_string(), bnb)]));
        let fees: Vec<f64> = fills.iter().map(|f| f.fee).collect();
        assert_eq!(fees, [50.0, 70.0, 0.0]);
    }

    #[test]
    fn test_symbols_are_split_into_coins() {
        assert_eq!(base_and_quote("BNBUSDT"), Some(("BNB", "USDT")));
        assert_eq!(base_and_quote("ETHBTC"), Some(("ETH", "BTC")));
        assert_eq!(base_and_quote("BTC-USD-SWAP"), Some(("BTC", "USD")));
        assert_eq!(base_and_quote("PURR/USDC"), Some(("PURR", "USDC")));
        assert_eq!(base_and_quote("BTC"), None);
    }
}

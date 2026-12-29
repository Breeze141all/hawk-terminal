use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const JOURNAL_PATH: &str = "journal.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum JournalMode {
    Disabled,
    #[default]
    Basic,
    Extended,
}

impl JournalMode {
    pub const ALL: [Self; 3] = [Self::Disabled, Self::Basic, Self::Extended];
}

impl std::fmt::Display for JournalMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JournalMode::Disabled => write!(f, "Disabled"),
            JournalMode::Basic => write!(f, "Basic (Sidebar)"),
            JournalMode::Extended => write!(f, "Extended (Window)"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TradeSide {
    Long,
    Short,
}

impl std::fmt::Display for TradeSide {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TradeSide::Long => write!(f, "LONG"),
            TradeSide::Short => write!(f, "SHORT"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TradeStatus {
    Open,
    Closed,
    Cancelled,
}

impl std::fmt::Display for TradeStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TradeStatus::Open => write!(f, "Open"),
            TradeStatus::Closed => write!(f, "Closed"),
            TradeStatus::Cancelled => write!(f, "Cancelled"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct JournalEntry {
    pub id: Uuid,
    pub timestamp_open: u64,
    pub timestamp_close: Option<u64>,
    pub exchange: String,
    pub ticker: String,
    pub side: TradeSide,
    pub entry_price: f64,
    pub exit_price: Option<f64>,
    pub size: f64,
    pub fee: f64,
    pub pnl: Option<f64>,
    pub pnl_percent: Option<f64>,
    pub status: TradeStatus,
    pub setup_tag: Option<String>,
    pub notes: String,
    #[serde(default)]
    pub images: Vec<String>,
    #[serde(default)]
    pub stop_price: Option<f64>,
    #[serde(default)]
    pub target_price: Option<f64>,
    #[serde(default)]
    pub drawing_id: Option<Uuid>,
}

impl JournalEntry {
    pub fn new(
        exchange: String,
        ticker: String,
        side: TradeSide,
        entry_price: f64,
        size: f64,
        fee: f64,
        setup_tag: Option<String>,
        notes: String,
    ) -> Self {
        let now = chrono::Utc::now().timestamp_millis() as u64;
        Self {
            id: Uuid::new_v4(),
            timestamp_open: now,
            timestamp_close: None,
            exchange,
            ticker,
            side,
            entry_price,
            exit_price: None,
            size,
            fee,
            pnl: None,
            pnl_percent: None,
            status: TradeStatus::Open,
            setup_tag,
            notes,
            images: Vec::new(),
            stop_price: None,
            target_price: None,
            drawing_id: None,
        }
    }

    pub fn with_images(mut self, images: Vec<String>) -> Self {
        self.images = images;
        self
    }

    pub fn with_targets(mut self, stop_price: Option<f64>, target_price: Option<f64>) -> Self {
        self.stop_price = stop_price;
        self.target_price = target_price;
        self
    }

    pub fn with_drawing_id(mut self, drawing_id: Option<Uuid>) -> Self {
        self.drawing_id = drawing_id;
        self
    }

    pub fn planned_rr(&self) -> Option<f64> {
        let (Some(sl), Some(tp)) = (self.stop_price, self.target_price) else {
            return None;
        };
        let risk = (self.entry_price - sl).abs();
        let reward = (tp - self.entry_price).abs();
        if risk > 1e-6 {
            Some(reward / risk)
        } else {
            None
        }
    }

    pub fn realized_rr(&self) -> Option<f64> {
        let (Some(exit), Some(sl)) = (self.exit_price, self.stop_price) else {
            return None;
        };
        let risk = (self.entry_price - sl).abs();
        if risk <= 1e-6 {
            return None;
        }
        let diff = match self.side {
            TradeSide::Long => exit - self.entry_price,
            TradeSide::Short => self.entry_price - exit,
        };
        Some(diff / risk)
    }

    pub fn close(&mut self, exit_price: f64, close_fee: f64) {
        let now = chrono::Utc::now().timestamp_millis() as u64;
        self.timestamp_close = Some(now);
        self.exit_price = Some(exit_price);
        self.fee += close_fee;
        self.status = TradeStatus::Closed;

        let (pnl, pnl_pct) =
            compute_pnl(self.side, self.entry_price, exit_price, self.size, self.fee);
        self.pnl = Some(pnl);
        self.pnl_percent = Some(pnl_pct);
    }

    pub fn recompute_pnl(&mut self) {
        if let Some(exit_price) = self.exit_price {
            let (pnl, pnl_pct) =
                compute_pnl(self.side, self.entry_price, exit_price, self.size, self.fee);
            self.pnl = Some(pnl);
            self.pnl_percent = Some(pnl_pct);
        } else {
            self.pnl = None;
            self.pnl_percent = None;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PositionAutofill {
    pub ticker: String,
    pub exchange: String,
    pub side: TradeSide,
    pub entry_price: f64,
    pub stop_price: f64,
    pub target_price: f64,
    pub timestamp_open: u64,
    #[serde(default)]
    pub timestamp_close: Option<u64>,
    #[serde(default)]
    pub exit_price: Option<f64>,
    #[serde(default)]
    pub is_closed: bool,
    #[serde(default)]
    pub drawing_id: Option<Uuid>,
    pub notes: String,
}

impl PositionAutofill {
    pub fn new(
        ticker: String,
        exchange: String,
        side: TradeSide,
        entry_price: f64,
        stop_price: f64,
        target_price: f64,
        timestamp_open: u64,
    ) -> Self {
        let risk = (entry_price - stop_price).abs();
        let reward = (target_price - entry_price).abs();
        let risk_pct = if entry_price > 0.0 {
            (risk / entry_price) * 100.0
        } else {
            0.0
        };
        let reward_pct = if entry_price > 0.0 {
            (reward / entry_price) * 100.0
        } else {
            0.0
        };
        let rr = if risk > 1e-6 { reward / risk } else { 0.0 };

        let notes = match side {
            TradeSide::Long => format!(
                "SL: {:.2} (-{:.2}%) | TP: {:.2} (+{:.2}%) | R:R: 1:{:.2}",
                stop_price, risk_pct, target_price, reward_pct, rr
            ),
            TradeSide::Short => format!(
                "SL: {:.2} (+{:.2}%) | TP: {:.2} (-{:.2}%) | R:R: 1:{:.2}",
                stop_price, risk_pct, target_price, reward_pct, rr
            ),
        };

        Self {
            ticker,
            exchange,
            side,
            entry_price,
            stop_price,
            target_price,
            timestamp_open,
            timestamp_close: None,
            exit_price: None,
            is_closed: false,
            drawing_id: None,
            notes,
        }
    }

    pub fn with_outcome(
        mut self,
        timestamp_close: Option<u64>,
        exit_price: Option<f64>,
        is_closed: bool,
        drawing_id: Option<Uuid>,
    ) -> Self {
        self.timestamp_close = timestamp_close;
        self.exit_price = exit_price;
        self.is_closed = is_closed;
        self.drawing_id = drawing_id;
        self
    }
}

pub fn compute_pnl(
    side: TradeSide,
    entry_price: f64,
    exit_price: f64,
    size: f64,
    fee: f64,
) -> (f64, f64) {
    if entry_price <= 0.0 || size <= 0.0 {
        return (0.0, 0.0);
    }

    let raw_diff = match side {
        TradeSide::Long => exit_price - entry_price,
        TradeSide::Short => entry_price - exit_price,
    };

    let pnl = (raw_diff * size) - fee;
    let pnl_pct = (raw_diff / entry_price) * 100.0;

    (pnl, pnl_pct)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct JournalStats {
    pub total_trades: usize,
    pub open_trades: usize,
    pub closed_trades: usize,
    pub winning_trades: usize,
    pub losing_trades: usize,
    pub breakeven_trades: usize,
    pub win_rate: f64,
    pub net_pnl: f64,
    pub total_profit: f64,
    pub total_loss: f64,
    pub profit_factor: f64,
    pub total_fees: f64,
    pub avg_win: f64,
    pub avg_loss: f64,
    pub avg_planned_rr: f64,
    pub avg_realized_rr: f64,
}

impl JournalStats {
    pub fn compute(entries: &[JournalEntry]) -> Self {
        let mut stats = JournalStats {
            total_trades: entries.len(),
            ..Default::default()
        };

        let mut total_planned_rr = 0.0;
        let mut planned_rr_count = 0;
        let mut total_realized_rr = 0.0;
        let mut realized_rr_count = 0;

        for entry in entries {
            stats.total_fees += entry.fee;

            if let Some(rr) = entry.planned_rr() {
                total_planned_rr += rr;
                planned_rr_count += 1;
            }

            match entry.status {
                TradeStatus::Open => stats.open_trades += 1,
                TradeStatus::Cancelled => {}
                TradeStatus::Closed => {
                    stats.closed_trades += 1;
                    if let Some(r_mult) = entry.realized_rr() {
                        total_realized_rr += r_mult;
                        realized_rr_count += 1;
                    }
                    if let Some(pnl) = entry.pnl {
                        stats.net_pnl += pnl;
                        if pnl > 0.0001 {
                            stats.winning_trades += 1;
                            stats.total_profit += pnl;
                        } else if pnl < -0.0001 {
                            stats.losing_trades += 1;
                            stats.total_loss += pnl.abs();
                        } else {
                            stats.breakeven_trades += 1;
                        }
                    }
                }
            }
        }

        if stats.closed_trades > 0 {
            stats.win_rate = (stats.winning_trades as f64 / stats.closed_trades as f64) * 100.0;
        }

        if stats.winning_trades > 0 {
            stats.avg_win = stats.total_profit / stats.winning_trades as f64;
        }

        if stats.losing_trades > 0 {
            stats.avg_loss = stats.total_loss / stats.losing_trades as f64;
        }

        if stats.total_loss > 0.0 {
            stats.profit_factor = stats.total_profit / stats.total_loss;
        } else if stats.total_profit > 0.0 {
            stats.profit_factor = f64::INFINITY;
        }

        if planned_rr_count > 0 {
            stats.avg_planned_rr = total_planned_rr / planned_rr_count as f64;
        }

        if realized_rr_count > 0 {
            stats.avg_realized_rr = total_realized_rr / realized_rr_count as f64;
        }

        stats
    }
}

pub fn save_journal(entries: &[JournalEntry]) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(entries)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    crate::write_json_to_file(&json, JOURNAL_PATH)
}

pub fn load_journal() -> Vec<JournalEntry> {
    crate::load_json_list(&crate::data_path(Some(JOURNAL_PATH)))
}

impl From<exchange::ImportTradeSide> for TradeSide {
    fn from(side: exchange::ImportTradeSide) -> Self {
        match side {
            exchange::ImportTradeSide::Long => TradeSide::Long,
            exchange::ImportTradeSide::Short => TradeSide::Short,
        }
    }
}

impl From<exchange::ImportedTrade> for JournalEntry {
    fn from(trade: exchange::ImportedTrade) -> Self {
        let side: TradeSide = trade.side.into();
        let mut entry = JournalEntry::new(
            trade.exchange,
            trade.ticker,
            side,
            trade.entry_price,
            trade.size,
            trade.fee,
            Some("API-Import".to_string()),
            trade.notes,
        );
        entry.timestamp_open = trade.timestamp_open;
        entry.timestamp_close = Some(trade.timestamp_close);
        entry.exit_price = Some(trade.exit_price);
        entry.pnl = Some(trade.pnl);
        entry.pnl_percent = Some(trade.pnl_percent);
        entry.status = TradeStatus::Closed;
        entry
    }
}

/// What tells one imported trade from another. Prices and sizes with nine digits: enough for the
/// cheapest coins, and not upset by the last bit of a number read back from JSON.
fn import_key(entry: &JournalEntry) -> impl Eq + std::hash::Hash + use<> {
    (
        entry.exchange.to_lowercase(),
        entry.ticker.to_uppercase(),
        entry.side,
        entry.timestamp_open,
        entry.timestamp_close.unwrap_or(0),
        format!("{:.8e} {:.8e}", entry.entry_price, entry.size),
    )
}

/// Adds the imported trades the journal does not have yet, sorts it by timestamp_open
/// descending, and returns how many were added.
///
/// An order is often filled in equal parts within a millisecond, so of trades that look the same
/// the journal gets as many as were imported.
pub fn deduplicate_and_merge_imported_trades(
    existing: &mut Vec<JournalEntry>,
    imported: Vec<exchange::ImportedTrade>,
) -> usize {
    let mut known = std::collections::HashMap::new();
    for entry in existing.iter() {
        *known.entry(import_key(entry)).or_insert(0_usize) += 1;
    }

    let mut added_entries = Vec::new();
    for trade in imported {
        let entry: JournalEntry = trade.into();
        match known.get_mut(&import_key(&entry)) {
            Some(left) if *left > 0 => *left -= 1,
            _ => added_entries.push(entry),
        }
    }

    let added_count = added_entries.len();
    if !added_entries.is_empty() {
        existing.splice(0..0, added_entries);
        existing.sort_by_key(|b| std::cmp::Reverse(b.timestamp_open));
    }

    added_count
}

pub const JOURNAL_IMAGES_DIR: &str = "journal_images";

pub fn journal_images_dir() -> std::path::PathBuf {
    crate::data_path(Some(JOURNAL_IMAGES_DIR))
}

pub fn journal_image_path(file_name: &str) -> std::path::PathBuf {
    journal_images_dir().join(file_name)
}

pub fn journal_thumb_path(file_name: &str) -> std::path::PathBuf {
    let path = std::path::Path::new(file_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name);
    journal_images_dir().join(format!("{}_thumb.png", stem))
}

pub fn delete_journal_image_files(file_name: &str) {
    let full = journal_image_path(file_name);
    let thumb = journal_thumb_path(file_name);
    let _ = std::fs::remove_file(full);
    let _ = std::fs::remove_file(thumb);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compute_pnl_long() {
        let (pnl, pct) = compute_pnl(TradeSide::Long, 50000.0, 55000.0, 0.1, 5.0);
        // raw diff: 5000 * 0.1 = 500. pnl = 500 - 5 = 495.
        assert!((pnl - 495.0).abs() < 1e-4);
        // pct: 5000 / 50000 = 10%
        assert!((pct - 10.0).abs() < 1e-4);
    }

    #[test]
    fn test_compute_pnl_short() {
        let (pnl, pct) = compute_pnl(TradeSide::Short, 50000.0, 45000.0, 0.1, 5.0);
        // raw diff: 5000 * 0.1 = 500. pnl = 500 - 5 = 495.
        assert!((pnl - 495.0).abs() < 1e-4);
        assert!((pct - 10.0).abs() < 1e-4);
    }

    #[test]
    fn test_journal_stats() {
        let mut trade1 = JournalEntry::new(
            "Binance".into(),
            "BTCUSDT".into(),
            TradeSide::Long,
            50000.0,
            1.0,
            0.0,
            Some("Breakout".into()),
            "".into(),
        );
        trade1.close(51000.0, 0.0); // +1000

        let mut trade2 = JournalEntry::new(
            "Binance".into(),
            "ETHUSDT".into(),
            TradeSide::Long,
            3000.0,
            1.0,
            0.0,
            None,
            "".into(),
        );
        trade2.close(2800.0, 0.0); // -200

        let trade3 = JournalEntry::new(
            "Bybit".into(),
            "SOLUSDT".into(),
            TradeSide::Short,
            150.0,
            10.0,
            0.0,
            None,
            "".into(),
        ); // Open

        let stats = JournalStats::compute(&[trade1, trade2, trade3]);
        assert_eq!(stats.total_trades, 3);
        assert_eq!(stats.open_trades, 1);
        assert_eq!(stats.closed_trades, 2);
        assert_eq!(stats.winning_trades, 1);
        assert_eq!(stats.losing_trades, 1);
        assert!((stats.win_rate - 50.0).abs() < 1e-4);
        assert!((stats.net_pnl - 800.0).abs() < 1e-4);
        assert!((stats.profit_factor - 5.0).abs() < 1e-4);
        assert!((stats.avg_win - 1000.0).abs() < 1e-4);
        assert!((stats.avg_loss - 200.0).abs() < 1e-4);
    }

    #[test]
    fn test_journal_mode_defaults_and_display() {
        assert_eq!(JournalMode::default(), JournalMode::Basic);
        assert_eq!(JournalMode::Disabled.to_string(), "Disabled");
        assert_eq!(JournalMode::Basic.to_string(), "Basic (Sidebar)");
        assert_eq!(JournalMode::Extended.to_string(), "Extended (Window)");
    }

    #[test]
    fn test_journal_mode_serde() {
        let json_disabled = serde_json::to_string(&JournalMode::Disabled).unwrap();
        assert_eq!(json_disabled, "\"Disabled\"");
        let de: JournalMode = serde_json::from_str(&json_disabled).unwrap();
        assert_eq!(de, JournalMode::Disabled);

        let json_extended = serde_json::to_string(&JournalMode::Extended).unwrap();
        assert_eq!(json_extended, "\"Extended\"");
        let de: JournalMode = serde_json::from_str(&json_extended).unwrap();
        assert_eq!(de, JournalMode::Extended);
    }

    #[test]
    fn test_state_backward_compatibility() {
        // Simulating an existing saved-state.json that doesn't have "journal_mode"
        let json_without_journal_mode = "{}";
        let state: crate::State = serde_json::from_str(json_without_journal_mode).unwrap();
        assert_eq!(state.journal_mode, JournalMode::Basic);
    }

    #[test]
    fn test_journal_entry_image_backward_compatibility() {
        let json_without_images = r#"{
            "id": "a1a2a3a4-b1b2-c1c2-d1d2-d3d4d5d6d7d8",
            "timestamp_open": 1600000000000,
            "timestamp_close": null,
            "exchange": "Binance",
            "ticker": "BTCUSDT",
            "side": "Long",
            "entry_price": 50000.0,
            "exit_price": null,
            "size": 1.0,
            "fee": 0.0,
            "pnl": null,
            "pnl_percent": null,
            "status": "Open",
            "setup_tag": "Breakout",
            "notes": "Test notes"
        }"#;
        let entry: JournalEntry = serde_json::from_str(json_without_images).unwrap();
        assert!(entry.images.is_empty());
        assert_eq!(entry.ticker, "BTCUSDT");

        let entry_with_images = entry
            .clone()
            .with_images(vec!["img1.png".into(), "img2.png".into()]);
        let serialized = serde_json::to_string(&entry_with_images).unwrap();
        let deserialized: JournalEntry = serde_json::from_str(&serialized).unwrap();
        assert_eq!(deserialized.images, vec!["img1.png", "img2.png"]);
    }

    #[test]
    fn test_journal_image_paths() {
        let img = "test_chart.png";
        let full = journal_image_path(img);
        let thumb = journal_thumb_path(img);

        assert!(
            full.ends_with(format!("{}\\{}", JOURNAL_IMAGES_DIR, img))
                || full.ends_with(format!("{}/{}", JOURNAL_IMAGES_DIR, img))
        );
        assert!(
            thumb.ends_with(format!("{}\\test_chart_thumb.png", JOURNAL_IMAGES_DIR))
                || thumb.ends_with(format!("{}/test_chart_thumb.png", JOURNAL_IMAGES_DIR))
        );
    }

    #[test]
    fn test_position_autofill_calculation() {
        let long_pos = PositionAutofill::new(
            "BTCUSDT".to_string(),
            "Binance".to_string(),
            TradeSide::Long,
            50000.0,
            49000.0,
            53000.0,
            1600000000000,
        );
        assert_eq!(long_pos.side, TradeSide::Long);
        assert_eq!(long_pos.entry_price, 50000.0);
        assert_eq!(long_pos.stop_price, 49000.0);
        assert_eq!(long_pos.target_price, 53000.0);
        assert_eq!(
            long_pos.notes,
            "SL: 49000.00 (-2.00%) | TP: 53000.00 (+6.00%) | R:R: 1:3.00"
        );

        let short_pos = PositionAutofill::new(
            "ETHUSDT".to_string(),
            "Bybit".to_string(),
            TradeSide::Short,
            3000.0,
            3060.0,
            2850.0,
            1600000000000,
        );
        assert_eq!(short_pos.side, TradeSide::Short);
        assert_eq!(
            short_pos.notes,
            "SL: 3060.00 (+2.00%) | TP: 2850.00 (-5.00%) | R:R: 1:2.50"
        );
        assert!(!short_pos.is_closed);
        assert!(short_pos.exit_price.is_none());
    }

    #[test]
    fn test_planned_and_realized_rr() {
        let mut entry = JournalEntry::new(
            "Binance".into(),
            "BTCUSDT".into(),
            TradeSide::Long,
            50000.0,
            1.0,
            0.0,
            None,
            "".into(),
        )
        .with_targets(Some(49000.0), Some(53000.0));

        // Planned RR: (53000 - 50000) / (50000 - 49000) = 3000 / 1000 = 3.0
        assert_eq!(entry.planned_rr(), Some(3.0));
        assert_eq!(entry.realized_rr(), None);

        // Close at 52000: Realized RR = (52000 - 50000) / 1000 = 2.0
        entry.close(52000.0, 0.0);
        assert_eq!(entry.realized_rr(), Some(2.0));

        // Short trade test
        let mut short_entry = JournalEntry::new(
            "Bybit".into(),
            "ETHUSDT".into(),
            TradeSide::Short,
            3000.0,
            1.0,
            0.0,
            None,
            "".into(),
        )
        .with_targets(Some(3100.0), Some(2800.0));

        // Planned RR: (3000 - 2800) / (3100 - 3000) = 200 / 100 = 2.0
        assert_eq!(short_entry.planned_rr(), Some(2.0));

        // Close at 3100 (stop hit): Realized RR = (3000 - 3100) / 100 = -1.0
        short_entry.close(3100.0, 0.0);
        assert_eq!(short_entry.realized_rr(), Some(-1.0));

        let stats = JournalStats::compute(&[entry, short_entry]);
        // avg planned: (3.0 + 2.0) / 2 = 2.5
        assert!((stats.avg_planned_rr - 2.5).abs() < 1e-4);
        // avg realized: (2.0 + -1.0) / 2 = 0.5
        assert!((stats.avg_realized_rr - 0.5).abs() < 1e-4);
    }

    #[test]
    fn test_equal_parts_of_an_order_are_all_imported_once() {
        let part = |entry_price: f64| exchange::ImportedTrade {
            exchange: "Binance Linear".into(),
            ticker: "PEPEUSDT".into(),
            side: exchange::ImportTradeSide::Long,
            entry_price,
            exit_price: 0.0013,
            size: 1000.0,
            fee: 0.0,
            pnl: 0.1,
            pnl_percent: 8.3,
            timestamp_open: 1000,
            timestamp_close: 2000,
            notes: String::new(),
        };
        // Two equal parts, and one that differs in the price by less than a cent.
        let history = vec![part(0.0012), part(0.0012), part(0.0011)];
        let mut journal = Vec::new();
        assert_eq!(
            deduplicate_and_merge_imported_trades(&mut journal, history.clone()),
            3
        );
        assert_eq!(
            deduplicate_and_merge_imported_trades(&mut journal, history),
            0
        );
        assert_eq!(journal.len(), 3);
    }

    #[test]
    fn test_deduplicate_and_merge_imported_trades() {
        let mut existing = vec![JournalEntry::new(
            "Hyperliquid".into(),
            "SOL".into(),
            TradeSide::Long,
            150.0,
            10.0,
            1.5,
            None,
            "".into(),
        )];
        existing[0].timestamp_open = 1000;
        existing[0].timestamp_close = Some(2000);

        let incoming = vec![
            exchange::ImportedTrade {
                exchange: "Hyperliquid".into(),
                ticker: "SOL".into(),
                side: exchange::ImportTradeSide::Long,
                entry_price: 150.0,
                exit_price: 160.0,
                size: 10.0,
                fee: 1.5,
                pnl: 98.5,
                pnl_percent: 6.6,
                timestamp_open: 1000,
                timestamp_close: 2000,
                notes: "".into(),
            },
            exchange::ImportedTrade {
                exchange: "Hyperliquid".into(),
                ticker: "BTC".into(),
                side: exchange::ImportTradeSide::Short,
                entry_price: 65000.0,
                exit_price: 64000.0,
                size: 0.5,
                fee: 5.0,
                pnl: 495.0,
                pnl_percent: 1.5,
                timestamp_open: 3000,
                timestamp_close: 4000,
                notes: "".into(),
            },
        ];

        let added = deduplicate_and_merge_imported_trades(&mut existing, incoming);
        assert_eq!(added, 1);
        assert_eq!(existing.len(), 2);
        assert_eq!(existing[0].ticker, "BTC"); // sorted by timestamp_open descending (3000 > 1000)
        assert_eq!(existing[1].ticker, "SOL");
    }
}

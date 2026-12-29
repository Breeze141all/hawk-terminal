use crate::adapter::{AdapterError, Exchange};
use crate::util::Price;
use crate::{SizeUnit, TickerInfo, Trade, volume_size_unit};
use std::borrow::Cow;
use std::path::{Path, PathBuf};

pub const USE_BINARY_CACHE: bool = true;
pub const BINARY_CACHE_MAGIC: &[u8; 4] = b"FST1";
pub const TRADE_RECORD_SIZE: usize = 24;
pub const INTRADAY_MAX_GAP_MS: u64 = 60_000;

/// Hard cap on the decompressed size a cache file may claim in its LZ4 size prefix.
const MAX_DECOMPRESSED_CACHE_BYTES: usize = 1 << 30;
/// LZ4 cannot expand data by more than ~255x, so a larger claim is necessarily bogus.
const LZ4_MAX_EXPANSION: usize = 255;

pub fn find_gap_index(trades: &[Trade], from_idx: usize, max_gap_ms: u64) -> Option<usize> {
    if trades.is_empty() || from_idx >= trades.len() - 1 {
        return None;
    }
    (from_idx..trades.len() - 1)
        .find(|&i| trades[i + 1].time.saturating_sub(trades[i].time) > max_gap_ms)
}

pub fn slice_cached_trades(
    cached: &[Trade],
    start_idx: usize,
    max_gap_ms: u64,
    max_batch: usize,
) -> (Vec<Trade>, u64) {
    if max_batch == 0 || cached.is_empty() || start_idx >= cached.len() {
        let last_time = if start_idx < cached.len() {
            cached[start_idx].time
        } else {
            0
        };
        return (Vec::new(), last_time);
    }

    let effective_end = find_gap_index(cached, start_idx, max_gap_ms)
        .map(|idx| idx + 1)
        .unwrap_or(cached.len());

    if start_idx >= effective_end {
        let fallback_t = cached[start_idx].time.saturating_add(1);
        return (Vec::new(), fallback_t);
    }

    let mut chunk_end = (start_idx + max_batch).min(effective_end);
    if chunk_end == 0 || chunk_end <= start_idx {
        let fallback_t = cached[start_idx].time.saturating_add(1);
        return (Vec::new(), fallback_t);
    }

    let boundary_time = cached[chunk_end - 1].time;
    while chunk_end < effective_end && cached[chunk_end].time == boundary_time {
        chunk_end += 1;
    }
    let trades = cached[start_idx..chunk_end].to_vec();
    let next_from = boundary_time.saturating_add(1);
    (trades, next_from)
}

/// Trades read from a cache file, in the unit sizes are shown in.
///
/// Files hold coins (contracts for inverse markets) whatever that unit is, and do not say so
/// themselves: whoever reads or writes one goes through here or `trades_to_store`.
pub fn trades_as_shown(
    ticker_info: &TickerInfo,
    mut stored: Vec<Trade>,
    unit: SizeUnit,
) -> Vec<Trade> {
    if !ticker_info.is_stored_as_shown(unit) {
        for trade in &mut stored {
            trade.qty = ticker_info.shown_qty(trade.qty, trade.price, unit);
        }
    }
    stored
}

/// The trades as a cache file holds them; see `trades_as_shown`.
fn trades_to_store<'a>(
    ticker_info: &TickerInfo,
    shown: &'a [Trade],
    unit: SizeUnit,
) -> Cow<'a, [Trade]> {
    if ticker_info.is_stored_as_shown(unit) {
        return Cow::Borrowed(shown);
    }
    let as_stored = |trade: &Trade| Trade {
        qty: ticker_info.stored_qty(trade.qty, trade.price, unit),
        ..*trade
    };
    Cow::Owned(shown.iter().map(as_stored).collect())
}

pub fn encode_trades_binary(trades: &[Trade]) -> Vec<u8> {
    let num_trades = trades.len();
    let mut raw = Vec::with_capacity(8 + num_trades * TRADE_RECORD_SIZE);
    raw.extend_from_slice(BINARY_CACHE_MAGIC);
    raw.extend_from_slice(&(num_trades as u32).to_le_bytes());

    for t in trades {
        raw.extend_from_slice(&t.time.to_le_bytes());
        raw.extend_from_slice(&t.price.units.to_le_bytes());
        raw.extend_from_slice(&t.qty.to_le_bytes());
        raw.push(if t.is_sell { 1 } else { 0 });
        raw.extend_from_slice(&[0u8; 3]);
    }

    lz4_flex::compress_prepend_size(&raw)
}

pub fn decode_trades_binary(compressed_bytes: &[u8]) -> Result<Vec<Trade>, AdapterError> {
    let claimed_size = compressed_bytes
        .first_chunk::<4>()
        .map(|b| u32::from_le_bytes(*b) as usize)
        .ok_or_else(|| AdapterError::ParseError("Binary cache is too short".into()))?;
    if claimed_size > MAX_DECOMPRESSED_CACHE_BYTES
        || claimed_size > compressed_bytes.len().saturating_mul(LZ4_MAX_EXPANSION)
    {
        return Err(AdapterError::ParseError(format!(
            "Binary cache claims implausible decompressed size: {claimed_size} bytes"
        )));
    }

    let decompressed = lz4_flex::decompress_size_prepended(compressed_bytes)
        .map_err(|e| AdapterError::ParseError(format!("Failed to decompress binary cache: {e}")))?;

    if decompressed.len() < 8 {
        return Err(AdapterError::ParseError(
            "Binary cache header too short".into(),
        ));
    }

    if &decompressed[0..4] != BINARY_CACHE_MAGIC {
        return Err(AdapterError::ParseError(
            "Binary cache magic mismatch".into(),
        ));
    }

    let count = u32::from_le_bytes(
        decompressed[4..8]
            .try_into()
            .map_err(|_| AdapterError::ParseError("Failed to parse trade count".into()))?,
    ) as usize;

    let payload = &decompressed[8..];
    if payload.len() != count * TRADE_RECORD_SIZE {
        return Err(AdapterError::ParseError(format!(
            "Binary cache payload size mismatch: expected {} bytes for {} trades, got {}",
            count * TRADE_RECORD_SIZE,
            count,
            payload.len()
        )));
    }

    let mut trades = Vec::with_capacity(count);
    let (chunks, _) = payload.as_chunks::<TRADE_RECORD_SIZE>();
    for chunk in chunks {
        let time = u64::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]);
        let price_units = i64::from_le_bytes([
            chunk[8], chunk[9], chunk[10], chunk[11], chunk[12], chunk[13], chunk[14], chunk[15],
        ]);
        let qty = f32::from_le_bytes([chunk[16], chunk[17], chunk[18], chunk[19]]);
        let is_sell = chunk[20] != 0;

        trades.push(Trade {
            time,
            is_sell,
            price: Price { units: price_units },
            qty,
        });
    }

    Ok(trades)
}

pub fn raw_trade_subpath(ticker_info: &TickerInfo) -> String {
    let (symbol, _) = ticker_info.ticker.to_full_symbol_and_type();
    let symbol_upper = symbol.to_uppercase();
    match ticker_info.exchange() {
        Exchange::BinanceSpot => format!("data/spot/daily/aggTrades/{symbol_upper}"),
        Exchange::BinanceLinear => format!("data/futures/um/daily/aggTrades/{symbol_upper}"),
        Exchange::BinanceInverse => format!("data/futures/cm/daily/aggTrades/{symbol_upper}"),
        Exchange::BybitSpot => format!("data/spot/daily/trades/{symbol_upper}"),
        Exchange::BybitLinear => format!("data/linear/daily/trades/{symbol_upper}"),
        Exchange::BybitInverse => format!("data/inverse/daily/trades/{symbol_upper}"),
        Exchange::OkexSpot => format!("data/spot/daily/trades/{symbol_upper}"),
        Exchange::OkexLinear => format!("data/linear/daily/trades/{symbol_upper}"),
        Exchange::OkexInverse => format!("data/inverse/daily/trades/{symbol_upper}"),
        Exchange::HyperliquidSpot => format!("data/spot/daily/trades/{symbol_upper}"),
        Exchange::HyperliquidLinear => format!("data/linear/daily/trades/{symbol_upper}"),
        Exchange::MexcSpot => format!("data/spot/daily/trades/{symbol_upper}"),
        Exchange::MexcLinear => format!("data/linear/daily/trades/{symbol_upper}"),
        Exchange::MexcInverse => format!("data/inverse/daily/trades/{symbol_upper}"),
        Exchange::CoinbaseSpot => format!("data/spot/daily/trades/{symbol_upper}"),
    }
}

pub fn raw_trade_bin_path(
    base_data_path: &Path,
    ticker_info: &TickerInfo,
    date: chrono::NaiveDate,
) -> PathBuf {
    let (symbol, _) = ticker_info.ticker.to_full_symbol_and_type();
    let symbol_upper = symbol.to_uppercase();
    let market_subpath = raw_trade_subpath(ticker_info);
    let tag = match ticker_info.exchange() {
        Exchange::BinanceSpot | Exchange::BinanceLinear | Exchange::BinanceInverse => "aggTrades",
        _ => "trades",
    };
    let bin_file_name = format!("{symbol_upper}-{tag}-{}.bin", date.format("%Y-%m-%d"));
    base_data_path.join(market_subpath).join(bin_file_name)
}

pub fn intraday_raw_trade_bin_path(
    base_data_path: &Path,
    ticker_info: &TickerInfo,
    date: chrono::NaiveDate,
) -> PathBuf {
    let (symbol, _) = ticker_info.ticker.to_full_symbol_and_type();
    let symbol_upper = symbol.to_uppercase();
    let market_subpath = raw_trade_subpath(ticker_info);
    let bin_file_name = format!("{symbol_upper}-intraday-{}.bin", date.format("%Y-%m-%d"));
    base_data_path.join(market_subpath).join(bin_file_name)
}

pub fn load_intraday_trades_from_cache(
    base_data_path: &Path,
    ticker_info: &TickerInfo,
    date: chrono::NaiveDate,
) -> Option<Vec<Trade>> {
    let key = (base_data_path.to_path_buf(), *ticker_info, date);
    let pending = {
        let buffer = INTRADAY_BUFFER.lock().ok()?;
        buffer.get(&key).cloned()
    };

    let bin_path = intraday_raw_trade_bin_path(base_data_path, ticker_info, date);
    let disk_trades = if bin_path.exists()
        && let Ok(bytes) = std::fs::read(&bin_path)
        && let Ok(trades) = decode_trades_binary(&bytes)
    {
        Some(trades_as_shown(ticker_info, trades, volume_size_unit()))
    } else {
        None
    };

    match (disk_trades, pending) {
        (Some(disk), Some(mem)) if !mem.is_empty() => Some(merge_intraday_trades(&disk, &mem)),
        (Some(disk), _) => Some(disk),
        (None, Some(mem)) if !mem.is_empty() => Some(mem),
        _ => None,
    }
}

use rustc_hash::FxHashMap;
use std::sync::{LazyLock, Mutex};

type IntradayKey = (PathBuf, TickerInfo, chrono::NaiveDate);

static INTRADAY_BUFFER: LazyLock<Mutex<FxHashMap<IntradayKey, Vec<Trade>>>> =
    LazyLock::new(|| Mutex::new(FxHashMap::default()));

const INTRADAY_FLUSH_THRESHOLD: usize = 20_000;

/// Trade size to six significant digits, as an ordered `(magnitude, digits)` key.
///
/// The same trade can arrive as slightly different `f32` values, because the server and the
/// exchange paths convert contracts to coins at different precision.
fn qty_key(qty: f32) -> (i32, i64) {
    let qty = f64::from(qty);
    if !qty.is_finite() || qty <= 0.0 {
        return (i32::MIN, 0);
    }
    let magnitude = qty.log10().floor() as i32;
    let digits = (qty * 10f64.powi(5 - magnitude)).round() as i64;
    if digits >= 1_000_000 {
        (magnitude + 1, 100_000)
    } else {
        (magnitude, digits)
    }
}

/// Merges two overlapping downloads of the same tape and returns `(merged, added)`, where
/// `added` holds the trades that were not in `existing`.
///
/// Trades have no id here, so a trade present in both inputs is matched by time, price, side
/// and size. Equal trades *within* one input are separate fills (one market order often fills
/// against several equal limit orders in the same millisecond) and are all kept: the result
/// holds each distinct trade as many times as the input that has it most often.
pub fn merge_intraday_trades_with_diff(
    existing: &[Trade],
    new_trades: &[Trade],
) -> (Vec<Trade>, Vec<Trade>) {
    let trade_cmp = |a: &Trade, b: &Trade| {
        a.time
            .cmp(&b.time)
            .then_with(|| a.price.cmp(&b.price))
            .then_with(|| a.is_sell.cmp(&b.is_sell))
            .then_with(|| qty_key(a.qty).cmp(&qty_key(b.qty)))
    };

    if existing.is_empty() {
        let mut res = new_trades.to_vec();
        res.sort_by(trade_cmp);
        let diff = res.clone();
        return (res, diff);
    }
    if new_trades.is_empty() {
        return (existing.to_vec(), Vec::new());
    }

    let sorted_existing = if existing.windows(2).all(|w| trade_cmp(&w[0], &w[1]).is_le()) {
        std::borrow::Cow::Borrowed(existing)
    } else {
        let mut s = existing.to_vec();
        s.sort_by(trade_cmp);
        std::borrow::Cow::Owned(s)
    };

    let mut sorted_new = new_trades.to_vec();
    sorted_new.sort_by(trade_cmp);

    let last_existing = &sorted_existing[sorted_existing.len() - 1];
    let first_new = &sorted_new[0];

    let mut merged = Vec::with_capacity(sorted_existing.len() + sorted_new.len());
    let mut diff = Vec::with_capacity(sorted_new.len());

    if first_new.time > last_existing.time {
        merged.extend_from_slice(&sorted_existing);
        merged.extend(sorted_new.clone());
        return (merged, sorted_new);
    }

    let mut i = 0;
    let mut j = 0;
    while i < sorted_existing.len() && j < sorted_new.len() {
        match trade_cmp(&sorted_existing[i], &sorted_new[j]) {
            std::cmp::Ordering::Less => {
                merged.push(sorted_existing[i]);
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                merged.push(sorted_new[j]);
                diff.push(sorted_new[j]);
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                merged.push(sorted_existing[i]);
                i += 1;
                j += 1;
            }
        }
    }
    if i < sorted_existing.len() {
        merged.extend_from_slice(&sorted_existing[i..]);
    }
    if j < sorted_new.len() {
        merged.extend_from_slice(&sorted_new[j..]);
        diff.extend_from_slice(&sorted_new[j..]);
    }
    (merged, diff)
}

pub fn merge_intraday_trades(existing: &[Trade], new_trades: &[Trade]) -> Vec<Trade> {
    merge_intraday_trades_with_diff(existing, new_trades).0
}

fn persist_atomic(target: &Path, bytes: &[u8]) -> Result<(), AdapterError> {
    use std::io::Write;

    let parent = target.parent().ok_or_else(|| {
        AdapterError::ParseError(format!("Invalid cache path without parent: {target:?}"))
    })?;
    std::fs::create_dir_all(parent)
        .map_err(|e| AdapterError::ParseError(format!("Failed to create dir: {e}")))?;

    let stem = target
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("cache");
    let prefix = format!(".{stem}.tmp.{}.", std::process::id());
    let mut tmp = tempfile::Builder::new()
        .prefix(&prefix)
        .tempfile_in(parent)
        .map_err(|e| {
            AdapterError::ParseError(format!("Failed to create temp binary cache: {e}"))
        })?;
    tmp.write_all(bytes)
        .and_then(|()| tmp.flush())
        .map_err(|e| AdapterError::ParseError(format!("Failed to write temp binary cache: {e}")))?;

    let mut attempt = 0u32;
    loop {
        match tmp.persist(target) {
            Ok(_) => return Ok(()),
            Err(err) => {
                let is_retryable = err.error.kind() == std::io::ErrorKind::PermissionDenied
                    || matches!(err.error.raw_os_error(), Some(5) | Some(32));
                if is_retryable && attempt < 8 {
                    attempt += 1;
                    tmp = err.file;
                    std::thread::sleep(std::time::Duration::from_millis(5 * u64::from(attempt)));
                    continue;
                }
                return Err(AdapterError::ParseError(format!(
                    "Failed to persist binary cache {target:?}: {}",
                    err.error
                )));
            }
        }
    }
}

/// `trades_to_persist` come from `trades_to_store`.
fn write_intraday_trades_to_disk(
    base_data_path: &Path,
    ticker_info: &TickerInfo,
    date: chrono::NaiveDate,
    trades_to_persist: &[Trade],
) -> Result<(), AdapterError> {
    if trades_to_persist.is_empty() {
        return Ok(());
    }
    let base_bin_path = intraday_raw_trade_bin_path(base_data_path, ticker_info, date);

    let disk_existing = if base_bin_path.exists()
        && let Ok(bytes) = std::fs::read(&base_bin_path)
        && let Ok(trades) = decode_trades_binary(&bytes)
    {
        trades
    } else {
        Vec::new()
    };

    let merged = merge_intraday_trades(&disk_existing, trades_to_persist);
    let compressed = encode_trades_binary(&merged);
    persist_atomic(&base_bin_path, &compressed)?;

    log::info!(
        "Saved {} intraday trades to binary cache {:?}",
        merged.len(),
        base_bin_path
    );
    Ok(())
}

fn write_intraday_trades_to_disk_blocking(
    base_data_path: PathBuf,
    ticker_info: TickerInfo,
    date: chrono::NaiveDate,
    shown: Vec<Trade>,
) {
    // here and not in the task: the unit may change before it runs
    let trades_to_persist = trades_to_store(&ticker_info, &shown, volume_size_unit()).into_owned();
    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::task::spawn_blocking(move || {
            let _ = write_intraday_trades_to_disk(
                &base_data_path,
                &ticker_info,
                date,
                &trades_to_persist,
            );
        });
    } else {
        let _ =
            write_intraday_trades_to_disk(&base_data_path, &ticker_info, date, &trades_to_persist);
    }
}

pub fn save_intraday_trades_to_cache_buffered(
    base_data_path: &Path,
    ticker_info: &TickerInfo,
    date: chrono::NaiveDate,
    trades: &[Trade],
) -> Result<(), AdapterError> {
    if trades.is_empty() {
        return Ok(());
    }
    let key = (base_data_path.to_path_buf(), *ticker_info, date);
    let mut buffer = INTRADAY_BUFFER
        .lock()
        .map_err(|e| AdapterError::ParseError(e.to_string()))?;
    let entry: &mut Vec<Trade> = buffer.entry(key).or_default();
    *entry = merge_intraday_trades(entry, trades);
    if entry.len() >= INTRADAY_FLUSH_THRESHOLD {
        let to_flush: Vec<Trade> = std::mem::take(entry);
        drop(buffer);
        let path = base_data_path.to_path_buf();
        let ti = *ticker_info;
        write_intraday_trades_to_disk_blocking(path, ti, date, to_flush);
    }
    Ok(())
}

pub fn flush_intraday_trades_cache(
    base_data_path: &Path,
    ticker_info: &TickerInfo,
    date: chrono::NaiveDate,
) -> Result<(), AdapterError> {
    let key = (base_data_path.to_path_buf(), *ticker_info, date);
    let mut buffer = INTRADAY_BUFFER
        .lock()
        .map_err(|e| AdapterError::ParseError(e.to_string()))?;
    if let Some(trades) = buffer.remove(&key)
        && !trades.is_empty()
    {
        drop(buffer);
        let path = base_data_path.to_path_buf();
        let ti = *ticker_info;
        write_intraday_trades_to_disk_blocking(path, ti, date, trades);
    }
    Ok(())
}

pub fn flush_all_intraday_trades_cache() -> Result<(), AdapterError> {
    let mut buffer = INTRADAY_BUFFER
        .lock()
        .map_err(|e| AdapterError::ParseError(e.to_string()))?;
    let all: Vec<(IntradayKey, Vec<Trade>)> = buffer.drain().collect();
    drop(buffer);
    for ((base_path, ticker_info, date), trades) in all {
        if !trades.is_empty() {
            write_intraday_trades_to_disk_blocking(base_path, ticker_info, date, trades);
        }
    }
    Ok(())
}

pub fn save_intraday_trades_to_cache(
    base_data_path: &Path,
    ticker_info: &TickerInfo,
    date: chrono::NaiveDate,
    trades: &[Trade],
) -> Result<(), AdapterError> {
    let trades = trades_to_store(ticker_info, trades, volume_size_unit());
    write_intraday_trades_to_disk(base_data_path, ticker_info, date, &trades)
}

/// First and last millisecond of a UTC day.
fn utc_day_bounds(date: chrono::NaiveDate) -> Option<(u64, u64)> {
    let start = date.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis();
    let start = u64::try_from(start).ok()?;
    Some((start, start + 86_400_000 - 1))
}

/// Whether trades recorded piece by piece are a whole UTC day, so they can stand in for the
/// exchange's archive: they reach both ends of the day and never pause.
///
/// A quiet market does pause, and is downloaded instead.
pub fn is_whole_day(trades: &[Trade], date: chrono::NaiveDate) -> bool {
    const EDGE_MS: u64 = 600_000;

    let (Some(first), Some(last), Some((day_start, day_end))) =
        (trades.first(), trades.last(), utc_day_bounds(date))
    else {
        return false;
    };
    first.time <= day_start + EDGE_MS
        && last.time + EDGE_MS >= day_end
        && find_gap_index(trades, 0, INTRADAY_MAX_GAP_MS).is_none()
}

/// Where one downloaded OKX archive file is kept.
///
/// OKX cuts its daily archives at midnight UTC+8: the file of a date holds the trades from
/// 16:00 UTC of the previous day to 16:00 UTC, so a UTC day needs two of them.
pub fn okx_archive_bin_path(
    base_data_path: &Path,
    ticker_info: &TickerInfo,
    date: chrono::NaiveDate,
) -> PathBuf {
    let (symbol, _) = ticker_info.ticker.to_full_symbol_and_type();
    let file_name = format!(
        "{}-archive-{}.bin",
        symbol.to_uppercase(),
        date.format("%Y-%m-%d")
    );
    base_data_path
        .join(raw_trade_subpath(ticker_info))
        .join(file_name)
}

fn read_trades_file(path: &Path, ticker_info: &TickerInfo) -> Option<Vec<Trade>> {
    let bytes = std::fs::read(path).ok()?;
    let trades = decode_trades_binary(&bytes).ok()?;
    Some(trades_as_shown(ticker_info, trades, volume_size_unit()))
}

/// Loads a cached OKX archive file. Files saved before archives had their own name are
/// recognized by trades that belong to the previous UTC day.
pub fn load_okx_archive(
    base_data_path: &Path,
    ticker_info: &TickerInfo,
    date: chrono::NaiveDate,
) -> Option<Vec<Trade>> {
    let archive = okx_archive_bin_path(base_data_path, ticker_info, date);
    if let Some(trades) = read_trades_file(&archive, ticker_info) {
        return Some(trades);
    }
    let (day_start, _) = utc_day_bounds(date)?;
    let day = raw_trade_bin_path(base_data_path, ticker_info, date);
    read_trades_file(&day, ticker_info)
        .filter(|trades| trades.first().is_some_and(|t| t.time < day_start))
}

/// The trades of a UTC day out of the two archive files that share it.
pub fn join_okx_archives(
    date: chrono::NaiveDate,
    mut archive: Vec<Trade>,
    next_archive: &[Trade],
) -> Vec<Trade> {
    let Some((day_start, day_end)) = utc_day_bounds(date) else {
        return Vec::new();
    };
    let is_of_day = |t: &Trade| (day_start..=day_end).contains(&t.time);
    archive.retain(is_of_day);
    archive.extend(next_archive.iter().filter(|t| is_of_day(t)));
    archive.sort_by_key(|t| t.time);
    archive
}

fn load_okx_utc_day(
    base_data_path: &Path,
    ticker_info: &TickerInfo,
    date: chrono::NaiveDate,
) -> Option<Vec<Trade>> {
    let (day_start, day_end) = utc_day_bounds(date)?;

    // A whole UTC day, recorded live
    let day = raw_trade_bin_path(base_data_path, ticker_info, date);
    let recorded = read_trades_file(&day, ticker_info).filter(|trades| {
        trades.first().is_some_and(|t| t.time >= day_start)
            && trades
                .last()
                .is_some_and(|t| t.time <= day_end && t.time + 600_000 >= day_end)
    });
    if recorded.is_some() {
        return recorded;
    }

    let next_archive = load_okx_archive(base_data_path, ticker_info, date.succ_opt()?)?;
    let archive = load_okx_archive(base_data_path, ticker_info, date)?;
    Some(join_okx_archives(date, archive, &next_archive)).filter(|trades| !trades.is_empty())
}

pub fn load_raw_trades_from_cache(
    base_data_path: &Path,
    ticker_info: &TickerInfo,
    date: chrono::NaiveDate,
) -> Option<Vec<Trade>> {
    if matches!(
        ticker_info.exchange(),
        Exchange::OkexSpot | Exchange::OkexLinear | Exchange::OkexInverse
    ) {
        return load_okx_utc_day(base_data_path, ticker_info, date);
    }

    let bin_path = raw_trade_bin_path(base_data_path, ticker_info, date);
    if bin_path.exists()
        && let Ok(bytes) = std::fs::read(&bin_path)
        && let Ok(trades) = decode_trades_binary(&bytes)
        && let Some(day_start_dt) = date.and_hms_opt(0, 0, 0)
    {
        let day_start = day_start_dt.and_utc().timestamp_millis() as u64;
        let day_end = day_start + 86_400_000 - 1;
        let first_t = trades.first().map(|t| t.time).unwrap_or(0);
        let last_t = trades.last().map(|t| t.time).unwrap_or(0);
        let starts_near_open = first_t <= day_start + 600_000;
        let reaches_day_end = last_t >= day_end.saturating_sub(600_000);
        // Times past the day's end come from an archive read in the wrong time unit.
        let is_valid_archive =
            !trades.is_empty() && last_t <= day_end && (starts_near_open || reaches_day_end);

        if is_valid_archive {
            if !starts_near_open {
                log::info!(
                    "Cached binary archive {:?} starts at {} (+{}ms, newly listed / illiquid); keeping valid archive.",
                    bin_path,
                    first_t,
                    first_t.saturating_sub(day_start)
                );
            }
            return Some(trades_as_shown(ticker_info, trades, volume_size_unit()));
        } else {
            log::warn!(
                "Cached binary archive {:?} is incomplete ({} trades, spans {} to {}, day is {} to {}), removing",
                bin_path,
                trades.len(),
                first_t,
                last_t,
                day_start,
                day_end
            );
            let _ = std::fs::remove_file(&bin_path);
        }
    }
    None
}

pub fn save_trades_to_file(
    path: &Path,
    ticker_info: &TickerInfo,
    trades: &[Trade],
) -> Result<(), AdapterError> {
    let trades = trades_to_store(ticker_info, trades, volume_size_unit());
    persist_atomic(path, &encode_trades_binary(&trades))
}

pub fn save_raw_trades_to_cache(
    base_data_path: &Path,
    ticker_info: &TickerInfo,
    date: chrono::NaiveDate,
    trades: &[Trade],
) -> Result<(), AdapterError> {
    if trades.is_empty() {
        return Ok(());
    }
    let base_bin_path = raw_trade_bin_path(base_data_path, ticker_info, date);
    save_trades_to_file(&base_bin_path, ticker_info, trades)?;
    log::info!(
        "Saved {} trades to binary cache {:?}",
        trades.len(),
        base_bin_path
    );
    Ok(())
}

/// Non-blocking wrapper around [`load_intraday_trades_from_cache`] for async contexts.
pub async fn load_intraday_trades_from_cache_async(
    base_data_path: PathBuf,
    ticker_info: TickerInfo,
    date: chrono::NaiveDate,
) -> Option<Vec<Trade>> {
    tokio::task::spawn_blocking(move || {
        load_intraday_trades_from_cache(&base_data_path, &ticker_info, date)
    })
    .await
    .ok()
    .flatten()
}

/// Non-blocking wrapper around [`load_raw_trades_from_cache`] for async contexts.
pub async fn load_raw_trades_from_cache_async(
    base_data_path: PathBuf,
    ticker_info: TickerInfo,
    date: chrono::NaiveDate,
) -> Option<Vec<Trade>> {
    tokio::task::spawn_blocking(move || {
        load_raw_trades_from_cache(&base_data_path, &ticker_info, date)
    })
    .await
    .ok()
    .flatten()
}

/// Non-blocking wrapper around [`save_raw_trades_to_cache`] for async contexts.
pub async fn save_raw_trades_to_cache_async(
    base_data_path: PathBuf,
    ticker_info: TickerInfo,
    date: chrono::NaiveDate,
    trades: Vec<Trade>,
) -> Result<(), AdapterError> {
    tokio::task::spawn_blocking(move || {
        save_raw_trades_to_cache(&base_data_path, &ticker_info, date, &trades)
    })
    .await
    .map_err(|e| AdapterError::ParseError(format!("Cache save task failed: {e}")))?
}

/// Non-blocking wrapper around [`save_intraday_trades_to_cache`] for async contexts.
pub async fn save_intraday_trades_to_cache_async(
    base_data_path: PathBuf,
    ticker_info: TickerInfo,
    date: chrono::NaiveDate,
    trades: Vec<Trade>,
) -> Result<(), AdapterError> {
    tokio::task::spawn_blocking(move || {
        save_intraday_trades_to_cache(&base_data_path, &ticker_info, date, &trades)
    })
    .await
    .map_err(|e| AdapterError::ParseError(format!("Intraday cache save task failed: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Ticker;

    #[test]
    fn test_save_intraday_trades_merge_behavior() {
        let temp_dir = std::env::temp_dir().join(format!(
            "test_intraday_merge_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let ticker = Ticker::new("BTCUSDT", Exchange::BinanceLinear);
        let ticker_info = TickerInfo::new(ticker, 0.1, 0.001, None);
        let date = chrono::NaiveDate::from_ymd_opt(2026, 9, 18).unwrap();
        let base_t = date
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis() as u64;

        // Batch 1: 10:00 - 12:00 (10:00, 11:00, 12:00)
        let batch1 = vec![
            Trade {
                time: base_t + 10 * 3600 * 1000,
                price: Price::from_f32(60000.0),
                qty: 1.0,
                is_sell: false,
            },
            Trade {
                time: base_t + 11 * 3600 * 1000,
                price: Price::from_f32(60010.0),
                qty: 2.0,
                is_sell: true,
            },
            Trade {
                time: base_t + 12 * 3600 * 1000,
                price: Price::from_f32(60020.0),
                qty: 1.5,
                is_sell: false,
            },
        ];
        save_intraday_trades_to_cache(&temp_dir, &ticker_info, date, &batch1).unwrap();

        // Batch 2: 00:00 - 02:00 (00:00, 01:00, 02:00)
        let batch2 = vec![
            Trade {
                time: base_t,
                price: Price::from_f32(59900.0),
                qty: 0.5,
                is_sell: false,
            },
            Trade {
                time: base_t + 3600 * 1000,
                price: Price::from_f32(59950.0),
                qty: 1.2,
                is_sell: true,
            },
            Trade {
                time: base_t + 2 * 3600 * 1000,
                price: Price::from_f32(59980.0),
                qty: 3.0,
                is_sell: false,
            },
        ];
        save_intraday_trades_to_cache(&temp_dir, &ticker_info, date, &batch2).unwrap();

        // Batch 3: 11:00 - 13:00 (11:00 duplicate, 12:00 duplicate, 13:00 new)
        let batch3 = vec![
            Trade {
                time: base_t + 11 * 3600 * 1000,
                price: Price::from_f32(60010.0),
                qty: 2.0,
                is_sell: true,
            },
            Trade {
                time: base_t + 12 * 3600 * 1000,
                price: Price::from_f32(60020.0),
                qty: 1.5,
                is_sell: false,
            },
            Trade {
                time: base_t + 13 * 3600 * 1000,
                price: Price::from_f32(60050.0),
                qty: 0.8,
                is_sell: true,
            },
        ];
        save_intraday_trades_to_cache(&temp_dir, &ticker_info, date, &batch3).unwrap();

        let loaded = load_intraday_trades_from_cache(&temp_dir, &ticker_info, date).unwrap();
        // Total unique trades: 00:00, 01:00, 02:00, 10:00, 11:00, 12:00, 13:00 -> 7 trades
        assert_eq!(loaded.len(), 7);
        assert_eq!(loaded[0].time, base_t);
        assert_eq!(loaded[1].time, base_t + 3600 * 1000);
        assert_eq!(loaded[2].time, base_t + 2 * 3600 * 1000);
        assert_eq!(loaded[3].time, base_t + 10 * 3600 * 1000);
        assert_eq!(loaded[4].time, base_t + 11 * 3600 * 1000);
        assert_eq!(loaded[5].time, base_t + 12 * 3600 * 1000);
        assert_eq!(loaded[6].time, base_t + 13 * 3600 * 1000);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_slice_cached_trades_empty_and_out_of_bounds() {
        let (batch, next_from) = slice_cached_trades(&[], 0, INTRADAY_MAX_GAP_MS, 1000);
        assert!(batch.is_empty());
        assert_eq!(next_from, 0);

        let trades = vec![Trade {
            time: 1000,
            price: Price::from_f32(50000.0),
            qty: 1.0,
            is_sell: false,
        }];
        let (batch, next_from) = slice_cached_trades(&trades, 5, INTRADAY_MAX_GAP_MS, 1000);
        assert!(batch.is_empty());
        assert_eq!(next_from, 0);
    }

    #[test]
    fn test_slice_cached_trades_exact_threshold_boundary() {
        let base_t = 1_000_000u64;
        let trades = vec![
            Trade {
                time: base_t,
                price: Price::from_f32(50000.0),
                qty: 1.0,
                is_sell: false,
            },
            Trade {
                time: base_t + INTRADAY_MAX_GAP_MS, // Exactly 60s -> not a gap (> 60s required)
                price: Price::from_f32(50005.0),
                qty: 1.0,
                is_sell: true,
            },
            Trade {
                time: base_t + INTRADAY_MAX_GAP_MS + INTRADAY_MAX_GAP_MS + 1, // 60s + 1ms -> gap
                price: Price::from_f32(50010.0),
                qty: 1.0,
                is_sell: false,
            },
        ];

        // Slice from 0 should include index 0 and 1, stopping before index 2 (gap)
        let (batch1, next_from1) = slice_cached_trades(&trades, 0, INTRADAY_MAX_GAP_MS, 1000);
        assert_eq!(batch1.len(), 2);
        assert_eq!(batch1[0].time, base_t);
        assert_eq!(batch1[1].time, base_t + INTRADAY_MAX_GAP_MS);
        assert_eq!(next_from1, base_t + INTRADAY_MAX_GAP_MS + 1);

        // Next slice starting at index 2
        let (batch2, next_from2) = slice_cached_trades(&trades, 2, INTRADAY_MAX_GAP_MS, 1000);
        assert_eq!(batch2.len(), 1);
        assert_eq!(batch2[0].time, base_t + 2 * INTRADAY_MAX_GAP_MS + 1);
        assert_eq!(next_from2, base_t + 2 * INTRADAY_MAX_GAP_MS + 2);
    }

    #[test]
    fn test_slice_cached_trades_identical_timestamps_at_batch_boundary() {
        let base_t = 1_000_000u64;
        let mut trades = Vec::new();
        // 5 trades at base_t, 5 trades at base_t + 10
        for _ in 0..5 {
            trades.push(Trade {
                time: base_t,
                price: Price::from_f32(50000.0),
                qty: 0.1,
                is_sell: false,
            });
        }
        for _ in 0..5 {
            trades.push(Trade {
                time: base_t + 10,
                price: Price::from_f32(50010.0),
                qty: 0.2,
                is_sell: true,
            });
        }

        // max_batch = 3: boundary lands in the middle of base_t trades (at index 3)
        // while-loop extends chunk_end so all base_t trades (5) are returned together
        let (batch, next_from) = slice_cached_trades(&trades, 0, INTRADAY_MAX_GAP_MS, 3);
        assert_eq!(batch.len(), 5);
        assert!(batch.iter().all(|t| t.time == base_t));
        assert_eq!(next_from, base_t + 1);

        // Next slice starts from index 5
        let (batch2, next_from2) = slice_cached_trades(&trades, 5, INTRADAY_MAX_GAP_MS, 3);
        assert_eq!(batch2.len(), 5);
        assert!(batch2.iter().all(|t| t.time == base_t + 10));
        assert_eq!(next_from2, base_t + 11);
    }

    #[test]
    fn test_dat09_cache_slice_zero_batch_safe() {
        let trades = vec![Trade {
            time: 1000,
            price: Price::from_f32(50000.0),
            qty: 1.0,
            is_sell: false,
        }];
        let (batch, next_from) = slice_cached_trades(&trades, 0, INTRADAY_MAX_GAP_MS, 0);
        assert!(batch.is_empty());
        assert_eq!(next_from, 1000);

        let (batch_empty, next_empty) = slice_cached_trades(&[], 0, INTRADAY_MAX_GAP_MS, 0);
        assert!(batch_empty.is_empty());
        assert_eq!(next_empty, 0);
    }

    #[test]
    fn test_dat10_preserve_newly_listed_cache() {
        let temp_dir = std::env::temp_dir().join(format!(
            "test_dat10_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let ticker = Ticker::new("NEWCOIN", crate::Exchange::BinanceLinear);
        let ticker_info = TickerInfo::new(ticker, 0.1, 0.001, None);
        let date = chrono::NaiveDate::from_ymd_opt(2026, 9, 20).unwrap();
        let day_start = date
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis() as u64;
        let day_end = day_start + 86_400_000 - 1;

        // Listing starts at 14:00 (day_start + 14 * 3600_000) and trades to end of day (day_end - 10_000)
        let trades = vec![
            Trade {
                time: day_start + 14 * 3_600_000,
                price: Price::from_f32(10.0),
                qty: 100.0,
                is_sell: false,
            },
            Trade {
                time: day_end - 10_000,
                price: Price::from_f32(10.5),
                qty: 50.0,
                is_sell: true,
            },
        ];

        save_raw_trades_to_cache(&temp_dir, &ticker_info, date, &trades).expect("save failed");
        let loaded = load_raw_trades_from_cache(&temp_dir, &ticker_info, date);
        assert!(
            loaded.is_some(),
            "Newly listed pair trading through close must be preserved"
        );
        assert_eq!(loaded.unwrap().len(), 2);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_decode_trades_binary_roundtrip() {
        let trades = vec![
            Trade {
                time: 1_700_000_000_000,
                is_sell: false,
                price: Price {
                    units: 3_000_050_000_000,
                },
                qty: 0.5,
            },
            Trade {
                time: 1_700_000_000_250,
                is_sell: true,
                price: Price {
                    units: 3_000_040_000_000,
                },
                qty: 1.25,
            },
        ];
        let decoded = decode_trades_binary(&encode_trades_binary(&trades)).unwrap();
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[1].time, 1_700_000_000_250);
        assert!(decoded[1].is_sell);
        assert_eq!(decoded[1].price.units, 3_000_040_000_000);
        assert_eq!(decoded[1].qty, 1.25);
    }

    #[test]
    fn test_decode_trades_binary_rejects_huge_claimed_size_without_allocating() {
        // 4 GiB claimed by a 10-byte file; must fail fast instead of attempting the allocation.
        let mut bogus = u32::MAX.to_le_bytes().to_vec();
        bogus.extend_from_slice(&[0u8; 6]);
        let err = decode_trades_binary(&bogus).unwrap_err();
        assert!(err.to_string().contains("implausible"), "{err}");
    }

    #[test]
    fn test_decode_trades_binary_rejects_size_beyond_lz4_expansion_limit() {
        // 1 MiB claimed from 100 bytes is impossible for LZ4 (max ~255x).
        let mut bogus = (1u32 << 20).to_le_bytes().to_vec();
        bogus.extend_from_slice(&[0u8; 96]);
        assert!(decode_trades_binary(&bogus).is_err());
    }

    #[test]
    fn test_decode_trades_binary_rejects_truncated_input() {
        assert!(decode_trades_binary(&[]).is_err());
        assert!(decode_trades_binary(&[1, 2, 3]).is_err());
    }

    fn fill(time: u64, price: f32, qty: f32) -> Trade {
        Trade {
            time,
            price: Price::from_f32(price),
            qty,
            is_sell: false,
        }
    }

    #[test]
    fn test_merge_keeps_equal_fills_of_one_order() {
        // One market order filled against three equal limit orders in the same millisecond.
        let page = [
            fill(1, 100.0, 0.5),
            fill(1, 100.0, 0.5),
            fill(1, 100.0, 0.5),
        ];
        let (merged, added) = merge_intraday_trades_with_diff(&[], &page);
        assert_eq!((merged.len(), added.len()), (3, 3));

        // Downloading the same page again adds nothing.
        let (again, added) = merge_intraday_trades_with_diff(&merged, &page);
        assert_eq!((again.len(), added.len()), (3, 0));

        // The live stream caught one of the fills, the download brings the other two.
        let (merged, added) =
            merge_intraday_trades_with_diff(&[fill(1, 100.0, 0.5), fill(2, 101.0, 1.0)], &page);
        assert_eq!((merged.len(), added.len()), (4, 2));
    }

    #[test]
    fn test_merge_matches_sizes_that_differ_only_by_rounding() {
        for qty in [0.000_000_12_f32, 0.009_99, 1.0, 123.456, 99_999.97] {
            let nudged = f32::from_bits(qty.to_bits() + 1);
            let merged = merge_intraday_trades(&[fill(1, 100.0, qty)], &[fill(1, 100.0, nudged)]);
            assert_eq!(merged.len(), 1, "qty {qty}");
        }
        let tiny =
            merge_intraday_trades(&[fill(1, 100.0, 0.000_001)], &[fill(1, 100.0, 0.000_002)]);
        assert_eq!(tiny.len(), 2);
    }

    #[test]
    fn test_okx_utc_day_is_joined_from_two_archives() {
        const HOUR: u64 = 3_600_000;
        let base = tempfile::tempdir().unwrap();
        let ticker_info = TickerInfo::new(
            Ticker::new("BTC-USDT-SWAP", Exchange::OkexLinear),
            0.1,
            1.0,
            Some(0.01),
        );
        let day = |d: u32| chrono::NaiveDate::from_ymd_opt(2026, 5, d).unwrap();
        // The archive of a date: 16:00 UTC of the previous day .. 16:00 UTC, one trade an hour.
        let archive = |d: u32| -> Vec<Trade> {
            let (start, _) = utc_day_bounds(day(d)).unwrap();
            (0..24)
                .map(|h| fill(start - 8 * HOUR + h * HOUR, 100.0, 1.0))
                .collect()
        };
        let load = || load_raw_trades_from_cache(base.path(), &ticker_info, day(21));

        // As cached by earlier versions, under the name of the date.
        save_raw_trades_to_cache(base.path(), &ticker_info, day(21), &archive(21)).unwrap();
        assert!(load().is_none(), "16:00..24:00 UTC is still missing");

        let next = okx_archive_bin_path(base.path(), &ticker_info, day(22));
        save_trades_to_file(&next, &ticker_info, &archive(22)).unwrap();
        let (start, _) = utc_day_bounds(day(21)).unwrap();
        let times: Vec<u64> = load().unwrap().iter().map(|t| t.time).collect();
        assert_eq!(times, (0..24).map(|h| start + h * HOUR).collect::<Vec<_>>());
    }

    #[test]
    fn test_archive_cached_with_microseconds_is_dropped() {
        let base = tempfile::tempdir().unwrap();
        let ticker_info = TickerInfo::new(
            Ticker::new("BTCUSDT", Exchange::BinanceSpot),
            0.01,
            0.00001,
            None,
        );
        let date = chrono::NaiveDate::from_ymd_opt(2026, 5, 21).unwrap();
        let (start, end) = utc_day_bounds(date).unwrap();
        let broken = [fill(start * 1000, 1.0, 1.0), fill(end * 1000, 1.0, 1.0)];
        save_raw_trades_to_cache(base.path(), &ticker_info, date, &broken).unwrap();

        assert!(load_raw_trades_from_cache(base.path(), &ticker_info, date).is_none());
        assert!(!raw_trade_bin_path(base.path(), &ticker_info, date).exists());
    }

    #[test]
    fn test_recorded_day_with_a_pause_is_not_whole() {
        let date = chrono::NaiveDate::from_ymd_opt(2026, 10, 28).unwrap();
        let (start, _) = utc_day_bounds(date).unwrap();
        // A trade every 50 seconds
        let mut trades: Vec<Trade> = (0..1_728)
            .map(|i| fill(start + i * 50_000, 100.0, 1.0))
            .collect();
        assert!(is_whole_day(&trades, date));
        assert!(!is_whole_day(&trades[..1_000], date));

        // The terminal was closed for half an hour.
        trades.drain(800..836);
        assert!(!is_whole_day(&trades, date));
        assert!(!is_whole_day(&[], date));
    }

    #[test]
    fn files_hold_coins_whatever_unit_is_shown() {
        use crate::adapter::Exchange::{BinanceLinear, BybitInverse, OkexInverse};
        let info = |symbol: &str, exchange, contract| {
            TickerInfo::new(crate::Ticker::new(symbol, exchange), 0.01, 0.001, contract)
        };
        let btc = info("BTCUSDT", BinanceLinear, None);
        let price = 87_123.45;
        for coins in [0.001_f32, 0.5, 12.345, 0.012_345, 1234.5, 98_765.4, 0.00001] {
            let read = fill(1, price, coins);
            let shown = trades_as_shown(&btc, vec![read], SizeUnit::Quote);
            let usd = f64::from(coins) * f64::from(read.price.to_f32());
            assert!(
                (f64::from(shown[0].qty) / usd - 1.0).abs() < 1e-6,
                "{coins}"
            );
            // bit for bit, or the same trade read from the exchange in base mode counts twice
            assert_eq!(*trades_to_store(&btc, &shown, SizeUnit::Quote), [read]);
        }
        let read = fill(1, price, 0.5);
        assert_eq!(*trades_to_store(&btc, &[read], SizeUnit::Base), [read]);
        assert_eq!(trades_as_shown(&btc, vec![read], SizeUnit::Base), [read]);

        // inverse sizes are not multiplied by the price
        let bybit = info("BTCUSD", BybitInverse, None);
        let usd = fill(1, price, 2500.0);
        assert_eq!(trades_as_shown(&bybit, vec![usd], SizeUnit::Quote), [usd]);
        let okx = info("BTC-USD-SWAP", OkexInverse, Some(100.0));
        let contracts = fill(1, price, 25.0);
        let shown = trades_as_shown(&okx, vec![contracts], SizeUnit::Quote);
        assert_eq!(shown[0].qty, 2500.0);
        assert_eq!(*trades_to_store(&okx, &shown, SizeUnit::Quote), [contracts]);
    }

    #[test]
    fn inverse_trades_are_shown_in_usd_and_stored_in_contracts_in_either_mode() {
        use crate::adapter::Exchange::{BinanceInverse, BybitInverse, MexcInverse, OkexInverse};
        for (symbol, exchange, contract, usd) in [
            ("BTCUSD_PERP", BinanceInverse, Some(100.0), 300.0),
            // metadata saved before sizes were kept in it
            ("BTCUSD_PERP", BinanceInverse, None, 300.0),
            ("ETHUSD_PERP", BinanceInverse, None, 30.0),
            ("BTC-USD-SWAP", OkexInverse, None, 300.0),
            ("BTC_USD", MexcInverse, Some(100.0), 300.0),
            ("BTCUSD", BybitInverse, None, 3.0),
        ] {
            let ticker = crate::Ticker::new(symbol, exchange);
            let info = TickerInfo::new(ticker, 0.1, 1.0, contract);
            let contracts = fill(1, 48_160.0, 3.0);
            for unit in [SizeUnit::Base, SizeUnit::Quote] {
                let shown = trades_as_shown(&info, vec![contracts], unit);
                assert_eq!(shown[0].qty, usd, "{symbol} {unit:?}");
                assert_eq!(info.contracts_as_shown(3.0, 48_160.0, unit), usd);
                assert_eq!(*trades_to_store(&info, &shown, unit), [contracts]);
            }
        }
    }
}

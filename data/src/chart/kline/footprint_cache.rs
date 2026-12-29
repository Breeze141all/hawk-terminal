//! Daily footprints on disk, one folder per exchange market.
//!
//! Layout: `footprint/<market>/<SYMBOL>/<timeframe>/<step>/<SYMBOL>-fp-<date>.fst`.
//!
//! Up to v0.9.9 there was no `<market>` level, so markets that share a symbol (BTCUSDT on
//! Binance futures, Binance spot and Bybit) read and overwrote each other's files. Those files
//! do not say whose they are; one is taken over only by a chart whose candle volumes it matches.

use super::{KlineDataPoint, load_daily_footprint, read_daily_footprint, save_daily_footprint};
use exchange::util::PriceStep;
use exchange::{Ticker, Timeframe};
use std::path::{Path, PathBuf};

/// How far the footprint of a day may be from the volume of its candles.
const DAY_TOLERANCE: f64 = 0.03;
/// Same for a single candle, as a part of that candle...
const CANDLE_TOLERANCE: f64 = 0.10;
/// ...unless the difference is negligible for the day.
const NEGLIGIBLE_PART_OF_DAY: f64 = 0.002;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VolumeCheck {
    Matches,
    Differs,
    /// No candles to compare with.
    Unknown,
}

pub struct FootprintCache {
    dir: PathBuf,
    /// Folder of the layout without markets.
    shared_dir: PathBuf,
    file_prefix: String,
    /// Whether footprint and candles count the same trades in the same unit.
    is_comparable: bool,
    /// Whether the charts hold sizes in the unit of the files, which are always in coins. In
    /// quote mode they do not: footprints are then made from the trades and not kept.
    is_file_unit: bool,
}

impl FootprintCache {
    /// `is_aggregate`: the footprint sums up several exchanges.
    pub fn new(
        base_data_path: &Path,
        ticker: &Ticker,
        is_aggregate: bool,
        timeframe: Timeframe,
        step: PriceStep,
    ) -> Self {
        let (symbol, _) = ticker.to_full_symbol_and_type();
        let mut symbol = symbol.to_uppercase();
        if is_aggregate {
            symbol.push_str("-AGG");
        }

        let root = base_data_path.join("footprint");
        let market_dir = ticker.exchange.to_string().to_lowercase().replace(' ', "-");
        let below = |parent: PathBuf| {
            parent
                .join(&symbol)
                .join(timeframe.to_string())
                .join(step.units.to_string())
        };

        Self {
            dir: below(root.join(market_dir)),
            shared_dir: below(root),
            is_comparable: !is_aggregate,
            is_file_unit: exchange::volume_size_unit() == exchange::SizeUnit::Base,
            file_prefix: format!("{symbol}-fp-"),
        }
    }

    /// Folder with the days of this market.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file_name(&self, date: chrono::NaiveDate) -> String {
        format!("{}{}.fst", self.file_prefix, date.format("%Y-%m-%d"))
    }

    pub fn path(&self, date: chrono::NaiveDate) -> PathBuf {
        self.dir.join(self.file_name(date))
    }

    /// Whether a day of the old layout could be taken over with [`Self::load`].
    pub fn has_shared_file(&self, date: chrono::NaiveDate) -> bool {
        let path = self.shared_dir.join(self.file_name(date));
        self.is_comparable
            && self.is_file_unit
            && (path.exists() || path.with_extension("bin").exists())
    }

    /// Loads a day whose footprint agrees with the volumes of the chart's candles.
    ///
    /// `candle_volume` returns the volume of the candle opening at a time, `None` if it is not
    /// known. Without any known candle a file of this market is trusted, and one of the old
    /// shared layout is not.
    pub fn load(
        &self,
        date: chrono::NaiveDate,
        candle_volume: impl Fn(u64) -> Option<f64>,
    ) -> Option<Vec<(u64, KlineDataPoint)>> {
        if !self.is_file_unit {
            return None;
        }
        if let Some(dps) = load_daily_footprint(&self.path(date)) {
            if self.check(&dps, &candle_volume) != VolumeCheck::Differs {
                return Some(dps);
            }
            log::warn!(
                "Footprint cache {:?} does not match the candles, ignoring it",
                self.path(date)
            );
        }

        if !self.has_shared_file(date) {
            return None;
        }
        // Never removed from here: the file may belong to another market.
        let dps = read_daily_footprint(&self.shared_dir.join(self.file_name(date)))?;
        if self.check(&dps, &candle_volume) != VolumeCheck::Matches {
            return None;
        }
        if let Err(e) = save_daily_footprint(&self.path(date), &dps) {
            log::warn!("Failed to take over a footprint of {date}: {e}");
        }
        Some(dps)
    }

    /// Stores a day, unless its footprint contradicts the candles.
    pub fn save(
        &self,
        date: chrono::NaiveDate,
        dps: &[(u64, KlineDataPoint)],
        candle_volume: impl Fn(u64) -> Option<f64>,
    ) {
        if !self.is_file_unit {
            return;
        }
        if self.check(dps, &candle_volume) == VolumeCheck::Differs {
            log::debug!("Footprint of {date} is not complete, not caching it");
            return;
        }
        if let Err(e) = save_daily_footprint(&self.path(date), dps) {
            log::warn!("Failed to cache the footprint of {date}: {e}");
        }
    }

    fn check(
        &self,
        dps: &[(u64, KlineDataPoint)],
        candle_volume: &impl Fn(u64) -> Option<f64>,
    ) -> VolumeCheck {
        if !self.is_comparable {
            return VolumeCheck::Unknown;
        }
        let pairs: Vec<(f64, f64)> = dps
            .iter()
            .filter_map(|(time, dp)| Some((dp.footprint.total_qty(), candle_volume(*time)?)))
            .collect();
        compare_volumes(&pairs)
    }
}

/// Compares `(footprint, candle)` volumes of a day.
fn compare_volumes(pairs: &[(f64, f64)]) -> VolumeCheck {
    let candles: f64 = pairs.iter().map(|(_, candle)| candle).sum();
    if candles <= 0.0 {
        return VolumeCheck::Unknown;
    }
    let footprints: f64 = pairs.iter().map(|(footprint, _)| footprint).sum();

    let day_matches = (footprints - candles).abs() <= candles * DAY_TOLERANCE;
    let candles_match = pairs.iter().all(|(footprint, candle)| {
        let difference = (footprint - candle).abs();
        difference <= candle * CANDLE_TOLERANCE || difference <= candles * NEGLIGIBLE_PART_OF_DAY
    });
    if day_matches && candles_match {
        VolumeCheck::Matches
    } else {
        VolumeCheck::Differs
    }
}

#[cfg(test)]
mod tests {
    use super::super::KlineTrades;
    use super::*;
    use exchange::adapter::Exchange;
    use exchange::util::Price;
    use exchange::{Kline, Trade, VolumeSplit};

    const HOUR: u64 = 3_600_000;

    fn date() -> chrono::NaiveDate {
        chrono::NaiveDate::from_ymd_opt(2026, 9, 12).unwrap()
    }

    fn cache(base: &Path, symbol: &str, exchange: Exchange) -> FootprintCache {
        FootprintCache::new(
            base,
            &Ticker::new(symbol, exchange),
            false,
            Timeframe::H1,
            PriceStep::from_f32(0.5),
        )
    }

    /// A day of hourly candles with `volume` traded in each of them.
    fn day(volume: f32) -> Vec<(u64, KlineDataPoint)> {
        let start = date().and_hms_opt(0, 0, 0).unwrap().and_utc();
        let start = start.timestamp_millis() as u64;
        (0..24)
            .map(|hour| {
                let time = start + hour * HOUR;
                let price = Price::from_f32(100.0);
                let mut dp = KlineDataPoint {
                    kline: Kline {
                        time,
                        open: price,
                        high: price,
                        low: price,
                        close: price,
                        volume: VolumeSplit::default(),
                    },
                    footprint: KlineTrades::new(),
                    trades_fetched: true,
                };
                let trade = Trade {
                    time: time + 1_000,
                    is_sell: false,
                    price,
                    qty: volume,
                };
                dp.add_trade(&trade, PriceStep::from_f32(0.5));
                (time, dp)
            })
            .collect()
    }

    fn put_shared(cache: &FootprintCache, dps: &[(u64, KlineDataPoint)]) -> PathBuf {
        let path = cache.shared_dir.join(cache.file_name(date()));
        save_daily_footprint(&path, dps).unwrap();
        path
    }

    #[test]
    fn test_markets_with_the_same_symbol_do_not_share_files() {
        let base = tempfile::tempdir().unwrap();
        let markets = [
            Exchange::BinanceLinear,
            Exchange::BinanceSpot,
            Exchange::BybitLinear,
            Exchange::BybitSpot,
        ];
        let paths: std::collections::BTreeSet<PathBuf> = markets
            .iter()
            .map(|exchange| cache(base.path(), "BTCUSDT", *exchange).path(date()))
            .collect();
        assert_eq!(paths.len(), markets.len());

        let binance = cache(base.path(), "BTCUSDT", Exchange::BinanceLinear);
        let bybit = cache(base.path(), "BTCUSDT", Exchange::BybitLinear);
        binance.save(date(), &day(10.0), |_| Some(10.0));
        assert!(bybit.load(date(), |_| None).is_none());
        assert_eq!(binance.load(date(), |_| None).unwrap().len(), 24);
    }

    #[test]
    fn test_shared_file_goes_to_the_market_it_matches() {
        let base = tempfile::tempdir().unwrap();
        let binance = cache(base.path(), "ETHUSDT", Exchange::BinanceLinear);
        let bybit = cache(base.path(), "ETHUSDT", Exchange::BybitLinear);
        // Written by Bybit, which trades a third of what Binance does.
        let shared = put_shared(&bybit, &day(3.0));

        assert!(binance.load(date(), |_| Some(10.0)).is_none());
        assert!(
            bybit.load(date(), |_| None).is_none(),
            "not without candles to compare with"
        );
        assert!(bybit.load(date(), |_| Some(3.05)).is_some());

        assert!(shared.exists(), "the old file stays");
        assert!(bybit.path(date()).exists(), "and has a copy of its own now");
        assert!(!binance.path(date()).exists());
    }

    #[test]
    fn test_doubled_and_incomplete_days_are_neither_loaded_nor_saved() {
        let base = tempfile::tempdir().unwrap();
        let cache = cache(base.path(), "SOLUSDT", Exchange::BinanceLinear);
        put_shared(&cache, &day(20.0));
        assert!(cache.load(date(), |_| Some(10.0)).is_none());

        let mut with_a_hole = day(10.0);
        with_a_hole[5].1.footprint = day(5.0)[5].1.footprint.clone();
        cache.save(date(), &with_a_hole, |_| Some(10.0));
        assert!(!cache.path(date()).exists());

        // Already stored that way: ignored once candles are there to compare with.
        save_daily_footprint(&cache.path(date()), &with_a_hole).unwrap();
        assert!(cache.load(date(), |_| Some(10.0)).is_none());

        cache.save(date(), &day(10.0), |_| Some(10.0));
        assert!(cache.load(date(), |_| Some(10.0)).is_some());
    }

    #[test]
    fn test_inverse_footprints_in_contracts_are_not_used() {
        // Up to v0.9.10 they were made of contracts, next to candles in dollars.
        let base = tempfile::tempdir().unwrap();
        let inverse = cache(base.path(), "BTCUSD_PERP", Exchange::BinanceInverse);
        save_daily_footprint(&inverse.path(date()), &day(10.0)).unwrap();
        assert!(inverse.load(date(), |_| Some(1_000.0)).is_none());

        inverse.save(date(), &day(1_000.0), |_| Some(1_000.0));
        assert!(inverse.load(date(), |_| Some(1_000.0)).is_some());
    }

    #[test]
    fn test_volumes_that_cannot_be_compared_are_not_checked() {
        let base = tempfile::tempdir().unwrap();
        let aggregate = FootprintCache::new(
            base.path(),
            &Ticker::new("BTCUSDT", Exchange::BinanceLinear),
            true,
            Timeframe::H1,
            PriceStep::from_f32(0.5),
        );
        aggregate.save(date(), &day(10.0), |_| Some(4.0));
        assert!(aggregate.load(date(), |_| Some(4.0)).is_some());
    }

    #[test]
    fn test_compare_volumes() {
        use VolumeCheck::{Differs, Matches, Unknown};
        assert_eq!(compare_volumes(&[]), Unknown);
        assert_eq!(compare_volumes(&[(5.0, 0.0)]), Unknown);
        assert_eq!(compare_volumes(&[(99.0, 100.0), (98.0, 100.0)]), Matches);
        assert_eq!(compare_volumes(&[(95.0, 100.0), (95.0, 100.0)]), Differs);
        // The day adds up, one candle does not.
        assert_eq!(
            compare_volumes(&[(80.0, 100.0), (1_020.0, 1_000.0)]),
            Differs
        );
        // A tiny candle of a big day does not matter.
        assert_eq!(compare_volumes(&[(0.0, 1.0), (1_000.0, 1_000.0)]), Matches);
    }

    #[test]
    fn footprints_shown_in_usd_never_mix_with_the_files_in_coins() {
        let base = tempfile::tempdir().unwrap();
        let in_coins = cache(base.path(), "BTCUSDT", Exchange::BinanceLinear);
        in_coins.save(date(), &day(5.0), |_| None);
        assert!(in_coins.load(date(), |_| None).is_some());

        let mut in_usd = cache(base.path(), "BTCUSDT", Exchange::BinanceLinear);
        in_usd.is_file_unit = false;
        assert!(in_usd.load(date(), |_| None).is_none());
        in_usd.save(date(), &day(500.0), |_| None);
        let kept = in_coins.load(date(), |_| None).unwrap();
        assert_eq!(kept[0].1.footprint.total_qty(), 5.0);
    }
}

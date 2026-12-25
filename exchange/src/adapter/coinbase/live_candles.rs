//! Live candles of one Coinbase product for every timeframe a chart may show.
//!
//! The `candles` WebSocket channel only sends 5-minute candles, and the REST candles are a few
//! minutes old. Longer timeframes are therefore summed up from the 5-minute ones, and the
//! 1-minute candle is built from trades.

use crate::{Kline, Timeframe, VolumeSplit};
use std::collections::{BTreeMap, BTreeSet};

/// Two days of 5-minute candles: enough for the current day and the end of the previous one.
const MAX_BASE_CANDLES: usize = 576;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveTrade {
    pub id: u64,
    pub time: u64,
    pub price: crate::Price,
    pub qty: f32,
    pub is_sell: bool,
}

#[derive(Default)]
pub struct LiveCandles {
    /// 5-minute candles by open time.
    base: BTreeMap<u64, Kline>,
    minute: Option<Kline>,
    last_trade_id: u64,
    /// Trades are known from here on; a minute that opened earlier is incomplete.
    trades_known_since: Option<u64>,
}

impl LiveCandles {
    /// Adds older 5-minute candles without touching the live ones.
    pub fn backfill(&mut self, candles: &[Kline]) {
        for candle in candles {
            self.base.entry(candle.time).or_insert(*candle);
        }
    }

    /// Takes 5-minute candles from the stream and returns the changed candles of `timeframe`.
    pub fn on_candles(
        &mut self,
        candles: &[Kline],
        timeframes: &[Timeframe],
    ) -> Vec<(Timeframe, Kline)> {
        for candle in candles {
            self.base.insert(candle.time, *candle);
        }
        while self.base.len() > MAX_BASE_CANDLES {
            self.base.pop_first();
        }

        let mut changed = Vec::new();
        for &timeframe in timeframes {
            if timeframe.to_milliseconds() < Timeframe::M5.to_milliseconds() {
                continue;
            }
            let buckets: BTreeSet<u64> = candles
                .iter()
                .map(|c| timeframe.bucket_start(c.time))
                .collect();
            changed.extend(
                buckets
                    .into_iter()
                    .filter_map(|bucket| Some((timeframe, self.sum_up(timeframe, bucket)?))),
            );
        }
        changed
    }

    /// The candle of `timeframe` opening at `bucket`, if its beginning is loaded.
    fn sum_up(&self, timeframe: Timeframe, bucket: u64) -> Option<Kline> {
        let (&known_since, _) = self.base.first_key_value()?;
        if known_since > bucket {
            return None;
        }
        self.base
            .range(bucket..timeframe.next_bucket_start(bucket))
            .map(|(_, candle)| *candle)
            .reduce(|sum, next| Kline {
                time: sum.time,
                open: sum.open,
                high: sum.high.max(next.high),
                low: sum.low.min(next.low),
                close: next.close,
                volume: VolumeSplit::Total(sum.volume.total() + next.volume.total()),
            })
            .map(|sum| Kline {
                time: bucket,
                ..sum
            })
    }

    /// Takes one `market_trades` event and returns the 1-minute candles it changed.
    pub fn on_trades(&mut self, mut trades: Vec<LiveTrade>, is_snapshot: bool) -> Vec<Kline> {
        trades.sort_by_key(|t| (t.time, t.id));

        if is_snapshot && let Some(first) = trades.first() {
            // Trades between the last known one and the snapshot are lost.
            let is_continuous = trades.iter().any(|t| t.id == self.last_trade_id);
            if !is_continuous {
                self.minute = None;
                self.trades_known_since = Some(first.time);
            }
        }

        let mut changed: Vec<Kline> = Vec::new();
        for trade in trades {
            if trade.id <= self.last_trade_id {
                continue;
            }
            self.last_trade_id = trade.id;

            let bucket = Timeframe::M1.bucket_start(trade.time);
            if self.trades_known_since.is_none_or(|since| since >= bucket) {
                continue;
            }

            let candle = match self.minute {
                Some(mut candle) if candle.time == bucket => {
                    candle.high = candle.high.max(trade.price);
                    candle.low = candle.low.min(trade.price);
                    candle.close = trade.price;
                    candle.volume.add_trade(f64::from(trade.qty), trade.is_sell);
                    candle
                }
                Some(candle) if candle.time > bucket => continue,
                _ => {
                    let mut volume = VolumeSplit::default();
                    volume.add_trade(f64::from(trade.qty), trade.is_sell);
                    Kline {
                        time: bucket,
                        open: trade.price,
                        high: trade.price,
                        low: trade.price,
                        close: trade.price,
                        volume,
                    }
                }
            };
            self.minute = Some(candle);
            match changed.last_mut() {
                Some(last) if last.time == bucket => *last = candle,
                _ => changed.push(candle),
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Price;

    const M5: u64 = 300_000;
    const HOUR: u64 = 3_600_000;

    fn candle(time: u64, open: f32, high: f32, low: f32, close: f32, volume: f64) -> Kline {
        Kline {
            time,
            open: Price::from_f32(open),
            high: Price::from_f32(high),
            low: Price::from_f32(low),
            close: Price::from_f32(close),
            volume: VolumeSplit::Total(volume),
        }
    }

    fn trade(id: u64, time: u64, price: f32) -> LiveTrade {
        LiveTrade {
            id,
            time,
            price: Price::from_f32(price),
            qty: 1.0,
            is_sell: false,
        }
    }

    #[test]
    fn test_five_minute_candles_sum_up_to_the_hour() {
        let mut live = LiveCandles::default();
        let open = 10 * HOUR;
        live.on_candles(
            &[
                candle(open, 100.0, 110.0, 99.0, 105.0, 1.0),
                candle(open + M5, 105.0, 120.0, 104.0, 118.0, 2.0),
            ],
            &[],
        );
        let changed = live.on_candles(
            &[candle(open + 2 * M5, 118.0, 119.0, 90.0, 95.0, 4.0)],
            &[Timeframe::M1, Timeframe::M5, Timeframe::H1],
        );

        assert_eq!(
            changed.len(),
            2,
            "no 1-minute candle comes from this channel"
        );
        assert_eq!(changed[0].0, Timeframe::M5);
        assert_eq!(changed[0].1.time, open + 2 * M5);

        let (timeframe, hour) = changed[1];
        assert_eq!((timeframe, hour.time), (Timeframe::H1, open));
        assert_eq!(hour.open, Price::from_f32(100.0));
        assert_eq!(hour.high, Price::from_f32(120.0));
        assert_eq!(hour.low, Price::from_f32(90.0));
        assert_eq!(hour.close, Price::from_f32(95.0));
        assert_eq!(hour.volume.total(), 7.0);
    }

    #[test]
    fn test_candle_with_an_unknown_beginning_is_not_sent() {
        let mut live = LiveCandles::default();
        let late = [candle(10 * HOUR + M5, 1.0, 1.0, 1.0, 1.0, 1.0)];
        assert!(live.on_candles(&late, &[Timeframe::H1]).is_empty());

        live.backfill(&[candle(10 * HOUR, 2.0, 2.0, 2.0, 2.0, 5.0)]);
        let changed = live.on_candles(&late, &[Timeframe::H1]);
        assert_eq!(changed[0].1.open, Price::from_f32(2.0));
        assert_eq!(changed[0].1.volume.total(), 6.0);
    }

    #[test]
    fn test_minute_candle_is_built_from_newest_first_events() {
        let mut live = LiveCandles::default();
        let minute = 10 * HOUR;
        // The snapshot reaches back over the start of the minute, so the minute is complete.
        let snapshot = vec![
            trade(3, minute + 2_000, 102.0),
            trade(2, minute + 1_000, 101.0),
            trade(1, minute - 500, 100.0),
        ];
        let changed = live.on_trades(snapshot, true);
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].open, Price::from_f32(101.0));
        assert_eq!(changed[0].close, Price::from_f32(102.0));

        let update = vec![
            trade(5, minute + 4_000, 99.0),
            trade(4, minute + 3_000, 103.0),
        ];
        let changed = live.on_trades(update, false);
        assert_eq!(changed[0].high, Price::from_f32(103.0));
        assert_eq!(changed[0].close, Price::from_f32(99.0));
        assert_eq!(changed[0].volume.total(), 4.0);
    }

    #[test]
    fn test_minute_seen_only_partly_is_skipped() {
        let mut live = LiveCandles::default();
        let minute = 10 * HOUR;
        assert!(
            live.on_trades(vec![trade(1, minute + 30_000, 100.0)], true)
                .is_empty()
        );
        assert!(
            live.on_trades(vec![trade(2, minute + 31_000, 101.0)], false)
                .is_empty()
        );
        let next = live.on_trades(vec![trade(3, minute + 60_000, 102.0)], false);
        assert_eq!(next[0].time, minute + 60_000);

        // After a reconnect that lost trades the running minute is incomplete again.
        assert!(
            live.on_trades(vec![trade(90, minute + 80_000, 103.0)], true)
                .is_empty()
        );
        // A repeated trade changes nothing.
        assert!(
            live.on_trades(vec![trade(90, minute + 80_000, 103.0)], false)
                .is_empty()
        );
    }
}

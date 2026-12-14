use crate::chart::{
    Caches, Message, ViewState,
    indicator::{
        indicator_row,
        kline::{FetchCtx, KlineIndicatorImpl},
        plot::{
            PlotTooltip,
            bar::{BarClass, BarPlot, Baseline},
            dual_area::DualAreaPlot,
            line::LinePlot,
        },
    },
};

use chrono::{Datelike, TimeZone, Utc};
use data::chart::{
    PlotData,
    kline::{CvdExchangeSource, CvdMarketScope, CvdResetPeriod, CvdStyle, KlineDataPoint},
};
use data::util::format_with_commas;
use exchange::fetcher::FetchRange;
use exchange::{Kline, SpotKline, Trade, VolumeSplit};

use std::collections::BTreeMap;
use std::ops::RangeInclusive;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CvdPoint {
    pub cvd: f32,
    pub delta: f32,
    pub buy_vol: f32,
    pub sell_vol: f32,
    pub secondary_cvd: Option<f32>,
    pub secondary_delta: Option<f32>,
}

pub struct CvdIndicator {
    cache: Caches,
    pub data: BTreeMap<u64, CvdPoint>,
    market_scope: CvdMarketScope,
    exchange_source: CvdExchangeSource,
    reset_period: CvdResetPeriod,
    style: CvdStyle,
    color: Option<iced::Color>,
    secondary_color: Option<iced::Color>,
    show_points: bool,
    show_zero_line: bool,
    show_tooltip: bool,
    /// Chart kline raw volume split: time -> VolumeSplit
    chart_pairs: BTreeMap<u64, VolumeSplit>,
    /// Spot kline raw deltas: time -> (buy, sell, close)
    spot_pairs: BTreeMap<u64, (f32, f32, f32)>,
    spot_data_requested: bool,
}

impl CvdIndicator {
    pub fn new() -> Self {
        Self {
            cache: Caches::default(),
            data: BTreeMap::new(),
            market_scope: CvdMarketScope::Chart,
            exchange_source: CvdExchangeSource::Chart,
            reset_period: CvdResetPeriod::None,
            style: CvdStyle::Line,
            color: None,
            secondary_color: None,
            show_points: true,
            show_zero_line: true,
            show_tooltip: true,
            chart_pairs: BTreeMap::new(),
            spot_pairs: BTreeMap::new(),
            spot_data_requested: false,
        }
    }

    fn should_reset(period: CvdResetPeriod, time_ms: u64, prev_time_ms: Option<u64>) -> bool {
        let Some(prev_ms) = prev_time_ms else {
            return false;
        };
        match period {
            CvdResetPeriod::None => false,
            CvdResetPeriod::Daily => {
                let cur_day = time_ms / (86_400 * 1000);
                let prev_day = prev_ms / (86_400 * 1000);
                cur_day != prev_day
            }
            CvdResetPeriod::Weekly => {
                if let (Some(cur_dt), Some(prev_dt)) = (
                    Utc.timestamp_millis_opt(time_ms as i64).single(),
                    Utc.timestamp_millis_opt(prev_ms as i64).single(),
                ) {
                    cur_dt.iso_week() != prev_dt.iso_week()
                } else {
                    false
                }
            }
            CvdResetPeriod::Monthly => {
                if let (Some(cur_dt), Some(prev_dt)) = (
                    Utc.timestamp_millis_opt(time_ms as i64).single(),
                    Utc.timestamp_millis_opt(prev_ms as i64).single(),
                ) {
                    cur_dt.year() != prev_dt.year() || cur_dt.month() != prev_dt.month()
                } else {
                    false
                }
            }
        }
    }

    pub fn recalculate(&mut self) {
        self.data.clear();

        let mut timestamps: Vec<u64> = self
            .chart_pairs
            .keys()
            .chain(self.spot_pairs.keys())
            .copied()
            .collect();
        timestamps.sort_unstable();
        timestamps.dedup();

        let mut cum_primary = 0.0f64;
        let mut cum_secondary = 0.0f64;
        let mut prev_time: Option<u64> = None;

        for &time in &timestamps {
            let reset = Self::should_reset(self.reset_period, time, prev_time);
            if reset {
                cum_primary = 0.0;
                cum_secondary = 0.0;
            }
            prev_time = Some(time);

            let (chart_delta_f64, chart_buy, chart_sell) = match self.chart_pairs.get(&time) {
                Some(VolumeSplit::BuySell { buy, sell }) => {
                    (buy - sell, buy.max(0.0) as f32, sell.max(0.0) as f32)
                }
                _ => (0.0, 0.0, 0.0),
            };
            let chart_delta = chart_delta_f64 as f32;

            let (spot_buy, spot_sell, _close) = self
                .spot_pairs
                .get(&time)
                .copied()
                .unwrap_or((0.0, 0.0, 0.0));
            let spot_delta = if spot_buy > 0.0 || spot_sell > 0.0 {
                spot_buy - spot_sell
            } else {
                0.0
            };

            match self.market_scope {
                CvdMarketScope::Chart => {
                    cum_primary += chart_delta_f64;
                    self.data.insert(
                        time,
                        CvdPoint {
                            cvd: cum_primary as f32,
                            delta: chart_delta,
                            buy_vol: chart_buy,
                            sell_vol: chart_sell,
                            secondary_cvd: None,
                            secondary_delta: None,
                        },
                    );
                }
                CvdMarketScope::Futures => {
                    cum_primary += chart_delta_f64;
                    self.data.insert(
                        time,
                        CvdPoint {
                            cvd: cum_primary as f32,
                            delta: chart_delta,
                            buy_vol: chart_buy,
                            sell_vol: chart_sell,
                            secondary_cvd: None,
                            secondary_delta: None,
                        },
                    );
                }
                CvdMarketScope::Spot => {
                    let (delta_f64, delta, buy, sell) = if self.spot_pairs.is_empty() {
                        (chart_delta_f64, chart_delta, chart_buy, chart_sell)
                    } else {
                        (f64::from(spot_delta), spot_delta, spot_buy, spot_sell)
                    };
                    cum_primary += delta_f64;
                    self.data.insert(
                        time,
                        CvdPoint {
                            cvd: cum_primary as f32,
                            delta,
                            buy_vol: buy.max(0.0),
                            sell_vol: sell.max(0.0),
                            secondary_cvd: None,
                            secondary_delta: None,
                        },
                    );
                }
                CvdMarketScope::Combined => {
                    let combined_delta_f64 = chart_delta_f64 + f64::from(spot_delta);
                    let combined_buy = chart_buy + spot_buy;
                    let combined_sell = chart_sell + spot_sell;
                    cum_primary += combined_delta_f64;
                    self.data.insert(
                        time,
                        CvdPoint {
                            cvd: cum_primary as f32,
                            delta: combined_delta_f64 as f32,
                            buy_vol: combined_buy.max(0.0),
                            sell_vol: combined_sell.max(0.0),
                            secondary_cvd: None,
                            secondary_delta: None,
                        },
                    );
                }
                CvdMarketScope::Dual => {
                    cum_primary += f64::from(spot_delta); // Series 1: Spot CVD
                    cum_secondary += chart_delta_f64; // Series 2: Futures CVD
                    self.data.insert(
                        time,
                        CvdPoint {
                            cvd: cum_primary as f32,
                            delta: spot_delta,
                            buy_vol: spot_buy.max(0.0),
                            sell_vol: spot_sell.max(0.0),
                            secondary_cvd: Some(cum_secondary as f32),
                            secondary_delta: Some(chart_delta),
                        },
                    );
                }
            }
        }
    }

    #[cfg(test)]
    pub fn recalculate_from_pairs(&mut self, pairs: Vec<(u64, VolumeSplit)>) {
        self.chart_pairs.clear();
        for (time, vol) in pairs {
            self.chart_pairs.insert(time, vol);
        }
        self.recalculate();
    }

    fn indicator_elem<'a>(
        &'a self,
        main_chart: &'a ViewState,
        visible_range: RangeInclusive<u64>,
    ) -> iced::Element<'a, Message> {
        let is_dual = self.market_scope == CvdMarketScope::Dual;

        let tooltip = move |pt: &CvdPoint, _next: Option<&CvdPoint>| {
            if is_dual {
                let s_cvd = format!(
                    "Spot CVD: {}{}",
                    if pt.cvd >= 0.0 { "+" } else { "" },
                    format_with_commas(pt.cvd)
                );
                let f_cvd = format!(
                    "Futures CVD: {}{}",
                    if pt.secondary_cvd.unwrap_or(0.0) >= 0.0 {
                        "+"
                    } else {
                        ""
                    },
                    format_with_commas(pt.secondary_cvd.unwrap_or(0.0))
                );
                let s_delta = format!(
                    "Spot Bar Δ: {}{}",
                    if pt.delta >= 0.0 { "+" } else { "" },
                    format_with_commas(pt.delta)
                );
                let f_delta = format!(
                    "Futures Bar Δ: {}{}",
                    if pt.secondary_delta.unwrap_or(0.0) >= 0.0 {
                        "+"
                    } else {
                        ""
                    },
                    format_with_commas(pt.secondary_delta.unwrap_or(0.0))
                );
                PlotTooltip::new(format!("{s_cvd}\n{f_cvd}\n{s_delta}\n{f_delta}"))
            } else {
                let cvd_sign = if pt.cvd >= 0.0 { "+" } else { "" };
                let delta_sign = if pt.delta >= 0.0 { "+" } else { "" };
                let cvd_line =
                    format!("Cumulative CVD: {}{}", cvd_sign, format_with_commas(pt.cvd));
                let delta_line =
                    format!("Bar Delta: {}{}", delta_sign, format_with_commas(pt.delta));
                let buy_line = format!("Buy Volume: {}", format_with_commas(pt.buy_vol));
                let sell_line = format!("Sell Volume: {}", format_with_commas(pt.sell_vol));

                PlotTooltip::new(format!("{cvd_line}\n{delta_line}\n{buy_line}\n{sell_line}"))
            }
        };

        if self.style == CvdStyle::Histogram {
            let bar_kind = |pt: &CvdPoint| BarClass::Overlay { overlay: pt.delta };
            let value_fn = |pt: &CvdPoint| pt.delta;
            let plot = BarPlot::new(value_fn, bar_kind)
                .baseline(Baseline::Zero)
                .bar_width_factor(0.85)
                .up_color(self.color)
                .down_color(self.secondary_color)
                .padding(0.08);
            let plot = if self.show_tooltip {
                plot.with_tooltip(tooltip)
            } else {
                plot
            };

            return indicator_row(main_chart, &self.cache, plot, &self.data, visible_range);
        }

        if is_dual {
            let s1_fn = |pt: &CvdPoint| pt.cvd;
            let s2_fn = |pt: &CvdPoint| pt.secondary_cvd.unwrap_or(0.0);
            let mut plot = DualAreaPlot::new(s1_fn, s2_fn)
                .stroke_width(1.5)
                .with_zero_line(self.show_zero_line)
                .fill_alpha(if self.style == CvdStyle::Area {
                    0.25
                } else {
                    0.0
                })
                .padding(0.08);
            if self.show_tooltip {
                plot = plot.with_tooltip(tooltip);
            }
            plot.color1 = self.color;
            plot.color2 = self.secondary_color;

            return indicator_row(main_chart, &self.cache, plot, &self.data, visible_range);
        }

        let value_fn = |pt: &CvdPoint| pt.cvd;
        let plot = LinePlot::new(value_fn)
            .stroke_width(1.5)
            .show_points(self.show_points)
            .color(self.color)
            .point_radius_factor(0.2)
            .padding(0.08);
        let plot = if self.show_tooltip {
            plot.with_tooltip(tooltip)
        } else {
            plot
        };

        indicator_row(main_chart, &self.cache, plot, &self.data, visible_range)
    }
}

impl Default for CvdIndicator {
    fn default() -> Self {
        Self::new()
    }
}

impl KlineIndicatorImpl for CvdIndicator {
    fn apply_config(&mut self, config: &data::chart::kline::Config) {
        let scope_changed = self.market_scope != config.cvd_market_scope;
        let ex_changed = self.exchange_source != config.cvd_exchange_source;
        let prev_reset = self.reset_period;

        self.market_scope = config.cvd_market_scope;
        self.exchange_source = config.cvd_exchange_source;
        self.reset_period = if config.cvd_reset_period != CvdResetPeriod::None {
            config.cvd_reset_period
        } else if config.cvd_reset_daily {
            CvdResetPeriod::Daily
        } else {
            CvdResetPeriod::None
        };
        let reset_changed = prev_reset != self.reset_period;
        self.style = config.cvd_style;
        self.color = config
            .cvd_color
            .to_rgb()
            .map(|[r, g, b]| iced::Color::from_rgb8(r, g, b));
        self.secondary_color = config
            .cvd_secondary_color
            .to_rgb()
            .map(|[r, g, b]| iced::Color::from_rgb8(r, g, b));
        self.show_points = config.cvd_show_points;
        self.show_zero_line = config.cvd_show_zero_line;
        self.show_tooltip = config.cvd_show_tooltip;

        if scope_changed || ex_changed || reset_changed {
            if scope_changed {
                self.spot_data_requested = false;
            }
            self.recalculate();
        }
        self.clear_all_caches();
    }

    fn clear_all_caches(&mut self) {
        self.cache.clear_all();
    }

    fn clear_crosshair_caches(&mut self) {
        self.cache.clear_crosshair();
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn element<'a>(
        &'a self,
        chart: &'a ViewState,
        visible_range: RangeInclusive<u64>,
    ) -> iced::Element<'a, Message> {
        self.indicator_elem(chart, visible_range)
    }

    fn fetch_range(&mut self, ctx: &FetchCtx) -> Option<FetchRange> {
        let needs_spot = matches!(
            self.market_scope,
            CvdMarketScope::Spot | CvdMarketScope::Combined | CvdMarketScope::Dual
        );

        if !needs_spot || ctx.kline_latest == 0 || ctx.prefetch_earliest >= ctx.kline_latest {
            return None;
        }

        let tf_ms = ctx.timeframe.to_milliseconds().max(60_000);
        let lookback_ms = 500 * tf_ms;
        let start = ctx
            .visible_earliest
            .max(ctx.kline_latest.saturating_sub(lookback_ms));

        if self.spot_pairs.is_empty() && !self.spot_data_requested {
            self.spot_data_requested = true;
            return Some(FetchRange::SpotKline(start, ctx.kline_latest));
        }

        None
    }

    fn on_spot_klines(&mut self, klines: &[SpotKline]) {
        if klines.is_empty() {
            self.spot_data_requested = false;
            return;
        }
        let mut prev_close: Option<f32> = None;
        for sk in klines {
            let (buy, sell) = if sk.volume > 0.0 {
                let sell = (sk.volume - sk.buy_volume).max(0.0);
                (sk.buy_volume, sell)
            } else if let Some(prev) = prev_close {
                let delta = sk.close - prev;
                if delta >= 0.0 {
                    (delta, 0.0)
                } else {
                    (0.0, -delta)
                }
            } else {
                (0.0, 0.0)
            };
            self.spot_pairs.insert(sk.time, (buy, sell, sk.close));
            prev_close = Some(sk.close);
        }
        self.recalculate();
        self.clear_all_caches();
    }

    fn rebuild_from_source(&mut self, source: &PlotData<KlineDataPoint>) {
        self.chart_pairs.clear();
        match source {
            PlotData::TimeBased(timeseries) => {
                for (t, dp) in &timeseries.datapoints {
                    self.chart_pairs.insert(*t, dp.kline.volume);
                }
            }
            PlotData::TickBased(tickseries) => {
                for (idx, dp) in tickseries.datapoints.iter().enumerate() {
                    self.chart_pairs.insert(idx as u64, dp.kline.volume);
                }
            }
        };
        self.recalculate();
        self.clear_all_caches();
    }

    fn on_insert_klines(&mut self, klines: &[Kline]) {
        for k in klines {
            self.chart_pairs.insert(k.time, k.volume);
        }
        self.recalculate();
        self.clear_all_caches();
    }

    fn on_insert_trades(
        &mut self,
        _trades: &[Trade],
        _old_dp_len: usize,
        source: &PlotData<KlineDataPoint>,
    ) {
        self.rebuild_from_source(source);
    }

    fn on_ticksize_change(&mut self, source: &PlotData<KlineDataPoint>) {
        self.rebuild_from_source(source);
    }

    fn on_basis_change(&mut self, source: &PlotData<KlineDataPoint>) {
        self.rebuild_from_source(source);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cvd_sequential_accumulation() {
        let mut cvd = CvdIndicator::new();
        let pairs = vec![
            (
                1000u64,
                VolumeSplit::BuySell {
                    buy: 100.0,
                    sell: 60.0,
                },
            ), // delta = +40, cvd = +40
            (
                2000u64,
                VolumeSplit::BuySell {
                    buy: 50.0,
                    sell: 80.0,
                },
            ), // delta = -30, cvd = +10
            (
                3000u64,
                VolumeSplit::BuySell {
                    buy: 70.0,
                    sell: 70.0,
                },
            ), // delta = 0,   cvd = +10
            (
                4000u64,
                VolumeSplit::BuySell {
                    buy: 20.0,
                    sell: 50.0,
                },
            ), // delta = -30, cvd = -20
        ];
        cvd.recalculate_from_pairs(pairs);

        assert_eq!(cvd.data[&1000].cvd, 40.0);
        assert_eq!(cvd.data[&1000].delta, 40.0);

        assert_eq!(cvd.data[&2000].cvd, 10.0);
        assert_eq!(cvd.data[&2000].delta, -30.0);

        assert_eq!(cvd.data[&3000].cvd, 10.0);
        assert_eq!(cvd.data[&3000].delta, 0.0);

        assert_eq!(cvd.data[&4000].cvd, -20.0);
        assert_eq!(cvd.data[&4000].delta, -30.0);
    }

    #[test]
    fn test_cvd_session_resets() {
        let mut cvd = CvdIndicator::new();
        cvd.reset_period = CvdResetPeriod::Daily;

        let day1_ts = 1_700_000_000_000u64; // arbitrary UTC timestamp
        let day1_ts2 = day1_ts + 3600 * 1000;
        let day2_ts = day1_ts + 86_400 * 1000 + 1000; // next day

        let pairs = vec![
            (
                day1_ts,
                VolumeSplit::BuySell {
                    buy: 100.0,
                    sell: 50.0,
                },
            ), // +50, cvd = 50
            (
                day1_ts2,
                VolumeSplit::BuySell {
                    buy: 60.0,
                    sell: 20.0,
                },
            ), // +40, cvd = 90
            (
                day2_ts,
                VolumeSplit::BuySell {
                    buy: 30.0,
                    sell: 10.0,
                },
            ), // +20, cvd resets to 20!
        ];
        cvd.recalculate_from_pairs(pairs);

        assert_eq!(cvd.data[&day1_ts].cvd, 50.0);
        assert_eq!(cvd.data[&day1_ts2].cvd, 90.0);
        assert_eq!(cvd.data[&day2_ts].cvd, 20.0);
    }

    #[test]
    fn test_cvd_combined_and_dual_modes() {
        let mut cvd = CvdIndicator::new();
        cvd.market_scope = CvdMarketScope::Combined;

        // Feed futures chart pairs
        cvd.chart_pairs.insert(
            1000,
            VolumeSplit::BuySell {
                buy: 100.0,
                sell: 50.0,
            },
        ); // futures delta = +50
        cvd.chart_pairs.insert(
            2000,
            VolumeSplit::BuySell {
                buy: 80.0,
                sell: 60.0,
            },
        ); // futures delta = +20

        // Feed spot klines
        cvd.on_spot_klines(&[
            SpotKline::with_volumes(1000, 100.0, 40.0, 30.0), // spot delta = 30 - 10 = +20
            SpotKline::with_volumes(2000, 105.0, 50.0, 10.0), // spot delta = 10 - 40 = -30
        ]);

        // In Combined mode:
        // t=1000: total delta = 50 + 20 = 70, cvd = 70
        // t=2000: total delta = 20 - 30 = -10, cvd = 60
        assert_eq!(cvd.data[&1000].cvd, 70.0);
        assert_eq!(cvd.data[&1000].delta, 70.0);
        assert_eq!(cvd.data[&2000].cvd, 60.0);
        assert_eq!(cvd.data[&2000].delta, -10.0);

        // Switch to Dual mode
        cvd.market_scope = CvdMarketScope::Dual;
        cvd.recalculate();

        // In Dual mode:
        // Series 1 is Spot CVD (+20, -10)
        // Series 2 is Futures CVD (+50, +70)
        assert_eq!(cvd.data[&1000].cvd, 20.0);
        assert_eq!(cvd.data[&1000].secondary_cvd, Some(50.0));
        assert_eq!(cvd.data[&2000].cvd, -10.0);
        assert_eq!(cvd.data[&2000].secondary_cvd, Some(70.0));
    }
}

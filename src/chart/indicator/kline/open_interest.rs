use crate::chart::{
    Basis, Caches, Message, ViewState,
    indicator::{
        indicator_row,
        kline::{FetchCtx, KlineIndicatorImpl},
        plot::{PlotTooltip, line::LinePlot},
    },
};

use data::chart::{PlotData, kline::KlineDataPoint};
use data::util::format_with_commas;
use exchange::{Kline, Timeframe, Trade};
use exchange::{adapter::Exchange, fetcher::FetchRange};

use iced::widget::{center, row, text};
use std::{collections::BTreeMap, ops::RangeInclusive};

pub struct OpenInterestIndicator {
    cache: Caches,
    pub data: BTreeMap<u64, f32>,
    pub delta_data: BTreeMap<u64, f32>,
    mode: data::chart::kline::OpenInterestMode,
    color: Option<iced::Color>,
    show_points: bool,
    show_tooltip: bool,
}

impl OpenInterestIndicator {
    pub fn new() -> Self {
        Self {
            cache: Caches::default(),
            data: BTreeMap::new(),
            delta_data: BTreeMap::new(),
            mode: data::chart::kline::OpenInterestMode::Absolute,
            color: None,
            show_points: true,
            show_tooltip: true,
        }
    }

    pub fn active_series(&self) -> &BTreeMap<u64, f32> {
        match self.mode {
            data::chart::kline::OpenInterestMode::Absolute => &self.data,
            data::chart::kline::OpenInterestMode::Delta => &self.delta_data,
        }
    }

    pub fn mode(&self) -> data::chart::kline::OpenInterestMode {
        self.mode
    }

    fn update_delta_data(&mut self) {
        self.delta_data.clear();
        let mut prev = None;
        for (&time, &val) in &self.data {
            let delta = match prev {
                Some(p) => val - p,
                None => 0.0,
            };
            self.delta_data.insert(time, delta);
            prev = Some(val);
        }
    }

    fn indicator_elem<'a>(
        &'a self,
        main_chart: &'a ViewState,
        visible_range: RangeInclusive<u64>,
    ) -> iced::Element<'a, Message> {
        match main_chart.basis {
            Basis::Time(timeframe) => {
                let exchange = main_chart.ticker_info.exchange();
                if !Self::is_supported_exchange(exchange) {
                    return center(text(format!(
                        "WIP: Open Interest is not available for {exchange}"
                    )))
                    .into();
                }

                if !Self::is_supported_timeframe(timeframe) {
                    return center(text(format!(
                        "WIP: Open Interest is not available on {timeframe} timeframe"
                    )))
                    .into();
                }

                let (earliest, latest) = visible_range.clone().into_inner();
                if latest < earliest {
                    return row![].into();
                }
            }
            Basis::Tick(_) => {
                return center(text("WIP: Open Interest is not available for tick charts.")).into();
            }
        }

        let mode = self.mode;
        let tooltip = move |value: &f32, next: Option<&f32>| match mode {
            data::chart::kline::OpenInterestMode::Absolute => {
                let value_text = format!("Open Interest: {}", format_with_commas(*value));
                let change_text = if let Some(next_value) = next {
                    let delta = next_value - *value;
                    let sign = if delta >= 0.0 { "+" } else { "" };
                    format!("Change: {}{}", sign, format_with_commas(delta))
                } else {
                    "Change: N/A".to_string()
                };
                PlotTooltip::new(format!("{value_text}\n{change_text}"))
            }
            data::chart::kline::OpenInterestMode::Delta => {
                let sign = if *value >= 0.0 { "+" } else { "" };
                PlotTooltip::new(format!(
                    "OI Delta (ΔOI): {}{}",
                    sign,
                    format_with_commas(*value)
                ))
            }
        };

        let value_fn = |v: &f32| *v;

        let plot = LinePlot::new(value_fn)
            .stroke_width(1.0)
            .show_points(self.show_points)
            .color(self.color)
            .point_radius_factor(0.2)
            .padding(0.08);

        let plot = if self.show_tooltip {
            plot.with_tooltip(tooltip)
        } else {
            plot
        };

        let data = self.active_series();

        indicator_row(main_chart, &self.cache, plot, data, visible_range)
    }

    // helper to compute (earliest, latest) present OI keys
    fn oi_timerange(&self, latest_kline: u64) -> (u64, u64) {
        let mut from_time = latest_kline;
        let mut to_time = u64::MIN;

        self.data.iter().for_each(|(time, _)| {
            from_time = from_time.min(*time);
            to_time = to_time.max(*time);
        });
        (from_time, to_time)
    }

    pub fn is_supported_exchange(exchange: Exchange) -> bool {
        exchange.is_perps()
            && exchange != Exchange::HyperliquidLinear
            && exchange != Exchange::MexcLinear
            && exchange != Exchange::MexcInverse
    }

    pub fn is_supported_timeframe(timeframe: Timeframe) -> bool {
        timeframe >= Timeframe::M5 && timeframe <= Timeframe::H4 && timeframe != Timeframe::H2
    }
}

impl KlineIndicatorImpl for OpenInterestIndicator {
    fn apply_config(&mut self, config: &data::chart::kline::Config) {
        if self.mode != config.open_interest_mode {
            self.mode = config.open_interest_mode;
            self.update_delta_data();
        }
        self.color = config
            .open_interest_color
            .to_rgb()
            .map(|[r, g, b]| iced::Color::from_rgb8(r, g, b));
        self.show_points = config.open_interest_show_points;
        self.show_tooltip = config.open_interest_show_tooltip;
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
        let exchange = ctx.main_chart.ticker_info.exchange();
        let is_supported =
            Self::is_supported_exchange(exchange) && Self::is_supported_timeframe(ctx.timeframe);

        if !is_supported || ctx.kline_latest == 0 || ctx.visible_earliest == 0 {
            return None;
        }

        let (oi_earliest, oi_latest) = self.oi_timerange(ctx.kline_latest);

        let now_ms = chrono::Utc::now().timestamp_millis() as u64;
        let thirty_days_ago = now_ms.saturating_sub(exchange::adapter::OI_RETENTION_MS);

        if ctx.visible_earliest < oi_earliest && oi_earliest > thirty_days_ago {
            let prefetch_start = ctx.prefetch_earliest.max(thirty_days_ago);
            if prefetch_start < oi_earliest {
                return Some(FetchRange::OpenInterest(prefetch_start, oi_earliest));
            }
        }

        if oi_latest < ctx.kline_latest
            && ctx.kline_latest.saturating_sub(oi_latest) >= ctx.timeframe.to_milliseconds()
        {
            return Some(FetchRange::OpenInterest(
                oi_latest.max(ctx.prefetch_earliest),
                ctx.kline_latest,
            ));
        }

        None
    }

    fn rebuild_from_source(&mut self, _source: &PlotData<KlineDataPoint>) {
        // OI comes from network via external fetches(trade-fetch alike)
        self.clear_all_caches();
    }

    fn on_insert_klines(&mut self, _klines: &[Kline]) {}

    fn on_insert_trades(
        &mut self,
        _trades: &[Trade],
        _old_dp_len: usize,
        _source: &PlotData<KlineDataPoint>,
    ) {
    }

    fn on_ticksize_change(&mut self, _source: &PlotData<KlineDataPoint>) {}

    fn on_basis_change(&mut self, _source: &PlotData<KlineDataPoint>) {}

    fn on_open_interest(&mut self, data: &[exchange::OpenInterest]) {
        self.data.extend(data.iter().map(|oi| (oi.time, oi.value)));
        self.update_delta_data();
        self.clear_all_caches();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_open_interest_active_series_and_downcast() {
        let mut oi = OpenInterestIndicator::new();
        oi.on_open_interest(&[
            exchange::OpenInterest {
                time: 1000,
                value: 100.0,
            },
            exchange::OpenInterest {
                time: 2000,
                value: 125.0,
            },
            exchange::OpenInterest {
                time: 3000,
                value: 110.0,
            },
        ]);

        assert_eq!(oi.active_series().get(&2000), Some(&125.0));

        let cfg = data::chart::kline::Config {
            open_interest_mode: data::chart::kline::OpenInterestMode::Delta,
            ..Default::default()
        };
        oi.apply_config(&cfg);

        assert_eq!(oi.mode(), data::chart::kline::OpenInterestMode::Delta);
        assert_eq!(oi.active_series().get(&1000), Some(&0.0));
        assert_eq!(oi.active_series().get(&2000), Some(&25.0));
        assert_eq!(oi.active_series().get(&3000), Some(&-15.0));

        let boxed: Box<dyn KlineIndicatorImpl> = Box::new(oi);
        assert!(
            boxed
                .as_any()
                .and_then(|a| a.downcast_ref::<OpenInterestIndicator>())
                .is_some()
        );
    }
}

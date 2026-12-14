use crate::chart::{
    Caches, Message, ViewState,
    indicator::{
        indicator_row,
        kline::KlineIndicatorImpl,
        plot::{
            PlotTooltip,
            bar::{BarClass, BarPlot},
        },
    },
};

use data::chart::{PlotData, kline::KlineDataPoint};
use data::util::format_with_commas;
use exchange::{Kline, Trade, VolumeSplit};

use std::collections::BTreeMap;
use std::ops::RangeInclusive;

pub struct VolumeIndicator {
    cache: Caches,
    data: BTreeMap<u64, VolumeSplit>,
    show_delta: bool,
    show_tooltip: bool,
    up_color: Option<iced::Color>,
    down_color: Option<iced::Color>,
}

impl VolumeIndicator {
    pub fn new() -> Self {
        Self {
            cache: Caches::default(),
            data: BTreeMap::new(),
            show_delta: true,
            show_tooltip: true,
            up_color: None,
            down_color: None,
        }
    }

    fn indicator_elem<'a>(
        &'a self,
        main_chart: &'a ViewState,
        visible_range: RangeInclusive<u64>,
    ) -> iced::Element<'a, Message> {
        let tooltip = |vol: &VolumeSplit, _next: Option<&VolumeSplit>| match vol {
            VolumeSplit::Total(total) => {
                PlotTooltip::new(format!("Volume: {}", format_with_commas(*total as f32)))
            }
            VolumeSplit::BuySell { buy, sell } => {
                let buy_t = format!("Buy Volume: {}", format_with_commas(*buy as f32));
                let sell_t = format!("Sell Volume: {}", format_with_commas(*sell as f32));
                PlotTooltip::new(format!("{buy_t}\n{sell_t}"))
            }
        };

        let show_delta = self.show_delta;
        let bar_kind = move |vol: &VolumeSplit| {
            if !show_delta {
                return BarClass::Single;
            }
            match vol {
                // total-only klines (Bybit, Hyperliquid, MEXC): a single bar
                VolumeSplit::Total(_) => BarClass::Single,
                // the overlay shows volume delta; its sign picks the up/down color
                VolumeSplit::BuySell { buy, sell } => BarClass::Overlay {
                    overlay: (buy - sell) as f32,
                },
            }
        };

        let value_fn = |vol: &VolumeSplit| vol.total_f32();

        let plot = BarPlot::new(value_fn, bar_kind)
            .bar_width_factor(0.9)
            .up_color(self.up_color)
            .down_color(self.down_color);

        let plot = if self.show_tooltip {
            plot.with_tooltip(tooltip)
        } else {
            plot
        };

        indicator_row(main_chart, &self.cache, plot, &self.data, visible_range)
    }
}

impl KlineIndicatorImpl for VolumeIndicator {
    fn apply_config(&mut self, config: &data::chart::kline::Config) {
        self.show_delta = config.volume_show_delta;
        self.show_tooltip = config.volume_show_tooltip;
        self.up_color = config
            .volume_up_color
            .to_rgb()
            .map(|[r, g, b]| iced::Color::from_rgb8(r, g, b));
        self.down_color = config
            .volume_down_color
            .to_rgb()
            .map(|[r, g, b]| iced::Color::from_rgb8(r, g, b));
        self.clear_all_caches();
    }
    fn clear_all_caches(&mut self) {
        self.cache.clear_all();
    }

    fn clear_crosshair_caches(&mut self) {
        self.cache.clear_crosshair();
    }

    fn element<'a>(
        &'a self,
        chart: &'a ViewState,
        visible_range: RangeInclusive<u64>,
    ) -> iced::Element<'a, Message> {
        self.indicator_elem(chart, visible_range)
    }

    fn rebuild_from_source(&mut self, source: &PlotData<KlineDataPoint>) {
        match source {
            PlotData::TimeBased(timeseries) => {
                self.data = timeseries.volume_data();
            }
            PlotData::TickBased(tickseries) => {
                self.data = tickseries.volume_data();
            }
        }
        self.clear_all_caches();
    }

    fn on_insert_klines(&mut self, klines: &[Kline]) {
        for kline in klines {
            self.data.insert(kline.time, kline.volume);
        }
        self.clear_all_caches();
    }

    fn on_insert_trades(
        &mut self,
        _trades: &[Trade],
        old_dp_len: usize,
        source: &PlotData<KlineDataPoint>,
    ) {
        match source {
            PlotData::TimeBased(_) => return,
            PlotData::TickBased(tickseries) => {
                let start_idx = old_dp_len.saturating_sub(1);
                for (idx, dp) in tickseries.datapoints.iter().enumerate().skip(start_idx) {
                    self.data.insert(idx as u64, dp.kline.volume);
                }
            }
        }
        self.clear_all_caches();
    }

    fn on_ticksize_change(&mut self, source: &PlotData<KlineDataPoint>) {
        self.rebuild_from_source(source);
    }

    fn on_basis_change(&mut self, source: &PlotData<KlineDataPoint>) {
        self.rebuild_from_source(source);
    }
}

use crate::chart::{Caches, Message, ViewState, indicator::kline::KlineIndicatorImpl};
use data::chart::PlotData;
use data::chart::kline::KlineDataPoint;
use iced::widget::Space;
use std::ops::RangeInclusive;

pub struct TpoIndicator {
    cache: Caches,
    pub show_poc: bool,
    pub show_ib: bool,
    pub poc_color: Option<iced::Color>,
    pub ib_color: Option<iced::Color>,
}

impl TpoIndicator {
    pub fn new() -> Self {
        Self {
            cache: Caches::default(),
            show_poc: true,
            show_ib: true,
            poc_color: None,
            ib_color: None,
        }
    }
}

impl Default for TpoIndicator {
    fn default() -> Self {
        Self::new()
    }
}

impl KlineIndicatorImpl for TpoIndicator {
    fn apply_config(&mut self, config: &data::chart::kline::Config) {
        self.show_poc = config.tpo_show_poc;
        self.show_ib = config.tpo_show_ib;
        self.poc_color = config
            .tpo_poc_color
            .to_rgb()
            .map(|[r, g, b]| iced::Color::from_rgb8(r, g, b));
        self.ib_color = config
            .tpo_ib_color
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
        _chart: &'a ViewState,
        _visible_range: RangeInclusive<u64>,
    ) -> iced::Element<'a, Message> {
        Space::new().into()
    }

    fn rebuild_from_source(&mut self, _source: &PlotData<KlineDataPoint>) {
        self.clear_all_caches();
    }
}

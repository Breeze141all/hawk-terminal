use super::{
    Action, Basis, Caches, Chart, Interaction, Message, PlotData, TEXT_SIZE, ViewState, indicator,
    request_fetch, scale::linear::PriceInfoLabel,
};
use crate::chart::indicator::kline::KlineIndicatorImpl;
use crate::{modal::pane::settings::study, style};
use data::aggr::ticks::TickAggr;
use data::aggr::time::{LongCandles, TimeSeries};
use data::chart::Autoscale;
use data::chart::alert::PriceAlert;
use data::chart::drawing::{Drawing, DrawingKind, DrawingTool};
use data::chart::kline::ClusterScaling;
use data::chart::replay::ReplayState;
use data::chart::{
    KlineChartKind, ViewConfig,
    indicator::KlineIndicator,
    kline::{
        ClusterKind, FootprintCache, FootprintStudy, FootprintSummary, GroupedTrades,
        KlineDataPoint, KlineTrades, NPoc, PointOfControl,
    },
    liquidation_heatmap::{LiquidationHeatmap, LiquidationHeatmapConfig, interpolate_color_themed},
};
use data::config::theme::{composite_color, contrast_ratio};
use data::util::{abbr_large_numbers, count_decimals};
use exchange::util::{Price, PriceStep};
use exchange::{
    Kline, TickerInfo, Trade, Venue,
    fetcher::{FetchRange, RequestHandler},
};

use iced::task::Handle;
use iced::theme::palette::Extended;
use iced::widget::canvas::{self, Event, Path, Stroke};
use iced::{Alignment, Color, Point, Rectangle, Size, Vector, mouse};

use enum_map::EnumMap;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TpoMenuAction {
    ToggleSplitBrackets(i64),
    MergeNext(i64, i64),
    MergePrev(i64, i64),
    ResetCluster(i64),
}

#[derive(Debug, Clone)]
pub(crate) struct TpoSessionRange {
    pub session_start: i64,
    pub session_end: i64,
    pub prev_start: Option<i64>,
    pub next_start: Option<i64>,
    pub is_clustered: bool,
    pub is_split_brackets: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct TpoMenuItem {
    pub label: String,
    pub action: Option<TpoMenuAction>,
    pub rect: Rectangle,
}

#[derive(Debug, Clone)]
pub(crate) struct TpoContextMenu {
    pub rect: Rectangle,
    pub items: Vec<TpoMenuItem>,
}

#[derive(Clone)]
pub(crate) struct TpoCacheEntry {
    candle_count: usize,
    last_candle_high: f64,
    last_candle_low: f64,
    last_candle_time: i64,
    profile: Arc<data::chart::tpo::TpoProfile>,
}

#[derive(Default)]
pub(crate) struct TpoCache {
    tick_size: f64,
    period: Option<data::chart::tpo::SessionPeriod>,
    sessions: HashMap<i64, TpoCacheEntry>,
    pub(crate) trade_tpo_cache: data::chart::tpo::TradeTpoCache,
    pub(crate) session_ranges: Vec<TpoSessionRange>,
    pub(crate) context_menu: Option<TpoContextMenu>,
}

impl TpoCache {
    pub(crate) fn clear(&mut self) {
        self.sessions.clear();
        self.trade_tpo_cache.clear();
        self.session_ranges.clear();
        self.context_menu = None;
    }
}

#[derive(Debug, Clone)]
pub(crate) enum DrawingDrag {
    MovingDrawing {
        start_time: u64,
        start_price: f32,
        initial_drawing: Drawing,
        current_drawing: Drawing,
    },
    MovingHandle {
        handle_idx: usize,
        initial_drawing: Drawing,
        current_drawing: Drawing,
    },
}

impl DrawingDrag {
    pub fn current_drawing(&self) -> &Drawing {
        match self {
            DrawingDrag::MovingDrawing {
                current_drawing, ..
            }
            | DrawingDrag::MovingHandle {
                current_drawing, ..
            } => current_drawing,
        }
    }
}

#[derive(Default)]
pub(crate) struct DrawingState {
    pub active_tool: DrawingTool,
    pub in_progress: Option<Drawing>,
    pub start_point: Option<(u64, f32)>,
    pub selected_drawing: Option<uuid::Uuid>,
    pub drag: Option<DrawingDrag>,
    pub shift_pressed: bool,
    pub ctrl_pressed: bool,
    pub last_cursor_frame_pos: Option<Point>,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum DrawingHistoryAction {
    Add(Drawing),
    Delete(Drawing),
    Update { old: Drawing, new: Drawing },
    BatchUpdate(Vec<(Drawing, Drawing)>),
    Clear(Vec<Drawing>),
}

pub struct KlineChart {
    pub ticker_info: TickerInfo,
    pub(super) chart: ViewState,
    pub(super) data_source: PlotData<KlineDataPoint>,
    pub(super) raw_trades: Vec<Trade>,
    pub(super) indicators: EnumMap<KlineIndicator, Option<Box<dyn KlineIndicatorImpl>>>,
    // === Scripted Indicator Engine Subsystem ===
    pub indicator_instances: data::chart::kline::indicators::IndicatorInstanceStore,
    pub indicator_host: data::chart::kline::indicators::IndicatorHost,
    pub script_panel_caches:
        rustc_hash::FxHashMap<data::chart::kline::indicators::IndicatorInstanceId, Caches>,
    // ===========================================
    pub(super) fetching_trades: (bool, Vec<Handle>),
    pub(super) active_trade_fetches: usize,
    pub(crate) kind: KlineChartKind,
    pub(crate) config: data::chart::kline::Config,
    pub(super) request_handler: RequestHandler,
    /// Range whose days were already looked up on disk for a weekly or monthly footprint.
    scanned_long_range: Option<(u64, u64)>,
    /// Past days shown from the terminal's own recording, which has pauses, until the
    /// exchange's archive arrives. Kept so that the recording is read only once.
    recorded_days_shown: rustc_hash::FxHashSet<chrono::NaiveDate>,
    /// Past days without a usable footprint cache, so that files of other markets are not
    /// read again on every update.
    uncached_days: rustc_hash::FxHashSet<chrono::NaiveDate>,
    pub(super) study_configurator: study::Configurator<FootprintStudy>,
    pub(super) last_tick: Instant,
    pub(super) liquidation_heatmap: LiquidationHeatmap,
    pub(crate) tpo_cache: RefCell<TpoCache>,
    pub(crate) simulated_footprint_cache:
        RefCell<rustc_hash::FxHashMap<u64, (PriceStep, std::sync::Arc<KlineTrades>)>>,
    pub(super) last_footprint_cache_save: Option<Instant>,
    pub drawings: Vec<Drawing>,
    pub undo_stack: Vec<DrawingHistoryAction>,
    pub redo_stack: Vec<DrawingHistoryAction>,
    pub(crate) drawing_state: RefCell<DrawingState>,
    pub alerts: Vec<PriceAlert>,
    pub alert_drag_state: RefCell<Option<(uuid::Uuid, f32)>>,
    pub replay: Option<ReplayState>,
    pub expanded_indicator: Option<KlineIndicator>,
    pub(crate) history_lookback_input: String,
    pub is_user_panning: bool,
    pub(crate) last_nudge: Option<(Vec<uuid::Uuid>, Instant)>,
}

impl KlineChart {
    pub fn get_or_simulate_footprint(
        &self,
        kline: &exchange::Kline,
        step: PriceStep,
    ) -> std::sync::Arc<KlineTrades> {
        let mut cache = self.simulated_footprint_cache.borrow_mut();
        if let Some((cached_step, footprint)) = cache.get(&kline.time)
            && *cached_step == step
        {
            return std::sync::Arc::clone(footprint);
        }
        if cache.len() > 10_000 {
            cache.clear();
        }
        let sim = std::sync::Arc::new(KlineTrades::simulate_from_kline(kline, step));
        cache.insert(kline.time, (step, std::sync::Arc::clone(&sim)));
        sim
    }
    #[inline]
    pub fn right_margin_offset(&self) -> f32 {
        Self::calc_right_margin_offset(&self.kind, self.chart.cell_width, self.chart.scaling)
    }

    #[inline]
    pub fn calc_right_margin_offset(kind: &KlineChartKind, cell_width: f32, scaling: f32) -> f32 {
        let safe_scaling = scaling.max(0.01);
        match kind {
            KlineChartKind::Footprint { .. } => {
                // Footprint cluster has width cell_width. Center is at 0.5 * cell_width.
                // Keeping center offset at 0.5 * cell_width + 90.0 guarantees 90px of empty space
                // between the right border of the cluster and the price scale ruler.
                (cell_width * 0.5 + 90.0) / safe_scaling
            }
            KlineChartKind::Candles => {
                // TradingView standard: 10 to 14 bars (~120 to 160 screen pixels of right margin padding).
                (12.0 * cell_width.clamp(4.0, 8.0) + 72.0) / safe_scaling
            }
            KlineChartKind::Tpo { .. } => (8.0 * cell_width.clamp(4.0, 12.0) + 64.0) / safe_scaling,
        }
    }

    #[inline]
    pub fn base_x(&self) -> f32 {
        0.5 * (self.chart.bounds.width / self.chart.scaling) - self.right_margin_offset()
    }

    pub fn new(
        layout: ViewConfig,
        basis: Basis,
        tick_size: f32,
        klines_raw: &[Kline],
        raw_trades: Vec<Trade>,
        enabled_indicators: &[KlineIndicator],
        ticker_info: TickerInfo,
        kind: &KlineChartKind,
        config: Option<data::chart::kline::Config>,
    ) -> Self {
        let config = config.unwrap_or_default();
        let history_lookback_input = match kind {
            KlineChartKind::Footprint {
                history_lookback_days: Some(days),
                ..
            } => days.to_string(),
            KlineChartKind::Footprint { .. } => {
                exchange::fetcher::trade_history_lookback_days().to_string()
            }
            _ => String::new(),
        };
        match basis {
            Basis::Time(interval) => {
                let step = PriceStep::from_f32(tick_size);

                let timeseries = TimeSeries::<KlineDataPoint>::new(interval, step, klines_raw)
                    .with_exchange(ticker_info.exchange())
                    .with_trades(&raw_trades);

                let base_price_y = timeseries.base_price();
                let latest_x = timeseries.latest_timestamp().unwrap_or(0);
                let (scale_high, scale_low) = timeseries.price_scale({
                    match kind {
                        KlineChartKind::Footprint { .. } => 12,
                        KlineChartKind::Candles => 60,
                        KlineChartKind::Tpo { .. } => 30,
                    }
                });

                let low_rounded = scale_low.round_to_side_step(true, step);
                let high_rounded = scale_high.round_to_side_step(false, step);

                let y_ticks = Price::steps_between_inclusive(low_rounded, high_rounded, step)
                    .map(|n| n.saturating_sub(1))
                    .unwrap_or(1)
                    .max(1) as f32;

                let cell_width = match kind {
                    KlineChartKind::Footprint { .. } => 80.0,
                    KlineChartKind::Candles => 4.0,
                    KlineChartKind::Tpo { .. } => 8.0,
                };
                let cell_height = match kind {
                    KlineChartKind::Footprint { .. } => 800.0 / y_ticks,
                    KlineChartKind::Candles => 200.0 / y_ticks,
                    KlineChartKind::Tpo { .. } => 400.0 / y_ticks,
                };

                let mut chart = ViewState::new(
                    basis,
                    step,
                    count_decimals(tick_size),
                    ticker_info,
                    ViewConfig {
                        splits: layout.splits,
                        autoscale: Some(Autoscale::FitToVisible),
                    },
                    cell_width,
                    cell_height,
                );
                chart.base_price_y = base_price_y;
                chart.latest_x = latest_x;

                let x_translation = 0.5 * (chart.bounds.width / chart.scaling)
                    - Self::calc_right_margin_offset(kind, chart.cell_width, chart.scaling);
                chart.translation.x = x_translation;

                let data_source = PlotData::TimeBased(timeseries);

                let mut indicators = EnumMap::default();
                for &i in enabled_indicators {
                    let mut indi = indicator::kline::make_empty(i);
                    if i == KlineIndicator::PositionFlow
                        && let Some(any) = indi.as_any_mut()
                        && let Some(pf) = any.downcast_mut::<crate::chart::indicator::kline::position_flow::PositionFlowIndicator>()
                    {
                        pf.set_colors(config.position_flow_colors);
                    }
                    if i == KlineIndicator::RollingVwap
                        && let Some(any) = indi.as_any_mut()
                        && let Some(rv) = any.downcast_mut::<crate::chart::indicator::kline::rolling_vwap::RollingVwapIndicator>()
                    {
                        rv.set_colors(config.rolling_vwap_colors);
                        rv.set_window_hours(config.rolling_vwap_window_hours, &data_source);
                    }
                    crate::chart::indicator::kline::apply_chart_config(indi.as_mut(), &config);
                    indi.rebuild_from_source(&data_source);
                    indicators[i] = Some(indi);
                }

                let mut liquidation_heatmap =
                    LiquidationHeatmap::new(LiquidationHeatmapConfig::default());
                let liq_enabled = indicators[KlineIndicator::LiquidationHeatmap].is_some();
                liquidation_heatmap.config.enabled = liq_enabled;
                liquidation_heatmap.config.oi_weighting = config.liq_weight_by_oi;
                // Rebuild heatmap from existing klines
                if liq_enabled && let PlotData::TimeBased(ref ts) = data_source {
                    let kline_data: Vec<_> = ts
                        .datapoints
                        .iter()
                        .map(|(time, dp)| {
                            let (buy, sell) = dp.kline.volume.buy_sell_f32().unwrap_or_else(|| {
                                let half = (dp.kline.volume.total() * 0.5) as f32;
                                (half, half)
                            });
                            (
                                *time,
                                dp.kline.open.to_f32(),
                                dp.kline.high.to_f32(),
                                dp.kline.low.to_f32(),
                                dp.kline.close.to_f32(),
                                buy,
                                sell,
                            )
                        })
                        .collect();
                    liquidation_heatmap.rebuild_from_klines(&kline_data);
                }

                KlineChart {
                    ticker_info,
                    chart,
                    data_source,
                    raw_trades,
                    indicators,
                    indicator_instances:
                        data::chart::kline::indicators::IndicatorInstanceStore::default(),
                    indicator_host: data::chart::kline::indicators::IndicatorHost::default(),
                    script_panel_caches: rustc_hash::FxHashMap::default(),
                    fetching_trades: (false, Vec::new()),
                    active_trade_fetches: 0,
                    request_handler: RequestHandler::new(),
                    scanned_long_range: None,
                    recorded_days_shown: rustc_hash::FxHashSet::default(),
                    uncached_days: rustc_hash::FxHashSet::default(),
                    kind: kind.clone(),
                    config,
                    study_configurator: study::Configurator::new(),
                    last_tick: Instant::now(),
                    liquidation_heatmap,
                    tpo_cache: RefCell::new(TpoCache::default()),
                    simulated_footprint_cache: RefCell::new(rustc_hash::FxHashMap::default()),
                    last_footprint_cache_save: None,
                    drawings: Vec::new(),
                    undo_stack: Vec::new(),
                    redo_stack: Vec::new(),
                    drawing_state: RefCell::new(DrawingState::default()),
                    alerts: Vec::new(),
                    alert_drag_state: RefCell::new(None),
                    replay: None,
                    expanded_indicator: None,
                    history_lookback_input: history_lookback_input.clone(),
                    is_user_panning: false,
                    last_nudge: None,
                }
            }
            Basis::Tick(interval) => {
                let step = PriceStep::from_f32(tick_size);

                let cell_width = match kind {
                    KlineChartKind::Footprint { .. } => 80.0,
                    KlineChartKind::Candles => 4.0,
                    KlineChartKind::Tpo { .. } => 8.0,
                };
                let cell_height = match kind {
                    KlineChartKind::Footprint { .. } => 90.0,
                    KlineChartKind::Candles => 8.0,
                    KlineChartKind::Tpo { .. } => 16.0,
                };

                let mut chart = ViewState::new(
                    basis,
                    step,
                    count_decimals(tick_size),
                    ticker_info,
                    ViewConfig {
                        splits: layout.splits,
                        autoscale: Some(Autoscale::FitToVisible),
                    },
                    cell_width,
                    cell_height,
                );

                let x_translation = 0.5 * (chart.bounds.width / chart.scaling)
                    - Self::calc_right_margin_offset(kind, chart.cell_width, chart.scaling);
                chart.translation.x = x_translation;

                let data_source = PlotData::TickBased(TickAggr::new(interval, step, &raw_trades));

                let mut indicators = EnumMap::default();
                for &i in enabled_indicators {
                    let mut indi = indicator::kline::make_empty(i);
                    if i == KlineIndicator::PositionFlow
                        && let Some(any) = indi.as_any_mut()
                        && let Some(pf) = any.downcast_mut::<crate::chart::indicator::kline::position_flow::PositionFlowIndicator>()
                    {
                        pf.set_colors(config.position_flow_colors);
                    }
                    if i == KlineIndicator::RollingVwap
                        && let Some(any) = indi.as_any_mut()
                        && let Some(rv) = any.downcast_mut::<crate::chart::indicator::kline::rolling_vwap::RollingVwapIndicator>()
                    {
                        rv.set_colors(config.rolling_vwap_colors);
                        rv.set_window_hours(config.rolling_vwap_window_hours, &data_source);
                    }
                    crate::chart::indicator::kline::apply_chart_config(indi.as_mut(), &config);
                    indi.rebuild_from_source(&data_source);
                    indicators[i] = Some(indi);
                }

                // Liquidation heatmap not supported for tick-based charts
                let liquidation_heatmap =
                    LiquidationHeatmap::new(LiquidationHeatmapConfig::default());

                KlineChart {
                    ticker_info,
                    chart,
                    data_source,
                    raw_trades,
                    indicators,
                    indicator_instances:
                        data::chart::kline::indicators::IndicatorInstanceStore::default(),
                    indicator_host: data::chart::kline::indicators::IndicatorHost::default(),
                    script_panel_caches: rustc_hash::FxHashMap::default(),
                    fetching_trades: (false, Vec::new()),
                    active_trade_fetches: 0,
                    request_handler: RequestHandler::new(),
                    scanned_long_range: None,
                    recorded_days_shown: rustc_hash::FxHashSet::default(),
                    uncached_days: rustc_hash::FxHashSet::default(),
                    kind: kind.clone(),
                    config,
                    study_configurator: study::Configurator::new(),
                    last_tick: Instant::now(),
                    liquidation_heatmap,
                    tpo_cache: RefCell::new(TpoCache::default()),
                    simulated_footprint_cache: RefCell::new(rustc_hash::FxHashMap::default()),
                    last_footprint_cache_save: None,
                    drawings: Vec::new(),
                    undo_stack: Vec::new(),
                    redo_stack: Vec::new(),
                    drawing_state: RefCell::new(DrawingState::default()),
                    alerts: Vec::new(),
                    alert_drag_state: RefCell::new(None),
                    replay: None,
                    expanded_indicator: None,
                    history_lookback_input,
                    is_user_panning: false,
                    last_nudge: None,
                }
            }
        }
    }

    pub fn history_lookback_input(&self) -> &str {
        &self.history_lookback_input
    }

    pub fn effective_history_lookback_days(&self) -> u32 {
        match &self.kind {
            KlineChartKind::Footprint {
                history_lookback_days: Some(days),
                ..
            } => *days,
            _ => exchange::fetcher::trade_history_lookback_days(),
        }
    }

    pub fn set_history_lookback_days(&mut self, days: u32) {
        let days = days.max(1);
        self.history_lookback_input = days.to_string();
        if let KlineChartKind::Footprint {
            history_lookback_days,
            ..
        } = &mut self.kind
        {
            *history_lookback_days = Some(days);
        }
        exchange::fetcher::set_trade_history_lookback_days(days);
        self.reset_request_handler();
        self.invalidate_unfetched_empty_footprints();
        self.invalidate_all();
    }

    pub fn set_history_lookback_input(&mut self, input: String) {
        self.history_lookback_input = input;
        if let Ok(days) = self.history_lookback_input.trim().parse::<u32>()
            && days > 0
        {
            if let KlineChartKind::Footprint {
                history_lookback_days,
                ..
            } = &mut self.kind
            {
                *history_lookback_days = Some(days);
            }
            exchange::fetcher::set_trade_history_lookback_days(days);
            self.reset_request_handler();
            self.invalidate_unfetched_empty_footprints();
            self.invalidate_all();
        }
    }

    pub fn data_source(&self) -> &PlotData<KlineDataPoint> {
        &self.data_source
    }

    pub fn rebuild_liquidation_heatmap(&mut self) {
        if !self.liquidation_heatmap.config.enabled {
            return;
        }
        if let PlotData::TimeBased(ref ts) = self.data_source {
            let kline_data: Vec<_> = ts
                .datapoints
                .iter()
                .map(|(time, dp)| {
                    let (buy, sell) = dp.kline.volume.buy_sell_f32().unwrap_or_else(|| {
                        let half = (dp.kline.volume.total() * 0.5) as f32;
                        (half, half)
                    });
                    (
                        *time,
                        dp.kline.open.to_f32(),
                        dp.kline.high.to_f32(),
                        dp.kline.low.to_f32(),
                        dp.kline.close.to_f32(),
                        buy,
                        sell,
                    )
                })
                .collect();
            self.liquidation_heatmap.rebuild_from_klines(&kline_data);
        }
    }

    pub fn update_latest_kline(&mut self, kline: &Kline) {
        match self.data_source {
            PlotData::TimeBased(ref mut timeseries) => {
                timeseries.insert_klines(&[*kline]);

                self.indicators
                    .values_mut()
                    .filter_map(Option::as_mut)
                    .for_each(|indi| indi.on_insert_klines(&[*kline]));

                if self.liquidation_heatmap.config.enabled {
                    let (buy, sell) = kline.volume.buy_sell_f32().unwrap_or_else(|| {
                        let half = (kline.volume.total() * 0.5) as f32;
                        (half, half)
                    });
                    self.liquidation_heatmap.on_candle(
                        kline.time,
                        kline.open.to_f32(),
                        kline.high.to_f32(),
                        kline.low.to_f32(),
                        kline.close.to_f32(),
                        buy,
                        sell,
                    );
                }

                let chart = self.mut_state();

                if (kline.time) > chart.latest_x {
                    chart.latest_x = kline.time;
                }

                if chart.base_price_y.to_f32_lossy() == 0.0 {
                    chart.base_price_y = kline.close;
                }

                chart.last_price = Some(PriceInfoLabel::new(kline.close, kline.open));
            }
            PlotData::TickBased(_) => {}
        }

        self.invalidate(None);
    }

    pub fn kind(&self) -> &KlineChartKind {
        &self.kind
    }

    pub fn current_price(&self) -> Option<f32> {
        self.chart
            .last_price
            .as_ref()
            .map(|p| p.price().to_f32_lossy())
    }

    /// The candle at `time` as the chart knows it now, or its latest one if `time` is newer.
    pub fn known_kline(&self, time: u64) -> Option<Kline> {
        match &self.data_source {
            PlotData::TimeBased(ts) => ts
                .datapoints
                .range(..=time)
                .next_back()
                .map(|(_, dp)| dp.kline),
            PlotData::TickBased(_) => None,
        }
    }

    fn missing_data_task(&mut self) -> Option<Action> {
        let (interval, timeframe_ms, is_empty, kline_range) = match &self.data_source {
            PlotData::TimeBased(ts) => (
                ts.interval,
                ts.interval.to_milliseconds(),
                ts.datapoints.is_empty(),
                ts.timerange(),
            ),
            PlotData::TickBased(_) => return None,
        };

        if is_empty || self.chart.latest_x == 0 {
            // Whole candles, so that the range (and the request) stays the same between ticks.
            let now = chrono::Utc::now().timestamp_millis() as u64;
            let latest = interval.next_bucket_start(interval.bucket_start(now));
            let earliest = latest.saturating_sub(450 * timeframe_ms);

            let range = FetchRange::Kline(earliest, latest);
            return request_fetch(&mut self.request_handler, range);
        }

        let (visible_earliest, visible_latest) = self.visible_timerange().unwrap_or_else(|| {
            let latest = if self.chart.latest_x > 0 {
                self.chart.latest_x
            } else {
                chrono::Utc::now().timestamp_millis() as u64
            };
            let earliest = latest.saturating_sub(60 * timeframe_ms);
            (earliest, latest)
        });
        let (kline_earliest, kline_latest) = kline_range;
        let earliest =
            visible_earliest.saturating_sub(visible_latest.saturating_sub(visible_earliest));

        // priority 1, basic kline data fetch
        if let PlotData::TimeBased(ts) = &self.data_source {
            let first_in_view = ts
                .datapoints
                .range(visible_earliest..=visible_latest)
                .next()
                .map(|(&k, _)| k);

            let now_ms = interval.bucket_start(exchange::clock::server_time_ms(Some(
                self.ticker_info.exchange(),
            )));
            if first_in_view.is_none() && visible_earliest > 0 {
                let fetch_start = visible_earliest.saturating_sub(50 * timeframe_ms);
                let fetch_end = fetch_start
                    .saturating_add(1000 * timeframe_ms)
                    .min(now_ms.saturating_add(timeframe_ms * 2));
                if fetch_start < fetch_end {
                    let range = FetchRange::Kline(fetch_start, fetch_end);
                    if let Some(action) = request_fetch(&mut self.request_handler, range) {
                        return Some(action);
                    }
                }
            } else if let Some(first) = first_in_view
                && visible_earliest < first
                && visible_earliest > 0
            {
                if earliest < first {
                    let range = FetchRange::Kline(earliest, first);
                    if let Some(action) = request_fetch(&mut self.request_handler, range) {
                        return Some(action);
                    }
                }
            } else {
                let target_latest = visible_latest.min(now_ms);
                if target_latest > kline_latest.saturating_add(timeframe_ms / 2) {
                    let fetch_start = kline_latest.saturating_sub(timeframe_ms);
                    let fetch_end = target_latest.saturating_add(timeframe_ms * 5);
                    if fetch_start < fetch_end {
                        let range = FetchRange::Kline(fetch_start, fetch_end);
                        if let Some(action) = request_fetch(&mut self.request_handler, range) {
                            return Some(action);
                        }
                    }
                }
            }
        } else if visible_earliest < kline_earliest
            && visible_earliest > 0
            && kline_earliest > 0
            && earliest < kline_earliest
        {
            let range = FetchRange::Kline(earliest, kline_earliest);

            if let Some(action) = request_fetch(&mut self.request_handler, range) {
                return Some(action);
            }
        }

        // priority 2, trades fetch (Footprint only)
        if matches!(self.kind, KlineChartKind::Footprint { .. }) {
            let is_aggregate = self.is_aggregate_footprint();
            let mut trade_fetch_range = None;
            let mut needs_invalidation = false;
            let custom_lookback = match &self.kind {
                KlineChartKind::Footprint {
                    history_lookback_days,
                    ..
                } => *history_lookback_days,
                _ => None,
            };

            if let PlotData::TimeBased(ref mut timeseries) = self.data_source
                && let Some((mut fetch_from, mut fetch_to)) = timeseries
                    .suggest_trade_fetch_range_with_exchange_and_lookback(
                        visible_earliest,
                        visible_latest,
                        Some(self.ticker_info.exchange()),
                        custom_lookback,
                    )
            {
                let exchange_folder = match self.ticker_info.exchange() {
                    exchange::adapter::Exchange::BinanceSpot
                    | exchange::adapter::Exchange::BinanceLinear
                    | exchange::adapter::Exchange::BinanceInverse => "binance",
                    exchange::adapter::Exchange::BybitSpot
                    | exchange::adapter::Exchange::BybitLinear
                    | exchange::adapter::Exchange::BybitInverse => "bybit",
                    exchange::adapter::Exchange::OkexSpot
                    | exchange::adapter::Exchange::OkexLinear
                    | exchange::adapter::Exchange::OkexInverse => "okex",
                    exchange::adapter::Exchange::HyperliquidSpot
                    | exchange::adapter::Exchange::HyperliquidLinear => "hyperliquid",
                    exchange::adapter::Exchange::MexcSpot
                    | exchange::adapter::Exchange::MexcLinear
                    | exchange::adapter::Exchange::MexcInverse => "mexc",
                    exchange::adapter::Exchange::CoinbaseSpot => "coinbase",
                };
                let trades_data_path =
                    data::data_path(Some(&format!("market_data/{exchange_folder}/")));
                let interval = timeseries.interval;
                let step = self.chart.tick_size;

                let from_d = chrono::DateTime::from_timestamp_millis(fetch_from as i64)
                    .map(|dt| dt.date_naive());
                let to_d = chrono::DateTime::from_timestamp_millis(fetch_to as i64)
                    .map(|dt| dt.date_naive());

                if let (Some(start_d), Some(end_d)) = (from_d, to_d) {
                    let mut cur_d = start_d;
                    let mut loaded_any = false;
                    let today = chrono::Utc::now().date_naive();

                    let footprint_cache = FootprintCache::new(
                        &data::data_path(None),
                        &self.ticker_info.ticker,
                        is_aggregate,
                        interval,
                        step,
                    );
                    let has_archive = matches!(
                        self.ticker_info.exchange().venue(),
                        Venue::Binance | Venue::Bybit | Venue::Okex
                    );
                    let can_complete_days =
                        has_archive && exchange::fetcher::is_trade_fetch_enabled();

                    // Days of a weekly or monthly candle are only parts of it: collect them all
                    // first. That reads every day again, so one attempt per range is enough.
                    let mut long_candles =
                        LongCandles::is_needed(interval).then(LongCandles::default);
                    let scan_days = long_candles.is_none()
                        || self.scanned_long_range != Some((fetch_from, fetch_to));
                    if long_candles.is_some() {
                        self.scanned_long_range = Some((fetch_from, fetch_to));
                    }

                    while scan_days && cur_d <= end_d && cur_d <= today {
                        let is_past_day = cur_d < today;
                        let candle_volume = |time: u64| {
                            let dp = timeseries.datapoints.get(&time)?;
                            Some(dp.kline.volume.total())
                        };
                        let mut day_dps: Option<Vec<(u64, KlineDataPoint)>> = None;

                        if is_past_day
                            && long_candles.is_none()
                            && !self.uncached_days.contains(&cur_d)
                        {
                            day_dps = footprint_cache.load(cur_d, candle_volume);
                            if day_dps.is_none() {
                                self.uncached_days.insert(cur_d);
                            }
                        }

                        if day_dps.is_some() {
                            // Loaded from the footprint cache
                        } else if let Some(trades) =
                            exchange::trades::cache::load_raw_trades_from_cache(
                                &trades_data_path,
                                &self.ticker_info,
                                cur_d,
                            )
                        {
                            let dps =
                                data::aggr::time::aggregate_trades_for_day(&trades, interval, step);
                            if is_past_day
                                && data::aggr::time::is_complete_footprint_day(&dps, interval)
                            {
                                footprint_cache.save(cur_d, &dps, candle_volume);
                            }
                            day_dps = Some(dps);
                        } else if !self.recorded_days_shown.contains(&cur_d)
                            && let Some(trades) =
                                exchange::trades::cache::load_intraday_trades_from_cache(
                                    &trades_data_path,
                                    &self.ticker_info,
                                    cur_d,
                                )
                        {
                            let mut dps =
                                data::aggr::time::aggregate_trades_for_day(&trades, interval, step);
                            let is_whole = exchange::trades::cache::is_whole_day(&trades, cur_d);
                            if is_past_day && !is_whole && can_complete_days {
                                // Show what the terminal recorded, but keep asking for the
                                // exchange's archive of the day.
                                if long_candles.is_none() {
                                    self.recorded_days_shown.insert(cur_d);
                                }
                                for (_, dp) in &mut dps {
                                    dp.trades_fetched = false;
                                }
                            }
                            if is_past_day
                                && is_whole
                                && data::aggr::time::is_complete_footprint_day(&dps, interval)
                            {
                                footprint_cache.save(cur_d, &dps, candle_volume);
                                let _ = exchange::trades::cache::save_raw_trades_to_cache(
                                    &trades_data_path,
                                    &self.ticker_info,
                                    cur_d,
                                    &trades,
                                );
                            }
                            if cur_d == today && !dps.is_empty() {
                                self.raw_trades = exchange::trades::cache::merge_intraday_trades(
                                    &self.raw_trades,
                                    &trades,
                                );
                            }
                            day_dps = Some(dps);
                        }

                        let day_dps = day_dps.filter(|dps| !dps.is_empty());
                        match (&mut long_candles, day_dps) {
                            (Some(long), Some(dps)) => long.add_day(dps),
                            (Some(long), None) => {
                                if let Some(midnight) = cur_d.and_hms_opt(0, 0, 0) {
                                    long.skip_day(
                                        midnight.and_utc().timestamp_millis().max(0) as u64,
                                        interval,
                                    );
                                }
                            }
                            (None, Some(dps)) => {
                                timeseries.insert_preaggregated_footprint(dps);
                                loaded_any = true;
                            }
                            (None, None) => {}
                        }

                        match cur_d.succ_opt() {
                            Some(next_d) => cur_d = next_d,
                            None => break,
                        }
                    }

                    if let Some(long) = long_candles {
                        let candles = long.finish();
                        if !candles.is_empty() {
                            timeseries.insert_preaggregated_footprint(candles);
                            loaded_any = true;
                        }
                    }

                    if loaded_any {
                        needs_invalidation = true;
                        if let Some((new_from, new_to)) = timeseries
                            .suggest_trade_fetch_range_with_exchange_and_lookback(
                                visible_earliest,
                                visible_latest,
                                Some(self.ticker_info.exchange()),
                                custom_lookback,
                            )
                        {
                            fetch_from = new_from;
                            fetch_to = new_to;
                        } else {
                            fetch_from = 0;
                            fetch_to = 0;
                        }
                    }
                }

                if fetch_from < fetch_to
                    && !self.is_fetching_trades()
                    && exchange::fetcher::is_trade_fetch_enabled()
                {
                    trade_fetch_range = Some((fetch_from, fetch_to));
                }
            }

            if needs_invalidation {
                self.invalidate(None);
            }

            if let Some((fetch_from, fetch_to)) = trade_fetch_range {
                let range = FetchRange::Trades(fetch_from, fetch_to);
                if let Some(action) = request_fetch(&mut self.request_handler, range) {
                    self.fetching_trades.0 = true;
                    return Some(action);
                }
            }
        }

        // priority 3, Open Interest data
        let timeframe = match &self.data_source {
            PlotData::TimeBased(ts) => ts.interval,
            PlotData::TickBased(_) => return None,
        };
        let ctx = indicator::kline::FetchCtx {
            main_chart: &self.chart,
            timeframe,
            visible_earliest,
            kline_latest,
            prefetch_earliest: earliest,
        };
        for indi in self.indicators.values_mut().filter_map(Option::as_mut) {
            if let Some(range) = indi.fetch_range(&ctx)
                && let Some(action) = request_fetch(&mut self.request_handler, range)
            {
                return Some(action);
            }
        }

        // priority 4, missing klines & integrity check
        if let PlotData::TimeBased(ref timeseries) = self.data_source
            && let Some(missing_keys) =
                timeseries.check_kline_integrity(kline_earliest, kline_latest)
        {
            let latest = missing_keys.iter().max().unwrap_or(&visible_latest) + timeframe_ms;
            let earliest = missing_keys
                .iter()
                .min()
                .unwrap_or(&visible_earliest)
                .saturating_sub(timeframe_ms);

            let range = FetchRange::Kline(earliest, latest);
            if let Some(action) = request_fetch(&mut self.request_handler, range) {
                log::warn!("Requesting {} missing klines", missing_keys.len());
                return Some(action);
            }
        }

        None
    }

    pub fn is_fetching_trades(&self) -> bool {
        self.fetching_trades.0 || self.active_trade_fetches > 0
    }

    pub fn reset_request_handler(&mut self) {
        self.request_handler = RequestHandler::new();
        self.scanned_long_range = None;
        self.recorded_days_shown.clear();
        self.uncached_days.clear();
        self.reset_fetching_trades();
    }

    pub fn reset_fetching_trades(&mut self) {
        self.fetching_trades = (false, Vec::new());
        self.active_trade_fetches = 0;
        self.request_handler.forget_pending_trades();
    }

    /// A download failed; let the handler schedule the retry.
    pub fn fail_request(&mut self, req_id: uuid::Uuid, reason: &str) {
        self.request_handler.mark_failed(req_id, reason.to_string());
    }

    pub fn complete_request(&mut self, req_id: uuid::Uuid) {
        self.request_handler.mark_completed(req_id);
    }

    pub fn raw_trades(&self) -> Vec<Trade> {
        self.raw_trades.clone()
    }

    pub fn set_handle(&mut self, handle: Handle) {
        self.add_trade_fetch_handle(handle);
    }

    pub fn add_trade_fetch_handle(&mut self, handle: Handle) {
        self.fetching_trades.0 = true;
        self.active_trade_fetches += 1;
        self.fetching_trades.1.push(handle);
    }

    pub fn finish_one_trade_fetch(&mut self) {
        self.active_trade_fetches = self.active_trade_fetches.saturating_sub(1);
        if self.active_trade_fetches == 0 {
            self.fetching_trades = (false, Vec::new());
        }
    }

    pub fn mark_trades_fetched(&mut self, from_time: u64, to_time: u64) {
        if let PlotData::TimeBased(ref mut ts) = self.data_source {
            ts.mark_trades_fetched(from_time, to_time);
        }
    }

    pub fn invalidate_unfetched_empty_footprints(&mut self) {
        if let PlotData::TimeBased(ref mut ts) = self.data_source {
            ts.invalidate_unfetched_empty_footprints();
        }
    }

    /// The trades since `day_start` that may go into the cache file of this chart's ticker.
    ///
    /// None for an aggregated footprint: it holds the trades of several exchanges, and the file
    /// is what every other chart of the ticker reads.
    fn own_trades_since(&self, day_start: u64) -> Vec<Trade> {
        if self.is_aggregate_footprint() {
            return Vec::new();
        }
        self.raw_trades
            .iter()
            .filter(|t| t.time >= day_start)
            .copied()
            .collect()
    }

    pub fn insert_trades_buffer(&mut self, trades_buffer: &[Trade]) {
        if let (Some(last_existing), Some(first_incoming)) =
            (self.raw_trades.last(), trades_buffer.first())
        {
            if first_incoming.time > last_existing.time {
                self.raw_trades.extend_from_slice(trades_buffer);
            } else {
                self.raw_trades =
                    exchange::trades::cache::merge_intraday_trades(&self.raw_trades, trades_buffer);
            }
        } else {
            self.raw_trades.extend_from_slice(trades_buffer);
        }

        const MAX_RAW_TRADES_IN_RAM: usize = 500_000;
        if self.raw_trades.len() > MAX_RAW_TRADES_IN_RAM {
            let excess = self.raw_trades.len() - MAX_RAW_TRADES_IN_RAM;
            self.raw_trades.drain(..excess);
        }

        if matches!(self.kind, KlineChartKind::Tpo { .. })
            || self.indicators[KlineIndicator::Tpo].is_some()
        {
            let base_price = self.chart.base_price_y.to_f32_lossy() as f64;
            let exchange_tick = self.chart.tick_size.to_f32_lossy() as f64;
            let tick_step = match self.kind {
                KlineChartKind::Tpo { tick_step, .. } => tick_step,
                _ => data::chart::kline::TpoTickStep::Auto,
            };
            let tpo_tick = data::chart::tpo::calculate_tpo_tick_size(
                base_price,
                exchange_tick,
                tick_step.multiplier(),
            );
            let anchor = match self.kind.effective_tpo_period() {
                data::chart::tpo::SessionPeriod::Weekly => data::chart::tpo::TpoAnchor::Weekly,
                data::chart::tpo::SessionPeriod::Monthly => data::chart::tpo::TpoAnchor::Monthly,
                _ => data::chart::tpo::TpoAnchor::Daily,
            };
            let mut cache = self.tpo_cache.borrow_mut();
            if cache.trade_tpo_cache.anchor() != anchor {
                cache.trade_tpo_cache.set_anchor(anchor);
            }
            cache.trade_tpo_cache.on_trades(trades_buffer, tpo_tick);
        }

        match self.data_source {
            PlotData::TickBased(ref mut tick_aggr) => {
                let old_dp_len = tick_aggr.datapoints.len();
                tick_aggr.insert_trades(trades_buffer);

                if let Some(last_dp) = tick_aggr.datapoints.last() {
                    self.chart.last_price =
                        Some(PriceInfoLabel::new(last_dp.kline.close, last_dp.kline.open));
                } else {
                    self.chart.last_price = None;
                }

                if !self.indicator_instances.instances().is_empty() {
                    let basis = indicator_engine::TimeOrTick::Tick;
                    let min_tick = Some(self.chart.tick_size.to_f32_lossy() as f64);
                    let new_dp_len = tick_aggr.datapoints.len();
                    if new_dp_len > old_dp_len {
                        let start_idx = match self.indicator_host.committed_index() {
                            Some(last) => last.saturating_add(1),
                            None => 0,
                        };
                        let target_close = new_dp_len.saturating_sub(1);
                        for idx in start_idx..target_close {
                            if let Some(acc) = tick_aggr.datapoints.get(idx) {
                                let frame = data::chart::kline::indicators::kline_to_indicator_frame_with_context(
                                    idx, &acc.kline, Some(&acc.footprint), None, basis, min_tick, true,
                                );
                                self.indicator_host.evaluate_closed(&frame);
                            }
                        }
                    }
                    if let Some(latest_acc) = tick_aggr.datapoints.last() {
                        let preview_idx = new_dp_len.saturating_sub(1);
                        let preview_frame =
                            data::chart::kline::indicators::kline_to_indicator_frame_with_context(
                                preview_idx,
                                &latest_acc.kline,
                                Some(&latest_acc.footprint),
                                None,
                                basis,
                                min_tick,
                                true,
                            );
                        self.indicator_host.preview_open(&preview_frame);
                    }
                }

                self.indicators
                    .values_mut()
                    .filter_map(Option::as_mut)
                    .for_each(|indi| {
                        indi.on_insert_trades(trades_buffer, old_dp_len, &self.data_source)
                    });

                self.invalidate(None);
            }
            PlotData::TimeBased(ref mut timeseries) => {
                let old_dp_len = timeseries.datapoints.len();
                timeseries.insert_realtime_trades(trades_buffer);

                if let Some(last_dp) = timeseries.datapoints.values().last() {
                    let kline_time = last_dp.kline.time;
                    let last_close = last_dp.kline.close;
                    let last_open = last_dp.kline.open;

                    if kline_time > self.chart.latest_x {
                        self.chart.latest_x = kline_time;
                    }
                    self.chart.last_price = Some(PriceInfoLabel::new(last_close, last_open));
                }

                if !self.indicator_instances.instances().is_empty() {
                    let basis = indicator_engine::TimeOrTick::Time;
                    let min_tick = Some(self.chart.tick_size.to_f32_lossy() as f64);
                    let new_dp_len = timeseries.datapoints.len();
                    if new_dp_len > old_dp_len {
                        let start_idx = match self.indicator_host.committed_index() {
                            Some(last) => last.saturating_add(1),
                            None => 0,
                        };
                        let target_close = new_dp_len.saturating_sub(1);
                        if start_idx < target_close {
                            for (offset, dp) in timeseries
                                .datapoints
                                .values()
                                .skip(start_idx)
                                .take(target_close.saturating_sub(start_idx))
                                .enumerate()
                            {
                                let idx = start_idx + offset;
                                let frame =
                                    data::chart::kline::indicators::datapoint_to_indicator_frame(
                                        idx, dp, None, basis, min_tick, true,
                                    );
                                self.indicator_host.evaluate_closed(&frame);
                            }
                        }
                    }
                    if let Some(latest_dp) = timeseries.datapoints.values().last() {
                        let preview_idx = new_dp_len.saturating_sub(1);
                        let preview_frame =
                            data::chart::kline::indicators::datapoint_to_indicator_frame(
                                preview_idx,
                                latest_dp,
                                None,
                                basis,
                                min_tick,
                                true,
                            );
                        self.indicator_host.preview_open(&preview_frame);
                    }
                }

                self.indicators
                    .values_mut()
                    .filter_map(Option::as_mut)
                    .for_each(|indi| {
                        indi.on_insert_trades(trades_buffer, old_dp_len, &self.data_source)
                    });

                self.invalidate(None);
            }
        }

        self.save_footprint_cache(false);
    }

    pub fn save_footprint_cache(&mut self, force: bool) {
        if !matches!(self.kind, KlineChartKind::Footprint { .. }) {
            return;
        }
        if !force
            && let Some(last) = self.last_footprint_cache_save
            && last.elapsed() < Duration::from_secs(60)
        {
            return;
        }

        let PlotData::TimeBased(ref timeseries) = self.data_source else {
            return;
        };

        let today = chrono::Utc::now().date_naive();
        let interval = timeseries.interval;
        let footprint_cache = FootprintCache::new(
            &data::data_path(None),
            &self.ticker_info.ticker,
            self.is_aggregate_footprint(),
            interval,
            self.chart.tick_size,
        );

        let mut distinct_dates: Vec<chrono::NaiveDate> = Vec::new();
        for (&t, dp) in &timeseries.datapoints {
            if dp.footprint.is_empty() || t < 1577836800000 {
                continue;
            }
            if let Some(dt) = chrono::DateTime::from_timestamp_millis(t as i64) {
                let d = dt.date_naive();
                if !distinct_dates.contains(&d) {
                    distinct_dates.push(d);
                }
            }
        }

        for &date in &distinct_dates {
            if date == today {
                // Today's session is live and in progress.
                // Raw trades are saved contiguously in the daily raw trades cache.
                // Never freeze incomplete/live candles into the immutable daily footprint cache.
                continue;
            }
            if let Some(day_start_dt) = date.and_hms_opt(0, 0, 0) {
                let day_start = day_start_dt.and_utc().timestamp_millis() as u64;
                let day_end = day_start + 86_400_000 - 1;

                let dps: Vec<(u64, KlineDataPoint)> = timeseries
                    .datapoints
                    .range(day_start..=day_end)
                    .map(|(&t, dp)| (t, dp.clone()))
                    .collect();

                let is_day_complete = data::aggr::time::is_complete_footprint_day(&dps, interval)
                    && dps
                        .iter()
                        .all(|(_, dp)| dp.kline.volume.is_zero() || dp.trades_fetched);

                if is_day_complete {
                    footprint_cache.save(date, &dps, |time| {
                        let dp = timeseries.datapoints.get(&time)?;
                        Some(dp.kline.volume.total())
                    });
                }
            }
        }

        if let Some(day_start_dt) = today.and_hms_opt(0, 0, 0) {
            let day_start = day_start_dt.and_utc().timestamp_millis() as u64;
            let today_trades = self.own_trades_since(day_start);
            if !today_trades.is_empty() {
                let exchange_folder = match self.ticker_info.exchange() {
                    exchange::adapter::Exchange::BinanceSpot
                    | exchange::adapter::Exchange::BinanceLinear
                    | exchange::adapter::Exchange::BinanceInverse => "binance",
                    exchange::adapter::Exchange::BybitSpot
                    | exchange::adapter::Exchange::BybitLinear
                    | exchange::adapter::Exchange::BybitInverse => "bybit",
                    exchange::adapter::Exchange::OkexSpot
                    | exchange::adapter::Exchange::OkexLinear
                    | exchange::adapter::Exchange::OkexInverse => "okex",
                    exchange::adapter::Exchange::HyperliquidSpot
                    | exchange::adapter::Exchange::HyperliquidLinear => "hyperliquid",
                    exchange::adapter::Exchange::MexcSpot
                    | exchange::adapter::Exchange::MexcLinear
                    | exchange::adapter::Exchange::MexcInverse => "mexc",
                    exchange::adapter::Exchange::CoinbaseSpot => "coinbase",
                };
                let trades_data_path =
                    data::data_path(Some(&format!("market_data/{exchange_folder}/")));
                let _ = exchange::trades::cache::save_intraday_trades_to_cache(
                    &trades_data_path,
                    &self.ticker_info,
                    today,
                    &today_trades,
                );
            }
        }

        self.last_footprint_cache_save = Some(Instant::now());
    }

    pub fn flush_footprint_cache(&mut self) {
        self.save_footprint_cache(true);
    }

    pub fn insert_fetched_trades_buffered(&mut self, trades: &[Trade]) {
        if trades.is_empty() {
            return;
        }
        let (merged, actually_new) =
            exchange::trades::cache::merge_intraday_trades_with_diff(&self.raw_trades, trades);
        self.raw_trades = merged;

        if !actually_new.is_empty()
            && let PlotData::TickBased(ref mut tick_aggr) = self.data_source
        {
            tick_aggr.insert_trades(&actually_new);
        }
    }

    pub fn commit_fetched_trades(&mut self, from_time: u64, to_time: u64) {
        if from_time >= to_time {
            return;
        }
        if let PlotData::TimeBased(ref mut timeseries) = self.data_source {
            let interval = timeseries.interval;
            let affected_buckets: rustc_hash::FxHashSet<u64> =
                std::iter::successors(Some(interval.bucket_start(from_time)), |&bucket| {
                    Some(interval.next_bucket_start(bucket))
                })
                .take_while(|&bucket| bucket < to_time)
                .collect();
            timeseries.rebuild_buckets_from_raw_trades(&self.raw_trades, &affected_buckets);
        }

        self.save_footprint_cache(false);

        let today_midnight = exchange::clock::today_midnight_ms(Some(self.ticker_info.exchange()));
        if to_time <= today_midnight {
            self.raw_trades.retain(|t| t.time >= today_midnight);
        } else {
            const MAX_RAW_TRADES_IN_RAM: usize = 500_000;
            if self.raw_trades.len() > MAX_RAW_TRADES_IN_RAM {
                let excess = self.raw_trades.len() - MAX_RAW_TRADES_IN_RAM;
                self.raw_trades.drain(..excess);
            }
        }

        self.recalculate_scripted_indicators();
        self.invalidate_all();
    }

    pub fn insert_raw_trades(&mut self, raw_trades: Vec<Trade>) {
        if raw_trades.is_empty() {
            return;
        }

        let (merged, actually_new) =
            exchange::trades::cache::merge_intraday_trades_with_diff(&self.raw_trades, &raw_trades);
        self.raw_trades = merged;

        if !actually_new.is_empty() {
            match self.data_source {
                PlotData::TickBased(ref mut tick_aggr) => {
                    tick_aggr.insert_trades(&actually_new);
                }
                PlotData::TimeBased(ref mut timeseries) => {
                    let interval = timeseries.interval;
                    let affected_buckets: rustc_hash::FxHashSet<u64> = actually_new
                        .iter()
                        .map(|trade| interval.bucket_start(trade.time))
                        .collect();
                    timeseries.rebuild_buckets_from_raw_trades(&self.raw_trades, &affected_buckets);
                }
            }

            self.save_footprint_cache(false);

            const MAX_RAW_TRADES_IN_RAM: usize = 500_000;
            if self.raw_trades.len() > MAX_RAW_TRADES_IN_RAM {
                let excess = self.raw_trades.len() - MAX_RAW_TRADES_IN_RAM;
                self.raw_trades.drain(..excess);
            }

            self.invalidate(None);
        }
    }

    pub fn insert_hist_klines(&mut self, req_id: uuid::Uuid, klines_raw: &[Kline]) {
        self.tpo_cache.borrow_mut().clear();
        match self.data_source {
            PlotData::TimeBased(ref mut timeseries) => {
                let was_empty = timeseries.datapoints.is_empty() || self.chart.latest_x == 0;

                timeseries.insert_klines(klines_raw);

                if was_empty && !timeseries.datapoints.is_empty() {
                    let latest_x = timeseries.latest_timestamp().unwrap_or(0);
                    self.chart.latest_x = latest_x;
                    self.chart.base_price_y = timeseries.base_price();
                    if let Some(lk) = timeseries.latest_kline() {
                        self.chart.last_price = Some(PriceInfoLabel::new(lk.close, lk.open));
                    }

                    // Recalculate cell_height based on recent candles
                    let (scale_high, scale_low) = timeseries.price_scale(match self.kind {
                        KlineChartKind::Footprint { .. } => 12,
                        KlineChartKind::Candles => 60,
                        KlineChartKind::Tpo { .. } => 30,
                    });
                    let step = self.chart.tick_size;
                    let low_rounded = scale_low.round_to_side_step(true, step);
                    let high_rounded = scale_high.round_to_side_step(false, step);
                    let y_ticks = Price::steps_between_inclusive(low_rounded, high_rounded, step)
                        .map(|n| n.saturating_sub(1))
                        .unwrap_or(1)
                        .max(1) as f32;

                    self.chart.cell_height = match self.kind {
                        KlineChartKind::Footprint { .. } => 800.0 / y_ticks,
                        KlineChartKind::Candles => 200.0 / y_ticks,
                        KlineChartKind::Tpo { .. } => 400.0 / y_ticks,
                    };

                    let x_trans = self.base_x();
                    self.chart.translation.x = x_trans;
                    self.chart.translation.y = -self.chart.bounds.height / 2.0;
                    self.chart.layout.autoscale = Some(Autoscale::FitToVisible);
                } else if let Some(new_latest) = timeseries.latest_timestamp()
                    && new_latest > self.chart.latest_x
                {
                    let old_latest = self.chart.latest_x;
                    self.chart.latest_x = new_latest;

                    if self.replay.is_none() {
                        let base_x = self.base_x();
                        let threshold = (self.chart.cell_width * 3.0).max(60.0);
                        if self.chart.translation.x > base_x + threshold {
                            let step = match self.chart.basis {
                                Basis::Time(tf) => tf.to_milliseconds(),
                                Basis::Tick(_) => 1,
                            };
                            if step > 0 {
                                let shift = ((new_latest - old_latest) as f64 / step as f64
                                    * self.chart.cell_width as f64)
                                    as f32;
                                self.chart.translation.x += shift;
                            }
                        }
                    }
                }

                self.indicators
                    .values_mut()
                    .filter_map(Option::as_mut)
                    .for_each(|indi| indi.rebuild_from_source(&self.data_source));

                self.recalculate_scripted_indicators();

                if self.liquidation_heatmap.config.enabled {
                    self.rebuild_liquidation_heatmap();
                }

                if klines_raw.is_empty() {
                    self.request_handler
                        .mark_failed(req_id, "No data received".to_string());
                } else {
                    self.request_handler.mark_completed(req_id);
                }
                self.invalidate(None);
            }
            PlotData::TickBased(_) => {}
        }
    }

    pub fn last_update(&self) -> Instant {
        self.last_tick
    }

    pub fn invalidate(&mut self, now: Option<Instant>) -> Option<Action> {
        let mut replay_advanced = false;
        if let Some(t) = now {
            if let Some(ref mut rep) = self.replay
                && rep.active
                && rep.is_playing
            {
                let interval_ms = rep.speed_ms.max(10);
                let elapsed = t.duration_since(self.last_tick).as_millis() as u64;
                if elapsed >= interval_ms {
                    let step = match self.chart.basis {
                        Basis::Time(tf) => tf.to_milliseconds(),
                        Basis::Tick(_) => 10,
                    };
                    let steps = (elapsed / interval_ms).max(1);
                    let max_t = match &self.data_source {
                        PlotData::TimeBased(ts) => ts.latest_timestamp().unwrap_or(u64::MAX),
                        PlotData::TickBased(_) => u64::MAX,
                    };
                    let next_cutoff = rep.cutoff_time.saturating_add(step * steps);
                    if next_cutoff >= max_t {
                        rep.cutoff_time = max_t;
                        rep.is_playing = false;
                    } else {
                        rep.cutoff_time = next_cutoff;
                    }
                    self.last_tick = t;
                    replay_advanced = true;
                }
            } else {
                self.last_tick = t;
            }
        }

        if replay_advanced {
            if let Some(cutoff) = self.replay.as_ref().map(|r| r.cutoff_time) {
                let target_x = self.base_x() - self.chart.interval_to_x(cutoff);
                let threshold = (self.chart.cell_width * 2.5).max(50.0);
                if let Some(ref mut rep) = self.replay
                    && !rep.auto_scroll
                    && (self.chart.translation.x - target_x).abs() <= threshold
                {
                    rep.auto_scroll = true;
                }
            }
            if self.replay.as_ref().is_some_and(|r| r.auto_scroll) && !self.is_user_panning {
                self.auto_scroll_to_replay_cutoff();
            }
            self.tpo_cache.borrow_mut().sessions.clear();
            self.recalculate_scripted_indicators_replay();
        }

        let base_x = self.base_x();
        let chart = &mut self.chart;

        if let Some(autoscale) = chart.layout.autoscale {
            match autoscale {
                super::Autoscale::CenterLatest => {
                    let x_offset = if let Some(rep) = &self.replay
                        && rep.active
                    {
                        chart.interval_to_x(rep.cutoff_time)
                    } else {
                        0.0
                    };
                    if self.replay.as_ref().is_none_or(|r| r.auto_scroll) && !self.is_user_panning {
                        chart.translation.x = base_x - x_offset;
                    }

                    let calculate_target_y = |kline: exchange::Kline| -> f32 {
                        let y_low = chart.price_to_y(kline.low);
                        let y_high = chart.price_to_y(kline.high);
                        let y_close = chart.price_to_y(kline.close);

                        let mut target_y_translation = -(y_low + y_high) / 2.0;

                        if chart.bounds.height > f32::EPSILON && chart.scaling > f32::EPSILON {
                            let visible_half_height = (chart.bounds.height / chart.scaling) / 2.0;

                            let view_center_y_centered = -target_y_translation;

                            let visible_y_top = view_center_y_centered - visible_half_height;
                            let visible_y_bottom = view_center_y_centered + visible_half_height;

                            let padding = chart.cell_height;

                            if y_close < visible_y_top {
                                target_y_translation = -(y_close - padding + visible_half_height);
                            } else if y_close > visible_y_bottom {
                                target_y_translation = -(y_close + padding - visible_half_height);
                            }
                        }
                        target_y_translation
                    };

                    chart.translation.y = self.data_source.latest_y_midpoint(calculate_target_y);
                }
                super::Autoscale::FitToVisible => {
                    let visible_region = chart.visible_region(chart.bounds.size());
                    let (start_interval, mut end_interval) = chart.interval_range(&visible_region);
                    if let Some(rep) = &self.replay
                        && rep.active
                    {
                        end_interval = end_interval.min(rep.cutoff_time);
                    }

                    let price_range = self
                        .data_source
                        .visible_price_range(start_interval, end_interval)
                        .or_else(|| match &self.data_source {
                            PlotData::TimeBased(ts) if !ts.datapoints.is_empty() => {
                                let (hi, lo) = ts.price_scale(60);
                                Some((lo.to_f32_lossy(), hi.to_f32_lossy()))
                            }
                            _ => None,
                        });

                    if let Some((lowest, highest)) = price_range {
                        let padding = (highest - lowest) * 0.05;
                        let price_span = (highest - lowest) + (2.0 * padding);

                        if price_span > 0.0 && chart.bounds.height > f32::EPSILON {
                            let padded_highest = highest + padding;
                            let chart_height = chart.bounds.height;
                            let tick_size = chart.tick_size.to_f32_lossy();

                            if tick_size > 0.0 {
                                chart.cell_height = (chart_height * tick_size) / price_span;
                                chart.base_price_y = Price::from_f32(padded_highest);
                                chart.translation.y = -chart_height / 2.0;
                            }
                        }
                    }
                }
            }
        }

        chart.cache.clear_all();
        for indi in self.indicators.values_mut().filter_map(Option::as_mut) {
            indi.clear_all_caches();
        }
        for cache in self.script_panel_caches.values() {
            cache.clear_all();
        }

        if now.is_some() {
            self.missing_data_task()
        } else {
            None
        }
    }
}

mod drawings;
mod footprint;
mod interaction;
mod main_layer;
mod overlays;
mod tpo;

use drawings::*;
use footprint::*;
use overlays::*;
use tpo::*;

#[cfg(test)]
mod tests;

mod indicators;
mod state;
mod view;

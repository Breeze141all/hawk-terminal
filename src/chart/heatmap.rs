use super::{
    Chart, Interaction, Message, PlotConstants, TEXT_SIZE, ViewState, scale::linear::PriceInfoLabel,
};
use crate::{
    modal::pane::settings::study::{self, Study},
    style,
};
use data::chart::{
    Basis, ViewConfig,
    heatmap::{
        CLEANUP_THRESHOLD, Config, HeatmapDataPoint, HeatmapStudy, HistoricalDepth, ProfileKind,
        QtyScale,
    },
    indicator::HeatmapIndicator,
};
use data::util::{abbr_large_numbers, count_decimals, format_with_commas};
use data::{
    aggr::time::{DataPoint, TimeSeries},
    chart::Autoscale,
};
use exchange::{
    TickerInfo, Trade,
    depth::Depth,
    util::{Price, PriceStep},
    volume_size_unit,
};

use iced::widget::canvas::{self, Event, Geometry, Path};
use iced::{
    Alignment, Color, Element, Point, Rectangle, Renderer, Size, Theme, Vector, mouse,
    theme::palette::Extended,
};

use enum_map::EnumMap;
use rustc_hash::FxHashMap;
use std::sync::Arc;
use std::time::Instant;

const MIN_SCALING: f32 = 0.6;
const MAX_SCALING: f32 = 1.2;

const MAX_CELL_WIDTH: f32 = 12.0;
const MIN_CELL_WIDTH: f32 = 1.0;

const MAX_CELL_HEIGHT: f32 = 10.0;
const MIN_CELL_HEIGHT: f32 = 1.0;

const DEFAULT_CELL_WIDTH: f32 = 3.0;

const TOOLTIP_WIDTH: f32 = 198.0;
const TOOLTIP_HEIGHT: f32 = 66.0;

const DEPTH_ORDER_TOLERANCE: f32 = 0.03;
const DEPTH_RETENTION_WINDOW_MS: u64 = 7_200_000; // 2 hours

/// Format filter value for display in input field
fn format_filter_value(value: f32) -> String {
    if value == 0.0 {
        "0".to_string()
    } else {
        format_with_commas(value)
    }
}

/// Parse filter input string to f32
pub fn parse_filter_input(input: &str) -> Option<f32> {
    // Remove common formatting: $, commas, spaces
    let cleaned: String = input
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '.')
        .collect();

    if cleaned.is_empty() {
        return Some(0.0);
    }

    cleaned.parse::<f32>().ok().filter(|v| *v >= 0.0)
}
const TOOLTIP_PADDING: f32 = 12.0;

const MAX_CIRCLE_RADIUS: f32 = 16.0;

impl Chart for HeatmapChart {
    type IndicatorKind = HeatmapIndicator;

    fn state(&self) -> &ViewState {
        &self.chart
    }

    fn mut_state(&mut self) -> &mut ViewState {
        &mut self.chart
    }

    fn invalidate_crosshair(&mut self) {
        self.chart.cache.clear_crosshair();
    }

    fn invalidate_all(&mut self) {
        self.invalidate(None);
    }

    fn view_indicators(&'_ self, _indicators: &[Self::IndicatorKind]) -> Vec<Element<'_, Message>> {
        vec![]
    }

    fn visible_timerange(&self) -> Option<(u64, u64)> {
        let chart = self.state();
        let region = chart.visible_region(chart.bounds.size());

        if region.width == 0.0 {
            return None;
        }

        Some((
            chart.x_to_interval(region.x),
            chart.x_to_interval(region.x + region.width),
        ))
    }

    fn interval_keys(&self) -> Option<Vec<u64>> {
        None
    }

    fn autoscaled_coords(&self) -> Vector {
        let chart = self.state();
        Vector::new(
            0.5 * (chart.bounds.width / chart.scaling) - (90.0 / chart.scaling),
            chart.translation.y,
        )
    }

    fn supports_fit_autoscaling(&self) -> bool {
        false
    }

    fn is_empty(&self) -> bool {
        self.trades.datapoints.is_empty()
    }
}

impl PlotConstants for HeatmapChart {
    fn min_scaling(&self) -> f32 {
        MIN_SCALING
    }

    fn max_scaling(&self) -> f32 {
        MAX_SCALING
    }

    fn max_cell_width(&self) -> f32 {
        MAX_CELL_WIDTH
    }

    fn min_cell_width(&self) -> f32 {
        MIN_CELL_WIDTH
    }

    fn max_cell_height(&self) -> f32 {
        MAX_CELL_HEIGHT
    }

    fn min_cell_height(&self) -> f32 {
        MIN_CELL_HEIGHT
    }

    fn default_cell_width(&self) -> f32 {
        DEFAULT_CELL_WIDTH
    }
}

#[derive(Default)]
enum IndicatorData {
    #[default]
    Volume,
}

pub struct HeatmapChart {
    chart: ViewState,
    trades: TimeSeries<HeatmapDataPoint>,
    indicators: EnumMap<HeatmapIndicator, Option<IndicatorData>>,
    pause_buffer: Vec<(u64, Box<[Trade]>, Arc<Depth>)>,
    heatmap: HistoricalDepth,
    visual_config: Config,
    study_configurator: study::Configurator<HeatmapStudy>,
    last_tick: Instant,
    pub studies: Vec<HeatmapStudy>,
    /// Input buffer for trade size filter in settings modal
    pub trade_size_input: String,
    /// Input buffer for order size filter in settings modal
    pub order_size_input: String,
    /// Last time camera position was updated (for throttling)
    last_camera_update: Instant,
    /// Target price for smooth camera following
    camera_target_price: f32,
    /// Last time historical depth sliding window cleanup was executed
    last_depth_cleanup: Instant,
}

impl HeatmapChart {
    pub fn new(
        layout: ViewConfig,
        basis: Basis,
        tick_size: f32,
        enabled_indicators: &[HeatmapIndicator],
        ticker_info: TickerInfo,
        config: Option<Config>,
        studies: Vec<HeatmapStudy>,
    ) -> Self {
        let step = PriceStep::from_f32(tick_size);

        let mut indicators = EnumMap::default();
        for &indicator in enabled_indicators {
            indicators[indicator] = Some(match indicator {
                HeatmapIndicator::Volume => IndicatorData::Volume,
            });
        }

        let heatmap = HistoricalDepth::new(DEPTH_ORDER_TOLERANCE, step, basis);

        let view_state = ViewState::new(
            basis,
            step,
            count_decimals(tick_size),
            ticker_info,
            ViewConfig {
                splits: layout.splits,
                autoscale: Some(Autoscale::CenterLatest),
            },
            DEFAULT_CELL_WIDTH,
            4.0,
        );

        let visual_config = config.unwrap_or_default();
        let trade_size_input = format_filter_value(visual_config.trade_size_filter);
        let order_size_input = format_filter_value(visual_config.order_size_filter);

        HeatmapChart {
            chart: view_state,
            indicators,
            pause_buffer: vec![],
            heatmap,
            trades: TimeSeries::<HeatmapDataPoint>::new(basis, step),
            visual_config,
            study_configurator: study::Configurator::new(),
            studies,
            last_tick: Instant::now(),
            trade_size_input,
            order_size_input,
            last_camera_update: Instant::now(),
            camera_target_price: 0.0,
            last_depth_cleanup: Instant::now(),
        }
    }

    pub fn insert_datapoint(
        &mut self,
        trades_buffer: &[Trade],
        depth_update_t: u64,
        depth: Arc<Depth>,
    ) {
        let chart = &mut self.chart;

        let mid_price = depth.mid_price().unwrap_or(chart.base_price_y);
        chart.last_price = Some(PriceInfoLabel::Neutral(mid_price));

        // if current orderbook not visible, pause the data insertion and buffer them instead
        let is_paused = { chart.translation.x * chart.scaling > chart.bounds.width / 2.0 };

        if is_paused {
            self.pause_buffer.push((
                depth_update_t,
                trades_buffer.to_vec().into_boxed_slice(),
                Arc::clone(&depth),
            ));

            return;
        } else if !self.pause_buffer.is_empty() {
            self.pause_buffer.sort_by_key(|(time, _, _)| *time);

            for (time, trades, depth) in std::mem::take(&mut self.pause_buffer) {
                self.process_datapoint(&trades, time, &depth);
            }
        } else {
            self.cleanup_old_data(depth_update_t);
        }

        self.process_datapoint(trades_buffer, depth_update_t, &depth);
    }

    fn cleanup_old_data(&mut self, current_time: u64) {
        if self.last_depth_cleanup.elapsed().as_secs() >= 60
            && current_time > DEPTH_RETENTION_WINDOW_MS
        {
            self.last_depth_cleanup = Instant::now();
            let oldest_depth_time = current_time.saturating_sub(DEPTH_RETENTION_WINDOW_MS);
            self.heatmap.cleanup_old_price_levels(oldest_depth_time);
        }

        if self.trades.datapoints.len() > CLEANUP_THRESHOLD {
            let keys_to_remove = self
                .trades
                .datapoints
                .keys()
                .take(CLEANUP_THRESHOLD / 10)
                .copied()
                .collect::<Vec<u64>>();

            for key in keys_to_remove {
                self.trades.datapoints.remove(&key);
            }

            if let Some(oldest_time) = self.trades.datapoints.keys().next().copied() {
                self.heatmap.cleanup_old_price_levels(oldest_time);
            }
        }
    }

    fn process_datapoint(&mut self, trades_buffer: &[Trade], depth_update: u64, depth: &Depth) {
        let chart = &mut self.chart;

        let aggregate_time: u64 = match chart.basis {
            Basis::Time(interval) => interval.into(),
            Basis::Tick(_) => {
                log::warn!("Orderbook heatmap does not support tick basis; falling back to 1m");
                exchange::Timeframe::M1.into()
            }
        };

        let rounded_depth_update = (depth_update / aggregate_time) * aggregate_time;

        for trade in trades_buffer {
            let trade_bucket = (trade.time / aggregate_time) * aggregate_time;
            let entry = self.trades.datapoints.entry(trade_bucket).or_default();
            entry.add_trade(trade, chart.tick_size);
        }

        self.heatmap
            .insert_latest_depth(depth, rounded_depth_update);

        {
            let mid_price = depth.mid_price().unwrap_or(chart.base_price_y);
            let target = mid_price.round_to_step(chart.tick_size);
            let target_f = target.to_f32();

            // Update target price (what the camera should follow)
            self.camera_target_price = target_f;

            // Smooth camera movement with throttling + deadzone + lerp
            // Only apply smoothing if autoscale is enabled (camera follows price)
            if chart.layout.autoscale.is_some() {
                let now = Instant::now();
                let elapsed = now.duration_since(self.last_camera_update);

                // Throttle: only update camera position every 50ms (20fps for camera)
                if elapsed.as_millis() >= 50 {
                    self.last_camera_update = now;

                    let current = chart.base_price_y.to_f32();
                    let diff = self.camera_target_price - current;
                    let abs_diff = diff.abs();

                    // Calculate visible price range for deadzone
                    let visible_height = chart.bounds.height / chart.scaling.max(0.001);
                    let price_per_pixel =
                        chart.tick_size.to_f32_lossy() / chart.cell_height.max(0.001);
                    let visible_price_range = (visible_height * price_per_pixel).max(1.0);

                    // Deadzone: 30% of visible range - don't move if price is within this zone
                    let deadzone = visible_price_range * 0.30;

                    if abs_diff > deadzone {
                        // Outside deadzone - move with very gentle smoothing
                        let overshoot = abs_diff - deadzone;
                        // Very slow: 3-8% per update (at 20fps = 60-160% per second max)
                        let smoothing = (overshoot / visible_price_range).clamp(0.03, 0.08);
                        let move_amount = diff.signum() * overshoot * smoothing;
                        chart.base_price_y = Price::from_f32(current + move_amount);
                    }
                    // Inside deadzone - don't move camera at all
                }
            } else {
                chart.base_price_y = target;
            }
        }

        chart.latest_x = chart.latest_x.max(rounded_depth_update);
    }

    pub fn visual_config(&self) -> Config {
        self.visual_config
    }

    pub fn set_visual_config(&mut self, visual_config: Config) {
        // Sync input buffers if filter values changed
        if self.visual_config.trade_size_filter != visual_config.trade_size_filter {
            self.trade_size_input = format_filter_value(visual_config.trade_size_filter);
        }
        if self.visual_config.order_size_filter != visual_config.order_size_filter {
            self.order_size_input = format_filter_value(visual_config.order_size_filter);
        }
        self.visual_config = visual_config;
        self.invalidate(Some(Instant::now()));
    }

    /// Get reference to size filter input state for settings modal
    pub fn size_filter_inputs(&self) -> (&str, &str) {
        (&self.trade_size_input, &self.order_size_input)
    }

    /// Update trade size filter input and apply if valid
    pub fn set_trade_size_input(&mut self, input: String) {
        self.trade_size_input = input;
        if let Some(value) = parse_filter_input(&self.trade_size_input) {
            self.visual_config.trade_size_filter = value;
            self.invalidate(Some(Instant::now()));
        }
    }

    /// Update order size filter input and apply if valid
    pub fn set_order_size_input(&mut self, input: String) {
        self.order_size_input = input;
        if let Some(value) = parse_filter_input(&self.order_size_input) {
            self.visual_config.order_size_filter = value;
            self.invalidate(Some(Instant::now()));
        }
    }

    pub fn set_basis(&mut self, basis: Basis) {
        self.chart.basis = basis;

        self.trades.datapoints.clear();
        self.heatmap = HistoricalDepth::new(DEPTH_ORDER_TOLERANCE, self.chart.tick_size, basis);

        let chart = &mut self.chart;
        chart.translation = Vector::new(
            0.5 * (chart.bounds.width / chart.scaling) - (90.0 / chart.scaling),
            0.0,
        );

        self.invalidate(None);
    }

    pub fn study_configurator(&self) -> &study::Configurator<HeatmapStudy> {
        &self.study_configurator
    }

    pub fn update_study_configurator(&mut self, message: study::Message<HeatmapStudy>) {
        let studies = &mut self.studies;

        match self.study_configurator.update(message) {
            Some(study::Action::ToggleStudy(study, is_selected)) => {
                if is_selected {
                    let already_exists = studies.iter().any(|s| s.is_same_type(&study));
                    if !already_exists {
                        studies.push(study);
                    }
                } else {
                    studies.retain(|s| !s.is_same_type(&study));
                }
            }
            Some(study::Action::ConfigureStudy(study)) => {
                if let Some(existing_study) = studies.iter_mut().find(|s| s.is_same_type(&study)) {
                    *existing_study = study;
                }
            }
            None => {}
        }

        self.invalidate(None);
    }

    pub fn basis_interval(&self) -> Option<u64> {
        match self.chart.basis {
            Basis::Time(interval) => Some(interval.into()),
            Basis::Tick(_) => None,
        }
    }

    pub fn chart_layout(&self) -> ViewConfig {
        self.chart.layout()
    }

    pub fn change_tick_size(&mut self, new_tick_size: f32) {
        let chart_state = self.mut_state();

        let basis = chart_state.basis;
        let step = PriceStep::from_f32(new_tick_size);

        chart_state.cell_height = 4.0;
        chart_state.tick_size = step;
        chart_state.decimals = count_decimals(new_tick_size);

        self.trades.datapoints.clear();
        self.heatmap = HistoricalDepth::new(DEPTH_ORDER_TOLERANCE, step, basis);
    }

    pub fn tick_size(&self) -> f32 {
        self.chart.tick_size.to_f32_lossy()
    }

    pub fn toggle_indicator(&mut self, indicator: HeatmapIndicator) {
        if self.indicators[indicator].is_some() {
            self.indicators[indicator] = None;
        } else {
            let data = match indicator {
                HeatmapIndicator::Volume => IndicatorData::Volume,
            };
            self.indicators[indicator] = Some(data);
        }
    }

    pub fn invalidate(&mut self, now: Option<Instant>) -> Option<super::Action> {
        let chart = &mut self.chart;

        if chart.layout.autoscale.is_some() {
            chart.translation = Vector::new(
                0.5 * (chart.bounds.width / chart.scaling) - (90.0 / chart.scaling),
                chart.translation.y,
            );
        }

        chart.cache.clear_all();

        if let Some(t) = now {
            self.last_tick = t;
        }

        None
    }

    pub fn last_update(&self) -> Instant {
        self.last_tick
    }

    fn calc_qty_scales(
        &self,
        earliest: u64,
        latest: u64,
        highest: Price,
        lowest: Price,
    ) -> QtyScale {
        let market_type = self.chart.ticker_info.market_type();

        let (max_trade_qty, max_aggr_volume) =
            self.trades.max_trade_qty_and_aggr_volume(earliest, latest);

        let max_depth_qty = self.heatmap.max_depth_qty_in_range(
            earliest,
            latest,
            highest,
            lowest,
            market_type,
            self.visual_config.order_size_filter,
        );

        QtyScale {
            max_trade_qty,
            max_aggr_volume,
            max_depth_qty,
        }
    }
}

impl canvas::Program<Message> for HeatmapChart {
    type State = Interaction;

    fn update(
        &self,
        interaction: &mut Interaction,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        super::canvas_interaction(self, interaction, event, bounds, cursor)
    }

    fn draw(
        &self,
        interaction: &Interaction,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let chart = self.state();

        if chart.bounds.width == 0.0 {
            return vec![];
        }

        let market_type = chart.ticker_info.market_type();

        let bounds_size = bounds.size();
        let palette = theme.extended_palette();

        let heatmap = chart.cache.main.draw(renderer, bounds_size, |frame| {
            let center = Vector::new(bounds.width / 2.0, bounds.height / 2.0);

            frame.translate(center);
            frame.scale(chart.scaling);
            frame.translate(chart.translation);

            let region = chart.visible_region(frame.size());

            let (earliest, latest) = chart.interval_range(&region);
            let (highest, lowest) = chart.price_range(&region);

            if latest < earliest {
                return;
            }

            let cell_height = chart.cell_height;
            let qty_scales = self.calc_qty_scales(earliest, latest, highest, lowest);

            let max_depth_qty = qty_scales.max_depth_qty;
            let (max_aggr_volume, max_trade_qty) =
                (qty_scales.max_aggr_volume, qty_scales.max_trade_qty);

            let size_in_quote_ccy = volume_size_unit() == exchange::SizeUnit::Quote;

            let volume_indicator = self.indicators[HeatmapIndicator::Volume].is_some();

            let (symbol_str, _) = chart.ticker_info.ticker.to_full_symbol_and_type();
            let volume_threshold = calculate_large_volume_threshold(&symbol_str, max_depth_qty);

            let vis_left = region.x;
            let vis_right = region.x + region.width;

            if let Some(merge_strat) = self.visual_config().coalescing {
                let coalesced_visual_runs = self.heatmap.coalesced_runs(
                    earliest,
                    latest,
                    highest,
                    lowest,
                    market_type,
                    self.visual_config.order_size_filter,
                    merge_strat,
                );

                for (price_of_run, visual_run) in coalesced_visual_runs {
                    let y_position = chart.price_to_y(price_of_run);

                    let run_start_time_clipped = visual_run.start_time.max(earliest);
                    let run_until_time_clipped = visual_run.until_time.min(latest);

                    if run_start_time_clipped >= run_until_time_clipped {
                        continue;
                    }

                    let start_x = chart.interval_to_x(run_start_time_clipped).min(0.0);
                    let end_x = chart.interval_to_x(run_until_time_clipped).min(0.0);

                    let width = end_x - start_x;

                    if width >= 0.5 && end_x >= vis_left && start_x <= vis_right {
                        let ratio = if volume_threshold > 0.0 && visual_run.qty() > 0.0 {
                            (visual_run.qty() / volume_threshold).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };

                        let (color, alpha) = heatmap_run_color(palette, visual_run.is_bid, ratio);
                        if alpha >= 0.03 {
                            frame.fill_rectangle(
                                Point::new(start_x, y_position - (cell_height / 2.0)),
                                Size::new(width, cell_height),
                                color.scale_alpha(alpha),
                            );
                        }
                    }
                }
            } else {
                self.heatmap
                    .iter_time_filtered(earliest, latest, highest, lowest)
                    .for_each(|(price, runs)| {
                        let y_position = chart.price_to_y(*price);

                        runs.iter()
                            .filter(|run| {
                                let order_size = market_type.qty_in_quote_value(
                                    run.qty(),
                                    *price,
                                    size_in_quote_ccy,
                                );
                                order_size > self.visual_config.order_size_filter
                            })
                            .for_each(|run| {
                                let start_x =
                                    chart.interval_to_x(run.start_time.max(earliest)).min(0.0);
                                let end_x =
                                    chart.interval_to_x(run.until_time.min(latest)).min(0.0);

                                let width = end_x - start_x;

                                if width >= 0.5 && end_x >= vis_left && start_x <= vis_right {
                                    let ratio = if volume_threshold > 0.0 && run.qty() > 0.0 {
                                        (run.qty() / volume_threshold).clamp(0.0, 1.0)
                                    } else {
                                        0.0
                                    };

                                    let (color, alpha) =
                                        heatmap_run_color(palette, run.is_bid, ratio);
                                    if alpha >= 0.03 {
                                        frame.fill_rectangle(
                                            Point::new(start_x, y_position - (cell_height / 2.0)),
                                            Size::new(width, cell_height),
                                            color.scale_alpha(alpha),
                                        );
                                    }
                                }
                            });
                    });
            }

            let latest_depth_timestamp = if chart.latest_x > 0 {
                chart.latest_x
            } else {
                self.trades.latest_timestamp().unwrap_or(0)
            };

            if latest_depth_timestamp > 0 {
                let max_qty = self
                    .heatmap
                    .latest_order_runs(highest, lowest, latest_depth_timestamp)
                    .map(|(_, run)| run.qty())
                    .fold(0.0f32, f32::max)
                    .ceil()
                    * 5.0
                    / 5.0;

                if max_qty > 0.0 && !max_qty.is_nan() && !max_qty.is_infinite() {
                    self.heatmap
                        .latest_order_runs(highest, lowest, latest_depth_timestamp)
                        .for_each(|(price, run)| {
                            let y_position = chart.price_to_y(*price);
                            let bar_width = (run.qty() / max_qty) * 50.0;

                            frame.fill_rectangle(
                                Point::new(0.0, y_position - (cell_height / 2.0)),
                                Size::new(bar_width, cell_height),
                                depth_color(palette, run.is_bid, 0.5),
                            );
                        });

                    // max bid/ask quantity text
                    let text_size = 9.0 / chart.scaling;
                    let text_content = abbr_large_numbers(max_qty);
                    let text_position = Point::new(50.0, region.y);

                    frame.fill_text(canvas::Text {
                        content: text_content,
                        position: text_position,
                        size: iced::Pixels(text_size),
                        color: palette.background.base.text,
                        font: style::AZERET_MONO,
                        ..canvas::Text::default()
                    });
                }
            };

            self.trades
                .datapoints
                .range(earliest..=latest)
                .for_each(|(time, dp)| {
                    let x_position = chart.interval_to_x(*time);

                    if self.visual_config.show_trades {
                        dp.grouped_trades.iter().for_each(|trade| {
                            let y_position = chart.price_to_y(trade.price);

                            let trade_size = market_type.qty_in_quote_value(
                                trade.qty,
                                trade.price,
                                size_in_quote_ccy,
                            );

                            if trade_size > self.visual_config.trade_size_filter {
                                let color = if trade.is_sell {
                                    palette.danger.base.color
                                } else {
                                    palette.success.base.color
                                };

                                let radius = {
                                    if let Some(trade_size_scale) =
                                        self.visual_config.trade_size_scale
                                    {
                                        let scale_factor = (trade_size_scale as f32) / 100.0;
                                        1.0 + (trade.qty / max_trade_qty)
                                            * (MAX_CIRCLE_RADIUS - 1.0)
                                            * scale_factor
                                    } else {
                                        cell_height / 2.0
                                    }
                                };

                                frame.fill(
                                    &Path::circle(Point::new(x_position, y_position), radius),
                                    color,
                                );
                            }
                        });
                    }

                    if volume_indicator {
                        let bar_width = (chart.cell_width / 2.0) * 0.9;
                        let area_height = (bounds.height / chart.scaling) * 0.1;

                        let (buy_volume, sell_volume) = dp.buy_sell;

                        super::draw_volume_bar(
                            frame,
                            x_position,
                            (region.y + region.height) - area_height,
                            buy_volume,
                            sell_volume,
                            super::VolumeBarStyle {
                                max_qty: max_aggr_volume,
                                bar_length: area_height,
                                thickness: bar_width,
                                buy_color: palette.success.base.color,
                                sell_color: palette.danger.base.color,
                                alpha: 1.0,
                                horizontal: false,
                            },
                        );
                    }
                });

            if volume_indicator && max_aggr_volume > 0.0 {
                let text_size = 9.0 / chart.scaling;
                let text_content = abbr_large_numbers(max_aggr_volume);
                let text_width = (text_content.len() as f32 * text_size) / 1.5;

                let text_position = Point::new(
                    (region.x + region.width) - text_width,
                    (region.y + region.height) - (bounds.height / chart.scaling) * 0.1 - text_size,
                );

                frame.fill_text(canvas::Text {
                    content: text_content,
                    position: text_position,
                    size: text_size.into(),
                    color: palette.background.base.text,
                    font: style::AZERET_MONO,
                    ..canvas::Text::default()
                });
            }

            let volume_profile: Option<&ProfileKind> = self
                .studies
                .iter()
                .map(|study| match study {
                    HeatmapStudy::VolumeProfile(profile) => profile,
                })
                .next();

            if let Some(profile_kind) = volume_profile {
                let area_width = (bounds.width / chart.scaling) * 0.1;

                let min_segment_width = 2.0;
                let segments = ((area_width / min_segment_width).floor() as usize).clamp(10, 40);

                for i in 0..segments {
                    let segment_width = area_width / segments as f32;
                    let segment_x = region.x + (i as f32 * segment_width);

                    let alpha = 0.95 - (0.85 * (i as f32 / (segments - 1) as f32).powf(2.0));

                    frame.fill_rectangle(
                        Point::new(segment_x, region.y),
                        Size::new(segment_width, region.height),
                        palette.background.weakest.color.scale_alpha(alpha),
                    );
                }

                draw_volume_profile(
                    frame,
                    &region,
                    profile_kind,
                    palette,
                    chart,
                    &self.trades,
                    area_width,
                );
            }

            let is_paused = chart.translation.x * chart.scaling > chart.bounds.width / 2.0;
            if is_paused {
                let bar_width = 8.0 / chart.scaling;
                let bar_height = 32.0 / chart.scaling;
                let padding = 24.0 / chart.scaling;

                let total_icon_width = bar_width * 3.0;

                let pause_bar = Rectangle {
                    x: (region.x + region.width) - total_icon_width - padding,
                    y: region.y + padding,
                    width: bar_width,
                    height: bar_height,
                };

                frame.fill_rectangle(
                    pause_bar.position(),
                    pause_bar.size(),
                    palette.background.base.text.scale_alpha(0.4),
                );

                frame.fill_rectangle(
                    pause_bar.position() + Vector::new(pause_bar.width * 2.0, 0.0),
                    pause_bar.size(),
                    palette.background.base.text.scale_alpha(0.4),
                );
            }
        });

        if !self.is_empty() {
            let crosshair = chart.cache.crosshair.draw(renderer, bounds_size, |frame| {
                if let Some(cursor_position) = cursor.position_in(bounds) {
                    let (cursor_at_price, cursor_at_time) = chart.draw_crosshair(
                        frame,
                        theme,
                        bounds_size,
                        cursor_position,
                        interaction,
                    );

                    if matches!(interaction, Interaction::Panning { .. })
                        || matches!(interaction, Interaction::Ruler { start } if start.is_some())
                    {
                        return;
                    }

                    let aggr_time: u64 = match chart.basis {
                        Basis::Time(interval) => interval.into(),
                        Basis::Tick(_) => return,
                    };
                    let tick_size = chart.tick_size.to_f32_lossy();
                    let step = chart.tick_size;

                    let base_data_price = Price::from_f32(cursor_at_price)
                        .round_to_step(step)
                        .to_f32();
                    let base_data_time = (cursor_at_time / aggr_time) * aggr_time;

                    let price_tick_offsets = [1i64, 0, -1];
                    let time_interval_offsets = [-1i64, 0, 1, 2];

                    let prices_for_display_lookup: [f32; 3] = std::array::from_fn(|i| {
                        let offset = price_tick_offsets[i];
                        base_data_price + (offset as f32 * tick_size)
                    });
                    let times_for_display_lookup: [u64; 4] = std::array::from_fn(|i| {
                        let offset = time_interval_offsets[i];
                        base_data_time.saturating_add_signed(offset * aggr_time as i64)
                    });

                    let display_grid_qtys: FxHashMap<(u64, Price), (f32, bool)> =
                        self.heatmap.query_grid_qtys(
                            base_data_time,
                            base_data_price,
                            &time_interval_offsets,
                            &price_tick_offsets,
                            market_type,
                            self.visual_config.order_size_filter,
                            self.visual_config.coalescing,
                        );

                    if display_grid_qtys.is_empty() {
                        return;
                    }

                    let should_draw_below = cursor_position.y < TOOLTIP_HEIGHT + TOOLTIP_PADDING;
                    let should_draw_left =
                        cursor_position.x > bounds.width - (TOOLTIP_WIDTH + TOOLTIP_PADDING);

                    let overlay_top_left_x = if should_draw_left {
                        cursor_position.x - TOOLTIP_WIDTH - TOOLTIP_PADDING
                    } else {
                        cursor_position.x + TOOLTIP_PADDING
                    };

                    let overlay_top_left_y = if should_draw_below {
                        cursor_position.y + TOOLTIP_PADDING
                    } else {
                        cursor_position.y - TOOLTIP_HEIGHT - TOOLTIP_PADDING
                    };

                    let overlay_background = Path::rectangle(
                        Point::new(overlay_top_left_x, overlay_top_left_y),
                        Size::new(TOOLTIP_WIDTH, TOOLTIP_HEIGHT),
                    );
                    frame.fill(
                        &overlay_background,
                        palette.background.weakest.color.scale_alpha(0.9),
                    );

                    let cell_width_overlay = TOOLTIP_WIDTH / 4.0;
                    let cell_height_overlay = TOOLTIP_HEIGHT / 3.0;

                    let palette = theme.extended_palette();
                    for (display_row_idx, &data_price_val) in
                        prices_for_display_lookup.iter().enumerate()
                    {
                        let data_price_key = Price::from_f32(data_price_val).round_to_step(step);

                        for (display_col_idx, &data_time_val) in
                            times_for_display_lookup.iter().enumerate()
                        {
                            if let Some((qty, is_bid)) =
                                display_grid_qtys.get(&(data_time_val, data_price_key))
                            {
                                let text_content = abbr_large_numbers(*qty);
                                let color = if *is_bid {
                                    palette.success.strong.color
                                } else {
                                    palette.danger.strong.color
                                };

                                let text_pos_x = overlay_top_left_x
                                    + (display_col_idx as f32 * cell_width_overlay)
                                    + cell_width_overlay / 2.0;
                                let text_pos_y = overlay_top_left_y
                                    + (display_row_idx as f32 * cell_height_overlay)
                                    + cell_height_overlay / 2.0;

                                frame.fill_text(canvas::Text {
                                    content: text_content,
                                    position: Point::new(text_pos_x, text_pos_y),
                                    size: iced::Pixels(TEXT_SIZE - 2.0),
                                    color,
                                    font: style::AZERET_MONO,
                                    align_y: Alignment::Center.into(),
                                    align_x: Alignment::Center.into(),
                                    ..canvas::Text::default()
                                });
                            }
                        }
                    }
                }
            });

            vec![heatmap, crosshair]
        } else {
            vec![heatmap]
        }
    }

    fn mouse_interaction(
        &self,
        interaction: &Interaction,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        match interaction {
            Interaction::Panning { .. } => mouse::Interaction::Grabbing,
            Interaction::Zoomin { .. } => mouse::Interaction::ZoomIn,
            Interaction::None | Interaction::Ruler { .. } => {
                if cursor.is_over(bounds) {
                    return mouse::Interaction::Crosshair;
                }
                mouse::Interaction::default()
            }
        }
    }
}

pub fn calculate_large_volume_threshold(symbol_str: &str, max_depth_qty: f32) -> f32 {
    let is_btc = symbol_str.to_uppercase().starts_with("BTC");
    if is_btc {
        // Benchmark large wall at 100.0 BTC.
        // If max depth is smaller, adapt to actual visible depth to preserve contrast.
        if max_depth_qty > 0.0 {
            100.0f32.min(max_depth_qty).max(0.001)
        } else {
            1.0
        }
    } else {
        (max_depth_qty * 0.70).max(0.001)
    }
}

pub fn heatmap_run_color(palette: &Extended, is_bid: bool, ratio: f32) -> (Color, f32) {
    let clamped_ratio = ratio.clamp(0.0, 1.0);

    let (base_color, highlight_color) = if is_bid {
        (palette.success.base.color, palette.success.strong.color)
    } else {
        (palette.danger.base.color, palette.danger.strong.color)
    };

    // Minimum alpha (0.18) ensures faint resting liquidity levels are immediately visible
    // and illuminated against the pitch-black background.
    // Perceptual gamma (0.70) prevents crushing low-to-mid volume orders into black.
    let alpha = (0.18 + 0.82 * clamped_ratio.powf(0.70)).min(1.0);

    let color = if clamped_ratio >= 0.70 {
        let t = ((clamped_ratio - 0.70) / 0.30).clamp(0.0, 1.0);
        lerp_color(base_color, highlight_color, t)
    } else {
        let t = (clamped_ratio / 0.70).clamp(0.0, 1.0);
        let subtle_color = lerp_color(palette.background.base.color, base_color, 0.40);
        lerp_color(subtle_color, base_color, t)
    };

    (color, alpha)
}

fn lerp_color(c1: Color, c2: Color, t: f32) -> Color {
    Color {
        r: c1.r + (c2.r - c1.r) * t,
        g: c1.g + (c2.g - c1.g) * t,
        b: c1.b + (c2.b - c1.b) * t,
        a: 1.0,
    }
}

fn depth_color(palette: &Extended, is_bid: bool, alpha: f32) -> Color {
    if is_bid {
        palette.success.strong.color.scale_alpha(alpha)
    } else {
        palette.danger.strong.color.scale_alpha(alpha)
    }
}

fn draw_volume_profile(
    frame: &mut canvas::Frame,
    region: &Rectangle,
    kind: &ProfileKind,
    palette: &Extended,
    chart: &ViewState,
    timeseries: &TimeSeries<HeatmapDataPoint>,
    area_width: f32,
) {
    let (highest, lowest) = chart.price_range(region);

    let time_range = match kind {
        ProfileKind::VisibleRange => {
            let earliest = chart.x_to_interval(region.x);
            let latest = chart.x_to_interval(region.x + region.width);
            earliest..=latest
        }
        ProfileKind::FixedWindow(datapoints) => {
            let basis_interval: u64 = match chart.basis {
                Basis::Time(interval) => interval.into(),
                Basis::Tick(_) => return,
            };

            let latest = chart
                .latest_x
                .min(chart.x_to_interval(region.x + region.width));
            let earliest = latest.saturating_sub((*datapoints as u64) * basis_interval);

            earliest..=latest
        }
    };

    let step = chart.tick_size;

    let first_tick = lowest.round_to_side_step(false, step);
    let last_tick = highest.round_to_side_step(true, step);

    let num_ticks = match Price::steps_between_inclusive(first_tick, last_tick, step) {
        Some(n) => n,
        None => return,
    };

    if num_ticks > 4096 {
        return;
    }

    let mut profile = vec![(0.0f32, 0.0f32); num_ticks];
    let mut max_aggr_volume = 0.0f32;

    timeseries.datapoints.range(time_range).for_each(|(_, dp)| {
        dp.grouped_trades
            .iter()
            .filter(|trade| trade.price >= lowest && trade.price <= highest)
            .for_each(|trade| {
                let grouped_price = trade.price.round_to_side_step(trade.is_sell, step);

                if grouped_price.units < first_tick.units || grouped_price.units > last_tick.units {
                    return;
                }

                let index = ((grouped_price.units - first_tick.units) / step.units) as usize;

                if let Some(entry) = profile.get_mut(index) {
                    if trade.is_sell {
                        entry.1 += trade.qty;
                    } else {
                        entry.0 += trade.qty;
                    }
                    max_aggr_volume = max_aggr_volume.max(entry.0 + entry.1);
                }
            });
    });

    profile
        .iter()
        .enumerate()
        .for_each(|(index, (buy_v, sell_v))| {
            if *buy_v > 0.0 || *sell_v > 0.0 {
                let price = first_tick.add_steps(index as i64, step);
                let y_position = chart.price_to_y(price);

                let next_price = price.add_steps(1, step);
                let next_y_position = chart.price_to_y(next_price);
                let bar_height = (next_y_position - y_position).abs();

                super::draw_volume_bar(
                    frame,
                    region.x,
                    y_position,
                    *buy_v,
                    *sell_v,
                    super::VolumeBarStyle {
                        max_qty: max_aggr_volume,
                        bar_length: area_width,
                        thickness: bar_height,
                        buy_color: palette.success.weak.color,
                        sell_color: palette.danger.weak.color,
                        alpha: 1.0,
                        horizontal: true,
                    },
                );
            }
        });

    if max_aggr_volume > 0.0 {
        let text_size = 9.0 / chart.scaling;
        let text_content = abbr_large_numbers(max_aggr_volume);

        let text_position = Point::new(region.x + area_width, region.y);

        frame.fill_text(canvas::Text {
            content: text_content,
            position: text_position,
            size: iced::Pixels(text_size),
            color: palette.background.base.text,
            font: style::AZERET_MONO,
            ..canvas::Text::default()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_btc_large_volume_threshold_anchor() {
        // For Bitcoin, 100.0 is the benchmark for large volume.
        let threshold = calculate_large_volume_threshold("BTCUSDT", 250.0);
        assert_eq!(threshold, 100.0);

        // When max depth is smaller (e.g. 40.0), it scales with max but never drops below 10.0
        let threshold_low = calculate_large_volume_threshold("BTCUSDT", 40.0);
        assert_eq!(threshold_low, 40.0);
    }

    #[test]
    fn test_altcoin_large_volume_threshold() {
        // For other coins, 70% of max depth triggers the large order highlight
        let threshold = calculate_large_volume_threshold("ETHUSDT", 1000.0);
        assert!((threshold - 700.0).abs() < 0.01);
    }

    #[test]
    fn test_heatmap_contrast_and_highlighting() {
        let theme = iced::Theme::Dark;
        let palette = theme.extended_palette();

        // Low volume (ratio = 0.05): clearly visible with minimum illuminated alpha and recognizable color
        let (color_low, alpha_low) = heatmap_run_color(palette, true, 0.05);
        assert!(alpha_low >= 0.18);
        assert!(color_low.g > palette.background.base.color.g);

        // High volume (ratio >= 1.0): alpha = 1.0, highlight color from palette
        let (color_high, alpha_high) = heatmap_run_color(palette, true, 1.0);
        assert_eq!(alpha_high, 1.0);
        assert_eq!(color_high, palette.success.strong.color);

        // Sell side high volume: highlight danger color from palette
        let (color_ask, alpha_ask) = heatmap_run_color(palette, false, 1.0);
        assert_eq!(alpha_ask, 1.0);
        assert_eq!(color_ask, palette.danger.strong.color);

        // Sell side low volume: illuminated and clearly above background
        let (color_ask_low, alpha_ask_low) = heatmap_run_color(palette, false, 0.05);
        assert!(alpha_ask_low >= 0.18);
        assert!(color_ask_low.r > palette.background.base.color.r);
    }
}

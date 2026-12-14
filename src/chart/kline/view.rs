use super::super::{
    Basis, Chart, Interaction, Message, PlotConstants, PlotData, PriceAxisBadge, ViewState,
};
use super::{DrawingDrag, KlineChart};
use data::chart::drawing::DrawingTool;
use data::chart::{
    indicator::{Indicator, KlineIndicator},
    kline::ClusterKind,
};
use exchange::util::{Price, PriceStep};
use iced::widget::canvas::{self, Event, Geometry};
use iced::{Element, Point, Rectangle, Renderer, Theme, Vector, mouse};
use std::ops::ControlFlow;

use super::drawings::*;
use super::overlays::*;
use super::tpo::*;

impl Chart for KlineChart {
    type IndicatorKind = KlineIndicator;

    fn y_axis_badges(&self) -> Vec<PriceAxisBadge> {
        self.y_axis_badges()
    }

    fn state(&self) -> &ViewState {
        &self.chart
    }

    fn mut_state(&mut self) -> &mut ViewState {
        &mut self.chart
    }

    fn invalidate_crosshair(&mut self) {
        self.chart.cache.clear_crosshair();
        self.indicators
            .values_mut()
            .filter_map(Option::as_mut)
            .for_each(|indi| indi.clear_crosshair_caches());
        for cache in self.script_panel_caches.values() {
            cache.clear_crosshair();
        }
    }

    fn invalidate_all(&mut self) {
        self.invalidate(None);
    }

    fn view_indicators(&'_ self, enabled: &[Self::IndicatorKind]) -> Vec<Element<'_, Message>> {
        let chart_state = self.state();
        let visible_region = chart_state.visible_region(chart_state.bounds.size());
        let (earliest, raw_latest) = chart_state.interval_range(&visible_region);
        let latest = if let Some(ref rep) = self.replay {
            if rep.active && rep.cutoff_time > 0 {
                raw_latest.min(rep.cutoff_time)
            } else {
                raw_latest
            }
        } else {
            raw_latest
        };
        if earliest > latest {
            return vec![];
        }

        let market = chart_state.ticker_info.market_type();
        let mut elements = vec![];

        // 1. Built-in panel indicators
        for selected_indicator in enabled {
            if !KlineIndicator::for_market(market).contains(selected_indicator) {
                continue;
            }
            if !selected_indicator.is_panel() {
                continue;
            }
            if *selected_indicator == KlineIndicator::RollingVwap
                && !self.config.rolling_vwap_show_panel
            {
                continue;
            }
            if *selected_indicator == KlineIndicator::Volume && !self.config.volume_show_panel {
                continue;
            }
            if *selected_indicator == KlineIndicator::Cvd && !self.config.cvd_show_panel {
                continue;
            }
            if *selected_indicator == KlineIndicator::OpenInterest
                && !self.config.open_interest_show_panel
            {
                continue;
            }
            if *selected_indicator == KlineIndicator::Vwap && !self.config.vwap_show_panel {
                continue;
            }
            if *selected_indicator == KlineIndicator::CvdDivergence
                && !self.config.cvd_divergence_show_panel
            {
                continue;
            }
            if let Some(indi) = self.indicators[*selected_indicator].as_ref() {
                elements.push(indi.element(chart_state, earliest..=latest));
            }
        }

        // 2. Scripted panel indicators
        for instance in self.indicator_instances.instances() {
            let def = instance.kind.definition();
            if instance.effective_attachment_mode()
                != data::chart::kline::indicators::IndicatorAttachmentMode::Panel
            {
                continue;
            }
            if !def.supported_markets.is_empty() && !def.supported_markets.contains(&market) {
                continue;
            }
            if let Some(cache) = self.script_panel_caches.get(&instance.id) {
                elements.push(
                    crate::chart::indicator::kline::scripted::render_scripted_panel_row(
                        chart_state,
                        cache,
                        instance,
                        &self.indicator_host,
                        &self.data_source,
                        earliest..=latest,
                    ),
                );
            }
        }

        elements
    }

    fn visible_timerange(&self) -> Option<(u64, u64)> {
        let chart = self.state();
        let region = chart.visible_region(chart.bounds.size());

        if region.width == 0.0 {
            return None;
        }

        match &chart.basis {
            Basis::Time(timeframe) => {
                let interval = timeframe.to_milliseconds();

                let (earliest, latest) = (
                    chart.x_to_interval(region.x).saturating_sub(interval / 2),
                    chart
                        .x_to_interval(region.x + region.width)
                        .saturating_add(interval / 2),
                );

                if earliest > latest {
                    return None;
                }

                Some((earliest, latest))
            }
            Basis::Tick(_) => {
                let (earliest, latest) = chart.interval_range(&region);
                if earliest > latest {
                    return None;
                }
                Some((earliest, latest))
            }
        }
    }

    fn interval_keys(&self) -> Option<Vec<u64>> {
        match &self.data_source {
            PlotData::TimeBased(_) => None,
            PlotData::TickBased(tick_aggr) => Some(
                tick_aggr
                    .datapoints
                    .iter()
                    .map(|dp| dp.kline.time)
                    .collect(),
            ),
        }
    }

    fn autoscaled_coords(&self) -> Vector {
        let chart = self.state();
        let base_x = self.base_x();
        let x_offset = if let Some(rep) = &self.replay
            && rep.active
        {
            self.chart.interval_to_x(rep.cutoff_time)
        } else {
            0.0
        };
        Vector::new(base_x - x_offset, chart.translation.y)
    }

    fn supports_fit_autoscaling(&self) -> bool {
        true
    }

    fn is_empty(&self) -> bool {
        match &self.data_source {
            PlotData::TimeBased(timeseries) => timeseries.datapoints.is_empty(),
            PlotData::TickBased(tick_aggr) => tick_aggr.datapoints.is_empty(),
        }
    }
}

impl PlotConstants for KlineChart {
    fn min_scaling(&self) -> f32 {
        self.kind.min_scaling()
    }

    fn max_scaling(&self) -> f32 {
        self.kind.max_scaling()
    }

    fn max_cell_width(&self) -> f32 {
        self.kind.max_cell_width()
    }

    fn min_cell_width(&self) -> f32 {
        self.kind.min_cell_width()
    }

    fn max_cell_height(&self) -> f32 {
        self.kind.max_cell_height()
    }

    fn min_cell_height(&self) -> f32 {
        self.kind.min_cell_height()
    }

    fn default_cell_width(&self) -> f32 {
        self.kind.default_cell_width()
    }
}

impl KlineChart {
    pub(super) fn calc_qty_scales(
        &self,
        earliest: u64,
        latest: u64,
        highest: Price,
        lowest: Price,
        step: PriceStep,
        cluster_kind: ClusterKind,
    ) -> f32 {
        if earliest > latest {
            return 0.0;
        }

        let rounded_highest = highest.round_to_side_step(false, step).add_steps(1, step);

        let rounded_lowest = lowest.round_to_side_step(true, step).add_steps(-1, step);

        let max_qty = match &self.data_source {
            PlotData::TimeBased(timeseries) => timeseries.max_qty_ts_range(
                cluster_kind,
                earliest,
                latest,
                rounded_highest,
                rounded_lowest,
            ),
            PlotData::TickBased(tick_aggr) => {
                let earliest = earliest as usize;
                let latest = latest as usize;

                tick_aggr.max_qty_idx_range(
                    cluster_kind,
                    earliest,
                    latest,
                    rounded_highest,
                    rounded_lowest,
                )
            }
        };

        if self.replay.is_some() {
            if let PlotData::TimeBased(ts) = &self.data_source {
                let sim_max = ts
                    .datapoints
                    .range(earliest..=latest)
                    .filter(|(_, dp)| dp.footprint.trades.is_empty())
                    .map(|(_, dp)| {
                        let sim = self.get_or_simulate_footprint(&dp.kline, step);
                        sim.max_qty_by(rounded_highest, rounded_lowest, |b, s| match cluster_kind {
                            ClusterKind::BidAsk | ClusterKind::Table => b.max(s),
                            ClusterKind::DeltaProfile => (b - s).abs(),
                            ClusterKind::VolumeProfile => b + s,
                        })
                    })
                    .fold(0.0_f32, f32::max);
                max_qty.max(sim_max)
            } else {
                max_qty
            }
        } else {
            max_qty
        }
    }
}

impl canvas::Program<Message> for KlineChart {
    type State = Interaction;

    fn update(
        &self,
        interaction: &mut Interaction,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        if let Some(pos) = cursor.position_in(bounds) {
            let chart = self.state();
            let frame_pos = Point::new(
                (pos.x - bounds.width / 2.0) / chart.scaling - chart.translation.x,
                (pos.y - bounds.height / 2.0) / chart.scaling - chart.translation.y,
            );
            self.drawing_state.borrow_mut().last_cursor_frame_pos = Some(frame_pos);
        }

        if let ControlFlow::Break(action) = self.handle_keyboard(interaction, event, bounds, cursor)
        {
            return action;
        }

        if let ControlFlow::Break(action) =
            self.handle_tpo_context_menu(interaction, event, bounds, cursor)
        {
            return action;
        }

        if let ControlFlow::Break(action) = self.handle_drawing_tools(event, bounds, cursor) {
            return action;
        }

        if let ControlFlow::Break(action) = self.handle_drawing_selection(event, bounds, cursor) {
            return action;
        }

        if let ControlFlow::Break(action) = self.handle_alert_drag(event, bounds, cursor) {
            return action;
        }

        super::super::canvas_interaction(self, interaction, event, bounds, cursor)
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

        let bounds_size = bounds.size();
        let palette = theme.extended_palette();

        let klines = chart.cache.main.draw(renderer, bounds_size, |frame| {
            self.draw_main_layer(frame, chart, palette, bounds);
        });

        // Dynamic layer for drawings and alerts (smooth 60fps rubberband & dragging)
        let mut dynamic_frame = canvas::Frame::new(renderer, bounds_size);
        let center = Vector::new(bounds.width / 2.0, bounds.height / 2.0);
        dynamic_frame.translate(center);
        dynamic_frame.scale(chart.scaling);
        dynamic_frame.translate(chart.translation);

        let region = chart.visible_region(bounds_size);
        let d_state = self.drawing_state.borrow();
        let selected_drawing_id = d_state.selected_drawing;
        let drag_drawing = d_state.drag.as_ref().map(|d| d.current_drawing());
        let is_magnet_active = self.config.magnet_mode ^ d_state.ctrl_pressed;
        let magnet_indicator = if is_magnet_active
            && (d_state.active_tool != DrawingTool::None
                && d_state.active_tool != DrawingTool::Brush
                || d_state.in_progress.is_some()
                || matches!(d_state.drag, Some(DrawingDrag::MovingHandle { .. })))
        {
            d_state.last_cursor_frame_pos.and_then(|pos| {
                let snapped = self.snap_point_to_candle(pos);
                let candle_x = chart.interval_to_x(snapped.0);
                let max_x_dist = (chart.cell_width * 3.0).max(40.0 / chart.scaling);
                if (pos.x - candle_x).abs() <= max_x_dist {
                    Some(Point::new(
                        candle_x,
                        chart.price_to_y(Price::from_f32(snapped.1)),
                    ))
                } else {
                    None
                }
            })
        } else {
            None
        };
        let cutoff = if let Some(ref rep) = self.replay {
            if rep.active && rep.cutoff_time > 0 {
                Some(rep.cutoff_time)
            } else {
                None
            }
        } else {
            None
        };
        draw_chart_drawings(
            &mut dynamic_frame,
            super::drawings::DrawingsRenderCtx {
                drawings: &self.drawings,
                in_progress: &d_state.in_progress,
                drag_drawing,
                chart,
                region: &region,
                selected_id: selected_drawing_id,
                magnet_indicator,
                data_source: &self.data_source,
                cutoff_time: cutoff,
                palette,
            },
        );
        draw_chart_alerts(
            &mut dynamic_frame,
            &self.alerts,
            chart,
            &region,
            &self.alert_drag_state.borrow(),
            palette,
        );
        let dynamic_geometry = dynamic_frame.into_geometry();

        let crosshair = chart.cache.crosshair.draw(renderer, bounds_size, |frame| {
            if let Some(cursor_position) = cursor.position_in(bounds) {
                let (_, rounded_aggregation) =
                    chart.draw_crosshair(frame, theme, bounds_size, cursor_position, interaction);

                draw_crosshair_tooltip(
                    &self.data_source,
                    &chart.ticker_info,
                    frame,
                    palette,
                    rounded_aggregation,
                );
            }
        });

        let mut layers = vec![klines, dynamic_geometry, crosshair];
        let menu_opt = self.tpo_cache.borrow().context_menu.clone();
        if let Some(menu) = menu_opt {
            let mut frame = canvas::Frame::new(renderer, bounds_size);
            draw_context_menu(&mut frame, &menu, cursor.position_in(bounds), palette);
            layers.push(frame.into_geometry());
        }

        layers
    }

    fn mouse_interaction(
        &self,
        interaction: &Interaction,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if self.alert_drag_state.borrow().is_some() {
            return mouse::Interaction::ResizingVertically;
        }

        if let Some(pos) = cursor.position_in(bounds) {
            let chart = self.state();

            // Hovering over any alert's '✕' close button shows pointer cursor
            let is_over_close_btn = self.alerts.iter().any(|a| {
                let alert_y = chart.price_to_y(Price::from_f32(a.target_price));
                let alert_screen_y =
                    (alert_y + chart.translation.y) * chart.scaling + bounds.height / 2.0;
                (pos.y - alert_screen_y).abs() <= 10.0
                    && pos.x >= bounds.width - 24.0
                    && pos.x <= bounds.width
            });
            if is_over_close_btn && self.drawing_state.borrow().active_tool == DrawingTool::None {
                return mouse::Interaction::Pointer;
            }

            let is_near_alert = self.alerts.iter().any(|a| {
                let alert_y = chart.price_to_y(Price::from_f32(a.target_price));
                let alert_screen_y =
                    (alert_y + chart.translation.y) * chart.scaling + bounds.height / 2.0;
                (pos.y - alert_screen_y).abs() <= 8.0
            });
            if is_near_alert && self.drawing_state.borrow().active_tool == DrawingTool::None {
                return mouse::Interaction::ResizingVertically;
            }
        }

        if self.drawing_state.borrow().active_tool != DrawingTool::None {
            return mouse::Interaction::Pointer;
        }

        if self.drawing_state.borrow().drag.is_some() {
            return mouse::Interaction::Grabbing;
        }

        match interaction {
            Interaction::Panning { .. } => mouse::Interaction::Grabbing,
            Interaction::Zoomin { .. } => mouse::Interaction::ZoomIn,
            Interaction::None | Interaction::Ruler { .. } => {
                let has_selected_drawing = self.drawing_state.borrow().selected_drawing.is_some()
                    || self.drawings.iter().any(|d| d.is_selected);
                if has_selected_drawing && cursor.is_over(bounds) {
                    mouse::Interaction::default()
                } else if cursor.is_over(bounds) {
                    mouse::Interaction::Crosshair
                } else {
                    mouse::Interaction::default()
                }
            }
        }
    }
}

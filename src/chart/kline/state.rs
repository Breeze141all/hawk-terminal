use super::super::{Action, Basis, Chart, PlotData, PriceAxisBadge};
use super::drawings::{evaluate_position_outcome, snap_to_45_degrees, snap_to_smart_magnet};
use super::{DrawingHistoryAction, KlineChart};
use crate::modal::pane::settings::study;
use data::aggr::ticks::TickAggr;
use data::aggr::time::TimeSeries;
use data::chart::Autoscale;
use data::chart::alert::{AlertStatus, PriceAlert};
use data::chart::drawing::{Drawing, DrawingKind, DrawingTool};
use data::chart::kline::ClusterScaling;
use data::chart::replay::ReplayState;
use data::chart::{
    KlineChartKind, ViewConfig,
    kline::{ClusterKind, FootprintStudy, KlineDataPoint},
};
use exchange::util::PriceStep;
use exchange::{Exchange, TickerInfo};
use iced::{Color, Point, Vector};
use std::time::Instant;

impl KlineChart {
    pub fn tick_size(&self) -> f32 {
        self.chart.tick_size.to_f32_lossy()
    }

    pub fn ticker_info(&self) -> TickerInfo {
        self.ticker_info
    }

    pub fn study_configurator(&self) -> &study::Configurator<FootprintStudy> {
        &self.study_configurator
    }

    pub fn add_drawing(&mut self, drawing: Drawing) {
        self.drawings.push(drawing);
        self.invalidate_all();
    }

    pub fn update_drawing(&mut self, drawing: Drawing) {
        if let Some(existing) = self.drawings.iter_mut().find(|d| d.id == drawing.id) {
            *existing = drawing;
            self.invalidate_all();
        }
    }

    pub fn update_or_add_drawing(&mut self, drawing: Drawing) {
        if let Some(existing) = self.drawings.iter_mut().find(|d| d.id == drawing.id) {
            *existing = drawing;
        } else {
            self.drawings.push(drawing);
        }
        self.invalidate_all();
    }

    pub fn delete_drawing(&mut self, id: uuid::Uuid) {
        self.drawings.retain(|d| d.id != id);
        {
            let mut d = self.drawing_state.borrow_mut();
            if d.selected_drawing == Some(id) {
                d.selected_drawing = None;
            }
        }
        self.invalidate_all();
    }

    pub fn update_alert_price(&mut self, id: uuid::Uuid, new_price: f32) {
        if let Some(alert) = self.alerts.iter_mut().find(|a| a.id == id) {
            alert.target_price = new_price;
            alert.last_checked_time = Some(chrono::Utc::now().timestamp_millis() as u64);
            alert.initial_price = None;
        }
        self.invalidate_all();
    }

    pub fn clear_drawings(&mut self) {
        self.drawings.retain(|d| d.is_locked);
        let sel_id = self.drawing_state.borrow().selected_drawing;
        if let Some(id) = sel_id
            && !self.drawings.iter().any(|d| d.id == id)
        {
            self.drawing_state.borrow_mut().selected_drawing = None;
        }
        self.drawing_state.borrow_mut().in_progress = None;
        self.invalidate_all();
    }

    pub fn selected_drawing(&self) -> Option<&Drawing> {
        let sel_id = self.drawing_state.borrow().selected_drawing;
        sel_id.and_then(|id| self.drawings.iter().find(|d| d.id == id))
    }

    pub fn selected_drawing_mut(&mut self) -> Option<&mut Drawing> {
        let sel_id = self.drawing_state.borrow().selected_drawing;
        sel_id.and_then(|id| self.drawings.iter_mut().find(|d| d.id == id))
    }

    pub fn set_selected_drawing(&mut self, id: Option<uuid::Uuid>) {
        self.drawing_state.borrow_mut().selected_drawing = id;
        self.invalidate_all();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn nudge_selected_drawings(
        &mut self,
        time_delta: i64,
        price_delta: f32,
    ) -> Option<(Vec<Drawing>, Vec<Drawing>)> {
        let now = Instant::now();
        let selected_unlocked: Vec<usize> = self
            .drawings
            .iter()
            .enumerate()
            .filter(|(_, d)| {
                (self.drawing_state.borrow().selected_drawing == Some(d.id) || d.is_selected)
                    && !d.is_locked
            })
            .map(|(idx, _)| idx)
            .collect();

        if selected_unlocked.is_empty() {
            return None;
        }

        let current_ids: Vec<uuid::Uuid> = selected_unlocked
            .iter()
            .map(|&idx| self.drawings[idx].id)
            .collect();

        if selected_unlocked.len() == 1 {
            let idx = selected_unlocked[0];
            let id = self.drawings[idx].id;
            let is_burst = self.last_nudge.as_ref().is_some_and(|(prev_ids, prev_t)| {
                prev_ids.len() == 1
                    && prev_ids[0] == id
                    && now.duration_since(*prev_t).as_millis() <= 500
            });
            self.last_nudge = Some((vec![id], now));

            if is_burst
                && let Some(DrawingHistoryAction::Update { old: _, new }) =
                    self.undo_stack.last_mut()
                && new.id == id
            {
                self.drawings[idx].translate(time_delta, price_delta);
                *new = self.drawings[idx].clone();
                self.redo_stack.clear();
            } else {
                let old = self.drawings[idx].clone();
                self.drawings[idx].translate(time_delta, price_delta);
                let new = self.drawings[idx].clone();
                self.push_undo(DrawingHistoryAction::Update { old, new });
            }
            let updated = self.drawings[idx].clone();
            let synced = if updated.is_synced {
                vec![updated.clone()]
            } else {
                Vec::new()
            };
            self.invalidate_all();
            Some((vec![updated], synced))
        } else {
            let is_burst = self.last_nudge.as_ref().is_some_and(|(prev_ids, prev_t)| {
                prev_ids == &current_ids && now.duration_since(*prev_t).as_millis() <= 500
            });
            self.last_nudge = Some((current_ids, now));

            if is_burst
                && let Some(DrawingHistoryAction::BatchUpdate(pairs)) = self.undo_stack.last_mut()
                && pairs.len() == selected_unlocked.len()
            {
                for &idx in &selected_unlocked {
                    self.drawings[idx].translate(time_delta, price_delta);
                }
                for (pair, &idx) in pairs.iter_mut().zip(&selected_unlocked) {
                    pair.1 = self.drawings[idx].clone();
                }
                self.redo_stack.clear();
            } else {
                let old_drawings: Vec<Drawing> = selected_unlocked
                    .iter()
                    .map(|&idx| self.drawings[idx].clone())
                    .collect();

                for &idx in &selected_unlocked {
                    self.drawings[idx].translate(time_delta, price_delta);
                }

                let new_drawings: Vec<Drawing> = selected_unlocked
                    .iter()
                    .map(|&idx| self.drawings[idx].clone())
                    .collect();

                let pairs: Vec<(Drawing, Drawing)> = old_drawings
                    .into_iter()
                    .zip(new_drawings.iter().cloned())
                    .collect();

                self.push_undo(DrawingHistoryAction::BatchUpdate(pairs));
            }

            let new_drawings: Vec<Drawing> = selected_unlocked
                .iter()
                .map(|&idx| self.drawings[idx].clone())
                .collect();

            let synced: Vec<Drawing> = new_drawings
                .iter()
                .filter(|d| d.is_synced)
                .cloned()
                .collect();

            self.invalidate_all();
            Some((new_drawings, synced))
        }
    }

    pub fn push_undo(&mut self, action: DrawingHistoryAction) {
        const MAX_UNDO_STACK: usize = 100;
        if self.undo_stack.len() >= MAX_UNDO_STACK {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(action);
        self.redo_stack.clear();
    }

    pub fn undo(&mut self) -> Option<DrawingHistoryAction> {
        let action = self.undo_stack.pop()?;
        match &action {
            DrawingHistoryAction::Add(d) => {
                self.drawings.retain(|existing| existing.id != d.id);
                if self.drawing_state.borrow().selected_drawing == Some(d.id) {
                    self.drawing_state.borrow_mut().selected_drawing = None;
                }
            }
            DrawingHistoryAction::Delete(d) => {
                if !self.drawings.iter().any(|existing| existing.id == d.id) {
                    self.drawings.push(d.clone());
                }
                self.drawing_state.borrow_mut().selected_drawing = Some(d.id);
            }
            DrawingHistoryAction::Update { old, .. } => {
                if let Some(existing) = self.drawings.iter_mut().find(|d| d.id == old.id) {
                    *existing = old.clone();
                } else {
                    self.drawings.push(old.clone());
                }
                self.drawing_state.borrow_mut().selected_drawing = Some(old.id);
            }
            DrawingHistoryAction::BatchUpdate(pairs) => {
                for (old, _) in pairs {
                    if let Some(existing) = self.drawings.iter_mut().find(|d| d.id == old.id) {
                        *existing = old.clone();
                    } else {
                        self.drawings.push(old.clone());
                    }
                }
            }
            DrawingHistoryAction::Clear(drawings) => {
                for d in drawings {
                    if !self.drawings.iter().any(|existing| existing.id == d.id) {
                        self.drawings.push(d.clone());
                    }
                }
            }
        }
        self.redo_stack.push(action.clone());
        self.invalidate_all();
        Some(action)
    }

    pub fn redo(&mut self) -> Option<DrawingHistoryAction> {
        let action = self.redo_stack.pop()?;
        match &action {
            DrawingHistoryAction::Add(d) => {
                if !self.drawings.iter().any(|existing| existing.id == d.id) {
                    self.drawings.push(d.clone());
                }
                self.drawing_state.borrow_mut().selected_drawing = Some(d.id);
            }
            DrawingHistoryAction::Delete(d) => {
                self.drawings.retain(|existing| existing.id != d.id);
                if self.drawing_state.borrow().selected_drawing == Some(d.id) {
                    self.drawing_state.borrow_mut().selected_drawing = None;
                }
            }
            DrawingHistoryAction::Update { new, .. } => {
                if let Some(existing) = self.drawings.iter_mut().find(|d| d.id == new.id) {
                    *existing = new.clone();
                } else {
                    self.drawings.push(new.clone());
                }
                self.drawing_state.borrow_mut().selected_drawing = Some(new.id);
            }
            DrawingHistoryAction::BatchUpdate(pairs) => {
                for (_, new) in pairs {
                    if let Some(existing) = self.drawings.iter_mut().find(|d| d.id == new.id) {
                        *existing = new.clone();
                    } else {
                        self.drawings.push(new.clone());
                    }
                }
            }
            DrawingHistoryAction::Clear(drawings) => {
                let ids: Vec<_> = drawings.iter().map(|d| d.id).collect();
                self.drawings.retain(|d| !ids.contains(&d.id));
                if let Some(sel_id) = self.drawing_state.borrow().selected_drawing
                    && ids.contains(&sel_id)
                {
                    self.drawing_state.borrow_mut().selected_drawing = None;
                }
            }
        }
        self.undo_stack.push(action.clone());
        self.invalidate_all();
        Some(action)
    }

    pub fn find_target_position(&self) -> Option<data::journal::PositionAutofill> {
        let d_state = self.drawing_state.borrow();

        // 1. Dragging handle or drawing of a Position
        if let Some(ref drag) = d_state.drag
            && let Some(autofill) = self.position_drawing_to_autofill(drag.current_drawing())
        {
            return Some(autofill);
        }

        // 2. Currently in-progress drawing of a Position
        if let Some(ref in_prog) = d_state.in_progress
            && let Some(autofill) = self.position_drawing_to_autofill(in_prog)
        {
            return Some(autofill);
        }

        // 3. Selected drawing by UUID or is_selected flag
        if let Some(selected_id) = d_state.selected_drawing
            && let Some(d) = self.drawings.iter().find(|d| d.id == selected_id)
            && let Some(autofill) = self.position_drawing_to_autofill(d)
        {
            return Some(autofill);
        }
        if let Some(d) = self.drawings.iter().find(|d| d.is_selected)
            && let Some(autofill) = self.position_drawing_to_autofill(d)
        {
            return Some(autofill);
        }

        // 4. Most recent Position in chart drawings
        for d in self.drawings.iter().rev() {
            if let Some(autofill) = self.position_drawing_to_autofill(d) {
                return Some(autofill);
            }
        }

        None
    }

    fn position_drawing_to_autofill(
        &self,
        drawing: &Drawing,
    ) -> Option<data::journal::PositionAutofill> {
        if let DrawingKind::Position {
            entry,
            stop_price,
            target_price,
            is_long,
            end_time,
            ..
        } = &drawing.kind
        {
            let side = if *is_long {
                data::journal::TradeSide::Long
            } else {
                data::journal::TradeSide::Short
            };
            let ticker = self.ticker_info.ticker.to_string();
            let exchange = self.ticker_info.ticker.exchange.to_string();

            let default_interval = match &self.data_source {
                PlotData::TimeBased(ts) => ts.interval.to_milliseconds().max(60_000),
                PlotData::TickBased(_) => 1,
            };
            let end_time_val = end_time.unwrap_or(entry.0 + default_interval * 25);
            let cutoff = if let Some(ref rep) = self.replay {
                if rep.active && rep.cutoff_time > 0 {
                    Some(rep.cutoff_time)
                } else {
                    None
                }
            } else {
                None
            };
            let outcome = evaluate_position_outcome(
                &self.data_source,
                entry.0,
                entry.1,
                *target_price,
                *stop_price,
                *is_long,
                end_time_val,
                cutoff,
            );

            let (exit_price, timestamp_close) = if outcome.is_closed {
                (Some(outcome.exit_price as f64), Some(outcome.exit_time))
            } else {
                (None, None)
            };

            Some(
                data::journal::PositionAutofill::new(
                    ticker,
                    exchange,
                    side,
                    entry.1 as f64,
                    *stop_price as f64,
                    *target_price as f64,
                    entry.0,
                )
                .with_outcome(
                    timestamp_close,
                    exit_price,
                    outcome.is_closed,
                    Some(drawing.id),
                ),
            )
        } else {
            None
        }
    }

    pub fn update_selected_drawing_color(&mut self, color: [f32; 4]) {
        if let Some(d) = self.selected_drawing_mut() {
            d.color = color;
            self.invalidate_all();
        }
    }

    pub fn update_selected_position_profit_color(&mut self, color: Option<[f32; 4]>) {
        if let Some(d) = self.selected_drawing_mut() {
            d.set_position_profit_color(color);
            self.invalidate_all();
        }
    }

    pub fn update_selected_position_stop_color(&mut self, color: Option<[f32; 4]>) {
        if let Some(d) = self.selected_drawing_mut() {
            d.set_position_stop_color(color);
            self.invalidate_all();
        }
    }

    pub fn update_selected_position_entry_color(&mut self, color: [f32; 4]) {
        if let Some(d) = self.selected_drawing_mut() {
            d.set_position_entry_color(color);
            self.invalidate_all();
        }
    }

    pub fn toggle_selected_position_price_path(&mut self) {
        if let Some(d) = self.selected_drawing_mut() {
            let current = d.position_style().show_price_path;
            d.set_position_show_price_path(!current);
            self.invalidate_all();
        }
    }

    pub fn update_selected_drawing_width(&mut self, width: f32) {
        if let Some(d) = self.selected_drawing_mut() {
            d.width = width;
            self.invalidate_all();
        }
    }

    pub fn apply_template_to_selected(&mut self, template: &data::chart::drawing::DrawingTemplate) {
        if let Some(d) = self.selected_drawing_mut() {
            d.apply_template(template);
            self.invalidate_all();
        }
    }

    pub fn toggle_selected_drawing_lock(&mut self) {
        if let Some(d) = self.selected_drawing_mut() {
            d.is_locked = !d.is_locked;
            self.invalidate_all();
        }
    }

    pub fn toggle_selected_drawing_sync(&mut self, current_pane_id: uuid::Uuid) {
        if let Some(d) = self.selected_drawing_mut() {
            d.is_synced = !d.is_synced;
            if d.pane_id.is_none() {
                d.pane_id = Some(current_pane_id);
            }
            self.invalidate_all();
        }
    }

    pub fn y_axis_badges(&self) -> Vec<PriceAxisBadge> {
        let mut badges = Vec::new();
        let d_state = self.drawing_state.borrow();

        // 1. Dragging position: uses live dragged coordinates
        let mut dragged_id = None;
        if let Some(ref drag) = d_state.drag {
            let current = drag.current_drawing();
            if let DrawingKind::Position {
                entry,
                target_price,
                stop_price,
                ..
            } = &current.kind
            {
                dragged_id = Some(current.id);
                let style = current.position_style();
                let tp_color = match style.profit_color {
                    Some(c) => {
                        crate::chart::scale::BadgeColor::Explicit(Color::from_rgb(c[0], c[1], c[2]))
                    }
                    None => crate::chart::scale::BadgeColor::ThemeProfit,
                };
                let sl_color = match style.stop_color {
                    Some(c) => {
                        crate::chart::scale::BadgeColor::Explicit(Color::from_rgb(c[0], c[1], c[2]))
                    }
                    None => crate::chart::scale::BadgeColor::ThemeStop,
                };
                let entry_color = Color::from_rgb(
                    style.entry_color[0],
                    style.entry_color[1],
                    style.entry_color[2],
                );

                badges.push(PriceAxisBadge {
                    price: *target_price,
                    background_color: tp_color,
                    text_color: Color::WHITE,
                });
                badges.push(PriceAxisBadge {
                    price: *stop_price,
                    background_color: sl_color,
                    text_color: Color::WHITE,
                });
                badges.push(PriceAxisBadge {
                    price: entry.1,
                    background_color: entry_color.into(),
                    text_color: Color::WHITE,
                });
            }
        }

        // 2. In-progress position drawing
        if let Some(ref in_prog) = d_state.in_progress
            && let DrawingKind::Position {
                entry,
                target_price,
                stop_price,
                ..
            } = &in_prog.kind
        {
            let style = in_prog.position_style();
            let tp_color = match style.profit_color {
                Some(c) => {
                    crate::chart::scale::BadgeColor::Explicit(Color::from_rgb(c[0], c[1], c[2]))
                }
                None => crate::chart::scale::BadgeColor::ThemeProfit,
            };
            let sl_color = match style.stop_color {
                Some(c) => {
                    crate::chart::scale::BadgeColor::Explicit(Color::from_rgb(c[0], c[1], c[2]))
                }
                None => crate::chart::scale::BadgeColor::ThemeStop,
            };
            let entry_color = Color::from_rgb(
                style.entry_color[0],
                style.entry_color[1],
                style.entry_color[2],
            );

            badges.push(PriceAxisBadge {
                price: *target_price,
                background_color: tp_color,
                text_color: Color::WHITE,
            });
            badges.push(PriceAxisBadge {
                price: *stop_price,
                background_color: sl_color,
                text_color: Color::WHITE,
            });
            badges.push(PriceAxisBadge {
                price: entry.1,
                background_color: entry_color.into(),
                text_color: Color::WHITE,
            });
        }

        // 3. All position drawings in self.drawings (skipping the one currently being dragged)
        for d in &self.drawings {
            if Some(d.id) == dragged_id {
                continue;
            }
            if let DrawingKind::Position {
                entry,
                target_price,
                stop_price,
                ..
            } = &d.kind
            {
                let style = d.position_style();
                let tp_color = match style.profit_color {
                    Some(c) => {
                        crate::chart::scale::BadgeColor::Explicit(Color::from_rgb(c[0], c[1], c[2]))
                    }
                    None => crate::chart::scale::BadgeColor::ThemeProfit,
                };
                let sl_color = match style.stop_color {
                    Some(c) => {
                        crate::chart::scale::BadgeColor::Explicit(Color::from_rgb(c[0], c[1], c[2]))
                    }
                    None => crate::chart::scale::BadgeColor::ThemeStop,
                };
                let entry_color = Color::from_rgb(
                    style.entry_color[0],
                    style.entry_color[1],
                    style.entry_color[2],
                );

                badges.push(PriceAxisBadge {
                    price: *target_price,
                    background_color: tp_color,
                    text_color: Color::WHITE,
                });
                badges.push(PriceAxisBadge {
                    price: *stop_price,
                    background_color: sl_color,
                    text_color: Color::WHITE,
                });
                badges.push(PriceAxisBadge {
                    price: entry.1,
                    background_color: entry_color.into(),
                    text_color: Color::WHITE,
                });
            }
        }

        badges
    }

    pub fn set_active_drawing_tool(&mut self, tool: DrawingTool) {
        {
            let mut d = self.drawing_state.borrow_mut();
            d.active_tool = tool;
            d.in_progress = None;
            d.start_point = None;
            d.shift_pressed = false;
            d.ctrl_pressed = false;
            d.last_cursor_frame_pos = None;
        }
        self.invalidate_all();
    }

    pub fn active_drawing_tool(&self) -> DrawingTool {
        self.drawing_state.borrow().active_tool
    }

    pub fn toggle_magnet_mode(&mut self) {
        self.config.magnet_mode = !self.config.magnet_mode;
        self.invalidate_all();
    }

    pub fn is_magnet_active(&self) -> bool {
        self.config.magnet_mode ^ self.drawing_state.borrow().ctrl_pressed
    }

    pub(crate) fn snap_point_to_candle(&self, frame_pos: Point) -> (u64, f32) {
        snap_to_smart_magnet(&self.data_source, self.state(), frame_pos)
    }

    pub(crate) fn apply_handle_movement(
        &self,
        handle_idx: usize,
        initial_drawing: &Drawing,
        current_drawing: &mut Drawing,
        frame_pos: Point,
        shift: bool,
        is_magnet_active: bool,
    ) {
        let chart = self.state();
        let time = chart.x_to_interval(frame_pos.x);
        let price = chart.y_to_price(frame_pos.y).to_f32();
        let snapped = if is_magnet_active {
            self.snap_point_to_candle(frame_pos)
        } else {
            (time, price)
        };

        *current_drawing = initial_drawing.clone();
        match &mut current_drawing.kind {
            DrawingKind::HorizontalLine { price: p } => *p = snapped.1,
            DrawingKind::Trendline { p1, p2 } => {
                if handle_idx == 0 {
                    *p1 = if shift {
                        snap_to_45_degrees(*p2, frame_pos, chart)
                    } else {
                        snapped
                    };
                } else {
                    *p2 = if shift {
                        snap_to_45_degrees(*p1, frame_pos, chart)
                    } else {
                        snapped
                    };
                }
            }
            DrawingKind::Rectangle { p1, p2 } => match handle_idx {
                0 => *p1 = snapped,
                1 => p1.1 = snapped.1,
                2 => {
                    p2.0 = snapped.0;
                    p1.1 = snapped.1;
                }
                3 => p2.0 = snapped.0,
                4 => *p2 = snapped,
                5 => p2.1 = snapped.1,
                6 => {
                    p1.0 = snapped.0;
                    p2.1 = snapped.1;
                }
                7 => p1.0 = snapped.0,
                _ => {}
            },
            DrawingKind::Path { points } => {
                let anchor = if handle_idx > 0 {
                    points.get(handle_idx - 1).copied()
                } else if points.len() > 1 {
                    points.get(1).copied()
                } else {
                    None
                };
                if let Some(pt) = points.get_mut(handle_idx) {
                    *pt = if shift && let Some(anc) = anchor {
                        snap_to_45_degrees(anc, frame_pos, chart)
                    } else {
                        snapped
                    };
                }
            }
            DrawingKind::Brush { .. } => {}
            DrawingKind::Position {
                entry,
                target_price,
                stop_price,
                end_time,
                ..
            } => match handle_idx {
                0 => {
                    let min_interval = match &self.data_source {
                        PlotData::TimeBased(ts) => ts.interval.to_milliseconds().max(60_000),
                        PlotData::TickBased(_) => 1,
                    };
                    let et = end_time.unwrap_or(entry.0 + min_interval * 25);
                    entry.0 = snapped.0.min(et.saturating_sub(min_interval));
                    entry.1 = snapped.1;
                    *end_time = Some(et);
                }
                1 => *target_price = snapped.1,
                2 => *stop_price = snapped.1,
                3 => {
                    let min_interval = match &self.data_source {
                        PlotData::TimeBased(ts) => ts.interval.to_milliseconds().max(60_000),
                        PlotData::TickBased(_) => 1,
                    };
                    let target_time = if is_magnet_active {
                        if time > chart.latest_x {
                            let diff = time - chart.latest_x;
                            let candles = (diff as f64 / min_interval as f64).round() as u64;
                            chart.latest_x + candles * min_interval
                        } else {
                            snapped.0
                        }
                    } else {
                        time
                    };
                    *end_time = Some(target_time.max(entry.0 + min_interval));
                }
                _ => {}
            },
        }
    }

    pub fn add_alert(&mut self, alert: PriceAlert) {
        self.alerts.push(alert);
        self.invalidate_all();
    }

    pub fn remove_alert(&mut self, id: uuid::Uuid) {
        self.alerts.retain(|a| a.id != id);
        self.invalidate_all();
    }

    pub fn toggle_alert(&mut self, id: uuid::Uuid) {
        if let Some(alert) = self.alerts.iter_mut().find(|a| a.id == id) {
            let now = chrono::Utc::now().timestamp_millis() as u64;
            alert.status = match alert.status {
                AlertStatus::Active => AlertStatus::Muted,
                AlertStatus::Muted | AlertStatus::Triggered => {
                    alert.triggered_at = None;
                    alert.last_checked_time = Some(now);
                    alert.initial_price = None;
                    AlertStatus::Active
                }
            };
        }
        self.invalidate_all();
    }

    pub fn toggle_replay(&mut self) {
        if self.replay.is_some() {
            self.replay = None;
        } else {
            let cutoff = match &self.data_source {
                PlotData::TimeBased(ts) => ts.latest_timestamp().unwrap_or(0),
                PlotData::TickBased(_) => 0,
            };
            self.replay = Some(ReplayState::new(cutoff));
        }
        self.tpo_cache.borrow_mut().sessions.clear();
        self.recalculate_scripted_indicators_replay();
        self.invalidate_all();
    }

    pub fn is_replay_active(&self) -> bool {
        self.replay.as_ref().is_some_and(|r| r.active)
    }

    pub fn replay_state(&self) -> Option<&ReplayState> {
        self.replay.as_ref()
    }

    pub fn auto_scroll_to_replay_cutoff(&mut self) {
        if let Some(rep) = &self.replay
            && rep.active
        {
            let cutoff = rep.cutoff_time;
            if self.chart.scaling > f32::EPSILON && self.chart.bounds.width > f32::EPSILON {
                let base_x = self.base_x();
                let x_offset = self.chart.interval_to_x(cutoff);
                self.chart.translation.x = base_x - x_offset;
            }
        }
    }

    pub fn on_user_pan(&mut self, translation: Vector) {
        self.is_user_panning = true;
        if let Some((active, cutoff)) = self.replay.as_ref().map(|r| (r.active, r.cutoff_time))
            && active
        {
            let target_x = self.base_x() - self.chart.interval_to_x(cutoff);
            let threshold = (self.chart.cell_width * 2.5).max(50.0);
            if let Some(ref mut rep) = self.replay {
                rep.auto_scroll = (translation.x - target_x).abs() <= threshold;
            }
        }
    }

    pub fn on_pan_released(&mut self) {
        self.is_user_panning = false;
        let mut should_snap = false;
        if let Some((active, cutoff)) = self.replay.as_ref().map(|r| (r.active, r.cutoff_time))
            && active
        {
            let target_x = self.base_x() - self.chart.interval_to_x(cutoff);
            let threshold = (self.chart.cell_width * 2.5).max(50.0);
            if (self.chart.translation.x - target_x).abs() <= threshold {
                if let Some(ref mut rep) = self.replay {
                    rep.auto_scroll = true;
                }
                should_snap = true;
            }
        }
        if should_snap {
            self.auto_scroll_to_replay_cutoff();
            self.invalidate_all();
        }
    }

    pub fn replay_play_pause(&mut self) {
        if let Some(ref mut rep) = self.replay {
            rep.is_playing = !rep.is_playing;
            if rep.is_playing {
                self.last_tick = Instant::now();
                rep.auto_scroll = true;
            }
        }
        if self.replay.as_ref().is_some_and(|r| r.is_playing) {
            self.auto_scroll_to_replay_cutoff();
        }
        self.invalidate_all();
    }

    pub fn replay_step_forward(&mut self) {
        if let Some(ref mut rep) = self.replay {
            let step = match self.chart.basis {
                Basis::Time(tf) => tf.to_milliseconds(),
                Basis::Tick(_) => 10,
            };
            let max_t = match &self.data_source {
                PlotData::TimeBased(ts) => ts.latest_timestamp().unwrap_or(u64::MAX),
                PlotData::TickBased(_) => u64::MAX,
            };
            rep.cutoff_time = rep.cutoff_time.saturating_add(step).min(max_t);
            if rep.auto_scroll {
                self.auto_scroll_to_replay_cutoff();
            }
        }
        self.recalculate_scripted_indicators_replay();
        self.invalidate_all();
    }

    pub fn replay_step_backward(&mut self) {
        if let Some(ref mut rep) = self.replay {
            let step = match self.chart.basis {
                Basis::Time(tf) => tf.to_milliseconds(),
                Basis::Tick(_) => 10,
            };
            let min_t = match &self.data_source {
                PlotData::TimeBased(ts) => ts.timerange().0,
                PlotData::TickBased(_) => 0,
            };
            rep.cutoff_time = rep.cutoff_time.saturating_sub(step).max(min_t);
            if rep.auto_scroll {
                self.auto_scroll_to_replay_cutoff();
            }
        }
        self.recalculate_scripted_indicators_replay();
        self.invalidate_all();
    }

    pub fn replay_set_speed(&mut self, speed_ms: u64) {
        if let Some(ref mut rep) = self.replay {
            rep.speed_ms = speed_ms;
        }
    }

    pub fn replay_set_cutoff(&mut self, cutoff: u64) {
        if let Some(ref mut rep) = self.replay {
            rep.cutoff_time = cutoff;
            rep.auto_scroll = true;
        } else {
            self.replay = Some(ReplayState::new(cutoff));
        }
        self.auto_scroll_to_replay_cutoff();
        self.tpo_cache.borrow_mut().sessions.clear();
        self.recalculate_scripted_indicators_replay();
        self.invalidate_all();
    }

    pub fn scroll_to_timestamp(&mut self, timestamp: u64) {
        if self.chart.scaling > f32::EPSILON && self.chart.bounds.width > f32::EPSILON {
            let base_x = self.base_x();
            let x_offset = self.chart.interval_to_x(timestamp);
            self.chart.translation.x = base_x - x_offset;
        }
        if let Some(ref mut rep) = self.replay {
            rep.auto_scroll = true;
        }
        self.chart.layout.autoscale = Some(Autoscale::FitToVisible);
        self.invalidate_all();
    }

    pub fn replay_set_cutoff_and_jump(&mut self, cutoff: u64) {
        if let Some(ref mut rep) = self.replay {
            rep.cutoff_time = cutoff;
            rep.is_playing = false;
            rep.auto_scroll = true;
        } else {
            self.replay = Some(ReplayState::new(cutoff));
        }
        self.tpo_cache.borrow_mut().sessions.clear();
        self.recalculate_scripted_indicators_replay();
        self.scroll_to_timestamp(cutoff);
    }

    pub fn find_closest_bar_at_or_before(&self, timestamp: u64) -> Option<u64> {
        match &self.data_source {
            PlotData::TimeBased(ts) => {
                let timeframe_ms = ts.interval.to_milliseconds();
                if let Some((&k, _)) = ts.datapoints.range(..=timestamp).next_back()
                    && timestamp.saturating_sub(k) <= 5 * timeframe_ms
                {
                    return Some(k);
                }
                None
            }
            PlotData::TickBased(tick_aggr) => tick_aggr
                .datapoints
                .iter()
                .rfind(|dp| dp.kline.time <= timestamp)
                .map(|dp| dp.kline.time),
        }
    }

    pub fn replay_pick_random_bar(&mut self) -> Option<u64> {
        let timestamp = match &self.data_source {
            PlotData::TimeBased(ts) => {
                let total = ts.datapoints.len();
                if total == 0 {
                    return None;
                }
                let timeframe_ms = ts.interval.to_milliseconds().max(60_000);
                let (_kline_earliest, kline_latest) = ts.timerange();
                let min_ts: u64 = 1_609_459_200_000; // 2021-01-01 00:00:00 UTC
                let now_ts = chrono::Utc::now().timestamp_millis() as u64;
                let max_ts = now_ts.saturating_sub(3 * 24 * 3600 * 1000);

                if kline_latest >= min_ts && max_ts > min_ts {
                    // Pick random timestamp across historical years (2021 to 3 days ago)
                    let span = max_ts.saturating_sub(min_ts).max(timeframe_ms);
                    let rand_bytes = uuid::Uuid::new_v4();
                    let rand_val = u128::from_le_bytes(*rand_bytes.as_bytes());
                    let offset = (rand_val % (span as u128)) as u64;
                    let raw_ts = min_ts + offset;
                    (raw_ts / timeframe_ms) * timeframe_ms
                } else {
                    // Fallback / mock data in unit tests
                    let (start_idx, end_idx) = if total > 40 {
                        (15, total.saturating_sub(15))
                    } else if total > 2 {
                        (0, total - 1)
                    } else {
                        (0, total)
                    };
                    let span = end_idx.saturating_sub(start_idx).max(1);
                    let rand_bytes = uuid::Uuid::new_v4();
                    let rand_val = u128::from_le_bytes(*rand_bytes.as_bytes());
                    let offset = (rand_val % (span as u128)) as usize;
                    let target_idx = start_idx + offset;
                    ts.datapoints.keys().nth(target_idx).copied()?
                }
            }
            PlotData::TickBased(tick_aggr) => {
                let total = tick_aggr.datapoints.len();
                if total == 0 {
                    return None;
                }
                let (start_idx, end_idx) = if total > 40 {
                    (15, total.saturating_sub(15))
                } else if total > 2 {
                    (0, total - 1)
                } else {
                    (0, total)
                };
                let span = end_idx.saturating_sub(start_idx).max(1);
                let rand_bytes = uuid::Uuid::new_v4();
                let rand_val = u128::from_le_bytes(*rand_bytes.as_bytes());
                let offset = (rand_val % (span as u128)) as usize;
                let target_idx = start_idx + offset;
                tick_aggr
                    .datapoints
                    .get(target_idx)
                    .map(|dp| dp.kline.time)?
            }
        };

        self.replay_set_cutoff_and_jump(timestamp);
        Some(timestamp)
    }

    pub fn check_price_alerts(&mut self, prev_price: f32, current_price: f32) -> Vec<PriceAlert> {
        self.check_price_alerts_range(
            prev_price,
            prev_price.min(current_price),
            prev_price.max(current_price),
            current_price,
        )
    }

    pub fn check_price_alerts_range(
        &mut self,
        prev_price: f32,
        low: f32,
        high: f32,
        current_price: f32,
    ) -> Vec<PriceAlert> {
        let mut triggered = Vec::new();
        let now = chrono::Utc::now().timestamp_millis() as u64;
        for alert in &mut self.alerts {
            if alert.check_range_trigger(prev_price, low, high, current_price) {
                alert.status = AlertStatus::Triggered;
                alert.triggered_at = Some(now);
                triggered.push(alert.clone());
            }
        }
        if !triggered.is_empty() {
            self.invalidate_all();
        }
        triggered
    }

    pub fn update_study_configurator(&mut self, message: study::Message<FootprintStudy>) {
        let KlineChartKind::Footprint {
            ref mut studies, ..
        } = self.kind
        else {
            return;
        };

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

    pub fn chart_layout(&self) -> ViewConfig {
        self.chart.layout()
    }

    pub fn set_cluster_kind(&mut self, new_kind: ClusterKind) {
        if let KlineChartKind::Footprint {
            ref mut clusters, ..
        } = self.kind
        {
            *clusters = new_kind;
        }

        self.invalidate(None);
    }

    pub fn set_cluster_scaling(&mut self, new_scaling: ClusterScaling) {
        if let KlineChartKind::Footprint {
            ref mut scaling, ..
        } = self.kind
        {
            *scaling = new_scaling;
        }

        self.invalidate(None);
    }

    pub fn set_footprint_show_bottom_volume(&mut self, show: bool) {
        if let KlineChartKind::Footprint {
            ref mut show_bottom_volume,
            ..
        } = self.kind
        {
            *show_bottom_volume = show;
        }

        self.invalidate(None);
    }

    pub fn is_aggregate_footprint(&self) -> bool {
        match &self.kind {
            KlineChartKind::Footprint { aggregate, .. } => *aggregate,
            _ => false,
        }
    }

    pub fn reload_footprint_after_aggregate_change(&mut self) {
        self.raw_trades.clear();
        self.ensure_today_trades_loaded();
        self.tpo_cache.borrow_mut().clear();

        match self.data_source {
            PlotData::TimeBased(ref mut timeseries) => {
                for dp in timeseries.datapoints.values_mut() {
                    dp.clear_trades();
                    dp.trades_fetched = false;
                }
                if !self.raw_trades.is_empty() {
                    timeseries.insert_trades_existing_buckets(&self.raw_trades);
                }
            }
            PlotData::TickBased(ref mut tick_aggr) => {
                let interval = tick_aggr.interval;
                let step = self.chart.tick_size;
                *tick_aggr = TickAggr::new(interval, step, &self.raw_trades);
            }
        }

        self.reset_request_handler();
        self.invalidate(Some(std::time::Instant::now()));
    }

    pub fn set_footprint_aggregate(&mut self, aggregate: bool) {
        let changed = if let KlineChartKind::Footprint {
            aggregate: ref mut agg,
            ..
        } = self.kind
        {
            if *agg != aggregate {
                *agg = aggregate;
                true
            } else {
                false
            }
        } else {
            false
        };

        if changed {
            self.reload_footprint_after_aggregate_change();
        } else {
            self.invalidate(None);
        }
    }

    pub fn set_footprint_aggregate_exchange(&mut self, ex: Exchange, enabled: bool) {
        let changed = if let KlineChartKind::Footprint {
            ref mut aggregate_exchanges,
            ..
        } = self.kind
        {
            if enabled {
                if !aggregate_exchanges.contains(&ex) {
                    aggregate_exchanges.push(ex);
                    true
                } else {
                    false
                }
            } else {
                let prev_len = aggregate_exchanges.len();
                aggregate_exchanges.retain(|&e| e != ex);
                prev_len != aggregate_exchanges.len()
            }
        } else {
            false
        };

        if changed {
            self.reload_footprint_after_aggregate_change();
        } else {
            self.invalidate(None);
        }
    }

    pub fn set_tpo_kind(&mut self, new_kind: KlineChartKind) {
        if matches!(new_kind, KlineChartKind::Tpo { .. }) {
            self.kind = new_kind;
            self.tpo_cache.borrow_mut().clear();
            self.invalidate(None);
        }
    }

    pub fn merge_tpo_sessions(&mut self, s1: i64, s2: i64) {
        if let KlineChartKind::Tpo { clusters, .. } = &mut self.kind {
            data::chart::tpo::merge_adjacent_clusters(clusters, s1, s2);
            self.tpo_cache.borrow_mut().clear();
            self.invalidate(None);
        }
    }

    pub fn split_tpo_cluster(&mut self, s: i64) {
        if let KlineChartKind::Tpo { clusters, .. } = &mut self.kind {
            data::chart::tpo::split_cluster(clusters, s);
            self.tpo_cache.borrow_mut().clear();
            self.invalidate(None);
        }
    }

    pub fn toggle_split_brackets(&mut self, session_start: i64) {
        if let KlineChartKind::Tpo { split_sessions, .. } = &mut self.kind {
            if let Some(pos) = split_sessions.iter().position(|&s| s == session_start) {
                split_sessions.remove(pos);
            } else {
                split_sessions.push(session_start);
            }
            self.tpo_cache.borrow_mut().clear();
            self.invalidate(None);
        }
    }

    pub fn basis(&self) -> Basis {
        self.chart.basis
    }

    fn ensure_today_trades_loaded(&mut self) {
        let today = chrono::Utc::now().date_naive();
        let day_start = today
            .and_hms_opt(0, 0, 0)
            .map(|dt| dt.and_utc().timestamp_millis() as u64)
            .unwrap_or(0);

        let needs_reload = self.raw_trades.is_empty()
            || self
                .raw_trades
                .first()
                .is_some_and(|t| t.time > day_start + 60_000);

        if needs_reload {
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
            if let Some(disk_trades) = exchange::trades::cache::load_intraday_trades_from_cache(
                &trades_data_path,
                &self.ticker_info,
                today,
            ) && !disk_trades.is_empty()
            {
                let mut merged = std::mem::take(&mut self.raw_trades);
                merged.extend(disk_trades);
                merged.sort_by_key(|t| t.time);
                merged.dedup_by(|a, b| {
                    a.time == b.time && a.price == b.price && (a.qty - b.qty).abs() < 1e-5
                });
                self.raw_trades = merged;
            }
        }
    }

    pub fn change_tick_size(&mut self, new_tick_size: f32) {
        self.ensure_today_trades_loaded();
        self.tpo_cache.borrow_mut().clear();
        self.simulated_footprint_cache.borrow_mut().clear();
        let chart = self.mut_state();

        let step = PriceStep::from_f32(new_tick_size);

        chart.cell_height *= new_tick_size / chart.tick_size.to_f32_lossy();
        chart.tick_size = step;

        match self.data_source {
            PlotData::TickBased(ref mut tick_aggr) => {
                tick_aggr.change_tick_size(new_tick_size, &self.raw_trades);
            }
            PlotData::TimeBased(ref mut timeseries) => {
                timeseries.change_tick_size(new_tick_size, &self.raw_trades);
            }
        }

        self.indicators
            .values_mut()
            .filter_map(Option::as_mut)
            .for_each(|indi| indi.on_ticksize_change(&self.data_source));

        self.reset_request_handler();
        self.invalidate(None);
    }

    pub fn set_basis(&mut self, new_basis: Basis) -> Option<Action> {
        self.ensure_today_trades_loaded();
        self.tpo_cache.borrow_mut().clear();
        self.simulated_footprint_cache.borrow_mut().clear();
        self.chart.last_price = None;
        self.chart.latest_x = 0;
        self.chart.basis = new_basis;

        match new_basis {
            Basis::Time(interval) => {
                let step = self.chart.tick_size;
                let timeseries = TimeSeries::<KlineDataPoint>::new(interval, step, &[])
                    .with_exchange(self.ticker_info.exchange())
                    .with_trades(&self.raw_trades);
                self.data_source = PlotData::TimeBased(timeseries);
            }
            Basis::Tick(tick_count) => {
                let step = self.chart.tick_size;
                let tick_aggr = TickAggr::new(tick_count, step, &self.raw_trades);
                self.data_source = PlotData::TickBased(tick_aggr);
            }
        }

        self.indicators
            .values_mut()
            .filter_map(Option::as_mut)
            .for_each(|indi| indi.on_basis_change(&self.data_source));

        self.reset_request_handler();
        self.invalidate(Some(Instant::now()))
    }

    pub fn studies(&self) -> Option<Vec<FootprintStudy>> {
        match &self.kind {
            KlineChartKind::Footprint { studies, .. } => Some(studies.clone()),
            _ => None,
        }
    }

    pub fn set_studies(&mut self, new_studies: Vec<FootprintStudy>) {
        if let KlineChartKind::Footprint {
            ref mut studies, ..
        } = self.kind
        {
            *studies = new_studies;
        }

        self.invalidate(None);
    }
}

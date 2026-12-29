pub mod journal;
pub mod pane;
pub mod panel;
pub mod quant_monitor;
pub mod sidebar;
pub mod tickers_table;

pub use sidebar::Sidebar;

use super::DashboardError;
use crate::{
    chart::{self, Chart},
    screen::dashboard::tickers_table::TickersTable,
    style,
    widget::toast::Toast,
    window::{self, Window},
};
use data::{
    UserTimezone,
    layout::{WindowSpec, pane::ContentKind},
};
use exchange::{
    Kline, PushFrequency, StreamPairKind, TickMultiplier, TickerInfo, Timeframe, Trade,
    adapter::{
        self, AdapterError, Exchange, PersistStreamKind, ResolvedStream, StreamConfig, StreamKind,
        StreamTicksize, UniqueStreams, binance, bitcoincounterflow, bybit, coinbase, hyperliquid,
        mexc, okex,
    },
    depth::Depth,
    fetcher::{FetchRange, FetchedData, NetOiInterval},
};

use iced::{
    Element, Length, Subscription, Task, Vector,
    task::Straw,
    widget::{
        PaneGrid, center, container,
        pane_grid::{self, Configuration},
    },
};
use iced_futures::futures::TryFutureExt;
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Instant, vec};

#[derive(Debug, Clone)]
pub enum Message {
    Pane(window::Id, pane::Message),
    ChangePaneStatus(uuid::Uuid, pane::Status),
    /// A trade download finished: everything in `from_time..covered_until` was read.
    TradeFetchBatchDone {
        pane_id: uuid::Uuid,
        req_id: uuid::Uuid,
        ticker_info: TickerInfo,
        from_time: u64,
        covered_until: u64,
    },
    /// A download of the pane's chart failed.
    FetchFailed {
        pane_id: uuid::Uuid,
        req_id: Option<uuid::Uuid>,
        ticker_info: TickerInfo,
        is_trades: bool,
        error: DashboardError,
    },
    SavePopoutSpecs(HashMap<window::Id, WindowSpec>),
    ErrorOccurred(Option<uuid::Uuid>, DashboardError),
    Notification(Toast),
    DistributeFetchedData {
        layout_id: uuid::Uuid,
        pane_id: uuid::Uuid,
        stream: StreamKind,
        data: FetchedData,
    },
    ResolveStreams(uuid::Uuid, Vec<PersistStreamKind>),
}

pub struct Dashboard {
    pub panes: pane_grid::State<pane::State>,
    pub focus: Option<(window::Id, pane_grid::Pane)>,
    pub last_focused_kline: Option<(window::Id, pane_grid::Pane)>,
    pub popout: HashMap<window::Id, (pane_grid::State<pane::State>, WindowSpec)>,
    pub streams: UniqueStreams,
    layout_id: uuid::Uuid,
}

impl Default for Dashboard {
    fn default() -> Self {
        let layout_id = uuid::Uuid::new_v4();
        let mut panes = pane_grid::State::with_configuration(Self::default_pane_config());
        for (_, p_state) in panes.iter_mut() {
            p_state.layout_id = Some(layout_id);
        }
        Self {
            panes,
            focus: None,
            last_focused_kline: None,
            streams: UniqueStreams::default(),
            popout: HashMap::new(),
            layout_id,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Event {
    Notification(Toast),
    DistributeFetchedData {
        layout_id: uuid::Uuid,
        pane_id: uuid::Uuid,
        data: FetchedData,
        stream: StreamKind,
    },
    ResolveStreams {
        pane_id: uuid::Uuid,
        streams: Vec<PersistStreamKind>,
    },
    AutofillJournal(data::journal::PositionAutofill),
}

impl Dashboard {
    fn default_pane_config() -> Configuration<pane::State> {
        Configuration::Split {
            axis: pane_grid::Axis::Vertical,
            ratio: 0.8,
            a: Box::new(Configuration::Split {
                axis: pane_grid::Axis::Horizontal,
                ratio: 0.4,
                a: Box::new(Configuration::Split {
                    axis: pane_grid::Axis::Vertical,
                    ratio: 0.5,
                    a: Box::new(Configuration::Pane(pane::State::default())),
                    b: Box::new(Configuration::Pane(pane::State::default())),
                }),
                b: Box::new(Configuration::Split {
                    axis: pane_grid::Axis::Vertical,
                    ratio: 0.5,
                    a: Box::new(Configuration::Pane(pane::State::default())),
                    b: Box::new(Configuration::Pane(pane::State::default())),
                }),
            }),
            b: Box::new(Configuration::Pane(pane::State::default())),
        }
    }

    pub fn from_config(
        panes: Configuration<pane::State>,
        popout_windows: Vec<(Configuration<pane::State>, WindowSpec)>,
        layout_id: uuid::Uuid,
    ) -> Self {
        let mut panes = pane_grid::State::with_configuration(panes);
        for (_, p_state) in panes.iter_mut() {
            p_state.layout_id = Some(layout_id);
        }

        let mut popout = HashMap::new();

        if window::MULTI_WINDOW_SUPPORTED {
            for (pane, specs) in popout_windows {
                let mut pop_panes = pane_grid::State::with_configuration(pane);
                for (_, p_state) in pop_panes.iter_mut() {
                    p_state.layout_id = Some(layout_id);
                }
                popout.insert(window::Id::unique(), (pop_panes, specs));
            }
        }

        Self {
            panes,
            focus: None,
            last_focused_kline: None,
            streams: UniqueStreams::default(),
            popout,
            layout_id,
        }
    }

    pub fn find_active_position(&self) -> Option<data::journal::PositionAutofill> {
        let check_pane = |win_id: window::Id,
                          pane: pane_grid::Pane|
         -> Option<data::journal::PositionAutofill> {
            let pane_state = self.panes.get(pane).or_else(|| {
                self.popout
                    .get(&win_id)
                    .and_then(|(panes, _)| panes.get(pane))
            });
            if let Some(pane_state) = pane_state
                && let pane::Content::Kline {
                    chart: Some(kline), ..
                } = &pane_state.content
            {
                kline.find_target_position()
            } else {
                None
            }
        };

        // 1. Try last focused kline pane
        if let Some((win_id, pane)) = self.last_focused_kline
            && let Some(autofill) = check_pane(win_id, pane)
        {
            return Some(autofill);
        }
        // 2. Try current focus pane
        if let Some((win_id, pane)) = self.focus
            && let Some(autofill) = check_pane(win_id, pane)
        {
            return Some(autofill);
        }
        // 3. Search all panes in self.panes
        for (_pane, pane_state) in self.panes.iter() {
            if let pane::Content::Kline {
                chart: Some(kline), ..
            } = &pane_state.content
                && let Some(autofill) = kline.find_target_position()
            {
                return Some(autofill);
            }
        }
        // 4. Search popouts
        for (popout_panes, _) in self.popout.values() {
            for (_pane, pane_state) in popout_panes.iter() {
                if let pane::Content::Kline {
                    chart: Some(kline), ..
                } = &pane_state.content
                    && let Some(autofill) = kline.find_target_position()
                {
                    return Some(autofill);
                }
            }
        }
        None
    }

    pub fn toggle_replay_play_pause_active(&mut self) -> bool {
        let check_pane = |pane_state: &mut pane::State| -> bool {
            if pane_state.modal.is_some() {
                return false;
            }
            if let pane::Content::Kline {
                chart: Some(kline), ..
            } = &mut pane_state.content
                && kline.is_replay_active()
            {
                kline.replay_play_pause();
                return true;
            }
            false
        };

        // 1. Try last focused kline pane
        if let Some((win_id, pane)) = self.last_focused_kline {
            let pane_state = self.panes.get_mut(pane).or_else(|| {
                self.popout
                    .get_mut(&win_id)
                    .and_then(|(panes, _)| panes.get_mut(pane))
            });
            if let Some(pane_state) = pane_state
                && check_pane(pane_state)
            {
                return true;
            }
        }
        // 2. Try current focus pane
        if let Some((win_id, pane)) = self.focus {
            let pane_state = self.panes.get_mut(pane).or_else(|| {
                self.popout
                    .get_mut(&win_id)
                    .and_then(|(panes, _)| panes.get_mut(pane))
            });
            if let Some(pane_state) = pane_state
                && check_pane(pane_state)
            {
                return true;
            }
        }
        // 3. Search all panes in self.panes
        for (_pane, pane_state) in self.panes.iter_mut() {
            if check_pane(pane_state) {
                return true;
            }
        }
        // 4. Search popouts
        for (popout_panes, _) in self.popout.values_mut() {
            for (_pane, pane_state) in popout_panes.iter_mut() {
                if check_pane(pane_state) {
                    return true;
                }
            }
        }
        false
    }

    pub fn load_layout(&mut self, main_window: window::Id) -> Task<Message> {
        debug_assert!(window::MULTI_WINDOW_SUPPORTED || self.popout.is_empty());

        let mut open_popouts_tasks: Vec<Task<Message>> = vec![];
        let mut new_popout = Vec::new();
        let mut keys_to_remove = Vec::new();

        for (old_window_id, (_, specs)) in &self.popout {
            keys_to_remove.push((*old_window_id, *specs));
        }

        // remove keys and open new windows
        for (old_window_id, window_spec) in keys_to_remove {
            let (window, task) = window::open(window::Settings {
                position: window::Position::Specific(window_spec.position()),
                size: window_spec.size(),
                exit_on_close_request: false,
                ..window::settings()
            });

            open_popouts_tasks.push(task.then(|_| Task::none()));

            if let Some((removed_pane, specs)) = self.popout.remove(&old_window_id) {
                new_popout.push((window, (removed_pane, specs)));
            }
        }

        // assign new windows to old panes
        for (window, (pane, specs)) in new_popout {
            self.popout.insert(window, (pane, specs));
        }

        Task::batch(open_popouts_tasks).chain(self.refresh_streams(main_window))
    }

    pub fn update(
        &mut self,
        message: Message,
        main_window: &Window,
        layout_id: &uuid::Uuid,
    ) -> (Task<Message>, Option<Event>) {
        match message {
            Message::SavePopoutSpecs(specs) => {
                for (window_id, new_spec) in specs {
                    if let Some((_, spec)) = self.popout.get_mut(&window_id) {
                        *spec = new_spec;
                    }
                }
            }
            Message::ErrorOccurred(pane_id, err) => match pane_id {
                Some(id) => {
                    if let Some(state) = self.get_mut_pane_state_by_uuid(main_window.id, id) {
                        state.show_fetch_error(&err);
                        if let pane::Content::Kline {
                            chart: Some(chart), ..
                        } = &mut state.content
                        {
                            chart.reset_fetching_trades();
                        }
                    }
                }
                _ => {
                    return (
                        Task::done(Message::Notification(Toast::error(err.to_string()))),
                        None,
                    );
                }
            },
            Message::FetchFailed {
                pane_id,
                req_id,
                ticker_info,
                is_trades,
                error,
            } => {
                if let Some(state) = self.get_mut_pane_state_by_uuid(main_window.id, pane_id) {
                    state.show_fetch_error(&error);
                    match &mut state.content {
                        pane::Content::Kline {
                            chart: Some(chart), ..
                        } if chart.ticker_info.ticker == ticker_info.ticker => {
                            if let Some(req_id) = req_id {
                                chart.fail_request(req_id, &error.to_string());
                            }
                            if is_trades {
                                chart.reset_fetching_trades();
                            }
                        }
                        pane::Content::Comparison(Some(chart)) => {
                            if let Some(req_id) = req_id {
                                chart.fail_request(req_id, &ticker_info, &error.to_string());
                            }
                        }
                        _ => {}
                    }
                }
            }
            Message::Pane(window, message) => match message {
                pane::Message::PaneClicked(pane) => {
                    self.set_focus(main_window.id, window, pane);
                }
                pane::Message::PaneResized(pane_grid::ResizeEvent { split, ratio }) => {
                    if window == main_window.id {
                        self.panes.resize(split, ratio);
                    } else if let Some((popout_panes, _)) = self.popout.get_mut(&window) {
                        popout_panes.resize(split, ratio);
                    }
                }
                pane::Message::PaneDragged(event) => {
                    if let pane_grid::DragEvent::Dropped { pane, target } = event {
                        if window == main_window.id {
                            self.panes.drop(pane, target);
                        } else if let Some((popout_panes, _)) = self.popout.get_mut(&window) {
                            popout_panes.drop(pane, target);
                        }
                    }
                }
                pane::Message::SplitPane(axis, pane) => {
                    let mut new_state = pane::State::new();
                    new_state.layout_id = Some(self.layout_id);
                    let focus_pane = if window == main_window.id {
                        self.panes
                            .split(axis, pane, new_state)
                            .map(|(new_pane, _)| new_pane)
                    } else if let Some((popout_panes, _)) = self.popout.get_mut(&window) {
                        popout_panes
                            .split(axis, pane, new_state)
                            .map(|(new_pane, _)| new_pane)
                    } else {
                        None
                    };

                    if let Some(focus_pane) = focus_pane {
                        self.set_focus(main_window.id, window, focus_pane);
                    }
                }
                pane::Message::ClosePane(pane) => {
                    let sibling = if window == main_window.id {
                        self.panes.close(pane).map(|(_, s)| s)
                    } else if let Some((popout_panes, _)) = self.popout.get_mut(&window) {
                        popout_panes.close(pane).map(|(_, s)| s)
                    } else {
                        None
                    };
                    if let Some(sibling) = sibling {
                        self.set_focus(main_window.id, window, sibling);
                    }
                }
                pane::Message::MaximizePane(pane) => {
                    if window == main_window.id {
                        self.panes.maximize(pane);
                    } else if let Some((popout_panes, _)) = self.popout.get_mut(&window) {
                        popout_panes.maximize(pane);
                    }
                }
                pane::Message::Restore => {
                    if window == main_window.id {
                        self.panes.restore();
                    } else if let Some((popout_panes, _)) = self.popout.get_mut(&window) {
                        popout_panes.restore();
                    }
                }
                pane::Message::ReplacePane(pane) => {
                    let target = if window == main_window.id {
                        self.panes.get_mut(pane)
                    } else {
                        self.popout
                            .get_mut(&window)
                            .and_then(|(p, _)| p.get_mut(pane))
                    };
                    if let Some(pane) = target {
                        *pane = pane::State::new();
                    }

                    return (self.refresh_streams(main_window.id), None);
                }
                pane::Message::VisualConfigChanged(pane, cfg, to_sync) => {
                    if let data::layout::pane::VisualConfig::Kline(ref kline_cfg) = cfg {
                        data::chart::kline::set_user_default_kline_config(*kline_cfg);
                    }
                    if to_sync {
                        if let Some(state) = self.get_pane(main_window.id, window, pane) {
                            let studies_cfg = state.content.studies();
                            let clusters_cfg = state.content.clusters();

                            self.iter_all_panes_mut(main_window.id)
                                .for_each(|(_, _, state)| {
                                    let should_apply = match state.settings.visual_config {
                                        Some(ref current_cfg) => {
                                            std::mem::discriminant(current_cfg)
                                                == std::mem::discriminant(&cfg)
                                        }
                                        None => state.content.accepts_visual_config(&cfg),
                                    };

                                    if should_apply {
                                        state.settings.visual_config = Some(cfg.clone());
                                        state.content.change_visual_config(cfg.clone());

                                        state.apply_synced_settings(&studies_cfg, &clusters_cfg);
                                    }
                                });
                        }
                    } else if let Some(state) = self.get_mut_pane(main_window.id, window, pane) {
                        state.settings.visual_config = Some(cfg.clone());
                        state.content.change_visual_config(cfg);
                    }
                }
                pane::Message::SwitchLinkGroup(pane, group) => {
                    if group.is_none() {
                        if let Some(state) = self.get_mut_pane(main_window.id, window, pane) {
                            state.link_group = None;
                        }
                        return (Task::none(), None);
                    }

                    let maybe_ticker_info = self
                        .iter_all_panes(main_window.id)
                        .filter(|(w, p, _)| !(*w == window && *p == pane))
                        .find_map(|(_, _, other_state)| {
                            if other_state.link_group == group {
                                other_state.stream_pair()
                            } else {
                                None
                            }
                        });

                    if let Some(state) = self.get_mut_pane(main_window.id, window, pane) {
                        state.link_group = group;
                        state.modal = None;

                        if let Some(ticker_info) = maybe_ticker_info
                            && state.stream_pair() != Some(ticker_info)
                        {
                            let pane_id = state.unique_id();
                            let content_kind = state.content.kind();

                            let streams =
                                state.set_content_and_streams(vec![ticker_info], content_kind);
                            self.streams.extend(streams.iter());

                            for stream in &streams {
                                if let StreamKind::Kline { .. } = stream {
                                    return (
                                        kline_fetch_task(*layout_id, pane_id, *stream, None, None),
                                        None,
                                    );
                                }
                            }
                        }
                    }
                }
                pane::Message::Popout => {
                    return (self.popout_pane(main_window), None);
                }
                pane::Message::Merge => {
                    return (self.merge_pane(main_window), None);
                }
                pane::Message::PaneEvent(pane, local) => {
                    let is_passive = matches!(
                        &local,
                        pane::Event::ChartInteraction(
                            chart::Message::CrosshairMoved | chart::Message::BoundsChanged(_)
                        )
                    );
                    if !is_passive {
                        self.set_focus(main_window.id, window, pane);
                        if let pane::Event::ContentSelected(
                            ContentKind::CandlestickChart
                            | ContentKind::TpoChart
                            | ContentKind::FootprintChart,
                        ) = &local
                        {
                            self.last_focused_kline = Some((window, pane));
                        }
                    }
                    if let Some(state) = self.get_mut_pane(main_window.id, window, pane) {
                        let Some(effect) = state.update(local) else {
                            return (Task::none(), None);
                        };

                        let task = match effect {
                            pane::Effect::RefreshStreams => self.refresh_streams(main_window.id),
                            pane::Effect::RequestFetch(reqs) => request_fetch_many(
                                state,
                                *layout_id,
                                reqs.into_iter().map(|r| (r.req_id, r.fetch, r.stream)),
                            )
                            .chain(self.refresh_streams(main_window.id)),
                            pane::Effect::SwitchTickersInGroup(ticker_info) => {
                                self.switch_tickers_in_group(main_window.id, ticker_info)
                            }
                            pane::Effect::FocusWidget(id) => {
                                return (iced::widget::operation::focus(id), None);
                            }
                            pane::Effect::TakeScreenshot(window_id) => {
                                let task = window::screenshot(window_id).map(|screenshot| {
                                    match window::copy_screenshot_to_clipboard(&screenshot) {
                                        Ok(()) => Message::Notification(Toast::info(
                                            "Screenshot copied to clipboard",
                                        )),
                                        Err(e) => Message::Notification(Toast::error(format!(
                                            "Screenshot failed: {e}"
                                        ))),
                                    }
                                });
                                return (task, None);
                            }
                            pane::Effect::AutofillJournal(autofill) => {
                                return (Task::none(), Some(Event::AutofillJournal(autofill)));
                            }
                            pane::Effect::SyncDrawing {
                                symbol,
                                drawing,
                                originating_pane_id,
                            } => {
                                self.sync_drawing_to_panes(
                                    main_window.id,
                                    &symbol,
                                    &drawing,
                                    originating_pane_id,
                                );
                                Task::none()
                            }
                            pane::Effect::SyncDrawings {
                                symbol,
                                drawings,
                                originating_pane_id,
                            } => {
                                for drawing in drawings {
                                    self.sync_drawing_to_panes(
                                        main_window.id,
                                        &symbol,
                                        &drawing,
                                        originating_pane_id,
                                    );
                                }
                                Task::none()
                            }
                            pane::Effect::UnsyncDrawing {
                                symbol,
                                drawing_id,
                                originating_pane_id,
                            } => {
                                self.unsync_drawing_from_other_panes(
                                    main_window.id,
                                    &symbol,
                                    drawing_id,
                                    originating_pane_id,
                                );
                                Task::none()
                            }
                            pane::Effect::DeleteSyncedDrawing { symbol, drawing_id } => {
                                self.delete_synced_drawing_from_panes(
                                    main_window.id,
                                    &symbol,
                                    drawing_id,
                                );
                                Task::none()
                            }
                            pane::Effect::ClearSyncedDrawings {
                                symbol,
                                drawing_ids,
                            } => {
                                for drawing_id in drawing_ids {
                                    self.delete_synced_drawing_from_panes(
                                        main_window.id,
                                        &symbol,
                                        drawing_id,
                                    );
                                }
                                Task::none()
                            }
                            pane::Effect::DeleteAlert(id) => {
                                self.iter_all_panes_mut(main_window.id)
                                    .for_each(|(_, _, p)| {
                                        if let pane::Content::Kline { chart: Some(c), .. } =
                                            &mut p.content
                                            && c.alerts.iter().any(|a| a.id == id)
                                        {
                                            c.remove_alert(id);
                                            c.invalidate_all();
                                        }
                                    });
                                Task::none()
                            }
                            pane::Effect::ToggleAlert(id) => {
                                self.iter_all_panes_mut(main_window.id)
                                    .for_each(|(_, _, p)| {
                                        if let pane::Content::Kline { chart: Some(c), .. } =
                                            &mut p.content
                                            && c.alerts.iter().any(|a| a.id == id)
                                        {
                                            c.toggle_alert(id);
                                            c.invalidate_all();
                                        }
                                    });
                                Task::none()
                            }
                            pane::Effect::ClearTriggeredAlerts => {
                                self.iter_all_panes_mut(main_window.id).for_each(|(_, _, p)| {
                                    if let pane::Content::Kline { chart: Some(c), .. } = &mut p.content {
                                        c.alerts.retain(|a| a.status != data::chart::alert::AlertStatus::Triggered);
                                        c.invalidate_all();
                                    }
                                });
                                Task::none()
                            }
                        };
                        return (task, None);
                    }
                }
            },
            Message::ChangePaneStatus(pane_id, status) => {
                if let Some(pane_state) = self.get_mut_pane_state_by_uuid(main_window.id, pane_id) {
                    let is_ready = matches!(status, pane::Status::Ready);
                    pane_state.status = status;
                    if is_ready
                        && let pane::Content::Kline {
                            chart: Some(chart), ..
                        } = &mut pane_state.content
                        && !chart.is_fetching_trades()
                    {
                        chart.reset_fetching_trades();
                    }
                }
            }
            Message::TradeFetchBatchDone {
                pane_id,
                req_id,
                ticker_info: batch_ti,
                from_time,
                covered_until,
            } => {
                if let Some(pane_state) = self.get_mut_pane_state_by_uuid(main_window.id, pane_id) {
                    if let pane::Content::Kline {
                        chart: Some(chart), ..
                    } = &mut pane_state.content
                    {
                        if chart.ticker_info.ticker != batch_ti.ticker {
                            log::warn!(
                                "Dropping stale TradeFetchBatchDone for {:?}, current chart is {:?}",
                                batch_ti.ticker,
                                chart.ticker_info.ticker
                            );
                            if !chart.is_fetching_trades() {
                                pane_state.status = pane::Status::Ready;
                            }
                            return (Default::default(), None);
                        }
                        chart.commit_fetched_trades(from_time, covered_until);
                        chart.mark_trades_fetched(from_time, covered_until);
                        chart.complete_request(req_id);
                        chart.finish_one_trade_fetch();
                        chart.flush_footprint_cache();
                        let _ = exchange::trades::cache::flush_all_intraday_trades_cache();
                        chart.invalidate_all();
                        if !chart.is_fetching_trades() {
                            pane_state.status = pane::Status::Ready;
                        }
                    } else {
                        pane_state.status = pane::Status::Ready;
                    }
                }
            }
            Message::DistributeFetchedData {
                layout_id,
                pane_id,
                data,
                stream,
            } => {
                return (
                    Task::none(),
                    Some(Event::DistributeFetchedData {
                        layout_id,
                        pane_id,
                        data,
                        stream,
                    }),
                );
            }
            Message::ResolveStreams(pane_id, streams) => {
                return (
                    Task::none(),
                    Some(Event::ResolveStreams { pane_id, streams }),
                );
            }
            Message::Notification(toast) => {
                return (Task::none(), Some(Event::Notification(toast)));
            }
        }

        (Task::none(), None)
    }

    fn new_pane(
        &mut self,
        axis: pane_grid::Axis,
        main_window: &Window,
        pane_state: Option<pane::State>,
    ) -> Task<Message> {
        if self
            .focus
            .filter(|(window, _)| *window == main_window.id)
            .is_some()
        {
            // If there is any focused pane on main window, split it
            return self.split_pane(axis, main_window);
        } else {
            // If there is no focused pane, split the last pane or create a new empty grid
            let pane = self.panes.iter().last().map(|(pane, _)| pane).copied();

            if let Some(pane) = pane {
                let result = self.panes.split(axis, pane, pane_state.unwrap_or_default());

                if let Some((pane, _)) = result {
                    return self.focus_pane(main_window.id, pane);
                }
            } else {
                let (state, pane) = pane_grid::State::new(pane_state.unwrap_or_default());
                self.panes = state;

                return self.focus_pane(main_window.id, pane);
            }
        }

        Task::none()
    }

    fn focus_pane(&mut self, window: window::Id, pane: pane_grid::Pane) -> Task<Message> {
        self.set_focus(window, window, pane);
        Task::none()
    }

    fn split_pane(&mut self, axis: pane_grid::Axis, main_window: &Window) -> Task<Message> {
        if let Some((window, pane)) = self.focus
            && window == main_window.id
        {
            let mut new_state = pane::State::new();
            new_state.layout_id = Some(self.layout_id);
            let result = self.panes.split(axis, pane, new_state);

            if let Some((pane, _)) = result {
                return self.focus_pane(main_window.id, pane);
            }
        }

        Task::none()
    }

    fn popout_pane(&mut self, main_window: &Window) -> Task<Message> {
        if window::MULTI_WINDOW_SUPPORTED
            && let Some((_, id)) = self.focus.take()
            && let Some((pane, _)) = self.panes.close(id)
        {
            let (window, task) = window::open(window::Settings {
                position: main_window
                    .position
                    .map(|point| window::Position::Specific(point + Vector::new(20.0, 20.0)))
                    .unwrap_or_default(),
                exit_on_close_request: false,
                min_size: Some(iced::Size::new(400.0, 300.0)),
                ..window::settings()
            });

            let (state, id) = pane_grid::State::new(pane);
            self.popout.insert(window, (state, WindowSpec::default()));

            return task.then(move |window| {
                Task::done(Message::Pane(window, pane::Message::PaneClicked(id)))
            });
        }

        Task::none()
    }

    fn merge_pane(&mut self, main_window: &Window) -> Task<Message> {
        if let Some((window, pane)) = self.focus.take()
            && let Some(pane_state) = self
                .popout
                .remove(&window)
                .and_then(|(mut panes, _)| panes.panes.remove(&pane))
        {
            let task = self.new_pane(pane_grid::Axis::Horizontal, main_window, Some(pane_state));

            return Task::batch(vec![window::close(window), task]);
        }

        Task::none()
    }

    pub fn get_pane(
        &self,
        main_window: window::Id,
        window: window::Id,
        pane: pane_grid::Pane,
    ) -> Option<&pane::State> {
        if main_window == window {
            self.panes.get(pane)
        } else {
            self.popout
                .get(&window)
                .and_then(|(panes, _)| panes.get(pane))
        }
    }

    fn get_mut_pane(
        &mut self,
        main_window: window::Id,
        window: window::Id,
        pane: pane_grid::Pane,
    ) -> Option<&mut pane::State> {
        if main_window == window {
            self.panes.get_mut(pane)
        } else {
            self.popout
                .get_mut(&window)
                .and_then(|(panes, _)| panes.get_mut(pane))
        }
    }

    fn get_mut_pane_state_by_uuid(
        &mut self,
        main_window: window::Id,
        uuid: uuid::Uuid,
    ) -> Option<&mut pane::State> {
        self.iter_all_panes_mut(main_window)
            .find(|(_, _, state)| state.unique_id() == uuid)
            .map(|(_, _, state)| state)
    }

    fn iter_all_panes(
        &self,
        main_window: window::Id,
    ) -> impl Iterator<Item = (window::Id, pane_grid::Pane, &pane::State)> {
        self.panes
            .iter()
            .map(move |(pane, state)| (main_window, *pane, state))
            .chain(self.popout.iter().flat_map(|(window_id, (panes, _))| {
                panes.iter().map(|(pane, state)| (*window_id, *pane, state))
            }))
    }

    fn iter_all_panes_mut(
        &mut self,
        main_window: window::Id,
    ) -> impl Iterator<Item = (window::Id, pane_grid::Pane, &mut pane::State)> {
        self.panes
            .iter_mut()
            .map(move |(pane, state)| (main_window, *pane, state))
            .chain(self.popout.iter_mut().flat_map(|(window_id, (panes, _))| {
                panes
                    .iter_mut()
                    .map(|(pane, state)| (*window_id, *pane, state))
            }))
    }

    pub fn flush_all_footprint_caches(&mut self, main_window: window::Id) {
        self.iter_all_panes_mut(main_window)
            .for_each(|(_, _, state)| {
                if let pane::Content::Kline {
                    chart: Some(chart), ..
                } = &mut state.content
                {
                    chart.flush_footprint_cache();
                }
            });
    }

    pub fn sync_drawing_to_panes(
        &mut self,
        main_window: window::Id,
        target_symbol: &str,
        drawing: &data::chart::drawing::Drawing,
        originating_pane_id: uuid::Uuid,
    ) {
        for (_, _, state) in self.iter_all_panes_mut(main_window) {
            let is_other_pane = state.unique_id() != originating_pane_id;
            if let pane::Content::Kline {
                chart: Some(chart), ..
            } = &mut state.content
            {
                let symbol = chart.ticker_info.ticker.display_symbol_and_type().0;
                if symbol == target_symbol {
                    let mut d = drawing.clone();
                    if is_other_pane {
                        d.is_selected = false;
                    }
                    chart.update_or_add_drawing(d);
                }
            }
        }
    }

    pub fn unsync_drawing_from_other_panes(
        &mut self,
        main_window: window::Id,
        target_symbol: &str,
        drawing_id: uuid::Uuid,
        originating_pane_id: uuid::Uuid,
    ) {
        for (_, _, state) in self.iter_all_panes_mut(main_window) {
            let is_other_pane = state.unique_id() != originating_pane_id;
            if is_other_pane
                && let pane::Content::Kline {
                    chart: Some(chart), ..
                } = &mut state.content
            {
                let symbol = chart.ticker_info.ticker.display_symbol_and_type().0;
                if symbol == target_symbol {
                    chart.delete_drawing(drawing_id);
                }
            }
        }
    }

    pub fn delete_synced_drawing_from_panes(
        &mut self,
        main_window: window::Id,
        target_symbol: &str,
        drawing_id: uuid::Uuid,
    ) {
        for (_, _, state) in self.iter_all_panes_mut(main_window) {
            if let pane::Content::Kline {
                chart: Some(chart), ..
            } = &mut state.content
            {
                let symbol = chart.ticker_info.ticker.display_symbol_and_type().0;
                if symbol == target_symbol {
                    chart.delete_drawing(drawing_id);
                }
            }
        }
    }

    fn set_focus(&mut self, main_window: window::Id, window: window::Id, pane: pane_grid::Pane) {
        self.focus = Some((window, pane));
        if let Some(state) = self.get_pane(main_window, window, pane)
            && matches!(state.content, pane::Content::Kline { .. })
        {
            self.last_focused_kline = Some((window, pane));
        }
    }

    pub fn active_kline_pane(
        &self,
        main_window_id: window::Id,
    ) -> Option<(window::Id, pane_grid::Pane)> {
        let is_kline = |win: window::Id, pane: pane_grid::Pane| -> bool {
            self.get_pane(main_window_id, win, pane)
                .is_some_and(|p| matches!(p.content, pane::Content::Kline { .. }))
        };

        // 1. Current focus if it is a Kline chart
        if let Some((win, pane)) = self.focus
            && is_kline(win, pane)
        {
            return Some((win, pane));
        }

        // 2. Last focused Kline chart if it is still valid
        if let Some((win, pane)) = self.last_focused_kline
            && is_kline(win, pane)
        {
            return Some((win, pane));
        }

        // 3. First initialized Kline chart across all panes
        if let Some((win, pane, _)) = self.iter_all_panes(main_window_id).find(|(_, _, state)| {
            matches!(state.content, pane::Content::Kline { chart: Some(_), .. })
        }) {
            return Some((win, pane));
        }

        // 4. First Kline chart (even if still loading) across all panes
        if let Some((win, pane, _)) = self
            .iter_all_panes(main_window_id)
            .find(|(_, _, state)| matches!(state.content, pane::Content::Kline { .. }))
        {
            return Some((win, pane));
        }

        None
    }

    pub fn view<'a>(
        &'a self,
        main_window: &'a Window,
        tickers_table: &'a TickersTable,
        timezone: UserTimezone,
    ) -> Element<'a, Message> {
        let active_toolbar_pane = self.active_kline_pane(main_window.id);

        let pane_grid: Element<_> = PaneGrid::new(&self.panes, |id, pane, maximized| {
            let is_focused = self.focus == Some((main_window.id, id));
            let show_toolbar = active_toolbar_pane == Some((main_window.id, id));
            pane.view(
                id,
                self.panes.len(),
                is_focused,
                maximized,
                main_window.id,
                main_window,
                timezone,
                tickers_table,
                show_toolbar,
            )
        })
        .min_size(240)
        .on_click(pane::Message::PaneClicked)
        .on_drag(pane::Message::PaneDragged)
        .on_resize(8, pane::Message::PaneResized)
        .spacing(6)
        .style(style::pane_grid)
        .into();

        pane_grid.map(move |message| Message::Pane(main_window.id, message))
    }

    pub fn view_window<'a>(
        &'a self,
        window: window::Id,
        main_window: &'a Window,
        tickers_table: &'a TickersTable,
        timezone: UserTimezone,
    ) -> Element<'a, Message> {
        if let Some((state, _)) = self.popout.get(&window) {
            let active_toolbar_pane = self.active_kline_pane(main_window.id);

            let content = container(
                PaneGrid::new(state, |id, pane, _maximized| {
                    let is_focused = self.focus == Some((window, id));
                    let show_toolbar = active_toolbar_pane == Some((window, id));
                    pane.view(
                        id,
                        state.len(),
                        is_focused,
                        false,
                        window,
                        main_window,
                        timezone,
                        tickers_table,
                        show_toolbar,
                    )
                })
                .on_click(pane::Message::PaneClicked),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(8);

            Element::new(content).map(move |message| Message::Pane(window, message))
        } else {
            Element::new(center("No pane found for window"))
                .map(move |message| Message::Pane(window, message))
        }
    }

    pub fn go_back(&mut self, main_window: window::Id) -> bool {
        let Some((window, pane)) = self.focus else {
            return false;
        };

        let Some(state) = self.get_mut_pane(main_window, window, pane) else {
            return false;
        };

        if state.modal.is_some() {
            state.modal = None;
            return true;
        }
        false
    }

    fn handle_error(
        &mut self,
        pane_id: Option<uuid::Uuid>,
        err: &DashboardError,
        main_window: window::Id,
    ) -> Task<Message> {
        match pane_id {
            Some(id) => {
                if let Some(state) = self.get_mut_pane_state_by_uuid(main_window, id) {
                    state.status = pane::Status::Ready;
                    state.notifications.push(Toast::error(err.to_string()));
                }
                Task::none()
            }
            _ => Task::done(Message::Notification(Toast::error(err.to_string()))),
        }
    }

    /// Logs why a pane's saved streams cannot be opened, once per reason: the pane goes on
    /// asking for as long as it is open.
    pub fn report_unresolved(&mut self, main_window: window::Id, pane_id: uuid::Uuid, why: &str) {
        if self
            .get_mut_pane_state_by_uuid(main_window, pane_id)
            .is_none_or(|state| state.note_unresolved(why))
        {
            log::warn!("{why}");
        }
    }

    /// Borrow visual config, studies, and clusters from an existing pane of the same
    /// content kind, so newly created panes inherit the full set of settings
    /// that the manual "Sync all" button would apply.
    ///
    /// `exclude` is the pane that is being initialized, it is skipped so that
    /// a freshly-set placeholder (from `ContentSelected`) doesn't shadow an
    /// already-configured pane of the same kind.
    fn borrow_synced_settings(
        &self,
        main_window: window::Id,
        content_kind: ContentKind,
        exclude: Option<(window::Id, pane_grid::Pane)>,
    ) -> Option<(
        Option<data::layout::pane::VisualConfig>,
        Option<data::chart::Study>,
        Option<data::chart::kline::ClusterKind>,
    )> {
        self.iter_all_panes(main_window)
            .find_map(|(win, pane, state)| {
                if state.content.kind() == content_kind && (exclude != Some((win, pane))) {
                    let visual_config = state.settings.visual_config.clone();
                    let studies = state.content.studies();
                    let clusters = state.content.clusters();
                    Some((visual_config, studies, clusters))
                } else {
                    None
                }
            })
    }

    fn init_pane(
        &mut self,
        main_window: window::Id,
        window: window::Id,
        selected_pane: pane_grid::Pane,
        ticker_info: TickerInfo,
        content_kind: ContentKind,
    ) -> Task<Message> {
        let synced =
            self.borrow_synced_settings(main_window, content_kind, Some((window, selected_pane)));

        let Some(state) = self.get_mut_pane(main_window, window, selected_pane) else {
            return Task::none();
        };

        if let Some((Some(cfg), _, _)) = &synced
            && (state.settings.visual_config.is_none() || state.content.kind() != content_kind)
        {
            state.settings.visual_config = Some(cfg.clone());
        } else if state.content.kind() != content_kind {
            state.settings.visual_config = None;
        }

        let pane_id = state.unique_id();
        let streams = state.set_content_and_streams(vec![ticker_info], content_kind);

        // Apply synced configs now that content is initialized
        if let Some((_, studies, clusters)) = &synced {
            state.apply_synced_settings(studies, clusters);
        }

        self.streams.extend(streams.iter());

        for stream in &streams {
            if let StreamKind::Kline { .. } = stream {
                return kline_fetch_task(self.layout_id, pane_id, *stream, None, None);
            }
        }

        Task::none()
    }

    pub fn init_focused_pane(
        &mut self,
        main_window: window::Id,
        ticker_info: TickerInfo,
        content_kind: ContentKind,
    ) -> Task<Message> {
        if self.focus.is_none()
            && self.panes.len() == 1
            && let Some((pane_id, _)) = self.panes.iter().next()
        {
            self.focus = Some((main_window, *pane_id));
        }

        let Some((window, selected_pane)) = self.focus else {
            return Task::done(Message::Notification(Toast::warn(
                "No focused pane found".to_string(),
            )));
        };

        // Inherit settings from an existing pane of the same type
        // (mirrors what the manual "Sync all" button does)
        let synced =
            self.borrow_synced_settings(main_window, content_kind, Some((window, selected_pane)));

        let Some(state) = self.get_mut_pane(main_window, window, selected_pane) else {
            return Task::done(Message::Notification(Toast::warn(
                "No focused pane found".to_string(),
            )));
        };

        if let Some((Some(cfg), _, _)) = &synced
            && (state.settings.visual_config.is_none() || state.content.kind() != content_kind)
        {
            state.settings.visual_config = Some(cfg.clone());
        } else if state.content.kind() != content_kind {
            state.settings.visual_config = None;
        }

        let previous_ticker = state.stream_pair();
        if previous_ticker.is_some() && previous_ticker != Some(ticker_info) {
            state.link_group = None;
        }

        let streams = state.set_content_and_streams(vec![ticker_info], content_kind);

        if let Some((_, studies, clusters)) = &synced {
            state.apply_synced_settings(studies, clusters);
        }

        let pane_id = state.unique_id();
        self.streams.extend(streams.iter());

        for stream in &streams {
            if let StreamKind::Kline { .. } = stream {
                return kline_fetch_task(self.layout_id, pane_id, *stream, None, None);
            }
        }

        Task::none()
    }

    pub fn switch_tickers_in_group(
        &mut self,
        main_window: window::Id,
        ticker_info: TickerInfo,
    ) -> Task<Message> {
        if self.focus.is_none()
            && self.panes.len() == 1
            && let Some((pane_id, _)) = self.panes.iter().next()
        {
            self.focus = Some((main_window, *pane_id));
        }

        let link_group = self.focus.and_then(|(window, pane)| {
            self.get_pane(main_window, window, pane)
                .and_then(|state| state.link_group)
        });

        if let Some(group) = link_group {
            let pane_infos: Vec<(window::Id, pane_grid::Pane, ContentKind)> = self
                .iter_all_panes_mut(main_window)
                .filter_map(|(window, pane, state)| {
                    if state.link_group == Some(group) {
                        Some((window, pane, state.content.kind()))
                    } else {
                        None
                    }
                })
                .collect();

            let tasks: Vec<Task<Message>> = pane_infos
                .iter()
                .map(|(window, pane, content_kind)| {
                    self.init_pane(main_window, *window, *pane, ticker_info, *content_kind)
                })
                .collect();

            Task::batch(tasks)
        } else if let Some((window, pane)) = self.focus {
            if let Some(state) = self.get_mut_pane(main_window, window, pane) {
                let content_kind = state.content.kind();
                self.init_focused_pane(main_window, ticker_info, content_kind)
            } else {
                Task::done(Message::Notification(Toast::warn(
                    "Couldn't get focused pane's content".to_string(),
                )))
            }
        } else {
            Task::done(Message::Notification(Toast::warn(
                "No link group or focused pane found".to_string(),
            )))
        }
    }

    pub fn toggle_trade_fetch(&mut self, is_enabled: bool, main_window: &Window) {
        exchange::fetcher::toggle_trade_fetch(is_enabled);

        self.iter_all_panes_mut(main_window.id)
            .for_each(|(_, _, state)| {
                if let pane::Content::Kline { chart, kind, .. } = &mut state.content
                    && matches!(kind, data::chart::KlineChartKind::Footprint { .. })
                    && let Some(c) = chart
                {
                    c.reset_request_handler();

                    if !is_enabled {
                        state.status = pane::Status::Ready;
                    }
                }
                state.sync_footprint_exchange_notice();
            });
    }

    pub fn set_trade_history_lookback(&mut self, days: u32, main_window: &Window) {
        exchange::fetcher::set_trade_history_lookback_days(days);

        self.iter_all_panes_mut(main_window.id)
            .for_each(|(_, _, state)| {
                if let pane::Content::Kline { chart, kind, .. } = &mut state.content
                    && matches!(kind, data::chart::KlineChartKind::Footprint { .. })
                    && let Some(c) = chart
                {
                    c.reset_request_handler();
                    c.invalidate_unfetched_empty_footprints();
                    c.invalidate_all();
                }
                state.sync_footprint_exchange_notice();
            });
    }

    pub fn distribute_fetched_data(
        &mut self,
        main_window: window::Id,
        pane_id: uuid::Uuid,
        data: FetchedData,
        stream_type: StreamKind,
    ) -> Task<Message> {
        // The pane may show another ticker by the time an answer comes.
        let is_stale = self
            .get_mut_pane_state_by_uuid(main_window, pane_id)
            .is_some_and(|pane| !pane.streams.matches_trades(&stream_type));
        if is_stale {
            log::warn!("Dropping data of {stream_type:?}: the pane does not show it any more");
        }

        match data {
            FetchedData::Trades { batch, .. } => {
                let stream_ti = stream_type.ticker_info();
                if !batch.is_empty()
                    && let Err(reason) =
                        self.insert_fetched_trades(main_window, pane_id, stream_ti, &batch)
                {
                    return self.handle_error(Some(pane_id), &reason, main_window);
                }
            }
            FetchedData::Klines { data, req_id } => {
                let mut triggered = Vec::new();
                if let Some(pane_state) = self.get_mut_pane_state_by_uuid(main_window, pane_id) {
                    if !is_stale {
                        pane_state.status = pane::Status::Ready;
                    }

                    if let StreamKind::Kline {
                        timeframe,
                        ticker_info,
                    } = stream_type
                    {
                        if !is_stale {
                            pane_state.insert_hist_klines(req_id, timeframe, ticker_info, &data);
                        }
                        triggered = data::AlertStore::check_offline_klines(
                            &ticker_info.ticker,
                            timeframe,
                            &data,
                        );
                    }
                }

                if !triggered.is_empty() {
                    let mut seen_ids = std::collections::HashSet::new();
                    for alert in &triggered {
                        if seen_ids.insert(alert.id) {
                            let notif_body = format!(
                                "{} reached {:.2} ({})",
                                alert.ticker_symbol, alert.target_price, alert.condition
                            );
                            crate::notification::send_desktop_notification(
                                "🔔 Price Alert",
                                &notif_body,
                            );
                        }
                    }

                    self.iter_all_panes_mut(main_window).for_each(|(_, _, ps)| {
                        let pid = ps.unique_id();
                        let mut to_add = Vec::new();
                        if let pane::Content::Kline { chart: Some(c), .. } = &mut ps.content {
                            for alert in &triggered {
                                let matches_pane = alert.is_synced
                                    || alert.pane_id.is_none()
                                    || alert.pane_id == Some(pid);
                                if matches_pane && c.alerts.iter().any(|a| a.id == alert.id) {
                                    c.alerts.iter_mut().for_each(|a| {
                                        if a.id == alert.id {
                                            a.status = data::chart::alert::AlertStatus::Triggered;
                                            a.triggered_at = alert.triggered_at;
                                        }
                                    });
                                    c.invalidate_all();
                                    to_add.push(Toast::info(format!(
                                        "🔔 Price Alert: {} reached {:.2} ({})",
                                        alert.ticker_symbol, alert.target_price, alert.condition
                                    )));
                                }
                            }
                        }
                        if !to_add.is_empty() {
                            ps.notifications.extend(to_add);
                        }
                    });
                }
            }
            _ if is_stale => {}
            FetchedData::OI { data, req_id } => {
                if let Some(pane_state) = self.get_mut_pane_state_by_uuid(main_window, pane_id) {
                    pane_state.status = pane::Status::Ready;

                    if let StreamKind::Kline { .. } = stream_type {
                        pane_state.insert_hist_oi(req_id, &data);
                    }
                }
            }
            FetchedData::FundingRates { data, req_id } => {
                if let Some(pane_state) = self.get_mut_pane_state_by_uuid(main_window, pane_id) {
                    pane_state.status = pane::Status::Ready;

                    if let StreamKind::Kline { .. } = stream_type {
                        pane_state.insert_funding_rates(req_id, &data);
                    }
                }
            }
            FetchedData::SpotKlines { data, req_id } => {
                if let Some(pane_state) = self.get_mut_pane_state_by_uuid(main_window, pane_id) {
                    pane_state.status = pane::Status::Ready;

                    if let StreamKind::Kline { .. } = stream_type {
                        pane_state.insert_spot_klines(req_id, &data);
                    }
                }
            }
            FetchedData::NetOiData { data, req_id } => {
                if let Some(pane_state) = self.get_mut_pane_state_by_uuid(main_window, pane_id) {
                    pane_state.status = pane::Status::Ready;

                    if let StreamKind::Kline { .. } = stream_type {
                        pane_state.insert_net_oi_data(req_id, &data);
                    }
                }
            }
        }

        Task::none()
    }

    fn insert_fetched_trades(
        &mut self,
        main_window: window::Id,
        pane_id: uuid::Uuid,
        stream_ti: TickerInfo,
        trades: &[Trade],
    ) -> Result<(), DashboardError> {
        let pane_state = self
            .get_mut_pane_state_by_uuid(main_window, pane_id)
            .ok_or_else(|| {
                DashboardError::Unknown(
                    "No matching pane state found for fetched trades".to_string(),
                )
            })?;

        let shown = match &pane_state.content {
            pane::Content::Kline { chart, .. } => chart.as_ref().map(|c| c.ticker_info.ticker),
            _ => None,
        };
        if shown.is_some_and(|ticker| ticker != stream_ti.ticker) {
            log::warn!(
                "Dropping stale fetched trades for {:?}, current chart is {shown:?}",
                stream_ti.ticker
            );
            return Ok(());
        }

        match &mut pane_state.status {
            pane::Status::Loading(exchange::fetcher::InfoKind::FetchingTrades(count)) => {
                *count += trades.len();
            }
            _ => {
                pane_state.status = pane::Status::Loading(
                    exchange::fetcher::InfoKind::FetchingTrades(trades.len()),
                );
            }
        }

        match &mut pane_state.content {
            pane::Content::Kline { chart, .. } => {
                if let Some(c) = chart {
                    c.insert_fetched_trades_buffered(trades);
                    Ok(())
                } else {
                    Err(DashboardError::Unknown(
                        "fetched trades but no chart found".to_string(),
                    ))
                }
            }
            _ => Err(DashboardError::Unknown(
                "No matching chart found for fetched trades".to_string(),
            )),
        }
    }

    pub fn update_latest_klines(
        &mut self,
        stream: &StreamKind,
        kline: &Kline,
        main_window: window::Id,
    ) -> Task<Message> {
        let mut found_match = false;
        let mut all_triggered = Vec::new();

        self.iter_all_panes_mut(main_window)
            .for_each(|(_, _, pane_state)| {
                if pane_state.matches_stream(stream) {
                    match &mut pane_state.content {
                        pane::Content::Kline { chart: Some(c), .. } => {
                            let prev_p = c.current_price().unwrap_or(kline.close.to_f32_lossy());
                            let (low_p, high_p) = data::chart::alert::unseen_extremes(
                                c.known_kline(kline.time).as_ref(),
                                prev_p,
                                kline,
                            );
                            c.update_latest_kline(kline);
                            let cur_p = kline.close.to_f32_lossy();
                            let symbol = c.ticker_info.ticker.display_symbol_and_type().0;
                            let triggered = data::AlertStore::check_price_triggers_range(
                                &symbol, prev_p, low_p, high_p, cur_p,
                            );
                            all_triggered.extend(triggered);
                        }
                        pane::Content::Comparison(Some(c)) => {
                            c.update_latest_kline(&stream.ticker_info(), kline);
                        }
                        _ => {}
                    }
                    pane_state.mark_dirty();
                    found_match = true;
                }
            });

        if !all_triggered.is_empty() {
            let mut seen_ids = std::collections::HashSet::new();
            for alert in &all_triggered {
                if seen_ids.insert(alert.id) {
                    let notif_body = format!(
                        "{} reached {:.2} ({})",
                        alert.ticker_symbol, alert.target_price, alert.condition
                    );
                    crate::notification::send_desktop_notification("🔔 Price Alert", &notif_body);
                }
            }

            self.iter_all_panes_mut(main_window)
                .for_each(|(_, _, pane_state)| {
                    let pane_id = pane_state.unique_id();
                    let mut triggered_toasts = Vec::new();
                    if let pane::Content::Kline { chart: Some(c), .. } = &mut pane_state.content {
                        for alert in &all_triggered {
                            let matches_pane = alert.is_synced
                                || alert.pane_id.is_none()
                                || alert.pane_id == Some(pane_id);
                            if matches_pane && c.alerts.iter().any(|a| a.id == alert.id) {
                                c.alerts.iter_mut().for_each(|a| {
                                    if a.id == alert.id {
                                        a.status = data::chart::alert::AlertStatus::Triggered;
                                        a.triggered_at = alert.triggered_at;
                                    }
                                });
                                c.invalidate_all();
                                let notif_body = format!(
                                    "{} reached {:.2} ({})",
                                    alert.ticker_symbol, alert.target_price, alert.condition
                                );
                                triggered_toasts
                                    .push(Toast::info(format!("🔔 Price Alert: {notif_body}")));
                            }
                        }
                    }
                    if !triggered_toasts.is_empty() {
                        pane_state.notifications.extend(triggered_toasts);
                    }
                });
        }

        if found_match {
            Task::none()
        } else {
            log::debug!("{stream:?} stream had no matching panes - dropping");
            self.refresh_streams(main_window)
        }
    }

    pub fn update_depth_and_trades(
        &mut self,
        stream: &StreamKind,
        depth_update_t: u64,
        depth: &Arc<Depth>,
        trades_buffer: &[Trade],
        main_window: window::Id,
    ) -> Task<Message> {
        let mut found_match = false;
        let mut all_triggered = Vec::new();
        let ticker = stream.ticker_info().ticker;
        let is_trade_source = self.streams.is_trade_source(stream);

        self.iter_all_panes_mut(main_window)
            .for_each(|(_, _, pane_state)| {
                let exact_match = pane_state.matches_stream(stream);
                // the ticker's trades come with each of its depth streams; a pane takes them
                // from its own one, or else from the one all such panes share
                let trade_match = !exact_match
                    && is_trade_source
                    && !pane_state.streams.has_trades_of(ticker)
                    && pane_state.matches_trades(stream);

                if exact_match || (trade_match && !trades_buffer.is_empty()) {
                    match &mut pane_state.content {
                        pane::Content::Heatmap { chart: Some(c), .. } if exact_match => {
                            c.insert_datapoint(trades_buffer, depth_update_t, Arc::clone(depth));
                        }
                        #[cfg(feature = "shader-heatmap")]
                        pane::Content::ShaderHeatmap { chart: Some(c), .. } if exact_match => {
                            c.insert_datapoint(trades_buffer, depth_update_t, depth);
                        }
                        pane::Content::Kline { chart: Some(c), .. } => {
                            if exact_match {
                                c.insert_depth(depth_update_t, depth);
                            }
                            if !trades_buffer.is_empty() {
                                let prev_p = c.current_price();
                                c.insert_trades_buffer(trades_buffer);
                                let cur_p = c.current_price();
                                if let (Some(prev), Some(cur)) = (prev_p, cur_p) {
                                    let symbol = c.ticker_info.ticker.display_symbol_and_type().0;
                                    let mut min_p = prev.min(cur);
                                    let mut max_p = prev.max(cur);
                                    for t in trades_buffer {
                                        let p = t.price.to_f32_lossy();
                                        if p < min_p {
                                            min_p = p;
                                        }
                                        if p > max_p {
                                            max_p = p;
                                        }
                                    }
                                    let triggered = data::AlertStore::check_price_triggers_range(
                                        &symbol, prev, min_p, max_p, cur,
                                    );
                                    all_triggered.extend(triggered);
                                }
                            }
                        }
                        pane::Content::TimeAndSales(Some(p)) if !trades_buffer.is_empty() => {
                            p.insert_buffer_tagged(&stream.ticker_info(), trades_buffer);
                        }
                        pane::Content::Ladder(Some(panel)) if exact_match => {
                            panel.insert_buffers(depth_update_t, depth, trades_buffer);
                        }
                        _ => {}
                    }
                    pane_state.mark_dirty();
                    found_match = true;
                }
            });

        if !all_triggered.is_empty() {
            let mut seen_ids = std::collections::HashSet::new();
            for alert in &all_triggered {
                if seen_ids.insert(alert.id) {
                    let notif_body = format!(
                        "{} reached {:.2} ({})",
                        alert.ticker_symbol, alert.target_price, alert.condition
                    );
                    crate::notification::send_desktop_notification("🔔 Price Alert", &notif_body);
                }
            }

            self.iter_all_panes_mut(main_window)
                .for_each(|(_, _, pane_state)| {
                    let pane_id = pane_state.unique_id();
                    let mut triggered_toasts = Vec::new();
                    if let pane::Content::Kline { chart: Some(c), .. } = &mut pane_state.content {
                        for alert in &all_triggered {
                            let matches_pane = alert.is_synced
                                || alert.pane_id.is_none()
                                || alert.pane_id == Some(pane_id);
                            if matches_pane && c.alerts.iter().any(|a| a.id == alert.id) {
                                c.alerts.iter_mut().for_each(|a| {
                                    if a.id == alert.id {
                                        a.status = data::chart::alert::AlertStatus::Triggered;
                                        a.triggered_at = alert.triggered_at;
                                    }
                                });
                                c.invalidate_all();
                                let notif_body = format!(
                                    "{} reached {:.2} ({})",
                                    alert.ticker_symbol, alert.target_price, alert.condition
                                );
                                triggered_toasts
                                    .push(Toast::info(format!("🔔 Price Alert: {notif_body}")));
                            }
                        }
                    }
                    if !triggered_toasts.is_empty() {
                        pane_state.notifications.extend(triggered_toasts);
                    }
                });
        }

        if found_match {
            Task::none()
        } else {
            log::debug!("No matching pane found for the stream: {stream:?}");
            self.refresh_streams(main_window)
        }
    }

    pub fn invalidate_all_panes(&mut self, main_window: window::Id) {
        self.iter_all_panes_mut(main_window)
            .for_each(|(_, _, state)| {
                let _ = state.invalidate(Instant::now());
            });
    }

    pub fn theme_updated(&mut self, main_window: window::Id, theme: &iced_core::Theme) {
        self.iter_all_panes_mut(main_window)
            .for_each(|(_, _, state)| {
                state.content.update_theme(theme);
            });
    }

    pub fn park_for_inactive_layout(&mut self, main_window: window::Id) {
        self.iter_all_panes_mut(main_window)
            .for_each(|(_, _, state)| state.park_for_inactive_layout());
    }

    pub fn needs_tick(&self, main_window: window::Id) -> bool {
        self.iter_all_panes(main_window)
            .any(|(_, _, state)| state.needs_tick())
    }

    pub fn tick(&mut self, now: Instant, main_window: window::Id) -> Task<Message> {
        let mut tasks = vec![];
        let layout_id = self.layout_id;
        let mut needs_refresh = false;

        self.iter_all_panes_mut(main_window)
            .for_each(|(_window_id, _pane, state)| match state.tick(now) {
                Some(pane::Action::Chart(action)) => match action {
                    chart::Action::ErrorOccurred(err) => {
                        state.status = pane::Status::Ready;
                        state.notifications.push(Toast::error(err.to_string()));
                    }
                    chart::Action::RequestFetch(reqs) => {
                        tasks.push(request_fetch_many(
                            state,
                            layout_id,
                            reqs.into_iter().map(|r| (r.req_id, r.fetch, r.stream)),
                        ));
                    }
                    chart::Action::RequestPalette => {}
                },
                Some(pane::Action::Panel(_action)) => {}
                Some(pane::Action::ResolveStreams(streams)) => {
                    tasks.push(Task::done(Message::ResolveStreams(
                        state.unique_id(),
                        streams,
                    )));
                }
                Some(pane::Action::ResolveContent) => match state.stream_pair_kind() {
                    Some(StreamPairKind::MultiSource(tickers)) => {
                        state.set_content_and_streams(tickers, state.content.kind());
                        needs_refresh = true;
                    }
                    Some(StreamPairKind::SingleSource(ticker)) => {
                        state.set_content_and_streams(vec![ticker], state.content.kind());
                        needs_refresh = true;
                    }
                    None => {}
                },
                None => {}
            });

        if needs_refresh {
            tasks.push(self.refresh_streams(main_window));
        }

        Task::batch(tasks)
    }

    pub fn resolve_streams(
        &mut self,
        main_window: window::Id,
        pane_id: uuid::Uuid,
        streams: Vec<StreamKind>,
    ) -> Task<Message> {
        if let Some(state) = self.get_mut_pane_state_by_uuid(main_window, pane_id) {
            state.streams = ResolvedStream::Ready(streams.clone());
            if let pane::Content::Kline { kind, chart, .. } = &state.content {
                let chart_kind = chart.as_ref().map_or(kind, |c| &c.kind);
                if matches!(chart_kind, data::chart::KlineChartKind::Footprint { .. }) {
                    state.sync_footprint_streams();
                }
            }
        }
        self.refresh_streams(main_window)
    }

    /// One liquidation stream per supported ticker shown by a Time & Sales pane that has
    /// liquidations turned on. Nothing is opened while no such pane exists.
    pub fn liquidation_subscriptions(
        &self,
    ) -> Subscription<(TickerInfo, exchange::liquidation::LiquidationEvent)> {
        use iced::futures::StreamExt;

        let mut tickers: Vec<TickerInfo> = Vec::new();
        let states = self.panes.iter().map(|(_, s)| s).chain(
            self.popout
                .values()
                .flat_map(|(panes, _)| panes.iter().map(|(_, s)| s)),
        );
        for state in states {
            if let pane::Content::TimeAndSales(Some(panel)) = &state.content
                && panel.config.show_liquidations
            {
                for ti in panel.tickers() {
                    if exchange::liquidation::is_supported(ti.exchange())
                        && !tickers.iter().any(|t| t.ticker == ti.ticker)
                    {
                        tickers.push(*ti);
                    }
                }
            }
        }

        Subscription::batch(tickers.into_iter().map(|ti| {
            Subscription::run_with(ti, |ti: &TickerInfo| {
                let ti = *ti;
                exchange::liquidation::connect_liquidation_stream(ti).map(move |e| (ti, e))
            })
        }))
    }

    /// Hands a liquidation stream event to every Time & Sales pane showing that ticker.
    pub fn ingest_liquidations(
        &mut self,
        main_window: window::Id,
        ticker_info: TickerInfo,
        event: exchange::liquidation::LiquidationEvent,
    ) {
        for (_, _, state) in self.iter_all_panes_mut(main_window) {
            if let pane::Content::TimeAndSales(Some(panel)) = &mut state.content
                && panel.wants_liquidations_for(&ticker_info)
            {
                panel.on_liquidation_event(ticker_info, event.clone());
                state.mark_dirty();
            }
        }
    }

    pub fn market_subscriptions(&self) -> Subscription<exchange::Event> {
        let unique_streams = self
            .streams
            .combined_used()
            .flat_map(|(exchange, specs)| {
                let mut subs = vec![];

                if !specs.depth.is_empty() {
                    let depth_subs = specs
                        .depth
                        .iter()
                        .map(|(ticker, aggr, push_freq)| {
                            let tick_mltp = match aggr {
                                StreamTicksize::Client => None,
                                StreamTicksize::ServerSide(tick_mltp) => Some(*tick_mltp),
                            };
                            depth_subscription(*ticker, tick_mltp, *push_freq)
                        })
                        .collect::<Vec<_>>();

                    if !depth_subs.is_empty() {
                        subs.push(Subscription::batch(depth_subs));
                    }
                }

                let kline_params = specs
                    .kline
                    .iter()
                    .map(|(ticker, timeframe)| (*ticker, *timeframe))
                    .collect::<Vec<_>>();

                if !kline_params.is_empty() {
                    subs.push(kline_subscription(exchange, kline_params));
                }

                subs
            })
            .collect::<Vec<Subscription<exchange::Event>>>();

        Subscription::batch(unique_streams)
    }

    fn refresh_streams(&mut self, main_window: window::Id) -> Task<Message> {
        let all_pane_streams = self
            .iter_all_panes(main_window)
            .flat_map(|(_, _, pane_state)| pane_state.streams.ready_iter().into_iter().flatten());
        self.streams = UniqueStreams::from(all_pane_streams);

        Task::none()
    }
}

fn request_fetch(
    state: &mut pane::State,
    layout_id: uuid::Uuid,
    req_id: uuid::Uuid,
    fetch: FetchRange,
    stream: Option<StreamKind>,
) -> Task<Message> {
    let pane_id = state.unique_id();

    match fetch {
        FetchRange::Kline(from, to) => {
            if from >= to {
                return Task::none();
            }

            let kline_stream = {
                if let Some(s) = stream {
                    Some((s, pane_id))
                } else {
                    state.streams.find_ready_map(|stream| {
                        if let StreamKind::Kline { .. } = stream {
                            Some((*stream, pane_id))
                        } else {
                            None
                        }
                    })
                }
            };

            if let Some((stream, pane_uid)) = kline_stream {
                return kline_fetch_task(
                    layout_id,
                    pane_uid,
                    stream,
                    Some(req_id),
                    Some((from, to)),
                );
            }
        }
        FetchRange::OpenInterest(from, to) => {
            if from >= to {
                return Task::none();
            }

            let kline_stream = {
                if let Some(s) = stream {
                    Some((s, pane_id))
                } else {
                    state.streams.find_ready_map(|stream| {
                        if let StreamKind::Kline { .. } = stream {
                            Some((*stream, pane_id))
                        } else {
                            None
                        }
                    })
                }
            };

            if let Some((stream, pane_uid)) = kline_stream {
                return oi_fetch_task(layout_id, pane_uid, stream, Some(req_id), Some((from, to)));
            }
        }
        FetchRange::Trades(from_time, to_time) => {
            let trade_info = stream
                .and_then(|s| match s {
                    StreamKind::DepthAndTrades { ticker_info, .. } => {
                        Some((ticker_info, pane_id, s))
                    }
                    _ => None,
                })
                .or_else(|| {
                    state.streams.find_ready_map(|stream| {
                        if let StreamKind::DepthAndTrades { ticker_info, .. } = stream {
                            Some((*ticker_info, pane_id, *stream))
                        } else {
                            None
                        }
                    })
                })
                .or_else(|| {
                    let ti = if let pane::Content::Kline { chart: Some(c), .. } = &state.content {
                        Some(c.ticker_info)
                    } else {
                        state.stream_pair()
                    };
                    ti.map(|ti| {
                        let depth_aggr = if ti.exchange().is_depth_client_aggr() {
                            StreamTicksize::Client
                        } else {
                            StreamTicksize::ServerSide(
                                state
                                    .settings
                                    .tick_multiply
                                    .unwrap_or(exchange::TickMultiplier(1)),
                            )
                        };
                        let fallback_stream = StreamKind::DepthAndTrades {
                            ticker_info: ti,
                            depth_aggr,
                            push_freq: exchange::PushFrequency::ServerDefault,
                        };
                        (ti, pane_id, fallback_stream)
                    })
                });

            if let Some((ticker_info, pane_id, stream)) = trade_info {
                state.sync_footprint_exchange_notice();
                state.sync_footprint_streams();
                let exchange_folder = match ticker_info.exchange() {
                    Exchange::BinanceSpot | Exchange::BinanceLinear | Exchange::BinanceInverse => {
                        "binance"
                    }
                    Exchange::BybitSpot | Exchange::BybitLinear | Exchange::BybitInverse => "bybit",
                    Exchange::OkexSpot | Exchange::OkexLinear | Exchange::OkexInverse => "okex",
                    Exchange::HyperliquidSpot | Exchange::HyperliquidLinear => "hyperliquid",
                    Exchange::MexcSpot | Exchange::MexcLinear | Exchange::MexcInverse => "mexc",
                    Exchange::CoinbaseSpot => "coinbase",
                };
                let data_path = data::data_path(Some(&format!("market_data/{exchange_folder}/")));

                let (task, handle) = Task::sip(
                    fetch_trades_batched(ticker_info, from_time, to_time, data_path),
                    move |batch| {
                        let data = FetchedData::Trades {
                            batch,
                            until_time: to_time,
                        };
                        Message::DistributeFetchedData {
                            layout_id,
                            pane_id,
                            data,
                            stream,
                        }
                    },
                    move |result| match result {
                        Ok(covered_until) => Message::TradeFetchBatchDone {
                            pane_id,
                            req_id,
                            ticker_info,
                            from_time,
                            covered_until,
                        },
                        Err(err) => Message::FetchFailed {
                            pane_id,
                            req_id: Some(req_id),
                            ticker_info,
                            is_trades: true,
                            error: DashboardError::Fetch(err.to_string()),
                        },
                    },
                )
                .abortable();

                if let pane::Content::Kline { chart, .. } = &mut state.content
                    && let Some(c) = chart
                {
                    c.add_trade_fetch_handle(handle.abort_on_drop());
                }

                return task;
            }
        }
        FetchRange::FundingRate(from, to) => {
            let kline_stream = {
                if let Some(s) = stream {
                    Some((s, pane_id))
                } else {
                    state.streams.find_ready_map(|stream| {
                        if let StreamKind::Kline { .. } = stream {
                            Some((*stream, pane_id))
                        } else {
                            None
                        }
                    })
                }
            };

            if let Some((stream, pane_uid)) = kline_stream {
                return funding_fetch_task(
                    layout_id,
                    pane_uid,
                    stream,
                    Some(req_id),
                    Some((from, to)),
                );
            }
        }
        FetchRange::SpotKline(from, to) => {
            let kline_stream = {
                if let Some(s) = stream {
                    Some((s, pane_id))
                } else {
                    state.streams.find_ready_map(|stream| {
                        if let StreamKind::Kline { .. } = stream {
                            Some((*stream, pane_id))
                        } else {
                            None
                        }
                    })
                }
            };

            if let Some((stream, pane_uid)) = kline_stream {
                return spot_kline_fetch_task(
                    layout_id,
                    pane_uid,
                    stream,
                    Some(req_id),
                    Some((from, to)),
                );
            }
        }
        FetchRange::NetOiData { days, interval } => {
            let kline_stream = {
                if let Some(s) = stream {
                    Some((s, pane_id))
                } else {
                    state.streams.find_ready_map(|stream| {
                        if let StreamKind::Kline { .. } = stream {
                            Some((*stream, pane_id))
                        } else {
                            None
                        }
                    })
                }
            };

            if let Some((stream, pane_uid)) = kline_stream {
                return net_oi_fetch_task(
                    layout_id,
                    pane_uid,
                    stream,
                    Some(req_id),
                    days,
                    interval,
                );
            }
        }
    }

    Task::none()
}

fn request_fetch_many(
    state: &mut pane::State,
    layout_id: uuid::Uuid,
    reqs: impl IntoIterator<Item = (uuid::Uuid, FetchRange, Option<StreamKind>)>,
) -> Task<Message> {
    let tasks = reqs
        .into_iter()
        .map(|(req_id, fetch, stream)| request_fetch(state, layout_id, req_id, fetch, stream))
        .collect::<Vec<_>>();
    Task::batch(tasks)
}

fn oi_fetch_task(
    layout_id: uuid::Uuid,
    pane_id: uuid::Uuid,
    stream: StreamKind,
    req_id: Option<uuid::Uuid>,
    range: Option<(u64, u64)>,
) -> Task<Message> {
    let update_status = Task::done(Message::ChangePaneStatus(
        pane_id,
        pane::Status::Loading(exchange::fetcher::InfoKind::FetchingOI),
    ));

    let fetch_task = match stream {
        StreamKind::Kline {
            ticker_info,
            timeframe,
        } => Task::perform(
            adapter::fetch_open_interest(ticker_info.ticker, timeframe, range)
                .map_err(|err| format!("{err}")),
            move |result| match result {
                Ok(oi) => {
                    let data = FetchedData::OI { data: oi, req_id };
                    Message::DistributeFetchedData {
                        layout_id,
                        pane_id,
                        data,
                        stream,
                    }
                }
                Err(err) => Message::FetchFailed {
                    pane_id,
                    req_id,
                    ticker_info,
                    is_trades: false,
                    error: DashboardError::Fetch(err),
                },
            },
        ),
        _ => Task::none(),
    };

    update_status.chain(fetch_task)
}

fn funding_fetch_task(
    layout_id: uuid::Uuid,
    pane_id: uuid::Uuid,
    stream: StreamKind,
    req_id: Option<uuid::Uuid>,
    range: Option<(u64, u64)>,
) -> Task<Message> {
    let update_status = Task::done(Message::ChangePaneStatus(
        pane_id,
        pane::Status::Loading(exchange::fetcher::InfoKind::FetchingMarketPulse),
    ));

    let fetch_task = match stream {
        StreamKind::Kline { ticker_info, .. } => {
            let ticker = ticker_info.ticker;
            Task::perform(
                binance::fetch_funding_rates(ticker, range, Some(500))
                    .map_err(|err| format!("{err}")),
                move |result| match result {
                    Ok(rates) => {
                        let data = FetchedData::FundingRates {
                            data: rates,
                            req_id,
                        };
                        Message::DistributeFetchedData {
                            layout_id,
                            pane_id,
                            data,
                            stream,
                        }
                    }
                    Err(err) => Message::FetchFailed {
                        pane_id,
                        req_id,
                        ticker_info,
                        is_trades: false,
                        error: DashboardError::Fetch(err),
                    },
                },
            )
        }
        _ => Task::none(),
    };

    update_status.chain(fetch_task)
}

fn spot_kline_fetch_task(
    layout_id: uuid::Uuid,
    pane_id: uuid::Uuid,
    stream: StreamKind,
    req_id: Option<uuid::Uuid>,
    range: Option<(u64, u64)>,
) -> Task<Message> {
    let update_status = Task::done(Message::ChangePaneStatus(
        pane_id,
        pane::Status::Loading(exchange::fetcher::InfoKind::FetchingMarketPulse),
    ));

    let fetch_task = match stream {
        StreamKind::Kline {
            ticker_info,
            timeframe,
        } => {
            // Convert perp ticker to spot symbol
            if let Some(spot_symbol) = binance::perp_to_spot_symbol(&ticker_info.ticker) {
                Task::perform(
                    async move {
                        binance::fetch_spot_klines(&spot_symbol, timeframe, range, Some(500))
                            .await
                            .map_err(|err| format!("{err}"))
                    },
                    move |result| match result {
                        Ok(klines) => {
                            let data = FetchedData::SpotKlines {
                                data: klines,
                                req_id,
                            };
                            Message::DistributeFetchedData {
                                layout_id,
                                pane_id,
                                data,
                                stream,
                            }
                        }
                        Err(err) => Message::FetchFailed {
                            pane_id,
                            req_id,
                            ticker_info,
                            is_trades: false,
                            error: DashboardError::Fetch(err),
                        },
                    },
                )
            } else {
                Task::none()
            }
        }
        _ => Task::none(),
    };

    update_status.chain(fetch_task)
}

fn net_oi_fetch_task(
    layout_id: uuid::Uuid,
    pane_id: uuid::Uuid,
    stream: StreamKind,
    req_id: Option<uuid::Uuid>,
    days: u16,
    interval: NetOiInterval,
) -> Task<Message> {
    let update_status = Task::done(Message::ChangePaneStatus(
        pane_id,
        pane::Status::Loading(exchange::fetcher::InfoKind::FetchingNetOi),
    ));
    let ticker_info = stream.ticker_info();

    let fetch_task = Task::perform(
        async move {
            bitcoincounterflow::fetch_net_oi_data(days, interval)
                .await
                .map_err(|err| format!("{err}"))
        },
        move |result| match result {
            Ok(data) => {
                let data = FetchedData::NetOiData { data, req_id };
                Message::DistributeFetchedData {
                    layout_id,
                    pane_id,
                    data,
                    stream,
                }
            }
            Err(err) => Message::FetchFailed {
                pane_id,
                req_id,
                ticker_info,
                is_trades: false,
                error: DashboardError::Fetch(err),
            },
        },
    );

    update_status.chain(fetch_task)
}

fn kline_fetch_task(
    layout_id: uuid::Uuid,
    pane_id: uuid::Uuid,
    stream: StreamKind,
    req_id: Option<uuid::Uuid>,
    range: Option<(u64, u64)>,
) -> Task<Message> {
    let update_status = Task::done(Message::ChangePaneStatus(
        pane_id,
        pane::Status::Loading(exchange::fetcher::InfoKind::FetchingKlines),
    ));

    let fetch_task = match stream {
        StreamKind::Kline {
            ticker_info,
            timeframe,
        } => Task::perform(
            adapter::fetch_klines(ticker_info, timeframe, range)
                .map_err(|err| err.to_user_message()),
            move |result| match result {
                Ok(klines) => {
                    let data = FetchedData::Klines {
                        data: klines,
                        req_id,
                    };
                    Message::DistributeFetchedData {
                        layout_id,
                        pane_id,
                        data,
                        stream,
                    }
                }
                Err(err) => Message::FetchFailed {
                    pane_id,
                    req_id,
                    ticker_info,
                    is_trades: false,
                    error: DashboardError::Fetch(err.to_string()),
                },
            },
        ),
        _ => Task::none(),
    };

    update_status.chain(fetch_task)
}

pub fn fetch_trades_batched(
    ticker_info: TickerInfo,
    from_time: u64,
    to_time: u64,
    data_path: PathBuf,
) -> impl Straw<u64, Vec<Trade>, AdapterError> {
    let server = crate::connector::fetcher::active_server_client();
    crate::connector::fetcher::fetch_trades_paged(
        server,
        ticker_info,
        from_time,
        to_time,
        data_path,
    )
}

pub fn depth_subscription(
    ticker_info: TickerInfo,
    tick_mlpt: Option<TickMultiplier>,
    push_freq: PushFrequency,
) -> Subscription<exchange::Event> {
    let exchange = ticker_info.exchange();

    let config = StreamConfig::new(ticker_info, exchange, tick_mlpt, push_freq);

    match exchange {
        Exchange::BinanceSpot | Exchange::BinanceInverse | Exchange::BinanceLinear => {
            let builder = |cfg: &StreamConfig<TickerInfo>| {
                binance::connect_market_stream(cfg.id, cfg.push_freq)
            };
            Subscription::run_with(config, builder)
        }
        Exchange::BybitSpot | Exchange::BybitLinear | Exchange::BybitInverse => {
            let builder = |cfg: &StreamConfig<TickerInfo>| {
                bybit::connect_market_stream(cfg.id, cfg.push_freq)
            };
            Subscription::run_with(config, builder)
        }
        Exchange::HyperliquidSpot | Exchange::HyperliquidLinear => {
            let builder = |cfg: &StreamConfig<TickerInfo>| {
                hyperliquid::connect_market_stream(cfg.id, cfg.tick_mltp, cfg.push_freq)
            };
            Subscription::run_with(config, builder)
        }
        Exchange::OkexLinear | Exchange::OkexInverse | Exchange::OkexSpot => {
            let builder =
                |cfg: &StreamConfig<TickerInfo>| okex::connect_market_stream(cfg.id, cfg.push_freq);
            Subscription::run_with(config, builder)
        }
        Exchange::MexcLinear | Exchange::MexcInverse | Exchange::MexcSpot => {
            let builder =
                |cfg: &StreamConfig<TickerInfo>| mexc::connect_market_stream(cfg.id, cfg.push_freq);
            Subscription::run_with(config, builder)
        }
        Exchange::CoinbaseSpot => {
            let builder = |cfg: &StreamConfig<TickerInfo>| {
                coinbase::connect_market_stream(cfg.id, cfg.push_freq)
            };
            Subscription::run_with(config, builder)
        }
    }
}

pub fn kline_subscription(
    exchange: Exchange,
    kline_subs: Vec<(TickerInfo, Timeframe)>,
) -> Subscription<exchange::Event> {
    let config = StreamConfig::new(kline_subs, exchange, None, PushFrequency::ServerDefault);
    match exchange {
        Exchange::BinanceSpot | Exchange::BinanceInverse | Exchange::BinanceLinear => {
            let builder = |cfg: &StreamConfig<Vec<(TickerInfo, Timeframe)>>| {
                binance::connect_kline_stream(cfg.id.clone(), cfg.market_type)
            };
            Subscription::run_with(config, builder)
        }
        Exchange::BybitSpot | Exchange::BybitInverse | Exchange::BybitLinear => {
            let builder = |cfg: &StreamConfig<Vec<(TickerInfo, Timeframe)>>| {
                bybit::connect_kline_stream(cfg.id.clone(), cfg.market_type)
            };
            Subscription::run_with(config, builder)
        }
        Exchange::HyperliquidSpot | Exchange::HyperliquidLinear => {
            let builder = |cfg: &StreamConfig<Vec<(TickerInfo, Timeframe)>>| {
                hyperliquid::connect_kline_stream(cfg.id.clone(), cfg.market_type)
            };
            Subscription::run_with(config, builder)
        }
        Exchange::OkexLinear | Exchange::OkexInverse | Exchange::OkexSpot => {
            let builder = |cfg: &StreamConfig<Vec<(TickerInfo, Timeframe)>>| {
                okex::connect_kline_stream(cfg.id.clone(), cfg.market_type)
            };
            Subscription::run_with(config, builder)
        }
        Exchange::MexcLinear | Exchange::MexcInverse | Exchange::MexcSpot => {
            let builder = |cfg: &StreamConfig<Vec<(TickerInfo, Timeframe)>>| {
                mexc::connect_kline_stream(cfg.id.clone(), cfg.market_type)
            };
            Subscription::run_with(config, builder)
        }
        Exchange::CoinbaseSpot => {
            let builder = |cfg: &StreamConfig<Vec<(TickerInfo, Timeframe)>>| {
                coinbase::connect_kline_stream(cfg.id.clone(), cfg.market_type)
            };
            Subscription::run_with(config, builder)
        }
    }
}

#[cfg(test)]
mod tests;

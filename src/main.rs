#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod chart;
pub mod connector;
pub mod journal_media;
mod layout;
mod logger;
mod modal;
pub mod notification;
mod notify;
pub mod profile;
mod screen;
mod style;
pub mod updater;
mod widget;
mod window;

use data::{layout::WindowSpec, sidebar};
use layout::{LayoutId, configuration};
use modal::{LayoutManager, ThemeEditor, audio::AudioStream};
use modal::{dashboard_modal, main_dialog_modal};
use notify::Notifications;
use screen::dashboard::{self, Dashboard};
use widget::{
    confirm_dialog_container,
    toast::{self, Toast},
    tooltip,
};

use iced::{
    Alignment, Element, Length, Subscription, Task, keyboard, padding,
    widget::{
        button, column, container, pane_grid, row, rule, text, tooltip::Position as TooltipPosition,
    },
};
use std::{borrow::Cow, collections::HashMap, vec};

enum AppScreen {
    Splash { start: std::time::Instant },
    Running,
}

fn main() {
    logger::setup(cfg!(debug_assertions)).expect("Failed to initialize logger");
    let _ = data::chart::kline::indicators::loader::initialize_indicator_catalog();
    updater::cleanup_stale_updates();

    let _ = iced::daemon(HawkTerminal::new, HawkTerminal::update, HawkTerminal::view)
        .settings(iced::Settings {
            antialiasing: true,
            fonts: vec![
                Cow::Borrowed(style::AZERET_MONO_BYTES),
                Cow::Borrowed(style::ICONS_BYTES),
            ],
            default_text_size: iced::Pixels(12.0),
            ..Default::default()
        })
        .title(HawkTerminal::title)
        .theme(HawkTerminal::theme)
        .scale_factor(HawkTerminal::scale_factor)
        .subscription(HawkTerminal::subscription)
        .run();
}

struct HawkTerminal {
    screen: AppScreen,
    main_window: window::Window,
    sidebar: dashboard::Sidebar,
    layout_manager: LayoutManager,
    theme_editor: ThemeEditor,
    audio_stream: AudioStream,
    confirm_dialog: Option<screen::ConfirmDialog<Message>>,
    volume_size_unit: exchange::SizeUnit,
    ui_scale_factor: data::ScaleFactor,
    timezone: data::UserTimezone,
    theme: data::Theme,
    notifications: Notifications,
    journal_window: Option<window::Id>,
    journal_mode: data::JournalMode,
    global_settings_category: modal::GlobalSettingsCategory,
    #[cfg(feature = "volume-search")]
    volume_search_modal: modal::volume_search::VolumeSearchModal,
    updater_status: updater::UpdateStatus,
    is_update_modal_open: bool,
    cancel_download_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The backup made when the update download began, or why there is none.
    backup: Result<std::path::PathBuf, String>,
}

#[derive(Debug, Clone)]
enum Message {
    Sidebar(dashboard::sidebar::Message),
    MarketWsEvent(exchange::Event),
    Liquidation(
        exchange::TickerInfo,
        exchange::liquidation::LiquidationEvent,
    ),
    Dashboard {
        /// If `None`, the active layout is used for the event.
        layout_id: Option<uuid::Uuid>,
        event: dashboard::Message,
    },
    Tick(std::time::Instant),
    WindowEvent(window::Event),
    ExitRequested(HashMap<window::Id, WindowSpec>),
    RestartRequested(HashMap<window::Id, WindowSpec>),
    GoBack,
    DataFolderRequested,
    ThemeSelected(data::Theme),
    ScaleFactorChanged(data::ScaleFactor),
    SetTimezone(data::UserTimezone),
    SetMetadataCaching(bool),
    RefreshMetadata,
    SetJournalMode(data::JournalMode),
    ToggleTradeFetch(bool),
    ApplyVolumeSizeUnit(exchange::SizeUnit),
    RemoveNotification(usize),
    SelectGlobalSettingsCategory(modal::GlobalSettingsCategory),
    ToggleDialogModal(Option<screen::ConfirmDialog<Message>>),
    ThemeEditor(modal::theme_editor::Message),
    Layouts(modal::layout_manager::Message),
    AudioStream(modal::audio::Message),
    OfflineAlertsChecked(Vec<data::chart::alert::PriceAlert>),
    AutofillJournalFromActiveChart,
    ToggleActiveReplayPlayPause,
    ClockSyncTick,
    #[cfg(feature = "volume-search")]
    VolumeSearch(modal::volume_search::Message),
    #[cfg(feature = "volume-search")]
    ToggleVolumeSearchSidebar(bool),
    CheckForUpdates,
    UpdateCheckFinished(Result<Option<updater::RemoteRelease>, String>),
    OpenUpdateModal,
    CloseUpdateModal,
    StartDownloadUpdate,
    UpdateDownloadProgress {
        progress: f32,
        bytes_downloaded: u64,
        total_bytes: Option<u64>,
    },
    UpdateDownloadFinished(Result<std::path::PathBuf, String>),
    CancelDownloadUpdate,
    InstallUpdateAndRestart(std::path::PathBuf),
    /// The same once the windows' places are known, so the session is saved before the exit.
    InstallUpdateWithWindows(std::path::PathBuf, HashMap<window::Id, WindowSpec>),
}

impl HawkTerminal {
    fn new() -> (Self, Task<Message>) {
        let saved_state = layout::load_saved_state();
        std::thread::spawn(data::cleanup_old_market_data);

        let (main_window_id, open_main_window) = {
            let (position, size) = saved_state.window();
            let config = window::Settings {
                size,
                position,
                exit_on_close_request: false,
                ..window::settings()
            };
            window::open(config)
        };

        let (mut sidebar, launch_sidebar) = dashboard::Sidebar::new(&saved_state);
        let open_layouts = std::env::var("HAWK_OPEN_LAYOUTS")
            .or_else(|_| std::env::var("FLOWSURFACE_OPEN_LAYOUTS"))
            .is_ok();
        if open_layouts {
            sidebar.state.set_menu(sidebar::Menu::Layout);
        }

        let (audio_stream, audio_init_err) = AudioStream::new(saved_state.audio_cfg);

        let mut state = Self {
            screen: if open_layouts {
                AppScreen::Running
            } else {
                AppScreen::Splash {
                    start: std::time::Instant::now(),
                }
            },
            main_window: window::Window::new(main_window_id),
            layout_manager: saved_state.layout_manager,
            theme_editor: ThemeEditor::new(saved_state.custom_theme),
            audio_stream,
            sidebar,
            confirm_dialog: None,
            timezone: saved_state.timezone,
            ui_scale_factor: saved_state.scale_factor,
            volume_size_unit: saved_state.volume_size_unit,
            theme: saved_state.theme,
            notifications: Notifications::new(),
            journal_window: None,
            journal_mode: saved_state.journal_mode,
            global_settings_category: modal::GlobalSettingsCategory::default(),
            #[cfg(feature = "volume-search")]
            volume_search_modal: modal::volume_search::VolumeSearchModal::new(None, Vec::new()),
            updater_status: updater::UpdateStatus::Idle,
            is_update_modal_open: false,
            cancel_download_flag: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            backup: Err("not made yet".to_string()),
        };

        let edit_layouts = std::env::var("HAWK_EDIT_LAYOUTS")
            .or_else(|_| std::env::var("FLOWSURFACE_EDIT_LAYOUTS"))
            .is_ok();
        if edit_layouts {
            state.layout_manager.edit_mode = modal::layout_manager::Editing::Preview;
        }

        if let Some(err) = audio_init_err {
            state
                .notifications
                .push(Toast::error(format!("Audio disabled: {err}")));
        }

        let active_layout_id = state.layout_manager.active_layout_id().unwrap_or(
            &state
                .layout_manager
                .layouts
                .first()
                .expect("No layouts available")
                .id,
        );
        let load_layout = state.load_layout(active_layout_id.unique, main_window_id);

        for problem in data::take_load_problems() {
            state.notifications.push(Toast::error(problem));
        }

        (
            state,
            open_main_window
                .discard()
                .chain(load_layout)
                .chain(launch_sidebar.map(Message::Sidebar))
                .chain(catch_up_offline_alerts_task())
                .chain(Task::perform(
                    updater::check_for_updates(),
                    Message::UpdateCheckFinished,
                )),
        )
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Liquidation(ticker_info, event) => {
                let main_window_id = self.main_window.id;
                self.active_dashboard_mut()
                    .ingest_liquidations(main_window_id, ticker_info, event);
            }
            Message::MarketWsEvent(event) => {
                let main_window_id = self.main_window.id;
                let dashboard = self.active_dashboard_mut();

                match event {
                    exchange::Event::Connected(exchange) => {
                        log::info!("a stream connected to {exchange} WS");
                        return Task::perform(
                            async move {
                                let _ = exchange::clock::ping_server_time(exchange).await;
                            },
                            |_| Message::Tick(std::time::Instant::now()),
                        );
                    }
                    exchange::Event::Disconnected(exchange, reason) => {
                        log::info!("a stream disconnected from {exchange} WS: {reason:?}");
                    }
                    exchange::Event::DepthReceived(
                        stream,
                        depth_update_t,
                        depth,
                        trades_buffer,
                    ) => {
                        let task = dashboard
                            .update_depth_and_trades(
                                &stream,
                                depth_update_t,
                                &depth,
                                &trades_buffer,
                                main_window_id,
                            )
                            .map(move |msg| Message::Dashboard {
                                layout_id: None,
                                event: msg,
                            });

                        if let Some(msg) = self.audio_stream.try_play_sound(&stream, &trades_buffer)
                        {
                            self.notifications.push(Toast::error(msg));
                        }

                        return task;
                    }
                    exchange::Event::KlineReceived(stream, kline) => {
                        return dashboard
                            .update_latest_klines(&stream, &kline, main_window_id)
                            .map(move |msg| Message::Dashboard {
                                layout_id: None,
                                event: msg,
                            });
                    }
                }
            }
            Message::Tick(now) => {
                if let AppScreen::Splash { start } = self.screen {
                    if now.duration_since(start).as_secs() >= 3 {
                        self.screen = AppScreen::Running;
                    }
                    return Task::none();
                }

                let main_window_id = self.main_window.id;

                return self
                    .active_dashboard_mut()
                    .tick(now, main_window_id)
                    .map(move |msg| Message::Dashboard {
                        layout_id: None,
                        event: msg,
                    });
            }
            Message::ClockSyncTick => {
                return Task::perform(
                    async {
                        for ex in [
                            exchange::Exchange::BinanceLinear,
                            exchange::Exchange::BybitLinear,
                            exchange::Exchange::OkexLinear,
                            exchange::Exchange::HyperliquidLinear,
                        ] {
                            if exchange::clock::is_sync_needed(ex, 60_000) {
                                let _ = exchange::clock::ping_server_time(ex).await;
                            }
                        }
                    },
                    |_| Message::Tick(std::time::Instant::now()),
                );
            }
            Message::WindowEvent(event) => match event {
                window::Event::CloseRequested(window) => {
                    if Some(window) == self.journal_window {
                        self.journal_window = None;
                        self.sidebar.set_journal_window_open(false);
                        self.sidebar.journal.is_shown = false;
                        return window::close(window);
                    }

                    let main_window = self.main_window.id;
                    let dashboard = self.active_dashboard_mut();

                    if window != main_window {
                        dashboard.popout.remove(&window);
                        return window::close(window);
                    }

                    let mut active_windows = dashboard
                        .popout
                        .keys()
                        .copied()
                        .collect::<Vec<window::Id>>();
                    active_windows.push(main_window);

                    return window::collect_window_specs(active_windows, Message::ExitRequested);
                }
            },
            Message::ExitRequested(windows) => {
                let _ = self.save_state_to_disk(&windows); // logged
                return iced::exit();
            }
            Message::RestartRequested(windows) => {
                let _ = self.save_state_to_disk(&windows); // logged
                return self.restart();
            }
            Message::GoBack => {
                let main_window = self.main_window.id;

                if self.confirm_dialog.is_some() {
                    self.confirm_dialog = None;
                } else if self.sidebar.journal.is_image_modal_open() {
                    let (task, _) = self
                        .sidebar
                        .journal
                        .update(screen::dashboard::journal::Message::CloseImageViewer);
                    return task.map(|m| Message::Sidebar(dashboard::sidebar::Message::Journal(m)));
                } else if self.sidebar.active_menu().is_some() {
                    self.sidebar.set_menu(None);
                } else {
                    let dashboard = self.active_dashboard_mut();

                    if dashboard.go_back(main_window) {
                        return Task::none();
                    } else if dashboard.focus.is_some() {
                        dashboard.focus = None;
                    } else {
                        self.sidebar.hide_tickers_table();
                    }
                }
            }
            Message::ThemeSelected(theme) => {
                self.theme = theme.clone();
                let iced_theme: iced::Theme = self.theme.clone().into();
                let main_window = self.main_window.id;
                self.active_dashboard_mut()
                    .theme_updated(main_window, &iced_theme);
                self.active_dashboard_mut()
                    .invalidate_all_panes(main_window);
            }
            Message::Dashboard {
                layout_id: id,
                event: msg,
            } => {
                let Some(active_layout) = self.layout_manager.active_layout_id() else {
                    log::error!("No active layout to handle dashboard message");
                    return Task::none();
                };

                let main_window = self.main_window;
                let layout_id = id.unwrap_or(active_layout.unique);

                if let Some(dashboard) = self.layout_manager.mut_dashboard(layout_id) {
                    let (main_task, event) = dashboard.update(msg, &main_window, &layout_id);

                    let additional_task = match event {
                        Some(dashboard::Event::DistributeFetchedData {
                            layout_id,
                            pane_id,
                            data,
                            stream,
                        }) => dashboard
                            .distribute_fetched_data(main_window.id, pane_id, data, stream)
                            .map(move |msg| Message::Dashboard {
                                layout_id: Some(layout_id),
                                event: msg,
                            }),
                        Some(dashboard::Event::Notification(toast)) => {
                            self.notifications.push(toast);
                            Task::none()
                        }
                        Some(dashboard::Event::ResolveStreams { pane_id, streams }) => {
                            let tickers_info = self.sidebar.tickers_info();

                            let resolved_streams =
                                streams.into_iter().try_fold(vec![], |mut acc, persist| {
                                    let resolver = |t: &exchange::Ticker| {
                                        tickers_info.get(t).and_then(|opt| *opt)
                                    };

                                    match persist.into_stream_kind(resolver) {
                                        Ok(stream) => {
                                            acc.push(stream);
                                            Ok(acc)
                                        }
                                        Err(err) => Err(format!(
                                            "Failed to resolve persisted stream: {}",
                                            err
                                        )),
                                    }
                                });

                            match resolved_streams {
                                Ok(resolved) => {
                                    if resolved.is_empty() {
                                        Task::none()
                                    } else {
                                        dashboard
                                            .resolve_streams(main_window.id, pane_id, resolved)
                                            .map(move |msg| Message::Dashboard {
                                                layout_id: None,
                                                event: msg,
                                            })
                                    }
                                }
                                Err(err) => {
                                    dashboard.report_unresolved(main_window.id, pane_id, &err);
                                    Task::none()
                                }
                            }
                        }
                        Some(dashboard::Event::AutofillJournal(autofill)) => {
                            self.apply_journal_autofill(autofill)
                        }
                        None => Task::none(),
                    };

                    return main_task
                        .map(move |msg| Message::Dashboard {
                            layout_id: Some(layout_id),
                            event: msg,
                        })
                        .chain(additional_task);
                }
            }
            Message::RemoveNotification(index) => {
                self.notifications.remove(index);
            }
            Message::SelectGlobalSettingsCategory(cat) => {
                self.global_settings_category = cat;
            }
            Message::SetTimezone(tz) => {
                self.timezone = tz;
            }
            Message::SetMetadataCaching(enabled) => {
                self.sidebar.set_cache_enabled(enabled);
            }
            Message::RefreshMetadata => {
                if let Some(task) = self.sidebar.force_refresh_metadata() {
                    return task
                        .map(dashboard::sidebar::Message::TickersTable)
                        .map(Message::Sidebar);
                }
            }
            Message::SetJournalMode(mode) => {
                self.journal_mode = mode;
                self.sidebar.set_journal_mode(mode);
                if mode == data::JournalMode::Disabled {
                    self.sidebar.journal.is_shown = false;
                    if let Some(id) = self.journal_window.take() {
                        return window::close(id);
                    }
                } else if mode == data::JournalMode::Basic {
                    if let Some(id) = self.journal_window.take() {
                        return window::close(id);
                    }
                } else if mode == data::JournalMode::Extended {
                    self.sidebar.journal.is_shown = false;
                }
            }
            Message::ScaleFactorChanged(value) => {
                self.ui_scale_factor = value;
            }
            Message::ToggleTradeFetch(checked) => {
                self.layout_manager
                    .iter_dashboards_mut()
                    .for_each(|dashboard| {
                        dashboard.toggle_trade_fetch(checked, &self.main_window);
                    });

                if checked {
                    self.confirm_dialog = None;
                }
            }
            Message::ToggleDialogModal(dialog) => {
                self.confirm_dialog = dialog;
            }
            Message::Layouts(message) => {
                let action = self.layout_manager.update(message);

                match action {
                    Some(modal::layout_manager::Action::Select(layout)) => {
                        return self.switch_layout(layout);
                    }
                    Some(modal::layout_manager::Action::Clone(id)) => {
                        let manager = &mut self.layout_manager;

                        let source_data = manager.get(id).map(|layout| {
                            (
                                layout.id.name.clone(),
                                layout.id.unique,
                                data::Dashboard::from(&layout.dashboard),
                            )
                        });

                        if let Some((name, _old_id, mut ser_dashboard)) = source_data {
                            let new_uid = uuid::Uuid::new_v4();
                            let new_layout = LayoutId {
                                unique: new_uid,
                                name: manager.ensure_unique_name(&name, new_uid),
                            };

                            fn reset_pane_ids(pane: &mut data::Pane) {
                                match pane {
                                    data::Pane::Split { a, b, .. } => {
                                        reset_pane_ids(a);
                                        reset_pane_ids(b);
                                    }
                                    data::Pane::KlineChart { settings, .. }
                                    | data::Pane::HeatmapChart { settings, .. }
                                    | data::Pane::ShaderHeatmap { settings, .. }
                                    | data::Pane::ComparisonChart { settings, .. }
                                    | data::Pane::TimeAndSales { settings, .. }
                                    | data::Pane::Ladder { settings, .. } => {
                                        settings.pane_id = Some(uuid::Uuid::new_v4());
                                    }
                                    data::Pane::Starter { .. } => {}
                                }
                            }

                            reset_pane_ids(&mut ser_dashboard.pane);
                            for (pane, _) in &mut ser_dashboard.popout {
                                reset_pane_ids(pane);
                            }

                            let mut popout_windows = Vec::new();

                            for (pane, window_spec) in &ser_dashboard.popout {
                                let configuration = configuration(pane.clone());
                                popout_windows.push((configuration, *window_spec));
                            }

                            let dashboard = Dashboard::from_config(
                                configuration(ser_dashboard.pane.clone()),
                                popout_windows,
                                new_uid,
                            );

                            manager.insert_layout(new_layout.clone(), dashboard);
                        }
                    }
                    Some(modal::layout_manager::Action::Export) => {
                        let Some(active_layout_id) = self.layout_manager.active_layout_id() else {
                            self.notifications
                                .push(Toast::error("No active layout to export"));
                            return Task::none();
                        };
                        let active_name = active_layout_id.name.clone();
                        let active_uid = active_layout_id.unique;
                        let Some(layout) = self.layout_manager.get(active_uid) else {
                            self.notifications.push(Toast::error("Layout not found"));
                            return Task::none();
                        };

                        let serialized_dashboard = data::Dashboard::from(&layout.dashboard);
                        let data_layout = data::Layout {
                            name: active_name.clone(),
                            dashboard: serialized_dashboard,
                        };
                        let bundle = data::ConfigBundle::new_layout(
                            data_layout,
                            Some(data::BundleMetadata {
                                name: active_name.clone(),
                                description: None,
                                author: None,
                            }),
                        );

                        match bundle.to_json_pretty() {
                            Ok(json) => match data::save_layout_to_downloads(&json, &active_name) {
                                Ok(saved_path) => {
                                    let filename = saved_path
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or("layout.json");
                                    self.notifications.push(Toast::info(format!(
                                        "Layout '{active_name}' exported to Downloads ({filename})"
                                    )));
                                }
                                Err(err) => {
                                    self.notifications.push(Toast::error(format!(
                                        "Failed to save layout to Downloads: {err}"
                                    )));
                                }
                            },
                            Err(err) => {
                                self.notifications.push(Toast::error(format!(
                                    "Failed to serialize layout: {err}"
                                )));
                            }
                        }
                    }
                    Some(modal::layout_manager::Action::Import) => {
                        let downloads_dir = data::user_downloads_dir();
                        let dialog = rfd::FileDialog::new()
                            .set_title("Import Layout")
                            .set_directory(&downloads_dir)
                            .add_filter("Hawk Layout (*.json)", &["json"]);

                        if let Some(path) = dialog.pick_file() {
                            match std::fs::read_to_string(&path) {
                                Ok(content) => match data::ConfigBundle::from_json(&content) {
                                    Ok(bundle) => {
                                        return self.apply_imported_bundle(bundle);
                                    }
                                    Err(err) => {
                                        self.notifications.push(Toast::error(format!(
                                            "Failed to parse layout file: {err}"
                                        )));
                                    }
                                },
                                Err(err) => {
                                    self.notifications.push(Toast::error(format!(
                                        "Failed to read layout file: {err}"
                                    )));
                                }
                            }
                        }
                    }
                    None => {}
                }
            }
            Message::AudioStream(message) => {
                if let Some(event) = self.audio_stream.update(message) {
                    match event {
                        modal::audio::UpdateEvent::RetryFailed(err) => {
                            self.notifications
                                .push(Toast::error(format!("Audio still unavailable: {err}")));
                        }
                        modal::audio::UpdateEvent::RetrySucceeded => {
                            self.notifications
                                .push(Toast::new(toast::Notification::Info(
                                    "Audio output re-initialized successfully".to_string(),
                                )));
                        }
                    }
                }
            }
            Message::DataFolderRequested => {
                if let Err(err) = data::open_data_folder() {
                    self.notifications
                        .push(Toast::error(format!("Failed to open data folder: {err}")));
                }
            }
            Message::ThemeEditor(msg) => {
                let action = self.theme_editor.update(msg, &self.theme.clone().into());

                match action {
                    Some(modal::theme_editor::Action::Exit) => {
                        self.sidebar.set_menu(Some(sidebar::Menu::Settings));
                    }
                    Some(modal::theme_editor::Action::UpdateTheme(theme)) => {
                        self.theme = data::Theme(theme);

                        let main_window = self.main_window.id;
                        let iced_theme: iced::Theme = self.theme.clone().into();

                        self.active_dashboard_mut()
                            .theme_updated(main_window, &iced_theme);
                        self.active_dashboard_mut()
                            .invalidate_all_panes(main_window);
                    }
                    None => {}
                }
            }
            Message::Sidebar(message) => {
                let (task, action) = self.sidebar.update(message);

                match action {
                    Some(dashboard::sidebar::Action::TickerSelected(ticker_info, content)) => {
                        let main_window_id = self.main_window.id;

                        let task = {
                            if let Some(kind) = content {
                                self.active_dashboard_mut().init_focused_pane(
                                    main_window_id,
                                    ticker_info,
                                    kind,
                                )
                            } else {
                                self.active_dashboard_mut()
                                    .switch_tickers_in_group(main_window_id, ticker_info)
                            }
                        };

                        return task.map(move |msg| Message::Dashboard {
                            layout_id: None,
                            event: msg,
                        });
                    }
                    Some(dashboard::sidebar::Action::ErrorOccurred(err)) => {
                        self.notifications.push(Toast::error(err.to_string()));
                    }
                    Some(dashboard::sidebar::Action::Notify(why)) => {
                        self.notifications.push(Toast::warn(why));
                    }
                    Some(dashboard::sidebar::Action::ToggleJournalWindow) => {
                        self.sidebar.journal.is_shown = false;
                        if let Some(id) = self.journal_window.take() {
                            self.sidebar.set_journal_window_open(false);
                            return window::close(id);
                        } else {
                            let (id, task) = window::open(window::Settings {
                                position: window::Position::Centered,
                                exit_on_close_request: false,
                                min_size: Some(iced::Size::new(960.0, 600.0)),
                                size: iced::Size::new(1440.0, 850.0),
                                ..window::settings()
                            });
                            self.journal_window = Some(id);
                            self.sidebar.set_journal_window_open(true);
                            return task.discard();
                        }
                    }
                    None => {}
                }

                #[cfg(feature = "volume-search")]
                if self.sidebar.is_menu_active(sidebar::Menu::VolumeSearch) {
                    let catalog: Vec<exchange::TickerInfo> = self
                        .sidebar
                        .tickers_info()
                        .values()
                        .flatten()
                        .copied()
                        .collect();

                    if self.volume_search_modal.selected_ticker.is_none() {
                        let active_pane_ticker = self
                            .layout_manager
                            .active_layout_id()
                            .and_then(|id| self.layout_manager.get(id.unique))
                            .and_then(|l| {
                                l.dashboard.panes.iter().find_map(|(_, p)| p.stream_pair())
                            });
                        if let Some(ti) = active_pane_ticker {
                            self.volume_search_modal.selected_ticker = Some(ti);
                        }
                    }

                    if !catalog.is_empty() {
                        self.volume_search_modal.update_available_tickers(catalog);
                    }
                }

                return task.map(Message::Sidebar);
            }
            #[cfg(feature = "volume-search")]
            Message::VolumeSearch(msg) => {
                if let modal::volume_search::Message::Close = &msg {
                    self.sidebar.set_menu(None);
                    return Task::none();
                } else {
                    let active_id = self.layout_manager.active_layout_id();
                    let dashboard = active_id
                        .and_then(|id| self.layout_manager.get(id.unique))
                        .map(|l| &l.dashboard);
                    let action = self.volume_search_modal.update(msg, dashboard);
                    match action {
                        Some(modal::volume_search::Action::Close) => {
                            self.sidebar.set_menu(None);
                            return Task::none();
                        }
                        Some(modal::volume_search::Action::Task(task)) => {
                            return task.map(Message::VolumeSearch);
                        }
                        None => return Task::none(),
                    }
                }
            }
            #[cfg(feature = "volume-search")]
            Message::ToggleVolumeSearchSidebar(enabled) => {
                self.sidebar.state.show_volume_search = enabled;
            }
            Message::ApplyVolumeSizeUnit(pref) => {
                self.volume_size_unit = pref;
                self.confirm_dialog = None;

                let mut active_windows: Vec<window::Id> =
                    self.active_dashboard().popout.keys().copied().collect();
                active_windows.push(self.main_window.id);

                return window::collect_window_specs(active_windows, Message::RestartRequested);
            }
            Message::OfflineAlertsChecked(triggered) => {
                for alert in triggered {
                    let time_str = if let Some(t) = alert.triggered_at {
                        chrono::DateTime::from_timestamp_millis(t as i64)
                            .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
                            .unwrap_or_else(|| "--".to_string())
                    } else {
                        "--".to_string()
                    };
                    let notif_body = format!(
                        "{} reached {:.2} ({}) at {}",
                        alert.ticker_symbol, alert.target_price, alert.condition, time_str
                    );
                    self.notifications
                        .push(Toast::info(format!("🔔 Offline Price Alert: {notif_body}")));
                    crate::notification::send_desktop_notification(
                        "🔔 Offline Price Alert",
                        &notif_body,
                    );
                }
                return Task::none();
            }
            Message::CheckForUpdates => {
                self.updater_status = updater::UpdateStatus::Checking;
                return Task::perform(updater::check_for_updates(), Message::UpdateCheckFinished);
            }
            Message::UpdateCheckFinished(result) => {
                match result {
                    Ok(Some(release)) => {
                        self.updater_status = updater::UpdateStatus::Available(release.clone());
                        self.notifications.push(Toast::custom(
                            "Доступне оновлення",
                            format!(
                                "Доступна версія v{}. Відкрийте налаштування, щоб оновити.",
                                release.version
                            ),
                            toast::Status::Primary,
                        ));
                    }
                    Ok(None) => {
                        self.updater_status = updater::UpdateStatus::UpToDate;
                    }
                    Err(err) => {
                        log::warn!("Update check failed: {err}");
                        if self.is_update_modal_open {
                            self.updater_status = updater::UpdateStatus::Error(err);
                        } else {
                            self.updater_status = updater::UpdateStatus::Idle;
                        }
                    }
                }
                return Task::none();
            }
            Message::OpenUpdateModal => {
                self.is_update_modal_open = true;
                return Task::none();
            }
            Message::CloseUpdateModal => {
                self.is_update_modal_open = false;
                return Task::none();
            }
            Message::StartDownloadUpdate => {
                if let updater::UpdateStatus::Available(release) = &self.updater_status {
                    self.backup = updater::create_user_data_backup();
                    if let Err(e) = &self.backup {
                        log::error!("No user data backup before the update: {e}");
                    }
                    self.cancel_download_flag
                        .store(false, std::sync::atomic::Ordering::Relaxed);
                    let release_clone = release.clone();
                    self.updater_status = updater::UpdateStatus::Downloading {
                        release: release_clone.clone(),
                        progress: 0.0,
                        bytes_downloaded: 0,
                        total_bytes: None,
                    };
                    let cancel_flag = self.cancel_download_flag.clone();
                    return Task::run(
                        iced::stream::channel(
                            100,
                            move |mut output: iced::futures::channel::mpsc::Sender<Message>| async move {
                                use iced::futures::SinkExt;
                                let output_progress = output.clone();
                                let res = updater::download_installer_file(
                                    release_clone,
                                    move |progress, bytes_downloaded, total_bytes| {
                                        let mut out = output_progress.clone();
                                        let _ = out.try_send(Message::UpdateDownloadProgress {
                                            progress,
                                            bytes_downloaded,
                                            total_bytes,
                                        });
                                    },
                                    cancel_flag,
                                )
                                .await;

                                let _ = output.send(Message::UpdateDownloadFinished(res)).await;
                            },
                        ),
                        |msg| msg,
                    );
                }
                return Task::none();
            }
            Message::UpdateDownloadProgress {
                progress,
                bytes_downloaded,
                total_bytes,
            } => {
                if let updater::UpdateStatus::Downloading { ref release, .. } = self.updater_status
                {
                    self.updater_status = updater::UpdateStatus::Downloading {
                        release: release.clone(),
                        progress,
                        bytes_downloaded,
                        total_bytes,
                    };
                }
                return Task::none();
            }
            Message::UpdateDownloadFinished(result) => {
                match result {
                    Ok(path) => {
                        let release = match &self.updater_status {
                            updater::UpdateStatus::Downloading { release, .. } => release.clone(),
                            _ => updater::RemoteRelease {
                                version: "new".to_string(),
                                release_date: None,
                                changelog: None,
                                download_url: String::new(),
                                direct_site_url: None,
                                sha256: None,
                                signature: None,
                            },
                        };
                        self.updater_status = updater::UpdateStatus::ReadyToInstall {
                            release,
                            installer_path: path,
                            backup: self.backup.clone(),
                        };
                    }
                    Err(err) => {
                        self.updater_status = updater::UpdateStatus::Error(err);
                    }
                }
                return Task::none();
            }
            Message::CancelDownloadUpdate => {
                self.cancel_download_flag
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                self.updater_status = updater::UpdateStatus::Idle;
                return Task::none();
            }
            Message::InstallUpdateAndRestart(path) => {
                let mut active_windows: Vec<window::Id> =
                    self.active_dashboard().popout.keys().copied().collect();
                active_windows.push(self.main_window.id);
                return window::collect_window_specs(active_windows, move |windows| {
                    Message::InstallUpdateWithWindows(path.clone(), windows)
                });
            }
            Message::InstallUpdateWithWindows(path, windows) => {
                // starting the installer ends this process without the usual save on exit
                if let Err(e) = self.save_state_to_disk(&windows) {
                    self.notifications.push(Toast::error(format!(
                        "Оновлення не запущено: не вдалося зберегти розкладки ({e})"
                    )));
                    return Task::none();
                }
                if let Ok(backup) = &self.backup
                    && let Err(e) = updater::refresh_user_data_backup(backup)
                {
                    log::error!("The backup before the update is not complete: {e}");
                }
                let expected_sha256 = match &self.updater_status {
                    updater::UpdateStatus::ReadyToInstall { release, .. } => {
                        release.sha256.clone().unwrap_or_default()
                    }
                    _ => String::new(),
                };
                if let Err(e) = updater::execute_installer_and_exit(&path, &expected_sha256) {
                    self.notifications
                        .push(Toast::error(format!("Помилка запуску інсталятора: {e}")));
                    self.updater_status = updater::UpdateStatus::Error(e);
                }
                return Task::none();
            }
            Message::AutofillJournalFromActiveChart => {
                let autofill = self.active_dashboard().find_active_position();
                if let Some(autofill) = autofill {
                    return self.apply_journal_autofill(autofill);
                } else {
                    self.notifications.push(Toast::info(
                        "No position drawing found on active chart (draw Long/Short first)",
                    ));
                    return Task::none();
                }
            }
            Message::ToggleActiveReplayPlayPause => {
                if self.confirm_dialog.is_some()
                    || self.sidebar.active_menu().is_some()
                    || self.journal_window.is_some()
                {
                    return Task::none();
                }
                let active_layout_id = self.layout_manager.active_layout_id().map(|id| id.unique);
                if let Some(uid) = active_layout_id
                    && let Some(dashboard) = self.layout_manager.mut_dashboard(uid)
                {
                    dashboard.toggle_replay_play_pause_active();
                }
                return Task::none();
            }
        }
        Task::none()
    }

    fn apply_journal_autofill(
        &mut self,
        autofill: data::journal::PositionAutofill,
    ) -> Task<Message> {
        if self.journal_mode == data::JournalMode::Disabled {
            self.journal_mode = data::JournalMode::Basic;
            self.sidebar.set_journal_mode(data::JournalMode::Basic);
        }
        let ticker = autofill.ticker.clone();
        self.sidebar.journal.autofill_trade(autofill);

        if self.journal_mode == data::JournalMode::Extended {
            self.sidebar.journal.is_shown = false;
        } else {
            self.sidebar.tickers_table.is_shown = false;
            self.sidebar.journal.is_shown = true;
        }

        self.notifications.push(Toast::info(format!(
            "Loaded {} position into journal",
            ticker
        )));

        let window_task =
            if self.journal_mode == data::JournalMode::Extended && self.journal_window.is_none() {
                let (id, task) = window::open(window::Settings {
                    position: window::Position::Centered,
                    exit_on_close_request: false,
                    min_size: Some(iced::Size::new(960.0, 600.0)),
                    size: iced::Size::new(1440.0, 850.0),
                    ..window::settings()
                });
                self.journal_window = Some(id);
                self.sidebar.set_journal_window_open(true);
                task.discard()
            } else {
                Task::none()
            };

        iced::widget::operation::focus(iced::widget::Id::new("journal_size_input"))
            .chain(window_task)
    }

    fn view(&self, id: window::Id) -> Element<'_, Message> {
        if matches!(self.screen, AppScreen::Splash { .. }) && id == self.main_window.id {
            let theme: iced::Theme = self.theme.clone().into();
            let bg_color = theme.palette().background;

            return container(text("hawk - terminal").size(48).font(iced::Font {
                family: iced::font::Family::Name("Azeret Mono"),
                weight: iced::font::Weight::Bold,
                ..Default::default()
            }))
            .width(iced::Length::Fill)
            .height(iced::Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_| container::Style {
                background: Some(bg_color.into()),
                ..Default::default()
            })
            .into();
        }

        let dashboard = self.active_dashboard();
        let sidebar_pos = self.sidebar.position();

        let tickers_table = &self.sidebar.tickers_table;

        let content = if id == self.main_window.id {
            let sidebar_view = self
                .sidebar
                .view(self.audio_stream.volume())
                .map(Message::Sidebar);

            let dashboard_view = dashboard
                .view(&self.main_window, tickers_table, self.timezone)
                .map(move |msg| Message::Dashboard {
                    layout_id: None,
                    event: msg,
                });

            #[cfg(feature = "volume-search")]
            let is_volume_search = self.sidebar.is_menu_active(sidebar::Menu::VolumeSearch);
            #[cfg(not(feature = "volume-search"))]
            let is_volume_search = false;

            let main_area_view: Element<Message> = if is_volume_search {
                #[cfg(feature = "volume-search")]
                {
                    self.volume_search_modal.view().map(Message::VolumeSearch)
                }
                #[cfg(not(feature = "volume-search"))]
                {
                    dashboard_view
                }
            } else {
                dashboard_view
            };

            let header_title = {
                #[cfg(target_os = "macos")]
                {
                    iced::widget::center(
                        text("HAWK TERMINAL")
                            .font(iced::Font {
                                weight: iced::font::Weight::Bold,
                                ..Default::default()
                            })
                            .size(16)
                            .style(style::title_text),
                    )
                    .height(20)
                    .align_y(Alignment::Center)
                    .padding(padding::top(4))
                }
                #[cfg(not(target_os = "macos"))]
                {
                    column![]
                }
            };

            let base = column![
                header_title,
                match sidebar_pos {
                    sidebar::Position::Left => row![sidebar_view, main_area_view,],
                    sidebar::Position::Right => row![main_area_view, sidebar_view],
                }
                .spacing(4)
                .padding(8)
                .width(Length::Fill)
                .height(Length::Fill),
            ]
            .width(Length::Fill)
            .height(Length::Fill);

            let content_with_menu = if let Some(menu) = self.sidebar.active_menu() {
                self.view_with_modal(base.into(), dashboard, menu)
            } else {
                base.into()
            };

            let content_with_updater = if self.is_update_modal_open {
                let update_modal = modal::updater::update_modal_view(
                    &self.updater_status,
                    Message::StartDownloadUpdate,
                    Message::CancelDownloadUpdate,
                    Message::InstallUpdateAndRestart,
                    Message::CloseUpdateModal,
                );
                main_dialog_modal(content_with_menu, update_modal, Message::CloseUpdateModal)
            } else {
                content_with_menu
            };

            if self.journal_mode == data::JournalMode::Basic
                && self.sidebar.journal.is_shown
                && self.sidebar.journal.is_image_modal_open()
            {
                let modal = self
                    .sidebar
                    .journal
                    .view_image_modal()
                    .map(dashboard::sidebar::Message::Journal)
                    .map(Message::Sidebar);
                iced::widget::stack![content_with_updater, modal].into()
            } else {
                content_with_updater
            }
        } else if Some(id) == self.journal_window {
            container(
                self.sidebar
                    .journal
                    .view_dashboard()
                    .map(dashboard::sidebar::Message::Journal)
                    .map(Message::Sidebar),
            )
            .padding(padding::top(style::TITLE_PADDING_TOP))
            .into()
        } else {
            container(
                dashboard
                    .view_window(id, &self.main_window, tickers_table, self.timezone)
                    .map(move |msg| Message::Dashboard {
                        layout_id: None,
                        event: msg,
                    }),
            )
            .padding(padding::top(style::TITLE_PADDING_TOP))
            .into()
        };

        toast::Manager::new(
            content,
            self.notifications.toasts(),
            match sidebar_pos {
                sidebar::Position::Left => Alignment::Start,
                sidebar::Position::Right => Alignment::End,
            },
            Message::RemoveNotification,
        )
        .into()
    }

    fn theme(&self, _window: window::Id) -> iced_core::Theme {
        self.theme.clone().into()
    }

    fn title(&self, window: window::Id) -> String {
        if Some(window) == self.journal_window {
            "Hawk Terminal - Trade Journal Dashboard".to_string()
        } else if let Some(id) = self.layout_manager.active_layout_id() {
            format!("Hawk Terminal [{}]", id.name)
        } else {
            "Hawk Terminal".to_string()
        }
    }

    fn scale_factor(&self, _window: window::Id) -> f32 {
        self.ui_scale_factor.into()
    }

    fn subscription(&self) -> Subscription<Message> {
        let window_events = window::events().map(Message::WindowEvent);
        let sidebar = self.sidebar.subscription().map(Message::Sidebar);

        let exchange_streams = self
            .active_dashboard()
            .market_subscriptions()
            .map(Message::MarketWsEvent);

        let liquidation_streams = self
            .active_dashboard()
            .liquidation_subscriptions()
            .map(|(ticker_info, event)| Message::Liquidation(ticker_info, event));

        let needs_tick = matches!(self.screen, AppScreen::Splash { .. })
            || !self.notifications.toasts().is_empty()
            || self.active_dashboard().needs_tick(self.main_window.id);

        let tick = if needs_tick {
            iced::time::every(std::time::Duration::from_millis(50)).map(Message::Tick)
        } else {
            Subscription::none()
        };

        let hotkeys = keyboard::listen().filter_map(|event| {
            let keyboard::Event::KeyPressed {
                key,
                modifiers,
                physical_key,
                ..
            } = event
            else {
                return None;
            };
            let is_shift_g = modifiers.shift()
                && (matches!(&key, keyboard::Key::Character(c) if c.eq_ignore_ascii_case("g"))
                    || matches!(
                        physical_key,
                        keyboard::key::Physical::Code(keyboard::key::Code::KeyG)
                    ));
            if is_shift_g {
                return Some(Message::AutofillJournalFromActiveChart);
            }
            let is_ctrl_v = (modifiers.control() || modifiers.command())
                && (matches!(&key, keyboard::Key::Character(c) if c.eq_ignore_ascii_case("v"))
                    || matches!(
                        physical_key,
                        keyboard::key::Physical::Code(keyboard::key::Code::KeyV)
                    ));
            if is_ctrl_v {
                return Some(Message::Sidebar(dashboard::sidebar::Message::Journal(
                    screen::dashboard::journal::Message::PasteScreenshotFromHotkey,
                )));
            }
            let is_space = !modifiers.control()
                && !modifiers.alt()
                && !modifiers.command()
                && !modifiers.shift()
                && (matches!(&key, keyboard::Key::Named(keyboard::key::Named::Space))
                    || matches!(
                        physical_key,
                        keyboard::key::Physical::Code(keyboard::key::Code::Space)
                    ));
            if is_space {
                return Some(Message::ToggleActiveReplayPlayPause);
            }
            match key {
                keyboard::Key::Named(keyboard::key::Named::Escape) => Some(Message::GoBack),
                _ => None,
            }
        });

        let clock_sync =
            iced::time::every(std::time::Duration::from_secs(60)).map(|_| Message::ClockSyncTick);

        Subscription::batch(vec![
            exchange_streams,
            liquidation_streams,
            sidebar,
            window_events,
            tick,
            hotkeys,
            clock_sync,
        ])
    }

    fn active_dashboard(&self) -> &Dashboard {
        let active_layout = self
            .layout_manager
            .active_layout_id()
            .expect("No active layout");
        self.layout_manager
            .get(active_layout.unique)
            .map(|layout| &layout.dashboard)
            .expect("No active dashboard")
    }

    fn active_dashboard_mut(&mut self) -> &mut Dashboard {
        let active_layout = self
            .layout_manager
            .active_layout_id()
            .expect("No active layout");
        self.layout_manager
            .get_mut(active_layout.unique)
            .map(|layout| &mut layout.dashboard)
            .expect("No active dashboard")
    }

    fn load_layout(&mut self, layout_uid: uuid::Uuid, main_window: window::Id) -> Task<Message> {
        match self.layout_manager.set_active_layout(layout_uid) {
            Ok(layout) => {
                layout
                    .dashboard
                    .load_layout(main_window)
                    .map(move |msg| Message::Dashboard {
                        layout_id: Some(layout_uid),
                        event: msg,
                    })
            }
            Err(err) => {
                log::error!("Failed to set active layout: {}", err);
                Task::none()
            }
        }
    }

    fn switch_layout(&mut self, layout_uid: uuid::Uuid) -> Task<Message> {
        let active_popout_keys = self
            .active_dashboard()
            .popout
            .keys()
            .copied()
            .collect::<Vec<_>>();

        let window_tasks = Task::batch(
            active_popout_keys
                .iter()
                .map(|&popout_id| window::close::<window::Id>(popout_id))
                .collect::<Vec<_>>(),
        )
        .discard();

        let old_layout_id = self
            .layout_manager
            .active_layout_id()
            .as_ref()
            .map(|layout| layout.unique);

        window::collect_window_specs(active_popout_keys, dashboard::Message::SavePopoutSpecs)
            .map(move |msg| Message::Dashboard {
                layout_id: old_layout_id,
                event: msg,
            })
            .chain(window_tasks)
            .chain(self.load_layout(layout_uid, self.main_window.id))
    }

    fn apply_imported_bundle(&mut self, bundle: data::ConfigBundle) -> Task<Message> {
        fn reset_pane_ids(pane: &mut data::Pane) {
            match pane {
                data::Pane::Split { a, b, .. } => {
                    reset_pane_ids(a);
                    reset_pane_ids(b);
                }
                data::Pane::KlineChart { settings, .. }
                | data::Pane::HeatmapChart { settings, .. }
                | data::Pane::ShaderHeatmap { settings, .. }
                | data::Pane::ComparisonChart { settings, .. }
                | data::Pane::TimeAndSales { settings, .. }
                | data::Pane::Ladder { settings, .. } => {
                    settings.pane_id = Some(uuid::Uuid::new_v4());
                }
                data::Pane::Starter { .. } => {}
            }
        }

        match bundle.payload {
            data::BundlePayload::Layout(mut data_layout) => {
                reset_pane_ids(&mut data_layout.dashboard.pane);
                for (pane, _) in &mut data_layout.dashboard.popout {
                    reset_pane_ids(pane);
                }

                let new_uid = uuid::Uuid::new_v4();
                let unique_name = self
                    .layout_manager
                    .ensure_unique_name(&data_layout.name, new_uid);
                let new_layout = LayoutId {
                    unique: new_uid,
                    name: unique_name.clone(),
                };

                let mut popout_windows = Vec::new();
                for (pane, window_spec) in &data_layout.dashboard.popout {
                    let configuration = configuration(pane.clone());
                    popout_windows.push((configuration, *window_spec));
                }

                fn extract_kline_config(pane: &data::Pane) -> Option<data::chart::kline::Config> {
                    match pane {
                        data::Pane::KlineChart { settings, .. } => {
                            settings.visual_config.as_ref().and_then(|vc| vc.kline())
                        }
                        data::Pane::Split { a, b, .. } => {
                            extract_kline_config(a).or_else(|| extract_kline_config(b))
                        }
                        _ => None,
                    }
                }

                if let Some(cfg) = extract_kline_config(&data_layout.dashboard.pane) {
                    data::chart::kline::set_user_default_kline_config(cfg);
                }

                let dashboard = Dashboard::from_config(
                    configuration(data_layout.dashboard.pane.clone()),
                    popout_windows,
                    new_uid,
                );

                self.layout_manager.insert_layout(new_layout, dashboard);
                self.notifications
                    .push(Toast::info(format!("Imported layout '{unique_name}'")));

                self.switch_layout(new_uid)
            }
            data::BundlePayload::Workspace(ws_bundle) => {
                let count = ws_bundle.layouts.len();
                let mut first_uid = None;
                let mut active_target_uid = None;

                for mut data_layout in ws_bundle.layouts {
                    reset_pane_ids(&mut data_layout.dashboard.pane);
                    for (pane, _) in &mut data_layout.dashboard.popout {
                        reset_pane_ids(pane);
                    }

                    let new_uid = uuid::Uuid::new_v4();
                    if first_uid.is_none() {
                        first_uid = Some(new_uid);
                    }
                    let unique_name = self
                        .layout_manager
                        .ensure_unique_name(&data_layout.name, new_uid);

                    if let Some(ref target_name) = ws_bundle.active_layout
                        && target_name == &data_layout.name
                    {
                        active_target_uid = Some(new_uid);
                    }

                    let new_layout = LayoutId {
                        unique: new_uid,
                        name: unique_name,
                    };

                    let mut popout_windows = Vec::new();
                    for (pane, window_spec) in &data_layout.dashboard.popout {
                        let configuration = configuration(pane.clone());
                        popout_windows.push((configuration, *window_spec));
                    }

                    let dashboard = Dashboard::from_config(
                        configuration(data_layout.dashboard.pane.clone()),
                        popout_windows,
                        new_uid,
                    );

                    self.layout_manager.insert_layout(new_layout, dashboard);
                }

                if let Some(custom_theme) = ws_bundle.custom_theme {
                    self.theme_editor.custom_theme = Some(custom_theme.0);
                }

                if let Some(kline_cfg) = ws_bundle.default_kline_config {
                    data::chart::kline::set_user_default_kline_config(kline_cfg);
                }

                self.notifications.push(Toast::info(format!(
                    "Imported {count} layout(s) from workspace"
                )));

                if let Some(uid) = active_target_uid.or(first_uid) {
                    self.switch_layout(uid)
                } else {
                    Task::none()
                }
            }
        }
    }

    fn view_with_modal<'a>(
        &'a self,
        base: Element<'a, Message>,
        dashboard: &'a Dashboard,
        menu: sidebar::Menu,
    ) -> Element<'a, Message> {
        let sidebar_pos = self.sidebar.position();

        match menu {
            sidebar::Menu::Settings => {
                let settings_modal =
                    modal::global_settings_modal_view(modal::GlobalSettingsViewState {
                        selected_category: self.global_settings_category,
                        timezone: self.timezone,
                        sidebar_pos,
                        journal_mode: self.journal_mode,
                        volume_size_unit: self.volume_size_unit,
                        theme: &self.theme,
                        custom_theme: self.theme_editor.custom_theme.as_ref(),
                        ui_scale_factor: self.ui_scale_factor,
                        #[cfg(feature = "volume-search")]
                        show_volume_search: self.sidebar.state.show_volume_search,
                        cache_market_metadata: self.sidebar.cache_enabled(),
                        is_metadata_loading: self.sidebar.is_metadata_loading(),
                        last_metadata_update: self.sidebar.last_metadata_update(),
                        updater_status: &self.updater_status,
                    });

                let (align_x, padding) = match sidebar_pos {
                    sidebar::Position::Left => (
                        Alignment::Start,
                        padding::left(44)
                            .bottom(4)
                            .top(style::TITLE_PADDING_TOP + 4.0),
                    ),
                    sidebar::Position::Right => (
                        Alignment::End,
                        padding::right(44)
                            .bottom(4)
                            .top(style::TITLE_PADDING_TOP + 4.0),
                    ),
                };

                let base_content = dashboard_modal(
                    base,
                    settings_modal,
                    Message::Sidebar(dashboard::sidebar::Message::ToggleSidebarMenu(None)),
                    padding,
                    Alignment::End,
                    align_x,
                );

                if let Some(dialog) = &self.confirm_dialog {
                    let dialog_content =
                        confirm_dialog_container(dialog.clone(), Message::ToggleDialogModal(None));

                    main_dialog_modal(
                        base_content,
                        dialog_content,
                        Message::ToggleDialogModal(None),
                    )
                } else {
                    base_content
                }
            }
            sidebar::Menu::Layout => {
                let main_window = self.main_window.id;

                let manage_pane = if let Some((window_id, pane_id)) = dashboard.focus {
                    let selected_pane_str =
                        if let Some(state) = dashboard.get_pane(main_window, window_id, pane_id) {
                            let link_group_name: String =
                                state.link_group.as_ref().map_or_else(String::new, |g| {
                                    " - Group ".to_string() + &g.to_string()
                                });

                            state.content.to_string() + &link_group_name
                        } else {
                            "".to_string()
                        };

                    let is_main_window = window_id == main_window;

                    let reset_pane_button = {
                        let btn = button(text("Reset").align_x(Alignment::Center))
                            .width(iced::Length::Fill);
                        if is_main_window {
                            let dashboard_msg = Message::Dashboard {
                                layout_id: None,
                                event: dashboard::Message::Pane(
                                    main_window,
                                    dashboard::pane::Message::ReplacePane(pane_id),
                                ),
                            };

                            btn.on_press(dashboard_msg)
                        } else {
                            btn
                        }
                    };
                    let split_pane_button = {
                        let btn = button(text("Split").align_x(Alignment::Center))
                            .width(iced::Length::Fill);
                        if is_main_window {
                            let dashboard_msg = Message::Dashboard {
                                layout_id: None,
                                event: dashboard::Message::Pane(
                                    main_window,
                                    dashboard::pane::Message::SplitPane(
                                        pane_grid::Axis::Horizontal,
                                        pane_id,
                                    ),
                                ),
                            };
                            btn.on_press(dashboard_msg)
                        } else {
                            btn
                        }
                    };

                    column![
                        text(selected_pane_str),
                        row![
                            tooltip(
                                reset_pane_button,
                                if is_main_window {
                                    Some("Reset selected pane")
                                } else {
                                    None
                                },
                                TooltipPosition::Top,
                            ),
                            tooltip(
                                split_pane_button,
                                if is_main_window {
                                    Some("Split selected pane horizontally")
                                } else {
                                    None
                                },
                                TooltipPosition::Top,
                            ),
                        ]
                        .spacing(8)
                    ]
                    .spacing(8)
                } else {
                    column![text("No pane selected"),].spacing(8)
                };

                let manage_layout_modal = {
                    let col = column![
                        manage_pane,
                        rule::horizontal(1.0).style(style::split_ruler),
                        self.layout_manager.view().map(Message::Layouts)
                    ];

                    container(col.align_x(Alignment::Center).spacing(20))
                        .width(280)
                        .padding(24)
                        .style(style::dashboard_modal)
                };

                let (align_x, padding) = match sidebar_pos {
                    sidebar::Position::Left => (Alignment::Start, padding::left(44).top(40)),
                    sidebar::Position::Right => (Alignment::End, padding::right(44).top(40)),
                };

                dashboard_modal(
                    base,
                    manage_layout_modal,
                    Message::Sidebar(dashboard::sidebar::Message::ToggleSidebarMenu(None)),
                    padding,
                    Alignment::Start,
                    align_x,
                )
            }
            sidebar::Menu::Audio => {
                let (align_x, padding) = match sidebar_pos {
                    sidebar::Position::Left => (Alignment::Start, padding::left(44).top(76)),
                    sidebar::Position::Right => (Alignment::End, padding::right(44).top(76)),
                };

                let depth_streams_list = dashboard.streams.depth_streams(None);

                dashboard_modal(
                    base,
                    self.audio_stream
                        .view(depth_streams_list)
                        .map(Message::AudioStream),
                    Message::Sidebar(dashboard::sidebar::Message::ToggleSidebarMenu(None)),
                    padding,
                    Alignment::Start,
                    align_x,
                )
            }
            sidebar::Menu::ThemeEditor => {
                let (align_x, padding) = match sidebar_pos {
                    sidebar::Position::Left => (Alignment::Start, padding::left(44).bottom(4)),
                    sidebar::Position::Right => (Alignment::End, padding::right(44).bottom(4)),
                };

                dashboard_modal(
                    base,
                    self.theme_editor
                        .view(&self.theme.0)
                        .map(Message::ThemeEditor),
                    Message::Sidebar(dashboard::sidebar::Message::ToggleSidebarMenu(None)),
                    padding,
                    Alignment::End,
                    align_x,
                )
            }
            #[cfg(feature = "volume-search")]
            sidebar::Menu::VolumeSearch => base,
        }
    }

    /// Persists everything the session changed; the error, already logged, is that of the
    /// layouts and settings.
    fn save_state_to_disk(
        &mut self,
        windows: &HashMap<window::Id, WindowSpec>,
    ) -> Result<(), String> {
        let main_window_id = self.main_window.id;
        for dashboard in self.layout_manager.iter_dashboards_mut() {
            dashboard.flush_all_footprint_caches(main_window_id);
        }

        self.active_dashboard_mut()
            .popout
            .iter_mut()
            .for_each(|(id, (_, window_spec))| {
                if let Some(new_window_spec) = windows.get(id) {
                    *window_spec = *new_window_spec;
                }
            });

        self.sidebar.sync_tickers_table_settings();

        let mut ser_layouts = vec![];
        for layout in &self.layout_manager.layouts {
            if let Some(layout) = self.layout_manager.get(layout.id.unique) {
                let serialized_dashboard = data::Dashboard::from(&layout.dashboard);
                ser_layouts.push(data::Layout {
                    name: layout.id.name.clone(),
                    dashboard: serialized_dashboard,
                });
            }
        }

        let layouts = data::Layouts {
            layouts: ser_layouts,
            active_layout: self
                .layout_manager
                .active_layout_id()
                .map(|layout| layout.name.to_string())
                .clone(),
        };

        let main_window_spec = windows
            .iter()
            .find(|(id, _)| **id == self.main_window.id)
            .map(|(_, spec)| *spec);

        let audio_cfg = data::AudioStream::from(&self.audio_stream);

        let state = data::State::from_parts(data::config::state::StateParts {
            layout_manager: layouts,
            selected_theme: self.theme.clone(),
            custom_theme: self.theme_editor.custom_theme.clone().map(data::Theme),
            main_window: main_window_spec,
            timezone: self.timezone,
            sidebar: self.sidebar.state.clone(),
            scale_factor: self.ui_scale_factor,
            audio_cfg,
            volume_size_unit: self.volume_size_unit,
            journal_mode: self.journal_mode,
            default_kline_config: data::chart::kline::user_default_kline_config(),
            cache_market_metadata: self.sidebar.cache_enabled(),
        });

        // Persist alerts to alerts.json
        data::AlertStore::save();

        // Persist drawings to drawings.json
        data::DrawingStore::save();

        // Persist market metadata cache to metadata-cache.json
        self.sidebar.persist_metadata_cache();

        let file_name = data::SAVED_STATE_PATH;
        let saved = serde_json::to_string(&state)
            .map_err(|e| format!("Failed to serialize layout: {e}"))
            .and_then(|json| {
                data::write_json_to_file(&json, file_name)
                    .map_err(|e| format!("Failed to write layout state to file: {e}"))
            });
        match &saved {
            Ok(()) => log::info!("Persisted state to {file_name}"),
            Err(e) => log::error!("{e}"),
        }
        saved
    }

    fn restart(&mut self) -> Task<Message> {
        let mut windows_to_close: Vec<window::Id> =
            self.active_dashboard().popout.keys().copied().collect();
        windows_to_close.push(self.main_window.id);

        let close_windows = Task::batch(
            windows_to_close
                .into_iter()
                .map(window::close)
                .collect::<Vec<_>>(),
        );

        let (new_state, init_task) = HawkTerminal::new();
        *self = new_state;

        close_windows.chain(init_task)
    }
}

fn catch_up_offline_alerts_task() -> Task<Message> {
    Task::perform(
        async {
            let active_alerts = data::AlertStore::all()
                .into_iter()
                .filter(|a| a.status == data::chart::alert::AlertStatus::Active)
                .collect::<Vec<_>>();

            if active_alerts.is_empty() {
                return Vec::new();
            }

            let mut unique_tickers: HashMap<exchange::Ticker, (u64, String)> = HashMap::new();
            let now = chrono::Utc::now().timestamp_millis() as u64;
            let max_lookback_ms = 30 * 24 * 60 * 60 * 1000; // 30 days max lookback
            let min_allowed_start = now.saturating_sub(max_lookback_ms);

            for alert in &active_alerts {
                if let Some(ticker) = alert.ticker {
                    let alert_start = alert
                        .last_checked_time
                        .unwrap_or(alert.created_at)
                        .max(min_allowed_start);
                    unique_tickers
                        .entry(ticker)
                        .and_modify(|(earliest, _)| *earliest = (*earliest).min(alert_start))
                        .or_insert((alert_start, alert.ticker_symbol.clone()));
                }
            }

            let mut all_triggered = Vec::new();

            for (ticker, (start_time, _)) in unique_tickers {
                // The finest tick keeps the prices of cheap coins intact.
                let ticker_info = exchange::TickerInfo::new(ticker, 1e-8, 0.001, None);
                let mut scanned_all = true;
                for (timeframe, from, to) in
                    data::chart::alert::offline_scan_ranges(start_time, now)
                {
                    match exchange::adapter::fetch_klines(ticker_info, timeframe, Some((from, to)))
                        .await
                    {
                        Ok(klines) => {
                            all_triggered.extend(data::AlertStore::check_offline_klines(
                                &ticker, timeframe, &klines,
                            ));
                        }
                        Err(e) => {
                            scanned_all = false;
                            log::warn!(
                                "Failed to fetch offline klines for {}: {e:?}",
                                ticker.display_symbol_and_type().0
                            );
                        }
                    }
                }
                if scanned_all {
                    data::AlertStore::mark_checked(&ticker, now);
                }
            }

            all_triggered
        },
        Message::OfflineAlertsChecked,
    )
}

use super::journal::{self, Journal};
use super::quant_monitor::{self, QuantMonitor};
use super::tickers_table::{self, TickersTable};
use crate::{
    TooltipPosition,
    layout::SavedState,
    style::{Icon, icon_text},
    widget::button_with_tooltip,
};
use data::sidebar;

use iced::{
    Alignment, Element, Subscription, Task,
    widget::responsive,
    widget::{column, row, space},
};
use rustc_hash::FxHashMap;

#[derive(Debug, Clone)]
pub enum Message {
    ToggleSidebarMenu(Option<sidebar::Menu>),
    SetSidebarPosition(sidebar::Position),
    TickersTable(super::tickers_table::Message),
    Journal(super::journal::Message),
    QuantMonitor(quant_monitor::Message),
}

pub struct Sidebar {
    pub state: data::Sidebar,
    pub tickers_table: TickersTable,
    pub journal: Journal,
    pub journal_mode: data::JournalMode,
    pub is_journal_window_open: bool,
    pub quant_monitor: QuantMonitor,
}

pub enum Action {
    TickerSelected(
        exchange::TickerInfo,
        Option<data::layout::pane::ContentKind>,
    ),
    ErrorOccurred(data::InternalError),
    ToggleJournalWindow,
    /// Something the user asked for cannot be done; the reason to show.
    Notify(String),
}

impl Sidebar {
    pub fn new(state: &SavedState) -> (Self, Task<Message>) {
        let (tickers_table, initial_fetch) =
            if let Some(settings) = state.sidebar.tickers_table.as_ref() {
                TickersTable::new_with_settings(settings, state.cache_market_metadata)
            } else {
                TickersTable::new_with_settings(
                    &data::tickers_table::Settings::default(),
                    state.cache_market_metadata,
                )
            };

        (
            Self {
                state: state.sidebar.clone(),
                tickers_table,
                journal: Journal::new(),
                journal_mode: state.journal_mode,
                is_journal_window_open: false,
                quant_monitor: QuantMonitor::new(data::quant_monitor::Config::load()),
            },
            initial_fetch.map(Message::TickersTable),
        )
    }

    pub fn update(&mut self, message: Message) -> (Task<Message>, Option<Action>) {
        match message {
            Message::ToggleSidebarMenu(menu) => {
                self.set_menu(menu.filter(|&m| !self.is_menu_active(m)));
            }
            Message::SetSidebarPosition(position) => {
                self.state.position = position;
            }
            Message::TickersTable(msg) => {
                let action = self.tickers_table.update(msg);
                if self.tickers_table.is_shown {
                    self.journal.is_shown = false;
                    self.quant_monitor.is_shown = false;
                }

                match action {
                    Some(tickers_table::Action::TickerSelected(ticker_info, content)) => {
                        return (
                            Task::none(),
                            Some(Action::TickerSelected(ticker_info, content)),
                        );
                    }
                    Some(tickers_table::Action::Fetch(task)) => {
                        return (task.map(Message::TickersTable), None);
                    }
                    Some(tickers_table::Action::ErrorOccurred(error)) => {
                        return (Task::none(), Some(Action::ErrorOccurred(error)));
                    }
                    Some(tickers_table::Action::FocusWidget(id)) => {
                        return (iced::widget::operation::focus(id), None);
                    }
                    None => {}
                }
            }
            Message::Journal(msg) => {
                if let super::journal::Message::ToggleJournal = &msg
                    && self.journal_mode == data::JournalMode::Extended
                {
                    self.journal.is_shown = false;
                    return (Task::none(), Some(Action::ToggleJournalWindow));
                }

                let (task, action) = self.journal.update(msg);
                if self.journal.is_shown {
                    if self.journal_mode == data::JournalMode::Basic {
                        self.tickers_table.is_shown = false;
                        self.quant_monitor.is_shown = false;
                    } else {
                        self.journal.is_shown = false;
                    }
                }

                match action {
                    Some(journal::Action::TickerSelected(ticker_str)) => {
                        let found_ticker =
                            self.tickers_table
                                .tickers_info
                                .iter()
                                .find_map(|(t, info)| {
                                    if t.to_string().eq_ignore_ascii_case(&ticker_str) {
                                        *info
                                    } else {
                                        None
                                    }
                                });
                        if let Some(ticker_info) = found_ticker {
                            return (
                                task.map(Message::Journal),
                                Some(Action::TickerSelected(ticker_info, None)),
                            );
                        }
                    }
                    None => {}
                }

                return (task.map(Message::Journal), None);
            }
            Message::QuantMonitor(msg) => {
                let (task, action) = self.quant_monitor.update(msg);
                if self.quant_monitor.is_shown {
                    self.tickers_table.is_shown = false;
                    self.journal.is_shown = false;
                }
                let action = action.map(|quant_monitor::Action::CoinSelected(symbol)| {
                    self.binance_perpetual(&symbol).map_or_else(
                        || {
                            Action::Notify(format!(
                                "{symbol} is not among Binance's perpetuals (or the list is still loading)"
                            ))
                        },
                        |info| Action::TickerSelected(info, None),
                    )
                });
                return (task.map(Message::QuantMonitor), action);
            }
        }

        (Task::none(), None)
    }

    fn binance_perpetual(&self, symbol: &str) -> Option<exchange::TickerInfo> {
        let ticker = exchange::Ticker::new(symbol, exchange::adapter::Exchange::BinanceLinear);
        self.tickers_table.tickers_info.get(&ticker).copied()?
    }

    pub fn view(&self, audio_volume: Option<f32>) -> Element<'_, Message> {
        let state = &self.state;

        let tooltip_position = if state.position == sidebar::Position::Left {
            TooltipPosition::Right
        } else {
            TooltipPosition::Left
        };

        let is_table_open = self.tickers_table.is_shown;
        let is_journal_open =
            self.journal_mode == data::JournalMode::Basic && self.journal.is_shown;
        let is_monitor_open = self.quant_monitor.is_shown;

        let nav_buttons = self.nav_buttons(
            is_table_open,
            is_journal_open,
            audio_volume,
            tooltip_position,
        );

        let side_content = if is_table_open {
            column![responsive(move |size| self
                .tickers_table
                .view(size)
                .map(Message::TickersTable))]
            .width(200)
        } else if is_journal_open {
            column![responsive(move |size| self
                .journal
                .view(size)
                .map(Message::Journal))]
            .width(330)
        } else if is_monitor_open {
            column![responsive(move |size| self
                .quant_monitor
                .view(size)
                .map(Message::QuantMonitor))]
            .width(quant_monitor::PANEL_WIDTH)
        } else {
            column![]
        };

        let has_panel_open = is_table_open || is_journal_open || is_monitor_open;

        match state.position {
            sidebar::Position::Left => row![nav_buttons, side_content],
            sidebar::Position::Right => row![side_content, nav_buttons],
        }
        .spacing(if has_panel_open { 8 } else { 4 })
        .into()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            self.tickers_table.subscription().map(Message::TickersTable),
            self.quant_monitor.subscription().map(Message::QuantMonitor),
        ])
    }

    fn nav_buttons(
        &self,
        is_table_open: bool,
        is_journal_open: bool,
        audio_volume: Option<f32>,
        tooltip_position: TooltipPosition,
    ) -> iced::widget::Column<'_, Message> {
        let settings_modal_button = {
            let is_active = self.is_menu_active(sidebar::Menu::Settings)
                || self.is_menu_active(sidebar::Menu::ThemeEditor);

            button_with_tooltip(
                icon_text(Icon::Cog, 14)
                    .width(24)
                    .align_x(Alignment::Center),
                Message::ToggleSidebarMenu(Some(sidebar::Menu::Settings)),
                None,
                tooltip_position,
                move |theme, status| crate::style::button::transparent(theme, status, is_active),
            )
        };

        let layout_modal_button = {
            let is_active = self.is_menu_active(sidebar::Menu::Layout);

            button_with_tooltip(
                icon_text(Icon::Layout, 14)
                    .width(24)
                    .align_x(Alignment::Center),
                Message::ToggleSidebarMenu(Some(sidebar::Menu::Layout)),
                None,
                tooltip_position,
                move |theme, status| crate::style::button::transparent(theme, status, is_active),
            )
        };

        let ticker_search_button = {
            button_with_tooltip(
                icon_text(Icon::Search, 14)
                    .width(24)
                    .align_x(Alignment::Center),
                Message::TickersTable(super::tickers_table::Message::ToggleTable),
                None,
                tooltip_position,
                move |theme, status| {
                    crate::style::button::transparent(theme, status, is_table_open)
                },
            )
        };

        let is_journal_active = match self.journal_mode {
            data::JournalMode::Disabled => false,
            data::JournalMode::Basic => is_journal_open,
            data::JournalMode::Extended => self.is_journal_window_open,
        };

        let journal_button = {
            button_with_tooltip(
                icon_text(Icon::Journal, 14)
                    .width(24)
                    .align_x(Alignment::Center),
                Message::Journal(super::journal::Message::ToggleJournal),
                Some("Trade Journal"),
                tooltip_position,
                move |theme, status| {
                    crate::style::button::transparent(theme, status, is_journal_active)
                },
            )
        };

        let audio_btn = {
            let is_active = self.is_menu_active(sidebar::Menu::Audio);

            let icon = match audio_volume.unwrap_or(0.0) {
                v if v >= 40.0 => Icon::SpeakerHigh,
                v if v > 0.0 => Icon::SpeakerLow,
                _ => Icon::SpeakerOff,
            };

            button_with_tooltip(
                icon_text(icon, 14).width(24).align_x(Alignment::Center),
                Message::ToggleSidebarMenu(Some(sidebar::Menu::Audio)),
                None,
                tooltip_position,
                move |theme, status| crate::style::button::transparent(theme, status, is_active),
            )
        };

        let mut buttons = column![ticker_search_button, layout_modal_button, audio_btn,];

        if self.journal_mode != data::JournalMode::Disabled {
            buttons = buttons.push(journal_button);
        }

        if self.quant_monitor.is_configured() {
            let is_active = self.quant_monitor.is_shown;
            buttons = buttons.push(button_with_tooltip(
                icon_text(Icon::ChartOutline, 14)
                    .width(24)
                    .align_x(Alignment::Center),
                Message::QuantMonitor(quant_monitor::Message::Toggle),
                Some("Hawk Quant: paper tests"),
                tooltip_position,
                move |theme, status| crate::style::button::transparent(theme, status, is_active),
            ));
        }

        #[cfg(feature = "volume-search")]
        if self.state.show_volume_search {
            let is_active = self.is_menu_active(sidebar::Menu::VolumeSearch);
            let volume_search_button = button_with_tooltip(
                icon_text(Icon::Sort, 14)
                    .width(24)
                    .align_x(Alignment::Center),
                Message::ToggleSidebarMenu(Some(sidebar::Menu::VolumeSearch)),
                Some("Пошук об'єму (Volume Search)"),
                tooltip_position,
                move |theme, status| crate::style::button::transparent(theme, status, is_active),
            );
            buttons = buttons.push(volume_search_button);
        }

        buttons
            .push(space::vertical())
            .push(settings_modal_button)
            .width(32)
            .spacing(8)
    }

    pub fn set_journal_mode(&mut self, mode: data::JournalMode) {
        self.journal_mode = mode;
        if mode == data::JournalMode::Disabled {
            self.journal.is_shown = false;
            self.is_journal_window_open = false;
        } else if mode == data::JournalMode::Extended {
            self.journal.is_shown = false;
        } else {
            self.is_journal_window_open = false;
        }
    }

    pub fn set_journal_window_open(&mut self, is_open: bool) {
        self.is_journal_window_open = is_open;
    }

    pub fn hide_tickers_table(&mut self) -> bool {
        let table = &mut self.tickers_table;

        if table.expand_ticker_card.is_some() {
            table.expand_ticker_card = None;
            return true;
        } else if table.is_shown {
            table.is_shown = false;
            return true;
        } else if self.journal.is_shown {
            self.journal.is_shown = false;
            return true;
        } else if self.quant_monitor.is_shown {
            self.quant_monitor.is_shown = false;
            return true;
        }

        false
    }

    pub fn is_menu_active(&self, menu: sidebar::Menu) -> bool {
        self.state.active_menu == Some(menu)
    }

    pub fn active_menu(&self) -> Option<sidebar::Menu> {
        self.state.active_menu
    }

    pub fn position(&self) -> sidebar::Position {
        self.state.position
    }

    pub fn set_menu(&mut self, menu: Option<sidebar::Menu>) {
        self.state.active_menu = menu;
    }

    pub fn sync_tickers_table_settings(&mut self) {
        let settings = &self.tickers_table.settings();
        self.state.tickers_table = Some(settings.clone());
    }

    pub fn tickers_info(&self) -> &FxHashMap<exchange::Ticker, Option<exchange::TickerInfo>> {
        &self.tickers_table.tickers_info
    }

    pub fn cache_enabled(&self) -> bool {
        self.tickers_table.cache_enabled()
    }

    pub fn set_cache_enabled(&mut self, enabled: bool) {
        self.tickers_table.set_cache_enabled(enabled);
    }

    pub fn is_metadata_loading(&self) -> bool {
        self.tickers_table.is_metadata_loading()
    }

    pub fn last_metadata_update(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.tickers_table.last_metadata_update()
    }

    pub fn force_refresh_metadata(&mut self) -> Option<Task<super::tickers_table::Message>> {
        self.tickers_table.force_refresh_metadata()
    }

    pub fn persist_metadata_cache(&self) {
        self.tickers_table.persist_metadata_cache();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_sidebar(mode: data::JournalMode) -> Sidebar {
        let (tickers_table, _) = TickersTable::new();
        Sidebar {
            state: data::Sidebar::default(),
            tickers_table,
            journal: Journal::new(),
            journal_mode: mode,
            is_journal_window_open: false,
            quant_monitor: QuantMonitor::new(None),
        }
    }

    fn monitor(message: quant_monitor::Message) -> Message {
        Message::QuantMonitor(message)
    }

    #[test]
    fn one_side_panel_is_open_at_a_time() {
        let mut sidebar = make_test_sidebar(data::JournalMode::Basic);
        let _ = sidebar.update(Message::Journal(super::journal::Message::ToggleJournal));
        let _ = sidebar.update(monitor(quant_monitor::Message::Toggle));
        assert!(sidebar.quant_monitor.is_shown && !sidebar.journal.is_shown);

        let _ = sidebar.update(Message::Journal(super::journal::Message::ToggleJournal));
        assert!(sidebar.journal.is_shown && !sidebar.quant_monitor.is_shown);

        let _ = sidebar.update(monitor(quant_monitor::Message::Toggle));
        assert!(sidebar.hide_tickers_table(), "Esc closes it");
        assert!(!sidebar.quant_monitor.is_shown);
    }

    #[test]
    fn a_coin_of_the_monitor_opens_its_binance_perpetual() {
        use exchange::{Ticker, TickerInfo, adapter::Exchange};
        let mut sidebar = make_test_sidebar(data::JournalMode::Basic);
        let click = || monitor(quant_monitor::Message::CoinSelected("DOTUSDT".into()));

        // the same name on another market is not the coin the paper test trades
        for (exchange, found) in [
            (Exchange::BybitLinear, false),
            (Exchange::BinanceLinear, true),
        ] {
            let ticker = Ticker::new("DOTUSDT", exchange);
            let info = TickerInfo::new(ticker, 0.001, 0.1, None);
            sidebar
                .tickers_table
                .tickers_info
                .insert(ticker, Some(info));
            match sidebar.update(click()).1 {
                Some(Action::TickerSelected(info, None)) => {
                    assert!(found);
                    assert_eq!(info.ticker, ticker);
                }
                Some(Action::Notify(why)) => assert!(!found && why.contains("DOTUSDT")),
                _ => panic!("a click must open a chart or say why not"),
            }
        }
    }

    #[test]
    fn test_extended_journal_mode_prevents_sidebar_basic_journal() {
        let mut sidebar = make_test_sidebar(data::JournalMode::Extended);

        // 1. Toggling journal in extended mode emits ToggleJournalWindow and keeps sidebar journal closed
        let (_, action) = sidebar.update(Message::Journal(super::journal::Message::ToggleJournal));
        assert!(matches!(action, Some(Action::ToggleJournalWindow)));
        assert!(!sidebar.journal.is_shown);

        // 2. Even if autofill or another operation set is_shown = true, update cleans it up
        sidebar.journal.is_shown = true;
        let (_, action) = sidebar.update(Message::Journal(super::journal::Message::ToggleJournal));
        assert!(matches!(action, Some(Action::ToggleJournalWindow)));
        assert!(!sidebar.journal.is_shown);

        // 3. In Extended mode, setting journal mode ensures is_shown is false
        sidebar.set_journal_mode(data::JournalMode::Extended);
        assert!(!sidebar.journal.is_shown);
    }

    #[test]
    fn test_basic_journal_mode_opens_sidebar_journal() {
        let mut sidebar = make_test_sidebar(data::JournalMode::Basic);

        // 1. Toggling journal in basic mode toggles journal.is_shown directly
        let (_, action) = sidebar.update(Message::Journal(super::journal::Message::ToggleJournal));
        assert!(action.is_none());
        assert!(sidebar.journal.is_shown);

        // 2. When basic journal is shown, tickers table is hidden
        assert!(!sidebar.tickers_table.is_shown);

        // 3. Toggling again closes it
        let (_, _) = sidebar.update(Message::Journal(super::journal::Message::ToggleJournal));
        assert!(!sidebar.journal.is_shown);
    }
}

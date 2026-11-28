use crate::style::{self, Icon, icon_text};
use data::journal::{JournalEntry, JournalStats, TradeSide, TradeStatus};
use exchange::adapter::trade_import::{
    ImportCredentials, ImportExchangeKind, ImportedTrade, fetch_exchange_trades,
};
use iced::{
    Alignment, Element, Length, Size, Task, Theme,
    widget::{button, column, container, row, scrollable, space, text, text_input},
};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct ActiveImageViewer {
    pub entry_id: Option<Uuid>,
    pub image_name: String,
    pub ticker: String,
    pub title: String,
    pub details: String,
}

#[derive(Debug, Clone)]
pub enum Message {
    ToggleJournal,
    SetStatusFilter(Option<TradeStatus>),
    ToggleAddForm,
    InputTicker(String),
    InputExchange(String),
    InputSide(TradeSide),
    InputEntryPrice(String),
    InputStopPrice(String),
    InputTargetPrice(String),
    InputExitPrice(String),
    InputSize(String),
    InputFee(String),
    InputTag(String),
    InputNotes(String),
    SubmitTrade,
    CancelForm,
    DeleteTrade(Uuid),
    OpenClosePrompt(Uuid),
    InputClosingExitPrice(String),
    InputClosingFee(String),
    ConfirmCloseTrade,
    CancelClosePrompt,
    SelectTicker(String),
    PasteScreenshot,
    PasteScreenshotFromHotkey,
    PickImageFile,
    ImageFilePickedForForm(Option<PathBuf>),
    RemoveFormImage(usize),
    ViewImage(ActiveImageViewer),
    CloseImageViewer,
    AttachImageToTrade(Uuid),
    ImageFilePickedForTrade(Uuid, Option<PathBuf>),
    PasteScreenshotToTrade(Uuid),
    ClipboardImageSaved {
        from_hotkey: bool,
        result: Result<String, String>,
    },
    FormImageImported(Result<String, String>),
    TradeImageSaved(Uuid, Result<String, String>),
    DeleteTradeImage {
        entry_id: Uuid,
        image_name: String,
    },

    // Exchange API trade history import
    ToggleImportModal,
    SelectImportExchange(ImportExchangeKind),
    InputImportKeyOrAddress(String),
    InputImportApiSecret(String),
    InputImportPassphrase(String),
    InputImportSymbol(String),
    InputImportLimit(String),
    SubmitImport,
    ImportFinished(Result<Vec<ImportedTrade>, String>),
    CloseImportModal,
}

pub enum Action {
    TickerSelected(String),
}

pub struct Journal {
    pub entries: Vec<JournalEntry>,
    pub stats: JournalStats,
    pub is_shown: bool,
    pub filter_status: Option<TradeStatus>,
    pub show_add_form: bool,

    // Form inputs
    pub input_ticker: String,
    pub input_exchange: String,
    pub input_side: TradeSide,
    pub input_entry_price: String,
    pub input_stop_price: String,
    pub input_target_price: String,
    pub input_exit_price: String,
    pub input_size: String,
    pub input_fee: String,
    pub input_tag: String,
    pub input_notes: String,
    pub input_images: Vec<String>,
    pub input_drawing_id: Option<Uuid>,
    pub last_used_size: Option<f64>,

    // Quick close modal/prompt
    pub closing_id: Option<Uuid>,
    pub closing_exit_price: String,
    pub closing_fee: String,

    // API trade import
    pub show_import_modal: bool,
    pub import_exchange: ImportExchangeKind,
    pub import_key_or_address: String,
    pub import_api_secret: String,
    pub import_passphrase: String,
    pub import_symbol: String,
    pub import_limit: String,
    pub is_importing: bool,
    pub import_status_message: Option<(String, bool)>,

    pub viewing_image: Option<ActiveImageViewer>,
    pub error_message: Option<String>,
}

impl Journal {
    pub fn new() -> Self {
        let entries = data::load_journal();
        let stats = JournalStats::compute(&entries);

        Self {
            entries,
            stats,
            is_shown: false,
            filter_status: None,
            show_add_form: false,

            input_ticker: String::new(),
            input_exchange: "Binance".to_string(),
            input_side: TradeSide::Long,
            input_entry_price: String::new(),
            input_stop_price: String::new(),
            input_target_price: String::new(),
            input_exit_price: String::new(),
            input_size: String::new(),
            input_fee: "0".to_string(),
            input_tag: String::new(),
            input_notes: String::new(),
            input_images: Vec::new(),
            input_drawing_id: None,
            last_used_size: None,

            closing_id: None,
            closing_exit_price: String::new(),
            closing_fee: "0".to_string(),

            show_import_modal: false,
            import_exchange: ImportExchangeKind::Hyperliquid,
            import_key_or_address: String::new(),
            import_api_secret: String::new(),
            import_passphrase: String::new(),
            import_symbol: String::new(),
            import_limit: "100".to_string(),
            is_importing: false,
            import_status_message: None,

            viewing_image: None,
            error_message: None,
        }
    }

    pub fn is_image_modal_open(&self) -> bool {
        self.viewing_image.is_some()
    }

    pub fn autofill_trade(&mut self, autofill: data::journal::PositionAutofill) {
        self.is_shown = true;
        self.show_add_form = true;
        self.input_ticker = autofill.ticker;
        self.input_exchange = autofill.exchange;
        self.input_side = autofill.side;
        self.input_entry_price = format_trade_price(autofill.entry_price);
        self.input_stop_price = format_trade_price(autofill.stop_price);
        self.input_target_price = format_trade_price(autofill.target_price);
        self.input_exit_price = autofill
            .exit_price
            .map(format_trade_price)
            .unwrap_or_default();
        self.input_drawing_id = autofill.drawing_id;
        self.input_notes = autofill.notes;
        if self.input_size.trim().is_empty() {
            self.input_size = self
                .last_used_size
                .map(|s| {
                    let formatted = format!("{:.4}", s);
                    formatted
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .to_string()
                })
                .unwrap_or_else(|| "1".to_string());
        }
        if self.input_fee.is_empty() {
            self.input_fee = "0".to_string();
        }
    }

    pub fn form_planned_rr(&self) -> Option<f64> {
        let entry = self.input_entry_price.trim().parse::<f64>().ok()?;
        let stop = self.input_stop_price.trim().parse::<f64>().ok()?;
        let target = self.input_target_price.trim().parse::<f64>().ok()?;
        if entry <= 0.0 || stop <= 0.0 || target <= 0.0 {
            return None;
        }
        let (risk, reward) = match self.input_side {
            TradeSide::Long => (entry - stop, target - entry),
            TradeSide::Short => (stop - entry, entry - target),
        };
        if risk > 0.0 && reward > 0.0 {
            Some(reward / risk)
        } else {
            None
        }
    }

    pub fn update(&mut self, message: Message) -> (Task<Message>, Option<Action>) {
        match message {
            Message::ToggleJournal => {
                self.is_shown = !self.is_shown;
                self.error_message = None;
            }
            Message::SetStatusFilter(status) => {
                self.filter_status = status;
            }
            Message::ToggleAddForm => {
                self.show_add_form = !self.show_add_form;
                self.error_message = None;
            }
            Message::InputTicker(ticker) => {
                self.input_ticker = ticker.to_uppercase();
            }
            Message::InputExchange(exchange) => {
                self.input_exchange = exchange;
            }
            Message::InputSide(side) => {
                self.input_side = side;
            }
            Message::InputEntryPrice(price) => {
                self.input_entry_price = price;
            }
            Message::InputStopPrice(price) => {
                self.input_stop_price = price;
            }
            Message::InputTargetPrice(price) => {
                self.input_target_price = price;
            }
            Message::InputExitPrice(price) => {
                self.input_exit_price = price;
            }
            Message::InputSize(size) => {
                self.input_size = size;
            }
            Message::InputFee(fee) => {
                self.input_fee = fee;
            }
            Message::InputTag(tag) => {
                self.input_tag = tag;
            }
            Message::InputNotes(notes) => {
                self.input_notes = notes;
            }
            Message::SubmitTrade => {
                let entry_price = match self.input_entry_price.trim().parse::<f64>() {
                    Ok(p) if p > 0.0 => p,
                    _ => {
                        self.error_message = Some("Invalid entry price".to_string());
                        return (Task::none(), None);
                    }
                };

                let stop_price = if self.input_stop_price.trim().is_empty() {
                    None
                } else {
                    match self.input_stop_price.trim().parse::<f64>() {
                        Ok(p) if p > 0.0 => Some(p),
                        _ => {
                            self.error_message = Some("Invalid stop loss price".to_string());
                            return (Task::none(), None);
                        }
                    }
                };

                let target_price = if self.input_target_price.trim().is_empty() {
                    None
                } else {
                    match self.input_target_price.trim().parse::<f64>() {
                        Ok(p) if p > 0.0 => Some(p),
                        _ => {
                            self.error_message = Some("Invalid take profit price".to_string());
                            return (Task::none(), None);
                        }
                    }
                };

                let size = match self.input_size.trim().parse::<f64>() {
                    Ok(s) if s > 0.0 => s,
                    _ => {
                        self.error_message = Some("Invalid size".to_string());
                        return (Task::none(), None);
                    }
                };
                self.last_used_size = Some(size);

                let fee = self.input_fee.trim().parse::<f64>().unwrap_or(0.0);
                let ticker = self.input_ticker.trim().to_uppercase();
                if ticker.is_empty() {
                    self.error_message = Some("Ticker cannot be empty".to_string());
                    return (Task::none(), None);
                }

                let tag = if self.input_tag.trim().is_empty() {
                    None
                } else {
                    Some(self.input_tag.trim().to_string())
                };

                let mut entry = JournalEntry::new(
                    self.input_exchange.trim().to_string(),
                    ticker,
                    self.input_side,
                    entry_price,
                    size,
                    fee,
                    tag,
                    self.input_notes.trim().to_string(),
                );

                entry.stop_price = stop_price;
                entry.target_price = target_price;
                entry.drawing_id = self.input_drawing_id.take();
                entry.images = std::mem::take(&mut self.input_images);

                if !self.input_exit_price.trim().is_empty()
                    && let Ok(exit_price) = self.input_exit_price.trim().parse::<f64>()
                    && exit_price > 0.0
                {
                    entry.close(exit_price, 0.0);
                }

                // Insert newest at top
                self.entries.insert(0, entry);
                self.stats = JournalStats::compute(&self.entries);
                let _ = data::save_journal(&self.entries);

                // Reset form
                self.show_add_form = false;
                self.input_ticker.clear();
                self.input_entry_price.clear();
                self.input_stop_price.clear();
                self.input_target_price.clear();
                self.input_exit_price.clear();
                self.input_size.clear();
                self.input_fee = "0".to_string();
                self.input_tag.clear();
                self.input_notes.clear();
                self.input_images.clear();
                self.input_drawing_id = None;
                self.error_message = None;
            }
            Message::CancelForm => {
                self.show_add_form = false;
                for img in self.input_images.drain(..) {
                    data::delete_journal_image_files(&img);
                }
                self.input_drawing_id = None;
                self.error_message = None;
            }
            Message::DeleteTrade(id) => {
                if let Some(entry) = self.entries.iter().find(|e| e.id == id) {
                    for img in &entry.images {
                        data::delete_journal_image_files(img);
                    }
                }
                self.entries.retain(|e| e.id != id);
                self.stats = JournalStats::compute(&self.entries);
                let _ = data::save_journal(&self.entries);
            }
            Message::OpenClosePrompt(id) => {
                self.closing_id = Some(id);
                self.closing_exit_price.clear();
                self.closing_fee = "0".to_string();
                self.error_message = None;
            }
            Message::InputClosingExitPrice(price) => {
                self.closing_exit_price = price;
            }
            Message::InputClosingFee(fee) => {
                self.closing_fee = fee;
            }
            Message::ConfirmCloseTrade => {
                if let Some(id) = self.closing_id {
                    let exit_price = match self.closing_exit_price.trim().parse::<f64>() {
                        Ok(p) if p > 0.0 => p,
                        _ => {
                            self.error_message = Some("Invalid exit price".to_string());
                            return (Task::none(), None);
                        }
                    };
                    let fee = self.closing_fee.trim().parse::<f64>().unwrap_or(0.0);

                    if let Some(trade) = self.entries.iter_mut().find(|e| e.id == id) {
                        trade.close(exit_price, fee);
                    }

                    self.stats = JournalStats::compute(&self.entries);
                    let _ = data::save_journal(&self.entries);
                    self.closing_id = None;
                    self.error_message = None;
                }
            }
            Message::CancelClosePrompt => {
                self.closing_id = None;
                self.error_message = None;
            }
            Message::SelectTicker(ticker) => {
                return (Task::none(), Some(Action::TickerSelected(ticker)));
            }
            Message::PasteScreenshot => {
                let task = Task::perform(
                    crate::journal_media::save_clipboard_image_async(),
                    |result| Message::ClipboardImageSaved {
                        from_hotkey: false,
                        result,
                    },
                );
                return (task, None);
            }
            Message::PasteScreenshotFromHotkey => {
                let task = Task::perform(
                    crate::journal_media::save_clipboard_image_async(),
                    |result| Message::ClipboardImageSaved {
                        from_hotkey: true,
                        result,
                    },
                );
                return (task, None);
            }
            Message::ClipboardImageSaved {
                from_hotkey,
                result,
            } => match result {
                Ok(file_name) => {
                    if self.show_add_form {
                        self.input_images.push(file_name);
                    } else if let Some(first) = self.entries.first_mut() {
                        first.images.push(file_name);
                        let _ = data::save_journal(&self.entries);
                    } else {
                        self.show_add_form = true;
                        self.input_images.push(file_name);
                    }
                    self.error_message = None;
                }
                Err(err) => {
                    if !from_hotkey {
                        self.error_message = Some(err);
                    }
                }
            },
            Message::PickImageFile => {
                let task = Task::perform(
                    crate::journal_media::pick_image_file_async(),
                    Message::ImageFilePickedForForm,
                );
                return (task, None);
            }
            Message::ImageFilePickedForForm(Some(path)) => {
                let task = Task::perform(
                    crate::journal_media::import_local_image_file_async(path),
                    Message::FormImageImported,
                );
                return (task, None);
            }
            Message::FormImageImported(result) => match result {
                Ok(file_name) => {
                    self.input_images.push(file_name);
                    self.error_message = None;
                }
                Err(err) => {
                    self.error_message = Some(err);
                }
            },
            Message::ImageFilePickedForForm(None) => {}
            Message::RemoveFormImage(idx) => {
                if idx < self.input_images.len() {
                    let file_name = self.input_images.remove(idx);
                    data::delete_journal_image_files(&file_name);
                }
            }
            Message::ViewImage(viewer) => {
                self.viewing_image = Some(viewer);
            }
            Message::CloseImageViewer => {
                self.viewing_image = None;
            }
            Message::AttachImageToTrade(id) => {
                let task =
                    Task::perform(crate::journal_media::pick_image_file_async(), move |res| {
                        Message::ImageFilePickedForTrade(id, res)
                    });
                return (task, None);
            }
            Message::ImageFilePickedForTrade(id, Some(path)) => {
                let task = Task::perform(
                    crate::journal_media::import_local_image_file_async(path),
                    move |result| Message::TradeImageSaved(id, result),
                );
                return (task, None);
            }
            Message::ImageFilePickedForTrade(_id, None) => {}
            Message::PasteScreenshotToTrade(id) => {
                let task = Task::perform(
                    crate::journal_media::save_clipboard_image_async(),
                    move |result| Message::TradeImageSaved(id, result),
                );
                return (task, None);
            }
            Message::TradeImageSaved(id, result) => match result {
                Ok(file_name) => {
                    if let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) {
                        entry.images.push(file_name);
                        let _ = data::save_journal(&self.entries);
                    }
                    self.error_message = None;
                }
                Err(err) => {
                    self.error_message = Some(err);
                }
            },
            Message::DeleteTradeImage {
                entry_id,
                image_name,
            } => {
                if let Some(entry) = self.entries.iter_mut().find(|e| e.id == entry_id) {
                    entry.images.retain(|name| name != &image_name);
                    data::delete_journal_image_files(&image_name);
                    let _ = data::save_journal(&self.entries);
                }
                if let Some(viewer) = &self.viewing_image
                    && viewer.image_name == image_name
                {
                    self.viewing_image = None;
                }
            }
            Message::ToggleImportModal => {
                self.show_import_modal = !self.show_import_modal;
                if self.show_import_modal {
                    self.show_add_form = false;
                    self.import_status_message = None;
                }
            }
            Message::SelectImportExchange(kind) => {
                self.import_exchange = kind;
                self.import_status_message = None;
            }
            Message::InputImportKeyOrAddress(val) => {
                self.import_key_or_address = val;
            }
            Message::InputImportApiSecret(val) => {
                self.import_api_secret = val;
            }
            Message::InputImportPassphrase(val) => {
                self.import_passphrase = val;
            }
            Message::InputImportSymbol(val) => {
                self.import_symbol = val;
            }
            Message::InputImportLimit(val) => {
                self.import_limit = val;
            }
            Message::CloseImportModal => {
                self.show_import_modal = false;
                self.import_status_message = None;
            }
            Message::SubmitImport => {
                if self.is_importing {
                    return (Task::none(), None);
                }

                let key_or_addr = self.import_key_or_address.trim().to_string();
                if key_or_addr.is_empty() {
                    let err = if self.import_exchange == ImportExchangeKind::Hyperliquid {
                        "Public wallet address (0x...) is required"
                    } else {
                        "API Key is required"
                    };
                    self.import_status_message = Some((err.to_string(), false));
                    return (Task::none(), None);
                }

                if self.import_exchange.requires_secret()
                    && self.import_api_secret.trim().is_empty()
                {
                    self.import_status_message =
                        Some(("API Secret is required".to_string(), false));
                    return (Task::none(), None);
                }

                if self.import_exchange.requires_passphrase()
                    && self.import_passphrase.trim().is_empty()
                {
                    self.import_status_message =
                        Some(("Passphrase is required for OKX".to_string(), false));
                    return (Task::none(), None);
                }

                let creds = ImportCredentials {
                    exchange: self.import_exchange,
                    key_or_address: key_or_addr,
                    api_secret: self.import_api_secret.trim().to_string(),
                    passphrase: self.import_passphrase.trim().to_string(),
                    symbol: if self.import_symbol.trim().is_empty() {
                        None
                    } else {
                        Some(self.import_symbol.trim().to_uppercase())
                    },
                    limit: self.import_limit.trim().parse::<usize>().ok(),
                };

                self.is_importing = true;
                self.import_status_message = None;

                return (
                    Task::perform(
                        async move {
                            fetch_exchange_trades(&creds)
                                .await
                                .map_err(|e| e.to_string())
                        },
                        Message::ImportFinished,
                    ),
                    None,
                );
            }
            Message::ImportFinished(res) => {
                self.is_importing = false;
                match res {
                    Ok(trades) => {
                        let total = trades.len();
                        let exchange_name = self.import_exchange.exchange_name();
                        let added = data::journal::deduplicate_and_merge_imported_trades(
                            &mut self.entries,
                            trades,
                        );
                        let skipped = total.saturating_sub(added);
                        self.stats = JournalStats::compute(&self.entries);
                        if let Err(e) = data::save_journal(&self.entries) {
                            log::error!("Failed to save journal after import: {e}");
                        }
                        self.import_status_message = Some((
                            format!(
                                "Import complete: {added} new trade(s) from {exchange_name} added ({skipped} duplicate(s) skipped)."
                            ),
                            true,
                        ));
                    }
                    Err(err) => {
                        self.import_status_message = Some((format!("Import error: {err}"), false));
                    }
                }
            }
        }
        (Task::none(), None)
    }

    pub fn view_image_modal(&self) -> Element<'_, Message> {
        let Some(viewer) = &self.viewing_image else {
            return column![].into();
        };

        let full_path = data::journal_image_path(&viewer.image_name);

        let image_element: Element<'_, Message> = if full_path.exists() {
            iced::widget::image(iced::widget::image::Handle::from_path(&full_path))
                .content_fit(iced::ContentFit::Contain)
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            container(
                column![
                    text("Image file not found on disk")
                        .size(14)
                        .color(iced::Color::from_rgb8(239, 68, 68)),
                    text(full_path.display().to_string())
                        .size(11)
                        .color(iced::Color::from_rgb8(150, 150, 150)),
                ]
                .spacing(8)
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        };

        let close_btn = button(icon_text(Icon::Close, 14).align_x(Alignment::Center))
            .padding([4.0, 8.0])
            .on_press(Message::CloseImageViewer)
            .style(|theme, status| style::button::transparent(theme, status, false));

        let delete_btn = if let Some(entry_id) = viewer.entry_id {
            let img_name = viewer.image_name.clone();
            button(
                row![icon_text(Icon::TrashBin, 11), text("Delete Image").size(11)]
                    .spacing(4)
                    .align_y(Alignment::Center),
            )
            .padding([4.0, 8.0])
            .on_press(Message::DeleteTradeImage {
                entry_id,
                image_name: img_name,
            })
            .style(|theme, status| style::button::cancel(theme, status, false))
        } else {
            button(
                row![icon_text(Icon::TrashBin, 11), text("Remove").size(11)]
                    .spacing(4)
                    .align_y(Alignment::Center),
            )
            .padding([4.0, 8.0])
            .on_press(Message::CloseImageViewer)
            .style(|theme, status| style::button::cancel(theme, status, false))
        };

        let ticker_badge: Element<'_, Message> = if !viewer.ticker.is_empty() {
            container(text(&viewer.ticker).size(12).font(iced::Font {
                weight: iced::font::Weight::Bold,
                ..Default::default()
            }))
            .padding([3.0, 8.0])
            .style(style::journal_stat_box)
            .into()
        } else {
            column![].into()
        };

        let modal_header = row![
            ticker_badge,
            column![
                text(&viewer.title).size(14).font(iced::Font {
                    weight: iced::font::Weight::Bold,
                    ..Default::default()
                }),
                text(&viewer.details)
                    .size(11)
                    .color(iced::Color::from_rgb8(180, 180, 180)),
            ]
            .spacing(2),
            space::horizontal(),
            delete_btn,
            close_btn,
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let inner_card = container(
            column![
                modal_header,
                container(image_element)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(4),
            ]
            .spacing(8),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(12)
        .style(|_theme: &Theme| container::Style {
            background: Some(iced::Color::from_rgba(0.08, 0.09, 0.11, 0.98).into()),
            border: iced::border::Border {
                color: iced::Color::from_rgba(0.3, 0.35, 0.4, 0.6),
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        });

        iced::widget::mouse_area(
            container(
                iced::widget::mouse_area(inner_card).on_press(Message::ViewImage(viewer.clone())),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(16)
            .style(|_theme: &Theme| container::Style {
                background: Some(iced::Color::from_rgba(0.0, 0.0, 0.0, 0.85).into()),
                ..Default::default()
            }),
        )
        .on_press(Message::CloseImageViewer)
        .into()
    }

    pub fn view(&self, _size: Size) -> Element<'_, Message> {
        let title_bar = row![
            text("TRADE JOURNAL").size(13).font(iced::Font {
                weight: iced::font::Weight::Bold,
                ..Default::default()
            }),
            space::horizontal(),
            button(
                text(if self.show_import_modal {
                    "Close"
                } else {
                    "Import"
                })
                .size(11)
                .align_x(Alignment::Center)
            )
            .padding([3.0, 5.0])
            .on_press(Message::ToggleImportModal)
            .style(|theme, status| style::button::bordered_toggle(
                theme,
                status,
                self.show_import_modal
            )),
            button(
                text(if self.show_add_form {
                    "Cancel"
                } else {
                    "+ New"
                })
                .size(11)
                .align_x(Alignment::Center)
            )
            .padding([3.0, 5.0])
            .on_press(Message::ToggleAddForm)
            .style(|theme, status| style::button::bordered_toggle(
                theme,
                status,
                self.show_add_form
            )),
            button(icon_text(Icon::Close, 12).align_x(Alignment::Center))
                .padding([3.0, 6.0])
                .on_press(Message::ToggleJournal)
                .style(|theme, status| style::button::transparent(theme, status, false)),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let stats_bar = self.view_stats_bar();
        let filter_bar = self.view_filter_bar();

        let mut content = column![title_bar, stats_bar, filter_bar].spacing(8);

        if let Some(err) = &self.error_message {
            let err_container = container(
                text(err)
                    .size(12)
                    .color(iced::Color::from_rgb8(239, 68, 68)),
            )
            .padding([4.0, 8.0])
            .style(|theme: &Theme| style::journal_card(theme, Some(false)));
            content = content.push(err_container);
        }

        if self.show_add_form {
            content = content.push(self.view_add_form());
        }

        if self.show_import_modal {
            content = content.push(self.view_import_modal(false));
        }

        if let Some(closing_id) = self.closing_id {
            content = content.push(self.view_close_prompt(closing_id));
        }

        let trade_cards = self.view_trade_list();
        content = content.push(trade_cards);

        let panel = container(content)
            .width(330)
            .padding(8)
            .style(style::journal_panel);

        if self.viewing_image.is_some() {
            iced::widget::stack![panel, self.view_image_modal()].into()
        } else {
            panel.into()
        }
    }

    fn view_stats_bar(&self) -> Element<'_, Message> {
        let pnl_sign = if self.stats.net_pnl > 0.0 { "+" } else { "" };
        let pnl_str = format!("{}${:.2}", pnl_sign, self.stats.net_pnl);
        let winrate_str = format!("{:.1}%", self.stats.win_rate);
        let count_str = format!("{}/{}", self.stats.closed_trades, self.stats.total_trades);
        let net_pnl = self.stats.net_pnl;

        let pnl_box = container(
            column![
                text("Net PnL").size(10),
                text(pnl_str)
                    .size(13)
                    .font(iced::Font {
                        weight: iced::font::Weight::Bold,
                        ..Default::default()
                    })
                    .style(move |theme: &Theme| style::pnl_text(theme, net_pnl)),
            ]
            .spacing(2)
            .align_x(Alignment::Center),
        )
        .width(Length::FillPortion(1))
        .padding(6)
        .style(style::journal_stat_box);

        let winrate_box = container(
            column![
                text("Winrate").size(10),
                text(winrate_str).size(13).font(iced::Font {
                    weight: iced::font::Weight::Bold,
                    ..Default::default()
                }),
            ]
            .spacing(2)
            .align_x(Alignment::Center),
        )
        .width(Length::FillPortion(1))
        .padding(6)
        .style(style::journal_stat_box);

        let rr_str = if self.stats.avg_realized_rr > 0.0 {
            format!("1:{:.2}", self.stats.avg_realized_rr)
        } else if self.stats.avg_planned_rr > 0.0 {
            format!("1:{:.2}p", self.stats.avg_planned_rr)
        } else {
            "-".to_string()
        };
        let rr_box = container(
            column![
                text("Avg R:R").size(10),
                text(rr_str).size(13).font(iced::Font {
                    weight: iced::font::Weight::Bold,
                    ..Default::default()
                }),
            ]
            .spacing(2)
            .align_x(Alignment::Center),
        )
        .width(Length::FillPortion(1))
        .padding(6)
        .style(style::journal_stat_box);

        let count_box = container(
            column![
                text("Closed/Tot").size(10),
                text(count_str).size(13).font(iced::Font {
                    weight: iced::font::Weight::Bold,
                    ..Default::default()
                }),
            ]
            .spacing(2)
            .align_x(Alignment::Center),
        )
        .width(Length::FillPortion(1))
        .padding(6)
        .style(style::journal_stat_box);

        row![pnl_box, winrate_box, rr_box, count_box]
            .spacing(4)
            .width(Length::Fill)
            .into()
    }

    fn view_filter_bar(&self) -> Element<'_, Message> {
        let is_all = self.filter_status.is_none();
        let is_open = self.filter_status == Some(TradeStatus::Open);
        let is_closed = self.filter_status == Some(TradeStatus::Closed);

        let all_btn = button(text("All").size(11).align_x(Alignment::Center))
            .width(Length::FillPortion(1))
            .padding([2.0, 4.0])
            .on_press(Message::SetStatusFilter(None))
            .style(move |theme, status| style::button::bordered_toggle(theme, status, is_all));

        let open_btn = button(text("Open").size(11).align_x(Alignment::Center))
            .width(Length::FillPortion(1))
            .padding([2.0, 4.0])
            .on_press(Message::SetStatusFilter(Some(TradeStatus::Open)))
            .style(move |theme, status| style::button::bordered_toggle(theme, status, is_open));

        let closed_btn = button(text("Closed").size(11).align_x(Alignment::Center))
            .width(Length::FillPortion(1))
            .padding([2.0, 4.0])
            .on_press(Message::SetStatusFilter(Some(TradeStatus::Closed)))
            .style(move |theme, status| style::button::bordered_toggle(theme, status, is_closed));

        row![all_btn, open_btn, closed_btn]
            .spacing(4)
            .width(Length::Fill)
            .into()
    }

    fn view_import_modal(&self, is_dashboard: bool) -> Element<'_, Message> {
        let title_row = row![
            text("IMPORT EXCHANGE TRADES")
                .size(if is_dashboard { 14 } else { 12 })
                .font(iced::Font {
                    weight: iced::font::Weight::Bold,
                    ..Default::default()
                }),
            space::horizontal(),
            button(icon_text(Icon::Close, 11).align_x(Alignment::Center))
                .padding([2.0, 5.0])
                .on_press(Message::CloseImportModal)
                .style(|theme, status| style::button::transparent(theme, status, false)),
        ]
        .align_y(Alignment::Center);

        let ex_row1 = row![
            self.view_exchange_selector_btn(ImportExchangeKind::Hyperliquid),
            self.view_exchange_selector_btn(ImportExchangeKind::BinanceFutures),
            self.view_exchange_selector_btn(ImportExchangeKind::BinanceSpot),
            self.view_exchange_selector_btn(ImportExchangeKind::BybitLinear),
        ]
        .spacing(4);

        let ex_row2 = row![
            self.view_exchange_selector_btn(ImportExchangeKind::BybitSpot),
            self.view_exchange_selector_btn(ImportExchangeKind::OkexSwap),
            self.view_exchange_selector_btn(ImportExchangeKind::OkexSpot),
        ]
        .spacing(4);

        let key_or_addr_label = match self.import_exchange {
            ImportExchangeKind::Hyperliquid => "Wallet Address (0x...):",
            _ => "API Key:",
        };

        let key_or_addr_input = text_input(
            if self.import_exchange == ImportExchangeKind::Hyperliquid {
                "0x..."
            } else {
                "Exchange API Key"
            },
            &self.import_key_or_address,
        )
        .on_input(Message::InputImportKeyOrAddress)
        .padding([4.0, 6.0])
        .size(12);

        let mut form_fields = column![
            text(key_or_addr_label)
                .size(10)
                .color(iced::Color::from_rgb8(156, 163, 175)),
            key_or_addr_input,
        ]
        .spacing(4);

        if self.import_exchange.requires_secret() {
            let secret_input = text_input("Exchange API Secret", &self.import_api_secret)
                .secure(true)
                .on_input(Message::InputImportApiSecret)
                .padding([4.0, 6.0])
                .size(12);

            form_fields = form_fields.push(
                text("API Secret:")
                    .size(10)
                    .color(iced::Color::from_rgb8(156, 163, 175)),
            );
            form_fields = form_fields.push(secret_input);
        }

        if self.import_exchange.requires_passphrase() {
            let pass_input = text_input("OKX Passphrase", &self.import_passphrase)
                .secure(true)
                .on_input(Message::InputImportPassphrase)
                .padding([4.0, 6.0])
                .size(12);

            form_fields = form_fields.push(
                text("Passphrase:")
                    .size(10)
                    .color(iced::Color::from_rgb8(156, 163, 175)),
            );
            form_fields = form_fields.push(pass_input);
        }

        let symbol_input = text_input("All symbols if blank (e.g. BTCUSDT)", &self.import_symbol)
            .on_input(Message::InputImportSymbol)
            .padding([4.0, 6.0])
            .size(12);

        let limit_input = text_input("100", &self.import_limit)
            .on_input(Message::InputImportLimit)
            .padding([4.0, 6.0])
            .size(12);

        let options_row = row![
            column![
                text("Symbol filter (optional):")
                    .size(10)
                    .color(iced::Color::from_rgb8(156, 163, 175)),
                symbol_input,
            ]
            .width(Length::FillPortion(2))
            .spacing(4),
            column![
                text("Limit:")
                    .size(10)
                    .color(iced::Color::from_rgb8(156, 163, 175)),
                limit_input,
            ]
            .width(Length::FillPortion(1))
            .spacing(4),
        ]
        .spacing(8);

        form_fields = form_fields.push(options_row);

        let status_elem: Element<'_, Message> =
            if let Some((msg, is_success)) = &self.import_status_message {
                container(text(msg).size(11).color(if *is_success {
                    iced::Color::from_rgb8(34, 197, 94)
                } else {
                    iced::Color::from_rgb8(239, 68, 68)
                }))
                .padding([4.0, 6.0])
                .into()
            } else if self.is_importing {
                container(
                    text("Fetching trade history from exchange...")
                        .size(11)
                        .color(iced::Color::from_rgb8(59, 130, 246)),
                )
                .padding([4.0, 6.0])
                .into()
            } else {
                column![].into()
            };

        let mut submit_button = button(
            text(if self.is_importing {
                "Importing..."
            } else {
                "Fetch & Import Trades"
            })
            .size(12)
            .align_x(Alignment::Center),
        )
        .padding([5.0, 12.0]);

        if !self.is_importing {
            submit_button = submit_button.on_press(Message::SubmitImport);
        }

        let is_importing = self.is_importing;
        let submit_button = submit_button.style(move |theme, status| {
            if is_importing {
                style::button::bordered_toggle(theme, status, false)
            } else {
                style::button::confirm(theme, status, true)
            }
        });

        let cancel_button = button(text("Cancel").size(12).align_x(Alignment::Center))
            .padding([5.0, 10.0])
            .on_press(Message::CloseImportModal)
            .style(|theme, status| style::button::bordered_toggle(theme, status, false));

        let actions_row = row![space::horizontal(), cancel_button, submit_button]
            .spacing(8)
            .align_y(Alignment::Center);

        container(
            column![
                title_row,
                ex_row1,
                ex_row2,
                form_fields,
                status_elem,
                actions_row,
            ]
            .spacing(10),
        )
        .padding(if is_dashboard { 14 } else { 8 })
        .style(|theme: &Theme| style::journal_card(theme, None))
        .into()
    }

    fn view_exchange_selector_btn(&self, kind: ImportExchangeKind) -> Element<'_, Message> {
        let is_selected = self.import_exchange == kind;
        button(
            text(kind.exchange_name())
                .size(11)
                .align_x(Alignment::Center),
        )
        .padding([3.0, 6.0])
        .on_press(Message::SelectImportExchange(kind))
        .style(move |theme, status| {
            if is_selected {
                style::button::confirm(theme, status, true)
            } else {
                style::button::bordered_toggle(theme, status, false)
            }
        })
        .into()
    }

    fn view_add_form(&self) -> Element<'_, Message> {
        let is_long = self.input_side == TradeSide::Long;

        let side_row = row![
            button(text("LONG").size(11).align_x(Alignment::Center))
                .width(Length::FillPortion(1))
                .padding([4.0, 6.0])
                .on_press(Message::InputSide(TradeSide::Long))
                .style(move |theme, status| {
                    if is_long {
                        style::button::confirm(theme, status, true)
                    } else {
                        style::button::bordered_toggle(theme, status, false)
                    }
                }),
            button(text("SHORT").size(11).align_x(Alignment::Center))
                .width(Length::FillPortion(1))
                .padding([4.0, 6.0])
                .on_press(Message::InputSide(TradeSide::Short))
                .style(move |theme, status| {
                    if !is_long {
                        style::button::cancel(theme, status, true)
                    } else {
                        style::button::bordered_toggle(theme, status, false)
                    }
                }),
        ]
        .spacing(4);

        let ticker_input = text_input("Ticker (e.g. BTCUSDT)", &self.input_ticker)
            .on_input(Message::InputTicker)
            .on_submit(Message::SubmitTrade)
            .padding([4.0, 6.0])
            .size(12);

        let exchange_input = text_input("Exchange (e.g. Binance)", &self.input_exchange)
            .on_input(Message::InputExchange)
            .on_submit(Message::SubmitTrade)
            .padding([4.0, 6.0])
            .size(12);

        let entry_input = text_input("Entry Price", &self.input_entry_price)
            .on_input(Message::InputEntryPrice)
            .on_submit(Message::SubmitTrade)
            .padding([4.0, 6.0])
            .size(12);

        let stop_input = text_input("Stop Loss (SL)", &self.input_stop_price)
            .on_input(Message::InputStopPrice)
            .on_submit(Message::SubmitTrade)
            .padding([4.0, 6.0])
            .size(12);

        let target_input = text_input("Take Profit (TP)", &self.input_target_price)
            .on_input(Message::InputTargetPrice)
            .on_submit(Message::SubmitTrade)
            .padding([4.0, 6.0])
            .size(12);

        let exit_input = text_input("Exit Price (optional)", &self.input_exit_price)
            .on_input(Message::InputExitPrice)
            .on_submit(Message::SubmitTrade)
            .padding([4.0, 6.0])
            .size(12);

        let size_input = text_input("Size / Qty", &self.input_size)
            .id("journal_size_input")
            .on_input(Message::InputSize)
            .on_submit(Message::SubmitTrade)
            .padding([4.0, 6.0])
            .size(12);

        let fee_input = text_input("Fee ($)", &self.input_fee)
            .on_input(Message::InputFee)
            .on_submit(Message::SubmitTrade)
            .padding([4.0, 6.0])
            .size(12);

        let tag_input = text_input("Strategy Tag (e.g. Breakout)", &self.input_tag)
            .on_input(Message::InputTag)
            .on_submit(Message::SubmitTrade)
            .padding([4.0, 6.0])
            .size(12);

        let notes_input = text_input("Notes...", &self.input_notes)
            .on_input(Message::InputNotes)
            .on_submit(Message::SubmitTrade)
            .padding([4.0, 6.0])
            .size(12);

        let plan_rr_elem: Element<'_, Message> = if let Some(rr) = self.form_planned_rr() {
            container(
                text(format!("R:R 1:{:.2}", rr))
                    .size(11)
                    .color(iced::Color::from_rgb8(34, 197, 94))
                    .font(iced::Font {
                        weight: iced::font::Weight::Bold,
                        ..Default::default()
                    }),
            )
            .padding([1.0, 4.0])
            .style(style::journal_stat_box)
            .into()
        } else {
            space::horizontal().into()
        };

        let mut image_section = column![].spacing(4);
        let paste_btn = button(
            row![
                icon_text(Icon::Journal, 10),
                text("Paste (Ctrl+V)").size(10),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .padding([3.0, 6.0])
        .on_press(Message::PasteScreenshot)
        .style(|theme, status| style::button::bordered_toggle(theme, status, false));

        let file_btn = button(
            row![icon_text(Icon::Folder, 10), text("Choose File").size(10),]
                .spacing(4)
                .align_y(Alignment::Center),
        )
        .padding([3.0, 6.0])
        .on_press(Message::PickImageFile)
        .style(|theme, status| style::button::bordered_toggle(theme, status, false));

        let media_buttons = row![paste_btn, file_btn]
            .spacing(4)
            .align_y(Alignment::Center);
        image_section = image_section.push(media_buttons);

        if !self.input_images.is_empty() {
            let mut thumbs_row = row![].spacing(4);
            for (idx, img_name) in self.input_images.iter().enumerate() {
                let thumb_path = data::journal_thumb_path(img_name);
                let full_path = data::journal_image_path(img_name);
                let display_path = if thumb_path.exists() {
                    thumb_path
                } else {
                    full_path
                };

                let thumb_img =
                    iced::widget::image(iced::widget::image::Handle::from_path(display_path))
                        .content_fit(iced::ContentFit::Cover)
                        .width(60)
                        .height(38);

                let view_btn = button(thumb_img)
                    .padding(0)
                    .on_press(Message::ViewImage(ActiveImageViewer {
                        entry_id: None,
                        image_name: img_name.clone(),
                        ticker: self.input_ticker.clone(),
                        title: format!(
                            "Preview: {}",
                            if self.input_ticker.is_empty() {
                                "New Trade"
                            } else {
                                &self.input_ticker
                            }
                        ),
                        details: "Draft Screenshot".to_string(),
                    }))
                    .style(|theme, status| style::button::transparent(theme, status, false));

                let remove_btn = button(icon_text(Icon::Close, 9).align_x(Alignment::Center))
                    .padding([2.0, 4.0])
                    .on_press(Message::RemoveFormImage(idx))
                    .style(|theme, status| style::button::cancel(theme, status, false));

                let thumb_card = container(
                    row![view_btn, remove_btn]
                        .spacing(2)
                        .align_y(Alignment::Start),
                )
                .padding(2)
                .style(style::journal_stat_box);

                thumbs_row = thumbs_row.push(thumb_card);
            }
            image_section = image_section.push(thumbs_row);
        }

        let action_row = row![
            button(text("Save Trade").size(12).align_x(Alignment::Center))
                .width(Length::FillPortion(1))
                .padding([4.0, 8.0])
                .on_press(Message::SubmitTrade)
                .style(|theme, status| style::button::confirm(theme, status, true)),
            button(text("Cancel").size(12).align_x(Alignment::Center))
                .width(Length::FillPortion(1))
                .padding([4.0, 8.0])
                .on_press(Message::CancelForm)
                .style(|theme, status| style::button::bordered_toggle(theme, status, false)),
        ]
        .spacing(4);

        container(
            column![
                row![
                    text("New Trade Entry").size(12).font(iced::Font {
                        weight: iced::font::Weight::Bold,
                        ..Default::default()
                    }),
                    space::horizontal(),
                    plan_rr_elem,
                ]
                .align_y(Alignment::Center),
                side_row,
                row![ticker_input, exchange_input].spacing(4),
                row![entry_input, size_input].spacing(4),
                row![stop_input, target_input].spacing(4),
                row![exit_input, fee_input].spacing(4),
                tag_input,
                notes_input,
                image_section,
                action_row,
            ]
            .spacing(6),
        )
        .padding(8)
        .style(|theme: &Theme| style::journal_card(theme, None))
        .into()
    }

    fn view_close_prompt(&self, _id: Uuid) -> Element<'_, Message> {
        let exit_input = text_input("Exit Price", &self.closing_exit_price)
            .on_input(Message::InputClosingExitPrice)
            .padding([4.0, 6.0])
            .size(12);

        let fee_input = text_input("Closing Fee ($)", &self.closing_fee)
            .on_input(Message::InputClosingFee)
            .padding([4.0, 6.0])
            .size(12);

        let action_row = row![
            button(text("Confirm Close").size(11).align_x(Alignment::Center))
                .width(Length::FillPortion(1))
                .padding([3.0, 6.0])
                .on_press(Message::ConfirmCloseTrade)
                .style(|theme, status| style::button::confirm(theme, status, true)),
            button(text("Cancel").size(11).align_x(Alignment::Center))
                .width(Length::FillPortion(1))
                .padding([3.0, 6.0])
                .on_press(Message::CancelClosePrompt)
                .style(|theme, status| style::button::bordered_toggle(theme, status, false)),
        ]
        .spacing(4);

        container(
            column![
                text("Close Position").size(12).font(iced::Font {
                    weight: iced::font::Weight::Bold,
                    ..Default::default()
                }),
                row![exit_input, fee_input].spacing(4),
                action_row,
            ]
            .spacing(6),
        )
        .padding(8)
        .style(|theme: &Theme| style::journal_card(theme, Some(true)))
        .into()
    }

    fn view_trade_list<'a>(&'a self) -> Element<'a, Message> {
        let filtered: Vec<&'a JournalEntry> = self
            .entries
            .iter()
            .filter(|e| match self.filter_status {
                Some(status) => e.status == status,
                None => true,
            })
            .collect();

        if filtered.is_empty() {
            return container(
                text("No trades recorded yet")
                    .size(12)
                    .color(iced::Color::from_rgb8(150, 150, 150))
                    .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .padding(16)
            .into();
        }

        let mut trade_col = column![].spacing(6);

        for entry in filtered {
            trade_col = trade_col.push(self.view_trade_card(entry));
        }

        scrollable::Scrollable::with_direction(
            trade_col,
            scrollable::Direction::Vertical(
                scrollable::Scrollbar::new().width(6).scroller_width(4),
            ),
        )
        .height(Length::Fill)
        .style(style::scroll_bar)
        .into()
    }

    fn view_trade_card<'a>(&'a self, entry: &'a JournalEntry) -> Element<'a, Message> {
        let is_long = entry.side == TradeSide::Long;
        let is_profit = entry.pnl.map(|p| p > 0.0001);

        let side_badge = container(text(if is_long { "LONG" } else { "SHORT" }).size(10).font(
            iced::Font {
                weight: iced::font::Weight::Bold,
                ..Default::default()
            },
        ))
        .padding([2.0, 4.0])
        .style(move |theme: &Theme| style::journal_badge(theme, is_long));

        let ticker_btn = button(text(&entry.ticker).size(12).font(iced::Font {
            weight: iced::font::Weight::Bold,
            ..Default::default()
        }))
        .padding(0)
        .on_press(Message::SelectTicker(entry.ticker.clone()))
        .style(|theme, status| style::button::transparent(theme, status, false));

        let status_text = match entry.status {
            TradeStatus::Open => text("OPEN")
                .size(10)
                .color(iced::Color::from_rgb8(234, 179, 8)),
            TradeStatus::Closed => text("CLOSED")
                .size(10)
                .color(iced::Color::from_rgb8(156, 163, 175)),
            TradeStatus::Cancelled => text("CANCELLED")
                .size(10)
                .color(iced::Color::from_rgb8(156, 163, 175)),
        };

        let attach_btn = button(icon_text(Icon::Journal, 10).align_x(Alignment::Center))
            .padding([2.0, 4.0])
            .on_press(Message::AttachImageToTrade(entry.id))
            .style(|theme, status| style::button::transparent(theme, status, false));

        let delete_btn = button(icon_text(Icon::TrashBin, 10).align_x(Alignment::Center))
            .padding([2.0, 4.0])
            .on_press(Message::DeleteTrade(entry.id))
            .style(|theme, status| style::button::transparent(theme, status, false));

        let header_row = row![
            side_badge,
            ticker_btn,
            space::horizontal(),
            status_text,
            attach_btn,
            delete_btn,
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        let exit_str = match entry.exit_price {
            Some(exit) => format!("{:.2}", exit),
            None => "-".to_string(),
        };

        let price_row = row![
            text(format!("Entry: {:.2}", entry.entry_price)).size(11),
            text(format!("Exit: {}", exit_str)).size(11),
            space::horizontal(),
            text(format!("Qty: {:.4}", entry.size)).size(11),
        ]
        .spacing(6);

        let mut sl_tp_row = row![].spacing(6).align_y(Alignment::Center);
        if let Some(sl) = entry.stop_price {
            sl_tp_row = sl_tp_row.push(
                text(format!("SL: {:.2}", sl))
                    .size(10)
                    .color(iced::Color::from_rgb8(239, 68, 68)),
            );
        }
        if let Some(tp) = entry.target_price {
            sl_tp_row = sl_tp_row.push(
                text(format!("TP: {:.2}", tp))
                    .size(10)
                    .color(iced::Color::from_rgb8(34, 197, 94)),
            );
        }
        if let Some(rr) = entry.planned_rr() {
            sl_tp_row = sl_tp_row.push(
                text(format!("(1:{:.2})", rr))
                    .size(10)
                    .color(iced::Color::from_rgb8(156, 163, 175)),
            );
        }

        let pnl_row = if let Some(pnl) = entry.pnl {
            let pct = entry.pnl_percent.unwrap_or(0.0);
            let sign = if pnl > 0.0 { "+" } else { "" };
            let rr_part = match entry.realized_rr() {
                Some(r) => format!(" [{:+.2}R]", r),
                None => String::new(),
            };
            let pnl_str = format!("{}${:.2} ({}{:.2}%){}", sign, pnl, sign, pct, rr_part);

            row![
                text("PnL:").size(11),
                text(pnl_str)
                    .size(11)
                    .font(iced::Font {
                        weight: iced::font::Weight::Bold,
                        ..Default::default()
                    })
                    .style(move |theme: &Theme| style::pnl_text(theme, pnl)),
                space::horizontal(),
                text(format!("Fee: ${:.2}", entry.fee)).size(10),
            ]
            .spacing(4)
        } else {
            let close_action = button(text("Close Position").size(10).align_x(Alignment::Center))
                .padding([2.0, 6.0])
                .on_press(Message::OpenClosePrompt(entry.id))
                .style(|theme, status| style::button::modifier(theme, status, false));

            row![
                text("Active position").size(11),
                space::horizontal(),
                close_action,
            ]
            .spacing(4)
            .align_y(Alignment::Center)
        };

        let mut card_col = column![header_row, price_row];
        if entry.stop_price.is_some() || entry.target_price.is_some() {
            card_col = card_col.push(sl_tp_row);
        }
        card_col = card_col.push(pnl_row).spacing(4);

        if let Some(tag) = &entry.setup_tag {
            let tag_badge = container(text(tag).size(9))
                .padding([1.0, 3.0])
                .style(style::journal_stat_box);
            card_col = card_col.push(tag_badge);
        }

        if !entry.notes.is_empty() {
            card_col = card_col.push(
                text(&entry.notes)
                    .size(10)
                    .color(iced::Color::from_rgb8(160, 160, 160)),
            );
        }

        if !entry.images.is_empty() {
            let mut img_row = row![].spacing(4);
            for img_name in &entry.images {
                let thumb_path = data::journal_thumb_path(img_name);
                let full_path = data::journal_image_path(img_name);
                let display_path = if thumb_path.exists() {
                    thumb_path
                } else {
                    full_path
                };

                let thumb_widget =
                    iced::widget::image(iced::widget::image::Handle::from_path(display_path))
                        .content_fit(iced::ContentFit::Cover)
                        .width(75)
                        .height(45);

                let pnl_desc = match entry.pnl {
                    Some(p) => format!("PnL: ${:.2}", p),
                    None => "Active position".to_string(),
                };

                let view_btn = button(thumb_widget)
                    .padding(1)
                    .on_press(Message::ViewImage(ActiveImageViewer {
                        entry_id: Some(entry.id),
                        image_name: img_name.clone(),
                        ticker: entry.ticker.clone(),
                        title: format!("{} ({})", entry.ticker, entry.side),
                        details: format!(
                            "{} | Entry: {:.2} | {}",
                            entry.exchange, entry.entry_price, pnl_desc
                        ),
                    }))
                    .style(|theme, status| style::button::bordered_toggle(theme, status, false));

                img_row = img_row.push(view_btn);
            }
            card_col = card_col.push(img_row);
        }

        // Timestamp
        if let Some(dt) = chrono::DateTime::from_timestamp_millis(entry.timestamp_open as i64) {
            let date_str = dt.format("%Y-%m-%d %H:%M").to_string();
            card_col = card_col.push(
                text(date_str)
                    .size(9)
                    .color(iced::Color::from_rgb8(120, 120, 120)),
            );
        }

        container(card_col)
            .width(Length::Fill)
            .padding(6)
            .style(move |theme: &Theme| style::journal_card(theme, is_profit))
            .into()
    }

    pub fn view_dashboard(&self) -> Element<'_, Message> {
        let title_bar = row![
            icon_text(Icon::Journal, 18),
            text("TRADE JOURNAL DASHBOARD").size(16).font(iced::Font {
                weight: iced::font::Weight::Bold,
                ..Default::default()
            }),
            space::horizontal(),
            container(self.view_filter_bar()).width(300),
            space::horizontal(),
            button(
                text(if self.show_import_modal {
                    "Cancel Import"
                } else {
                    "Import API History"
                })
                .size(12)
                .align_x(Alignment::Center),
            )
            .padding([6.0, 14.0])
            .on_press(Message::ToggleImportModal)
            .style(move |theme, status| {
                if self.show_import_modal {
                    style::button::bordered_toggle(theme, status, true)
                } else {
                    style::button::bordered_toggle(theme, status, false)
                }
            }),
            button(
                text(if self.show_add_form {
                    "Cancel Form"
                } else {
                    "+ Add Trade"
                })
                .size(12)
                .align_x(Alignment::Center)
            )
            .padding([6.0, 14.0])
            .on_press(Message::ToggleAddForm)
            .style(move |theme, status| {
                if self.show_add_form {
                    style::button::bordered_toggle(theme, status, true)
                } else {
                    style::button::confirm(theme, status, true)
                }
            }),
        ]
        .spacing(12)
        .align_y(Alignment::Center);

        // 6 KPI Metric Cards
        let kpi_row = self.view_dashboard_kpis();

        // 2 Analytics Breakdowns (Exchange & Strategy)
        let analytics_row = self.view_dashboard_analytics();

        let mut main_col = column![title_bar, kpi_row, analytics_row].spacing(16);

        if let Some(err) = &self.error_message {
            let err_container = container(
                text(err)
                    .size(12)
                    .color(iced::Color::from_rgb8(239, 68, 68)),
            )
            .padding([6.0, 12.0])
            .style(|theme: &Theme| style::journal_card(theme, Some(false)));
            main_col = main_col.push(err_container);
        }

        if self.show_add_form {
            main_col = main_col.push(self.view_dashboard_add_form());
        }

        if self.show_import_modal {
            main_col = main_col.push(self.view_import_modal(true));
        }

        if let Some(closing_id) = self.closing_id {
            main_col = main_col.push(self.view_close_prompt(closing_id));
        }

        // Trades Table
        let table = self.view_dashboard_table();
        main_col = main_col.push(table);

        let content = scrollable::Scrollable::with_direction(
            main_col,
            scrollable::Direction::Vertical(
                scrollable::Scrollbar::new().width(10).scroller_width(8),
            ),
        )
        .width(Length::Fill)
        .height(Length::Fill);

        let base = container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(20)
            .style(|theme: &Theme| {
                let palette = theme.extended_palette();
                container::Style {
                    background: Some(palette.background.base.color.into()),
                    ..Default::default()
                }
            });

        if self.viewing_image.is_some() {
            iced::widget::stack![base, self.view_image_modal()].into()
        } else {
            base.into()
        }
    }

    fn view_dashboard_kpis(&self) -> Element<'_, Message> {
        let pnl_sign = if self.stats.net_pnl > 0.0 { "+" } else { "" };
        let pnl_str = format!("{}${:.2}", pnl_sign, self.stats.net_pnl);
        let profit_str = format!("Gross Profit: +${:.2}", self.stats.total_profit);
        let loss_str = format!("Gross Loss: -${:.2}", self.stats.total_loss);
        let net_pnl = self.stats.net_pnl;

        let card_pnl = container(
            column![
                text("NET P&L")
                    .size(10)
                    .color(iced::Color::from_rgb8(156, 163, 175)),
                text(pnl_str)
                    .size(20)
                    .font(iced::Font {
                        weight: iced::font::Weight::Bold,
                        ..Default::default()
                    })
                    .style(move |theme: &Theme| style::pnl_text(theme, net_pnl)),
                text(format!("{} | {}", profit_str, loss_str))
                    .size(10)
                    .color(iced::Color::from_rgb8(140, 140, 140)),
            ]
            .spacing(4)
            .align_x(Alignment::Start),
        )
        .width(Length::FillPortion(1))
        .padding(12)
        .style(style::journal_stat_box);

        let winrate_str = format!("{:.1}%", self.stats.win_rate);
        let wl_sub = format!(
            "{}W / {}L / {}BE",
            self.stats.winning_trades, self.stats.losing_trades, self.stats.breakeven_trades
        );
        let card_winrate = container(
            column![
                text("WIN RATE")
                    .size(10)
                    .color(iced::Color::from_rgb8(156, 163, 175)),
                text(winrate_str).size(20).font(iced::Font {
                    weight: iced::font::Weight::Bold,
                    ..Default::default()
                }),
                text(wl_sub)
                    .size(10)
                    .color(iced::Color::from_rgb8(140, 140, 140)),
            ]
            .spacing(4)
            .align_x(Alignment::Start),
        )
        .width(Length::FillPortion(1))
        .padding(12)
        .style(style::journal_stat_box);

        let pf_str = if self.stats.profit_factor.is_infinite() {
            "∞".to_string()
        } else {
            format!("{:.2}", self.stats.profit_factor)
        };
        let card_pf = container(
            column![
                text("PROFIT FACTOR")
                    .size(10)
                    .color(iced::Color::from_rgb8(156, 163, 175)),
                text(pf_str).size(20).font(iced::Font {
                    weight: iced::font::Weight::Bold,
                    ..Default::default()
                }),
                text(format!("Closed: {} trades", self.stats.closed_trades))
                    .size(10)
                    .color(iced::Color::from_rgb8(140, 140, 140)),
            ]
            .spacing(4)
            .align_x(Alignment::Start),
        )
        .width(Length::FillPortion(1))
        .padding(12)
        .style(style::journal_stat_box);

        let card_trades = container(
            column![
                text("TOTAL TRADES")
                    .size(10)
                    .color(iced::Color::from_rgb8(156, 163, 175)),
                text(format!("{}", self.stats.total_trades))
                    .size(20)
                    .font(iced::Font {
                        weight: iced::font::Weight::Bold,
                        ..Default::default()
                    }),
                text(format!(
                    "Open: {} | Closed: {}",
                    self.stats.open_trades, self.stats.closed_trades
                ))
                .size(10)
                .color(iced::Color::from_rgb8(140, 140, 140)),
            ]
            .spacing(4)
            .align_x(Alignment::Start),
        )
        .width(Length::FillPortion(1))
        .padding(12)
        .style(style::journal_stat_box);

        let card_fees = container(
            column![
                text("FEES PAID")
                    .size(10)
                    .color(iced::Color::from_rgb8(156, 163, 175)),
                text(format!("${:.2}", self.stats.total_fees))
                    .size(20)
                    .font(iced::Font {
                        weight: iced::font::Weight::Bold,
                        ..Default::default()
                    }),
                text(format!(
                    "Avg Fee: ${:.2}",
                    if self.stats.total_trades > 0 {
                        self.stats.total_fees / self.stats.total_trades as f64
                    } else {
                        0.0
                    }
                ))
                .size(10)
                .color(iced::Color::from_rgb8(140, 140, 140)),
            ]
            .spacing(4)
            .align_x(Alignment::Start),
        )
        .width(Length::FillPortion(1))
        .padding(12)
        .style(style::journal_stat_box);

        let avg_win_loss = format!("+${:.1} / -${:.1}", self.stats.avg_win, self.stats.avg_loss);
        let ratio = if self.stats.avg_loss > 0.0 {
            format!("Payoff: {:.2}x", self.stats.avg_win / self.stats.avg_loss)
        } else {
            "Payoff: N/A".to_string()
        };
        let card_payoff = container(
            column![
                text("AVG WIN / LOSS")
                    .size(10)
                    .color(iced::Color::from_rgb8(156, 163, 175)),
                text(avg_win_loss).size(20).font(iced::Font {
                    weight: iced::font::Weight::Bold,
                    ..Default::default()
                }),
                text(ratio)
                    .size(10)
                    .color(iced::Color::from_rgb8(140, 140, 140)),
            ]
            .spacing(4)
            .align_x(Alignment::Start),
        )
        .width(Length::FillPortion(1))
        .padding(12)
        .style(style::journal_stat_box);

        let rr_val = if self.stats.avg_realized_rr > 0.0 {
            format!("1:{:.2}", self.stats.avg_realized_rr)
        } else if self.stats.avg_planned_rr > 0.0 {
            format!("1:{:.2}", self.stats.avg_planned_rr)
        } else {
            "N/A".to_string()
        };
        let rr_sub = format!(
            "Plan: 1:{:.2} | Real: 1:{:.2}",
            self.stats.avg_planned_rr, self.stats.avg_realized_rr
        );
        let card_rr = container(
            column![
                text("AVG RISK / REWARD")
                    .size(10)
                    .color(iced::Color::from_rgb8(156, 163, 175)),
                text(rr_val).size(20).font(iced::Font {
                    weight: iced::font::Weight::Bold,
                    ..Default::default()
                }),
                text(rr_sub)
                    .size(10)
                    .color(iced::Color::from_rgb8(140, 140, 140)),
            ]
            .spacing(4)
            .align_x(Alignment::Start),
        )
        .width(Length::FillPortion(1))
        .padding(12)
        .style(style::journal_stat_box);

        row![
            card_pnl,
            card_winrate,
            card_pf,
            card_rr,
            card_trades,
            card_fees,
            card_payoff
        ]
        .spacing(10)
        .width(Length::Fill)
        .into()
    }

    fn compute_exchange_breakdown(&self) -> Vec<(String, usize, f64, f64)> {
        let mut map: std::collections::BTreeMap<String, (usize, usize, f64)> =
            std::collections::BTreeMap::new();
        for entry in &self.entries {
            let item = map.entry(entry.exchange.clone()).or_insert((0, 0, 0.0));
            item.0 += 1;
            if let Some(pnl) = entry.pnl {
                item.2 += pnl;
                if pnl > 0.0001 {
                    item.1 += 1;
                }
            }
        }
        map.into_iter()
            .map(|(name, (total, wins, pnl))| {
                let wr = if total > 0 {
                    (wins as f64 / total as f64) * 100.0
                } else {
                    0.0
                };
                (name, total, wr, pnl)
            })
            .collect()
    }

    fn compute_tag_breakdown(&self) -> Vec<(String, usize, f64, f64)> {
        let mut map: std::collections::BTreeMap<String, (usize, usize, f64)> =
            std::collections::BTreeMap::new();
        for entry in &self.entries {
            let tag = entry
                .setup_tag
                .clone()
                .unwrap_or_else(|| "Untagged".to_string());
            let item = map.entry(tag).or_insert((0, 0, 0.0));
            item.0 += 1;
            if let Some(pnl) = entry.pnl {
                item.2 += pnl;
                if pnl > 0.0001 {
                    item.1 += 1;
                }
            }
        }
        map.into_iter()
            .map(|(name, (total, wins, pnl))| {
                let wr = if total > 0 {
                    (wins as f64 / total as f64) * 100.0
                } else {
                    0.0
                };
                (name, total, wr, pnl)
            })
            .collect()
    }

    fn view_dashboard_analytics(&self) -> Element<'_, Message> {
        let exchange_data = self.compute_exchange_breakdown();
        let tag_data = self.compute_tag_breakdown();

        let mut exchange_col = column![
            text("EXCHANGE PERFORMANCE").size(11).font(iced::Font {
                weight: iced::font::Weight::Bold,
                ..Default::default()
            }),
            row![
                text("Exchange")
                    .size(10)
                    .width(120)
                    .color(iced::Color::from_rgb8(150, 150, 150)),
                text("Trades")
                    .size(10)
                    .width(60)
                    .color(iced::Color::from_rgb8(150, 150, 150)),
                text("Win Rate")
                    .size(10)
                    .width(80)
                    .color(iced::Color::from_rgb8(150, 150, 150)),
                text("Net P&L")
                    .size(10)
                    .width(Length::Fill)
                    .color(iced::Color::from_rgb8(150, 150, 150)),
            ]
            .spacing(8)
        ]
        .spacing(6);

        if exchange_data.is_empty() {
            exchange_col = exchange_col.push(
                text("No trades recorded yet")
                    .size(11)
                    .color(iced::Color::from_rgb8(120, 120, 120)),
            );
        } else {
            for (ex, total, wr, pnl) in exchange_data {
                let sign = if pnl > 0.0 { "+" } else { "" };
                let pnl_str = format!("{}${:.2}", sign, pnl);
                let row_view = row![
                    text(ex).size(11).width(120),
                    text(format!("{}", total)).size(11).width(60),
                    text(format!("{:.1}%", wr)).size(11).width(80),
                    text(pnl_str)
                        .size(11)
                        .width(Length::Fill)
                        .style(move |theme: &Theme| style::pnl_text(theme, pnl)),
                ]
                .spacing(8)
                .align_y(Alignment::Center);
                exchange_col = exchange_col.push(row_view);
            }
        }

        let card_exchanges = container(exchange_col)
            .width(Length::FillPortion(1))
            .padding(12)
            .style(style::journal_stat_box);

        let mut tag_col = column![
            text("STRATEGY / TAG PERFORMANCE")
                .size(11)
                .font(iced::Font {
                    weight: iced::font::Weight::Bold,
                    ..Default::default()
                }),
            row![
                text("Strategy / Setup")
                    .size(10)
                    .width(140)
                    .color(iced::Color::from_rgb8(150, 150, 150)),
                text("Trades")
                    .size(10)
                    .width(60)
                    .color(iced::Color::from_rgb8(150, 150, 150)),
                text("Win Rate")
                    .size(10)
                    .width(80)
                    .color(iced::Color::from_rgb8(150, 150, 150)),
                text("Net P&L")
                    .size(10)
                    .width(Length::Fill)
                    .color(iced::Color::from_rgb8(150, 150, 150)),
            ]
            .spacing(8)
        ]
        .spacing(6);

        if tag_data.is_empty() {
            tag_col = tag_col.push(
                text("No trades recorded yet")
                    .size(11)
                    .color(iced::Color::from_rgb8(120, 120, 120)),
            );
        } else {
            for (tag, total, wr, pnl) in tag_data {
                let sign = if pnl > 0.0 { "+" } else { "" };
                let pnl_str = format!("{}${:.2}", sign, pnl);
                let row_view = row![
                    text(tag).size(11).width(140),
                    text(format!("{}", total)).size(11).width(60),
                    text(format!("{:.1}%", wr)).size(11).width(80),
                    text(pnl_str)
                        .size(11)
                        .width(Length::Fill)
                        .style(move |theme: &Theme| style::pnl_text(theme, pnl)),
                ]
                .spacing(8)
                .align_y(Alignment::Center);
                tag_col = tag_col.push(row_view);
            }
        }

        let card_tags = container(tag_col)
            .width(Length::FillPortion(1))
            .padding(12)
            .style(style::journal_stat_box);

        row![card_exchanges, card_tags]
            .spacing(10)
            .width(Length::Fill)
            .into()
    }

    fn view_dashboard_add_form(&self) -> Element<'_, Message> {
        let is_long = self.input_side == TradeSide::Long;

        let side_selector = row![
            button(text("LONG").size(11).align_x(Alignment::Center))
                .width(100)
                .padding([4.0, 8.0])
                .on_press(Message::InputSide(TradeSide::Long))
                .style(move |theme, status| {
                    if is_long {
                        style::button::confirm(theme, status, true)
                    } else {
                        style::button::bordered_toggle(theme, status, false)
                    }
                }),
            button(text("SHORT").size(11).align_x(Alignment::Center))
                .width(100)
                .padding([4.0, 8.0])
                .on_press(Message::InputSide(TradeSide::Short))
                .style(move |theme, status| {
                    if !is_long {
                        style::button::cancel(theme, status, true)
                    } else {
                        style::button::bordered_toggle(theme, status, false)
                    }
                }),
        ]
        .spacing(6);

        let ticker_input = text_input("Ticker (e.g. BTCUSDT)", &self.input_ticker)
            .on_input(Message::InputTicker)
            .on_submit(Message::SubmitTrade)
            .padding([5.0, 8.0])
            .size(12);

        let exchange_input = text_input("Exchange (e.g. Binance)", &self.input_exchange)
            .on_input(Message::InputExchange)
            .on_submit(Message::SubmitTrade)
            .padding([5.0, 8.0])
            .size(12);

        let entry_input = text_input("Entry Price", &self.input_entry_price)
            .on_input(Message::InputEntryPrice)
            .on_submit(Message::SubmitTrade)
            .padding([5.0, 8.0])
            .size(12);

        let stop_input = text_input("Stop Loss (SL)", &self.input_stop_price)
            .on_input(Message::InputStopPrice)
            .on_submit(Message::SubmitTrade)
            .padding([5.0, 8.0])
            .size(12);

        let target_input = text_input("Take Profit (TP)", &self.input_target_price)
            .on_input(Message::InputTargetPrice)
            .on_submit(Message::SubmitTrade)
            .padding([5.0, 8.0])
            .size(12);

        let exit_input = text_input("Exit Price (optional)", &self.input_exit_price)
            .on_input(Message::InputExitPrice)
            .on_submit(Message::SubmitTrade)
            .padding([5.0, 8.0])
            .size(12);

        let size_input = text_input("Size / Qty", &self.input_size)
            .id("journal_size_input")
            .on_input(Message::InputSize)
            .on_submit(Message::SubmitTrade)
            .padding([5.0, 8.0])
            .size(12);

        let fee_input = text_input("Fee ($)", &self.input_fee)
            .on_input(Message::InputFee)
            .on_submit(Message::SubmitTrade)
            .padding([5.0, 8.0])
            .size(12);

        let tag_input = text_input("Strategy Tag (e.g. Breakout, Footprint)", &self.input_tag)
            .on_input(Message::InputTag)
            .on_submit(Message::SubmitTrade)
            .padding([5.0, 8.0])
            .size(12);

        let notes_input = text_input("Trade Notes & Observations...", &self.input_notes)
            .on_input(Message::InputNotes)
            .on_submit(Message::SubmitTrade)
            .padding([5.0, 8.0])
            .size(12);

        let planned_rr_indicator: Element<'_, Message> = if let Some(rr) = self.form_planned_rr() {
            container(
                text(format!("Planned R:R: 1:{:.2}", rr))
                    .size(12)
                    .color(iced::Color::from_rgb8(34, 197, 94))
                    .font(iced::Font {
                        weight: iced::font::Weight::Bold,
                        ..Default::default()
                    }),
            )
            .padding([2.0, 8.0])
            .style(style::journal_stat_box)
            .into()
        } else {
            space::horizontal().into()
        };

        let mut image_section = column![].spacing(6);
        let paste_btn = button(
            row![
                icon_text(Icon::Journal, 12),
                text("Paste Screenshot (Ctrl+V)").size(11),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([5.0, 12.0])
        .on_press(Message::PasteScreenshot)
        .style(|theme, status| style::button::bordered_toggle(theme, status, false));

        let file_btn = button(
            row![
                icon_text(Icon::Folder, 12),
                text("Choose Local File...").size(11),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([5.0, 12.0])
        .on_press(Message::PickImageFile)
        .style(|theme, status| style::button::bordered_toggle(theme, status, false));

        let mut media_row = row![paste_btn, file_btn]
            .spacing(8)
            .align_y(Alignment::Center);

        if !self.input_images.is_empty() {
            for (idx, img_name) in self.input_images.iter().enumerate() {
                let thumb_path = data::journal_thumb_path(img_name);
                let full_path = data::journal_image_path(img_name);
                let display_path = if thumb_path.exists() {
                    thumb_path
                } else {
                    full_path
                };

                let thumb_img =
                    iced::widget::image(iced::widget::image::Handle::from_path(display_path))
                        .content_fit(iced::ContentFit::Cover)
                        .width(70)
                        .height(44);

                let view_btn = button(thumb_img)
                    .padding(0)
                    .on_press(Message::ViewImage(ActiveImageViewer {
                        entry_id: None,
                        image_name: img_name.clone(),
                        ticker: self.input_ticker.clone(),
                        title: format!(
                            "Preview: {}",
                            if self.input_ticker.is_empty() {
                                "New Trade"
                            } else {
                                &self.input_ticker
                            }
                        ),
                        details: "Draft Screenshot".to_string(),
                    }))
                    .style(|theme, status| style::button::transparent(theme, status, false));

                let remove_btn = button(icon_text(Icon::Close, 10).align_x(Alignment::Center))
                    .padding([2.0, 5.0])
                    .on_press(Message::RemoveFormImage(idx))
                    .style(|theme, status| style::button::cancel(theme, status, false));

                let thumb_card = container(
                    row![view_btn, remove_btn]
                        .spacing(3)
                        .align_y(Alignment::Start),
                )
                .padding(2)
                .style(style::journal_stat_box);

                media_row = media_row.push(thumb_card);
            }
        }
        image_section = image_section.push(media_row);

        let buttons = row![
            button(text("Save Trade").size(12).align_x(Alignment::Center))
                .padding([6.0, 16.0])
                .on_press(Message::SubmitTrade)
                .style(|theme, status| style::button::confirm(theme, status, true)),
            button(text("Cancel").size(12).align_x(Alignment::Center))
                .padding([6.0, 16.0])
                .on_press(Message::CancelForm)
                .style(|theme, status| style::button::bordered_toggle(theme, status, false)),
        ]
        .spacing(8);

        let form_content = column![
            row![
                text("NEW TRADE ENTRY").size(13).font(iced::Font {
                    weight: iced::font::Weight::Bold,
                    ..Default::default()
                }),
                space::horizontal(),
                planned_rr_indicator,
                side_selector,
            ]
            .align_y(Alignment::Center),
            row![
                column![text("Ticker").size(11), ticker_input]
                    .spacing(4)
                    .width(Length::FillPortion(1)),
                column![text("Exchange").size(11), exchange_input]
                    .spacing(4)
                    .width(Length::FillPortion(1)),
                column![text("Entry Price").size(11), entry_input]
                    .spacing(4)
                    .width(Length::FillPortion(1)),
                column![text("Stop Loss").size(11), stop_input]
                    .spacing(4)
                    .width(Length::FillPortion(1)),
                column![text("Take Profit").size(11), target_input]
                    .spacing(4)
                    .width(Length::FillPortion(1)),
                column![text("Exit Price").size(11), exit_input]
                    .spacing(4)
                    .width(Length::FillPortion(1)),
                column![text("Size / Qty").size(11), size_input]
                    .spacing(4)
                    .width(Length::FillPortion(1)),
                column![text("Fee ($)").size(11), fee_input]
                    .spacing(4)
                    .width(Length::FillPortion(1)),
            ]
            .spacing(10),
            row![
                column![text("Strategy Tag").size(11), tag_input]
                    .spacing(4)
                    .width(Length::FillPortion(1)),
                column![text("Notes").size(11), notes_input]
                    .spacing(4)
                    .width(Length::FillPortion(2)),
            ]
            .spacing(10),
            image_section,
            buttons,
        ]
        .spacing(10);

        container(form_content)
            .width(Length::Fill)
            .padding(14)
            .style(|theme: &Theme| style::journal_card(theme, None))
            .into()
    }

    fn view_dashboard_table(&self) -> Element<'_, Message> {
        let header = row![
            text("STATUS")
                .size(10)
                .width(65)
                .color(iced::Color::from_rgb8(150, 150, 150)),
            text("SIDE")
                .size(10)
                .width(55)
                .color(iced::Color::from_rgb8(150, 150, 150)),
            text("TICKER")
                .size(10)
                .width(85)
                .color(iced::Color::from_rgb8(150, 150, 150)),
            text("EXCHANGE")
                .size(10)
                .width(80)
                .color(iced::Color::from_rgb8(150, 150, 150)),
            text("ENTRY")
                .size(10)
                .width(80)
                .color(iced::Color::from_rgb8(150, 150, 150)),
            text("SL")
                .size(10)
                .width(75)
                .color(iced::Color::from_rgb8(150, 150, 150)),
            text("TP")
                .size(10)
                .width(75)
                .color(iced::Color::from_rgb8(150, 150, 150)),
            text("EXIT")
                .size(10)
                .width(80)
                .color(iced::Color::from_rgb8(150, 150, 150)),
            text("R:R")
                .size(10)
                .width(70)
                .color(iced::Color::from_rgb8(150, 150, 150)),
            text("SIZE")
                .size(10)
                .width(75)
                .color(iced::Color::from_rgb8(150, 150, 150)),
            text("FEE")
                .size(10)
                .width(60)
                .color(iced::Color::from_rgb8(150, 150, 150)),
            text("NET PNL")
                .size(10)
                .width(90)
                .color(iced::Color::from_rgb8(150, 150, 150)),
            text("PNL %")
                .size(10)
                .width(75)
                .color(iced::Color::from_rgb8(150, 150, 150)),
            text("STRATEGY")
                .size(10)
                .width(100)
                .color(iced::Color::from_rgb8(150, 150, 150)),
            text("DATE OPENED")
                .size(10)
                .width(125)
                .color(iced::Color::from_rgb8(150, 150, 150)),
            text("CHART")
                .size(10)
                .width(70)
                .color(iced::Color::from_rgb8(150, 150, 150)),
            text("NOTES")
                .size(10)
                .width(Length::Fill)
                .color(iced::Color::from_rgb8(150, 150, 150)),
            text("ACTIONS")
                .size(10)
                .width(120)
                .align_x(Alignment::End)
                .color(iced::Color::from_rgb8(150, 150, 150)),
        ]
        .spacing(8)
        .padding([8.0, 12.0]);

        let header_container = container(header)
            .width(Length::Fill)
            .style(style::journal_stat_box);

        let filtered_entries: Vec<&JournalEntry> = self
            .entries
            .iter()
            .filter(|e| match self.filter_status {
                Some(status) => e.status == status,
                None => true,
            })
            .collect();

        let mut rows_col = column![].spacing(4);

        if filtered_entries.is_empty() {
            rows_col = rows_col.push(
                container(
                    text("No trades match the current filter")
                        .size(12)
                        .color(iced::Color::from_rgb8(140, 140, 140)),
                )
                .width(Length::Fill)
                .padding(20)
                .align_x(Alignment::Center),
            );
        } else {
            for entry in filtered_entries {
                rows_col = rows_col.push(self.view_dashboard_table_row(entry));
            }
        }

        column![header_container, rows_col].spacing(6).into()
    }

    fn view_dashboard_table_row<'a>(&'a self, entry: &'a JournalEntry) -> Element<'a, Message> {
        let is_long = entry.side == TradeSide::Long;
        let is_profit = entry.pnl.map(|p| p > 0.0);

        let status_badge = match entry.status {
            TradeStatus::Open => container(
                text("OPEN")
                    .size(9)
                    .color(iced::Color::from_rgb8(234, 179, 8)),
            )
            .padding([2.0, 6.0])
            .style(style::journal_stat_box),
            TradeStatus::Closed => container(
                text("CLOSED")
                    .size(9)
                    .color(iced::Color::from_rgb8(156, 163, 175)),
            )
            .padding([2.0, 6.0])
            .style(style::journal_stat_box),
            TradeStatus::Cancelled => container(
                text("CANCEL")
                    .size(9)
                    .color(iced::Color::from_rgb8(156, 163, 175)),
            )
            .padding([2.0, 6.0])
            .style(style::journal_stat_box),
        };

        let side_badge = container(text(entry.side.to_string()).size(9).font(iced::Font {
            weight: iced::font::Weight::Bold,
            ..Default::default()
        }))
        .padding([2.0, 6.0])
        .style(move |theme: &Theme| style::journal_badge(theme, is_long));

        let ticker_btn = button(text(&entry.ticker).size(11).font(iced::Font {
            weight: iced::font::Weight::Bold,
            ..Default::default()
        }))
        .padding(0)
        .on_press(Message::SelectTicker(entry.ticker.clone()))
        .style(|theme, status| style::button::transparent(theme, status, false));

        let exit_str = match entry.exit_price {
            Some(p) => format!("{:.2}", p),
            None => "-".to_string(),
        };

        let (pnl_elem, pct_elem): (Element<'_, Message>, Element<'_, Message>) = match entry.pnl {
            Some(pnl) => {
                let pct = entry.pnl_percent.unwrap_or(0.0);
                let sign = if pnl > 0.0 { "+" } else { "" };
                let pnl_str = format!("{}${:.2}", sign, pnl);
                let pct_str = format!("{}{:.2}%", sign, pct);
                (
                    text(pnl_str)
                        .size(11)
                        .font(iced::Font {
                            weight: iced::font::Weight::Bold,
                            ..Default::default()
                        })
                        .style(move |theme: &Theme| style::pnl_text(theme, pnl))
                        .into(),
                    text(pct_str)
                        .size(11)
                        .style(move |theme: &Theme| style::pnl_text(theme, pnl))
                        .into(),
                )
            }
            None => (text("-").size(11).into(), text("-").size(11).into()),
        };

        let strategy_elem: Element<'_, Message> = if let Some(tag) = &entry.setup_tag {
            container(text(tag).size(9))
                .padding([1.0, 4.0])
                .style(style::journal_stat_box)
                .into()
        } else {
            text("-")
                .size(11)
                .color(iced::Color::from_rgb8(120, 120, 120))
                .into()
        };

        let date_str = if let Some(dt) =
            chrono::DateTime::from_timestamp_millis(entry.timestamp_open as i64)
        {
            dt.format("%Y-%m-%d %H:%M").to_string()
        } else {
            "-".to_string()
        };

        let chart_elem: Element<'_, Message> = if let Some(first_img) = entry.images.first() {
            let thumb_path = data::journal_thumb_path(first_img);
            let full_path = data::journal_image_path(first_img);
            let display_path = if thumb_path.exists() {
                thumb_path
            } else {
                full_path
            };

            let thumb_img =
                iced::widget::image(iced::widget::image::Handle::from_path(display_path))
                    .content_fit(iced::ContentFit::Cover)
                    .width(60)
                    .height(34);

            let pnl_desc = match entry.pnl {
                Some(p) => format!("PnL: ${:.2}", p),
                None => "Active position".to_string(),
            };

            button(thumb_img)
                .padding(0)
                .on_press(Message::ViewImage(ActiveImageViewer {
                    entry_id: Some(entry.id),
                    image_name: first_img.clone(),
                    ticker: entry.ticker.clone(),
                    title: format!("{} ({})", entry.ticker, entry.side),
                    details: format!(
                        "{} | Entry: {:.2} | {}",
                        entry.exchange, entry.entry_price, pnl_desc
                    ),
                }))
                .style(|theme, status| style::button::bordered_toggle(theme, status, false))
                .into()
        } else {
            button(
                row![icon_text(Icon::Journal, 10), text("+").size(10)]
                    .spacing(2)
                    .align_y(Alignment::Center),
            )
            .padding([2.0, 6.0])
            .on_press(Message::AttachImageToTrade(entry.id))
            .style(|theme, status| style::button::transparent(theme, status, false))
            .into()
        };

        let delete_btn = button(icon_text(Icon::TrashBin, 11).align_x(Alignment::Center))
            .padding([2.0, 6.0])
            .on_press(Message::DeleteTrade(entry.id))
            .style(|theme, status| style::button::transparent(theme, status, false));

        let paste_btn = button(icon_text(Icon::Journal, 11).align_x(Alignment::Center))
            .padding([2.0, 6.0])
            .on_press(Message::PasteScreenshotToTrade(entry.id))
            .style(|theme, status| style::button::transparent(theme, status, false));

        let actions_elem = if entry.status == TradeStatus::Open {
            row![
                button(text("Close").size(10).align_x(Alignment::Center))
                    .padding([2.0, 6.0])
                    .on_press(Message::OpenClosePrompt(entry.id))
                    .style(|theme, status| style::button::modifier(theme, status, false)),
                paste_btn,
                delete_btn,
            ]
            .spacing(4)
            .align_y(Alignment::Center)
        } else {
            row![paste_btn, delete_btn]
                .spacing(4)
                .align_y(Alignment::Center)
        };

        let sl_str = match entry.stop_price {
            Some(p) => format!("{:.2}", p),
            None => "-".to_string(),
        };
        let tp_str = match entry.target_price {
            Some(p) => format!("{:.2}", p),
            None => "-".to_string(),
        };
        let (rr_str, rr_color) = if let Some(r) = entry.realized_rr() {
            let col = if r > 0.0 {
                iced::Color::from_rgb8(34, 197, 94)
            } else if r < 0.0 {
                iced::Color::from_rgb8(239, 68, 68)
            } else {
                iced::Color::from_rgb8(156, 163, 175)
            };
            (format!("{:+.2}R", r), col)
        } else if let Some(rr) = entry.planned_rr() {
            (
                format!("1:{:.2}", rr),
                iced::Color::from_rgb8(156, 163, 175),
            )
        } else {
            ("-".to_string(), iced::Color::from_rgb8(120, 120, 120))
        };

        let row_content = row![
            container(status_badge).width(65),
            container(side_badge).width(55),
            container(ticker_btn).width(85),
            container(text(&entry.exchange).size(11)).width(80),
            container(text(format!("{:.2}", entry.entry_price)).size(11)).width(80),
            container(
                text(sl_str)
                    .size(11)
                    .color(iced::Color::from_rgb8(239, 68, 68))
            )
            .width(75),
            container(
                text(tp_str)
                    .size(11)
                    .color(iced::Color::from_rgb8(34, 197, 94))
            )
            .width(75),
            container(text(exit_str).size(11)).width(80),
            container(text(rr_str).size(11).color(rr_color)).width(70),
            container(text(format!("{:.4}", entry.size)).size(11)).width(75),
            container(text(format!("${:.2}", entry.fee)).size(11)).width(60),
            container(pnl_elem).width(90),
            container(pct_elem).width(75),
            container(strategy_elem).width(100),
            container(
                text(date_str)
                    .size(11)
                    .color(iced::Color::from_rgb8(130, 130, 130))
            )
            .width(125),
            container(chart_elem).width(70),
            container(
                text(&entry.notes)
                    .size(11)
                    .color(iced::Color::from_rgb8(160, 160, 160))
            )
            .width(Length::Fill),
            container(actions_elem).width(120).align_x(Alignment::End),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .padding([6.0, 12.0]);

        container(row_content)
            .width(Length::Fill)
            .style(move |theme: &Theme| style::journal_card(theme, is_profit))
            .into()
    }
}

fn format_trade_price(p: f64) -> String {
    if p == 0.0 {
        return String::new();
    }
    let rounded = (p * 100_000_000.0).round() / 100_000_000.0;
    let s = format!("{:.8}", rounded);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use data::journal::{PositionAutofill, TradeSide};

    #[test]
    fn test_format_trade_price() {
        assert_eq!(format_trade_price(0.0), "");
        assert_eq!(format_trade_price(50000.0), "50000");
        assert_eq!(format_trade_price(50000.5), "50000.5");
        assert_eq!(format_trade_price(0.001234), "0.001234");
    }

    #[test]
    fn test_journal_autofill_trade_open_and_submit() {
        let mut journal = Journal::new();
        assert!(!journal.is_shown);
        assert!(!journal.show_add_form);

        let drawing_id = Uuid::new_v4();
        let autofill = PositionAutofill::with_outcome(
            "BTCUSDT".to_string(),
            "Binance".to_string(),
            TradeSide::Long,
            65000.0,
            64000.0,
            68000.0,
            1700000000000,
            None,
            None,
            false,
            Some(drawing_id),
        );

        journal.autofill_trade(autofill);

        assert!(journal.is_shown);
        assert!(journal.show_add_form);
        assert_eq!(journal.input_ticker, "BTCUSDT");
        assert_eq!(journal.input_exchange, "Binance");
        assert_eq!(journal.input_side, TradeSide::Long);
        assert_eq!(journal.input_entry_price, "65000");
        assert_eq!(journal.input_stop_price, "64000");
        assert_eq!(journal.input_target_price, "68000");
        assert_eq!(journal.input_exit_price, ""); // Open trade -> exit price is blank
        assert_eq!(journal.input_size, "1"); // Defaults to "1"
        assert_eq!(journal.input_drawing_id, Some(drawing_id));
        assert_eq!(journal.form_planned_rr(), Some(3.0));

        // Submit the trade
        let _ = journal.update(Message::SubmitTrade);

        assert_eq!(journal.error_message, None);
        assert!(!journal.show_add_form);
        assert_eq!(journal.last_used_size, Some(1.0));
        assert_eq!(journal.input_drawing_id, None);

        let created = &journal.entries[0];
        assert_eq!(created.ticker, "BTCUSDT");
        assert_eq!(created.status, TradeStatus::Open);
        assert_eq!(created.exit_price, None);
        assert_eq!(created.stop_price, Some(64000.0));
        assert_eq!(created.target_price, Some(68000.0));
        assert_eq!(created.drawing_id, Some(drawing_id));
        assert_eq!(created.planned_rr(), Some(3.0));
        assert_eq!(created.realized_rr(), None);
    }

    #[test]
    fn test_journal_autofill_trade_closed() {
        let mut journal = Journal::new();
        journal.last_used_size = Some(2.5);

        let drawing_id = Uuid::new_v4();
        let autofill = PositionAutofill::with_outcome(
            "ETHUSDT".to_string(),
            "Binance".to_string(),
            TradeSide::Short,
            3000.0,
            3100.0,
            2700.0,
            1700000000000,
            Some(1700010000000),
            Some(2700.0),
            true,
            Some(drawing_id),
        );

        journal.autofill_trade(autofill);

        assert_eq!(journal.input_exit_price, "2700");
        assert_eq!(journal.input_stop_price, "3100");
        assert_eq!(journal.input_target_price, "2700");
        assert_eq!(journal.input_size, "2.5"); // uses last_used_size
        assert_eq!(journal.form_planned_rr(), Some(3.0));

        let _ = journal.update(Message::SubmitTrade);

        let created = &journal.entries[0];
        assert_eq!(created.status, TradeStatus::Closed);
        assert_eq!(created.exit_price, Some(2700.0));
        assert_eq!(created.stop_price, Some(3100.0));
        assert_eq!(created.target_price, Some(2700.0));
        assert_eq!(created.planned_rr(), Some(3.0));
        assert_eq!(created.realized_rr(), Some(3.0));
    }

    #[test]
    fn test_journal_import_modal_state_and_exchange_selection() {
        let mut journal = Journal::new();
        assert!(!journal.show_import_modal);

        let _ = journal.update(Message::ToggleImportModal);
        assert!(journal.show_import_modal);

        let _ = journal.update(Message::SelectImportExchange(
            ImportExchangeKind::BybitLinear,
        ));
        assert_eq!(journal.import_exchange, ImportExchangeKind::BybitLinear);

        let _ = journal.update(Message::InputImportKeyOrAddress("test_api_key".to_string()));
        assert_eq!(journal.import_key_or_address, "test_api_key");

        let _ = journal.update(Message::InputImportApiSecret("test_secret".to_string()));
        assert_eq!(journal.import_api_secret, "test_secret");

        let _ = journal.update(Message::CloseImportModal);
        assert!(!journal.show_import_modal);
    }

    #[test]
    fn test_journal_import_finished_merges_and_recomputes_stats() {
        let mut journal = Journal::new();
        journal.entries.clear();

        let imported_trades = vec![
            ImportedTrade {
                exchange: "Binance Linear".to_string(),
                ticker: "BTCUSDT".to_string(),
                side: exchange::ImportTradeSide::Long,
                entry_price: 50000.0,
                exit_price: 55000.0,
                size: 1.0,
                fee: 10.0,
                pnl: 4990.0,
                pnl_percent: 10.0,
                timestamp_open: 1000,
                timestamp_close: 2000,
                notes: "Import test".to_string(),
            },
            ImportedTrade {
                exchange: "Binance Linear".to_string(),
                ticker: "ETHUSDT".to_string(),
                side: exchange::ImportTradeSide::Short,
                entry_price: 3000.0,
                exit_price: 3100.0,
                size: 2.0,
                fee: 5.0,
                pnl: -205.0,
                pnl_percent: -3.33,
                timestamp_open: 1500,
                timestamp_close: 2500,
                notes: "Import test".to_string(),
            },
        ];

        let _ = journal.update(Message::ImportFinished(Ok(imported_trades.clone())));

        assert_eq!(journal.entries.len(), 2);
        assert_eq!(journal.stats.total_trades, 2);
        assert_eq!(journal.stats.closed_trades, 2);
        assert_eq!(journal.stats.winning_trades, 1);
        assert_eq!(journal.stats.losing_trades, 1);
        assert!((journal.stats.net_pnl - (4990.0 - 205.0)).abs() < 1e-4);
        assert!(journal.import_status_message.is_some());

        // Re-importing identical trades should result in 0 new trades added (deduplicated)
        let _ = journal.update(Message::ImportFinished(Ok(imported_trades)));
        assert_eq!(journal.entries.len(), 2);
    }
}

mod heatmap;
mod indicators;
mod kline;
mod ladder;
#[path = "studies.rs"]
pub mod study;
mod tas;

pub use heatmap::heatmap_cfg_view;
pub use kline::kline_cfg_view;
pub use ladder::ladder_cfg_view;
pub use tas::timesales_cfg_view;

use crate::chart::comparison::ComparisonChart;
use crate::screen::dashboard::pane::{Event, Message};
use crate::{
    style::{self, Icon, icon_text},
    tooltip,
    widget::scrollable_content,
};
use data::layout::pane::VisualConfig;
use iced::widget::{rule, space};
use iced::{
    Alignment, Element, Length,
    widget::{
        button, column, container, pane_grid, row, text, tooltip::Position as TooltipPosition,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsCategory {
    #[default]
    General,
    Aggregation,
    Studies,
    Indicators,
    Drawings,
    Colors,
}

impl SettingsCategory {
    pub fn title(&self) -> &'static str {
        match self {
            SettingsCategory::General => "General",
            SettingsCategory::Aggregation => "Aggregation",
            SettingsCategory::Studies => "Studies & Panels",
            SettingsCategory::Indicators => "Indicators",
            SettingsCategory::Drawings => "Drawings & Alerts",
            SettingsCategory::Colors => "Colors & Styling",
        }
    }

    pub fn icon(&self) -> Icon {
        match self {
            SettingsCategory::General => Icon::Cog,
            SettingsCategory::Aggregation => Icon::Clone,
            SettingsCategory::Studies => Icon::Layout,
            SettingsCategory::Indicators => Icon::ChartOutline,
            SettingsCategory::Drawings => Icon::Edit,
            SettingsCategory::Colors => Icon::StarFilled,
        }
    }
}

pub fn settings_modal_layout<'a>(
    pane: pane_grid::Pane,
    categories: &'a [SettingsCategory],
    selected_category: SettingsCategory,
    category_content: Element<'a, Message>,
    sync_all: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    let active_category = if categories.contains(&selected_category) {
        selected_category
    } else {
        categories
            .first()
            .copied()
            .unwrap_or(SettingsCategory::General)
    };

    // Left Sidebar: Category navigation
    let mut sidebar_col = column![
        text("Settings").size(14),
        rule::horizontal(1.0).style(style::split_ruler),
    ]
    .spacing(8);

    let mut cat_buttons = column![].spacing(3);
    for &cat in categories {
        let is_selected = cat == active_category;

        let btn_label = row![icon_text(cat.icon(), 13), text(cat.title()).size(12),]
            .spacing(8)
            .align_y(Alignment::Center);

        let btn = button(btn_label)
            .width(Length::Fill)
            .padding([6, 8])
            .on_press(Message::PaneEvent(pane, Event::SelectSettingsCategory(cat)))
            .style(move |theme, status| {
                let palette = theme.extended_palette();
                iced::widget::button::Style {
                    text_color: if is_selected {
                        palette.primary.base.color
                    } else {
                        palette.background.base.text
                    },
                    border: iced::Border {
                        radius: 4.0.into(),
                        width: if is_selected { 1.0 } else { 0.0 },
                        color: if is_selected {
                            palette.primary.strong.color
                        } else {
                            iced::Color::TRANSPARENT
                        },
                    },
                    background: match status {
                        iced::widget::button::Status::Active => {
                            if is_selected {
                                Some(palette.background.weak.color.into())
                            } else {
                                None
                            }
                        }
                        iced::widget::button::Status::Hovered => {
                            Some(palette.background.weak.color.into())
                        }
                        iced::widget::button::Status::Pressed => {
                            Some(palette.background.strong.color.into())
                        }
                        iced::widget::button::Status::Disabled => None,
                    },
                    ..Default::default()
                }
            });

        cat_buttons = cat_buttons.push(btn);
    }

    sidebar_col = sidebar_col.push(cat_buttons);

    let sidebar = container(sidebar_col)
        .width(Length::Fixed(150.0))
        .padding(iced::padding::right(10));

    // Right Content Area
    let right_header = row![text(active_category.title()).size(14),].align_y(Alignment::Center);

    let mut right_col = column![
        right_header,
        rule::horizontal(1.0).style(style::split_ruler),
        container(scrollable_content(category_content))
            .width(Length::Fill)
            .height(Length::Fill),
    ]
    .spacing(8)
    .width(Length::Fill)
    .height(Length::Fill);

    if let Some(sync_btn) = sync_all {
        right_col = right_col.push(rule::horizontal(1.0).style(style::split_ruler));
        right_col = right_col.push(row![space::horizontal(), sync_btn]);
    }

    let right_area = container(right_col)
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(iced::padding::left(10));

    let layout_row = row![
        sidebar,
        rule::vertical(1.0).style(style::split_ruler),
        right_area,
    ]
    .height(Length::Fill)
    .spacing(0);

    container(layout_row)
        .width(Length::Fixed(560.0))
        .height(Length::Fixed(440.0))
        .padding(14)
        .style(style::chart_modal)
        .into()
}

pub(super) fn cfg_view_container<'a, T>(max_width: u32, content: T) -> Element<'a, Message>
where
    T: Into<Element<'a, Message>>,
{
    container(scrollable_content(content))
        .width(Length::Shrink)
        .padding(28)
        .max_width(max_width)
        .style(style::chart_modal)
        .into()
}

pub fn comparison_cfg_view<'a>(
    pane: pane_grid::Pane,
    chart: &'a ComparisonChart,
) -> Element<'a, Message> {
    let series = &chart.series;
    let series_editor = &chart.series_editor;

    let content = column![series_editor.view(series).map(move |msg| {
        Message::PaneEvent(
            pane,
            Event::ComparisonChartInteraction(crate::chart::comparison::Message::Editor(msg)),
        )
    })];

    cfg_view_container(320, content)
}

pub(super) fn sync_all_button<'a>(
    pane: pane_grid::Pane,
    config: VisualConfig,
) -> Element<'a, Message> {
    tooltip(
        button("Sync all").on_press(Message::VisualConfigChanged(pane, config, true)),
        Some("Apply configuration to similar panes"),
        TooltipPosition::Top,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_settings_categories_metadata() {
        let cats = [
            SettingsCategory::General,
            SettingsCategory::Aggregation,
            SettingsCategory::Studies,
            SettingsCategory::Indicators,
            SettingsCategory::Drawings,
            SettingsCategory::Colors,
        ];

        for cat in cats {
            assert!(!cat.title().is_empty());
        }
        assert_eq!(SettingsCategory::default(), SettingsCategory::General);
    }

    #[test]
    fn test_category_selection_fallback() {
        let allowed = [SettingsCategory::General, SettingsCategory::Indicators];
        let selected = SettingsCategory::Colors;
        let active = if allowed.contains(&selected) {
            selected
        } else {
            allowed
                .first()
                .copied()
                .unwrap_or(SettingsCategory::General)
        };
        assert_eq!(active, SettingsCategory::General);
    }

    #[test]
    fn test_candles_and_heatmap_categories() {
        const CANDLES_CATS: &[SettingsCategory] = &[
            SettingsCategory::General,
            SettingsCategory::Drawings,
            SettingsCategory::Indicators,
        ];
        assert_eq!(CANDLES_CATS.len(), 3);
        assert!(CANDLES_CATS.contains(&SettingsCategory::General));
        assert!(CANDLES_CATS.contains(&SettingsCategory::Drawings));
        assert!(CANDLES_CATS.contains(&SettingsCategory::Indicators));

        const HEATMAP_CATS: &[SettingsCategory] = &[
            SettingsCategory::General,
            SettingsCategory::Aggregation,
            SettingsCategory::Studies,
        ];
        assert_eq!(HEATMAP_CATS.len(), 3);
        assert!(HEATMAP_CATS.contains(&SettingsCategory::General));
        assert!(HEATMAP_CATS.contains(&SettingsCategory::Aggregation));
        assert!(HEATMAP_CATS.contains(&SettingsCategory::Studies));
    }
}

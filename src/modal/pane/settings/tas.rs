use super::{cfg_view_container, sync_all_button};
use crate::screen::dashboard::pane::{Event, Message};
use crate::screen::dashboard::panel::timeandsales;
use crate::widget::classic_slider_row;
use crate::{split_column, style, tooltip};
use data::layout::pane::VisualConfig;
use data::panel::timeandsales::{StackedBar, StackedBarRatio};
use iced::widget::{checkbox, space};
use iced::{
    Alignment, Element, Length,
    widget::{
        button, column, container, pane_grid, pick_list, radio, row, slider, text, text_input,
        tooltip::Position as TooltipPosition,
    },
};
use std::time::Duration;

pub fn timesales_cfg_view<'a>(
    cfg: timeandsales::Config,
    pane: pane_grid::Pane,
    trade_size_input: &'a str,
) -> Element<'a, Message> {
    let trade_size_column = {
        let input = text_input("0", trade_size_input)
            .on_input(move |s| Message::PaneEvent(pane, Event::TimeAndSalesTradeSizeInput(s)))
            .width(Length::Fixed(100.0));

        let trade_size_row = row![text("Trade").width(Length::Fill), text(">$"), input]
            .spacing(4)
            .align_y(Alignment::Center);

        column![text("Size filter").size(14), trade_size_row].spacing(8)
    };

    let retention_minutes = (cfg.trade_retention.as_secs_f32() / 60.0).max(1.0);
    let cfg_slider = cfg.clone();
    let retention_slider = {
        let slider_ui = slider(1.0..=60.0, retention_minutes, move |new_minutes| {
            let mins = new_minutes.round().max(1.0) as u64;
            Message::VisualConfigChanged(
                pane,
                VisualConfig::TimeAndSales(timeandsales::Config {
                    trade_retention: Duration::from_secs(mins * 60),
                    ..cfg_slider.clone()
                }),
                false,
            )
        })
        .step(1.0_f32);

        classic_slider_row(
            text("Keep trades for"),
            slider_ui.into(),
            Some(text(format!("≈ {} min", retention_minutes.round() as u64)).size(13)),
        )
    };

    let history_column = column![
        row![
            text("History").size(14),
            tooltip(
                button("i").style(style::button::info),
                Some("Affects the stacked bar, colors and how much you can scroll down"),
                TooltipPosition::Top,
            )
        ]
        .spacing(4)
        .align_y(Alignment::Center),
        retention_slider
    ]
    .spacing(8);

    let stacked_bar: Element<_> = {
        let is_shown = cfg.stacked_bar.is_some();
        let cfg_cb = cfg.clone();

        let enable_checkbox = checkbox(is_shown).label("Show stacked bar").on_toggle({
            move |value| {
                let current_ratio = cfg_cb.stacked_bar.map(|h| h.ratio()).unwrap_or_default();
                Message::VisualConfigChanged(
                    pane,
                    VisualConfig::TimeAndSales(timeandsales::Config {
                        stacked_bar: if value {
                            Some(StackedBar::Compact(current_ratio))
                        } else {
                            None
                        },
                        ..cfg_cb.clone()
                    }),
                    false,
                )
            }
        });

        let cfg_for_controls = cfg.clone();
        let controls: Option<Element<_>> = cfg.stacked_bar.map(|hist| {
            let ratio = hist.ratio();
            let is_compact = matches!(hist, StackedBar::Compact(_));

            let cfg_compact = cfg_for_controls.clone();
            let compact = radio("Compact", true, Some(is_compact), {
                move |_v| {
                    Message::VisualConfigChanged(
                        pane,
                        VisualConfig::TimeAndSales(timeandsales::Config {
                            stacked_bar: Some(StackedBar::Compact(ratio)),
                            ..cfg_compact.clone()
                        }),
                        false,
                    )
                }
            })
            .spacing(4);

            let cfg_full = cfg_for_controls.clone();
            let full = radio("Full", false, Some(is_compact), {
                move |_v| {
                    Message::VisualConfigChanged(
                        pane,
                        VisualConfig::TimeAndSales(timeandsales::Config {
                            stacked_bar: Some(StackedBar::Full(ratio)),
                            ..cfg_full.clone()
                        }),
                        false,
                    )
                }
            })
            .spacing(4);

            let cfg_metric = cfg_for_controls.clone();
            let metric_picklist = pick_list(StackedBarRatio::ALL, Some(ratio), move |new_ratio| {
                let new_hist = Some(match cfg_metric.stacked_bar {
                    Some(StackedBar::Full(_)) => StackedBar::Full(new_ratio),
                    _ => StackedBar::Compact(new_ratio),
                });
                Message::VisualConfigChanged(
                    pane,
                    VisualConfig::TimeAndSales(timeandsales::Config {
                        stacked_bar: new_hist,
                        ..cfg_metric.clone()
                    }),
                    false,
                )
            });

            column![
                iced::widget::rule::horizontal(1),
                text("Mode").size(12),
                row![compact, full].spacing(12),
                text("Metric").size(12),
                metric_picklist,
            ]
            .spacing(8)
            .into()
        });

        let mut inner = column![enable_checkbox]
            .width(Length::Fill)
            .padding(4)
            .spacing(8);

        if let Some(ctrls) = controls {
            inner = inner.push(ctrls);
        }

        container(inner)
            .style(style::modal_container)
            .padding(8)
            .into()
    };

    let liquidations_column = {
        let cfg_toggle = cfg.clone();
        let toggle = checkbox(cfg.show_liquidations)
            .label("Show real liquidations (Binance, Bybit perps)")
            .on_toggle(move |value| {
                Message::VisualConfigChanged(
                    pane,
                    VisualConfig::TimeAndSales(timeandsales::Config {
                        show_liquidations: value,
                        ..cfg_toggle.clone()
                    }),
                    false,
                )
            });
        let cfg_min = cfg.clone();
        let min_list = pick_list(
            data::panel::timeandsales::LIQUIDATION_MIN_USD_CHOICES.map(|v| {
                if v == 0.0 {
                    "All".to_string()
                } else {
                    format!("≥ ${}", data::util::format_with_commas(v))
                }
            }),
            Some(if cfg.liquidation_min_usd <= 0.0 {
                "All".to_string()
            } else {
                format!(
                    "≥ ${}",
                    data::util::format_with_commas(cfg.liquidation_min_usd)
                )
            }),
            move |label: String| {
                let value = data::panel::timeandsales::LIQUIDATION_MIN_USD_CHOICES
                    .into_iter()
                    .find(|v| {
                        (*v == 0.0 && label == "All")
                            || label == format!("≥ ${}", data::util::format_with_commas(*v))
                    })
                    .unwrap_or(0.0);
                Message::VisualConfigChanged(
                    pane,
                    VisualConfig::TimeAndSales(timeandsales::Config {
                        liquidation_min_usd: value,
                        ..cfg_min.clone()
                    }),
                    false,
                )
            },
        );
        column![
            text("Liquidations").size(14),
            toggle,
            row![text("Smallest shown").width(Length::Fill), min_list]
                .spacing(4)
                .align_y(Alignment::Center),
        ]
        .spacing(8)
    };

    let content = split_column![
        trade_size_column,
        history_column,
        stacked_bar,
        liquidations_column,
        row![space::horizontal(), sync_all_button(pane, VisualConfig::TimeAndSales(cfg.clone()))],
        ; spacing = 12, align_x = Alignment::Start
    ];

    cfg_view_container(320, content)
}

use super::{SettingsCategory, settings_modal_layout, study, sync_all_button};
use crate::screen::dashboard::pane::{Event, Message};
use crate::style;
use crate::widget::classic_slider_row;
use data::chart::heatmap::{self, CoalesceKind, HeatmapStudy};
use data::layout::pane::VisualConfig;
use iced::widget::checkbox;
use iced::{
    Alignment, Element, Length,
    widget::{column, container, pane_grid, radio, row, slider, text, text_input},
};

pub fn heatmap_cfg_view<'a>(
    cfg: heatmap::Config,
    pane: pane_grid::Pane,
    study_config: &'a study::Configurator<HeatmapStudy>,
    studies: &'a [HeatmapStudy],
    basis: data::chart::Basis,
    trade_size_input: &'a str,
    order_size_input: &'a str,
    selected_category: SettingsCategory,
) -> Element<'a, Message> {
    let id = pane;

    // Trade size filter - text input for manual entry
    let trade_size_row = {
        let input = text_input("0", trade_size_input)
            .on_input(move |s| Message::PaneEvent(id, Event::HeatmapTradeSizeInput(s)))
            .width(Length::Fixed(100.0))
            .padding(4)
            .style(|theme, status| style::validated_text_input(theme, status, true));

        row![text("Trade").width(Length::Fill), text(">$"), input,]
            .spacing(4)
            .align_y(Alignment::Center)
            .padding([4, 8])
    };

    // Order size filter - text input for manual entry
    let order_size_row = {
        let input = text_input("0", order_size_input)
            .on_input(move |s| Message::PaneEvent(id, Event::HeatmapOrderSizeInput(s)))
            .width(Length::Fixed(100.0))
            .padding(4)
            .style(|theme, status| style::validated_text_input(theme, status, true));

        row![text("Order").width(Length::Fill), text(">$"), input,]
            .spacing(4)
            .align_y(Alignment::Center)
            .padding([4, 8])
    };

    let circle_scaling_slider = cfg.trade_size_scale.map(|radius_scale| {
        classic_slider_row(
            text("Circle radius scaling"),
            slider(10..=200, radius_scale, move |value| {
                Message::VisualConfigChanged(
                    pane,
                    VisualConfig::Heatmap(heatmap::Config {
                        trade_size_scale: Some(value),
                        ..cfg
                    }),
                    false,
                )
            })
            .step(10)
            .into(),
            Some(text(format!("{}%", radius_scale)).size(13)),
        )
    });

    let coalescer_cfg: Option<Element<_>> = if let Some(coalescing) = cfg.coalescing {
        let threshold_pct = coalescing.threshold();

        let coalescer_kinds = {
            let average = radio(
                "Average",
                CoalesceKind::Average(threshold_pct),
                Some(coalescing),
                move |value| {
                    Message::VisualConfigChanged(
                        pane,
                        VisualConfig::Heatmap(heatmap::Config {
                            coalescing: Some(value),
                            ..cfg
                        }),
                        false,
                    )
                },
            )
            .spacing(4);

            let first = radio(
                "First",
                CoalesceKind::First(threshold_pct),
                Some(coalescing),
                move |value| {
                    Message::VisualConfigChanged(
                        pane,
                        VisualConfig::Heatmap(heatmap::Config {
                            coalescing: Some(value),
                            ..cfg
                        }),
                        false,
                    )
                },
            )
            .spacing(4);

            let max = radio(
                "Max",
                CoalesceKind::Max(threshold_pct),
                Some(coalescing),
                move |value| {
                    Message::VisualConfigChanged(
                        pane,
                        VisualConfig::Heatmap(heatmap::Config {
                            coalescing: Some(value),
                            ..cfg
                        }),
                        false,
                    )
                },
            )
            .spacing(4);

            row![
                text("Merge method: "),
                row![average, first, max].spacing(12)
            ]
            .spacing(12)
        };

        let threshold_slider = classic_slider_row(
            text("Size similarity"),
            slider(0.05..=0.8, threshold_pct, move |value| {
                Message::VisualConfigChanged(
                    pane,
                    VisualConfig::Heatmap(heatmap::Config {
                        coalescing: Some(coalescing.with_threshold(value)),
                        ..cfg
                    }),
                    false,
                )
            })
            .step(0.05_f32)
            .into(),
            Some(text(format!("{:.0}%", threshold_pct * 100.0)).size(13)),
        );

        Some(
            container(column![coalescer_kinds, threshold_slider].spacing(8))
                .style(style::modal_container)
                .padding(8)
                .into(),
        )
    } else {
        None
    };

    let size_filters_column = column![
        text("Size filters").size(14),
        column![trade_size_row, order_size_row].spacing(4),
    ]
    .spacing(8);

    let noise_filters_column = {
        let merge_checkbox = checkbox(cfg.coalescing.is_some())
            .label("Merge orders if sizes are similar")
            .on_toggle(move |value| {
                Message::VisualConfigChanged(
                    pane,
                    VisualConfig::Heatmap(heatmap::Config {
                        coalescing: if value {
                            Some(CoalesceKind::Average(0.15))
                        } else {
                            None
                        },
                        ..cfg
                    }),
                    false,
                )
            });

        let mut col = column![text("Noise filters").size(14), merge_checkbox].spacing(8);
        if let Some(c) = coalescer_cfg {
            col = col.push(c);
        }
        col
    };

    let trade_viz_column = {
        let show_trades_checkbox = checkbox(cfg.show_trades)
            .label("Show executed trades")
            .on_toggle(move |value| {
                Message::VisualConfigChanged(
                    pane,
                    VisualConfig::Heatmap(heatmap::Config {
                        show_trades: value,
                        ..cfg
                    }),
                    false,
                )
            });

        let mut col =
            column![text("Trade visualization").size(14), show_trades_checkbox].spacing(8);

        if cfg.show_trades {
            let dyn_checkbox = checkbox(cfg.trade_size_scale.is_some())
                .label("Dynamic circle radius")
                .on_toggle(move |value| {
                    Message::VisualConfigChanged(
                        pane,
                        VisualConfig::Heatmap(heatmap::Config {
                            trade_size_scale: if value { Some(100) } else { None },
                            ..cfg
                        }),
                        false,
                    )
                });

            col = col.push(dyn_checkbox);

            if let Some(slider) = circle_scaling_slider {
                col = col.push(slider);
            }
        }

        col
    };

    let study_cfg = study_config.view(studies, basis).map(move |msg| {
        Message::PaneEvent(
            pane,
            Event::StudyConfigurator(study::StudyMessage::Heatmap(msg)),
        )
    });

    const HEATMAP_CATS: &[SettingsCategory] = &[
        SettingsCategory::General,
        SettingsCategory::Aggregation,
        SettingsCategory::Studies,
    ];
    let active_category = if HEATMAP_CATS.contains(&selected_category) {
        selected_category
    } else {
        SettingsCategory::General
    };

    let content: Element<'a, Message> = match active_category {
        SettingsCategory::General => column![size_filters_column, trade_viz_column,]
            .spacing(12)
            .into(),
        SettingsCategory::Aggregation => noise_filters_column.into(),
        _ => column![text("Studies").size(14), study_cfg]
            .spacing(8)
            .into(),
    };

    settings_modal_layout(
        pane,
        HEATMAP_CATS,
        selected_category,
        content,
        Some(sync_all_button(pane, VisualConfig::Heatmap(cfg))),
    )
}

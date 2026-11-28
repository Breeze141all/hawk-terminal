use crate::screen::dashboard::pane::{Event, Message};
use crate::style::{self, Icon, icon_text};
use data::chart::indicator::KlineIndicator;
use data::layout::pane::VisualConfig;
use iced::widget::{checkbox, space};
use iced::{
    Alignment, Element, Length,
    widget::{button, column, container, pane_grid, pick_list, row, slider, text},
};

pub(super) fn tpo_element_color_picker<'a>(
    label_text: &'static str,
    current_color: data::chart::kline::TpoElementColor,
    on_change: impl Fn(data::chart::kline::TpoElementColor) -> Message + 'a + Clone,
) -> Element<'a, Message> {
    let available = [
        data::chart::kline::TpoElementColor::Auto,
        data::chart::kline::TpoElementColor::Theme,
        data::chart::kline::TpoElementColor::Amber,
        data::chart::kline::TpoElementColor::Yellow,
        data::chart::kline::TpoElementColor::Orange,
        data::chart::kline::TpoElementColor::Red,
        data::chart::kline::TpoElementColor::Green,
        data::chart::kline::TpoElementColor::Cyan,
        data::chart::kline::TpoElementColor::Blue,
        data::chart::kline::TpoElementColor::Purple,
        data::chart::kline::TpoElementColor::Magenta,
        data::chart::kline::TpoElementColor::White,
        match current_color {
            data::chart::kline::TpoElementColor::Custom(rgb) => {
                data::chart::kline::TpoElementColor::Custom(rgb)
            }
            _ => data::chart::kline::TpoElementColor::Custom([255, 180, 0]),
        },
    ];

    let p_list = pick_list(available, Some(current_color), on_change.clone());

    let main_row = row![text(label_text).width(Length::Fill), p_list,]
        .align_y(Alignment::Center)
        .spacing(8);

    if let data::chart::kline::TpoElementColor::Custom([r, g, b]) = current_color {
        let r_cb = on_change.clone();
        let r_s = slider(0u8..=255u8, r, move |new_r| {
            r_cb(data::chart::kline::TpoElementColor::Custom([new_r, g, b]))
        });
        let g_cb = on_change.clone();
        let g_s = slider(0u8..=255u8, g, move |new_g| {
            g_cb(data::chart::kline::TpoElementColor::Custom([r, new_g, b]))
        });
        let b_cb = on_change;
        let b_s = slider(0u8..=255u8, b, move |new_b| {
            b_cb(data::chart::kline::TpoElementColor::Custom([r, g, new_b]))
        });

        column![
            main_row,
            row![
                text("  R:").width(Length::Fixed(30.0)),
                r_s,
                text(format!("{r}")).width(Length::Fixed(30.0)),
            ]
            .align_y(Alignment::Center)
            .spacing(6),
            row![
                text("  G:").width(Length::Fixed(30.0)),
                g_s,
                text(format!("{g}")).width(Length::Fixed(30.0)),
            ]
            .align_y(Alignment::Center)
            .spacing(6),
            row![
                text("  B:").width(Length::Fixed(30.0)),
                b_s,
                text(format!("{b}")).width(Length::Fixed(30.0)),
            ]
            .align_y(Alignment::Center)
            .spacing(6),
        ]
        .spacing(6)
        .into()
    } else {
        main_row.into()
    }
}

pub(super) fn drawing_tools_section<'a>(
    cfg: data::chart::kline::Config,
    pane: pane_grid::Pane,
) -> Element<'a, Message> {
    let cb_magnet = checkbox(cfg.magnet_mode)
        .label("Smart Magnet Mode (Snap to OHLC)")
        .on_toggle(move |val| {
            let mut new_cfg = cfg;
            new_cfg.magnet_mode = val;
            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
        });

    let cb_alert_handle = checkbox(cfg.alert_drag_handle_only)
        .label("Price Alerts: Drag by handle only")
        .on_toggle(move |val| {
            let mut new_cfg = cfg;
            new_cfg.alert_drag_handle_only = val;
            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
        });

    column![
        text("Drawing & Alert Tools").size(14),
        cb_magnet,
        cb_alert_handle,
    ]
    .spacing(8)
    .into()
}

pub(super) fn indicator_settings_section<'a>(
    cfg: data::chart::kline::Config,
    pane: pane_grid::Pane,
    indicators: &'a [KlineIndicator],
    expanded_indicator: Option<KlineIndicator>,
) -> Option<Element<'a, Message>> {
    let configurable_indicators: Vec<KlineIndicator> = indicators
        .iter()
        .copied()
        .filter(|&ind| {
            matches!(
                ind,
                KlineIndicator::PositionFlow
                    | KlineIndicator::RollingVwap
                    | KlineIndicator::LiquidationHeatmap
                    | KlineIndicator::DepthImbalance
            )
        })
        .collect();

    if configurable_indicators.is_empty() {
        return None;
    }

    let mut cards = column![].spacing(6);

    for indicator in configurable_indicators {
        let is_expanded = expanded_indicator == Some(indicator);

        let header = button(
            row![
                text(indicator.to_string()).size(13),
                space::horizontal(),
                icon_text(Icon::Cog, 12),
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .on_press(Message::PaneEvent(
            pane,
            Event::ToggleIndicatorSettings(indicator),
        ))
        .style(move |theme, status| style::button::transparent(theme, status, is_expanded))
        .width(Length::Fill);

        let mut card_col = column![header];

        if is_expanded {
            let settings_content: Element<'a, Message> = match indicator {
                KlineIndicator::PositionFlow => {
                    let cur_pf = cfg.position_flow_colors;
                    let p_nl =
                        tpo_element_color_picker("New Longs", cur_pf.new_longs, move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.position_flow_colors.new_longs = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });

                    let p_ns =
                        tpo_element_color_picker("New Shorts", cur_pf.new_shorts, move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.position_flow_colors.new_shorts = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });

                    let p_lfc = tpo_element_color_picker(
                        "Long Forced Close",
                        cur_pf.long_forced_close,
                        move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.position_flow_colors.long_forced_close = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );

                    let p_sfc = tpo_element_color_picker(
                        "Short Forced Close",
                        cur_pf.short_forced_close,
                        move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.position_flow_colors.short_forced_close = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );

                    column![
                        text("Position Flow Colors:").size(12),
                        p_nl,
                        p_ns,
                        p_lfc,
                        p_sfc,
                    ]
                    .spacing(6)
                    .into()
                }
                KlineIndicator::RollingVwap => {
                    let cb_panel = checkbox(cfg.rolling_vwap_show_panel)
                        .label("Show Sub-Panel")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.rolling_vwap_show_panel = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });

                    let cb_7d = checkbox(cfg.rolling_vwap_show_7d)
                        .label("Rolling VWAP 7D")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.rolling_vwap_show_7d = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let p_7d = tpo_element_color_picker(
                        "7D Color",
                        cfg.rolling_vwap_colors.d7,
                        move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.rolling_vwap_colors.d7 = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );

                    let cb_30d = checkbox(cfg.rolling_vwap_show_30d)
                        .label("Rolling VWAP 30D")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.rolling_vwap_show_30d = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let p_30d = tpo_element_color_picker(
                        "30D Color",
                        cfg.rolling_vwap_colors.d30,
                        move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.rolling_vwap_colors.d30 = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );

                    let cb_90d = checkbox(cfg.rolling_vwap_show_90d)
                        .label("Rolling VWAP 90D")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.rolling_vwap_show_90d = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let p_90d = tpo_element_color_picker(
                        "90D Color",
                        cfg.rolling_vwap_colors.d90,
                        move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.rolling_vwap_colors.d90 = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );

                    let cb_365d = checkbox(cfg.rolling_vwap_show_365d)
                        .label("Rolling VWAP 365D")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.rolling_vwap_show_365d = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let p_365d = tpo_element_color_picker(
                        "365D Color",
                        cfg.rolling_vwap_colors.d365,
                        move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.rolling_vwap_colors.d365 = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );

                    column![
                        text("Rolling VWAP Settings:").size(12),
                        cb_panel,
                        cb_7d,
                        p_7d,
                        cb_30d,
                        p_30d,
                        cb_90d,
                        p_90d,
                        cb_365d,
                        p_365d,
                    ]
                    .spacing(6)
                    .into()
                }
                KlineIndicator::LiquidationHeatmap => {
                    let cb_liq_bands =
                        checkbox(cfg.liq_show_bands)
                            .label("Full Bands")
                            .on_toggle(move |val| {
                                let mut new_cfg = cfg;
                                new_cfg.liq_show_bands = val;
                                Message::VisualConfigChanged(
                                    pane,
                                    VisualConfig::Kline(new_cfg),
                                    false,
                                )
                            });

                    let cb_liq_hist = checkbox(cfg.liq_show_histogram)
                        .label("Depth Histogram")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.liq_show_histogram = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });

                    let cb_liq_oi = checkbox(cfg.liq_weight_by_oi)
                        .label("Weight by open interest increase")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.liq_weight_by_oi = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });

                    column![
                        text("Liquidation Heatmap (estimated):").size(12),
                        text(
                            "Model only: assumes positions opened on every candle at \
                             5x-100x leverage, each candle with equal weight. Not real \
                             liquidations.",
                        )
                        .size(11),
                        cb_liq_bands,
                        cb_liq_hist,
                        cb_liq_oi,
                        text(
                            "With OI weighting, only candles where open interest grew add \
                             levels, scaled by the increase. Needs OI history (Binance, \
                             Bybit and OKX perps, 5m-4h except 2h, last 30 days); \
                             without it the equal weighting is kept.",
                        )
                        .size(11),
                    ]
                    .spacing(6)
                    .into()
                }
                KlineIndicator::DepthImbalance => {
                    let band_list = pick_list(
                        data::chart::kline::DepthImbalanceBand::ALL,
                        Some(cfg.depth_imbalance_band),
                        move |band| {
                            let mut new_cfg = cfg;
                            new_cfg.depth_imbalance_band = band;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    let cb_twap = checkbox(cfg.depth_imbalance_twap)
                        .label("Smooth (moving average of recent snapshots)")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.depth_imbalance_twap = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });

                    column![
                        text("Depth Imbalance:").size(12),
                        row![text("Book depth").size(12), band_list]
                            .spacing(8)
                            .align_y(Alignment::Center),
                        cb_twap,
                        text("Changing either setting restarts the series.").size(11),
                    ]
                    .spacing(6)
                    .into()
                }
                _ => column![].into(),
            };

            card_col = card_col.push(
                container(settings_content)
                    .padding(iced::padding::left(8).right(8).bottom(8))
                    .width(Length::Fill),
            );
        }

        cards = cards.push(
            container(card_col)
                .style(style::modal_container)
                .width(Length::Fill),
        );
    }

    Some(
        column![text("Indicator Settings").size(14), cards,]
            .spacing(8)
            .into(),
    )
}

use crate::screen::dashboard::pane::{Event, Message};
use crate::style::{self, Icon, icon_text};
use crate::widget::classic_slider_row;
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
    indicator_instances: Option<&'a data::chart::kline::indicators::IndicatorInstanceStore>,
    expanded_indicator: Option<KlineIndicator>,
) -> Option<Element<'a, Message>> {
    let configurable_indicators: Vec<KlineIndicator> = indicators.to_vec();
    let has_scripted = indicator_instances.is_some_and(|inst| !inst.instances().is_empty());

    if configurable_indicators.is_empty() && !has_scripted {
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
                KlineIndicator::Volume => {
                    let cb_overlay = checkbox(cfg.volume_show_overlay)
                        .label("Overlay on Price Chart (TradingView style)")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.volume_show_overlay = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let cb_panel = checkbox(cfg.volume_show_panel)
                        .label("Show in Separate Panel")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.volume_show_panel = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let height_slider = classic_slider_row(
                        text("Overlay Height (%):"),
                        slider(10..=50, cfg.volume_overlay_height_pct, move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.volume_overlay_height_pct = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        })
                        .into(),
                        Some(text(format!("{}%", cfg.volume_overlay_height_pct)).size(13)),
                    );
                    let opacity_pct = (cfg.volume_overlay_opacity * 100.0).round() as u8;
                    let opacity_slider = classic_slider_row(
                        text("Overlay Opacity (%):"),
                        slider(10..=100, opacity_pct, move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.volume_overlay_opacity = val as f32 / 100.0;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        })
                        .into(),
                        Some(text(format!("{}%", opacity_pct)).size(13)),
                    );
                    let cb_tooltip = checkbox(cfg.volume_show_tooltip)
                        .label("Show Tooltip")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.volume_show_tooltip = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let cb_delta = checkbox(cfg.volume_show_delta)
                        .label("Show Volume Delta Overlay")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.volume_show_delta = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let p_up = tpo_element_color_picker(
                        "Up Volume Color",
                        cfg.volume_up_color,
                        move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.volume_up_color = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    let p_down = tpo_element_color_picker(
                        "Down Volume Color",
                        cfg.volume_down_color,
                        move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.volume_down_color = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    column![
                        text("Volume Settings:").size(12),
                        cb_overlay,
                        cb_panel,
                        height_slider,
                        opacity_slider,
                        cb_tooltip,
                        cb_delta,
                        p_up,
                        p_down,
                    ]
                    .spacing(6)
                    .into()
                }
                KlineIndicator::BarAnalysis => {
                    let cb_buy_sell = checkbox(cfg.bar_analysis_show_buy_sell)
                        .label("Show Buy / Sell Volume")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.bar_analysis_show_buy_sell = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let cb_volume = checkbox(cfg.bar_analysis_show_volume)
                        .label("Show Total Volume")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.bar_analysis_show_volume = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let cb_delta = checkbox(cfg.bar_analysis_show_delta)
                        .label("Show Delta")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.bar_analysis_show_delta = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let cb_delta_pct = checkbox(cfg.bar_analysis_show_delta_pct)
                        .label("Show Delta %")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.bar_analysis_show_delta_pct = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    column![
                        text("Bar Analysis Rows:").size(12),
                        cb_buy_sell,
                        cb_volume,
                        cb_delta,
                        cb_delta_pct,
                    ]
                    .spacing(6)
                    .into()
                }
                KlineIndicator::OpenInterest => {
                    let cb_overlay = checkbox(cfg.open_interest_show_overlay)
                        .label("Overlay on Price Chart")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.open_interest_show_overlay = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let cb_panel = checkbox(cfg.open_interest_show_panel)
                        .label("Show in Separate Panel")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.open_interest_show_panel = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let cb_tooltip = checkbox(cfg.open_interest_show_tooltip)
                        .label("Show Tooltip")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.open_interest_show_tooltip = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let mode_list = pick_list(
                        data::chart::kline::OpenInterestMode::ALL,
                        Some(cfg.open_interest_mode),
                        move |mode| {
                            let mut new_cfg = cfg;
                            new_cfg.open_interest_mode = mode;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    let p_color = tpo_element_color_picker(
                        "Line Color",
                        cfg.open_interest_color,
                        move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.open_interest_color = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    let cb_pts = checkbox(cfg.open_interest_show_points)
                        .label("Show Data Points")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.open_interest_show_points = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    column![
                        text("Open Interest Settings:").size(12),
                        cb_overlay,
                        cb_panel,
                        cb_tooltip,
                        row![text("Display Mode:").size(12), mode_list]
                            .spacing(8)
                            .align_y(Alignment::Center),
                        p_color,
                        cb_pts,
                    ]
                    .spacing(6)
                    .into()
                }
                KlineIndicator::MarketPulse => {
                    let cb_tooltip = checkbox(cfg.market_pulse_show_tooltip)
                        .label("Show Tooltip")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.market_pulse_show_tooltip = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });

                    let lookback_slider = row![
                        text(format!("Lookback Period: {}", cfg.market_pulse_lookback)).size(12),
                        slider(5..=100, cfg.market_pulse_lookback, move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.market_pulse_lookback = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        }),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center);

                    let thresh_val = cfg.market_pulse_threshold.round() as u32;
                    let threshold_slider = row![
                        text(format!(
                            "Alert Threshold: {:.1}",
                            cfg.market_pulse_threshold
                        ))
                        .size(12),
                        slider(50..=99, thresh_val, move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.market_pulse_threshold = val as f32;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        }),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center);

                    let p_color = tpo_element_color_picker(
                        "Index Line Color",
                        cfg.market_pulse_color,
                        move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.market_pulse_color = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    let p_thresh = tpo_element_color_picker(
                        "Threshold Color",
                        cfg.market_pulse_threshold_color,
                        move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.market_pulse_threshold_color = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    column![
                        text("Market Pulse (MTM) Settings:").size(12),
                        cb_tooltip,
                        lookback_slider,
                        threshold_slider,
                        p_color,
                        p_thresh,
                    ]
                    .spacing(6)
                    .into()
                }
                KlineIndicator::NetOi => {
                    let cb_tooltip = checkbox(cfg.net_oi_show_tooltip)
                        .label("Show Tooltip")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.net_oi_show_tooltip = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let depth_list = pick_list(
                        data::chart::kline::NetOiHistoryDepth::ALL,
                        Some(cfg.net_oi_depth),
                        move |depth| {
                            let mut new_cfg = cfg;
                            new_cfg.net_oi_depth = depth;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    let p_long = tpo_element_color_picker(
                        "Net Longs Color",
                        cfg.net_oi_long_color,
                        move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.net_oi_long_color = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    let p_short = tpo_element_color_picker(
                        "Net Shorts Color",
                        cfg.net_oi_short_color,
                        move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.net_oi_short_color = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    column![
                        text("Net Open Interest Settings:").size(12),
                        cb_tooltip,
                        row![text("History Depth:").size(12), depth_list]
                            .spacing(8)
                            .align_y(Alignment::Center),
                        p_long,
                        p_short,
                    ]
                    .spacing(6)
                    .into()
                }
                KlineIndicator::Vpin => {
                    let cb_tooltip = checkbox(cfg.vpin_show_tooltip)
                        .label("Show Tooltip")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.vpin_show_tooltip = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });

                    let buckets_slider = row![
                        text(format!("Volume Buckets: {}", cfg.vpin_num_buckets)).size(12),
                        slider(5..=50, cfg.vpin_num_buckets, move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.vpin_num_buckets = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        }),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center);

                    let thresh_pct = (cfg.vpin_threshold * 100.0).round() as u32;
                    let threshold_slider = row![
                        text(format!(
                            "Toxicity Threshold: {:.0}%",
                            cfg.vpin_threshold * 100.0
                        ))
                        .size(12),
                        slider(10..=90, thresh_pct, move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.vpin_threshold = val as f32 / 100.0;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        }),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center);

                    let ema_slider = row![
                        text(format!("EMA Smoothing Periods: {}", cfg.vpin_ema_periods)).size(12),
                        slider(1..=20, cfg.vpin_ema_periods, move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.vpin_ema_periods = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        }),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center);

                    let cb_auto = checkbox(cfg.vpin_auto_calibrate)
                        .label("Auto-Calibrate Bucket Volume")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.vpin_auto_calibrate = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });

                    let p_color =
                        tpo_element_color_picker("VPIN Line Color", cfg.vpin_color, move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.vpin_color = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let p_thresh = tpo_element_color_picker(
                        "Threshold Color",
                        cfg.vpin_threshold_color,
                        move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.vpin_threshold_color = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    column![
                        text("VPIN Settings:").size(12),
                        cb_tooltip,
                        buckets_slider,
                        threshold_slider,
                        ema_slider,
                        cb_auto,
                        p_color,
                        p_thresh,
                    ]
                    .spacing(6)
                    .into()
                }
                KlineIndicator::Vwap => {
                    let cb_panel = checkbox(cfg.vwap_show_panel)
                        .label("Show in Separate Panel")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.vwap_show_panel = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let cb_tooltip = checkbox(cfg.vwap_show_tooltip)
                        .label("Show Tooltip")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.vwap_show_tooltip = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let period_list = pick_list(
                        data::chart::vwap::VwapPeriod::ALL,
                        Some(cfg.vwap_period),
                        move |period| {
                            let mut new_cfg = cfg;
                            new_cfg.vwap_period = period;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    let p_color =
                        tpo_element_color_picker("VWAP Line Color", cfg.vwap_color, move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.vwap_color = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let cb_pts = checkbox(cfg.vwap_show_points)
                        .label("Show Data Points")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.vwap_show_points = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    column![
                        text("VWAP Settings:").size(12),
                        cb_panel,
                        cb_tooltip,
                        row![text("Anchor Period:").size(12), period_list]
                            .spacing(8)
                            .align_y(Alignment::Center),
                        p_color,
                        cb_pts,
                    ]
                    .spacing(6)
                    .into()
                }
                KlineIndicator::Tpo => {
                    let cb_poc = checkbox(cfg.tpo_show_poc)
                        .label("Show Point of Control (POC)")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.tpo_show_poc = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let cb_ib = checkbox(cfg.tpo_show_ib)
                        .label("Show Initial Balance (IB)")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.tpo_show_ib = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let p_poc =
                        tpo_element_color_picker("POC Color", cfg.tpo_poc_color, move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.tpo_poc_color = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let p_ib =
                        tpo_element_color_picker("IB Color", cfg.tpo_ib_color, move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.tpo_ib_color = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    column![
                        text("TPO Overlay Settings:").size(12),
                        cb_poc,
                        cb_ib,
                        p_poc,
                        p_ib,
                    ]
                    .spacing(6)
                    .into()
                }
                KlineIndicator::RollingVwap => {
                    let cb_tooltip = checkbox(cfg.rolling_vwap_show_tooltip)
                        .label("Show Tooltip")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.rolling_vwap_show_tooltip = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });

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
                        cb_tooltip,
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
                KlineIndicator::Cvd => {
                    let cb_overlay = checkbox(cfg.cvd_show_overlay)
                        .label("Overlay on Price Chart")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.cvd_show_overlay = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let cb_panel = checkbox(cfg.cvd_show_panel)
                        .label("Show in Separate Panel")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.cvd_show_panel = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let cb_tooltip = checkbox(cfg.cvd_show_tooltip)
                        .label("Show Tooltip")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.cvd_show_tooltip = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let scope_list = pick_list(
                        data::chart::kline::CvdMarketScope::ALL,
                        Some(cfg.cvd_market_scope),
                        move |scope| {
                            let mut new_cfg = cfg;
                            new_cfg.cvd_market_scope = scope;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    let exchange_list = pick_list(
                        data::chart::kline::CvdExchangeSource::ALL,
                        Some(cfg.cvd_exchange_source),
                        move |ex| {
                            let mut new_cfg = cfg;
                            new_cfg.cvd_exchange_source = ex;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    let reset_list = pick_list(
                        data::chart::kline::CvdResetPeriod::ALL,
                        Some(cfg.cvd_reset_period),
                        move |period| {
                            let mut new_cfg = cfg;
                            new_cfg.cvd_reset_period = period;
                            new_cfg.cvd_reset_daily =
                                period == data::chart::kline::CvdResetPeriod::Daily;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    let style_list = pick_list(
                        data::chart::kline::CvdStyle::ALL,
                        Some(cfg.cvd_style),
                        move |style| {
                            let mut new_cfg = cfg;
                            new_cfg.cvd_style = style;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );

                    let p_color_label =
                        if cfg.cvd_market_scope == data::chart::kline::CvdMarketScope::Dual {
                            "Primary (Spot) Color"
                        } else {
                            "CVD Color"
                        };
                    let p_color =
                        tpo_element_color_picker(p_color_label, cfg.cvd_color, move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.cvd_color = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });

                    let cb_pts = checkbox(cfg.cvd_show_points)
                        .label("Show Data Points")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.cvd_show_points = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let cb_zero = checkbox(cfg.cvd_show_zero_line)
                        .label("Show Baseline (Zero Line)")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.cvd_show_zero_line = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });

                    let mut col = column![
                        text("Cumulative Delta (CVD) Settings:").size(12),
                        cb_overlay,
                        cb_panel,
                        cb_tooltip,
                        row![
                            text("Market Scope").size(12).width(Length::Fill),
                            scope_list
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                        row![
                            text("Exchange Source").size(12).width(Length::Fill),
                            exchange_list
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                        row![
                            text("Reset Period").size(12).width(Length::Fill),
                            reset_list
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                        row![
                            text("Display Style").size(12).width(Length::Fill),
                            style_list
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                        p_color,
                    ]
                    .spacing(6);

                    if cfg.cvd_market_scope == data::chart::kline::CvdMarketScope::Dual {
                        let p_sec_color = tpo_element_color_picker(
                            "Secondary (Futures) Color",
                            cfg.cvd_secondary_color,
                            move |new_c| {
                                let mut new_cfg = cfg;
                                new_cfg.cvd_secondary_color = new_c;
                                Message::VisualConfigChanged(
                                    pane,
                                    VisualConfig::Kline(new_cfg),
                                    false,
                                )
                            },
                        );
                        col = col.push(p_sec_color);
                    }

                    col = col.push(cb_pts).push(cb_zero);
                    col.into()
                }
                KlineIndicator::BidAskRatio => {
                    let cb_tooltip = checkbox(cfg.bid_ask_ratio_show_tooltip)
                        .label("Show Tooltip")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.bid_ask_ratio_show_tooltip = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });

                    let thresh_tenths = (cfg.bid_ask_threshold * 10.0).round() as u32;
                    let threshold_slider = row![
                        text(format!("Buyer Dominance: {:.1}x", cfg.bid_ask_threshold)).size(12),
                        slider(5..=30, thresh_tenths, move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.bid_ask_threshold = val as f32 / 10.0;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        }),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center);

                    let p_bull = tpo_element_color_picker(
                        "Buyer Dominant Color",
                        cfg.bid_ask_bull_color,
                        move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.bid_ask_bull_color = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    let p_bear = tpo_element_color_picker(
                        "Seller Dominant Color",
                        cfg.bid_ask_bear_color,
                        move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.bid_ask_bear_color = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    column![
                        text("Bid/Ask Ratio Settings:").size(12),
                        cb_tooltip,
                        threshold_slider,
                        p_bull,
                        p_bear,
                    ]
                    .spacing(6)
                    .into()
                }
                KlineIndicator::PositionFlow => {
                    let cb_tooltip = checkbox(cfg.position_flow_show_tooltip)
                        .label("Show Tooltip")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.position_flow_show_tooltip = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });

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
                        cb_tooltip,
                        p_nl,
                        p_ns,
                        p_lfc,
                        p_sfc,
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
                    let cb_tooltip = checkbox(cfg.depth_imbalance_show_tooltip)
                        .label("Show Tooltip")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.depth_imbalance_show_tooltip = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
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
                        cb_tooltip,
                        row![text("Book depth").size(12), band_list]
                            .spacing(8)
                            .align_y(Alignment::Center),
                        cb_twap,
                        text("Changing either setting restarts the series.").size(11),
                    ]
                    .spacing(6)
                    .into()
                }
                KlineIndicator::CvdDivergence => {
                    let cb_overlay = checkbox(cfg.cvd_divergence_show_overlay)
                        .label("Overlay Spread on Chart")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.cvd_divergence_show_overlay = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let cb_panel = checkbox(cfg.cvd_divergence_show_panel)
                        .label("Show Bottom Panel")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.cvd_divergence_show_panel = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let cb_tooltip = checkbox(cfg.cvd_divergence_show_tooltip)
                        .label("Show Tooltip")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.cvd_divergence_show_tooltip = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    let mode_list = pick_list(
                        data::chart::kline::CvdDivergenceMode::ALL,
                        Some(cfg.cvd_divergence_mode),
                        move |mode| {
                            let mut new_cfg = cfg;
                            new_cfg.cvd_divergence_mode = mode;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    let p_color = tpo_element_color_picker(
                        "Divergence Spread Color",
                        cfg.cvd_divergence_color,
                        move |new_c| {
                            let mut new_cfg = cfg;
                            new_cfg.cvd_divergence_color = new_c;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        },
                    );
                    let cb_pts = checkbox(cfg.cvd_divergence_show_points)
                        .label("Show Data Points")
                        .on_toggle(move |val| {
                            let mut new_cfg = cfg;
                            new_cfg.cvd_divergence_show_points = val;
                            Message::VisualConfigChanged(pane, VisualConfig::Kline(new_cfg), false)
                        });
                    column![
                        text("CVD Divergence Settings:").size(12),
                        cb_overlay,
                        cb_panel,
                        cb_tooltip,
                        row![text("Display Mode:").size(12), mode_list]
                            .spacing(8)
                            .align_y(Alignment::Center),
                        p_color,
                        cb_pts,
                    ]
                    .spacing(6)
                    .into()
                }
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

    if let Some(instances) = indicator_instances {
        for inst in instances.instances() {
            let instance_id = inst.id;
            let current_mode = inst.effective_attachment_mode();
            let def = inst.kind.definition();

            let mode_pick = pick_list(
                &[
                    data::chart::kline::indicators::IndicatorAttachmentMode::Overlay,
                    data::chart::kline::indicators::IndicatorAttachmentMode::Panel,
                ][..],
                Some(current_mode),
                move |new_mode| {
                    Message::PaneEvent(
                        pane,
                        Event::SetScriptedIndicatorAttachment(instance_id, new_mode),
                    )
                },
            );

            let card = container(
                row![
                    text(def.display_name.clone()).size(13),
                    space::horizontal(),
                    mode_pick,
                ]
                .align_y(Alignment::Center)
                .spacing(8),
            )
            .padding(8)
            .style(style::modal_container)
            .width(Length::Fill);

            cards = cards.push(card);
        }
    }

    Some(
        column![text("Indicator Settings").size(14), cards,]
            .spacing(8)
            .into(),
    )
}

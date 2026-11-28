use super::indicators::{
    drawing_tools_section, indicator_settings_section, tpo_element_color_picker,
};
use super::{SettingsCategory, settings_modal_layout, study, sync_all_button};
use crate::screen::dashboard::pane::{Event, Message};
use crate::{style, tooltip};
use data::chart::KlineChartKind;
use data::chart::indicator::{KlineIndicator, UiIndicator};
use data::chart::kline::{ClusterKind, FootprintStudy};
use data::layout::pane::VisualConfig;
use exchange::Exchange;
use iced::widget::{checkbox, toggler};
use iced::{
    Alignment, Element, Length,
    widget::{
        button, column, container, pane_grid, pick_list, row, slider, text, text_input,
        tooltip::Position as TooltipPosition,
    },
};

pub fn kline_cfg_view<'a>(
    study_config: &'a study::Configurator<FootprintStudy>,
    cfg: data::chart::kline::Config,
    kind: &'a KlineChartKind,
    pane: pane_grid::Pane,
    basis: data::chart::Basis,
    indicators: &'a [KlineIndicator],
    expanded_indicator: Option<KlineIndicator>,
    selected_category: SettingsCategory,
    history_lookback_input: &'a str,
) -> Element<'a, Message> {
    match kind {
        KlineChartKind::Candles => {
            const CANDLES_CATS: &[SettingsCategory] = &[
                SettingsCategory::General,
                SettingsCategory::Drawings,
                SettingsCategory::Indicators,
            ];
            let active_category = if CANDLES_CATS.contains(&selected_category) {
                selected_category
            } else {
                SettingsCategory::General
            };

            let has_volume = indicators.contains(&KlineIndicator::Volume);
            let volume_panel_checkbox =
                checkbox(has_volume)
                    .label("Show Volume Panel")
                    .on_toggle(move |_| {
                        Message::PaneEvent(
                            pane,
                            Event::ToggleIndicator(UiIndicator::Kline(KlineIndicator::Volume)),
                        )
                    });

            let general_content =
                column![text("Panels & Overlays").size(14), volume_panel_checkbox,].spacing(8);

            let content: Element<'a, Message> = match active_category {
                SettingsCategory::General => general_content.into(),
                SettingsCategory::Drawings => drawing_tools_section(cfg, pane),
                SettingsCategory::Indicators => {
                    indicator_settings_section(cfg, pane, indicators, expanded_indicator)
                        .unwrap_or_else(|| {
                            container(text("No configurable indicators enabled (Position Flow, Rolling VWAP, Liquidation Heatmap, Depth Imbalance).").size(13))
                                .padding(8)
                                .into()
                        })
                }
                _ => general_content.into(),
            };

            settings_modal_layout(
                pane,
                CANDLES_CATS,
                selected_category,
                content,
                Some(sync_all_button(pane, VisualConfig::Kline(cfg))),
            )
        }
        KlineChartKind::Tpo {
            show_candles,
            show_letters,
            show_ib,
            show_va,
            show_poc,
            show_single_prints,
            tick_step,
            period,
            clusters,
            split_sessions,
            color_scheme,
            ib_color,
            poc_color,
            single_prints_color,
        } => {
            let sc = *show_candles;
            let sl = *show_letters;
            let sib = *show_ib;
            let sva = *show_va;
            let spoc = *show_poc;
            let ssp = *show_single_prints;
            let st = *tick_step;
            let cp = *period;
            let c_scheme = *color_scheme;
            let c_ib = *ib_color;
            let c_poc = *poc_color;
            let c_sp = *single_prints_color;
            let cur_clusters = clusters.clone();
            let cur_split_sessions = split_sessions.clone();

            let cl1 = cur_clusters.clone();
            let sp1 = cur_split_sessions.clone();
            let c_candles = checkbox(sc)
                .label("Show Candlesticks")
                .on_toggle(move |val| {
                    Message::PaneEvent(
                        pane,
                        Event::TpoKindChanged(KlineChartKind::Tpo {
                            show_candles: val,
                            show_letters: sl,
                            show_ib: sib,
                            show_va: sva,
                            show_poc: spoc,
                            show_single_prints: ssp,
                            tick_step: st,
                            period: cp,
                            clusters: cl1.clone(),
                            split_sessions: sp1.clone(),
                            color_scheme: c_scheme,
                            ib_color: c_ib,
                            poc_color: c_poc,
                            single_prints_color: c_sp,
                        }),
                    )
                });

            let cl2 = cur_clusters.clone();
            let sp2 = cur_split_sessions.clone();
            let c_letters = checkbox(sl)
                .label("Show Bracket Letters")
                .on_toggle(move |val| {
                    Message::PaneEvent(
                        pane,
                        Event::TpoKindChanged(KlineChartKind::Tpo {
                            show_candles: sc,
                            show_letters: val,
                            show_ib: sib,
                            show_va: sva,
                            show_poc: spoc,
                            show_single_prints: ssp,
                            tick_step: st,
                            period: cp,
                            clusters: cl2.clone(),
                            split_sessions: sp2.clone(),
                            color_scheme: c_scheme,
                            ib_color: c_ib,
                            poc_color: c_poc,
                            single_prints_color: c_sp,
                        }),
                    )
                });

            let cl3 = cur_clusters.clone();
            let sp3 = cur_split_sessions.clone();
            let c_poc_box = checkbox(spoc)
                .label("Show POC (Point of Control)")
                .on_toggle(move |val| {
                    Message::PaneEvent(
                        pane,
                        Event::TpoKindChanged(KlineChartKind::Tpo {
                            show_candles: sc,
                            show_letters: sl,
                            show_ib: sib,
                            show_va: sva,
                            show_poc: val,
                            show_single_prints: ssp,
                            tick_step: st,
                            period: cp,
                            clusters: cl3.clone(),
                            split_sessions: sp3.clone(),
                            color_scheme: c_scheme,
                            ib_color: c_ib,
                            poc_color: c_poc,
                            single_prints_color: c_sp,
                        }),
                    )
                });

            let cl4 = cur_clusters.clone();
            let sp4 = cur_split_sessions.clone();
            let c_va = checkbox(sva)
                .label("Show Value Area (70% CBOT)")
                .on_toggle(move |val| {
                    Message::PaneEvent(
                        pane,
                        Event::TpoKindChanged(KlineChartKind::Tpo {
                            show_candles: sc,
                            show_letters: sl,
                            show_ib: sib,
                            show_va: val,
                            show_poc: spoc,
                            show_single_prints: ssp,
                            tick_step: st,
                            period: cp,
                            clusters: cl4.clone(),
                            split_sessions: sp4.clone(),
                            color_scheme: c_scheme,
                            ib_color: c_ib,
                            poc_color: c_poc,
                            single_prints_color: c_sp,
                        }),
                    )
                });

            let cl5 = cur_clusters.clone();
            let sp5 = cur_split_sessions.clone();
            let c_ib_box = checkbox(sib)
                .label("Show Initial Balance (IB)")
                .on_toggle(move |val| {
                    Message::PaneEvent(
                        pane,
                        Event::TpoKindChanged(KlineChartKind::Tpo {
                            show_candles: sc,
                            show_letters: sl,
                            show_ib: val,
                            show_va: sva,
                            show_poc: spoc,
                            show_single_prints: ssp,
                            tick_step: st,
                            period: cp,
                            clusters: cl5.clone(),
                            split_sessions: sp5.clone(),
                            color_scheme: c_scheme,
                            ib_color: c_ib,
                            poc_color: c_poc,
                            single_prints_color: c_sp,
                        }),
                    )
                });

            let cl6 = cur_clusters.clone();
            let sp6 = cur_split_sessions.clone();
            let c_sp_box =
                checkbox(ssp)
                    .label("Show Single Prints & Tails")
                    .on_toggle(move |val| {
                        Message::PaneEvent(
                            pane,
                            Event::TpoKindChanged(KlineChartKind::Tpo {
                                show_candles: sc,
                                show_letters: sl,
                                show_ib: sib,
                                show_va: sva,
                                show_poc: spoc,
                                show_single_prints: val,
                                tick_step: st,
                                period: cp,
                                clusters: cl6.clone(),
                                split_sessions: sp6.clone(),
                                color_scheme: c_scheme,
                                ib_color: c_ib,
                                poc_color: c_poc,
                                single_prints_color: c_sp,
                            }),
                        )
                    });

            let cl7 = cur_clusters.clone();
            let sp7 = cur_split_sessions.clone();
            let step_picklist = pick_list(
                data::chart::kline::TpoTickStep::ALL,
                Some(st),
                move |new_step| {
                    Message::PaneEvent(
                        pane,
                        Event::TpoKindChanged(KlineChartKind::Tpo {
                            show_candles: sc,
                            show_letters: sl,
                            show_ib: sib,
                            show_va: sva,
                            show_poc: spoc,
                            show_single_prints: ssp,
                            tick_step: new_step,
                            period: cp,
                            clusters: cl7.clone(),
                            split_sessions: sp7.clone(),
                            color_scheme: c_scheme,
                            ib_color: c_ib,
                            poc_color: c_poc,
                            single_prints_color: c_sp,
                        }),
                    )
                },
            );

            let step_row = row![text("Tick Step:").width(Length::Fill), step_picklist,]
                .align_y(Alignment::Center)
                .spacing(8);

            let cl8 = cur_clusters.clone();
            let sp8 = cur_split_sessions.clone();
            let period_picklist = pick_list(
                data::chart::tpo::SessionPeriod::ALL,
                Some(cp),
                move |new_period| {
                    Message::PaneEvent(
                        pane,
                        Event::TpoKindChanged(KlineChartKind::Tpo {
                            show_candles: sc,
                            show_letters: sl,
                            show_ib: sib,
                            show_va: sva,
                            show_poc: spoc,
                            show_single_prints: ssp,
                            tick_step: st,
                            period: new_period,
                            clusters: cl8.clone(),
                            split_sessions: sp8.clone(),
                            color_scheme: c_scheme,
                            ib_color: c_ib,
                            poc_color: c_poc,
                            single_prints_color: c_sp,
                        }),
                    )
                },
            );
            let period_row: Element<'a, Message> = row![
                text("Aggregation Period:").width(Length::Fill),
                period_picklist,
            ]
            .align_y(Alignment::Center)
            .spacing(8)
            .into();

            let clusters_row =
                row![text(format!("Clusters: {} active", cur_clusters.len())).width(Length::Fill),]
                    .align_y(Alignment::Center)
                    .spacing(8);

            let cl9 = cur_clusters.clone();
            let sp9 = cur_split_sessions.clone();
            let available_schemes = [
                data::chart::kline::TpoColorScheme::Classic,
                data::chart::kline::TpoColorScheme::Theme,
                data::chart::kline::TpoColorScheme::Cyan,
                data::chart::kline::TpoColorScheme::Emerald,
                data::chart::kline::TpoColorScheme::Amber,
                data::chart::kline::TpoColorScheme::Purple,
                data::chart::kline::TpoColorScheme::Red,
                data::chart::kline::TpoColorScheme::Blue,
                data::chart::kline::TpoColorScheme::Monochrome,
                match c_scheme {
                    data::chart::kline::TpoColorScheme::Custom(rgb) => {
                        data::chart::kline::TpoColorScheme::Custom(rgb)
                    }
                    _ => data::chart::kline::TpoColorScheme::Custom([32, 164, 243]),
                },
            ];

            let scheme_picklist = pick_list(available_schemes, Some(c_scheme), move |new_scheme| {
                Message::PaneEvent(
                    pane,
                    Event::TpoKindChanged(KlineChartKind::Tpo {
                        show_candles: sc,
                        show_letters: sl,
                        show_ib: sib,
                        show_va: sva,
                        show_poc: spoc,
                        show_single_prints: ssp,
                        tick_step: st,
                        period: cp,
                        clusters: cl9.clone(),
                        split_sessions: sp9.clone(),
                        color_scheme: new_scheme,
                        ib_color: c_ib,
                        poc_color: c_poc,
                        single_prints_color: c_sp,
                    }),
                )
            });

            let scheme_row = row![text("Color Scheme:").width(Length::Fill), scheme_picklist,]
                .align_y(Alignment::Center)
                .spacing(8);

            let custom_rgb_rows: Option<Element<'a, Message>> =
                if let data::chart::kline::TpoColorScheme::Custom([r, g, b]) = c_scheme {
                    let cl_r = cur_clusters.clone();
                    let sp_r = cur_split_sessions.clone();
                    let r_slider = slider(0u8..=255u8, r, move |new_r| {
                        Message::PaneEvent(
                            pane,
                            Event::TpoKindChanged(KlineChartKind::Tpo {
                                show_candles: sc,
                                show_letters: sl,
                                show_ib: sib,
                                show_va: sva,
                                show_poc: spoc,
                                show_single_prints: ssp,
                                tick_step: st,
                                period: cp,
                                clusters: cl_r.clone(),
                                split_sessions: sp_r.clone(),
                                color_scheme: data::chart::kline::TpoColorScheme::Custom([
                                    new_r, g, b,
                                ]),
                                ib_color: c_ib,
                                poc_color: c_poc,
                                single_prints_color: c_sp,
                            }),
                        )
                    });

                    let cl_g = cur_clusters.clone();
                    let sp_g = cur_split_sessions.clone();
                    let g_slider = slider(0u8..=255u8, g, move |new_g| {
                        Message::PaneEvent(
                            pane,
                            Event::TpoKindChanged(KlineChartKind::Tpo {
                                show_candles: sc,
                                show_letters: sl,
                                show_ib: sib,
                                show_va: sva,
                                show_poc: spoc,
                                show_single_prints: ssp,
                                tick_step: st,
                                period: cp,
                                clusters: cl_g.clone(),
                                split_sessions: sp_g.clone(),
                                color_scheme: data::chart::kline::TpoColorScheme::Custom([
                                    r, new_g, b,
                                ]),
                                ib_color: c_ib,
                                poc_color: c_poc,
                                single_prints_color: c_sp,
                            }),
                        )
                    });

                    let cl_b = cur_clusters.clone();
                    let sp_b = cur_split_sessions.clone();
                    let b_slider = slider(0u8..=255u8, b, move |new_b| {
                        Message::PaneEvent(
                            pane,
                            Event::TpoKindChanged(KlineChartKind::Tpo {
                                show_candles: sc,
                                show_letters: sl,
                                show_ib: sib,
                                show_va: sva,
                                show_poc: spoc,
                                show_single_prints: ssp,
                                tick_step: st,
                                period: cp,
                                clusters: cl_b.clone(),
                                split_sessions: sp_b.clone(),
                                color_scheme: data::chart::kline::TpoColorScheme::Custom([
                                    r, g, new_b,
                                ]),
                                ib_color: c_ib,
                                poc_color: c_poc,
                                single_prints_color: c_sp,
                            }),
                        )
                    });

                    Some(
                        column![
                            row![
                                text("Red:").width(Length::Fixed(50.0)),
                                r_slider,
                                text(format!("{r}")).width(Length::Fixed(35.0)),
                            ]
                            .align_y(Alignment::Center)
                            .spacing(8),
                            row![
                                text("Green:").width(Length::Fixed(50.0)),
                                g_slider,
                                text(format!("{g}")).width(Length::Fixed(35.0)),
                            ]
                            .align_y(Alignment::Center)
                            .spacing(8),
                            row![
                                text("Blue:").width(Length::Fixed(50.0)),
                                b_slider,
                                text(format!("{b}")).width(Length::Fixed(35.0)),
                            ]
                            .align_y(Alignment::Center)
                            .spacing(8),
                        ]
                        .spacing(6)
                        .into(),
                    )
                } else {
                    None
                };

            let cl_poc = cur_clusters.clone();
            let sp_poc = cur_split_sessions.clone();
            let poc_color_ui = tpo_element_color_picker("POC Color:", c_poc, move |new_c| {
                Message::PaneEvent(
                    pane,
                    Event::TpoKindChanged(KlineChartKind::Tpo {
                        show_candles: sc,
                        show_letters: sl,
                        show_ib: sib,
                        show_va: sva,
                        show_poc: spoc,
                        show_single_prints: ssp,
                        tick_step: st,
                        period: cp,
                        clusters: cl_poc.clone(),
                        split_sessions: sp_poc.clone(),
                        color_scheme: c_scheme,
                        ib_color: c_ib,
                        poc_color: new_c,
                        single_prints_color: c_sp,
                    }),
                )
            });

            let cl_ib = cur_clusters.clone();
            let sp_ib = cur_split_sessions.clone();
            let ib_color_ui = tpo_element_color_picker("IB Color:", c_ib, move |new_c| {
                Message::PaneEvent(
                    pane,
                    Event::TpoKindChanged(KlineChartKind::Tpo {
                        show_candles: sc,
                        show_letters: sl,
                        show_ib: sib,
                        show_va: sva,
                        show_poc: spoc,
                        show_single_prints: ssp,
                        tick_step: st,
                        period: cp,
                        clusters: cl_ib.clone(),
                        split_sessions: sp_ib.clone(),
                        color_scheme: c_scheme,
                        ib_color: new_c,
                        poc_color: c_poc,
                        single_prints_color: c_sp,
                    }),
                )
            });

            let cl_sp = cur_clusters.clone();
            let sp_sp = cur_split_sessions.clone();
            let sp_color_ui =
                tpo_element_color_picker("Single Prints Color:", c_sp, move |new_c| {
                    Message::PaneEvent(
                        pane,
                        Event::TpoKindChanged(KlineChartKind::Tpo {
                            show_candles: sc,
                            show_letters: sl,
                            show_ib: sib,
                            show_va: sva,
                            show_poc: spoc,
                            show_single_prints: ssp,
                            tick_step: st,
                            period: cp,
                            clusters: cl_sp.clone(),
                            split_sessions: sp_sp.clone(),
                            color_scheme: c_scheme,
                            ib_color: c_ib,
                            poc_color: c_poc,
                            single_prints_color: new_c,
                        }),
                    )
                });

            const TPO_CATS: &[SettingsCategory] = &[
                SettingsCategory::General,
                SettingsCategory::Colors,
                SettingsCategory::Drawings,
                SettingsCategory::Indicators,
            ];
            let active_category = if TPO_CATS.contains(&selected_category) {
                selected_category
            } else {
                SettingsCategory::General
            };

            let content: Element<'a, Message> = match active_category {
                SettingsCategory::General => {
                    column![
                        period_row,
                        step_row,
                        clusters_row,
                        c_candles,
                        c_letters,
                        c_va,
                        c_poc_box,
                        c_ib_box,
                        c_sp_box,
                    ]
                    .spacing(10)
                    .into()
                }
                SettingsCategory::Colors => {
                    let mut col = column![scheme_row].spacing(10);
                    if let Some(custom_rgb) = custom_rgb_rows {
                        col = col.push(custom_rgb);
                    }
                    if spoc {
                        col = col.push(poc_color_ui);
                    }
                    if sib {
                        col = col.push(ib_color_ui);
                    }
                    if ssp {
                        col = col.push(sp_color_ui);
                    }
                    col.into()
                }
                SettingsCategory::Drawings => drawing_tools_section(cfg, pane),
                SettingsCategory::Indicators => {
                    indicator_settings_section(cfg, pane, indicators, expanded_indicator)
                        .unwrap_or_else(|| {
                            container(text("No configurable indicators enabled (Position Flow, Rolling VWAP, Liquidation Heatmap, Depth Imbalance).").size(13))
                                .padding(8)
                                .into()
                        })
                }
                _ => drawing_tools_section(cfg, pane),
            };

            settings_modal_layout(
                pane,
                TPO_CATS,
                selected_category,
                content,
                Some(sync_all_button(pane, VisualConfig::Kline(cfg))),
            )
        }
        KlineChartKind::Footprint {
            clusters,
            scaling,
            studies,
            show_bottom_volume,
            aggregate,
            aggregate_exchanges,
            history_lookback_days,
        } => {
            let cluster_picklist =
                pick_list(ClusterKind::ALL, Some(clusters), move |new_cluster_kind| {
                    Message::PaneEvent(pane, Event::ClusterKindSelected(new_cluster_kind))
                });

            let scaling = {
                let picklist = pick_list(
                    data::chart::kline::ClusterScaling::ALL,
                    Some(scaling),
                    move |new_scaling| {
                        Message::PaneEvent(pane, Event::ClusterScalingSelected(new_scaling))
                    },
                );

                if let data::chart::kline::ClusterScaling::Hybrid { weight } = scaling {
                    let hybrid_slider = slider(0.0..=1.0, *weight, move |new_weight| {
                        Message::PaneEvent(
                            pane,
                            Event::ClusterScalingSelected(
                                data::chart::kline::ClusterScaling::Hybrid { weight: new_weight },
                            ),
                        )
                    })
                    .step(0.05_f32);

                    column![
                        picklist,
                        hybrid_slider,
                        text("Blend visible-range and per-candle scaling"),
                    ]
                    .spacing(8)
                } else {
                    column![picklist].spacing(8)
                }
            };

            let effective_days = history_lookback_days
                .unwrap_or_else(exchange::fetcher::trade_history_lookback_days);
            let input_widget = text_input("30", history_lookback_input)
                .on_input(move |val| {
                    Message::PaneEvent(pane, Event::FootprintHistoryLookbackInput(val))
                })
                .width(Length::Fixed(80.0))
                .padding([4, 8]);

            let preset_buttons = row![
                button(text("30d").size(12))
                    .style(move |theme, status| style::button::modifier(
                        theme,
                        status,
                        effective_days == 30
                    ))
                    .on_press(Message::PaneEvent(
                        pane,
                        Event::FootprintHistoryLookbackSet(30)
                    )),
                button(text("90d").size(12))
                    .style(move |theme, status| style::button::modifier(
                        theme,
                        status,
                        effective_days == 90
                    ))
                    .on_press(Message::PaneEvent(
                        pane,
                        Event::FootprintHistoryLookbackSet(90)
                    )),
                button(text("180d").size(12))
                    .style(move |theme, status| style::button::modifier(
                        theme,
                        status,
                        effective_days == 180
                    ))
                    .on_press(Message::PaneEvent(
                        pane,
                        Event::FootprintHistoryLookbackSet(180)
                    )),
                button(text("365d").size(12))
                    .style(move |theme, status| style::button::modifier(
                        theme,
                        status,
                        effective_days == 365
                    ))
                    .on_press(Message::PaneEvent(
                        pane,
                        Event::FootprintHistoryLookbackSet(365)
                    )),
            ]
            .spacing(6)
            .align_y(Alignment::Center);

            let lookback_section = column![
                row![
                    text("Trade History Lookback").size(14),
                    tooltip(
                        button("i").style(style::button::info),
                        Some("Number of days of trade history to fetch and cache for this footprint chart."),
                        TooltipPosition::Top,
                    ),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
                row![input_widget, text("days").size(13), preset_buttons,]
                    .spacing(8)
                    .align_y(Alignment::Center),
                text(format!("Active depth: {} days", effective_days)).size(12),
            ]
            .spacing(8);

            let is_agg = *aggregate;
            let agg_toggler =
                toggler(is_agg)
                    .label("Aggregate All Exchanges")
                    .on_toggle(move |val| {
                        Message::PaneEvent(pane, Event::FootprintAggregateToggled(val))
                    });

            let mut agg_col = column![agg_toggler].spacing(8);

            if is_agg {
                let mut ex_col = column![].spacing(6);
                for (ex, label) in [
                    (Exchange::BinanceLinear, "Binance Linear"),
                    (Exchange::BybitLinear, "Bybit Linear"),
                    (Exchange::OkexLinear, "OKX Linear"),
                    (Exchange::HyperliquidLinear, "Hyperliquid Linear"),
                ] {
                    let checked = aggregate_exchanges.contains(&ex);
                    let cb = checkbox(checked).label(label).on_toggle(move |val| {
                        Message::PaneEvent(pane, Event::FootprintAggregateExchangeToggled(ex, val))
                    });
                    ex_col = ex_col.push(cb);
                }
                agg_col = agg_col.push(container(ex_col).padding(iced::padding::left(16)));
            }

            let aggregation_section = column![text("Aggregation").size(14), agg_col,].spacing(8);

            let study_cfg = study_config.view(studies, basis).map(move |msg| {
                Message::PaneEvent(
                    pane,
                    Event::StudyConfigurator(study::StudyMessage::Footprint(msg)),
                )
            });

            let show_bottom_vol = *show_bottom_volume;
            let bottom_volume_checkbox = checkbox(show_bottom_vol)
                .label("Show Bottom Volume")
                .on_toggle(move |val| {
                    Message::PaneEvent(pane, Event::FootprintShowBottomVolumeToggled(val))
                });

            let has_volume = indicators.contains(&KlineIndicator::Volume);
            let volume_panel_checkbox =
                checkbox(has_volume)
                    .label("Show Volume Panel")
                    .on_toggle(move |_| {
                        Message::PaneEvent(
                            pane,
                            Event::ToggleIndicator(UiIndicator::Kline(KlineIndicator::Volume)),
                        )
                    });

            const FOOTPRINT_CATS: &[SettingsCategory] = &[
                SettingsCategory::General,
                SettingsCategory::Aggregation,
                SettingsCategory::Studies,
                SettingsCategory::Drawings,
                SettingsCategory::Indicators,
            ];
            let active_category = if FOOTPRINT_CATS.contains(&selected_category) {
                selected_category
            } else {
                SettingsCategory::General
            };

            let content: Element<'a, Message> = match active_category {
                SettingsCategory::General => {
                    column![
                        column![text("Cluster type").size(14), cluster_picklist].spacing(8),
                        column![text("Cluster scaling").size(14), scaling].spacing(8),
                        lookback_section,
                    ]
                    .spacing(12)
                    .into()
                }
                SettingsCategory::Aggregation => aggregation_section.into(),
                SettingsCategory::Studies => {
                    column![
                        column![text("Studies").size(14), study_cfg].spacing(8),
                        column![
                            text("Panels & Overlays").size(14),
                            bottom_volume_checkbox,
                            volume_panel_checkbox,
                        ]
                        .spacing(8),
                    ]
                    .spacing(12)
                    .into()
                }
                SettingsCategory::Drawings => drawing_tools_section(cfg, pane),
                SettingsCategory::Indicators => {
                    indicator_settings_section(cfg, pane, indicators, expanded_indicator)
                        .unwrap_or_else(|| {
                            container(text("No configurable indicators enabled (Position Flow, Rolling VWAP, Liquidation Heatmap, Depth Imbalance).").size(13))
                                .padding(8)
                                .into()
                        })
                }
                _ => drawing_tools_section(cfg, pane),
            };

            settings_modal_layout(
                pane,
                FOOTPRINT_CATS,
                selected_category,
                content,
                Some(sync_all_button(pane, VisualConfig::Kline(cfg))),
            )
        }
    }
}

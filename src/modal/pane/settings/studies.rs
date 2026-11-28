use crate::{
    split_column,
    style::{self, Icon, icon_text},
};
use data::chart::heatmap::{CLEANUP_THRESHOLD, HeatmapStudy, ProfileKind};
use data::chart::kline::FootprintStudy;
use iced::{
    Alignment, Element, Length, padding,
    widget::{
        button, checkbox, column, container, pick_list, row, slider, space, text, text_input,
    },
};

#[derive(Debug, Clone, Copy)]
pub enum StudyMessage {
    Footprint(Message<FootprintStudy>),
    Heatmap(Message<HeatmapStudy>),
}

pub trait Study: Sized + Copy + 'static {
    fn is_same_type(&self, other: &Self) -> bool;
    fn all() -> Vec<Self>;
    fn view_config<'a>(
        &self,
        basis: data::chart::Basis,
        on_change: impl Fn(Self) -> Message<Self> + Copy + 'a,
    ) -> Element<'a, Message<Self>>;
    fn create_next(_active_studies: &[Self]) -> Option<Self> {
        None
    }
    fn can_remove(&self) -> bool {
        false
    }
}

impl Study for FootprintStudy {
    fn is_same_type(&self, other: &Self) -> bool {
        FootprintStudy::is_same_type(self, other)
    }

    fn all() -> Vec<Self> {
        FootprintStudy::ALL.to_vec()
    }

    fn create_next(active_studies: &[Self]) -> Option<Self> {
        let mut max_id = 4u8;
        for s in active_studies {
            if let FootprintStudy::ClusterSearch { id, .. } = s {
                max_id = max_id.max(*id);
            }
        }
        let next_id = max_id.saturating_add(1);
        Some(FootprintStudy::ClusterSearch {
            id: next_id,
            min_volume: 1000.0,
            min_delta: 500.0,
            side: data::chart::kline::ClusterSearchSide::Both,
            style: data::chart::kline::HighlightStyle::Concentric,
            color: data::chart::kline::HighlightColor::Amber,
        })
    }

    fn can_remove(&self) -> bool {
        if let FootprintStudy::ClusterSearch { id, .. } = self {
            *id > 4
        } else {
            false
        }
    }

    fn view_config<'a>(
        &self,
        _basis: data::chart::Basis,
        on_change: impl Fn(Self) -> Message<Self> + Copy + 'a,
    ) -> Element<'a, Message<Self>> {
        match *self {
            FootprintStudy::NPoC { lookback } => {
                let slider_ui = slider(10.0..=400.0, lookback as f32, move |new_value| {
                    on_change(FootprintStudy::NPoC {
                        lookback: new_value as usize,
                    })
                })
                .step(10.0_f32);

                column![text(format!("Lookback: {lookback} datapoints")), slider_ui]
                    .padding(8)
                    .spacing(4)
                    .into()
            }
            FootprintStudy::BigTrades {
                min_usd,
                min_radius,
                max_radius,
                scale,
                opacity,
            } => {
                let min_usd_str = if min_usd >= 1_000_000.0 {
                    format!("${:.1}M", min_usd / 1_000_000.0)
                } else {
                    format!("${:.0}k", min_usd / 1_000.0)
                };

                let usd_slider = slider(10_000.0..=2_000_000.0, min_usd as f32, move |val| {
                    on_change(FootprintStudy::BigTrades {
                        min_usd: val as f64,
                        min_radius,
                        max_radius,
                        scale,
                        opacity,
                    })
                })
                .step(10_000.0_f32);

                let radius_slider = slider(10.0..=50.0, max_radius, move |val| {
                    on_change(FootprintStudy::BigTrades {
                        min_usd,
                        min_radius,
                        max_radius: val,
                        scale,
                        opacity,
                    })
                })
                .step(2.0_f32);

                let opacity_slider = slider(0.1..=1.0, opacity, move |val| {
                    on_change(FootprintStudy::BigTrades {
                        min_usd,
                        min_radius,
                        max_radius,
                        scale,
                        opacity: val,
                    })
                })
                .step(0.05_f32);

                column![
                    row![
                        text("Min Trade USD:").width(Length::Fill),
                        text(min_usd_str).size(13)
                    ]
                    .align_y(Alignment::Center),
                    usd_slider,
                    row![
                        text("Max Bubble Radius:").width(Length::Fill),
                        text(format!("{:.0}px", max_radius)).size(13)
                    ]
                    .align_y(Alignment::Center),
                    radius_slider,
                    row![
                        text("Opacity:").width(Length::Fill),
                        text(format!("{:.0}%", opacity * 100.0)).size(13)
                    ]
                    .align_y(Alignment::Center),
                    opacity_slider,
                ]
                .padding(8)
                .spacing(6)
                .into()
            }
            FootprintStudy::Imbalance {
                threshold,
                color_scale,
                ignore_zeros,
            } => {
                let qty_threshold = {
                    let info_text = text(format!("Ask:Bid threshold: {threshold}%"));

                    let threshold_slider =
                        slider(100.0..=800.0, threshold as f32, move |new_value| {
                            on_change(FootprintStudy::Imbalance {
                                threshold: new_value as usize,
                                color_scale,
                                ignore_zeros,
                            })
                        })
                        .step(25.0_f32);

                    column![info_text, threshold_slider,].padding(8).spacing(4)
                };

                let color_scaling = {
                    let color_scale_enabled = color_scale.is_some();
                    let color_scale_value = color_scale.unwrap_or(100);

                    let color_scale_checkbox = checkbox(color_scale_enabled)
                        .label("Dynamic color scaling")
                        .on_toggle(move |is_enabled| {
                            on_change(FootprintStudy::Imbalance {
                                threshold,
                                color_scale: if is_enabled {
                                    Some(color_scale_value)
                                } else {
                                    None
                                },
                                ignore_zeros,
                            })
                        });

                    if color_scale_enabled {
                        let scaling_slider = column![
                            text(format!("Opaque color at: {color_scale_value}x")),
                            slider(50.0..=2000.0, color_scale_value as f32, move |new_value| {
                                on_change(FootprintStudy::Imbalance {
                                    threshold,
                                    color_scale: Some(new_value as usize),
                                    ignore_zeros,
                                })
                            })
                            .step(50.0_f32)
                        ]
                        .spacing(2);

                        column![color_scale_checkbox, scaling_slider]
                            .padding(8)
                            .spacing(8)
                    } else {
                        column![color_scale_checkbox].padding(8)
                    }
                };

                let ignore_zeros_checkbox = {
                    let cbox =
                        checkbox(ignore_zeros)
                            .label("Ignore zeros")
                            .on_toggle(move |is_checked| {
                                on_change(FootprintStudy::Imbalance {
                                    threshold,
                                    color_scale,
                                    ignore_zeros: is_checked,
                                })
                            });

                    column![cbox].padding(8).spacing(4)
                };

                split_column![qty_threshold, color_scaling, ignore_zeros_checkbox]
                    .padding(4)
                    .into()
            }
            FootprintStudy::ClusterSearch {
                id,
                min_volume,
                min_delta,
                side,
                style,
                color,
            } => {
                let vol_slider = {
                    let max_slider_vol = (50000.0_f32).max(min_volume * 1.5).max(5000.0);
                    let vol_str = if min_volume == 0.0 {
                        String::new()
                    } else if min_volume.fract() == 0.0 {
                        format!("{:.0}", min_volume)
                    } else {
                        format!("{:.2}", min_volume)
                    };
                    let input = text_input("0", &vol_str)
                        .width(iced::Length::Fixed(85.0))
                        .padding(4)
                        .style(|theme, status| {
                            crate::style::validated_text_input(theme, status, true)
                        })
                        .on_input(move |s| {
                            let val = s.trim().parse::<f32>().unwrap_or(0.0).max(0.0);
                            on_change(FootprintStudy::ClusterSearch {
                                id,
                                min_volume: val,
                                min_delta,
                                side,
                                style,
                                color,
                            })
                        });
                    let s = slider(0.0_f32..=max_slider_vol, min_volume, move |v| {
                        on_change(FootprintStudy::ClusterSearch {
                            id,
                            min_volume: v,
                            min_delta,
                            side,
                            style,
                            color,
                        })
                    })
                    .step(25.0_f32);
                    column![
                        row![text("Min Volume:").width(iced::Length::Fill), input]
                            .align_y(iced::Alignment::Center)
                            .spacing(4),
                        s
                    ]
                    .padding(8)
                    .spacing(4)
                };

                let delta_slider = {
                    let max_slider_delta = (25000.0_f32).max(min_delta * 1.5).max(2500.0);
                    let delta_str = if min_delta == 0.0 {
                        String::new()
                    } else if min_delta.fract() == 0.0 {
                        format!("{:.0}", min_delta)
                    } else {
                        format!("{:.2}", min_delta)
                    };
                    let input = text_input("0", &delta_str)
                        .width(iced::Length::Fixed(85.0))
                        .padding(4)
                        .style(|theme, status| {
                            crate::style::validated_text_input(theme, status, true)
                        })
                        .on_input(move |s| {
                            let val = s.trim().parse::<f32>().unwrap_or(0.0).max(0.0);
                            on_change(FootprintStudy::ClusterSearch {
                                id,
                                min_volume,
                                min_delta: val,
                                side,
                                style,
                                color,
                            })
                        });
                    let s = slider(0.0_f32..=max_slider_delta, min_delta, move |v| {
                        on_change(FootprintStudy::ClusterSearch {
                            id,
                            min_volume,
                            min_delta: v,
                            side,
                            style,
                            color,
                        })
                    })
                    .step(25.0_f32);
                    column![
                        row![text("Min |Delta|:").width(iced::Length::Fill), input]
                            .align_y(iced::Alignment::Center)
                            .spacing(4),
                        s
                    ]
                    .padding(8)
                    .spacing(4)
                };

                let side_picks = pick_list(
                    data::chart::kline::ClusterSearchSide::ALL,
                    Some(side),
                    move |new_side| {
                        on_change(FootprintStudy::ClusterSearch {
                            id,
                            min_volume,
                            min_delta,
                            side: new_side,
                            style,
                            color,
                        })
                    },
                );

                let side_row = row![text("Side:").width(iced::Length::Fill), side_picks,]
                    .align_y(iced::Alignment::Center)
                    .spacing(8)
                    .padding(8);

                let style_picks = pick_list(
                    data::chart::kline::HighlightStyle::ALL,
                    Some(style),
                    move |new_style| {
                        on_change(FootprintStudy::ClusterSearch {
                            id,
                            min_volume,
                            min_delta,
                            side,
                            style: new_style,
                            color,
                        })
                    },
                );

                let style_row = row![text("Style:").width(iced::Length::Fill), style_picks,]
                    .align_y(iced::Alignment::Center)
                    .spacing(8)
                    .padding(8);

                let available_colors = [
                    data::chart::kline::HighlightColor::Amber,
                    data::chart::kline::HighlightColor::Cyan,
                    data::chart::kline::HighlightColor::Magenta,
                    data::chart::kline::HighlightColor::Green,
                    data::chart::kline::HighlightColor::Red,
                    data::chart::kline::HighlightColor::White,
                    data::chart::kline::HighlightColor::Purple,
                    data::chart::kline::HighlightColor::Orange,
                    match color {
                        data::chart::kline::HighlightColor::Custom(rgb) => {
                            data::chart::kline::HighlightColor::Custom(rgb)
                        }
                        _ => data::chart::kline::HighlightColor::Custom([255, 180, 0]),
                    },
                ];

                let color_picks = pick_list(available_colors, Some(color), move |new_color| {
                    on_change(FootprintStudy::ClusterSearch {
                        id,
                        min_volume,
                        min_delta,
                        side,
                        style,
                        color: new_color,
                    })
                });

                let color_row = row![text("Color:").width(iced::Length::Fill), color_picks,]
                    .align_y(iced::Alignment::Center)
                    .spacing(8)
                    .padding(8);

                let rgb_section: Option<Element<'a, Message<Self>>> =
                    if let data::chart::kline::HighlightColor::Custom([r, g, b]) = color {
                        let preview = container(space::horizontal().height(16))
                            .width(iced::Length::Fill)
                            .style(move |_theme| container::Style {
                                background: Some(iced::Color::from_rgb8(r, g, b).into()),
                                border: iced::Border {
                                    color: iced::Color::from_rgba(1.0, 1.0, 1.0, 0.25),
                                    width: 1.0,
                                    radius: 4.0.into(),
                                },
                                ..Default::default()
                            });

                        let r_input = text_input("0", &format!("{r}"))
                            .width(iced::Length::Fixed(50.0))
                            .padding(3)
                            .style(|theme, status| {
                                crate::style::validated_text_input(theme, status, true)
                            })
                            .on_input(move |s| {
                                let val = s.trim().parse::<u16>().unwrap_or(0).min(255) as u8;
                                on_change(FootprintStudy::ClusterSearch {
                                    id,
                                    min_volume,
                                    min_delta,
                                    side,
                                    style,
                                    color: data::chart::kline::HighlightColor::Custom([val, g, b]),
                                })
                            });
                        let r_slider = slider(0u8..=255u8, r, move |new_r| {
                            on_change(FootprintStudy::ClusterSearch {
                                id,
                                min_volume,
                                min_delta,
                                side,
                                style,
                                color: data::chart::kline::HighlightColor::Custom([new_r, g, b]),
                            })
                        });
                        let r_row = row![
                            text("R:").width(iced::Length::Fixed(20.0)),
                            r_slider,
                            r_input
                        ]
                        .align_y(iced::Alignment::Center)
                        .spacing(6);

                        let g_input = text_input("0", &format!("{g}"))
                            .width(iced::Length::Fixed(50.0))
                            .padding(3)
                            .style(|theme, status| {
                                crate::style::validated_text_input(theme, status, true)
                            })
                            .on_input(move |s| {
                                let val = s.trim().parse::<u16>().unwrap_or(0).min(255) as u8;
                                on_change(FootprintStudy::ClusterSearch {
                                    id,
                                    min_volume,
                                    min_delta,
                                    side,
                                    style,
                                    color: data::chart::kline::HighlightColor::Custom([r, val, b]),
                                })
                            });
                        let g_slider = slider(0u8..=255u8, g, move |new_g| {
                            on_change(FootprintStudy::ClusterSearch {
                                id,
                                min_volume,
                                min_delta,
                                side,
                                style,
                                color: data::chart::kline::HighlightColor::Custom([r, new_g, b]),
                            })
                        });
                        let g_row = row![
                            text("G:").width(iced::Length::Fixed(20.0)),
                            g_slider,
                            g_input
                        ]
                        .align_y(iced::Alignment::Center)
                        .spacing(6);

                        let b_input = text_input("0", &format!("{b}"))
                            .width(iced::Length::Fixed(50.0))
                            .padding(3)
                            .style(|theme, status| {
                                crate::style::validated_text_input(theme, status, true)
                            })
                            .on_input(move |s| {
                                let val = s.trim().parse::<u16>().unwrap_or(0).min(255) as u8;
                                on_change(FootprintStudy::ClusterSearch {
                                    id,
                                    min_volume,
                                    min_delta,
                                    side,
                                    style,
                                    color: data::chart::kline::HighlightColor::Custom([r, g, val]),
                                })
                            });
                        let b_slider = slider(0u8..=255u8, b, move |new_b| {
                            on_change(FootprintStudy::ClusterSearch {
                                id,
                                min_volume,
                                min_delta,
                                side,
                                style,
                                color: data::chart::kline::HighlightColor::Custom([r, g, new_b]),
                            })
                        });
                        let b_row = row![
                            text("B:").width(iced::Length::Fixed(20.0)),
                            b_slider,
                            b_input
                        ]
                        .align_y(iced::Alignment::Center)
                        .spacing(6);

                        Some(
                            column![preview, r_row, g_row, b_row]
                                .padding(8)
                                .spacing(6)
                                .into(),
                        )
                    } else {
                        None
                    };

                if let Some(rgb_ui) = rgb_section {
                    split_column![
                        vol_slider,
                        delta_slider,
                        side_row,
                        style_row,
                        color_row,
                        rgb_ui
                    ]
                    .padding(4)
                    .into()
                } else {
                    split_column![vol_slider, delta_slider, side_row, style_row, color_row]
                        .padding(4)
                        .into()
                }
            }
        }
    }
}

impl Study for HeatmapStudy {
    fn is_same_type(&self, other: &Self) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }

    fn all() -> Vec<Self> {
        HeatmapStudy::ALL.to_vec()
    }

    fn view_config<'a>(
        &self,
        basis: data::chart::Basis,
        on_change: impl Fn(Self) -> Message<Self> + Copy + 'a,
    ) -> Element<'a, Message<Self>> {
        let interval_ms = match basis {
            data::chart::Basis::Time(interval) => interval.to_milliseconds(),
            data::chart::Basis::Tick(_) => {
                return iced::widget::center(text(
                    "Heatmap studies are not supported for tick-based charts",
                ))
                .into();
            }
        };

        match self {
            HeatmapStudy::VolumeProfile(kind) => match kind {
                ProfileKind::FixedWindow(datapoint_count) => {
                    let duration_secs = (*datapoint_count as u64 * interval_ms) / 1000;
                    let min_range = CLEANUP_THRESHOLD / 20;

                    let duration_text = if duration_secs < 60 {
                        format!("{} seconds", duration_secs)
                    } else {
                        let minutes = duration_secs / 60;
                        let seconds = duration_secs % 60;
                        if seconds == 0 {
                            format!("{} minutes", minutes)
                        } else {
                            format!("{}m {}s", minutes, seconds)
                        }
                    };

                    let slider = slider(
                        min_range as f32..=CLEANUP_THRESHOLD as f32,
                        *datapoint_count as f32,
                        move |new_datapoint_count| {
                            on_change(HeatmapStudy::VolumeProfile(ProfileKind::FixedWindow(
                                new_datapoint_count as usize,
                            )))
                        },
                    )
                    .step(40.0_f32);

                    let switch_kind = button(text("Switch to visible range")).on_press(on_change(
                        HeatmapStudy::VolumeProfile(ProfileKind::VisibleRange),
                    ));

                    column![
                        row![space::horizontal(), switch_kind,],
                        text(format!(
                            "Window: {} datapoints ({})",
                            datapoint_count, duration_text
                        )),
                        slider,
                    ]
                    .padding(8)
                    .spacing(4)
                    .into()
                }
                ProfileKind::VisibleRange => {
                    let switch_kind = button(text("Switch to fixed window")).on_press(on_change(
                        HeatmapStudy::VolumeProfile(ProfileKind::FixedWindow(
                            CLEANUP_THRESHOLD / 5_usize,
                        )),
                    ));

                    column![row![space::horizontal(), switch_kind,],]
                        .padding(8)
                        .spacing(4)
                        .into()
                }
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Message<S: Study> {
    CardToggled(S),
    StudyToggled(S, bool),
    StudyValueChanged(S),
    AddStudy(S),
    RemoveStudy(S),
}

pub enum Action<S: Study> {
    ToggleStudy(S, bool),
    ConfigureStudy(S),
}

pub struct Configurator<S: Study> {
    expanded_card: Option<S>,
    extra_studies: Vec<S>,
}

impl<S: Study> Default for Configurator<S> {
    fn default() -> Self {
        Self {
            expanded_card: None,
            extra_studies: Vec::new(),
        }
    }
}

impl<S: Study + ToString> Configurator<S> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update(&mut self, message: Message<S>) -> Option<Action<S>> {
        match message {
            Message::CardToggled(study) => {
                let should_collapse = self
                    .expanded_card
                    .as_ref()
                    .is_some_and(|expanded| expanded.is_same_type(&study));

                if should_collapse {
                    self.expanded_card = None;
                } else {
                    self.expanded_card = Some(study);
                }
            }
            Message::StudyToggled(study, is_checked) => {
                return Some(Action::ToggleStudy(study, is_checked));
            }
            Message::StudyValueChanged(study) => {
                return Some(Action::ConfigureStudy(study));
            }
            Message::AddStudy(study) => {
                if !self.extra_studies.iter().any(|s| s.is_same_type(&study)) {
                    self.extra_studies.push(study);
                }
                self.expanded_card = Some(study);
                return Some(Action::ToggleStudy(study, true));
            }
            Message::RemoveStudy(study) => {
                self.extra_studies.retain(|s| !s.is_same_type(&study));
                if self
                    .expanded_card
                    .as_ref()
                    .is_some_and(|expanded| expanded.is_same_type(&study))
                {
                    self.expanded_card = None;
                }
                return Some(Action::ToggleStudy(study, false));
            }
        }

        None
    }

    pub fn view<'a>(
        &self,
        active_studies: &'a [S],
        basis: data::chart::Basis,
    ) -> Element<'a, Message<S>> {
        let mut content = column![].spacing(4);

        let mut all_available = S::all();
        for extra in &self.extra_studies {
            if !all_available.iter().any(|s| s.is_same_type(extra)) {
                all_available.push(*extra);
            }
        }
        for active in active_studies {
            if !all_available.iter().any(|s| s.is_same_type(active)) {
                all_available.push(*active);
            }
        }

        for available_study in &all_available {
            content = content.push(self.create_study_row(*available_study, active_studies, basis));
        }

        if let Some(next_study) = S::create_next(&all_available) {
            let add_button = button(text("+ Add Cluster Search").size(13))
                .on_press(Message::AddStudy(next_study))
                .padding([6, 12])
                .style(|theme: &iced::Theme, status| {
                    let palette = theme.extended_palette();
                    let bg = match status {
                        iced::widget::button::Status::Hovered => {
                            Some(palette.background.weak.color.into())
                        }
                        iced::widget::button::Status::Pressed => {
                            Some(palette.background.strong.color.into())
                        }
                        _ => Some(palette.background.base.color.into()),
                    };
                    iced::widget::button::Style {
                        background: bg,
                        text_color: palette.primary.base.color,
                        border: iced::Border {
                            radius: 4.0.into(),
                            width: 1.0,
                            color: palette.background.strong.color,
                        },
                        ..Default::default()
                    }
                });

            content = content.push(
                container(add_button)
                    .padding(padding::top(4).bottom(4))
                    .center_x(iced::Length::Fill),
            );
        }

        content.into()
    }

    fn create_study_row<'a>(
        &self,
        study: S,
        active_studies: &'a [S],
        basis: data::chart::Basis,
    ) -> Element<'a, Message<S>> {
        let (is_selected, study_config) = {
            let mut is_selected = false;
            let mut study_config = None;

            for s in active_studies {
                if s.is_same_type(&study) {
                    is_selected = true;
                    study_config = Some(*s);
                    break;
                }
            }
            (is_selected, study_config)
        };

        let checkbox = checkbox(is_selected)
            .label(study_config.map_or(study.to_string(), |s| s.to_string()))
            .on_toggle(move |checked| Message::StudyToggled(study, checked));

        let mut checkbox_row = row![checkbox, space::horizontal()]
            .height(36)
            .align_y(iced::Alignment::Center)
            .padding(padding::left(8).right(4))
            .spacing(4);

        let is_expanded = self
            .expanded_card
            .as_ref()
            .is_some_and(|expanded| expanded.is_same_type(&study));

        if is_selected {
            checkbox_row = checkbox_row.push(
                button(icon_text(Icon::Cog, 12))
                    .on_press(Message::CardToggled(study))
                    .style(move |theme, status| {
                        style::button::transparent(theme, status, is_expanded)
                    }),
            );
        }

        if study.can_remove() {
            checkbox_row = checkbox_row.push(
                button(icon_text(Icon::TrashBin, 12))
                    .on_press(Message::RemoveStudy(study))
                    .style(move |theme, status| style::button::transparent(theme, status, false)),
            );
        }

        let mut column = column![checkbox_row];

        if is_expanded && let Some(config) = study_config {
            column = column.push(config.view_config(basis, Message::StudyValueChanged));
        }

        container(column).style(style::modal_container).into()
    }
}

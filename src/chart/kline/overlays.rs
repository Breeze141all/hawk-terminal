//! Crosshair tooltip and price overlays (liquidation heatmap, VWAPs).
//!
//! Split out of `chart/kline.rs` (ROADMAP #131); the code is unchanged apart from
//! `pub(super)` visibility.

use super::*;

pub(super) fn draw_crosshair_tooltip(
    data: &PlotData<KlineDataPoint>,
    ticker_info: &TickerInfo,
    frame: &mut canvas::Frame,
    palette: &Extended,
    at_interval: u64,
) {
    let kline_opt = match data {
        PlotData::TimeBased(timeseries) => timeseries
            .datapoints
            .iter()
            .find(|(time, _)| **time == at_interval)
            .map(|(_, dp)| &dp.kline)
            .or_else(|| {
                if timeseries.datapoints.is_empty() {
                    None
                } else {
                    let (last_time, dp) = timeseries.datapoints.last_key_value()?;
                    if at_interval > *last_time {
                        Some(&dp.kline)
                    } else {
                        None
                    }
                }
            }),
        PlotData::TickBased(tick_aggr) => {
            let index = (at_interval / u64::from(tick_aggr.interval.0)) as usize;
            if index < tick_aggr.datapoints.len() {
                Some(&tick_aggr.datapoints[tick_aggr.datapoints.len() - 1 - index].kline)
            } else {
                None
            }
        }
    };

    if let Some(kline) = kline_opt {
        let change_pct = ((kline.close - kline.open).to_f32() / kline.open.to_f32()) * 100.0;
        let change_color = if change_pct >= 0.0 {
            palette.success.base.color
        } else {
            palette.danger.base.color
        };

        let base_color = palette.background.base.text;
        let precision = ticker_info.min_ticksize;

        let segments = [
            ("O", base_color, false),
            (&kline.open.to_string(precision), change_color, true),
            ("H", base_color, false),
            (&kline.high.to_string(precision), change_color, true),
            ("L", base_color, false),
            (&kline.low.to_string(precision), change_color, true),
            ("C", base_color, false),
            (&kline.close.to_string(precision), change_color, true),
            (&format!("{change_pct:+.2}%"), change_color, true),
        ];

        let total_width: f32 = segments
            .iter()
            .map(|(s, _, _)| s.len() as f32 * (TEXT_SIZE * 0.8))
            .sum();

        let position = Point::new(8.0, 8.0);

        let tooltip_rect = Rectangle {
            x: position.x,
            y: position.y,
            width: total_width,
            height: 16.0,
        };

        frame.fill_rectangle(
            tooltip_rect.position(),
            tooltip_rect.size(),
            palette.background.weakest.color.scale_alpha(0.9),
        );

        let mut x = position.x;
        for (text, seg_color, is_value) in segments {
            frame.fill_text(canvas::Text {
                content: text.to_string(),
                position: Point::new(x, position.y),
                size: iced::Pixels(12.0),
                color: seg_color,
                font: style::AZERET_MONO,
                ..canvas::Text::default()
            });
            x += text.len() as f32 * 8.0;
            x += if is_value { 6.0 } else { 2.0 };
        }
    }
}

pub(super) struct LiqHeatmapRenderStyle {
    pub current_price: f32,
    pub show_bands: bool,
    pub show_histogram: bool,
    pub is_dark: bool,
}

pub(super) fn draw_liquidation_heatmap(
    heatmap: &LiquidationHeatmap,
    frame: &mut canvas::Frame,
    region: &Rectangle,
    price_to_y: impl Fn(Price) -> f32,
    interval_to_x: impl Fn(u64) -> f32,
    latest: u64,
    style: LiqHeatmapRenderStyle,
) {
    let LiqHeatmapRenderStyle {
        current_price,
        show_bands,
        show_histogram,
        is_dark,
    } = style;
    if !show_bands && !show_histogram {
        return;
    }

    let right_edge_x = region.x + region.width;

    // 1. 2D Time x Price Liquidation Bands
    if show_bands {
        let max_strength = heatmap.max_segment_strength();
        // Noise gate filter: keep low-volume single-candle noise transparent
        let min_ratio = 0.08_f32;

        for seg in heatmap.segments() {
            let ratio = seg.strength / max_strength;
            if ratio < min_ratio {
                continue;
            }

            let y_top = price_to_y(seg.top);
            let y_bottom = price_to_y(seg.bottom);
            let y = y_top.min(y_bottom);
            let h = (y_top - y_bottom).abs().max(1.0);

            if y + h < region.y || y > region.y + region.height {
                continue;
            }

            let start_x = interval_to_x(seg.start_time);
            let end_x = match seg.end_time {
                Some(t_end) => interval_to_x(t_end),
                None => interval_to_x(latest).max(right_edge_x),
            };

            if end_x < region.x || start_x > right_edge_x {
                continue;
            }

            let x1 = start_x.max(region.x);
            let x2 = end_x.min(right_edge_x);
            if x2 <= x1 {
                continue;
            }
            let w = (x2 - x1).max(1.0);

            let norm_ratio = ((ratio - min_ratio) / (1.0 - min_ratio)).clamp(0.0, 1.0);
            let (r, g, b, a) = interpolate_color_themed(norm_ratio, is_dark);
            let band_color = iced::Color::from_rgba(r, g, b, a);

            frame.fill_rectangle(Point::new(x1, y), Size::new(w, h), band_color);
        }
    }

    // 2. Right-side concentration histogram
    if show_histogram {
        let cells = heatmap.visible_cells(current_price, 300);
        if !cells.is_empty() {
            let max_strength = cells
                .iter()
                .map(|c| c.strength)
                .fold(0.0_f32, f32::max)
                .max(0.001);

            let max_bar_width = (region.width * 0.18).clamp(30.0, 140.0);

            for cell in &cells {
                let y_top = price_to_y(cell.top);
                let y_bottom = price_to_y(cell.bottom);
                let y = y_top.min(y_bottom);
                let h = (y_top - y_bottom).abs().max(1.5);

                if y + h < region.y || y > region.y + region.height {
                    continue;
                }

                let ratio = (cell.strength / max_strength).clamp(0.01, 1.0);
                let (r, g, b, a) = interpolate_color_themed(ratio, is_dark);

                let bar_norm = (cell.strength / max_strength).clamp(0.05, 1.0);
                let bar_w = bar_norm * max_bar_width;
                let bar_x = right_edge_x - bar_w;

                let bar_color = iced::Color::from_rgba(r, g, b, (a * 0.85).clamp(0.20, 0.95));
                frame.fill_rectangle(Point::new(bar_x, y), Size::new(bar_w, h), bar_color);

                let border_color = iced::Color::from_rgba(r, g, b, 0.95);
                frame.fill_rectangle(Point::new(bar_x, y), Size::new(1.5, h), border_color);
            }
        }
    }
}

pub(super) fn draw_vwap_overlay(
    data_source: &PlotData<KlineDataPoint>,
    frame: &mut canvas::Frame,
    price_to_y: impl Fn(Price) -> f32,
    interval_to_x: impl Fn(u64) -> f32,
    earliest: u64,
    latest: u64,
) {
    let mut candles: Vec<(i64, f64, f64)> = Vec::new();
    match data_source {
        PlotData::TimeBased(ts) => {
            for (time, dp) in ts.datapoints.range(earliest..=latest) {
                let tp = (dp.kline.high.to_f32() + dp.kline.low.to_f32() + dp.kline.close.to_f32())
                    as f64
                    / 3.0;
                let vol = dp.kline.volume.total();
                candles.push((*time as i64, tp, vol));
            }
        }
        PlotData::TickBased(ta) => {
            let start_idx = ta.datapoints.partition_point(|dp| dp.kline.time < earliest);
            let end_idx = ta.datapoints.partition_point(|dp| dp.kline.time <= latest);
            for dp in &ta.datapoints[start_idx..end_idx] {
                let tp = (dp.kline.high.to_f32() + dp.kline.low.to_f32() + dp.kline.close.to_f32())
                    as f64
                    / 3.0;
                let vol = dp.kline.volume.total();
                candles.push((dp.kline.time as i64, tp, vol));
            }
        }
    }

    if candles.len() < 2 {
        return;
    }

    let points =
        data::chart::vwap::calculate_vwap_series(&candles, data::chart::vwap::VwapPeriod::Daily);
    let mut prev_pt: Option<(f32, f32, f32, f32, f32, f32)> = None;

    for (i, opt_pt) in points.iter().enumerate() {
        if let Some(pt) = opt_pt {
            let x = interval_to_x(candles[i].0 as u64);
            let y_vwap = price_to_y(Price::from_f32(pt.vwap as f32));
            let y_u1 = price_to_y(Price::from_f32(pt.upper_1sigma as f32));
            let y_l1 = price_to_y(Price::from_f32(pt.lower_1sigma as f32));
            let y_u2 = price_to_y(Price::from_f32(pt.upper_2sigma as f32));
            let y_l2 = price_to_y(Price::from_f32(pt.lower_2sigma as f32));

            if let Some((px, py_v, py_u1, py_l1, py_u2, py_l2)) = prev_pt {
                frame.stroke(
                    &Path::line(Point::new(px, py_v), Point::new(x, y_vwap)),
                    Stroke::default()
                        .with_color(iced::Color::from_rgb(1.0, 0.76, 0.03))
                        .with_width(1.5),
                );
                frame.stroke(
                    &Path::line(Point::new(px, py_u1), Point::new(x, y_u1)),
                    Stroke::default()
                        .with_color(iced::Color::from_rgba(0.13, 0.59, 0.95, 0.7))
                        .with_width(1.0),
                );
                frame.stroke(
                    &Path::line(Point::new(px, py_l1), Point::new(x, y_l1)),
                    Stroke::default()
                        .with_color(iced::Color::from_rgba(0.13, 0.59, 0.95, 0.7))
                        .with_width(1.0),
                );
                frame.stroke(
                    &Path::line(Point::new(px, py_u2), Point::new(x, y_u2)),
                    Stroke::default()
                        .with_color(iced::Color::from_rgba(0.61, 0.15, 0.69, 0.7))
                        .with_width(1.0),
                );
                frame.stroke(
                    &Path::line(Point::new(px, py_l2), Point::new(x, y_l2)),
                    Stroke::default()
                        .with_color(iced::Color::from_rgba(0.61, 0.15, 0.69, 0.7))
                        .with_width(1.0),
                );
            }

            prev_pt = Some((x, y_vwap, y_u1, y_l1, y_u2, y_l2));
        }
    }
}

pub(super) fn draw_rolling_vwap_overlay(
    rolling_indicator: Option<&crate::chart::indicator::kline::rolling_vwap::RollingVwapIndicator>,
    data_source: &PlotData<KlineDataPoint>,
    frame: &mut canvas::Frame,
    price_to_y: impl Fn(Price) -> f32,
    interval_to_x: impl Fn(u64) -> f32,
    earliest: u64,
    latest: u64,
    config: &data::chart::kline::Config,
) {
    if !config.rolling_vwap_show_7d
        && !config.rolling_vwap_show_30d
        && !config.rolling_vwap_show_90d
        && !config.rolling_vwap_show_365d
    {
        return;
    }

    let mut prev_7d: Option<(f32, f32)> = None;
    let mut prev_30d: Option<(f32, f32)> = None;
    let mut prev_90d: Option<(f32, f32)> = None;
    let mut prev_365d: Option<(f32, f32)> = None;

    let rgb_7d = config.rolling_vwap_colors.d7_rgb();
    let rgb_30d = config.rolling_vwap_colors.d30_rgb();
    let rgb_90d = config.rolling_vwap_colors.d90_rgb();
    let rgb_365d = config.rolling_vwap_colors.d365_rgb();

    let stroke_7d = Stroke::default()
        .with_color(iced::Color::from_rgb8(rgb_7d[0], rgb_7d[1], rgb_7d[2]))
        .with_width(1.5);
    let stroke_30d = Stroke::default()
        .with_color(iced::Color::from_rgb8(rgb_30d[0], rgb_30d[1], rgb_30d[2]))
        .with_width(1.5);
    let stroke_90d = Stroke::default()
        .with_color(iced::Color::from_rgb8(rgb_90d[0], rgb_90d[1], rgb_90d[2]))
        .with_width(1.5);
    let stroke_365d = Stroke::default()
        .with_color(iced::Color::from_rgb8(
            rgb_365d[0],
            rgb_365d[1],
            rgb_365d[2],
        ))
        .with_width(1.5);

    let max_gap_ms: u64 = match data_source {
        PlotData::TimeBased(ts) => ts.interval.to_milliseconds().saturating_mul(3),
        PlotData::TickBased(_) => u64::MAX,
    };

    let use_cached = rolling_indicator
        .map(|ind| !ind.data.is_empty())
        .unwrap_or(false);

    if use_cached {
        let indicator = rolling_indicator.unwrap();
        let mut prev_time: Option<u64> = None;

        for (&time_u64, pt) in &indicator.data {
            if time_u64 > latest {
                break;
            }

            if prev_time.is_some_and(|last_t| time_u64.saturating_sub(last_t) > max_gap_ms) {
                prev_7d = None;
                prev_30d = None;
                prev_90d = None;
                prev_365d = None;
            }
            prev_time = Some(time_u64);

            let x = interval_to_x(time_u64);

            if config.rolling_vwap_show_7d {
                if let Some(d7) = pt.d7 {
                    let y = price_to_y(Price::from_f32(d7.vwap as f32));
                    if time_u64 >= earliest
                        && let Some((px, py)) = prev_7d
                    {
                        frame.stroke(&Path::line(Point::new(px, py), Point::new(x, y)), stroke_7d);
                    }
                    prev_7d = Some((x, y));
                } else {
                    prev_7d = None;
                }
            }

            if config.rolling_vwap_show_30d {
                if let Some(d30) = pt.d30 {
                    let y = price_to_y(Price::from_f32(d30.vwap as f32));
                    if time_u64 >= earliest
                        && let Some((px, py)) = prev_30d
                    {
                        frame.stroke(
                            &Path::line(Point::new(px, py), Point::new(x, y)),
                            stroke_30d,
                        );
                    }
                    prev_30d = Some((x, y));
                } else {
                    prev_30d = None;
                }
            }

            if config.rolling_vwap_show_90d {
                if let Some(d90) = pt.d90 {
                    let y = price_to_y(Price::from_f32(d90.vwap as f32));
                    if time_u64 >= earliest
                        && let Some((px, py)) = prev_90d
                    {
                        frame.stroke(
                            &Path::line(Point::new(px, py), Point::new(x, y)),
                            stroke_90d,
                        );
                    }
                    prev_90d = Some((x, y));
                } else {
                    prev_90d = None;
                }
            }

            if config.rolling_vwap_show_365d {
                if let Some(d365) = pt.d365 {
                    let y = price_to_y(Price::from_f32(d365.vwap as f32));
                    if time_u64 >= earliest
                        && let Some((px, py)) = prev_365d
                    {
                        frame.stroke(
                            &Path::line(Point::new(px, py), Point::new(x, y)),
                            stroke_365d,
                        );
                    }
                    prev_365d = Some((x, y));
                } else {
                    prev_365d = None;
                }
            }
        }
    } else {
        let mut candles: Vec<(i64, f64, f64)> = Vec::new();
        const MAX_WINDOW_MS: i64 = 365 * 86_400_000;
        let fetch_earliest = (earliest as i64).saturating_sub(MAX_WINDOW_MS) as u64;

        match data_source {
            PlotData::TimeBased(ts) => {
                for (time, dp) in ts.datapoints.range(fetch_earliest..=latest) {
                    let tp = (dp.kline.high.to_f32()
                        + dp.kline.low.to_f32()
                        + dp.kline.close.to_f32()) as f64
                        / 3.0;
                    let vol = dp.kline.volume.total();
                    candles.push((*time as i64, tp, vol));
                }
            }
            PlotData::TickBased(ta) => {
                let start_idx = ta
                    .datapoints
                    .partition_point(|dp| dp.kline.time < fetch_earliest);
                let end_idx = ta.datapoints.partition_point(|dp| dp.kline.time <= latest);
                for dp in &ta.datapoints[start_idx..end_idx] {
                    let tp = (dp.kline.high.to_f32()
                        + dp.kline.low.to_f32()
                        + dp.kline.close.to_f32()) as f64
                        / 3.0;
                    let vol = dp.kline.volume.total();
                    candles.push((dp.kline.time as i64, tp, vol));
                }
            }
        }

        if candles.len() < 2 {
            return;
        }

        let points = data::chart::vwap::calculate_multi_rolling_vwap_series(&candles);
        let mut prev_time: Option<u64> = None;

        for (i, pt) in points.iter().enumerate() {
            let time_u64 = candles[i].0 as u64;

            if prev_time.is_some_and(|last_t| time_u64.saturating_sub(last_t) > max_gap_ms) {
                prev_7d = None;
                prev_30d = None;
                prev_90d = None;
                prev_365d = None;
            }
            prev_time = Some(time_u64);

            let x = interval_to_x(time_u64);

            if config.rolling_vwap_show_7d {
                if let Some(d7) = pt.d7 {
                    let y = price_to_y(Price::from_f32(d7.vwap as f32));
                    if time_u64 >= earliest
                        && let Some((px, py)) = prev_7d
                    {
                        frame.stroke(&Path::line(Point::new(px, py), Point::new(x, y)), stroke_7d);
                    }
                    prev_7d = Some((x, y));
                } else {
                    prev_7d = None;
                }
            }

            if config.rolling_vwap_show_30d {
                if let Some(d30) = pt.d30 {
                    let y = price_to_y(Price::from_f32(d30.vwap as f32));
                    if time_u64 >= earliest
                        && let Some((px, py)) = prev_30d
                    {
                        frame.stroke(
                            &Path::line(Point::new(px, py), Point::new(x, y)),
                            stroke_30d,
                        );
                    }
                    prev_30d = Some((x, y));
                } else {
                    prev_30d = None;
                }
            }

            if config.rolling_vwap_show_90d {
                if let Some(d90) = pt.d90 {
                    let y = price_to_y(Price::from_f32(d90.vwap as f32));
                    if time_u64 >= earliest
                        && let Some((px, py)) = prev_90d
                    {
                        frame.stroke(
                            &Path::line(Point::new(px, py), Point::new(x, y)),
                            stroke_90d,
                        );
                    }
                    prev_90d = Some((x, y));
                } else {
                    prev_90d = None;
                }
            }

            if config.rolling_vwap_show_365d {
                if let Some(d365) = pt.d365 {
                    let y = price_to_y(Price::from_f32(d365.vwap as f32));
                    if time_u64 >= earliest
                        && let Some((px, py)) = prev_365d
                    {
                        frame.stroke(
                            &Path::line(Point::new(px, py), Point::new(x, y)),
                            stroke_365d,
                        );
                    }
                    prev_365d = Some((x, y));
                } else {
                    prev_365d = None;
                }
            }
        }
    }
}

pub(super) struct VolumeOverlayStyle {
    pub(super) candle_width: f32,
    pub(super) height_pct: u8,
    pub(super) opacity: f32,
    pub(super) show_delta: bool,
    pub(super) up_color: Option<iced::Color>,
    pub(super) down_color: Option<iced::Color>,
}

pub(super) fn draw_volume_overlay(
    data_source: &PlotData<KlineDataPoint>,
    frame: &mut canvas::Frame,
    interval_to_x: impl Fn(u64) -> f32,
    earliest: u64,
    latest: u64,
    palette: &Extended,
    region: &Rectangle,
    style: VolumeOverlayStyle,
) {
    if earliest > latest {
        return;
    }

    let max_vol = match data_source {
        PlotData::TimeBased(ts) => ts
            .datapoints
            .range(earliest..=latest)
            .map(|(_, dp)| dp.kline.volume.total_f32())
            .fold(0.0_f32, f32::max),
        PlotData::TickBased(ta) => {
            let e = earliest as usize;
            let l = latest as usize;
            ta.datapoints
                .iter()
                .enumerate()
                .filter(|(i, _)| *i >= e && *i <= l)
                .map(|(_, dp)| dp.kline.volume.total_f32())
                .fold(0.0_f32, f32::max)
        }
    };

    if max_vol <= 0.0 {
        return;
    }

    let max_h = region.height * ((style.height_pct as f32) / 100.0).clamp(0.05, 0.70);
    let bottom_y = region.y + region.height;
    let alpha = style.opacity.clamp(0.05, 1.0);

    let default_up = palette.success.base.color;
    let default_down = palette.danger.base.color;
    let up_c = style.up_color.unwrap_or(default_up);
    let down_c = style.down_color.unwrap_or(default_down);

    let render_bar = |frame: &mut canvas::Frame, x_pos: f32, kline: &exchange::Kline| {
        let total = kline.volume.total_f32();
        if total <= 0.0 {
            return;
        }

        let h = (total / max_vol) * max_h;
        let is_up = if style.show_delta {
            match kline.volume {
                exchange::VolumeSplit::BuySell { buy, sell } => buy >= sell,
                exchange::VolumeSplit::Total(_) => kline.close >= kline.open,
            }
        } else {
            kline.close >= kline.open
        };

        let base_c = if is_up { up_c } else { down_c };
        let bar_color = base_c.scale_alpha(alpha);

        let w = (style.candle_width * 0.9).max(1.0);
        let bar_x = x_pos - w / 2.0;
        let bar_y = bottom_y - h;

        frame.fill_rectangle(Point::new(bar_x, bar_y), Size::new(w, h), bar_color);
    };

    match data_source {
        PlotData::TimeBased(ts) => {
            for (&time, dp) in ts.datapoints.range(earliest..=latest) {
                let x = interval_to_x(time);
                render_bar(frame, x, &dp.kline);
            }
        }
        PlotData::TickBased(ta) => {
            let e = earliest as usize;
            let l = latest as usize;
            for (idx, dp) in ta.datapoints.iter().enumerate() {
                if idx >= e && idx <= l {
                    let x = interval_to_x(idx as u64);
                    render_bar(frame, x, &dp.kline);
                }
            }
        }
    }
}

pub(super) fn draw_cvd_overlay(
    cvd_indi: Option<&crate::chart::indicator::kline::cvd::CvdIndicator>,
    data_source: &PlotData<KlineDataPoint>,
    frame: &mut canvas::Frame,
    interval_to_x: impl Fn(u64) -> f32,
    earliest: u64,
    latest: u64,
    palette: &Extended,
    region: &Rectangle,
    custom_color: Option<iced::Color>,
    secondary_color: Option<iced::Color>,
) {
    if earliest > latest {
        return;
    }
    let Some(indi) = cvd_indi else {
        return;
    };

    let mut points: Vec<(f32, f32)> = Vec::new();
    let mut sec_points: Vec<(f32, f32)> = Vec::new();

    let collect_pt =
        |x: f32, key: u64, acc: &mut Vec<(f32, f32)>, sec_acc: &mut Vec<(f32, f32)>| {
            if let Some(pt) = indi.data.get(&key)
                && x.is_finite()
                && pt.cvd.is_finite()
            {
                acc.push((x, pt.cvd));
                if let Some(sec) = pt.secondary_cvd
                    && sec.is_finite()
                {
                    sec_acc.push((x, sec));
                }
            }
        };

    match data_source {
        PlotData::TimeBased(ts) => {
            for (&time, _) in ts.datapoints.range(earliest..=latest) {
                collect_pt(interval_to_x(time), time, &mut points, &mut sec_points);
            }
        }
        PlotData::TickBased(ta) => {
            let e = earliest as usize;
            let l = latest as usize;
            for (idx, dp) in ta.datapoints.iter().enumerate() {
                if idx >= e && idx <= l {
                    collect_pt(
                        interval_to_x(idx as u64),
                        idx as u64,
                        &mut points,
                        &mut sec_points,
                    );
                    if points
                        .last()
                        .is_none_or(|p| p.0 != interval_to_x(idx as u64))
                    {
                        collect_pt(
                            interval_to_x(idx as u64),
                            dp.kline.time,
                            &mut points,
                            &mut sec_points,
                        );
                    }
                }
            }
        }
    }

    if points.len() >= 2 {
        let (min_v, max_v) = points.iter().fold(
            (f32::INFINITY, f32::NEG_INFINITY),
            |(min_val, max_val), (_, val)| (min_val.min(*val), max_val.max(*val)),
        );

        if max_v > min_v {
            let range = max_v - min_v;
            let line_path = Path::new(|builder| {
                let mut first = true;
                for &(x, val) in &points {
                    let normalized = (val - min_v) / range;
                    let y = region.y + region.height * (0.85 - 0.70 * normalized);
                    if y.is_finite() {
                        if first {
                            builder.move_to(Point::new(x, y));
                            first = false;
                        } else {
                            builder.line_to(Point::new(x, y));
                        }
                    }
                }
            });
            let stroke_c = custom_color
                .unwrap_or(palette.primary.base.color)
                .scale_alpha(0.7);
            frame.stroke(
                &line_path,
                canvas::Stroke::default()
                    .with_color(stroke_c)
                    .with_width(1.5),
            );
        }
    }

    if sec_points.len() >= 2 {
        let (min_v, max_v) = sec_points.iter().fold(
            (f32::INFINITY, f32::NEG_INFINITY),
            |(min_val, max_val), (_, val)| (min_val.min(*val), max_val.max(*val)),
        );

        if max_v > min_v {
            let range = max_v - min_v;
            let line_path = Path::new(|builder| {
                let mut first = true;
                for &(x, val) in &sec_points {
                    let normalized = (val - min_v) / range;
                    let y = region.y + region.height * (0.85 - 0.70 * normalized);
                    if y.is_finite() {
                        if first {
                            builder.move_to(Point::new(x, y));
                            first = false;
                        } else {
                            builder.line_to(Point::new(x, y));
                        }
                    }
                }
            });
            let stroke_c = secondary_color
                .unwrap_or(palette.danger.base.color)
                .scale_alpha(0.7);
            frame.stroke(
                &line_path,
                canvas::Stroke::default()
                    .with_color(stroke_c)
                    .with_width(1.5),
            );
        }
    }
}

pub(super) fn draw_cvd_divergence_overlay(
    cvd_div_indi: Option<&crate::chart::indicator::kline::cvd_divergence::CvdDivergenceIndicator>,
    data_source: &PlotData<KlineDataPoint>,
    frame: &mut canvas::Frame,
    interval_to_x: impl Fn(u64) -> f32,
    earliest: u64,
    latest: u64,
    region: &Rectangle,
    custom_color: Option<iced::Color>,
) {
    if earliest > latest {
        return;
    }
    let Some(indi) = cvd_div_indi else {
        return;
    };

    let mut spread_points: Vec<(f32, f32)> = Vec::new();
    let collect_pt = |x: f32, key: u64, acc: &mut Vec<(f32, f32)>| {
        if let Some(pt) = indi.data.get(&key)
            && x.is_finite()
            && pt.spread.is_finite()
        {
            acc.push((x, pt.spread));
        }
    };

    match data_source {
        PlotData::TimeBased(ts) => {
            for (&time, _) in ts.datapoints.range(earliest..=latest) {
                collect_pt(interval_to_x(time), time, &mut spread_points);
            }
        }
        PlotData::TickBased(ta) => {
            let e = earliest as usize;
            let l = latest as usize;
            for (idx, dp) in ta.datapoints.iter().enumerate() {
                if idx >= e && idx <= l {
                    collect_pt(interval_to_x(idx as u64), idx as u64, &mut spread_points);
                    if spread_points
                        .last()
                        .is_none_or(|p| p.0 != interval_to_x(idx as u64))
                    {
                        collect_pt(interval_to_x(idx as u64), dp.kline.time, &mut spread_points);
                    }
                }
            }
        }
    }

    if spread_points.len() >= 2 {
        let (min_s, max_s) = spread_points.iter().fold(
            (f32::INFINITY, f32::NEG_INFINITY),
            |(min_val, max_val), (_, val)| (min_val.min(*val), max_val.max(*val)),
        );

        if max_s > min_s {
            let range = max_s - min_s;
            let line_path = Path::new(|builder| {
                let mut first = true;
                for &(x, spread) in &spread_points {
                    let normalized = (spread - min_s) / range;
                    let y = region.y + region.height * (0.85 - 0.70 * normalized);
                    if y.is_finite() {
                        if first {
                            builder.move_to(Point::new(x, y));
                            first = false;
                        } else {
                            builder.line_to(Point::new(x, y));
                        }
                    }
                }
            });
            let stroke_color = custom_color
                .unwrap_or(iced::Color::from_rgb8(0, 180, 216))
                .scale_alpha(0.65);
            frame.stroke(
                &line_path,
                canvas::Stroke::default()
                    .with_color(stroke_color)
                    .with_width(1.5),
            );
        }
    }
}

pub(super) fn draw_open_interest_overlay(
    oi_indi: Option<&crate::chart::indicator::kline::open_interest::OpenInterestIndicator>,
    data_source: &PlotData<KlineDataPoint>,
    frame: &mut canvas::Frame,
    interval_to_x: impl Fn(u64) -> f32,
    earliest: u64,
    latest: u64,
    palette: &Extended,
    region: &Rectangle,
    custom_color: Option<iced::Color>,
) {
    if earliest > latest || !matches!(data_source, PlotData::TimeBased(_)) {
        return;
    }
    let Some(indi) = oi_indi else {
        return;
    };

    let series = indi.active_series();
    let mut points: Vec<(f32, f32)> = Vec::new();
    for (&time, &val) in series.range(earliest..=latest) {
        let x = interval_to_x(time);
        if x.is_finite() && val.is_finite() {
            points.push((x, val));
        }
    }

    if points.len() < 2 {
        return;
    }

    let (min_v, max_v) = points.iter().fold(
        (f32::INFINITY, f32::NEG_INFINITY),
        |(min_val, max_val), (_, val)| (min_val.min(*val), max_val.max(*val)),
    );
    let range = max_v - min_v;

    if indi.mode() == data::chart::kline::OpenInterestMode::Delta
        && min_v < 0.0
        && max_v > 0.0
        && range > 0.0
    {
        let zero_norm = (0.0 - min_v) / range;
        let zero_y = region.y + region.height * (0.85 - 0.70 * zero_norm);
        if zero_y.is_finite() {
            let zero_path = Path::line(
                Point::new(region.x, zero_y),
                Point::new(region.x + region.width, zero_y),
            );
            frame.stroke(
                &zero_path,
                canvas::Stroke::default()
                    .with_color(palette.background.strong.color.scale_alpha(0.4))
                    .with_width(1.0),
            );
        }
    }

    let line_path = Path::new(|builder| {
        let mut first = true;
        for &(x, val) in &points {
            let normalized = if range > 0.0 {
                (val - min_v) / range
            } else {
                0.5
            };
            let y = region.y + region.height * (0.85 - 0.70 * normalized);
            if y.is_finite() {
                if first {
                    builder.move_to(Point::new(x, y));
                    first = false;
                } else {
                    builder.line_to(Point::new(x, y));
                }
            }
        }
    });

    let stroke_color = custom_color
        .unwrap_or(palette.secondary.strong.color)
        .scale_alpha(0.75);
    frame.stroke(
        &line_path,
        canvas::Stroke::default()
            .with_color(stroke_color)
            .with_width(1.5),
    );
}

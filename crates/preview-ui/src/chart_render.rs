//! Publication-grade vector OOXML chart & SmartArt graphic renderer on `egui::Painter`.
//!
//! Renders Column, Stacked Column, Bar, Stacked Bar, Line, Area, Pie, Doughnut, and Scatter
//! [`ChartModel`]s with smart nice-interval axes, horizontal gridlines, legends, data labels,
//! and interactive hover value tooltips, plus neutral [`VectorGraphic`] primitives.

use std::f32::consts::TAU;

use craft_preview::{ChartKind, ChartModel, ChartPointDelta, TextAlign, VectorGraphic, VectorGraphicItem};
use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};

use crate::PreviewTheme;

/// Optional diff overlay highlighting changed data points and numeric deltas on a chart.
#[derive(Clone, Copy, Debug)]
pub struct ChartDiffOverlay<'a> {
    pub deltas: &'a [ChartPointDelta],
    pub is_new_side: bool,
}

const PALETTE: [Color32; 8] = [
    Color32::from_rgb(0x3B, 0x66, 0xB0), // Steel Cobalt
    Color32::from_rgb(0xC9, 0x6A, 0x3D), // Terracotta Copper
    Color32::from_rgb(0x2D, 0x82, 0x66), // Mineral Pine
    Color32::from_rgb(0xB3, 0x83, 0x36), // Warm Ochre
    Color32::from_rgb(0x6B, 0x5E, 0xA8), // Muted Iris
    Color32::from_rgb(0x35, 0x84, 0x96), // Slate Teal
    Color32::from_rgb(0xB6, 0x48, 0x52), // Editorial Carmine
    Color32::from_rgb(0x53, 0x63, 0x99), // Indigo Ink
];

/// Renders an interactive vector [`ChartModel`] inside a card of width `max_w`.
pub fn show_chart(ui: &mut Ui, chart: &ChartModel, max_w: f32, theme: &PreviewTheme) {
    show_chart_with_diff(ui, chart, max_w, theme, None);
}

/// Renders an interactive vector [`ChartModel`] with optional visual diff delta badges.
pub fn show_chart_with_diff(ui: &mut Ui, chart: &ChartModel, max_w: f32, theme: &PreviewTheme, diff: Option<ChartDiffOverlay<'_>>) {
    let aspect = (chart.height_pt / chart.width_pt.max(1.0)).clamp(0.44, 0.78);
    let w = max_w.clamp(220.0, 680.0);
    let h = (w * aspect).clamp(185.0, 340.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    paint_chart_in_rect_with_diff(ui, chart, rect, resp.hover_pos(), theme, diff);
}

/// Paints a [`ChartModel`] directly inside an explicit [`Rect`] (used both in Word A4 and PPTX 16:9 canvas).
pub fn paint_chart_in_rect(ui: &Ui, chart: &ChartModel, rect: Rect, hover_pos: Option<Pos2>, theme: &PreviewTheme) {
    paint_chart_in_rect_with_diff(ui, chart, rect, hover_pos, theme, None);
}

/// Paints a [`ChartModel`] inside `rect` with optional visual diff highlighting and `+Δ` badges.
pub fn paint_chart_in_rect_with_diff(
    ui: &Ui,
    chart: &ChartModel,
    rect: Rect,
    hover_pos: Option<Pos2>,
    theme: &PreviewTheme,
    diff: Option<ChartDiffOverlay<'_>>,
) {
    let p = ui.painter();
    let bg = if theme.is_dark { theme.sidebar_bg } else { Color32::WHITE };
    p.rect_filled(rect, CornerRadius::same(8), bg);
    p.rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);

    let mut top_y = rect.min.y + 12.0;
    if let Some(title) = chart.title.as_deref()
        && !title.is_empty()
    {
        let g = p.layout_no_wrap(title.to_owned(), FontId::proportional(12.5), theme.text);
        p.galley(Pos2::new(rect.center().x - g.size().x * 0.5, top_y), g.clone(), theme.text);
        p.galley(Pos2::new(rect.center().x - g.size().x * 0.5 + 0.4, top_y), g, theme.text);
        top_y += 22.0;
    }

    let legend_h = if chart.show_legend && !chart.series.is_empty() { 22.0 } else { 4.0 };
    let plot_rect = match chart.kind {
        ChartKind::Pie | ChartKind::Doughnut => {
            Rect::from_min_max(Pos2::new(rect.min.x + 16.0, top_y + 4.0), Pos2::new(rect.max.x - 16.0, rect.max.y - legend_h - 8.0))
        }
        ChartKind::Bar | ChartKind::BarStacked => {
            Rect::from_min_max(Pos2::new(rect.min.x + 74.0, top_y + 8.0), Pos2::new(rect.max.x - 20.0, rect.max.y - legend_h - 24.0))
        }
        _ => Rect::from_min_max(Pos2::new(rect.min.x + 50.0, top_y + 10.0), Pos2::new(rect.max.x - 16.0, rect.max.y - legend_h - 28.0)),
    };

    if plot_rect.width() < 40.0 || plot_rect.height() < 40.0 {
        return;
    }

    let tooltip = match chart.kind {
        ChartKind::Pie | ChartKind::Doughnut => paint_pie_chart(ui, chart, plot_rect, hover_pos, theme),
        ChartKind::Bar | ChartKind::BarStacked => paint_bar_chart(ui, chart, plot_rect, hover_pos, theme),
        ChartKind::Line | ChartKind::Area => paint_line_area_chart(ui, chart, plot_rect, hover_pos, theme),
        ChartKind::Scatter => paint_scatter_chart(ui, chart, plot_rect, hover_pos, theme),
        ChartKind::Column | ChartKind::ColumnStacked => paint_column_chart(ui, chart, plot_rect, hover_pos, theme, diff),
    };

    if chart.show_legend {
        paint_legend(
            ui,
            chart,
            Rect::from_min_max(Pos2::new(rect.min.x + 12.0, rect.max.y - legend_h - 2.0), Pos2::new(rect.max.x - 12.0, rect.max.y - 4.0)),
            theme,
        );
    }

    if let Some((pos, text)) = tooltip {
        paint_hover_tooltip(ui, pos, &text, rect, theme);
    }
}

fn series_color(chart: &ChartModel, idx: usize) -> Color32 {
    chart.series.get(idx).and_then(|s| s.color).map_or_else(|| PALETTE[idx % PALETTE.len()], |c| Color32::from_rgb(c[0], c[1], c[2]))
}

fn value_bounds(chart: &ChartModel, stacked: bool) -> (f64, f64) {
    let mut lo = 0.0f64;
    let mut hi = 0.0f64;
    let cats = chart.categories.len().max(chart.series.iter().map(|s| s.values.len()).max().unwrap_or(0));
    if stacked {
        for ci in 0..cats {
            let mut pos_sum = 0.0;
            let mut neg_sum = 0.0;
            for s in &chart.series {
                if let Some(Some(v)) = s.values.get(ci)
                    && v.is_finite()
                {
                    if *v >= 0.0 {
                        pos_sum += *v;
                    } else {
                        neg_sum += *v;
                    }
                }
            }
            hi = hi.max(pos_sum);
            lo = lo.min(neg_sum);
        }
    } else {
        for s in &chart.series {
            for v in s.values.iter().flatten().copied().filter(|x| x.is_finite()) {
                hi = hi.max(v);
                lo = lo.min(v);
            }
        }
    }
    if (hi - lo).abs() < 1e-9 {
        hi = lo + 1.0;
    }
    let step = nice_step((hi - lo) / 4.0);
    let nice_lo = (lo / step).floor() * step;
    let nice_hi = (hi / step).ceil() * step;
    (nice_lo, nice_hi)
}

fn nice_step(raw: f64) -> f64 {
    let raw = raw.abs().max(1e-9);
    let exp = 10.0f64.powf(raw.log10().floor());
    let frac = raw / exp;
    let nice = if frac <= 1.0 {
        1.0
    } else if frac <= 2.0 {
        2.0
    } else if frac <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * exp
}

fn format_num(v: f64) -> String {
    if v.abs() >= 1_000_000.0 {
        format!("{:.1}M", v / 1_000_000.0)
    } else if v.abs() >= 10_000.0 {
        format!("{:.1}k", v / 1_000.0)
    } else if (v - v.round()).abs() < 1e-6 {
        format!("{:.0}", v)
    } else {
        format!("{:.2}", v).trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

fn paint_y_grid_and_axes(ui: &Ui, plot: Rect, lo: f64, hi: f64, theme: &PreviewTheme) {
    let p = ui.painter();
    let ticks = 4usize;
    let grid_stroke = Stroke::new(1.0, theme.divider.gamma_multiply(0.75));
    for t in 0..=ticks {
        let frac = t as f32 / ticks as f32;
        let y = plot.max.y - frac * plot.height();
        let val = lo + f64::from(frac) * (hi - lo);
        p.line_segment([Pos2::new(plot.min.x, y), Pos2::new(plot.max.x, y)], grid_stroke);
        let g = p.layout_no_wrap(format_num(val), FontId::proportional(10.0), theme.text_muted);
        p.galley(Pos2::new(plot.min.x - g.size().x - 6.0, y - g.size().y * 0.5), g, theme.text_muted);
    }
    p.line_segment([Pos2::new(plot.min.x, plot.max.y), Pos2::new(plot.max.x, plot.max.y)], Stroke::new(1.0, theme.border));
}

fn paint_x_categories(ui: &Ui, plot: Rect, categories: &[String], theme: &PreviewTheme) {
    let n = categories.len();
    if n == 0 {
        return;
    }
    let p = ui.painter();
    let slot_w = plot.width() / n as f32;
    let step = (n / 10).max(1);
    for (i, cat) in categories.iter().enumerate() {
        if i % step != 0 && i + 1 != n {
            continue;
        }
        let cx = plot.min.x + (i as f32 + 0.5) * slot_w;
        let g = p.layout_no_wrap(cat.clone(), FontId::proportional(10.5), theme.text_sec);
        p.galley(Pos2::new(cx - g.size().x * 0.5, plot.max.y + 5.0), g, theme.text_sec);
    }
}

fn paint_column_chart(
    ui: &Ui,
    chart: &ChartModel,
    plot: Rect,
    hover: Option<Pos2>,
    theme: &PreviewTheme,
    diff: Option<ChartDiffOverlay<'_>>,
) -> Option<(Pos2, String)> {
    let stacked = chart.kind == ChartKind::ColumnStacked;
    let (lo, hi) = value_bounds(chart, stacked);
    paint_y_grid_and_axes(ui, plot, lo, hi, theme);
    let cats = chart.categories.len().max(chart.series.iter().map(|s| s.values.len()).max().unwrap_or(0));
    if cats == 0 || chart.series.is_empty() {
        return None;
    }
    paint_x_categories(ui, plot, &chart.categories, theme);

    let y_of = |v: f64| -> f32 { plot.max.y - ((v - lo) / (hi - lo)) as f32 * plot.height() };
    let zero_y = y_of(0.0).clamp(plot.min.y, plot.max.y);
    let slot_w = plot.width() / cats as f32;
    let p = ui.painter();
    let mut tooltip = None;

    for ci in 0..cats {
        let mut stack_pos = 0.0f64;
        let mut stack_neg = 0.0f64;
        let group_w = (slot_w * 0.72).max(4.0);
        let group_x = plot.min.x + ci as f32 * slot_w + (slot_w - group_w) * 0.5;
        let n_ser = chart.series.len().max(1);

        for (si, ser) in chart.series.iter().enumerate() {
            let Some(Some(val)) = ser.values.get(ci) else {
                continue;
            };
            if !val.is_finite() {
                continue;
            }
            let (bx, bw, y0, y1) = if stacked {
                let (v0, v1) = if *val >= 0.0 {
                    let prev = stack_pos;
                    stack_pos += *val;
                    (prev, stack_pos)
                } else {
                    let prev = stack_neg;
                    stack_neg += *val;
                    (stack_neg, prev)
                };
                (group_x + group_w * 0.14, group_w * 0.72, y_of(v1), y_of(v0))
            } else {
                let bar_w = (group_w / n_ser as f32 - 2.0).max(3.0);
                let x0 = group_x + si as f32 * (group_w / n_ser as f32) + 1.0;
                let top = y_of(*val);
                (x0, bar_w, top.min(zero_y), top.max(zero_y))
            };
            let bar_r = Rect::from_min_max(Pos2::new(bx, y0), Pos2::new(bx + bw, y1.max(y0 + 1.5)));
            let col = series_color(chart, si);
            let is_hov = hover.is_some_and(|hp| bar_r.contains(hp));
            let fill = if is_hov { col.gamma_multiply(1.12) } else { col };
            p.rect_filled(bar_r, CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, fill);

            let pt_delta = diff.and_then(|d| {
                let cat_name = chart.categories.get(ci).map_or("", String::as_str);
                d.deltas.iter().find(|pt| pt.series_name == ser.name && pt.category_name == cat_name).map(|pt| (d.is_new_side, pt))
            });

            if let Some((is_new, pt)) = pt_delta {
                let ring = if is_new { Color32::from_rgb(0x29, 0x7E, 0x56) } else { Color32::from_rgb(0xBC, 0x46, 0x49) };
                p.rect_stroke(bar_r, CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, Stroke::new(1.25, ring), egui::StrokeKind::Inside);
                if is_new
                    && let Some(delta) = pt.delta
                    && bar_r.width() >= 14.0
                {
                    let sign = if delta >= 0.0 { "+" } else { "" };
                    let badge_txt = format!("{sign}{}", format_num(delta));
                    let (badge_bg, badge_border, badge_fg) = if delta >= 0.0 {
                        if theme.is_dark {
                            (Color32::from_rgb(0x16, 0x29, 0x20), Color32::from_rgb(0x24, 0x45, 0x35), Color32::from_rgb(0x62, 0xBD, 0x8E))
                        } else {
                            (Color32::from_rgb(0xEA, 0xF4, 0xEF), Color32::from_rgb(0xC7, 0xE0, 0xD3), Color32::from_rgb(0x1D, 0x6B, 0x48))
                        }
                    } else if theme.is_dark {
                        (Color32::from_rgb(0x2E, 0x19, 0x1B), Color32::from_rgb(0x4E, 0x2A, 0x2D), Color32::from_rgb(0xDF, 0x77, 0x7A))
                    } else {
                        (Color32::from_rgb(0xF8, 0xEC, 0xEC), Color32::from_rgb(0xE6, 0xCA, 0xCA), Color32::from_rgb(0xA6, 0x34, 0x37))
                    };
                    let g = p.layout_no_wrap(badge_txt, FontId::proportional(9.0), badge_fg);
                    let br = Rect::from_center_size(
                        Pos2::new(bar_r.center().x, (bar_r.min.y - g.size().y * 0.5 - 4.0).max(plot.min.y - 8.0)),
                        g.size() + Vec2::new(6.0, 2.0),
                    );
                    p.rect_filled(br, CornerRadius::same(3), badge_bg);
                    p.rect_stroke(br, CornerRadius::same(3), Stroke::new(1.0, badge_border), egui::StrokeKind::Inside);
                    p.galley(Pos2::new(br.min.x + 3.0, br.min.y + 1.0), g, badge_fg);
                } else if !is_new && bar_r.width() >= 14.0 {
                    let fg = if theme.is_dark { Color32::from_rgb(0xDF, 0x77, 0x7A) } else { Color32::from_rgb(0xA6, 0x34, 0x37) };
                    let g = p.layout_no_wrap(format_num(*val), FontId::proportional(9.5), fg);
                    p.galley(Pos2::new(bar_r.center().x - g.size().x * 0.5, bar_r.min.y - g.size().y - 2.0), g, fg);
                }
            } else if chart.show_data_labels && bar_r.width() >= 18.0 {
                let g = p.layout_no_wrap(format_num(*val), FontId::proportional(9.5), theme.text_sec);
                p.galley(Pos2::new(bar_r.center().x - g.size().x * 0.5, bar_r.min.y - g.size().y - 2.0), g, theme.text_sec);
            }

            if is_hov {
                let cat_name = chart.categories.get(ci).map_or("", String::as_str);
                tooltip = Some((Pos2::new(bar_r.center().x, bar_r.min.y), format!("{cat_name} · {}: {}", ser.name, format_num(*val))));
            }
        }
    }
    tooltip
}

fn paint_bar_chart(ui: &Ui, chart: &ChartModel, plot: Rect, hover: Option<Pos2>, theme: &PreviewTheme) -> Option<(Pos2, String)> {
    let stacked = chart.kind == ChartKind::BarStacked;
    let (lo, hi) = value_bounds(chart, stacked);
    let cats = chart.categories.len().max(chart.series.iter().map(|s| s.values.len()).max().unwrap_or(0));
    if cats == 0 || chart.series.is_empty() {
        return None;
    }

    let p = ui.painter();
    for t in 0..=4 {
        let frac = t as f32 / 4.0;
        let x = plot.min.x + frac * plot.width();
        let val = lo + f64::from(frac) * (hi - lo);
        p.line_segment([Pos2::new(x, plot.min.y), Pos2::new(x, plot.max.y)], Stroke::new(1.0, theme.divider.gamma_multiply(0.75)));
        let g = p.layout_no_wrap(format_num(val), FontId::proportional(10.0), theme.text_muted);
        p.galley(Pos2::new(x - g.size().x * 0.5, plot.max.y + 4.0), g, theme.text_muted);
    }

    let x_of = |v: f64| -> f32 { plot.min.x + ((v - lo) / (hi - lo)) as f32 * plot.width() };
    let zero_x = x_of(0.0).clamp(plot.min.x, plot.max.x);
    let slot_h = plot.height() / cats as f32;
    let mut tooltip = None;

    for ci in 0..cats {
        let cat_name = chart.categories.get(ci).map_or("", String::as_str);
        let gy = plot.min.y + (ci as f32 + 0.5) * slot_h;
        let cg = p.layout_no_wrap(cat_name.to_owned(), FontId::proportional(10.5), theme.text_sec);
        p.galley(Pos2::new(plot.min.x - cg.size().x - 6.0, gy - cg.size().y * 0.5), cg, theme.text_sec);

        let group_h = (slot_h * 0.72).max(4.0);
        let group_y = plot.min.y + ci as f32 * slot_h + (slot_h - group_h) * 0.5;
        let mut stack = 0.0f64;

        for (si, ser) in chart.series.iter().enumerate() {
            let Some(Some(val)) = ser.values.get(ci) else {
                continue;
            };
            if !val.is_finite() {
                continue;
            }
            let (by, bh, x0, x1) = if stacked {
                let prev = stack;
                stack += *val;
                (group_y + group_h * 0.14, group_h * 0.72, x_of(prev), x_of(stack))
            } else {
                let bh = (group_h / chart.series.len().max(1) as f32 - 1.5).max(3.0);
                let by = group_y + si as f32 * (group_h / chart.series.len().max(1) as f32);
                let ex = x_of(*val);
                (by, bh, ex.min(zero_x), ex.max(zero_x))
            };
            let r = Rect::from_min_max(Pos2::new(x0, by), Pos2::new(x1.max(x0 + 1.5), by + bh));
            let is_hov = hover.is_some_and(|hp| r.contains(hp));
            p.rect_filled(r, CornerRadius { nw: 0, ne: 3, sw: 0, se: 3 }, series_color(chart, si));
            if is_hov {
                tooltip = Some((Pos2::new(r.max.x, r.center().y), format!("{cat_name} · {}: {}", ser.name, format_num(*val))));
            }
        }
    }
    tooltip
}

fn paint_line_area_chart(ui: &Ui, chart: &ChartModel, plot: Rect, hover: Option<Pos2>, theme: &PreviewTheme) -> Option<(Pos2, String)> {
    let (lo, hi) = value_bounds(chart, false);
    paint_y_grid_and_axes(ui, plot, lo, hi, theme);
    let cats = chart.categories.len().max(chart.series.iter().map(|s| s.values.len()).max().unwrap_or(0));
    if cats == 0 || chart.series.is_empty() {
        return None;
    }
    paint_x_categories(ui, plot, &chart.categories, theme);

    let y_of = |v: f64| -> f32 { plot.max.y - ((v - lo) / (hi - lo)) as f32 * plot.height() };
    let slot_w = plot.width() / cats as f32;
    let p = ui.painter();
    let is_area = chart.kind == ChartKind::Area;
    let mut tooltip = None;

    for (si, ser) in chart.series.iter().enumerate() {
        let col = series_color(chart, si);
        let mut pts = Vec::new();
        for (ci, ov) in ser.values.iter().enumerate() {
            if let Some(v) = ov
                && v.is_finite()
            {
                let x = plot.min.x + (ci as f32 + 0.5) * slot_w;
                let y = y_of(*v);
                pts.push((ci, *v, Pos2::new(x, y)));
            }
        }
        if is_area && pts.len() >= 2 {
            let mut poly: Vec<Pos2> = pts.iter().map(|(_, _, pt)| *pt).collect();
            poly.push(Pos2::new(pts[pts.len() - 1].2.x, plot.max.y));
            poly.push(Pos2::new(pts[0].2.x, plot.max.y));
            p.add(Shape::convex_polygon(poly, col.gamma_multiply(0.20), Stroke::NONE));
        }
        if pts.len() >= 2 {
            let line_pts: Vec<Pos2> = pts.iter().map(|(_, _, pt)| *pt).collect();
            p.add(Shape::line(line_pts, Stroke::new(2.2, col)));
        }
        for &(ci, v, pt) in &pts {
            let is_hov = hover.is_some_and(|hp| hp.distance(pt) <= 8.0);
            if ser.markers || is_hov {
                let rad = if is_hov { 4.8 } else { 3.2 };
                p.circle_filled(pt, rad, col);
                p.circle_stroke(pt, rad, Stroke::new(1.2, Color32::WHITE));
            }
            if is_hov {
                let cat_name = chart.categories.get(ci).map_or("", String::as_str);
                tooltip = Some((pt, format!("{cat_name} · {}: {}", ser.name, format_num(v))));
            }
        }
    }
    tooltip
}

fn paint_scatter_chart(ui: &Ui, chart: &ChartModel, plot: Rect, hover: Option<Pos2>, theme: &PreviewTheme) -> Option<(Pos2, String)> {
    let (y_lo, y_hi) = value_bounds(chart, false);
    paint_y_grid_and_axes(ui, plot, y_lo, y_hi, theme);

    let mut x_lo = f64::INFINITY;
    let mut x_hi = f64::NEG_INFINITY;
    for ser in &chart.series {
        for (i, _) in ser.values.iter().enumerate() {
            let xv = scatter_x(chart, ser, i);
            if xv.is_finite() {
                x_lo = x_lo.min(xv);
                x_hi = x_hi.max(xv);
            }
        }
    }
    if !x_lo.is_finite() || (x_hi - x_lo).abs() < 1e-9 {
        x_lo = 0.0;
        x_hi = 10.0;
    }

    let p = ui.painter();
    let mut tooltip = None;
    for (si, ser) in chart.series.iter().enumerate() {
        let col = series_color(chart, si);
        for (i, ov) in ser.values.iter().enumerate() {
            if let Some(yv) = ov
                && yv.is_finite()
            {
                let xv = scatter_x(chart, ser, i);
                let px = plot.min.x + ((xv - x_lo) / (x_hi - x_lo)) as f32 * plot.width();
                let py = plot.max.y - ((*yv - y_lo) / (y_hi - y_lo)) as f32 * plot.height();
                let pt = Pos2::new(px, py);
                let is_hov = hover.is_some_and(|hp| hp.distance(pt) <= 8.0);
                p.circle_filled(pt, if is_hov { 5.2 } else { 3.8 }, col);
                if is_hov {
                    tooltip = Some((pt, format!("{} ({}, {})", ser.name, format_num(xv), format_num(*yv))));
                }
            }
        }
    }
    tooltip
}

fn scatter_x(chart: &ChartModel, ser: &craft_preview::ChartSeriesData, idx: usize) -> f64 {
    ser.x_values
        .get(idx)
        .copied()
        .flatten()
        .or_else(|| chart.categories.get(idx).and_then(|s| s.trim().parse::<f64>().ok()))
        .unwrap_or((idx + 1) as f64)
}

fn paint_pie_chart(ui: &Ui, chart: &ChartModel, plot: Rect, hover: Option<Pos2>, theme: &PreviewTheme) -> Option<(Pos2, String)> {
    let ser = chart.series.first()?;
    let vals: Vec<(usize, f64)> =
        ser.values.iter().enumerate().filter_map(|(i, v)| v.filter(|x| x.is_finite() && *x > 0.0).map(|x| (i, x))).collect();
    let total: f64 = vals.iter().map(|(_, v)| *v).sum();
    if total <= 0.0 {
        return None;
    }

    let radius = (plot.width().min(plot.height()) * 0.44).max(28.0);
    let center = plot.center();
    let p = ui.painter();
    let mut start_ang = -TAU * 0.25;
    let mut tooltip = None;

    for (slice_idx, (cat_idx, val)) in vals.iter().enumerate() {
        let sweep = (*val / total) as f32 * TAU;
        let end_ang = start_ang + sweep;
        let col = PALETTE[slice_idx % PALETTE.len()];
        let segs = ((sweep * 20.0).ceil() as usize).clamp(4, 40);

        let mut pts = Vec::with_capacity(segs + 2);
        pts.push(center);
        for s in 0..=segs {
            let a = start_ang + sweep * (s as f32 / segs as f32);
            pts.push(Pos2::new(center.x + radius * a.cos(), center.y + radius * a.sin()));
        }
        p.add(Shape::convex_polygon(pts, col, Stroke::new(1.0, if theme.is_dark { theme.sidebar_bg } else { Color32::WHITE })));

        let mid_ang = start_ang + sweep * 0.5;
        let pct = (*val / total) * 100.0;
        if pct >= 7.0 {
            let lx = center.x + radius * 0.66 * mid_ang.cos();
            let ly = center.y + radius * 0.66 * mid_ang.sin();
            let g = p.layout_no_wrap(format!("{pct:.0}%"), FontId::proportional(10.0), Color32::WHITE);
            p.galley(Pos2::new(lx - g.size().x * 0.5, ly - g.size().y * 0.5), g, Color32::WHITE);
        }

        if let Some(hp) = hover {
            let dv = hp - center;
            let dist = dv.length();
            if dist <= radius {
                let mut ang = dv.y.atan2(dv.x);
                if ang < -TAU * 0.25 {
                    ang += TAU;
                }
                if ang >= start_ang && ang <= end_ang {
                    let cname = chart.categories.get(*cat_idx).map_or("", String::as_str);
                    tooltip = Some((hp, format!("{cname}: {} ({pct:.1}%)", format_num(*val))));
                }
            }
        }
        start_ang = end_ang;
    }

    if chart.kind == ChartKind::Doughnut {
        let hole_bg = if theme.is_dark { theme.sidebar_bg } else { Color32::WHITE };
        p.circle_filled(center, radius * 0.52, hole_bg);
    }
    tooltip
}

fn paint_legend(ui: &Ui, chart: &ChartModel, rect: Rect, theme: &PreviewTheme) {
    let p = ui.painter();
    let is_pie = matches!(chart.kind, ChartKind::Pie | ChartKind::Doughnut);
    let entries: Vec<(String, Color32)> = if is_pie {
        chart.categories.iter().enumerate().take(8).map(|(i, c)| (c.clone(), PALETTE[i % PALETTE.len()])).collect()
    } else {
        chart.series.iter().enumerate().take(8).map(|(i, s)| (s.name.clone(), series_color(chart, i))).collect()
    };

    let mut total_w = 0.0f32;
    let mut galleys = Vec::new();
    for (name, col) in entries {
        let g = p.layout_no_wrap(name, FontId::proportional(10.5), theme.text_sec);
        total_w += 14.0 + g.size().x + 12.0;
        galleys.push((g, col));
    }
    let mut x = (rect.center().x - total_w * 0.5).max(rect.min.x);
    let cy = rect.center().y;
    for (g, col) in galleys {
        if x + 14.0 + g.size().x > rect.max.x + 4.0 {
            break;
        }
        p.rect_filled(Rect::from_center_size(Pos2::new(x + 4.0, cy), Vec2::splat(8.0)), CornerRadius::same(2), col);
        p.galley(Pos2::new(x + 12.0, cy - g.size().y * 0.5), g.clone(), theme.text_sec);
        x += 14.0 + g.size().x + 12.0;
    }
}

fn paint_hover_tooltip(ui: &Ui, pos: Pos2, text: &str, bounds: Rect, theme: &PreviewTheme) {
    let p = ui.painter();
    let fg = if theme.is_dark { Color32::WHITE } else { Color32::from_rgb(0x18, 0x18, 0x1B) };
    let bg = if theme.is_dark { Color32::from_rgb(0x1E, 0x20, 0x28) } else { Color32::from_rgba_unmultiplied(255, 255, 255, 245) };
    let g = p.layout_no_wrap(text.to_owned(), FontId::proportional(11.0), fg);
    let sz = g.size() + Vec2::new(14.0, 8.0);
    let tip_x = (pos.x - sz.x * 0.5).clamp(bounds.min.x + 4.0, (bounds.max.x - sz.x - 4.0).max(bounds.min.x + 4.0));
    let tip_y = (pos.y - sz.y - 8.0).max(bounds.min.y + 4.0);
    let r = Rect::from_min_size(Pos2::new(tip_x, tip_y), sz);
    p.rect_filled(r, CornerRadius::same(5), bg);
    p.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
    p.galley(Pos2::new(r.min.x + 7.0, r.min.y + 4.0), g, fg);
}

/// Renders a neutral [`VectorGraphic`] (SmartArt / complex chart primitives) scaled cleanly to `max_w`.
pub fn show_vector_graphic(ui: &mut Ui, graphic: &VectorGraphic, max_w: f32, theme: &PreviewTheme) {
    let gw = graphic.width_pt.max(10.0);
    let gh = graphic.height_pt.max(10.0);
    let target_w = max_w.clamp(220.0, 680.0);
    let scale = (target_w / gw).min(1.6);
    let draw_w = gw * scale;
    let draw_h = (gh * scale).clamp(80.0, 420.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(draw_w, draw_h), Sense::hover());

    let p = ui.painter();
    let sx = rect.width() / gw;
    let sy = rect.height() / gh;
    p.rect_filled(rect, CornerRadius::same(6), if theme.is_dark { theme.sidebar_bg } else { Color32::WHITE });
    p.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);

    for item in &graphic.items {
        match item {
            VectorGraphicItem::Rect { rect: r, fill, stroke, stroke_width, round } => {
                let sr = scale_rect(rect.min, *r, sx, sy);
                let cr = if *round { CornerRadius::same(6) } else { CornerRadius::same(1) };
                if let Some([r0, g0, b0, a0]) = fill {
                    p.rect_filled(sr, cr, Color32::from_rgba_unmultiplied(*r0, *g0, *b0, *a0));
                }
                if let Some([r0, g0, b0]) = stroke {
                    p.rect_stroke(sr, cr, Stroke::new((stroke_width * sx).max(0.8), Color32::from_rgb(*r0, *g0, *b0)), egui::StrokeKind::Inside);
                }
            }
            VectorGraphicItem::Ellipse { rect: r, fill, stroke, stroke_width } => {
                let sr = scale_rect(rect.min, *r, sx, sy);
                let rad = sr.width().min(sr.height()) * 0.5;
                if let Some([r0, g0, b0, a0]) = fill {
                    p.circle_filled(sr.center(), rad, Color32::from_rgba_unmultiplied(*r0, *g0, *b0, *a0));
                }
                if let Some([r0, g0, b0]) = stroke {
                    p.circle_stroke(sr.center(), rad, Stroke::new((stroke_width * sx).max(0.8), Color32::from_rgb(*r0, *g0, *b0)));
                }
            }
            VectorGraphicItem::Polyline { points, closed, fill, stroke, stroke_width } => {
                let pts: Vec<Pos2> = points.iter().map(|[x, y]| Pos2::new(rect.min.x + x * sx, rect.min.y + y * sy)).collect();
                if *closed
                    && pts.len() >= 3
                    && let Some([r0, g0, b0, a0]) = fill
                {
                    let st = stroke.map_or(Stroke::NONE, |[sr, sg, sb]| Stroke::new((stroke_width * sx).max(0.8), Color32::from_rgb(sr, sg, sb)));
                    p.add(Shape::convex_polygon(pts, Color32::from_rgba_unmultiplied(*r0, *g0, *b0, *a0), st));
                } else if let Some([r0, g0, b0]) = stroke {
                    p.add(Shape::line(pts, Stroke::new((stroke_width * sx).max(0.9), Color32::from_rgb(*r0, *g0, *b0))));
                }
            }
            VectorGraphicItem::Text { rect: r, text, size, color, align, .. } => {
                let sr = scale_rect(rect.min, *r, sx, sy);
                let col = Color32::from_rgb(color[0], color[1], color[2]);
                let g = p.layout_no_wrap(text.clone(), FontId::proportional((size * sx).clamp(8.5, 22.0)), col);
                let tx = match align {
                    TextAlign::Left | TextAlign::Justify => sr.min.x,
                    TextAlign::Center => sr.center().x - g.size().x * 0.5,
                    TextAlign::Right => sr.max.x - g.size().x,
                };
                p.galley(Pos2::new(tx, sr.center().y - g.size().y * 0.5), g, col);
            }
        }
    }
}

fn scale_rect(origin: Pos2, r: [f32; 4], sx: f32, sy: f32) -> Rect {
    Rect::from_min_size(Pos2::new(origin.x + r[0] * sx, origin.y + r[1] * sy), Vec2::new(r[2] * sx, r[3] * sy))
}

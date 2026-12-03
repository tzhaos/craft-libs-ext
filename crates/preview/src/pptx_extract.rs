//! High-fidelity PowerPoint (`.pptx`) slide extractor producing 16:9 positioned visual elements
//! (backgrounds, shapes, styled text bodies, embedded images, tables, and DrawingML vector charts).

use std::collections::BTreeMap;

use craft_drawingml::chart::{Chart as DmlChart, ChartType as DmlChartType};
use craft_drawingml::color::{ColorScheme, Rgba};
use craft_drawingml::style::Fill;
use craft_drawingml::text::Align as DmlAlign;
use craft_pptx::{Background, MediaId, Presentation, Shape, ShapeKind, Slide};

use crate::document::{DocumentContent, MAX_PPTX_SLIDES, MAX_TABLE_COLS, MAX_TABLE_ROWS, PresentationSlide};
use crate::image_diff::RgbaBitmap;
use crate::media_decode::decode_embedded_media;
use crate::rich_doc::{
    ChartKind, ChartModel, ChartSeriesData, RichInline, RichSpan, RichTable, RichTableCell, SlideElement, SlideParagraph, TextAlign,
};

/// Parses a `.pptx` / `.potx` / `.ppsx` byte buffer into positioned visual slides + plain text.
pub fn parse_pptx_rich(bytes: &[u8]) -> Result<(DocumentContent, String), String> {
    let pres = craft_pptx::import(bytes, &craft_pptx::Plain).map_err(|e| format!("PPTX read error: {e}"))?;
    let title = (!pres.props.title.trim().is_empty()).then(|| pres.props.title.trim().to_owned());
    let total_slides = pres.slides.len();
    let truncated = total_slides > MAX_PPTX_SLIDES;

    let width_pt = if pres.slide_size.width.is_finite() && pres.slide_size.width > 10.0 { pres.slide_size.width as f32 } else { 960.0 };
    let height_pt = if pres.slide_size.height.is_finite() && pres.slide_size.height > 10.0 { pres.slide_size.height as f32 } else { 540.0 };

    let scheme = pres.masters.first().map(|m| m.scheme()).unwrap_or_else(|| craft_drawingml::theme::Theme::default().colors);
    let media_map = build_media_cache(&pres);

    let mut slides = Vec::new();
    let mut plain_lines = Vec::new();

    for (idx, slide) in pres.slides.iter().take(MAX_PPTX_SLIDES).enumerate() {
        let slide_title = slide.title().trim().to_owned();
        let background = resolve_slide_background(&pres, slide, &scheme);
        let mut paragraphs = Vec::new();
        let mut tables = Vec::new();
        let mut elements = Vec::new();

        extract_slide_elements(slide, &scheme, &media_map, &slide_title, &mut paragraphs, &mut tables, &mut elements, width_pt, height_pt);

        let notes = slide.notes_text().trim().to_owned();
        plain_lines.push(format!("--- Slide {} ---", idx + 1));
        if !slide_title.is_empty() {
            plain_lines.push(slide_title.clone());
        }
        for p in &paragraphs {
            plain_lines.push(p.clone());
        }
        if !notes.is_empty() {
            plain_lines.push(format!("Notes: {notes}"));
        }

        slides.push(PresentationSlide { index: idx + 1, title: slide_title, paragraphs, tables, notes, width_pt, height_pt, background, elements });
    }

    Ok((DocumentContent::Presentation { title, slides, total_slides, truncated }, plain_lines.join("\n")))
}

fn build_media_cache(pres: &Presentation) -> BTreeMap<MediaId, RgbaBitmap> {
    let mut map = BTreeMap::new();
    for item in pres.media.iter().take(64) {
        if let Some(bmp) = decode_embedded_media(&item.name, &item.data) {
            map.insert(item.id, bmp);
        }
    }
    map
}

fn resolve_slide_background(pres: &Presentation, slide: &Slide, scheme: &ColorScheme) -> Option<[u8; 3]> {
    if let Some(rgb) = slide.background.as_ref().and_then(|b| resolve_background_rgb(b, scheme)) {
        return Some(rgb);
    }
    if let Some(master) = pres.masters.first() {
        if let Some(layout) = master.layout(slide.layout)
            && let Some(rgb) = layout.background.as_ref().and_then(|b| resolve_background_rgb(b, scheme))
        {
            return Some(rgb);
        }
        if let Some(rgb) = master.background.as_ref().and_then(|b| resolve_background_rgb(b, scheme)) {
            return Some(rgb);
        }
    }
    None
}

fn resolve_background_rgb(bg: &Background, scheme: &ColorScheme) -> Option<[u8; 3]> {
    match bg {
        Background::Fill { fill } => resolve_fill_rgba(fill, scheme).map(|c| [c[0], c[1], c[2]]),
        Background::Ref { color, .. } => {
            let c = color.resolve(scheme, None);
            Some([c.r, c.g, c.b])
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn extract_slide_elements(
    slide: &Slide,
    scheme: &ColorScheme,
    media_map: &BTreeMap<MediaId, RgbaBitmap>,
    slide_title: &str,
    paragraphs: &mut Vec<String>,
    tables: &mut Vec<Vec<Vec<String>>>,
    elements: &mut Vec<SlideElement>,
    slide_w: f32,
    slide_h: f32,
) {
    let mut fallback_y = 48.0f32;
    craft_pptx::walk(&slide.shapes, &mut |shape, _depth| {
        if shape.hidden || shape.is_group() {
            return;
        }
        let rect = resolve_shape_rect(shape, slide_w, slide_h, &mut fallback_y);

        match &shape.kind {
            ShapeKind::Table(tbl) => {
                let (plain_rows, rich_tbl) = extract_dml_table(tbl);
                if !plain_rows.is_empty() {
                    tables.push(plain_rows);
                    elements.push(SlideElement::Table { rect, table: rich_tbl });
                }
            }
            ShapeKind::Chart(chart) => {
                let model = dml_chart_to_model(chart, scheme, rect[2], rect[3]);
                elements.push(SlideElement::Chart { rect, chart: model });
            }
            ShapeKind::Picture { fill } => {
                let bmp = fill.svg.and_then(|id| media_map.get(&id)).or_else(|| media_map.get(&fill.media));
                if let Some(bitmap) = bmp {
                    elements.push(SlideElement::Image { rect, bitmap: bitmap.clone() });
                }
            }
            ShapeKind::Opaque { preview: Some(id), .. } => {
                if let Some(bitmap) = media_map.get(id) {
                    elements.push(SlideElement::Image { rect, bitmap: bitmap.clone() });
                }
            }
            _ => {
                let slide_paras = extract_shape_paragraphs(shape, scheme, slide_title, paragraphs);
                let fill = shape.fill.as_ref().and_then(|f| resolve_fill_rgba(f, scheme));
                let stroke = shape.line.as_ref().and_then(|l| l.fill.as_ref()).and_then(|f| resolve_fill_rgba(f, scheme)).map(|c| [c[0], c[1], c[2]]);
                let stroke_width = shape.line.as_ref().and_then(|l| l.width).unwrap_or(1.0) as f32;
                let rounded = shape.geom.preset_name().is_some_and(|n| n.contains("round") || n.contains("Round"));
                if !slide_paras.is_empty() || fill.is_some() || stroke.is_some() {
                    elements.push(SlideElement::Shape { rect, fill, stroke, stroke_width, rounded, paragraphs: slide_paras });
                }
            }
        }
    });
}

fn resolve_shape_rect(shape: &Shape, slide_w: f32, slide_h: f32, fallback_y: &mut f32) -> [f32; 4] {
    if let Some(xf) = shape.xfrm
        && xf.w.is_finite()
        && xf.h.is_finite()
        && xf.w > 1.0
        && xf.h > 1.0
    {
        return [xf.x as f32, xf.y as f32, xf.w as f32, xf.h as f32];
    }
    if shape.ph_type().is_some_and(craft_pptx::PhType::is_title) {
        return [slide_w * 0.06, slide_h * 0.07, slide_w * 0.88, slide_h * 0.16];
    }
    let y = *fallback_y;
    *fallback_y = (y + slide_h * 0.18).min(slide_h * 0.78);
    [slide_w * 0.06, y.max(slide_h * 0.25), slide_w * 0.88, slide_h * 0.58]
}

fn extract_shape_paragraphs(shape: &Shape, scheme: &ColorScheme, slide_title: &str, plain_paragraphs: &mut Vec<String>) -> Vec<SlideParagraph> {
    let Some(body) = shape.text.as_ref() else {
        return Vec::new();
    };
    let is_title = shape.ph_type().is_some_and(craft_pptx::PhType::is_title);
    let default_size = if is_title { 28.0 } else { 15.0 };

    let mut out = Vec::new();
    for para in &body.paragraphs {
        let mut text = String::new();
        let mut bold = is_title;
        let mut italic = false;
        let mut font_size = default_size;
        let mut color: Option<[u8; 3]> = None;

        for run in &para.runs {
            if !run.text.is_empty() {
                text.push_str(&run.text);
                if let Some(b) = run.props.bold {
                    bold = b;
                }
                if let Some(it) = run.props.italic {
                    italic = it;
                }
                if let Some(sz) = run.props.size
                    && sz.is_finite()
                    && sz > 4.0
                {
                    font_size = sz as f32;
                }
                if color.is_none()
                    && let Some(fill) = run.props.fill.as_ref()
                    && let Some(c) = resolve_fill_rgba(fill, scheme)
                {
                    color = Some([c[0], c[1], c[2]]);
                }
            }
        }

        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !is_title && trimmed != slide_title {
            plain_paragraphs.push(trimmed.to_owned());
        }
        let align = match para.props.align {
            Some(DmlAlign::Center) => TextAlign::Center,
            Some(DmlAlign::Right) => TextAlign::Right,
            Some(DmlAlign::Justify | DmlAlign::Distributed) => TextAlign::Justify,
            _ => TextAlign::Left,
        };
        let bullet = para.props.bullet.is_some() && !matches!(para.props.bullet, Some(craft_drawingml::text::Bullet::None));
        out.push(SlideParagraph { text: trimmed.to_owned(), font_size, bold, italic, color, align, bullet });
    }
    out
}

fn extract_dml_table(tbl: &craft_drawingml::table::Table) -> (Vec<Vec<String>>, RichTable) {
    let mut plain_rows = Vec::new();
    let mut rich_rows = Vec::new();
    for (r_idx, row) in tbl.rows.iter().take(MAX_TABLE_ROWS).enumerate() {
        let mut p_cells = Vec::new();
        let mut r_cells = Vec::new();
        for cell in row.cells.iter().take(MAX_TABLE_COLS) {
            let t = cell.text.text().trim().to_owned();
            p_cells.push(t.clone());
            r_cells.push(RichTableCell {
                text: t.clone(),
                inlines: vec![RichInline::Text(RichSpan { text: t, bold: r_idx == 0, ..Default::default() })],
                col_span: usize::try_from(cell.grid_span.max(1)).unwrap_or(1),
                v_merge_continue: cell.v_merge,
                align: TextAlign::Left,
                shading: None,
                bold: r_idx == 0,
            });
        }
        plain_rows.push(p_cells);
        rich_rows.push(r_cells);
    }
    let col_count = tbl.cols.len().max(plain_rows.iter().map(Vec::len).max().unwrap_or(0));
    let mut weights: Vec<f32> =
        (0..col_count).map(|i| tbl.cols.get(i).copied().filter(|w| w.is_finite() && *w > 1.0).unwrap_or(100.0) as f32).collect();
    let sum: f32 = weights.iter().sum();
    if sum > 0.0 {
        for w in &mut weights {
            *w /= sum;
        }
    }
    (plain_rows, RichTable { grid_weights: weights, rows: rich_rows, header_rows: 1, three_line: false })
}

/// Converts a DrawingML [`DmlChart`] (used in PPTX and XLSX) into a unified [`ChartModel`].
#[must_use]
pub fn dml_chart_to_model(chart: &DmlChart, scheme: &ColorScheme, w_pt: f32, h_pt: f32) -> ChartModel {
    let kind = match chart.kind {
        DmlChartType::Column | DmlChartType::Histogram | DmlChartType::Pareto | DmlChartType::Waterfall | DmlChartType::Combo => ChartKind::Column,
        DmlChartType::StackedColumn | DmlChartType::PercentColumn => ChartKind::ColumnStacked,
        DmlChartType::Bar | DmlChartType::Funnel => ChartKind::Bar,
        DmlChartType::StackedBar | DmlChartType::PercentBar => ChartKind::BarStacked,
        DmlChartType::Line | DmlChartType::LineMarkers | DmlChartType::StackedLine | DmlChartType::Radar => ChartKind::Line,
        DmlChartType::Area | DmlChartType::StackedArea | DmlChartType::FilledRadar => ChartKind::Area,
        DmlChartType::Pie => ChartKind::Pie,
        DmlChartType::Doughnut => ChartKind::Doughnut,
        DmlChartType::Scatter | DmlChartType::Bubble => ChartKind::Scatter,
        _ => ChartKind::Column,
    };

    let series = chart
        .series
        .iter()
        .map(|s| {
            let color = s
                .fill
                .as_ref()
                .and_then(|f| resolve_fill_rgba(f, scheme))
                .or_else(|| s.line.as_ref().and_then(|l| l.fill.as_ref()).and_then(|f| resolve_fill_rgba(f, scheme)))
                .map(|c| [c[0], c[1], c[2]]);
            ChartSeriesData {
                name: s.name.clone(),
                values: s.values.clone(),
                x_values: s.x_values.clone(),
                color,
                smooth: s.smooth,
                markers: s.marker.as_deref() != Some("none"),
            }
        })
        .collect();

    ChartModel {
        kind,
        title: chart.title.clone(),
        categories: chart.categories.clone(),
        series,
        show_legend: chart.legend.is_some(),
        show_data_labels: chart.data_labels,
        y_title: chart.axis_titles.1.clone(),
        x_title: chart.axis_titles.0.clone(),
        width_pt: w_pt.max(240.0),
        height_pt: h_pt.max(160.0),
    }
}

fn resolve_fill_rgba(fill: &Fill, scheme: &ColorScheme) -> Option<[u8; 4]> {
    match fill {
        Fill::Solid { color } => {
            let Rgba { r, g, b, a } = color.resolve(scheme, None);
            let alpha = (color.alpha() * (f64::from(a) / 255.0) * 255.0).round().clamp(0.0, 255.0) as u8;
            Some([r, g, b, alpha])
        }
        Fill::Gradient(g) => g.sorted_stops().first().map(|st| {
            let Rgba { r, g, b, a } = st.color.resolve(scheme, None);
            [r, g, b, a]
        }),
        _ => None,
    }
}

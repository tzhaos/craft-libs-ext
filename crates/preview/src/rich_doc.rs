//! Rich read-only document model structures shared between `craft-preview` parsers and
//! `craft-preview-ui` renderers (2D math ASTs, vector charts, vector graphics, merged tables,
//! embedded images/OLE math bitmaps, footnotes, and positioned PPTX slides).

use craft_math::math::MNode;

use crate::image_diff::RgbaBitmap;

/// Horizontal alignment for paragraphs, headings, table cells, and slide text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

/// Inline formatted text run inside a Word, Markdown, or RTF block.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RichSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub strike: bool,
    pub underline: bool,
    pub super_script: bool,
    pub sub_script: bool,
    pub font_size: Option<f32>,
    pub color: Option<[u8; 3]>,
    pub highlight: Option<[u8; 3]>,
}

/// An inline element flowing inside a paragraph or table cell.
#[derive(Clone, Debug)]
pub enum RichInline {
    Text(RichSpan),
    /// True 2D mathematical expression (`craft-math` AST, from Word OMML or Markdown LaTeX).
    Math {
        nodes: Vec<MNode>,
        linear: String,
    },
    /// Inline raster or metafile image (including MathType 7 OLE equation previews).
    Image {
        bitmap: RgbaBitmap,
        width_pt: f32,
        height_pt: f32,
        alt: String,
        is_ole_math: bool,
    },
    /// Footnote / endnote superscript marker (e.g. `1`, `*`).
    FootnoteRef(String),
}

/// Normalized chart type shared by Word (`ChartSpec`) and PowerPoint/Excel (`craft_drawingml::chart::Chart`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChartKind {
    #[default]
    Column,
    ColumnStacked,
    Bar,
    BarStacked,
    Line,
    Area,
    Pie,
    Doughnut,
    Scatter,
}

/// One data series inside a [`ChartModel`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChartSeriesData {
    pub name: String,
    pub values: Vec<Option<f64>>,
    pub x_values: Vec<Option<f64>>,
    pub color: Option<[u8; 3]>,
    pub smooth: bool,
    pub markers: bool,
}

/// Self-contained chart specification ready for interactive vector rendering.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChartModel {
    pub kind: ChartKind,
    pub title: Option<String>,
    pub categories: Vec<String>,
    pub series: Vec<ChartSeriesData>,
    pub show_legend: bool,
    pub show_data_labels: bool,
    pub y_title: Option<String>,
    pub x_title: Option<String>,
    pub width_pt: f32,
    pub height_pt: f32,
}

/// Neutral vector primitive extracted from `craft_wordmodel::graphic::Graphic` (SmartArt / complex charts).
#[derive(Clone, Debug, PartialEq)]
pub enum VectorGraphicItem {
    Rect { rect: [f32; 4], fill: Option<[u8; 4]>, stroke: Option<[u8; 3]>, stroke_width: f32, round: bool },
    Ellipse { rect: [f32; 4], fill: Option<[u8; 4]>, stroke: Option<[u8; 3]>, stroke_width: f32 },
    Polyline { points: Vec<[f32; 2]>, closed: bool, fill: Option<[u8; 4]>, stroke: Option<[u8; 3]>, stroke_width: f32 },
    Text { rect: [f32; 4], text: String, size: f32, color: [u8; 3], bold: bool, align: TextAlign },
}

/// A vector diagram or SmartArt graphic with coordinate dimensions in points.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VectorGraphic {
    pub width_pt: f32,
    pub height_pt: f32,
    pub items: Vec<VectorGraphicItem>,
}

/// One cell inside a [`RichTable`].
#[derive(Clone, Debug, Default)]
pub struct RichTableCell {
    pub text: String,
    pub inlines: Vec<RichInline>,
    pub col_span: usize,
    pub v_merge_continue: bool,
    pub align: TextAlign,
    pub shading: Option<[u8; 3]>,
    pub bold: bool,
}

/// Rich table preserving proportional column widths, merged cells, header rows, and border style.
#[derive(Clone, Debug, Default)]
pub struct RichTable {
    pub grid_weights: Vec<f32>,
    pub rows: Vec<Vec<RichTableCell>>,
    pub header_rows: usize,
    pub three_line: bool,
}

/// One paragraph of styled text inside a PowerPoint slide shape.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlideParagraph {
    pub text: String,
    pub font_size: f32,
    pub bold: bool,
    pub italic: bool,
    pub color: Option<[u8; 3]>,
    pub align: TextAlign,
    pub bullet: bool,
}

/// Positioned visual element on a PowerPoint slide canvas (coordinates in slide points `[x, y, w, h]`).
#[derive(Clone, Debug)]
pub enum SlideElement {
    Shape { rect: [f32; 4], fill: Option<[u8; 4]>, stroke: Option<[u8; 3]>, stroke_width: f32, rounded: bool, paragraphs: Vec<SlideParagraph> },
    Image { rect: [f32; 4], bitmap: RgbaBitmap },
    Table { rect: [f32; 4], table: RichTable },
    Chart { rect: [f32; 4], chart: ChartModel },
}

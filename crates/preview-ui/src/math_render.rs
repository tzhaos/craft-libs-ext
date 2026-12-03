//! Native 2D mathematical formula layout & vector painter for [`craft_math::MNode`] ASTs.
//!
//! Powers both Word OMML equations and Markdown `$...$` / `$$...$$` LaTeX equations with
//! recursive box metrics (`width`, `ascent`, `descent`), math-axis alignment, horizontal
//! fractions, scripts, vector radicals (`√` + vinculum), n-ary limits (`∑`, `∫`, `∏`),
//! auto-scaling vector delimiters (`()`, `[]`, `{}`, `||`), matrices, accents, and overbars.

use std::collections::BTreeSet;
use std::f32::consts::PI;

use craft_math::math::{ColJc, FracKind, LimLoc, MNode, MRun, MSty, ScriptKind, is_integral};
use egui::text::LayoutJob;
use egui::{Color32, FontId, Pos2, Rect, Stroke, TextFormat, Ui, Vec2};

use crate::PreviewTheme;

const MAX_RENDER_DEPTH: usize = 24;
const SCRIPT_SCALE: f32 = 0.70;
const FRAC_SCALE: f32 = 0.86;
const MIN_MATH_SIZE: f32 = 8.0;

/// 2D typographic bounding metrics relative to the formula baseline (`y = 0`).
#[derive(Clone, Copy, Debug, Default)]
pub struct MathMetrics {
    pub width: f32,
    /// Height above the baseline (`>= 0`).
    pub ascent: f32,
    /// Depth below the baseline (`>= 0`).
    pub descent: f32,
}

impl MathMetrics {
    #[must_use]
    pub fn height(self) -> f32 {
        self.ascent + self.descent
    }
}

/// Measures a sequence of [`MNode`]s at `font_size` points.
#[must_use]
pub fn measure_math(ui: &Ui, nodes: &[MNode], font_size: f32, display: bool, theme: &PreviewTheme) -> MathMetrics {
    measure_arg(ui, nodes, font_size, display, theme, 0)
}

/// Paints a sequence of [`MNode`]s with baseline at `(origin_x, baseline_y)`.
pub fn paint_math(ui: &Ui, nodes: &[MNode], origin_x: f32, baseline_y: f32, font_size: f32, display: bool, theme: &PreviewTheme) {
    paint_arg(ui, nodes, Pos2::new(origin_x, baseline_y), font_size, display, theme, 0);
}

fn math_axis(font_size: f32) -> f32 {
    font_size * 0.30
}

fn measure_arg(ui: &Ui, arg: &[MNode], size: f32, display: bool, theme: &PreviewTheme, depth: usize) -> MathMetrics {
    if depth >= MAX_RENDER_DEPTH || arg.is_empty() {
        return MathMetrics { width: 0.0, ascent: size * 0.72, descent: size * 0.22 };
    }
    let mut w = 0.0f32;
    let mut asc = size * 0.68;
    let mut desc = size * 0.20;
    for node in arg {
        let m = measure_node(ui, node, size, display, theme, depth + 1);
        w += m.width;
        asc = asc.max(m.ascent);
        desc = desc.max(m.descent);
    }
    MathMetrics { width: w, ascent: asc, descent: desc }
}

fn paint_arg(ui: &Ui, arg: &[MNode], origin: Pos2, size: f32, display: bool, theme: &PreviewTheme, depth: usize) {
    if depth >= MAX_RENDER_DEPTH {
        return;
    }
    let mut x = origin.x;
    for node in arg {
        let m = measure_node(ui, node, size, display, theme, depth + 1);
        paint_node(ui, node, x, origin.y, m, size, display, theme, depth + 1);
        x += m.width;
    }
}

fn measure_node(ui: &Ui, node: &MNode, size: f32, display: bool, theme: &PreviewTheme, depth: usize) -> MathMetrics {
    if depth >= MAX_RENDER_DEPTH {
        return MathMetrics::default();
    }
    match node {
        MNode::Run(r) => measure_run(ui, r, size, theme),
        MNode::Frac { kind, num, den } => measure_frac(ui, *kind, num, den, size, display, theme, depth),
        MNode::Script { kind, base, sub, sup } => measure_script(ui, *kind, base, sub, sup, size, display, theme, depth),
        MNode::Rad { deg, deg_hide, e } => measure_rad(ui, deg, *deg_hide, e, size, display, theme, depth),
        MNode::Nary { chr, lim_loc, sub_hide, sup_hide, sub, sup, e, .. } => {
            measure_nary(ui, *chr, *lim_loc, *sub_hide, *sup_hide, sub, sup, e, size, display, theme, depth)
        }
        MNode::Delim { beg, end, sep, elems, .. } => measure_delim(ui, *beg, *end, *sep, elems, size, display, theme, depth),
        MNode::Func { name, e } => {
            let nm = measure_arg(ui, name, size, false, theme, depth + 1);
            let em = measure_arg(ui, e, size, display, theme, depth + 1);
            MathMetrics { width: nm.width + size * 0.18 + em.width, ascent: nm.ascent.max(em.ascent), descent: nm.descent.max(em.descent) }
        }
        MNode::Lim { upper, e, lim } => {
            let em = measure_arg(ui, e, size, false, theme, depth + 1);
            let ls = (size * SCRIPT_SCALE).max(MIN_MATH_SIZE);
            let lm = measure_arg(ui, lim, ls, false, theme, depth + 1);
            let w = em.width.max(lm.width) + 2.0;
            if *upper {
                MathMetrics { width: w, ascent: em.ascent + lm.height() + 2.0, descent: em.descent }
            } else {
                MathMetrics { width: w, ascent: em.ascent, descent: em.descent + lm.height() + 2.0 }
            }
        }
        MNode::Acc { e, .. } => {
            let em = measure_arg(ui, e, size, display, theme, depth + 1);
            MathMetrics { width: em.width.max(size * 0.55), ascent: em.ascent + size * 0.28, descent: em.descent }
        }
        MNode::Bar { top, e } => {
            let em = measure_arg(ui, e, size, display, theme, depth + 1);
            if *top {
                MathMetrics { width: em.width + 2.0, ascent: em.ascent + size * 0.20, descent: em.descent }
            } else {
                MathMetrics { width: em.width + 2.0, ascent: em.ascent, descent: em.descent + size * 0.20 }
            }
        }
        MNode::BorderBox { e, .. } => {
            let em = measure_arg(ui, e, size, display, theme, depth + 1);
            let pad = size * 0.18;
            MathMetrics { width: em.width + pad * 2.0, ascent: em.ascent + pad, descent: em.descent + pad }
        }
        MNode::Boxed { e } => measure_arg(ui, e, size, display, theme, depth + 1),
        MNode::GroupChr { top, e, .. } => {
            let em = measure_arg(ui, e, size, display, theme, depth + 1);
            let extra = size * 0.32;
            if *top {
                MathMetrics { width: em.width + 2.0, ascent: em.ascent + extra, descent: em.descent }
            } else {
                MathMetrics { width: em.width + 2.0, ascent: em.ascent, descent: em.descent + extra }
            }
        }
        MNode::Matrix { rows, .. } => measure_matrix(ui, rows, size, theme, depth),
        MNode::EqArr { rows } => measure_eq_arr(ui, rows, size, display, theme, depth),
        MNode::Phant { zero_wid, zero_asc, zero_desc, e, .. } => {
            let mut em = measure_arg(ui, e, size, display, theme, depth + 1);
            if *zero_wid {
                em.width = 0.0;
            }
            if *zero_asc {
                em.ascent = 0.0;
            }
            if *zero_desc {
                em.descent = 0.0;
            }
            em
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_node(ui: &Ui, node: &MNode, x: f32, baseline_y: f32, m: MathMetrics, size: f32, display: bool, theme: &PreviewTheme, depth: usize) {
    if depth >= MAX_RENDER_DEPTH {
        return;
    }
    match node {
        MNode::Run(r) => paint_run(ui, r, x, baseline_y, size, theme),
        MNode::Frac { kind, num, den } => paint_frac(ui, *kind, num, den, x, baseline_y, m, size, display, theme, depth),
        MNode::Script { kind, base, sub, sup } => paint_script(ui, *kind, base, sub, sup, x, baseline_y, size, display, theme, depth),
        MNode::Rad { deg, deg_hide, e } => paint_rad(ui, deg, *deg_hide, e, x, baseline_y, m, size, display, theme, depth),
        MNode::Nary { chr, lim_loc, sub_hide, sup_hide, sub, sup, e, .. } => {
            paint_nary(ui, *chr, *lim_loc, *sub_hide, *sup_hide, sub, sup, e, x, baseline_y, size, display, theme, depth);
        }
        MNode::Delim { beg, end, sep, elems, .. } => paint_delim(ui, *beg, *end, *sep, elems, x, baseline_y, m, size, display, theme, depth),
        MNode::Func { name, e } => {
            let nm = measure_arg(ui, name, size, false, theme, depth + 1);
            paint_arg(ui, name, Pos2::new(x, baseline_y), size, false, theme, depth + 1);
            paint_arg(ui, e, Pos2::new(x + nm.width + size * 0.18, baseline_y), size, display, theme, depth + 1);
        }
        MNode::Lim { upper, e, lim } => {
            let em = measure_arg(ui, e, size, false, theme, depth + 1);
            let ls = (size * SCRIPT_SCALE).max(MIN_MATH_SIZE);
            let lm = measure_arg(ui, lim, ls, false, theme, depth + 1);
            paint_arg(ui, e, Pos2::new(x + (m.width - em.width) * 0.5, baseline_y), size, false, theme, depth + 1);
            let lim_y = if *upper { baseline_y - em.ascent - 2.0 - lm.descent } else { baseline_y + em.descent + 2.0 + lm.ascent };
            paint_arg(ui, lim, Pos2::new(x + (m.width - lm.width) * 0.5, lim_y), ls, false, theme, depth + 1);
        }
        MNode::Acc { chr, e } => {
            let em = measure_arg(ui, e, size, display, theme, depth + 1);
            paint_arg(ui, e, Pos2::new(x + (m.width - em.width) * 0.5, baseline_y), size, display, theme, depth + 1);
            // Hug the cap-height of the base glyph (with a slight italic slant nudge).
            let cap_y = baseline_y - (em.ascent - size * 0.16).max(size * 0.52);
            paint_accent(ui, *chr, x + m.width * 0.5 + size * 0.06, cap_y, em.width.min(size * 0.72), size, theme.text);
        }
        MNode::Bar { top, e } => {
            let em = measure_arg(ui, e, size, display, theme, depth + 1);
            paint_arg(ui, e, Pos2::new(x + 1.0, baseline_y), size, display, theme, depth + 1);
            let bar_y = if *top { baseline_y - em.ascent - size * 0.12 } else { baseline_y + em.descent + size * 0.12 };
            let stroke = Stroke::new((size * 0.065).clamp(0.9, 1.8), theme.text);
            ui.painter().line_segment([Pos2::new(x + 1.0, bar_y), Pos2::new(x + 1.0 + em.width, bar_y)], stroke);
        }
        MNode::BorderBox { hide, e, .. } => {
            let pad = size * 0.18;
            paint_arg(ui, e, Pos2::new(x + pad, baseline_y), size, display, theme, depth + 1);
            let r = Rect::from_min_max(Pos2::new(x, baseline_y - m.ascent), Pos2::new(x + m.width, baseline_y + m.descent));
            let s = Stroke::new(1.0, theme.text);
            let p = ui.painter();
            if !hide[0] {
                p.line_segment([r.left_top(), r.right_top()], s);
            }
            if !hide[1] {
                p.line_segment([r.left_bottom(), r.right_bottom()], s);
            }
            if !hide[2] {
                p.line_segment([r.left_top(), r.left_bottom()], s);
            }
            if !hide[3] {
                p.line_segment([r.right_top(), r.right_bottom()], s);
            }
        }
        MNode::Boxed { e } => paint_arg(ui, e, Pos2::new(x, baseline_y), size, display, theme, depth + 1),
        MNode::GroupChr { top, e, .. } => {
            let em = measure_arg(ui, e, size, display, theme, depth + 1);
            paint_arg(ui, e, Pos2::new(x + 1.0, baseline_y), size, display, theme, depth + 1);
            let y = if *top { baseline_y - em.ascent - size * 0.12 } else { baseline_y + em.descent + size * 0.12 };
            paint_horizontal_brace(ui, x + 1.0, x + 1.0 + em.width, y, *top, size * 0.16, theme.text);
        }
        MNode::Matrix { rows, col_jc } => paint_matrix(ui, rows, col_jc, x, baseline_y, size, theme, depth),
        MNode::EqArr { rows } => paint_eq_arr(ui, rows, x, baseline_y, size, display, theme, depth),
        MNode::Phant { show, e, .. } => {
            if *show {
                paint_arg(ui, e, Pos2::new(x, baseline_y), size, display, theme, depth + 1);
            }
        }
    }
}

fn format_run_text(r: &MRun) -> String {
    let mut out = String::with_capacity(r.text.len() + 4);
    for ch in r.text.chars() {
        let mapped = match ch {
            '-' if !r.nor => '−',
            '*' if !r.nor => '·',
            other => other,
        };
        if !r.nor && is_spaced_operator(mapped) {
            out.push(' ');
            out.push(mapped);
            out.push(' ');
        } else {
            out.push(mapped);
        }
    }
    out
}

fn is_spaced_operator(c: char) -> bool {
    matches!(
        c,
        '=' | '+'
            | '−'
            | '±'
            | '∓'
            | '<'
            | '>'
            | '≤'
            | '≥'
            | '≠'
            | '≈'
            | '≡'
            | '∼'
            | '→'
            | '⇒'
            | '⇔'
            | '∈'
            | '∉'
            | '⊂'
            | '⊆'
            | '∪'
            | '∩'
    )
}

fn run_is_italic(r: &MRun, text: &str) -> bool {
    if r.nor {
        return false;
    }
    match r.sty {
        Some(MSty::Plain | MSty::Bold) => false,
        Some(MSty::Italic | MSty::BoldItalic) => true,
        None => {
            let trimmed = text.trim();
            !trimmed.is_empty() && trimmed.chars().all(|c| c.is_alphabetic() || c.is_whitespace())
        }
    }
}

const DIFF_DEL_TAG: &str = "__craft_diff_del__";
const DIFF_ADD_TAG: &str = "__craft_diff_add__";

/// Clones `nodes` and tags leaf `MNode::Run`s whose DFS indices appear in `changed_leaves`
/// so [`paint_math`] renders crisp red/green diff highlight pills inside the 2D formula.
#[must_use]
pub fn annotate_math_diff_nodes(nodes: &[MNode], changed_leaves: &BTreeSet<usize>, is_new_side: bool) -> Vec<MNode> {
    let mut idx = 0usize;
    let tag = if is_new_side { DIFF_ADD_TAG } else { DIFF_DEL_TAG };
    annotate_arg(nodes, changed_leaves, tag, &mut idx)
}

fn annotate_arg(nodes: &[MNode], changed: &BTreeSet<usize>, tag: &str, idx: &mut usize) -> Vec<MNode> {
    nodes
        .iter()
        .map(|node| match node {
            MNode::Run(r) => {
                let cur = *idx;
                *idx += 1;
                let mut cloned = r.clone();
                if changed.contains(&cur) {
                    cloned.font = Some(tag.to_owned());
                }
                MNode::Run(cloned)
            }
            MNode::Frac { kind, num, den } => {
                MNode::Frac { kind: *kind, num: annotate_arg(num, changed, tag, idx), den: annotate_arg(den, changed, tag, idx) }
            }
            MNode::Script { kind, base, sub, sup } => MNode::Script {
                kind: *kind,
                base: annotate_arg(base, changed, tag, idx),
                sub: annotate_arg(sub, changed, tag, idx),
                sup: annotate_arg(sup, changed, tag, idx),
            },
            MNode::Rad { deg, deg_hide, e } => {
                MNode::Rad { deg: annotate_arg(deg, changed, tag, idx), deg_hide: *deg_hide, e: annotate_arg(e, changed, tag, idx) }
            }
            MNode::Nary { chr, lim_loc, grow, sub_hide, sup_hide, sub, sup, e } => MNode::Nary {
                chr: *chr,
                lim_loc: *lim_loc,
                grow: *grow,
                sub_hide: *sub_hide,
                sup_hide: *sup_hide,
                sub: annotate_arg(sub, changed, tag, idx),
                sup: annotate_arg(sup, changed, tag, idx),
                e: annotate_arg(e, changed, tag, idx),
            },
            MNode::Delim { beg, end, sep, grow, shp_match, elems } => MNode::Delim {
                beg: *beg,
                end: *end,
                sep: *sep,
                grow: *grow,
                shp_match: *shp_match,
                elems: elems.iter().map(|el| annotate_arg(el, changed, tag, idx)).collect(),
            },
            MNode::Func { name, e } => MNode::Func { name: annotate_arg(name, changed, tag, idx), e: annotate_arg(e, changed, tag, idx) },
            MNode::Lim { upper, e, lim } => {
                MNode::Lim { upper: *upper, e: annotate_arg(e, changed, tag, idx), lim: annotate_arg(lim, changed, tag, idx) }
            }
            MNode::Acc { chr, e } => MNode::Acc { chr: *chr, e: annotate_arg(e, changed, tag, idx) },
            MNode::Bar { top, e } => MNode::Bar { top: *top, e: annotate_arg(e, changed, tag, idx) },
            MNode::BorderBox { hide, strike, e } => MNode::BorderBox { hide: *hide, strike: *strike, e: annotate_arg(e, changed, tag, idx) },
            MNode::Boxed { e } => MNode::Boxed { e: annotate_arg(e, changed, tag, idx) },
            MNode::GroupChr { chr, top, e } => MNode::GroupChr { chr: *chr, top: *top, e: annotate_arg(e, changed, tag, idx) },
            MNode::Matrix { rows, col_jc } => MNode::Matrix {
                rows: rows.iter().map(|r| r.iter().map(|c| annotate_arg(c, changed, tag, idx)).collect()).collect(),
                col_jc: col_jc.clone(),
            },
            MNode::EqArr { rows } => MNode::EqArr { rows: rows.iter().map(|r| annotate_arg(r, changed, tag, idx)).collect() },
            MNode::Phant { show, zero_wid, zero_asc, zero_desc, e } => {
                MNode::Phant { show: *show, zero_wid: *zero_wid, zero_asc: *zero_asc, zero_desc: *zero_desc, e: annotate_arg(e, changed, tag, idx) }
            }
        })
        .collect()
}

fn diff_run_colors(r: &MRun, theme: &PreviewTheme) -> Option<(Color32, Color32)> {
    match r.font.as_deref() {
        Some(DIFF_DEL_TAG) => Some(if theme.is_dark {
            (Color32::from_rgb(0x6B, 0x1D, 0x1D), Color32::from_rgb(0xFC, 0xA5, 0xA5))
        } else {
            (Color32::from_rgb(0xFE, 0xE2, 0xE2), Color32::from_rgb(0xB9, 0x1C, 0x1C))
        }),
        Some(DIFF_ADD_TAG) => Some(if theme.is_dark {
            (Color32::from_rgb(0x14, 0x53, 0x2D), Color32::from_rgb(0x86, 0xEF, 0xAC))
        } else {
            (Color32::from_rgb(0xDC, 0xFC, 0xE7), Color32::from_rgb(0x15, 0x80, 0x3D))
        }),
        _ => None,
    }
}

fn build_run_job(r: &MRun, size: f32, theme: &PreviewTheme) -> LayoutJob {
    let text = format_run_text(r);
    let eff_size = r.size.unwrap_or(size).clamp(MIN_MATH_SIZE, 42.0);
    let color = diff_run_colors(r, theme).map(|(_, fg)| fg).unwrap_or_else(|| r.color.map_or(theme.text, |c| Color32::from_rgb(c.0, c.1, c.2)));
    let italics = run_is_italic(r, &text);
    let mut job = LayoutJob::default();
    job.append(&text, 0.0, TextFormat { font_id: FontId::proportional(eff_size), color, italics, ..Default::default() });
    job
}

fn measure_run(ui: &Ui, r: &MRun, size: f32, theme: &PreviewTheme) -> MathMetrics {
    let eff_size = r.size.unwrap_or(size).clamp(MIN_MATH_SIZE, 42.0);
    let galley = ui.painter().layout_job(build_run_job(r, size, theme));
    MathMetrics {
        width: galley.size().x,
        ascent: (eff_size * 0.76).max(galley.size().y * 0.76),
        descent: (eff_size * 0.24).max(galley.size().y * 0.24),
    }
}

fn paint_run(ui: &Ui, r: &MRun, x: f32, baseline_y: f32, size: f32, theme: &PreviewTheme) {
    let job = build_run_job(r, size, theme);
    let galley = ui.painter().layout_job(job);
    let top_y = baseline_y - galley.size().y * 0.76;
    let diff_colors = diff_run_colors(r, theme);
    if let Some((bg, _)) = diff_colors {
        let pill = Rect::from_min_size(Pos2::new(x - 1.5, top_y - 0.5), galley.size() + Vec2::new(3.0, 1.0));
        ui.painter().rect_filled(pill, egui::CornerRadius::same(3), bg);
    }
    let color = diff_colors.map(|(_, fg)| fg).unwrap_or_else(|| r.color.map_or(theme.text, |c| Color32::from_rgb(c.0, c.1, c.2)));
    ui.painter().galley(Pos2::new(x, top_y), galley.clone(), color);
    if matches!(r.sty, Some(MSty::Bold | MSty::BoldItalic)) || diff_colors.is_some() {
        ui.painter().galley(Pos2::new(x + 0.50, top_y), galley, color);
    }
}

#[allow(clippy::too_many_arguments)]
fn measure_frac(ui: &Ui, kind: FracKind, num: &[MNode], den: &[MNode], size: f32, display: bool, theme: &PreviewTheme, depth: usize) -> MathMetrics {
    if matches!(kind, FracKind::Linear | FracKind::Skewed) {
        let nm = measure_arg(ui, num, size, false, theme, depth + 1);
        let dm = measure_arg(ui, den, size, false, theme, depth + 1);
        return MathMetrics { width: nm.width + dm.width + size * 0.45, ascent: nm.ascent.max(dm.ascent), descent: nm.descent.max(dm.descent) };
    }
    let child_sz = (size * if display { 0.92 } else { FRAC_SCALE }).max(MIN_MATH_SIZE);
    let nm = measure_arg(ui, num, child_sz, false, theme, depth + 1);
    let dm = measure_arg(ui, den, child_sz, false, theme, depth + 1);
    let pad_x = size * 0.22;
    let gap = (size * 0.16).max(2.0);
    let axis = math_axis(size);
    MathMetrics {
        width: nm.width.max(dm.width) + pad_x * 2.0,
        ascent: axis + gap + nm.height(),
        descent: (gap + dm.height() - axis).max(size * 0.25),
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_frac(
    ui: &Ui,
    kind: FracKind,
    num: &[MNode],
    den: &[MNode],
    x: f32,
    baseline_y: f32,
    m: MathMetrics,
    size: f32,
    display: bool,
    theme: &PreviewTheme,
    depth: usize,
) {
    if matches!(kind, FracKind::Linear | FracKind::Skewed) {
        let nm = measure_arg(ui, num, size, false, theme, depth + 1);
        paint_arg(ui, num, Pos2::new(x, baseline_y), size, false, theme, depth + 1);
        let slash_x = x + nm.width + size * 0.12;
        let g = ui.painter().layout_no_wrap("/".to_owned(), FontId::proportional(size), theme.text);
        ui.painter().galley(Pos2::new(slash_x, baseline_y - g.size().y * 0.76), g, theme.text);
        paint_arg(ui, den, Pos2::new(x + nm.width + size * 0.45, baseline_y), size, false, theme, depth + 1);
        return;
    }
    let child_sz = (size * if display { 0.92 } else { FRAC_SCALE }).max(MIN_MATH_SIZE);
    let nm = measure_arg(ui, num, child_sz, false, theme, depth + 1);
    let dm = measure_arg(ui, den, child_sz, false, theme, depth + 1);
    let gap = (size * 0.16).max(2.0);
    let bar_y = baseline_y - math_axis(size);

    let num_x = x + (m.width - nm.width) * 0.5;
    let num_base = bar_y - gap - nm.descent;
    paint_arg(ui, num, Pos2::new(num_x, num_base), child_sz, false, theme, depth + 1);

    if kind == FracKind::Bar {
        let stroke = Stroke::new((size * 0.07).clamp(1.0, 1.8), theme.text);
        let inset = size * 0.08;
        ui.painter().line_segment([Pos2::new(x + inset, bar_y), Pos2::new(x + m.width - inset, bar_y)], stroke);
    }

    let den_x = x + (m.width - dm.width) * 0.5;
    let den_base = bar_y + gap + dm.ascent;
    paint_arg(ui, den, Pos2::new(den_x, den_base), child_sz, false, theme, depth + 1);
}

#[allow(clippy::too_many_arguments)]
fn measure_script(
    ui: &Ui,
    kind: ScriptKind,
    base: &[MNode],
    sub: &[MNode],
    sup: &[MNode],
    size: f32,
    display: bool,
    theme: &PreviewTheme,
    depth: usize,
) -> MathMetrics {
    let bm = measure_arg(ui, base, size, display, theme, depth + 1);
    let sc_sz = (size * SCRIPT_SCALE).max(MIN_MATH_SIZE);
    let has_sub = matches!(kind, ScriptKind::Sub | ScriptKind::SubSup | ScriptKind::Pre) && !sub.is_empty();
    let has_sup = matches!(kind, ScriptKind::Sup | ScriptKind::SubSup | ScriptKind::Pre) && !sup.is_empty();
    let subm = if has_sub { measure_arg(ui, sub, sc_sz, false, theme, depth + 1) } else { MathMetrics::default() };
    let supm = if has_sup { measure_arg(ui, sup, sc_sz, false, theme, depth + 1) } else { MathMetrics::default() };

    let script_w = subm.width.max(supm.width);
    let gap = if script_w > 0.0 { size * 0.06 } else { 0.0 };
    let sup_shift = (bm.ascent * 0.52).max(size * 0.38);
    let sub_shift = (bm.descent * 0.50 + size * 0.24).max(size * 0.24);
    let asc = if has_sup { bm.ascent.max(sup_shift + supm.ascent) } else { bm.ascent };
    let desc = if has_sub { bm.descent.max(sub_shift + subm.descent) } else { bm.descent };

    MathMetrics { width: bm.width + gap + script_w, ascent: asc, descent: desc }
}

#[allow(clippy::too_many_arguments)]
fn paint_script(
    ui: &Ui,
    kind: ScriptKind,
    base: &[MNode],
    sub: &[MNode],
    sup: &[MNode],
    x: f32,
    baseline_y: f32,
    size: f32,
    display: bool,
    theme: &PreviewTheme,
    depth: usize,
) {
    let bm = measure_arg(ui, base, size, display, theme, depth + 1);
    let sc_sz = (size * SCRIPT_SCALE).max(MIN_MATH_SIZE);
    let has_sub = matches!(kind, ScriptKind::Sub | ScriptKind::SubSup | ScriptKind::Pre) && !sub.is_empty();
    let has_sup = matches!(kind, ScriptKind::Sup | ScriptKind::SubSup | ScriptKind::Pre) && !sup.is_empty();
    let subm = if has_sub { measure_arg(ui, sub, sc_sz, false, theme, depth + 1) } else { MathMetrics::default() };
    let supm = if has_sup { measure_arg(ui, sup, sc_sz, false, theme, depth + 1) } else { MathMetrics::default() };
    let script_w = subm.width.max(supm.width);
    let gap = size * 0.06;
    let sup_shift = (bm.ascent * 0.52).max(size * 0.38);
    let sub_shift = (bm.descent * 0.50 + size * 0.24).max(size * 0.24);

    if kind == ScriptKind::Pre {
        if has_sup {
            paint_arg(ui, sup, Pos2::new(x + script_w - supm.width, baseline_y - sup_shift), sc_sz, false, theme, depth + 1);
        }
        if has_sub {
            paint_arg(ui, sub, Pos2::new(x + script_w - subm.width, baseline_y + sub_shift), sc_sz, false, theme, depth + 1);
        }
        paint_arg(ui, base, Pos2::new(x + script_w + gap, baseline_y), size, display, theme, depth + 1);
    } else {
        paint_arg(ui, base, Pos2::new(x, baseline_y), size, display, theme, depth + 1);
        let sx = x + bm.width + gap;
        if has_sup {
            paint_arg(ui, sup, Pos2::new(sx, baseline_y - sup_shift), sc_sz, false, theme, depth + 1);
        }
        if has_sub {
            paint_arg(ui, sub, Pos2::new(sx, baseline_y + sub_shift), sc_sz, false, theme, depth + 1);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn measure_rad(ui: &Ui, deg: &[MNode], deg_hide: bool, e: &[MNode], size: f32, display: bool, theme: &PreviewTheme, depth: usize) -> MathMetrics {
    let em = measure_arg(ui, e, size, display, theme, depth + 1);
    let hook_w = (size * 0.62).max(8.0);
    let deg_w = if !deg_hide && !deg.is_empty() {
        let dm = measure_arg(ui, deg, (size * 0.58).max(MIN_MATH_SIZE), false, theme, depth + 1);
        (dm.width - hook_w * 0.35).max(0.0)
    } else {
        0.0
    };
    let top_pad = (size * 0.22).max(2.5);
    MathMetrics { width: deg_w + hook_w + em.width + size * 0.14, ascent: em.ascent + top_pad, descent: em.descent + 1.0 }
}

#[allow(clippy::too_many_arguments)]
fn paint_rad(
    ui: &Ui,
    deg: &[MNode],
    deg_hide: bool,
    e: &[MNode],
    x: f32,
    baseline_y: f32,
    m: MathMetrics,
    size: f32,
    display: bool,
    theme: &PreviewTheme,
    depth: usize,
) {
    let em = measure_arg(ui, e, size, display, theme, depth + 1);
    let hook_w = (size * 0.62).max(8.0);
    let deg_sz = (size * 0.58).max(MIN_MATH_SIZE);
    let deg_extra = if !deg_hide && !deg.is_empty() {
        let dm = measure_arg(ui, deg, deg_sz, false, theme, depth + 1);
        (dm.width - hook_w * 0.35).max(0.0)
    } else {
        0.0
    };

    let rx = x + deg_extra;
    let top_y = baseline_y - m.ascent + 1.0;
    let bot_y = baseline_y + em.descent;
    let mid_y = top_y + (bot_y - top_y) * 0.58;
    let stroke = Stroke::new((size * 0.075).clamp(1.0, 1.9), theme.text);
    let p = ui.painter();

    // Crisp vector radical glyph: short tick -> down-right valley -> up-right diagonal -> horizontal vinculum bar.
    let pts = vec![
        Pos2::new(rx + hook_w * 0.04, mid_y + 1.5),
        Pos2::new(rx + hook_w * 0.24, mid_y - 0.5),
        Pos2::new(rx + hook_w * 0.48, bot_y),
        Pos2::new(rx + hook_w * 0.94, top_y),
        Pos2::new(x + m.width - 1.0, top_y),
    ];
    p.add(egui::Shape::line(pts, stroke));

    if !deg_hide && !deg.is_empty() {
        paint_arg(ui, deg, Pos2::new(x, mid_y - 3.0), deg_sz, false, theme, depth + 1);
    }
    paint_arg(ui, e, Pos2::new(rx + hook_w, baseline_y), size, display, theme, depth + 1);
}

#[allow(clippy::too_many_arguments)]
fn measure_nary(
    ui: &Ui,
    chr: char,
    lim_loc: Option<LimLoc>,
    sub_hide: bool,
    sup_hide: bool,
    sub: &[MNode],
    sup: &[MNode],
    e: &[MNode],
    size: f32,
    display: bool,
    theme: &PreviewTheme,
    depth: usize,
) -> MathMetrics {
    let op_sz = size * if display { 1.65 } else { 1.28 };
    let op_g = ui.painter().layout_no_wrap(chr.to_string(), FontId::proportional(op_sz), theme.text);
    let lim_sz = (size * SCRIPT_SCALE).max(MIN_MATH_SIZE);
    let subm = if !sub_hide && !sub.is_empty() { measure_arg(ui, sub, lim_sz, false, theme, depth + 1) } else { MathMetrics::default() };
    let supm = if !sup_hide && !sup.is_empty() { measure_arg(ui, sup, lim_sz, false, theme, depth + 1) } else { MathMetrics::default() };
    let em = measure_arg(ui, e, size, display, theme, depth + 1);

    let use_und_ovr = match lim_loc {
        Some(LimLoc::UndOvr) => true,
        Some(LimLoc::SubSup) => false,
        None => display && !is_integral(chr),
    };

    let op_half_h = op_g.size().y * 0.5;
    let axis = math_axis(size);
    let lead = size * 0.14;
    if use_und_ovr {
        let col_w = op_g.size().x.max(subm.width).max(supm.width);
        let asc = (axis + op_half_h + if supm.width > 0.0 { supm.height() + 2.0 } else { 0.0 }).max(em.ascent);
        let desc = (op_half_h - axis + if subm.width > 0.0 { subm.height() + 2.0 } else { 0.0 }).max(em.descent).max(size * 0.25);
        MathMetrics { width: lead + col_w + size * 0.22 + em.width, ascent: asc, descent: desc }
    } else {
        let lim_w = subm.width.max(supm.width);
        let asc = (axis + op_half_h + supm.ascent * 0.35).max(em.ascent);
        let desc = (op_half_h - axis + subm.descent * 0.45).max(em.descent).max(size * 0.25);
        MathMetrics { width: lead + op_g.size().x + lim_w + size * 0.20 + em.width, ascent: asc, descent: desc }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_nary(
    ui: &Ui,
    chr: char,
    lim_loc: Option<LimLoc>,
    sub_hide: bool,
    sup_hide: bool,
    sub: &[MNode],
    sup: &[MNode],
    e: &[MNode],
    x: f32,
    baseline_y: f32,
    size: f32,
    display: bool,
    theme: &PreviewTheme,
    depth: usize,
) {
    let op_sz = size * if display { 1.65 } else { 1.28 };
    let op_g = ui.painter().layout_no_wrap(chr.to_string(), FontId::proportional(op_sz), theme.text);
    let lim_sz = (size * SCRIPT_SCALE).max(MIN_MATH_SIZE);
    let has_sub = !sub_hide && !sub.is_empty();
    let has_sup = !sup_hide && !sup.is_empty();
    let subm = if has_sub { measure_arg(ui, sub, lim_sz, false, theme, depth + 1) } else { MathMetrics::default() };
    let supm = if has_sup { measure_arg(ui, sup, lim_sz, false, theme, depth + 1) } else { MathMetrics::default() };

    let use_und_ovr = match lim_loc {
        Some(LimLoc::UndOvr) => true,
        Some(LimLoc::SubSup) => false,
        None => display && !is_integral(chr),
    };

    let center_y = baseline_y - math_axis(size);
    let op_half_h = op_g.size().y * 0.5;
    let x = x + size * 0.14;
    if use_und_ovr {
        let col_w = op_g.size().x.max(subm.width).max(supm.width);
        ui.painter().galley(Pos2::new(x + (col_w - op_g.size().x) * 0.5, center_y - op_half_h), op_g, theme.text);
        if has_sup {
            paint_arg(ui, sup, Pos2::new(x + (col_w - supm.width) * 0.5, center_y - op_half_h - 1.5 - supm.descent), lim_sz, false, theme, depth + 1);
        }
        if has_sub {
            paint_arg(ui, sub, Pos2::new(x + (col_w - subm.width) * 0.5, center_y + op_half_h + 1.5 + subm.ascent), lim_sz, false, theme, depth + 1);
        }
        paint_arg(ui, e, Pos2::new(x + col_w + size * 0.22, baseline_y), size, display, theme, depth + 1);
    } else {
        let op_w = op_g.size().x;
        ui.painter().galley(Pos2::new(x, center_y - op_half_h), op_g, theme.text);
        let lx = x + op_w + 1.0;
        if has_sup {
            paint_arg(ui, sup, Pos2::new(lx, center_y - op_half_h + supm.ascent * 0.65), lim_sz, false, theme, depth + 1);
        }
        if has_sub {
            paint_arg(ui, sub, Pos2::new(lx, center_y + op_half_h - subm.descent * 0.25), lim_sz, false, theme, depth + 1);
        }
        let lim_w = subm.width.max(supm.width);
        paint_arg(ui, e, Pos2::new(x + op_w + lim_w + size * 0.20, baseline_y), size, display, theme, depth + 1);
    }
}

#[allow(clippy::too_many_arguments)]
fn measure_delim(
    ui: &Ui,
    beg: Option<char>,
    end: Option<char>,
    sep: Option<char>,
    elems: &[Vec<MNode>],
    size: f32,
    display: bool,
    theme: &PreviewTheme,
    depth: usize,
) -> MathMetrics {
    let mut inner_w = 0.0f32;
    let mut asc = size * 0.72;
    let mut desc = size * 0.24;
    let sep_w = if sep.is_some() { size * 0.42 } else { 0.0 };
    for (i, el) in elems.iter().enumerate() {
        if i > 0 {
            inner_w += sep_w;
        }
        let em = measure_arg(ui, el, size, display, theme, depth + 1);
        inner_w += em.width;
        asc = asc.max(em.ascent);
        desc = desc.max(em.descent);
    }
    let delim_w = (size * 0.48).clamp(6.5, 13.0);
    let w = (if beg.is_some() { delim_w } else { 0.0 }) + inner_w + (if end.is_some() { delim_w } else { 0.0 });
    MathMetrics { width: w, ascent: asc + 2.0, descent: desc + 2.0 }
}

#[allow(clippy::too_many_arguments)]
fn paint_delim(
    ui: &Ui,
    beg: Option<char>,
    end: Option<char>,
    sep: Option<char>,
    elems: &[Vec<MNode>],
    x: f32,
    baseline_y: f32,
    m: MathMetrics,
    size: f32,
    display: bool,
    theme: &PreviewTheme,
    depth: usize,
) {
    let delim_w = (size * 0.48).clamp(6.5, 13.0);
    let top_y = baseline_y - m.ascent + 1.5;
    let bot_y = baseline_y + m.descent - 1.5;
    let mut cx = x;

    if let Some(ch) = beg {
        paint_stretchy_delimiter(ui, ch, Rect::from_min_max(Pos2::new(cx, top_y), Pos2::new(cx + delim_w, bot_y)), size, theme.text);
        cx += delim_w;
    }

    let sep_w = size * 0.42;
    for (i, el) in elems.iter().enumerate() {
        if i > 0
            && let Some(sc) = sep
        {
            let g = ui.painter().layout_no_wrap(sc.to_string(), FontId::proportional(size), theme.text);
            ui.painter().galley(Pos2::new(cx + (sep_w - g.size().x) * 0.5, baseline_y - g.size().y * 0.76), g, theme.text);
            cx += sep_w;
        }
        let em = measure_arg(ui, el, size, display, theme, depth + 1);
        paint_arg(ui, el, Pos2::new(cx, baseline_y), size, display, theme, depth + 1);
        cx += em.width;
    }

    if let Some(ch) = end {
        paint_stretchy_delimiter(ui, ch, Rect::from_min_max(Pos2::new(cx, top_y), Pos2::new(cx + delim_w, bot_y)), size, theme.text);
    }
}

fn paint_stretchy_delimiter(ui: &Ui, ch: char, rect: Rect, size: f32, color: Color32) {
    // For short single-line expressions, render crisp native glyph; for tall fractions/matrices, draw smooth vector brackets.
    if rect.height() <= size * 1.45 {
        let g = ui.painter().layout_no_wrap(ch.to_string(), FontId::proportional(size), color);
        ui.painter().galley(Pos2::new(rect.center().x - g.size().x * 0.5, rect.center().y - g.size().y * 0.5), g, color);
        return;
    }
    let p = ui.painter();
    let stroke = Stroke::new((size * 0.08).clamp(1.1, 2.0), color);
    let mid_y = rect.center().y;
    let x_l = rect.min.x + rect.width() * 0.25;
    let x_r = rect.max.x - rect.width() * 0.25;
    let x_c = rect.center().x;

    match ch {
        '(' => {
            let pts: Vec<Pos2> = (0..=10)
                .map(|i| {
                    let t = i as f32 / 10.0;
                    let ang = (t - 0.5) * PI;
                    Pos2::new(x_r - (x_r - x_l) * ang.cos(), rect.min.y + rect.height() * t)
                })
                .collect();
            p.add(egui::Shape::line(pts, stroke));
        }
        ')' => {
            let pts: Vec<Pos2> = (0..=10)
                .map(|i| {
                    let t = i as f32 / 10.0;
                    let ang = (t - 0.5) * PI;
                    Pos2::new(x_l + (x_r - x_l) * ang.cos(), rect.min.y + rect.height() * t)
                })
                .collect();
            p.add(egui::Shape::line(pts, stroke));
        }
        '[' => {
            p.add(egui::Shape::line(
                vec![Pos2::new(x_r, rect.min.y), Pos2::new(x_l, rect.min.y), Pos2::new(x_l, rect.max.y), Pos2::new(x_r, rect.max.y)],
                stroke,
            ));
        }
        ']' => {
            p.add(egui::Shape::line(
                vec![Pos2::new(x_l, rect.min.y), Pos2::new(x_r, rect.min.y), Pos2::new(x_r, rect.max.y), Pos2::new(x_l, rect.max.y)],
                stroke,
            ));
        }
        '{' => {
            p.add(egui::Shape::line(
                vec![
                    Pos2::new(x_r, rect.min.y),
                    Pos2::new(x_c, rect.min.y + 3.0),
                    Pos2::new(x_c, mid_y - 3.0),
                    Pos2::new(x_l, mid_y),
                    Pos2::new(x_c, mid_y + 3.0),
                    Pos2::new(x_c, rect.max.y - 3.0),
                    Pos2::new(x_r, rect.max.y),
                ],
                stroke,
            ));
        }
        '}' => {
            p.add(egui::Shape::line(
                vec![
                    Pos2::new(x_l, rect.min.y),
                    Pos2::new(x_c, rect.min.y + 3.0),
                    Pos2::new(x_c, mid_y - 3.0),
                    Pos2::new(x_r, mid_y),
                    Pos2::new(x_c, mid_y + 3.0),
                    Pos2::new(x_c, rect.max.y - 3.0),
                    Pos2::new(x_l, rect.max.y),
                ],
                stroke,
            ));
        }
        '|' | '∣' => {
            p.line_segment([Pos2::new(x_c, rect.min.y), Pos2::new(x_c, rect.max.y)], stroke);
        }
        '‖' => {
            p.line_segment([Pos2::new(x_c - 1.5, rect.min.y), Pos2::new(x_c - 1.5, rect.max.y)], stroke);
            p.line_segment([Pos2::new(x_c + 1.5, rect.min.y), Pos2::new(x_c + 1.5, rect.max.y)], stroke);
        }
        _ => {
            let g = p.layout_no_wrap(ch.to_string(), FontId::proportional(size), color);
            p.galley(Pos2::new(rect.center().x - g.size().x * 0.5, rect.center().y - g.size().y * 0.5), g, color);
        }
    }
}

fn measure_matrix(ui: &Ui, rows: &[Vec<Vec<MNode>>], size: f32, theme: &PreviewTheme, depth: usize) -> MathMetrics {
    let (col_ws, row_hs) = matrix_layout(ui, rows, size, theme, depth);
    let col_gap = size * 0.75;
    let row_gap = size * 0.35;
    let total_w: f32 = col_ws.iter().sum::<f32>() + col_gap * col_ws.len().saturating_sub(1) as f32 + size * 0.2;
    let total_h: f32 = row_hs.iter().map(|(a, d)| a + d).sum::<f32>() + row_gap * row_hs.len().saturating_sub(1) as f32;
    let axis = math_axis(size);
    MathMetrics { width: total_w, ascent: total_h * 0.5 + axis, descent: (total_h * 0.5 - axis).max(size * 0.25) }
}

#[allow(clippy::too_many_arguments)]
fn paint_matrix(ui: &Ui, rows: &[Vec<Vec<MNode>>], col_jc: &[ColJc], x: f32, baseline_y: f32, size: f32, theme: &PreviewTheme, depth: usize) {
    let (col_ws, row_hs) = matrix_layout(ui, rows, size, theme, depth);
    let col_gap = size * 0.75;
    let row_gap = size * 0.35;
    let total_h: f32 = row_hs.iter().map(|(a, d)| a + d).sum::<f32>() + row_gap * row_hs.len().saturating_sub(1) as f32;
    let mut y = (baseline_y - math_axis(size)) - total_h * 0.5;

    for (r_idx, row) in rows.iter().enumerate() {
        let (ra, rd) = row_hs.get(r_idx).copied().unwrap_or((size * 0.7, size * 0.2));
        let row_base = y + ra;
        let mut cx = x + size * 0.1;
        for (c_idx, cell) in row.iter().enumerate() {
            let cw = col_ws.get(c_idx).copied().unwrap_or(0.0);
            let cm = measure_arg(ui, cell, size * 0.92, false, theme, depth + 1);
            let offset = match col_jc.get(c_idx).copied().unwrap_or(ColJc::Center) {
                ColJc::Left => 0.0,
                ColJc::Right => cw - cm.width,
                ColJc::Center => (cw - cm.width) * 0.5,
            };
            paint_arg(ui, cell, Pos2::new(cx + offset, row_base), size * 0.92, false, theme, depth + 1);
            cx += cw + col_gap;
        }
        y += ra + rd + row_gap;
    }
}

fn matrix_layout(ui: &Ui, rows: &[Vec<Vec<MNode>>], size: f32, theme: &PreviewTheme, depth: usize) -> (Vec<f32>, Vec<(f32, f32)>) {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut col_ws = vec![0.0f32; cols];
    let mut row_hs = Vec::with_capacity(rows.len());
    for row in rows {
        let mut ra = size * 0.65;
        let mut rd = size * 0.22;
        for (c_idx, cell) in row.iter().enumerate() {
            let cm = measure_arg(ui, cell, size * 0.92, false, theme, depth + 1);
            if let Some(slot) = col_ws.get_mut(c_idx) {
                *slot = slot.max(cm.width);
            }
            ra = ra.max(cm.ascent);
            rd = rd.max(cm.descent);
        }
        row_hs.push((ra, rd));
    }
    (col_ws, row_hs)
}

fn measure_eq_arr(ui: &Ui, rows: &[Vec<MNode>], size: f32, display: bool, theme: &PreviewTheme, depth: usize) -> MathMetrics {
    let row_gap = size * 0.35;
    let mut max_w = 0.0f32;
    let mut total_h = 0.0f32;
    for (i, r) in rows.iter().enumerate() {
        let rm = measure_arg(ui, r, size, display, theme, depth + 1);
        max_w = max_w.max(rm.width);
        total_h += rm.height();
        if i > 0 {
            total_h += row_gap;
        }
    }
    let axis = math_axis(size);
    MathMetrics { width: max_w, ascent: total_h * 0.5 + axis, descent: (total_h * 0.5 - axis).max(size * 0.25) }
}

#[allow(clippy::too_many_arguments)]
fn paint_eq_arr(ui: &Ui, rows: &[Vec<MNode>], x: f32, baseline_y: f32, size: f32, display: bool, theme: &PreviewTheme, depth: usize) {
    let row_gap = size * 0.35;
    let metrics: Vec<MathMetrics> = rows.iter().map(|r| measure_arg(ui, r, size, display, theme, depth + 1)).collect();
    let total_h: f32 = metrics.iter().map(|m| m.height()).sum::<f32>() + row_gap * metrics.len().saturating_sub(1) as f32;
    let mut y = (baseline_y - math_axis(size)) - total_h * 0.5;
    for (r, rm) in rows.iter().zip(metrics.iter()) {
        paint_arg(ui, r, Pos2::new(x, y + rm.ascent), size, display, theme, depth + 1);
        y += rm.height() + row_gap;
    }
}

fn paint_accent(ui: &Ui, chr: char, cx: f32, top_y: f32, w: f32, size: f32, color: Color32) {
    let p = ui.painter();
    let stroke = Stroke::new((size * 0.07).clamp(1.0, 1.8), color);
    let half = (w * 0.42).clamp(3.0, 14.0);
    let y = top_y - size * 0.08;
    match chr {
        '^' | '\u{0302}' => {
            p.add(egui::Shape::line(vec![Pos2::new(cx - half, y), Pos2::new(cx, y - size * 0.20), Pos2::new(cx + half, y)], stroke));
        }
        '¯' | '\u{0304}' | '_' => {
            p.line_segment([Pos2::new(cx - half, y - size * 0.10), Pos2::new(cx + half, y - size * 0.10)], stroke);
        }
        '→' | '\u{20D7}' => {
            let ay = y - size * 0.12;
            p.line_segment([Pos2::new(cx - half, ay), Pos2::new(cx + half, ay)], stroke);
            p.add(egui::Shape::line(
                vec![Pos2::new(cx + half - 3.0, ay - 2.5), Pos2::new(cx + half, ay), Pos2::new(cx + half - 3.0, ay + 2.5)],
                stroke,
            ));
        }
        '.' | '\u{0307}' => {
            p.circle_filled(Pos2::new(cx, y - size * 0.12), (size * 0.08).clamp(1.2, 2.2), color);
        }
        '\u{0308}' => {
            let r = (size * 0.075).clamp(1.1, 2.0);
            p.circle_filled(Pos2::new(cx - 2.4, y - size * 0.12), r, color);
            p.circle_filled(Pos2::new(cx + 2.4, y - size * 0.12), r, color);
        }
        _ => {
            let sym = if chr == '\u{0303}' { "~" } else { "^" };
            let g = p.layout_no_wrap(sym.to_owned(), FontId::proportional(size * 0.85), color);
            p.galley(Pos2::new(cx - g.size().x * 0.5, y - g.size().y * 0.7), g, color);
        }
    }
}

fn paint_horizontal_brace(ui: &Ui, x0: f32, x1: f32, y: f32, top: bool, h: f32, color: Color32) {
    let mid = (x0 + x1) * 0.5;
    let tip_y = if top { y - h } else { y + h };
    let stroke = Stroke::new(1.1, color);
    ui.painter().add(egui::Shape::line(
        vec![
            Pos2::new(x0, y),
            Pos2::new(x0 + 3.0, (y + tip_y) * 0.5),
            Pos2::new(mid, tip_y),
            Pos2::new(x1 - 3.0, (y + tip_y) * 0.5),
            Pos2::new(x1, y),
        ],
        stroke,
    ));
}

/// Convenience widget: renders a centered standalone display equation with optional right-aligned `(1)` tag.
pub fn show_display_equation(ui: &mut Ui, nodes: &[MNode], linear: &str, number: Option<&str>, avail_w: f32, theme: &PreviewTheme) {
    let font_size = 15.5;
    let m = measure_math(ui, nodes, font_size, true, theme);
    let pad_y = 10.0;
    let box_h = (m.height() + pad_y * 2.0).max(34.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, box_h), egui::Sense::hover());

    // Subtle academic equation card highlight on hover
    if resp.hovered() {
        ui.painter().rect_filled(rect, egui::CornerRadius::same(6), theme.hover_bg.gamma_multiply(0.45));
    }

    let eq_x = (rect.center().x - m.width * 0.5).max(rect.min.x + 8.0);
    let baseline_y = rect.min.y + pad_y + m.ascent;
    paint_math(ui, nodes, eq_x, baseline_y, font_size, true, theme);

    if let Some(num) = number {
        let g = ui.painter().layout_no_wrap(num.to_owned(), FontId::proportional(12.5), theme.text_sec);
        ui.painter().galley(Pos2::new(rect.max.x - g.size().x - 8.0, rect.center().y - g.size().y * 0.5), g, theme.text_sec);
    }

    if !linear.is_empty() {
        resp.on_hover_text(linear);
    }
}

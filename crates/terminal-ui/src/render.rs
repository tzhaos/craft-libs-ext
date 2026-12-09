//! Pure painting layer for the monospace terminal grid, selection, search highlights,
//! clickable link underlines, native IME composition overlay, cursor, and scrollbar.

use craft_icons::{FluentUiIcon, paint_fluent_ui};
use craft_terminal::{CellSnapshot, CursorShape, DetectedLink, ScreenSnapshot, SearchMatch, TerminalColor, TerminalSession, TextSelection};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, Vec2,
};

use crate::palette::TerminalTheme;
use crate::state::TerminalViewState;

/// Monospace character cell metrics derived from the active font size.
#[derive(Clone, Copy, Debug)]
pub struct CellMetrics {
    pub width: f32,
    pub height: f32,
    pub font_size: f32,
}

impl CellMetrics {
    #[must_use]
    pub fn measure(ui: &Ui, font_size: f32) -> Self {
        let font = FontId::new(font_size, FontFamily::Monospace);
        let galley = ui.painter().layout_no_wrap("W".to_owned(), font, Color32::WHITE);
        let width = galley.size().x.max(font_size * 0.56).round().max(6.0);
        let height = (galley.size().y.max(font_size * 1.25) * 1.12).ceil().max(12.0);
        Self { width, height, font_size }
    }
}

/// Parameters bundled for painting the terminal cell grid without exceeding argument limits.
pub struct GridPaintCtx<'a> {
    pub painter: &'a Painter,
    pub origin: Pos2,
    pub metrics: CellMetrics,
    pub snapshot: &'a ScreenSnapshot,
    pub theme: &'a TerminalTheme,
    pub selection: Option<TextSelection>,
    pub hovered_link: Option<(u16, &'a DetectedLink)>,
    pub ime_preedit: Option<&'a str>,
    pub focused: bool,
    pub cursor_shape: CursorShape,
}

/// Computes the exact screen-space rectangle of the terminal cursor cell (used for Windows IME positioning).
#[must_use]
pub fn cursor_screen_rect(origin: Pos2, metrics: CellMetrics, snapshot: &ScreenSnapshot) -> Rect {
    let x = origin.x + f32::from(snapshot.cursor.col) * metrics.width;
    let y = origin.y + f32::from(snapshot.cursor.row) * metrics.height;
    Rect::from_min_size(Pos2::new(x, y), Vec2::new(metrics.width, metrics.height))
}

/// Paints background spans, selection, search highlights, foreground glyphs, link underline, IME & cursor.
pub fn paint_terminal_grid(ctx: &GridPaintCtx<'_>, matches: &[SearchMatch], active_match: usize) {
    let font = FontId::new(ctx.metrics.font_size, FontFamily::Monospace);
    paint_row_backgrounds(ctx);
    if let Some(sel) = ctx.selection {
        paint_selection(ctx, sel);
    }
    paint_search_matches(ctx, matches, active_match);
    paint_row_glyphs(ctx, &font);
    if let Some((row, link)) = ctx.hovered_link {
        paint_hovered_link_underline(ctx, row, link);
    }
    paint_cursor(ctx);
    if let Some(preedit) = ctx.ime_preedit
        && !preedit.is_empty()
    {
        paint_ime_preedit(ctx, preedit);
    }
}

fn paint_hovered_link_underline(ctx: &GridPaintCtx<'_>, row: u16, link: &DetectedLink) {
    let y = ctx.origin.y + f32::from(row) * ctx.metrics.height + ctx.metrics.height - 1.5;
    let x0 = ctx.origin.x + f32::from(link.start_col) * ctx.metrics.width;
    let x1 = ctx.origin.x + f32::from(link.end_col.saturating_add(1)) * ctx.metrics.width;
    ctx.painter.line_segment([Pos2::new(x0, y), Pos2::new(x1, y)], Stroke::new(1.2, ctx.theme.accent));
}

fn paint_ime_preedit(ctx: &GridPaintCtx<'_>, preedit: &str) {
    let cursor_r = cursor_screen_rect(ctx.origin, ctx.metrics, ctx.snapshot);
    let font = FontId::proportional(ctx.metrics.font_size);
    let galley = ctx.painter.layout_no_wrap(preedit.to_owned(), font, ctx.theme.foreground);
    let pad_x = 4.0;
    let pill =
        Rect::from_min_size(Pos2::new(cursor_r.min.x, cursor_r.min.y - 1.0), Vec2::new(galley.size().x + pad_x * 2.0, ctx.metrics.height + 2.0));
    ctx.painter.rect_filled(pill, CornerRadius::same(3), ctx.theme.accent_soft);
    ctx.painter.galley(Pos2::new(pill.min.x + pad_x, pill.center().y - galley.size().y * 0.5), galley, ctx.theme.foreground);
    ctx.painter.line_segment(
        [Pos2::new(pill.min.x + 2.0, pill.max.y - 1.0), Pos2::new(pill.max.x - 2.0, pill.max.y - 1.0)],
        Stroke::new(1.5, ctx.theme.accent),
    );
}

fn paint_row_backgrounds(ctx: &GridPaintCtx<'_>) {
    for (row_idx, row) in ctx.snapshot.rows.iter().enumerate() {
        let y = ctx.origin.y + (row_idx as f32) * ctx.metrics.height;
        let mut run_start: Option<(usize, Color32)> = None;
        for (col_idx, cell) in row.cells.iter().enumerate() {
            let bg = resolved_cell_bg(cell, ctx.theme);
            match run_start {
                Some((_, prev_bg)) if Some(prev_bg) == bg => {}
                Some((start_col, prev_bg)) => {
                    paint_bg_run(ctx, y, start_col, col_idx, prev_bg);
                    run_start = bg.map(|c| (col_idx, c));
                }
                None => {
                    run_start = bg.map(|c| (col_idx, c));
                }
            }
        }
        if let Some((start_col, prev_bg)) = run_start {
            paint_bg_run(ctx, y, start_col, row.cells.len(), prev_bg);
        }
    }
}

fn resolved_cell_bg(cell: &CellSnapshot, theme: &TerminalTheme) -> Option<Color32> {
    if cell.style.inverse {
        Some(theme.resolve(cell.style.fg, true))
    } else if cell.style.bg != TerminalColor::Default {
        Some(theme.resolve(cell.style.bg, false))
    } else {
        None
    }
}

fn paint_bg_run(ctx: &GridPaintCtx<'_>, y: f32, start_col: usize, end_col: usize, color: Color32) {
    let min = Pos2::new(ctx.origin.x + (start_col as f32) * ctx.metrics.width, y);
    let max = Pos2::new(ctx.origin.x + (end_col as f32) * ctx.metrics.width, y + ctx.metrics.height);
    ctx.painter.rect_filled(Rect::from_min_max(min, max), CornerRadius::ZERO, color);
}

fn paint_selection(ctx: &GridPaintCtx<'_>, selection: TextSelection) {
    let (start, end) = selection.ordered();
    for row_idx in start.row..=end.row {
        let Some(row) = ctx.snapshot.rows.get(usize::from(row_idx)) else {
            continue;
        };
        let c0 = if row_idx == start.row { usize::from(start.col) } else { 0 };
        let c1 = if row_idx == end.row { usize::from(end.col).min(row.cells.len().saturating_sub(1)) } else { row.cells.len().saturating_sub(1) };
        if c0 <= c1 && !row.cells.is_empty() {
            let y = ctx.origin.y + f32::from(row_idx) * ctx.metrics.height;
            let rect = Rect::from_min_max(
                Pos2::new(ctx.origin.x + (c0 as f32) * ctx.metrics.width, y),
                Pos2::new(ctx.origin.x + ((c1 + 1) as f32) * ctx.metrics.width, y + ctx.metrics.height),
            );
            ctx.painter.rect_filled(rect, CornerRadius::same(2), ctx.theme.selection_bg);
        }
    }
}

fn paint_search_matches(ctx: &GridPaintCtx<'_>, matches: &[SearchMatch], active_match: usize) {
    for (idx, hit) in matches.iter().enumerate() {
        let y = ctx.origin.y + f32::from(hit.row) * ctx.metrics.height;
        let rect = Rect::from_min_max(
            Pos2::new(ctx.origin.x + f32::from(hit.start_col) * ctx.metrics.width, y),
            Pos2::new(ctx.origin.x + f32::from(hit.end_col.saturating_add(1)) * ctx.metrics.width, y + ctx.metrics.height),
        );
        let fill = if idx == active_match { ctx.theme.active_match_bg } else { ctx.theme.match_bg };
        ctx.painter.rect_filled(rect, CornerRadius::same(2), fill);
    }
}

fn paint_row_glyphs(ctx: &GridPaintCtx<'_>, font: &FontId) {
    for (row_idx, row) in ctx.snapshot.rows.iter().enumerate() {
        let y = ctx.origin.y + (row_idx as f32) * ctx.metrics.height;
        let mut col = 0usize;
        while col < row.cells.len() {
            let cell = &row.cells[col];
            if cell.is_wide_continuation || cell.text.is_empty() || cell.text == " " {
                col += 1;
                continue;
            }
            let fg = resolved_cell_fg(cell, ctx.theme);
            if cell.is_wide {
                let pos = Pos2::new(ctx.origin.x + (col as f32) * ctx.metrics.width, y + 1.0);
                ctx.painter.text(pos, Align2::LEFT_TOP, &cell.text, font.clone(), fg);
                if cell.style.underline {
                    paint_underline(ctx, pos.x, y, ctx.metrics.width * 2.0, fg);
                }
                col += 2;
                continue;
            }
            let run_start = col;
            let underline = cell.style.underline;
            let bold = cell.style.bold;
            let mut text_run = String::new();
            while col < row.cells.len() {
                let cur = &row.cells[col];
                if cur.is_wide || cur.is_wide_continuation || cur.text.is_empty() {
                    break;
                }
                if cur.style.underline != underline || cur.style.bold != bold || resolved_cell_fg(cur, ctx.theme) != fg {
                    break;
                }
                text_run.push_str(&cur.text);
                col += 1;
            }
            let x = ctx.origin.x + (run_start as f32) * ctx.metrics.width;
            let pos = Pos2::new(x, y + 1.0);
            ctx.painter.text(pos, Align2::LEFT_TOP, &text_run, font.clone(), fg);
            if bold {
                ctx.painter.text(Pos2::new(x + 0.55, y + 1.0), Align2::LEFT_TOP, &text_run, font.clone(), fg);
            }
            if underline {
                let width = ((col - run_start) as f32) * ctx.metrics.width;
                paint_underline(ctx, x, y, width, fg);
            }
        }
    }
}

fn resolved_cell_fg(cell: &CellSnapshot, theme: &TerminalTheme) -> Color32 {
    let base = if cell.style.inverse { theme.resolve(cell.style.bg, false) } else { theme.resolve(cell.style.fg, true) };
    if cell.style.dim { theme.dim_color(base) } else { base }
}

fn paint_underline(ctx: &GridPaintCtx<'_>, x: f32, y: f32, width: f32, color: Color32) {
    let uy = y + ctx.metrics.height - 2.0;
    ctx.painter.line_segment([Pos2::new(x, uy), Pos2::new(x + width, uy)], Stroke::new(1.0, color));
}

fn paint_cursor(ctx: &GridPaintCtx<'_>) {
    if !ctx.snapshot.cursor.visible {
        return;
    }
    let cell_rect = cursor_screen_rect(ctx.origin, ctx.metrics, ctx.snapshot);
    let x = cell_rect.min.x;
    let y = cell_rect.min.y;

    if !ctx.focused {
        ctx.painter.rect_stroke(cell_rect, CornerRadius::same(1), Stroke::new(1.0, ctx.theme.muted_text), StrokeKind::Inside);
        return;
    }
    match ctx.cursor_shape {
        CursorShape::Bar => {
            let bar = Rect::from_min_size(Pos2::new(x, y + 1.0), Vec2::new(2.0, ctx.metrics.height - 2.0));
            ctx.painter.rect_filled(bar, CornerRadius::same(1), ctx.theme.cursor);
        }
        CursorShape::Block => {
            ctx.painter.rect_filled(cell_rect, CornerRadius::same(1), ctx.theme.cursor);
            if let Some(cell) =
                ctx.snapshot.rows.get(usize::from(ctx.snapshot.cursor.row)).and_then(|r| r.cells.get(usize::from(ctx.snapshot.cursor.col)))
                && !cell.text.is_empty()
            {
                let font = FontId::new(ctx.metrics.font_size, FontFamily::Monospace);
                ctx.painter.text(Pos2::new(x, y + 1.0), Align2::LEFT_TOP, &cell.text, font, ctx.theme.cursor_text);
            }
        }
        CursorShape::Underline => {
            let line = Rect::from_min_size(Pos2::new(x, y + ctx.metrics.height - 2.5), Vec2::new(ctx.metrics.width, 2.0));
            ctx.painter.rect_filled(line, CornerRadius::ZERO, ctx.theme.cursor);
        }
    }
}

/// Paints a sleek minimal scrollback indicator bar on the right edge of the terminal viewport.
pub fn paint_scrollbar(painter: &Painter, viewport: Rect, snapshot: &ScreenSnapshot, theme: &TerminalTheme) {
    if snapshot.scrollback_len == 0 {
        return;
    }
    let track_w = 5.0;
    let track = Rect::from_min_max(
        Pos2::new(viewport.right() - track_w - 3.0, viewport.top() + 6.0),
        Pos2::new(viewport.right() - 3.0, viewport.bottom() - 6.0),
    );
    painter.rect_filled(track, CornerRadius::same(3), theme.scrollbar_track);

    let visible = usize::from(snapshot.size.rows).max(1);
    let total = snapshot.scrollback_len + visible;
    let thumb_h = ((visible as f32 / total as f32) * track.height()).clamp(24.0, track.height());
    let progress = 1.0 - (snapshot.scroll_offset as f32 / snapshot.scrollback_len.max(1) as f32);
    let thumb_y = track.top() + progress * (track.height() - thumb_h);
    let thumb = Rect::from_min_size(Pos2::new(track.left(), thumb_y), Vec2::new(track_w, thumb_h));
    painter.rect_filled(thumb, CornerRadius::same(3), theme.scrollbar_thumb);
}

/// Paints a floating Fluent 2 "回到底部" pill when the user has scrolled into history.
pub fn show_scroll_bottom_pill(ui: &mut Ui, viewport: Rect, theme: &TerminalTheme) -> bool {
    let pill_w = 100.0;
    let pill_h = 26.0;
    let pill_rect = Rect::from_min_size(Pos2::new(viewport.right() - pill_w - 16.0, viewport.bottom() - pill_h - 12.0), Vec2::new(pill_w, pill_h));
    let resp = ui.allocate_rect(pill_rect, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    let fill = if resp.hovered() { theme.accent } else { theme.overlay_bg };
    let ink = if resp.hovered() { theme.cursor_text } else { theme.foreground };
    let painter = ui.painter();
    painter.rect_filled(pill_rect, CornerRadius::same(13), fill);
    painter.rect_stroke(pill_rect, CornerRadius::same(13), Stroke::new(1.0, theme.overlay_border), StrokeKind::Inside);
    let icon_rect = Rect::from_min_size(Pos2::new(pill_rect.left() + 10.0, pill_rect.center().y - 6.0), Vec2::splat(12.0));
    paint_fluent_ui(painter, icon_rect, FluentUiIcon::ChevronDown, ink);
    painter.text(Pos2::new(pill_rect.left() + 27.0, pill_rect.center().y), Align2::LEFT_CENTER, "回到底部", FontId::proportional(11.5), ink);
    resp.clicked()
}

/// Renders the Fluent 2 inline search overlay in the top-right corner of the terminal (`TC-V1-01`).
pub fn show_search_overlay(ui: &mut Ui, viewport: Rect, session: &TerminalSession, state: &mut TerminalViewState, theme: &TerminalTheme) {
    let card_w = 340.0_f32.min(viewport.width() - 24.0).max(220.0);
    let card_h = 34.0;
    let card_rect = Rect::from_min_size(Pos2::new(viewport.right() - card_w - 14.0, viewport.top() + 10.0), Vec2::new(card_w, card_h));
    let painter = ui.painter();
    painter.rect_filled(card_rect, CornerRadius::same(6), theme.overlay_bg);
    painter.rect_stroke(card_rect, CornerRadius::same(6), Stroke::new(1.0, theme.overlay_border), StrokeKind::Inside);

    let inner = card_rect.shrink2(Vec2::new(8.0, 4.0));
    ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            let icon_rect = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover()).0;
            paint_fluent_ui(ui.painter(), icon_rect, FluentUiIcon::Search, theme.muted_text);

            let input_w = (card_w - 186.0).max(80.0);
            let resp = ui.add_sized(
                Vec2::new(input_w, 24.0),
                TextEdit::singleline(&mut state.search_query).frame(egui::Frame::NONE).hint_text("查找").font(FontId::proportional(12.5)),
            );
            if state.search_focus_pending {
                resp.request_focus();
                state.search_focus_pending = false;
            }
            if resp.changed() {
                state.refresh_search(session);
            }
            if resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                if ui.input(|i| i.modifiers.shift) {
                    state.prev_match(session);
                } else {
                    state.next_match(session);
                }
            }
            if resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                state.close_search();
            }

            // Case-sensitive toggle "Aa"
            let (aa_r, aa_resp) = ui.allocate_exact_size(Vec2::new(22.0, 20.0), Sense::click());
            let aa_resp = aa_resp.on_hover_cursor(CursorIcon::PointingHand);
            if state.search_case_sensitive {
                ui.painter().rect_filled(aa_r, CornerRadius::same(4), theme.accent_soft);
            } else if aa_resp.hovered() {
                ui.painter().rect_filled(aa_r, CornerRadius::same(4), theme.scrollbar_track);
            }
            ui.painter().text(
                aa_r.center(),
                Align2::CENTER_CENTER,
                "Aa",
                FontId::proportional(11.0),
                if state.search_case_sensitive { theme.accent } else { theme.muted_text },
            );
            if aa_resp.on_hover_text("区分大小写").clicked() {
                state.search_case_sensitive = !state.search_case_sensitive;
                state.refresh_search(session);
            }

            let total = state.scrollback_matches.len();
            let count_text = if total == 0 { "0/0".to_owned() } else { format!("{}/{}", state.active_match + 1, total) };
            ui.label(egui::RichText::new(count_text).size(11.0).color(theme.muted_text));

            if icon_btn(ui, FluentUiIcon::ArrowUp, theme) {
                state.prev_match(session);
            }
            if icon_btn(ui, FluentUiIcon::ChevronDown, theme) {
                state.next_match(session);
            }
            if icon_btn(ui, FluentUiIcon::Dismiss, theme) {
                state.close_search();
            }
        });
    });
}

fn icon_btn(ui: &mut Ui, icon: FluentUiIcon, theme: &TerminalTheme) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(4), theme.scrollbar_track);
    }
    paint_fluent_ui(ui.painter(), rect.shrink(3.5), icon, theme.muted_text);
    resp.clicked()
}

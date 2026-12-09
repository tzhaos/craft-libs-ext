//! Interactive `egui` terminal widget binding [`craft_terminal::TerminalSession`] to
//! keyboard, Windows Chinese IME, SGR 1006 mouse reporting, `Ctrl+Click` links, and scrollback.

use craft_terminal::{
    GridPoint, KeyModifiers, ScreenSnapshot, TerminalKey, TerminalMouseButton, TerminalMouseEventKind, TerminalSession, TerminalSize, TextSelection,
    link_at_column,
};
use egui::{CornerRadius, CursorIcon, Event, ImeEvent, Key, Pos2, Rect, Sense, Ui, Vec2};

use crate::palette::TerminalTheme;
use crate::render::{
    CellMetrics, GridPaintCtx, cursor_screen_rect, paint_scrollbar, paint_terminal_grid, show_scroll_bottom_pill, show_search_overlay,
};
use crate::state::{TerminalAction, TerminalViewState};

const VIEWPORT_PAD_X: f32 = 12.0;
const VIEWPORT_PAD_Y: f32 = 10.0;

/// Reusable ArtCraft `egui` terminal emulator widget.
pub struct TerminalWidget<'a> {
    session: &'a TerminalSession,
    state: &'a mut TerminalViewState,
    theme: &'a TerminalTheme,
    focused: bool,
    auto_resize: bool,
    show_focus_bar: bool,
}

impl<'a> TerminalWidget<'a> {
    #[must_use]
    pub fn new(session: &'a TerminalSession, state: &'a mut TerminalViewState, theme: &'a TerminalTheme) -> Self {
        Self { session, state, theme, focused: true, auto_resize: true, show_focus_bar: false }
    }

    #[must_use]
    pub const fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    #[must_use]
    pub const fn auto_resize(mut self, auto_resize: bool) -> Self {
        self.auto_resize = auto_resize;
        self
    }

    /// Draws a crisp 2px accent bar along the top edge when this pane is active (split-pane mode).
    #[must_use]
    pub const fn show_focus_bar(mut self, show: bool) -> Self {
        self.show_focus_bar = show;
        self
    }

    /// Renders the terminal into all available space in `ui` and processes all input events.
    pub fn show(self, ui: &mut Ui) -> TerminalAction {
        let mut action = TerminalAction::default();
        let available = ui.available_size().max(Vec2::new(120.0, 64.0));
        let (viewport, response) = ui.allocate_exact_size(available, Sense::click_and_drag());
        if response.clicked() || response.drag_started() {
            response.request_focus();
            action.focus_gained = true;
        }

        let metrics = CellMetrics::measure(ui, self.state.font_size);
        let grid_origin = Pos2::new(viewport.left() + VIEWPORT_PAD_X, viewport.top() + VIEWPORT_PAD_Y);
        let usable_w = (viewport.width() - VIEWPORT_PAD_X * 2.0 - 8.0).max(metrics.width * 8.0);
        let usable_h = (viewport.height() - VIEWPORT_PAD_Y * 2.0).max(metrics.height * 2.0);
        let cols = ((usable_w / metrics.width).floor() as u16).max(TerminalSize::MIN_COLS);
        let rows = ((usable_h / metrics.height).floor() as u16).max(TerminalSize::MIN_ROWS);
        let target_size = TerminalSize::new(cols, rows);

        if self.auto_resize && self.state.last_grid_size != Some(target_size) {
            self.state.last_grid_size = Some(target_size);
            let _ = self.session.resize(target_size);
            self.state.invalidate_cache();
        }

        let is_focused = self.focused || response.has_focus();
        if is_focused != self.state.prev_focused {
            self.state.prev_focused = is_focused;
            if is_focused {
                self.state.ime_context_gen = self.state.ime_context_gen.wrapping_add(1).max(1);
            } else {
                self.state.ime_preedit = None;
            }
            let _ = self.session.send_focus(is_focused);
        }

        let snap_clone = self.state.snapshot(self.session).clone();
        if snap_clone.cwd != self.state.last_observed_cwd {
            self.state.last_observed_cwd = snap_clone.cwd.clone();
            action.cwd_changed = snap_clone.cwd.clone();
        }

        // Report exact screen-space cursor rect to OS so Windows Chinese/CJK IME candidate
        // windows track the terminal cursor accurately.
        if is_focused && !self.state.search_open {
            let cursor_rect = cursor_screen_rect(grid_origin, metrics, &snap_clone);
            ui.ctx().output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput::new(response.id, self.state.ime_context_gen, egui::IMEPurpose::Normal, viewport, cursor_rect));
            });
        }

        let pointer_ctx = PointerCtx { ui, response: &response, snapshot: &snap_clone, origin: grid_origin, metrics };
        handle_pointer_interactions(&pointer_ctx, self.session, self.state, &mut action);
        handle_wheel_scroll(ui, self.session, &snap_clone, &response, grid_origin, metrics);
        if is_focused && !self.state.search_open {
            handle_keyboard_and_ime(ui, self.session, self.state, &snap_clone, &mut action);
        }

        let painter = ui.painter_at(viewport);
        painter.rect_filled(viewport, CornerRadius::ZERO, self.theme.background);
        if self.show_focus_bar && is_focused {
            let bar = Rect::from_min_size(viewport.min, Vec2::new(viewport.width(), 2.0));
            painter.rect_filled(bar, CornerRadius::ZERO, self.theme.accent);
        }
        let hovered_ref = self.state.hovered_link.as_ref().map(|(row, link)| (*row, link));
        let paint_ctx = GridPaintCtx {
            painter: &painter,
            origin: grid_origin,
            metrics,
            snapshot: &snap_clone,
            theme: self.theme,
            selection: self.state.selection,
            hovered_link: hovered_ref,
            ime_preedit: self.state.ime_preedit.as_deref(),
            focused: is_focused,
            cursor_shape: self.state.cursor_shape,
        };
        paint_terminal_grid(&paint_ctx, &self.state.search_matches, self.state.active_match);
        paint_scrollbar(&painter, viewport, &snap_clone, self.theme);

        if snap_clone.is_scrolled_up() && show_scroll_bottom_pill(ui, viewport, self.theme) {
            self.session.scroll_to_bottom();
        }
        if self.state.search_open {
            show_search_overlay(ui, viewport, self.session, self.state, self.theme);
        }

        show_context_menu(&response, self.session, self.state, &snap_clone, ui.ctx(), &mut action);
        action
    }
}

struct PointerCtx<'a> {
    ui: &'a Ui,
    response: &'a egui::Response,
    snapshot: &'a ScreenSnapshot,
    origin: Pos2,
    metrics: CellMetrics,
}

fn pointer_to_cell(pos: Pos2, origin: Pos2, metrics: CellMetrics, snapshot: &ScreenSnapshot) -> GridPoint {
    let rel_x = (pos.x - origin.x).max(0.0);
    let rel_y = (pos.y - origin.y).max(0.0);
    let max_col = snapshot.size.cols.saturating_sub(1);
    let max_row = snapshot.size.rows.saturating_sub(1);
    let col = ((rel_x / metrics.width).floor() as u16).min(max_col);
    let row = ((rel_y / metrics.height).floor() as u16).min(max_row);
    GridPoint::new(row, col)
}

fn handle_pointer_interactions(ctx: &PointerCtx<'_>, session: &TerminalSession, state: &mut TerminalViewState, action: &mut TerminalAction) {
    let mods = ctx.ui.input(|i| i.modifiers);
    let ctrl = mods.ctrl || mods.command;

    // 1. Ctrl+Hover link detection & Ctrl+Click activation
    state.hovered_link = None;
    if ctrl
        && ctx.response.hovered()
        && let Some(pos) = ctx.ui.ctx().pointer_hover_pos()
    {
        let pt = pointer_to_cell(pos, ctx.origin, ctx.metrics, ctx.snapshot);
        if let Some(row) = ctx.snapshot.rows.get(usize::from(pt.row))
            && let Some(link) = link_at_column(row, pt.col, ctx.snapshot.cwd.as_deref())
        {
            ctx.ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            if ctx.response.clicked_by(egui::PointerButton::Primary) {
                action.open_link = Some(link.target);
                return;
            }
            state.hovered_link = Some((pt.row, link));
            return;
        }
    }
    if ctx.response.hovered() {
        ctx.ui.ctx().set_cursor_icon(CursorIcon::Text);
    }

    // 2. Forward mouse events to TUI apps when mouse reporting is active (unless Shift held for local copy)
    if ctx.snapshot.mouse_mode.is_active() && !mods.shift {
        forward_tui_mouse(ctx, session, mods);
        return;
    }

    // 3. Standard local text selection (click / double-click word / triple-click line / drag)
    handle_mouse_selection(state, ctx.response, ctx.snapshot, ctx.origin, ctx.metrics);
}

fn forward_tui_mouse(ctx: &PointerCtx<'_>, session: &TerminalSession, mods: egui::Modifiers) {
    let Some(pos) = ctx.response.interact_pointer_pos() else {
        return;
    };
    let pt = pointer_to_cell(pos, ctx.origin, ctx.metrics, ctx.snapshot);
    let kmods = KeyModifiers { ctrl: mods.ctrl || mods.command, alt: mods.alt, shift: mods.shift };
    if ctx.response.drag_started_by(egui::PointerButton::Primary) {
        let _ = session.send_mouse_event(TerminalMouseButton::Left, TerminalMouseEventKind::Press, pt.row, pt.col, kmods);
    } else if ctx.response.dragged_by(egui::PointerButton::Primary) {
        let _ = session.send_mouse_event(TerminalMouseButton::Left, TerminalMouseEventKind::Drag, pt.row, pt.col, kmods);
    } else if ctx.response.drag_stopped_by(egui::PointerButton::Primary) {
        let _ = session.send_mouse_event(TerminalMouseButton::Left, TerminalMouseEventKind::Release, pt.row, pt.col, kmods);
    } else if ctx.response.clicked_by(egui::PointerButton::Primary) {
        let _ = session.send_mouse_event(TerminalMouseButton::Left, TerminalMouseEventKind::Press, pt.row, pt.col, kmods);
        let _ = session.send_mouse_event(TerminalMouseButton::Left, TerminalMouseEventKind::Release, pt.row, pt.col, kmods);
    }
}

fn handle_mouse_selection(state: &mut TerminalViewState, response: &egui::Response, snapshot: &ScreenSnapshot, origin: Pos2, metrics: CellMetrics) {
    if response.triple_clicked()
        && let Some(pos) = response.interact_pointer_pos()
    {
        let pt = pointer_to_cell(pos, origin, metrics, snapshot);
        state.selection = TextSelection::line_at(snapshot, pt.row);
        state.dragging_anchor = None;
        return;
    }
    if response.double_clicked()
        && let Some(pos) = response.interact_pointer_pos()
    {
        let pt = pointer_to_cell(pos, origin, metrics, snapshot);
        state.selection = TextSelection::word_at(snapshot, pt);
        state.dragging_anchor = None;
        return;
    }
    if response.drag_started_by(egui::PointerButton::Primary)
        && let Some(pos) = response.interact_pointer_pos()
    {
        let pt = pointer_to_cell(pos, origin, metrics, snapshot);
        state.dragging_anchor = Some(pt);
        state.selection = Some(TextSelection::new(pt, pt));
    } else if response.dragged_by(egui::PointerButton::Primary)
        && let (Some(anchor), Some(pos)) = (state.dragging_anchor, response.interact_pointer_pos())
    {
        let focus = pointer_to_cell(pos, origin, metrics, snapshot);
        state.selection = Some(TextSelection::new(anchor, focus));
    } else if response.drag_stopped() {
        state.dragging_anchor = None;
        if state.selection.is_some_and(TextSelection::is_empty) {
            state.selection = None;
        }
    } else if response.clicked_by(egui::PointerButton::Primary) {
        state.selection = None;
    }
}

fn handle_wheel_scroll(ui: &Ui, session: &TerminalSession, snapshot: &ScreenSnapshot, response: &egui::Response, origin: Pos2, metrics: CellMetrics) {
    if !response.hovered() {
        return;
    }
    let delta_y = ui.input(|i| i.smooth_scroll_delta.y);
    if delta_y.abs() <= 1.0 {
        return;
    }
    let lines = (delta_y / 14.0).round() as isize;
    if lines == 0 {
        return;
    }
    if snapshot.mouse_mode.is_active() {
        let pt = ui.ctx().pointer_hover_pos().map_or(GridPoint::new(0, 0), |p| pointer_to_cell(p, origin, metrics, snapshot));
        let btn = if lines > 0 { TerminalMouseButton::WheelUp } else { TerminalMouseButton::WheelDown };
        for _ in 0..lines.unsigned_abs().min(5) {
            let _ = session.send_mouse_event(btn, TerminalMouseEventKind::Press, pt.row, pt.col, KeyModifiers::default());
        }
    } else if snapshot.alternate_screen {
        // Alternate screen (e.g. `less`, `git log`) without mouse mode: translate wheel to Up/Down arrows!
        let key = if lines > 0 { TerminalKey::ArrowUp } else { TerminalKey::ArrowDown };
        for _ in 0..lines.unsigned_abs().min(5) {
            let _ = session.send_key(key, KeyModifiers::default());
        }
    } else {
        session.scroll_lines(lines);
    }
}

fn handle_keyboard_and_ime(
    ui: &Ui,
    session: &TerminalSession,
    state: &mut TerminalViewState,
    snapshot: &ScreenSnapshot,
    action: &mut TerminalAction,
) {
    let events: Vec<Event> = ui.input(|i| i.events.clone());
    let mut committed_ime_this_frame = false;
    for ev in events {
        match ev {
            Event::Ime(ime_ev) => match ime_ev {
                ImeEvent::Preedit { text, .. } => {
                    state.ime_preedit = (!text.is_empty()).then_some(text);
                }
                ImeEvent::Commit(text) => {
                    state.ime_preedit = None;
                    if !text.is_empty() {
                        let _ = session.write_str(&text);
                        state.selection = None;
                        committed_ime_this_frame = true;
                    }
                }
                _ => {
                    state.ime_preedit = None;
                }
            },
            Event::Paste(text) => {
                let _ = session.paste_text(&text);
                state.selection = None;
            }
            Event::Text(text) => {
                // Skip duplicate Text event if IME already committed this exact frame.
                let mods = ui.input(|i| i.modifiers);
                if !committed_ime_this_frame && !mods.ctrl && !mods.command && !mods.alt {
                    let _ = session.write_str(&text);
                    state.selection = None;
                }
            }
            Event::Key { key, pressed: true, modifiers, .. } => {
                // Do not forward navigation/Enter keys while actively composing Chinese IME text!
                if state.ime_preedit.is_some() {
                    continue;
                }
                process_key_press(ui.ctx(), session, state, snapshot, key, modifiers, action);
            }
            _ => {}
        }
    }
}

struct ShortcutCtx<'a> {
    ctx: &'a egui::Context,
    session: &'a TerminalSession,
    snapshot: &'a ScreenSnapshot,
    key: Key,
    ctrl: bool,
    shift: bool,
}

fn process_key_press(
    ctx: &egui::Context,
    session: &TerminalSession,
    state: &mut TerminalViewState,
    snapshot: &ScreenSnapshot,
    key: Key,
    modifiers: egui::Modifiers,
    action: &mut TerminalAction,
) {
    let ctrl = modifiers.ctrl || modifiers.command;
    let sctx = ShortcutCtx { ctx, session, snapshot, key, ctrl, shift: modifiers.shift };
    if handle_ui_shortcut(&sctx, state, action) {
        return;
    }
    let key_mods = KeyModifiers { ctrl, alt: modifiers.alt, shift: modifiers.shift };
    if let Some(term_key) = map_egui_key(key, ctrl || modifiers.alt) {
        let _ = session.send_key(term_key, key_mods);
        state.selection = None;
    }
}

fn handle_ui_shortcut(sctx: &ShortcutCtx<'_>, state: &mut TerminalViewState, action: &mut TerminalAction) -> bool {
    if sctx.ctrl && sctx.shift && sctx.key == Key::F {
        state.open_search(sctx.session);
        return true;
    }
    if sctx.ctrl && sctx.shift && sctx.key == Key::C {
        copy_active_selection(sctx.ctx, state, sctx.snapshot, action);
        return true;
    }
    if sctx.ctrl && !sctx.shift && sctx.key == Key::C && state.selection.is_some_and(|s| !s.is_empty()) {
        copy_active_selection(sctx.ctx, state, sctx.snapshot, action);
        state.selection = None;
        return true;
    }
    if sctx.ctrl && matches!(sctx.key, Key::Plus | Key::Equals) {
        action.font_size_changed = Some(state.adjust_font_size(1.0));
        return true;
    }
    if sctx.ctrl && sctx.key == Key::Minus {
        action.font_size_changed = Some(state.adjust_font_size(-1.0));
        return true;
    }
    if sctx.ctrl && sctx.key == Key::Num0 {
        action.font_size_changed = Some(state.reset_font_size());
        return true;
    }
    if sctx.shift && sctx.key == Key::PageUp {
        let page = isize::try_from(sctx.snapshot.size.rows.saturating_sub(2).max(1)).unwrap_or(1);
        sctx.session.scroll_lines(page);
        return true;
    }
    if sctx.shift && sctx.key == Key::PageDown {
        let page = isize::try_from(sctx.snapshot.size.rows.saturating_sub(2).max(1)).unwrap_or(1);
        sctx.session.scroll_lines(-page);
        return true;
    }
    false
}

fn copy_active_selection(ctx: &egui::Context, state: &TerminalViewState, snapshot: &ScreenSnapshot, action: &mut TerminalAction) {
    if let Some(sel) = state.selection {
        let text = sel.extract_text(snapshot);
        if !text.is_empty() {
            ctx.copy_text(text.clone());
            action.copied_text = Some(text);
        }
    }
}

fn map_egui_key(key: Key, include_letters: bool) -> Option<TerminalKey> {
    match key {
        Key::Enter => Some(TerminalKey::Enter),
        Key::Tab => Some(TerminalKey::Tab),
        Key::Backspace => Some(TerminalKey::Backspace),
        Key::Escape => Some(TerminalKey::Escape),
        Key::Insert => Some(TerminalKey::Insert),
        Key::Delete => Some(TerminalKey::Delete),
        Key::Home => Some(TerminalKey::Home),
        Key::End => Some(TerminalKey::End),
        Key::PageUp => Some(TerminalKey::PageUp),
        Key::PageDown => Some(TerminalKey::PageDown),
        Key::ArrowUp => Some(TerminalKey::ArrowUp),
        Key::ArrowDown => Some(TerminalKey::ArrowDown),
        Key::ArrowLeft => Some(TerminalKey::ArrowLeft),
        Key::ArrowRight => Some(TerminalKey::ArrowRight),
        Key::F1 => Some(TerminalKey::Function(1)),
        Key::F2 => Some(TerminalKey::Function(2)),
        Key::F3 => Some(TerminalKey::Function(3)),
        Key::F4 => Some(TerminalKey::Function(4)),
        Key::F5 => Some(TerminalKey::Function(5)),
        Key::F6 => Some(TerminalKey::Function(6)),
        Key::F7 => Some(TerminalKey::Function(7)),
        Key::F8 => Some(TerminalKey::Function(8)),
        Key::F9 => Some(TerminalKey::Function(9)),
        Key::F10 => Some(TerminalKey::Function(10)),
        Key::F11 => Some(TerminalKey::Function(11)),
        Key::F12 => Some(TerminalKey::Function(12)),
        other if include_letters => map_letter_key(other).map(TerminalKey::Char),
        _ => None,
    }
}

fn map_letter_key(key: Key) -> Option<char> {
    let ch = match key {
        Key::A => 'a',
        Key::B => 'b',
        Key::C => 'c',
        Key::D => 'd',
        Key::E => 'e',
        Key::F => 'f',
        Key::G => 'g',
        Key::H => 'h',
        Key::I => 'i',
        Key::J => 'j',
        Key::K => 'k',
        Key::L => 'l',
        Key::M => 'm',
        Key::N => 'n',
        Key::O => 'o',
        Key::P => 'p',
        Key::Q => 'q',
        Key::R => 'r',
        Key::S => 's',
        Key::T => 't',
        Key::U => 'u',
        Key::V => 'v',
        Key::W => 'w',
        Key::X => 'x',
        Key::Y => 'y',
        Key::Z => 'z',
        Key::OpenBracket => '[',
        Key::CloseBracket => ']',
        Key::Backslash => '\\',
        _ => return None,
    };
    Some(ch)
}

fn show_context_menu(
    response: &egui::Response,
    session: &TerminalSession,
    state: &mut TerminalViewState,
    snapshot: &ScreenSnapshot,
    ctx: &egui::Context,
    action: &mut TerminalAction,
) {
    response.context_menu(|ui| {
        let has_sel = state.selection.is_some_and(|s| !s.is_empty());
        if ui.add_enabled(has_sel, egui::Button::new("复制  Ctrl+Shift+C")).clicked() {
            copy_active_selection(ctx, state, snapshot, action);
            ui.close();
        }
        if ui.button("查找  Ctrl+Shift+F").clicked() {
            state.open_search(session);
            ui.close();
        }
        ui.separator();
        if ui.button("向右分屏").clicked() {
            action.split_horizontal_requested = true;
            ui.close();
        }
        if ui.button("向下分屏").clicked() {
            action.split_vertical_requested = true;
            ui.close();
        }
        ui.separator();
        if ui.button("清屏").clicked() {
            session.clear_screen();
            state.selection = None;
            action.cleared = true;
            ui.close();
        }
    });
}

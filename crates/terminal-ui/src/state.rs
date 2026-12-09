//! Persistent per-pane UI state and action outputs for [`crate::TerminalWidget`].

use std::path::PathBuf;

use craft_terminal::{
    CursorShape, DetectedLink, GridPoint, LinkTarget, ScreenSnapshot, ScrollbackSearchMatch, SearchMatch, TerminalSession, TerminalSize,
    TextSelection, find_viewport_matches,
};

/// Actions emitted by [`crate::TerminalWidget::show`] for the hosting application to handle.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TerminalAction {
    pub copied_text: Option<String>,
    pub font_size_changed: Option<f32>,
    pub cleared: bool,
    pub focus_gained: bool,
    pub open_new_tab_requested: bool,
    pub split_horizontal_requested: bool,
    pub split_vertical_requested: bool,
    pub close_pane_requested: bool,
    pub open_link: Option<LinkTarget>,
    pub cwd_changed: Option<PathBuf>,
}

/// Interactive view state for a single terminal pane (selection, IME, search, zoom, snapshot cache).
#[derive(Clone, Debug)]
pub struct TerminalViewState {
    pub font_size: f32,
    pub cursor_shape: CursorShape,
    pub selection: Option<TextSelection>,
    pub dragging_anchor: Option<GridPoint>,
    pub ime_preedit: Option<String>,
    pub hovered_link: Option<(u16, DetectedLink)>,
    pub search_open: bool,
    pub search_query: String,
    pub search_case_sensitive: bool,
    pub search_focus_pending: bool,
    pub search_matches: Vec<SearchMatch>,
    pub scrollback_matches: Vec<ScrollbackSearchMatch>,
    pub active_match: usize,
    pub last_grid_size: Option<TerminalSize>,
    pub(crate) prev_focused: bool,
    pub(crate) ime_context_gen: u64,
    pub(crate) last_observed_cwd: Option<PathBuf>,
    cached_generation: u64,
    cached_snapshot: Option<ScreenSnapshot>,
}

impl Default for TerminalViewState {
    fn default() -> Self {
        Self {
            font_size: 13.0,
            cursor_shape: CursorShape::Bar,
            selection: None,
            dragging_anchor: None,
            ime_preedit: None,
            hovered_link: None,
            search_open: false,
            search_query: String::new(),
            search_case_sensitive: false,
            search_focus_pending: false,
            search_matches: Vec::new(),
            scrollback_matches: Vec::new(),
            active_match: 0,
            last_grid_size: None,
            prev_focused: false,
            ime_context_gen: 1,
            last_observed_cwd: None,
            cached_generation: 0,
            cached_snapshot: None,
        }
    }
}

impl TerminalViewState {
    pub const MIN_FONT_SIZE: f32 = 9.0;
    pub const MAX_FONT_SIZE: f32 = 28.0;

    /// Returns a fresh or cached [`ScreenSnapshot`] for `session`, refreshing search hits when dirty.
    pub fn snapshot<'a>(&'a mut self, session: &TerminalSession) -> &'a ScreenSnapshot {
        let current_gen = session.generation();
        let needs_refresh = self.cached_snapshot.is_none() || self.cached_generation != current_gen;
        if needs_refresh {
            let snap = session.snapshot();
            self.cached_generation = snap.generation;
            if self.search_open && !self.search_query.trim().is_empty() {
                self.search_matches = find_viewport_matches(&snap, &self.search_query);
                self.scrollback_matches = session.search_scrollback(&self.search_query, self.search_case_sensitive);
                if self.active_match >= self.scrollback_matches.len() {
                    self.active_match = 0;
                }
            } else {
                self.search_matches.clear();
                self.scrollback_matches.clear();
                self.active_match = 0;
            }
            self.cached_snapshot = Some(snap);
        }
        if self.cached_snapshot.is_none() {
            self.cached_snapshot = Some(session.snapshot());
        }
        self.cached_snapshot.as_ref().unwrap_or_else(|| unreachable_fallback())
    }

    /// Recomputes full-scrollback + visible search matches immediately after query text changes.
    pub fn refresh_search(&mut self, session: &TerminalSession) {
        if self.search_open && !self.search_query.trim().is_empty() {
            self.scrollback_matches = session.search_scrollback(&self.search_query, self.search_case_sensitive);
            if let Some(snap) = &self.cached_snapshot {
                self.search_matches = find_viewport_matches(snap, &self.search_query);
            }
            self.active_match = self.active_match.min(self.scrollback_matches.len().saturating_sub(1));
            self.jump_to_active_match(session);
        } else {
            self.search_matches.clear();
            self.scrollback_matches.clear();
            self.active_match = 0;
        }
    }

    pub fn open_search(&mut self, session: &TerminalSession) {
        self.search_open = true;
        self.search_focus_pending = true;
        self.refresh_search(session);
    }

    pub fn close_search(&mut self) {
        self.search_open = false;
        self.search_matches.clear();
        self.scrollback_matches.clear();
        self.active_match = 0;
    }

    pub fn next_match(&mut self, session: &TerminalSession) {
        if !self.scrollback_matches.is_empty() {
            self.active_match = (self.active_match + 1) % self.scrollback_matches.len();
            self.jump_to_active_match(session);
        }
    }

    pub fn prev_match(&mut self, session: &TerminalSession) {
        if !self.scrollback_matches.is_empty() {
            self.active_match = (self.active_match + self.scrollback_matches.len() - 1) % self.scrollback_matches.len();
            self.jump_to_active_match(session);
        }
    }

    fn jump_to_active_match(&mut self, session: &TerminalSession) {
        if let Some(hit) = self.scrollback_matches.get(self.active_match) {
            session.set_scroll_offset(hit.scroll_offset);
            self.invalidate_cache();
        }
    }

    pub fn adjust_font_size(&mut self, delta: f32) -> f32 {
        self.font_size = (self.font_size + delta).clamp(Self::MIN_FONT_SIZE, Self::MAX_FONT_SIZE);
        self.font_size
    }

    pub fn reset_font_size(&mut self) -> f32 {
        self.font_size = 13.0;
        self.font_size
    }

    pub fn invalidate_cache(&mut self) {
        self.cached_generation = 0;
    }
}

fn unreachable_fallback() -> &'static ScreenSnapshot {
    static FALLBACK: std::sync::OnceLock<ScreenSnapshot> = std::sync::OnceLock::new();
    FALLBACK.get_or_init(|| {
        let sess = TerminalSession::from_static_buffer(80, 24, 0, b"");
        sess.snapshot()
    })
}

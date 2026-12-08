//! Persistent per-pane UI state and action outputs for [`crate::TerminalWidget`].

use craft_terminal::{CursorShape, GridPoint, ScreenSnapshot, SearchMatch, TerminalSession, TerminalSize, TextSelection, find_viewport_matches};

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
}

/// Interactive view state for a single terminal pane (selection, search, zoom, snapshot cache).
#[derive(Clone, Debug)]
pub struct TerminalViewState {
    pub font_size: f32,
    pub cursor_shape: CursorShape,
    pub selection: Option<TextSelection>,
    pub dragging_anchor: Option<GridPoint>,
    pub search_open: bool,
    pub search_query: String,
    pub search_focus_pending: bool,
    pub search_matches: Vec<SearchMatch>,
    pub active_match: usize,
    pub last_grid_size: Option<TerminalSize>,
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
            search_open: false,
            search_query: String::new(),
            search_focus_pending: false,
            search_matches: Vec::new(),
            active_match: 0,
            last_grid_size: None,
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
                if self.active_match >= self.search_matches.len() {
                    self.active_match = 0;
                }
            } else {
                self.search_matches.clear();
                self.active_match = 0;
            }
            self.cached_snapshot = Some(snap);
        }
        // Refresh path guarantees cached_snapshot is Some; use fallback only for panic-free compliance.
        if self.cached_snapshot.is_none() {
            self.cached_snapshot = Some(session.snapshot());
        }
        self.cached_snapshot.as_ref().unwrap_or_else(|| unreachable_fallback())
    }

    /// Recomputes search matches immediately after query text changes.
    pub fn refresh_search(&mut self) {
        if let Some(snap) = &self.cached_snapshot {
            if self.search_open && !self.search_query.trim().is_empty() {
                self.search_matches = find_viewport_matches(snap, &self.search_query);
                self.active_match = self.active_match.min(self.search_matches.len().saturating_sub(1));
            } else {
                self.search_matches.clear();
                self.active_match = 0;
            }
        }
    }

    pub fn open_search(&mut self) {
        self.search_open = true;
        self.search_focus_pending = true;
        self.refresh_search();
    }

    pub fn close_search(&mut self) {
        self.search_open = false;
        self.search_matches.clear();
        self.active_match = 0;
    }

    pub fn next_match(&mut self) {
        if !self.search_matches.is_empty() {
            self.active_match = (self.active_match + 1) % self.search_matches.len();
        }
    }

    pub fn prev_match(&mut self) {
        if !self.search_matches.is_empty() {
            self.active_match = (self.active_match + self.search_matches.len() - 1) % self.search_matches.len();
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

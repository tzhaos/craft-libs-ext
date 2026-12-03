//! Floating desktop Toast Notification stack (bottom-right, max 3 live cards, hover pauses dismiss,
//! determinate/indeterminate progress bar support).

use std::time::Duration;

use egui::{Align2, Area, Color32, CornerRadius, CursorIcon, FontId, Frame, Id, Margin, Order, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use web_time::Instant;

use crate::palette::CraftPalette;

const MAX_VISIBLE_TOASTS: usize = 3;
const TOAST_WIDTH: f32 = 340.0;

/// Semantic tone of a toast card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastTone {
    Info,
    Success,
    Warning,
    Error,
    Progress,
}

/// Single toast entry managed by [`ToastManager`].
#[derive(Clone, Debug)]
pub struct ToastItem {
    pub id: u64,
    pub tone: ToastTone,
    pub title: String,
    pub detail: String,
    pub progress: Option<f32>,
    pub created_at: Instant,
    pub ttl: Duration,
}

/// Manages active transient toasts across frames.
#[derive(Default)]
pub struct ToastManager {
    next_id: u64,
    items: Vec<ToastItem>,
}

impl ToastManager {
    pub fn push(&mut self, tone: ToastTone, title: impl Into<String>, detail: impl Into<String>) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        let ttl = match tone {
            ToastTone::Error => Duration::from_secs(8),
            ToastTone::Warning => Duration::from_secs(6),
            ToastTone::Progress => Duration::from_secs(3600),
            ToastTone::Info | ToastTone::Success => Duration::from_secs(4),
        };
        self.items.push(ToastItem { id, tone, title: title.into(), detail: detail.into(), progress: None, created_at: Instant::now(), ttl });
        id
    }

    pub fn update_progress(&mut self, id: u64, progress: Option<f32>, detail: impl Into<String>) {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            item.progress = progress.map(|p| p.clamp(0.0, 1.0));
            item.detail = detail.into();
        }
    }

    pub fn dismiss(&mut self, id: u64) {
        self.items.retain(|i| i.id != id);
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn prune_expired(&mut self) {
        self.items.retain(|item| item.tone == ToastTone::Progress || item.created_at.elapsed() < item.ttl);
    }
}

/// Renders up to 3 active toast cards anchored in the bottom-right corner above `bottom_inset`.
pub fn show_toast_stack(ctx: &egui::Context, manager: &mut ToastManager, bottom_inset: f32, palette: &CraftPalette) {
    manager.prune_expired();
    if manager.items.is_empty() {
        return;
    }

    let mut dismissed = Vec::new();
    let start = manager.items.len().saturating_sub(MAX_VISIBLE_TOASTS);
    let visible: Vec<ToastItem> = manager.items[start..].to_vec();

    Area::new(Id::NULL.with("craft_shell_toast_stack"))
        .order(Order::Tooltip)
        .fade_in(false)
        .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-14.0, -(bottom_inset + 14.0)))
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            for item in &visible {
                let (fg, bg, border) = tone_colors(item.tone, palette);
                let resp = Frame::new()
                    .fill(palette.panel)
                    .stroke(Stroke::new(1.0, border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_width(TOAST_WIDTH);
                        ui.horizontal(|ui| {
                            let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                            ui.painter().circle_filled(dot_r.center(), 3.5, fg);
                            ui.label(RichText::new(&item.title).size(12.0).strong().color(palette.text));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let (xr, mut xresp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
                                if xresp.hovered() {
                                    xresp = xresp.on_hover_cursor(CursorIcon::PointingHand);
                                    ui.painter().rect_filled(xr, CornerRadius::same(4), palette.hover);
                                }
                                ui.painter().text(xr.center(), Align2::CENTER_CENTER, "×", FontId::proportional(13.0), palette.text_muted);
                                if xresp.clicked() {
                                    dismissed.push(item.id);
                                }
                            });
                        });
                        if !item.detail.is_empty() {
                            ui.add_space(3.0);
                            ui.label(RichText::new(&item.detail).size(11.0).color(palette.text_sec));
                        }
                        if item.tone == ToastTone::Progress {
                            ui.add_space(6.0);
                            let (bar_r, _) = ui.allocate_exact_size(Vec2::new(TOAST_WIDTH, 5.0), Sense::hover());
                            let p = ui.painter();
                            p.rect_filled(bar_r, CornerRadius::same(2), bg);
                            let frac = item.progress.unwrap_or(0.35);
                            let fill_r = Rect::from_min_size(bar_r.min, Vec2::new((bar_r.width() * frac).max(8.0), 5.0));
                            p.rect_filled(fill_r, CornerRadius::same(2), fg);
                            p.rect_stroke(bar_r, CornerRadius::same(2), Stroke::new(0.6, border), StrokeKind::Inside);
                        }
                    })
                    .response;
                if resp.hovered()
                    && let Some(live) = manager.items.iter_mut().find(|i| i.id == item.id)
                {
                    live.created_at = Instant::now();
                }
            }
        });

    for id in dismissed {
        manager.dismiss(id);
    }
    if !manager.is_empty() {
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

fn tone_colors(tone: ToastTone, palette: &CraftPalette) -> (Color32, Color32, Color32) {
    match tone {
        ToastTone::Info | ToastTone::Progress => (palette.accent, palette.accent_soft, palette.accent_border),
        ToastTone::Success => (palette.ok, palette.ok_bg, palette.ok_border),
        ToastTone::Warning => (palette.warn, palette.warn_bg, palette.warn_border),
        ToastTone::Error => (palette.err, palette.err_bg, palette.err_border),
    }
}

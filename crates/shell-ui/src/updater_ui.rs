//! ArtCraft v5 In-App Updater UI widgets (`craft-shell-ui`).
//!
//! Pure `egui` presentation primitives with ZERO HTTP or filesystem dependencies:
//! - [`show_update_toast`]: floating bottom-right update banner/progress card with action buttons.
//! - [`show_update_settings_section`]: Settings -> Updates workbench section (status card,
//!   progress bar, thread concurrency selector, prerelease toggle, and HTTPS mirror input).

use egui::{
    Align, Align2, Area, Color32, CornerRadius, CursorIcon, FontId, Frame, Id, Layout, Margin, Order, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};

use crate::controls::{ButtonSpec, ButtonTone, ChipStyle, centered_row, craft_button, paint_hairline, paint_hairline_chip};
use crate::overlays::settings_option_pill;
use crate::palette::CraftPalette;

const BANNER_WIDTH: f32 = 356.0;

/// Semantic tone for update status indicators and banners.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateBannerTone {
    Info,
    Progress,
    Success,
    Warning,
    Error,
}

/// User intent emitted by update banners or the Settings -> Updates section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateUiAction {
    CheckNow,
    StartDownload,
    PauseDownload,
    ResumeDownload,
    CancelDownload,
    RestartToUpdate,
    OpenReleases,
    OpenLog,
    Dismiss,
}

/// Single action button rendered inside an update banner or settings status card.
#[derive(Clone, Copy, Debug)]
pub struct UpdateActionButton<'a> {
    pub label: &'a str,
    pub action: UpdateUiAction,
    pub tone: ButtonTone,
    pub enabled: bool,
}

/// Progress indicator state for update cards.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UpdateProgressBar {
    None,
    /// Determinate fraction in `0.0..=1.0`.
    Determinate(f32),
    /// Indeterminate animated sweep (checking, verifying, staging).
    Indeterminate,
}

/// View model for the floating bottom-right update toast/banner.
#[derive(Clone, Copy, Debug)]
pub struct UpdateBannerModel<'a> {
    pub tone: UpdateBannerTone,
    pub title: &'a str,
    pub detail: &'a str,
    pub progress: UpdateProgressBar,
    pub actions: &'a [UpdateActionButton<'a>],
    pub dismissible: bool,
}

/// Editable update preference values bound to [`show_update_settings_section`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdatePrefsDraft {
    pub max_threads: u8,
    pub include_prereleases: bool,
    pub mirror_prefix: String,
}

/// Live read-only status shown inside the Settings -> Updates status card.
#[derive(Clone, Copy, Debug)]
pub struct UpdateSettingsState<'a> {
    pub current_version: &'a str,
    pub install_kind_badge: &'a str,
    pub tone: UpdateBannerTone,
    pub headline: &'a str,
    pub detail: &'a str,
    pub progress: UpdateProgressBar,
    pub actions: &'a [UpdateActionButton<'a>],
}

/// Localized labels for [`show_update_settings_section`].
#[derive(Clone, Copy, Debug)]
pub struct UpdateSettingsCopy<'a> {
    pub section_title: &'a str,
    pub section_subtitle: &'a str,
    pub threads_label: &'a str,
    pub threads_hint: &'a str,
    pub prerelease_label: &'a str,
    pub prerelease_hint: &'a str,
    pub mirror_label: &'a str,
    pub mirror_hint: &'a str,
    pub mirror_placeholder: &'a str,
    pub mirror_clear_label: &'a str,
}

/// Result returned by [`show_update_settings_section`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UpdateSettingsOutcome {
    pub action: Option<UpdateUiAction>,
    pub prefs_changed: bool,
}

/// Renders a floating ArtCraft v5 update toast/banner anchored at the bottom-right corner.
///
/// Returns the clicked [`UpdateUiAction`] (including [`UpdateUiAction::Dismiss`] when `×` is clicked).
pub fn show_update_toast(
    ctx: &egui::Context,
    id_salt: &str,
    bottom_inset: f32,
    model: &UpdateBannerModel<'_>,
    palette: &CraftPalette,
) -> Option<UpdateUiAction> {
    let mut clicked = None;
    let (fg, bg, border) = banner_tone_colors(model.tone, palette);
    let shadow_alpha = if palette.is_dark { 104 } else { 44 };

    Area::new(Id::NULL.with(id_salt))
        .order(Order::Tooltip)
        .fade_in(false)
        .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-14.0, -(bottom_inset + 14.0)))
        .show(ctx, |ui| {
            Frame::new()
                .fill(palette.panel)
                .stroke(Stroke::new(1.0, border))
                .corner_radius(CornerRadius::same(9))
                .inner_margin(Margin::symmetric(14, 12))
                .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 20, spread: 0, color: Color32::from_black_alpha(shadow_alpha) })
                .show(ui, |ui| {
                    ui.set_width(BANNER_WIDTH);
                    ui.spacing_mut().item_spacing.y = 6.0;

                    if paint_banner_header(ui, model.title, fg, model.dismissible, palette) {
                        clicked = Some(UpdateUiAction::Dismiss);
                    }
                    if !model.detail.is_empty() {
                        ui.label(RichText::new(model.detail).size(11.0).color(palette.text_sec));
                    }
                    paint_progress_bar(ui, BANNER_WIDTH, model.progress, fg, bg, border);
                    if let Some(act) = paint_action_row(ui, model.actions, 24.0, 11.0, palette) {
                        clicked = Some(act);
                    }
                });
        });

    if matches!(model.progress, UpdateProgressBar::Indeterminate) {
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }

    clicked
}

/// Renders the shared ArtCraft v5 Settings -> Updates workbench section.
pub fn show_update_settings_section(
    ui: &mut Ui,
    prefs: &mut UpdatePrefsDraft,
    state: &UpdateSettingsState<'_>,
    copy: &UpdateSettingsCopy<'_>,
    palette: &CraftPalette,
) -> UpdateSettingsOutcome {
    let mut outcome = UpdateSettingsOutcome::default();

    ui.label(RichText::new(copy.section_title).size(15.0).strong().color(palette.text));
    ui.add_space(3.0);
    ui.label(RichText::new(copy.section_subtitle).size(11.5).color(palette.text_sec));
    ui.add_space(14.0);

    outcome.action = paint_status_card(ui, state, palette);
    ui.add_space(16.0);
    paint_hairline(ui, palette.divider);
    ui.add_space(14.0);

    if paint_threads_row(ui, &mut prefs.max_threads, copy, palette) {
        outcome.prefs_changed = true;
    }
    ui.add_space(14.0);

    if paint_prerelease_row(ui, &mut prefs.include_prereleases, copy, palette) {
        outcome.prefs_changed = true;
    }
    ui.add_space(14.0);

    if paint_mirror_row(ui, &mut prefs.mirror_prefix, copy, palette) {
        outcome.prefs_changed = true;
    }

    if matches!(state.progress, UpdateProgressBar::Indeterminate) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    }

    outcome
}

fn paint_banner_header(ui: &mut Ui, title: &str, dot_color: Color32, dismissible: bool, palette: &CraftPalette) -> bool {
    let mut dismissed = false;
    centered_row(ui, 20.0, |ui| {
        let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
        ui.painter().circle_filled(dot_r.center(), 3.5, dot_color);
        ui.label(RichText::new(title).size(12.0).strong().color(palette.text));
        if dismissible {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (xr, mut xresp) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                if xresp.hovered() {
                    xresp = xresp.on_hover_cursor(CursorIcon::PointingHand);
                    ui.painter().rect_filled(xr, CornerRadius::same(4), palette.hover);
                }
                ui.painter().text(xr.center(), Align2::CENTER_CENTER, "×", FontId::proportional(13.0), palette.text_muted);
                if xresp.clicked() {
                    dismissed = true;
                }
            });
        }
    });
    dismissed
}

fn paint_status_card(ui: &mut Ui, state: &UpdateSettingsState<'_>, palette: &CraftPalette) -> Option<UpdateUiAction> {
    let (fg, bg, border) = banner_tone_colors(state.tone, palette);
    let mut clicked = None;

    Frame::new()
        .fill(palette.panel_hdr)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            let inner_w = ui.available_width().max(200.0);
            ui.set_width(inner_w);
            ui.spacing_mut().item_spacing.y = 8.0;

            // Top row: status dot + headline on left, version + install kind badges on right
            centered_row(ui, 22.0, |ui| {
                let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                ui.painter().circle_filled(dot_r.center(), 3.5, fg);
                ui.label(RichText::new(state.headline).size(12.5).strong().color(palette.text));

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !state.current_version.is_empty() {
                        paint_badge(ui, state.current_version, true, palette);
                    }
                    if !state.install_kind_badge.is_empty() {
                        paint_badge(ui, state.install_kind_badge, false, palette);
                    }
                });
            });

            if !state.detail.is_empty() {
                ui.label(RichText::new(state.detail).size(11.5).color(palette.text_sec));
            }

            paint_progress_bar(ui, inner_w, state.progress, fg, bg, border);
            clicked = paint_action_row(ui, state.actions, 28.0, 11.5, palette);
        });

    clicked
}

fn paint_badge(ui: &mut Ui, label: &str, mono: bool, palette: &CraftPalette) {
    let font = if mono { FontId::monospace(10.0) } else { FontId::proportional(10.0) };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, palette.text_sec);
    let w = (galley.size().x + 14.0).ceil().max(32.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 20.0), Sense::hover());
    paint_hairline_chip(
        ui.painter(),
        rect,
        label,
        ChipStyle { fg: palette.text_sec, bg: palette.panel, border: palette.border, dot: None, mono, font_size: 10.0 },
    );
}

fn paint_progress_bar(ui: &mut Ui, width: f32, progress: UpdateProgressBar, fg: Color32, bg: Color32, border: Color32) {
    match progress {
        UpdateProgressBar::None => {}
        UpdateProgressBar::Determinate(frac) => {
            let (bar_r, _) = ui.allocate_exact_size(Vec2::new(width.max(60.0), 6.0), Sense::hover());
            let p = ui.painter();
            p.rect_filled(bar_r, CornerRadius::same(3), bg);
            let clamped = frac.clamp(0.0, 1.0);
            if clamped > 0.001 {
                let fill_w = (bar_r.width() * clamped).max(6.0).min(bar_r.width());
                let fill_r = Rect::from_min_size(bar_r.min, Vec2::new(fill_w, bar_r.height()));
                p.rect_filled(fill_r, CornerRadius::same(3), fg);
            }
            p.rect_stroke(bar_r, CornerRadius::same(3), Stroke::new(0.6, border), StrokeKind::Inside);
        }
        UpdateProgressBar::Indeterminate => {
            let (bar_r, _) = ui.allocate_exact_size(Vec2::new(width.max(60.0), 6.0), Sense::hover());
            let p = ui.painter();
            p.rect_filled(bar_r, CornerRadius::same(3), bg);
            let t = ui.ctx().input(|i| i.time) as f32;
            let phase = (t * 0.75).fract();
            let seg_w = (bar_r.width() * 0.28).max(24.0);
            let travel = bar_r.width() + seg_w;
            let start_x = bar_r.min.x - seg_w + phase * travel;
            let clipped_min = start_x.max(bar_r.min.x);
            let clipped_max = (start_x + seg_w).min(bar_r.max.x);
            if clipped_max > clipped_min + 1.0 {
                let fill_r = Rect::from_min_max(Pos2::new(clipped_min, bar_r.min.y), Pos2::new(clipped_max, bar_r.max.y));
                p.rect_filled(fill_r, CornerRadius::same(3), fg);
            }
            p.rect_stroke(bar_r, CornerRadius::same(3), Stroke::new(0.6, border), StrokeKind::Inside);
        }
    }
}

fn paint_action_row(ui: &mut Ui, actions: &[UpdateActionButton<'_>], height: f32, font_size: f32, palette: &CraftPalette) -> Option<UpdateUiAction> {
    if actions.is_empty() {
        return None;
    }
    let mut clicked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        for btn in actions {
            let resp =
                craft_button(ui, ButtonSpec { label: btn.label, tone: btn.tone, min_width: None, height, font_size, enabled: btn.enabled }, palette);
            if btn.enabled && resp.clicked() {
                clicked = Some(btn.action);
            }
        }
    });
    clicked
}

fn paint_threads_row(ui: &mut Ui, max_threads: &mut u8, copy: &UpdateSettingsCopy<'_>, palette: &CraftPalette) -> bool {
    let mut changed = false;
    ui.label(RichText::new(copy.threads_label).size(12.0).strong().color(palette.text));
    ui.add_space(2.0);
    ui.label(RichText::new(copy.threads_hint).size(11.0).color(palette.text_muted));
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for count in [1u8, 2, 4, 6] {
            let lbl = format!("{count}");
            let selected = *max_threads == count;
            if settings_option_pill(ui, &lbl, selected, 44.0, palette).clicked() && !selected {
                *max_threads = count;
                changed = true;
            }
        }
    });
    changed
}

fn paint_prerelease_row(ui: &mut Ui, include_prereleases: &mut bool, copy: &UpdateSettingsCopy<'_>, palette: &CraftPalette) -> bool {
    let mut changed = false;
    centered_row(ui, 36.0, |ui| {
        let text_w = (ui.available_width() - 52.0).max(160.0);
        ui.allocate_ui_with_layout(Vec2::new(text_w, 36.0), Layout::top_down(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(RichText::new(copy.prerelease_label).size(12.0).strong().color(palette.text));
            ui.label(RichText::new(copy.prerelease_hint).size(11.0).color(palette.text_muted));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if paint_toggle_switch(ui, *include_prereleases, palette).clicked() {
                *include_prereleases = !*include_prereleases;
                changed = true;
            }
        });
    });
    changed
}

fn paint_mirror_row(ui: &mut Ui, mirror_prefix: &mut String, copy: &UpdateSettingsCopy<'_>, palette: &CraftPalette) -> bool {
    let mut changed = false;
    ui.label(RichText::new(copy.mirror_label).size(12.0).strong().color(palette.text));
    ui.add_space(2.0);
    ui.label(RichText::new(copy.mirror_hint).size(11.0).color(palette.text_muted));
    ui.add_space(8.0);

    let show_clear = !mirror_prefix.trim().is_empty();
    let clear_reserve = if show_clear { 66.0 } else { 0.0 };
    let input_w = (ui.available_width() - clear_reserve).max(160.0);

    centered_row(ui, 30.0, |ui| {
        Frame::new()
            .fill(palette.chip)
            .stroke(Stroke::new(1.0, palette.border))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(10, 5))
            .show(ui, |ui| {
                ui.set_width((input_w - 20.0).max(120.0));
                let resp = ui.add(
                    egui::TextEdit::singleline(mirror_prefix)
                        .frame(Frame::NONE)
                        .hint_text(copy.mirror_placeholder)
                        .font(FontId::monospace(11.0))
                        .desired_width((input_w - 20.0).max(120.0)),
                );
                if resp.changed() {
                    changed = true;
                }
            });

        if show_clear {
            ui.add_space(6.0);
            let resp = craft_button(
                ui,
                ButtonSpec {
                    label: copy.mirror_clear_label,
                    tone: ButtonTone::Secondary,
                    min_width: Some(54.0),
                    height: 28.0,
                    font_size: 11.0,
                    enabled: true,
                },
                palette,
            );
            if resp.clicked() {
                mirror_prefix.clear();
                changed = true;
            }
        }
    });

    changed
}

fn paint_toggle_switch(ui: &mut Ui, on: bool, palette: &CraftPalette) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(38.0, 22.0), Sense::click());
    if resp.hovered() {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    let p = ui.painter();
    let radius = CornerRadius::same(11);
    let (track_bg, track_border) = if on {
        (palette.accent, palette.accent)
    } else if resp.hovered() {
        (palette.hover, palette.selected_border)
    } else {
        (palette.chip, palette.border)
    };
    p.rect_filled(rect, radius, track_bg);
    p.rect_stroke(rect, radius, Stroke::new(1.0, track_border), StrokeKind::Inside);

    let knob_x = if on { rect.max.x - 11.0 } else { rect.min.x + 11.0 };
    let knob_col = if on { palette.on_accent } else { palette.text_muted };
    p.circle_filled(Pos2::new(knob_x, rect.center().y), 7.5, knob_col);
    resp
}

fn banner_tone_colors(tone: UpdateBannerTone, palette: &CraftPalette) -> (Color32, Color32, Color32) {
    match tone {
        UpdateBannerTone::Info | UpdateBannerTone::Progress => (palette.accent, palette.accent_soft, palette.accent_border),
        UpdateBannerTone::Success => (palette.ok, palette.ok_bg, palette.ok_border),
        UpdateBannerTone::Warning => (palette.warn, palette.warn_bg, palette.warn_border),
        UpdateBannerTone::Error => (palette.err, palette.err_bg, palette.err_border),
    }
}

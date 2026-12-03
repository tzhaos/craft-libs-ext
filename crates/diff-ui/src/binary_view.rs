//! Binary asset inspector card showing asset family, size delta, magic bytes hex, and forced-text escape hatch.

use craft_preview::format_bytes;
use craft_shell_ui::{ButtonSpec, ButtonTone, CraftPalette, craft_button};
use egui::{CornerRadius, Frame, Margin, RichText, Stroke, Ui, Vec2};

use crate::DiffUiAction;

/// Read-only binary metadata descriptor for [`show_binary_diff`].
pub struct BinaryViewSpec<'a> {
    pub path: &'a str,
    pub extension: &'a str,
    pub old_size: Option<u64>,
    pub new_size: Option<u64>,
    pub magic_hex: &'a str,
    pub asset_kind: &'a str,
    pub allow_force_text: bool,
}

/// Renders a clean 3-tile Binary Inspector card with optional "View as Text (256 KB)" escape hatch.
pub fn show_binary_diff(ui: &mut Ui, spec: &BinaryViewSpec<'_>, palette: &CraftPalette) -> Option<DiffUiAction> {
    let mut action = None;
    Frame::new().inner_margin(Margin::same(20)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 12.0;
        Frame::new()
            .fill(palette.panel)
            .stroke(Stroke::new(1.0, palette.border))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(18))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.label(RichText::new(spec.asset_kind).size(14.0).strong().color(palette.text));
                ui.label(RichText::new(spec.path).size(11.5).monospace().color(palette.text_muted));

                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(10.0, 8.0);
                    let ext_lbl = if spec.extension.is_empty() { "(none)" } else { spec.extension };
                    info_tile(ui, "Extension", ext_lbl, palette);
                    if let Some(old_s) = spec.old_size {
                        info_tile(ui, "Baseline Size", &format_bytes(old_s), palette);
                    }
                    if let Some(new_s) = spec.new_size {
                        info_tile(ui, "Working Size", &format_bytes(new_s), palette);
                    }
                    if let (Some(o), Some(n)) = (spec.old_size, spec.new_size) {
                        let delta = n as i64 - o as i64;
                        let delta_s = if delta > 0 {
                            format!("+{}", format_bytes(delta as u64))
                        } else if delta < 0 {
                            format!("-{}", format_bytes(delta.unsigned_abs()))
                        } else {
                            "0 B".to_owned()
                        };
                        info_tile(ui, "Delta", &delta_s, palette);
                    }
                });

                if !spec.magic_hex.is_empty() {
                    Frame::new()
                        .fill(palette.chip)
                        .stroke(Stroke::new(1.0, palette.divider))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.label(RichText::new("Magic Header (first 16 bytes)").size(10.5).color(palette.text_muted));
                            ui.label(RichText::new(spec.magic_hex).size(11.5).monospace().color(palette.text_sec));
                        });
                }

                if spec.allow_force_text {
                    let btn = craft_button(
                        ui,
                        ButtonSpec {
                            label: "View as Text (256 KB Preview)",
                            tone: ButtonTone::Secondary,
                            min_width: None,
                            height: 28.0,
                            font_size: 11.5,
                            enabled: true,
                        },
                        palette,
                    );
                    if btn.clicked() {
                        action = Some(DiffUiAction::ForceTextPreview(spec.path.to_owned()));
                    }
                }
            });
    });
    action
}

fn info_tile(ui: &mut Ui, label: &str, value: &str, palette: &CraftPalette) {
    Frame::new()
        .fill(palette.chip)
        .stroke(Stroke::new(1.0, palette.divider))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(10.0).color(palette.text_muted));
            ui.label(RichText::new(value).size(12.5).strong().monospace().color(palette.text));
        });
}

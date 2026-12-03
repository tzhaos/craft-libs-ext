//! Tabular CSV/TSV diff renderer over [`craft_preview::CsvDiffModel`].

use craft_preview::{CellDiffKind, CsvDiffModel};
use craft_shell_ui::{CraftPalette, centered_row, inverted_filter_chip, paint_hairline};
use egui::{Color32, CornerRadius, Frame, Margin, RichText, Stroke, Ui, Vec2};

use crate::DiffViewState;

/// Renders a scrollable CSV/TSV tabular diff with optional "Changed Only" filtering.
pub fn show_csv_diff(ui: &mut Ui, path: &str, model: &CsvDiffModel, state: &mut DiffViewState, palette: &CraftPalette) {
    ui.spacing_mut().item_spacing.y = 0.0;
    Frame::new().fill(palette.panel_hdr).inner_margin(Margin::symmetric(12, 5)).show(ui, |ui| {
        centered_row(ui, 24.0, |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.label(
                RichText::new(format!("{} rows · {} changed cells", model.rows.len(), model.changed_cells))
                    .size(11.0)
                    .monospace()
                    .color(palette.text_sec),
            );
            if inverted_filter_chip(ui, "Changed Only", state.csv_changed_only, palette).clicked() {
                state.csv_changed_only = !state.csv_changed_only;
            }
        });
    });
    paint_hairline(ui, palette.divider);

    Frame::new().inner_margin(Margin::same(12)).show(ui, |ui| {
        egui::ScrollArea::both().id_salt(("craft_csv_diff_tbl", path)).auto_shrink([false, false]).show(ui, |ui| {
            Frame::new().fill(palette.panel).stroke(Stroke::new(1.0, palette.border)).corner_radius(CornerRadius::same(8)).show(ui, |ui| {
                egui::Grid::new(("craft_csv_diff_grid", path)).striped(true).spacing(Vec2::new(12.0, 5.0)).show(ui, |ui| {
                    ui.label(RichText::new("#").size(10.5).monospace().color(palette.text_muted));
                    for h in &model.headers {
                        ui.label(RichText::new(h).size(11.5).strong().color(palette.text));
                    }
                    ui.end_row();

                    for row in &model.rows {
                        let has_change = row.cells.iter().any(|c| c.kind != CellDiffKind::Unchanged);
                        if state.csv_changed_only && !has_change {
                            continue;
                        }
                        ui.label(RichText::new(row.row_number.to_string()).size(10.5).monospace().color(palette.text_muted));
                        for cell in &row.cells {
                            let (txt, fg, bg) = match cell.kind {
                                CellDiffKind::Unchanged => (cell.new_val.clone(), palette.text, Color32::TRANSPARENT),
                                CellDiffKind::Added => (cell.new_val.clone(), palette.ok, palette.ok_wash),
                                CellDiffKind::Removed => (cell.old_val.clone().unwrap_or_default(), palette.err, palette.err_wash),
                                CellDiffKind::Modified => {
                                    (format!("{} → {}", cell.old_val.as_deref().unwrap_or(""), cell.new_val), palette.warn, palette.warn_wash)
                                }
                            };
                            Frame::new().fill(bg).corner_radius(CornerRadius::same(3)).inner_margin(Margin::symmetric(4, 1)).show(ui, |ui| {
                                ui.label(RichText::new(txt).size(11.5).monospace().color(fg));
                            });
                        }
                        ui.end_row();
                    }
                });
            });
        });
    });
}

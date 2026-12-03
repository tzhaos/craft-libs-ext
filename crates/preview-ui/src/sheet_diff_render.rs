//! Multi-Sheet Semantic & Formula Diff renderer for Excel / Spreadsheets (`.xlsx`, `.xls`, `.ods`),
//! aligned with FigCraft v4 `V4-S05`: sheet tab strip with M/+/- badges, `[Values | fx Formulas]`
//! segmented mode toggle, inline `old → new (+Δ)` cell diffs, and bottom Formula Diff Inspector card.

use craft_preview::{ElementDiffStatus, FormulaDiffEntry, SheetDiffCell, SheetDiffRow, SheetTabDiff, SheetVisualDiff};
use egui::{Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};

use crate::word_diff_render::{add_bg, add_fg, add_tint, del_bg, del_fg, del_tint, mod_bg, mod_fg, summary_chip, toggle_pill};
use crate::{PreviewLabels, PreviewTheme, PreviewViewState};

/// Renders a multi-sheet semantic and formula diff for Excel / Spreadsheet workbooks.
pub fn show_sheet_visual_diff(ui: &mut Ui, diff: &SheetVisualDiff, state: &mut PreviewViewState, theme: &PreviewTheme, labels: &PreviewLabels<'_>) {
    if diff.sheets.is_empty() {
        Frame::new().inner_margin(Margin::same(24)).show(ui, |ui| {
            ui.label(RichText::new(labels.empty_worksheet).size(13.0).color(theme.text_muted));
        });
        return;
    }
    if state.active_sheet >= diff.sheets.len() {
        state.active_sheet = 0;
    }

    show_sheet_summary_bar(ui, diff, state, theme, labels);
    show_sheet_tab_bar(ui, diff, state, theme, labels);

    let tab = &diff.sheets[state.active_sheet];
    Frame::new().fill(theme.stage_bg).inner_margin(Margin::same(0)).show(ui, |ui| {
        ui.set_min_size(ui.available_size());
        egui::ScrollArea::both().id_salt(("craft_sheet_vdiff_scroll", state.active_sheet)).auto_shrink([false, false]).show(ui, |ui| {
            Frame::new().inner_margin(Margin::same(16)).show(ui, |ui| {
                let grid_w = 36.0 + tab.total_cols as f32 * 154.0;
                show_sheet_diff_grid(ui, tab, state, theme, labels);
                if !tab.formula_diffs.is_empty() {
                    ui.add_space(14.0);
                    show_formula_inspector_card(ui, &tab.formula_diffs, grid_w.max(520.0), theme, labels);
                }
            });
        });
    });
}

fn show_sheet_summary_bar(ui: &mut Ui, diff: &SheetVisualDiff, state: &mut PreviewViewState, theme: &PreviewTheme, labels: &PreviewLabels<'_>) {
    let added_rows: usize = diff.sheets.iter().map(|s| s.added_rows).sum();
    let removed_rows: usize = diff.sheets.iter().map(|s| s.removed_rows).sum();

    Frame::new().fill(theme.sidebar_bg).inner_margin(Margin::symmetric(14, 6)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            if added_rows > 0 {
                summary_chip(ui, &format!("+{added_rows}"), add_fg(theme), add_bg(theme));
            }
            if diff.total_changed_cells > 0 {
                summary_chip(ui, &format!("~{}", diff.total_changed_cells), mod_fg(theme), mod_bg(theme));
            }
            if removed_rows > 0 {
                summary_chip(ui, &format!("−{removed_rows}"), del_fg(theme), del_bg(theme));
            }

            let mut cats = Vec::new();
            if diff.total_changed_cells > 0 {
                cats.push(format!("{} {}", diff.total_changed_cells, labels.diff_values));
            }
            if diff.total_formula_changes > 0 {
                cats.push(format!("{} {}", diff.total_formula_changes, labels.diff_formulas));
            }
            if !cats.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new(cats.join("  ·  ")).size(11.0).color(theme.text_sec));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if toggle_pill(ui, labels.changes_only, state.diff_only_changes, theme) {
                    state.diff_only_changes = !state.diff_only_changes;
                }
            });
        });
    });
    let (div_r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(div_r, 0.0, theme.divider);
}

fn show_sheet_tab_bar(ui: &mut Ui, diff: &SheetVisualDiff, state: &mut PreviewViewState, theme: &PreviewTheme, labels: &PreviewLabels<'_>) {
    Frame::new().fill(theme.card_bg).inner_margin(Margin::symmetric(14, 6)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            for (idx, sh) in diff.sheets.iter().enumerate() {
                let selected = idx == state.active_sheet;
                let badge = match sh.status {
                    ElementDiffStatus::Added => Some(("+", add_fg(theme))),
                    ElementDiffStatus::Removed => Some(("−", del_fg(theme))),
                    ElementDiffStatus::Modified => Some(("M", mod_fg(theme))),
                    ElementDiffStatus::Unchanged => None,
                };
                if sheet_tab_pill(ui, &sh.name, badge, selected, theme) {
                    state.active_sheet = idx;
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                show_values_formulas_toggle(ui, &mut state.sheet_show_formulas, theme, labels);
            });
        });
    });
    let (div_r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(div_r, 0.0, theme.divider);
}

fn sheet_tab_pill(ui: &mut Ui, name: &str, badge: Option<(&str, Color32)>, selected: bool, theme: &PreviewTheme) -> bool {
    let fg = if selected { theme.text } else { theme.text_muted };
    let g = ui.painter().layout_no_wrap(name.to_owned(), FontId::proportional(11.5), fg);
    let badge_w = if badge.is_some() { 16.0 } else { 0.0 };
    let (r, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 20.0 + badge_w, 24.0), Sense::click());
    let p = ui.painter();
    if selected {
        p.rect_filled(r, CornerRadius::same(6), theme.sidebar_bg);
        p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.2, theme.accent), egui::StrokeKind::Inside);
    } else if resp.hovered() {
        p.rect_filled(r, CornerRadius::same(6), theme.hover_bg);
    }
    let tx = r.min.x + 10.0;
    p.galley(Pos2::new(tx, (r.center().y - g.size().y * 0.5).round()), g.clone(), fg);
    if let Some((b_txt, b_col)) = badge {
        let bg = p.layout_no_wrap(b_txt.to_owned(), FontId::monospace(10.5), b_col);
        p.galley(Pos2::new(tx + g.size().x + 6.0, (r.center().y - bg.size().y * 0.5).round()), bg, b_col);
    }
    resp.clicked()
}

fn show_values_formulas_toggle(ui: &mut Ui, show_formulas: &mut bool, theme: &PreviewTheme, labels: &PreviewLabels<'_>) {
    let p = ui.painter();
    let g_val = p.layout_no_wrap(labels.values_mode.to_owned(), FontId::proportional(11.0), theme.text);
    let g_fx = p.layout_no_wrap(labels.formulas_mode.to_owned(), FontId::proportional(11.0), theme.text);
    let w1 = g_val.size().x + 18.0;
    let w2 = g_fx.size().x + 18.0;
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w1 + w2 + 4.0, 26.0), Sense::click());

    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(7), theme.sidebar_bg);
    p.rect_stroke(r, CornerRadius::same(7), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);

    let r1 = Rect::from_min_size(Pos2::new(r.min.x + 2.0, r.min.y + 2.0), Vec2::new(w1, 22.0));
    let r2 = Rect::from_min_size(Pos2::new(r1.max.x, r.min.y + 2.0), Vec2::new(w2, 22.0));
    let active_r = if *show_formulas { r2 } else { r1 };
    p.rect_filled(active_r, CornerRadius::same(5), theme.card_bg);
    p.rect_stroke(active_r, CornerRadius::same(5), Stroke::new(1.0, theme.accent), egui::StrokeKind::Inside);

    let c1 = if !*show_formulas { theme.text } else { theme.text_muted };
    let c2 = if *show_formulas { fx_fg(theme) } else { theme.text_muted };
    let gv = p.layout_no_wrap(labels.values_mode.to_owned(), FontId::proportional(11.0), c1);
    let gf = p.layout_no_wrap(labels.formulas_mode.to_owned(), FontId::proportional(11.0), c2);
    p.galley(Pos2::new((r1.center().x - gv.size().x * 0.5).round(), (r1.center().y - gv.size().y * 0.5).round()), gv, c1);
    p.galley(Pos2::new((r2.center().x - gf.size().x * 0.5).round(), (r2.center().y - gf.size().y * 0.5).round()), gf, c2);

    if resp.clicked()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        if r1.contains(pos) {
            *show_formulas = false;
        } else if r2.contains(pos) {
            *show_formulas = true;
        }
    }
}

fn show_sheet_diff_grid(ui: &mut Ui, tab: &SheetTabDiff, state: &PreviewViewState, theme: &PreviewTheme, labels: &PreviewLabels<'_>) {
    if tab.rows.is_empty() {
        ui.label(RichText::new(labels.empty_worksheet).size(12.5).color(theme.text_muted));
        return;
    }
    let card_bg = if theme.is_dark { theme.card_bg } else { Color32::WHITE };
    Frame::new().fill(card_bg).stroke(Stroke::new(1.0, theme.border)).corner_radius(CornerRadius::same(8)).inner_margin(Margin::same(0)).show(
        ui,
        |ui| {
            egui::Grid::new(("craft_sheet_vdiff_grid", &tab.name)).spacing(Vec2::new(0.0, 0.0)).show(ui, |ui| {
                // Header bar: # | A | B | C ...
                paint_header_cell(ui, "#", 36.0, theme);
                for c in 0..tab.total_cols {
                    let col_ch = excel_col_letter(c);
                    paint_header_cell(ui, &col_ch, 154.0, theme);
                }
                ui.end_row();

                for (r_idx, row) in tab.rows.iter().enumerate() {
                    if state.diff_only_changes && r_idx > 0 && row.status == ElementDiffStatus::Unchanged {
                        continue;
                    }
                    show_sheet_diff_row(ui, r_idx == 0, row, state.sheet_show_formulas, theme);
                    ui.end_row();
                }
            });
        },
    );
}

fn paint_header_cell(ui: &mut Ui, text: &str, width: f32, theme: &PreviewTheme) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(width, 26.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 0.0, theme.sidebar_bg);
    p.rect_stroke(r, 0.0, Stroke::new(0.6, theme.divider), egui::StrokeKind::Inside);
    let g = p.layout_no_wrap(text.to_owned(), FontId::monospace(10.5), theme.text_muted);
    p.galley(Pos2::new((r.center().x - g.size().x * 0.5).round(), (r.center().y - g.size().y * 0.5).round()), g, theme.text_muted);
}

fn show_sheet_diff_row(ui: &mut Ui, is_header_row: bool, row: &SheetDiffRow, show_formulas: bool, theme: &PreviewTheme) {
    let row_bg = match row.status {
        ElementDiffStatus::Added => add_tint(theme),
        ElementDiffStatus::Removed => del_tint(theme),
        ElementDiffStatus::Modified => {
            if theme.is_dark {
                Color32::from_rgba_unmultiplied(245, 158, 11, 14)
            } else {
                Color32::from_rgb(0xFF, 0xFB, 0xEB)
            }
        }
        ElementDiffStatus::Unchanged => Color32::TRANSPARENT,
    };

    // Row index gutter cell
    let (gr, _) = ui.allocate_exact_size(Vec2::new(36.0, 30.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(gr, 0.0, if row_bg == Color32::TRANSPARENT { theme.sidebar_bg } else { row_bg });
    p.rect_stroke(gr, 0.0, Stroke::new(0.6, theme.divider), egui::StrokeKind::Inside);
    let prefix = match row.status {
        ElementDiffStatus::Added => "+",
        ElementDiffStatus::Removed => "−",
        ElementDiffStatus::Modified => "~",
        ElementDiffStatus::Unchanged => "",
    };
    let idx_col = match row.status {
        ElementDiffStatus::Added => add_fg(theme),
        ElementDiffStatus::Removed => del_fg(theme),
        ElementDiffStatus::Modified => mod_fg(theme),
        ElementDiffStatus::Unchanged => theme.text_muted,
    };
    let gg = p.layout_no_wrap(format!("{prefix}{}", row.row_number), FontId::monospace(10.5), idx_col);
    p.galley(Pos2::new((gr.center().x - gg.size().x * 0.5).round(), (gr.center().y - gg.size().y * 0.5).round()), gg, idx_col);

    for cell in &row.cells {
        paint_sheet_diff_cell(ui, cell, is_header_row, row_bg, show_formulas, theme);
    }
}

fn paint_sheet_diff_cell(ui: &mut Ui, cell: &SheetDiffCell, is_header_row: bool, row_bg: Color32, show_formulas: bool, theme: &PreviewTheme) {
    let cell_w = 154.0;
    let cell_h = 30.0;
    let (r, _) = ui.allocate_exact_size(Vec2::new(cell_w, cell_h), Sense::hover());
    let p = ui.painter().with_clip_rect(r);

    let bg = match cell.status {
        ElementDiffStatus::Added => add_tint(theme),
        ElementDiffStatus::Removed => del_tint(theme),
        ElementDiffStatus::Modified => {
            if cell.formula_changed {
                fx_bg(theme)
            } else if theme.is_dark {
                Color32::from_rgba_unmultiplied(245, 158, 11, 24)
            } else {
                Color32::from_rgb(0xFE, 0xF3, 0xC7)
            }
        }
        ElementDiffStatus::Unchanged => row_bg,
    };
    if bg != Color32::TRANSPARENT {
        p.rect_filled(r, 0.0, bg);
    }
    p.rect_stroke(r, 0.0, Stroke::new(0.6, theme.divider), egui::StrokeKind::Inside);

    let pad_x = 8.0;
    let font = if is_header_row { FontId::proportional(11.5) } else { FontId::monospace(11.0) };

    if show_formulas && (!cell.new_formula.is_empty() || !cell.old_formula.is_empty()) {
        let txt = if cell.formula_changed {
            format!("{} → {}", cell.old_formula, cell.new_formula)
        } else if !cell.new_formula.is_empty() {
            cell.new_formula.clone()
        } else {
            cell.old_formula.clone()
        };
        let col = if cell.formula_changed { fx_fg(theme) } else { theme.accent };
        let g = p.layout_no_wrap(txt, FontId::monospace(10.0), col);
        p.galley(Pos2::new(r.min.x + pad_x, (r.center().y - g.size().y * 0.5).round()), g, col);
        return;
    }

    match cell.status {
        ElementDiffStatus::Modified => {
            let delta_str = cell.delta.map(|d| {
                let sign = if d >= 0.0 { "+" } else { "" };
                if d.abs() < 0.1 { format!(" ({sign}{d:.3})") } else { format!(" ({sign}{d:.2})") }
            });
            let txt = if cell.old_val != cell.new_val {
                format!("{}→{}{}", cell.old_val, cell.new_val, delta_str.as_deref().unwrap_or(""))
            } else {
                cell.new_val.clone()
            };
            let fg = if let Some(d) = cell.delta { if d >= 0.0 { add_fg(theme) } else { del_fg(theme) } } else { mod_fg(theme) };
            let g = p.layout_no_wrap(txt, FontId::monospace(10.5), fg);
            p.galley(Pos2::new(r.min.x + pad_x, (r.center().y - g.size().y * 0.5).round()), g, fg);

            if cell.formula_changed {
                let fx_r = Rect::from_min_size(Pos2::new(r.max.x - 20.0, r.min.y + 3.0), Vec2::new(17.0, 12.0));
                p.rect_filled(fx_r, CornerRadius::same(3), fx_fg(theme));
                let fg_g = p.layout_no_wrap("fx".to_owned(), FontId::monospace(8.5), Color32::WHITE);
                p.galley(Pos2::new(fx_r.center().x - fg_g.size().x * 0.5, fx_r.center().y - fg_g.size().y * 0.5), fg_g, Color32::WHITE);
            }
        }
        ElementDiffStatus::Added => {
            let g = p.layout_no_wrap(cell.new_val.clone(), font, add_fg(theme));
            p.galley(Pos2::new(r.min.x + pad_x, (r.center().y - g.size().y * 0.5).round()), g, add_fg(theme));
        }
        ElementDiffStatus::Removed => {
            let g = p.layout_no_wrap(cell.old_val.clone(), font, del_fg(theme));
            let pos = Pos2::new(r.min.x + pad_x, (r.center().y - g.size().y * 0.5).round());
            let strike_y = pos.y + g.size().y * 0.5;
            let strike_x2 = pos.x + g.size().x;
            p.galley(pos, g, del_fg(theme));
            p.line_segment([Pos2::new(pos.x, strike_y), Pos2::new(strike_x2, strike_y)], Stroke::new(1.0, del_fg(theme)));
        }
        ElementDiffStatus::Unchanged => {
            let g = p.layout_no_wrap(cell.new_val.clone(), font, theme.text);
            let pos = Pos2::new(r.min.x + pad_x, (r.center().y - g.size().y * 0.5).round());
            p.galley(pos, g.clone(), theme.text);
            if is_header_row {
                p.galley(Pos2::new(pos.x + 0.4, pos.y), g, theme.text);
            }
        }
    }
}

fn show_formula_inspector_card(ui: &mut Ui, entries: &[FormulaDiffEntry], card_w: f32, theme: &PreviewTheme, labels: &PreviewLabels<'_>) {
    let card_bg = if theme.is_dark { theme.card_bg } else { Color32::WHITE };
    Frame::new().fill(card_bg).stroke(Stroke::new(1.0, theme.border)).corner_radius(CornerRadius::same(8)).inner_margin(Margin::same(0)).show(
        ui,
        |ui| {
            ui.vertical(|ui| {
                ui.set_width(card_w);
                ui.spacing_mut().item_spacing.y = 0.0;
                Frame::new()
                    .fill(theme.sidebar_bg)
                    .corner_radius(CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 })
                    .inner_margin(Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.set_width((card_w - 28.0).max(200.0));
                        ui.horizontal(|ui| {
                            summary_chip(ui, "fx", fx_fg(theme), fx_bg(theme));
                            ui.add_space(4.0);
                            ui.label(RichText::new(labels.formula_changes_title).size(11.5).strong().color(theme.text));
                            ui.add_space(4.0);
                            ui.label(RichText::new(format!("({})", entries.len())).size(11.0).monospace().color(theme.text_muted));
                        });
                    });
                let (d, _) = ui.allocate_exact_size(Vec2::new(card_w, 1.0), Sense::hover());
                ui.painter().rect_filled(d, 0.0, theme.divider);

                Frame::new().inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                    ui.set_width((card_w - 28.0).max(200.0));
                    ui.spacing_mut().item_spacing.y = 10.0;
                    for entry in entries {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.label(RichText::new(format!("Cell {}", entry.cell_ref)).size(11.0).strong().monospace().color(fx_fg(theme)));
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(10.0, 4.0);
                                Frame::new().fill(del_tint(theme)).corner_radius(CornerRadius::same(5)).inner_margin(Margin::symmetric(10, 5)).show(
                                    ui,
                                    |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(labels.old_formula).size(10.0).color(del_fg(theme)));
                                            ui.label(RichText::new(&entry.old_formula).size(11.0).monospace().color(del_fg(theme)));
                                        });
                                    },
                                );
                                ui.label(RichText::new("→").size(12.0).color(theme.text_muted));
                                Frame::new().fill(add_tint(theme)).corner_radius(CornerRadius::same(5)).inner_margin(Margin::symmetric(10, 5)).show(
                                    ui,
                                    |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(labels.new_formula).size(10.0).color(add_fg(theme)));
                                            ui.label(RichText::new(&entry.new_formula).size(11.0).monospace().strong().color(add_fg(theme)));
                                        });
                                    },
                                );
                            });
                        });
                    }
                });
            });
        },
    );
}

fn excel_col_letter(idx: usize) -> String {
    let mut n = idx;
    let mut out = String::new();
    loop {
        let ch = char::from_u32(u32::from(b'A') + (n % 26) as u32).unwrap_or('?');
        out.insert(0, ch);
        if n < 26 {
            break;
        }
        n = n / 26 - 1;
    }
    out
}

const fn fx_fg(t: &PreviewTheme) -> Color32 {
    if t.is_dark { Color32::from_rgb(0xC0, 0x84, 0xFC) } else { Color32::from_rgb(0x7C, 0x3A, 0xED) }
}

fn fx_bg(t: &PreviewTheme) -> Color32 {
    if t.is_dark { Color32::from_rgba_unmultiplied(168, 85, 247, 28) } else { Color32::from_rgb(0xF3, 0xE8, 0xFF) }
}

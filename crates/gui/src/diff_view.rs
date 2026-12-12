use crate::theme::AppPalette;
use egui::{FontId, RichText, ScrollArea, Vec2};
use git_core::{DiffFile, DiffLineKind};

#[derive(Debug, Clone)]
/// A hunk button was clicked; carries that hunk's patch.
pub enum DiffAction {
    Stage(String),
    Unstage(String),
    Discard(String),
}

#[derive(Debug, Clone)]
enum FlatDiffRow {
    FileHeader {
        path: String,
        additions: usize,
        deletions: usize,
        is_binary: bool,
        truncated: bool,
    },
    HunkHeader {
        header: String,
        raw_patch: String,
    },
    CodeLine {
        kind: DiffLineKind,
        old_lineno: Option<u32>,
        new_lineno: Option<u32>,
        content: String,
    },
}

pub struct VirtualDiffView {
    rows: Vec<FlatDiffRow>,
}

impl VirtualDiffView {
    pub fn from_files(files: &[DiffFile], _palette: &AppPalette) -> Self {
        let mut rows = Vec::new();
        for f in files {
            rows.push(FlatDiffRow::FileHeader {
                path: f.display_path.clone(),
                additions: f.additions,
                deletions: f.deletions,
                is_binary: f.is_binary,
                truncated: f.truncated,
            });
            for h in &f.hunks {
                rows.push(FlatDiffRow::HunkHeader {
                    header: h.header.clone(),
                    raw_patch: h.raw_patch.clone(),
                });
                for l in &h.lines {
                    rows.push(FlatDiffRow::CodeLine {
                        kind: l.kind,
                        old_lineno: l.old_lineno,
                        new_lineno: l.new_lineno,
                        content: l.content.clone(),
                    });
                }
            }
        }
        Self { rows }
    }

    pub fn show(
        &self,
        ui: &mut egui::Ui,
        palette: &AppPalette,
        staged_mode: Option<bool>,
    ) -> Option<DiffAction> {
        if self.rows.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("Select a file or commit to inspect diff")
                        .color(palette.text_muted),
                );
            });
            return None;
        }

        let mut action: Option<DiffAction> = None;
        let row_h = 20.0;

        ScrollArea::both()
            .id_salt("virtual_diff_scroll")
            .auto_shrink([false, false])
            .show_rows(ui, row_h, self.rows.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for idx in range {
                    match &self.rows[idx] {
                        FlatDiffRow::FileHeader {
                            path,
                            additions,
                            deletions,
                            is_binary,
                            truncated,
                        } => {
                            let (rect, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width().max(600.0), row_h),
                                egui::Sense::hover(),
                            );
                            ui.painter().rect_filled(rect, 0.0, palette.bg_card);
                            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                                ui.horizontal_centered(|ui| {
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new(path).strong().color(palette.text_primary),
                                    );
                                    ui.label(
                                        RichText::new(format!("+{additions}"))
                                            .small()
                                            .color(palette.diff_add_fg),
                                    );
                                    ui.label(
                                        RichText::new(format!("-{deletions}"))
                                            .small()
                                            .color(palette.diff_del_fg),
                                    );
                                    if *is_binary {
                                        ui.label(
                                            RichText::new("[Binary]")
                                                .small()
                                                .color(palette.text_muted),
                                        );
                                    }
                                    if *truncated {
                                        ui.label(
                                            RichText::new("[Truncated for speed]")
                                                .small()
                                                .color(palette.text_muted),
                                        );
                                    }
                                });
                            });
                        }
                        FlatDiffRow::HunkHeader { header, raw_patch } => {
                            let (rect, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width().max(600.0), row_h),
                                egui::Sense::hover(),
                            );
                            ui.painter().rect_filled(rect, 0.0, palette.diff_hunk_bg);
                            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                                ui.horizontal_centered(|ui| {
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new(header)
                                            .font(FontId::monospace(11.5))
                                            .color(palette.diff_hunk_fg),
                                    );
                                    if let Some(is_staged) = staged_mode {
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.add_space(8.0);
                                                if is_staged {
                                                    if ui.small_button("Unstage Hunk").clicked() {
                                                        action = Some(DiffAction::Unstage(
                                                            raw_patch.clone(),
                                                        ));
                                                    }
                                                } else {
                                                    if ui.small_button("Discard Hunk").clicked() {
                                                        action = Some(DiffAction::Discard(
                                                            raw_patch.clone(),
                                                        ));
                                                    }
                                                    if ui.small_button("Stage Hunk").clicked() {
                                                        action = Some(DiffAction::Stage(
                                                            raw_patch.clone(),
                                                        ));
                                                    }
                                                }
                                            },
                                        );
                                    }
                                });
                            });
                        }
                        FlatDiffRow::CodeLine {
                            kind,
                            old_lineno,
                            new_lineno,
                            content,
                        } => {
                            let (rect, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width().max(600.0), row_h),
                                egui::Sense::hover(),
                            );
                            let bg = match kind {
                                DiffLineKind::Addition => Some(palette.diff_add_bg),
                                DiffLineKind::Deletion => Some(palette.diff_del_bg),
                                _ => None,
                            };
                            if let Some(bg_col) = bg {
                                ui.painter().rect_filled(rect, 0.0, bg_col);
                            }

                            let (prefix, fg) = match kind {
                                DiffLineKind::Addition => ("+", palette.diff_add_fg),
                                DiffLineKind::Deletion => ("-", palette.diff_del_fg),
                                DiffLineKind::Context => (" ", palette.text_primary),
                                DiffLineKind::Header | DiffLineKind::BinaryOrMeta => {
                                    (" ", palette.text_muted)
                                }
                            };

                            let old_s = old_lineno
                                .map(|n| format!("{n:>4}"))
                                .unwrap_or_else(|| "    ".to_string());
                            let new_s = new_lineno
                                .map(|n| format!("{n:>4}"))
                                .unwrap_or_else(|| "    ".to_string());

                            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                                ui.horizontal_centered(|ui| {
                                    ui.add_space(4.0);
                                    ui.label(
                                        RichText::new(format!("{old_s} {new_s}"))
                                            .font(FontId::monospace(11.0))
                                            .color(palette.text_muted),
                                    );
                                    ui.label(
                                        RichText::new(format!("{prefix} {content}"))
                                            .font(FontId::monospace(12.0))
                                            .color(fg),
                                    );
                                });
                            });
                        }
                    }
                }
            });

        action
    }
}

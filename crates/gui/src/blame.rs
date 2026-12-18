//! The Blame view: a file with the commit that last changed each line. It takes the place of
//! the active view until it is closed.

use crate::app::Cx;
use crate::commands::Cmd;
use crate::diff_view::append_code;
use crate::fonts::{self, GalleyKey};
use crate::log_table::{LogSel, short_date};
use crate::theme::AppPalette;
use crate::widgets::{double_clicked, header_bar, placeholder, text_at};
use egui::text::LayoutJob;
use egui::{Align, FontId, Galley, Layout, Pos2, Rect, RichText, ScrollArea, Sense, Vec2};
use git_core::{Blame, RepoWorker, SearchKind};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

const ROW_H: f32 = 16.0;
/// Commit id, author, date and line number, left of the code.
const COLUMNS: [f32; 4] = [64.0, 130.0, 118.0, 48.0];

/// A file at a revision; `None` is the working copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameTarget {
    pub file: String,
    pub rev: Option<String>,
}

pub struct BlameView {
    target: BlameTarget,
    /// Targets shown before this one.
    back: Vec<BlameTarget>,
    /// Request the view waits for.
    pub latest: u64,
    data: Option<Result<Blame, String>>,
    /// Index of the selected commit.
    selected: Option<usize>,
    /// Whether a line belongs to a shaded block, per line.
    shaded: Vec<bool>,
    max_chars: usize,
    galleys: HashMap<usize, Arc<Galley>>,
    galley_key: Option<GalleyKey>,
}

impl BlameView {
    pub fn open(target: BlameTarget, repo: &Path, worker: &RepoWorker) -> Self {
        let mut view = Self {
            target,
            back: Vec::new(),
            latest: 0,
            data: None,
            selected: None,
            shaded: Vec::new(),
            max_chars: 0,
            galleys: HashMap::new(),
            galley_key: None,
        };
        view.request(repo, worker);
        view
    }

    /// Shows another revision; Back returns to this one.
    pub fn go(&mut self, target: BlameTarget, repo: &Path, worker: &RepoWorker) {
        self.back.push(std::mem::replace(&mut self.target, target));
        self.request(repo, worker);
    }

    pub fn go_back(&mut self, repo: &Path, worker: &RepoWorker) {
        if let Some(target) = self.back.pop() {
            self.target = target;
            self.request(repo, worker);
        }
    }

    pub fn request(&mut self, repo: &Path, worker: &RepoWorker) {
        self.data = None;
        self.selected = None;
        let BlameTarget { file, rev } = self.target.clone();
        self.latest = worker.request_blame(repo.to_path_buf(), file, rev);
    }

    pub fn loaded(&mut self, result: Result<Blame, String>) {
        if let Ok(b) = &result {
            self.shaded = blocks(b);
            let widths = b.lines.iter().map(|l| l.content.chars().count());
            self.max_chars = widths.max().unwrap_or(0);
        }
        self.galleys.clear();
        self.data = Some(result);
    }
}

/// Every other run of lines of the same commit is shaded.
fn blocks(b: &Blame) -> Vec<bool> {
    let mut on = true;
    let mut before = None;
    b.lines
        .iter()
        .map(|l| {
            if before != Some(l.commit) {
                on = !on;
                before = Some(l.commit);
            }
            on
        })
        .collect()
}

pub fn show(ui: &mut egui::Ui, view: &mut BlameView, cx: &mut Cx<'_>) {
    let p = cx.p;
    let target = view.target.clone();
    header_bar(ui, 29.0, p, |ui| {
        ui.label(RichText::new("Blame:").font(fonts::bold(12.0)));
        let at = match &target.rev {
            Some(rev) => format!("{}  at {}", target.file, &rev[..7.min(rev.len())]),
            None => format!("{}  (working copy)", target.file),
        };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("Close").clicked() {
                cx.cmds.push(Cmd::CloseBlame);
            }
            if ui.button("Log Selected…").clicked() {
                let kind = SearchKind::FileHistory;
                cx.cmds.push(Cmd::Search(kind, target.file.clone()));
            }
            let back = egui::Button::new("Back");
            if ui.add_enabled(!view.back.is_empty(), back).clicked() {
                cx.cmds.push(Cmd::BlameBack);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Label::new(at).truncate());
            });
        });
    });
    let idle = cx.keys && !ui.memory(|m| m.any_popup_open());
    if idle && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        cx.cmds.push(Cmd::CloseBlame);
    }
    let blame = match &view.data {
        None => {
            ui.centered_and_justified(|ui| ui.spinner());
            return;
        }
        Some(Err(e)) => {
            ui.add_space(12.0);
            ui.label(RichText::new(e).color(p.diff_del_fg));
            return;
        }
        Some(Ok(b)) => b,
    };
    if blame.lines.is_empty() {
        placeholder(ui, "This file is empty", p);
        return;
    }

    header_bar(ui, 29.0, p, |ui| {
        let Some(c) = view.selected.and_then(|i| blame.commits.get(i)) else {
            ui.label(RichText::new("Click a line to see its commit.").color(p.text_muted));
            return;
        };
        if !c.is_committed() {
            ui.label("These lines are not committed yet.");
            return;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("Show in History").clicked() {
                cx.cmds.push(Cmd::Jump(LogSel::Commit(c.oid.clone())));
            }
            let older = egui::Button::new("Blame Previous Revision");
            let resp = ui
                .add_enabled(c.previous.is_some(), older)
                .on_hover_text("The file as it was before this commit")
                .on_disabled_hover_text("This commit added the file");
            if let (true, Some((oid, file))) = (resp.clicked(), &c.previous) {
                cx.cmds.push(Cmd::Blame(BlameTarget {
                    file: file.clone(),
                    rev: Some(oid.clone()),
                }));
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let mut job = LayoutJob::default();
                let text = |color| egui::TextFormat::simple(FontId::proportional(12.0), color);
                job.append(&c.oid[..7], 0.0, text(p.accent));
                job.append(&c.summary, 8.0, text(p.text_primary));
                let by = format!("{}, {}", c.author, short_date(c.timestamp));
                job.append(&by, 12.0, text(p.text_muted));
                ui.add(egui::Label::new(job).truncate());
            });
        });
    });

    let key = GalleyKey::new(ui, p);
    if view.galley_key.as_ref() != Some(&key) {
        view.galleys.clear();
        view.galley_key = Some(key);
    }
    let all = ui.available_rect_before_wrap();
    ui.painter().rect_filled(all, 0.0, p.bg_card);
    let font = fonts::code();
    let char_w = ui.fonts(|f| f.glyph_width(&font, '0'));
    let gutter: f32 = COLUMNS.iter().sum();
    let content_w = gutter + view.max_chars as f32 * char_w + 24.0;
    let (galleys, selected, shaded) = (&mut view.galleys, &mut view.selected, &view.shaded);

    ui.spacing_mut().item_spacing.y = 0.0;
    let area = ScrollArea::both()
        .id_salt(("blame", &target.file, &target.rev))
        .drag_to_scroll(false)
        .auto_shrink([false, false]);
    crate::widgets::scroll(ui, |ui, plain| {
        area.show_rows(ui, ROW_H, blame.lines.len(), |ui, range| {
            plain.apply(ui);
            fonts::trim_galleys(galleys, &range);
            let width = ui.available_width().max(content_w);
            let size = Vec2::new(width, ROW_H * range.len() as f32);
            let (block, resp) = ui.allocate_exact_size(size, Sense::click());
            if let (true, Some(pos)) = (resp.clicked(), resp.interact_pointer_pos()) {
                let k = ((pos.y - block.top()) / ROW_H).floor().max(0.0) as usize;
                let row = (range.start + k).min(range.end.saturating_sub(1));
                let commit = blame.lines[row].commit;
                *selected = Some(commit);
                let c = &blame.commits[commit];
                if double_clicked(&resp) && c.is_committed() {
                    cx.cmds.push(Cmd::Jump(LogSel::Commit(c.oid.clone())));
                }
            }
            // The columns stay in place while the code scrolls sideways.
            let clip = ui.clip_rect();
            let code = Rect::from_min_max(Pos2::new(clip.left() + gutter, clip.top()), clip.max);
            let code_painter = ui.painter().with_clip_rect(code);
            let painter = ui.painter().clone();
            let line = egui::Stroke::new(1.0_f32, p.border);
            // Row backgrounds and code go into slots filled after the loop, so that egui draws
            // each with one call instead of a few per row (see `diff_view`).
            let under_slot = painter.add(egui::Shape::Noop);
            let code_slot = code_painter.add(egui::Shape::Noop);
            let (mut under, mut code_fg) = (Vec::new(), Vec::new());
            for (k, row) in range.clone().enumerate() {
                let l = &blame.lines[row];
                let c = &blame.commits[l.commit];
                let min = Pos2::new(clip.left(), block.top() + k as f32 * ROW_H);
                let rect = Rect::from_min_size(min, Vec2::new(clip.width(), ROW_H));
                if *selected == Some(l.commit) {
                    under.push(egui::Shape::rect_filled(rect, 0.0, p.bg_selected));
                } else if shaded.get(row) == Some(&true) {
                    under.push(egui::Shape::rect_filled(rect, 0.0, p.bg_panel));
                }
                // Details once per block, and again on the first row shown.
                let first = row == 0 || blame.lines[row - 1].commit != l.commit;
                if first && row > 0 {
                    painter.hline(rect.x_range(), rect.top() + 0.5, line);
                }
                let y = rect.center().y;
                if first || k == 0 {
                    let (id, author, date) = if c.is_committed() {
                        (&c.oid[..7], c.author.as_str(), short_date(c.timestamp))
                    } else {
                        ("", "Not committed yet", String::new())
                    };
                    let small = FontId::proportional(12.0);
                    let cells = [
                        (id, fonts::code(), p.accent),
                        (author, small.clone(), p.text_primary),
                        (date.as_str(), small, p.text_muted),
                    ];
                    let mut x = clip.left() + 6.0;
                    for ((text, font, color), w) in cells.into_iter().zip(COLUMNS) {
                        // The baseline of the interface font is a little lower.
                        let dy = if x > clip.left() + 6.0 { -1.0 } else { 1.0 };
                        let at = Pos2::new(x, y + dy);
                        text_at(ui, &painter, at, text, font, color, w - 8.0);
                        x += w;
                    }
                }
                painter.text(
                    Pos2::new(code.left() - 10.0, y + 1.0),
                    egui::Align2::RIGHT_CENTER,
                    row + 1,
                    font.clone(),
                    p.text_muted,
                );
                let galley = match galleys.get(&row) {
                    Some(g) => Arc::clone(g),
                    None => {
                        let g = code_galley(ui, &l.content, &l.spans, p);
                        galleys.insert(row, Arc::clone(&g));
                        g
                    }
                };
                let at = Pos2::new(block.left() + gutter, y + 1.0 - galley.size().y * 0.5);
                code_fg.push(egui::Shape::galley(at, galley, p.text_primary));
            }
            painter.set(under_slot, egui::Shape::Vec(under));
            code_painter.set(code_slot, egui::Shape::Vec(code_fg));
            painter.vline(code.left() - 4.0, clip.y_range(), line);
        })
    });
}

fn code_galley(
    ui: &egui::Ui,
    text: &str,
    spans: &[git_core::SyntaxSpan],
    p: &AppPalette,
) -> Arc<Galley> {
    let mut job = LayoutJob::default();
    append_code(&mut job, text, spans, p, p.text_primary);
    ui.fonts(|f| f.layout_job(job))
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::BlameLine;

    #[test]
    fn blocks_alternate_when_the_commit_changes() {
        let line = |commit| BlameLine {
            commit,
            content: String::new(),
            spans: Vec::new(),
        };
        let b = Blame {
            commits: Vec::new(),
            lines: [0, 0, 1, 0, 0].map(line).into(),
        };
        assert_eq!(blocks(&b), [false, false, true, false, false]);
    }
}

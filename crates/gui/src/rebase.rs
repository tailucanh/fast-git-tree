//! The interactive rebase sheet: reorder, reword, squash, drop or stop at commits of the
//! current branch. Newest first, as in the log; git gets the plan oldest first.

use crate::commands::Cmd;
use crate::dialogs::{Outcome, finish, multiline, right_row};
use crate::fonts;
use crate::log_table::short_date;
use crate::theme::AppPalette;
use crate::widgets::text_at;
use egui::{FontId, Pos2, Rect, RichText, ScrollArea, Sense, Ui, Vec2};
use git_core::{CommitEntry, MutationAction, RebaseAction, RebaseStep, RefKind, RepoSnapshot};

const ROW_H: f32 = 20.0;
const ACTION_W: f32 = 120.0;
const ID_W: f32 = 66.0;
const AUTHOR_W: f32 = 130.0;
const DATE_W: f32 = 126.0;

#[derive(Debug, Clone)]
struct Row {
    commit: CommitEntry,
    action: RebaseAction,
    message: String,
}

impl Row {
    fn new(commit: CommitEntry) -> Self {
        Self {
            message: commit.message.trim_end().to_string(),
            commit,
            action: RebaseAction::Pick,
        }
    }

    fn reworded(&self) -> bool {
        self.message.trim() != self.commit.message.trim()
    }
}

#[derive(Debug, Clone)]
pub struct RebaseDialog {
    base: String,
    /// HEAD when the sheet opened.
    head: String,
    /// Newest first.
    rows: Vec<Row>,
    selected: usize,
    /// Row being dragged.
    dragged: Option<usize>,
    /// How many of these commits the upstream branch has, and its name.
    pushed: Option<(usize, String)>,
}

impl RebaseDialog {
    /// `commits`: from `GitEngine::rebase_candidates`, oldest first and not empty.
    pub fn new(base: String, commits: Vec<CommitEntry>, snap: &RepoSnapshot) -> Self {
        let mut rows: Vec<Row> = commits.into_iter().map(Row::new).collect();
        rows.reverse();
        let mut branches = snap.branches.iter();
        let upstream = branches
            .find(|b| b.is_head && b.kind == RefKind::LocalBranch)
            .and_then(|b| b.upstream.clone());
        let pushed = rows.len().saturating_sub(snap.status.ahead);
        Self {
            base,
            head: rows
                .first()
                .map(|r| r.commit.oid.clone())
                .unwrap_or_default(),
            rows,
            selected: 0,
            dragged: None,
            pushed: upstream.filter(|_| pushed > 0).map(|name| (pushed, name)),
        }
    }

    pub fn list_height(&self) -> f32 {
        self.rows.len().max(4) as f32 * ROW_H
    }

    fn move_row(&mut self, from: usize, to: usize) {
        if from < self.rows.len() && to < self.rows.len() {
            let row = self.rows.remove(from);
            self.rows.insert(to, row);
            self.selected = to;
        }
    }

    fn toggle(&mut self, action: RebaseAction) {
        if let Some(r) = self.rows.get_mut(self.selected) {
            r.action = if r.action == action {
                RebaseAction::Pick
            } else {
                action
            };
        }
    }

    /// Index of the commit `row` is squashed into: the next older one that is kept.
    fn squash_target(&self, row: usize) -> Option<usize> {
        let kept = |r: &Row| matches!(r.action, RebaseAction::Pick | RebaseAction::Edit);
        (row + 1..self.rows.len()).find(|&i| kept(&self.rows[i]))
    }

    /// Why the plan cannot run, if so.
    fn problem(&self) -> Option<String> {
        for (i, r) in self.rows.iter().enumerate() {
            let id = &r.commit.short_oid;
            match r.action {
                RebaseAction::Squash if self.squash_target(i).is_none() => {
                    return Some(format!(
                        "{id} has no older commit here to be squashed into."
                    ));
                }
                RebaseAction::Pick | RebaseAction::Edit if r.message.trim().is_empty() => {
                    return Some(format!("{id} needs a message."));
                }
                _ => {}
            }
        }
        None
    }

    fn unchanged(&self) -> bool {
        let kept = |r: &Row| r.action == RebaseAction::Pick && !r.reworded();
        // In the original order each commit sits on its own parent.
        let mut pairs = self.rows.windows(2);
        self.rows.iter().all(kept)
            && pairs.all(|w| w[0].commit.parents.first() == Some(&w[1].commit.oid))
    }

    fn steps(&self) -> Vec<RebaseStep> {
        let step = |r: &Row| RebaseStep {
            oid: r.commit.oid.clone(),
            action: r.action,
            message: r.reworded().then(|| r.message.clone()),
        };
        self.rows.iter().rev().map(step).collect()
    }

    fn reset(&mut self) {
        let mut rows: Vec<Row> = Vec::with_capacity(self.rows.len());
        let mut next = self.head.clone();
        while let Some(i) = self.rows.iter().position(|r| r.commit.oid == next) {
            let commit = self.rows.remove(i).commit;
            next = commit.parents.first().cloned().unwrap_or_default();
            rows.push(Row::new(commit));
        }
        self.rows = rows;
        self.selected = 0;
    }
}

pub fn show(ui: &mut Ui, p: &AppPalette, d: &mut RebaseDialog, list_h: f32) -> Option<Outcome> {
    let base = &d.base[..7.min(d.base.len())];
    ui.label(format!(
        "Change the commits after {base}. Drag a row, or use the arrows, to reorder them."
    ));
    list(ui, p, d, list_h);
    buttons(ui, d);

    let selected = d.selected;
    let into = d.squash_target(selected);
    let into = into.map(|i| d.rows[i].commit.short_oid.clone());
    if let Some(r) = d.rows.get_mut(selected) {
        let text = match (r.action, into) {
            (RebaseAction::Drop, _) => "This commit will be deleted.".to_string(),
            (RebaseAction::Squash, Some(id)) => {
                format!("Message, added below the one of {id} (leave empty to leave it out):")
            }
            _ => format!("Message of {}:", r.commit.short_oid),
        };
        ui.label(text);
        ui.add_enabled_ui(r.action != RebaseAction::Drop, |ui| {
            let area = ScrollArea::vertical()
                .id_salt(("rebase_message", &r.commit.oid))
                .max_height(86.0);
            crate::widgets::scroll(ui, |ui, plain| {
                area.show(ui, |ui| {
                    plain.apply(ui);
                    multiline(ui, &mut r.message, 5)
                })
            });
        });
    }
    let warning = |text: String| RichText::new(text).color(p.diff_del_fg);
    if let Some((n, upstream)) = &d.pushed {
        ui.label(warning(format!(
            "Already on {upstream}: {n} of these commits. Changing them means a force push, \
             and everyone who has them must reset."
        )));
    }
    let problem = d.problem();
    let ready = problem.is_none() && !d.unchanged();
    if let Some(text) = problem {
        ui.label(warning(text));
    }
    let cmd = ready.then(|| {
        let action = MutationAction::InteractiveRebase {
            base: d.base.clone(),
            head: d.head.clone(),
            steps: d.steps(),
        };
        Cmd::Git("Rebasing".into(), action)
    });
    finish(ui, "OK", cmd)
}

fn buttons(ui: &mut Ui, d: &mut RebaseDialog) {
    let last = d.rows.len().saturating_sub(1);
    let action = d.rows.get(d.selected).map(|r| r.action);
    right_row(ui, |ui| {
        if ui.button("Reset").clicked() {
            d.reset();
        }
        ui.add_space(8.0);
        let i = d.selected;
        let down = ui.add_enabled(i < last, egui::Button::new("Move Down"));
        if down.on_hover_text("Earlier in the history").clicked() {
            d.move_row(i, i + 1);
        }
        let up = ui.add_enabled(i > 0, egui::Button::new("Move Up"));
        if up.on_hover_text("Later in the history").clicked() {
            d.move_row(i, i - 1);
        }
        ui.add_space(8.0);
        for (text, which) in [
            ("Delete", RebaseAction::Drop),
            ("Squash with previous", RebaseAction::Squash),
            ("Stop to amend", RebaseAction::Edit),
        ] {
            let button = egui::Button::new(text).selected(action == Some(which));
            if ui.add(button).clicked() {
                d.toggle(which);
            }
        }
    });
}

fn list(ui: &mut Ui, p: &AppPalette, d: &mut RebaseDialog, height: f32) {
    let font = FontId::proportional(12.0);
    let width = ui.available_width();
    let date_x = width - DATE_W;
    let author_x = date_x - AUTHOR_W;
    let text_x = ACTION_W + ID_W;
    let columns = [
        (6.0, ACTION_W - 6.0),
        (ACTION_W, ID_W),
        (text_x, author_x - text_x),
        (author_x, AUTHOR_W),
        (date_x, DATE_W),
    ];
    let (head, _) = ui.allocate_exact_size(Vec2::new(width, ROW_H), Sense::hover());
    let titles = ["Action", "Commit", "Description", "Author", "Date"];
    for (title, (x, w)) in titles.into_iter().zip(columns) {
        let at = Pos2::new(head.left() + x, head.center().y);
        let color = p.text_muted;
        text_at(ui, ui.painter(), at, title, font.clone(), color, w - 8.0);
    }
    let frame = egui::Frame::new()
        .fill(p.bg_card)
        .stroke(egui::Stroke::new(1.0_f32, p.button_border));
    let mut dropped = None;
    frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let area = ScrollArea::vertical()
            .id_salt("rebase_rows")
            .drag_to_scroll(false)
            .auto_shrink([false, false])
            .max_height(height);
        crate::widgets::scroll(ui, |ui, plain| {
            area.show_rows(ui, ROW_H, d.rows.len(), |ui, range| {
                plain.apply(ui);
                let size = Vec2::new(ui.available_width(), ROW_H * range.len() as f32);
                let (block, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
                let row_at = |pos: Pos2| {
                    let k = ((pos.y - block.top()) / ROW_H).floor().max(0.0) as usize;
                    (range.start + k).min(range.end.saturating_sub(1))
                };
                if resp.drag_started()
                    && let Some(pos) = ui.input(|i| i.pointer.press_origin())
                {
                    d.selected = row_at(pos);
                    d.dragged = Some(d.selected);
                }
                let target = resp.interact_pointer_pos().map(row_at);
                if let (true, Some(row)) = (resp.clicked(), target) {
                    d.selected = row;
                }
                if resp.drag_stopped() {
                    dropped = d.dragged.take().zip(target);
                }
                for row in range.clone() {
                    let r = &d.rows[row];
                    let top = block.top() + (row - range.start) as f32 * ROW_H;
                    let min = Pos2::new(block.left(), top);
                    let rect = Rect::from_min_size(min, Vec2::new(size.x, ROW_H));
                    paint_row(ui, p, r, rect, row == d.selected, &columns);
                }
                // Where the dragged row would land.
                if let (Some(from), Some(to)) = (d.dragged, target)
                    && from != to
                {
                    let edge = if to > from { to + 1 } else { to };
                    let y = block.top() + (edge - range.start) as f32 * ROW_H;
                    let line = egui::Stroke::new(2.0_f32, p.accent);
                    ui.painter().hline(block.x_range(), y, line);
                }
            })
        });
    });
    if let Some((from, to)) = dropped {
        d.move_row(from, to);
    }
}

fn paint_row(ui: &Ui, p: &AppPalette, r: &Row, rect: Rect, on: bool, columns: &[(f32, f32); 5]) {
    if on {
        ui.painter().rect_filled(rect, 0.0, p.bg_strong);
    }
    let dropped = r.action == RebaseAction::Drop;
    let main = match (on, dropped) {
        (true, _) => p.strong_fg,
        (false, true) => p.text_muted,
        (false, false) => p.text_primary,
    };
    let changed = r.action != RebaseAction::Pick || r.reworded();
    let action = match r.action {
        RebaseAction::Pick if changed => "Edit message",
        RebaseAction::Pick => "Keep",
        RebaseAction::Edit => "Stop to amend",
        RebaseAction::Squash => "Squash",
        RebaseAction::Drop => "Delete",
    };
    let action_color = if dropped && !on { p.diff_del_fg } else { main };
    let plain = FontId::proportional(12.0);
    let action_font = if changed {
        fonts::bold(12.0)
    } else {
        plain.clone()
    };
    let date = short_date(r.commit.timestamp);
    let cells = [
        (action, action_font, action_color),
        (r.commit.short_oid.as_str(), plain.clone(), main),
        (
            r.message.trim_start().lines().next().unwrap_or_default(),
            plain.clone(),
            main,
        ),
        (r.commit.author_name.as_str(), plain.clone(), main),
        (date.as_str(), plain, main),
    ];
    for ((text, font, color), &(x, w)) in cells.into_iter().zip(columns) {
        let at = Pos2::new(rect.left() + x, rect.center().y);
        text_at(ui, ui.painter(), at, text, font, color, w - 8.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three commits: c1 on the base c0, then c2 and c3.
    fn dialog() -> RebaseDialog {
        let commits = (1..=3).map(|n| CommitEntry {
            oid: format!("c{n}"),
            short_oid: format!("c{n}"),
            parents: vec![format!("c{}", n - 1)],
            message: format!("m{n}\n"),
            ..CommitEntry::default()
        });
        let mut rows: Vec<Row> = commits.map(Row::new).collect();
        rows.reverse();
        RebaseDialog {
            base: "c0".into(),
            head: "c3".into(),
            rows,
            selected: 0,
            dragged: None,
            pushed: None,
        }
    }

    #[test]
    fn the_plan_goes_to_git_oldest_first() {
        let mut d = dialog();
        assert!(d.unchanged() && d.problem().is_none());
        d.toggle(RebaseAction::Squash);
        d.rows[2].message = "new".into();
        let steps = d.steps();
        assert_eq!(steps[0].oid, "c1");
        assert_eq!(steps[0].message.as_deref(), Some("new"));
        assert_eq!(steps[1].message, None);
        assert_eq!(steps[2].action, RebaseAction::Squash);
        assert!(!d.unchanged());
    }

    #[test]
    fn moving_and_reset() {
        let mut d = dialog();
        d.move_row(0, 2);
        assert_eq!(d.rows[2].commit.oid, "c3");
        assert_eq!(d.selected, 2);
        assert!(!d.unchanged());
        d.toggle(RebaseAction::Drop);
        d.reset();
        assert!(d.unchanged());
        assert_eq!(d.rows[0].commit.oid, "c3");
    }

    #[test]
    fn plans_that_cannot_run_are_named() {
        let mut d = dialog();
        d.selected = 1;
        d.toggle(RebaseAction::Squash);
        assert!(d.problem().is_none());
        d.rows[2].action = RebaseAction::Drop;
        assert!(d.problem().is_some_and(|t| t.starts_with("c2")));
        let mut d = dialog();
        d.rows[0].message = " ".into();
        assert!(d.problem().is_some_and(|t| t.starts_with("c3")));
        d.rows[0].action = RebaseAction::Drop;
        assert!(d.problem().is_none());
    }
}

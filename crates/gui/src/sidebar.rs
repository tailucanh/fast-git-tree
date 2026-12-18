//! Left pane of a repository: workspace views, branches, tags, remotes, stashes, submodules.
//!
//! The tree is flattened into rows once per snapshot, search or fold change, and only the rows
//! in view are painted, so repositories with thousands of branches scroll smoothly.

use crate::app::{RepoTab, WorkspaceView};
use crate::commands::Cmd;
use crate::dialogs::{self, BranchDialog, ConfirmDialog, Dialog, MergeDialog, PullDialog};
use crate::fonts;
use crate::icons::{self, Icon};
use crate::log_table::LogSel;
use crate::theme::AppPalette;
use crate::widgets::{self, double_clicked, text_at};
use egui::{FontId, Pos2, Rect, ScrollArea, Sense, Stroke, Ui, Vec2};
use git_core::{MutationAction, RefKind, RefLabel, RepoSnapshot, ops};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

const ROW_H: f32 = 25.0;
const SECTION_H: f32 = 35.0;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    Section(Section),
    /// A part of branch or tag names before a `/`, or a remote.
    Folder(String),
    Remote(String),
    /// Index into `RepoSnapshot::branches`.
    Branch(usize),
    Tag(usize),
    Stash(usize),
    Submodule(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Branches,
    Tags,
    Remotes,
    Stashes,
    Submodules,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Self::Branches => "BRANCHES",
            Self::Tags => "TAGS",
            Self::Remotes => "REMOTES",
            Self::Stashes => "STASHES",
            Self::Submodules => "SUBMODULES",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Branches => Icon::Branch,
            Self::Tags => Icon::Tag,
            Self::Remotes => Icon::Cloud,
            Self::Stashes => Icon::Stash,
            Self::Submodules => Icon::Submodule,
        }
    }
}

#[derive(Debug, Clone)]
struct Row {
    node: Node,
    depth: u16,
    label: String,
    /// Fold state of sections, folders and remotes.
    open: Option<bool>,
}

impl Row {
    fn height(&self) -> f32 {
        if matches!(self.node, Node::Section(_)) {
            SECTION_H
        } else {
            ROW_H
        }
    }
}

pub struct SidebarState {
    pub search: String,
    /// Folds that differ from the default (branches open, the rest closed).
    toggled: HashSet<String>,
    rows: Vec<Row>,
    /// Top of each row, then the total height.
    tops: Vec<f32>,
    built_for: Option<(usize, String, usize)>,
    generation: usize,
    selected: Option<String>,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            search: String::new(),
            toggled: HashSet::new(),
            rows: Vec::new(),
            tops: vec![0.0],
            built_for: None,
            generation: 0,
            selected: None,
        }
    }
}

impl SidebarState {
    fn rebuild(&mut self, snap: &Arc<RepoSnapshot>) {
        let query = self.search.trim().to_lowercase();
        let want = (Arc::as_ptr(snap) as usize, query.clone(), self.generation);
        if self.built_for.as_ref() == Some(&want) {
            return;
        }
        self.rows = build_rows(snap, &query, &self.toggled);
        self.tops = vec![0.0];
        let mut y = 0.0;
        for row in &self.rows {
            y += row.height();
            self.tops.push(y);
        }
        self.built_for = Some(want);
    }

    fn toggle(&mut self, key: String) {
        if !self.toggled.remove(&key) {
            self.toggled.insert(key);
        }
        self.generation += 1;
    }
}

#[derive(Default)]
struct NameTree {
    folders: BTreeMap<String, NameTree>,
    leaves: Vec<(String, usize)>,
}

impl NameTree {
    fn insert(&mut self, name: &str, idx: usize) {
        match name.split_once('/') {
            Some((folder, rest)) if !rest.is_empty() => self
                .folders
                .entry(folder.to_string())
                .or_default()
                .insert(rest, idx),
            _ => self.leaves.push((name.to_string(), idx)),
        }
    }

    fn flatten(
        &self,
        key: &str,
        depth: u16,
        fold: &dyn Fn(&str, bool) -> bool,
        node: &dyn Fn(usize) -> Node,
        out: &mut Vec<Row>,
    ) {
        // Folders and leaves mixed in name order.
        let mut names: Vec<(&str, Option<usize>)> = self
            .folders
            .keys()
            .map(|k| (k.as_str(), None))
            .chain(self.leaves.iter().map(|(n, i)| (n.as_str(), Some(*i))))
            .collect();
        names.sort_by_key(|(n, _)| n.to_lowercase());
        for (name, leaf) in names {
            if let Some(idx) = leaf {
                out.push(Row {
                    node: node(idx),
                    depth,
                    label: name.to_string(),
                    open: None,
                });
                continue;
            }
            let path = format!("{key}/{name}");
            let open = fold(&path, false);
            out.push(Row {
                node: Node::Folder(path.clone()),
                depth,
                label: name.to_string(),
                open: Some(open),
            });
            if open && let Some(child) = self.folders.get(name) {
                child.flatten(&path, depth + 1, fold, node, out);
            }
        }
    }
}

fn build_rows(snap: &RepoSnapshot, query: &str, toggled: &HashSet<String>) -> Vec<Row> {
    let mut rows = Vec::new();
    let searching = !query.is_empty();
    let hit = |name: &str| !searching || name.to_lowercase().contains(query);
    // A search opens everything, so every match is visible.
    let fold = |key: &str, default: bool| searching || (default != toggled.contains(key));
    let section = |rows: &mut Vec<Row>, s: Section, default: bool| {
        let open = fold(s.title(), default);
        rows.push(Row {
            node: Node::Section(s),
            depth: 0,
            label: s.title().to_string(),
            open: Some(open),
        });
        open
    };

    if section(&mut rows, Section::Branches, true) {
        let mut tree = NameTree::default();
        for (i, b) in snap.branches.iter().enumerate() {
            if b.kind == RefKind::LocalBranch && hit(&b.name) {
                tree.insert(&b.name, i);
            }
        }
        tree.flatten("branches", 1, &fold, &Node::Branch, &mut rows);
    }
    if section(&mut rows, Section::Tags, false) {
        let mut tree = NameTree::default();
        for (i, t) in snap.tags.iter().enumerate() {
            if hit(&t.name) {
                tree.insert(&t.name, i);
            }
        }
        tree.flatten("tags", 1, &fold, &Node::Tag, &mut rows);
    }
    if section(&mut rows, Section::Remotes, false) {
        let names: Vec<&str> = snap.remotes.iter().map(|r| r.name.as_str()).collect();
        for remote in &names {
            let mut tree = NameTree::default();
            let mut any = false;
            for (i, b) in snap.branches.iter().enumerate() {
                if b.kind == RefKind::RemoteBranch
                    && let Some((r, branch)) = ops::split_remote_branch(&b.name, &names)
                    && r == *remote
                    && hit(&b.name)
                {
                    tree.insert(branch, i);
                    any = true;
                }
            }
            if searching && !any && !hit(remote) {
                continue;
            }
            let key = format!("remotes/{remote}");
            let open = fold(&key, false);
            rows.push(Row {
                node: Node::Remote((*remote).to_string()),
                depth: 1,
                label: (*remote).to_string(),
                open: Some(open),
            });
            if open {
                tree.flatten(&key, 2, &fold, &Node::Branch, &mut rows);
            }
        }
    }
    if section(&mut rows, Section::Stashes, false) {
        for (i, s) in snap.stashes.iter().enumerate() {
            if hit(&s.message) {
                rows.push(Row {
                    node: Node::Stash(i),
                    depth: 1,
                    label: s.message.clone(),
                    open: None,
                });
            }
        }
    }
    if !snap.submodules.is_empty() && section(&mut rows, Section::Submodules, false) {
        for (i, path) in snap.submodules.iter().enumerate() {
            if hit(path) {
                rows.push(Row {
                    node: Node::Submodule(i),
                    depth: 1,
                    label: path.clone(),
                    open: None,
                });
            }
        }
    }
    rows
}

pub fn show(ui: &mut Ui, p: &AppPalette, tab: &mut RepoTab, cmds: &mut Vec<Cmd>) {
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    let width = ui.available_width();
    ui.add_space(6.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::hover());
    let y = rect.center().y;
    let icon = Rect::from_center_size(Pos2::new(rect.left() + 39.0, y), Vec2::splat(19.0));
    icons::paint(ui.painter(), icon, Icon::Workspace, p.icon_dark);
    ui.painter().text(
        Pos2::new(rect.left() + 54.0, y),
        egui::Align2::LEFT_CENTER,
        "WORKSPACE",
        fonts::heading(),
        p.text_muted,
    );
    for (view, label) in [
        (WorkspaceView::WorkingCopy, "File Status"),
        (WorkspaceView::History, "History"),
        (WorkspaceView::Search, "Search"),
    ] {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, ROW_H), Sense::click());
        let row = rect.shrink2(Vec2::new(10.0, 0.0));
        let selected = tab.active_view == view;
        if selected {
            ui.painter().rect_filled(row, 0.0, p.bg_strong);
        } else if resp.hovered() {
            ui.painter().rect_filled(row, 0.0, p.bg_selected);
        }
        ui.painter().text(
            Pos2::new(rect.left() + 55.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            FontId::proportional(12.0),
            if selected {
                egui::Color32::WHITE
            } else {
                p.text_primary
            },
        );
        if resp.clicked() {
            cmds.push(Cmd::View(view));
        }
    }
    ui.add_space(3.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 8.0), Sense::hover());
    let line = Stroke::new(1.0_f32, p.border);
    ui.painter()
        .hline(rect.x_range().shrink(10.0), rect.top(), line);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        widgets::search_box(ui, &mut tab.sidebar.search, "Search", width - 20.0, p);
    });
    ui.add_space(4.0);

    let Some(snap) = tab.snapshot.clone() else {
        ui.add_space(10.0);
        ui.vertical_centered(|ui| ui.spinner());
        return;
    };
    let state = &mut tab.sidebar;
    state.rebuild(&snap);
    let mut toggle = None;
    crate::widgets::scroll(ui, |ui, plain| {
        ScrollArea::vertical()
            .id_salt("sidebar_tree")
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, view| {
                plain.apply(ui);
                let total = state.tops.last().copied().unwrap_or(0.0);
                let width = ui.available_width();
                let (area, _) = ui.allocate_exact_size(Vec2::new(width, total), Sense::hover());
                let first = state.tops.partition_point(|&t| t <= view.min.y);
                let mut i = first.saturating_sub(1);
                while i < state.rows.len() && state.tops[i] < view.max.y {
                    let row = &state.rows[i];
                    let rect = Rect::from_min_size(
                        Pos2::new(area.left(), area.top() + state.tops[i]),
                        Vec2::new(width, row.height()),
                    );
                    let id = ui.id().with(("side", i));
                    let resp = ui.interact(rect, id, Sense::click());
                    let key = row_key(row, &snap);
                    let selected = state.selected.as_deref() == Some(key.as_str());
                    paint_row(ui, p, rect, row, &snap, resp.hovered(), selected);
                    if row.open.is_some() && resp.clicked() {
                        toggle = Some(key);
                    } else {
                        if resp.clicked() || resp.secondary_clicked() {
                            state.selected = Some(key);
                        }
                        if resp.clicked() {
                            cmds.extend(click(&row.node, &snap));
                        }
                        if double_clicked(&resp) {
                            cmds.extend(activate(&row.node, &snap, tab.repo_path.as_path()));
                        }
                    }
                    let resp = match &row.node {
                        Node::Stash(_) | Node::Submodule(_) => resp.on_hover_text(&row.label),
                        Node::Branch(b) => match snap.branches.get(*b) {
                            Some(b) => resp.on_hover_text(branch_tip(b)),
                            None => resp,
                        },
                        _ => resp,
                    };
                    if has_menu(&row.node) {
                        resp.context_menu(|ui| menu(ui, &row.node, &snap, cmds, &tab.repo_path));
                    }
                    i += 1;
                }
            })
    });
    if let Some(key) = toggle {
        state.toggle(key);
    }
}

fn branch_tip(b: &RefLabel) -> String {
    match &b.upstream {
        Some(up) if b.ahead + b.behind > 0 => format!(
            "{}\n{} ahead, {} behind {up} (as of the last fetch)",
            b.name, b.ahead, b.behind
        ),
        Some(up) => format!("{}\ntracks {up}", b.name),
        None => b.name.clone(),
    }
}

/// Identity of a row across rebuilds; for folds it is the key `build_rows` checks.
fn row_key(row: &Row, snap: &RepoSnapshot) -> String {
    let of = |r: Option<&RefLabel>| r.map(|r| r.full_name.clone()).unwrap_or_default();
    match &row.node {
        Node::Section(s) => s.title().to_string(),
        Node::Folder(path) => path.clone(),
        Node::Remote(name) => format!("remotes/{name}"),
        Node::Branch(i) => of(snap.branches.get(*i)),
        Node::Tag(i) => of(snap.tags.get(*i)),
        Node::Stash(i) => snap
            .stashes
            .get(*i)
            .map(|s| s.oid.clone())
            .unwrap_or_default(),
        Node::Submodule(_) => format!("submodule/{}", row.label),
    }
}

fn paint_row(
    ui: &Ui,
    p: &AppPalette,
    rect: Rect,
    row: &Row,
    snap: &RepoSnapshot,
    hovered: bool,
    selected: bool,
) {
    let painter = ui.painter_at(rect);
    let y = rect.center().y;
    if let Node::Section(section) = row.node {
        let at = Pos2::new(rect.left() + 17.0, y);
        icons::paint_chevron(&painter, at, row.open == Some(false), p.icon_dark);
        let icon = Rect::from_center_size(Pos2::new(rect.left() + 39.0, y), Vec2::splat(19.0));
        icons::paint(&painter, icon, section.icon(), p.icon_dark);
        painter.text(
            Pos2::new(rect.left() + 54.0, y),
            egui::Align2::LEFT_CENTER,
            section.title(),
            fonts::heading(),
            p.text_muted,
        );
        return;
    }
    let body = rect.shrink2(Vec2::new(10.0, 0.0));
    if selected {
        painter.rect_filled(body, 0.0, p.bg_selected);
    } else if hovered {
        painter.rect_filled(body, 0.0, p.bg_hover);
    }
    let indent = f32::from(row.depth.saturating_sub(1)) * 16.0;
    let mark = Pos2::new(rect.left() + 38.0 + indent, y);
    if let Some(open) = row.open {
        icons::paint_chevron(&painter, mark, !open, p.text_muted);
    }
    let mut font = FontId::proportional(12.0);
    let mut color = p.text_primary;
    let mut right = rect.right() - 12.0;
    if let Node::Branch(i) = row.node
        && let Some(b) = snap.branches.get(i)
    {
        if b.is_head {
            painter.circle_stroke(mark, 3.2, Stroke::new(2.0_f32, p.icon_dark));
            font = fonts::bold_label();
            color = p.strong_fg;
        }
        for (n, arrow) in [(b.behind, '↓'), (b.ahead, '↑')] {
            if n > 0 {
                let r = painter.text(
                    Pos2::new(right, y),
                    egui::Align2::RIGHT_CENTER,
                    format!("{n}{arrow}"),
                    FontId::proportional(11.0),
                    p.text_muted,
                );
                right = r.left() - 5.0;
            }
        }
    }
    let x = rect.left() + 55.0 + indent;
    let at = Pos2::new(x, y);
    text_at(ui, &painter, at, &row.label, font, color, right - x - 4.0);
}

/// Single click: show the commit in the history.
fn click(node: &Node, snap: &RepoSnapshot) -> Option<Cmd> {
    let target = match node {
        Node::Branch(i) => &snap.branches.get(*i)?.target_oid,
        Node::Tag(i) => &snap.tags.get(*i)?.target_oid,
        Node::Stash(i) => return Some(Cmd::Jump(LogSel::Stash(snap.stashes.get(*i)?.oid.clone()))),
        _ => return None,
    };
    Some(Cmd::Jump(LogSel::Commit(target.clone())))
}

/// Double click: check out, or open a submodule.
fn activate(node: &Node, snap: &RepoSnapshot, repo: &std::path::Path) -> Option<Cmd> {
    match node {
        Node::Branch(i) => dialogs::checkout(snap.branches.get(*i)?, snap),
        Node::Tag(i) => dialogs::checkout(snap.tags.get(*i)?, snap),
        Node::Submodule(i) => Some(Cmd::OpenRepo(repo.join(snap.submodules.get(*i)?))),
        _ => None,
    }
}

fn has_menu(node: &Node) -> bool {
    !matches!(node, Node::Folder(_))
}

fn menu(
    ui: &mut Ui,
    node: &Node,
    snap: &RepoSnapshot,
    cmds: &mut Vec<Cmd>,
    repo: &std::path::Path,
) {
    let mut entry = |ui: &mut Ui, text: &str, cmd: &mut dyn FnMut() -> Option<Cmd>| {
        if ui.button(text).clicked() {
            cmds.extend(cmd());
            ui.close_menu();
        }
    };
    match node {
        Node::Section(Section::Branches) => entry(ui, "New Branch…", &mut || {
            Some(Cmd::dialog(Dialog::Branch(BranchDialog::default())))
        }),
        Node::Section(Section::Tags) => entry(ui, "New Tag…", &mut || {
            Some(Cmd::dialog(Dialog::Tag(dialogs::TagDialog::new(
                snap, None,
            ))))
        }),
        Node::Section(Section::Remotes) | Node::Remote(_) => {
            entry(ui, "Fetch…", &mut || {
                Some(Cmd::dialog(Dialog::Fetch(ops::FetchOptions::default())))
            });
            entry(ui, "Remotes…", &mut || {
                Some(Cmd::dialog(Dialog::Settings(dialogs::SettingsDialog::new(
                    snap,
                ))))
            });
        }
        Node::Section(Section::Stashes) => entry(ui, "Stash Changes…", &mut || {
            Some(Cmd::dialog(Dialog::Stash(ops::StashOptions::default())))
        }),
        Node::Section(Section::Submodules) => entry(ui, "Update All Submodules", &mut || {
            let args = ["submodule", "update", "--init", "--recursive"];
            Some(Cmd::git(
                "Updating submodules",
                args.map(String::from).to_vec(),
            ))
        }),
        Node::Folder(_) => {}
        Node::Branch(i) => {
            let Some(b) = snap.branches.get(*i) else {
                return;
            };
            let current = snap.status.head_branch.as_deref().unwrap_or("HEAD");
            let name = b.name.clone();
            if !b.is_head {
                entry(ui, &format!("Checkout {name}…"), &mut || {
                    dialogs::checkout(b, snap)
                });
                entry(ui, &format!("Merge {name} into {current}…"), &mut || {
                    let d = MergeDialog::of(name.clone(), dialogs::ref_rev(b, snap));
                    Some(Cmd::dialog(Dialog::Merge(d)))
                });
                entry(ui, &format!("Rebase {current} onto {name}…"), &mut || {
                    Some(dialogs::confirm_rebase(current, &name, &b.full_name))
                });
                ui.separator();
            }
            if b.kind == RefKind::LocalBranch {
                entry(ui, &format!("Push {name}…"), &mut || {
                    let d = dialogs::PushDialog::new(snap, Some(&name))?;
                    Some(Cmd::dialog(Dialog::Push(d)))
                });
                if b.upstream.is_some() {
                    entry(ui, "Create Pull Request…", &mut || {
                        Some(Cmd::PullRequest(name.clone()))
                    });
                }
                entry(ui, &format!("Rename {name}…"), &mut || {
                    Some(Cmd::dialog(Dialog::Rename {
                        old: name.clone(),
                        new: name.clone(),
                    }))
                });
            } else {
                entry(ui, &format!("Pull {name} into {current}…"), &mut || {
                    let d = PullDialog::new(snap, Some(&name))?;
                    Some(Cmd::dialog(Dialog::Pull(d)))
                });
            }
            if !b.is_head {
                entry(ui, &format!("Delete {name}…"), &mut || {
                    let d = BranchDialog::delete(b.full_name.clone());
                    Some(Cmd::dialog(Dialog::Branch(d)))
                });
            }
            ui.separator();
            entry(ui, "Copy Branch Name to Clipboard", &mut || {
                Some(Cmd::Copy(name.clone()))
            });
        }
        Node::Tag(i) => {
            let Some(t) = snap.tags.get(*i) else { return };
            entry(ui, &format!("Checkout {}…", t.name), &mut || {
                dialogs::checkout(t, snap)
            });
            for r in &snap.remotes {
                entry(ui, &format!("Push to {}", r.name), &mut || {
                    let args = vec!["push".into(), r.name.clone(), t.full_name.clone()];
                    Some(Cmd::git("Pushing tag", args))
                });
            }
            entry(ui, &format!("Delete {}…", t.name), &mut || {
                let d = dialogs::TagDialog::remove(snap, &t.name);
                Some(Cmd::dialog(Dialog::Tag(d)))
            });
            ui.separator();
            entry(ui, "Copy Tag Name to Clipboard", &mut || {
                Some(Cmd::Copy(t.name.clone()))
            });
        }
        Node::Stash(i) => {
            let Some(s) = snap.stashes.get(*i) else {
                return;
            };
            let index = s.index;
            for (text, pop) in [("Apply Stash", false), ("Pop Stash", true)] {
                entry(ui, text, &mut || {
                    let action = MutationAction::StashApply { index, pop };
                    Some(Cmd::Git(text.to_string(), action))
                });
            }
            entry(ui, "Delete Stash…", &mut || {
                Some(Cmd::dialog(Dialog::Confirm(ConfirmDialog {
                    title: "Delete Stash?".into(),
                    text: format!("Delete stash@{{{index}}}?\n{}", s.message),
                    warning: "The stashed changes cannot be brought back.".into(),
                    ok: "Delete".into(),
                    then: Box::new(Cmd::Git(
                        "Delete Stash".into(),
                        MutationAction::StashDrop(index),
                    )),
                })))
            });
        }
        Node::Submodule(i) => {
            let Some(path) = snap.submodules.get(*i) else {
                return;
            };
            entry(ui, "Open in New Tab", &mut || {
                Some(Cmd::OpenRepo(repo.join(path)))
            });
            entry(ui, "Update", &mut || {
                let args = ["submodule", "update", "--init", "--", path];
                Some(Cmd::git(
                    "Updating submodule",
                    args.map(String::from).to_vec(),
                ))
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::{RemoteInfo, RepoStatus, StashEntry};

    fn branch(name: &str, kind: RefKind) -> RefLabel {
        RefLabel {
            name: name.into(),
            full_name: format!("refs/{name}"),
            kind,
            target_oid: "0".repeat(40),
            is_head: name == "main",
            upstream: None,
            ahead: 0,
            behind: 0,
        }
    }

    fn snapshot() -> RepoSnapshot {
        RepoSnapshot {
            status: RepoStatus {
                repo_root: String::new(),
                head_branch: Some("main".into()),
                head_oid: None,
                is_detached: false,
                repo_state: "clean".into(),
                ahead: 0,
                behind: 0,
                staged: Vec::new(),
                unstaged: Vec::new(),
            },
            branches: vec![
                branch("feat/a", RefKind::LocalBranch),
                branch("feat/b", RefKind::LocalBranch),
                branch("main", RefKind::LocalBranch),
                branch("origin/main", RefKind::RemoteBranch),
            ],
            tags: vec![branch("v1", RefKind::Tag)],
            stashes: vec![StashEntry {
                index: 0,
                message: "On main: wip".into(),
                oid: "1".repeat(40),
            }],
            commits: Vec::new(),
            has_more_commits: false,
            remotes: vec![RemoteInfo {
                name: "origin".into(),
                url: String::new(),
            }],
            submodules: Vec::new(),
            user_name: String::new(),
            user_email: String::new(),
            worktree_row: None,
            prepared_message: None,
        }
    }

    fn labels(query: &str, toggled: &[&str]) -> Vec<String> {
        let toggled = toggled.iter().map(|s| (*s).to_string()).collect();
        build_rows(&snapshot(), query, &toggled)
            .iter()
            .map(|r| format!("{}{}", "  ".repeat(r.depth as usize), r.label))
            .collect()
    }

    #[test]
    fn branches_are_open_with_closed_folders_like_sourcetree() {
        assert_eq!(
            labels("", &[]),
            ["BRANCHES", "  feat", "  main", "TAGS", "REMOTES", "STASHES"]
        );
        let opened = labels("", &["branches/feat", "REMOTES", "remotes/origin"]);
        assert_eq!(opened[1..5], ["  feat", "    a", "    b", "  main"]);
        assert!(opened.contains(&"    main".to_string()), "{opened:?}");
    }

    #[test]
    fn search_opens_everything_and_keeps_matches_only() {
        let rows = labels("feat/b", &[]);
        assert_eq!(
            rows,
            ["BRANCHES", "  feat", "    b", "TAGS", "REMOTES", "STASHES"]
        );
    }
}

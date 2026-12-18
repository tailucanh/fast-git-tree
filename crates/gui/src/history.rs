//! The History and Search views: the log on top; the selected commit's details, files and
//! diff below.

use crate::app::{Cx, RepoTab};
use crate::commands::{Cmd, DiffTarget};
use crate::dialogs;
use crate::diff_view::{DiffAction, DiffMode, VirtualDiffView};
use crate::file_tree::{self, FileItem, ListEvent, ListSelection, RowButtons, TreeState};
use crate::fonts;
use crate::icons::{self, Icon};
use crate::layout;
use crate::log_table::{self, LogEvent, LogOptions, LogSel};
use crate::settings::SortMode;
use crate::widgets::{combo, header_bar, search_box};
use crate::working;
use egui::text::{LayoutJob, TextFormat};
use egui::{Align, FontId, Layout, Rect, ScrollArea, Sense, Ui, Vec2};
use git_core::{CommitEntry, DiffFile, MutationAction, RepoSnapshot, RepoWorker, SearchKind};
use std::path::Path;
use std::sync::Arc;

/// What is selected in a log, and the diff loaded for it.
pub struct CommitPane {
    pub sel: Option<LogSel>,
    files: Vec<Arc<DiffFile>>,
    /// Commit the files belong to.
    files_oid: Option<String>,
    file_sel: ListSelection,
    pub diff: VirtualDiffView,
    tree: TreeState,
    /// Text of the file filter, while it is open.
    filter: Option<String>,
    id: &'static str,
}

impl CommitPane {
    pub fn new(id: &'static str) -> Self {
        Self {
            sel: None,
            files: Vec::new(),
            files_oid: None,
            file_sel: ListSelection::default(),
            diff: VirtualDiffView::empty(id),
            tree: TreeState::default(),
            filter: None,
            id,
        }
    }

    pub fn oid(&self) -> Option<&str> {
        self.sel.as_ref().and_then(LogSel::oid)
    }

    pub fn loaded_oid(&self) -> Option<&str> {
        self.files_oid.as_deref()
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Selects an entry and asks for its diff; returns the request's id.
    pub fn select(&mut self, sel: Option<LogSel>, repo: &Path, worker: &RepoWorker) -> Option<u64> {
        self.sel = sel;
        self.request_missing(repo, worker)
    }

    /// Asks for the diff of the selected commit unless it is already here.
    pub fn request_missing(&self, repo: &Path, worker: &RepoWorker) -> Option<u64> {
        let oid = self.oid()?;
        (self.loaded_oid() != Some(oid))
            .then(|| worker.request_commit_diff(repo.to_path_buf(), oid.to_string()))
    }

    pub fn loaded(&mut self, oid: String, files: Vec<DiffFile>, sort: SortMode) {
        self.files = files.into_iter().map(Arc::new).collect();
        sort.sort_files(&mut self.files);
        self.files_oid = Some(oid);
        self.file_sel = ListSelection::default();
        self.tree.invalidate();
        self.rebuild();
    }

    /// One file the budgeted diff left out arrived.
    pub fn file_loaded(&mut self, oid: &str, path: &str, files: Vec<DiffFile>) {
        if self.loaded_oid() != Some(oid) {
            return;
        }
        let slot = self.files.iter().position(|f| f.display_path == path);
        if let (Some(i), Some(file)) = (slot, files.into_iter().next()) {
            self.files[i] = Arc::new(file);
            self.rebuild();
        }
    }

    pub fn resort(&mut self, sort: SortMode) {
        sort.sort_files(&mut self.files);
        self.tree.invalidate();
        self.rebuild();
    }

    /// Shows the diff of every file (benchmark).
    pub fn select_all(&mut self) {
        self.file_sel = ListSelection::default();
        let paths = self.files.iter().map(|f| f.display_path.clone());
        self.file_sel.paths.extend(paths);
        self.rebuild();
    }

    /// Paths of the selected files of the commit shown.
    pub fn selected_paths(&self) -> Vec<String> {
        let files = self.selected_files().into_iter();
        let files = files.filter_map(|i| self.files.get(i));
        files.map(|f| f.display_path.clone()).collect()
    }

    /// The one selected file and its commit, for the external diff.
    pub fn selected_file(&self) -> Option<(DiffTarget, String)> {
        let oid = self.loaded_oid().filter(|oid| self.oid() == Some(*oid))?;
        let [file] = self.selected_files().try_into().ok()?;
        let path = self.files.get::<usize>(file)?.display_path.clone();
        Some((DiffTarget::Commit(oid.to_string()), path))
    }

    fn selected_files(&self) -> Vec<usize> {
        let files = self.files.iter().enumerate();
        files
            .filter(|(_, f)| self.file_sel.contains(&f.display_path))
            .map(|(i, _)| i)
            .collect()
    }

    fn rebuild(&mut self) {
        let only = self.selected_files();
        self.diff = VirtualDiffView::new(self.files.clone(), Some(&only), self.id);
    }
}

pub struct SearchState {
    pub kind: SearchKind,
    pub query: String,
    pub running: bool,
    pub latest: u64,
    pub results: Vec<CommitEntry>,
    /// Result line or error under an empty table.
    pub note: String,
    pub pane: CommitPane,
    pub focus: bool,
}

impl Default for SearchState {
    fn default() -> Self {
        Self {
            kind: SearchKind::Message,
            query: String::new(),
            running: false,
            latest: 0,
            results: Vec::new(),
            note: String::new(),
            pane: CommitPane::new("search_diff"),
            focus: false,
        }
    }
}

/// State of the History view's toolbar.
#[derive(Default)]
pub struct HistoryBar {
    pub author: String,
    jump: String,
    /// Entry to scroll to once it is loaded.
    pub scroll_to: Option<String>,
    keep_visible: bool,
}

pub fn show(ui: &mut Ui, tab: &mut RepoTab, cx: &mut Cx<'_>) {
    let Some(snap) = tab.snapshot.clone() else {
        return;
    };
    let full_w = ui.max_rect().width();
    header_bar(ui, 26.0, cx.p, |ui| {
        let s = &mut *cx.settings;
        let before = (s.all_branches, s.show_remotes, s.date_order);
        let scope = [(true, "All Branches"), (false, "Current Branch")];
        if let Some(all) = combo(ui, "log_scope", s.all_branches, &scope) {
            s.all_branches = all;
        }
        ui.add_space(4.0);
        ui.checkbox(&mut s.show_remotes, "Show Remote Branches");
        ui.add_space(4.0);
        let order = [(true, "Date Order"), (false, "Ancestor Order")];
        if let Some(date) = combo(ui, "log_order", s.date_order, &order) {
            s.date_order = date;
        }
        if before != (s.all_branches, s.show_remotes, s.date_order) {
            cx.cmds.push(Cmd::Refresh);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let hint = "Branch, tag or SHA-1";
            let box_w = ((ui.available_width() - 90.0) * 0.5).clamp(70.0, 150.0);
            let resp = search_box(ui, &mut tab.bar.jump, hint, box_w, cx.p);
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            if resp.lost_focus() && enter && !tab.bar.jump.trim().is_empty() {
                cx.cmds.push(Cmd::JumpTo(tab.bar.jump.trim().to_string()));
            }
            ui.label("Jump to:");
            ui.add_space(12.0);
            search_box(ui, &mut tab.bar.author, "Author Name", box_w, cx.p);
        });
    });
    working::operation_bar(ui, &snap, cx);

    let query = tab.bar.author.trim().to_lowercase();
    let commits: Vec<&CommitEntry> = if query.is_empty() {
        snap.commits.iter().collect()
    } else {
        let by = |c: &&CommitEntry| {
            c.author_name.to_lowercase().contains(&query)
                || c.author_email.to_lowercase().contains(&query)
        };
        snap.commits.iter().filter(by).collect()
    };
    let worktree = snap.worktree_row.as_ref().filter(|_| query.is_empty());
    let extra = usize::from(worktree.is_some());

    let total_h = ui.available_height();
    let half_w = full_w * 0.5;
    layout::rows(
        ui,
        "history",
        total_h * 0.515,
        120.0,
        160.0,
        |top, bottom| {
            let sel = tab.history.sel.clone();
            if let Some(next) = arrow_target(top, &commits, worktree.is_some(), sel.as_ref()) {
                tab.bar.keep_visible = true;
                select(tab, next, cx);
            }
            let row_of = |oid: &str| commits.iter().position(|c| c.oid == oid).map(|i| i + extra);
            let scroll_to = tab.bar.scroll_to.take().and_then(|oid| row_of(&oid));
            let keep_visible = std::mem::take(&mut tab.bar.keep_visible)
                .then(|| match &tab.history.sel {
                    Some(LogSel::Commit(oid)) => row_of(oid),
                    _ => Some(0),
                })
                .flatten();
            let options = LogOptions {
                id: "history_log",
                graph: query.is_empty(),
                worktree,
                head_oid: snap.status.head_oid.as_deref(),
                selected: tab.history.sel.as_ref(),
                show_branches: cx.settings.branch_labels,
                show_tags: cx.settings.tag_labels,
                scroll_to,
                keep_visible,
            };
            let cmds = &mut *cx.cmds;
            let columns = &mut cx.settings.columns;
            let event = log_table::show(top, cx.p, columns, &commits, &options, &mut |ui, c| {
                dialogs::commit_menu(ui, c, &snap, cmds);
            });
            match event {
                Some(LogEvent::Select(sel)) => select(tab, sel, cx),
                Some(LogEvent::Activate(oid)) => {
                    let c = snap.commits.iter().find(|c| c.oid == oid);
                    cx.cmds
                        .extend(c.and_then(|c| dialogs::checkout_commit(c, &snap)));
                }
                // A filtered list is short: do not load the whole history to fill it.
                Some(LogEvent::ReachedEnd)
                    if snap.has_more_commits && !tab.is_loading && query.is_empty() =>
                {
                    cx.cmds.push(Cmd::LoadMore);
                }
                Some(LogEvent::ReachedEnd) | None => {}
            }

            layout::columns(bottom, "files_diff", half_w, |left, right| {
                if tab.history.sel == Some(LogSel::Worktree) {
                    header_bar(left, 29.0, cx.p, |ui| {
                        let labels = ["Sorted by file status", "Sorted by path"];
                        working::sort_picker(ui, cx, "log_working_sort", labels);
                        working::view_picker(ui, cx);
                        let n = crate::toolbar::changed_files(&snap);
                        ui.label(working::count_text(n));
                    });
                    working::lists(left, tab, &snap, cx);
                    working::diff(right, tab, cx);
                } else {
                    let id = commit_pane(
                        left,
                        right,
                        &mut tab.history,
                        &snap,
                        &[],
                        &tab.repo_path,
                        cx,
                    );
                    tab.latest_diff_gen = id.unwrap_or(tab.latest_diff_gen);
                }
            });
        },
    );
}

fn select(tab: &mut RepoTab, sel: LogSel, cx: &Cx<'_>) {
    let id = tab.history.select(Some(sel), &tab.repo_path, cx.worker);
    let id = id.or_else(|| {
        (tab.history.sel == Some(LogSel::Worktree))
            .then(|| tab.working.request(&tab.repo_path, cx.worker))
            .flatten()
    });
    tab.latest_diff_gen = id.unwrap_or(tab.latest_diff_gen);
}

/// Entry the Up/Down keys move to, when no text field has the focus.
fn arrow_target(
    ui: &Ui,
    commits: &[&CommitEntry],
    worktree: bool,
    sel: Option<&LogSel>,
) -> Option<LogSel> {
    if ui.memory(|m| m.focused().is_some() || m.any_popup_open()) {
        return None;
    }
    let step = ui.input(|i| {
        i32::from(i.key_pressed(egui::Key::ArrowDown))
            - i32::from(i.key_pressed(egui::Key::ArrowUp))
    });
    if step == 0 {
        return None;
    }
    neighbour(commits, worktree, sel, step)
}

fn neighbour(
    commits: &[&CommitEntry],
    worktree: bool,
    sel: Option<&LogSel>,
    step: i32,
) -> Option<LogSel> {
    let extra = i64::from(worktree);
    let row = match sel {
        Some(LogSel::Worktree) if worktree => 0,
        Some(LogSel::Commit(oid)) => {
            let i = commits.iter().position(|c| &c.oid == oid)?;
            i64::try_from(i).ok()? + extra
        }
        _ => -1,
    };
    let next = (row + i64::from(step)).max(0);
    if worktree && next == 0 {
        return Some(LogSel::Worktree);
    }
    let i = usize::try_from(next - extra).ok()?;
    let found = LogSel::Commit(commits.get(i)?.oid.clone());
    (Some(&found) != sel).then_some(found)
}

pub fn show_search(ui: &mut Ui, tab: &mut RepoTab, cx: &mut Cx<'_>) {
    let Some(snap) = tab.snapshot.clone() else {
        return;
    };
    let half_w = ui.max_rect().width() * 0.5;
    header_bar(ui, 29.0, cx.p, |ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let s = &mut tab.search;
            let kinds = [
                (SearchKind::Message, "Commit Messages"),
                (SearchKind::FileChanges, "File Changes"),
                (SearchKind::Author, "Authors"),
                (SearchKind::FileHistory, "File Path"),
            ];
            let picked = combo(ui, "search_kind", s.kind, &kinds);
            ui.label("Search:");
            let width = ui.available_width();
            let resp = search_box(ui, &mut s.query, "Search", width, cx.p);
            if std::mem::take(&mut s.focus) {
                resp.request_focus();
            }
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (resp.lost_focus() && enter) || picked.is_some() {
                let kind = picked.unwrap_or(s.kind);
                s.kind = kind;
                if !s.query.trim().is_empty() {
                    cx.cmds.push(Cmd::Search(kind, s.query.trim().to_string()));
                }
            }
        });
    });
    let total_h = ui.available_height();
    layout::rows(
        ui,
        "search",
        total_h * 0.485,
        120.0,
        160.0,
        |top, bottom| {
            let commits: Vec<&CommitEntry> = tab.search.results.iter().collect();
            let options = LogOptions {
                id: "search_log",
                graph: false,
                worktree: None,
                head_oid: snap.status.head_oid.as_deref(),
                selected: tab.search.pane.sel.as_ref(),
                show_branches: cx.settings.branch_labels,
                show_tags: cx.settings.tag_labels,
                scroll_to: None,
                keep_visible: None,
            };
            let table = top.available_rect_before_wrap();
            let cmds = &mut *cx.cmds;
            let columns = &mut cx.settings.columns;
            let event = log_table::show(top, cx.p, columns, &commits, &options, &mut |ui, c| {
                let jump = ui.button("Show in History").clicked();
                if jump {
                    cmds.push(Cmd::Jump(LogSel::Commit(c.oid.clone())));
                    ui.close_menu();
                }
                ui.separator();
                dialogs::commit_menu(ui, c, &snap, cmds);
            });
            match event {
                Some(LogEvent::Select(sel)) => {
                    let id = tab.search.pane.select(Some(sel), &tab.repo_path, cx.worker);
                    tab.latest_diff_gen = id.unwrap_or(tab.latest_diff_gen);
                }
                Some(LogEvent::Activate(oid)) => cx.cmds.push(Cmd::Jump(LogSel::Commit(oid))),
                Some(LogEvent::ReachedEnd) | None => {}
            }
            if tab.search.running {
                let spinner = Rect::from_center_size(table.center(), Vec2::splat(24.0));
                top.put(spinner, egui::Spinner::new());
            } else if tab.search.results.is_empty() {
                top.painter().text(
                    table.center(),
                    egui::Align2::CENTER_CENTER,
                    &tab.search.note,
                    FontId::proportional(14.0),
                    cx.p.text_muted,
                );
            }
            layout::columns(bottom, "files_diff", half_w, |left, right| {
                let SearchState { pane, results, .. } = &mut tab.search;
                let id = commit_pane(left, right, pane, &snap, results, &tab.repo_path, cx);
                tab.latest_diff_gen = id.unwrap_or(tab.latest_diff_gen);
            });
        },
    );
}

/// Details and files of the selected commit on the left, the diff on the right. Returns the id
/// of a diff request it made.
fn commit_pane(
    left: &mut Ui,
    right: &mut Ui,
    pane: &mut CommitPane,
    snap: &RepoSnapshot,
    found: &[CommitEntry],
    repo: &Path,
    cx: &mut Cx<'_>,
) -> Option<u64> {
    header_bar(left, 29.0, cx.p, |ui| {
        let labels = ["Sorted by file status", "Sorted by path"];
        working::sort_picker(ui, cx, "commit_sort", labels);
        working::view_picker(ui, cx);
        ui.label(working::count_text(pane.files.len()));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(21.0), Sense::click());
            let color = if pane.filter.is_some() || resp.hovered() {
                cx.p.accent
            } else {
                cx.p.text_muted
            };
            icons::paint(ui.painter(), rect.shrink(4.5), Icon::Search, color);
            let resp = resp.on_hover_text("Filter the files");
            if resp.clicked() {
                pane.filter = match pane.filter {
                    Some(_) => None,
                    None => Some(String::new()),
                };
            }
            if let Some(text) = &mut pane.filter {
                let width = ui.available_width().min(220.0);
                let field = search_box(ui, text, "Filter files", width, cx.p);
                if resp.clicked() {
                    field.request_focus();
                }
            }
        });
    });

    let mut load = None;
    layout::rows(left, "details_files", 190.0, 40.0, 60.0, |top, bottom| {
        let area = top.max_rect();
        top.painter().rect_filled(area, 0.0, cx.p.bg_card);
        let area = bottom.max_rect();
        bottom.painter().rect_filled(area, 0.0, cx.p.bg_card);
        crate::widgets::scroll(top, |ui, plain| {
            ScrollArea::vertical()
                .id_salt((pane.id, "details"))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    plain.apply(ui);
                    details(ui, pane.sel.as_ref(), snap, found, cx);
                })
        });
        load = files(bottom, pane, snap, cx);
    });

    match pane.diff.show(right, cx.p, DiffMode::Commit) {
        Some(DiffAction::LoadFile(idx)) => load = Some(idx),
        Some(DiffAction::Reverse { file, header }) => {
            if let Some(oid) = pane.oid() {
                let action = MutationAction::ReverseHunk {
                    commit_oid: oid.to_string(),
                    file,
                    header,
                };
                cx.cmds.push(Cmd::Git("Reverse Hunk".into(), action));
            }
        }
        _ => {}
    }
    let file = pane.files.get(load?).filter(|f| f.omitted)?;
    let (oid, path) = (pane.files_oid.clone()?, file.display_path.clone());
    Some(
        cx.worker
            .request_commit_file_diff(repo.to_path_buf(), oid, path),
    )
}

/// The file list; returns the index of a file whose diff must be loaded to be shown.
fn files(
    ui: &mut Ui,
    pane: &mut CommitPane,
    snap: &RepoSnapshot,
    cx: &mut Cx<'_>,
) -> Option<usize> {
    let query = pane.filter.as_deref().unwrap_or("").trim().to_lowercase();
    let shown: Vec<&Arc<DiffFile>> = pane
        .files
        .iter()
        .filter(|f| query.is_empty() || f.display_path.to_lowercase().contains(&query))
        .collect();
    let items: Vec<FileItem<'_>> = shown
        .iter()
        .map(|f| FileItem {
            path: &f.display_path,
            kind: f.kind,
            dim: f.omitted,
        })
        .collect();
    let key = working::list_key(pane.files.as_ptr() as usize, &query);
    let event = file_tree::show_list(
        ui,
        (pane.id, "files"),
        cx.p,
        cx.settings.list_mode,
        &mut pane.tree,
        key,
        &items,
        Some(&pane.file_sel),
        RowButtons::None,
    );
    match event {
        Some(ListEvent::Selection(sel)) => {
            pane.file_sel = sel;
            pane.rebuild();
            // A single file the large-commit budget left out loads right away.
            if let [only] = pane.selected_files().as_slice() {
                return Some(*only);
            }
        }
        Some(ListEvent::Menu(cmd, idx)) => {
            let found = idx.iter().filter_map(|&i| shown.get(i));
            let paths = found.map(|f| f.display_path.clone()).collect();
            let state = &snap.status.repo_state;
            if let Some(oid) = pane.oid() {
                let shown = DiffTarget::Commit(oid.to_string());
                let cmd = working::file_command(cmd, paths, state, shown);
                cx.cmds.extend(cmd);
            }
        }
        _ => {}
    }
    None
}

/// Id, parents, author, date, committer and message of the selected entry.
fn details(
    ui: &mut Ui,
    sel: Option<&LogSel>,
    snap: &RepoSnapshot,
    found: &[CommitEntry],
    cx: &mut Cx<'_>,
) {
    ui.spacing_mut().item_spacing = Vec2::new(2.0, 0.0);
    ui.spacing_mut().interact_size.y = 13.0;
    let p = cx.p;
    let line = |ui: &mut Ui, label: &str, value: &str| {
        let mut job = LayoutJob::default();
        job.append(
            label,
            2.0,
            TextFormat::simple(fonts::details_bold(), p.text_primary),
        );
        let plain = TextFormat::simple(fonts::details(), p.text_primary);
        job.append(value, 4.0, plain);
        ui.add(egui::Label::new(job).selectable(true));
    };
    let message = |ui: &mut Ui, text: &str| {
        ui.add_space(13.0);
        let text = egui::RichText::new(text.trim_end()).font(fonts::details());
        let margin = egui::Margin {
            left: 2,
            ..Default::default()
        };
        let frame = egui::Frame::new().inner_margin(margin);
        frame.show(ui, |ui| ui.add(egui::Label::new(text).wrap()));
    };
    match sel {
        Some(LogSel::Stash(oid)) => {
            if let Some(s) = snap.stashes.iter().find(|s| &s.oid == oid) {
                line(
                    ui,
                    "Stash:",
                    &format!("stash@{{{}}} [{}]", s.index, &oid[..7.min(oid.len())]),
                );
                message(ui, &s.message);
            }
        }
        Some(LogSel::Commit(oid)) => {
            let all = snap.commits.iter().chain(found);
            let Some(c) = all.into_iter().find(|c| &c.oid == oid) else {
                return;
            };
            let face = egui::Pos2::new(ui.max_rect().right() - 42.0, ui.max_rect().top() + 2.0);
            let face = Rect::from_min_size(face, Vec2::splat(40.0));
            working::avatar(ui.painter(), face, &c.author_name, &c.author_email);
            ui.scope(|ui| {
                ui.set_max_width(ui.available_width() - 48.0);
                line(ui, "Commit:", &format!("{} [{}]", c.oid, c.short_oid));
            });
            if !c.parents.is_empty() {
                ui.horizontal(|ui| {
                    line(ui, "Parents:", "");
                    ui.add_space(2.0);
                    for parent in &c.parents {
                        let short = &parent[..10.min(parent.len())];
                        let text = egui::RichText::new(short).font(fonts::details());
                        if ui.link(text).clicked() {
                            cx.cmds.push(Cmd::Jump(LogSel::Commit(parent.clone())));
                        }
                    }
                });
            }
            line(
                ui,
                "Author:",
                &format!("{} <{}>", c.author_name, c.author_email),
            );
            line(ui, "Date:", &log_table::long_date(c.timestamp));
            line(ui, "Committer:", &c.committer_name);
            if !c.refs.is_empty() {
                let names: Vec<&str> = c.refs.iter().map(|r| r.name.as_str()).collect();
                line(ui, "Labels:", &names.join(", "));
            }
            message(ui, &c.message);
        }
        Some(LogSel::Worktree) | None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::GraphRow;

    fn commit(oid: &str) -> CommitEntry {
        CommitEntry {
            oid: oid.into(),
            short_oid: oid.into(),
            parents: Vec::new(),
            summary: String::new(),
            message: String::new(),
            author_name: String::new(),
            author_email: String::new(),
            committer_name: String::new(),
            timestamp: 0,
            refs: Vec::new(),
            graph: GraphRow::default(),
        }
    }

    #[test]
    fn arrows_walk_the_log_and_stop_at_its_ends() {
        let (a, b) = (commit("a"), commit("b"));
        let list = [&a, &b];
        let at = |s: &str| LogSel::Commit(s.into());
        let go = |worktree, sel: Option<&LogSel>, step| neighbour(&list, worktree, sel, step);
        assert_eq!(go(true, Some(&LogSel::Worktree), 1), Some(at("a")));
        assert_eq!(go(true, Some(&at("a")), -1), Some(LogSel::Worktree));
        assert_eq!(go(false, Some(&at("a")), 1), Some(at("b")));
        assert_eq!(go(false, Some(&at("b")), 1), None);
        assert_eq!(go(false, Some(&at("a")), -1), None);
        assert_eq!(go(false, None, 1), Some(at("a")));
    }
}

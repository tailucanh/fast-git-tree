//! The File Status view: staged and unstaged files, their diff, and the commit message.

use crate::app::{Cx, RepoTab};
use crate::blame::BlameTarget;
use crate::chrome::{self, popup};
use crate::commands::{Cmd, DiffTarget};
use crate::dialogs::{self, ConfirmDialog, Dialog};
use crate::diff_view::{DiffAction, DiffMode, VirtualDiffView};
use crate::file_tree::{
    self, FileCommand, FileItem, ListEvent, ListMode, ListSelection, RowButtons, TreeState,
};
use crate::fonts;
use crate::icons::{self, Icon};
use crate::layout;
use crate::settings::SortMode;
use crate::widgets::{combo, header_bar, search_box, text_at};
use egui::{Align, Align2, Color32, FontId, Layout, Pos2, Rect, RichText, Sense, Ui, Vec2};
use git_core::{
    DiffFile, FileChangeKind, LineMode, MutationAction, RepoSnapshot, RepoWorker, SearchKind,
    StatusEntry,
};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

const COMPOSER_H: f32 = 130.0;

/// Selected files of the File Status view, all in the staged or all in the unstaged list.
pub struct WorkingSelection {
    pub staged: bool,
    pub sel: ListSelection,
}

impl WorkingSelection {
    pub fn paths(&self) -> Vec<String> {
        self.sel.paths.iter().cloned().collect()
    }
}

pub struct WorkingPane {
    pub sel: Option<WorkingSelection>,
    files: Vec<Arc<DiffFile>>,
    diff: VirtualDiffView,
    staged_tree: TreeState,
    unstaged_tree: TreeState,
    filter: String,
}

impl Default for WorkingPane {
    fn default() -> Self {
        Self {
            sel: None,
            files: Vec::new(),
            diff: VirtualDiffView::empty("working_diff"),
            staged_tree: TreeState::default(),
            unstaged_tree: TreeState::default(),
            filter: String::new(),
        }
    }
}

impl WorkingPane {
    pub fn clear(&mut self) {
        self.sel = None;
        self.loaded(Vec::new());
    }

    pub fn loaded(&mut self, files: Vec<DiffFile>) {
        self.files = files.into_iter().map(Arc::new).collect();
        self.diff = VirtualDiffView::new(self.files.clone(), None, "working_diff");
    }

    /// The file lists were reordered.
    pub fn invalidate(&mut self) {
        self.staged_tree.invalidate();
        self.unstaged_tree.invalidate();
    }

    /// Selects files of one list and asks for their diff; returns the request's id.
    pub fn select(
        &mut self,
        staged: bool,
        sel: ListSelection,
        repo: &Path,
        worker: &RepoWorker,
    ) -> Option<u64> {
        if sel.is_empty() {
            self.clear();
            return None;
        }
        self.sel = Some(WorkingSelection { staged, sel });
        self.request(repo, worker)
    }

    pub fn request(&self, repo: &Path, worker: &RepoWorker) -> Option<u64> {
        let s = self.sel.as_ref()?;
        Some(worker.request_working_diff(repo.to_path_buf(), s.paths(), s.staged))
    }

    /// Drops the selected files that left their list.
    pub fn retain(&mut self, snap: &RepoSnapshot) {
        let Some(s) = &mut self.sel else { return };
        let list = if s.staged {
            &snap.status.staged
        } else {
            &snap.status.unstaged
        };
        s.sel.retain_in(list.iter().map(|e| e.path.as_str()));
        if s.sel.is_empty() {
            self.clear();
        }
    }
}

/// The commit message and its options.
#[derive(Default)]
pub struct Composer {
    pub message: String,
    pub amend: bool,
    push: bool,
    no_verify: bool,
    signoff: bool,
    gpg_sign: bool,
    /// Put the cursor in the message on the next frame.
    pub focus: bool,
    /// Message filled in by "Amend", taken back when the box is cleared.
    amended: Option<String>,
    /// Message git prepared for a merge that was already offered.
    prepared: Option<String>,
}

impl Composer {
    /// After a commit: an empty message, the options that were meant for one commit off.
    pub fn reset(&mut self) {
        *self = Self {
            push: self.push,
            signoff: self.signoff,
            gpg_sign: self.gpg_sign,
            ..Self::default()
        };
    }

    /// Offers the message git prepared for the merge or revert in progress, once.
    pub fn offer(&mut self, prepared: Option<&String>) {
        if self.prepared.as_ref() == prepared {
            return;
        }
        self.prepared = prepared.cloned();
        if let Some(text) = prepared
            && self.message.trim().is_empty()
        {
            self.message.clone_from(text);
        }
    }

    fn set_amend(&mut self, on: bool, head_message: Option<&str>) {
        self.amend = on;
        if on {
            if self.message.trim().is_empty()
                && let Some(text) = head_message
            {
                self.message = text.trim_end().to_string();
                self.amended = Some(self.message.clone());
            }
        } else if self.amended.take().is_some_and(|m| m == self.message) {
            self.message.clear();
        }
    }

    fn flags(&self) -> Vec<String> {
        [
            (self.amend, "--amend"),
            (self.no_verify, "--no-verify"),
            (self.signoff, "--signoff"),
            (self.gpg_sign, "-S"),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, flag)| flag.to_string())
        .collect()
    }
}

/// "Flat list / Tree view" drop-down of the file lists.
pub fn view_picker(ui: &mut Ui, cx: &mut Cx<'_>) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(43.0, 21.0), Sense::click());
    let fill = if resp.hovered() {
        cx.p.bg_hover
    } else {
        cx.p.button_bg
    };
    let line = egui::Stroke::new(1.0_f32, cx.p.button_border);
    let inside = egui::StrokeKind::Inside;
    ui.painter().rect(rect, 0.0, fill, line, inside);
    let icon = match cx.settings.list_mode {
        ListMode::Flat => Icon::List,
        ListMode::Tree => Icon::Tree,
    };
    let at = Pos2::new(rect.left() + 14.0, rect.center().y);
    let area = Rect::from_center_size(at, Vec2::splat(13.0));
    icons::paint(ui.painter(), area, icon, cx.p.text_primary);
    let arrow = Pos2::new(rect.right() - 11.0, rect.center().y);
    icons::paint_chevron(ui.painter(), arrow, false, cx.p.text_primary);
    popup(ui, &resp, "view", |ui| {
        for (mode, text) in [
            (ListMode::Flat, "Flat list (single column)"),
            (ListMode::Tree, "Tree view"),
        ] {
            let on = cx.settings.list_mode == mode;
            if ui.selectable_label(on, text).clicked() {
                cx.settings.list_mode = mode;
            }
        }
    });
}

pub fn sort_picker(ui: &mut Ui, cx: &mut Cx<'_>, id: &str, labels: [&str; 2]) {
    let choices = [(SortMode::Status, labels[0]), (SortMode::Path, labels[1])];
    if let Some(sort) = combo(ui, id, cx.settings.sort, &choices) {
        cx.settings.sort = sort;
        cx.cmds.push(Cmd::Resort);
    }
}

/// Runs a context-menu entry on files of the repository. `rev`: the commit that lists them;
/// `None` is the working copy.
pub fn file_command(
    cmd: FileCommand,
    paths: Vec<String>,
    state: &str,
    shown: DiffTarget,
) -> Option<Cmd> {
    let rebasing = state == "rebase";
    Some(match cmd {
        FileCommand::Open => Cmd::OpenPath(paths.into_iter().next()?),
        FileCommand::ShowInExplorer => Cmd::Reveal(paths.into_iter().next()?),
        FileCommand::Log => Cmd::Search(SearchKind::FileHistory, paths.into_iter().next()?),
        FileCommand::Blame => Cmd::Blame(BlameTarget {
            file: paths.into_iter().next()?,
            rev: match shown {
                DiffTarget::Commit(oid) => Some(oid),
                DiffTarget::Unstaged | DiffTarget::Staged => None,
            },
        }),
        FileCommand::ExternalDiff => Cmd::ExternalDiff(shown, paths.into_iter().next()?),
        FileCommand::ExternalMerge => Cmd::ExternalMerge(paths.into_iter().next()?),
        FileCommand::SavePatch => Cmd::SavePatch(paths),
        FileCommand::Ignore => Cmd::Ignore(paths),
        FileCommand::StopTracking => Cmd::StopTracking(paths),
        FileCommand::ResolveMine => chrome::resolve(&paths, Some(true), rebasing),
        FileCommand::ResolveTheirs => chrome::resolve(&paths, Some(false), rebasing),
        FileCommand::MarkResolved => chrome::resolve(&paths, None, rebasing),
        FileCommand::Custom(index) => Cmd::Custom {
            index,
            shas: match shown {
                DiffTarget::Commit(oid) => vec![oid],
                DiffTarget::Unstaged | DiffTarget::Staged => Vec::new(),
            },
            files: paths,
        },
    })
}

/// Asks before throwing away the unstaged changes of `paths`.
pub fn confirm_discard(paths: Vec<String>) -> Option<Cmd> {
    const SHOWN: usize = 12;
    let mut text = match paths.as_slice() {
        [] => return None,
        [one] => format!("Discard all unstaged changes in '{one}'?"),
        many => format!("Discard all unstaged changes in {} files?\n", many.len()),
    };
    if paths.len() > 1 {
        for p in paths.iter().take(SHOWN) {
            text.push_str(&format!("\n{p}"));
        }
        if paths.len() > SHOWN {
            text.push_str(&format!("\n… and {} more", paths.len() - SHOWN));
        }
    }
    let warning = "The changes are lost for good; untracked files are deleted.";
    let action = MutationAction::DiscardPaths(paths);
    Some(confirm_lossy(
        "Confirm Discard Changes?",
        text,
        warning,
        action,
    ))
}

fn confirm_lossy(title: &str, text: String, warning: &str, action: MutationAction) -> Cmd {
    Cmd::dialog(Dialog::Confirm(ConfirmDialog {
        title: title.into(),
        text,
        warning: warning.into(),
        ok: "Discard".into(),
        then: Box::new(Cmd::Git("Discard".into(), action)),
    }))
}

pub fn show(ui: &mut Ui, tab: &mut RepoTab, cx: &mut Cx<'_>) {
    let Some(snap) = tab.snapshot.clone() else {
        return;
    };
    header_bar(ui, 29.0, cx.p, |ui| {
        let labels = [
            "Pending files, sorted by file status",
            "Pending files, sorted by path",
        ];
        sort_picker(ui, cx, "working_sort", labels);
        view_picker(ui, cx);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            search_box(ui, &mut tab.working.filter, "Search", 250.0, cx.p);
        });
    });
    operation_bar(ui, &snap, cx);

    let clean = snap.status.staged.is_empty() && snap.status.unstaged.is_empty();
    let top_h = ui.available_height() - COMPOSER_H - 5.0;
    layout::rows(ui, "composer", top_h, 150.0, 110.0, |top, bottom| {
        if clean {
            nothing_to_commit(top, cx);
        } else {
            let half = top.available_width() * 0.5;
            layout::columns(top, "files_diff", half, |left, right| {
                lists(left, tab, &snap, cx);
                diff(right, tab, cx);
            });
        }
        composer(bottom, tab, &snap, cx);
    });
}

fn nothing_to_commit(ui: &mut Ui, cx: &mut Cx<'_>) {
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, cx.p.bg_card);
    ui.painter().text(
        rect.center() - Vec2::new(0.0, 14.0),
        Align2::CENTER_CENTER,
        "Nothing to commit",
        FontId::proportional(16.0),
        cx.p.text_muted,
    );
    let at = rect.center() + Vec2::new(0.0, 18.0);
    let button = Rect::from_center_size(at, Vec2::new(130.0, 23.0));
    if ui
        .put(button, egui::Button::new("Open in Explorer"))
        .clicked()
    {
        cx.cmds.push(Cmd::OpenPath(String::new()));
    }
}

fn conflicts(snap: &RepoSnapshot) -> usize {
    let files = snap.status.unstaged.iter();
    files
        .filter(|e| e.kind == FileChangeKind::Conflicted)
        .count()
}

/// While a merge, rebase, cherry-pick or revert is stopped: what it is, Continue and Abort.
pub fn operation_bar(ui: &mut Ui, snap: &RepoSnapshot, cx: &mut Cx<'_>) {
    let state = snap.status.repo_state.as_str();
    let Some(abort) = chrome::continue_or_abort(state, true) else {
        return;
    };
    let conflicts = conflicts(snap);
    header_bar(ui, 29.0, cx.p, |ui| {
        let text = match conflicts {
            0 => format!("A {state} is in progress; no conflicts are left."),
            n => format!("A {state} is in progress; {n} file(s) have conflicts."),
        };
        ui.label(RichText::new(text).font(fonts::bold(12.0)));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button(format!("Abort {state}")).clicked() {
                cx.cmds.push(abort);
            }
            let go = egui::Button::new(format!("Continue {state}"));
            if ui.add_enabled(conflicts == 0, go).clicked() {
                cx.cmds.extend(chrome::continue_or_abort(state, false));
            }
        });
    });
}

/// The staged and the unstaged list, one above the other.
pub fn lists(ui: &mut Ui, tab: &mut RepoTab, snap: &Arc<RepoSnapshot>, cx: &mut Cx<'_>) {
    let half = ui.available_height() * 0.5;
    layout::rows(ui, "staged_unstaged", half, 56.0, 56.0, |top, bottom| {
        list(top, tab, snap, true, cx);
        list(bottom, tab, snap, false, cx);
    });
}

fn list(ui: &mut Ui, tab: &mut RepoTab, snap: &Arc<RepoSnapshot>, staged: bool, cx: &mut Cx<'_>) {
    let entries = if staged {
        &snap.status.staged
    } else {
        &snap.status.unstaged
    };
    let pane = &mut tab.working;
    let query = pane.filter.trim().to_lowercase();
    let shown: Vec<&StatusEntry> = entries
        .iter()
        .filter(|e| query.is_empty() || e.path.to_lowercase().contains(&query))
        .collect();
    let selected = pane.sel.as_ref().filter(|s| s.staged == staged);
    let selected_paths = selected.map(WorkingSelection::paths).unwrap_or_default();

    let mut stage = |label: &str, mut paths: Vec<String>| {
        let action = match (paths.len(), staged) {
            (1, true) => MutationAction::UnstageFile(paths.remove(0)),
            (1, false) => MutationAction::StageFile(paths.remove(0)),
            (_, true) => MutationAction::UnstagePaths(paths),
            (_, false) => MutationAction::StagePaths(paths),
        };
        cx.cmds.push(Cmd::Git(label.to_string(), action));
    };
    let verb = if staged { "Unstage" } else { "Stage" };
    header_bar(ui, 29.0, cx.p, |ui| {
        let title = if staged {
            "Staged files"
        } else {
            "Unstaged files"
        };
        ui.label(title);
        ui.add_space(4.0);
        ui.label(count_text(entries.len()));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let button = |text: String| egui::Button::new(text).min_size(Vec2::new(0.0, 17.0));
            let enabled = !selected_paths.is_empty();
            if ui
                .add_enabled(enabled, button(format!("{verb} Selected")))
                .on_disabled_hover_text("Select files first (Shift+click, Ctrl+click)")
                .clicked()
            {
                stage(verb, selected_paths.clone());
            }
            // While filtered, "All" means the files shown.
            let all = button(format!("{verb} All"));
            if ui.add_enabled(!shown.is_empty(), all).clicked() {
                stage(
                    &format!("{verb} All"),
                    shown.iter().map(|e| e.path.clone()).collect(),
                );
            }
        });
    });
    let rest = ui.available_rect_before_wrap();
    ui.painter().rect_filled(rest, 0.0, cx.p.bg_card);

    let items: Vec<FileItem<'_>> = shown
        .iter()
        .map(|e| FileItem {
            path: &e.path,
            kind: e.kind,
            dim: false,
        })
        .collect();
    let (id, buttons, tree) = if staged {
        ("staged_files", RowButtons::Unstage, &mut pane.staged_tree)
    } else {
        let tree = &mut pane.unstaged_tree;
        ("unstaged_files", RowButtons::StageDiscard, tree)
    };
    let key = list_key(Arc::as_ptr(snap) as usize, &query);
    let event = file_tree::show_list(
        ui,
        id,
        cx.p,
        cx.settings.list_mode,
        tree,
        key,
        &items,
        selected.map(|s| &s.sel),
        buttons,
    );
    let paths = |idx: Vec<usize>| -> Vec<String> {
        let found = idx.iter().filter_map(|&i| shown.get(i));
        found.map(|e| e.path.clone()).collect()
    };
    match event {
        None => {}
        Some(ListEvent::Selection(sel)) => {
            if let Some(id) = pane.select(staged, sel, &tab.repo_path, cx.worker) {
                tab.latest_diff_gen = id;
            }
        }
        Some(ListEvent::Primary(idx)) => stage(verb, paths(idx)),
        Some(ListEvent::Discard(idx)) => cx.cmds.extend(confirm_discard(paths(idx))),
        Some(ListEvent::Menu(cmd, idx)) => {
            let state = &snap.status.repo_state;
            let side = if staged {
                DiffTarget::Staged
            } else {
                DiffTarget::Unstaged
            };
            cx.cmds.extend(file_command(cmd, paths(idx), state, side));
        }
    }
}

/// Identity of a file list: the data it comes from and the filter applied to it.
pub fn list_key(data: usize, filter: &str) -> usize {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    (data, filter).hash(&mut h);
    h.finish() as usize
}

pub fn count_text(n: usize) -> String {
    format!("({n}  files)")
}

/// The diff of the selected files, with the buttons that stage, unstage and discard parts.
pub fn diff(ui: &mut Ui, tab: &mut RepoTab, cx: &mut Cx<'_>) {
    let pane = &mut tab.working;
    let staged = pane.sel.as_ref().is_some_and(|s| s.staged);
    let mode = if staged {
        DiffMode::Staged
    } else {
        DiffMode::Unstaged
    };
    let Some(action) = pane.diff.show(ui, cx.p, mode) else {
        return;
    };
    let git = |label: &str, action| Cmd::Git(label.to_string(), action);
    let hunk = |raw_patch, stage| MutationAction::ApplyHunk { raw_patch, stage };
    let warning = "The change is removed from the file and cannot be brought back.";
    cx.cmds.push(match action {
        DiffAction::Stage(patch) => git("Stage Hunk", hunk(patch, true)),
        DiffAction::Unstage(patch) => git("Unstage Hunk", hunk(patch, false)),
        DiffAction::Discard(raw_patch) => confirm_lossy(
            "Confirm Discard Hunk?",
            "Discard this hunk?".into(),
            warning,
            MutationAction::DiscardHunk { raw_patch },
        ),
        DiffAction::Lines {
            raw_patch,
            lines,
            mode,
        } => {
            let n = lines.len();
            let action = MutationAction::ApplyLines {
                raw_patch,
                lines,
                mode,
            };
            match mode {
                LineMode::Stage => git("Stage Lines", action),
                LineMode::Unstage => git("Unstage Lines", action),
                LineMode::Discard => confirm_lossy(
                    "Confirm Discard Lines?",
                    format!("Discard {n} selected line(s)?"),
                    warning,
                    action,
                ),
            }
        }
        DiffAction::Reverse { .. } => return,
        DiffAction::LoadFile(idx) => {
            // A file of a large selection that was not loaded: show it alone.
            if let Some(f) = pane.files.get(idx) {
                let sel = ListSelection::single(f.display_path.clone());
                if let Some(id) = pane.select(staged, sel, &tab.repo_path, cx.worker) {
                    tab.latest_diff_gen = id;
                }
            }
            return;
        }
    });
}

/// The author's Gravatar picture when pictures are on and it has arrived, else a coloured
/// square with the initial.
pub fn avatar(painter: &egui::Painter, rect: Rect, name: &str, email: &str) {
    if let Some(face) = crate::gravatar::face(painter.ctx(), email) {
        let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        painter.image(face.id(), rect, uv, Color32::WHITE);
        return;
    }
    const COLORS: [u32; 6] = [0x0065ff, 0x00875a, 0x5243aa, 0xbf2600, 0x008da6, 0xb65c02];
    let sum: usize = name.bytes().map(usize::from).sum();
    let c = COLORS[sum % COLORS.len()];
    let fill = Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
    painter.rect_filled(rect, 2.0, fill);
    let initial = name.trim().chars().next().unwrap_or('?');
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        initial.to_uppercase(),
        fonts::bold(rect.height() * 0.55),
        Color32::WHITE,
    );
}

fn composer(ui: &mut Ui, tab: &mut RepoTab, snap: &RepoSnapshot, cx: &mut Cx<'_>) {
    let p = cx.p;
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, p.bg_panel);
    let left = rect.left() + 40.0;
    let right = rect.right() - 11.0;
    let face = Rect::from_min_size(rect.min + Vec2::new(10.0, 8.0), Vec2::splat(25.0));
    let who = if snap.user_name.is_empty() && snap.user_email.is_empty() {
        "Set your name and email in Settings".to_string()
    } else {
        format!("{} <{}>", snap.user_name, snap.user_email)
    };
    avatar(ui.painter(), face, &snap.user_name, &snap.user_email);
    let at = Pos2::new(left, rect.top() + 20.0);
    let font = fonts::bold(14.0);
    text_at(
        ui,
        ui.painter(),
        at,
        &who,
        font,
        p.text_primary,
        right - left - 190.0,
    );

    let c = &mut tab.composer;
    let head = snap.status.head_oid.as_deref();
    let head_message = snap
        .commits
        .iter()
        .find(|k| Some(k.oid.as_str()) == head)
        .map(|k| k.message.as_str());

    let options = Rect::from_min_max(
        Pos2::new(right - 124.0, rect.top() + 9.0),
        Pos2::new(right, rect.top() + 31.0),
    );
    let resp = ui.put(options, egui::Button::new(""));
    ui.painter().text(
        Pos2::new(options.left() + 8.0, options.center().y),
        Align2::LEFT_CENTER,
        "Commit options…",
        FontId::proportional(12.0),
        p.text_primary,
    );
    let at = Pos2::new(options.right() - 12.0, options.center().y);
    icons::paint_chevron(ui.painter(), at, false, p.text_primary);
    popup(ui, &resp, "commit_options", |ui| {
        let mut amend = c.amend;
        if ui.checkbox(&mut amend, "Amend latest commit").changed() {
            c.set_amend(amend, head_message);
        }
        ui.checkbox(&mut c.no_verify, "Bypass commit hooks");
        ui.checkbox(&mut c.signoff, "Sign off");
        ui.checkbox(&mut c.gpg_sign, "Sign commit (GPG)");
    });
    let clock = Rect::from_min_max(
        Pos2::new(options.left() - 39.0, options.top()),
        Pos2::new(options.left() - 10.0, options.bottom()),
    );
    let resp = ui
        .put(clock, egui::Button::new(""))
        .on_hover_text("Recent commit messages");
    let area = Rect::from_center_size(clock.center(), Vec2::splat(15.0));
    icons::paint(ui.painter(), area, Icon::Clock, p.icon_dark);
    popup(ui, &resp, "recent_messages", |ui| {
        ui.set_max_width(460.0);
        for m in recent_messages(snap) {
            let line = m.lines().next().unwrap_or_default();
            let label = egui::Button::new(line).truncate().frame(false);
            if ui.add(label).clicked() {
                c.message = m.trim_end().to_string();
                c.focus = true;
            }
        }
    });

    let bottom = rect.bottom() - 36.0;
    let field = Rect::from_min_max(Pos2::new(left, rect.top() + 38.0), Pos2::new(right, bottom));
    let mut enter = false;
    ui.scope_builder(egui::UiBuilder::new().max_rect(field), |ui| {
        let rows = (field.height() / 15.0).floor().max(1.0) as usize;
        crate::widgets::scroll(ui, |ui, plain| {
            egui::ScrollArea::vertical()
                .id_salt("commit_message")
                .max_height(field.height())
                .show(ui, |ui| {
                    plain.apply(ui);
                    let edit = egui::TextEdit::multiline(&mut c.message)
                        .hint_text("Commit message (Ctrl+Enter commits)")
                        .desired_rows(rows)
                        .min_size(field.size())
                        .desired_width(f32::INFINITY);
                    let resp = ui.add(edit);
                    if std::mem::take(&mut c.focus) {
                        resp.request_focus();
                    }
                    enter = resp.has_focus()
                        && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter));
                })
        });
    });

    let upstream = dialogs::push_to_upstream(snap);
    let merging = snap.status.repo_state == "merge";
    let ready = !c.message.trim().is_empty()
        && (!snap.status.staged.is_empty() || c.amend || merging)
        && conflicts(snap) == 0;
    let row = Rect::from_min_max(
        Pos2::new(left, bottom + 4.0),
        Pos2::new(right, rect.bottom()),
    );
    let mut commit = false;
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_size(row.min, Vec2::new(row.width(), 23.0)))
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            let text = match &upstream {
                Some((_, name)) => format!("Push changes immediately to {name}"),
                None => "Push changes immediately".to_string(),
            };
            let push = egui::Checkbox::new(&mut c.push, text);
            ui.add_enabled(upstream.is_some(), push)
                .on_disabled_hover_text("This branch does not track a remote branch yet");
            ui.add_space(18.0);
            let mut amend = c.amend;
            let check = egui::Checkbox::new(&mut amend, "Amend latest commit");
            if ui.add_enabled(head.is_some(), check).changed() {
                c.set_amend(amend, head_message);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let button = egui::Button::new(RichText::new("Commit").size(14.0))
                    .min_size(Vec2::new(91.0, 21.0));
                commit = ui.add_enabled(ready, button).clicked();
            });
        },
    );
    if ready && (commit || enter) {
        let then = upstream
            .filter(|_| c.push)
            .map(|(commands, _)| commands)
            .unwrap_or_default();
        let action = MutationAction::Commit {
            message: c.message.clone(),
            flags: c.flags(),
            then,
        };
        cx.cmds.push(Cmd::Git("Commit".into(), action));
    }
}

/// The last different messages written by the current user.
fn recent_messages(snap: &RepoSnapshot) -> Vec<&str> {
    let mut seen = HashSet::new();
    snap.commits
        .iter()
        .filter(|c| c.author_email == snap.user_email && c.parents.len() < 2)
        .map(|c| c.message.as_str())
        .filter(|m| seen.insert(*m))
        .take(15)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amend_fills_an_empty_message_and_takes_it_back() {
        let mut c = Composer::default();
        c.set_amend(true, Some("Old message\n"));
        assert_eq!(c.message, "Old message");
        assert_eq!(c.flags(), ["--amend"]);
        c.set_amend(false, Some("Old message\n"));
        assert_eq!(c.message, "");

        // A message the user typed or changed is never replaced.
        c.message = "mine".into();
        c.set_amend(true, Some("Old message"));
        assert_eq!(c.message, "mine");
        c.set_amend(false, None);
        assert_eq!(c.message, "mine");
    }

    #[test]
    fn prepared_message_is_offered_once() {
        let merge = "Merge branch 'x'".to_string();
        let mut c = Composer::default();
        c.offer(Some(&merge));
        assert_eq!(c.message, merge);
        c.message.clear();
        c.offer(Some(&merge));
        assert_eq!(c.message, "", "the user cleared it");
    }

    #[test]
    fn discard_lists_a_few_files_only() {
        let paths = (0..20).map(|i| format!("f{i}")).collect();
        let Some(Cmd::Dialog(d)) = confirm_discard(paths) else {
            panic!("expected a dialog");
        };
        let Dialog::Confirm(d) = *d else {
            panic!("expected a question");
        };
        assert!(d.text.contains("20 files") && d.text.contains("and 8 more"));
        assert!(confirm_discard(Vec::new()).is_none());
    }
}

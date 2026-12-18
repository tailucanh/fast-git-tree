//! The window frame, drawn by us: title bar with the menus, repository tabs and the edges that
//! resize the window.

use crate::app::{RepoTab, WorkspaceView};
use crate::blame::BlameTarget;
use crate::commands::{Cmd, DiffTarget};
use crate::dialogs::{
    BranchDialog, CloneDialog, ConfirmDialog, Dialog, MergeDialog, PatchDialog, PullDialog,
    PushDialog, SettingsDialog, TagDialog,
};
use crate::fonts;
use crate::settings::Settings;
use crate::theme::{AppPalette, ThemeMode};
use crate::widgets::elided;
use egui::{
    Color32, CursorIcon, FontId, Key, KeyboardShortcut, Modifiers, Pos2, Rect, Sense, Stroke, Ui,
    Vec2, ViewportCommand,
};
use git_core::ops::{self, FetchOptions, StashOptions};
use git_core::{MutationAction, RepoSnapshot};

pub const TITLE_H: f32 = 30.0;
pub const TABS_H: f32 = 26.0;
const REPO_URL: &str = "https://github.com/tailucanh/fast-git-tree";

/// What the frame shows.
pub struct Frame<'a> {
    pub p: &'a AppPalette,
    pub settings: &'a Settings,
    pub tabs: &'a [RepoTab],
    /// Index of the repository shown; `None` on the New tab page.
    pub active: Option<usize>,
    pub home_open: bool,
    pub show_activity: bool,
}

#[derive(Default)]
pub struct TabStrip {
    scroll: f32,
    /// Tab that was active on the last frame: a newly active tab is scrolled into view.
    shown: Option<Option<usize>>,
}

const fn shortcut(modifiers: Modifiers, key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(modifiers, key)
}

const CTRL: Modifiers = Modifiers::COMMAND;
const CTRL_SHIFT: Modifiers = Modifiers::COMMAND.plus(Modifiers::SHIFT);

const NEW_TAB: KeyboardShortcut = shortcut(CTRL, Key::T);
const CLONE: KeyboardShortcut = shortcut(CTRL, Key::N);
const OPEN: KeyboardShortcut = shortcut(CTRL, Key::O);
const CLOSE_TAB: KeyboardShortcut = shortcut(CTRL, Key::W);
const REFRESH: KeyboardShortcut = shortcut(Modifiers::NONE, Key::F5);
const NEXT_TAB: KeyboardShortcut = shortcut(CTRL, Key::Tab);
const PREV_TAB: KeyboardShortcut = shortcut(CTRL_SHIFT, Key::Tab);
const FILE_STATUS: KeyboardShortcut = shortcut(CTRL, Key::Num1);
const HISTORY: KeyboardShortcut = shortcut(CTRL, Key::Num2);
const SEARCH: KeyboardShortcut = shortcut(CTRL, Key::Num3);
const COMMIT: KeyboardShortcut = shortcut(CTRL_SHIFT, Key::C);
const STASH: KeyboardShortcut = shortcut(CTRL_SHIFT, Key::S);
const PUSH: KeyboardShortcut = shortcut(CTRL_SHIFT, Key::P);
const PULL: KeyboardShortcut = shortcut(CTRL_SHIFT, Key::L);
const FETCH: KeyboardShortcut = shortcut(CTRL_SHIFT, Key::F);
const BRANCH: KeyboardShortcut = shortcut(CTRL_SHIFT, Key::B);
const MERGE: KeyboardShortcut = shortcut(CTRL_SHIFT, Key::M);
const TAG: KeyboardShortcut = shortcut(CTRL_SHIFT, Key::T);
const EXTERNAL_DIFF: KeyboardShortcut = shortcut(CTRL, Key::D);
const DISCARD: KeyboardShortcut = shortcut(CTRL_SHIFT, Key::R);

impl Frame<'_> {
    fn tab(&self) -> Option<&RepoTab> {
        self.active.and_then(|i| self.tabs.get(i))
    }

    fn snap(&self) -> Option<&RepoSnapshot> {
        self.tab().and_then(|t| t.snapshot.as_deref())
    }
}

/// The dialogs the toolbar, the menus and the shortcuts open.
pub fn open_dialog(snap: &RepoSnapshot, which: &str) -> Option<Cmd> {
    let d = match which {
        "stash" => Dialog::Stash(StashOptions::default()),
        "push" => Dialog::Push(PushDialog::new(snap, None)?),
        "pull" => Dialog::Pull(PullDialog::new(snap, None)?),
        "fetch" => Dialog::Fetch(FetchOptions::default()),
        "branch" => Dialog::Branch(BranchDialog::default()),
        "merge" => Dialog::Merge(MergeDialog::pick()),
        "tag" => Dialog::Tag(TagDialog::new(snap, None)),
        "settings" => Dialog::Settings(SettingsDialog::new(snap)),
        _ => return None,
    };
    Some(Cmd::dialog(d))
}

/// Takes Ctrl+Tab and Ctrl+Shift+Tab out of the raw input: egui would also move the keyboard
/// focus on them.
pub fn take_tab_switch(input: &mut egui::RawInput) -> Option<Cmd> {
    let mut cmd = None;
    input.events.retain(|e| match e {
        egui::Event::Key {
            key: Key::Tab,
            pressed,
            modifiers,
            ..
        } if modifiers.ctrl => {
            if *pressed {
                cmd = Some(if modifiers.shift {
                    Cmd::PreviousTab
                } else {
                    Cmd::NextTab
                });
            }
            false
        }
        _ => true,
    });
    cmd
}

/// Keyboard shortcuts of the menus. Not called while a dialog is open.
pub fn shortcuts(ctx: &egui::Context, f: &Frame<'_>, cmds: &mut Vec<Cmd>) {
    // Longer modifier sets first: egui accepts Ctrl+Shift+T as Ctrl+T.
    let pressed = |s: &KeyboardShortcut| ctx.input_mut(|i| i.consume_shortcut(s));
    for (key, which) in [
        (STASH, "stash"),
        (PUSH, "push"),
        (PULL, "pull"),
        (FETCH, "fetch"),
        (BRANCH, "branch"),
        (MERGE, "merge"),
        (TAG, "tag"),
    ] {
        if pressed(&key)
            && let Some(snap) = f.snap()
        {
            cmds.extend(open_dialog(snap, which));
        }
    }
    let in_repo = f.snap().is_some();
    for (key, cmd, needs_repo) in [
        (COMMIT, Cmd::StartCommit, true),
        (DISCARD, Cmd::Discard, true),
        (NEW_TAB, Cmd::NewTab, false),
        (
            CLONE,
            Cmd::dialog(Dialog::Clone(CloneDialog::default())),
            false,
        ),
        (OPEN, Cmd::OpenFolder, false),
        (REFRESH, Cmd::Refresh, true),
        (FILE_STATUS, Cmd::View(WorkspaceView::WorkingCopy), true),
        (HISTORY, Cmd::View(WorkspaceView::History), true),
        (SEARCH, Cmd::View(WorkspaceView::Search), true),
    ] {
        if pressed(&key) && (in_repo || !needs_repo) {
            cmds.push(cmd);
        }
    }
    if pressed(&EXTERNAL_DIFF) {
        cmds.extend(external_diff(f));
    }
    if pressed(&CLOSE_TAB) {
        cmds.push(f.active.map_or(Cmd::CloseHome, Cmd::CloseTab));
    }
}

/// The blue bar with the logo, the menus and the window buttons.
pub fn title_bar(ui: &mut Ui, f: &Frame<'_>, cmds: &mut Vec<Cmd>) {
    let rect = ui.max_rect();
    let drag = ui.interact(rect, ui.id().with("drag"), Sense::click_and_drag());
    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
    if drag.double_clicked() {
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
    } else if drag.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
    let y = rect.center().y;
    paint_logo(
        ui.painter(),
        Pos2::new(rect.left() + 18.0, y),
        9.0,
        f.p.title_bg,
    );

    let menus = Rect::from_min_max(Pos2::new(rect.left() + 36.0, rect.top()), rect.max);
    ui.scope_builder(egui::UiBuilder::new().max_rect(menus), |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.spacing_mut().interact_size.y = TITLE_H;
        let widgets = &mut ui.visuals_mut().widgets;
        for w in [
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
            &mut widgets.open,
        ] {
            w.fg_stroke.color = Color32::WHITE;
            w.bg_stroke = Stroke::NONE;
            w.weak_bg_fill = f.p.title_hover;
        }
        widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        egui::menu::bar(ui, |ui| {
            ui.spacing_mut().button_padding = Vec2::new(8.0, 4.0);
            ui.spacing_mut().interact_size.y = 22.0;
            menus_ui(ui, f, cmds);
        });
    });

    let mut right = rect.right();
    for (k, kind) in ["close", "maximize", "minimize"].into_iter().enumerate() {
        let min = Pos2::new(right - 46.0, rect.top());
        let button = Rect::from_min_size(min, Vec2::new(46.0, TITLE_H - 1.0));
        right = button.left();
        let resp = ui.interact(button, ui.id().with(("window", k)), Sense::click());
        if resp.hovered() {
            let fill = if kind == "close" {
                Color32::from_rgb(0xe8, 0x11, 0x23)
            } else {
                f.p.title_hover
            };
            ui.painter().rect_filled(button, 0.0, fill);
        }
        let c = button.center().round();
        let s = Stroke::new(1.0_f32, Color32::WHITE);
        let painter = ui.painter();
        let square = |min: Pos2, size: f32| {
            let r = Rect::from_min_size(min, Vec2::splat(size));
            painter.rect_stroke(r, 0.0, s, egui::StrokeKind::Inside);
        };
        match kind {
            "close" => {
                let d = 5.0;
                painter.line_segment([c + Vec2::new(-d, -d), c + Vec2::new(d, d)], s);
                painter.line_segment([c + Vec2::new(-d, d), c + Vec2::new(d, -d)], s);
            }
            "maximize" if maximized => {
                square(c + Vec2::new(-5.0, -3.0), 8.0);
                let back = [
                    c + Vec2::new(-2.5, -3.0),
                    c + Vec2::new(-2.5, -5.5),
                    c + Vec2::new(5.5, -5.5),
                    c + Vec2::new(5.5, 2.5),
                    c + Vec2::new(3.0, 2.5),
                ];
                painter.add(egui::Shape::line(back.to_vec(), s));
            }
            "maximize" => square(c - Vec2::splat(5.0), 10.0),
            _ => {
                painter.hline((c.x - 5.0)..=(c.x + 5.0), c.y + 0.5, s);
            }
        }
        if resp.clicked() {
            match kind {
                "close" => cmds.push(Cmd::Exit),
                "maximize" => ui
                    .ctx()
                    .send_viewport_cmd(ViewportCommand::Maximized(!maximized)),
                _ => ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true)),
            }
        }
    }
}

/// Our mark: a commit graph with one branch, not SourceTree's logo.
pub fn paint_logo(painter: &egui::Painter, c: Pos2, r: f32, bg: Color32) {
    painter.rect_filled(
        Rect::from_center_size(c, Vec2::splat(r * 2.0)),
        r * 0.45,
        Color32::WHITE,
    );
    let s = Stroke::new(r * 0.2, bg);
    let at = |x: f32, y: f32| c + Vec2::new(x, y) * r;
    painter.line_segment([at(-0.35, -0.5), at(-0.35, 0.5)], s);
    let branch = vec![at(0.42, -0.2), at(0.35, 0.1), at(-0.35, 0.35)];
    painter.add(egui::Shape::line(branch, s));
    for (x, y) in [(-0.35, -0.5), (-0.35, 0.5), (0.42, -0.3)] {
        painter.circle_filled(at(x, y), r * 0.24, bg);
    }
}

/// One menu entry with its shortcut.
fn item(ui: &mut Ui, enabled: bool, text: &str, key: Option<&KeyboardShortcut>) -> bool {
    let mut button = egui::Button::new(text);
    if let Some(key) = key {
        button = button.shortcut_text(ui.ctx().format_shortcut(key));
    }
    let clicked = ui.add_enabled(enabled, button).clicked();
    if clicked {
        ui.close_menu();
    }
    clicked
}

/// A menu entry with a check mark.
fn toggle(ui: &mut Ui, on: bool, text: &str) -> bool {
    let mut value = on;
    let clicked = ui.checkbox(&mut value, text).clicked();
    if clicked {
        ui.close_menu();
    }
    clicked
}

fn menus_ui(ui: &mut Ui, f: &Frame<'_>, cmds: &mut Vec<Cmd>) {
    let snap = f.snap();
    let repo = snap.is_some();
    let menu = |ui: &mut Ui, title: &str, add: &mut dyn FnMut(&mut Ui)| {
        ui.menu_button(title, |ui| {
            ui.set_min_width(230.0);
            add(ui);
        });
    };
    menu(ui, "File", &mut |ui| {
        if item(ui, true, "Clone…", Some(&CLONE)) {
            cmds.push(Cmd::dialog(Dialog::Clone(CloneDialog::default())));
        }
        if item(ui, true, "Open…", Some(&OPEN)) {
            cmds.push(Cmd::OpenFolder);
        }
        ui.separator();
        if item(ui, true, "New Tab", Some(&NEW_TAB)) {
            cmds.push(Cmd::NewTab);
        }
        if item(
            ui,
            f.active.is_some() || f.home_open,
            "Close Tab",
            Some(&CLOSE_TAB),
        ) {
            cmds.push(f.active.map_or(Cmd::CloseHome, Cmd::CloseTab));
        }
        ui.separator();
        if item(ui, true, "Exit", None) {
            cmds.push(Cmd::Exit);
        }
    });
    menu(ui, "Edit", &mut |ui| {
        let selected = f.tab().and_then(RepoTab::selected_oid);
        if item(
            ui,
            selected.is_some(),
            "Copy SHA-1 of Selected Commit",
            None,
        ) {
            cmds.extend(selected.map(|oid| Cmd::Copy(oid.to_string())));
        }
        if item(ui, f.tab().is_some(), "Copy Repository Path", None) {
            cmds.extend(
                f.tab()
                    .map(|t| Cmd::Copy(t.repo_path.display().to_string())),
            );
        }
    });
    menu(ui, "View", &mut |ui| {
        if item(ui, repo, "Refresh", Some(&REFRESH)) {
            cmds.push(Cmd::Refresh);
        }
        ui.separator();
        if item(ui, f.tabs.len() > 1, "Next Tab", Some(&NEXT_TAB)) {
            cmds.push(Cmd::NextTab);
        }
        if item(ui, f.tabs.len() > 1, "Previous Tab", Some(&PREV_TAB)) {
            cmds.push(Cmd::PreviousTab);
        }
        ui.separator();
        for (view, text, key) in [
            (WorkspaceView::WorkingCopy, "File Status View", FILE_STATUS),
            (WorkspaceView::History, "History View", HISTORY),
            (WorkspaceView::Search, "Search View", SEARCH),
        ] {
            if item(ui, repo, text, Some(&key)) {
                cmds.push(Cmd::View(view));
            }
        }
        ui.separator();
        if toggle(ui, f.settings.branch_labels, "Show Branch Labels") {
            cmds.push(Cmd::ToggleBranchLabels);
        }
        if toggle(ui, f.settings.tag_labels, "Show Tag Labels") {
            cmds.push(Cmd::ToggleTagLabels);
        }
        display_options(ui, f, cmds);
    });
    menu(ui, "Repository", &mut |ui| repository_menu(ui, f, cmds));
    menu(ui, "Actions", &mut |ui| actions_menu(ui, f, cmds));
    menu(ui, "Tools", &mut |ui| {
        if item(ui, repo, "Git-flow…", None) {
            cmds.push(Cmd::GitFlow);
        }
        if item(ui, true, "Custom Actions…", None) {
            cmds.push(edit_actions(f));
        }
        if item(ui, f.tab().is_some(), "Open in Terminal", None) {
            cmds.push(Cmd::Terminal);
        }
        ui.separator();
        ui.menu_button("External Diff and Merge Tool", |ui| {
            for (tool, label) in [("", "From git's Configuration")]
                .into_iter()
                .chain(ops::TOOLS)
            {
                if toggle(ui, f.settings.tool == tool, label) {
                    cmds.push(Cmd::UseTool(tool));
                }
            }
        });
        let label = "Gravatar Pictures";
        let mut on = f.settings.gravatar;
        let tip = "Shows authors' pictures from gravatar.com. Each author's e-mail address is \
                   sent there as a SHA-256 hash, which can be matched against known addresses.";
        if ui.checkbox(&mut on, label).on_hover_text(tip).clicked() {
            cmds.push(Cmd::ToggleGravatar);
            ui.close_menu();
        }
        ui.menu_button("Check Remotes for Updates", |ui| {
            for minutes in [0, 5, 10, 30, 60] {
                let text = match minutes {
                    0 => "Never".to_string(),
                    n => format!("Every {n} Minutes"),
                };
                if toggle(ui, f.settings.auto_fetch == minutes, &text) {
                    cmds.push(Cmd::AutoFetch(minutes));
                }
            }
        });
        display_options(ui, f, cmds);
    });
    menu(ui, "Help", &mut |ui| {
        if item(ui, true, "FastGitTree on GitHub", None) {
            ui.ctx().open_url(egui::OpenUrl::new_tab(REPO_URL));
        }
        if item(ui, true, "About FastGitTree", None) {
            cmds.push(Cmd::dialog(Dialog::Confirm(ConfirmDialog {
                title: "About FastGitTree".into(),
                text: format!(
                    "FastGitTree {}\nA git client written in Rust (egui + libgit2).\n{REPO_URL}\n\n\
                     Its layout follows SourceTree's; it is not affiliated with Atlassian.",
                    env!("CARGO_PKG_VERSION")
                ),
                warning: String::new(),
                ok: "Copy address".into(),
                then: Box::new(Cmd::Copy(REPO_URL.into())),
            })));
        }
    });
}

fn display_options(ui: &mut Ui, f: &Frame<'_>, cmds: &mut Vec<Cmd>) {
    if toggle(ui, f.settings.theme == ThemeMode::Dark, "Dark Theme") {
        cmds.push(Cmd::ToggleTheme);
    }
    if toggle(ui, f.show_activity, "Command History") {
        cmds.push(Cmd::ToggleActivity);
    }
}

fn repository_menu(ui: &mut Ui, f: &Frame<'_>, cmds: &mut Vec<Cmd>) {
    let snap = f.snap();
    let repo = snap.is_some();
    let has_remote = snap.is_some_and(|s| !s.remotes.is_empty());
    let dialog = |ui: &mut Ui, on: bool, text: &str, key: Option<&KeyboardShortcut>, which| {
        item(ui, on, text, key)
            .then(|| snap.and_then(|s| open_dialog(s, which)))
            .flatten()
    };
    cmds.extend(dialog(ui, repo, "Repository Settings…", None, "settings"));
    if item(ui, has_remote, "Refresh Remote Status", None) {
        let all = FetchOptions {
            prune: false,
            ..Default::default()
        };
        cmds.push(Cmd::git("Refreshing remote status", ops::fetch(all)));
    }
    if item(ui, has_remote, "View repository online", None) {
        cmds.push(Cmd::OpenRemotePage);
    }
    let branch = snap.and_then(|s| s.status.head_branch.clone());
    if item(
        ui,
        has_remote && branch.is_some(),
        "Create Pull Request…",
        None,
    ) {
        cmds.extend(branch.map(Cmd::PullRequest));
    }
    ui.separator();
    if item(ui, repo, "Commit…", Some(&COMMIT)) {
        cmds.push(Cmd::StartCommit);
    }
    cmds.extend(dialog(ui, repo, "Stash Changes…", Some(&STASH), "stash"));
    ui.separator();
    cmds.extend(dialog(ui, has_remote, "Push…", Some(&PUSH), "push"));
    cmds.extend(dialog(ui, has_remote, "Pull…", Some(&PULL), "pull"));
    cmds.extend(dialog(ui, has_remote, "Fetch…", Some(&FETCH), "fetch"));
    ui.separator();
    cmds.extend(dialog(ui, repo, "Branch…", Some(&BRANCH), "branch"));
    cmds.extend(dialog(ui, repo, "Merge…", Some(&MERGE), "merge"));
    cmds.extend(dialog(ui, repo, "Tag…", Some(&TAG), "tag"));
    ui.separator();
    cmds.extend(dialog(ui, repo, "Add Remote…", None, "settings"));
    if item(ui, repo, "Git-flow…", None) {
        cmds.push(Cmd::GitFlow);
    }
    if item(ui, repo, "Subtrees…", None) {
        cmds.push(Cmd::Subtrees);
    }
    ui.add_enabled_ui(repo, |ui| {
        ui.menu_button("Git LFS", |ui| {
            ui.set_min_width(200.0);
            if item(ui, true, "Track / Untrack Files…", None) {
                cmds.push(Cmd::GitLfs);
            }
            ui.separator();
            for (verb, text) in [
                ("fetch", "Fetch LFS Content"),
                ("pull", "Pull LFS Content"),
                ("prune", "Prune LFS Content"),
            ] {
                if item(ui, has_remote || verb == "prune", text, None) {
                    cmds.push(Cmd::git(text, ops::lfs(verb)));
                }
            }
        });
    });
}

/// The external diff of the one file selected in the view shown.
fn external_diff(f: &Frame<'_>) -> Option<Cmd> {
    use git_core::FileChangeKind::{Conflicted, Untracked};
    let tab = f.tab()?;
    let (target, path) = match tab.active_view {
        WorkspaceView::WorkingCopy => {
            let sel = tab.working.sel.as_ref()?;
            let target = if sel.staged {
                DiffTarget::Staged
            } else {
                DiffTarget::Unstaged
            };
            let [path] = sel.paths().try_into().ok()?;
            let mut unstaged = f.snap()?.status.unstaged.iter();
            let kind = unstaged.find(|e| e.path == path).map(|e| e.kind);
            if !sel.staged && matches!(kind, None | Some(Untracked | Conflicted)) {
                return None;
            }
            (target, path)
        }
        WorkspaceView::History => tab.history.selected_file()?,
        WorkspaceView::Search => tab.search.pane.selected_file()?,
    };
    Some(Cmd::ExternalDiff(target, path))
}

fn actions_menu(ui: &mut Ui, f: &Frame<'_>, cmds: &mut Vec<Cmd>) {
    let tab = f.tab();
    // Files selected in File Status.
    let (staged, paths) = tab
        .filter(|t| t.active_view == WorkspaceView::WorkingCopy)
        .and_then(|t| t.working.sel.as_ref())
        .map_or((false, Vec::new()), |s| (s.staged, s.paths()));
    let any = !paths.is_empty();
    let one = paths.len() == 1;
    let conflict = f.snap().is_some_and(|s| {
        let mut entries = s.status.unstaged.iter();
        entries.any(|e| e.kind == git_core::FileChangeKind::Conflicted && paths.contains(&e.path))
    });
    let git = |label: &str, action| Cmd::Git(label.to_string(), action);

    if item(ui, one, "Open", None) {
        cmds.push(Cmd::OpenPath(paths[0].clone()));
    }
    if item(ui, one, "Show in Explorer", None) {
        cmds.push(Cmd::Reveal(paths[0].clone()));
    }
    if item(ui, tab.is_some(), "Open in Terminal", None) {
        cmds.push(Cmd::Terminal);
    }
    let target = external_diff(f);
    if item(ui, target.is_some(), "External Diff", Some(&EXTERNAL_DIFF)) {
        cmds.extend(target);
    }
    ui.separator();
    let changed = f
        .snap()
        .is_some_and(|s| !(s.status.staged.is_empty() && s.status.unstaged.is_empty()));
    let label = if any {
        "Create Patch from Selected…"
    } else {
        "Create Patch…"
    };
    if item(ui, changed, label, None) {
        cmds.push(Cmd::SavePatch(paths.clone()));
    }
    if item(ui, f.snap().is_some(), "Apply Patch…", None) {
        cmds.push(Cmd::dialog(Dialog::Patch(PatchDialog::default())));
    }
    ui.separator();
    if item(ui, any && !staged, "Add to Index", None) {
        cmds.push(git("Stage", MutationAction::StagePaths(paths.clone())));
    }
    if item(ui, any && staged, "Unstage from Index", None) {
        cmds.push(git("Unstage", MutationAction::UnstagePaths(paths.clone())));
    }
    if item(ui, any, "Stop Tracking", None) {
        cmds.push(Cmd::StopTracking(paths.clone()));
    }
    if item(ui, any && !staged, "Ignore…", None) {
        cmds.push(Cmd::Ignore(paths.clone()));
    }
    if item(ui, f.snap().is_some(), "Discard…", Some(&DISCARD)) {
        cmds.push(Cmd::Discard);
    }
    ui.separator();
    let state = f.snap().map_or("", |s| s.status.repo_state.as_str());
    let busy = ops::continue_or_abort(state, true).is_some();
    for (text, abort) in [("Continue", false), ("Abort", true)] {
        let label = if busy {
            format!("{text} {state}")
        } else {
            format!("{text} Merge / Rebase")
        };
        if item(ui, busy, &label, None) {
            cmds.extend(continue_or_abort(state, abort));
        }
    }
    ui.add_enabled_ui(conflict, |ui| {
        ui.menu_button("Resolve Conflicts", |ui| {
            if item(ui, one, "External Merge Tool", None) {
                cmds.push(Cmd::ExternalMerge(paths[0].clone()));
            }
            for (text, side) in [
                ("Resolve Using 'Mine'", Some(true)),
                ("Resolve Using 'Theirs'", Some(false)),
                ("Mark Resolved", None),
            ] {
                if item(ui, true, text, None) {
                    cmds.push(resolve(&paths, side, state == "rebase"));
                }
            }
        });
    });
    ui.separator();
    if item(ui, one, "Log Selected…", None) {
        let kind = git_core::SearchKind::FileHistory;
        cmds.push(Cmd::Search(kind, paths[0].clone()));
    }
    if item(ui, one, "Blame Selected…", None) {
        let file = paths[0].clone();
        cmds.push(Cmd::Blame(BlameTarget { file, rev: None }));
    }
    ui.separator();
    ui.menu_button("Custom Actions", |ui| {
        ui.set_min_width(200.0);
        let shas: Vec<String> = tab
            .and_then(RepoTab::selected_oid)
            .into_iter()
            .map(String::from)
            .collect();
        let files = match tab.map(|t| t.active_view) {
            Some(WorkspaceView::History) => tab.map(|t| t.history.selected_paths()),
            Some(WorkspaceView::Search) => tab.map(|t| t.search.pane.selected_paths()),
            _ => None,
        };
        let files = files.unwrap_or(paths);
        for (index, action) in f.settings.actions.iter().enumerate() {
            if item(ui, tab.is_some(), &action.caption, None) {
                let (shas, files) = (shas.clone(), files.clone());
                cmds.push(Cmd::Custom { index, shas, files });
            }
        }
        if !f.settings.actions.is_empty() {
            ui.separator();
        }
        if item(ui, true, "Edit Custom Actions…", None) {
            cmds.push(edit_actions(f));
        }
    });
}

fn edit_actions(f: &Frame<'_>) -> Cmd {
    let d = crate::dialogs::ActionsDialog::new(&f.settings.actions);
    Cmd::dialog(Dialog::Actions(d))
}

/// Takes one side of conflicted files (`None`: marks them resolved as they are).
pub fn resolve(paths: &[String], mine: Option<bool>, rebasing: bool) -> Cmd {
    let commands = match mine {
        Some(mine) => ops::resolve_conflicts(paths, mine, rebasing),
        None => ops::resolve_conflicts(paths, true, rebasing)
            .into_iter()
            .skip(1)
            .collect(),
    };
    Cmd::git_all("Resolving conflicts", commands)
}

pub fn continue_or_abort(state: &str, abort: bool) -> Option<Cmd> {
    let args = ops::continue_or_abort(state, abort)?;
    if !abort {
        return Some(Cmd::git(&format!("Continuing {state}"), args));
    }
    Some(Cmd::dialog(Dialog::Confirm(ConfirmDialog {
        title: format!("Abort {state}?"),
        text: format!("Stop the {state} in progress and go back to where the branch was?"),
        warning: "Conflict resolutions made so far are lost.".into(),
        ok: "Abort".into(),
        then: Box::new(Cmd::git(&format!("Aborting {state}"), args)),
    })))
}

struct TabItem {
    title: String,
    badge: String,
    width: f32,
    /// `None`: the New tab page.
    index: Option<usize>,
}

/// The row of repository tabs under the title bar.
pub fn tab_strip(ui: &mut Ui, f: &Frame<'_>, strip: &mut TabStrip, cmds: &mut Vec<Cmd>) {
    const CLOSE_W: f32 = 26.0;
    let p = f.p;
    let rect = ui.max_rect();
    let font = FontId::proportional(14.0);
    let mut items: Vec<TabItem> = Vec::new();
    let mut push = |title: String, badge: String, index| {
        let g = elided(ui, &title, font.clone(), p.text_primary, 260.0);
        let badge_w = if badge.is_empty() {
            0.0
        } else {
            elided(ui, &badge, fonts::bold(10.0), p.text_primary, 90.0)
                .size()
                .x
                + 16.0
        };
        items.push(TabItem {
            width: (g.size().x + badge_w + 14.0 + CLOSE_W).max(70.0),
            title,
            badge,
            index,
        });
    };
    for (i, t) in f.tabs.iter().enumerate() {
        let (ahead, behind) = t.sync_counts();
        let mut parts = Vec::new();
        if behind > 0 {
            parts.push(format!("{behind}↓"));
        }
        if ahead > 0 {
            parts.push(format!("{ahead}↑"));
        }
        push(t.title.clone(), parts.join(" "), Some(i));
    }
    if f.home_open || f.tabs.is_empty() {
        push("New tab".into(), String::new(), None);
    }

    let total: f32 = items.iter().map(|t| t.width + 2.0).sum();
    let right_w = 112.0;
    let overflow = total > rect.width() - right_w - 8.0;
    let left = rect.left() + if overflow { 24.0 } else { 6.0 };
    let room = rect.right() - right_w - left;
    let max_scroll = (total - room).max(0.0);

    if strip.shown != Some(f.active) {
        strip.shown = Some(f.active);
        let mut x = 0.0;
        for t in &items {
            if t.index == f.active {
                let last = (x + t.width - room).max(0.0);
                strip.scroll = strip.scroll.clamp(last, x.max(last));
            }
            x += t.width + 2.0;
        }
    }
    let view = Rect::from_min_max(
        Pos2::new(left, rect.top()),
        Pos2::new(left + room, rect.bottom()),
    );
    if ui.rect_contains_pointer(view) {
        let wheel = ui.input(|i| i.smooth_scroll_delta);
        strip.scroll -= wheel.x + wheel.y;
    }
    strip.scroll = strip.scroll.clamp(0.0, max_scroll);

    let clip = ui.painter_at(view);
    let mut x = left - strip.scroll;
    for t in &items {
        let active = t.index == f.active;
        let min = Pos2::new(x, rect.top() + 1.0);
        let tab = Rect::from_min_size(min, Vec2::new(t.width, TABS_H - 1.0));
        x += t.width + 2.0;
        let visible = tab.intersect(view);
        if !visible.is_positive() {
            continue;
        }
        let resp = ui.interact(visible, ui.id().with(("tab", t.index)), Sense::click());
        let fill = if active || resp.hovered() {
            p.bg_panel
        } else {
            p.tab_inactive
        };
        clip.rect_filled(tab, 0.0, fill);
        let y = tab.center().y;
        let title = elided(ui, &t.title, font.clone(), p.text_primary, 260.0);
        let title_w = title.size().x;
        let at = Pos2::new(tab.left() + 10.0, y - title.size().y * 0.5);
        clip.galley(at, title, p.text_primary);
        if !t.badge.is_empty() {
            let g = elided(ui, &t.badge, fonts::bold(10.0), Color32::WHITE, 90.0);
            let size = g.size() + Vec2::new(8.0, 1.0);
            let min = Pos2::new(tab.left() + 16.0 + title_w, y - size.y * 0.5);
            let pill = Rect::from_min_size(min, size);
            clip.rect_filled(pill, 6.0, p.branch_local_bg);
            clip.galley(pill.min + Vec2::new(4.0, 0.5), g, Color32::WHITE);
        }
        let tab_hovered = ui.rect_contains_pointer(visible);
        if active || tab_hovered {
            let c = Pos2::new(tab.right() - 13.0, y);
            let hit = Rect::from_center_size(c, Vec2::splat(18.0)).intersect(view);
            let close = ui.interact(hit, ui.id().with(("close", t.index)), Sense::click());
            if close.hovered() {
                clip.rect_filled(hit, 2.0, p.bg_selected);
            }
            let s = Stroke::new(1.2_f32, p.text_primary);
            let d = 4.5;
            clip.line_segment([c + Vec2::new(-d, -d), c + Vec2::new(d, d)], s);
            clip.line_segment([c + Vec2::new(-d, d), c + Vec2::new(d, -d)], s);
            if close.clicked() {
                cmds.push(t.index.map_or(Cmd::CloseHome, Cmd::CloseTab));
                continue;
            }
        }
        if resp.clicked() {
            cmds.push(t.index.map_or(Cmd::NewTab, Cmd::ActivateTab));
        }
        if resp.middle_clicked() {
            cmds.push(t.index.map_or(Cmd::CloseHome, Cmd::CloseTab));
        }
        if let Some(repo) = t.index.and_then(|i| f.tabs.get(i)) {
            let resp = resp.on_hover_text(repo.repo_path.display().to_string());
            resp.context_menu(|ui| {
                if item(ui, true, "Close Tab", None) {
                    cmds.extend(t.index.map(Cmd::CloseTab));
                }
                if item(ui, true, "Copy Path to Clipboard", None) {
                    cmds.push(Cmd::Copy(repo.repo_path.display().to_string()));
                }
            });
        }
    }

    let arrow = |ui: &mut Ui, c: Pos2, text: &str, on: bool| {
        let hit = Rect::from_center_size(c, Vec2::new(18.0, TABS_H));
        let resp = ui.interact(hit, ui.id().with(text), Sense::click());
        let color = if on && resp.hovered() {
            Color32::WHITE
        } else if on {
            Color32::from_white_alpha(220)
        } else {
            Color32::from_white_alpha(90)
        };
        let points = if text == "left" {
            vec![
                c + Vec2::new(3.0, -5.0),
                c + Vec2::new(3.0, 5.0),
                c + Vec2::new(-3.0, 0.0),
            ]
        } else {
            vec![
                c + Vec2::new(-3.0, -5.0),
                c + Vec2::new(3.0, 0.0),
                c + Vec2::new(-3.0, 5.0),
            ]
        };
        ui.painter()
            .add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
        on && resp.clicked()
    };
    let y = rect.center().y;
    let mut x = left + total.min(room) + 14.0;
    if overflow {
        let step = room * 0.6;
        if arrow(
            ui,
            Pos2::new(rect.left() + 12.0, y),
            "left",
            strip.scroll > 0.0,
        ) {
            strip.scroll -= step;
        }
        let more = strip.scroll < max_scroll - 0.5;
        if arrow(ui, Pos2::new(view.right() + 10.0, y), "right", more) {
            strip.scroll += step;
        }
        x = view.right() + 36.0;
    }
    let white = |width: f32| Stroke::new(width, Color32::WHITE);
    let hit = |ui: &mut Ui, x: f32, id: &str| {
        let r = Rect::from_center_size(Pos2::new(x, y), Vec2::new(26.0, TABS_H - 2.0));
        let resp = ui.interact(r, ui.id().with(id), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(r, 2.0, p.title_hover);
        }
        resp
    };
    let plus = hit(ui, x, "plus").on_hover_text("New tab (Ctrl+T)");
    ui.painter().hline((x - 6.5)..=(x + 6.5), y, white(1.5));
    ui.painter().vline(x, (y - 6.5)..=(y + 6.5), white(1.5));
    if plus.clicked() {
        cmds.push(Cmd::NewTab);
    }

    let list_x = x + 30.0;
    let list = hit(ui, list_x, "list").on_hover_text("Open tabs");
    let tip = Pos2::new(list_x, y + 2.5);
    let points = vec![tip + Vec2::new(-4.0, -4.0), tip + Vec2::new(4.0, -4.0), tip];
    ui.painter().add(egui::Shape::convex_polygon(
        points,
        Color32::WHITE,
        Stroke::NONE,
    ));
    popup(ui, &list, "tab_list", |ui| {
        for t in &items {
            if ui.selectable_label(t.index == f.active, &t.title).clicked() {
                cmds.push(t.index.map_or(Cmd::NewTab, Cmd::ActivateTab));
            }
        }
    });

    let x = rect.right() - 22.0;
    let more = hit(ui, x, "more").on_hover_text("Options");
    for dy in [-5.0, 0.0, 5.0] {
        ui.painter()
            .hline((x - 7.0)..=(x + 7.0), y + dy, white(1.5));
    }
    popup(ui, &more, "options", |ui| display_options(ui, f, cmds));
}

/// A menu that opens under `button` and closes on any click.
pub fn popup(ui: &mut Ui, button: &egui::Response, id: &str, add: impl FnOnce(&mut Ui)) {
    let id = ui.id().with(("popup", id));
    if button.clicked() {
        ui.memory_mut(|m| m.toggle_popup(id));
    }
    egui::popup_below_widget(
        ui,
        id,
        button,
        egui::PopupCloseBehavior::CloseOnClick,
        |ui| {
            ui.set_min_width(170.0);
            ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                crate::widgets::scroll(ui, |ui, plain| {
                    egui::ScrollArea::vertical()
                        .max_height(500.0)
                        .show(ui, |ui| {
                            plain.apply(ui);
                            add(ui)
                        })
                });
            });
        },
    );
}

/// Lets the mouse resize our borderless window, and outlines it.
pub fn resize_edges(ctx: &egui::Context, p: &AppPalette) {
    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    if maximized {
        return;
    }
    let screen = ctx.screen_rect();
    let layer = egui::LayerId::new(egui::Order::Foreground, "window_edge".into());
    ctx.layer_painter(layer).rect_stroke(
        screen,
        0.0,
        Stroke::new(1.0_f32, p.title_bg),
        egui::StrokeKind::Inside,
    );
    let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) else {
        return;
    };
    let Some((dir, cursor)) = edge_at(screen, pos) else {
        return;
    };
    ctx.set_cursor_icon(cursor);
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
    }
}

fn edge_at(screen: Rect, pos: Pos2) -> Option<(egui::ResizeDirection, CursorIcon)> {
    use egui::ResizeDirection as D;
    const EDGE: f32 = 4.0;
    const CORNER: f32 = 12.0;
    if !screen.expand(1.0).contains(pos) {
        return None;
    }
    let near = |a: f32, b: f32, d: f32| (a - b).abs() <= d;
    let on_edge = near(pos.x, screen.left(), EDGE)
        || near(pos.x, screen.right(), EDGE)
        || near(pos.y, screen.top(), EDGE)
        || near(pos.y, screen.bottom(), EDGE);
    if !on_edge {
        return None;
    }
    let west = near(pos.x, screen.left(), CORNER);
    let east = near(pos.x, screen.right(), CORNER);
    let north = near(pos.y, screen.top(), CORNER);
    let south = near(pos.y, screen.bottom(), CORNER);
    Some(match (north, south, west, east) {
        (true, _, true, _) => (D::NorthWest, CursorIcon::ResizeNorthWest),
        (true, _, _, true) => (D::NorthEast, CursorIcon::ResizeNorthEast),
        (_, true, true, _) => (D::SouthWest, CursorIcon::ResizeSouthWest),
        (_, true, _, true) => (D::SouthEast, CursorIcon::ResizeSouthEast),
        (true, ..) => (D::North, CursorIcon::ResizeNorth),
        (_, true, ..) => (D::South, CursorIcon::ResizeSouth),
        (_, _, true, _) => (D::West, CursorIcon::ResizeWest),
        _ => (D::East, CursorIcon::ResizeEast),
    })
}

/// The window icon: the same mark as in the title bar, rendered once at start.
pub fn window_icon() -> egui::IconData {
    const N: u32 = 64;
    let blue = [0x07_u8, 0x47, 0xa6];
    let mut rgba = Vec::with_capacity((N * N * 4) as usize);
    // Distance from a point to a segment.
    let seg = |px: f32, py: f32, a: (f32, f32), b: (f32, f32)| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let t = (((px - a.0) * dx + (py - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        (px - a.0 - t * dx).hypot(py - a.1 - t * dy)
    };
    for y in 0..N {
        for x in 0..N {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            // Coverage of a shape whose edge is at signed distance `d`.
            let cover = |d: f32| (0.5 - d).clamp(0.0, 1.0);
            let (qx, qy) = ((px - 32.0).abs() - 18.0, (py - 32.0).abs() - 18.0);
            let square = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - 13.0;
            let mut ink = 0.0_f32;
            for (a, b) in [
                ((21.0, 16.0), (21.0, 48.0)),
                ((45.0, 24.0), (43.0, 35.0)),
                ((43.0, 35.0), (21.0, 43.0)),
            ] {
                ink = ink.max(cover(seg(px, py, a, b) - 3.0));
            }
            for c in [(21.0, 16.0), (21.0, 48.0), (45.0, 23.0)] {
                ink = ink.max(cover((px - c.0).hypot(py - c.1) - 7.5));
            }
            for ch in blue {
                let v = f32::from(ch) * (1.0 - ink) + 255.0 * ink;
                rgba.push(v.round() as u8);
            }
            rgba.push((cover(square) * 255.0).round() as u8);
        }
    }
    egui::IconData {
        rgba,
        width: N,
        height: N,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_and_corners_resize_but_the_inside_does_not() {
        use egui::ResizeDirection as D;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let at = |x, y| edge_at(screen, Pos2::new(x, y)).map(|e| e.0);
        assert_eq!(at(400.0, 300.0), None);
        assert_eq!(at(1.0, 300.0), Some(D::West));
        assert_eq!(at(799.0, 300.0), Some(D::East));
        assert_eq!(at(400.0, 1.0), Some(D::North));
        assert_eq!(at(10.0, 1.0), Some(D::NorthWest));
        assert_eq!(at(799.0, 590.0), Some(D::SouthEast));
        // Inside a corner's square but not on an edge.
        assert_eq!(at(10.0, 10.0), None);
        assert_eq!(at(-50.0, 300.0), None);
    }

    #[test]
    fn icon_has_every_pixel() {
        let icon = window_icon();
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
        let alpha = |x: u32, y: u32| icon.rgba[((y * icon.width + x) * 4 + 3) as usize];
        assert_eq!(alpha(0, 0), 0);
        assert_eq!(alpha(32, 32), 255);
    }
}

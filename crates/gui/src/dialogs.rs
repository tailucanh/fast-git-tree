//! The sheets that drop from the toolbar: branch, merge, push, pull, fetch, stash, tag, reset…
//!
//! A dialog only builds a command (`git_core::ops`); nothing runs until its main button is
//! pressed. `show` returns what to do next.

use crate::commands::Cmd;
use crate::custom::CustomAction;
use crate::fonts;
use crate::icons::{self, Icon};
use crate::log_table::{self, LogColumns, LogEvent, LogOptions, LogSel};
use crate::rebase::{self, RebaseDialog};
use crate::system;
use crate::theme::AppPalette;
use egui::{Align, Color32, Layout, Pos2, Rect, RichText, ScrollArea, Sense, Ui, Vec2};
use git_core::ops::{
    self, FetchOptions, MergeOptions, PatchTarget, PushBranch, ResetMode, StashOptions, TagOptions,
};
use git_core::{CommitEntry, RefKind, RefLabel, RepoSnapshot};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub enum Dialog {
    Branch(BranchDialog),
    Checkout(CheckoutDialog),
    Merge(MergeDialog),
    Push(PushDialog),
    Pull(PullDialog),
    Fetch(FetchOptions),
    Stash(StashOptions),
    Tag(TagDialog),
    Reset(ResetDialog),
    Rename { old: String, new: String },
    Confirm(ConfirmDialog),
    Settings(SettingsDialog),
    Flow(FlowDialog),
    Clone(CloneDialog),
    Rebase(RebaseDialog),
    Patch(PatchDialog),
    Actions(ActionsDialog),
    Lfs(LfsDialog),
    Subtree(SubtreeDialog),
}

/// Subtrees: those linked, and a new one to add or link.
#[derive(Debug, Clone)]
pub struct SubtreeDialog {
    linked: Vec<ops::Subtree>,
    new: ops::Subtree,
    /// The folder is there already: only remember where it comes from.
    link_only: bool,
}

impl SubtreeDialog {
    pub fn new(linked: Vec<ops::Subtree>) -> Self {
        Self {
            linked,
            new: ops::Subtree {
                branch: "main".into(),
                squash: true,
                ..Default::default()
            },
            link_only: false,
        }
    }
}

/// Git LFS: the patterns stored in LFS, those to add, and whether to set LFS up.
#[derive(Debug, Clone)]
pub struct LfsDialog {
    /// Each pattern of `.gitattributes` and whether it stays.
    patterns: Vec<(String, bool)>,
    new: String,
    install: bool,
    ready: bool,
}

impl LfsDialog {
    pub fn new(patterns: Vec<String>, ready: bool) -> Self {
        Self {
            patterns: patterns.into_iter().map(|p| (p, true)).collect(),
            new: String::new(),
            install: !ready,
            ready,
        }
    }

    /// The commands that make the changes; `None` when nothing changes.
    fn commands(&self) -> Option<Vec<Vec<String>>> {
        let track: Vec<String> = self.new.split_whitespace().map(String::from).collect();
        let gone = self.patterns.iter().filter(|(_, keep)| !keep);
        let untrack: Vec<String> = gone.map(|(p, _)| p.clone()).collect();
        let all = ops::lfs_changes(self.install, &track, &untrack);
        (!all.is_empty()).then_some(all)
    }
}

/// The list of custom actions, being edited.
#[derive(Debug, Clone)]
pub struct ActionsDialog {
    list: Vec<CustomAction>,
    sel: usize,
}

impl ActionsDialog {
    pub fn new(actions: &[CustomAction]) -> Self {
        let mut list = actions.to_vec();
        if list.is_empty() {
            list.push(CustomAction::default());
        }
        Self { list, sel: 0 }
    }
}

/// Apply Patch.
#[derive(Debug, Clone)]
pub struct PatchDialog {
    file: String,
    target: PatchTarget,
    reverse: bool,
}

impl Default for PatchDialog {
    fn default() -> Self {
        Self {
            file: String::new(),
            target: PatchTarget::WorkingCopy,
            reverse: false,
        }
    }
}

pub enum Outcome {
    Cancel,
    Do(Cmd),
}

/// A question before something that loses work or is easy to do by mistake.
#[derive(Debug, Clone)]
pub struct ConfirmDialog {
    pub title: String,
    pub text: String,
    /// Shown in red; may be empty.
    pub warning: String,
    pub ok: String,
    pub then: Box<Cmd>,
}

#[derive(Debug, Clone)]
pub struct BranchDialog {
    deleting: bool,
    name: String,
    commit: CommitChoice,
    checkout: bool,
    /// Full names of the branches to delete.
    picked: BTreeSet<String>,
    force: bool,
}

impl Default for BranchDialog {
    fn default() -> Self {
        Self {
            deleting: false,
            name: String::new(),
            commit: CommitChoice::default(),
            checkout: true,
            picked: BTreeSet::new(),
            force: false,
        }
    }
}

impl BranchDialog {
    pub fn at(oid: &str) -> Self {
        Self {
            commit: CommitChoice::at(oid),
            ..Default::default()
        }
    }

    pub fn delete(full_name: String) -> Self {
        Self {
            deleting: true,
            picked: [full_name].into(),
            ..Default::default()
        }
    }
}

/// "Working copy parent" or a commit typed in.
#[derive(Debug, Clone, Default)]
struct CommitChoice {
    specified: bool,
    text: String,
}

impl CommitChoice {
    fn at(oid: &str) -> Self {
        Self {
            specified: true,
            text: oid.to_string(),
        }
    }

    /// The revision to pass to git; `None` when the typed text cannot be one.
    fn rev(&self) -> Option<String> {
        if !self.specified {
            return Some("HEAD".to_string());
        }
        let text = self.text.trim();
        (!text.is_empty() && !text.starts_with('-')).then(|| text.to_string())
    }

    fn ui(&mut self, ui: &mut Ui) {
        ui.vertical(|ui| {
            ui.radio_value(&mut self.specified, false, "Working copy parent");
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.specified, true, "Specified commit:");
                let edit = egui::TextEdit::singleline(&mut self.text).desired_width(170.0);
                if ui.add(edit).changed() {
                    self.specified = true;
                }
            });
        });
    }
}

#[derive(Debug, Clone)]
pub struct CheckoutDialog {
    remote_branch: String,
    name: String,
    track: bool,
}

#[derive(Debug, Clone)]
pub struct MergeDialog {
    /// Branch chosen in advance: (label, revision). Otherwise a commit is picked from the log.
    target: Option<(String, String)>,
    selected: Option<LogSel>,
    options: MergeOptions,
    columns: LogColumns,
}

impl MergeDialog {
    pub fn pick() -> Self {
        Self {
            target: None,
            selected: None,
            options: MergeOptions::default(),
            columns: LogColumns::default(),
        }
    }

    pub fn of(label: String, rev: String) -> Self {
        Self {
            target: Some((label, rev)),
            ..Self::pick()
        }
    }
}

#[derive(Debug, Clone)]
struct PushRow {
    push: bool,
    local: String,
    remote_branch: String,
    track: bool,
}

#[derive(Debug, Clone)]
pub struct PushDialog {
    remote: String,
    rows: Vec<PushRow>,
    tags: bool,
    force: bool,
}

impl PushDialog {
    /// `None` when the repository has no remote. `only`: branch to tick instead of the current.
    pub fn new(snap: &RepoSnapshot, only: Option<&str>) -> Option<Self> {
        let pick = only.or(snap.status.head_branch.as_deref());
        let remote = preferred_remote(snap, pick)?;
        let rows = push_rows(snap, &remote, pick);
        Some(Self {
            remote,
            rows,
            tags: false,
            force: false,
        })
    }
}

/// Remote names of `snap`.
fn remote_names(snap: &RepoSnapshot) -> Vec<&str> {
    snap.remotes.iter().map(|r| r.name.as_str()).collect()
}

/// The remote a branch tracks, else `origin`, else the first one.
fn preferred_remote(snap: &RepoSnapshot, branch: Option<&str>) -> Option<String> {
    let names = remote_names(snap);
    let tracked = snap
        .branches
        .iter()
        .find(|b| b.kind == RefKind::LocalBranch && Some(b.name.as_str()) == branch)
        .and_then(|b| b.upstream.as_deref())
        .and_then(|up| ops::split_remote_branch(up, &names))
        .map(|(r, _)| r);
    tracked
        .or_else(|| names.iter().copied().find(|n| *n == "origin"))
        .or_else(|| names.first().copied())
        .map(str::to_string)
}

fn push_rows(snap: &RepoSnapshot, remote: &str, pick: Option<&str>) -> Vec<PushRow> {
    let names = remote_names(snap);
    snap.branches
        .iter()
        .filter(|b| b.kind == RefKind::LocalBranch)
        .map(|b| {
            let upstream = b
                .upstream
                .as_deref()
                .and_then(|up| ops::split_remote_branch(up, &names));
            let on_remote = upstream.filter(|(r, _)| *r == remote);
            PushRow {
                push: Some(b.name.as_str()) == pick,
                local: b.name.clone(),
                remote_branch: on_remote.map_or_else(|| b.name.clone(), |(_, n)| n.to_string()),
                // Do not silently move a branch that tracks another remote.
                track: upstream.is_none() || on_remote.is_some(),
            }
        })
        .collect()
}

/// Push of the current branch to the branch it tracks: the commands, and the upstream's name.
pub fn push_to_upstream(snap: &RepoSnapshot) -> Option<(Vec<Vec<String>>, String)> {
    let head = snap
        .branches
        .iter()
        .find(|b| b.is_head && b.kind == RefKind::LocalBranch)?;
    let upstream = head.upstream.clone()?;
    let (remote, branch) = ops::split_remote_branch(&upstream, &remote_names(snap))?;
    let row = PushBranch {
        local: head.name.clone(),
        remote_branch: branch.to_string(),
        track: false,
    };
    let commands = ops::push(remote, &[row], false, false);
    Some((commands, upstream))
}

#[derive(Debug, Clone)]
pub struct PullDialog {
    remote: String,
    branch: String,
    options: MergeOptions,
}

impl PullDialog {
    /// `from`: a remote branch (`origin/x`) instead of the upstream of the current one.
    pub fn new(snap: &RepoSnapshot, from: Option<&str>) -> Option<Self> {
        let names = remote_names(snap);
        let head = snap.branches.iter().find(|b| b.is_head);
        let upstream = from.or_else(|| head.and_then(|b| b.upstream.as_deref()));
        let (remote, branch) = match upstream.and_then(|u| ops::split_remote_branch(u, &names)) {
            Some((r, b)) => (r.to_string(), b.to_string()),
            None => (
                preferred_remote(snap, None)?,
                snap.status.head_branch.clone().unwrap_or_default(),
            ),
        };
        Some(Self {
            remote,
            branch,
            options: MergeOptions::default(),
        })
    }
}

#[derive(Debug, Clone)]
pub struct TagDialog {
    removing: bool,
    name: String,
    commit: CommitChoice,
    message: String,
    force: bool,
    push: bool,
    remote: String,
    /// Tag to remove.
    picked: String,
}

impl TagDialog {
    pub fn new(snap: &RepoSnapshot, oid: Option<&str>) -> Self {
        Self {
            removing: false,
            name: String::new(),
            commit: oid.map(CommitChoice::at).unwrap_or_default(),
            message: String::new(),
            force: false,
            push: false,
            remote: preferred_remote(snap, None).unwrap_or_default(),
            picked: String::new(),
        }
    }

    pub fn remove(snap: &RepoSnapshot, name: &str) -> Self {
        Self {
            removing: true,
            picked: name.to_string(),
            ..Self::new(snap, None)
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResetDialog {
    branch: String,
    oid: String,
    summary: String,
    mode: ResetMode,
}

impl ResetDialog {
    pub fn new(snap: &RepoSnapshot, c: &CommitEntry) -> Self {
        Self {
            branch: snap.status.head_branch.clone().unwrap_or("HEAD".into()),
            oid: c.oid.clone(),
            summary: format!("{} {}", c.short_oid, c.summary),
            mode: ResetMode::Mixed,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SettingsDialog {
    user_tab: bool,
    /// Remote being edited: its current name (`None`: a new one), then the fields.
    edit: Option<(Option<String>, String, String)>,
    user_name: String,
    user_email: String,
}

impl SettingsDialog {
    pub fn new(snap: &RepoSnapshot) -> Self {
        Self {
            user_tab: false,
            edit: None,
            user_name: snap.user_name.clone(),
            user_email: snap.user_email.clone(),
        }
    }
}

/// Configuration keys the git-flow dialog reads.
pub const FLOW_KEYS: [&str; 5] = [
    "gitflow.branch.master",
    "gitflow.branch.develop",
    "gitflow.prefix.feature",
    "gitflow.prefix.release",
    "gitflow.prefix.hotfix",
];

#[derive(Debug, Clone)]
pub struct FlowDialog {
    config: HashMap<String, String>,
    production: String,
    development: String,
    kind: &'static str,
    name: String,
}

impl FlowDialog {
    pub fn new(config: HashMap<String, String>, snap: &RepoSnapshot) -> Self {
        let has = |n: &str| snap.branches.iter().any(|b| b.name == n);
        Self {
            config,
            production: if has("master") && !has("main") {
                "master".into()
            } else {
                "main".into()
            },
            development: "develop".into(),
            kind: "feature",
            name: String::new(),
        }
    }

    /// (kind, name) of the flow branch that is checked out.
    fn current<'a>(&self, head: &'a str) -> Option<(&'static str, &'a str)> {
        ["feature", "release", "hotfix"]
            .into_iter()
            .find_map(|kind| {
                let prefix = self.config.get(&format!("gitflow.prefix.{kind}"))?;
                if prefix.is_empty() {
                    return None;
                }
                let name = head.strip_prefix(prefix.as_str())?;
                (!name.is_empty()).then_some((kind, name))
            })
    }
}

#[derive(Debug, Clone, Default)]
pub struct CloneDialog {
    url: String,
    folder: String,
    name: String,
    /// Name typed by the user: no longer derived from the URL.
    named: bool,
}

// ---------------------------------------------------------------- openers used by the menus

/// What checking out `r` means: a local branch switches at once, a remote one asks for the
/// local name, a tag warns about the detached HEAD.
pub fn checkout(r: &RefLabel, snap: &RepoSnapshot) -> Option<Cmd> {
    if r.is_head {
        return None;
    }
    match r.kind {
        RefKind::LocalBranch => Some(checkout_local(&r.name)),
        RefKind::RemoteBranch => {
            let (_, name) = ops::split_remote_branch(&r.name, &remote_names(snap))?;
            Some(Cmd::dialog(Dialog::Checkout(CheckoutDialog {
                remote_branch: r.name.clone(),
                name: name.to_string(),
                track: true,
            })))
        }
        RefKind::Tag => Some(confirm_detached(&r.name, &r.target_oid)),
    }
}

fn checkout_local(name: &str) -> Cmd {
    Cmd::git(
        "Checking out",
        vec!["checkout".into(), name.into(), "--".into()],
    )
}

fn confirm_detached(what: &str, oid: &str) -> Cmd {
    Cmd::dialog(Dialog::Confirm(ConfirmDialog {
        title: "Confirm change working copy".into(),
        text: format!("Check out {what}?"),
        warning: "This makes a 'detached HEAD': you will not be on a branch. To commit from \
                  here, create a branch first."
            .into(),
        ok: "OK".into(),
        then: Box::new(Cmd::git(
            "Checking out",
            vec!["checkout".into(), "--detach".into(), oid.into()],
        )),
    }))
}

/// Double click on a commit: its local branch if it has one, else the commit itself.
pub fn checkout_commit(c: &CommitEntry, snap: &RepoSnapshot) -> Option<Cmd> {
    if c.refs.iter().any(|r| r.is_head) {
        return None;
    }
    let local = c.refs.iter().find(|r| r.kind == RefKind::LocalBranch);
    let remote = c
        .refs
        .iter()
        .find(|r| r.kind == RefKind::RemoteBranch && !r.name.ends_with("/HEAD"));
    match local.or(remote) {
        Some(r) => checkout(r, snap),
        None => Some(confirm_detached(&c.short_oid, &c.oid)),
    }
}

/// Name of a branch or tag for `git merge`, which writes it into the commit message: the short
/// name, unless another ref has the same one.
pub fn ref_rev(r: &RefLabel, snap: &RepoSnapshot) -> String {
    let mut all = snap.branches.iter().chain(&snap.tags);
    if all.any(|o| o.name == r.name && o.full_name != r.full_name) {
        r.full_name.clone()
    } else {
        r.name.clone()
    }
}

/// How to name a commit to `git merge`: its branch or tag if it has one, else its id.
fn commit_rev(c: &CommitEntry, snap: &RepoSnapshot) -> String {
    let of = |kind| {
        let mut refs = c.refs.iter();
        refs.find(move |r| r.kind == kind && !r.name.ends_with("/HEAD"))
    };
    of(RefKind::LocalBranch)
        .or_else(|| of(RefKind::RemoteBranch))
        .or_else(|| of(RefKind::Tag))
        .map_or_else(|| c.oid.clone(), |r| ref_rev(r, snap))
}

pub fn confirm_rebase(current: &str, onto: &str, rev: &str) -> Cmd {
    Cmd::dialog(Dialog::Confirm(ConfirmDialog {
        title: "Confirm Rebase".into(),
        text: format!("Rebase {current} onto {onto}?"),
        warning: "This rewrites the commits of your branch. Make sure you have not pushed them."
            .into(),
        ok: "Rebase".into(),
        then: Box::new(Cmd::git("Rebasing", vec!["rebase".into(), rev.into()])),
    }))
}

/// Entries for a commit of the log.
pub fn commit_menu(ui: &mut Ui, c: &CommitEntry, snap: &RepoSnapshot, cmds: &mut Vec<Cmd>) {
    let current = snap.status.head_branch.as_deref().unwrap_or("HEAD");
    let is_merge = c.parents.len() > 1;
    let mut entry = |ui: &mut Ui, text: &str, cmd: &dyn Fn() -> Option<Cmd>| {
        if ui.button(text).clicked() {
            cmds.extend(cmd());
            ui.close_menu();
        }
    };
    entry(ui, "Checkout…", &|| checkout_commit(c, snap));
    entry(ui, "Merge…", &|| {
        let d = MergeDialog::of(c.short_oid.clone(), commit_rev(c, snap));
        Some(Cmd::dialog(Dialog::Merge(d)))
    });
    entry(ui, "Rebase…", &|| {
        Some(confirm_rebase(current, &c.short_oid, &c.oid))
    });
    let children = format!("Rebase children of {} interactively…", c.short_oid);
    entry(ui, &children, &|| {
        Some(Cmd::InteractiveRebase(c.oid.clone()))
    });
    ui.separator();
    entry(ui, "Tag…", &|| {
        let d = TagDialog::new(snap, Some(&c.oid));
        Some(Cmd::dialog(Dialog::Tag(d)))
    });
    entry(ui, "Branch…", &|| {
        Some(Cmd::dialog(Dialog::Branch(BranchDialog::at(&c.oid))))
    });
    ui.separator();
    entry(ui, &format!("Reset {current} to this commit…"), &|| {
        Some(Cmd::dialog(Dialog::Reset(ResetDialog::new(snap, c))))
    });
    entry(ui, "Reverse commit…", &|| {
        Some(Cmd::dialog(Dialog::Confirm(ConfirmDialog {
            title: "Confirm Reverse Commit".into(),
            text: format!(
                "Create a new commit that undoes {} {}?",
                c.short_oid, c.summary
            ),
            warning: String::new(),
            ok: "Yes".into(),
            then: Box::new(Cmd::git("Reversing commit", ops::revert(&c.oid, is_merge))),
        })))
    });
    entry(ui, "Cherry Pick", &|| {
        Some(Cmd::git(
            "Cherry picking",
            ops::cherry_pick(&c.oid, is_merge),
        ))
    });
    if !is_merge {
        entry(ui, "Create Patch…", &|| {
            Some(Cmd::SaveCommitPatch {
                oid: c.oid.clone(),
                summary: c.summary.clone(),
            })
        });
    }
    entry(ui, "Archive…", &|| Some(Cmd::Archive(c.oid.clone())));
    ui.separator();
    entry(ui, "Copy SHA-1 to Clipboard", &|| {
        Some(Cmd::Copy(c.oid.clone()))
    });
    entry(ui, "Copy Message to Clipboard", &|| {
        Some(Cmd::Copy(c.message.clone()))
    });
    crate::custom::commit_submenu(ui, &c.oid, cmds);
}

// ---------------------------------------------------------------- drawing

/// Dims the window below `top` and draws a sheet hanging from it. The content returns
/// `Some` to close the sheet; Esc gives `on_esc`.
pub fn sheet<R>(
    ctx: &egui::Context,
    p: &AppPalette,
    top: f32,
    width: f32,
    title: &str,
    on_esc: Option<R>,
    add: impl FnOnce(&mut Ui) -> Option<R>,
) -> Option<R> {
    let screen = ctx.screen_rect();
    let below = Rect::from_min_max(Pos2::new(screen.left(), top), screen.max);
    egui::Area::new("sheet_shade".into())
        .order(egui::Order::Middle)
        .fixed_pos(below.min)
        .show(ctx, |ui| {
            // Takes every click outside the sheet.
            ui.allocate_response(below.size(), Sense::click_and_drag());
            ui.painter()
                .rect_filled(below, 0.0, Color32::from_black_alpha(125));
        });
    let width = width.min(screen.width() - 32.0);
    let left = screen.center().x - width * 0.5;
    let area = egui::Area::new(egui::Id::new(("sheet", title)))
        .order(egui::Order::Middle)
        .constrain(false)
        .fixed_pos(Pos2::new(left, top + 16.0));
    let mut out = None;
    let shown = area.show(ctx, |ui| {
        egui::Frame::new()
            .fill(p.dialog_bg)
            .inner_margin(8.0)
            .show(ui, |ui| {
                ui.set_width(width - 16.0);
                let size = Vec2::new(width - 16.0, 18.0);
                let (bar, _) = ui.allocate_exact_size(size, Sense::hover());
                ui.painter().rect_filled(bar, 2.0, p.dialog_title);
                ui.painter().text(
                    bar.center(),
                    egui::Align2::CENTER_CENTER,
                    title,
                    fonts::bold(12.0),
                    Color32::WHITE,
                );
                ui.add_space(2.0);
                out = add(ui);
            });
    });
    ctx.move_to_top(shown.response.layer_id);
    if out.is_none() && !ctx.memory(|m| m.any_popup_open()) {
        let esc = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if esc {
            return on_esc;
        }
    }
    out
}

/// A row laid out from the right, as high as a button.
pub fn right_row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let size = Vec2::new(ui.available_width(), 22.0);
    let layout = Layout::right_to_left(Align::Center);
    ui.allocate_ui_with_layout(size, layout, add).inner
}

/// The main button and Cancel at the bottom right. Enter presses the main button.
fn buttons(ui: &mut Ui, ok: &str, enabled: bool) -> Option<bool> {
    let mut out = None;
    ui.add_space(6.0);
    right_row(ui, |ui| {
        let size = Vec2::new(70.0, 21.0);
        if ui.add(egui::Button::new("Cancel").min_size(size)).clicked() {
            out = Some(false);
        }
        let accent = ui.visuals().selection.stroke.color;
        let main = egui::Button::new(RichText::new(ok).font(fonts::bold(12.0)))
            .min_size(size)
            .stroke(egui::Stroke::new(2.0_f32, accent));
        // In a message, Enter starts a new line.
        let pass = ui.ctx().cumulative_pass_nr();
        let typing = ui.data(|d| d.get_temp(egui::Id::new(MULTILINE_FOCUS))) == Some(pass);
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.is_none());
        let enter = enter && !typing;
        if ui.add_enabled(enabled, main).clicked() || (enabled && enter) {
            out = Some(true);
        }
    });
    out
}

/// `buttons`, giving `cmd` when the main one is pressed. `cmd` is `None` while the form is
/// incomplete, which also disables the button.
pub fn finish(ui: &mut Ui, ok: &str, cmd: Option<Cmd>) -> Option<Outcome> {
    match buttons(ui, ok, cmd.is_some())? {
        true => cmd.map(Outcome::Do),
        false => Some(Outcome::Cancel),
    }
}

/// `label: widget` with the labels right-aligned in a column.
fn field<R>(ui: &mut Ui, label: &str, label_w: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal_top(|ui| {
        let size = Vec2::new(label_w, 21.0);
        ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
            ui.set_min_size(size);
            ui.label(label);
        });
        add(ui)
    })
    .inner
}

/// Text field over the rest of the row; takes the focus when the dialog opens.
fn text(ui: &mut Ui, value: &mut String, focus: bool) {
    let resp = ui.add(egui::TextEdit::singleline(value).desired_width(f32::INFINITY));
    if focus {
        resp.request_focus();
    }
}

/// Set to the number of the pass in which a `multiline` field had the focus.
const MULTILINE_FOCUS: &str = "multiline_focus";

/// Text field of several lines. While it has the focus, Enter does not press the main button.
pub fn multiline(ui: &mut Ui, value: &mut String, rows: usize) {
    let edit = egui::TextEdit::multiline(value)
        .desired_rows(rows)
        .desired_width(f32::INFINITY);
    if ui.add(edit).has_focus() {
        let pass = ui.ctx().cumulative_pass_nr();
        ui.data_mut(|d| d.insert_temp(egui::Id::new(MULTILINE_FOCUS), pass));
    }
}

/// Two tabs with icons, as at the top of the Branch and Tag dialogs.
fn tabs(ui: &mut Ui, p: &AppPalette, second: &mut bool, labels: [(Icon, &str, Color32); 2]) {
    ui.add_space(4.0);
    let w = 130.0;
    let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::hover());
    let x0 = row.center().x - w;
    let line = egui::Stroke::new(1.0_f32, p.button_border);
    ui.painter().hline(row.x_range(), row.bottom(), line);
    for (k, (icon, label, color)) in labels.into_iter().enumerate() {
        let active = (k == 1) == *second;
        let min = Pos2::new(x0 + w * k as f32, row.top());
        let rect = Rect::from_min_size(min, Vec2::new(w, 32.5));
        let fill = if active { p.bg_card } else { p.bg_panel };
        let kind = egui::StrokeKind::Inside;
        ui.painter().rect(rect, 0.0, fill, line, kind);
        if active {
            let seam = rect.x_range().shrink(1.0);
            let white = egui::Stroke::new(2.0_f32, fill);
            ui.painter().hline(seam, row.bottom(), white);
        }
        let at = Pos2::new(rect.left() + 20.0, rect.center().y);
        let icon_rect = Rect::from_center_size(at, Vec2::splat(17.0));
        icons::paint(ui.painter(), icon_rect, icon, color);
        ui.painter().text(
            Pos2::new(rect.left() + 36.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(12.0),
            p.text_primary,
        );
        let id = ui.id().with(("tab", k));
        if ui.interact(rect, id, Sense::click()).clicked() {
            *second = k == 1;
        }
    }
    ui.add_space(8.0);
}

fn merge_options(ui: &mut Ui, o: &mut MergeOptions, commit_label: &str) {
    egui::Frame::group(ui.style())
        .inner_margin(6.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label("Options");
            ui.add_enabled_ui(!o.rebase, |ui| {
                ui.checkbox(&mut o.commit, commit_label);
                let log = "Include messages from commits being merged in merge commit";
                ui.checkbox(&mut o.include_log, log);
                let no_ff = "Create a new commit even if fast-forward is possible";
                ui.checkbox(&mut o.no_ff, no_ff);
            });
            let rebase = "Rebase instead of merge (WARNING: make sure you haven't pushed your \
                          changes)";
            ui.checkbox(&mut o.rebase, rebase);
        });
}

/// Draws `dialog`. `fresh` is true on its first frame. Without a repository only Clone works.
pub fn show(
    ctx: &egui::Context,
    p: &AppPalette,
    top: f32,
    dialog: &mut Dialog,
    snap: Option<&RepoSnapshot>,
    fresh: bool,
) -> Option<Outcome> {
    let cancel = Some(Outcome::Cancel);
    if let Dialog::Clone(d) = dialog {
        return sheet(ctx, p, top, 620.0, "Clone", cancel, |ui| {
            clone_ui(ui, d, fresh)
        });
    }
    if let Dialog::Actions(d) = dialog {
        return sheet(ctx, p, top, 640.0, "Custom Actions", cancel, |ui| {
            actions_ui(ui, p, d, fresh)
        });
    }
    let Some(snap) = snap else {
        return cancel;
    };
    match dialog {
        Dialog::Clone(_) | Dialog::Actions(_) => None,
        Dialog::Branch(d) => sheet(ctx, p, top, 600.0, "Branch", cancel, |ui| {
            branch_ui(ui, p, d, snap, fresh)
        }),
        Dialog::Checkout(d) => sheet(ctx, p, top, 560.0, "Checkout", cancel, |ui| {
            let w = 170.0;
            field(ui, "Checkout remote branch:", w, |ui| {
                ui.label(&d.remote_branch)
            });
            field(ui, "New local branch name:", w, |ui| {
                text(ui, &mut d.name, fresh)
            });
            field(ui, "", w, |ui| {
                let label = "Local branch should track remote branch";
                ui.checkbox(&mut d.track, label);
            });
            let name = d.name.trim();
            let cmd = ops::is_valid_branch_name(name).then(|| {
                let exists = snap
                    .branches
                    .iter()
                    .any(|b| b.kind == RefKind::LocalBranch && b.name == name);
                if exists {
                    checkout_local(name)
                } else {
                    let args = ops::checkout_remote_branch(name, &d.remote_branch, d.track);
                    Cmd::git("Checking out", args)
                }
            });
            finish(ui, "OK", cmd)
        }),
        Dialog::Rebase(d) => {
            let screen = ctx.screen_rect();
            // What the sheet needs besides the list.
            let room = (screen.bottom() - top - 330.0).clamp(100.0, 420.0);
            let list_h = d.list_height().min(room);
            let title = "Interactive Rebase";
            sheet(ctx, p, top, 1000.0, title, cancel, |ui| {
                rebase::show(ui, p, d, list_h)
            })
        }
        Dialog::Merge(d) => merge_ui(ctx, p, top, d, snap),
        Dialog::Push(d) => {
            let title = format!("Push : {}", repo_name(snap));
            sheet(ctx, p, top, 800.0, &title, cancel, |ui| {
                push_ui(ui, p, d, snap)
            })
        }
        Dialog::Pull(d) => sheet(ctx, p, top, 700.0, "Pull", cancel, |ui| {
            pull_ui(ui, p, d, snap)
        }),
        Dialog::Fetch(o) => sheet(ctx, p, top, 400.0, "Fetch", cancel, |ui| {
            ui.checkbox(&mut o.all, "Fetch from all remotes");
            let prune = "Prune tracking branches no longer present on remote(s)";
            ui.checkbox(&mut o.prune, prune);
            ui.horizontal(|ui| {
                ui.checkbox(&mut o.tags, "Fetch all tags");
                ui.add_enabled_ui(o.tags, |ui| {
                    ui.checkbox(&mut o.force_tags, "Overwrite Local Tags (--force)");
                });
            });
            let label = if o.all { "Fetching All" } else { "Fetching" };
            finish(ui, "OK", Some(Cmd::git(label, ops::fetch(*o))))
        }),
        Dialog::Stash(o) => sheet(ctx, p, top, 350.0, "Stash Changes?", cancel, |ui| {
            ui.label(
                "This will stash all your current changes and return your working copy to a \
                 clean state. If you like you can enter a message to describe the stash:",
            );
            text(ui, &mut o.message, fresh);
            ui.checkbox(&mut o.staged_only, "Staged files only");
            ui.add_enabled_ui(!o.staged_only, |ui| {
                ui.checkbox(&mut o.keep_index, "Keep staged changes");
                ui.add_enabled_ui(!o.all, |ui| {
                    ui.checkbox(&mut o.untracked, "Untracked files");
                });
                ui.checkbox(&mut o.all, "All (untracked and ignored files too)");
            });
            finish(ui, "OK", Some(Cmd::git("Stashing", ops::stash(o))))
        }),
        Dialog::Patch(d) => sheet(ctx, p, top, 560.0, "Apply Patch", cancel, |ui| {
            patch_ui(ui, d, fresh)
        }),
        Dialog::Tag(d) => sheet(ctx, p, top, 600.0, "Tag", cancel, |ui| {
            tag_ui(ui, p, d, snap, fresh)
        }),
        Dialog::Reset(d) => sheet(ctx, p, top, 560.0, "Reset to commit", cancel, |ui| {
            reset_ui(ui, p, d)
        }),
        Dialog::Rename { old, new } => sheet(ctx, p, top, 460.0, "Rename branch", cancel, |ui| {
            field(ui, "Branch:", 80.0, |ui| ui.label(old.as_str()));
            field(ui, "New name:", 80.0, |ui| text(ui, new, fresh));
            let name = new.trim();
            let cmd = (name != old && ops::is_valid_branch_name(name))
                .then(|| Cmd::git("Renaming branch", ops::rename_branch(old, name)));
            finish(ui, "Rename", cmd)
        }),
        Dialog::Confirm(d) => sheet(ctx, p, top, 480.0, &d.title, cancel, |ui| {
            crate::widgets::scroll(ui, |ui, plain| {
                ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    plain.apply(ui);
                    ui.set_width(ui.available_width());
                    ui.label(&d.text);
                })
            });
            if !d.warning.is_empty() {
                ui.label(RichText::new(&d.warning).color(p.diff_del_fg));
            }
            finish(ui, &d.ok, Some((*d.then).clone()))
        }),
        Dialog::Settings(d) => sheet(ctx, p, top, 720.0, "Repository settings", cancel, |ui| {
            settings_ui(ui, p, d, snap)
        }),
        Dialog::Lfs(d) => sheet(
            ctx,
            p,
            top,
            560.0,
            "Git LFS: Track / Untrack Files",
            cancel,
            |ui| lfs_ui(ui, p, d, fresh),
        ),
        Dialog::Subtree(d) => sheet(ctx, p, top, 680.0, "Subtrees", cancel, |ui| {
            subtree_ui(ui, p, d, fresh)
        }),
        Dialog::Flow(d) => sheet(ctx, p, top, 520.0, "Git-flow", cancel, |ui| {
            flow_ui(ui, d, snap, fresh)
        }),
    }
}

fn repo_name(snap: &RepoSnapshot) -> String {
    crate::home::repo_name(std::path::Path::new(&snap.status.repo_root))
}

fn head_name(snap: &RepoSnapshot) -> &str {
    snap.status
        .head_branch
        .as_deref()
        .unwrap_or("(detached HEAD)")
}

fn branch_ui(
    ui: &mut Ui,
    p: &AppPalette,
    d: &mut BranchDialog,
    snap: &RepoSnapshot,
    fresh: bool,
) -> Option<Outcome> {
    let labels = [
        (Icon::Branch, "New Branch", p.icon_blue),
        (Icon::Discard, "Delete Branches", p.diff_del_fg),
    ];
    tabs(ui, p, &mut d.deleting, labels);
    if !d.deleting {
        let w = 86.0;
        field(ui, "Current Branch:", w, |ui| ui.label(head_name(snap)));
        field(ui, "New Branch:", w, |ui| text(ui, &mut d.name, fresh));
        field(ui, "Commit:", w, |ui| d.commit.ui(ui));
        field(ui, "", w, |ui| {
            ui.checkbox(&mut d.checkout, "Checkout New Branch")
        });
        let name = d.name.trim();
        let cmd = d
            .commit
            .rev()
            .filter(|_| ops::is_valid_branch_name(name))
            .map(|rev| {
                let target = d.commit.specified.then_some(rev.as_str());
                let args = ops::new_branch(name, target, d.checkout);
                Cmd::git("Creating branch", args)
            });
        return finish(ui, "Create Branch", cmd);
    }
    ui.label("Select the branches to delete:");
    egui::Frame::group(ui.style())
        .fill(p.bg_card)
        .show(ui, |ui| {
            crate::widgets::scroll(ui, |ui, plain| {
                ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    plain.apply(ui);
                    ui.set_width(ui.available_width());
                    for b in &snap.branches {
                        if b.is_head || b.name.ends_with("/HEAD") {
                            continue;
                        }
                        let mut on = d.picked.contains(&b.full_name);
                        let kind = match b.kind {
                            RefKind::LocalBranch => "Local",
                            _ => "Remote",
                        };
                        if ui
                            .checkbox(&mut on, format!("{}   ({kind})", b.name))
                            .changed()
                        {
                            if on {
                                d.picked.insert(b.full_name.clone());
                            } else {
                                d.picked.remove(&b.full_name);
                            }
                        }
                    }
                })
            });
        });
    ui.checkbox(&mut d.force, "Force delete regardless of merge status");
    let commands = delete_commands(&d.picked, snap, d.force);
    let cmd = (!commands.is_empty()).then(|| Cmd::git_all("Deleting branches", commands));
    finish(ui, "Delete Branches", cmd)
}

/// One command for the local branches, one per remote branch.
fn delete_commands(
    picked: &BTreeSet<String>,
    snap: &RepoSnapshot,
    force: bool,
) -> Vec<Vec<String>> {
    let names = remote_names(snap);
    let mut local = Vec::new();
    let mut out = Vec::new();
    for b in snap
        .branches
        .iter()
        .filter(|b| picked.contains(&b.full_name))
    {
        if b.kind == RefKind::LocalBranch {
            local.push(b.name.clone());
        } else if let Some((remote, branch)) = ops::split_remote_branch(&b.name, &names) {
            out.push(ops::delete_remote_branch(remote, branch));
        }
    }
    if !local.is_empty() {
        out.insert(0, ops::delete_branches(&local, force));
    }
    out
}

fn merge_ui(
    ctx: &egui::Context,
    p: &AppPalette,
    top: f32,
    d: &mut MergeDialog,
    snap: &RepoSnapshot,
) -> Option<Outcome> {
    let cancel = Some(Outcome::Cancel);
    let commit_label = "Commit merge immediately (if no conflicts)";
    if let Some((label, rev)) = d.target.clone() {
        return sheet(ctx, p, top, 560.0, "Confirm Merge", cancel, |ui| {
            let verb = if d.options.rebase {
                format!("Rebase {} onto {label}?", head_name(snap))
            } else {
                format!("Merge {label} into {}?", head_name(snap))
            };
            ui.label(verb);
            merge_options(ui, &mut d.options, commit_label);
            finish(
                ui,
                "OK",
                Some(Cmd::git("Merging", ops::merge(&rev, d.options))),
            )
        });
    }
    let screen = ctx.screen_rect();
    let title = "Pick a commit to merge into your current branch";
    let width = screen.width() - 32.0;
    sheet(ctx, p, top, width, title, cancel, |ui| {
        let height = (screen.bottom() - top - 240.0).max(120.0);
        let commits: Vec<&CommitEntry> = snap.commits.iter().collect();
        let size = Vec2::new(ui.available_width(), height);
        ui.allocate_ui(size, |ui| {
            let options = LogOptions {
                id: "merge_log",
                graph: true,
                worktree: None,
                head_oid: snap.status.head_oid.as_deref(),
                selected: d.selected.as_ref(),
                show_branches: true,
                show_tags: true,
                scroll_to: None,
                keep_visible: None,
            };
            let event = log_table::show(ui, p, &mut d.columns, &commits, &options, &mut |ui, _| {
                ui.close_menu();
            });
            if let Some(LogEvent::Select(sel)) = event {
                d.selected = Some(sel);
            }
        });
        merge_options(ui, &mut d.options, commit_label);
        let target = d
            .selected
            .as_ref()
            .and_then(LogSel::oid)
            .filter(|oid| snap.status.head_oid.as_deref() != Some(oid))
            .and_then(|oid| snap.commits.iter().find(|c| c.oid == oid));
        let cmd = target.map(|c| {
            let rev = commit_rev(c, snap);
            Cmd::git("Merging", ops::merge(&rev, d.options))
        });
        finish(ui, "OK", cmd)
    })
}

fn remote_combo(ui: &mut Ui, id: &str, remote: &mut String, snap: &RepoSnapshot) -> bool {
    let before = remote.clone();
    crate::widgets::popup_scroll(&ui.ctx().clone(), |plain| {
        egui::ComboBox::from_id_salt(id)
            .icon(crate::widgets::combo_icon)
            .selected_text(remote.as_str())
            .show_ui(ui, |ui| {
                plain.apply(ui);
                for r in &snap.remotes {
                    ui.selectable_value(remote, r.name.clone(), &r.name);
                }
            });
    });
    *remote != before
}

fn remote_url(snap: &RepoSnapshot, remote: &str) -> String {
    snap.remotes
        .iter()
        .find(|r| r.name == remote)
        .map(|r| system::display_url(&r.url))
        .unwrap_or_default()
}

fn push_ui(
    ui: &mut Ui,
    p: &AppPalette,
    d: &mut PushDialog,
    snap: &RepoSnapshot,
) -> Option<Outcome> {
    ui.horizontal(|ui| {
        ui.label("Push to repository:");
        if remote_combo(ui, "push_remote", &mut d.remote, snap) {
            let picked: BTreeSet<String> = d
                .rows
                .iter()
                .filter(|r| r.push)
                .map(|r| r.local.clone())
                .collect();
            d.rows = push_rows(snap, &d.remote, None);
            for r in &mut d.rows {
                r.push = picked.contains(&r.local);
            }
        }
        let url = RichText::new(remote_url(snap, &d.remote)).color(p.text_muted);
        ui.add(egui::Label::new(url).truncate());
    });
    ui.label("Branches to push");
    egui::Frame::group(ui.style())
        .fill(p.bg_card)
        .show(ui, |ui| {
            crate::widgets::scroll(ui, |ui, plain| {
                ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                    plain.apply(ui);
                    ui.set_width(ui.available_width());
                    egui::Grid::new("push_rows")
                        .num_columns(4)
                        .striped(true)
                        .min_col_width(50.0)
                        .show(ui, |ui| {
                            for title in ["Push?", "Local branch", "Remote branch", "Track?"] {
                                ui.label(RichText::new(title).color(p.text_muted));
                            }
                            ui.end_row();
                            for r in &mut d.rows {
                                ui.checkbox(&mut r.push, "");
                                let left = Layout::left_to_right(Align::Center);
                                ui.allocate_ui_with_layout(Vec2::new(270.0, 20.0), left, |ui| {
                                    ui.set_min_width(270.0);
                                    ui.add(egui::Label::new(&r.local).truncate());
                                });
                                let edit = egui::TextEdit::singleline(&mut r.remote_branch);
                                ui.add_sized([300.0, 20.0], edit);
                                ui.checkbox(&mut r.track, "");
                                ui.end_row();
                            }
                        });
                })
            });
            let all = !d.rows.is_empty() && d.rows.iter().all(|r| r.push);
            let mut select_all = all;
            if ui.checkbox(&mut select_all, "Select All").changed() {
                for r in &mut d.rows {
                    r.push = select_all;
                }
            }
        });
    ui.horizontal(|ui| {
        ui.checkbox(&mut d.tags, "Push all tags");
        ui.checkbox(&mut d.force, "Force Push").on_hover_text(
            "Replaces the remote branch (--force-with-lease). Refused if it has commits you \
             have not fetched.",
        );
    });
    if d.force {
        let warning = "Force push rewrites the remote branch for everyone who uses it.";
        ui.label(RichText::new(warning).color(p.diff_del_fg));
    }
    let picked: Vec<PushBranch> = d
        .rows
        .iter()
        .filter(|r| r.push)
        .map(|r| PushBranch {
            local: r.local.clone(),
            remote_branch: r.remote_branch.trim().to_string(),
            track: r.track,
        })
        .collect();
    let valid = picked
        .iter()
        .all(|b| ops::is_valid_branch_name(&b.remote_branch));
    let cmd = (valid && (!picked.is_empty() || d.tags)).then(|| {
        let commands = ops::push(&d.remote, &picked, d.tags, d.force);
        Cmd::git_all("Pushing", commands)
    });
    finish(ui, "Push", cmd)
}

fn pull_ui(
    ui: &mut Ui,
    p: &AppPalette,
    d: &mut PullDialog,
    snap: &RepoSnapshot,
) -> Option<Outcome> {
    let names = remote_names(snap);
    let of_remote = |remote: &str| -> Vec<&str> {
        snap.branches
            .iter()
            .filter(|b| b.kind == RefKind::RemoteBranch && !b.name.ends_with("/HEAD"))
            .filter_map(|b| ops::split_remote_branch(&b.name, &names))
            .filter(|(r, _)| *r == remote)
            .map(|(_, n)| n)
            .collect()
    };
    let w = 130.0;
    field(ui, "Pull from remote:", w, |ui| {
        if remote_combo(ui, "pull_remote", &mut d.remote, snap) {
            let branches = of_remote(&d.remote);
            if !branches.contains(&d.branch.as_str()) {
                d.branch = branches
                    .first()
                    .map(ToString::to_string)
                    .unwrap_or_default();
            }
        }
        let url = RichText::new(remote_url(snap, &d.remote)).color(p.text_muted);
        ui.add(egui::Label::new(url).truncate());
    });
    field(ui, "Remote branch to pull:", w, |ui| {
        crate::widgets::popup_scroll(&ui.ctx().clone(), |plain| {
            egui::ComboBox::from_id_salt("pull_branch")
                .icon(crate::widgets::combo_icon)
                .width(300.0)
                .selected_text(&d.branch)
                .show_ui(ui, |ui| {
                    plain.apply(ui);
                    for name in of_remote(&d.remote) {
                        ui.selectable_value(&mut d.branch, name.to_string(), name);
                    }
                });
        });
    });
    field(ui, "Pull into local branch:", w, |ui| {
        ui.label(head_name(snap))
    });
    merge_options(ui, &mut d.options, "Commit merged changes immediately");
    let cmd = ops::is_valid_branch_name(&d.branch)
        .then(|| Cmd::git("Pulling", ops::pull(&d.remote, &d.branch, d.options)));
    finish(ui, "Pull", cmd)
}

fn tag_ui(
    ui: &mut Ui,
    p: &AppPalette,
    d: &mut TagDialog,
    snap: &RepoSnapshot,
    fresh: bool,
) -> Option<Outcome> {
    let labels = [
        (Icon::Tag, "Add Tag", p.icon_blue),
        (Icon::Tag, "Remove Tag", p.diff_del_fg),
    ];
    tabs(ui, p, &mut d.removing, labels);
    let w = 70.0;
    let has_remote = !snap.remotes.is_empty();
    if d.removing {
        field(ui, "Tag:", w, |ui| {
            crate::widgets::popup_scroll(&ui.ctx().clone(), |plain| {
                egui::ComboBox::from_id_salt("remove_tag")
                    .icon(crate::widgets::combo_icon)
                    .width(300.0)
                    .selected_text(&d.picked)
                    .show_ui(ui, |ui| {
                        plain.apply(ui);
                        for t in &snap.tags {
                            ui.selectable_value(&mut d.picked, t.name.clone(), &t.name);
                        }
                    });
            });
        });
        field(ui, "", w, |ui| {
            ui.add_enabled_ui(has_remote, |ui| {
                ui.checkbox(&mut d.push, "Remove tag from:");
                remote_combo(ui, "tag_remote", &mut d.remote, snap);
            });
        });
        let remote = (d.push && has_remote).then_some(d.remote.as_str());
        let cmd = (!d.picked.is_empty())
            .then(|| Cmd::git_all("Removing tag", ops::delete_tag(&d.picked, remote)));
        return finish(ui, "Remove Tag", cmd);
    }
    field(ui, "Tag Name:", w, |ui| text(ui, &mut d.name, fresh));
    field(ui, "Commit:", w, |ui| d.commit.ui(ui));
    field(ui, "", w, |ui| {
        ui.add_enabled_ui(has_remote, |ui| {
            ui.checkbox(&mut d.push, "Push tag:");
            remote_combo(ui, "tag_remote", &mut d.remote, snap);
        });
    });
    egui::CollapsingHeader::new("Advanced Options").show(ui, |ui| {
        ui.checkbox(&mut d.force, "Move existing tag");
        ui.label("Message (leave empty for a lightweight tag):");
        multiline(ui, &mut d.message, 3);
    });
    let name = d.name.trim();
    let cmd = d
        .commit
        .rev()
        .filter(|_| ops::is_valid_tag_name(name))
        .map(|target| {
            let o = TagOptions {
                name: name.to_string(),
                target,
                message: d.message.clone(),
                force: d.force,
                push_to: (d.push && has_remote).then(|| d.remote.clone()),
            };
            Cmd::git_all("Adding tag", ops::add_tag(&o))
        });
    finish(ui, "Add Tag", cmd)
}

fn reset_ui(ui: &mut Ui, p: &AppPalette, d: &mut ResetDialog) -> Option<Outcome> {
    ui.label(format!("Reset {} to:", d.branch));
    ui.label(RichText::new(&d.summary).font(fonts::bold(12.0)));
    ui.label("Using mode:");
    for (mode, label) in [
        (ResetMode::Soft, "Soft - keep all local changes"),
        (
            ResetMode::Mixed,
            "Mixed - keep working copy but reset index",
        ),
        (ResetMode::Hard, "Hard - discard all working copy changes"),
    ] {
        ui.radio_value(&mut d.mode, mode, label);
    }
    if d.mode == ResetMode::Hard {
        let warning = "Uncommitted changes will be lost and cannot be brought back.";
        ui.label(RichText::new(warning).color(p.diff_del_fg));
    }
    finish(
        ui,
        "OK",
        Some(Cmd::git("Resetting", ops::reset(&d.oid, d.mode))),
    )
}

fn settings_ui(
    ui: &mut Ui,
    p: &AppPalette,
    d: &mut SettingsDialog,
    snap: &RepoSnapshot,
) -> Option<Outcome> {
    let labels = [
        (Icon::Cloud, "Remotes", p.icon_blue),
        (Icon::Settings, "Advanced", p.icon_blue),
    ];
    tabs(ui, p, &mut d.user_tab, labels);
    let plain = |s: &str| !s.trim().is_empty() && !s.trim().starts_with('-');
    if d.user_tab {
        ui.label("User information for this repository:");
        field(ui, "Full Name:", 90.0, |ui| {
            text(ui, &mut d.user_name, false)
        });
        field(ui, "Email address:", 90.0, |ui| {
            text(ui, &mut d.user_email, false)
        });
        if ui.button("Edit Config File…").clicked() {
            return Some(Outcome::Do(Cmd::OpenPath(".git/config".into())));
        }
        let cmd = (plain(&d.user_name) && plain(&d.user_email)).then(|| {
            let set = |key: &str, value: &str| {
                let args = ["config", "--local", key, value.trim()];
                args.map(String::from).to_vec()
            };
            let commands = vec![
                set("user.name", &d.user_name),
                set("user.email", &d.user_email),
            ];
            Cmd::git_all("Saving settings", commands)
        });
        return finish(ui, "OK", cmd);
    }

    if let Some((old, name, url)) = &mut d.edit {
        field(ui, "Remote name:", 90.0, |ui| text(ui, name, false));
        field(ui, "URL / Path:", 90.0, |ui| text(ui, url, false));
        let (name, url) = (name.trim().to_string(), url.trim().to_string());
        let valid = ops::is_valid_branch_name(&name) && plain(&url);
        let cmd = valid.then(|| {
            let git = |args: &[&str]| args.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
            let commands = match old {
                None => vec![git(&["remote", "add", &name, &url])],
                Some(old) => {
                    let mut c = Vec::new();
                    if *old != name {
                        c.push(git(&["remote", "rename", old, &name]));
                    }
                    c.push(git(&["remote", "set-url", &name, &url]));
                    c
                }
            };
            Cmd::git_all("Saving remote", commands)
        });
        return finish(ui, "OK", cmd);
    }
    let mut out = None;
    egui::Frame::group(ui.style())
        .fill(p.bg_card)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if snap.remotes.is_empty() {
                ui.label(RichText::new("No remotes yet.").color(p.text_muted));
            }
            for r in &snap.remotes {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&r.name).font(fonts::bold(12.0)));
                    ui.label(system::display_url(&r.url));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Remove").clicked() {
                            let then = vec!["remote".into(), "remove".into(), r.name.clone()];
                            out = Some(Outcome::Do(Cmd::dialog(Dialog::Confirm(ConfirmDialog {
                                title: "Remove remote?".into(),
                                text: format!(
                                    "Remove the remote '{}' from this repository?",
                                    r.name
                                ),
                                warning:
                                    "Its remote-tracking branches are removed too. The remote \
                                      repository itself is not touched."
                                        .into(),
                                ok: "Remove".into(),
                                then: Box::new(Cmd::git("Removing remote", then)),
                            }))));
                        }
                        if ui.button("Edit").clicked() {
                            d.edit = Some((Some(r.name.clone()), r.name.clone(), r.url.clone()));
                        }
                    });
                });
            }
        });
    ui.horizontal(|ui| {
        if ui.button("Add").clicked() {
            let name = if snap.remotes.is_empty() {
                "origin"
            } else {
                ""
            };
            d.edit = Some((None, name.to_string(), String::new()));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let close = egui::Button::new("Close").min_size(Vec2::new(70.0, 21.0));
            if ui.add(close).clicked() {
                out = Some(Outcome::Cancel);
            }
        });
    });
    out
}

fn flow_ui(ui: &mut Ui, d: &mut FlowDialog, snap: &RepoSnapshot, fresh: bool) -> Option<Outcome> {
    let initialized = FLOW_KEYS[..2].iter().all(|k| d.config.contains_key(*k));
    let w = 150.0;
    if !initialized {
        ui.label("This repository is not set up for git-flow yet.");
        field(ui, "Production branch:", w, |ui| {
            text(ui, &mut d.production, false)
        });
        field(ui, "Development branch:", w, |ui| {
            text(ui, &mut d.development, fresh)
        });
        let (main, develop) = (d.production.trim(), d.development.trim());
        let valid = ops::is_valid_branch_name(main)
            && ops::is_valid_branch_name(develop)
            && main != develop;
        let local = |n: &str| {
            let full = format!("refs/heads/{n}");
            snap.branches.iter().any(|b| b.full_name == full)
        };
        if valid && !local(main) {
            ui.label(format!("There is no local branch '{main}'."));
        }
        let cmd = (valid && local(main)).then(|| {
            let commands = ops::flow_init(main, develop, local(develop));
            Cmd::git_all("Initializing git-flow", commands)
        });
        return finish(ui, "Initialize", cmd);
    }
    let head = head_name(snap);
    if let Some((kind, name)) = d.current(head) {
        ui.label(format!("Current: {kind} '{name}'"));
        let label = format!("Finish this {kind}");
        if ui.button(label).clicked() {
            let args = ops::flow_finish(kind, name);
            return Some(Outcome::Do(Cmd::git("Finishing git-flow branch", args)));
        }
        ui.separator();
    }
    ui.label("Start a new:");
    ui.horizontal(|ui| {
        for kind in ["feature", "release", "hotfix"] {
            ui.radio_value(&mut d.kind, kind, kind);
        }
    });
    let label = if d.kind == "feature" {
        "Name:"
    } else {
        "Version:"
    };
    field(ui, label, w, |ui| text(ui, &mut d.name, fresh));
    let name = d.name.trim();
    let cmd = ops::is_valid_branch_name(name).then(|| {
        let args = ["flow", d.kind, "start", name];
        Cmd::git("Starting git-flow branch", args.map(String::from).to_vec())
    });
    finish(ui, "Start", cmd)
}

fn patch_ui(ui: &mut Ui, d: &mut PatchDialog, fresh: bool) -> Option<Outcome> {
    let w = 80.0;
    field(ui, "Patch File:", w, |ui| {
        if ui.button("Browse").clicked() {
            let dialog = rfd::FileDialog::new().add_filter("Patches", &["patch", "diff", "mbox"]);
            if let Some(file) = dialog.add_filter("All files", &["*"]).pick_file() {
                d.file = file.display().to_string();
            }
        }
        text(ui, &mut d.file, fresh);
    });
    for (k, (target, label)) in [
        (PatchTarget::WorkingCopy, "Change the working copy"),
        (PatchTarget::Index, "Change the working copy and stage"),
        (
            PatchTarget::Commits,
            "Create the commits in the patch (git am)",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        field(ui, if k == 0 { "Apply as:" } else { "" }, w, |ui| {
            ui.radio_value(&mut d.target, target, label);
        });
    }
    field(ui, "", w, |ui| {
        ui.add_enabled_ui(d.target != PatchTarget::Commits, |ui| {
            ui.checkbox(&mut d.reverse, "Undo the patch instead");
        });
    });
    let file = d.file.trim();
    let cmd = std::path::Path::new(file).is_file().then(|| {
        let args = ops::apply_patch(file, d.target, d.reverse);
        Cmd::git("Applying patch", args)
    });
    finish(ui, "Apply", cmd)
}

fn actions_ui(ui: &mut Ui, p: &AppPalette, d: &mut ActionsDialog, fresh: bool) -> Option<Outcome> {
    egui::Frame::group(ui.style())
        .fill(p.bg_card)
        .show(ui, |ui| {
            crate::widgets::scroll(ui, |ui, plain| {
                ScrollArea::vertical()
                    .id_salt("custom_actions_list")
                    .max_height(110.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        plain.apply(ui);
                        ui.set_width(ui.available_width());
                        for (i, a) in d.list.iter().enumerate() {
                            let caption = if a.caption.trim().is_empty() {
                                "(new action)"
                            } else {
                                a.caption.as_str()
                            };
                            if ui.selectable_label(d.sel == i, caption).clicked() {
                                d.sel = i;
                            }
                        }
                    })
            });
        });
    ui.horizontal(|ui| {
        if ui.button("Add").clicked() {
            d.list.push(CustomAction::default());
            d.sel = d.list.len() - 1;
        }
        let some = !d.list.is_empty();
        if ui.add_enabled(some, egui::Button::new("Remove")).clicked() {
            d.list.remove(d.sel);
            d.sel = d.sel.min(d.list.len().saturating_sub(1));
        }
        let up = d.sel > 0 && some;
        if ui.add_enabled(up, egui::Button::new("Move Up")).clicked() {
            d.list.swap(d.sel, d.sel - 1);
            d.sel -= 1;
        }
        let down = d.sel + 1 < d.list.len();
        if ui
            .add_enabled(down, egui::Button::new("Move Down"))
            .clicked()
        {
            d.list.swap(d.sel, d.sel + 1);
            d.sel += 1;
        }
    });
    ui.add_space(6.0);
    let w = 110.0;
    if let Some(a) = d.list.get_mut(d.sel) {
        field(ui, "Menu Caption:", w, |ui| text(ui, &mut a.caption, fresh));
        field(ui, "Script to run:", w, |ui| {
            if ui.button("Browse").clicked()
                && let Some(file) = rfd::FileDialog::new().pick_file()
            {
                a.program = file.display().to_string();
            }
            text(ui, &mut a.program, false);
        });
        field(ui, "Parameters:", w, |ui| text(ui, &mut a.params, false));
        field(ui, "", w, |ui| {
            ui.checkbox(&mut a.window, "Open in a separate window")
        });
        field(ui, "", w, |ui| {
            let hint = "$REPO: repository folder   $SHA: selected commits   $FILE: selected \
                        files\nWithout a separate window the output is shown here, like git's.";
            ui.label(RichText::new(hint).color(p.text_muted).size(11.0))
        });
    }
    let list: Vec<CustomAction> = d.list.iter().filter(|a| a.is_complete()).cloned().collect();
    finish(ui, "OK", Some(Cmd::SetActions(list)))
}

fn subtree_ui(ui: &mut Ui, p: &AppPalette, d: &mut SubtreeDialog, fresh: bool) -> Option<Outcome> {
    let mut picked = None;
    if !d.linked.is_empty() {
        ui.label("Linked subtrees:");
        egui::Frame::group(ui.style())
            .fill(p.bg_card)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                for s in &d.linked {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&s.prefix).strong());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let unlink = format!("Unlinking {}", s.prefix);
                            if ui.button("Unlink").clicked() {
                                picked = Some(Cmd::git(&unlink, s.unlink()));
                            }
                            if ui.button("Push…").clicked() {
                                picked = Some(confirm_subtree_push(s));
                            }
                            if ui.button("Pull").clicked() {
                                let label = format!("Pulling subtree {}", s.prefix);
                                picked = Some(Cmd::git(&label, s.pull()));
                            }
                        });
                    });
                    let from = format!("from {}  ({})", s.url, s.branch);
                    let from = RichText::new(from).color(p.text_muted).size(11.0);
                    ui.add(egui::Label::new(from).truncate());
                }
            });
        ui.add_space(8.0);
    }
    ui.label(RichText::new("Add / Link Subtree").strong());
    let w = 130.0;
    let n = &mut d.new;
    field(ui, "Source Path / URL:", w, |ui| {
        text(ui, &mut n.url, fresh)
    });
    field(ui, "Branch / Commit:", w, |ui| {
        text(ui, &mut n.branch, false)
    });
    field(ui, "Local Relative Path:", w, |ui| {
        text(ui, &mut n.prefix, false)
    });
    field(ui, "", w, |ui| ui.checkbox(&mut n.squash, "Squash commits"));
    field(ui, "", w, |ui| {
        let label = "Link only: the folder is there already, remember where it comes from";
        ui.checkbox(&mut d.link_only, label)
    });
    let taken = d
        .linked
        .iter()
        .any(|s| s.prefix == n.prefix.trim_end_matches('/'));
    let cmd = (n.is_valid() && !taken).then(|| {
        if d.link_only {
            Cmd::git_all("Linking subtree", n.link())
        } else {
            Cmd::git_all("Adding subtree", n.add())
        }
    });
    let ok = if d.link_only { "Link" } else { "Add Subtree" };
    let out = finish(ui, ok, cmd);
    picked.map(Outcome::Do).or(out)
}

/// Pushing a subtree writes to its source: asked first.
fn confirm_subtree_push(s: &ops::Subtree) -> Cmd {
    Cmd::dialog(Dialog::Confirm(ConfirmDialog {
        title: "Push subtree".into(),
        text: format!(
            "Push the commits that changed {} to branch {} of {}?",
            s.prefix, s.branch, s.url
        ),
        warning: String::new(),
        ok: "Push".into(),
        then: Box::new(Cmd::git(&format!("Pushing subtree {}", s.prefix), s.push())),
    }))
}

fn lfs_ui(ui: &mut Ui, p: &AppPalette, d: &mut LfsDialog, fresh: bool) -> Option<Outcome> {
    if d.patterns.is_empty() {
        ui.label("No files are stored in Git LFS yet.");
    } else {
        ui.label("Stored in Git LFS (clear a pattern to stop):");
        egui::Frame::group(ui.style())
            .fill(p.bg_card)
            .show(ui, |ui| {
                crate::widgets::scroll(ui, |ui, plain| {
                    ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                        plain.apply(ui);
                        ui.set_width(ui.available_width());
                        for (pattern, keep) in &mut d.patterns {
                            ui.checkbox(keep, pattern.as_str());
                        }
                    })
                });
            });
    }
    ui.add_space(4.0);
    field(ui, "Track:", 50.0, |ui| text(ui, &mut d.new, fresh));
    let hint = "Patterns separated by spaces, e.g. *.psd assets/video/**. The changes go to \
                .gitattributes: commit it so others get them too.";
    ui.label(RichText::new(hint).color(p.text_muted).size(11.0));
    if d.ready {
        ui.checkbox(&mut d.install, "Set Git LFS up again for this repository");
    } else {
        let label = "Set Git LFS up for this repository (hooks and filters, this repository only)";
        ui.checkbox(&mut d.install, label);
    }
    let cmd = d.commands().map(|all| Cmd::git_all("Git LFS", all));
    finish(ui, "OK", cmd)
}

fn clone_ui(ui: &mut Ui, d: &mut CloneDialog, fresh: bool) -> Option<Outcome> {
    let w = 120.0;
    field(ui, "Source Path / URL:", w, |ui| {
        text(ui, &mut d.url, fresh)
    });
    field(ui, "Destination folder:", w, |ui| {
        if ui.button("Browse").clicked()
            && let Some(dir) = rfd::FileDialog::new().pick_folder()
        {
            d.folder = dir.display().to_string();
        }
        text(ui, &mut d.folder, false);
    });
    if !d.named {
        d.name = name_from_url(&d.url);
    }
    field(ui, "Name:", w, |ui| {
        let edit = egui::TextEdit::singleline(&mut d.name).desired_width(f32::INFINITY);
        if ui.add(edit).changed() {
            d.named = true;
        }
    });
    let name = d.name.trim();
    let simple = !name.is_empty() && !name.contains(['/', '\\', ':']) && name != "..";
    let folder = PathBuf::from(d.folder.trim());
    let dest = folder.join(name);
    let ready = !d.url.trim().is_empty() && simple && folder.is_dir();
    if ready && dest.exists() {
        ui.label("This folder already exists.");
    }
    let cmd = (ready && !dest.exists()).then(|| Cmd::Clone {
        url: d.url.trim().to_string(),
        dest,
    });
    finish(ui, "Clone", cmd)
}

fn name_from_url(url: &str) -> String {
    let url = url.trim().trim_end_matches(['/', '\\']);
    let last = url.rsplit(['/', '\\', ':']).next().unwrap_or_default();
    last.strip_suffix(".git").unwrap_or(last).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::{RemoteInfo, RepoStatus};

    #[test]
    fn lfs_sheet_tracks_untracks_and_sets_up() {
        let mut d = LfsDialog::new(vec!["*.psd".into(), "*.zip".into()], true);
        assert_eq!(d.commands(), None);
        d.patterns[1].1 = false;
        d.new = " *.bin   video/** ".into();
        let all = d.commands().unwrap_or_default();
        assert_eq!(all[0], ["lfs", "track", "--", "*.bin", "video/**"]);
        assert_eq!(all[1], ["lfs", "untrack", "--", "*.zip"]);
        // Not set up yet: the sheet offers it, checked.
        let fresh = LfsDialog::new(Vec::new(), false);
        assert_eq!(
            fresh.commands().unwrap_or_default()[0],
            ["lfs", "install", "--local"]
        );
    }

    fn snap() -> RepoSnapshot {
        let branch = |name: &str, upstream: Option<&str>| RefLabel {
            name: name.into(),
            full_name: format!("refs/heads/{name}"),
            kind: RefKind::LocalBranch,
            target_oid: String::new(),
            is_head: name == "main",
            upstream: upstream.map(str::to_string),
            ahead: 0,
            behind: 0,
        };
        let remote = |name: &str| RemoteInfo {
            name: name.into(),
            url: String::new(),
        };
        RepoSnapshot {
            status: RepoStatus {
                repo_root: "D:/x/demo".into(),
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
                branch("main", Some("fork/trunk")),
                branch("new", None),
                RefLabel {
                    full_name: "refs/remotes/fork/trunk".into(),
                    kind: RefKind::RemoteBranch,
                    ..branch("fork/trunk", None)
                },
            ],
            tags: Vec::new(),
            stashes: Vec::new(),
            commits: Vec::new(),
            has_more_commits: false,
            remotes: vec![remote("origin"), remote("fork")],
            submodules: Vec::new(),
            user_name: String::new(),
            user_email: String::new(),
            worktree_row: None,
            prepared_message: None,
        }
    }

    #[test]
    fn push_starts_from_the_tracked_branch() {
        let d = PushDialog::new(&snap(), None).expect("has remotes");
        assert_eq!(d.remote, "fork");
        assert!(d.rows[0].push && !d.rows[1].push);
        assert_eq!(d.rows[0].remote_branch, "trunk");
        assert!(d.rows[1].track, "a new branch starts tracking");
        // Pushing it elsewhere must not change what it tracks.
        let rows = push_rows(&snap(), "origin", Some("main"));
        assert_eq!(rows[0].remote_branch, "main");
        assert!(!rows[0].track);

        let (commands, name) = push_to_upstream(&snap()).expect("upstream");
        assert_eq!(name, "fork/trunk");
        assert_eq!(
            commands[0],
            ["push", "fork", "refs/heads/main:refs/heads/trunk"]
        );
    }

    #[test]
    fn pull_defaults_to_the_upstream() {
        let d = PullDialog::new(&snap(), None).expect("has remotes");
        assert_eq!((d.remote.as_str(), d.branch.as_str()), ("fork", "trunk"));
    }

    #[test]
    fn deleting_mixes_local_and_remote_branches() {
        let picked = ["refs/heads/new", "refs/remotes/fork/trunk"];
        let picked = picked.iter().map(|s| (*s).to_string()).collect();
        let commands = delete_commands(&picked, &snap(), false);
        assert_eq!(commands[0], ["branch", "-d", "--", "new"]);
        assert_eq!(
            commands[1],
            ["push", "fork", "--delete", "refs/heads/trunk"]
        );
    }

    #[test]
    fn merges_use_short_names_unless_a_tag_has_the_same() {
        let mut s = snap();
        let branch = s.branches[1].clone();
        assert_eq!(ref_rev(&branch, &s), "new");
        s.tags.push(RefLabel {
            full_name: "refs/tags/new".into(),
            kind: RefKind::Tag,
            ..branch.clone()
        });
        assert_eq!(ref_rev(&branch, &s), "refs/heads/new");
    }

    #[test]
    fn typed_revisions_cannot_be_options() {
        assert_eq!(CommitChoice::at("--hard").rev(), None);
        assert_eq!(CommitChoice::at(" abc ").rev().as_deref(), Some("abc"));
        assert_eq!(CommitChoice::default().rev().as_deref(), Some("HEAD"));
    }

    #[test]
    fn clone_folder_comes_from_the_url() {
        assert_eq!(name_from_url("https://h/a/repo.git/"), "repo");
        assert_eq!(name_from_url("git@h:repo.git"), "repo");
        assert_eq!(name_from_url(r"D:\src\thing"), "thing");
    }
}

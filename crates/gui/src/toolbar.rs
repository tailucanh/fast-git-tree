//! The row of large buttons: icon over label, a count on Commit, Pull and Push.

use crate::chrome::open_dialog;
use crate::commands::Cmd;
use crate::icons::{self, Icon};
use crate::theme::AppPalette;
use crate::widgets::count_badge;
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Ui, Vec2};
use git_core::RepoSnapshot;
use std::collections::HashSet;

pub const TOOLBAR_H: f32 = 60.0;
const BUTTON: Vec2 = Vec2::new(55.0, 54.0);

/// Number of files with changes, staged or not.
pub fn changed_files(snap: &RepoSnapshot) -> usize {
    let entries = snap.status.staged.iter().chain(&snap.status.unstaged);
    entries.map(|e| &e.path).collect::<HashSet<_>>().len()
}

fn button(
    ui: &mut Ui,
    p: &AppPalette,
    center_x: f32,
    icon: Icon,
    label: &str,
    count: usize,
    enabled: bool,
) -> bool {
    let top = ui.max_rect().top() + 2.0;
    let rect = Rect::from_min_size(Pos2::new(center_x - BUTTON.x * 0.5, top), BUTTON);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let resp = ui.interact(rect, ui.id().with(label), sense);
    if enabled && resp.hovered() {
        ui.painter().rect_filled(rect, 2.0, p.bg_selected);
    }
    let dim = |c: Color32| if enabled { c } else { c.gamma_multiply(0.35) };
    let blue = !matches!(
        icon,
        Icon::Flow | Icon::Remote | Icon::Terminal | Icon::Explorer | Icon::Settings
    );
    let color = match (icon, blue) {
        (Icon::Discard, _) => p.icon_dark,
        (_, true) => p.icon_blue,
        (_, false) => p.icon_dark,
    };
    let center = Pos2::new(center_x, rect.top() + 20.0);
    let area = Rect::from_center_size(center, Vec2::splat(21.0));
    icons::paint(ui.painter(), area, icon, dim(color));
    if icon == Icon::Discard {
        let dot = center + Vec2::new(7.0, -7.0);
        let red = Color32::from_rgb(0xff, 0x56, 0x30);
        ui.painter().circle_filled(dot, 2.6, dim(red));
    }
    count_badge(ui.painter(), center + Vec2::new(6.0, -15.0), count, p);
    ui.painter().text(
        Pos2::new(center_x, rect.top() + 44.0),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(12.0),
        dim(p.text_primary),
    );
    resp.clicked()
}

/// `snap`: the active repository, once loaded.
pub fn show(ui: &mut Ui, p: &AppPalette, snap: Option<&RepoSnapshot>, cmds: &mut Vec<Cmd>) {
    let rect = ui.max_rect();
    let x0 = rect.left();
    let on = snap.is_some();
    let changes = snap.map_or(0, changed_files);
    let (ahead, behind) = snap.map_or((0, 0), |s| (s.status.ahead, s.status.behind));
    let remote = snap.is_some_and(|s| !s.remotes.is_empty());
    let commits = snap.is_some_and(|s| !s.commits.is_empty());

    if button(ui, p, x0 + 29.0, Icon::Commit, "Commit", changes, on) {
        cmds.push(Cmd::StartCommit);
    }
    for (x, icon, label, count, enabled, dialog) in [
        (110.0, Icon::Pull, "Pull", behind, remote, "pull"),
        (165.0, Icon::Push, "Push", ahead, remote, "push"),
        (220.0, Icon::Fetch, "Fetch", 0, remote, "fetch"),
        (300.0, Icon::Branch, "Branch", 0, commits, "branch"),
        (355.0, Icon::Merge, "Merge", 0, commits, "merge"),
        (
            435.0,
            Icon::Stash,
            "Stash",
            0,
            commits && changes > 0,
            "stash",
        ),
        (570.0, Icon::Tag, "Tag", 0, commits, "tag"),
    ] {
        if button(ui, p, x0 + x, icon, label, count, enabled)
            && let Some(snap) = snap
        {
            cmds.extend(open_dialog(snap, dialog));
        }
    }
    if button(ui, p, x0 + 514.0, Icon::Discard, "Discard", 0, changes > 0) {
        cmds.push(Cmd::Discard);
    }

    // The right group stays clear of the left one on a narrow window.
    let x1 = rect.right().max(x0 + 910.0);
    for (dx, icon, label, enabled, cmd) in [
        (262.0, Icon::Flow, "Git-flow", commits, Cmd::GitFlow),
        (206.0, Icon::Remote, "Remote", remote, Cmd::OpenRemotePage),
        (151.0, Icon::Terminal, "Terminal", true, Cmd::Terminal),
        (
            97.0,
            Icon::Explorer,
            "Explorer",
            true,
            Cmd::OpenPath(String::new()),
        ),
    ] {
        if button(ui, p, x1 - dx, icon, label, 0, enabled) {
            cmds.push(cmd);
        }
    }
    if button(ui, p, x1 - 41.0, Icon::Settings, "Settings", 0, on)
        && let Some(snap) = snap
    {
        cmds.extend(open_dialog(snap, "settings"));
    }
}

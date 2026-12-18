//! The "New tab" page: the list of local repositories, like SourceTree's.
//!
//! Each row shows the repository's branch, ahead/behind and change counts. Those come from a
//! background thread (one `git status` per repository), so a long list of large repositories
//! never blocks the interface; a newer refresh makes the older thread stop early.

use crate::theme::AppPalette;
use crossbeam_channel::{Receiver, unbounded};
use egui::{Align2, FontId, Pos2, Rect, ScrollArea, Sense, Vec2};
use git_core::{FileChangeKind, GitEngine, RepoSummary};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const ROW_H: f32 = 46.0;
/// Summaries older than this are refreshed when the page is shown again.
const STALE_AFTER: Duration = Duration::from_secs(8);

pub enum HomeAction {
    Open(PathBuf),
    Remove(PathBuf),
    /// Pick one folder and add the repository it is in.
    Add,
    /// Pick a folder and add every repository found under it.
    Scan,
}

type SummaryResult = Result<RepoSummary, String>;

#[derive(Default)]
pub struct HomePage {
    pub search: String,
    /// Shown under the toolbar (result of Add / Scan).
    pub message: Option<String>,
    summaries: HashMap<PathBuf, SummaryResult>,
    rx: Option<Receiver<(PathBuf, SummaryResult)>>,
    generation: Arc<AtomicU64>,
    refreshed_at: Option<Instant>,
}

impl HomePage {
    /// Recomputes the summaries of `repos` in the background.
    pub fn refresh(&mut self, repos: &[PathBuf], ctx: &egui::Context) {
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let current = Arc::clone(&self.generation);
        let (tx, rx) = unbounded();
        self.rx = Some(rx);
        self.refreshed_at = Some(Instant::now());
        let repos = repos.to_vec();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("repo-summaries".into())
            .spawn(move || {
                for path in repos {
                    if current.load(Ordering::SeqCst) != generation {
                        return; // superseded
                    }
                    let result = if path.exists() {
                        GitEngine::repo_summary(&path).map_err(|e| e.to_string())
                    } else {
                        Err("folder not found".to_string())
                    };
                    if tx.send((path, result)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            });
        if spawned.is_err() {
            self.message = Some("Could not start the status thread".to_string());
        }
    }

    pub fn refresh_if_stale(&mut self, repos: &[PathBuf], ctx: &egui::Context) {
        if self.refreshed_at.is_none_or(|t| t.elapsed() > STALE_AFTER) {
            self.refresh(repos, ctx);
        }
    }

    fn poll(&mut self) {
        if let Some(rx) = &self.rx {
            while let Ok((path, result)) = rx.try_recv() {
                self.summaries.insert(path, result);
            }
        }
    }

    /// Draws the page. `repos` is the repository list, `open` the repositories open in tabs.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        palette: &AppPalette,
        repos: &[PathBuf],
        open: &[PathBuf],
    ) -> Option<HomeAction> {
        self.poll();
        let mut action = None;
        let width = ui.available_width().min(900.0);
        // A left-aligned column, full height, at most 900 points wide.
        let avail = ui.available_rect_before_wrap();
        let column = Rect::from_min_size(
            avail.min + Vec2::new(24.0, 18.0),
            Vec2::new(width - 48.0, (avail.height() - 18.0).max(0.0)),
        );
        ui.allocate_rect(avail, Sense::hover());
        let mut column_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(column)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        {
            let ui = &mut column_ui;
            {
                ui.label(
                    egui::RichText::new("Local repositories")
                        .size(26.0)
                        .color(palette.text_primary),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.search)
                            .hint_text("Search by name or path")
                            .desired_width((width - 320.0).max(160.0)),
                    );
                    if ui
                        .button("Add…")
                        .on_hover_text("Add a repository folder to the list and open it")
                        .clicked()
                    {
                        action = Some(HomeAction::Add);
                    }
                    if ui
                        .button("Scan folder…")
                        .on_hover_text("Add every git repository found in a folder (3 levels deep)")
                        .clicked()
                    {
                        action = Some(HomeAction::Scan);
                    }
                    if ui.button("Refresh").clicked() {
                        self.refresh(repos, ui.ctx());
                    }
                });
                if let Some(msg) = &self.message {
                    ui.label(egui::RichText::new(msg).small().color(palette.text_muted));
                }
                ui.add_space(6.0);

                let query = self.search.trim().to_lowercase();
                let mut shown: Vec<(&PathBuf, String)> = repos
                    .iter()
                    .map(|p| (p, repo_name(p)))
                    .filter(|(p, name)| {
                        query.is_empty()
                            || name.to_lowercase().contains(&query)
                            || p.display().to_string().to_lowercase().contains(&query)
                    })
                    .collect();
                shown.sort_by_cached_key(|(_, name)| name.to_lowercase());

                if repos.is_empty() {
                    ui.add_space(20.0);
                    ui.label(
                        egui::RichText::new(
                            "No repositories yet. Use Add… for one folder, or Scan folder… to \
                             add every repository in a folder such as D:\\Tool.",
                        )
                        .color(palette.text_muted),
                    );
                    return action;
                }

                crate::widgets::scroll(ui, |ui, plain| {
                    ScrollArea::vertical()
                        .id_salt("home_repos")
                        .auto_shrink([false, false])
                        .show_rows(ui, ROW_H, shown.len(), |ui, range| {
                            plain.apply(ui);
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for (path, name) in &shown[range] {
                                let is_open = open.contains(path);
                                if let Some(a) = self.row(ui, palette, path, name, is_open) {
                                    action = Some(a);
                                }
                            }
                        })
                });
            }
        }
        action
    }

    fn row(
        &self,
        ui: &mut egui::Ui,
        palette: &AppPalette,
        path: &Path,
        name: &str,
        is_open: bool,
    ) -> Option<HomeAction> {
        let mut action = None;
        let (rect, resp) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::click());
        let painter = ui.painter().clone();
        if resp.hovered() {
            painter.rect_filled(rect, 3.0, palette.bg_hover);
        }
        let summary = self.summaries.get(path);
        let missing = matches!(summary, Some(Err(_))) && !path.exists();

        // Round icon with the repository's initial.
        let c = Pos2::new(rect.left() + 22.0, rect.center().y);
        let icon_color = if missing {
            palette.text_muted
        } else {
            palette.accent
        };
        painter.circle_filled(c, 14.0, icon_color);
        let initial: String = name.chars().next().unwrap_or('?').to_uppercase().collect();
        painter.text(
            c,
            Align2::CENTER_CENTER,
            initial,
            FontId::proportional(14.0),
            egui::Color32::WHITE,
        );

        // Line 1: name, open marker, change counts.
        let x0 = rect.left() + 46.0;
        let y1 = rect.top() + 14.0;
        let name_color = if missing {
            palette.text_muted
        } else {
            palette.text_primary
        };
        let name_rect = painter.text(
            Pos2::new(x0, y1),
            Align2::LEFT_CENTER,
            name,
            FontId::proportional(14.0),
            name_color,
        );
        let mut x = name_rect.right() + 8.0;
        if is_open {
            let r = painter.text(
                Pos2::new(x, y1),
                Align2::LEFT_CENTER,
                "open",
                FontId::proportional(11.0),
                palette.accent,
            );
            x = r.right() + 8.0;
        }
        let mut tip = path.display().to_string();
        if let Some(Ok(s)) = summary {
            for (count, kind, what) in [
                (s.changed, FileChangeKind::Modified, "changed"),
                (s.untracked, FileChangeKind::Untracked, "untracked"),
            ] {
                if count > 0 {
                    x = pill(
                        &painter,
                        Pos2::new(x, y1),
                        &count.to_string(),
                        palette.change_badge_color(kind),
                    ) + 6.0;
                    tip.push_str(&format!("\n{count} {what} file(s)"));
                }
            }
        }

        // Line 2: branch, ahead/behind, path.
        let y2 = rect.top() + 33.0;
        let mut x = x0;
        match summary {
            Some(Ok(s)) => {
                let branch = s.branch.as_deref().unwrap_or("detached HEAD");
                x = pill(&painter, Pos2::new(x, y2), branch, palette.branch_local_bg) + 6.0;
                let mut sync = String::new();
                if s.ahead > 0 {
                    sync.push_str(&format!("{}↑ ", s.ahead));
                }
                if s.behind > 0 {
                    sync.push_str(&format!("{}↓", s.behind));
                }
                if !sync.is_empty() {
                    let r = painter.text(
                        Pos2::new(x, y2),
                        Align2::LEFT_CENTER,
                        sync.trim_end(),
                        FontId::proportional(12.0),
                        palette.text_primary,
                    );
                    x = r.right() + 8.0;
                    tip.push_str(&format!("\n{} ahead, {} behind", s.ahead, s.behind));
                }
            }
            Some(Err(e)) => {
                let r = painter.text(
                    Pos2::new(x, y2),
                    Align2::LEFT_CENTER,
                    e,
                    FontId::proportional(12.0),
                    palette.diff_del_fg,
                );
                x = r.right() + 8.0;
            }
            None => {
                let r = painter.text(
                    Pos2::new(x, y2),
                    Align2::LEFT_CENTER,
                    "…",
                    FontId::proportional(12.0),
                    palette.text_muted,
                );
                x = r.right() + 8.0;
            }
        }
        painter.text(
            Pos2::new(x, y2),
            Align2::LEFT_CENTER,
            path.display().to_string(),
            FontId::proportional(12.0),
            palette.text_muted,
        );

        let resp = resp.on_hover_text(tip);
        if resp.clicked() {
            action = Some(HomeAction::Open(path.to_path_buf()));
        }
        resp.context_menu(|ui| {
            if ui.button("Open").clicked() {
                action = Some(HomeAction::Open(path.to_path_buf()));
                ui.close_menu();
            }
            if ui.button("Show in Explorer").clicked() {
                show_in_file_manager(path);
                ui.close_menu();
            }
            if ui.button("Copy path").clicked() {
                ui.ctx().copy_text(path.display().to_string());
                ui.close_menu();
            }
            ui.separator();
            if ui.button("Remove from list").clicked() {
                action = Some(HomeAction::Remove(path.to_path_buf()));
                ui.close_menu();
            }
        });
        action
    }
}

/// A rounded label; returns its right edge.
fn pill(painter: &egui::Painter, left_center: Pos2, text: &str, bg: egui::Color32) -> f32 {
    let galley = painter.layout_no_wrap(
        text.to_string(),
        FontId::proportional(11.0),
        egui::Color32::WHITE,
    );
    let size = galley.size() + Vec2::new(10.0, 2.0);
    let rect = Rect::from_min_size(Pos2::new(left_center.x, left_center.y - size.y * 0.5), size);
    painter.rect_filled(rect, 3.0, bg);
    painter.galley(
        Pos2::new(rect.left() + 5.0, rect.top() + 1.0),
        galley,
        egui::Color32::WHITE,
    );
    rect.right()
}

pub fn repo_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

pub fn show_in_file_manager(path: &Path) {
    #[cfg(windows)]
    let program = "explorer";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(all(unix, not(target_os = "macos")))]
    let program = "xdg-open";
    let _ = std::process::Command::new(program).arg(path).spawn();
}

/// Folders never worth descending into when looking for repositories.
const SKIP_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "build",
    "dist",
    "$RECYCLE.BIN",
    "System Volume Information",
];
/// Bounds of one scan, so picking a whole drive cannot hang the app.
const SCAN_MAX_DIRS: usize = 20_000;
const SCAN_MAX_REPOS: usize = 500;

/// Git work trees under `root` (itself included), at most `max_depth` levels below it. A
/// repository's own subfolders (submodules, vendored clones) are not searched.
pub fn scan_for_repos(root: &Path, max_depth: usize) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut visited = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        visited += 1;
        if visited > SCAN_MAX_DIRS || found.len() >= SCAN_MAX_REPOS {
            break;
        }
        if dir.join(".git").exists() {
            found.push(dir);
            continue;
        }
        if depth >= max_depth {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if kind.is_dir() && !name.starts_with('.') && !SKIP_DIRS.contains(&name.as_ref()) {
                stack.push((entry.path(), depth + 1));
            }
        }
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_finds_repositories_but_not_inside_them_nor_too_deep() {
        let root = std::env::temp_dir().join(format!("fgt-scan-{}", std::process::id()));
        let mk = |p: &str| std::fs::create_dir_all(root.join(p)).unwrap();
        mk("a/.git");
        mk("a/vendor/inner/.git"); // inside a repository: skipped
        mk("group/b/.git");
        mk("group/node_modules/c/.git"); // skipped folder
        mk("x/y/z/deep/.git"); // 4 levels down
        mk("plain/folder");
        let found = scan_for_repos(&root, 3);
        let names: Vec<String> = found
            .iter()
            .map(|p| {
                p.strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(names, ["a", "group/b"]);
    }
}

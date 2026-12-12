use crate::diff_view::{DiffAction, VirtualDiffView};
use crate::graph_painter::{graph_column_width, paint_graph_row};
use crate::theme::{AppPalette, ThemeMode};
use chrono::{DateTime, Local, Utc};
use crossbeam_channel::Receiver;
use egui::{Color32, FontId, RichText, ScrollArea, Vec2};
use git_core::{
    CommitEntry, DiffFile, MutationAction, RefKind, RepoSnapshot, RepoWatcher, RepoWorker,
    WatchEvent, WorkerResponse,
};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_RECENT: usize = 12;
/// Row height of the file lists (virtualized with `show_rows`).
const LIST_ROW_H: f32 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspaceView {
    History,
    WorkingCopy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum WorkingSelection {
    Unstaged(String),
    Staged(String),
}

struct RepoTab {
    title: String,
    repo_path: PathBuf,
    /// Shared, so panels borrow it each frame without copying.
    snapshot: Option<Arc<RepoSnapshot>>,
    commit_limit: usize,
    branch_filter: Option<String>,
    search_query: String,
    active_view: WorkspaceView,
    selected_commit_oid: Option<String>,
    commit_diff_files: Vec<Arc<DiffFile>>,
    /// Commit the diff above belongs to.
    commit_diff_oid: Option<String>,
    selected_commit_file_idx: Option<usize>,
    commit_diff_view: VirtualDiffView,
    working_selection: Option<WorkingSelection>,
    working_diff_files: Vec<Arc<DiffFile>>,
    working_diff_view: VirtualDiffView,
    commit_message: String,
    amend_commit: bool,
    push_on_commit: bool,
    last_snapshot_ms: Option<u128>,
    last_diff_ms: Option<u128>,
    last_error: Option<String>,
    is_loading: bool,
    latest_snap_gen: u64,
    latest_diff_gen: u64,
    /// The watcher fired while this tab was in the background: refresh when it is shown again.
    needs_refresh: bool,
    /// Mutations queued or running for this tab, and how many of them run `git.exe` remotely.
    running_mutations: usize,
    remote_running: usize,
    _watcher: Option<RepoWatcher>,
    watch_rx: Option<Receiver<WatchEvent>>,
}

impl RepoTab {
    fn new(repo_path: PathBuf) -> Self {
        let title = repo_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| repo_path.display().to_string());

        let (watcher, watch_rx) =
            match RepoWatcher::start(repo_path.clone(), Duration::from_millis(220)) {
                Ok((w, rx)) => (Some(w), Some(rx)),
                Err(_) => (None, None),
            };

        Self {
            title,
            repo_path,
            snapshot: None,
            commit_limit: 400,
            branch_filter: None,
            search_query: String::new(),
            active_view: WorkspaceView::History,
            selected_commit_oid: None,
            commit_diff_files: Vec::new(),
            commit_diff_oid: None,
            selected_commit_file_idx: None,
            commit_diff_view: VirtualDiffView::empty("commit_diff"),
            working_selection: None,
            working_diff_files: Vec::new(),
            working_diff_view: VirtualDiffView::empty("working_diff"),
            commit_message: String::new(),
            amend_commit: false,
            push_on_commit: false,
            last_snapshot_ms: None,
            last_diff_ms: None,
            last_error: None,
            is_loading: true,
            latest_snap_gen: 0,
            latest_diff_gen: 0,
            needs_refresh: false,
            running_mutations: 0,
            remote_running: 0,
            _watcher: watcher,
            watch_rx,
        }
    }
}

#[derive(Debug, Clone)]
enum ModalState {
    None,
    NewBranch {
        name: String,
        checkout: bool,
    },
    SaveStash {
        message: String,
        include_untracked: bool,
    },
    ConfirmDiscard {
        file_path: String,
    },
    ConfirmDeleteBranch {
        name: String,
    },
}

pub struct FastGitTreeApp {
    theme_mode: ThemeMode,
    palette: AppPalette,
    worker: RepoWorker,
    tabs: Vec<RepoTab>,
    active_tab: usize,
    modal: ModalState,
    show_activity_log: bool,
    activity_log: VecDeque<String>,
    recent_repos: Vec<PathBuf>,
    /// CPU time of the last frames' UI code, in ms (shown in the top bar).
    ui_times: VecDeque<f32>,
    bench: Option<Bench>,
}

/// `FGT_BENCH=<report file>` (optionally `FGT_BENCH_COMMIT=<oid>`): select that commit, scroll
/// its diff three rows per frame for `BENCH_FRAMES` frames, write frame timings to the file.
struct Bench {
    out: PathBuf,
    commit: Option<String>,
    picked: bool,
    samples: Vec<(f32, f32)>,
    done: bool,
}

const BENCH_FRAMES: usize = 900;

impl FastGitTreeApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        initial_paths: Vec<PathBuf>,
    ) -> std::io::Result<Self> {
        let ctx = cc.egui_ctx.clone();
        let worker = RepoWorker::spawn(move || {
            ctx.request_repaint();
        })?;

        let theme_mode = ThemeMode::Dark;
        let palette = AppPalette::from_mode(theme_mode);
        apply_visuals(&cc.egui_ctx, theme_mode, &palette);

        let mut app = Self {
            theme_mode,
            palette,
            worker,
            tabs: Vec::new(),
            active_tab: 0,
            modal: ModalState::None,
            show_activity_log: false,
            activity_log: VecDeque::with_capacity(200),
            recent_repos: load_recent_repos(),
            ui_times: VecDeque::with_capacity(64),
            bench: std::env::var_os("FGT_BENCH").map(|out| Bench {
                out: PathBuf::from(out),
                commit: std::env::var("FGT_BENCH_COMMIT").ok(),
                picked: false,
                samples: Vec::new(),
                done: false,
            }),
        };

        for p in initial_paths {
            app.open_repo_path(p);
        }

        Ok(app)
    }

    fn log_activity(&mut self, line: impl Into<String>) {
        let now = Local::now().format("%H:%M:%S");
        self.activity_log
            .push_front(format!("[{now}] {}", line.into()));
        while self.activity_log.len() > 200 {
            self.activity_log.pop_back();
        }
    }

    fn open_repo_path(&mut self, path: PathBuf) {
        let canonical = normalize_path(&path);
        if let Some(existing_idx) = self.tabs.iter().position(|t| t.repo_path == canonical) {
            self.activate_tab(existing_idx);
            return;
        }
        let mut tab = RepoTab::new(canonical.clone());
        tab.latest_snap_gen = self.worker.request_snapshot(
            tab.repo_path.clone(),
            tab.commit_limit,
            tab.branch_filter.clone(),
        );
        self.log_activity(format!("Opened repository {}", canonical.display()));
        self.recent_repos.retain(|p| p != &canonical);
        self.recent_repos.insert(0, canonical);
        self.recent_repos.truncate(MAX_RECENT);
        save_recent_repos(&self.recent_repos);
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
    }

    fn activate_tab(&mut self, idx: usize) {
        self.active_tab = idx;
        if self.tabs.get(idx).is_some_and(|t| t.needs_refresh) {
            self.refresh_active_tab();
        }
    }

    fn close_tab(&mut self, idx: usize) {
        let tab = self.tabs.remove(idx);
        self.worker.forget_repo(&tab.repo_path);
        if self.active_tab >= self.tabs.len() && !self.tabs.is_empty() {
            self.active_tab = self.tabs.len() - 1;
        }
    }

    fn refresh_active_tab(&mut self) {
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.is_loading = true;
            tab.needs_refresh = false;
            tab.latest_snap_gen = self.worker.request_snapshot(
                tab.repo_path.clone(),
                tab.commit_limit,
                tab.branch_filter.clone(),
            );
        }
    }

    fn poll_worker_and_watchers(&mut self) {
        while let Ok(resp) = self.worker.rx.try_recv() {
            match resp {
                WorkerResponse::SnapshotLoaded {
                    gen_id,
                    repo_path,
                    elapsed_ms,
                    result,
                } => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.repo_path == repo_path) {
                        if gen_id < tab.latest_snap_gen {
                            continue;
                        }
                        tab.is_loading = false;
                        tab.last_snapshot_ms = Some(elapsed_ms);
                        match result {
                            Ok(snap) => {
                                tab.last_error = None;
                                // Preserve or auto-select first commit / file diff cleanly.
                                let prev_commit = tab.selected_commit_oid.clone();
                                let first_commit = snap.commits.first().map(|c| c.oid.clone());
                                tab.snapshot = Some(Arc::from(snap));

                                if tab.active_view == WorkspaceView::History {
                                    let target_oid = prev_commit
                                        .filter(|oid| {
                                            tab.snapshot.as_ref().is_some_and(|s| {
                                                s.commits.iter().any(|c| &c.oid == oid)
                                            })
                                        })
                                        .or(first_commit);
                                    if let Some(oid) = target_oid
                                        && (tab.selected_commit_oid.as_ref() != Some(&oid)
                                            || tab.commit_diff_files.is_empty())
                                    {
                                        tab.selected_commit_oid = Some(oid.clone());
                                        tab.latest_diff_gen = self
                                            .worker
                                            .request_commit_diff(tab.repo_path.clone(), oid);
                                    }
                                } else if let Some(sel) = tab.working_selection.clone() {
                                    let (file_path, staged) = match sel {
                                        WorkingSelection::Staged(p) => (p, true),
                                        WorkingSelection::Unstaged(p) => (p, false),
                                    };
                                    tab.latest_diff_gen = self.worker.request_working_diff(
                                        tab.repo_path.clone(),
                                        file_path,
                                        staged,
                                    );
                                }
                            }
                            Err(e) => {
                                tab.last_error = Some(e.to_string());
                                self.log_activity(format!("Snapshot error: {e}"));
                            }
                        }
                    }
                }
                WorkerResponse::WorkingDiffLoaded {
                    gen_id,
                    repo_path,
                    elapsed_ms,
                    result,
                    ..
                } => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.repo_path == repo_path) {
                        if gen_id < tab.latest_diff_gen {
                            continue;
                        }
                        tab.last_diff_ms = Some(elapsed_ms);
                        match result {
                            Ok(files) => {
                                let files: Vec<Arc<DiffFile>> =
                                    files.into_iter().map(Arc::new).collect();
                                tab.working_diff_view =
                                    VirtualDiffView::new(files.clone(), None, "working_diff");
                                tab.working_diff_files = files;
                            }
                            Err(e) => {
                                tab.last_error = Some(e.to_string());
                            }
                        }
                    }
                }
                WorkerResponse::CommitDiffLoaded {
                    gen_id,
                    repo_path,
                    commit_oid,
                    only_file,
                    elapsed_ms,
                    result,
                } => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.repo_path == repo_path) {
                        if gen_id < tab.latest_diff_gen {
                            continue;
                        }
                        tab.last_diff_ms = Some(elapsed_ms);
                        match result {
                            Ok(files) => match only_file {
                                // One file the budgeted diff left out: splice it in.
                                Some(path) => {
                                    if tab.commit_diff_oid.as_deref() != Some(commit_oid.as_str()) {
                                        continue;
                                    }
                                    let slot = tab
                                        .commit_diff_files
                                        .iter()
                                        .position(|f| f.display_path == path);
                                    if let (Some(idx), Some(loaded)) =
                                        (slot, files.into_iter().next())
                                    {
                                        tab.commit_diff_files[idx] = Arc::new(loaded);
                                        tab.commit_diff_view = VirtualDiffView::new(
                                            tab.commit_diff_files.clone(),
                                            tab.selected_commit_file_idx,
                                            "commit_diff",
                                        );
                                    }
                                }
                                None => {
                                    let files: Vec<Arc<DiffFile>> =
                                        files.into_iter().map(Arc::new).collect();
                                    tab.selected_commit_file_idx = None;
                                    tab.commit_diff_oid = Some(commit_oid);
                                    tab.commit_diff_view =
                                        VirtualDiffView::new(files.clone(), None, "commit_diff");
                                    tab.commit_diff_files = files;
                                }
                            },
                            Err(e) => {
                                tab.last_error = Some(e.to_string());
                            }
                        }
                    }
                }
                WorkerResponse::MutationFinished {
                    label,
                    repo_path,
                    elapsed_ms,
                    cancelled,
                    output,
                } => {
                    let remote = is_remote_label(&label);
                    let label = label.trim_end_matches(REMOTE_MARK).to_string();
                    let msg = match &output {
                        Ok(out) if out.is_empty() => format!("{label} ok ({elapsed_ms} ms)"),
                        Ok(out) => format!("{label} ({elapsed_ms} ms): {out}"),
                        Err(_) if cancelled => format!("{label} cancelled ({elapsed_ms} ms)"),
                        Err(err) => format!("{label} failed ({elapsed_ms} ms): {err}"),
                    };
                    self.log_activity(msg);

                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.repo_path == repo_path) {
                        tab.running_mutations = tab.running_mutations.saturating_sub(1);
                        if remote {
                            tab.remote_running = tab.remote_running.saturating_sub(1);
                        }
                        match output {
                            Ok(_) => {
                                tab.last_error = None;
                                if label == "Commit" {
                                    tab.commit_message.clear();
                                    tab.amend_commit = false;
                                }
                            }
                            Err(_) if cancelled => {}
                            Err(err) => tab.last_error = Some(err),
                        }
                        // Reload through the read thread: it supersedes any older snapshot
                        // still in flight, so stale data cannot land after this.
                        tab.is_loading = true;
                        tab.latest_snap_gen = self.worker.request_snapshot(
                            tab.repo_path.clone(),
                            tab.commit_limit,
                            tab.branch_filter.clone(),
                        );
                    }
                }
            }
        }

        // Debounced watcher events: refresh only the active tab; background tabs are marked and
        // refreshed when they are shown again.
        for (idx, tab) in self.tabs.iter_mut().enumerate() {
            let Some(rx) = &tab.watch_rx else { continue };
            let mut got_event = false;
            while rx.try_recv().is_ok() {
                got_event = true;
            }
            if !got_event {
                continue;
            }
            if idx == self.active_tab {
                tab.needs_refresh = false;
                tab.latest_snap_gen = self.worker.request_snapshot(
                    tab.repo_path.clone(),
                    tab.commit_limit,
                    tab.branch_filter.clone(),
                );
            } else {
                tab.needs_refresh = true;
            }
        }
    }

    fn dispatch_mutation(&mut self, label: &str, action: MutationAction) {
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.is_loading = true;
            tab.running_mutations += 1;
            // Labels of remote actions are tracked so the counter matches on completion.
            let label = if action.is_remote() {
                tab.remote_running += 1;
                format!("{label}{REMOTE_MARK}")
            } else {
                label.to_string()
            };
            self.worker
                .run_mutation(label, tab.repo_path.clone(), action);
        }
    }
}

impl FastGitTreeApp {
    fn frame_ui(&mut self, ctx: &egui::Context) {
        self.poll_worker_and_watchers();

        // Top Bar: Repository Tabs + Actions Toolbar
        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("FastGitTree")
                        .strong()
                        .size(15.0)
                        .color(self.palette.accent),
                );
                ui.separator();

                let mut close_idx: Option<usize> = None;
                for idx in 0..self.tabs.len() {
                    let selected = idx == self.active_tab;
                    let title = self.tabs[idx].title.clone();
                    let resp = ui.selectable_label(selected, format!("  {title}  "));
                    if resp.clicked() {
                        self.activate_tab(idx);
                    }
                    if ui.small_button("×").clicked() {
                        close_idx = Some(idx);
                    }
                }
                if let Some(ci) = close_idx {
                    self.close_tab(ci);
                }

                if ui.button("+ Open Repo").clicked()
                    && let Some(folder) = rfd::FileDialog::new().pick_folder()
                {
                    self.open_repo_path(folder);
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let theme_btn = if self.theme_mode == ThemeMode::Dark {
                        "☀ Light"
                    } else {
                        "🌙 Dark"
                    };
                    if ui.button(theme_btn).clicked() {
                        self.theme_mode = match self.theme_mode {
                            ThemeMode::Dark => ThemeMode::Light,
                            ThemeMode::Light => ThemeMode::Dark,
                        };
                        self.palette = AppPalette::from_mode(self.theme_mode);
                        apply_visuals(ctx, self.theme_mode, &self.palette);
                    }

                    let log_label = if self.show_activity_log {
                        "Hide Log"
                    } else {
                        "Activity Log"
                    };
                    if ui.button(log_label).clicked() {
                        self.show_activity_log = !self.show_activity_log;
                    }

                    if !self.ui_times.is_empty() {
                        let avg = self.ui_times.iter().sum::<f32>() / self.ui_times.len() as f32;
                        ui.label(
                            RichText::new(format!("UI {avg:.1} ms"))
                                .color(self.palette.text_muted)
                                .small(),
                        )
                        .on_hover_text("CPU time of the interface code per frame (last 60 frames)");
                    }
                    if let Some(tab) = self.tabs.get(self.active_tab) {
                        if tab.is_loading {
                            ui.spinner();
                        }
                        if let Some(ms) = tab.last_snapshot_ms {
                            ui.label(
                                RichText::new(format!("Sync: {ms} ms"))
                                    .color(self.palette.text_muted)
                                    .small(),
                            );
                        }
                    }
                });
            });

            if !self.tabs.is_empty() {
                ui.separator();
                self.render_action_toolbar(ui);
            }
            ui.add_space(4.0);
        });

        // Optional Bottom Activity Log Drawer
        if self.show_activity_log {
            egui::TopBottomPanel::bottom("activity_log")
                .resizable(true)
                .default_height(140.0)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Activity & Git Output").strong());
                        if ui.small_button("Clear").clicked() {
                            self.activity_log.clear();
                        }
                    });
                    ui.separator();
                    ScrollArea::vertical().show(ui, |ui| {
                        for line in &self.activity_log {
                            ui.label(
                                RichText::new(line)
                                    .font(FontId::monospace(11.5))
                                    .color(self.palette.text_muted),
                            );
                        }
                    });
                });
        }

        if self.tabs.is_empty() {
            self.render_welcome_screen(ctx);
            return;
        }

        // Error Banner if any
        if let Some(err) = self
            .tabs
            .get(self.active_tab)
            .and_then(|t| t.last_error.clone())
        {
            egui::TopBottomPanel::bottom("error_banner").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("⚠ {err}")).color(self.palette.diff_del_fg));
                    if ui.small_button("Dismiss").clicked()
                        && let Some(tab) = self.tabs.get_mut(self.active_tab)
                    {
                        tab.last_error = None;
                    }
                });
            });
        }

        // Left Sidebar: Workspace Switcher + Branches + Remotes + Tags + Stashes
        egui::SidePanel::left("left_sidebar")
            .resizable(true)
            .default_width(240.0)
            .min_width(180.0)
            .show(ctx, |ui| {
                self.render_sidebar(ui);
            });

        // Main Center Panel
        egui::CentralPanel::default().show(ctx, |ui| {
            let active_view = self.tabs[self.active_tab].active_view;
            match active_view {
                WorkspaceView::History => self.render_history_view(ui),
                WorkspaceView::WorkingCopy => self.render_working_copy_view(ui),
            }
        });

        self.render_modals(ctx);
    }
}

impl FastGitTreeApp {
    fn render_welcome_screen(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(90.0);
                ui.label(
                    RichText::new("FastGitTree")
                        .size(28.0)
                        .strong()
                        .color(self.palette.accent),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Pure Rust Git Client • In-Memory libgit2 Engine • GPU Virtualized Graph & Diff",
                    )
                    .color(self.palette.text_muted),
                );
                ui.add_space(24.0);
                if ui
                    .add_sized(Vec2::new(220.0, 36.0), egui::Button::new("📂 Open Git Repository..."))
                    .clicked()
                    && let Some(folder) = rfd::FileDialog::new().pick_folder() {
                        self.open_repo_path(folder);
                    }

                ui.add_space(28.0);
                let recent: Vec<PathBuf> = self
                    .recent_repos
                    .iter()
                    .filter(|p| p.exists())
                    .cloned()
                    .collect();
                if !recent.is_empty() {
                    ui.label(RichText::new("Recent repositories").strong());
                    ui.add_space(8.0);
                    for p in recent {
                        if ui.button(format!("  {}  ", p.display())).clicked() {
                            self.open_repo_path(p);
                        }
                    }
                }
            });
        });
    }

    fn render_action_toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("⬇ Fetch").clicked() {
                self.dispatch_mutation(
                    "Fetch",
                    MutationAction::GitCli(vec!["fetch".into(), "--all".into(), "--prune".into()]),
                );
            }
            if ui.button("⏬ Pull").clicked() {
                self.dispatch_mutation("Pull", MutationAction::GitCli(vec!["pull".into()]));
            }
            if ui.button("⏫ Push").clicked() {
                self.dispatch_mutation("Push", MutationAction::GitCli(vec!["push".into()]));
            }
            ui.separator();
            if ui.button("🌿 New Branch").clicked() {
                self.modal = ModalState::NewBranch {
                    name: String::new(),
                    checkout: true,
                };
            }
            if ui.button("📦 Stash").clicked() {
                self.modal = ModalState::SaveStash {
                    message: String::new(),
                    include_untracked: true,
                };
            }
            if ui.button("🔄 Refresh").clicked() {
                self.refresh_active_tab();
            }
            let remote_running = self
                .tabs
                .get(self.active_tab)
                .map_or(0, |t| t.remote_running);
            if remote_running > 0 {
                ui.separator();
                ui.spinner();
                if ui
                    .button("✖ Cancel")
                    .on_hover_text("Stop the running fetch/pull/push and drop queued actions")
                    .clicked()
                {
                    self.worker.cancel_mutations();
                    self.log_activity("Cancel requested");
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(snap) = self
                    .tabs
                    .get(self.active_tab)
                    .and_then(|t| t.snapshot.as_ref())
                {
                    let head_label = snap
                        .status
                        .head_branch
                        .as_deref()
                        .unwrap_or("DETACHED HEAD");
                    let ab = if snap.status.ahead > 0 || snap.status.behind > 0 {
                        format!("  ↑{} ↓{}", snap.status.ahead, snap.status.behind)
                    } else {
                        String::new()
                    };
                    ui.label(
                        RichText::new(format!("HEAD: {head_label}{ab}"))
                            .strong()
                            .color(self.palette.diff_add_fg),
                    );
                    if snap.status.repo_state != "clean" {
                        ui.label(
                            RichText::new(format!("[{}]", snap.status.repo_state.to_uppercase()))
                                .strong()
                                .color(self.palette.diff_del_fg),
                        );
                    }
                }
            });
        });
    }

    fn render_sidebar(&mut self, ui: &mut egui::Ui) {
        let mut action_to_run: Option<(&'static str, MutationAction)> = None;
        let mut branch_filter_change: Option<Option<String>> = None;
        let mut confirm_delete: Option<String> = None;

        ScrollArea::vertical().show(ui, |ui| {
            let tab = &mut self.tabs[self.active_tab];
            let pending_count = tab
                .snapshot
                .as_ref()
                .map(|s| s.status.staged.len() + s.status.unstaged.len())
                .unwrap_or(0);

            ui.label(
                RichText::new("WORKSPACE")
                    .small()
                    .color(self.palette.text_muted),
            );
            ui.add_space(2.0);
            let wc_label = if pending_count > 0 {
                format!("📝 File Status ({pending_count})")
            } else {
                "📝 File Status".to_string()
            };
            if ui
                .selectable_label(tab.active_view == WorkspaceView::WorkingCopy, wc_label)
                .clicked()
            {
                tab.active_view = WorkspaceView::WorkingCopy;
                if tab.working_selection.is_none()
                    && let Some(snap) = &tab.snapshot
                {
                    if let Some(first) = snap.status.unstaged.first() {
                        tab.working_selection =
                            Some(WorkingSelection::Unstaged(first.path.clone()));
                        tab.latest_diff_gen = self.worker.request_working_diff(
                            tab.repo_path.clone(),
                            first.path.clone(),
                            false,
                        );
                    } else if let Some(first) = snap.status.staged.first() {
                        tab.working_selection = Some(WorkingSelection::Staged(first.path.clone()));
                        tab.latest_diff_gen = self.worker.request_working_diff(
                            tab.repo_path.clone(),
                            first.path.clone(),
                            true,
                        );
                    }
                }
            }
            if ui
                .selectable_label(
                    tab.active_view == WorkspaceView::History,
                    "🕒 History / Graph",
                )
                .clicked()
            {
                tab.active_view = WorkspaceView::History;
            }

            ui.separator();

            let Some(snap) = tab.snapshot.clone() else {
                ui.label(RichText::new("Loading repository...").color(self.palette.text_muted));
                return;
            };

            // Local Branches
            egui::CollapsingHeader::new(RichText::new("BRANCHES").small().strong())
                .default_open(true)
                .show(ui, |ui| {
                    if ui
                        .selectable_label(tab.branch_filter.is_none(), "All Branches")
                        .clicked()
                    {
                        branch_filter_change = Some(None);
                    }
                    for b in snap
                        .branches
                        .iter()
                        .filter(|b| b.kind == RefKind::LocalBranch)
                    {
                        ui.horizontal(|ui| {
                            let ab = if b.ahead > 0 || b.behind > 0 {
                                format!(" ↑{} ↓{}", b.ahead, b.behind)
                            } else {
                                String::new()
                            };
                            // The default font has no filled-circle glyph: mark HEAD by style.
                            let text = format!("{}{ab}", b.name);
                            let label = if b.is_head {
                                RichText::new(text).strong().color(self.palette.accent)
                            } else {
                                RichText::new(text)
                            };
                            let is_filtered =
                                tab.branch_filter.as_deref() == Some(b.full_name.as_str());
                            let resp = ui.selectable_label(is_filtered, label);
                            if resp.clicked() {
                                branch_filter_change = Some(Some(b.full_name.clone()));
                            }
                            if resp.double_clicked() && !b.is_head {
                                action_to_run = Some((
                                    "Checkout",
                                    MutationAction::Checkout(b.full_name.clone()),
                                ));
                            }
                            resp.context_menu(|ui| {
                                if !b.is_head && ui.button("Checkout").clicked() {
                                    action_to_run = Some((
                                        "Checkout",
                                        MutationAction::Checkout(b.full_name.clone()),
                                    ));
                                    ui.close_menu();
                                }
                                if ui.button("Filter History").clicked() {
                                    branch_filter_change = Some(Some(b.full_name.clone()));
                                    ui.close_menu();
                                }
                                if !b.is_head && ui.button("Delete Branch…").clicked() {
                                    confirm_delete = Some(b.name.clone());
                                    ui.close_menu();
                                }
                            });
                        });
                    }
                });

            // Remote Branches
            let remote_count = snap
                .branches
                .iter()
                .filter(|b| b.kind == RefKind::RemoteBranch)
                .count();
            egui::CollapsingHeader::new(
                RichText::new(format!("REMOTES ({remote_count})"))
                    .small()
                    .strong(),
            )
            .default_open(false)
            .show(ui, |ui| {
                for b in snap
                    .branches
                    .iter()
                    .filter(|b| b.kind == RefKind::RemoteBranch)
                {
                    let is_filtered = tab.branch_filter.as_deref() == Some(b.full_name.as_str());
                    if ui.selectable_label(is_filtered, &b.name).clicked() {
                        branch_filter_change = Some(Some(b.full_name.clone()));
                    }
                }
            });

            // Tags
            egui::CollapsingHeader::new(
                RichText::new(format!("TAGS ({})", snap.tags.len()))
                    .small()
                    .strong(),
            )
            .default_open(false)
            .show(ui, |ui| {
                for t in &snap.tags {
                    if ui.selectable_label(false, &t.name).clicked() {
                        tab.active_view = WorkspaceView::History;
                        tab.selected_commit_oid = Some(t.target_oid.clone());
                        tab.latest_diff_gen = self
                            .worker
                            .request_commit_diff(tab.repo_path.clone(), t.target_oid.clone());
                    }
                }
            });

            // Stashes
            egui::CollapsingHeader::new(
                RichText::new(format!("STASHES ({})", snap.stashes.len()))
                    .small()
                    .strong(),
            )
            .default_open(!snap.stashes.is_empty())
            .show(ui, |ui| {
                for st in &snap.stashes {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("stash@{{{}}}: {}", st.index, st.message))
                                .small(),
                        );
                    });
                    ui.horizontal(|ui| {
                        if ui.small_button("Apply").clicked() {
                            action_to_run = Some((
                                "Apply Stash",
                                MutationAction::StashApply {
                                    index: st.index,
                                    pop: false,
                                },
                            ));
                        }
                        if ui.small_button("Pop").clicked() {
                            action_to_run = Some((
                                "Pop Stash",
                                MutationAction::StashApply {
                                    index: st.index,
                                    pop: true,
                                },
                            ));
                        }
                        if ui.small_button("Drop").clicked() {
                            action_to_run =
                                Some(("Drop Stash", MutationAction::StashDrop(st.index)));
                        }
                    });
                }
            });
        });

        if let Some(new_filter) = branch_filter_change {
            let tab = &mut self.tabs[self.active_tab];
            tab.branch_filter = new_filter;
            tab.active_view = WorkspaceView::History;
            self.refresh_active_tab();
        }
        if let Some((label, action)) = action_to_run {
            self.dispatch_mutation(label, action);
        }
        if let Some(name) = confirm_delete {
            self.modal = ModalState::ConfirmDeleteBranch { name };
        }
    }

    fn render_history_view(&mut self, ui: &mut egui::Ui) {
        let mut request_more = false;
        let mut clear_filter = false;
        let mut select_commit: Option<String> = None;

        // Top Search & Filter Bar
        {
            let tab = &mut self.tabs[self.active_tab];
            ui.horizontal(|ui| {
                ui.label("🔍");
                ui.add(
                    egui::TextEdit::singleline(&mut tab.search_query)
                        .hint_text("Filter commits by message, author, or SHA...")
                        .desired_width(300.0),
                );
                if !tab.search_query.is_empty() && ui.small_button("×").clicked() {
                    tab.search_query.clear();
                }
                if let Some(bf) = &tab.branch_filter {
                    ui.label(
                        RichText::new(format!("Branch: {bf}"))
                            .color(self.palette.accent)
                            .small(),
                    );
                    if ui.small_button("All").clicked() {
                        clear_filter = true;
                    }
                }
                if let Some(snap) = &tab.snapshot {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if snap.has_more_commits && ui.button("Load +500").clicked() {
                            request_more = true;
                        }
                        ui.label(
                            RichText::new(format!("{} commits loaded", snap.commits.len()))
                                .color(self.palette.text_muted)
                                .small(),
                        );
                    });
                }
            });
            ui.separator();
        }

        if clear_filter {
            self.tabs[self.active_tab].branch_filter = None;
            self.refresh_active_tab();
        }
        if request_more {
            self.tabs[self.active_tab].commit_limit += 500;
            self.refresh_active_tab();
        }

        let tab = &mut self.tabs[self.active_tab];
        let Some(snap) = tab.snapshot.as_ref() else {
            ui.centered_and_justified(|ui| {
                ui.spinner();
            });
            return;
        };

        let query = tab.search_query.trim().to_lowercase();
        let filtered: Vec<&CommitEntry> = if query.is_empty() {
            snap.commits.iter().collect()
        } else {
            snap.commits
                .iter()
                .filter(|c| {
                    c.summary.to_lowercase().contains(&query)
                        || c.author_name.to_lowercase().contains(&query)
                        || c.short_oid.to_lowercase().contains(&query)
                })
                .collect()
        };

        let head_oid = snap.status.head_oid.as_deref();
        let max_lanes = filtered
            .iter()
            .map(|c| c.graph.max_lanes)
            .max()
            .unwrap_or(1);
        let graph_w = graph_column_width(max_lanes);

        let total_h = ui.available_height();
        let graph_area_h = (total_h * 0.56).max(180.0);

        // Top Half: Virtualized Commit Log + GPU Graph
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), graph_area_h),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                let row_h = 26.0;
                ScrollArea::vertical()
                    .id_salt("commit_log_scroll")
                    .auto_shrink([false, false])
                    .show_rows(ui, row_h, filtered.len(), |ui, range| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for idx in range {
                            let c = filtered[idx];
                            let is_sel = tab.selected_commit_oid.as_deref() == Some(c.oid.as_str());
                            let is_head = head_oid == Some(c.oid.as_str());

                            let (rect, resp) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), row_h),
                                egui::Sense::click(),
                            );
                            if is_sel {
                                ui.painter()
                                    .rect_filled(rect, 0.0, self.palette.bg_selected);
                            } else if resp.hovered() {
                                ui.painter().rect_filled(rect, 0.0, self.palette.bg_hover);
                            }

                            if resp.clicked() {
                                select_commit = Some(c.oid.clone());
                            }

                            // Paint Graph column only when no search filter breaks topological continuity.
                            let graph_rect =
                                egui::Rect::from_min_size(rect.min, Vec2::new(graph_w, row_h));
                            if query.is_empty() {
                                paint_graph_row(
                                    ui.painter(),
                                    graph_rect,
                                    &c.graph,
                                    c.parents.len() > 1,
                                    is_head,
                                    &self.palette,
                                );
                            }

                            let text_rect = egui::Rect::from_min_max(
                                egui::pos2(graph_rect.right() + 4.0, rect.top()),
                                rect.max,
                            );
                            ui.scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
                                ui.horizontal_centered(|ui| {
                                    // Ref badges
                                    for r in c.refs.iter().take(3) {
                                        let bg = if r.is_head {
                                            self.palette.head_bg
                                        } else {
                                            match r.kind {
                                                RefKind::LocalBranch => {
                                                    self.palette.branch_local_bg
                                                }
                                                RefKind::RemoteBranch => {
                                                    self.palette.branch_remote_bg
                                                }
                                                RefKind::Tag => self.palette.tag_bg,
                                            }
                                        };
                                        egui::Frame::new()
                                            .fill(bg)
                                            .corner_radius(3.0)
                                            .inner_margin(egui::Margin::symmetric(5, 1))
                                            .show(ui, |ui| {
                                                ui.label(
                                                    RichText::new(&r.name)
                                                        .color(Color32::WHITE)
                                                        .small()
                                                        .strong(),
                                                );
                                            });
                                    }

                                    // Summary
                                    let avail_for_msg = (ui.available_width() - 290.0).max(120.0);
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(avail_for_msg, row_h),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.set_min_width(avail_for_msg);
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&c.summary)
                                                        .color(self.palette.text_primary),
                                                )
                                                .truncate(),
                                            );
                                        },
                                    );

                                    // Right-aligned Author, Date, Short SHA
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.add_space(8.0);
                                            ui.label(
                                                RichText::new(&c.short_oid)
                                                    .font(FontId::monospace(11.5))
                                                    .color(self.palette.text_muted),
                                            );
                                            ui.add_space(10.0);
                                            ui.label(
                                                RichText::new(format_timestamp(c.timestamp))
                                                    .small()
                                                    .color(self.palette.text_muted),
                                            );
                                            ui.add_space(10.0);
                                            ui.add_sized(
                                                Vec2::new(110.0, row_h),
                                                egui::Label::new(
                                                    RichText::new(&c.author_name)
                                                        .small()
                                                        .color(self.palette.text_muted),
                                                )
                                                .truncate(),
                                            );
                                        },
                                    );
                                });
                            });
                        }
                    });
            },
        );

        if let Some(oid) = select_commit {
            let tab = &mut self.tabs[self.active_tab];
            tab.selected_commit_oid = Some(oid.clone());
            tab.latest_diff_gen = self.worker.request_commit_diff(tab.repo_path.clone(), oid);
        }

        ui.separator();

        // Bottom Half: Commit Inspector (Changed Files + Virtualized Diff)
        let tab = &mut self.tabs[self.active_tab];
        let selected_commit = tab
            .selected_commit_oid
            .as_ref()
            .and_then(|oid| {
                tab.snapshot
                    .as_ref()
                    .and_then(|s| s.commits.iter().find(|c| &c.oid == oid))
            })
            .cloned();

        if let Some(commit) = selected_commit {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{} — {}", commit.short_oid, commit.summary))
                        .strong()
                        .color(self.palette.text_primary),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(ms) = tab.last_diff_ms {
                        ui.label(
                            RichText::new(format!("Diff: {ms} ms"))
                                .small()
                                .color(self.palette.text_muted),
                        );
                    }
                    ui.label(
                        RichText::new(format!("{} <{}>", commit.author_name, commit.author_email))
                            .small()
                            .color(self.palette.text_muted),
                    );
                });
            });
            ui.separator();
        }

        let mut load_file: Option<usize> = None;
        two_columns(ui, 320.0, |cols| {
            // Left: Changed files list in commit
            cols[0].label(
                RichText::new(format!("Changed Files ({})", tab.commit_diff_files.len()))
                    .small()
                    .strong(),
            );
            let mut clicked: Option<usize> = None;
            ScrollArea::vertical()
                .id_salt("commit_files_scroll")
                .auto_shrink([false, false])
                .show_rows(
                    &mut cols[0],
                    LIST_ROW_H,
                    tab.commit_diff_files.len(),
                    |ui, range| {
                        for idx in range {
                            let df = &tab.commit_diff_files[idx];
                            let is_sel = tab.selected_commit_file_idx == Some(idx);
                            ui.horizontal(|ui| {
                                ui.set_height(LIST_ROW_H);
                                ui.label(
                                    RichText::new(df.kind.badge())
                                        .color(self.palette.change_badge_color(df.kind))
                                        .font(FontId::monospace(11.5))
                                        .strong(),
                                );
                                let label = if df.omitted {
                                    RichText::new(&df.display_path).italics()
                                } else {
                                    RichText::new(&df.display_path)
                                };
                                if ui.selectable_label(is_sel, label).clicked() {
                                    clicked = Some(idx);
                                }
                            });
                        }
                    },
                );
            if clicked.is_some() && clicked == tab.selected_commit_file_idx {
                // Second click on the selected file: back to the whole commit.
                clicked = None;
                tab.selected_commit_file_idx = None;
                tab.commit_diff_view =
                    VirtualDiffView::new(tab.commit_diff_files.clone(), None, "commit_diff");
            }
            if let Some(idx) = clicked {
                tab.selected_commit_file_idx = Some(idx);
                tab.commit_diff_view =
                    VirtualDiffView::new(tab.commit_diff_files.clone(), Some(idx), "commit_diff");
                load_file = Some(idx);
            }

            // Right: Diff preview
            if let Some(DiffAction::LoadFile(idx)) =
                tab.commit_diff_view.show(&mut cols[1], &self.palette, None)
            {
                load_file = Some(idx);
            }
        });

        // Files left out of a large commit's diff load on demand.
        let tab = &mut self.tabs[self.active_tab];
        if let (Some(idx), Some(oid)) = (load_file, tab.commit_diff_oid.clone())
            && let Some(f) = tab.commit_diff_files.get(idx)
            && f.omitted
        {
            tab.latest_diff_gen = self.worker.request_commit_file_diff(
                tab.repo_path.clone(),
                oid,
                f.display_path.clone(),
            );
        }
    }

    fn render_working_copy_view(&mut self, ui: &mut egui::Ui) {
        let mut pending_mutation: Option<(&'static str, MutationAction)> = None;
        let mut pending_discard: Option<String> = None;

        two_columns(ui, 420.0, |cols| {
            // Left column: Staged + Unstaged + Commit Composer
            let left_ui = &mut cols[0];
            let tab = &mut self.tabs[self.active_tab];
            let Some(snap) = tab.snapshot.clone() else {
                left_ui.spinner();
                return;
            };

            let avail_h = left_ui.available_height();
            let list_h = ((avail_h - 170.0) * 0.5).max(110.0);

            // Staged Files
            left_ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Staged Changes ({})", snap.status.staged.len()))
                        .strong()
                        .color(self.palette.diff_add_fg),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !snap.status.staged.is_empty() && ui.small_button("Unstage All").clicked() {
                        pending_mutation = Some(("Unstage All", MutationAction::UnstageAll));
                    }
                });
            });
            ScrollArea::vertical()
                .id_salt("staged_files_scroll")
                .max_height(list_h)
                .auto_shrink([false, true])
                .show_rows(
                    left_ui,
                    LIST_ROW_H,
                    snap.status.staged.len(),
                    |ui, range| {
                        for entry in &snap.status.staged[range] {
                            let is_sel = matches!(
                                &tab.working_selection,
                                Some(WorkingSelection::Staged(p)) if p == &entry.path
                            );
                            ui.horizontal(|ui| {
                                ui.set_height(LIST_ROW_H);
                                if ui.small_button("−").on_hover_text("Unstage file").clicked() {
                                    pending_mutation = Some((
                                        "Unstage",
                                        MutationAction::UnstageFile(entry.path.clone()),
                                    ));
                                }
                                ui.label(
                                    RichText::new(entry.kind.badge())
                                        .color(self.palette.change_badge_color(entry.kind))
                                        .font(FontId::monospace(11.5))
                                        .strong(),
                                );
                                if ui.selectable_label(is_sel, &entry.path).clicked() {
                                    tab.working_selection =
                                        Some(WorkingSelection::Staged(entry.path.clone()));
                                    tab.latest_diff_gen = self.worker.request_working_diff(
                                        tab.repo_path.clone(),
                                        entry.path.clone(),
                                        true,
                                    );
                                }
                            });
                        }
                    },
                );

            left_ui.separator();

            // Unstaged Files
            left_ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Unstaged Changes ({})", snap.status.unstaged.len()))
                        .strong()
                        .color(self.palette.diff_del_fg),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !snap.status.unstaged.is_empty() && ui.small_button("Stage All").clicked() {
                        pending_mutation = Some(("Stage All", MutationAction::StageAll));
                    }
                });
            });
            ScrollArea::vertical()
                .id_salt("unstaged_files_scroll")
                .max_height(list_h)
                .auto_shrink([false, true])
                .show_rows(
                    left_ui,
                    LIST_ROW_H,
                    snap.status.unstaged.len(),
                    |ui, range| {
                        for entry in &snap.status.unstaged[range] {
                            let is_sel = matches!(
                                &tab.working_selection,
                                Some(WorkingSelection::Unstaged(p)) if p == &entry.path
                            );
                            ui.horizontal(|ui| {
                                ui.set_height(LIST_ROW_H);
                                if ui.small_button("+").on_hover_text("Stage file").clicked() {
                                    pending_mutation = Some((
                                        "Stage",
                                        MutationAction::StageFile(entry.path.clone()),
                                    ));
                                }
                                if ui
                                    .small_button("↺")
                                    .on_hover_text("Discard changes")
                                    .clicked()
                                {
                                    pending_discard = Some(entry.path.clone());
                                }
                                ui.label(
                                    RichText::new(entry.kind.badge())
                                        .color(self.palette.change_badge_color(entry.kind))
                                        .font(FontId::monospace(11.5))
                                        .strong(),
                                );
                                if ui.selectable_label(is_sel, &entry.path).clicked() {
                                    tab.working_selection =
                                        Some(WorkingSelection::Unstaged(entry.path.clone()));
                                    tab.latest_diff_gen = self.worker.request_working_diff(
                                        tab.repo_path.clone(),
                                        entry.path.clone(),
                                        false,
                                    );
                                }
                            });
                        }
                    },
                );

            left_ui.separator();

            // Commit Composer
            left_ui.label(RichText::new("Commit Message").strong());
            let commit_box = left_ui.add(
                egui::TextEdit::multiline(&mut tab.commit_message)
                    .hint_text("Enter commit summary & description (Ctrl+Enter to commit)...")
                    .desired_rows(3)
                    .desired_width(f32::INFINITY),
            );
            let ctrl_enter = commit_box.has_focus()
                && left_ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Enter));

            left_ui.horizontal(|ui| {
                ui.checkbox(&mut tab.amend_commit, "Amend");
                ui.checkbox(&mut tab.push_on_commit, "Push immediately");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let can_commit = !tab.commit_message.trim().is_empty()
                        && (!snap.status.staged.is_empty() || tab.amend_commit);
                    if ui
                        .add_enabled(can_commit, egui::Button::new("✓ Commit"))
                        .clicked()
                        || (ctrl_enter && can_commit)
                    {
                        pending_mutation = Some((
                            "Commit",
                            MutationAction::Commit {
                                message: tab.commit_message.clone(),
                                amend: tab.amend_commit,
                                push_after: tab.push_on_commit,
                            },
                        ));
                    }
                });
            });

            // Right column: Virtualized Diff with Stage/Unstage/Discard Hunk buttons
            let staged_flag = match &tab.working_selection {
                Some(WorkingSelection::Staged(_)) => Some(true),
                Some(WorkingSelection::Unstaged(_)) => Some(false),
                None => None,
            };
            if let Some(diff_act) =
                tab.working_diff_view
                    .show(&mut cols[1], &self.palette, staged_flag)
            {
                match diff_act {
                    DiffAction::Stage(raw_patch) => {
                        pending_mutation = Some((
                            "Stage Hunk",
                            MutationAction::ApplyHunk {
                                raw_patch,
                                stage: true,
                            },
                        ));
                    }
                    DiffAction::Unstage(raw_patch) => {
                        pending_mutation = Some((
                            "Unstage Hunk",
                            MutationAction::ApplyHunk {
                                raw_patch,
                                stage: false,
                            },
                        ));
                    }
                    DiffAction::Discard(raw_patch) => {
                        pending_mutation =
                            Some(("Discard Hunk", MutationAction::DiscardHunk { raw_patch }));
                    }
                    DiffAction::LoadFile(_) => {}
                }
            }
        });

        if let Some(file_path) = pending_discard {
            self.modal = ModalState::ConfirmDiscard { file_path };
        }
        if let Some((label, action)) = pending_mutation {
            self.dispatch_mutation(label, action);
        }
    }

    fn render_modals(&mut self, ctx: &egui::Context) {
        let mut close_modal = false;
        let mut mutation: Option<(&'static str, MutationAction)> = None;

        match &mut self.modal {
            ModalState::None => {}
            ModalState::NewBranch { name, checkout } => {
                egui::Window::new("Create New Branch")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        ui.label("Branch name:");
                        ui.text_edit_singleline(name);
                        ui.checkbox(checkout, "Checkout new branch immediately");
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(!name.trim().is_empty(), egui::Button::new("Create"))
                                .clicked()
                            {
                                mutation = Some((
                                    "Create Branch",
                                    MutationAction::CreateBranch {
                                        name: name.trim().to_string(),
                                        checkout: *checkout,
                                    },
                                ));
                                close_modal = true;
                            }
                            if ui.button("Cancel").clicked() {
                                close_modal = true;
                            }
                        });
                    });
            }
            ModalState::SaveStash {
                message,
                include_untracked,
            } => {
                egui::Window::new("Stash Changes")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        ui.label("Stash message (optional):");
                        ui.text_edit_singleline(message);
                        ui.checkbox(include_untracked, "Include untracked files");
                        ui.horizontal(|ui| {
                            if ui.button("Save Stash").clicked() {
                                let msg = if message.trim().is_empty() {
                                    None
                                } else {
                                    Some(message.trim().to_string())
                                };
                                mutation = Some((
                                    "Save Stash",
                                    MutationAction::StashSave {
                                        message: msg,
                                        include_untracked: *include_untracked,
                                    },
                                ));
                                close_modal = true;
                            }
                            if ui.button("Cancel").clicked() {
                                close_modal = true;
                            }
                        });
                    });
            }
            ModalState::ConfirmDeleteBranch { name } => {
                let branch = name.clone();
                egui::Window::new("Delete Branch")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        ui.label(format!("Delete local branch '{branch}'?"));
                        ui.label(
                            RichText::new(
                                "Commits only on this branch stay reachable only from the reflog.",
                            )
                            .color(self.palette.diff_del_fg)
                            .small(),
                        );
                        ui.horizontal(|ui| {
                            if ui.button("Delete").clicked() {
                                mutation =
                                    Some(("Delete Branch", MutationAction::DeleteBranch(branch)));
                                close_modal = true;
                            }
                            if ui.button("Cancel").clicked() {
                                close_modal = true;
                            }
                        });
                    });
            }
            ModalState::ConfirmDiscard { file_path } => {
                let fp = file_path.clone();
                egui::Window::new("Confirm Discard")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        ui.label(format!("Discard all unstaged changes in '{fp}'?"));
                        ui.label(
                            RichText::new("This action cannot be undone.")
                                .color(self.palette.diff_del_fg)
                                .small(),
                        );
                        ui.horizontal(|ui| {
                            if ui.button("Discard").clicked() {
                                mutation = Some(("Discard", MutationAction::DiscardFile(fp)));
                                close_modal = true;
                            }
                            if ui.button("Cancel").clicked() {
                                close_modal = true;
                            }
                        });
                    });
            }
        }

        if close_modal {
            self.modal = ModalState::None;
        }
        if let Some((label, action)) = mutation {
            self.dispatch_mutation(label, action);
        }
    }
}

fn apply_visuals(ctx: &egui::Context, mode: ThemeMode, palette: &AppPalette) {
    let mut visuals = match mode {
        ThemeMode::Dark => egui::Visuals::dark(),
        ThemeMode::Light => egui::Visuals::light(),
    };
    visuals.panel_fill = palette.bg_panel;
    visuals.window_fill = palette.bg_card;
    visuals.selection.bg_fill = palette.bg_selected;
    visuals.widgets.noninteractive.bg_stroke.color = palette.border;
    // Pin egui's theme to ours: with the default "follow system" preference, egui would draw
    // the system theme's panels under our palette's text colours.
    let theme = match mode {
        ThemeMode::Dark => egui::Theme::Dark,
        ThemeMode::Light => egui::Theme::Light,
    };
    ctx.set_theme(theme);
    ctx.set_visuals_of(theme, visuals);
}

fn format_timestamp(secs: i64) -> String {
    let Some(dt) = DateTime::<Utc>::from_timestamp(secs, 0) else {
        return String::new();
    };
    let local: DateTime<Local> = dt.with_timezone(&Local);
    local.format("%Y-%m-%d %H:%M").to_string()
}

/// Suffix on the label of a remote mutation, so its completion can be matched to the counter.
const REMOTE_MARK: &str = " (remote)";

fn is_remote_label(label: &str) -> bool {
    label.ends_with(REMOTE_MARK)
}

/// Absolute path without the `\\?\` prefix `canonicalize` adds on Windows (shorter to show, and
/// the same key whatever form the user typed).
fn normalize_path(path: &Path) -> PathBuf {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = canonical.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => canonical,
    }
}

fn recent_file() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("FastGitTree").join("recent.txt"))
}

fn load_recent_repos() -> Vec<PathBuf> {
    recent_file()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .map(|text| {
            text.lines()
                .filter(|l| !l.trim().is_empty())
                .take(MAX_RECENT)
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

fn save_recent_repos(list: &[PathBuf]) {
    let Some(file) = recent_file() else { return };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text: String = list.iter().map(|p| format!("{}\n", p.display())).collect();
    let _ = std::fs::write(file, text);
}

impl eframe::App for FastGitTreeApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let t0 = Instant::now();
        self.frame_ui(ctx);
        let ui_ms = t0.elapsed().as_secs_f32() * 1000.0;
        if self.ui_times.len() >= 60 {
            self.ui_times.pop_front();
        }
        self.ui_times.push_back(ui_ms);
        let dt_ms = ctx.input(|i| i.unstable_dt) * 1000.0;
        self.bench_tick(ctx, ui_ms, dt_ms);
    }
}

impl FastGitTreeApp {
    fn bench_tick(&mut self, ctx: &egui::Context, ui_ms: f32, dt_ms: f32) {
        let Some(bench) = self.bench.as_mut() else {
            return;
        };
        if bench.done {
            return;
        }
        ctx.request_repaint();
        let Some(tab) = self.tabs.get_mut(self.active_tab) else {
            return;
        };
        if !bench.picked {
            if let (Some(oid), Some(_)) = (bench.commit.clone(), tab.snapshot.as_ref()) {
                tab.active_view = WorkspaceView::History;
                tab.selected_commit_oid = Some(oid.clone());
                tab.latest_diff_gen = self.worker.request_commit_diff(tab.repo_path.clone(), oid);
                bench.picked = true;
            } else if bench.commit.is_none() {
                bench.picked = true;
            }
            return;
        }
        let rows = tab.commit_diff_view.row_count();
        let target_ready = bench.commit.is_none() || tab.commit_diff_oid == bench.commit;
        if rows < 100 || !target_ready {
            return;
        }
        bench.samples.push((ui_ms, dt_ms));
        let n = bench.samples.len();
        let span = rows as f32 * 18.0;
        tab.commit_diff_view.forced_offset = Some((n as f32 * 54.0) % span.max(1.0));
        if n >= BENCH_FRAMES {
            bench.done = true;
            let report = bench_report(&bench.samples, rows, tab.commit_diff_files.len());
            let _ = std::fs::write(&bench.out, report);
        }
    }
}

fn bench_report(samples: &[(f32, f32)], rows: usize, files: usize) -> String {
    let stats = |mut v: Vec<f32>| {
        v.sort_by(f32::total_cmp);
        let avg = v.iter().sum::<f32>() / v.len().max(1) as f32;
        let p = |q: f32| {
            v.get(((v.len() as f32 - 1.0) * q) as usize)
                .copied()
                .unwrap_or(0.0)
        };
        format!(
            "avg {avg:.2}  p50 {:.2}  p95 {:.2}  p99 {:.2}  max {:.2}",
            p(0.5),
            p(0.95),
            p(0.99),
            p(1.0)
        )
    };
    let ui: Vec<f32> = samples.iter().map(|s| s.0).collect();
    let dt: Vec<f32> = samples.iter().skip(1).map(|s| s.1).collect();
    let janks = dt.iter().filter(|d| **d > 25.0).count();
    format!(
        "frames {}\ndiff rows {rows}, files {files}\nui code ms   {}\nframe dt ms  {}\nframes over 25 ms: {janks}\n",
        samples.len(),
        stats(ui),
        stats(dt),
    )
}

/// A fixed-width left column and a right column taking the rest (unlike `ui.columns`, which
/// splits evenly and leaves the diff half the screen).
fn two_columns<R>(ui: &mut egui::Ui, left_width: f32, add: impl FnOnce(&mut [egui::Ui]) -> R) -> R {
    let avail = ui.available_rect_before_wrap();
    let left_w = left_width.min(avail.width() * 0.5);
    let gap = 8.0;
    let left = egui::Rect::from_min_size(avail.min, Vec2::new(left_w, avail.height()));
    let right = egui::Rect::from_min_max(
        egui::pos2(avail.min.x + left_w + gap, avail.min.y),
        avail.max,
    );
    let layout = egui::Layout::top_down(egui::Align::Min);
    let mut cols = [left, right].map(|rect| {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
        // Long paths must not paint over the neighbouring column.
        child.set_clip_rect(rect.intersect(ui.clip_rect()));
        child
    });
    let result = add(&mut cols);
    let x = avail.min.x + left_w + gap * 0.5;
    ui.painter().vline(
        x,
        avail.y_range(),
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
    ui.allocate_rect(avail, egui::Sense::hover());
    result
}

use crate::diff_view::{DiffAction, VirtualDiffView};
use crate::file_tree::{self, FileItem, ListEvent, ListMode, ListSelection, RowButtons, TreeState};
use crate::graph_painter::{graph_column_width, paint_graph_row};
use crate::home::{self, HomeAction, HomePage};
use crate::layout;
use crate::theme::{AppPalette, ThemeMode};
use chrono::{DateTime, Local, Utc};
use crossbeam_channel::Receiver;
use egui::{Color32, FontId, RichText, ScrollArea, Vec2};
use git_core::{
    CommitEntry, DiffFile, GitEngine, LineMode, MutationAction, RefKind, RepoSnapshot, RepoWatcher,
    RepoWorker, WatchEvent, WorkerResponse,
};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Size cap of the repository list (New tab); it is also the "recent" order.
const MAX_RECENT: usize = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspaceView {
    History,
    WorkingCopy,
}

/// Selected files of the File Status view, all in the staged or all in the unstaged list.
struct WorkingSelection {
    staged: bool,
    sel: ListSelection,
}

impl WorkingSelection {
    fn paths(&self) -> Vec<String> {
        self.sel.paths.iter().cloned().collect()
    }
}

/// Indices of the selected files of a commit, or `None` (whole commit) when none is selected.
fn commit_filter(files: &[Arc<DiffFile>], sel: &ListSelection) -> Option<Vec<usize>> {
    (!sel.is_empty()).then(|| {
        files
            .iter()
            .enumerate()
            .filter(|(_, f)| sel.contains(&f.display_path))
            .map(|(i, _)| i)
            .collect()
    })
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
    /// Selected files of the commit's file list (none: the whole commit is shown).
    commit_sel: ListSelection,
    commit_diff_view: VirtualDiffView,
    working_selection: Option<WorkingSelection>,
    working_diff_files: Vec<Arc<DiffFile>>,
    working_diff_view: VirtualDiffView,
    /// Collapsed folders and cached rows of the three file lists.
    staged_tree: TreeState,
    unstaged_tree: TreeState,
    commit_tree: TreeState,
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
            commit_sel: ListSelection::default(),
            commit_diff_view: VirtualDiffView::empty("commit_diff"),
            working_selection: None,
            working_diff_files: Vec::new(),
            working_diff_view: VirtualDiffView::empty("working_diff"),
            staged_tree: TreeState::default(),
            unstaged_tree: TreeState::default(),
            commit_tree: TreeState::default(),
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
        file_paths: Vec<String>,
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
    /// Flat or tree file lists (all lists, all tabs).
    list_mode: ListMode,
    /// The "New tab" page: open as a tab, and whether it is the tab shown. With no repository
    /// tab open it is always shown.
    home: HomePage,
    home_open: bool,
    home_active: bool,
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
        crate::fonts::install(&cc.egui_ctx);
        apply_visuals(&cc.egui_ctx, theme_mode, &palette);

        let mut app = Self {
            theme_mode,
            palette,
            worker,
            tabs: Vec::new(),
            active_tab: 0,
            list_mode: ListMode::default(),
            home: HomePage::default(),
            home_open: false,
            home_active: false,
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

        if initial_paths.is_empty() {
            // Reopen the tabs of the last session; only the active one loads now.
            let (paths, active) = load_session();
            let active = active.min(paths.len().saturating_sub(1));
            for (i, p) in paths.into_iter().enumerate() {
                if p.exists() {
                    app.add_tab(p, i == active);
                }
            }
            app.active_tab = active.min(app.tabs.len().saturating_sub(1));
        } else {
            for p in initial_paths {
                app.open_repo_path(p);
            }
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

    /// Opens `path` in a tab (or switches to its tab). Opening from the New tab page
    /// replaces that page, as in SourceTree.
    fn open_repo_path(&mut self, path: PathBuf) {
        let canonical = normalize_path(&path);
        if self.home_active {
            self.home_open = false;
            self.home_active = false;
        }
        if let Some(existing_idx) = self.tabs.iter().position(|t| t.repo_path == canonical) {
            self.activate_tab(existing_idx);
            return;
        }
        self.add_tab(canonical, true);
        self.active_tab = self.tabs.len() - 1;
        save_session(&self.tabs, self.active_tab);
    }

    /// Adds a tab; `load_now = false` defers its first snapshot until it is activated.
    fn add_tab(&mut self, canonical: PathBuf, load_now: bool) {
        let mut tab = RepoTab::new(canonical.clone());
        if load_now {
            tab.latest_snap_gen = self.worker.request_snapshot(
                tab.repo_path.clone(),
                tab.commit_limit,
                tab.branch_filter.clone(),
            );
        } else {
            tab.needs_refresh = true;
        }
        self.log_activity(format!("Opened repository {}", canonical.display()));
        self.remember_repo(canonical);
        self.tabs.push(tab);
    }

    /// Puts `path` first in the repository list.
    fn remember_repo(&mut self, path: PathBuf) {
        self.recent_repos.retain(|p| p != &path);
        self.recent_repos.insert(0, path);
        self.recent_repos.truncate(MAX_RECENT);
        save_recent_repos(&self.recent_repos);
    }

    fn activate_tab(&mut self, idx: usize) {
        self.active_tab = idx;
        self.home_active = false;
        if self.tabs.get(idx).is_some_and(|t| t.needs_refresh) {
            self.refresh_active_tab();
        }
        save_session(&self.tabs, self.active_tab);
    }

    fn close_tab(&mut self, idx: usize) {
        let tab = self.tabs.remove(idx);
        self.worker.forget_repo(&tab.repo_path);
        if self.active_tab >= self.tabs.len() && !self.tabs.is_empty() {
            self.active_tab = self.tabs.len() - 1;
        }
        if self.tabs.is_empty() {
            self.home_active = false;
            self.home_open = false;
        } else if !self.home_active {
            // Show the neighbour tab with its data up to date.
            self.activate_tab(self.active_tab);
        }
        save_session(&self.tabs, self.active_tab);
    }

    /// Opens (or switches to) the New tab page.
    fn open_home(&mut self, ctx: &egui::Context) {
        self.home_open = true;
        self.home_active = true;
        self.home.search.clear();
        self.home.refresh_if_stale(&self.recent_repos, ctx);
    }

    /// Whether the New tab page is what the central area shows.
    fn showing_home(&self) -> bool {
        self.tabs.is_empty() || self.home_active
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
                                } else if let Some(ws) = tab.working_selection.as_mut()
                                    && let Some(snap) = tab.snapshot.as_ref()
                                {
                                    // Keep the selected files that are still in their list.
                                    let list = if ws.staged {
                                        &snap.status.staged
                                    } else {
                                        &snap.status.unstaged
                                    };
                                    ws.sel.retain_in(list.iter().map(|e| e.path.as_str()));
                                    if ws.sel.is_empty() {
                                        tab.working_selection = None;
                                        tab.working_diff_files.clear();
                                        tab.working_diff_view =
                                            VirtualDiffView::empty("working_diff");
                                    } else {
                                        let (paths, staged) = (ws.paths(), ws.staged);
                                        tab.latest_diff_gen = self.worker.request_working_diff(
                                            tab.repo_path.clone(),
                                            paths,
                                            staged,
                                        );
                                    }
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
                                        let only =
                                            commit_filter(&tab.commit_diff_files, &tab.commit_sel);
                                        tab.commit_diff_view = VirtualDiffView::new(
                                            tab.commit_diff_files.clone(),
                                            only.as_deref(),
                                            "commit_diff",
                                        );
                                    }
                                }
                                None => {
                                    let files: Vec<Arc<DiffFile>> =
                                        files.into_iter().map(Arc::new).collect();
                                    tab.commit_sel = ListSelection::default();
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
                let showing_home = self.showing_home();
                for idx in 0..self.tabs.len() {
                    let selected = idx == self.active_tab && !showing_home;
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

                if self.home_open || self.tabs.is_empty() {
                    if ui.selectable_label(showing_home, "  New tab  ").clicked() {
                        self.open_home(ctx);
                    }
                    if !self.tabs.is_empty() && ui.small_button("×").clicked() {
                        self.home_open = false;
                        self.home_active = false;
                        self.activate_tab(self.active_tab);
                    }
                }
                if ui
                    .button("+")
                    .on_hover_text("New tab: pick a repository (Ctrl+T)")
                    .clicked()
                    || ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::T))
                {
                    self.open_home(ctx);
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

            if !self.showing_home() {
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

        if self.showing_home() {
            self.render_home(ctx);
            self.render_modals(ctx);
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
    fn render_home(&mut self, ctx: &egui::Context) {
        if self.tabs.is_empty() {
            self.home.refresh_if_stale(&self.recent_repos, ctx);
        }
        let open: Vec<PathBuf> = self.tabs.iter().map(|t| t.repo_path.clone()).collect();
        let mut action = None;
        egui::CentralPanel::default().show(ctx, |ui| {
            action = self.home.show(ui, &self.palette, &self.recent_repos, &open);
        });
        match action {
            Some(HomeAction::Open(path)) => self.open_repo_path(path),
            Some(HomeAction::Remove(path)) => {
                self.recent_repos.retain(|p| p != &path);
                save_recent_repos(&self.recent_repos);
            }
            Some(HomeAction::Add) => {
                if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                    match GitEngine::work_tree_root(&folder) {
                        Some(root) => {
                            self.home.message = None;
                            self.open_repo_path(root);
                        }
                        None => {
                            self.home.message = Some(format!(
                                "{} is not inside a git repository.",
                                folder.display()
                            ));
                        }
                    }
                }
            }
            Some(HomeAction::Scan) => {
                if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                    let found = home::scan_for_repos(&folder, 3);
                    let before = self.recent_repos.len();
                    for repo in &found {
                        let repo = normalize_path(repo);
                        if !self.recent_repos.contains(&repo) {
                            self.recent_repos.push(repo);
                        }
                    }
                    self.recent_repos.truncate(MAX_RECENT);
                    save_recent_repos(&self.recent_repos);
                    let added = self.recent_repos.len().saturating_sub(before);
                    self.home.message = Some(format!(
                        "Found {} repositories in {}, {added} new.",
                        found.len(),
                        folder.display()
                    ));
                    self.home.refresh(&self.recent_repos, ctx);
                }
            }
            None => {}
        }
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
                    let first = match (snap.status.unstaged.first(), snap.status.staged.first()) {
                        (Some(e), _) => Some((e, false)),
                        (None, Some(e)) => Some((e, true)),
                        (None, None) => None,
                    };
                    if let Some((entry, staged)) = first {
                        tab.working_selection = Some(WorkingSelection {
                            staged,
                            sel: ListSelection::single(entry.path.clone()),
                        });
                        tab.latest_diff_gen = self.worker.request_working_diff(
                            tab.repo_path.clone(),
                            vec![entry.path.clone()],
                            staged,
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
        let select_commit: Option<String> = None;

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
        let mut select_commit: Option<String> = select_commit;
        let palette = self.palette.clone();
        let list_mode = self.list_mode;
        let mut load_file: Option<usize> = None;
        let mut new_mode: Option<ListMode> = None;

        // Commit log on top, commit inspector below; the split between them can be dragged.
        layout::rows(ui, "history", total_h * 0.56, 120.0, 160.0, |ui, bottom| {
            let row_h = 26.0;
            // Rows are painted under one click-sensing rect each: labels must not be
            // selectable, or the text would take the click away from the row.
            ui.style_mut().interaction.selectable_labels = false;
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
                                            RefKind::LocalBranch => self.palette.branch_local_bg,
                                            RefKind::RemoteBranch => self.palette.branch_remote_bg,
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
            if let Some(oid) = select_commit.take() {
                tab.selected_commit_oid = Some(oid.clone());
                tab.latest_diff_gen = self.worker.request_commit_diff(tab.repo_path.clone(), oid);
            }

            let ui = bottom;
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
                            .color(palette.text_primary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(ms) = tab.last_diff_ms {
                            ui.label(
                                RichText::new(format!("Diff: {ms} ms"))
                                    .small()
                                    .color(palette.text_muted),
                            );
                        }
                        ui.label(
                            RichText::new(format!(
                                "{} <{}>",
                                commit.author_name, commit.author_email
                            ))
                            .small()
                            .color(palette.text_muted),
                        );
                    });
                });
                ui.separator();
            }

            layout::columns(ui, "commit_files", 320.0, |left, right| {
                // Left: files changed by the commit
                left.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Changed Files ({})", tab.commit_diff_files.len()))
                            .small()
                            .strong(),
                    );
                    if let Some(m) = list_mode_picker(ui, list_mode) {
                        new_mode = Some(m);
                    }
                });
                let items: Vec<FileItem<'_>> = tab
                    .commit_diff_files
                    .iter()
                    .map(|f| FileItem {
                        path: &f.display_path,
                        kind: f.kind,
                        dim: f.omitted,
                    })
                    .collect();
                let key = tab.commit_diff_files.as_ptr() as usize;
                let event = file_tree::show_list(
                    left,
                    "commit_files_scroll",
                    &palette,
                    list_mode,
                    &mut tab.commit_tree,
                    key,
                    &items,
                    Some(&tab.commit_sel),
                    RowButtons::None,
                );
                drop(items);
                if let Some(ListEvent::Selection(mut sel)) = event {
                    if sel == tab.commit_sel && sel.paths.len() == 1 {
                        // Click on the only selected file again: back to the whole commit.
                        sel = ListSelection::default();
                    }
                    tab.commit_sel = sel;
                    let only = commit_filter(&tab.commit_diff_files, &tab.commit_sel);
                    // A single file the large-commit budget left out loads right away.
                    if let Some([idx]) = only.as_deref() {
                        load_file = Some(*idx);
                    }
                    tab.commit_diff_view = VirtualDiffView::new(
                        tab.commit_diff_files.clone(),
                        only.as_deref(),
                        "commit_diff",
                    );
                }

                // Right: diff preview
                if let Some(DiffAction::LoadFile(idx)) =
                    tab.commit_diff_view.show(right, &palette, None)
                {
                    load_file = Some(idx);
                }
            });
        });
        if let Some(m) = new_mode {
            self.list_mode = m;
        }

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
        let mut pending_discard: Option<Vec<String>> = None;
        let mut new_mode: Option<ListMode> = None;
        let list_mode = self.list_mode;
        let palette = self.palette.clone();

        layout::columns(ui, "working_copy", 420.0, |left_ui, right_ui| {
            let tab = &mut self.tabs[self.active_tab];
            let Some(snap) = tab.snapshot.clone() else {
                left_ui.spinner();
                return;
            };
            let worker = &self.worker;
            let lists_h = (left_ui.available_height() - 150.0).max(120.0);

            // File lists on top, commit composer below; both splits can be dragged.
            layout::rows(
                left_ui,
                "lists_composer",
                lists_h,
                120.0,
                110.0,
                |lists, composer| {
                    let half = lists.available_height() * 0.4;
                    let selected_paths = |staged: bool| {
                        tab.working_selection
                            .as_ref()
                            .filter(|w| w.staged == staged)
                            .map(WorkingSelection::paths)
                            .unwrap_or_default()
                    };
                    let staged_sel = selected_paths(true);
                    let unstaged_sel = selected_paths(false);
                    layout::rows(lists, "staged_unstaged", half, 56.0, 56.0, |top, bottom| {
                        // Staged files
                        top.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "Staged Changes ({})",
                                    snap.status.staged.len()
                                ))
                                .strong()
                                .color(palette.diff_add_fg),
                            );
                            if let Some(m) = list_mode_picker(ui, list_mode) {
                                new_mode = Some(m);
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if let Some(action) =
                                        selected_button(ui, "Unstage Selected", &staged_sel, false)
                                    {
                                        pending_mutation = Some(("Unstage", action));
                                    }
                                    if !snap.status.staged.is_empty()
                                        && ui.small_button("Unstage All").clicked()
                                    {
                                        pending_mutation =
                                            Some(("Unstage All", MutationAction::UnstageAll));
                                    }
                                },
                            );
                        });
                        let staged = &snap.status.staged;
                        let items = status_items(staged);
                        let selected = tab
                            .working_selection
                            .as_ref()
                            .filter(|w| w.staged)
                            .map(|w| &w.sel);
                        let key = Arc::as_ptr(&snap) as usize;
                        match file_tree::show_list(
                            top,
                            "staged_files_scroll",
                            &palette,
                            list_mode,
                            &mut tab.staged_tree,
                            key,
                            &items,
                            selected,
                            RowButtons::Unstage,
                        ) {
                            Some(ListEvent::Selection(sel)) => {
                                select_working(tab, worker, true, sel);
                            }
                            Some(ListEvent::Primary(idxs)) => {
                                let mut paths: Vec<String> =
                                    idxs.iter().map(|&i| staged[i].path.clone()).collect();
                                pending_mutation = Some(if paths.len() == 1 {
                                    ("Unstage", MutationAction::UnstageFile(paths.remove(0)))
                                } else {
                                    ("Unstage", MutationAction::UnstagePaths(paths))
                                });
                            }
                            Some(ListEvent::Discard(_)) | None => {}
                        }

                        // Unstaged files
                        bottom.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "Unstaged Changes ({})",
                                    snap.status.unstaged.len()
                                ))
                                .strong()
                                .color(palette.diff_del_fg),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if let Some(action) =
                                        selected_button(ui, "Stage Selected", &unstaged_sel, true)
                                    {
                                        pending_mutation = Some(("Stage", action));
                                    }
                                    if !snap.status.unstaged.is_empty()
                                        && ui.small_button("Stage All").clicked()
                                    {
                                        pending_mutation =
                                            Some(("Stage All", MutationAction::StageAll));
                                    }
                                },
                            );
                        });
                        let unstaged = &snap.status.unstaged;
                        let items = status_items(unstaged);
                        let selected = tab
                            .working_selection
                            .as_ref()
                            .filter(|w| !w.staged)
                            .map(|w| &w.sel);
                        match file_tree::show_list(
                            bottom,
                            "unstaged_files_scroll",
                            &palette,
                            list_mode,
                            &mut tab.unstaged_tree,
                            key,
                            &items,
                            selected,
                            RowButtons::StageDiscard,
                        ) {
                            Some(ListEvent::Selection(sel)) => {
                                select_working(tab, worker, false, sel);
                            }
                            Some(ListEvent::Primary(idxs)) => {
                                let mut paths: Vec<String> =
                                    idxs.iter().map(|&i| unstaged[i].path.clone()).collect();
                                pending_mutation = Some(if paths.len() == 1 {
                                    ("Stage", MutationAction::StageFile(paths.remove(0)))
                                } else {
                                    ("Stage", MutationAction::StagePaths(paths))
                                });
                            }
                            Some(ListEvent::Discard(idxs)) => {
                                pending_discard =
                                    Some(idxs.iter().map(|&i| unstaged[i].path.clone()).collect());
                            }
                            None => {}
                        }
                    });

                    // Commit composer
                    let ui = composer;
                    ui.label(RichText::new("Commit Message").strong());
                    let rows = ((ui.available_height() - 40.0) / 18.0).floor().max(2.0) as usize;
                    let commit_box = ui.add(
                        egui::TextEdit::multiline(&mut tab.commit_message)
                            .hint_text(
                                "Enter commit summary & description (Ctrl+Enter to commit)...",
                            )
                            .desired_rows(rows)
                            .desired_width(f32::INFINITY),
                    );
                    let ctrl_enter = commit_box.has_focus()
                        && ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Enter));

                    ui.horizontal(|ui| {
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
                },
            );

            // Right column: Virtualized Diff with Stage/Unstage/Discard Hunk buttons
            let staged_flag = tab.working_selection.as_ref().map(|w| w.staged);
            if let Some(diff_act) = tab.working_diff_view.show(right_ui, &palette, staged_flag) {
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
                    DiffAction::Lines {
                        raw_patch,
                        lines,
                        mode,
                    } => {
                        let label = match mode {
                            LineMode::Stage => "Stage Lines",
                            LineMode::Unstage => "Unstage Lines",
                            LineMode::Discard => "Discard Lines",
                        };
                        pending_mutation = Some((
                            label,
                            MutationAction::ApplyLines {
                                raw_patch,
                                lines,
                                mode,
                            },
                        ));
                    }
                    DiffAction::LoadFile(idx) => {
                        // A file of a large selection that was not loaded: show it alone.
                        if let (Some(f), Some(staged)) =
                            (tab.working_diff_files.get(idx), staged_flag)
                        {
                            let sel = ListSelection::single(f.display_path.clone());
                            select_working(tab, &self.worker, staged, sel);
                        }
                    }
                }
            }
        });

        if let Some(m) = new_mode {
            self.list_mode = m;
        }
        if let Some(file_paths) = pending_discard {
            self.modal = ModalState::ConfirmDiscard { file_paths };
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
            ModalState::ConfirmDiscard { file_paths } => {
                let paths = file_paths.clone();
                egui::Window::new("Confirm Discard")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        match paths.as_slice() {
                            [one] => {
                                ui.label(format!("Discard all unstaged changes in '{one}'?"));
                            }
                            many => {
                                ui.label(format!(
                                    "Discard all unstaged changes in {} files?",
                                    many.len()
                                ));
                                for p in many.iter().take(8) {
                                    ui.label(RichText::new(format!("  {p}")).small());
                                }
                                if many.len() > 8 {
                                    ui.label(
                                        RichText::new(format!("  … and {} more", many.len() - 8))
                                            .small(),
                                    );
                                }
                            }
                        }
                        ui.label(
                            RichText::new("This action cannot be undone.")
                                .color(self.palette.diff_del_fg)
                                .small(),
                        );
                        ui.horizontal(|ui| {
                            if ui.button("Discard").clicked() {
                                let mut paths = paths.clone();
                                let action = if paths.len() == 1 {
                                    MutationAction::DiscardFile(paths.remove(0))
                                } else {
                                    MutationAction::DiscardPaths(paths)
                                };
                                mutation = Some(("Discard", action));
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

fn session_file() -> Option<PathBuf> {
    recent_file().map(|f| f.with_file_name("session.txt"))
}

/// The repository tabs to reopen and the index of the active one.
fn load_session() -> (Vec<PathBuf>, usize) {
    let Some(text) = session_file().and_then(|f| std::fs::read_to_string(f).ok()) else {
        return (Vec::new(), 0);
    };
    parse_session(&text)
}

fn parse_session(text: &str) -> (Vec<PathBuf>, usize) {
    let mut active = 0;
    let mut paths = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        match line.strip_prefix("active=") {
            Some(n) => active = n.parse().unwrap_or(0),
            None => paths.push(PathBuf::from(line)),
        }
    }
    (paths, active)
}

fn session_text(paths: &[&Path], active: usize) -> String {
    let mut text = format!("active={active}\n");
    for p in paths {
        text.push_str(&format!("{}\n", p.display()));
    }
    text
}

/// Remembers the open tabs, so the next start reopens them.
fn save_session(tabs: &[RepoTab], active: usize) {
    let Some(file) = session_file() else { return };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let paths: Vec<&Path> = tabs.iter().map(|t| t.repo_path.as_path()).collect();
    let _ = std::fs::write(file, session_text(&paths, active));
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

/// Selects files of the staged or unstaged list and loads their diff.
fn select_working(tab: &mut RepoTab, worker: &RepoWorker, staged: bool, sel: ListSelection) {
    if sel.is_empty() {
        tab.working_selection = None;
        tab.working_diff_files.clear();
        tab.working_diff_view = VirtualDiffView::empty("working_diff");
        return;
    }
    let ws = WorkingSelection { staged, sel };
    tab.latest_diff_gen = worker.request_working_diff(tab.repo_path.clone(), ws.paths(), staged);
    tab.working_selection = Some(ws);
}

/// "Stage Selected" / "Unstage Selected": enabled while files of that list are selected.
fn selected_button(
    ui: &mut egui::Ui,
    label: &str,
    paths: &[String],
    stage: bool,
) -> Option<MutationAction> {
    let tip = match paths.len() {
        0 => "Select files first (Shift+click, Ctrl+click)".to_string(),
        1 => paths[0].clone(),
        n => format!("{n} files"),
    };
    let clicked = ui
        .add_enabled(!paths.is_empty(), egui::Button::new(label).small())
        .on_hover_text(tip)
        .on_disabled_hover_text("Select files first (Shift+click, Ctrl+click)")
        .clicked();
    if !clicked {
        return None;
    }
    let mut paths = paths.to_vec();
    Some(match (paths.len(), stage) {
        (1, true) => MutationAction::StageFile(paths.remove(0)),
        (1, false) => MutationAction::UnstageFile(paths.remove(0)),
        (_, true) => MutationAction::StagePaths(paths),
        (_, false) => MutationAction::UnstagePaths(paths),
    })
}

/// "List | Tree" switch of the file lists; returns the new mode when it changes.
fn list_mode_picker(ui: &mut egui::Ui, mode: ListMode) -> Option<ListMode> {
    let mut picked = None;
    ui.add_space(6.0);
    for (m, label, tip) in [
        (ListMode::Flat, "List", "Flat list of paths"),
        (ListMode::Tree, "Tree", "Files grouped by folder"),
    ] {
        if ui
            .selectable_label(mode == m, RichText::new(label).small())
            .on_hover_text(tip)
            .clicked()
            && mode != m
        {
            picked = Some(m);
        }
    }
    picked
}

fn status_items(entries: &[git_core::StatusEntry]) -> Vec<FileItem<'_>> {
    entries
        .iter()
        .map(|e| FileItem {
            path: &e.path,
            kind: e.kind,
            dim: false,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_round_trips_tabs_and_active_index() {
        let a = PathBuf::from(r"D:\Tool\jadx");
        let b = PathBuf::from(r"G:\Tiếng Trung\learn-chinese");
        let text = session_text(&[a.as_path(), b.as_path()], 1);
        assert_eq!(parse_session(&text), (vec![a, b], 1));
        assert_eq!(parse_session(""), (Vec::new(), 0));
        assert_eq!(parse_session("active=x\n\nD:\\r\n").1, 0);
    }
}

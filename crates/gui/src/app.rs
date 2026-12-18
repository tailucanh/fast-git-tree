//! The application: open repositories, what the worker threads answer, and the commands the
//! views ask for. Drawing is in the view modules.

use crate::blame::{self, BlameView};
use crate::chrome::{self, TabStrip};
use crate::commands::{Cmd, DiffTarget};
use crate::dialogs::{self, ConfirmDialog, Dialog, FlowDialog, Outcome, sheet};
use crate::history::{self, CommitPane, HistoryBar, SearchState};
use crate::home::{self, HomeAction, HomePage};
use crate::layout;
use crate::log_table::{LogSel, find_commit};
use crate::rebase::RebaseDialog;
use crate::settings::{Settings, read_config, write_config};
use crate::sidebar::{self, SidebarState};
use crate::system;
use crate::theme::{AppPalette, ThemeMode, apply_visuals};
use crate::toolbar;
use crate::widgets;
use crate::working::{self, Composer, WorkingPane};
use chrono::Local;
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use egui::{Align, Layout, RichText, ScrollArea, Vec2};
use git_core::ops::{self, DiffSides};
use git_core::{
    COMMITTED_THEN_FAILED, CancelSource, GitCoreError, GitEngine, LogQuery, LogScope,
    MutationAction, OutputSink, RefKind, RefLabel, RepoSnapshot, RepoWatcher, RepoWorker,
    WatchEvent, WorkerResponse,
};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Size cap of the repository list (New tab); it is also the "recent" order.
const MAX_RECENT: usize = 2_000;
/// Commits loaded at first, and by each "load more".
const LOG_PAGE: usize = 500;
/// Network and hook commands that take longer show the progress sheet.
const PROGRESS_AFTER: Duration = Duration::from_millis(300);
/// From the start to the first check of the remotes.
const FIRST_FETCH: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceView {
    WorkingCopy,
    History,
    Search,
}

/// What a view needs besides its repository.
pub struct Cx<'a> {
    pub p: &'a AppPalette,
    pub worker: &'a RepoWorker,
    pub settings: &'a mut Settings,
    pub cmds: &'a mut Vec<Cmd>,
    /// No sheet is open: keys are for the view.
    pub keys: bool,
}

/// What a running git command printed.
#[derive(Default)]
struct Output(VecDeque<String>);

impl Output {
    const LINES: usize = 500;

    fn push(&mut self, line: String) {
        // "Receiving objects:  12% (3/25)" replaces the line before it, as in a terminal.
        let step = |l: &str| {
            let (name, rest) = l.split_once(':')?;
            rest.contains('%').then(|| name.to_string())
        };
        let last = self.0.back().and_then(|l| step(l));
        if last.is_some() && last == step(&line) {
            self.0.pop_back();
        } else if self.0.len() >= Self::LINES {
            self.0.pop_front();
        }
        self.0.push_back(line);
    }
}

struct Running {
    label: String,
    /// Runs `git.exe`, possibly on the network.
    remote: bool,
    since: Instant,
}

pub struct RepoTab {
    pub title: String,
    pub repo_path: PathBuf,
    /// Shared, so panels borrow it each frame without copying.
    pub snapshot: Option<Arc<RepoSnapshot>>,
    pub active_view: WorkspaceView,
    pub sidebar: SidebarState,
    pub bar: HistoryBar,
    pub history: CommitPane,
    pub search: SearchState,
    pub working: WorkingPane,
    pub composer: Composer,
    /// Shown instead of the active view.
    blame: Option<BlameView>,
    pub is_loading: bool,
    pub latest_diff_gen: u64,
    latest_snap_gen: u64,
    commit_limit: usize,
    /// Commit, branch or tag to show as soon as the log reaches it.
    pending_jump: Option<String>,
    last_error: Option<String>,
    /// The watcher fired while this tab was in the background: refresh when it is shown again.
    needs_refresh: bool,
    /// Mutations queued or running, oldest first (they finish in order).
    running: VecDeque<Running>,
    /// Output of the first of them.
    output: Output,
    /// A git command that failed: its name and what git said.
    failed: Option<(String, String)>,
    _watcher: Option<RepoWatcher>,
    watch_rx: Option<Receiver<WatchEvent>>,
}

impl RepoTab {
    fn new(repo_path: PathBuf) -> Self {
        let (watcher, watch_rx) =
            match RepoWatcher::start(repo_path.clone(), Duration::from_millis(220)) {
                Ok((w, rx)) => (Some(w), Some(rx)),
                Err(_) => (None, None),
            };
        Self {
            title: home::repo_name(&repo_path),
            repo_path,
            snapshot: None,
            active_view: WorkspaceView::History,
            sidebar: SidebarState::default(),
            bar: HistoryBar::default(),
            history: CommitPane::new("commit_diff"),
            search: SearchState::default(),
            working: WorkingPane::default(),
            composer: Composer::default(),
            blame: None,
            is_loading: true,
            latest_diff_gen: 0,
            latest_snap_gen: 0,
            commit_limit: LOG_PAGE,
            pending_jump: None,
            last_error: None,
            needs_refresh: false,
            running: VecDeque::new(),
            output: Output::default(),
            failed: None,
            _watcher: watcher,
            watch_rx,
        }
    }

    /// Commits the branch is ahead of / behind its upstream, as of the last fetch.
    pub fn sync_counts(&self) -> (usize, usize) {
        self.snapshot
            .as_ref()
            .map_or((0, 0), |s| (s.status.ahead, s.status.behind))
    }

    /// Commit selected in the view shown.
    pub fn selected_oid(&self) -> Option<&str> {
        match self.active_view {
            WorkspaceView::WorkingCopy => None,
            WorkspaceView::History => self.history.oid(),
            WorkspaceView::Search => self.search.pane.oid(),
        }
    }

    fn load(&mut self, worker: &RepoWorker, settings: &Settings) {
        self.is_loading = true;
        self.needs_refresh = false;
        let query = LogQuery {
            limit: self.commit_limit,
            scope: if settings.all_branches {
                LogScope::AllBranches
            } else {
                LogScope::CurrentBranch
            },
            show_remotes: settings.show_remotes,
            date_order: settings.date_order,
        };
        self.latest_snap_gen = worker.request_snapshot(self.repo_path.clone(), query);
    }

    /// Asks for the diff the view shows, if it is not loaded. A request of one view stops the
    /// one of another view, so this also runs when the view changes.
    fn load_diff(&mut self, worker: &RepoWorker) {
        let repo = self.repo_path.as_path();
        let id = match self.active_view {
            WorkspaceView::WorkingCopy => self.working.request(repo, worker),
            WorkspaceView::Search => self.search.pane.request_missing(repo, worker),
            WorkspaceView::History if self.history.sel == Some(LogSel::Worktree) => {
                self.working.request(repo, worker)
            }
            WorkspaceView::History => self.history.request_missing(repo, worker),
        };
        self.latest_diff_gen = id.unwrap_or(self.latest_diff_gen);
    }

    fn snapshot_loaded(&mut self, mut snap: Box<RepoSnapshot>, settings: &Settings) {
        settings.sort.sort_status(&mut snap.status.staged);
        settings.sort.sort_status(&mut snap.status.unstaged);
        let snap: Arc<RepoSnapshot> = Arc::from(snap);
        self.composer.offer(snap.prepared_message.as_ref());
        self.working.retain(&snap);
        let gone = match &self.history.sel {
            None => true,
            Some(LogSel::Worktree) => snap.worktree_row.is_none(),
            Some(LogSel::Commit(oid)) => !snap.commits.iter().any(|c| &c.oid == oid),
            Some(LogSel::Stash(oid)) => !snap.stashes.iter().any(|s| &s.oid == oid),
        };
        if gone {
            let first = snap.commits.first();
            self.history.sel = first.map(|c| LogSel::Commit(c.oid.clone()));
        }
        self.snapshot = Some(snap);
    }

    /// Selects the entry waited for if it is loaded now; otherwise says what to load next.
    fn follow_jump(&mut self, settings: &mut Settings) -> bool {
        let (Some(text), Some(snap)) = (self.pending_jump.clone(), self.snapshot.clone()) else {
            return false;
        };
        if let Some(i) = find_commit(&snap.commits, &text) {
            let oid = snap.commits[i].oid.clone();
            self.history.sel = Some(LogSel::Commit(oid.clone()));
            self.bar.scroll_to = Some(oid);
            self.bar.author.clear();
            self.pending_jump = None;
        } else if snap.has_more_commits {
            self.commit_limit *= 2;
            return true;
        } else if !settings.all_branches || !settings.show_remotes {
            settings.all_branches = true;
            settings.show_remotes = true;
            return true;
        } else {
            self.pending_jump = None;
            let message = format!("'{text}' is not a branch, tag or commit of this repository.");
            self.failed = Some(("Jump to".into(), message));
        }
        false
    }
}

type ToolError = (PathBuf, &'static str, String);

/// A clone running on its own thread.
struct CloneJob {
    dest: PathBuf,
    since: Instant,
    cancel: CancelSource,
    rx: Receiver<git_core::Result<String>>,
    lines: Receiver<String>,
    output: Output,
}

pub struct FastGitTreeApp {
    palette: AppPalette,
    settings: Settings,
    /// Settings as last written to disk, and when they were last compared.
    saved_settings: String,
    settings_checked: Instant,
    worker: RepoWorker,
    tabs: Vec<RepoTab>,
    active_tab: usize,
    strip: TabStrip,
    dialog: Option<Dialog>,
    /// Labels of custom actions running in the progress sheet: what they print is shown.
    custom_runs: Vec<String>,
    /// The dialog opens on this frame: its first field takes the focus.
    dialog_fresh: bool,
    /// Error not tied to a repository.
    failed: Option<(String, String)>,
    clone_job: Option<CloneJob>,
    /// External programs that could not be used: repository, what was tried, why not.
    tool_errors: (Sender<ToolError>, Receiver<ToolError>),
    /// When the remotes are checked next, and whether a check is running.
    next_fetch: Instant,
    fetching: bool,
    cmds: Vec<Cmd>,
    show_activity_log: bool,
    activity_log: VecDeque<String>,
    recent_repos: Vec<PathBuf>,
    /// The "New tab" page: open as a tab, and whether it is the tab shown. With no repository
    /// tab open it is always shown.
    home: HomePage,
    home_open: bool,
    home_active: bool,
    bench: Option<Bench>,
    #[cfg(feature = "ui-script")]
    script: Option<crate::script::Script>,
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
        settings: Settings,
        initial_paths: Vec<PathBuf>,
    ) -> std::io::Result<Self> {
        let ctx = cc.egui_ctx.clone();
        let worker = RepoWorker::spawn(move || {
            ctx.request_repaint();
        })?;

        let palette = AppPalette::from_mode(settings.theme);
        crate::fonts::install(&cc.egui_ctx);
        apply_visuals(&cc.egui_ctx, settings.theme, &palette);
        layout::set_sizes(&cc.egui_ctx, settings.splits.clone());

        let mut app = Self {
            palette,
            saved_settings: settings.to_text(),
            settings,
            settings_checked: Instant::now(),
            worker,
            tabs: Vec::new(),
            active_tab: 0,
            strip: TabStrip::default(),
            dialog: None,
            dialog_fresh: false,
            failed: None,
            clone_job: None,
            tool_errors: unbounded(),
            next_fetch: Instant::now() + FIRST_FETCH,
            fetching: false,
            cmds: Vec::new(),
            show_activity_log: false,
            custom_runs: Vec::new(),
            activity_log: VecDeque::with_capacity(200),
            recent_repos: load_recent_repos(),
            home: HomePage::default(),
            home_open: false,
            home_active: false,
            bench: std::env::var_os("FGT_BENCH").map(|out| Bench {
                out: PathBuf::from(out),
                commit: std::env::var("FGT_BENCH_COMMIT").ok(),
                picked: false,
                samples: Vec::new(),
                done: false,
            }),
            #[cfg(feature = "ui-script")]
            script: crate::script::Script::from_env(),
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
                app.open_repo_path(&p);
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
    fn open_repo_path(&mut self, path: &Path) {
        let canonical = normalize_path(path);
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

    /// Opens the repository a folder the user picked is in.
    fn open_folder(&mut self, folder: &Path) {
        match GitEngine::work_tree_root(folder) {
            Some(root) => {
                self.home.message = None;
                self.open_repo_path(&root);
            }
            None => {
                let message = format!("{} is not inside a git repository.", folder.display());
                self.failed = Some(("Open".into(), message));
            }
        }
    }

    /// Adds a tab; `load_now = false` defers its first snapshot until it is activated.
    fn add_tab(&mut self, canonical: PathBuf, load_now: bool) {
        let mut tab = RepoTab::new(canonical.clone());
        if load_now {
            tab.load(&self.worker, &self.settings);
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
        self.active_tab = idx.min(self.tabs.len().saturating_sub(1));
        self.home_active = false;
        if self
            .tabs
            .get(self.active_tab)
            .is_some_and(|t| t.needs_refresh)
        {
            self.refresh_active_tab();
        }
        save_session(&self.tabs, self.active_tab);
    }

    fn close_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(idx);
        self.worker.forget_repo(&tab.repo_path);
        if idx < self.active_tab || self.active_tab >= self.tabs.len() {
            self.active_tab = self.active_tab.saturating_sub(1);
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

    /// The repository tab shown, if any.
    fn shown_tab(&mut self) -> Option<&mut RepoTab> {
        if self.home_active {
            return None;
        }
        self.tabs.get_mut(self.active_tab)
    }

    fn refresh_active_tab(&mut self) {
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.load(&self.worker, &self.settings);
        }
    }

    fn poll_worker_and_watchers(&mut self) {
        while let Ok(resp) = self.worker.rx.try_recv() {
            self.handle_response(resp);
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
                tab.load(&self.worker, &self.settings);
            } else {
                tab.needs_refresh = true;
            }
        }

        for (repo, what, error) in self.tool_errors.1.try_iter() {
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.repo_path == repo) {
                tab.failed = Some((what.to_string(), error));
            }
        }

        if let Some(job) = &mut self.clone_job {
            for line in job.lines.try_iter() {
                job.output.push(line);
            }
        }
        let finished = self
            .clone_job
            .as_ref()
            .and_then(|job| job.rx.try_recv().ok());
        // Only a finished job may be taken: a tuple pattern would take it on every frame.
        if let Some(result) = finished
            && let Some(job) = self.clone_job.take()
        {
            match result {
                Ok(_) => self.open_repo_path(&job.dest),
                Err(GitCoreError::Cancelled) => self.log_activity("Clone cancelled"),
                Err(e) => self.failed = Some(("Clone".into(), e.to_string())),
            }
        }
    }

    fn handle_response(&mut self, resp: WorkerResponse) {
        let mut log = Vec::new();
        let find =
            |tabs: &mut Vec<RepoTab>, path: &Path| tabs.iter().position(|t| t.repo_path == path);
        match resp {
            WorkerResponse::SnapshotLoaded {
                gen_id,
                repo_path,
                elapsed_ms,
                result,
            } => {
                let Some(i) = find(&mut self.tabs, &repo_path) else {
                    return;
                };
                let tab = &mut self.tabs[i];
                if gen_id < tab.latest_snap_gen {
                    return;
                }
                tab.is_loading = false;
                match result {
                    Ok(snap) => {
                        tab.last_error = None;
                        let n = snap.commits.len();
                        log.push(format!("{}: {n} commits ({elapsed_ms} ms)", tab.title));
                        tab.snapshot_loaded(snap, &self.settings);
                        if tab.follow_jump(&mut self.settings) {
                            tab.load(&self.worker, &self.settings);
                        }
                        tab.load_diff(&self.worker);
                    }
                    Err(e) => {
                        log.push(format!("Snapshot error: {e}"));
                        tab.last_error = Some(e.to_string());
                    }
                }
            }
            WorkerResponse::WorkingDiffLoaded {
                gen_id,
                repo_path,
                result,
                ..
            } => {
                let Some(i) = find(&mut self.tabs, &repo_path) else {
                    return;
                };
                let tab = &mut self.tabs[i];
                if gen_id < tab.latest_diff_gen {
                    return;
                }
                match result {
                    Ok(files) => tab.working.loaded(files),
                    Err(e) => tab.last_error = Some(e.to_string()),
                }
            }
            WorkerResponse::CommitDiffLoaded {
                gen_id,
                repo_path,
                commit_oid,
                only_file,
                result,
                ..
            } => {
                let Some(i) = find(&mut self.tabs, &repo_path) else {
                    return;
                };
                let tab = &mut self.tabs[i];
                if gen_id < tab.latest_diff_gen {
                    return;
                }
                let files = match result {
                    Ok(files) => files,
                    Err(e) => {
                        tab.last_error = Some(e.to_string());
                        return;
                    }
                };
                let pane = if tab.active_view == WorkspaceView::Search {
                    &mut tab.search.pane
                } else {
                    &mut tab.history
                };
                match only_file {
                    Some(path) => pane.file_loaded(&commit_oid, &path, files),
                    None if pane.oid() == Some(commit_oid.as_str()) => {
                        pane.loaded(commit_oid, files, self.settings.sort);
                    }
                    None => {}
                }
            }
            WorkerResponse::SearchFinished {
                gen_id,
                repo_path,
                result,
            } => {
                let Some(i) = find(&mut self.tabs, &repo_path) else {
                    return;
                };
                let s = &mut self.tabs[i].search;
                if gen_id < s.latest {
                    return;
                }
                s.running = false;
                match result {
                    Ok(commits) => {
                        s.note = "No commits found".into();
                        s.results = commits;
                    }
                    Err(e) => {
                        s.note = e.to_string();
                        s.results.clear();
                    }
                }
            }
            WorkerResponse::BlameLoaded {
                gen_id,
                repo_path,
                result,
            } => {
                if let Some(i) = find(&mut self.tabs, &repo_path)
                    && let Some(view) = &mut self.tabs[i].blame
                    && view.latest == gen_id
                {
                    view.loaded(result.map_err(|e| e.to_string()));
                }
            }
            WorkerResponse::MutationOutput { repo_path, line } => {
                if let Some(i) = find(&mut self.tabs, &repo_path) {
                    self.tabs[i].output.push(line);
                }
            }
            WorkerResponse::BackgroundFetched {
                repo_path,
                result,
                last,
            } => {
                self.fetching &= !last;
                let name = home::repo_name(&repo_path);
                let updated = match &result {
                    Ok(out) if out.is_empty() => false,
                    Ok(out) => {
                        log.push(format!("{name}: new on the remote: {out}"));
                        true
                    }
                    Err(e) => {
                        log.push(format!("{name}: the remote could not be checked: {e}"));
                        false
                    }
                };
                // The watcher reloads the tab shown; the others show their counts too.
                let found = find(&mut self.tabs, &repo_path);
                if let Some(i) = found.filter(|&i| updated && i != self.active_tab)
                    && self.tabs[i].snapshot.is_some()
                {
                    self.tabs[i].load(&self.worker, &self.settings);
                }
            }
            WorkerResponse::MutationFinished {
                label,
                repo_path,
                elapsed_ms,
                cancelled,
                output,
            } => {
                log.push(match &output {
                    Ok(out) if out.is_empty() => format!("{label} ok ({elapsed_ms} ms)"),
                    Ok(out) => format!("{label} ({elapsed_ms} ms): {out}"),
                    Err(_) if cancelled => format!("{label} cancelled ({elapsed_ms} ms)"),
                    Err(err) => format!("{label} failed ({elapsed_ms} ms): {err}"),
                });
                if let Some(i) = find(&mut self.tabs, &repo_path) {
                    let tab = &mut self.tabs[i];
                    tab.running.pop_front();
                    tab.output = Output::default();
                    let committed = match &output {
                        Ok(_) => true,
                        Err(e) => e.starts_with(COMMITTED_THEN_FAILED),
                    };
                    if label == "Commit" && committed {
                        tab.composer.reset();
                    }
                    let custom = self.custom_runs.iter().position(|l| *l == label);
                    let custom = custom.map(|i| self.custom_runs.remove(i)).is_some();
                    match output {
                        Err(err) if !cancelled => tab.failed = Some((label, err)),
                        Ok(out) if custom && !out.trim().is_empty() => {
                            self.cmds.push(custom_output(label, out));
                        }
                        _ => {}
                    }
                    // Reload through the read thread: it supersedes any older snapshot
                    // still in flight, so stale data cannot land after this.
                    tab.load(&self.worker, &self.settings);
                }
            }
        }
        for line in log {
            self.log_activity(line);
        }
    }

    fn run(&mut self, cmd: Cmd, ctx: &egui::Context) {
        match cmd {
            Cmd::NewTab => self.open_home(ctx),
            Cmd::OpenFolder => {
                if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                    self.open_folder(&folder);
                }
            }
            Cmd::OpenRepo(path) => self.open_folder(&path),
            Cmd::ActivateTab(i) => self.activate_tab(i),
            Cmd::CloseTab(i) => self.close_tab(i),
            Cmd::CloseHome => {
                self.home_open = false;
                self.home_active = false;
                if !self.tabs.is_empty() {
                    self.activate_tab(self.active_tab);
                }
            }
            Cmd::NextTab | Cmd::PreviousTab => {
                let n = self.tabs.len();
                if n > 0 {
                    let step = if matches!(cmd, Cmd::NextTab) {
                        1
                    } else {
                        n - 1
                    };
                    self.activate_tab((self.active_tab + step) % n);
                }
            }
            Cmd::Exit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Cmd::ToggleTheme => {
                self.settings.theme = match self.settings.theme {
                    ThemeMode::Dark => ThemeMode::Light,
                    ThemeMode::Light => ThemeMode::Dark,
                };
                self.palette = AppPalette::from_mode(self.settings.theme);
                apply_visuals(ctx, self.settings.theme, &self.palette);
            }
            Cmd::ToggleBranchLabels => self.settings.branch_labels ^= true,
            Cmd::ToggleTagLabels => self.settings.tag_labels ^= true,
            Cmd::ToggleGravatar => self.settings.gravatar ^= true,
            Cmd::ToggleActivity => self.show_activity_log ^= true,
            Cmd::Dialog(d) => {
                self.dialog = Some(*d);
                self.dialog_fresh = true;
            }
            Cmd::Copy(text) => ctx.copy_text(text),
            Cmd::Clone { url, dest } => self.start_clone(url, dest, ctx),
            Cmd::AutoFetch(minutes) => {
                self.settings.auto_fetch = minutes;
                self.next_fetch = Instant::now();
            }
            Cmd::UseTool(tool) => self.settings.tool = tool,
            Cmd::SetActions(actions) => self.settings.actions = actions,
            Cmd::CancelGit => self.worker.cancel_mutations(),
            Cmd::Refresh => {
                if self.showing_home() {
                    self.home.refresh(&self.recent_repos, ctx);
                } else {
                    self.refresh_active_tab();
                    if let Some(tab) = self.tabs.get_mut(self.active_tab)
                        && let Some(view) = &mut tab.blame
                    {
                        view.request(&tab.repo_path, &self.worker);
                    }
                }
            }
            Cmd::Resort => {
                let sort = self.settings.sort;
                for tab in &mut self.tabs {
                    if let Some(snap) = tab.snapshot.as_mut().map(Arc::make_mut) {
                        sort.sort_status(&mut snap.status.staged);
                        sort.sort_status(&mut snap.status.unstaged);
                    }
                    tab.working.invalidate();
                    tab.history.resort(sort);
                    tab.search.pane.resort(sort);
                }
            }
            Cmd::ExternalDiff(target, path) => self.external_diff(target, &path, ctx),
            Cmd::ExternalMerge(path) => {
                let args = ops::mergetool(self.settings.tool, &path);
                self.start_tool("External Merge Tool", "merge.tool", args, ctx);
            }
            other => self.run_in_repo(other),
        }
    }

    fn external_diff(&mut self, target: DiffTarget, path: &str, ctx: &egui::Context) {
        let Some(tab) = self.tabs.get_mut(self.active_tab) else {
            return;
        };
        let sides = match target {
            DiffTarget::Unstaged => Ok(DiffSides::Unstaged),
            DiffTarget::Staged => Ok(DiffSides::Staged),
            DiffTarget::Commit(oid) => {
                GitEngine::diff_base(&tab.repo_path, &oid).map(|base| DiffSides::Commits(base, oid))
            }
        };
        match sides {
            Ok(sides) => {
                let args = ops::difftool(self.settings.tool, &sides, path);
                self.start_tool("External Diff", "diff.tool", args, ctx);
            }
            Err(e) => tab.failed = Some(("External Diff".into(), e.to_string())),
        }
    }

    /// Runs a program the user works in; `git` waits for it on a thread of its own. `key` names
    /// git's setting for it, used when none is chosen here.
    fn start_tool(
        &mut self,
        what: &'static str,
        key: &'static str,
        args: Vec<String>,
        ctx: &egui::Context,
    ) {
        let Some(tab) = self.tabs.get_mut(self.active_tab) else {
            return;
        };
        let repo = tab.repo_path.clone();
        if self.settings.tool.is_empty() && GitEngine::config_values(&repo, &[key]).is_empty() {
            let text = "No program is chosen yet: pick one in Tools > External Diff and Merge \
                        Tool, or set diff.tool and merge.tool in git's configuration.";
            tab.failed = Some((what.into(), text.into()));
            return;
        }
        let (errors, ctx) = (self.tool_errors.0.clone(), ctx.clone());
        std::thread::spawn(move || {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            if let Err(e) = GitEngine::run_git_cli(&repo, &args) {
                let _ = errors.send((repo, what, e.to_string()));
                ctx.request_repaint();
            }
        });
    }

    /// Commands about the repository shown.
    fn run_in_repo(&mut self, cmd: Cmd) {
        if self.home_active {
            return;
        }
        let Some(tab) = self.tabs.get_mut(self.active_tab) else {
            return;
        };
        let repo = tab.repo_path.clone();
        let relative = |path: &str| {
            if path.is_empty() {
                repo.clone()
            } else {
                repo.join(path)
            }
        };
        let mut outside = |what: &str, result: Result<(), String>| {
            if let Err(e) = result {
                tab.failed = Some((what.to_string(), e));
            }
        };
        match cmd {
            Cmd::Terminal => return outside("Terminal", system::open_terminal(&repo)),
            Cmd::Custom { index, shas, files } => {
                let Some(action) = self.settings.actions.get(index) else {
                    return;
                };
                let (program, args) = action.expand(&repo, &shas, &files);
                if action.window {
                    let result = system::run_in_window(&program, &args, &repo);
                    return outside(&action.caption, result);
                }
                let action_run = MutationAction::Program { program, args };
                self.custom_runs.push(action.caption.clone());
                self.cmds.push(Cmd::Git(action.caption.clone(), action_run));
                return;
            }
            Cmd::OpenPath(path) => {
                let path = relative(&path);
                let result = if path.exists() {
                    system::open_path(&path)
                } else {
                    Err(format!("{} does not exist any more.", path.display()))
                };
                return outside("Open", result);
            }
            Cmd::Reveal(path) => {
                let path = relative(&path);
                let result = if path.exists() {
                    system::reveal(&path)
                } else {
                    Err(format!("{} does not exist any more.", path.display()))
                };
                return outside("Show in Explorer", result);
            }
            _ => {}
        }
        if matches!(
            cmd,
            Cmd::View(_) | Cmd::StartCommit | Cmd::Jump(_) | Cmd::JumpTo(_) | Cmd::Search(..)
        ) {
            tab.blame = None;
        }
        match cmd {
            Cmd::Blame(target) => match &mut tab.blame {
                Some(view) => view.go(target, &repo, &self.worker),
                None => tab.blame = Some(BlameView::open(target, &repo, &self.worker)),
            },
            Cmd::BlameBack => {
                if let Some(view) = &mut tab.blame {
                    view.go_back(&repo, &self.worker);
                }
            }
            Cmd::CloseBlame => tab.blame = None,
            Cmd::InteractiveRebase(base) => {
                let Some(snap) = &tab.snapshot else { return };
                match GitEngine::rebase_candidates(&repo, &base) {
                    Ok(commits) => {
                        let d = RebaseDialog::new(base, commits, snap);
                        self.cmds.push(Cmd::dialog(Dialog::Rebase(d)));
                    }
                    Err(e) => tab.failed = Some(("Interactive Rebase".into(), e.to_string())),
                }
            }
            Cmd::View(view) => {
                if tab.active_view != view {
                    tab.active_view = view;
                    tab.load_diff(&self.worker);
                }
                tab.search.focus = view == WorkspaceView::Search;
            }
            Cmd::StartCommit => {
                tab.active_view = WorkspaceView::WorkingCopy;
                tab.composer.focus = true;
                tab.load_diff(&self.worker);
            }
            Cmd::Discard => {
                // A selection the user cannot see right now must not narrow this.
                let visible = tab.active_view == WorkspaceView::WorkingCopy
                    || tab.history.sel == Some(LogSel::Worktree);
                let selected = tab.working.sel.as_ref();
                let selected = selected.filter(|s| visible && !s.staged);
                let paths = match (selected, &tab.snapshot) {
                    (Some(s), _) => s.paths(),
                    (None, Some(snap)) => {
                        let unstaged = snap.status.unstaged.iter();
                        unstaged.map(|e| e.path.clone()).collect()
                    }
                    (None, None) => Vec::new(),
                };
                if paths.is_empty() {
                    let text = "There are no unstaged changes. Unstage files to discard them.";
                    tab.failed = Some(("Discard".into(), text.into()));
                }
                self.cmds.extend(working::confirm_discard(paths));
            }
            Cmd::Git(label, action) => {
                tab.running.push_back(Running {
                    label: label.clone(),
                    remote: action.is_remote(),
                    since: Instant::now(),
                });
                self.worker.run_mutation(label, repo, action);
            }
            Cmd::Subtrees => {
                let d = dialogs::SubtreeDialog::new(GitEngine::subtrees(&repo));
                self.cmds.push(Cmd::dialog(Dialog::Subtree(d)));
            }
            Cmd::GitLfs => {
                let attributes = std::fs::read_to_string(repo.join(".gitattributes"));
                let patterns = ops::lfs_patterns(&attributes.unwrap_or_default());
                let d = dialogs::LfsDialog::new(patterns, GitEngine::lfs_ready(&repo));
                self.cmds.push(Cmd::dialog(Dialog::Lfs(d)));
            }
            Cmd::GitFlow => {
                if let Some(snap) = &tab.snapshot {
                    let config = GitEngine::config_values(&repo, &dialogs::FLOW_KEYS);
                    let d = FlowDialog::new(config, snap);
                    self.cmds.push(Cmd::dialog(Dialog::Flow(d)));
                }
            }
            Cmd::OpenRemotePage => {
                let remotes = tab.snapshot.as_ref().map(|s| s.remotes.clone());
                let remotes = remotes.unwrap_or_default();
                let origin = remotes.iter().find(|r| r.name == "origin");
                let url = origin
                    .or(remotes.first())
                    .and_then(|r| system::web_url(&r.url));
                let result = match url {
                    Some(url) => system::open_url(&url),
                    None => Err("The remote of this repository has no web page.".into()),
                };
                if let Err(e) = result {
                    tab.failed = Some(("Remote".into(), e));
                }
            }
            Cmd::SavePatch(mut paths) => {
                let Some(snap) = &tab.snapshot else { return };
                let status = &snap.status;
                let changes = || status.staged.iter().chain(&status.unstaged);
                if paths.is_empty() {
                    paths = changes().map(|e| e.path.clone()).collect();
                }
                // The other half of a rename.
                let moved = changes().filter(|e| paths.contains(&e.path));
                let moved: Vec<String> = moved.filter_map(|e| e.old_path.clone()).collect();
                paths.extend(moved);
                paths.sort();
                paths.dedup();
                let name = repo.file_name().unwrap_or_default().to_string_lossy();
                if let Some(dest) = ask_patch_file(&format!("{name} changes")) {
                    let action = MutationAction::SavePatch { paths, dest };
                    self.cmds.push(Cmd::Git("Creating patch".into(), action));
                }
            }
            Cmd::SaveCommitPatch { oid, summary } => {
                if let Some(dest) = ask_patch_file(&summary) {
                    let args = ops::save_commit_patch(&oid, &dest.display().to_string());
                    self.cmds.push(Cmd::git("Creating patch", args));
                }
            }
            Cmd::Archive(oid) => {
                let name = repo.file_name().unwrap_or_default().to_string_lossy();
                let folder = format!("{name}-{}", &oid[..7.min(oid.len())]);
                let dest = rfd::FileDialog::new()
                    .add_filter("Zip", &["zip"])
                    .add_filter("Tar", &["tar.gz", "tar"])
                    .set_file_name(format!("{folder}.zip"))
                    .save_file();
                if let Some(dest) = dest {
                    let args = ops::archive(&oid, &dest.display().to_string(), &folder);
                    self.cmds.push(Cmd::git("Creating archive", args));
                }
            }
            Cmd::PullRequest(branch) => {
                let Some(snap) = &tab.snapshot else { return };
                if let Err(e) = open_pull_request(snap, &branch) {
                    tab.failed = Some(("Create Pull Request".into(), e));
                }
            }
            Cmd::StopTracking(paths) => {
                let mut args: Vec<String> =
                    ["--literal-pathspecs", "rm", "--cached", "-r", "-q", "--"]
                        .map(String::from)
                        .to_vec();
                args.extend(paths);
                self.cmds.push(Cmd::git("Stop tracking", args));
            }
            Cmd::Ignore(paths) => {
                let result = add_to_gitignore(&repo.join(".gitignore"), &paths);
                if let Err(e) = result {
                    tab.failed = Some(("Ignore".into(), e.to_string()));
                }
                tab.load(&self.worker, &self.settings);
            }
            Cmd::Jump(LogSel::Commit(text)) | Cmd::JumpTo(text) => {
                tab.active_view = WorkspaceView::History;
                tab.pending_jump = Some(text);
                if tab.follow_jump(&mut self.settings) {
                    tab.load(&self.worker, &self.settings);
                }
                tab.load_diff(&self.worker);
            }
            Cmd::Jump(sel) => {
                tab.active_view = WorkspaceView::History;
                tab.history.sel = Some(sel);
                tab.load_diff(&self.worker);
            }
            Cmd::LoadMore => {
                tab.commit_limit += LOG_PAGE;
                tab.load(&self.worker, &self.settings);
            }
            Cmd::Search(kind, query) => {
                tab.active_view = WorkspaceView::Search;
                let s = &mut tab.search;
                s.kind = kind;
                s.query.clone_from(&query);
                s.running = true;
                s.results.clear();
                s.pane = CommitPane::new("search_diff");
                s.latest = self.worker.request_search(repo, kind, query);
            }
            _ => {}
        }
    }

    fn start_clone(&mut self, url: String, dest: PathBuf, ctx: &egui::Context) {
        let cancel = CancelSource::new();
        let token = cancel.token();
        let (tx, rx) = bounded(1);
        let (line_tx, lines) = unbounded();
        let target = dest.clone();
        let ctx = ctx.clone();
        let wake = ctx.clone();
        let sink: OutputSink = Arc::new(move |line: &str| {
            let _ = line_tx.send(line.to_string());
            wake.request_repaint();
        });
        std::thread::spawn(move || {
            let parent = target.parent().unwrap_or(Path::new(".")).to_path_buf();
            let dest = target.display().to_string();
            let options = ["clone", "--progress", "--recurse-submodules", "--"];
            let args = [&options[..], &[&url, &dest]].concat();
            let result = GitEngine::run_git_cli_streamed(&parent, &args, &token, Some(sink));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.clone_job = Some(CloneJob {
            dest,
            since: Instant::now(),
            cancel,
            rx,
            lines,
            output: Output::default(),
        });
    }

    /// Fetches the open repositories every `auto_fetch` minutes, as SourceTree does, so the
    /// counts of commits to pull stay right.
    fn check_remotes(&mut self, ctx: &egui::Context) {
        if self.settings.auto_fetch == 0 || self.fetching || self.bench.is_some() {
            return;
        }
        let now = Instant::now();
        if now < self.next_fetch {
            ctx.request_repaint_after(self.next_fetch - now);
            return;
        }
        let pause = Duration::from_secs(60 * u64::from(self.settings.auto_fetch));
        self.next_fetch = now + pause;
        // A repository with a command running waits for the next round.
        let idle = self.tabs.iter().filter(|t| t.running.is_empty());
        let repos: Vec<PathBuf> = idle.map(|t| t.repo_path.clone()).collect();
        if !repos.is_empty() {
            self.fetching = true;
            self.worker.fetch_in_background(repos);
        }
        ctx.request_repaint_after(pause);
    }

    fn frame_ui(&mut self, ctx: &egui::Context) {
        widgets::note_clicks(ctx);
        crate::custom::publish(ctx, &self.settings.actions);
        crate::gravatar::frame(ctx, self.settings.gravatar);
        self.poll_worker_and_watchers();
        self.check_remotes(ctx);
        let p = self.palette.clone();
        let home = self.showing_home();
        let mut cmds = std::mem::take(&mut self.cmds);
        let mut strip = std::mem::take(&mut self.strip);

        let flat = |fill| egui::Frame::new().fill(fill);
        let frame = chrome::Frame {
            p: &p,
            settings: &self.settings,
            tabs: &self.tabs,
            active: (!home).then_some(self.active_tab),
            home_open: self.home_open,
            show_activity: self.show_activity_log,
        };
        if self.dialog.is_none() {
            chrome::shortcuts(ctx, &frame, &mut cmds);
        }
        egui::TopBottomPanel::top("title_bar")
            .exact_height(chrome::TITLE_H)
            .frame(flat(p.title_bg))
            .show_separator_line(false)
            .show(ctx, |ui| chrome::title_bar(ui, &frame, &mut cmds));
        egui::TopBottomPanel::top("tab_strip")
            .exact_height(chrome::TABS_H)
            .frame(flat(p.title_bg))
            .show_separator_line(false)
            .show(ctx, |ui| {
                chrome::tab_strip(ui, &frame, &mut strip, &mut cmds)
            });
        if !home {
            let snap = self.tabs.get(self.active_tab);
            let snap = snap.and_then(|t| t.snapshot.as_deref());
            egui::TopBottomPanel::top("toolbar")
                .exact_height(toolbar::TOOLBAR_H)
                .frame(flat(p.bg_panel))
                .show(ctx, |ui| toolbar::show(ui, &p, snap, &mut cmds));
        }
        self.strip = strip;
        if self.show_activity_log {
            self.activity_panel(ctx, &p);
        }

        if home {
            self.home_page(ctx, &p);
        } else {
            let tab = &mut self.tabs[self.active_tab];
            let side = egui::SidePanel::left("sidebar")
                .resizable(true)
                .default_width(self.settings.sidebar_width)
                .width_range(150.0..=600.0)
                .frame(flat(p.bg_panel))
                .show(ctx, |ui| sidebar::show(ui, &p, tab, &mut cmds));
            self.settings.sidebar_width = side.response.rect.width();
            if let Some(err) = tab.last_error.clone() {
                egui::TopBottomPanel::bottom("error_banner").show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("⚠ {err}")).color(p.diff_del_fg));
                        if ui.small_button("Dismiss").clicked() {
                            tab.last_error = None;
                        }
                    });
                });
            }
            let sheet_open = self.dialog.is_some()
                || self.failed.is_some()
                || self.clone_job.is_some()
                || tab.failed.is_some()
                || tab.running.iter().any(|r| r.remote);
            let mut cx = Cx {
                p: &p,
                worker: &self.worker,
                settings: &mut self.settings,
                cmds: &mut cmds,
                keys: !sheet_open,
            };
            egui::CentralPanel::default()
                .frame(flat(p.bg_panel))
                .show(ctx, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    if tab.snapshot.is_none() {
                        if tab.last_error.is_none() {
                            ui.centered_and_justified(|ui| ui.spinner());
                        }
                        return;
                    }
                    if let Some(view) = &mut tab.blame {
                        return blame::show(ui, view, &mut cx);
                    }
                    match tab.active_view {
                        WorkspaceView::WorkingCopy => working::show(ui, tab, &mut cx),
                        WorkspaceView::History => history::show(ui, tab, &mut cx),
                        WorkspaceView::Search => history::show_search(ui, tab, &mut cx),
                    }
                });
        }

        self.sheets(ctx, &p, &mut cmds);
        chrome::resize_edges(ctx, &p);
        for cmd in cmds {
            self.run(cmd, ctx);
        }
        self.keep_settings(ctx);
    }

    fn activity_panel(&mut self, ctx: &egui::Context, p: &AppPalette) {
        egui::TopBottomPanel::bottom("activity_log")
            .resizable(true)
            .default_height(140.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Command History").strong());
                    if ui.small_button("Clear").clicked() {
                        self.activity_log.clear();
                    }
                });
                ui.separator();
                widgets::scroll(ui, |ui, plain| {
                    ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            plain.apply(ui);
                            for line in &self.activity_log {
                                let text = RichText::new(line).font(crate::fonts::code());
                                ui.label(text.color(p.text_muted));
                            }
                        })
                });
            });
    }

    /// The one sheet that is open: an error, a running command, or a dialog.
    fn sheets(&mut self, ctx: &egui::Context, p: &AppPalette, cmds: &mut Vec<Cmd>) {
        let home = self.showing_home();
        let chrome_h = chrome::TITLE_H + chrome::TABS_H;
        let top = chrome_h + if home { 0.0 } else { toolbar::TOOLBAR_H };

        let repo_error = self.shown_tab().and_then(|t| t.failed.clone());
        if let Some((title, text)) = self.failed.clone().or(repo_error) {
            let closed = sheet(ctx, p, top, 620.0, &title, Some(()), |ui| {
                widgets::scroll(ui, |ui, plain| {
                    ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                        plain.apply(ui);
                        ui.set_width(ui.available_width());
                        let text = RichText::new(text.trim_end()).font(crate::fonts::code());
                        ui.add(egui::Label::new(text).wrap());
                    })
                });
                let mut out = None;
                dialogs::right_row(ui, |ui| {
                    let close = egui::Button::new("Close").min_size(Vec2::new(70.0, 21.0));
                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.add(close).clicked() || enter {
                        out = Some(());
                    }
                });
                out
            });
            if closed.is_some() {
                self.failed = None;
                if let Some(t) = self.shown_tab() {
                    t.failed = None;
                }
            }
            return;
        }

        let running = match &self.clone_job {
            Some(job) => Some((format!("Cloning into {}", job.dest.display()), job.since)),
            None => self
                .shown_tab()
                .and_then(|t| t.running.front())
                .filter(|r| r.remote)
                .map(|r| (r.label.clone(), r.since)),
        };
        if let Some((label, since)) = running {
            let elapsed = since.elapsed();
            if elapsed < PROGRESS_AFTER {
                ctx.request_repaint_after(PROGRESS_AFTER - elapsed);
                return;
            }
            let width = ctx.screen_rect().width() - 32.0;
            let mut full = self.settings.full_output;
            let output = match &self.clone_job {
                Some(job) => Some(&job.output),
                None => self.tabs.get(self.active_tab).map(|t| &t.output),
            };
            let cancel = sheet(ctx, p, top, width, &label, Some(()), |ui| {
                ui.add_space(6.0);
                let bar = egui::ProgressBar::new(1.0)
                    .desired_height(14.0)
                    .corner_radius(0.0)
                    .animate(true);
                ui.add(bar);
                ui.add_space(4.0);
                if let Some(output) = output {
                    progress_output(ui, p, output, full);
                }
                let mut out = None;
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("{label}… {} s", elapsed.as_secs()));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let stop = egui::Button::new("Cancel").min_size(Vec2::new(70.0, 21.0));
                        if ui.add(stop).clicked() {
                            out = Some(());
                        }
                        ui.checkbox(&mut full, "Show Full Output");
                    });
                });
                out
            });
            self.settings.full_output = full;
            if cancel.is_some() {
                match &self.clone_job {
                    Some(job) => job.cancel.cancel_all(),
                    None => cmds.push(Cmd::CancelGit),
                }
            }
            return;
        }

        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let fresh = std::mem::take(&mut self.dialog_fresh);
        let snap = self.shown_tab().and_then(|t| t.snapshot.clone());
        match dialogs::show(ctx, p, top, &mut dialog, snap.as_deref(), fresh) {
            None => self.dialog = Some(dialog),
            Some(Outcome::Cancel) => {}
            Some(Outcome::Do(cmd)) => cmds.push(cmd),
        }
    }

    fn home_page(&mut self, ctx: &egui::Context, p: &AppPalette) {
        if self.tabs.is_empty() {
            self.home.refresh_if_stale(&self.recent_repos, ctx);
        }
        let open: Vec<PathBuf> = self.tabs.iter().map(|t| t.repo_path.clone()).collect();
        let mut action = None;
        egui::CentralPanel::default().show(ctx, |ui| {
            action = self.home.show(ui, p, &self.recent_repos, &open);
        });
        match action {
            Some(HomeAction::Open(path)) => self.open_repo_path(&path),
            Some(HomeAction::Remove(path)) => {
                self.recent_repos.retain(|p| p != &path);
                save_recent_repos(&self.recent_repos);
            }
            Some(HomeAction::Add) => {
                if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                    self.open_folder(&folder);
                }
            }
            Some(HomeAction::Scan) => {
                if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                    self.add_found_repos(&folder, ctx);
                }
            }
            None => {}
        }
    }

    fn add_found_repos(&mut self, folder: &Path, ctx: &egui::Context) {
        let found = home::scan_for_repos(folder, 4);
        let before = self.recent_repos.len();
        for repo in found {
            let repo = normalize_path(&repo);
            if !self.recent_repos.contains(&repo) {
                self.recent_repos.push(repo);
            }
        }
        self.recent_repos.truncate(MAX_RECENT);
        let added = self.recent_repos.len().saturating_sub(before);
        self.home.message = Some(format!(
            "Added {added} repositories from {}.",
            folder.display()
        ));
        save_recent_repos(&self.recent_repos);
        self.home.refresh(&self.recent_repos, ctx);
    }

    /// Writes the settings a moment after they changed (dragging changes them every frame).
    fn keep_settings(&mut self, ctx: &egui::Context) {
        if self.settings_checked.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.settings_checked = Instant::now();
        self.save_settings(ctx);
    }

    fn save_settings(&mut self, ctx: &egui::Context) {
        self.settings.splits = layout::sizes(ctx);
        ctx.input(|i| {
            let v = i.viewport();
            self.settings.maximized = v.maximized.unwrap_or(false);
            let normal = !self.settings.maximized && v.minimized != Some(true);
            if let (true, Some(r)) = (normal, v.inner_rect)
                && r.width() > 400.0
            {
                self.settings.window = [r.width().round(), r.height().round()];
            }
        });
        let text = self.settings.to_text();
        if text != self.saved_settings {
            write_config("settings.txt", &text);
            self.saved_settings = text;
        }
    }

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
            if tab.snapshot.is_none() {
                return;
            }
            tab.active_view = WorkspaceView::History;
            if let Some(oid) = bench.commit.clone() {
                tab.history.sel = Some(LogSel::Commit(oid));
                tab.load_diff(&self.worker);
            }
            bench.picked = true;
            return;
        }
        if tab.history.loaded_oid().is_none() || tab.history.loaded_oid() != tab.history.oid() {
            return;
        }
        if bench.samples.is_empty() {
            tab.history.select_all();
        }
        let rows = tab.history.diff.row_count();
        if rows < 100 {
            return;
        }
        bench.samples.push((ui_ms, dt_ms));
        let n = bench.samples.len();
        let span = tab.history.diff.content_height();
        tab.history.diff.forced_offset = Some((n as f32 * 54.0) % span.max(1.0));
        if n >= BENCH_FRAMES {
            bench.done = true;
            let report = bench_report(&bench.samples, rows, tab.history.file_count());
            let _ = std::fs::write(&bench.out, report);
        }
    }
}

impl eframe::App for FastGitTreeApp {
    #[cfg_attr(not(feature = "ui-script"), allow(unused_variables))]
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        #[cfg(feature = "ui-script")]
        if let Some(script) = &mut self.script {
            script.feed(ctx, input);
        }
        let switch = chrome::take_tab_switch(input);
        self.cmds.extend(switch.filter(|_| self.dialog.is_none()));
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let t0 = Instant::now();
        self.frame_ui(ctx);
        crate::fonts::load_missing(ctx);
        let ui_ms = t0.elapsed().as_secs_f32() * 1000.0;
        if self.bench.is_some() {
            let dt_ms = ctx.input(|i| i.unstable_dt) * 1000.0;
            self.bench_tick(ctx, ui_ms, dt_ms);
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            self.save_settings(ctx);
        }
    }
}

/// The last line git printed, or all of them.
fn progress_output(ui: &mut egui::Ui, p: &AppPalette, output: &Output, full: bool) {
    let font = crate::fonts::code();
    let label = |line: &str| {
        let text = RichText::new(line).font(font.clone()).color(p.text_muted);
        egui::Label::new(text).truncate()
    };
    if !full {
        ui.add(label(output.0.back().map_or("", String::as_str)));
        return;
    }
    let frame = egui::Frame::new().fill(p.bg_card).inner_margin(4.0);
    frame.show(ui, |ui| {
        let area = ScrollArea::vertical()
            .id_salt("git_output")
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .max_height(180.0);
        let row_h = ui.fonts(|f| f.row_height(&font));
        widgets::scroll(ui, |ui, plain| {
            area.show_rows(ui, row_h, output.0.len(), |ui, range| {
                plain.apply(ui);
                for line in output.0.range(range) {
                    ui.add(label(line));
                }
            })
        });
    });
}

/// What a custom action printed, in a sheet that can copy it.
fn custom_output(label: String, out: String) -> Cmd {
    const SHOWN: usize = 20_000;
    let text = match out.char_indices().nth(SHOWN) {
        Some((cut, _)) => format!("{}\n…", &out[..cut]),
        None => out.clone(),
    };
    Cmd::dialog(Dialog::Confirm(ConfirmDialog {
        title: label,
        text,
        warning: String::new(),
        ok: "Copy Output".into(),
        then: Box::new(Cmd::Copy(out)),
    }))
}

fn open_pull_request(snap: &RepoSnapshot, branch: &str) -> Result<(), String> {
    let local = |b: &&RefLabel| b.kind == RefKind::LocalBranch && b.name == branch;
    let upstream = snap.branches.iter().find(local);
    let remotes: Vec<&str> = snap.remotes.iter().map(|r| r.name.as_str()).collect();
    let (remote, name) = upstream
        .and_then(|b| b.upstream.as_deref())
        .and_then(|u| ops::split_remote_branch(u, &remotes))
        .ok_or_else(|| format!("Push {branch} first: it is on no remote yet."))?;
    let remote = snap.remotes.iter().find(|r| r.name == remote);
    let url = remote.and_then(|r| system::pull_request_url(&r.url, name));
    let known = "Pull requests can be opened on GitHub, GitLab and Bitbucket only.";
    system::open_url(&url.ok_or(known)?)
}

/// Asks where to save a patch; `title` becomes the suggested file name.
fn ask_patch_file(title: &str) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter("Patch", &["patch"])
        .set_file_name(patch_file_name(title))
        .save_file()
}

/// `title` without what file names cannot have.
fn patch_file_name(title: &str) -> String {
    let safe = |c: char| if c.is_alphanumeric() { c } else { '-' };
    let name: String = title.chars().take(60).map(safe).collect();
    let words: Vec<&str> = name.split('-').filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return "changes.patch".into();
    }
    format!("{}.patch", words.join("-"))
}

/// Adds files to `.gitignore`, each as an exact path from the repository's root.
fn add_to_gitignore(file: &Path, paths: &[String]) -> std::io::Result<()> {
    let old = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    std::fs::write(file, with_ignored(&old, paths))
}

fn with_ignored(old: &str, paths: &[String]) -> String {
    let eol = if old.contains("\r\n") { "\r\n" } else { "\n" };
    let mut text = old.to_string();
    for path in paths {
        let mut line = String::from("/");
        for ch in path.chars() {
            // Characters git would read as a pattern.
            if matches!(ch, '*' | '?' | '[' | '\\') {
                line.push('\\');
            }
            line.push(ch);
        }
        if line.ends_with(' ') {
            line.insert(line.len() - 1, '\\');
        }
        if old.lines().any(|l| l == line) {
            continue;
        }
        if !text.is_empty() && !text.ends_with('\n') {
            text.push_str(eol);
        }
        text.push_str(&line);
        text.push_str(eol);
    }
    text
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

/// The repository tabs to reopen and the index of the active one.
fn load_session() -> (Vec<PathBuf>, usize) {
    read_config("session.txt").map_or((Vec::new(), 0), |text| parse_session(&text))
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
    let paths: Vec<&Path> = tabs.iter().map(|t| t.repo_path.as_path()).collect();
    write_config("session.txt", &session_text(&paths, active));
}

fn load_recent_repos() -> Vec<PathBuf> {
    let text = read_config("recent.txt").unwrap_or_default();
    let lines = text.lines().filter(|l| !l.trim().is_empty());
    lines.take(MAX_RECENT).map(PathBuf::from).collect()
}

fn save_recent_repos(list: &[PathBuf]) {
    let text: String = list.iter().map(|p| format!("{}\n", p.display())).collect();
    write_config("recent.txt", &text);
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

    #[test]
    fn progress_lines_replace_each_other() {
        let mut out = Output::default();
        for line in [
            "git push",
            "Counting objects:  50% (1/2)",
            "Counting objects: 100% (2/2), done.",
            "Writing objects: 100% (2/2), done.",
            "To origin",
        ] {
            out.push(line.into());
        }
        assert_eq!(out.0.len(), 4);
        assert_eq!(out.0[1], "Counting objects: 100% (2/2), done.");
        for i in 0..2 * Output::LINES {
            out.push(format!("line {i}"));
        }
        assert_eq!(out.0.len(), Output::LINES);
    }

    #[test]
    fn patch_names_are_file_names() {
        let name = patch_file_name;
        assert_eq!(name("Sửa lỗi: a/b \\ c?"), "Sửa-lỗi-a-b-c.patch");
        assert_eq!(name("../.."), "changes.patch");
    }

    #[test]
    fn ignored_paths_are_exact_and_added_once() {
        let paths = ["a/b.txt".to_string(), "x[1]*.log".to_string()];
        let text = with_ignored("target", &paths);
        assert_eq!(text, "target\n/a/b.txt\n/x\\[1]\\*.log\n");
        assert_eq!(with_ignored(&text, &paths), text);
        assert_eq!(with_ignored("t\r\n", &paths[..1]), "t\r\n/a/b.txt\r\n");
    }
}

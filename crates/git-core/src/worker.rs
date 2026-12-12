//! Two background threads keep the UI thread free:
//!
//! * **read** – snapshots (status, refs, log + graph) and diffs, all in-process through libgit2.
//!   A newer request of the same kind supersedes older ones: queued stale requests are skipped,
//!   a running diff stops between files, and stale results are never sent.
//! * **write** – mutations, one at a time and in order. Remote/hook commands run `git.exe` and are
//!   killed when the user cancels.
//!
//! Mutations do not reload anything themselves: the UI asks the read thread for a fresh snapshot
//! when `MutationFinished` arrives, so an older in-flight snapshot can never overwrite a newer one.

use crate::cancel::{CancelSource, CancelToken};
use crate::error::GitCoreError;
use crate::models::{DiffFile, RepoSnapshot};
use crate::repo::GitEngine;
use crossbeam_channel::{Receiver, Sender, unbounded};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Instant;

#[derive(Debug, Clone)]
pub enum WorkerRequest {
    LoadSnapshot {
        token: CancelToken,
        repo_path: PathBuf,
        commit_limit: usize,
        branch_filter: Option<String>,
    },
    LoadWorkingDiff {
        token: CancelToken,
        repo_path: PathBuf,
        file_paths: Vec<String>,
        staged: bool,
    },
    LoadCommitDiff {
        token: CancelToken,
        repo_path: PathBuf,
        commit_oid: String,
        /// Load just this file (one the budgeted commit diff left out).
        only_file: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub enum MutationAction {
    StageFile(String),
    UnstageFile(String),
    /// Several files at once (a folder of the tree view).
    StagePaths(Vec<String>),
    UnstagePaths(Vec<String>),
    StageAll,
    UnstageAll,
    DiscardFile(String),
    DiscardPaths(Vec<String>),
    ApplyHunk {
        raw_patch: String,
        stage: bool,
    },
    DiscardHunk {
        raw_patch: String,
    },
    /// Stage / unstage / discard only some lines of a hunk.
    ApplyLines {
        raw_patch: String,
        lines: Vec<usize>,
        mode: crate::partial::LineMode,
    },
    Commit {
        message: String,
        amend: bool,
        push_after: bool,
    },
    Checkout(String),
    CreateBranch {
        name: String,
        checkout: bool,
    },
    DeleteBranch(String),
    StashSave {
        message: Option<String>,
        include_untracked: bool,
    },
    StashApply {
        index: usize,
        pop: bool,
    },
    StashDrop(usize),
    GitCli(Vec<String>),
}

impl MutationAction {
    /// True for actions that spawn `git.exe` and may run for a long time (network, hooks).
    pub fn is_remote(&self) -> bool {
        matches!(
            self,
            Self::GitCli(_)
                | Self::Commit {
                    push_after: true,
                    ..
                }
        )
    }
}

struct MutationRequest {
    token: CancelToken,
    label: String,
    repo_path: PathBuf,
    action: MutationAction,
}

#[derive(Debug)]
pub enum WorkerResponse {
    SnapshotLoaded {
        gen_id: u64,
        repo_path: PathBuf,
        elapsed_ms: u128,
        /// Boxed: a snapshot is large and the other responses are small.
        result: crate::error::Result<Box<RepoSnapshot>>,
    },
    WorkingDiffLoaded {
        gen_id: u64,
        repo_path: PathBuf,
        file_paths: Vec<String>,
        staged: bool,
        elapsed_ms: u128,
        result: crate::error::Result<Vec<DiffFile>>,
    },
    CommitDiffLoaded {
        gen_id: u64,
        repo_path: PathBuf,
        commit_oid: String,
        only_file: Option<String>,
        elapsed_ms: u128,
        result: crate::error::Result<Vec<DiffFile>>,
    },
    MutationFinished {
        label: String,
        repo_path: PathBuf,
        elapsed_ms: u128,
        cancelled: bool,
        output: std::result::Result<String, String>,
    },
}

/// Supersession is per repository: a request for one tab never cancels another tab's work.
#[derive(Debug, Clone, Default)]
struct RepoSources {
    snapshots: CancelSource,
    diffs: CancelSource,
}

pub struct RepoWorker {
    read_tx: Sender<WorkerRequest>,
    write_tx: Sender<MutationRequest>,
    pub rx: Receiver<WorkerResponse>,
    sources: Mutex<HashMap<PathBuf, RepoSources>>,
    mutations: CancelSource,
}

impl RepoWorker {
    pub fn spawn(on_wake: impl Fn() + Send + Sync + Clone + 'static) -> std::io::Result<Self> {
        let (read_tx, read_rx) = unbounded::<WorkerRequest>();
        let (write_tx, write_rx) = unbounded::<MutationRequest>();
        let (res_tx, res_rx) = unbounded::<WorkerResponse>();

        let read_res = res_tx.clone();
        let read_wake = on_wake.clone();
        thread::Builder::new()
            .name("fast-git-read".to_string())
            .spawn(move || read_loop(&read_rx, &read_res, &read_wake))?;

        thread::Builder::new()
            .name("fast-git-write".to_string())
            .spawn(move || write_loop(&write_rx, &res_tx, &on_wake))?;

        Ok(Self {
            read_tx,
            write_tx,
            rx: res_rx,
            sources: Mutex::new(HashMap::new()),
            mutations: CancelSource::new(),
        })
    }

    fn sources_for(&self, repo_path: &Path) -> RepoSources {
        self.sources
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(repo_path.to_path_buf())
            .or_default()
            .clone()
    }

    /// Forget a closed tab's repository and cancel its pending reads.
    pub fn forget_repo(&self, repo_path: &Path) {
        if let Some(src) = self
            .sources
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(repo_path)
        {
            src.snapshots.cancel_all();
            src.diffs.cancel_all();
        }
    }

    /// Supersedes every older snapshot request of this repository; returns the id the response
    /// will carry.
    pub fn request_snapshot(
        &self,
        repo_path: PathBuf,
        commit_limit: usize,
        branch_filter: Option<String>,
    ) -> u64 {
        let token = self.sources_for(&repo_path).snapshots.supersede();
        let gen_id = token.id();
        let _ = self.read_tx.send(WorkerRequest::LoadSnapshot {
            token,
            repo_path,
            commit_limit,
            branch_filter,
        });
        gen_id
    }

    /// Supersedes every older diff request (working or commit) of this repository.
    /// Diff of the selected files (one or many) of the staged or unstaged list.
    pub fn request_working_diff(
        &self,
        repo_path: PathBuf,
        file_paths: Vec<String>,
        staged: bool,
    ) -> u64 {
        let token = self.sources_for(&repo_path).diffs.supersede();
        let gen_id = token.id();
        let _ = self.read_tx.send(WorkerRequest::LoadWorkingDiff {
            token,
            repo_path,
            file_paths,
            staged,
        });
        gen_id
    }

    pub fn request_commit_diff(&self, repo_path: PathBuf, commit_oid: String) -> u64 {
        self.send_commit_diff(repo_path, commit_oid, None)
    }

    /// Loads one file of a commit whose budgeted diff left it out (`DiffFile::omitted`).
    pub fn request_commit_file_diff(
        &self,
        repo_path: PathBuf,
        commit_oid: String,
        file: String,
    ) -> u64 {
        self.send_commit_diff(repo_path, commit_oid, Some(file))
    }

    fn send_commit_diff(
        &self,
        repo_path: PathBuf,
        commit_oid: String,
        only_file: Option<String>,
    ) -> u64 {
        let token = self.sources_for(&repo_path).diffs.supersede();
        let gen_id = token.id();
        let _ = self.read_tx.send(WorkerRequest::LoadCommitDiff {
            token,
            repo_path,
            commit_oid,
            only_file,
        });
        gen_id
    }

    /// Queues a mutation. Mutations run in order; none is superseded by a newer one.
    pub fn run_mutation(
        &self,
        label: impl Into<String>,
        repo_path: PathBuf,
        action: MutationAction,
    ) {
        let _ = self.write_tx.send(MutationRequest {
            token: self.mutations.token(),
            label: label.into(),
            repo_path,
            action,
        });
    }

    /// Cancels the running mutation (kills `git.exe`) and every queued one.
    pub fn cancel_mutations(&self) {
        self.mutations.cancel_all();
    }
}

fn read_loop(rx: &Receiver<WorkerRequest>, tx: &Sender<WorkerResponse>, on_wake: &impl Fn()) {
    while let Ok(req) = rx.recv() {
        let t0 = Instant::now();
        let resp = match req {
            WorkerRequest::LoadSnapshot {
                token,
                repo_path,
                commit_limit,
                branch_filter,
            } => {
                if token.is_cancelled() {
                    continue;
                }
                let result =
                    GitEngine::load_snapshot(&repo_path, commit_limit, branch_filter.as_deref())
                        .map(Box::new);
                if token.is_cancelled() {
                    continue;
                }
                WorkerResponse::SnapshotLoaded {
                    gen_id: token.id(),
                    repo_path,
                    elapsed_ms: t0.elapsed().as_millis(),
                    result,
                }
            }
            WorkerRequest::LoadWorkingDiff {
                token,
                repo_path,
                file_paths,
                staged,
            } => {
                if token.is_cancelled() {
                    continue;
                }
                let result = GitEngine::diff_working_files_cancellable(
                    &repo_path,
                    &file_paths,
                    staged,
                    &token,
                );
                if token.is_cancelled() {
                    continue;
                }
                WorkerResponse::WorkingDiffLoaded {
                    gen_id: token.id(),
                    repo_path,
                    file_paths,
                    staged,
                    elapsed_ms: t0.elapsed().as_millis(),
                    result,
                }
            }
            WorkerRequest::LoadCommitDiff {
                token,
                repo_path,
                commit_oid,
                only_file,
            } => {
                if token.is_cancelled() {
                    continue;
                }
                let result = GitEngine::diff_commit_cancellable(
                    &repo_path,
                    &commit_oid,
                    only_file.as_deref(),
                    &token,
                );
                if token.is_cancelled() {
                    continue;
                }
                WorkerResponse::CommitDiffLoaded {
                    gen_id: token.id(),
                    repo_path,
                    commit_oid,
                    only_file,
                    elapsed_ms: t0.elapsed().as_millis(),
                    result,
                }
            }
        };
        if tx.send(resp).is_err() {
            break;
        }
        on_wake();
    }
}

fn write_loop(rx: &Receiver<MutationRequest>, tx: &Sender<WorkerResponse>, on_wake: &impl Fn()) {
    while let Ok(req) = rx.recv() {
        let t0 = Instant::now();
        let (cancelled, output) = if req.token.is_cancelled() {
            (true, Err("cancelled before it started".to_string()))
        } else {
            match execute_mutation(&req.repo_path, req.action, &req.token) {
                Ok(out) => (false, Ok(out)),
                Err(GitCoreError::Cancelled) => (true, Err("cancelled".to_string())),
                Err(e) => (false, Err(e.to_string())),
            }
        };
        let resp = WorkerResponse::MutationFinished {
            label: req.label,
            repo_path: req.repo_path,
            elapsed_ms: t0.elapsed().as_millis(),
            cancelled,
            output,
        };
        if tx.send(resp).is_err() {
            break;
        }
        on_wake();
    }
}

fn execute_mutation(
    repo_path: &Path,
    action: MutationAction,
    cancel: &CancelToken,
) -> crate::error::Result<String> {
    Ok(match action {
        MutationAction::StageFile(p) => {
            GitEngine::stage_file(repo_path, &p)?;
            format!("Staged {p}")
        }
        MutationAction::UnstageFile(p) => {
            GitEngine::unstage_file(repo_path, &p)?;
            format!("Unstaged {p}")
        }
        MutationAction::StagePaths(files) => {
            GitEngine::stage_paths(repo_path, &files)?;
            format!("Staged {} file(s)", files.len())
        }
        MutationAction::UnstagePaths(files) => {
            GitEngine::unstage_paths(repo_path, &files)?;
            format!("Unstaged {} file(s)", files.len())
        }
        MutationAction::StageAll => {
            GitEngine::stage_all(repo_path)?;
            "Staged all changes".to_string()
        }
        MutationAction::UnstageAll => {
            GitEngine::unstage_all(repo_path)?;
            "Unstaged all changes".to_string()
        }
        MutationAction::DiscardFile(p) => {
            GitEngine::discard_file(repo_path, &p)?;
            format!("Discarded {p}")
        }
        MutationAction::DiscardPaths(files) => {
            GitEngine::discard_paths(repo_path, &files)?;
            format!("Discarded {} file(s)", files.len())
        }
        MutationAction::ApplyHunk { raw_patch, stage } => {
            GitEngine::apply_hunk_patch(repo_path, &raw_patch, stage)?;
            if stage {
                "Staged hunk"
            } else {
                "Unstaged hunk"
            }
            .to_string()
        }
        MutationAction::ApplyLines {
            raw_patch,
            lines,
            mode,
        } => {
            GitEngine::apply_lines(repo_path, &raw_patch, &lines, mode)?;
            let n = lines.len();
            let verb = match mode {
                crate::partial::LineMode::Stage => "Staged",
                crate::partial::LineMode::Unstage => "Unstaged",
                crate::partial::LineMode::Discard => "Discarded",
            };
            format!("{verb} {n} line(s)")
        }
        MutationAction::DiscardHunk { raw_patch } => {
            GitEngine::discard_hunk_patch(repo_path, &raw_patch)?;
            "Discarded hunk".to_string()
        }
        MutationAction::Commit {
            message,
            amend,
            push_after,
        } => {
            let oid = GitEngine::commit(repo_path, &message, amend)?;
            let short: String = oid.chars().take(7).collect();
            if push_after {
                match GitEngine::run_git_cli_cancellable(repo_path, &["push"], cancel) {
                    Ok(push_out) => format!("Committed {short} & pushed:\n{push_out}"),
                    Err(GitCoreError::Cancelled) => {
                        format!("Committed {short}; push cancelled")
                    }
                    Err(e) => {
                        return Err(GitCoreError::InvalidArgument(format!(
                            "Committed {short}, push failed: {e}"
                        )));
                    }
                }
            } else {
                format!("Created commit {short}")
            }
        }
        MutationAction::Checkout(r) => {
            GitEngine::checkout_ref(repo_path, &r)?;
            format!("Checked out {r}")
        }
        MutationAction::CreateBranch { name, checkout } => {
            GitEngine::create_branch(repo_path, &name, checkout)?;
            format!("Created branch {name}")
        }
        MutationAction::DeleteBranch(name) => {
            GitEngine::delete_local_branch(repo_path, &name)?;
            format!("Deleted branch {name}")
        }
        MutationAction::StashSave {
            message,
            include_untracked,
        } => {
            GitEngine::stash_save(repo_path, message.as_deref(), include_untracked)?;
            "Saved stash".to_string()
        }
        MutationAction::StashApply { index, pop } => {
            GitEngine::stash_apply(repo_path, index, pop)?;
            if pop {
                format!("Popped stash@{{{index}}}")
            } else {
                format!("Applied stash@{{{index}}}")
            }
        }
        MutationAction::StashDrop(index) => {
            GitEngine::stash_drop(repo_path, index)?;
            format!("Dropped stash@{{{index}}}")
        }
        MutationAction::GitCli(args) => {
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            GitEngine::run_git_cli_cancellable(repo_path, &refs, cancel)?
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn cancel_kills_a_running_git_command() {
        let dir = tempfile::TempDir::new().expect("tmp");
        git2::Repository::init(dir.path()).expect("init");
        let worker = RepoWorker::spawn(|| {}).expect("spawn");
        // An alias that runs `sleep 30` through git's shell: long-running, no network needed.
        worker.run_mutation(
            "Slow",
            dir.path().to_path_buf(),
            MutationAction::GitCli(vec![
                "-c".into(),
                "alias.slow=!sleep 30".into(),
                "slow".into(),
            ]),
        );
        thread::sleep(Duration::from_millis(400));
        let t0 = Instant::now();
        worker.cancel_mutations();
        let resp = worker
            .rx
            .recv_timeout(Duration::from_secs(10))
            .expect("response");
        match resp {
            WorkerResponse::MutationFinished { cancelled, .. } => {
                assert!(cancelled, "expected cancelled");
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "cancel was not prompt"
        );
    }

    #[test]
    fn stale_snapshot_requests_are_dropped() {
        let dir = tempfile::TempDir::new().expect("tmp");
        git2::Repository::init(dir.path()).expect("init");
        let worker = RepoWorker::spawn(|| {}).expect("spawn");
        let mut last = 0;
        for _ in 0..20 {
            last = worker.request_snapshot(dir.path().to_path_buf(), 10, None);
        }
        let mut seen = Vec::new();
        while let Ok(resp) = worker.rx.recv_timeout(Duration::from_millis(1500)) {
            if let WorkerResponse::SnapshotLoaded { gen_id, .. } = resp {
                seen.push(gen_id);
            }
        }
        assert_eq!(seen.last(), Some(&last), "newest request must answer");
        assert!(
            seen.len() < 20,
            "stale requests should be skipped: {seen:?}"
        );
    }

    #[test]
    fn one_repo_does_not_cancel_another() {
        let a = tempfile::TempDir::new().expect("tmp");
        let b = tempfile::TempDir::new().expect("tmp");
        git2::Repository::init(a.path()).expect("init");
        git2::Repository::init(b.path()).expect("init");
        let worker = RepoWorker::spawn(|| {}).expect("spawn");
        worker.request_snapshot(a.path().to_path_buf(), 10, None);
        worker.request_snapshot(b.path().to_path_buf(), 10, None);
        let mut answered = std::collections::HashSet::new();
        while let Ok(resp) = worker.rx.recv_timeout(Duration::from_millis(1500)) {
            if let WorkerResponse::SnapshotLoaded { repo_path, .. } = resp {
                answered.insert(repo_path);
            }
        }
        assert_eq!(answered.len(), 2, "both tabs must get their snapshot");
    }
}

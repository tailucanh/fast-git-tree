use crate::cancel::CancelToken;
use crate::diff::{ParseOptions, parse_git2_diff};
use crate::error::{GitCoreError, Result};
use crate::graph::compute_graph_layout;
use crate::models::{
    CommitEntry, CommitLog, DiffFile, FileChangeKind, GraphRow, LogQuery, LogScope, RefKind,
    RefLabel, RemoteInfo, RepoSnapshot, RepoStatus, RepoSummary, SearchKind, StashEntry,
    StatusEntry,
};
use crate::partial::{LineMode, select_lines};
use git2::build::CheckoutBuilder;
use git2::{
    ApplyLocation, BranchType, DiffOptions, Oid, Repository, RepositoryState, ResetType, Sort,
    Status, StatusOptions,
};
use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Ref labels keyed by the commit oid they point at (annotated tags peeled).
pub type RefsByOid = HashMap<String, Vec<RefLabel>>;

/// Lines of a commit diff loaded up front; files past this load when the user opens them.
pub const COMMIT_LINE_BUDGET: usize = 30_000;

pub struct GitEngine;

/// The index entry of a file as it is in `HEAD`.
fn head_index_entry(path: &str, entry: &git2::TreeEntry<'_>) -> git2::IndexEntry {
    let zero = git2::IndexTime::new(0, 0);
    git2::IndexEntry {
        ctime: zero,
        mtime: zero,
        dev: 0,
        ino: 0,
        mode: entry.filemode().unsigned_abs(),
        uid: 0,
        gid: 0,
        file_size: 0,
        id: entry.id(),
        flags: 0,
        flags_extended: 0,
        path: path.as_bytes().to_vec(),
    }
}

impl GitEngine {
    /// Branch, ahead/behind and change counts for the repository list.
    pub fn repo_summary(path: &Path) -> Result<RepoSummary> {
        let repo = Self::open_repo(path)?;
        let status = Self::read_status(&repo)?;
        let mut changed: BTreeSet<&str> = BTreeSet::new();
        let mut untracked = 0;
        for e in status.staged.iter().chain(&status.unstaged) {
            if e.kind == FileChangeKind::Untracked {
                untracked += 1;
            } else {
                changed.insert(&e.path);
            }
        }
        Ok(RepoSummary {
            branch: if status.is_detached {
                None
            } else {
                status.head_branch.clone()
            },
            ahead: status.ahead,
            behind: status.behind,
            changed: changed.len(),
            untracked,
        })
    }

    /// Root of the git work tree that contains `path` (for "Add repository"), if any.
    pub fn work_tree_root(path: &Path) -> Option<std::path::PathBuf> {
        let repo = Repository::discover(path).ok()?;
        repo.workdir().map(Path::to_path_buf)
    }

    /// Values of `keys` in the repository's effective configuration; unset keys are left out.
    /// The subtrees linked in the repository's configuration.
    pub fn subtrees(path: &Path) -> Vec<crate::ops::Subtree> {
        let config = Self::run_git_cli(path, &["config", "--local", "--get-regexp", r"^subtree\."]);
        crate::ops::parse_subtrees(&config.unwrap_or_default())
    }

    /// True when the repository's pre-push hook runs Git LFS, i.e. `git lfs install` was run
    /// for it (or it was cloned with LFS set up).
    pub fn lfs_ready(path: &Path) -> bool {
        let Ok(repo) = Self::open_repo(path) else {
            return false;
        };
        let base = repo.workdir().unwrap_or_else(|| repo.path()).to_path_buf();
        let hooks = repo
            .config()
            .ok()
            .and_then(|c| c.get_path("core.hooksPath").ok());
        let hooks = hooks.map_or_else(|| repo.commondir().join("hooks"), |p| base.join(p));
        let hook = std::fs::read_to_string(hooks.join("pre-push")).unwrap_or_default();
        hook.contains("git lfs") || hook.contains("git-lfs")
    }

    pub fn config_values(path: &Path, keys: &[&str]) -> HashMap<String, String> {
        let Ok(config) = Self::open_repo(path).and_then(|r| Ok(r.config()?)) else {
            return HashMap::new();
        };
        keys.iter()
            .filter_map(|k| Some(((*k).to_string(), config.get_string(k).ok()?)))
            .collect()
    }

    pub fn open_repo(path: &Path) -> Result<Repository> {
        Repository::discover(path).map_err(|e| {
            if e.code() == git2::ErrorCode::NotFound {
                GitCoreError::NotARepo(path.display().to_string())
            } else {
                GitCoreError::Git2(e)
            }
        })
    }

    pub fn canonical_workdir(repo: &Repository) -> String {
        repo.workdir()
            .unwrap_or_else(|| repo.path())
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_string()
    }

    pub fn load_snapshot(path: &Path, query: &LogQuery) -> Result<RepoSnapshot> {
        let mut repo = Self::open_repo(path)?;
        let status = Self::read_status(&repo)?;
        let (branches, tags, ref_map) = Self::read_refs(&repo)?;
        let stashes = Self::read_stashes(&mut repo)?;
        let dirty = !status.staged.is_empty() || !status.unstaged.is_empty();
        let log = Self::read_commits(&repo, &ref_map, query, dirty)?;
        let remotes = Self::read_remotes(&repo);
        let submodules = repo
            .submodules()
            .map(|subs| {
                subs.iter()
                    .map(|s| s.path().to_string_lossy().replace('\\', "/"))
                    .collect()
            })
            .unwrap_or_default();
        let config = repo.config().and_then(|mut c| c.snapshot()).ok();
        let config_text = |key: &str| {
            config
                .as_ref()
                .and_then(|c| c.get_string(key).ok())
                .unwrap_or_default()
        };
        let prepared_message = (repo.state() != RepositoryState::Clean)
            .then(|| repo.message().ok())
            .flatten()
            .map(|m| strip_comment_lines(&m));

        Ok(RepoSnapshot {
            status,
            branches,
            tags,
            stashes,
            commits: log.commits,
            has_more_commits: log.has_more,
            remotes,
            submodules,
            user_name: config_text("user.name"),
            user_email: config_text("user.email"),
            worktree_row: log.worktree_row,
            prepared_message,
        })
    }

    pub fn read_status(repo: &Repository) -> Result<RepoStatus> {
        let repo_root = Self::canonical_workdir(repo);
        let head_ref = repo.head().ok();
        let is_detached = repo.head_detached().unwrap_or(false);
        let head_oid = head_ref
            .as_ref()
            .and_then(|h| h.target())
            .map(|o| o.to_string());
        let head_branch = if is_detached {
            None
        } else {
            head_ref
                .as_ref()
                .and_then(|h| h.shorthand())
                .map(ToString::to_string)
        };

        let mut ahead = 0usize;
        let mut behind = 0usize;
        if let (Some(local_oid), Some(branch_name)) =
            (head_ref.as_ref().and_then(|h| h.target()), &head_branch)
            && let Ok(local_branch) = repo.find_branch(branch_name, BranchType::Local)
            && let Ok(upstream) = local_branch.upstream()
            && let Some(up_oid) = upstream.get().target()
            && let Ok((a, b)) = repo.graph_ahead_behind(local_oid, up_oid)
        {
            ahead = a;
            behind = b;
        }

        let mut opts = StatusOptions::new();
        opts.include_untracked(true)
            .recurse_untracked_dirs(true)
            .renames_head_to_index(true)
            .renames_index_to_workdir(true)
            .include_ignored(false);

        let statuses = repo.statuses(Some(&mut opts))?;
        let mut staged = Vec::new();
        let mut unstaged = Vec::new();

        for entry in statuses.iter() {
            let st = entry.status();
            let path = entry.path().unwrap_or("").replace('\\', "/");

            if st.intersects(
                Status::INDEX_NEW
                    | Status::INDEX_MODIFIED
                    | Status::INDEX_DELETED
                    | Status::INDEX_RENAMED
                    | Status::INDEX_TYPECHANGE,
            ) {
                let kind = if st.contains(Status::INDEX_NEW) {
                    FileChangeKind::Added
                } else if st.contains(Status::INDEX_DELETED) {
                    FileChangeKind::Deleted
                } else if st.contains(Status::INDEX_RENAMED) {
                    FileChangeKind::Renamed
                } else if st.contains(Status::INDEX_TYPECHANGE) {
                    FileChangeKind::TypeChange
                } else {
                    FileChangeKind::Modified
                };
                let old_path = entry
                    .head_to_index()
                    .and_then(|d| d.old_file().path())
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .filter(|p| p != &path);

                staged.push(StatusEntry {
                    path: path.clone(),
                    old_path,
                    kind,
                    staged: true,
                });
            }

            if st.contains(Status::CONFLICTED) {
                unstaged.push(StatusEntry {
                    path,
                    old_path: None,
                    kind: FileChangeKind::Conflicted,
                    staged: false,
                });
            } else if st.intersects(
                Status::WT_NEW
                    | Status::WT_MODIFIED
                    | Status::WT_DELETED
                    | Status::WT_RENAMED
                    | Status::WT_TYPECHANGE,
            ) {
                let kind = if st.contains(Status::WT_NEW) {
                    FileChangeKind::Untracked
                } else if st.contains(Status::WT_DELETED) {
                    FileChangeKind::Deleted
                } else if st.contains(Status::WT_RENAMED) {
                    FileChangeKind::Renamed
                } else if st.contains(Status::WT_TYPECHANGE) {
                    FileChangeKind::TypeChange
                } else {
                    FileChangeKind::Modified
                };
                let old_path = entry
                    .index_to_workdir()
                    .and_then(|d| d.old_file().path())
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .filter(|p| p != &path);

                unstaged.push(StatusEntry {
                    path,
                    old_path,
                    kind,
                    staged: false,
                });
            }
        }

        let repo_state = match repo.state() {
            RepositoryState::Clean => "clean",
            RepositoryState::Merge => "merge",
            RepositoryState::Revert | RepositoryState::RevertSequence => "revert",
            RepositoryState::CherryPick | RepositoryState::CherryPickSequence => "cherry-pick",
            RepositoryState::Bisect => "bisect",
            RepositoryState::Rebase
            | RepositoryState::RebaseInteractive
            | RepositoryState::RebaseMerge => "rebase",
            RepositoryState::ApplyMailbox | RepositoryState::ApplyMailboxOrRebase => "patch",
        }
        .to_string();

        Ok(RepoStatus {
            repo_root,
            head_branch,
            head_oid,
            is_detached,
            repo_state,
            ahead,
            behind,
            staged,
            unstaged,
        })
    }

    /// Returns `(branches, tags, labels by target commit oid)`.
    pub fn read_refs(repo: &Repository) -> Result<(Vec<RefLabel>, Vec<RefLabel>, RefsByOid)> {
        let mut branches = Vec::new();
        let mut tags = Vec::new();
        let mut by_oid: HashMap<String, Vec<RefLabel>> = HashMap::new();

        let head_name = repo
            .head()
            .ok()
            .and_then(|h| h.name().map(ToString::to_string));

        for branch_res in repo.branches(None)? {
            let (branch, btype) = branch_res?;
            let Some(name) = branch.name()?.map(ToString::to_string) else {
                continue;
            };
            let full_name = branch.get().name().unwrap_or(&name).to_string();
            let target_oid = branch
                .get()
                .resolve()
                .ok()
                .and_then(|r| r.target())
                .map(|o| o.to_string())
                .unwrap_or_default();
            if target_oid.is_empty() {
                continue;
            }

            let is_head = head_name.as_deref() == Some(full_name.as_str());
            let mut upstream = None;
            let mut ahead = 0usize;
            let mut behind = 0usize;

            if btype == BranchType::Local
                && let Ok(up) = branch.upstream()
            {
                upstream = up.name().ok().flatten().map(ToString::to_string);
                if let (Ok(local_oid), Some(up_oid)) =
                    (Oid::from_str(&target_oid), up.get().target())
                    && let Ok((a, b)) = repo.graph_ahead_behind(local_oid, up_oid)
                {
                    ahead = a;
                    behind = b;
                }
            }

            let label = RefLabel {
                name,
                full_name,
                kind: match btype {
                    BranchType::Local => RefKind::LocalBranch,
                    BranchType::Remote => RefKind::RemoteBranch,
                },
                target_oid: target_oid.clone(),
                is_head,
                upstream,
                ahead,
                behind,
            };
            by_oid.entry(target_oid).or_default().push(label.clone());
            branches.push(label);
        }

        repo.tag_foreach(|oid, raw_name| {
            let full_name = String::from_utf8_lossy(raw_name).to_string();
            let short = full_name
                .strip_prefix("refs/tags/")
                .unwrap_or(&full_name)
                .to_string();
            let target_oid = repo
                .find_object(oid, None)
                .and_then(|o| o.peel_to_commit())
                .map(|c| c.id().to_string())
                .unwrap_or_else(|_| oid.to_string());

            let label = RefLabel {
                name: short,
                full_name,
                kind: RefKind::Tag,
                target_oid: target_oid.clone(),
                is_head: false,
                upstream: None,
                ahead: 0,
                behind: 0,
            };
            by_oid.entry(target_oid).or_default().push(label.clone());
            tags.push(label);
            true
        })?;

        branches.sort_by(|a, b| a.name.cmp(&b.name));
        tags.sort_by(|a, b| a.name.cmp(&b.name));

        Ok((branches, tags, by_oid))
    }

    pub fn read_stashes(repo: &mut Repository) -> Result<Vec<StashEntry>> {
        let mut stashes = Vec::new();
        repo.stash_foreach(|index, message, oid| {
            stashes.push(StashEntry {
                index,
                message: message.to_string(),
                oid: oid.to_string(),
            });
            true
        })?;
        Ok(stashes)
    }

    fn read_remotes(repo: &Repository) -> Vec<RemoteInfo> {
        let Ok(names) = repo.remotes() else {
            return Vec::new();
        };
        names
            .iter()
            .flatten()
            .map(|name| RemoteInfo {
                name: name.to_string(),
                url: repo
                    .find_remote(name)
                    .ok()
                    .and_then(|r| r.url().map(ToString::to_string))
                    .unwrap_or_default(),
            })
            .collect()
    }

    /// Commits whose message, author or changes match `query`, newest first; or the history
    /// of one file. Runs `git log`, so matching follows git's own rules.
    pub fn search_commits(
        path: &Path,
        kind: SearchKind,
        query: &str,
        limit: usize,
        cancel: &CancelToken,
    ) -> Result<Vec<CommitEntry>> {
        let max = format!("--max-count={limit}");
        let mut args = vec!["--literal-pathspecs", "log", "--format=%H", &max];
        let pattern;
        match kind {
            SearchKind::FileHistory => args.extend(["--follow", "--", query]),
            _ => {
                args.extend(["--exclude=refs/stash", "--all", "--fixed-strings", "-i"]);
                pattern = match kind {
                    SearchKind::Author => format!("--author={query}"),
                    SearchKind::FileChanges => format!("-S{query}"),
                    _ => format!("--grep={query}"),
                };
                args.push(&pattern);
            }
        }
        let out = Self::run_git_cli_cancellable(path, &args, cancel)?;
        let repo = Self::open_repo(path)?;
        let (_, _, refs) = Self::read_refs(&repo)?;
        out.lines()
            .filter_map(|line| Oid::from_str(line.trim()).ok())
            .map(|oid| {
                let mut entry = commit_entry(&repo.find_commit(oid)?);
                entry.refs = refs.get(&entry.oid).cloned().unwrap_or_default();
                Ok(entry)
            })
            .collect()
    }

    /// The log `query` asks for. With `with_worktree`, also the graph row of the uncommitted
    /// changes (a virtual child of HEAD above the first commit).
    pub fn read_commits(
        repo: &Repository,
        ref_map: &RefsByOid,
        query: &LogQuery,
        with_worktree: bool,
    ) -> Result<CommitLog> {
        if repo.is_empty().unwrap_or(true) {
            return Ok(CommitLog::default());
        }

        let mut revwalk = repo.revwalk()?;
        revwalk.set_sorting(if query.date_order {
            Sort::TOPOLOGICAL | Sort::TIME
        } else {
            Sort::TOPOLOGICAL
        })?;

        match &query.scope {
            LogScope::Ref(name) => {
                if let Ok(obj) = repo.revparse_single(name) {
                    revwalk.push(obj.id())?;
                }
            }
            LogScope::CurrentBranch => {
                // HEAD may have no commit yet: then the log is empty.
                let _ = revwalk.push_head();
                if query.show_remotes
                    && let Ok(head) = repo.head()
                    && head.is_branch()
                    && let Ok(upstream) = git2::Branch::wrap(head).upstream()
                    && let Some(oid) = upstream.get().target()
                {
                    revwalk.push(oid)?;
                }
            }
            LogScope::AllBranches => {
                let _ = revwalk.push_head();
                let _ = revwalk.push_glob("refs/heads/*");
                let _ = revwalk.push_glob("refs/tags/*");
                if query.show_remotes {
                    let _ = revwalk.push_glob("refs/remotes/*");
                }
            }
        }

        let mut commits = Vec::with_capacity(query.limit.min(512));
        let mut has_more = false;
        for (idx, oid) in revwalk.enumerate() {
            if idx >= query.limit {
                has_more = true;
                break;
            }
            let mut entry = commit_entry(&repo.find_commit(oid?)?);
            entry.refs = ref_map.get(&entry.oid).cloned().unwrap_or_default();
            commits.push(entry);
        }

        let mut graph_inputs = Vec::with_capacity(commits.len() + 1);
        let head = repo
            .head()
            .ok()
            .and_then(|h| h.target())
            .map(|o| o.to_string())
            .filter(|h| with_worktree && commits.iter().any(|c| &c.oid == h));
        let has_worktree_row = head.is_some();
        if let Some(head) = head {
            graph_inputs.push((String::new(), vec![head]));
        }
        graph_inputs.extend(commits.iter().map(|c| (c.oid.clone(), c.parents.clone())));
        let mut rows = compute_graph_layout(&graph_inputs).into_iter();
        let worktree_row = if has_worktree_row { rows.next() } else { None };
        for (commit, row) in commits.iter_mut().zip(rows) {
            commit.graph = row;
        }

        Ok(CommitLog {
            commits,
            has_more,
            worktree_row,
        })
    }

    pub fn diff_working_file(path: &Path, file_path: &str, staged: bool) -> Result<Vec<DiffFile>> {
        Self::diff_working_file_cancellable(path, file_path, staged, &CancelToken::never())
    }

    pub fn diff_working_file_cancellable(
        path: &Path,
        file_path: &str,
        staged: bool,
        cancel: &CancelToken,
    ) -> Result<Vec<DiffFile>> {
        Self::diff_working_files_cancellable(path, &[file_path], staged, cancel)
    }

    /// Staged (index vs HEAD) or unstaged (workdir vs index) diff of `files`.
    ///
    /// With more than one file the hunks are loaded up to `COMMIT_LINE_BUDGET` lines, like a
    /// commit diff; files past it come back with `omitted = true`.
    pub fn diff_working_files_cancellable<S: AsRef<str>>(
        path: &Path,
        files: &[S],
        staged: bool,
        cancel: &CancelToken,
    ) -> Result<Vec<DiffFile>> {
        let repo = Self::open_repo(path)?;
        let mut opts = DiffOptions::new();
        // Exact paths: a file named `a[1].txt` or `*.md` must not be read as a glob.
        for file in files {
            opts.pathspec(file.as_ref());
        }
        opts.disable_pathspec_match(true).context_lines(3);

        let diff = if staged {
            let head_tree = repo.head().ok().and_then(|h| h.peel_to_tree().ok());
            repo.diff_tree_to_index(head_tree.as_ref(), None, Some(&mut opts))?
        } else {
            opts.include_untracked(true)
                .show_untracked_content(true)
                .recurse_untracked_dirs(true);
            repo.diff_index_to_workdir(None, Some(&mut opts))?
        };

        let parse = ParseOptions {
            line_budget: (files.len() > 1).then_some(COMMIT_LINE_BUDGET),
            with_patches: true,
        };
        let mut out = parse_git2_diff(&diff, parse, cancel)?;
        if !staged {
            for file in &mut out {
                if file.kind == FileChangeKind::Conflicted {
                    Self::fill_conflict(&repo, file, cancel)?;
                }
            }
        }
        Ok(out)
    }

    /// A conflicted file has no single index entry to compare with: show it against HEAD, which
    /// brings the conflict markers into view. Without patches, as no hunk can be staged.
    fn fill_conflict(repo: &Repository, file: &mut DiffFile, cancel: &CancelToken) -> Result<()> {
        let head_tree = repo.head().ok().and_then(|h| h.peel_to_tree().ok());
        let mut opts = DiffOptions::new();
        opts.pathspec(&file.display_path)
            .disable_pathspec_match(true)
            .context_lines(3);
        let diff = repo.diff_tree_to_workdir(head_tree.as_ref(), Some(&mut opts))?;
        let parse = ParseOptions {
            line_budget: None,
            with_patches: false,
        };
        if let Some(found) = parse_git2_diff(&diff, parse, cancel)?.into_iter().next() {
            *file = DiffFile {
                kind: FileChangeKind::Conflicted,
                ..found
            };
        }
        Ok(())
    }

    pub fn diff_commit(path: &Path, commit_oid: &str) -> Result<Vec<DiffFile>> {
        Self::diff_commit_cancellable(path, commit_oid, None, &CancelToken::never())
    }

    /// Diff of a commit against its first parent, with renames detected (like `git show -M`).
    ///
    /// Without `only_file`, hunks are loaded up to `COMMIT_LINE_BUDGET` lines; files past it come
    /// back with `omitted = true`. With `only_file`, just that path is diffed, fully.
    pub fn diff_commit_cancellable(
        path: &Path,
        commit_oid: &str,
        only_file: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<Vec<DiffFile>> {
        Self::diff_commit_with(path, commit_oid, only_file, false, cancel)
    }

    fn diff_commit_with(
        path: &Path,
        commit_oid: &str,
        only_file: Option<&str>,
        with_patches: bool,
        cancel: &CancelToken,
    ) -> Result<Vec<DiffFile>> {
        let repo = Self::open_repo(path)?;
        let oid = Oid::from_str(commit_oid)?;
        let commit = repo.find_commit(oid)?;
        let new_tree = commit.tree()?;
        let old_tree = commit.parent(0).ok().and_then(|p| p.tree().ok());
        let mut opts = DiffOptions::new();
        opts.context_lines(3);
        if let Some(file) = only_file {
            opts.pathspec(file).disable_pathspec_match(true);
        }
        let mut diff =
            repo.diff_tree_to_tree(old_tree.as_ref(), Some(&new_tree), Some(&mut opts))?;
        if cancel.is_cancelled() {
            return Err(GitCoreError::Cancelled);
        }
        if only_file.is_none() {
            diff.find_similar(None)?;
        }
        let parse = ParseOptions {
            line_budget: only_file.is_none().then_some(COMMIT_LINE_BUDGET),
            with_patches,
        };
        parse_git2_diff(&diff, parse, cancel)
    }

    pub fn stage_file(path: &Path, file_path: &str) -> Result<()> {
        Self::stage_paths(path, &[file_path])
    }

    /// Stages several files (e.g. every change under a folder) with one index write.
    pub fn stage_paths<S: AsRef<str>>(path: &Path, files: &[S]) -> Result<()> {
        let repo = Self::open_repo(path)?;
        let mut index = repo.index()?;
        let workdir = repo.workdir().unwrap_or(path).to_path_buf();
        for file in files {
            let file = Path::new(file.as_ref());
            if workdir.join(file).exists() {
                index.add_path(file)?;
            } else {
                index.remove_path(file)?;
            }
        }
        index.write()?;
        Ok(())
    }

    pub fn unstage_file(path: &Path, file_path: &str) -> Result<()> {
        Self::unstage_paths(path, &[file_path])
    }

    pub fn unstage_paths<S: AsRef<str>>(path: &Path, files: &[S]) -> Result<()> {
        let repo = Self::open_repo(path)?;
        if let Ok(head) = repo.head()
            && let Ok(target) = head.peel(git2::ObjectType::Commit)
        {
            // Not `reset_default`: it reads the names as globs, so "[id].tsx" would mean "i.tsx".
            let tree = target.peel_to_tree()?;
            let mut index = repo.index()?;
            for file in files {
                let file = file.as_ref();
                match tree.get_path(Path::new(file)) {
                    Ok(entry) => index.add(&head_index_entry(file, &entry))?,
                    Err(e) if e.code() == git2::ErrorCode::NotFound => {
                        index.remove_path(Path::new(file))?;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            index.write()?;
            return Ok(());
        }
        // Unborn HEAD: remove from index directly
        let mut index = repo.index()?;
        for file in files {
            index.remove_path(Path::new(file.as_ref()))?;
        }
        index.write()?;
        Ok(())
    }

    pub fn stage_all(path: &Path) -> Result<()> {
        let repo = Self::open_repo(path)?;
        let mut index = repo.index()?;
        index.add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)?;
        index.update_all(["*"].iter(), None)?;
        index.write()?;
        Ok(())
    }

    pub fn unstage_all(path: &Path) -> Result<()> {
        let repo = Self::open_repo(path)?;
        if let Ok(head) = repo.head()
            && let Ok(target) = head.peel(git2::ObjectType::Commit)
        {
            repo.reset(&target, ResetType::Mixed, None)?;
            return Ok(());
        }
        let mut index = repo.index()?;
        index.clear()?;
        index.write()?;
        Ok(())
    }

    pub fn discard_file(path: &Path, file_path: &str) -> Result<()> {
        Self::discard_paths(path, &[file_path])
    }

    fn discard_one(repo: &Repository, path: &Path, file_path: &str) -> Result<()> {
        let workdir = repo.workdir().unwrap_or(path);
        let status = repo.status_file(Path::new(file_path))?;
        if status.contains(Status::WT_NEW) {
            let full = workdir.join(file_path);
            if full.is_dir() {
                std::fs::remove_dir_all(full)?;
            } else if full.exists() {
                std::fs::remove_file(full)?;
            }
        } else {
            let mut cb = CheckoutBuilder::new();
            cb.force().disable_pathspec_match(true).path(file_path);
            repo.checkout_index(None, Some(&mut cb))?;
        }
        Ok(())
    }

    /// Puts the files back to their staged version and deletes untracked ones. Like
    /// `git checkout`, refuses (and changes nothing) when one of them has a conflict.
    pub fn discard_paths<S: AsRef<str>>(path: &Path, files: &[S]) -> Result<()> {
        let repo = Self::open_repo(path)?;
        for file in files {
            let file = file.as_ref();
            if repo
                .status_file(Path::new(file))?
                .contains(Status::CONFLICTED)
            {
                return Err(GitCoreError::InvalidArgument(format!(
                    "'{file}' has a conflict: resolve it first, or abort the merge"
                )));
            }
        }
        for file in files {
            Self::discard_one(&repo, path, file.as_ref())?;
        }
        Ok(())
    }

    pub fn apply_hunk_patch(path: &Path, raw_patch: &str, stage: bool) -> Result<()> {
        let repo = Self::open_repo(path)?;
        let patch_text = if stage {
            raw_patch.to_string()
        } else {
            invert_unified_patch(raw_patch)?
        };
        let diff = git2::Diff::from_buffer(patch_text.as_bytes())?;
        repo.apply(&diff, ApplyLocation::Index, None)?;
        Ok(())
    }

    /// Stages, unstages or discards only `lines` (indices into the hunk's `DiffHunk::lines`)
    /// of the one-hunk patch `raw_patch` (from a working-tree diff).
    pub fn apply_lines(
        path: &Path,
        raw_patch: &str,
        lines: &[usize],
        mode: LineMode,
    ) -> Result<()> {
        let selected: BTreeSet<usize> = lines.iter().copied().collect();
        let repo = Self::open_repo(path)?;
        let (patch, location) = match mode {
            LineMode::Stage => (
                select_lines(raw_patch, &selected, false)?,
                ApplyLocation::Index,
            ),
            LineMode::Unstage => (
                invert_unified_patch(&select_lines(raw_patch, &selected, true)?)?,
                ApplyLocation::Index,
            ),
            LineMode::Discard => (
                invert_unified_patch(&select_lines(raw_patch, &selected, true)?)?,
                ApplyLocation::WorkDir,
            ),
        };
        let diff = git2::Diff::from_buffer(patch.as_bytes())?;
        repo.apply(&diff, location, None)?;
        Ok(())
    }

    pub fn discard_hunk_patch(path: &Path, raw_patch: &str) -> Result<()> {
        let repo = Self::open_repo(path)?;
        let reversed = invert_unified_patch(raw_patch)?;
        let diff = git2::Diff::from_buffer(reversed.as_bytes())?;
        repo.apply(&diff, ApplyLocation::WorkDir, None)?;
        Ok(())
    }

    pub fn commit(path: &Path, message: &str, amend: bool) -> Result<String> {
        let trimmed = message.trim();
        if trimmed.is_empty() {
            return Err(GitCoreError::InvalidArgument(
                "commit message cannot be empty".to_string(),
            ));
        }

        let repo = Self::open_repo(path)?;
        let sig = Self::signature(&repo)?;
        let mut index = repo.index()?;
        let tree_oid = index.write_tree()?;
        let tree = repo.find_tree(tree_oid)?;

        let oid = if amend {
            let head_commit = repo.head()?.peel_to_commit()?;
            head_commit.amend(
                Some("HEAD"),
                Some(&sig),
                Some(&sig),
                None,
                Some(trimmed),
                Some(&tree),
            )?
        } else if let Ok(head) = repo.head() {
            let parent = head.peel_to_commit()?;
            repo.commit(Some("HEAD"), &sig, &sig, trimmed, &tree, &[&parent])?
        } else {
            repo.commit(Some("HEAD"), &sig, &sig, trimmed, &tree, &[])?
        };

        Ok(oid.to_string())
    }

    /// Undoes one hunk of `file` as changed by `commit_oid` in the working tree. The hunk is
    /// named by its `@@` header.
    pub fn reverse_commit_hunk(
        path: &Path,
        commit_oid: &str,
        file: &str,
        header: &str,
    ) -> Result<()> {
        let never = CancelToken::never();
        let files = Self::diff_commit_with(path, commit_oid, Some(file), true, &never)?;
        let hunk = files
            .iter()
            .flat_map(|f| &f.hunks)
            .find(|h| h.header == header && !h.raw_patch.is_empty())
            .ok_or_else(|| {
                GitCoreError::InvalidArgument(format!("this hunk of {file} cannot be reversed"))
            })?;
        Self::discard_hunk_patch(path, &hunk.raw_patch)
    }

    /// Commits the index with `git commit`, so hooks, signing and a merge in progress behave
    /// as in a terminal. `flags` are extra `git commit` options.
    pub fn commit_cli(
        path: &Path,
        message: &str,
        flags: &[&str],
        cancel: &CancelToken,
        sink: Option<OutputSink>,
    ) -> Result<String> {
        // Without useConfigOnly git would invent an identity from the machine name.
        let mut args = vec!["-c", "user.useConfigOnly=true", "commit", "--file=-"];
        args.extend(flags);
        let message = message.trim().as_bytes().to_vec();
        let run = GitRun {
            input: Some(message),
            sink,
            ..GitRun::new(path, &args)
        };
        run.output(cancel).map(|(out, err)| joined(&out, &err))
    }

    fn signature(repo: &Repository) -> Result<git2::Signature<'static>> {
        repo.signature().map_err(|_| {
            GitCoreError::InvalidArgument(
                "no committer identity: set user.name and user.email (git config --global)"
                    .to_string(),
            )
        })
    }

    pub fn create_branch(path: &Path, name: &str, checkout: bool) -> Result<()> {
        let repo = Self::open_repo(path)?;
        let head_commit = repo.head()?.peel_to_commit()?;
        let branch = repo.branch(name, &head_commit, false)?;
        if checkout {
            let ref_name = branch
                .get()
                .name()
                .ok_or_else(|| GitCoreError::InvalidArgument("invalid branch name".to_string()))?;
            Self::checkout_ref(path, ref_name)?;
        }
        Ok(())
    }

    pub fn checkout_ref(path: &Path, ref_name: &str) -> Result<()> {
        let repo = Self::open_repo(path)?;
        let (obj, reference) = repo.revparse_ext(ref_name)?;
        let mut cb = CheckoutBuilder::new();
        cb.safe();
        repo.checkout_tree(&obj, Some(&mut cb))?;
        if let Some(r) = reference {
            if let Some(name) = r.name() {
                if name.starts_with("refs/heads/") {
                    repo.set_head(name)?;
                } else {
                    repo.set_head_detached(obj.id())?;
                }
            } else {
                repo.set_head_detached(obj.id())?;
            }
        } else {
            repo.set_head_detached(obj.id())?;
        }
        Ok(())
    }

    pub fn delete_local_branch(path: &Path, name: &str) -> Result<()> {
        let repo = Self::open_repo(path)?;
        let mut branch = repo.find_branch(name, BranchType::Local)?;
        branch.delete()?;
        Ok(())
    }

    pub fn stash_save(path: &Path, message: Option<&str>, include_untracked: bool) -> Result<()> {
        let mut repo = Self::open_repo(path)?;
        let sig = Self::signature(&repo)?;
        let flags = if include_untracked {
            Some(git2::StashFlags::INCLUDE_UNTRACKED)
        } else {
            None
        };
        repo.stash_save(&sig, message.unwrap_or("WIP"), flags)?;
        Ok(())
    }

    pub fn stash_apply(path: &Path, index: usize, pop: bool) -> Result<()> {
        let mut repo = Self::open_repo(path)?;
        if pop {
            repo.stash_pop(index, None)?;
        } else {
            repo.stash_apply(index, None)?;
        }
        Ok(())
    }

    pub fn stash_drop(path: &Path, index: usize) -> Result<()> {
        let mut repo = Self::open_repo(path)?;
        repo.stash_drop(index)?;
        Ok(())
    }

    /// Runs network/hook Git CLI commands (`fetch`, `pull`, `push`) with credential helpers preserved.
    pub fn run_git_cli(path: &Path, args: &[&str]) -> Result<String> {
        Self::run_git_cli_cancellable(path, args, &CancelToken::never())
    }

    /// Like `run_git_cli`, but kills `git` as soon as `cancel` fires and returns `Cancelled`.
    pub fn run_git_cli_cancellable(
        path: &Path,
        args: &[&str],
        cancel: &CancelToken,
    ) -> Result<String> {
        Self::run_git_cli_streamed(path, args, cancel, None)
    }

    /// Also hands every line to `sink` as soon as git prints it.
    pub fn run_git_cli_streamed(
        path: &Path,
        args: &[&str],
        cancel: &CancelToken,
        sink: Option<OutputSink>,
    ) -> Result<String> {
        let run = GitRun {
            sink,
            ..GitRun::new(path, args)
        };
        run.output(cancel).map(|(out, err)| joined(&out, &err))
    }

    /// Runs another program in the repository (a custom action), like
    /// `run_git_cli_streamed`: its output goes to `sink`, `cancel` stops it and what it
    /// started.
    pub fn run_program_streamed(
        path: &Path,
        program: &str,
        args: &[&str],
        cancel: &CancelToken,
        sink: Option<OutputSink>,
    ) -> Result<String> {
        let run = GitRun {
            sink,
            program: Some(program),
            ..GitRun::new(path, args)
        };
        match run.output(cancel) {
            Ok((out, err)) => Ok(joined(&out, &err)),
            Err(GitCoreError::GitCliFailed { code, stderr }) => Err(GitCoreError::InvalidArgument(
                format!("{stderr}\n({program} exit code {code})"),
            )),
            Err(e) => Err(e),
        }
    }

    /// What git wrote to stdout, as it is.
    pub(crate) fn git_stdout(path: &Path, args: &[&str], cancel: &CancelToken) -> Result<String> {
        GitRun::new(path, args).output(cancel).map(|(out, _)| out)
    }

    /// `git fetch` nobody is watching: it must fail rather than ask for a password. Does
    /// nothing in a repository without remotes.
    pub fn fetch_unattended(path: &Path, cancel: &CancelToken) -> Result<String> {
        if Self::open_repo(path)?.remotes()?.is_empty() {
            return Ok(String::new());
        }
        let run = GitRun {
            unattended: true,
            ..GitRun::new(path, &["fetch", "--no-auto-gc"])
        };
        run.output(cancel).map(|(out, err)| joined(&out, &err))
    }
}

/// Receives the output of a running `git`, one line at a time.
pub type OutputSink = Arc<dyn Fn(&str) + Send + Sync>;

pub(crate) struct GitRun<'a> {
    pub path: &'a Path,
    pub args: &'a [&'a str],
    pub input: Option<Vec<u8>>,
    /// Index file to use instead of the repository's.
    pub index: Option<&'a Path>,
    pub sink: Option<OutputSink>,
    /// Never open a window to ask for credentials.
    pub unattended: bool,
    /// Run this instead of git.
    pub program: Option<&'a str>,
}

impl<'a> GitRun<'a> {
    pub fn new(path: &'a Path, args: &'a [&'a str]) -> Self {
        Self {
            path,
            args,
            input: None,
            index: None,
            sink: None,
            unattended: false,
            program: None,
        }
    }

    /// Runs `git` and returns its stdout and stderr.
    pub fn output(self, cancel: &CancelToken) -> Result<(String, String)> {
        if cancel.is_cancelled() {
            return Err(GitCoreError::Cancelled);
        }
        let mut cmd = match self.program {
            Some(program) => Command::new(program),
            None => Command::new(find_git_executable()),
        };
        cmd.current_dir(self.path)
            .args(self.args)
            .env("GIT_TERMINAL_PROMPT", "0")
            // No terminal to edit in: take the message git prepared.
            .env("GIT_EDITOR", "true")
            .env_remove("GIT_SEQUENCE_EDITOR")
            .stdin(if self.input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(index) = self.index {
            cmd.env("GIT_INDEX_FILE", index);
        }
        if self.unattended {
            cmd.env("GCM_INTERACTIVE", "never")
                .env("GIT_ASKPASS", "true")
                .env("SSH_ASKPASS_REQUIRE", "never");
        }

        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        // Own process group, so cancelling can stop git's helpers (ssh, remote-https) too.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);

        let mut child = cmd.spawn()?;
        if let (Some(mut stdin), Some(bytes)) = (child.stdin.take(), self.input) {
            std::thread::spawn(move || {
                // A git that exits early closes the pipe; its exit code tells what happened.
                let _ = std::io::Write::write_all(&mut stdin, &bytes);
            });
        }
        // Drain both pipes on their own threads so a chatty git cannot block on a full pipe.
        let stdout = child.stdout.take();
        let out_reader = stdout.map(|p| spawn_pipe_reader(p, self.sink.clone()));
        let stderr = child.stderr.take();
        let err_reader = stderr.map(|p| spawn_pipe_reader(p, self.sink));

        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if cancel.is_cancelled() {
                kill_process_tree(&mut child);
                return Err(GitCoreError::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(25));
        };

        let stdout = out_reader.map(join_pipe_reader).unwrap_or_default();
        let stderr = err_reader.map(join_pipe_reader).unwrap_or_default();
        if status.success() {
            return Ok((stdout, stderr));
        }
        let said = if stderr.trim().is_empty() {
            stdout
        } else {
            stderr
        };
        Err(GitCoreError::GitCliFailed {
            code: status.code().unwrap_or(-1),
            stderr: without_progress(said.trim()),
        })
    }
}

/// Both outputs of a command that worked, as one text.
fn joined(stdout: &str, stderr: &str) -> String {
    let parts = [stdout.trim(), stderr.trim()];
    let parts: Vec<&str> = parts.into_iter().filter(|s| !s.is_empty()).collect();
    without_progress(&parts.join("\n"))
}

/// What a terminal would still show: a progress line ends in `\r` and is written over.
fn without_progress(text: &str) -> String {
    let last = |line: &str| {
        let line = line.trim_end_matches('\r');
        line.rsplit('\r').next().unwrap_or(line).to_string()
    };
    text.split('\n').map(last).collect::<Vec<_>>().join("\n")
}

pub(crate) fn commit_entry(commit: &git2::Commit<'_>) -> CommitEntry {
    let oid = commit.id().to_string();
    let message = commit.message().unwrap_or("").to_string();
    let summary = commit
        .summary()
        .unwrap_or_else(|| message.lines().next().unwrap_or(""))
        .to_string();
    let author = commit.author();
    CommitEntry {
        short_oid: oid.chars().take(7).collect(),
        oid,
        parents: commit.parent_ids().map(|p| p.to_string()).collect(),
        summary,
        message,
        author_name: author.name().unwrap_or("Unknown").to_string(),
        author_email: author.email().unwrap_or("").to_string(),
        committer_name: commit.committer().name().unwrap_or("Unknown").to_string(),
        timestamp: commit.time().seconds(),
        refs: Vec::new(),
        graph: GraphRow::default(),
    }
}

/// A prepared message without git's `#` hints (`MERGE_MSG` lists the conflicts in comments).
fn strip_comment_lines(message: &str) -> String {
    message
        .lines()
        .filter(|l| !l.starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// Stops `git` and everything it started. The pipe reader threads are not joined: a helper that
/// survives would keep them blocked, and they end by themselves when the pipe closes.
fn kill_process_tree(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        let mut tk = Command::new("taskkill");
        tk.args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        let _ = tk.status();
    }
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-TERM", "--", &format!("-{}", child.id())])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn spawn_pipe_reader<R: Read + Send + 'static>(
    mut pipe: R,
    sink: Option<OutputSink>,
) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut all = Vec::new();
        let Some(sink) = sink else {
            let _ = pipe.read_to_end(&mut all);
            return all;
        };
        let emit = |bytes: &[u8]| {
            let line = String::from_utf8_lossy(bytes);
            if !line.trim().is_empty() {
                sink(line.trim_end());
            }
        };
        let mut chunk = [0u8; 4096];
        // Start of the line not handed out yet.
        let mut start = 0;
        while let Ok(n @ 1..) = pipe.read(&mut chunk) {
            let from = all.len();
            all.extend_from_slice(&chunk[..n]);
            for i in from..all.len() {
                // Progress lines end in `\r`.
                if matches!(all[i], b'\n' | b'\r') {
                    emit(&all[start..i]);
                    start = i + 1;
                }
            }
        }
        emit(&all[start..]);
        all
    })
}

fn join_pipe_reader(handle: JoinHandle<Vec<u8>>) -> String {
    handle
        .join()
        .map(|buf| String::from_utf8_lossy(&buf).into_owned())
        .unwrap_or_default()
}

/// `git` from PATH first (what the user's terminal uses), then the usual Windows install dirs.
pub fn find_git_executable() -> PathBuf {
    let exe = if cfg!(windows) { "git.exe" } else { "git" };
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(exe);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    let candidates = [
        r"C:\Program Files\Git\cmd\git.exe",
        r"C:\Program Files (x86)\Git\cmd\git.exe",
    ];
    for c in candidates {
        let p = Path::new(c);
        if p.exists() {
            return p.to_path_buf();
        }
    }
    PathBuf::from("git")
}

/// Inverts a unified diff patch for one file (`+` <-> `-`, swaps `---`/`+++`, the `diff --git`
/// paths, `index a..b`, `new file`/`deleted file` and the `@@ -a,b +c,d @@` ranges).
///
/// Header lines are only recognised before the first `@@`: inside a hunk, a removed line whose
/// text starts with `-- ` is body, not a `---` header.
pub fn invert_unified_patch(raw_patch: &str) -> Result<String> {
    let mut out = String::with_capacity(raw_patch.len());
    let mut header: Vec<String> = Vec::new();
    let mut in_body = false;

    for line in raw_patch.lines() {
        if !in_body && !line.starts_with("@@ ") {
            header.push(line.to_string());
            continue;
        }
        if line.starts_with("@@ ") {
            if !in_body {
                out.push_str(&invert_file_header(&header));
                in_body = true;
            }
            out.push_str(&invert_hunk_header(line)?);
        } else if let Some(body) = line.strip_prefix('+') {
            out.push('-');
            out.push_str(body);
        } else if let Some(body) = line.strip_prefix('-') {
            out.push('+');
            out.push_str(body);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    if !in_body {
        return Err(GitCoreError::InvalidArgument(
            "patch has no hunk to invert".to_string(),
        ));
    }
    Ok(out)
}

fn invert_file_header(lines: &[String]) -> String {
    let mut minus: Option<&str> = None;
    let mut plus: Option<&str> = None;
    let mut out = String::new();
    for line in lines {
        if let Some(rest) = line.strip_prefix("--- ") {
            minus = Some(rest);
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            plus = Some(rest);
        }
    }
    for line in lines {
        let inverted = if let Some(rest) = line.strip_prefix("diff --git ") {
            match (minus.map(strip_side), plus.map(strip_side)) {
                (Some(Some(old)), Some(Some(new))) => format!("diff --git a/{new} b/{old}"),
                _ => {
                    // /dev/null on one side: both paths in the line are the same file.
                    format!("diff --git {rest}")
                }
            }
        } else if let Some(mode) = line.strip_prefix("new file mode ") {
            format!("deleted file mode {mode}")
        } else if let Some(mode) = line.strip_prefix("deleted file mode ") {
            format!("new file mode {mode}")
        } else if let Some(rest) = line.strip_prefix("index ") {
            let (range, mode) = rest.split_once(' ').map_or((rest, ""), |(r, m)| (r, m));
            match range.split_once("..") {
                Some((a, b)) if mode.is_empty() => format!("index {b}..{a}"),
                Some((a, b)) => format!("index {b}..{a} {mode}"),
                None => line.clone(),
            }
        } else if line.starts_with("--- ") {
            match plus.map(strip_side) {
                Some(Some(new)) => format!("--- a/{new}"),
                _ => "--- /dev/null".to_string(),
            }
        } else if line.starts_with("+++ ") {
            match minus.map(strip_side) {
                Some(Some(old)) => format!("+++ b/{old}"),
                _ => "+++ /dev/null".to_string(),
            }
        } else if let Some(p) = line.strip_prefix("rename from ") {
            format!("rename to {p}")
        } else if let Some(p) = line.strip_prefix("rename to ") {
            format!("rename from {p}")
        } else if let Some(m) = line.strip_prefix("old mode ") {
            format!("new mode {m}")
        } else if let Some(m) = line.strip_prefix("new mode ") {
            format!("old mode {m}")
        } else {
            line.clone()
        };
        out.push_str(&inverted);
        out.push('\n');
    }
    out
}

/// `a/path` or `b/path` -> `Some(path)`; `/dev/null` -> `None`.
fn strip_side(side: &str) -> Option<&str> {
    let side = side.trim_end();
    if side == "/dev/null" {
        return None;
    }
    Some(
        side.strip_prefix("a/")
            .or_else(|| side.strip_prefix("b/"))
            .unwrap_or(side),
    )
}

fn invert_hunk_header(line: &str) -> Result<String> {
    let trimmed = line.trim_start_matches("@@ ");
    let Some(end_at) = trimmed.find(" @@") else {
        return Err(GitCoreError::InvalidArgument(format!(
            "invalid hunk header: {line}"
        )));
    };
    let ranges = &trimmed[..end_at];
    let suffix = &trimmed[end_at..];
    let mut parts = ranges.split_whitespace();
    let old_part = parts
        .next()
        .and_then(|s| s.strip_prefix('-'))
        .ok_or_else(|| GitCoreError::InvalidArgument(format!("bad old range: {line}")))?;
    let new_part = parts
        .next()
        .and_then(|s| s.strip_prefix('+'))
        .ok_or_else(|| GitCoreError::InvalidArgument(format!("bad new range: {line}")))?;

    Ok(format!("@@ -{new_part} +{old_part}{suffix}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::DiffLineKind;
    use std::sync::{Mutex, PoisonError};
    use tempfile::TempDir;

    #[test]
    fn other_programs_run_in_the_repository() {
        let dir = init_test_repo();
        let git = find_git_executable().display().to_string();
        let cancel = CancelToken::never();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&lines);
        let sink: OutputSink = Arc::new(move |l: &str| {
            seen.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(l.to_string())
        });
        let out = GitEngine::run_program_streamed(
            dir.path(),
            &git,
            &["log", "--format=%s"],
            &cancel,
            Some(sink),
        )
        .expect("runs");
        assert_eq!(out, "initial commit");
        assert!(
            !lines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
        let err = GitEngine::run_program_streamed(dir.path(), &git, &["nope"], &cancel, None)
            .expect_err("fails");
        assert!(err.to_string().contains("exit code 1"), "{err}");
        let missing = "fast-git-tree-no-such-program";
        assert!(GitEngine::run_program_streamed(dir.path(), missing, &[], &cancel, None).is_err());
    }

    fn init_test_repo() -> TempDir {
        let dir = TempDir::new().expect("tempdir");
        let repo = Repository::init(dir.path()).expect("init");
        let mut cfg = repo.config().expect("cfg");
        cfg.set_str("user.name", "Test User").expect("name");
        cfg.set_str("user.email", "test@example.com")
            .expect("email");
        // Tests must not depend on the machine's global core.autocrlf.
        cfg.set_bool("core.autocrlf", false).expect("autocrlf");
        std::fs::write(dir.path().join("hello.txt"), "line1\nline2\nline3\n").expect("write");
        GitEngine::stage_file(dir.path(), "hello.txt").expect("stage");
        GitEngine::commit(dir.path(), "initial commit", false).expect("commit");
        dir
    }

    #[test]
    fn status_stage_unstage_commit_roundtrip() {
        let dir = init_test_repo();
        std::fs::write(dir.path().join("hello.txt"), "line1\nline2-edited\nline3\n").unwrap();
        let st1 = GitEngine::read_status(&GitEngine::open_repo(dir.path()).unwrap()).unwrap();
        assert_eq!(st1.unstaged.len(), 1);
        assert_eq!(st1.staged.len(), 0);

        GitEngine::stage_file(dir.path(), "hello.txt").unwrap();
        let st2 = GitEngine::read_status(&GitEngine::open_repo(dir.path()).unwrap()).unwrap();
        assert_eq!(st2.staged.len(), 1);
        assert_eq!(st2.unstaged.len(), 0);

        GitEngine::unstage_file(dir.path(), "hello.txt").unwrap();
        let st3 = GitEngine::read_status(&GitEngine::open_repo(dir.path()).unwrap()).unwrap();
        assert_eq!(st3.unstaged.len(), 1);
        assert_eq!(st3.staged.len(), 0);
    }

    #[test]
    fn stage_and_unstage_single_hunk() {
        let dir = init_test_repo();
        let mut content = String::new();
        for i in 1..=20 {
            content.push_str(&format!("line{i}\n"));
        }
        std::fs::write(dir.path().join("multi.txt"), &content).unwrap();
        GitEngine::stage_file(dir.path(), "multi.txt").unwrap();
        GitEngine::commit(dir.path(), "add multi", false).unwrap();

        let edited = content
            .replace("line2\n", "line2-A\n")
            .replace("line19\n", "line19-B\n");
        std::fs::write(dir.path().join("multi.txt"), edited).unwrap();

        let diffs = GitEngine::diff_working_file(dir.path(), "multi.txt", false).unwrap();
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].hunks.len(), 2);

        GitEngine::apply_hunk_patch(dir.path(), &diffs[0].hunks[0].raw_patch, true).unwrap();
        let staged_diffs = GitEngine::diff_working_file(dir.path(), "multi.txt", true).unwrap();
        assert_eq!(staged_diffs[0].hunks.len(), 1);

        GitEngine::apply_hunk_patch(dir.path(), &staged_diffs[0].hunks[0].raw_patch, false)
            .unwrap();
        let staged_after = GitEngine::diff_working_file(dir.path(), "multi.txt", true).unwrap();
        assert!(staged_after.is_empty());
    }

    fn index_has(dir: &TempDir, path: &str) -> bool {
        let repo = GitEngine::open_repo(dir.path()).unwrap();
        let index = repo.index().unwrap();
        index.get_path(Path::new(path), 0).is_some()
    }

    #[test]
    fn stage_and_unstage_hunk_of_new_file() {
        let dir = init_test_repo();
        std::fs::write(dir.path().join("new.txt"), "a\nb\n").unwrap();
        let diffs = GitEngine::diff_working_file(dir.path(), "new.txt", false).unwrap();
        assert_eq!(diffs[0].hunks.len(), 1);
        GitEngine::apply_hunk_patch(dir.path(), &diffs[0].hunks[0].raw_patch, true).unwrap();
        assert!(index_has(&dir, "new.txt"));

        let staged = GitEngine::diff_working_file(dir.path(), "new.txt", true).unwrap();
        GitEngine::apply_hunk_patch(dir.path(), &staged[0].hunks[0].raw_patch, false).unwrap();
        assert!(!index_has(&dir, "new.txt"));
        assert!(
            dir.path().join("new.txt").exists(),
            "unstage must not touch the file"
        );
    }

    #[test]
    fn inverting_keeps_removed_lines_that_look_like_headers() {
        let dir = init_test_repo();
        std::fs::write(dir.path().join("q.sql"), "-- comment\nselect 1;\n").unwrap();
        GitEngine::stage_file(dir.path(), "q.sql").unwrap();
        GitEngine::commit(dir.path(), "add sql", false).unwrap();
        std::fs::write(dir.path().join("q.sql"), "select 1;\n").unwrap();

        let diffs = GitEngine::diff_working_file(dir.path(), "q.sql", false).unwrap();
        GitEngine::discard_hunk_patch(dir.path(), &diffs[0].hunks[0].raw_patch).unwrap();
        let restored = std::fs::read_to_string(dir.path().join("q.sql")).unwrap();
        assert_eq!(restored.replace("\r\n", "\n"), "-- comment\nselect 1;\n");
    }

    #[test]
    fn discard_one_hunk_keeps_the_other() {
        let dir = init_test_repo();
        let content: String = (1..=20).map(|i| format!("l{i}\n")).collect();
        std::fs::write(dir.path().join("m.txt"), &content).unwrap();
        GitEngine::stage_file(dir.path(), "m.txt").unwrap();
        GitEngine::commit(dir.path(), "m", false).unwrap();
        let edited = content.replace("l2\n", "l2x\n").replace("l19\n", "l19x\n");
        std::fs::write(dir.path().join("m.txt"), edited).unwrap();

        let diffs = GitEngine::diff_working_file(dir.path(), "m.txt", false).unwrap();
        GitEngine::discard_hunk_patch(dir.path(), &diffs[0].hunks[0].raw_patch).unwrap();
        let now = std::fs::read_to_string(dir.path().join("m.txt")).unwrap();
        assert!(now.contains("l2\n") && now.contains("l19x\n"), "{now:?}");
    }

    #[test]
    fn huge_commit_is_budgeted_and_files_load_one_by_one() {
        let dir = init_test_repo();
        let big: String = (0..12_000).map(|i| format!("let x{i} = {i};\n")).collect();
        for name in ["a.rs", "b.rs", "c.rs", "d.rs"] {
            std::fs::write(dir.path().join(name), &big).unwrap();
            GitEngine::stage_file(dir.path(), name).unwrap();
        }
        let oid = GitEngine::commit(dir.path(), "big", false).unwrap();

        let files = GitEngine::diff_commit(dir.path(), &oid).unwrap();
        let loaded: Vec<&str> = files
            .iter()
            .filter(|f| !f.omitted)
            .map(|f| f.display_path.as_str())
            .collect();
        assert_eq!(
            loaded,
            ["a.rs", "b.rs", "c.rs"],
            "budget of {COMMIT_LINE_BUDGET} lines"
        );
        let d = files.iter().find(|f| f.display_path == "d.rs").unwrap();
        assert!(d.omitted && d.hunks.is_empty());
        assert_eq!(files[0].language.as_deref(), Some("Rust"));
        assert!(
            files[0].hunks[0].raw_patch.is_empty(),
            "commit diffs skip staging patches"
        );
        assert!(
            !files[0].hunks[0].lines[0].spans.is_empty(),
            "lines are highlighted"
        );

        let only = GitEngine::diff_commit_cancellable(
            dir.path(),
            &oid,
            Some("d.rs"),
            &CancelToken::never(),
        )
        .unwrap();
        assert_eq!(only.len(), 1);
        assert!(!only[0].omitted);
        assert_eq!(only[0].additions, 12_000);
    }

    fn index_text(dir: &TempDir, path: &str) -> Option<String> {
        let repo = GitEngine::open_repo(dir.path()).unwrap();
        let index = repo.index().unwrap();
        let entry = index.get_path(Path::new(path), 0)?;
        let blob = repo.find_blob(entry.id).unwrap();
        Some(String::from_utf8_lossy(blob.content()).into_owned())
    }

    fn wd_text(dir: &TempDir, path: &str) -> String {
        std::fs::read_to_string(dir.path().join(path)).unwrap()
    }

    /// Index of the first line in the file's only hunk whose text and kind match.
    fn line_idx(dir: &TempDir, path: &str, staged: bool, marker: char, text: &str) -> usize {
        let diffs = GitEngine::diff_working_file(dir.path(), path, staged).unwrap();
        let kind = match marker {
            '+' => DiffLineKind::Addition,
            '-' => DiffLineKind::Deletion,
            _ => DiffLineKind::Context,
        };
        diffs[0].hunks[0]
            .lines
            .iter()
            .position(|l| l.kind == kind && l.content == text)
            .unwrap_or_else(|| panic!("no {marker}{text}"))
    }

    fn hunk_patch(dir: &TempDir, path: &str, staged: bool) -> String {
        let diffs = GitEngine::diff_working_file(dir.path(), path, staged).unwrap();
        assert_eq!(diffs[0].hunks.len(), 1, "one hunk expected");
        diffs[0].hunks[0].raw_patch.clone()
    }

    fn commit_file(dir: &TempDir, path: &str, text: &str) {
        std::fs::write(dir.path().join(path), text).unwrap();
        GitEngine::stage_file(dir.path(), path).unwrap();
        GitEngine::commit(dir.path(), &format!("add {path}"), false).unwrap();
    }

    const BASE: &str = "l1\nl2\nl3\nl4\nl5\nl6\n";
    const EDITED: &str = "l1\nl2\nL3\nL4\nnew\nl5\nl6\n";

    #[test]
    fn stage_one_replacement_out_of_a_block() {
        let dir = init_test_repo();
        commit_file(&dir, "f.txt", BASE);
        std::fs::write(dir.path().join("f.txt"), EDITED).unwrap();
        let sel = [
            line_idx(&dir, "f.txt", false, '-', "l3"),
            line_idx(&dir, "f.txt", false, '+', "L3"),
        ];
        let patch = hunk_patch(&dir, "f.txt", false);
        GitEngine::apply_lines(dir.path(), &patch, &sel, LineMode::Stage).unwrap();
        assert_eq!(
            index_text(&dir, "f.txt").unwrap(),
            "l1\nl2\nL3\nl4\nl5\nl6\n"
        );
        assert_eq!(wd_text(&dir, "f.txt"), EDITED, "working tree untouched");
    }

    #[test]
    fn stage_only_an_added_line() {
        let dir = init_test_repo();
        commit_file(&dir, "f.txt", BASE);
        std::fs::write(dir.path().join("f.txt"), EDITED).unwrap();
        let sel = [line_idx(&dir, "f.txt", false, '+', "new")];
        let patch = hunk_patch(&dir, "f.txt", false);
        GitEngine::apply_lines(dir.path(), &patch, &sel, LineMode::Stage).unwrap();
        assert_eq!(
            index_text(&dir, "f.txt").unwrap(),
            "l1\nl2\nl3\nl4\nnew\nl5\nl6\n"
        );
    }

    #[test]
    fn unstage_some_staged_lines() {
        let dir = init_test_repo();
        commit_file(&dir, "f.txt", BASE);
        std::fs::write(dir.path().join("f.txt"), EDITED).unwrap();
        GitEngine::stage_file(dir.path(), "f.txt").unwrap();
        let sel = [line_idx(&dir, "f.txt", true, '+', "new")];
        let patch = hunk_patch(&dir, "f.txt", true);
        GitEngine::apply_lines(dir.path(), &patch, &sel, LineMode::Unstage).unwrap();
        assert_eq!(
            index_text(&dir, "f.txt").unwrap(),
            "l1\nl2\nL3\nL4\nl5\nl6\n"
        );
        // And put back one removed line: l4 returns, L4 stays.
        let sel = [line_idx(&dir, "f.txt", true, '-', "l4")];
        let patch = hunk_patch(&dir, "f.txt", true);
        GitEngine::apply_lines(dir.path(), &patch, &sel, LineMode::Unstage).unwrap();
        let idx = index_text(&dir, "f.txt").unwrap();
        assert!(
            idx.contains("l4\n") && idx.contains("L4\n") && !idx.contains("l3\n"),
            "{idx}"
        );
    }

    #[test]
    fn discard_some_lines_in_the_working_tree() {
        let dir = init_test_repo();
        commit_file(&dir, "f.txt", BASE);
        std::fs::write(dir.path().join("f.txt"), EDITED).unwrap();
        let sel = [
            line_idx(&dir, "f.txt", false, '-', "l4"),
            line_idx(&dir, "f.txt", false, '+', "L4"),
        ];
        let patch = hunk_patch(&dir, "f.txt", false);
        GitEngine::apply_lines(dir.path(), &patch, &sel, LineMode::Discard).unwrap();
        assert_eq!(wd_text(&dir, "f.txt"), "l1\nl2\nL3\nl4\nnew\nl5\nl6\n");
        assert_eq!(index_text(&dir, "f.txt").unwrap(), BASE, "index untouched");
    }

    #[test]
    fn partial_new_and_deleted_files() {
        let dir = init_test_repo();
        std::fs::write(dir.path().join("n.txt"), "a\nb\nc\n").unwrap();
        let sel = [
            line_idx(&dir, "n.txt", false, '+', "a"),
            line_idx(&dir, "n.txt", false, '+', "c"),
        ];
        let patch = hunk_patch(&dir, "n.txt", false);
        GitEngine::apply_lines(dir.path(), &patch, &sel, LineMode::Stage).unwrap();
        assert_eq!(index_text(&dir, "n.txt").unwrap(), "a\nc\n");

        commit_file(&dir, "d.txt", "x\ny\nz\n");
        std::fs::remove_file(dir.path().join("d.txt")).unwrap();
        let sel = [line_idx(&dir, "d.txt", false, '-', "y")];
        let patch = hunk_patch(&dir, "d.txt", false);
        GitEngine::apply_lines(dir.path(), &patch, &sel, LineMode::Stage).unwrap();
        assert_eq!(index_text(&dir, "d.txt").unwrap(), "x\nz\n");
    }

    #[test]
    fn files_without_final_newline_keep_it_that_way() {
        let dir = init_test_repo();
        commit_file(&dir, "e.txt", "a\nb");
        std::fs::write(dir.path().join("e.txt"), "a\nc").unwrap();
        let patch = hunk_patch(&dir, "e.txt", false);
        assert!(patch.contains("\\ No newline at end of file"), "{patch}");
        GitEngine::apply_hunk_patch(dir.path(), &patch, true).unwrap();
        assert_eq!(index_text(&dir, "e.txt").unwrap(), "a\nc");
        GitEngine::unstage_file(dir.path(), "e.txt").unwrap();
        let sel = [
            line_idx(&dir, "e.txt", false, '-', "b"),
            line_idx(&dir, "e.txt", false, '+', "c"),
        ];
        GitEngine::apply_lines(dir.path(), &patch, &sel, LineMode::Stage).unwrap();
        assert_eq!(index_text(&dir, "e.txt").unwrap(), "a\nc");
    }

    #[test]
    fn stage_and_unstage_several_paths_at_once() {
        let dir = init_test_repo();
        std::fs::create_dir_all(dir.path().join("docs")).unwrap();
        commit_file(&dir, "docs/a.md", "a\n");
        std::fs::write(dir.path().join("docs/a.md"), "a2\n").unwrap();
        std::fs::write(dir.path().join("docs/b.md"), "b\n").unwrap();
        std::fs::write(dir.path().join("other.txt"), "o\n").unwrap();
        GitEngine::stage_paths(dir.path(), &["docs/a.md", "docs/b.md"]).unwrap();
        let repo = GitEngine::open_repo(dir.path()).unwrap();
        let st = GitEngine::read_status(&repo).unwrap();
        let staged: Vec<&str> = st.staged.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(staged, ["docs/a.md", "docs/b.md"]);
        GitEngine::unstage_paths(dir.path(), &["docs/a.md", "docs/b.md"]).unwrap();
        assert!(GitEngine::read_status(&repo).unwrap().staged.is_empty());
    }

    #[test]
    fn diff_and_discard_of_several_selected_files() {
        let dir = init_test_repo();
        commit_file(&dir, "a.txt", "a\n");
        commit_file(&dir, "b.txt", "b\n");
        commit_file(&dir, "c.txt", "c\n");
        for f in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(dir.path().join(f), "changed\n").unwrap();
        }
        let diffs = GitEngine::diff_working_files_cancellable(
            dir.path(),
            &["a.txt", "c.txt"],
            false,
            &CancelToken::never(),
        )
        .unwrap();
        let paths: Vec<&str> = diffs.iter().map(|d| d.display_path.as_str()).collect();
        assert_eq!(paths, ["a.txt", "c.txt"]);
        assert!(diffs.iter().all(|d| !d.omitted && !d.hunks.is_empty()));

        GitEngine::discard_paths(dir.path(), &["a.txt", "c.txt"]).unwrap();
        assert_eq!(wd_text(&dir, "a.txt"), "a\n");
        assert_eq!(wd_text(&dir, "b.txt"), "changed\n");
        assert_eq!(wd_text(&dir, "c.txt"), "c\n");
    }

    #[test]
    fn summary_counts_changed_and_untracked_files() {
        let dir = init_test_repo();
        commit_file(&dir, "a.txt", "a\n");
        commit_file(&dir, "b.txt", "b\n");
        std::fs::write(dir.path().join("a.txt"), "a2\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "b2\n").unwrap();
        GitEngine::stage_file(dir.path(), "b.txt").unwrap();
        std::fs::write(dir.path().join("b.txt"), "b3\n").unwrap(); // staged and unstaged
        std::fs::write(dir.path().join("new.txt"), "n\n").unwrap();
        let s = GitEngine::repo_summary(dir.path()).unwrap();
        assert_eq!((s.changed, s.untracked), (2, 1));
        assert!(s.branch.is_some());
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        let root = GitEngine::work_tree_root(&dir.path().join("sub")).unwrap();
        assert_eq!(
            root.canonicalize().unwrap(),
            dir.path().canonicalize().unwrap()
        );
    }

    #[test]
    fn commit_without_identity_is_refused() {
        let dir = TempDir::new().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        // Shadow any global identity with empty values so libgit2 cannot build a signature.
        let mut cfg = repo.config().unwrap();
        cfg.set_str("user.name", "").unwrap();
        cfg.set_str("user.email", "").unwrap();
        std::fs::write(dir.path().join("f"), "x").unwrap();
        GitEngine::stage_file(dir.path(), "f").unwrap();
        let err = GitEngine::commit(dir.path(), "msg", false).unwrap_err();
        assert!(err.to_string().contains("user.name"), "{err}");
    }
}

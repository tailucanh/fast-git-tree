use crate::cancel::CancelToken;
use crate::diff::{ParseOptions, parse_git2_diff};
use crate::error::{GitCoreError, Result};
use crate::graph::compute_graph_layout;
use crate::models::{
    CommitEntry, DiffFile, FileChangeKind, RefKind, RefLabel, RepoSnapshot, RepoStatus, StashEntry,
    StatusEntry,
};
use git2::build::CheckoutBuilder;
use git2::{
    ApplyLocation, BranchType, DiffOptions, Oid, Repository, RepositoryState, ResetType, Sort,
    Status, StatusOptions,
};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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

impl GitEngine {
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

    pub fn load_snapshot(
        path: &Path,
        commit_limit: usize,
        branch_filter: Option<&str>,
    ) -> Result<RepoSnapshot> {
        let mut repo = Self::open_repo(path)?;
        let status = Self::read_status(&repo)?;
        let (branches, tags, ref_map) = Self::read_refs(&repo)?;
        let stashes = Self::read_stashes(&mut repo)?;
        let (commits, has_more_commits) =
            Self::read_commits(&repo, &ref_map, commit_limit, branch_filter)?;

        Ok(RepoSnapshot {
            status,
            branches,
            tags,
            stashes,
            commits,
            has_more_commits,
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
            RepositoryState::ApplyMailbox | RepositoryState::ApplyMailboxOrRebase => "am",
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

    pub fn read_commits(
        repo: &Repository,
        ref_map: &RefsByOid,
        limit: usize,
        branch_filter: Option<&str>,
    ) -> Result<(Vec<CommitEntry>, bool)> {
        if repo.is_empty().unwrap_or(true) {
            return Ok((Vec::new(), false));
        }

        let mut revwalk = repo.revwalk()?;
        revwalk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;

        if let Some(ref_name) = branch_filter {
            if let Ok(obj) = repo.revparse_single(ref_name) {
                revwalk.push(obj.id())?;
            }
        } else {
            let mut pushed_any = false;
            if revwalk.push_head().is_ok() {
                pushed_any = true;
            }
            if revwalk.push_glob("refs/heads/*").is_ok() {
                pushed_any = true;
            }
            if revwalk.push_glob("refs/remotes/*").is_ok() {
                pushed_any = true;
            }
            if revwalk.push_glob("refs/tags/*").is_ok() {
                pushed_any = true;
            }
            if !pushed_any {
                return Ok((Vec::new(), false));
            }
        }

        let mut raw_commits = Vec::with_capacity(limit.min(512));
        let mut graph_inputs = Vec::with_capacity(limit.min(512));
        let mut has_more = false;

        for (idx, oid_res) in revwalk.enumerate() {
            if idx >= limit {
                has_more = true;
                break;
            }
            let oid = oid_res?;
            let commit = repo.find_commit(oid)?;
            let oid_str = oid.to_string();
            let short_oid = oid_str.chars().take(7).collect();
            let parents: Vec<String> = commit.parent_ids().map(|p| p.to_string()).collect();
            let message = commit.message().unwrap_or("").to_string();
            let summary = commit
                .summary()
                .unwrap_or_else(|| message.lines().next().unwrap_or(""))
                .to_string();
            let author = commit.author();
            let author_name = author.name().unwrap_or("Unknown").to_string();
            let author_email = author.email().unwrap_or("").to_string();
            let timestamp = commit.time().seconds();

            graph_inputs.push((oid_str.clone(), parents.clone()));
            raw_commits.push((
                oid_str,
                short_oid,
                parents,
                summary,
                message,
                author_name,
                author_email,
                timestamp,
            ));
        }

        let graph_rows = compute_graph_layout(&graph_inputs);
        let commits = raw_commits
            .into_iter()
            .zip(graph_rows)
            .map(
                |(
                    (
                        oid,
                        short_oid,
                        parents,
                        summary,
                        message,
                        author_name,
                        author_email,
                        timestamp,
                    ),
                    graph,
                )| {
                    let refs = ref_map.get(&oid).cloned().unwrap_or_default();
                    CommitEntry {
                        oid,
                        short_oid,
                        parents,
                        summary,
                        message,
                        author_name,
                        author_email,
                        timestamp,
                        refs,
                        graph,
                    }
                },
            )
            .collect();

        Ok((commits, has_more))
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
        let repo = Self::open_repo(path)?;
        let mut opts = DiffOptions::new();
        // Exact path: a file named `a[1].txt` or `*.md` must not be read as a glob.
        opts.pathspec(file_path)
            .disable_pathspec_match(true)
            .context_lines(3);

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
            line_budget: None,
            with_patches: true,
        };
        parse_git2_diff(&diff, parse, cancel)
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
            with_patches: false,
        };
        parse_git2_diff(&diff, parse, cancel)
    }

    pub fn stage_file(path: &Path, file_path: &str) -> Result<()> {
        let repo = Self::open_repo(path)?;
        let mut index = repo.index()?;
        let full_fs_path = repo.workdir().unwrap_or(path).join(file_path);
        if full_fs_path.exists() {
            index.add_path(Path::new(file_path))?;
        } else {
            index.remove_path(Path::new(file_path))?;
        }
        index.write()?;
        Ok(())
    }

    pub fn unstage_file(path: &Path, file_path: &str) -> Result<()> {
        let repo = Self::open_repo(path)?;
        if let Ok(head) = repo.head()
            && let Ok(target) = head.peel(git2::ObjectType::Commit)
        {
            repo.reset_default(Some(&target), [file_path])?;
            return Ok(());
        }
        // Unborn HEAD: remove from index directly
        let mut index = repo.index()?;
        index.remove_path(Path::new(file_path))?;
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
        let repo = Self::open_repo(path)?;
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
            cb.force().path(file_path);
            repo.checkout_index(None, Some(&mut cb))?;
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
        if cancel.is_cancelled() {
            return Err(GitCoreError::Cancelled);
        }
        let mut cmd = Command::new(find_git_executable());
        cmd.current_dir(path)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        // Own process group, so cancelling can stop git's helpers (ssh, remote-https) too.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);

        let mut child = cmd.spawn()?;
        // Drain both pipes on their own threads so a chatty git cannot block on a full pipe.
        let out_reader = child.stdout.take().map(spawn_pipe_reader);
        let err_reader = child.stderr.take().map(spawn_pipe_reader);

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
            let combined = if stderr.trim().is_empty() {
                stdout
            } else if stdout.trim().is_empty() {
                stderr
            } else {
                format!("{stdout}\n{stderr}")
            };
            Ok(combined.trim().to_string())
        } else {
            Err(GitCoreError::GitCliFailed {
                code: status.code().unwrap_or(-1),
                stderr: if stderr.trim().is_empty() {
                    stdout
                } else {
                    stderr
                },
            })
        }
    }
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

fn spawn_pipe_reader<R: Read + Send + 'static>(mut pipe: R) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        buf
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
    use tempfile::TempDir;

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

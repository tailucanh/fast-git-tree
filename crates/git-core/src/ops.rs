//! Argument lists for the `git` commands behind the dialogs (pull, push, merge, tag…).
//!
//! Kept apart from the GUI so each dialog's options can be checked against real `git`
//! (`tests/ops_vs_git.rs`). Commits are passed as object ids and branches as full ref names
//! where git allows it, so no name can be mistaken for an option.

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

/// Whether `name` can name a new branch (`refs/heads/<name>`).
pub fn is_valid_branch_name(name: &str) -> bool {
    !name.starts_with('-') && git2::Reference::is_valid_name(&format!("refs/heads/{name}"))
}

/// Whether `name` can name a new tag (`refs/tags/<name>`).
pub fn is_valid_tag_name(name: &str) -> bool {
    !name.starts_with('-') && git2::Reference::is_valid_name(&format!("refs/tags/{name}"))
}

/// Splits `origin/feature/x` into remote and branch. Remote names may contain `/`, so the
/// longest configured remote that matches wins.
pub fn split_remote_branch<'a>(full: &'a str, remotes: &[&str]) -> Option<(&'a str, &'a str)> {
    remotes
        .iter()
        .filter_map(|r| {
            let branch = full.strip_prefix(r)?.strip_prefix('/')?;
            Some((&full[..r.len()], branch))
        })
        .max_by_key(|(r, _)| r.len())
}

/// Options shared by the Merge and Pull dialogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MergeOptions {
    pub commit: bool,
    pub include_log: bool,
    pub no_ff: bool,
    /// Rebase the current branch instead of merging.
    pub rebase: bool,
}

impl Default for MergeOptions {
    fn default() -> Self {
        Self {
            commit: true,
            include_log: false,
            no_ff: false,
            rebase: false,
        }
    }
}

impl MergeOptions {
    fn push_flags(self, out: &mut Vec<String>) {
        if !self.commit {
            out.push("--no-commit".into());
        }
        if self.include_log {
            out.push("--log".into());
        }
        out.push(if self.no_ff { "--no-ff" } else { "--ff" }.into());
    }
}

pub fn merge(target: &str, o: MergeOptions) -> Vec<String> {
    if o.rebase {
        return args(&["rebase", target]);
    }
    let mut out = args(&["merge", "--no-edit"]);
    o.push_flags(&mut out);
    out.push(target.to_string());
    out
}

pub fn pull(remote: &str, branch: &str, o: MergeOptions) -> Vec<String> {
    let mut out = args(&["pull"]);
    if o.rebase {
        out.push("--rebase".into());
    } else {
        out.push("--no-rebase".into());
        out.push("--no-edit".into());
        o.push_flags(&mut out);
    }
    out.push(remote.to_string());
    out.push(format!("refs/heads/{branch}"));
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchOptions {
    pub all: bool,
    pub prune: bool,
    pub tags: bool,
    pub force_tags: bool,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self {
            all: true,
            prune: true,
            tags: false,
            force_tags: false,
        }
    }
}

pub fn fetch(o: FetchOptions) -> Vec<String> {
    let mut out = args(&["fetch"]);
    if o.all {
        out.push("--all".into());
    }
    if o.prune {
        out.push("--prune".into());
    }
    if o.tags {
        out.push("--tags".into());
        if o.force_tags {
            out.push("--force".into());
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushBranch {
    pub local: String,
    pub remote_branch: String,
    /// Make the local branch track the remote one.
    pub track: bool,
}

/// Commands that push `branches` to `remote`: one for the branches that set their upstream,
/// one for the others, one for the tags. Force uses `--force-with-lease`, which refuses to
/// overwrite remote commits this clone has not seen.
pub fn push(remote: &str, branches: &[PushBranch], tags: bool, force: bool) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    for track in [true, false] {
        let specs: Vec<String> = branches
            .iter()
            .filter(|b| b.track == track)
            .map(|b| format!("refs/heads/{}:refs/heads/{}", b.local, b.remote_branch))
            .collect();
        if specs.is_empty() {
            continue;
        }
        let mut cmd = args(&["push"]);
        if track {
            cmd.push("--set-upstream".into());
        }
        if force {
            cmd.push("--force-with-lease".into());
        }
        cmd.push(remote.to_string());
        cmd.extend(specs);
        out.push(cmd);
    }
    if tags {
        out.push(args(&["push", remote, "--tags"]));
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StashOptions {
    pub message: String,
    pub staged_only: bool,
    pub keep_index: bool,
    pub untracked: bool,
    /// Untracked and ignored files too.
    pub all: bool,
}

pub fn stash(o: &StashOptions) -> Vec<String> {
    let mut out = args(&["stash", "push"]);
    if o.staged_only {
        // git refuses --staged together with the options below.
        out.push("--staged".into());
    } else {
        if o.keep_index {
            out.push("--keep-index".into());
        }
        if o.all {
            out.push("--all".into());
        } else if o.untracked {
            out.push("--include-untracked".into());
        }
    }
    let message = o.message.trim();
    if !message.is_empty() {
        out.push("--message".into());
        out.push(message.to_string());
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TagOptions {
    pub name: String,
    /// Object id, or `HEAD`.
    pub target: String,
    /// Empty: a lightweight tag.
    pub message: String,
    pub force: bool,
    pub push_to: Option<String>,
}

pub fn add_tag(o: &TagOptions) -> Vec<Vec<String>> {
    let mut cmd = args(&["tag"]);
    if o.force {
        cmd.push("--force".into());
    }
    let message = o.message.trim();
    if !message.is_empty() {
        cmd.extend(args(&["--annotate", "--message", message]));
    }
    cmd.push(o.name.clone());
    cmd.push(o.target.clone());
    let mut out = vec![cmd];
    if let Some(remote) = &o.push_to {
        let mut push = args(&["push"]);
        if o.force {
            push.push("--force".into());
        }
        push.push(remote.clone());
        push.push(format!("refs/tags/{}", o.name));
        out.push(push);
    }
    out
}

pub fn delete_tag(name: &str, from_remote: Option<&str>) -> Vec<Vec<String>> {
    let mut out = vec![args(&["tag", "--delete", name])];
    if let Some(remote) = from_remote {
        let full = format!("refs/tags/{name}");
        out.push(args(&["push", remote, "--delete", &full]));
    }
    out
}

/// New branch at `target` (`None`: HEAD).
pub fn new_branch(name: &str, target: Option<&str>, checkout: bool) -> Vec<String> {
    let mut out = if checkout {
        args(&["checkout", "--no-track", "-b", name])
    } else {
        args(&["branch", "--no-track", name])
    };
    out.extend(target.map(ToString::to_string));
    out
}

/// Local branch `name` from `remote_branch` (`origin/x`), checked out.
pub fn checkout_remote_branch(name: &str, remote_branch: &str, track: bool) -> Vec<String> {
    let track = if track { "--track" } else { "--no-track" };
    let start = format!("refs/remotes/{remote_branch}");
    args(&["checkout", track, "-b", name, &start])
}

pub fn delete_branches(local: &[String], force: bool) -> Vec<String> {
    let mut out = args(&["branch", if force { "-D" } else { "-d" }, "--"]);
    out.extend(local.iter().cloned());
    out
}

pub fn delete_remote_branch(remote: &str, branch: &str) -> Vec<String> {
    let full = format!("refs/heads/{branch}");
    args(&["push", remote, "--delete", &full])
}

pub fn rename_branch(old: &str, new: &str) -> Vec<String> {
    args(&["branch", "-m", old, new])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetMode {
    Soft,
    Mixed,
    Hard,
}

pub fn reset(oid: &str, mode: ResetMode) -> Vec<String> {
    let mode = match mode {
        ResetMode::Soft => "--soft",
        ResetMode::Mixed => "--mixed",
        ResetMode::Hard => "--hard",
    };
    args(&["reset", mode, oid])
}

/// `is_merge`: take the first parent as the mainline.
pub fn cherry_pick(oid: &str, is_merge: bool) -> Vec<String> {
    let mut out = args(&["cherry-pick"]);
    if is_merge {
        out.extend(args(&["-m", "1"]));
    }
    out.push(oid.to_string());
    out
}

pub fn revert(oid: &str, is_merge: bool) -> Vec<String> {
    let mut out = args(&["revert", "--no-edit"]);
    if is_merge {
        out.extend(args(&["-m", "1"]));
    }
    out.push(oid.to_string());
    out
}

/// Takes one side of conflicted files and marks them resolved. During a rebase git swaps the
/// meaning of ours/theirs; `mine` always means "the commits of the branch I am working on".
pub fn resolve_conflicts(paths: &[String], mine: bool, rebasing: bool) -> Vec<Vec<String>> {
    let side = if mine == rebasing {
        "--theirs"
    } else {
        "--ours"
    };
    let mut checkout = args(&["--literal-pathspecs", "checkout", side, "--"]);
    checkout.extend(paths.iter().cloned());
    let mut add = args(&["--literal-pathspecs", "add", "--"]);
    add.extend(paths.iter().cloned());
    vec![checkout, add]
}

/// Programs git can start to compare and merge files, with the names to show for them.
pub const TOOLS: [(&str, &str); 8] = [
    ("vscode", "Visual Studio Code"),
    ("winmerge", "WinMerge"),
    ("bc", "Beyond Compare"),
    ("kdiff3", "KDiff3"),
    ("meld", "Meld"),
    ("p4merge", "P4Merge"),
    ("araxis", "Araxis Merge"),
    ("smerge", "Sublime Merge"),
];

/// What an external diff compares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffSides {
    /// Index and working copy.
    Unstaged,
    /// HEAD and index.
    Staged,
    /// Two commits (or trees).
    Commits(String, String),
}

/// Shows one file in an external program; returns when the program is closed. With an empty
/// `tool`, the one in git's configuration.
pub fn difftool(tool: &str, sides: &DiffSides, path: &str) -> Vec<String> {
    let mut out = args(&["--literal-pathspecs", "difftool", "--no-prompt"]);
    if !tool.is_empty() {
        out.push(format!("--tool={tool}"));
    }
    match sides {
        DiffSides::Unstaged => {}
        DiffSides::Staged => out.push("--cached".into()),
        DiffSides::Commits(from, to) => out.extend([from.clone(), to.clone()]),
    }
    out.extend(["--".into(), path.to_string()]);
    out
}

/// Opens a conflicted file in an external program. git stages it once it is resolved.
pub fn mergetool(tool: &str, path: &str) -> Vec<String> {
    let mut out = args(&[
        "-c",
        "mergetool.keepBackup=false",
        "mergetool",
        "--no-prompt",
    ]);
    if !tool.is_empty() {
        out.push(format!("--tool={tool}"));
    }
    out.extend(["--".into(), path.to_string()]);
    out
}

/// Writes a commit, with its message, to a file that `git am` takes.
pub fn save_commit_patch(oid: &str, dest: &str) -> Vec<String> {
    let mut out = args(&["format-patch", "-1", "--binary", "--no-signature"]);
    out.extend([format!("--output={dest}"), oid.to_string()]);
    out
}

/// Writes the files of a commit to a `.zip` or `.tar.gz`, in a folder named `folder`.
pub fn archive(oid: &str, dest: &str, folder: &str) -> Vec<String> {
    let (prefix, output) = (format!("--prefix={folder}/"), format!("--output={dest}"));
    args(&["archive", &prefix, &output, oid])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchTarget {
    WorkingCopy,
    /// The working copy and the index.
    Index,
    /// Commits with the messages and authors in the patch.
    Commits,
}

pub fn apply_patch(file: &str, target: PatchTarget, reverse: bool) -> Vec<String> {
    let mut out = match target {
        PatchTarget::WorkingCopy => args(&["apply", "--whitespace=nowarn"]),
        PatchTarget::Index => args(&["apply", "--whitespace=nowarn", "--index"]),
        PatchTarget::Commits => args(&["am", "--3way"]),
    };
    if reverse && target != PatchTarget::Commits {
        out.push("--reverse".into());
    }
    out.extend(["--".into(), file.to_string()]);
    out
}

/// Continue or abort the operation in progress (`RepoStatus::repo_state`).
pub fn continue_or_abort(state: &str, abort: bool) -> Option<Vec<String>> {
    let cmd = match state {
        "merge" => "merge",
        "rebase" => "rebase",
        "cherry-pick" => "cherry-pick",
        "revert" => "revert",
        "patch" => "am",
        _ => return None,
    };
    Some(args(&[cmd, if abort { "--abort" } else { "--continue" }]))
}

/// Sets a repository up for git-flow with its usual prefixes. `main` must exist; `develop` is
/// created from it when missing.
pub fn flow_init(main: &str, develop: &str, develop_exists: bool) -> Vec<Vec<String>> {
    let settings = [
        ("branch.master", main),
        ("branch.develop", develop),
        ("prefix.feature", "feature/"),
        ("prefix.bugfix", "bugfix/"),
        ("prefix.release", "release/"),
        ("prefix.hotfix", "hotfix/"),
        ("prefix.support", "support/"),
        ("prefix.versiontag", ""),
    ];
    let mut out = Vec::new();
    if !develop_exists {
        out.push(args(&["branch", "--no-track", develop, main]));
    }
    out.extend(settings.map(|(key, value)| {
        let key = format!("gitflow.{key}");
        args(&["config", "--local", &key, value])
    }));
    out
}

/// `kind`: feature, release or hotfix. Releases and hotfixes are tagged with their name.
pub fn flow_finish(kind: &str, name: &str) -> Vec<String> {
    if kind == "feature" {
        args(&["flow", kind, "finish", name])
    } else {
        args(&["flow", kind, "finish", "-m", name, name])
    }
}

/// Git LFS: the changes of the Track / Untrack sheet. `install` sets LFS up for this
/// repository only (hooks and filters; git's global configuration is left alone).
pub fn lfs_changes(install: bool, track: &[String], untrack: &[String]) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    if install {
        out.push(args(&["lfs", "install", "--local"]));
    }
    for (verb, patterns) in [("track", track), ("untrack", untrack)] {
        if !patterns.is_empty() {
            let mut command = args(&["lfs", verb, "--"]);
            command.extend(patterns.iter().cloned());
            out.push(command);
        }
    }
    out
}

/// `fetch`, `pull` or `prune` of the LFS content.
pub fn lfs(verb: &str) -> Vec<String> {
    args(&["lfs", verb])
}

/// Patterns stored in LFS, from the text of a `.gitattributes` file.
pub fn lfs_patterns(gitattributes: &str) -> Vec<String> {
    let lines = gitattributes.lines().map(str::trim);
    let lines = lines.filter(|l| !l.starts_with('#'));
    lines
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            let pattern = words.next()?;
            words
                .any(|w| w == "filter=lfs")
                .then(|| pattern.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lfs_patterns_come_from_gitattributes() {
        let text = "# images\n*.psd filter=lfs diff=lfs merge=lfs -text\n*.txt text\n\
                    \n  assets/** filter=lfs diff=lfs merge=lfs -text\n";
        assert_eq!(lfs_patterns(text), ["*.psd", "assets/**"]);
        assert!(lfs_changes(false, &[], &[]).is_empty());
        let all = lfs_changes(true, &["*.bin".into()], &["*.psd".into()]);
        assert_eq!(all.len(), 3);
        assert_eq!(all[1], ["lfs", "track", "--", "*.bin"]);
    }

    #[test]
    fn names_that_look_like_options_or_break_refs_are_refused() {
        for bad in ["", "-d", "a..b", "a b", "x.lock", "a~1", "/a"] {
            assert!(!is_valid_branch_name(bad), "{bad:?}");
            assert!(!is_valid_tag_name(bad), "{bad:?}");
        }
        assert!(is_valid_branch_name("feature/tính-năng"));
        assert!(is_valid_tag_name("v1.0.0"));
    }

    #[test]
    fn longest_remote_wins() {
        let remotes = ["origin", "origin/fork"];
        assert_eq!(
            split_remote_branch("origin/fork/main", &remotes),
            Some(("origin/fork", "main"))
        );
        assert_eq!(
            split_remote_branch("origin/a/b", &remotes),
            Some(("origin", "a/b"))
        );
        assert_eq!(split_remote_branch("other/a", &remotes), None);
    }

    #[test]
    fn push_groups_tracking_branches() {
        let b = |local: &str, track| PushBranch {
            local: local.into(),
            remote_branch: local.into(),
            track,
        };
        let cmds = push("origin", &[b("a", true), b("b", false)], true, false);
        assert_eq!(cmds.len(), 3);
        let first = [
            "push",
            "--set-upstream",
            "origin",
            "refs/heads/a:refs/heads/a",
        ];
        assert_eq!(cmds[0], first);
        assert_eq!(cmds[1], ["push", "origin", "refs/heads/b:refs/heads/b"]);
        assert_eq!(cmds[2], ["push", "origin", "--tags"]);
    }
}

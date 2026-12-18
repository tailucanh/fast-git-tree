//! Runs the commands behind the dialogs (`git_core::ops`) on real repositories and checks the
//! result with `git` itself.

use git_core::ops::{
    self, DiffSides, MergeOptions, PatchTarget, PushBranch, ResetMode, StashOptions, TagOptions,
};
use git_core::{
    CancelToken, FileChangeKind, GitEngine, LogQuery, LogScope, OutputSink, RebaseAction,
    RebaseStep, SearchKind,
};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) -> String {
    GitEngine::run_git_cli(dir, args).unwrap_or_else(|e| panic!("git {args:?}: {e}"))
}

fn run(dir: &Path, args: &[String]) -> git_core::Result<String> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    GitEngine::run_git_cli(dir, &refs)
}

fn run_all(dir: &Path, commands: &[Vec<String>]) {
    for c in commands {
        run(dir, c).unwrap_or_else(|e| panic!("git {c:?}: {e}"));
    }
}

fn configure(dir: &Path) {
    for (k, v) in [
        ("user.name", "Tester"),
        ("user.email", "tester@example.com"),
        ("core.autocrlf", "false"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", ".git/hooks"),
    ] {
        git(dir, &["config", k, v]);
    }
}

fn commit_file(dir: &Path, name: &str, text: &str, message: &str) {
    std::fs::write(dir.join(name), text).expect("write");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
}

/// A repository with one commit on `main`, and a bare `origin` it is pushed to.
fn fixture() -> (TempDir, PathBuf) {
    let tmp = TempDir::new().expect("tmp");
    let origin = tmp.path().join("origin.git");
    let work = tmp.path().join("work");
    std::fs::create_dir_all(&origin).expect("mkdir");
    std::fs::create_dir_all(&work).expect("mkdir");
    git(&origin, &["init", "-q", "--bare", "-b", "main"]);
    git(&work, &["init", "-q", "-b", "main"]);
    configure(&work);
    commit_file(&work, "a.txt", "one\ntwo\nthree\n", "base");
    let url = origin.to_string_lossy().to_string();
    git(&work, &["remote", "add", "origin", &url]);
    git(&work, &["push", "-q", "-u", "origin", "main"]);
    (tmp, work)
}

fn head(dir: &Path) -> String {
    git(dir, &["rev-parse", "HEAD"])
}

#[test]
fn branch_push_and_pull() {
    let (tmp, work) = fixture();
    run(&work, &ops::new_branch("feature/x", None, true)).expect("new branch");
    assert_eq!(git(&work, &["branch", "--show-current"]), "feature/x");
    commit_file(&work, "x.txt", "x\n", "x");
    let branches = [PushBranch {
        local: "feature/x".into(),
        remote_branch: "feature/y".into(),
        track: true,
    }];
    run_all(&work, &ops::push("origin", &branches, false, false));
    assert_eq!(
        git(&work, &["rev-parse", "--abbrev-ref", "feature/x@{u}"]),
        "origin/feature/y"
    );

    // A second clone checks the remote branch out, adds to it and pushes; we pull it.
    let other = tmp.path().join("other");
    let origin = tmp.path().join("origin.git").to_string_lossy().to_string();
    git(
        tmp.path(),
        &["clone", "-q", &origin, &other.to_string_lossy()],
    );
    configure(&other);
    run(
        &other,
        &ops::checkout_remote_branch("feature/y", "origin/feature/y", true),
    )
    .expect("checkout remote");
    commit_file(&other, "y.txt", "y\n", "from other");
    git(&other, &["push", "-q"]);
    run(
        &work,
        &ops::pull("origin", "feature/y", MergeOptions::default()),
    )
    .expect("pull");
    assert_eq!(head(&work), head(&other));

    run(&work, &ops::rename_branch("feature/x", "renamed")).expect("rename");
    git(&work, &["checkout", "-q", "main"]);
    assert!(
        run(&work, &ops::delete_branches(&["renamed".into()], false)).is_ok(),
        "merged into its upstream, so -d accepts it"
    );
    run(&work, &ops::delete_remote_branch("origin", "feature/y")).expect("delete remote");
    assert_eq!(
        git(&work, &["ls-remote", "--heads", "origin", "feature/y"]),
        ""
    );
}

#[test]
fn merge_options_and_conflict_resolution() {
    let (_tmp, work) = fixture();
    git(&work, &["checkout", "-q", "-b", "side"]);
    commit_file(&work, "b.txt", "b\n", "side work");
    let side = head(&work);
    git(&work, &["checkout", "-q", "main"]);
    let no_ff = MergeOptions {
        no_ff: true,
        ..Default::default()
    };
    run(&work, &ops::merge(&side, no_ff)).expect("merge");
    assert_eq!(git(&work, &["rev-parse", "HEAD^2"]), side);

    // Both sides change the same line.
    git(&work, &["checkout", "-q", "-b", "theirs"]);
    commit_file(&work, "a.txt", "one\nTHEIRS\nthree\n", "theirs");
    git(&work, &["checkout", "-q", "main"]);
    commit_file(&work, "a.txt", "one\nMINE\nthree\n", "mine");
    let merged = run(&work, &ops::merge("theirs", MergeOptions::default()));
    assert!(merged.is_err(), "conflict expected");
    let snap = GitEngine::load_snapshot(&work, &LogQuery::all(50)).expect("snapshot");
    assert_eq!(snap.status.repo_state, "merge");
    let prepared = snap.prepared_message.expect("MERGE_MSG");
    assert!(prepared.starts_with("Merge branch 'theirs'"), "{prepared}");
    assert!(!prepared.contains('#'), "{prepared}");
    let shown =
        GitEngine::diff_working_files_cancellable(&work, &["a.txt"], false, &CancelToken::never())
            .expect("diff");
    assert_eq!(shown[0].kind, FileChangeKind::Conflicted);
    let lines = shown[0].hunks.iter().flat_map(|h| &h.lines);
    let text: String = lines.map(|l| format!("{}\n", l.content)).collect();
    assert!(
        text.contains("<<<<<<<") && text.contains("THEIRS"),
        "{text}"
    );
    assert!(shown[0].hunks.iter().all(|h| h.raw_patch.is_empty()));

    run_all(
        &work,
        &ops::resolve_conflicts(&["a.txt".into()], true, false),
    );
    let text = std::fs::read_to_string(work.join("a.txt")).expect("read");
    assert_eq!(text, "one\nMINE\nthree\n");
    GitEngine::commit_cli(&work, &prepared, &[], &CancelToken::never(), None).expect("commit");
    assert_eq!(
        git(&work, &["rev-parse", "HEAD^2"]),
        git(&work, &["rev-parse", "theirs"]),
        "the commit that ends a merge keeps both parents"
    );
}

#[test]
fn rebase_conflict_keeps_mine_and_can_abort() {
    let (_tmp, work) = fixture();
    git(&work, &["checkout", "-q", "-b", "topic"]);
    commit_file(&work, "a.txt", "one\nTOPIC\nthree\n", "topic");
    let topic = head(&work);
    git(&work, &["checkout", "-q", "main"]);
    commit_file(&work, "a.txt", "one\nMAIN\nthree\n", "main");
    git(&work, &["checkout", "-q", "topic"]);
    let rebase = MergeOptions {
        rebase: true,
        ..Default::default()
    };
    assert!(run(&work, &ops::merge("main", rebase)).is_err());
    let abort = ops::continue_or_abort("rebase", true).expect("command");
    run(&work, &abort).expect("abort");
    assert_eq!(head(&work), topic);

    assert!(run(&work, &ops::merge("main", rebase)).is_err());
    run_all(
        &work,
        &ops::resolve_conflicts(&["a.txt".into()], true, true),
    );
    let go_on = ops::continue_or_abort("rebase", false).expect("command");
    run(&work, &go_on).expect("continue without an editor");
    let text = std::fs::read_to_string(work.join("a.txt")).expect("read");
    assert_eq!(text, "one\nTOPIC\nthree\n");
}

#[test]
fn tags_stash_reset_cherry_pick_revert() {
    let (_tmp, work) = fixture();
    let base = head(&work);
    let tag = TagOptions {
        name: "v1".into(),
        target: base.clone(),
        message: "first".into(),
        push_to: Some("origin".into()),
        ..Default::default()
    };
    run_all(&work, &ops::add_tag(&tag));
    assert_eq!(git(&work, &["cat-file", "-t", "v1"]), "tag");
    assert!(git(&work, &["ls-remote", "--tags", "origin"]).contains("refs/tags/v1"));
    run_all(&work, &ops::delete_tag("v1", Some("origin")));
    assert_eq!(git(&work, &["ls-remote", "--tags", "origin"]), "");

    std::fs::write(work.join("a.txt"), "staged\n").expect("write");
    git(&work, &["add", "a.txt"]);
    std::fs::write(work.join("new.txt"), "n\n").expect("write");
    let staged = StashOptions {
        message: "only staged".into(),
        staged_only: true,
        ..Default::default()
    };
    run(&work, &ops::stash(&staged)).expect("stash staged");
    assert_eq!(git(&work, &["status", "--porcelain"]), "?? new.txt");
    let untracked = StashOptions {
        untracked: true,
        ..Default::default()
    };
    run(&work, &ops::stash(&untracked)).expect("stash untracked");
    assert_eq!(git(&work, &["status", "--porcelain"]), "");

    commit_file(&work, "c.txt", "c\n", "add c");
    let c = head(&work);
    run(&work, &ops::reset(&base, ResetMode::Hard)).expect("reset");
    assert_eq!(head(&work), base);
    run(&work, &ops::cherry_pick(&c, false)).expect("pick");
    assert!(work.join("c.txt").exists());
    run(&work, &ops::revert(&head(&work), false)).expect("revert");
    assert!(!work.join("c.txt").exists());
}

#[test]
fn commit_runs_hooks_and_flags() {
    let (_tmp, work) = fixture();
    std::fs::create_dir_all(work.join(".git/hooks")).expect("mkdir");
    let hook = work.join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\necho refused >&2\nexit 1\n").expect("write");
    #[cfg(unix)]
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("chmod");
    std::fs::write(work.join("a.txt"), "changed\n").expect("write");
    git(&work, &["add", "a.txt"]);
    let never = CancelToken::never();
    let err = GitEngine::commit_cli(&work, "msg", &[], &never, None).expect_err("hook refuses");
    assert!(err.to_string().contains("refused"), "{err}");
    let message = "tiêu đề\n\n# not a comment";
    GitEngine::commit_cli(&work, message, &["--no-verify", "--signoff"], &never, None)
        .expect("commit");
    let body = git(&work, &["log", "-1", "--format=%B"]);
    // git puts the trailer above a last paragraph of "#" lines, but keeps every line.
    assert!(body.starts_with("tiêu đề\n"), "{body}");
    assert!(body.contains("# not a comment"), "{body}");
    assert!(body.contains("Signed-off-by: Tester"), "{body}");
}

#[test]
fn log_scopes_worktree_row_and_search() {
    let (_tmp, work) = fixture();
    git(&work, &["checkout", "-q", "-b", "side"]);
    commit_file(&work, "s.txt", "needle in side\n", "Side [commit]");
    git(&work, &["checkout", "-q", "main"]);
    git(&work, &["mv", "a.txt", "b.txt"]);
    git(&work, &["commit", "-q", "-m", "rename a to b"]);

    let mut query = LogQuery::all(100);
    let all = GitEngine::load_snapshot(&work, &query).expect("snapshot");
    assert_eq!(all.commits.len(), 3);
    assert!(all.worktree_row.is_none(), "clean tree");
    query.scope = LogScope::CurrentBranch;
    let current = GitEngine::load_snapshot(&work, &query).expect("snapshot");
    assert_eq!(current.commits.len(), 2);
    assert_eq!(current.remotes[0].name, "origin");
    assert_eq!(current.user_name, "Tester");

    std::fs::write(work.join("b.txt"), "dirty\n").expect("write");
    query.scope = LogScope::AllBranches;
    let dirty = GitEngine::load_snapshot(&work, &query).expect("snapshot");
    let row = dirty.worktree_row.expect("row for the changes");
    let head_row = dirty
        .commits
        .iter()
        .find(|c| Some(&c.oid) == dirty.status.head_oid.as_ref())
        .expect("head");
    assert_eq!(row.edges_down.len(), 1);
    assert!(
        head_row
            .graph
            .incoming_lanes
            .iter()
            .any(|&(lane, _)| lane == row.edges_down[0].to_lane),
        "the changes are linked to HEAD"
    );

    let never = CancelToken::never();
    let find = |kind, text: &str| -> Vec<String> {
        GitEngine::search_commits(&work, kind, text, 50, &never)
            .expect("search")
            .into_iter()
            .map(|c| c.summary)
            .collect()
    };
    assert_eq!(find(SearchKind::Message, "side [C"), ["Side [commit]"]);
    assert_eq!(find(SearchKind::FileChanges, "needle"), ["Side [commit]"]);
    assert_eq!(find(SearchKind::Author, "tester").len(), 3);
    assert_eq!(
        find(SearchKind::FileHistory, "b.txt"),
        ["rename a to b", "base"]
    );
}

#[test]
fn reverse_one_hunk_of_a_commit() {
    let (_tmp, work) = fixture();
    let numbered = |a: &str, b: &str| {
        let mut lines: Vec<String> = (1..=40).map(|i| format!("line {i}")).collect();
        lines[1] = a.to_string();
        lines[35] = b.to_string();
        lines.join("\n") + "\n"
    };
    commit_file(&work, "n.txt", &numbered("old a", "old b"), "numbers");
    commit_file(&work, "n.txt", &numbered("new a", "new b"), "edit");
    let oid = head(&work);
    let diff = GitEngine::diff_commit(&work, &oid).expect("diff");
    let header = diff[0].hunks[1].header.clone();
    GitEngine::reverse_commit_hunk(&work, &oid, "n.txt", &header).expect("reverse");
    let text = std::fs::read_to_string(work.join("n.txt")).expect("read");
    assert_eq!(text, numbered("new a", "old b"));
    assert!(GitEngine::reverse_commit_hunk(&work, &oid, "n.txt", "@@ nope @@").is_err());
}

#[test]
fn git_flow_accepts_our_setup() {
    let (_tmp, work) = fixture();
    if GitEngine::run_git_cli(&work, &["flow", "version"]).is_err() {
        return; // git-flow is not installed here
    }
    run_all(&work, &ops::flow_init("main", "develop", false));
    let values = GitEngine::config_values(&work, &["gitflow.prefix.hotfix", "gitflow.none"]);
    assert_eq!(values.len(), 1);
    assert_eq!(values["gitflow.prefix.hotfix"], "hotfix/");

    git(&work, &["flow", "feature", "start", "one"]);
    assert_eq!(git(&work, &["branch", "--show-current"]), "feature/one");
    commit_file(&work, "f.txt", "f\n", "feature");
    run(&work, &ops::flow_finish("feature", "one")).expect("finish feature");
    assert_eq!(git(&work, &["branch", "--show-current"]), "develop");
    git(&work, &["flow", "release", "start", "1.0"]);
    commit_file(&work, "v.txt", "1.0\n", "version");
    run(&work, &ops::flow_finish("release", "1.0")).expect("finish release");
    assert_eq!(git(&work, &["tag"]), "1.0");
    assert_eq!(git(&work, &["show", "main:v.txt"]), "1.0");
}

#[test]
fn git_lfs_tracks_and_untracks() {
    let (_tmp, work) = fixture();
    if GitEngine::run_git_cli(&work, &["lfs", "version"]).is_err() {
        return; // Git LFS is not installed here
    }
    assert!(!GitEngine::lfs_ready(&work));
    run_all(
        &work,
        &ops::lfs_changes(true, &["*.bin".into(), "big data/*".into()], &[]),
    );
    assert!(GitEngine::lfs_ready(&work));
    let attributes = std::fs::read_to_string(work.join(".gitattributes")).expect("read");
    let mut patterns = ops::lfs_patterns(&attributes);
    // git lfs writes the patterns of one command in no fixed order.
    patterns.sort();
    assert_eq!(patterns, ["*.bin", "big[[:space:]]data/*"]);
    commit_file(&work, "x.bin", "binary\n", "lfs file");
    assert_eq!(git(&work, &["lfs", "ls-files", "--name-only"]), "x.bin");
    // The repository's object holds a pointer, not the content.
    assert!(git(&work, &["cat-file", "-p", "HEAD:x.bin"]).starts_with("version https://git-lfs"));
    run_all(&work, &ops::lfs_changes(false, &[], &["*.bin".into()]));
    let attributes = std::fs::read_to_string(work.join(".gitattributes")).expect("read");
    assert_eq!(ops::lfs_patterns(&attributes), ["big[[:space:]]data/*"]);
    // A pattern as the file spells it can be untracked too.
    let listed = ops::lfs_patterns(&attributes);
    run_all(&work, &ops::lfs_changes(false, &[], &listed));
    let attributes = std::fs::read_to_string(work.join(".gitattributes")).expect("read");
    assert!(ops::lfs_patterns(&attributes).is_empty(), "{attributes}");
    run(&work, &ops::lfs("prune")).expect("prune");
}

#[test]
fn subtree_add_pull_push_and_link() {
    let (tmp, work) = fixture();
    if let Err(e) = GitEngine::run_git_cli(&work, &["subtree", "-h"])
        && e.to_string().contains("not a git command")
    {
        return; // git subtree is not installed here
    }
    // The library: a bare repository filled from a clone.
    let lib = tmp.path().join("lib.git");
    let lib_work = tmp.path().join("lib-work");
    std::fs::create_dir_all(&lib).expect("mkdir");
    std::fs::create_dir_all(&lib_work).expect("mkdir");
    git(&lib, &["init", "-q", "--bare", "-b", "main"]);
    git(&lib_work, &["init", "-q", "-b", "main"]);
    configure(&lib_work);
    commit_file(&lib_work, "lib.txt", "v1\n", "lib v1");
    let url = lib.to_string_lossy().to_string();
    git(&lib_work, &["push", "-q", &url, "main"]);

    let s = ops::Subtree {
        prefix: "vendor/lib".into(),
        url: url.clone(),
        branch: "main".into(),
        squash: true,
    };
    run_all(&work, &s.add());
    assert_eq!(
        std::fs::read_to_string(work.join("vendor/lib/lib.txt")).expect("read"),
        "v1\n"
    );
    assert_eq!(GitEngine::subtrees(&work), std::slice::from_ref(&s));

    commit_file(&lib_work, "lib.txt", "v2\n", "lib v2");
    git(&lib_work, &["push", "-q", &url, "main"]);
    run(&work, &s.pull()).expect("pull");
    assert_eq!(
        std::fs::read_to_string(work.join("vendor/lib/lib.txt")).expect("read"),
        "v2\n"
    );

    commit_file(&work, "vendor/lib/more.txt", "app\n", "change the library");
    let to = ops::Subtree {
        branch: "from-app".into(),
        ..s.clone()
    };
    run(&work, &to.push()).expect("push");
    assert_eq!(git(&lib, &["show", "from-app:more.txt"]), "app");

    run(&work, &s.unlink()).expect("unlink");
    assert!(GitEngine::subtrees(&work).is_empty());
    run_all(&work, &s.link());
    assert_eq!(GitEngine::subtrees(&work).len(), 1);
}

#[test]
fn discard_and_unstage_take_names_literally() {
    let (_tmp, work) = fixture();
    for name in ["[id].tsx", "i.tsx"] {
        commit_file(&work, name, "old\n", name);
    }
    for name in ["[id].tsx", "i.tsx"] {
        std::fs::write(work.join(name), "new\n").expect("write");
    }
    // As a glob, "[id].tsx" names i.tsx and not itself.
    git(&work, &["add", "-A"]);
    GitEngine::unstage_file(&work, "[id].tsx").expect("unstage");
    assert_eq!(git(&work, &["diff", "--cached", "--name-only"]), "i.tsx");
    git(&work, &["reset", "-q"]);
    GitEngine::discard_file(&work, "[id].tsx").expect("discard");
    let read = |name: &str| std::fs::read_to_string(work.join(name)).expect("read");
    assert_eq!(read("[id].tsx"), "old\n");
    assert_eq!(read("i.tsx"), "new\n", "another file must not be touched");
    // A new file leaves the index and stays on disk.
    std::fs::write(work.join("n.txt"), "n\n").expect("write");
    git(&work, &["add", "n.txt"]);
    GitEngine::unstage_file(&work, "n.txt").expect("unstage new");
    assert_eq!(git(&work, &["status", "--porcelain", "n.txt"]), "?? n.txt");
}

#[test]
fn discard_refuses_a_conflicted_file() {
    let (_tmp, work) = fixture();
    git(&work, &["checkout", "-q", "-b", "other"]);
    commit_file(&work, "a.txt", "theirs\n", "theirs");
    git(&work, &["checkout", "-q", "main"]);
    commit_file(&work, "b.txt", "b\n", "b");
    commit_file(&work, "a.txt", "ours\n", "ours");
    assert!(run(&work, &["merge".into(), "other".into()]).is_err());
    std::fs::write(work.join("a.txt"), "half resolved by hand\n").expect("write");
    std::fs::write(work.join("b.txt"), "edited\n").expect("write");
    assert!(GitEngine::discard_paths(&work, &["b.txt", "a.txt"]).is_err());
    let read = |name: &str| std::fs::read_to_string(work.join(name)).expect("read");
    assert_eq!(read("a.txt"), "half resolved by hand\n");
    assert_eq!(read("b.txt"), "edited\n", "nothing is discarded on refusal");
}

#[test]
fn blame_names_the_commit_of_each_line() {
    let (_tmp, work) = fixture();
    let base = head(&work);
    git(&work, &["mv", "a.txt", "tiếng Việt.rs"]);
    git(&work, &["commit", "-q", "-m", "rename"]);
    commit_file(&work, "tiếng Việt.rs", "one\nfn x() {}\nthree\n\n", "edit");
    let edit = head(&work);
    let file = "tiếng Việt.rs";
    std::fs::write(work.join(file), "zero\none\nfn x() {}\nthree\n\n").expect("write");

    let never = CancelToken::never();
    let b = GitEngine::blame(&work, file, None, &never).expect("blame");
    let of = |i: usize| &b.commits[b.lines[i].commit];
    assert_eq!(b.lines.len(), 5, "the empty last line counts");
    assert!(!of(0).is_committed());
    assert_eq!(
        (of(1).oid.as_str(), of(1).summary.as_str()),
        (base.as_str(), "base")
    );
    assert_eq!(
        (of(2).oid.as_str(), of(2).author.as_str()),
        (edit.as_str(), "Tester")
    );
    assert!(!b.lines[2].spans.is_empty(), "highlighted");
    assert_eq!(of(1).previous, None);

    // Back in time: the file before that commit, under the name it had.
    let (oid, name) = of(2).previous.clone().expect("has a parent");
    let older = GitEngine::blame(&work, &name, Some(&oid), &never).expect("older");
    assert_eq!(older.lines.len(), 3);
    assert_eq!(older.commits.len(), 1);

    std::fs::write(work.join("bin"), [0u8, 1, 2, 10]).expect("write");
    git(&work, &["add", "bin"]);
    git(&work, &["commit", "-q", "-m", "bin"]);
    assert!(GitEngine::blame(&work, "bin", None, &never).is_err());
}

fn step(oid: &str, action: RebaseAction, message: Option<&str>) -> RebaseStep {
    RebaseStep {
        oid: oid.to_string(),
        action,
        message: message.map(str::to_string),
    }
}

/// `(base, commits)`: five commits on their own files in a folder git must be quoted for.
fn rebase_fixture() -> (TempDir, PathBuf, String, Vec<String>) {
    let tmp = TempDir::new().expect("tmp");
    let work = tmp.path().join("it's a repo");
    std::fs::create_dir_all(&work).expect("mkdir");
    git(&work, &["init", "-q", "-b", "main"]);
    configure(&work);
    commit_file(&work, "a.txt", "a\n", "base");
    let base = head(&work);
    for n in 1..=5 {
        commit_file(&work, &format!("f{n}.txt"), "x\n", &format!("c{n}"));
    }
    let found = GitEngine::rebase_candidates(&work, &base).expect("candidates");
    let oids = found.into_iter().map(|c| c.oid).collect();
    (tmp, work, base, oids)
}

#[test]
fn interactive_rebase_follows_the_plan() {
    let (_tmp, work, base, c) = rebase_fixture();
    let tip = head(&work);
    let never = CancelToken::never();
    let steps = [
        step(&c[1], RebaseAction::Pick, Some("#12 second\n\nwith a body")),
        step(&c[3], RebaseAction::Squash, None),
        step(&c[2], RebaseAction::Drop, None),
        step(&c[4], RebaseAction::Squash, Some("")),
        step(&c[0], RebaseAction::Pick, None),
    ];
    GitEngine::interactive_rebase(&work, &base, &tip, &steps, &never, None).expect("rebase");
    let range = format!("{base}..");
    assert_eq!(
        git(&work, &["log", "--format=%s", &range]),
        "c1\n#12 second"
    );
    assert_eq!(
        git(&work, &["log", "-1", "--skip=1", "--format=%B"]),
        "#12 second\n\nwith a body\n\nc4"
    );
    assert_eq!(
        git(&work, &["ls-files"]),
        "a.txt\nf1.txt\nf2.txt\nf4.txt\nf5.txt"
    );
    assert_eq!(git(&work, &["branch", "--show-current"]), "main");
    assert!(git(&work, &["status", "--porcelain"]).is_empty());

    // The plan is for a branch that is not there any more.
    let again = GitEngine::interactive_rebase(&work, &base, &tip, &steps, &never, None);
    assert!(again.is_err());
}

#[test]
fn interactive_rebase_can_stop_and_go_on() {
    let (_tmp, work, base, c) = rebase_fixture();
    let never = CancelToken::never();
    let steps = [
        step(&c[0], RebaseAction::Edit, Some("stopped here")),
        step(&c[1], RebaseAction::Pick, None),
        step(&c[2], RebaseAction::Drop, None),
        step(&c[3], RebaseAction::Drop, None),
        step(&c[4], RebaseAction::Drop, None),
    ];
    let tip = head(&work);
    GitEngine::interactive_rebase(&work, &base, &tip, &steps, &never, None).expect("rebase");
    let status = GitEngine::read_status(&GitEngine::open_repo(&work).expect("open"));
    assert_eq!(status.expect("status").repo_state, "rebase");
    assert_eq!(git(&work, &["log", "-1", "--format=%s"]), "stopped here");
    let go = ops::continue_or_abort("rebase", false).expect("command");
    run(&work, &go).expect("continue");
    let range = format!("{base}..");
    assert_eq!(
        git(&work, &["log", "--format=%s", &range]),
        "c2\nstopped here"
    );
}

#[test]
fn interactive_rebase_refuses_what_it_cannot_do() {
    let (_tmp, work, base, c) = rebase_fixture();
    let never = CancelToken::never();
    let tip = head(&work);
    let squash_first = [step(&c[0], RebaseAction::Squash, None)];
    let r = GitEngine::interactive_rebase(&work, &base, &tip, &squash_first, &never, None);
    assert!(r.is_err());
    let no_message = [step(&c[0], RebaseAction::Pick, Some(" \n"))];
    let r = GitEngine::interactive_rebase(&work, &base, &tip, &no_message, &never, None);
    assert!(r.is_err());
    assert_eq!(head(&work), tip);
    assert!(
        GitEngine::rebase_candidates(&work, &tip).is_err(),
        "nothing after HEAD"
    );

    git(&work, &["checkout", "-q", "-b", "side", &base]);
    commit_file(&work, "s.txt", "s\n", "side");
    let side = head(&work);
    git(&work, &["checkout", "-q", "main"]);
    assert!(
        GitEngine::rebase_candidates(&work, &side).is_err(),
        "other branch"
    );
    git(&work, &["merge", "-q", "--no-edit", "side"]);
    let merge = head(&work);
    assert!(GitEngine::rebase_candidates(&work, &base).is_err(), "merge");
    commit_file(&work, "z.txt", "z\n", "after the merge");
    let after = GitEngine::rebase_candidates(&work, &merge).expect("after the merge");
    assert_eq!(after.len(), 1);
}

#[test]
fn output_is_handed_out_while_git_runs() {
    let (_tmp, work) = fixture();
    let lines = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&lines);
    let sink: OutputSink = Arc::new(move |l: &str| seen.lock().expect("lock").push(l.to_string()));
    let never = CancelToken::never();
    let script = r"alias.p=!printf '10%%\r50%%\rdone\nlast'";
    let out = GitEngine::run_git_cli_streamed(&work, &["-c", script, "p"], &never, Some(sink));
    assert_eq!(*lines.lock().expect("lock"), ["10%", "50%", "done", "last"]);
    assert_eq!(
        out.expect("ran"),
        "done\nlast",
        "progress is not in the result"
    );
}

#[test]
fn background_fetch_updates_the_remote_branches() {
    let (tmp, work) = fixture();
    let other = tmp.path().join("other");
    let origin = tmp.path().join("origin.git");
    let (from, to) = (origin.to_string_lossy(), other.to_string_lossy());
    git(tmp.path(), &["clone", "-q", &from, &to]);
    configure(&other);
    commit_file(&other, "n.txt", "n\n", "from elsewhere");
    git(&other, &["push", "-q"]);
    let never = CancelToken::never();
    GitEngine::fetch_unattended(&work, &never).expect("fetch");
    assert_eq!(git(&work, &["rev-parse", "origin/main"]), head(&other));
    git(&work, &["remote", "remove", "origin"]);
    assert_eq!(
        GitEngine::fetch_unattended(&work, &never).expect("no remote"),
        ""
    );
}

/// A clone of `work` at `rev`, to apply patches to.
fn clone_at(work: &Path, rev: &str) -> (TempDir, PathBuf) {
    let tmp = TempDir::new().expect("tmp");
    let copy = tmp.path().join("copy");
    let (from, to) = (work.to_string_lossy(), copy.to_string_lossy());
    git(tmp.path(), &["clone", "-q", &from, &to]);
    configure(&copy);
    git(&copy, &["reset", "-q", "--hard", rev]);
    (tmp, copy)
}

#[test]
fn working_copy_patch_has_every_kind_of_change() {
    let (tmp, work) = fixture();
    commit_file(&work, "old.txt", "will go\n", "old");
    commit_file(&work, "gone.txt", "will move\nsame\nlines\n", "gone");
    git(&work, &["push", "-q"]);
    std::fs::write(work.join("a.txt"), "one\n2\nthree\n").expect("write");
    git(&work, &["add", "a.txt"]);
    std::fs::write(work.join("a.txt"), "one\n2\n3\n").expect("write");
    std::fs::write(work.join("dữ liệu [1].bin"), [0u8, 1, 2, 255, 10]).expect("write");
    std::fs::remove_file(work.join("old.txt")).expect("remove");
    git(&work, &["mv", "gone.txt", "moved.txt"]);
    std::fs::write(work.join("other.txt"), "not asked for\n").expect("write");
    // Added, then deleted again: on neither side.
    std::fs::write(work.join("ghost.txt"), "x").expect("write");
    git(&work, &["add", "ghost.txt"]);
    std::fs::remove_file(work.join("ghost.txt")).expect("remove");
    let before = git(&work, &["status", "--porcelain"]);

    let names = [
        "a.txt",
        "dữ liệu [1].bin",
        "old.txt",
        "gone.txt",
        "moved.txt",
        "ghost.txt",
    ];
    let names = names.map(String::from);
    let patch = tmp.path().join("all.patch");
    let token = CancelToken::never();
    GitEngine::save_working_patch(&work, &names, &patch, &token).expect("patch");
    assert_eq!(git(&work, &["status", "--porcelain"]), before, "index kept");

    let (_copy_tmp, copy) = clone_at(&work, "HEAD");
    let file = patch.to_string_lossy().to_string();
    run(&copy, &ops::apply_patch(&file, PatchTarget::Index, false)).expect("apply");
    for name in ["a.txt", "dữ liệu [1].bin", "moved.txt"] {
        let read = |dir: &Path| std::fs::read(dir.join(name)).expect("read");
        assert_eq!(read(&copy), read(&work), "{name}");
    }
    for name in ["old.txt", "gone.txt", "other.txt", "ghost.txt"] {
        assert!(!copy.join(name).exists(), "{name}");
    }
    run(&copy, &ops::apply_patch(&file, PatchTarget::Index, true)).expect("reverse");
    assert_eq!(git(&copy, &["status", "--porcelain"]), "");

    let none = GitEngine::save_working_patch(&work, &["ghost.txt".into()], &patch, &token);
    assert!(none.is_err());
}

#[test]
fn patch_of_a_repository_without_commits() {
    let tmp = TempDir::new().expect("tmp");
    git(tmp.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(tmp.path().join("first.txt"), "hi\n").expect("write");
    let patch = tmp.path().join("out.patch");
    let names = ["first.txt".to_string()];
    GitEngine::save_working_patch(tmp.path(), &names, &patch, &CancelToken::never())
        .expect("patch");
    let text = std::fs::read_to_string(patch).expect("read");
    assert!(
        text.contains("new file mode") && text.contains("+hi"),
        "{text}"
    );
}

#[test]
fn commit_patch_goes_to_another_repository() {
    let (tmp, work) = fixture();
    let base = head(&work);
    commit_file(&work, "a.txt", "one\ntwo\nthree\nfour\n", "Thêm dòng bốn");
    let file = tmp.path().join("one.patch").to_string_lossy().to_string();
    run(&work, &ops::save_commit_patch(&head(&work), &file)).expect("save");

    let (_copy_tmp, copy) = clone_at(&work, &base);
    run(
        &copy,
        &ops::apply_patch(&file, PatchTarget::WorkingCopy, false),
    )
    .expect("apply");
    assert_eq!(git(&copy, &["status", "--porcelain"]), "M a.txt");
    git(&copy, &["checkout", "-q", "--", "a.txt"]);
    run(&copy, &ops::apply_patch(&file, PatchTarget::Commits, false)).expect("am");
    assert_eq!(git(&copy, &["log", "-1", "--format=%s"]), "Thêm dòng bốn");

    // A conflict leaves an operation that can be aborted.
    git(&copy, &["reset", "-q", "--hard", &base]);
    commit_file(&copy, "a.txt", "one\ntwo\nthree\nfive\n", "other");
    let other = head(&copy);
    run(&copy, &ops::apply_patch(&file, PatchTarget::Commits, false)).expect_err("conflict");
    let repo = GitEngine::open_repo(&copy).expect("repo");
    let state = GitEngine::read_status(&repo).expect("status").repo_state;
    assert_eq!(state, "patch");
    let abort = ops::continue_or_abort(&state, true).expect("command");
    run(&copy, &abort).expect("abort");
    assert_eq!(head(&copy), other);
}

#[test]
fn external_tools_get_the_right_versions() {
    let (tmp, work) = fixture();
    let first = head(&work);
    commit_file(&work, "a.txt", "committed\n", "second");
    std::fs::write(work.join("a.txt"), "staged\n").expect("write");
    git(&work, &["add", "a.txt"]);
    std::fs::write(work.join("a.txt"), "working\n").expect("write");
    let log = tmp.path().join("seen.txt");
    let log_arg = log.to_string_lossy().replace('\\', "/");
    let cmd = format!("cat \"$LOCAL\" \"$REMOTE\" > '{log_arg}'");
    git(&work, &["config", "difftool.fake.cmd", &cmd]);
    let seen = |sides: DiffSides| {
        run(&work, &ops::difftool("fake", &sides, "a.txt")).expect("difftool");
        std::fs::read_to_string(&log).expect("log")
    };
    assert_eq!(seen(DiffSides::Unstaged), "staged\nworking\n");
    assert_eq!(seen(DiffSides::Staged), "committed\nstaged\n");
    let last = head(&work);
    let base = GitEngine::diff_base(&work, &last).expect("base");
    assert_eq!(base, first);
    let sides = DiffSides::Commits(base, last);
    assert_eq!(seen(sides), "one\ntwo\nthree\ncommitted\n");
    let root = GitEngine::diff_base(&work, &first).expect("base");
    let sides = DiffSides::Commits(root, first.clone());
    assert_eq!(seen(sides), "one\ntwo\nthree\n");

    // A merge tool: what it saves is staged, and no backup stays behind.
    git(&work, &["reset", "-q", "--hard"]);
    git(&work, &["switch", "-q", "-c", "side", &first]);
    commit_file(&work, "a.txt", "side\n", "side");
    run(&work, &ops::merge("main", MergeOptions::default())).expect_err("conflict");
    git(
        &work,
        &["config", "mergetool.fake.cmd", "echo both > \"$MERGED\""],
    );
    git(&work, &["config", "mergetool.fake.trustExitCode", "true"]);
    run(&work, &ops::mergetool("fake", "a.txt")).expect("mergetool");
    assert_eq!(git(&work, &["status", "--porcelain"]), "M  a.txt");
    let text = std::fs::read_to_string(work.join("a.txt")).expect("read");
    assert_eq!(text.trim(), "both");
}

#[test]
fn archive_has_the_files_of_the_commit() {
    let (tmp, work) = fixture();
    let first = head(&work);
    commit_file(&work, "later.txt", "x\n", "later");
    let dest = tmp.path().join("out.zip");
    let args = ops::archive(&first, &dest.to_string_lossy(), "work-1");
    run(&work, &args).expect("archive");
    let bytes = std::fs::read(dest).expect("read");
    let has = |name: &str| bytes.windows(name.len()).any(|w| w == name.as_bytes());
    assert!(bytes.starts_with(b"PK"));
    assert!(has("work-1/a.txt") && !has("later.txt"));
}

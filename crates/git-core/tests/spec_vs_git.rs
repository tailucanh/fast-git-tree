//! Spec check: the in-process engine must report what the real `git` CLI reports.
//!
//! Builds one repository with the `git` executable (merges, an annotated tag, a remote with
//! ahead/behind, renames, deletions, untracked files, a non-ASCII path with spaces), then
//! compares the engine's log, refs, status and diff stats with git's own plumbing output.
//! Skips (passes with a note) when no `git` executable is available.

use git_core::{FileChangeKind, GitEngine, LogQuery, RefKind};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new(git_core::repo::find_git_executable())
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn git_available() -> bool {
    Command::new(git_core::repo::find_git_executable())
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).expect("mkdir");
    }
    std::fs::write(p, text).expect("write");
}

fn lines(n: usize, tag: &str) -> String {
    (1..=n).map(|i| format!("{tag} line {i}\n")).collect()
}

/// Returns (temp dirs kept alive, path of the working repository).
fn build_fixture() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::TempDir::new().expect("tmp");
    let origin = tmp.path().join("origin.git");
    let work = tmp.path().join("work");
    std::fs::create_dir_all(&work).expect("mkdir");

    git(
        tmp.path(),
        &["init", "-q", "--bare", "-b", "main", "origin.git"],
    );
    git(&work, &["init", "-q", "-b", "main"]);
    for (k, v) in [
        ("user.name", "Spec Bot"),
        ("user.email", "spec@example.com"),
        ("core.autocrlf", "false"),
        ("core.quotepath", "false"),
    ] {
        git(&work, &["config", k, v]);
    }
    git(
        &work,
        &["remote", "add", "origin", origin.to_str().expect("utf8")],
    );

    write(&work, "README.md", &lines(30, "readme"));
    write(&work, "src/lib.rs", &lines(50, "lib"));
    write(&work, "docs/tài liệu mới.txt", &lines(5, "vi"));
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "initial"]);

    write(
        &work,
        "src/lib.rs",
        &lines(50, "lib").replace("lib line 7\n", "lib line 7 changed\n"),
    );
    git(&work, &["commit", "-q", "-am", "edit lib"]);
    git(&work, &["tag", "-a", "v1.0", "-m", "release 1.0"]);
    git(&work, &["tag", "light"]);

    git(&work, &["checkout", "-q", "-b", "feature"]);
    write(&work, "src/feature.rs", &lines(12, "feat"));
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "add feature"]);
    git(&work, &["mv", "README.md", "GUIDE.md"]);
    git(&work, &["commit", "-q", "-m", "rename readme"]);

    git(&work, &["checkout", "-q", "main"]);
    write(
        &work,
        "src/lib.rs",
        &lines(50, "lib").replace("lib line 40\n", "lib line 40 main\n"),
    );
    git(&work, &["commit", "-q", "-am", "main edit"]);
    git(
        &work,
        &["merge", "-q", "--no-ff", "feature", "-m", "merge feature"],
    );
    git(&work, &["push", "-q", "origin", "main", "feature"]);
    git(
        &work,
        &["branch", "-q", "--set-upstream-to=origin/main", "main"],
    );

    // Local commit not pushed (ahead 1) and a remote commit not fetched into main (behind 1).
    git(&work, &["checkout", "-q", "-b", "tmp", "origin/main"]);
    write(&work, "remote.txt", "remote\n");
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "remote side"]);
    git(&work, &["push", "-q", "origin", "tmp:main"]);
    git(&work, &["checkout", "-q", "main"]);
    git(&work, &["branch", "-q", "-D", "tmp"]);
    git(&work, &["fetch", "-q", "origin"]);
    write(&work, "local.txt", "local\n");
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "local side"]);

    // Working tree: staged modify + staged add + staged delete, unstaged modify, untracked.
    write(&work, "src/lib.rs", &lines(52, "lib"));
    git(&work, &["add", "src/lib.rs"]);
    write(&work, "src/new staged.rs", "fn x() {}\n");
    git(&work, &["add", "src/new staged.rs"]);
    git(&work, &["rm", "-q", "local.txt"]);
    write(&work, "src/feature.rs", &lines(10, "feat"));
    write(&work, "docs/tài liệu mới.txt", &lines(6, "vi"));
    write(&work, "notes/untracked file.txt", "u\n");

    (tmp, work)
}

#[test]
fn engine_matches_git_cli() {
    if !git_available() {
        eprintln!("spec_vs_git: skipped, no git executable found");
        return;
    }
    let (_tmp, work) = build_fixture();
    let snap = GitEngine::load_snapshot(&work, &LogQuery::all(10_000)).expect("snapshot");

    // 1. Log: same commits with the same parents, every commit listed before its parents.
    let mut expected: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in git(&work, &["log", "--all", "--format=%H %P"]).lines() {
        let mut parts = line.split_whitespace().map(str::to_string);
        let oid = parts.next().expect("oid");
        expected.insert(oid, parts.collect());
    }
    let actual: BTreeMap<String, Vec<String>> = snap
        .commits
        .iter()
        .map(|c| (c.oid.clone(), c.parents.clone()))
        .collect();
    assert_eq!(actual, expected, "log differs from `git log --all`");
    assert_eq!(actual.len(), 8, "fixture has 8 commits");
    assert_eq!(
        actual.values().filter(|p| p.len() == 2).count(),
        1,
        "one merge"
    );
    let pos: HashMap<&str, usize> = snap
        .commits
        .iter()
        .enumerate()
        .map(|(i, c)| (c.oid.as_str(), i))
        .collect();
    for c in &snap.commits {
        for p in &c.parents {
            assert!(pos[c.oid.as_str()] < pos[p.as_str()], "parent before child");
        }
    }
    assert!(!snap.has_more_commits);

    // 2. Refs: branch and tag targets (annotated tags peeled to the commit).
    let mut exp_refs = BTreeSet::new();
    for line in git(
        &work,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname) %(*objectname)",
            "refs/heads",
            "refs/remotes",
            "refs/tags",
        ],
    )
    .lines()
    {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts[0].ends_with("/HEAD") {
            continue;
        }
        let target = parts.get(2).copied().unwrap_or(parts[1]);
        exp_refs.insert((parts[0].to_string(), target.to_string()));
    }
    let act_refs: BTreeSet<(String, String)> = snap
        .branches
        .iter()
        .chain(&snap.tags)
        .filter(|r| !r.full_name.ends_with("/HEAD"))
        .map(|r| (r.full_name.clone(), r.target_oid.clone()))
        .collect();
    assert_eq!(act_refs, exp_refs, "refs differ from `git for-each-ref`");
    assert_eq!(
        act_refs.len(),
        6,
        "main, feature, origin/main, origin/feature, v1.0, light"
    );

    // 3. Ahead/behind of HEAD against its upstream.
    let counts = git(
        &work,
        &["rev-list", "--left-right", "--count", "main...origin/main"],
    );
    let mut it = counts
        .split_whitespace()
        .map(|n| n.parse::<usize>().expect("n"));
    let (ahead, behind) = (it.next().expect("a"), it.next().expect("b"));
    assert_eq!((snap.status.ahead, snap.status.behind), (ahead, behind));
    assert_eq!(
        (ahead, behind),
        (1, 1),
        "fixture should be ahead 1 / behind 1"
    );
    let main = snap
        .branches
        .iter()
        .find(|b| b.kind == RefKind::LocalBranch && b.name == "main")
        .expect("main");
    assert!(main.is_head);
    assert_eq!((main.ahead, main.behind), (ahead, behind));

    // 4. Status vs `git status --porcelain=v1 -z`.
    let porcelain = git(&work, &["status", "--porcelain=v1", "-z", "-uall"]);
    let mut exp_staged = BTreeSet::new();
    let mut exp_unstaged = BTreeSet::new();
    let mut entries = porcelain.split('\0').filter(|s| !s.is_empty());
    while let Some(e) = entries.next() {
        let (x, y, path) = (&e[0..1], &e[1..2], e[3..].to_string());
        if x == "R" || x == "C" {
            entries.next(); // original path
        }
        if x == "?" {
            exp_unstaged.insert(("?".to_string(), path));
            continue;
        }
        if x != " " {
            exp_staged.insert((x.to_string(), path.clone()));
        }
        if y != " " {
            exp_unstaged.insert((y.to_string(), path));
        }
    }
    let act_staged: BTreeSet<(String, String)> = snap
        .status
        .staged
        .iter()
        .map(|s| (s.kind.badge().to_string(), s.path.clone()))
        .collect();
    let act_unstaged: BTreeSet<(String, String)> = snap
        .status
        .unstaged
        .iter()
        .map(|s| (s.kind.badge().to_string(), s.path.clone()))
        .collect();
    assert_eq!(
        act_staged, exp_staged,
        "staged differs from porcelain X column"
    );
    assert_eq!(
        act_unstaged, exp_unstaged,
        "unstaged differs from porcelain Y column"
    );
    assert_eq!(exp_staged.len(), 3, "M, A, D staged: {exp_staged:?}");
    assert_eq!(
        exp_unstaged.len(),
        3,
        "2 modified + 1 untracked: {exp_unstaged:?}"
    );
    assert!(act_unstaged.contains(&("M".to_string(), "docs/tài liệu mới.txt".to_string())));

    // 5. Diff stats of every commit vs `git diff --numstat -M` against the first parent.
    for c in &snap.commits {
        let numstat = if c.parents.is_empty() {
            git(
                &work,
                &["diff-tree", "--root", "-r", "--numstat", "-M", &c.oid],
            )
        } else {
            git(&work, &["diff", "--numstat", "-M", &c.parents[0], &c.oid])
        };
        let exp: BTreeSet<(usize, usize, String)> = numstat
            .lines()
            .filter(|l| l.contains('\t'))
            .map(|l| {
                let f: Vec<&str> = l.splitn(3, '\t').collect();
                let path = f[2].rsplit(" => ").next().expect("path").to_string();
                (f[0].parse().expect("+"), f[1].parse().expect("-"), path)
            })
            .collect();
        assert!(!exp.is_empty(), "git reports changes for {}", c.summary);
        let files = GitEngine::diff_commit(&work, &c.oid).expect("diff");
        let act: BTreeSet<(usize, usize, String)> = files
            .iter()
            .map(|f| (f.additions, f.deletions, f.display_path.clone()))
            .collect();
        assert_eq!(
            act, exp,
            "numstat differs for commit {} {}",
            c.short_oid, c.summary
        );
        if c.summary == "rename readme" {
            assert!(files.iter().any(|f| f.kind == FileChangeKind::Renamed));
        }
    }

    // 6. Working-tree diffs (staged and unstaged) vs `git diff [--cached] --numstat`.
    for (staged, args) in [
        (false, vec!["diff", "--numstat", "--"]),
        (true, vec!["diff", "--cached", "--numstat", "--"]),
    ] {
        for line in git(&work, &args).lines() {
            let f: Vec<&str> = line.splitn(3, '\t').collect();
            let files = GitEngine::diff_working_file(&work, f[2], staged).expect("wdiff");
            assert_eq!(files.len(), 1, "one file for {}", f[2]);
            assert_eq!(
                (files[0].additions, files[0].deletions),
                (f[0].parse().expect("+"), f[1].parse().expect("-")),
                "working diff stat for {} (staged={staged})",
                f[2]
            );
        }
    }
}

//! Debounced, coalesced file watching for one repository.
//!
//! Raw notify events are filtered (lock files, `.git/objects`, `.git/logs`, paths the repo's
//! ignore rules exclude), then coalesced: one `WatchEvent` fires `debounce` after the last relevant
//! event, or at most `max_delay` after the first one, so a constant stream of writes (a running
//! build) still refreshes the UI now and then instead of never.

use crossbeam_channel::{Receiver, Sender, unbounded};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct WatchEvent {
    pub repo_path: PathBuf,
}

pub struct RepoWatcher {
    _watcher: RecommendedWatcher,
    stop_flag: Arc<AtomicBool>,
}

impl Drop for RepoWatcher {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}

impl RepoWatcher {
    pub fn start(
        repo_path: PathBuf,
        debounce: Duration,
    ) -> notify::Result<(Self, Receiver<WatchEvent>)> {
        Self::start_with_max_delay(repo_path, debounce, debounce * 5)
    }

    pub fn start_with_max_delay(
        repo_path: PathBuf,
        debounce: Duration,
        max_delay: Duration,
    ) -> notify::Result<(Self, Receiver<WatchEvent>)> {
        let (raw_tx, raw_rx) = unbounded::<notify::Result<Event>>();
        let (out_tx, out_rx) = unbounded::<WatchEvent>();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);

        let mut watcher = notify::recommended_watcher(move |res| {
            let _ = raw_tx.send(res);
        })?;
        watcher.watch(&repo_path, RecursiveMode::Recursive)?;

        let watched_root = repo_path.clone();
        thread::Builder::new()
            .name("repo-watcher-debounce".to_string())
            .spawn(move || {
                let filter = EventFilter::new(&watched_root);
                debounce_loop(
                    &raw_rx,
                    &out_tx,
                    &watched_root,
                    &filter,
                    Timing {
                        debounce,
                        max_delay,
                    },
                    &stop_clone,
                );
            })
            .map_err(|e| notify::Error::generic(&e.to_string()))?;

        Ok((
            Self {
                _watcher: watcher,
                stop_flag,
            },
            out_rx,
        ))
    }
}

/// Decides which changed paths matter. Holds the repository to ask its ignore rules.
struct EventFilter {
    repo: Option<git2::Repository>,
    workdir: Option<PathBuf>,
}

impl EventFilter {
    fn new(root: &Path) -> Self {
        let repo = git2::Repository::discover(root).ok();
        let workdir = repo
            .as_ref()
            .and_then(|r| r.workdir())
            .map(|w| std::fs::canonicalize(w).unwrap_or_else(|_| w.to_path_buf()));
        Self { repo, workdir }
    }

    fn is_relevant(&self, ev: &Event) -> bool {
        if matches!(ev.kind, EventKind::Access(_)) {
            return false;
        }
        ev.paths.iter().any(|p| !self.should_ignore(p))
    }

    fn should_ignore(&self, path: &Path) -> bool {
        if should_ignore_path(path) {
            return true;
        }
        if is_inside_dot_git(path) {
            return false;
        }
        let (Some(repo), Some(workdir)) = (&self.repo, &self.workdir) else {
            return false;
        };
        let Ok(rel) = path.strip_prefix(workdir) else {
            return false;
        };
        if rel.as_os_str().is_empty() {
            return false;
        }
        repo.is_path_ignored(rel).unwrap_or(false)
    }
}

fn is_inside_dot_git(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, Component::Normal(n) if n == ".git"))
}

/// Paths that never need a refresh, whatever the ignore rules say.
fn should_ignore_path(path: &Path) -> bool {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lock"))
    {
        return true;
    }
    let mut comps = path.components().peekable();
    while let Some(c) = comps.next() {
        if matches!(c, Component::Normal(n) if n == ".git") {
            // Inside .git only HEAD, index, refs, packed-refs, *_HEAD and the like matter.
            return matches!(
                comps.peek(),
                Some(Component::Normal(n)) if *n == "objects" || *n == "logs"
            );
        }
    }
    false
}

#[derive(Clone, Copy)]
struct Timing {
    debounce: Duration,
    max_delay: Duration,
}

fn debounce_loop(
    raw_rx: &Receiver<notify::Result<Event>>,
    out_tx: &Sender<WatchEvent>,
    repo_path: &Path,
    filter: &EventFilter,
    timing: Timing,
    stop_flag: &AtomicBool,
) {
    // (first relevant event of this burst, last relevant event)
    let mut burst: Option<(Instant, Instant)> = None;

    while !stop_flag.load(Ordering::Relaxed) {
        let timeout = match burst {
            Some((first, last)) => {
                let due = (last + timing.debounce).min(first + timing.max_delay);
                due.saturating_duration_since(Instant::now())
            }
            None => Duration::from_millis(250),
        };

        match raw_rx.recv_timeout(timeout) {
            Ok(Ok(ev)) => {
                if filter.is_relevant(&ev) {
                    let now = Instant::now();
                    burst = Some(burst.map_or((now, now), |(first, _)| (first, now)));
                }
            }
            Ok(Err(_)) | Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        }

        if let Some((first, last)) = burst {
            let now = Instant::now();
            if now >= last + timing.debounce || now >= first + timing.max_delay {
                burst = None;
                let event = WatchEvent {
                    repo_path: repo_path.to_path_buf(),
                };
                if out_tx.send(event).is_err() {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_lock_and_git_internals() {
        assert!(should_ignore_path(Path::new("C:/repo/.git/index.lock")));
        assert!(should_ignore_path(Path::new("C:/repo/.git/objects/ab/123")));
        assert!(should_ignore_path(Path::new("C:/repo/.git/logs/HEAD")));
        assert!(!should_ignore_path(Path::new("C:/repo/src/main.rs")));
        assert!(!should_ignore_path(Path::new("C:/repo/.git/index")));
        assert!(!should_ignore_path(Path::new(
            "C:/repo/.git/refs/heads/main"
        )));
        // `.github` is not `.git`.
        assert!(!should_ignore_path(Path::new(
            "C:/repo/.github/objects/x.yml"
        )));
    }

    #[test]
    fn respects_gitignore() {
        let dir = tempfile::TempDir::new().expect("tmp");
        git2::Repository::init(dir.path()).expect("init");
        std::fs::write(dir.path().join(".gitignore"), "build/\n*.log\n").expect("write");
        let filter = EventFilter::new(dir.path());
        let root = std::fs::canonicalize(dir.path()).expect("canon");
        assert!(filter.should_ignore(&root.join("build").join("out.o")));
        assert!(filter.should_ignore(&root.join("debug.log")));
        assert!(!filter.should_ignore(&root.join("src").join("main.rs")));
        assert!(!filter.should_ignore(&root.join(".git").join("HEAD")));
    }

    #[test]
    fn emits_one_coalesced_event_for_a_burst() {
        let dir = tempfile::TempDir::new().expect("tmp");
        git2::Repository::init(dir.path()).expect("init");
        let root = std::fs::canonicalize(dir.path()).expect("canon");
        let (_w, rx) =
            RepoWatcher::start(root.clone(), Duration::from_millis(150)).expect("watcher");
        thread::sleep(Duration::from_millis(200));
        for i in 0..20 {
            std::fs::write(root.join(format!("f{i}.txt")), "x").expect("write");
        }
        let first = rx.recv_timeout(Duration::from_secs(5));
        assert!(first.is_ok(), "expected an event");
        // The burst is over: nothing else should follow.
        assert!(rx.recv_timeout(Duration::from_millis(600)).is_err());
    }
}

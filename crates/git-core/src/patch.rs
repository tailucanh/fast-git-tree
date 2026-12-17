//! A patch of the uncommitted changes.

use crate::cancel::CancelToken;
use crate::error::{GitCoreError, Result};
use crate::repo::{GitEngine, GitRun};
use std::path::{Path, PathBuf};

/// Every git knows this tree, also where it is not stored.
pub(crate) const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// An index of our own, deleted when dropped.
struct ScratchIndex(PathBuf);

impl Drop for ScratchIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl GitEngine {
    /// Writes a patch from HEAD to the working copy for `paths` (staged or not, new files too)
    /// to `dest`. The index of the repository is not touched.
    pub fn save_working_patch(
        path: &Path,
        paths: &[String],
        dest: &Path,
        cancel: &CancelToken,
    ) -> Result<()> {
        let repo = Self::open_repo(path)?;
        let head = repo.head().ok().and_then(|h| h.peel_to_tree().ok());
        let workdir = repo
            .workdir()
            .ok_or_else(|| GitCoreError::InvalidArgument("no working copy".into()))?;
        // git refuses names it finds on neither side (added to the index, then deleted).
        let known = |name: &&String| {
            let name = Path::new(name.as_str());
            workdir.join(name).symlink_metadata().is_ok()
                || head.as_ref().is_some_and(|t| t.get_path(name).is_ok())
        };
        let mut list = Vec::new();
        for name in paths.iter().filter(known) {
            list.extend_from_slice(name.as_bytes());
            list.push(0);
        }
        if list.is_empty() {
            return Err(GitCoreError::InvalidArgument("no changes to save".into()));
        }
        let name = format!("fast-git-tree-{}.index", std::process::id());
        let index = ScratchIndex(repo.path().join(name));
        let git = |args: &[&str], input: Option<Vec<u8>>| {
            let run = GitRun {
                input,
                index: Some(&index.0),
                ..GitRun::new(workdir, args)
            };
            run.output(cancel)
        };
        let base = if head.is_some() { "HEAD" } else { EMPTY_TREE };
        git(&["read-tree", base], None)?;
        let add = [
            "--literal-pathspecs",
            "add",
            "-A",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ];
        git(&add, Some(list))?;
        let output = format!("--output={}", dest.display());
        // The user's diff options must not change the format.
        let diff = [
            "diff",
            "--cached",
            "--binary",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--default-prefix",
            &output,
            base,
        ];
        git(&diff, None)?;
        Ok(())
    }

    /// The first parent of a commit, or the empty tree for a commit without one.
    pub fn diff_base(path: &Path, oid: &str) -> Result<String> {
        let repo = Self::open_repo(path)?;
        let commit = repo.find_commit(git2::Oid::from_str(oid)?)?;
        let parent = commit.parent_id(0);
        Ok(parent.map_or_else(|_| EMPTY_TREE.to_string(), |p| p.to_string()))
    }
}

//! Interactive rebase: the user's plan becomes git's todo list.
//!
//! New messages do not go through an editor. The commit is first copied with the new message
//! (same content, parents and author) and the todo list picks the copy, so a rebase that stops
//! on a conflict, or skips a commit, can never put a message on the wrong commit.

use crate::cancel::CancelToken;
use crate::error::{GitCoreError, Result};
use crate::models::CommitEntry;
use crate::repo::{GitEngine, OutputSink, commit_entry};
use git2::{Oid, Repository, Sort};
use std::fmt::Write as _;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebaseAction {
    Pick,
    /// Stop after this commit so it can be amended.
    Edit,
    /// Melt into the commit before it.
    Squash,
    Drop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebaseStep {
    pub oid: String,
    pub action: RebaseAction,
    /// New message. The messages of squashed commits are joined; an empty one is left out.
    pub message: Option<String>,
}

impl GitEngine {
    /// The commits after `base` up to HEAD, oldest first: what an interactive rebase can change.
    pub fn rebase_candidates(path: &Path, base: &str) -> Result<Vec<CommitEntry>> {
        let repo = Self::open_repo(path)?;
        let base = Oid::from_str(base)?;
        let head = repo.head()?.peel_to_commit()?.id();
        if head != base && !repo.graph_descendant_of(head, base)? {
            return Err(invalid("This commit is not part of the current branch."));
        }
        let mut walk = repo.revwalk()?;
        walk.set_sorting(Sort::TOPOLOGICAL | Sort::REVERSE)?;
        walk.push(head)?;
        walk.hide(base)?;
        let mut commits = Vec::new();
        for oid in walk {
            let commit = repo.find_commit(oid?)?;
            if commit.parent_count() > 1 {
                return Err(invalid(&format!(
                    "There is a merge after this commit ({:.7} {}). An interactive rebase would \
                     flatten it; pick a commit after the merge.",
                    commit.id(),
                    commit.summary().unwrap_or_default()
                )));
            }
            commits.push(commit_entry(&commit));
        }
        if commits.is_empty() {
            return Err(invalid("There are no commits after this one to change."));
        }
        Ok(commits)
    }

    /// Runs the plan. `head` is the commit the plan was made for: refused if HEAD has moved.
    pub fn interactive_rebase(
        path: &Path,
        base: &str,
        head: &str,
        steps: &[RebaseStep],
        cancel: &CancelToken,
        sink: Option<OutputSink>,
    ) -> Result<String> {
        let repo = Self::open_repo(path)?;
        if repo.head()?.peel_to_commit()?.id().to_string() != head {
            return Err(invalid(
                "The branch has changed since this plan was made. Open it again.",
            ));
        }
        let todo = todo_list(&repo, steps)?;
        let file = repo.path().join("fast-git-tree-rebase-todo");
        std::fs::write(&file, todo)?;
        // git runs its editor through a shell, with the todo file as the argument.
        let quoted = file
            .to_string_lossy()
            .replace('\\', "/")
            .replace('\'', r"'\''");
        let editor = format!("sequence.editor=cp '{quoted}'");
        // Squashing strips comment lines: "#12 fix" in a message is not one.
        let comment = "core.commentChar=\u{1}";
        let args = [
            "-c",
            &editor,
            "-c",
            comment,
            "rebase",
            "-i",
            "--empty=keep",
            base,
        ];
        let result = Self::run_git_cli_streamed(path, &args, cancel, sink);
        let _ = std::fs::remove_file(&file);
        result
    }
}

fn invalid(text: &str) -> GitCoreError {
    GitCoreError::InvalidArgument(text.to_string())
}

fn todo_list(repo: &Repository, steps: &[RebaseStep]) -> Result<String> {
    let mut out = String::new();
    let mut i = 0;
    while i < steps.len() {
        let step = &steps[i];
        i += 1;
        match step.action {
            RebaseAction::Drop => {
                let _ = writeln!(out, "drop {}", Oid::from_str(&step.oid)?);
                continue;
            }
            RebaseAction::Squash => {
                return Err(invalid("There is no commit before it to squash into."));
            }
            RebaseAction::Pick | RebaseAction::Edit => {}
        }
        // The commits squashed into this one; dropped ones may stand between them.
        let rest = &steps[i..];
        let end = rest
            .iter()
            .position(|s| matches!(s.action, RebaseAction::Pick | RebaseAction::Edit))
            .unwrap_or(rest.len());
        let group = &rest[..end];
        i += end;

        let commit = repo.find_commit(Oid::from_str(&step.oid)?)?;
        let old = commit.message().unwrap_or_default();
        let mut parts = vec![step.message.clone().unwrap_or_else(|| old.to_string())];
        for s in group.iter().filter(|s| s.action == RebaseAction::Squash) {
            let original = || -> Result<String> {
                let c = repo.find_commit(Oid::from_str(&s.oid)?)?;
                Ok(c.message().unwrap_or_default().to_string())
            };
            parts.push(match &s.message {
                Some(m) => m.clone(),
                None => original()?,
            });
        }
        let joined: Vec<&str> = parts
            .iter()
            .map(|m| m.trim())
            .filter(|m| !m.is_empty())
            .collect();
        let message = git2::message_prettify(joined.join("\n\n"), None)?;
        if message.trim().is_empty() {
            return Err(invalid("A commit needs a message."));
        }
        let oid = if message.trim() == old.trim() {
            commit.id()
        } else {
            commit.amend(None, None, None, None, Some(&message), None)?
        };
        let verb = if step.action == RebaseAction::Edit {
            "edit"
        } else {
            "pick"
        };
        let _ = writeln!(out, "{verb} {oid}");
        for s in group {
            let verb = if s.action == RebaseAction::Drop {
                "drop"
            } else {
                "fixup"
            };
            let _ = writeln!(out, "{verb} {}", Oid::from_str(&s.oid)?);
        }
    }
    Ok(out)
}

//! Everything the interface can ask for. Views only push commands; `app.rs` runs them after the
//! frame is drawn, so no view has to borrow the whole application.

use crate::app::WorkspaceView;
use crate::blame::BlameTarget;
use crate::dialogs::Dialog;
use crate::log_table::LogSel;
use git_core::{MutationAction, SearchKind};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub enum Cmd {
    NewTab,
    OpenFolder,
    OpenRepo(PathBuf),
    ActivateTab(usize),
    CloseTab(usize),
    CloseHome,
    NextTab,
    PreviousTab,
    Exit,
    Refresh,
    View(WorkspaceView),
    /// File Status with the cursor in the commit message.
    StartCommit,
    /// Settings that change what is drawn or loaded.
    ToggleTheme,
    ToggleBranchLabels,
    ToggleTagLabels,
    /// Authors' pictures from Gravatar.
    ToggleGravatar,
    ToggleActivity,
    Dialog(Box<Dialog>),
    /// The git-flow dialog (reads the repository's configuration first).
    GitFlow,
    /// The Git LFS Track / Untrack sheet (reads `.gitattributes` first).
    GitLfs,
    /// The subtrees sheet (reads the linked subtrees first).
    Subtrees,
    /// Discard the selected files, or everything when none is selected.
    Discard,
    /// Run an action on the active repository; the label is shown in the progress sheet.
    Git(String, MutationAction),
    Clone {
        url: String,
        dest: PathBuf,
    },
    CancelGit,
    Terminal,
    OpenRemotePage,
    /// The web page for a pull request from this local branch.
    PullRequest(String),
    /// Ask for a file and save the files of a commit in it.
    Archive(String),
    /// Paths are relative to the repository.
    OpenPath(String),
    Reveal(String),
    /// Compare a file in the external program.
    ExternalDiff(DiffTarget, String),
    /// Resolve a conflicted file in the external program.
    ExternalMerge(String),
    /// Program for the two above (`ops::TOOLS`); empty: the one in git's configuration.
    UseTool(&'static str),
    /// Ask for a file and save the changes of these paths in it; no paths: every change.
    SavePatch(Vec<String>),
    SaveCommitPatch {
        oid: String,
        summary: String,
    },
    StopTracking(Vec<String>),
    Ignore(Vec<String>),
    /// Select an entry of the history and scroll to it.
    Jump(LogSel),
    /// The same for a branch, tag or commit id typed by the user.
    JumpTo(String),
    /// More of the history.
    LoadMore,
    /// The order of the file lists changed.
    Resort,
    Search(SearchKind, String),
    Blame(BlameTarget),
    /// Back to the target shown before this one.
    BlameBack,
    CloseBlame,
    /// The interactive rebase sheet for the commits after this one.
    InteractiveRebase(String),
    /// Minutes between checks of the remotes; 0 turns them off.
    AutoFetch(u32),
    Copy(String),
    /// Run the custom action at `index` with these commits and files (`custom.rs`).
    Custom {
        index: usize,
        shas: Vec<String>,
        files: Vec<String>,
    },
    /// Replace the list of custom actions.
    SetActions(Vec<crate::custom::CustomAction>),
}

#[derive(Debug, Clone)]
pub enum DiffTarget {
    Unstaged,
    Staged,
    /// A commit and its first parent.
    Commit(String),
}

impl Cmd {
    pub fn dialog(d: Dialog) -> Self {
        Self::Dialog(Box::new(d))
    }

    pub fn git(label: &str, args: Vec<String>) -> Self {
        Self::Git(label.to_string(), MutationAction::GitCli(args))
    }

    pub fn git_all(label: &str, commands: Vec<Vec<String>>) -> Self {
        Self::Git(label.to_string(), MutationAction::GitCliSeq(commands))
    }
}

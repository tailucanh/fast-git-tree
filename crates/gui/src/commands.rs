//! Everything the interface can ask for. Views only push commands; `app.rs` runs them after the
//! frame is drawn, so no view has to borrow the whole application.

use crate::app::WorkspaceView;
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
    ToggleActivity,
    Dialog(Box<Dialog>),
    /// The git-flow dialog (reads the repository's configuration first).
    GitFlow,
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
    /// Paths are relative to the repository.
    OpenPath(String),
    Reveal(String),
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
    Copy(String),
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

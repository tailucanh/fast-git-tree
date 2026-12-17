use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChange,
    Conflicted,
    Untracked,
}

impl FileChangeKind {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Added => "A",
            Self::Modified => "M",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Copied => "C",
            Self::TypeChange => "T",
            Self::Conflicted => "!",
            Self::Untracked => "?",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusEntry {
    pub path: String,
    pub old_path: Option<String>,
    pub kind: FileChangeKind,
    pub staged: bool,
}

/// What the repository list (New tab) shows for one repository.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSummary {
    /// Current branch, or `None` when HEAD is detached or unborn.
    pub branch: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    /// Files with staged or unstaged changes (untracked files not counted).
    pub changed: usize,
    pub untracked: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoStatus {
    pub repo_root: String,
    pub head_branch: Option<String>,
    pub head_oid: Option<String>,
    pub is_detached: bool,
    pub repo_state: String,
    pub ahead: usize,
    pub behind: usize,
    pub staged: Vec<StatusEntry>,
    pub unstaged: Vec<StatusEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefKind {
    LocalBranch,
    RemoteBranch,
    Tag,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefLabel {
    pub name: String,
    pub full_name: String,
    pub kind: RefKind,
    pub target_oid: String,
    pub is_head: bool,
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StashEntry {
    pub index: usize,
    pub message: String,
    pub oid: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphEdge {
    pub from_lane: usize,
    pub to_lane: usize,
    pub color_idx: usize,
    pub is_merge_edge: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphRow {
    pub lane: usize,
    pub color_idx: usize,
    pub max_lanes: usize,
    /// Lanes entering this commit from row above that converge on this commit (`(from_lane, color_idx)`).
    pub incoming_lanes: Vec<(usize, usize)>,
    pub pass_through_lanes: Vec<(usize, usize)>,
    pub edges_down: Vec<GraphEdge>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitEntry {
    pub oid: String,
    pub short_oid: String,
    pub parents: Vec<String>,
    pub summary: String,
    pub message: String,
    pub author_name: String,
    pub author_email: String,
    pub committer_name: String,
    pub timestamp: i64,
    pub refs: Vec<RefLabel>,
    pub graph: GraphRow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffLineKind {
    Context,
    Addition,
    Deletion,
    Header,
    BinaryOrMeta,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyntaxKind {
    Keyword,
    Type,
    Function,
    String,
    Number,
    Comment,
    /// Macros, attributes, decorators, preprocessor lines.
    Macro,
    /// `$vars`, config keys, markup attributes.
    Variable,
}

/// A highlighted byte range of `DiffLine::content`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyntaxSpan {
    pub start: u32,
    pub end: u32,
    pub kind: SyntaxKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_lineno: Option<u32>,
    pub new_lineno: Option<u32>,
    /// Display text: tabs expanded to 4 columns, very long lines clipped.
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spans: Vec<SyntaxSpan>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffHunk {
    pub header: String,
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<DiffLine>,
    /// Unified patch fragment suitable for `git2::Diff::from_buffer` / hunk staging.
    pub raw_patch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffFile {
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub display_path: String,
    pub kind: FileChangeKind,
    pub is_binary: bool,
    pub truncated: bool,
    /// Hunks not loaded because the whole diff was over its line budget; load this file alone.
    #[serde(default)]
    pub omitted: bool,
    /// Detected language name, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    pub additions: usize,
    pub deletions: usize,
    pub hunks: Vec<DiffHunk>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSnapshot {
    pub status: RepoStatus,
    pub branches: Vec<RefLabel>,
    pub tags: Vec<RefLabel>,
    pub stashes: Vec<StashEntry>,
    pub commits: Vec<CommitEntry>,
    pub has_more_commits: bool,
    pub remotes: Vec<RemoteInfo>,
    /// Paths of the submodules.
    pub submodules: Vec<String>,
    /// `user.name` and `user.email` in effect for this repository.
    pub user_name: String,
    pub user_email: String,
    /// Graph row of the uncommitted changes, drawn above the log: present when the working
    /// tree has changes and HEAD is in the loaded log.
    pub worktree_row: Option<GraphRow>,
    /// Message git prepared for the commit in progress (merge, revert…).
    pub prepared_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteInfo {
    pub name: String,
    pub url: String,
}

/// Which commits the log starts from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogScope {
    #[default]
    AllBranches,
    /// HEAD (and its upstream when remote branches are shown).
    CurrentBranch,
    /// One ref or commit.
    Ref(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogQuery {
    pub limit: usize,
    pub scope: LogScope,
    pub show_remotes: bool,
    /// Newest first (parents still after their children) instead of branch by branch.
    pub date_order: bool,
}

impl LogQuery {
    pub fn all(limit: usize) -> Self {
        Self {
            limit,
            scope: LogScope::AllBranches,
            show_remotes: true,
            date_order: true,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CommitLog {
    pub commits: Vec<CommitEntry>,
    pub has_more: bool,
    pub worktree_row: Option<GraphRow>,
}

/// What the Search view looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchKind {
    Message,
    /// Commits that add or remove the text (`git log -S`).
    FileChanges,
    Author,
    /// History of one file, followed across renames.
    FileHistory,
}

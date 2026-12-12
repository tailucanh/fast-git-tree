use thiserror::Error;

#[derive(Debug, Error)]
pub enum GitCoreError {
    #[error("not a git repository: {0}")]
    NotARepo(String),

    #[error("git2 error: {0}")]
    Git2(#[from] git2::Error),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("git cli failed ({code}): {stderr}")]
    GitCliFailed { code: i32, stderr: String },

    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    #[error("cancelled")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, GitCoreError>;

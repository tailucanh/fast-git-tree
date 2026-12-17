//! Who last changed each line of a file: `git blame --porcelain`, parsed and highlighted.

use crate::cancel::CancelToken;
use crate::diff::display_text;
use crate::error::{GitCoreError, Result};
use crate::models::SyntaxSpan;
use crate::repo::GitEngine;
use crate::syntax::{LexState, highlight_line, language_for_path};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlameCommit {
    /// All zeros for lines that are not committed yet.
    pub oid: String,
    pub author: String,
    pub timestamp: i64,
    pub summary: String,
    /// The parent commit and the file's name there; `None` when this commit added the file.
    pub previous: Option<(String, String)>,
}

impl BlameCommit {
    pub fn is_committed(&self) -> bool {
        self.oid.bytes().any(|b| b != b'0')
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameLine {
    /// Index into `Blame::commits`.
    pub commit: usize,
    pub content: String,
    pub spans: Vec<SyntaxSpan>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Blame {
    pub commits: Vec<BlameCommit>,
    pub lines: Vec<BlameLine>,
}

impl GitEngine {
    /// `rev`: the version of the file to explain; `None` is the working copy.
    pub fn blame(
        path: &Path,
        file: &str,
        rev: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<Blame> {
        let mut args = vec!["-c", "core.quotePath=false", "blame", "--porcelain"];
        args.extend(rev);
        args.extend(["--", file]);
        let out = Self::git_stdout(path, &args, cancel)?;
        if out.contains('\0') {
            return Err(GitCoreError::InvalidArgument(format!(
                "{file} is a binary file"
            )));
        }
        Ok(parse(&out, file))
    }
}

fn parse(out: &str, file: &str) -> Blame {
    let mut blame = Blame::default();
    let mut index: HashMap<&str, usize> = HashMap::new();
    let lang = language_for_path(file);
    let mut state = LexState::default();
    // Commit of the line being read; its text comes last, after a tab.
    let mut current: Option<usize> = None;
    for line in out.split('\n') {
        let Some(i) = current else {
            let oid = line.split(' ').next().unwrap_or_default();
            if oid.len() < 40 {
                continue;
            }
            current = Some(*index.entry(oid).or_insert_with(|| {
                blame.commits.push(BlameCommit {
                    oid: oid.to_string(),
                    ..Default::default()
                });
                blame.commits.len() - 1
            }));
            continue;
        };
        if let Some(text) = line.strip_prefix('\t') {
            let (content, _) = display_text(text);
            let mut spans = Vec::new();
            if let Some(lang) = lang {
                highlight_line(lang, &content, &mut state, &mut spans);
            }
            blame.lines.push(BlameLine {
                commit: i,
                content,
                spans,
            });
            current = None;
            continue;
        }
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        let c = &mut blame.commits[i];
        match key {
            "author" => c.author = value.to_string(),
            "author-time" => c.timestamp = value.parse().unwrap_or(0),
            "summary" => c.summary = value.to_string(),
            "previous" => {
                // A quoted name has characters this cannot pass back to git.
                c.previous = value
                    .split_once(' ')
                    .filter(|(_, name)| !name.starts_with('"'))
                    .map(|(oid, name)| (oid.to_string(), name.to_string()));
            }
            _ => {}
        }
    }
    blame
}

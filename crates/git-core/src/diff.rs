use crate::cancel::CancelToken;
use crate::error::{GitCoreError, Result};
use crate::models::{DiffFile, DiffHunk, DiffLine, DiffLineKind, FileChangeKind};
use crate::syntax::{LexState, highlight_line, language_for_path};
use git2::{Delta, Diff};

const MAX_DIFF_LINES_PER_FILE: usize = 20_000;

pub fn map_delta(delta: Delta) -> FileChangeKind {
    match delta {
        Delta::Added => FileChangeKind::Added,
        Delta::Deleted => FileChangeKind::Deleted,
        Delta::Renamed => FileChangeKind::Renamed,
        Delta::Copied => FileChangeKind::Copied,
        Delta::Typechange => FileChangeKind::TypeChange,
        Delta::Conflicted => FileChangeKind::Conflicted,
        Delta::Untracked => FileChangeKind::Untracked,
        Delta::Modified | Delta::Ignored | Delta::Unreadable | Delta::Unmodified => {
            FileChangeKind::Modified
        }
    }
}

/// How much of a diff to materialise.
#[derive(Debug, Clone, Copy)]
pub struct ParseOptions {
    /// Stop loading hunks once this many lines are loaded; later files get `omitted = true`
    /// (listed, not diffed) and can be loaded one by one. `None`: no budget.
    pub line_budget: Option<usize>,
    /// Build `raw_patch` per hunk (needed only for hunk staging in the working tree).
    pub with_patches: bool,
}

/// Longest line shown; the rest is summarised so one minified file cannot stall layout.
const MAX_DISPLAY_BYTES: usize = 2_000;

/// Display text of a diff line: no line ending, tabs expanded to 4 columns, clipped.
/// Returns the text and, if clipped, how many bytes were left out.
pub(crate) fn display_text(raw: &str) -> (String, Option<usize>) {
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    let mut out = String::with_capacity(trimmed.len().min(MAX_DISPLAY_BYTES + 8));
    let mut col = 0usize;
    for (byte_idx, ch) in trimmed.char_indices() {
        if out.len() >= MAX_DISPLAY_BYTES {
            return (out, Some(trimmed.len() - byte_idx));
        }
        if ch == '\t' {
            let spaces = 4 - col % 4;
            out.extend(std::iter::repeat_n(' ', spaces));
            col += spaces;
        } else {
            out.push(ch);
            col += 1;
        }
    }
    (out, None)
}

/// Turns a libgit2 diff into display rows (with syntax spans) plus, when asked, per-hunk
/// patches for hunk staging.
///
/// Checks `cancel` before each file, so a huge commit stops soon after a newer request
/// supersedes it.
pub fn parse_git2_diff(
    diff: &Diff<'_>,
    opts: ParseOptions,
    cancel: &CancelToken,
) -> Result<Vec<DiffFile>> {
    let num_deltas = diff.deltas().len();
    let mut files: Vec<DiffFile> = Vec::with_capacity(num_deltas);

    for idx in 0..num_deltas {
        let Some(delta) = diff.get_delta(idx) else {
            continue;
        };
        let old_path = delta
            .old_file()
            .path()
            .map(|p| p.to_string_lossy().replace('\\', "/"));
        let new_path = delta
            .new_file()
            .path()
            .map(|p| p.to_string_lossy().replace('\\', "/"));
        let display_path = new_path
            .clone()
            .or_else(|| old_path.clone())
            .unwrap_or_else(|| "<unknown>".to_string());
        let language = language_for_path(&display_path).map(|l| l.name.to_string());

        files.push(DiffFile {
            old_path,
            new_path,
            display_path,
            kind: map_delta(delta.status()),
            is_binary: delta.flags().is_binary(),
            truncated: false,
            omitted: false,
            language,
            additions: 0,
            deletions: 0,
            hunks: Vec::new(),
        });
    }

    let mut loaded_lines = 0usize;
    let mut scratch = Vec::new();

    for (idx, file_entry) in files.iter_mut().enumerate() {
        if cancel.is_cancelled() {
            return Err(GitCoreError::Cancelled);
        }
        if opts
            .line_budget
            .is_some_and(|budget| loaded_lines >= budget)
        {
            file_entry.omitted = true;
            continue;
        }
        let Ok(Some(mut patch)) = git2::Patch::from_diff(diff, idx) else {
            continue;
        };
        let spec = language_for_path(&file_entry.display_path);

        // File header (diff --git / index / --- / +++), the prefix of every hunk patch.
        let mut file_header_prefix = String::new();
        if opts.with_patches
            && let Ok(buf) = patch.to_buf()
            && let Ok(text) = std::str::from_utf8(&buf)
        {
            file_header_prefix = match text.find("\n@@ ") {
                Some(pos) => text[..=pos].to_string(),
                None => text.to_string(),
            };
        }

        let mut file_lines = 0usize;
        for h_idx in 0..patch.num_hunks() {
            let Ok((hunk_hdr, hunk_line_count)) = patch.hunk(h_idx) else {
                continue;
            };
            let header_str = std::str::from_utf8(hunk_hdr.header())
                .unwrap_or("@@")
                .trim_end_matches(['\r', '\n'])
                .to_string();

            let mut lines = Vec::with_capacity(hunk_line_count);
            let mut hunk_patch_body = String::new();
            if opts.with_patches {
                hunk_patch_body.push_str(&file_header_prefix);
                hunk_patch_body.push_str(&header_str);
                hunk_patch_body.push('\n');
            }
            // Each side of the diff has its own comment/string state.
            let mut old_state = LexState::Normal;
            let mut new_state = LexState::Normal;

            for l_idx in 0..hunk_line_count {
                if file_lines >= MAX_DIFF_LINES_PER_FILE {
                    file_entry.truncated = true;
                    break;
                }
                let Ok(line) = patch.line_in_hunk(h_idx, l_idx) else {
                    continue;
                };
                file_lines += 1;
                let origin = line.origin();
                let kind = match origin {
                    '+' => {
                        file_entry.additions += 1;
                        DiffLineKind::Addition
                    }
                    '-' => {
                        file_entry.deletions += 1;
                        DiffLineKind::Deletion
                    }
                    ' ' => DiffLineKind::Context,
                    'H' => DiffLineKind::Header,
                    _ => DiffLineKind::BinaryOrMeta,
                };
                let raw_content = String::from_utf8_lossy(line.content());

                if opts.with_patches {
                    if matches!(origin, '+' | '-' | ' ') {
                        hunk_patch_body.push(origin);
                        hunk_patch_body.push_str(&raw_content);
                        if !raw_content.ends_with('\n') {
                            hunk_patch_body.push('\n');
                        }
                    } else if matches!(origin, '=' | '>' | '<') {
                        // libgit2's end-of-file markers (context/add/del without newline).
                        hunk_patch_body.push_str("\\ No newline at end of file\n");
                    }
                }

                let (mut content, clipped) = if matches!(origin, '=' | '>' | '<') {
                    ("\\ No newline at end of file".to_string(), None)
                } else {
                    display_text(&raw_content)
                };
                let mut spans = Vec::new();
                if let Some(spec) = spec {
                    match kind {
                        DiffLineKind::Addition => {
                            highlight_line(spec, &content, &mut new_state, &mut spans);
                        }
                        DiffLineKind::Deletion => {
                            highlight_line(spec, &content, &mut old_state, &mut spans);
                        }
                        DiffLineKind::Context => {
                            highlight_line(spec, &content, &mut new_state, &mut spans);
                            scratch.clear();
                            highlight_line(spec, &content, &mut old_state, &mut scratch);
                        }
                        DiffLineKind::Header | DiffLineKind::BinaryOrMeta => {}
                    }
                }
                if let Some(rest) = clipped {
                    content.push_str(&format!("  … [+{rest} bytes]"));
                }

                lines.push(DiffLine {
                    kind,
                    old_lineno: line.old_lineno(),
                    new_lineno: line.new_lineno(),
                    content,
                    spans,
                });
            }

            file_entry.hunks.push(DiffHunk {
                header: header_str,
                old_start: hunk_hdr.old_start(),
                old_lines: hunk_hdr.old_lines(),
                new_start: hunk_hdr.new_start(),
                new_lines: hunk_hdr.new_lines(),
                lines,
                // A hunk cut short by the line cap has no valid patch: nothing to stage.
                raw_patch: if file_entry.truncated {
                    String::new()
                } else {
                    hunk_patch_body
                },
            });

            if file_entry.truncated {
                break;
            }
        }
        loaded_lines += file_lines;
    }

    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_mapping_covers_variants() {
        assert_eq!(map_delta(Delta::Added), FileChangeKind::Added);
        assert_eq!(map_delta(Delta::Deleted), FileChangeKind::Deleted);
        assert_eq!(map_delta(Delta::Untracked), FileChangeKind::Untracked);
        assert_eq!(map_delta(Delta::Conflicted), FileChangeKind::Conflicted);
    }

    #[test]
    fn display_text_expands_tabs_and_clips() {
        assert_eq!(display_text("\tab\tc\r\n"), ("    ab  c".to_string(), None));
        let long = "é".repeat(3_000);
        let (shown, rest) = display_text(&long);
        assert!(shown.len() <= MAX_DISPLAY_BYTES + 2);
        assert_eq!(shown.len() + rest.unwrap_or(0), long.len());
    }
}

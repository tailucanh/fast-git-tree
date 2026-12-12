use crate::cancel::CancelToken;
use crate::error::{GitCoreError, Result};
use crate::models::{DiffFile, DiffHunk, DiffLine, DiffLineKind, FileChangeKind};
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

/// Turns a libgit2 diff into display rows plus per-hunk patches for hunk staging.
///
/// Checks `cancel` before each file, so a huge commit stops soon after a newer request
/// supersedes it.
pub fn parse_git2_diff(
    diff: &Diff<'_>,
    max_files: Option<usize>,
    cancel: &CancelToken,
) -> Result<Vec<DiffFile>> {
    let mut files: Vec<DiffFile> = Vec::new();
    let num_deltas = diff.deltas().len();
    let limit = max_files.unwrap_or(num_deltas).min(num_deltas);

    for idx in 0..limit {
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

        files.push(DiffFile {
            old_path,
            new_path,
            display_path,
            kind: map_delta(delta.status()),
            is_binary: delta.flags().is_binary(),
            truncated: false,
            additions: 0,
            deletions: 0,
            hunks: Vec::new(),
        });
    }

    // Patch::from_diff per file keeps the exact file-level header needed for hunk staging.
    for (idx, file_entry) in files.iter_mut().enumerate() {
        if cancel.is_cancelled() {
            return Err(GitCoreError::Cancelled);
        }
        let Ok(Some(mut patch)) = git2::Patch::from_diff(diff, idx) else {
            continue;
        };

        let mut total_lines = 0usize;
        let num_hunks = patch.num_hunks();

        // Capture the file header prefix (diff --git ... / --- a/... / +++ b/...)
        let mut file_header_prefix = String::new();
        if let Ok(buf) = patch.to_buf()
            && let Ok(text) = std::str::from_utf8(&buf)
        {
            if let Some(pos) = text.find("\n@@ ") {
                file_header_prefix = text[..=pos].to_string();
            } else {
                file_header_prefix = text.to_string();
            }
        }

        for h_idx in 0..num_hunks {
            let Ok((hunk_hdr, hunk_line_count)) = patch.hunk(h_idx) else {
                continue;
            };
            let header_str = std::str::from_utf8(hunk_hdr.header())
                .unwrap_or("@@")
                .trim_end_matches(['\r', '\n'])
                .to_string();

            let mut lines = Vec::with_capacity(hunk_line_count);
            let mut hunk_patch_body = String::new();
            hunk_patch_body.push_str(&file_header_prefix);
            hunk_patch_body.push_str(&header_str);
            hunk_patch_body.push('\n');

            for l_idx in 0..hunk_line_count {
                if total_lines >= MAX_DIFF_LINES_PER_FILE {
                    file_entry.truncated = true;
                    break;
                }
                let Ok(line) = patch.line_in_hunk(h_idx, l_idx) else {
                    continue;
                };
                total_lines += 1;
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
                let raw_content = String::from_utf8_lossy(line.content()).to_string();
                let display_content = raw_content.trim_end_matches(['\r', '\n']).to_string();

                if matches!(origin, '+' | '-' | ' ') {
                    hunk_patch_body.push(origin);
                    hunk_patch_body.push_str(&raw_content);
                    if !raw_content.ends_with('\n') {
                        hunk_patch_body.push('\n');
                    }
                } else if origin == '\\' {
                    hunk_patch_body.push_str("\\ No newline at end of file\n");
                }

                lines.push(DiffLine {
                    kind,
                    old_lineno: line.old_lineno(),
                    new_lineno: line.new_lineno(),
                    content: display_content,
                });
            }

            file_entry.hunks.push(DiffHunk {
                header: header_str,
                old_start: hunk_hdr.old_start(),
                old_lines: hunk_hdr.old_lines(),
                new_start: hunk_hdr.new_start(),
                new_lines: hunk_hdr.new_lines(),
                lines,
                raw_patch: hunk_patch_body,
            });

            if file_entry.truncated {
                break;
            }
        }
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
}

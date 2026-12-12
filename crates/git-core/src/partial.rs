//! Line-level staging: turn one hunk's patch into a patch of only the selected lines.
//!
//! Same rules as editing a hunk in `git add -p`. The hunk patch goes from side A to side B
//! (index -> workdir when staging, HEAD -> index when unstaging).
//!
//! * **forward** (stage): an unselected `+` line is dropped (it does not exist on A); an
//!   unselected `-` line becomes context (it stays on A).
//! * **reverse** (unstage, discard): the result is inverted and applied to side B, so an
//!   unselected `+` line becomes context (it stays on B) and an unselected `-` line is dropped.
//!
//! Hunk counts are recomputed, `index` lines dropped (the blob ids no longer match), and a
//! new-file / deleted-file header becomes a modification when both sides keep lines.

use crate::error::{GitCoreError, Result};
use std::collections::BTreeSet;

/// What to do with the selected lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineMode {
    /// Add the selected working-tree changes to the index.
    Stage,
    /// Take the selected staged changes out of the index.
    Unstage,
    /// Revert the selected working-tree changes in the working tree.
    Discard,
}

/// Builds a single-hunk patch keeping only `selected` body lines (0-based, in the order of the
/// hunk's lines, the same order as `DiffHunk::lines`). `reverse` as described in the module docs.
pub fn select_lines(raw_patch: &str, selected: &BTreeSet<usize>, reverse: bool) -> Result<String> {
    let mut header: Vec<&str> = Vec::new();
    let mut hunk_header: Option<&str> = None;
    let mut body: Vec<&str> = Vec::new();
    for line in raw_patch.lines() {
        if hunk_header.is_none() {
            if line.starts_with("@@ ") {
                hunk_header = Some(line);
            } else {
                header.push(line);
            }
        } else if line.starts_with("@@ ") {
            return Err(invalid("patch has more than one hunk"));
        } else {
            body.push(line);
        }
    }
    let hunk_header = hunk_header.ok_or_else(|| invalid("patch has no hunk"))?;
    let (old_start, _, _, _, section) = parse_hunk_header(hunk_header)?;

    // Group the body into context lines and change blocks (a run of `-`/`+` lines). Inside a
    // block the i-th removed line pairs with the i-th added line, and pairs are written in order,
    // so taking one replacement out of a block of replacements keeps the file's line order.
    let mut items: Vec<Item> = Vec::new();
    for (idx, line) in body.iter().enumerate() {
        let selected = selected.contains(&idx);
        match line.as_bytes().first() {
            Some(b'\\') => {
                // `\ No newline at end of file` belongs to the line before it.
                match items.last_mut() {
                    Some(Item::Context(c)) => c.no_newline = true,
                    Some(Item::Block(removed, added)) => {
                        if let Some(last) = if line_kind(body[idx - 1]) == b'+' {
                            added.last_mut()
                        } else {
                            removed.last_mut()
                        } {
                            last.no_newline = true;
                        }
                    }
                    None => {}
                }
            }
            Some(&kind @ (b'+' | b'-')) => {
                let entry = Entry {
                    text: &line[1..],
                    selected,
                    no_newline: false,
                };
                if !matches!(items.last(), Some(Item::Block(..))) {
                    items.push(Item::Block(Vec::new(), Vec::new()));
                }
                if let Some(Item::Block(removed, added)) = items.last_mut() {
                    if kind == b'-' {
                        removed.push(entry);
                    } else {
                        added.push(entry);
                    }
                }
            }
            _ => items.push(Item::Context(Entry {
                // A blank context line may have lost its leading space.
                text: line.get(1..).unwrap_or(""),
                selected: false,
                no_newline: false,
            })),
        }
    }

    let mut out_body = String::with_capacity(raw_patch.len());
    let (mut old_lines, mut new_lines, mut changes) = (0u32, 0u32, 0usize);
    let mut emit = |marker: char, e: &Entry| {
        out_body.push(marker);
        out_body.push_str(e.text);
        out_body.push('\n');
        if e.no_newline {
            out_body.push_str("\\ No newline at end of file\n");
        }
    };
    for item in &items {
        match item {
            Item::Context(e) => {
                old_lines += 1;
                new_lines += 1;
                emit(' ', e);
            }
            Item::Block(removed, added) => {
                for i in 0..removed.len().max(added.len()) {
                    let (r, a) = (removed.get(i), added.get(i));
                    if !reverse {
                        // Stage: removals kept on side A become context, before the addition.
                        if let Some(r) = r {
                            old_lines += 1;
                            if r.selected {
                                changes += 1;
                                emit('-', r);
                            } else {
                                new_lines += 1;
                                emit(' ', r);
                            }
                        }
                        if let Some(a) = a.filter(|a| a.selected) {
                            changes += 1;
                            new_lines += 1;
                            emit('+', a);
                        }
                    } else {
                        // Unstage/discard: additions kept on side B become context.
                        if let Some(r) = r.filter(|r| r.selected) {
                            changes += 1;
                            old_lines += 1;
                            emit('-', r);
                        }
                        if let Some(a) = a {
                            new_lines += 1;
                            if a.selected {
                                changes += 1;
                                emit('+', a);
                            } else {
                                old_lines += 1;
                                emit(' ', a);
                            }
                        }
                    }
                }
            }
        }
    }
    if changes == 0 {
        return Err(invalid("no changed lines selected"));
    }

    // Zero-length sides use git's "line before" convention.
    let new_start = if old_lines == 0 {
        old_start + 1
    } else if new_lines == 0 {
        old_start.saturating_sub(1)
    } else {
        old_start
    };

    let path_after = |prefix: &str| {
        header
            .iter()
            .find_map(|l| l.strip_prefix(prefix))
            .map(|p| p.trim_end().to_string())
    };
    let minus = path_after("--- ");
    let plus = path_after("+++ ");
    let mut out = String::with_capacity(out_body.len() + 256);
    for line in &header {
        if line.starts_with("index ") {
            continue;
        }
        if line.starts_with("new file mode ") && old_lines > 0 {
            continue;
        }
        if line.starts_with("deleted file mode ") && new_lines > 0 {
            continue;
        }
        if *line == "--- /dev/null"
            && old_lines > 0
            && let Some(p) = plus.as_deref().and_then(|p| p.strip_prefix("b/"))
        {
            out.push_str(&format!("--- a/{p}\n"));
            continue;
        }
        if *line == "+++ /dev/null"
            && new_lines > 0
            && let Some(p) = minus.as_deref().and_then(|p| p.strip_prefix("a/"))
        {
            out.push_str(&format!("+++ b/{p}\n"));
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(&format!(
        "@@ -{old_start},{old_lines} +{new_start},{new_lines} @@{section}\n"
    ));
    out.push_str(&out_body);
    Ok(out)
}

struct Entry<'a> {
    text: &'a str,
    selected: bool,
    no_newline: bool,
}

enum Item<'a> {
    Context(Entry<'a>),
    /// Removed lines, added lines.
    Block(Vec<Entry<'a>>, Vec<Entry<'a>>),
}

fn line_kind(line: &str) -> u8 {
    line.as_bytes().first().copied().unwrap_or(b' ')
}

fn invalid(msg: &str) -> GitCoreError {
    GitCoreError::InvalidArgument(msg.to_string())
}

/// `@@ -a,b +c,d @@ section` -> (a, b, c, d, " section").
fn parse_hunk_header(line: &str) -> Result<(u32, u32, u32, u32, &str)> {
    let rest = line
        .strip_prefix("@@ ")
        .ok_or_else(|| invalid("bad hunk header"))?;
    let end = rest.find(" @@").ok_or_else(|| invalid("bad hunk header"))?;
    let section = &rest[end + 3..];
    let mut parts = rest[..end].split_whitespace();
    let range = |part: Option<&str>, sign: char| -> Result<(u32, u32)> {
        let body = part
            .and_then(|p| p.strip_prefix(sign))
            .ok_or_else(|| invalid("bad hunk range"))?;
        let (start, len) = body.split_once(',').unwrap_or((body, "1"));
        Ok((
            start.parse().map_err(|_| invalid("bad hunk start"))?,
            len.parse().map_err(|_| invalid("bad hunk length"))?,
        ))
    };
    let (a, b) = range(parts.next(), '-')?;
    let (c, d) = range(parts.next(), '+')?;
    Ok((a, b, c, d, section))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = concat!(
        "diff --git a/f.txt b/f.txt\n",
        "index 1111111..2222222 100644\n",
        "--- a/f.txt\n",
        "+++ b/f.txt\n",
        "@@ -2,4 +2,5 @@ fn ctx\n",
        " l2\n",
        "-l3\n",
        "-l4\n",
        "+L3\n",
        "+L4\n",
        "+new\n",
        " l5\n",
    );

    fn set(v: &[usize]) -> BTreeSet<usize> {
        v.iter().copied().collect()
    }

    #[test]
    fn forward_keeps_selected_and_turns_unselected_removals_into_context() {
        let p = select_lines(PATCH, &set(&[1, 3]), false).expect("patch");
        assert!(!p.contains("index "));
        // The kept removal (l4) comes after the selected replacement: l2 L3 l4 l5.
        assert!(
            p.contains("@@ -2,4 +2,4 @@ fn ctx\n l2\n-l3\n+L3\n l4\n l5\n"),
            "{p}"
        );
    }

    #[test]
    fn reverse_turns_unselected_additions_into_context() {
        let p = select_lines(PATCH, &set(&[5]), true).expect("patch");
        assert!(
            p.contains("@@ -2,4 +2,5 @@ fn ctx\n l2\n L3\n L4\n+new\n l5\n"),
            "{p}"
        );
    }

    #[test]
    fn empty_selection_is_refused() {
        assert!(select_lines(PATCH, &set(&[0]), false).is_err());
    }
}

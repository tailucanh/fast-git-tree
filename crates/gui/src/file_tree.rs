//! File lists of the File Status and commit views: flat or as a folder tree, virtualized.
//!
//! The tree is flattened into rows once per change of the file list or of the collapsed
//! folders (`TreeState`), so drawing costs only the visible rows. Folders that hold a single
//! folder and no files are shown on one row (`src/app/ui`), as in VS Code.
//!
//! Every row is painted directly in one click-sensing rect: nothing on it takes the click
//! away from the row, and only the small +/−/↺ buttons (shown on the row under the pointer)
//! are widgets.
//!
//! Selection works as in SourceTree: click selects one file, Shift+click selects the files
//! shown between the last clicked file and this one, Ctrl+click adds or removes one file.
//! The +/−/↺ buttons and the context menu of a selected file act on the whole selection.

use crate::icons;
use crate::theme::AppPalette;
use crate::widgets;
use egui::{FontId, Pos2, Rect, ScrollArea, Sense, Vec2};
use git_core::FileChangeKind;
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub const ROW_H: f32 = 24.0;
const INDENT: f32 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListMode {
    Flat,
    #[default]
    Tree,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeRow {
    /// A folder: its full path (no trailing slash), the label shown, and the indices (into
    /// the item list) of every file under it, for the folder's +/− buttons.
    Dir {
        depth: u16,
        path: String,
        label: String,
        files: Vec<usize>,
        collapsed: bool,
    },
    /// The file `items[idx]`.
    File { depth: u16, idx: usize },
}

#[derive(Default)]
struct Node {
    dirs: BTreeMap<String, Node>,
    /// (file name, item index)
    files: Vec<(String, usize)>,
}

impl Node {
    fn all_files(&self, out: &mut Vec<usize>) {
        for child in self.dirs.values() {
            child.all_files(out);
        }
        out.extend(self.files.iter().map(|(_, i)| *i));
    }
}

/// Rows of the tree of `paths` ('/'-separated, as git reports them): folders first, then
/// files, both sorted by name; the contents of `collapsed` folders are left out.
pub fn build_rows(paths: &[&str], collapsed: &HashSet<String>) -> Vec<TreeRow> {
    let mut root = Node::default();
    for (idx, path) in paths.iter().enumerate() {
        let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let Some(name) = parts.pop() else {
            continue;
        };
        let mut node = &mut root;
        for part in parts {
            node = node.dirs.entry(part.to_string()).or_default();
        }
        node.files.push((name.to_string(), idx));
    }
    let mut rows = Vec::new();
    flatten(&root, "", 0, collapsed, &mut rows);
    rows
}

fn flatten(
    node: &Node,
    prefix: &str,
    depth: u16,
    collapsed: &HashSet<String>,
    out: &mut Vec<TreeRow>,
) {
    for (name, child) in &node.dirs {
        let mut label = name.clone();
        let mut path = format!("{prefix}{name}");
        let mut cur = child;
        // Compact chains of folders that only hold one folder.
        while cur.files.is_empty() && cur.dirs.len() == 1 {
            let Some((n, c)) = cur.dirs.iter().next() else {
                break;
            };
            label.push('/');
            label.push_str(n);
            path.push('/');
            path.push_str(n);
            cur = c;
        }
        let mut files = Vec::new();
        cur.all_files(&mut files);
        let is_collapsed = collapsed.contains(&path);
        out.push(TreeRow::Dir {
            depth,
            path: path.clone(),
            label,
            files,
            collapsed: is_collapsed,
        });
        if !is_collapsed {
            flatten(cur, &format!("{path}/"), depth + 1, collapsed, out);
        }
    }
    let mut files: Vec<&(String, usize)> = node.files.iter().collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    out.extend(
        files
            .into_iter()
            .map(|&(_, idx)| TreeRow::File { depth, idx }),
    );
}

/// Collapsed folders and the cached rows of one list.
#[derive(Default)]
pub struct TreeState {
    collapsed: HashSet<String>,
    /// (list identity, item count, collapsed generation) the rows were built for.
    built_for: Option<(usize, usize, u64)>,
    generation: u64,
    rows: Vec<TreeRow>,
}

impl TreeState {
    /// Forgets the cached rows (the items were reordered in place).
    pub fn invalidate(&mut self) {
        self.generation += 1;
    }

    pub fn toggle(&mut self, dir: &str) {
        if !self.collapsed.remove(dir) {
            self.collapsed.insert(dir.to_string());
        }
        self.generation += 1;
    }

    /// Rows for the list `key` (any value that changes when the list is replaced).
    fn rows(&mut self, key: usize, items: &[FileItem<'_>]) -> &[TreeRow] {
        let want = (key, items.len(), self.generation);
        if self.built_for != Some(want) {
            let paths: Vec<&str> = items.iter().map(|i| i.path).collect();
            self.rows = build_rows(&paths, &self.collapsed);
            self.built_for = Some(want);
        }
        &self.rows
    }
}

pub struct FileItem<'a> {
    pub path: &'a str,
    pub kind: FileChangeKind,
    /// Drawn in italics (e.g. a file of a large commit whose diff is not loaded yet).
    pub dim: bool,
}

/// The per-row buttons a list offers.
#[derive(Clone, Copy)]
pub enum RowButtons {
    None,
    /// "−" unstages.
    Unstage,
    /// "+" stages, "↺" discards (files only).
    StageDiscard,
}

/// Selected files of a list, by path (indices change when the list is reloaded).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListSelection {
    pub paths: BTreeSet<String>,
    /// File Shift+click ranges start from.
    anchor: Option<String>,
}

impl ListSelection {
    pub fn single(path: impl Into<String>) -> Self {
        let path = path.into();
        Self {
            paths: [path.clone()].into(),
            anchor: Some(path),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    pub fn contains(&self, path: &str) -> bool {
        self.paths.contains(path)
    }

    /// Drops paths that are no longer in the list.
    pub fn retain_in<'a>(&mut self, paths: impl IntoIterator<Item = &'a str>) {
        let present: HashSet<&str> = paths.into_iter().collect();
        self.paths.retain(|p| present.contains(p.as_str()));
        if self.anchor.as_deref().is_some_and(|a| !present.contains(a)) {
            self.anchor = None;
        }
    }

    /// Indices of the selected items, in list order.
    pub fn indices(&self, items: &[FileItem<'_>]) -> Vec<usize> {
        items
            .iter()
            .enumerate()
            .filter(|(_, i)| self.paths.contains(i.path))
            .map(|(k, _)| k)
            .collect()
    }
}

/// The selection after a click on file `items[idx]`. Ranges follow the rows as shown (tree
/// order, collapsed folders left out).
pub fn apply_click(
    rows: &[TreeRow],
    items: &[FileItem<'_>],
    current: Option<&ListSelection>,
    idx: usize,
    shift: bool,
    ctrl: bool,
) -> ListSelection {
    let Some(path) = items.get(idx).map(|i| i.path) else {
        return current.cloned().unwrap_or_default();
    };
    let row_of = |p: &str| {
        rows.iter().position(
            |r| matches!(r, TreeRow::File { idx: i, .. } if items.get(*i).is_some_and(|it| it.path == p)),
        )
    };
    if shift
        && let Some(cur) = current
        && let Some(anchor) = cur.anchor.as_deref()
        && let (Some(a), Some(b)) = (row_of(anchor), row_of(path))
    {
        let mut paths = if ctrl {
            cur.paths.clone()
        } else {
            BTreeSet::new()
        };
        for row in &rows[a.min(b)..=a.max(b)] {
            if let TreeRow::File { idx: i, .. } = row
                && let Some(item) = items.get(*i)
            {
                paths.insert(item.path.to_string());
            }
        }
        return ListSelection {
            paths,
            anchor: cur.anchor.clone(),
        };
    }
    if ctrl && let Some(cur) = current {
        let mut sel = cur.clone();
        if !sel.paths.remove(path) {
            sel.paths.insert(path.to_string());
        }
        sel.anchor = Some(path.to_string());
        return sel;
    }
    ListSelection::single(path)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListEvent {
    /// The selection changed.
    Selection(ListSelection),
    /// "+" / "−" on files: one file, the selection, or every file of a folder.
    Primary(Vec<usize>),
    /// "↺" on files: one file or the selection.
    Discard(Vec<usize>),
    /// An entry of the context menu, on one file or the selection.
    Menu(FileCommand, Vec<usize>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileCommand {
    Open,
    ShowInExplorer,
    Log,
    Blame,
    ExternalDiff,
    ExternalMerge,
    SavePatch,
    Ignore,
    StopTracking,
    ResolveMine,
    ResolveTheirs,
    MarkResolved,
    /// The custom action at this index.
    Custom(usize),
}

/// Draws the list and returns what the user did. `key` identifies the list content (see
/// `TreeState::rows`); `selection` is this list's selection, if the list has the focus.
#[allow(clippy::too_many_arguments)]
pub fn show_list(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    palette: &AppPalette,
    mode: ListMode,
    state: &mut TreeState,
    key: usize,
    items: &[FileItem<'_>],
    selection: Option<&ListSelection>,
    buttons: RowButtons,
) -> Option<ListEvent> {
    let mut event = None;
    let mut toggle: Option<String> = None;
    let flat: Vec<TreeRow>;
    let rows: &[TreeRow] = match mode {
        ListMode::Tree => state.rows(key, items),
        ListMode::Flat => {
            flat = (0..items.len())
                .map(|idx| TreeRow::File { depth: 0, idx })
                .collect();
            &flat
        }
    };
    let font = FontId::proportional(12.0);
    let modifiers = click_modifiers(ui);
    let is_selected =
        |idx: usize| selection.is_some_and(|s| items.get(idx).is_some_and(|i| s.contains(i.path)));
    // What a button or menu entry on file `idx` acts on: the selection if `idx` is in it.
    let targets = |idx: usize| match selection {
        Some(s) if is_selected(idx) && s.paths.len() > 1 => s.indices(items),
        _ => vec![idx],
    };

    crate::widgets::scroll(ui, |ui, plain| {
        ScrollArea::vertical()
            .id_salt(id_salt)
            .auto_shrink([false, false])
            .show_rows(ui, ROW_H, rows.len(), |ui, range| {
                plain.apply(ui);
                ui.spacing_mut().item_spacing.y = 0.0;
                for row in &rows[range] {
                    let (rect, resp) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), ROW_H),
                        Sense::click(),
                    );
                    let painter = ui.painter().clone();
                    let is_sel = matches!(row, TreeRow::File { idx, .. } if is_selected(*idx));
                    if is_sel {
                        painter.rect_filled(rect, 0.0, palette.bg_selected);
                    } else if resp.hovered() {
                        painter.rect_filled(rect, 0.0, palette.bg_hover);
                    }
                    // Buttons at the right end of the row under the pointer.
                    let show_buttons = ui.rect_contains_pointer(rect);
                    let mut right = rect.right() - 4.0;
                    let mut button = |ui: &mut egui::Ui, text: &str, tip: &str| {
                        if !show_buttons {
                            return false;
                        }
                        let r = Rect::from_min_size(
                            Pos2::new(right - 20.0, rect.top() + 3.0),
                            Vec2::new(20.0, ROW_H - 6.0),
                        );
                        right -= 23.0;
                        widgets::small_button(ui, r, text, palette)
                            .on_hover_text(tip)
                            .clicked()
                    };
                    let row_files = || match row {
                        TreeRow::Dir { files, .. } => files.clone(),
                        TreeRow::File { idx, .. } => targets(*idx),
                    };
                    let is_dir = matches!(row, TreeRow::Dir { .. });
                    match buttons {
                        RowButtons::None => {}
                        RowButtons::Unstage => {
                            if button(
                                ui,
                                "−",
                                if is_dir {
                                    "Unstage folder"
                                } else {
                                    "Unstage file"
                                },
                            ) {
                                event = Some(ListEvent::Primary(row_files()));
                            }
                        }
                        RowButtons::StageDiscard => {
                            if button(ui, "+", if is_dir { "Stage folder" } else { "Stage file" }) {
                                event = Some(ListEvent::Primary(row_files()));
                            }
                            if let TreeRow::File { idx, .. } = row
                                && button(ui, "↺", "Discard changes")
                            {
                                event = Some(ListEvent::Discard(targets(*idx)));
                            }
                        }
                    }
                    let depth = match row {
                        TreeRow::Dir { depth, .. } | TreeRow::File { depth, .. } => *depth,
                    };
                    let mut tx = rect.left() + 4.0 + f32::from(depth) * INDENT;
                    let cy = rect.center().y;
                    match row {
                        TreeRow::Dir {
                            path,
                            label,
                            collapsed,
                            ..
                        } => {
                            let chevron = Pos2::new(tx + 5.0, cy);
                            icons::paint_chevron(
                                &painter,
                                chevron,
                                *collapsed,
                                palette.text_primary,
                            );
                            tx += 18.0;
                            let folder = Pos2::new(tx, cy);
                            icons::paint_folder(&painter, folder, !*collapsed, palette.icon_dark);
                            tx += 22.0;
                            widgets::text_at(
                                ui,
                                &painter,
                                Pos2::new(tx, cy),
                                label,
                                font.clone(),
                                palette.text_primary,
                                right - tx - 4.0,
                            );
                            if resp.clicked() {
                                toggle = Some(path.clone());
                            }
                        }
                        TreeRow::File { idx, .. } => {
                            let Some(item) = items.get(*idx) else {
                                continue;
                            };
                            // Under a folder: aligned with the folder's icon.
                            if mode == ListMode::Tree {
                                tx += 18.0;
                            }
                            icons::paint_change(
                                &painter,
                                Pos2::new(tx + 7.0, cy),
                                item.kind,
                                palette.change_badge_color(item.kind),
                            );
                            tx += 22.0;
                            let shown = match mode {
                                ListMode::Tree => item.path.rsplit('/').next().unwrap_or(item.path),
                                ListMode::Flat => item.path,
                            };
                            let color = if item.dim {
                                palette.text_muted
                            } else {
                                palette.text_primary
                            };
                            let mut job = egui::text::LayoutJob::single_section(
                                shown.to_string(),
                                egui::TextFormat {
                                    font_id: font.clone(),
                                    color,
                                    italics: item.dim,
                                    ..Default::default()
                                },
                            );
                            job.wrap.max_width = (right - tx - 4.0).max(10.0);
                            job.wrap.max_rows = 1;
                            job.wrap.break_anywhere = true;
                            let g = ui.fonts(|f| f.layout_job(job));
                            painter.galley(Pos2::new(tx, cy - g.size().y * 0.5), g, color);
                            let resp = if mode == ListMode::Tree {
                                resp.on_hover_text(item.path)
                            } else {
                                resp
                            };
                            if resp.clicked() {
                                event = Some(ListEvent::Selection(apply_click(
                                    rows,
                                    items,
                                    selection,
                                    *idx,
                                    modifiers.shift,
                                    modifiers.command,
                                )));
                            }
                            // Right-click on a file outside the selection selects it first.
                            if resp.secondary_clicked() && !is_selected(*idx) {
                                event =
                                    Some(ListEvent::Selection(ListSelection::single(item.path)));
                            }
                            resp.context_menu(|ui| {
                                let t = targets(*idx);
                                let n = t.len();
                                let files = if n == 1 {
                                    "file".to_string()
                                } else {
                                    format!("{n} files")
                                };
                                let mut command =
                                    |ui: &mut egui::Ui, text: &str, cmd: FileCommand| {
                                        if ui.button(text).clicked() {
                                            event = Some(ListEvent::Menu(cmd, t.clone()));
                                            ui.close_menu();
                                        }
                                    };
                                command(ui, "Open", FileCommand::Open);
                                command(ui, "Show in Explorer", FileCommand::ShowInExplorer);
                                let kind = items.get(*idx).map(|i| i.kind);
                                let conflicted = kind == Some(FileChangeKind::Conflicted);
                                if !conflicted && kind != Some(FileChangeKind::Untracked) {
                                    command(ui, "External Diff", FileCommand::ExternalDiff);
                                }
                                ui.separator();
                                if conflicted {
                                    command(ui, "External Merge Tool", FileCommand::ExternalMerge);
                                    command(ui, "Resolve Using 'Mine'", FileCommand::ResolveMine);
                                    command(
                                        ui,
                                        "Resolve Using 'Theirs'",
                                        FileCommand::ResolveTheirs,
                                    );
                                    command(ui, "Mark Resolved", FileCommand::MarkResolved);
                                    ui.separator();
                                }
                                if matches!(buttons, RowButtons::StageDiscard) {
                                    command(ui, "Ignore…", FileCommand::Ignore);
                                    command(ui, "Stop Tracking", FileCommand::StopTracking);
                                }
                                if !matches!(buttons, RowButtons::None) && !conflicted {
                                    command(ui, "Create Patch…", FileCommand::SavePatch);
                                }
                                command(ui, "Log Selected…", FileCommand::Log);
                                command(ui, "Blame Selected…", FileCommand::Blame);
                                if let Some(index) = crate::custom::submenu(ui) {
                                    event = Some(ListEvent::Menu(
                                        FileCommand::Custom(index),
                                        t.clone(),
                                    ));
                                }
                                ui.separator();
                                match buttons {
                                    RowButtons::None => {}
                                    RowButtons::Unstage => {
                                        if ui.button(format!("Unstage {files}")).clicked() {
                                            event = Some(ListEvent::Primary(t.clone()));
                                            ui.close_menu();
                                        }
                                    }
                                    RowButtons::StageDiscard => {
                                        if ui.button(format!("Stage {files}")).clicked() {
                                            event = Some(ListEvent::Primary(t.clone()));
                                            ui.close_menu();
                                        }
                                        if ui.button(format!("Discard {files}…")).clicked() {
                                            event = Some(ListEvent::Discard(t.clone()));
                                            ui.close_menu();
                                        }
                                    }
                                }
                                let label = if n == 1 { "Copy path" } else { "Copy paths" };
                                if ui.button(label).clicked() {
                                    let text: Vec<&str> = t
                                        .iter()
                                        .filter_map(|&i| items.get(i))
                                        .map(|i| i.path)
                                        .collect();
                                    ui.ctx().copy_text(text.join("\n"));
                                    ui.close_menu();
                                }
                            });
                        }
                    }
                }
            })
    });

    if let Some(dir) = toggle {
        state.toggle(&dir);
    }
    event
}

/// Shift/Ctrl as they were when the mouse button went up or down this frame. The keys'
/// state at the end of the frame is not enough: a quick Shift+click can release Shift in the
/// same frame as the button.
pub fn click_modifiers(ui: &egui::Ui) -> egui::Modifiers {
    ui.input(|i| {
        i.events
            .iter()
            .rev()
            .find_map(|e| match e {
                egui::Event::PointerButton {
                    button: egui::PointerButton::Primary,
                    modifiers,
                    ..
                } => Some(*modifiers),
                _ => None,
            })
            .unwrap_or(i.modifiers)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(rows: &[TreeRow]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                TreeRow::Dir {
                    depth,
                    label,
                    files,
                    collapsed,
                    ..
                } => format!(
                    "{}{label}/ {}{}",
                    "  ".repeat(*depth as usize),
                    files.len(),
                    if *collapsed { " +" } else { "" }
                ),
                TreeRow::File { depth, idx } => format!("{}#{idx}", "  ".repeat(*depth as usize)),
            })
            .collect()
    }

    const PATHS: &[&str] = &[
        "scripts/render_nhom.py",
        "docs/TIN_PAGE.md",
        "README.md",
        "docs/DEPLOY.md",
        "src/app/ui/view.rs",
        "src/app/ui/list.rs",
    ];

    #[test]
    fn folders_first_sorted_and_single_child_chains_compacted() {
        let rows = build_rows(PATHS, &HashSet::new());
        assert_eq!(
            shape(&rows),
            [
                "docs/ 2",
                "  #3", // DEPLOY.md
                "  #1", // TIN_PAGE.md
                "scripts/ 1",
                "  #0",
                "src/app/ui/ 2",
                "  #5", // list.rs
                "  #4", // view.rs
                "#2",   // README.md
            ]
        );
    }

    #[test]
    fn collapsed_folders_hide_their_files_but_keep_the_count() {
        let collapsed: HashSet<String> = ["docs".to_string(), "src/app/ui".to_string()].into();
        let rows = build_rows(PATHS, &collapsed);
        assert_eq!(
            shape(&rows),
            ["docs/ 2 +", "scripts/ 1", "  #0", "src/app/ui/ 2 +", "#2"]
        );
        let TreeRow::Dir { files, .. } = &rows[0] else {
            panic!("dir row expected");
        };
        let mut files = files.clone();
        files.sort_unstable();
        assert_eq!(files, [1, 3]);
    }

    #[test]
    fn nested_folders_with_files_are_not_compacted() {
        let rows = build_rows(&["a/x.txt", "a/b/y.txt"], &HashSet::new());
        assert_eq!(shape(&rows), ["a/ 2", "  b/ 1", "    #1", "  #0"]);
    }

    fn items_of<'a>(paths: &[&'a str]) -> Vec<FileItem<'a>> {
        paths
            .iter()
            .map(|p| FileItem {
                path: p,
                kind: FileChangeKind::Modified,
                dim: false,
            })
            .collect()
    }

    fn sel_paths(s: &ListSelection) -> Vec<&str> {
        s.paths.iter().map(String::as_str).collect()
    }

    #[test]
    fn click_shift_click_and_ctrl_click_like_sourcetree() {
        let paths = ["a", "b", "c", "d", "e"];
        let items = items_of(&paths);
        let rows: Vec<TreeRow> = (0..5).map(|idx| TreeRow::File { depth: 0, idx }).collect();
        let s = apply_click(&rows, &items, None, 1, false, false);
        assert_eq!(sel_paths(&s), ["b"]);
        // Shift+click selects the range from the anchor, in both directions.
        let s = apply_click(&rows, &items, Some(&s), 3, true, false);
        assert_eq!(sel_paths(&s), ["b", "c", "d"]);
        let s = apply_click(&rows, &items, Some(&s), 0, true, false);
        assert_eq!(sel_paths(&s), ["a", "b"]);
        // Ctrl+click adds one file and moves the anchor; a second Ctrl+click removes it.
        let s = apply_click(&rows, &items, Some(&s), 4, false, true);
        assert_eq!(sel_paths(&s), ["a", "b", "e"]);
        let t = apply_click(&rows, &items, Some(&s), 4, false, true);
        assert_eq!(sel_paths(&t), ["a", "b"]);
        // Ctrl+Shift+click adds the range to the selection.
        let s = apply_click(&rows, &items, Some(&s), 2, true, true);
        assert_eq!(sel_paths(&s), ["a", "b", "c", "d", "e"]);
        // A plain click starts over.
        let s = apply_click(&rows, &items, Some(&s), 2, false, false);
        assert_eq!(sel_paths(&s), ["c"]);
    }

    #[test]
    fn shift_ranges_follow_the_tree_order_and_skip_collapsed_files() {
        let items = items_of(PATHS);
        let collapsed: HashSet<String> = ["scripts".to_string()].into();
        let rows = build_rows(PATHS, &collapsed);
        // Shown: docs/ DEPLOY TIN_PAGE scripts/(collapsed) src/app/ui/ list view README
        let s = apply_click(&rows, &items, None, 1, false, false); // docs/TIN_PAGE.md
        let s = apply_click(&rows, &items, Some(&s), 4, true, false); // src/app/ui/view.rs
        assert_eq!(
            sel_paths(&s),
            [
                "docs/TIN_PAGE.md",
                "src/app/ui/list.rs",
                "src/app/ui/view.rs"
            ]
        );
        assert_eq!(s.indices(&items), [1, 4, 5]);
    }

    #[test]
    fn selection_forgets_files_that_left_the_list() {
        let mut s = ListSelection::single("a");
        s.paths.insert("b".to_string());
        s.retain_in(["b", "c"]);
        assert_eq!(sel_paths(&s), ["b"]);
        assert!(s.anchor.is_none());
    }

    #[test]
    fn state_rebuilds_only_when_the_list_or_collapse_changes() {
        let items: Vec<FileItem<'_>> = PATHS
            .iter()
            .map(|p| FileItem {
                path: p,
                kind: FileChangeKind::Modified,
                dim: false,
            })
            .collect();
        let mut state = TreeState::default();
        assert_eq!(state.rows(1, &items).len(), 9);
        state.toggle("docs");
        assert_eq!(state.rows(1, &items).len(), 7);
        state.toggle("docs");
        assert_eq!(state.rows(1, &items).len(), 9);
    }
}

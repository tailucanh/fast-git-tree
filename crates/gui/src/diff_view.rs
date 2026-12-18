//! Virtualized, syntax-highlighted diff viewer.
//!
//! Cost per frame is proportional to the rows on screen, never to the size of the diff:
//! * rows are `(file, hunk, line)` indices into shared `Arc<DiffFile>`s (nothing is copied);
//! * only the rows in the viewport are touched, and each row's text is laid out once into a
//!   cached galley (+/- marker and highlighted code in one galley);
//! * rows are painted directly; the only widgets are the buttons on hunk/file header rows.
//!
//! Syntax spans come precomputed from the worker thread (`git_core::syntax`).
//!
//! Line staging (working copy only): click a +/- line to select it, Shift+click or drag for a
//! range, Ctrl+click to toggle one line, Esc to clear. The hunk's buttons then act on the
//! selected lines only. A selection stays inside one hunk.
//!
//! Text selection (commit diffs): drag over the code to select text across lines, double-click
//! for a word, triple-click for a line, Shift+click to extend, Ctrl+A for everything; Ctrl+C or
//! the context menu copies it. In the working copy Ctrl+C copies the selected lines.
//!
//! Find (Ctrl+F over the diff): every match is marked, Enter or F3 goes to the next one,
//! Shift+Enter or Shift+F3 to the one before, Esc closes the bar. Case is ignored.

use crate::fonts::{self, GalleyKey};
use crate::icons;
use crate::theme::AppPalette;
use crate::widgets;
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, Galley, Pos2, Rect, ScrollArea, Sense, Shape, Vec2};
use git_core::{DiffFile, DiffLine, DiffLineKind, LineMode, SyntaxKind, SyntaxSpan};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

/// A button on a header row was clicked.
#[derive(Debug, Clone)]
pub enum DiffAction {
    /// Stage the hunk; carries its patch.
    Stage(String),
    Unstage(String),
    Discard(String),
    /// Stage / unstage / discard only `lines` (indices into the hunk's lines) of a hunk.
    Lines {
        raw_patch: String,
        lines: Vec<usize>,
        mode: LineMode,
    },
    /// Undo a commit's hunk in the working tree.
    Reverse {
        file: String,
        header: String,
    },
    /// Load the hunks of `files[idx]`, left out by the commit diff's line budget.
    LoadFile(usize),
}

/// What the diff shows, which decides the buttons on its hunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffMode {
    Unstaged,
    Staged,
    Commit,
}

/// Selected changed lines of one hunk.
#[derive(Debug, Clone, Default)]
struct LineSelection {
    file: u32,
    hunk: u32,
    lines: BTreeSet<u32>,
    /// Row index Shift+click and drag extend from.
    anchor: usize,
}

/// A point in the text: a row and a character offset into its line's content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct TextPos {
    row: usize,
    col: usize,
}

/// Selected text, from where the drag started to where the pointer is.
#[derive(Debug, Clone, Copy)]
struct TextSelection {
    anchor: TextPos,
    head: TextPos,
}

impl TextSelection {
    fn at(pos: TextPos) -> Self {
        Self {
            anchor: pos,
            head: pos,
        }
    }

    /// Start and end in reading order, or `None` when nothing is selected.
    fn range(&self) -> Option<(TextPos, TextPos)> {
        (self.anchor != self.head).then(|| (self.anchor.min(self.head), self.anchor.max(self.head)))
    }
}

/// The find bar: what is searched for and where it was found.
#[derive(Debug, Default)]
struct Find {
    query: String,
    /// Row, first character and end of each match, in order.
    hits: Vec<(usize, usize, usize)>,
    current: usize,
    /// Give the text field the keyboard on the next frame.
    focus: bool,
    /// Scroll to the current match on the next frame.
    reveal: bool,
}

#[derive(Debug, Clone, Copy)]
enum RowRef {
    File(u32),
    Hunk(u32, u32),
    Line(u32, u32, u32),
}

const FILE_H: f32 = 29.0;
const HUNK_H: f32 = 24.0;
const LINE_H: f32 = 13.0;

pub struct VirtualDiffView {
    files: Vec<Arc<DiffFile>>,
    rows: Vec<RowRef>,
    /// Top of each row, then the bottom of the last one.
    tops: Vec<f32>,
    /// Widest line in bytes (an upper bound on chars) for the horizontal scroll extent.
    max_chars: usize,
    /// Digits of the largest line number.
    digits: usize,
    galleys: HashMap<usize, Arc<Galley>>,
    /// What the cached galleys were made with.
    galley_key: Option<GalleyKey>,
    /// Row under the pointer when the context menu opened.
    menu_row: Option<usize>,
    selection: Option<LineSelection>,
    text_selection: Option<TextSelection>,
    find: Option<Find>,
    /// Whether the diff had the keyboard in the last frame (for Ctrl+F).
    focused: bool,
    /// Benchmark mode: scroll here on the next frame.
    pub forced_offset: Option<f32>,
    id_salt: &'static str,
}

impl VirtualDiffView {
    pub fn empty(id_salt: &'static str) -> Self {
        Self::new(Vec::new(), None, id_salt)
    }

    /// A view of `files`, or only of the files whose indices are in `only`.
    pub fn new(files: Vec<Arc<DiffFile>>, only: Option<&[usize]>, id_salt: &'static str) -> Self {
        let mut rows = Vec::new();
        let mut max_chars = 0usize;
        let mut last_line = 0u32;
        for (fi, f) in files.iter().enumerate() {
            if only.is_some_and(|o| !o.contains(&fi)) {
                continue;
            }
            let fi = u32::try_from(fi).unwrap_or(u32::MAX);
            rows.push(RowRef::File(fi));
            for (hi, h) in f.hunks.iter().enumerate() {
                let hi = u32::try_from(hi).unwrap_or(u32::MAX);
                rows.push(RowRef::Hunk(fi, hi));
                max_chars = max_chars.max(h.header.len());
                let end = (h.old_start + h.old_lines).max(h.new_start + h.new_lines);
                last_line = last_line.max(end.saturating_sub(1));
                for (li, l) in h.lines.iter().enumerate() {
                    rows.push(RowRef::Line(fi, hi, u32::try_from(li).unwrap_or(u32::MAX)));
                    max_chars = max_chars.max(l.content.len());
                }
            }
        }
        let mut tops = Vec::with_capacity(rows.len() + 1);
        let mut top = 0.0;
        tops.push(top);
        for row in &rows {
            top += match row {
                RowRef::File(_) => FILE_H,
                RowRef::Hunk(..) => HUNK_H,
                RowRef::Line(..) => LINE_H,
            };
            tops.push(top);
        }
        Self {
            files,
            rows,
            tops,
            max_chars,
            digits: last_line.to_string().len(),
            galleys: HashMap::new(),
            galley_key: None,
            menu_row: None,
            selection: None,
            text_selection: None,
            find: None,
            focused: false,
            forced_offset: None,
            id_salt,
        }
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn content_height(&self) -> f32 {
        self.tops.last().copied().unwrap_or(0.0)
    }

    /// The row at `y`, counted from the top of the first one.
    fn row_at(&self, y: f32) -> usize {
        let below = self.tops.partition_point(|&top| top <= y);
        below.saturating_sub(1).min(self.rows.len() - 1)
    }

    fn file(&self, fi: u32) -> Option<&DiffFile> {
        self.files.get(fi as usize).map(AsRef::as_ref)
    }

    fn line(&self, fi: u32, hi: u32, li: u32) -> Option<&DiffLine> {
        self.file(fi)?
            .hunks
            .get(hi as usize)?
            .lines
            .get(li as usize)
    }

    fn row_text(&self, row: usize) -> Option<String> {
        match *self.rows.get(row)? {
            RowRef::File(fi) => self.file(fi).map(|f| f.display_path.clone()),
            RowRef::Hunk(fi, hi) => self
                .file(fi)
                .and_then(|f| f.hunks.get(hi as usize))
                .map(|h| h.header.clone()),
            RowRef::Line(fi, hi, li) => self.line(fi, hi, li).map(|l| l.content.clone()),
        }
    }

    fn row_path(&self, row: usize) -> Option<String> {
        let fi = match *self.rows.get(row)? {
            RowRef::File(fi) | RowRef::Hunk(fi, _) | RowRef::Line(fi, ..) => fi,
        };
        self.file(fi).map(|f| f.display_path.clone())
    }

    fn is_changed_line(&self, row: usize) -> bool {
        match self.rows.get(row) {
            Some(&RowRef::Line(fi, hi, li)) => self
                .line(fi, hi, li)
                .is_some_and(|l| matches!(l.kind, DiffLineKind::Addition | DiffLineKind::Deletion)),
            _ => false,
        }
    }

    fn hunk_has_patch(&self, fi: u32, hi: u32) -> bool {
        self.file(fi)
            .and_then(|f| f.hunks.get(hi as usize))
            .is_some_and(|h| !h.raw_patch.is_empty())
    }

    fn is_selected(&self, row: usize) -> bool {
        match (self.rows.get(row), &self.selection) {
            (Some(&RowRef::Line(fi, hi, li)), Some(s)) => {
                s.file == fi && s.hunk == hi && s.lines.contains(&li)
            }
            _ => false,
        }
    }

    /// Changed lines between rows `a` and `b` (inclusive) that belong to the hunk of `a`.
    fn select_range(&mut self, anchor: usize, to: usize) {
        let Some(&RowRef::Line(fi, hi, _)) = self.rows.get(anchor) else {
            return;
        };
        let (lo, hi_row) = (anchor.min(to), anchor.max(to));
        let mut lines = BTreeSet::new();
        for row in lo..=hi_row.min(self.rows.len().saturating_sub(1)) {
            if let RowRef::Line(f, h, li) = self.rows[row]
                && f == fi
                && h == hi
                && self.is_changed_line(row)
            {
                lines.insert(li);
            }
        }
        self.selection = (!lines.is_empty()).then_some(LineSelection {
            file: fi,
            hunk: hi,
            lines,
            anchor,
        });
    }

    /// Applies a click on `row` with the current modifiers.
    fn click_row(&mut self, row: usize, modifiers: egui::Modifiers) {
        let Some(&RowRef::Line(fi, hi, li)) = self.rows.get(row) else {
            self.selection = None;
            return;
        };
        if !self.is_changed_line(row) || !self.hunk_has_patch(fi, hi) {
            if !modifiers.command && !modifiers.shift {
                self.selection = None;
            }
            return;
        }
        let same_hunk = self
            .selection
            .as_ref()
            .is_some_and(|s| s.file == fi && s.hunk == hi);
        if modifiers.shift && same_hunk {
            let anchor = self.selection.as_ref().map_or(row, |s| s.anchor);
            self.select_range(anchor, row);
        } else if modifiers.command && same_hunk {
            if let Some(s) = self.selection.as_mut() {
                if !s.lines.remove(&li) {
                    s.lines.insert(li);
                }
                s.anchor = row;
                if s.lines.is_empty() {
                    self.selection = None;
                }
            }
        } else {
            self.select_range(row, row);
        }
    }

    /// Selected line indices if the selection is in hunk `(fi, hi)`.
    fn selected_in(&self, fi: u32, hi: u32) -> Option<Vec<usize>> {
        let s = self.selection.as_ref()?;
        (s.file == fi && s.hunk == hi && !s.lines.is_empty())
            .then(|| s.lines.iter().map(|&l| l as usize).collect())
    }

    /// Content of the line at `row`; `None` for file and hunk headers.
    fn line_text(&self, row: usize) -> Option<&str> {
        match *self.rows.get(row)? {
            RowRef::Line(fi, hi, li) => self.line(fi, hi, li).map(|l| l.content.as_str()),
            _ => None,
        }
    }

    /// The text position under `pos`; `code_x` is where the code galleys start.
    fn text_pos(
        &mut self,
        ui: &egui::Ui,
        palette: &AppPalette,
        pos: Pos2,
        top: f32,
        code_x: f32,
    ) -> TextPos {
        let row = self.row_at(pos.y - top);
        let Some(len) = self.line_text(row).map(|t| t.chars().count()) else {
            return TextPos { row, col: 0 };
        };
        let galley = self.row_galley(ui, row, palette);
        let at = Vec2::new(pos.x - code_x, galley.size().y * 0.5);
        let index = galley.cursor_from_pos(at).ccursor.index;
        TextPos {
            row,
            col: index.saturating_sub(MARKER_CHARS).min(len),
        }
    }

    /// The end of the last row.
    fn text_end(&self) -> TextPos {
        let row = self.rows.len().saturating_sub(1);
        let col = self.line_text(row).map_or(0, |t| t.chars().count());
        TextPos { row, col }
    }

    /// Selected characters of `row`: from, and to (`None` = the line break is selected too).
    fn text_span(&self, row: usize) -> Option<(usize, Option<usize>)> {
        let (a, b) = self.text_selection?.range()?;
        if row < a.row || row > b.row {
            return None;
        }
        self.line_text(row)?;
        let from = if row == a.row { a.col } else { 0 };
        let to = (row == b.row).then_some(b.col);
        (to != Some(from)).then_some((from, to))
    }

    /// The selected text, one line per row (headers are left out).
    fn selected_text(&self) -> Option<String> {
        let (a, b) = self.text_selection?.range()?;
        let lines: Vec<String> = (a.row..=b.row)
            .filter_map(|row| {
                let text = self.line_text(row)?;
                let from = if row == a.row { a.col } else { 0 };
                let to = (row == b.row).then_some(b.col);
                Some(char_slice(text, from, to))
            })
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// The lines picked for staging, in order.
    fn selected_lines_text(&self) -> Option<String> {
        let s = self.selection.as_ref()?;
        let hunk = self.file(s.file)?.hunks.get(s.hunk as usize)?;
        let lines: Vec<&str> = s
            .lines
            .iter()
            .filter_map(|&li| hunk.lines.get(li as usize).map(|l| l.content.as_str()))
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// What Ctrl+C and "Copy" copy: the selected text, or else the selected lines.
    fn copy_text(&self) -> Option<String> {
        self.selected_text().or_else(|| self.selected_lines_text())
    }

    /// Text selection with the mouse: drag, Shift+click, double- and triple-click.
    fn select_text(
        &mut self,
        ui: &egui::Ui,
        palette: &AppPalette,
        resp: &egui::Response,
        top: f32,
        code_x: f32,
    ) {
        let shift = ui.input(|i| i.modifiers.shift);
        if resp.drag_started()
            && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        {
            let at = self.text_pos(ui, palette, origin, top, code_x);
            match self.text_selection.as_mut() {
                Some(sel) if shift => sel.head = at,
                _ => self.text_selection = Some(TextSelection::at(at)),
            }
            resp.request_focus();
        } else if resp.dragged()
            && let Some(pos) = resp.interact_pointer_pos()
            && self.text_selection.is_some()
        {
            let at = self.text_pos(ui, palette, pos, top, code_x);
            if let Some(sel) = self.text_selection.as_mut() {
                sel.head = at;
            }
            // Keep extending past the edge of the viewport.
            let clip = ui.clip_rect();
            if pos.y < clip.top() + LINE_H || pos.y > clip.bottom() - LINE_H {
                ui.scroll_to_rect(Rect::from_center_size(pos, Vec2::splat(1.0)), None);
            }
        } else if resp.clicked()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let at = self.text_pos(ui, palette, pos, top, code_x);
            let text = self.line_text(at.row).unwrap_or("");
            let (from, to) = if resp.triple_clicked() {
                (0, text.chars().count())
            } else if resp.double_clicked() {
                word_bounds(text, at.col)
            } else {
                (at.col, at.col)
            };
            self.text_selection = match self.text_selection {
                Some(sel) if shift && from == to => Some(TextSelection {
                    anchor: sel.anchor,
                    head: at,
                }),
                _ => Some(TextSelection {
                    anchor: TextPos {
                        row: at.row,
                        col: from,
                    },
                    head: TextPos {
                        row: at.row,
                        col: to,
                    },
                }),
            };
            resp.request_focus();
        }
    }

    /// Opens the find bar, or gives its field the keyboard again.
    fn open_find(&mut self) {
        let find = self.find.get_or_insert_with(Find::default);
        find.focus = true;
    }

    /// Looks for the query in every line again.
    fn search(&mut self) {
        let Some(query) = self.find.as_ref().map(|f| f.query.clone()) else {
            return;
        };
        let needle: Vec<char> = query.chars().map(fold).collect();
        let hits: Vec<(usize, usize, usize)> = (0..self.rows.len())
            .filter_map(|row| Some((row, self.line_text(row)?)))
            .flat_map(|(row, text)| {
                find_all(text, &needle)
                    .into_iter()
                    .map(move |(from, to)| (row, from, to))
            })
            .collect();
        if let Some(find) = self.find.as_mut() {
            find.hits = hits;
            find.current = 0;
            find.reveal = true;
        }
    }

    /// Moves to the next match (`forward`) or the one before, round the ends.
    fn step(&mut self, forward: bool) {
        if let Some(find) = self.find.as_mut().filter(|f| !f.hits.is_empty()) {
            let n = find.hits.len();
            find.current = if forward {
                (find.current + 1) % n
            } else {
                (find.current + n - 1) % n
            };
            find.reveal = true;
        }
    }

    /// The matches in `row` and the index of the first of them.
    fn hits_in(&self, row: usize) -> (usize, &[(usize, usize, usize)]) {
        let Some(find) = self.find.as_ref() else {
            return (0, &[]);
        };
        let start = find.hits.partition_point(|h| h.0 < row);
        let end = find.hits.partition_point(|h| h.0 <= row);
        (start, &find.hits[start..end])
    }

    /// The bar above the diff: the field, the count, previous / next and close.
    fn find_bar(&mut self, ui: &mut egui::Ui, palette: &AppPalette) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        let (bar, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::hover());
        ui.painter().rect_filled(bar, 0.0, palette.bg_panel);
        let line = egui::Stroke::new(1.0_f32, palette.border);
        ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, line);
        let field = Rect::from_min_size(bar.min + Vec2::new(8.0, 4.0), Vec2::new(240.0, 20.0));
        let edit = egui::TextEdit::singleline(&mut find.query)
            .hint_text("Find in diff")
            .id_salt((self.id_salt, "find"))
            .desired_width(field.width());
        let resp = ui.put(field, edit);
        if std::mem::take(&mut find.focus) {
            resp.request_focus();
        }
        let (enter, shift) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.modifiers.shift));
        let changed = resp.changed();
        let count = if find.query.is_empty() {
            String::new()
        } else if find.hits.is_empty() {
            "No results".to_string()
        } else {
            format!("{} / {}", find.current + 1, find.hits.len())
        };
        let at = Pos2::new(field.right() + 10.0, bar.center().y);
        let font = FontId::proportional(12.0);
        let r = ui.painter().text(
            at,
            egui::Align2::LEFT_CENTER,
            count,
            font,
            palette.text_muted,
        );
        let x = r.right().max(field.right() + 80.0) + 8.0;
        let slot = |n: f32| {
            Rect::from_min_size(Pos2::new(x + n * 26.0, bar.top() + 4.0), Vec2::splat(20.0))
        };
        let prev = widgets::small_button(ui, slot(0.0), "↑", palette).clicked();
        let next = widgets::small_button(ui, slot(1.0), "↓", palette).clicked();
        let close = widgets::small_button(ui, slot(2.0), "✕", palette).clicked();
        if changed {
            self.search();
        } else if resp.lost_focus() && enter {
            self.step(!shift);
            self.open_find();
        } else if prev || next {
            self.step(next);
        }
        if close {
            self.find = None;
        }
    }

    fn row_galley(&mut self, ui: &egui::Ui, row: usize, palette: &AppPalette) -> Arc<Galley> {
        if let Some(g) = self.galleys.get(&row) {
            return Arc::clone(g);
        }
        let job = match self.rows[row] {
            RowRef::File(fi) => self
                .file(fi)
                .map(|f| file_header_job(f, palette))
                .unwrap_or_default(),
            RowRef::Hunk(fi, hi) => {
                let mut job = LayoutJob::default();
                if let Some(h) = self.file(fi).and_then(|f| f.hunks.get(hi as usize)) {
                    let (start, n) = if h.new_lines > 0 {
                        (h.new_start, h.new_lines)
                    } else {
                        (h.old_start, h.old_lines)
                    };
                    let end = start + n.saturating_sub(1);
                    let text = format!("Hunk {} : Lines {start}-{end}", hi + 1);
                    let small = FontId::proportional(11.0);
                    job.append(&text, 0.0, fmt(&small, palette.text_muted));
                }
                job
            }
            RowRef::Line(fi, hi, li) => self
                .line(fi, hi, li)
                .map(|l| line_job(l, palette))
                .unwrap_or_default(),
        };
        let galley = ui.fonts(|f| f.layout_job(job));
        self.galleys.insert(row, Arc::clone(&galley));
        galley
    }

    fn header_buttons(
        &self,
        ui: &mut egui::Ui,
        row: usize,
        rect: Rect,
        visible_right: f32,
        palette: &AppPalette,
        mode: DiffMode,
    ) -> Option<DiffAction> {
        // Buttons from the right end of the row; `n` is the slot of the button.
        let slot = |w: f32, n: f32| {
            Rect::from_min_size(
                Pos2::new(visible_right - 6.0 - w * n, rect.center().y - 9.0),
                Vec2::new(w - 5.0, 19.0),
            )
        };
        let mut button =
            |rect: Rect, text: &str| widgets::small_button(ui, rect, text, palette).clicked();
        match self.rows[row] {
            RowRef::File(fi) => {
                let omitted = self.file(fi).is_some_and(|f| f.omitted);
                (omitted && button(slot(80.0, 1.0), "Load diff"))
                    .then_some(DiffAction::LoadFile(fi as usize))
            }
            RowRef::Hunk(fi, hi) => {
                let file = self.file(fi)?;
                let hunk = file.hunks.get(hi as usize)?;
                if mode == DiffMode::Commit {
                    let reversible = !file.is_binary && !file.truncated;
                    return (reversible && button(slot(90.0, 1.0), "Reverse hunk")).then(|| {
                        DiffAction::Reverse {
                            file: file.display_path.clone(),
                            header: hunk.header.clone(),
                        }
                    });
                }
                let patch = &hunk.raw_patch;
                if patch.is_empty() {
                    return None;
                }
                if let Some(lines) = self.selected_in(fi, hi) {
                    let n = lines.len();
                    let unit = if n == 1 { "line" } else { "lines" };
                    let lines_action = |mode| DiffAction::Lines {
                        raw_patch: patch.clone(),
                        lines: lines.clone(),
                        mode,
                    };
                    return if mode == DiffMode::Staged {
                        button(slot(118.0, 1.0), &format!("Unstage {n} {unit}"))
                            .then(|| lines_action(LineMode::Unstage))
                    } else {
                        let discard = button(slot(108.0, 1.0), &format!("Discard {n} {unit}"));
                        let stage = button(slot(108.0, 2.0), &format!("Stage {n} {unit}"));
                        if stage {
                            Some(lines_action(LineMode::Stage))
                        } else {
                            discard.then(|| lines_action(LineMode::Discard))
                        }
                    };
                }
                if mode == DiffMode::Staged {
                    button(slot(90.0, 1.0), "Unstage hunk")
                        .then(|| DiffAction::Unstage(patch.clone()))
                } else {
                    let discard = button(slot(86.0, 1.0), "Discard hunk");
                    let stage = button(slot(86.0, 2.0), "Stage hunk");
                    if stage {
                        Some(DiffAction::Stage(patch.clone()))
                    } else {
                        discard.then(|| DiffAction::Discard(patch.clone()))
                    }
                }
            }
            RowRef::Line(..) => None,
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        palette: &AppPalette,
        mode: DiffMode,
    ) -> Option<DiffAction> {
        ui.painter()
            .rect_filled(ui.available_rect_before_wrap(), 0.0, palette.bg_card);
        if self.rows.is_empty() {
            widgets::placeholder(ui, "Select a file to view the diff", palette);
            return None;
        }
        let key = GalleyKey::new(ui, palette);
        if self.galley_key.as_ref() != Some(&key) {
            self.galleys.clear();
            self.galley_key = Some(key);
        }

        let mut action: Option<DiffAction> = None;
        let code = fonts::code();
        let char_w = ui.fonts(|f| f.glyph_width(&code, '0'));
        // The old and the new line number; they stay in place while the code scrolls sideways.
        let number_w = (self.digits as f32 * char_w + 18.0).round();
        let gutter = 2.0 * number_w + 3.0;
        // The marker between two spaces, then the code.
        let content_w = gutter + (3.0 + self.max_chars as f32) * char_w + 24.0;

        let selectable = mode != DiffMode::Commit;
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.selection = None;
            self.text_selection = None;
            self.find = None;
        }
        let over = ui.rect_contains_pointer(ui.available_rect_before_wrap());
        let (find_key, f3, shift) = ui.input_mut(|i| {
            let find = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::F);
            let ours = over || self.focused || self.find.is_some();
            let find = ours && i.consume_shortcut(&find);
            (find, i.key_pressed(egui::Key::F3), i.modifiers.shift)
        });
        if find_key {
            self.open_find();
        }
        if f3 && self.find.is_some() {
            self.step(!shift);
        }
        self.find_bar(ui, palette);
        // Bring the current match into view: its row in the middle, its column on screen.
        let (mut reveal_y, mut reveal_x) = (None, None);
        if let Some(find) = self.find.as_mut()
            && std::mem::take(&mut find.reveal)
            && let Some(&(row, col, _)) = find.hits.get(find.current)
        {
            let height = ui.available_height();
            reveal_y = Some((self.tops[row] - height * 0.5).max(0.0));
            let x = col as f32 * char_w;
            let room = ui.available_width() - gutter - 3.0 * char_w;
            reveal_x = Some(if x + 40.0 > room { x - room / 3.0 } else { 0.0 });
        }
        let selection_bg = palette.accent.gamma_multiply(0.35);
        let mut area = ScrollArea::both()
            .id_salt(self.id_salt)
            .drag_to_scroll(false)
            .auto_shrink([false, false]);
        if let Some(offset) = self.forced_offset.take().or(reveal_y) {
            area = area.vertical_scroll_offset(offset);
        }
        if let Some(offset) = reveal_x {
            area = area.horizontal_scroll_offset(offset);
        }

        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            crate::widgets::scroll(ui, |ui, plain| {
                area.show_viewport(ui, |ui, viewport| {
                    plain.apply(ui);
                    let width = ui.available_width().max(content_w);
                    let size = Vec2::new(width, self.content_height());
                    let (block, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
                    let range = self.row_at(viewport.min.y)..self.row_at(viewport.max.y) + 1;
                    fonts::trim_galleys(&mut self.galleys, &range);
                    if selectable {
                        let modifiers = crate::file_tree::click_modifiers(ui);
                        // A drag selects from the row it was pressed on, not where it is now.
                        let pressed_at = if resp.drag_started() {
                            ui.input(|i| i.pointer.press_origin())
                        } else if resp.clicked() {
                            resp.interact_pointer_pos()
                        } else {
                            None
                        };
                        if let Some(pos) = pressed_at {
                            self.click_row(self.row_at(pos.y - block.top()), modifiers);
                            resp.request_focus();
                        } else if resp.dragged()
                            && let Some(pos) = resp.interact_pointer_pos()
                            && let Some(anchor) = self.selection.as_ref().map(|s| s.anchor)
                        {
                            self.select_range(anchor, self.row_at(pos.y - block.top()));
                            // Keep extending past the edge of the viewport.
                            let clip = ui.clip_rect();
                            if pos.y < clip.top() + LINE_H || pos.y > clip.bottom() - LINE_H {
                                ui.scroll_to_rect(
                                    Rect::from_center_size(pos, Vec2::splat(1.0)),
                                    None,
                                );
                            }
                        }
                    } else {
                        let code_x = block.left() + gutter + 1.0;
                        self.select_text(ui, palette, &resp, block.top(), code_x);
                        let over_code = resp.hover_pos().is_some_and(|p| {
                            p.x >= ui.clip_rect().left() + gutter
                                && self.line_text(self.row_at(p.y - block.top())).is_some()
                        });
                        if over_code {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
                        }
                    }
                    self.focused = resp.has_focus();
                    if resp.has_focus() {
                        let (copy, all) = ui.input(|i| {
                            let copy = i.events.iter().any(|e| matches!(e, egui::Event::Copy));
                            (copy, i.modifiers.command && i.key_pressed(egui::Key::A))
                        });
                        if all && !selectable {
                            self.text_selection = Some(TextSelection {
                                anchor: TextPos { row: 0, col: 0 },
                                head: self.text_end(),
                            });
                        }
                        if copy && let Some(text) = self.copy_text() {
                            ui.ctx().copy_text(text);
                        }
                    }
                    let clip = ui.clip_rect();
                    let visible_right = clip.right().min(block.right());
                    let painter = ui.painter().clone();
                    let code_left = clip.left() + gutter;
                    let code_clip = Rect::from_min_max(Pos2::new(code_left, clip.top()), clip.max);
                    let code_painter = painter.with_clip_rect(code_clip);
                    let line = egui::Stroke::new(1.0_f32, palette.border);
                    // Shapes that have to be under others go into slots taken now and filled after
                    // the loop: egui then draws each slot, and the rest, with one call instead of a
                    // few per row. Everything else is painted on top as it comes.
                    let code_bg_slot = code_painter.add(Shape::Noop);
                    let under_slot = painter.add(Shape::Noop);
                    let code_slot = code_painter.add(Shape::Noop);
                    let (mut code_bg, mut under, mut code_fg) =
                        (Vec::new(), Vec::new(), Vec::new());

                    for row in range {
                        let (top, bottom) = (self.tops[row], self.tops[row + 1]);
                        let rect = Rect::from_x_y_ranges(
                            clip.left()..=visible_right,
                            block.top() + top..=block.top() + bottom,
                        );
                        let galley = self.row_galley(ui, row, palette);
                        let y = rect.center().y - galley.size().y * 0.5;
                        match self.rows[row] {
                            RowRef::File(fi) => {
                                under.push(Shape::rect_filled(rect, 0.0, palette.bg_panel));
                                if let Some(kind) = self.file(fi).map(|f| f.kind) {
                                    let at = Pos2::new(rect.left() + 12.0, rect.center().y);
                                    let color = palette.change_badge_color(kind);
                                    icons::paint_change(&painter, at, kind, color);
                                }
                                if row > 0 {
                                    painter.hline(rect.x_range(), rect.top() + 0.5, line);
                                }
                                painter.hline(rect.x_range(), rect.bottom() - 0.5, line);
                                let at = Pos2::new(rect.left() + 22.0, y);
                                painter.galley(at, galley, palette.text_primary);
                            }
                            RowRef::Hunk(_, hi) => {
                                if hi > 0 {
                                    painter.hline(rect.x_range(), rect.top() + 0.5, line);
                                }
                                painter.hline(rect.x_range(), rect.bottom() - 0.5, line);
                                let at = Pos2::new(code_left + 5.0, y);
                                painter.galley(at, galley, palette.text_primary);
                            }
                            RowRef::Line(fi, hi, li) => {
                                let Some(l) = self.line(fi, hi, li) else {
                                    continue;
                                };
                                let y = y + 1.0;
                                let bg = match l.kind {
                                    DiffLineKind::Addition => Some(palette.diff_add_bg),
                                    DiffLineKind::Deletion => Some(palette.diff_del_bg),
                                    _ => None,
                                };
                                if let Some(bg) = bg {
                                    code_bg.push(Shape::rect_filled(rect, 0.0, bg));
                                }
                                let (first, hits) = self.hits_in(row);
                                let current = self.find.as_ref().map_or(usize::MAX, |f| f.current);
                                let code_x = block.left() + gutter + 1.0;
                                let x = |col: usize| {
                                    let cursor = egui::text::CCursor::new(col + MARKER_CHARS);
                                    code_x + galley.pos_from_ccursor(cursor).left()
                                };
                                for (k, &(_, from, to)) in hits.iter().enumerate() {
                                    let span =
                                        Rect::from_x_y_ranges(x(from)..=x(to), rect.y_range());
                                    let color = if first + k == current {
                                        FIND_CURRENT
                                    } else {
                                        FIND_HIT
                                    };
                                    code_bg.push(Shape::rect_filled(span, 0.0, color));
                                }
                                if self.is_selected(row) {
                                    let bg = palette.diff_selected_bg;
                                    under.push(Shape::rect_filled(rect, 0.0, bg));
                                    let mark =
                                        Rect::from_min_size(rect.min, Vec2::new(3.0, LINE_H));
                                    under.push(Shape::rect_filled(mark, 0.0, palette.accent));
                                }
                                for (k, n) in [l.old_lineno, l.new_lineno].into_iter().enumerate() {
                                    if let Some(n) = n {
                                        let x = rect.left() + 3.0 + k as f32 * number_w;
                                        painter.text(
                                            Pos2::new(x, y),
                                            egui::Align2::LEFT_TOP,
                                            n,
                                            code.clone(),
                                            palette.text_faint,
                                        );
                                    }
                                }
                                let at = Pos2::new(block.left() + gutter + 1.0, y);
                                if let Some((from, to)) = self.text_span(row) {
                                    let x = |col: usize| {
                                        let cursor = egui::text::CCursor::new(col + MARKER_CHARS);
                                        at.x + galley.pos_from_ccursor(cursor).left()
                                    };
                                    let len = l.content.chars().count();
                                    // A selected line break shows as a little extra past the end.
                                    let right = to.map_or(x(len) + char_w * 0.6, x);
                                    let span =
                                        Rect::from_x_y_ranges(x(from)..=right, rect.y_range());
                                    code_fg.push(Shape::rect_filled(span, 0.0, selection_bg));
                                }
                                code_fg.push(Shape::galley(at, galley, palette.text_primary));
                            }
                        }
                        if !matches!(self.rows[row], RowRef::File(_)) {
                            painter.vline(code_left - 0.5, rect.y_range(), line);
                        }

                        let clicked =
                            self.header_buttons(ui, row, rect, visible_right, palette, mode);
                        if clicked.is_some() {
                            action = clicked;
                        }
                    }
                    code_painter.set(code_bg_slot, Shape::Vec(code_bg));
                    painter.set(under_slot, Shape::Vec(under));
                    code_painter.set(code_slot, Shape::Vec(code_fg));
                    let end = block.top() + self.content_height();
                    if end < clip.bottom() && matches!(self.rows.last(), Some(RowRef::Line(..))) {
                        painter.vline(code_left - 0.5, end..=clip.bottom(), line);
                    }

                    if resp.secondary_clicked()
                        && let Some(pos) = resp.interact_pointer_pos()
                    {
                        self.menu_row = Some(self.row_at(pos.y - block.top()));
                    }
                    resp.context_menu(|ui| {
                        if ui.button("Find in diff (Ctrl+F)").clicked() {
                            self.open_find();
                            ui.close_menu();
                        }
                        if let Some(text) = self.copy_text() {
                            let label = if self.text_selection.is_some_and(|s| s.range().is_some())
                            {
                                "Copy"
                            } else {
                                "Copy selected lines"
                            };
                            if ui.button(label).clicked() {
                                ui.ctx().copy_text(text);
                                ui.close_menu();
                            }
                            ui.separator();
                        }
                        if let Some(s) = self.selection.as_ref()
                            && selectable
                            && let Some(patch) = self
                                .file(s.file)
                                .and_then(|f| f.hunks.get(s.hunk as usize))
                                .map(|h| h.raw_patch.clone())
                        {
                            let lines: Vec<usize> = s.lines.iter().map(|&l| l as usize).collect();
                            let modes: &[(&str, LineMode)] = if mode == DiffMode::Staged {
                                &[("Unstage selected lines", LineMode::Unstage)]
                            } else {
                                &[
                                    ("Stage selected lines", LineMode::Stage),
                                    ("Discard selected lines", LineMode::Discard),
                                ]
                            };
                            for &(label, mode) in modes {
                                if ui.button(label).clicked() {
                                    action = Some(DiffAction::Lines {
                                        raw_patch: patch.clone(),
                                        lines: lines.clone(),
                                        mode,
                                    });
                                    ui.close_menu();
                                }
                            }
                            ui.separator();
                        }
                        let row = self.menu_row;
                        if let Some(text) = row.and_then(|r| self.row_text(r))
                            && ui.button("Copy line").clicked()
                        {
                            ui.ctx().copy_text(text);
                            ui.close_menu();
                        }
                        if let Some(path) = row.and_then(|r| self.row_path(r))
                            && ui.button("Copy file path").clicked()
                        {
                            ui.ctx().copy_text(path);
                            ui.close_menu();
                        }
                    });
                })
            });
        });

        action
    }
}

fn fmt(font: &FontId, color: Color32) -> TextFormat {
    TextFormat {
        font_id: font.clone(),
        color,
        ..Default::default()
    }
}

fn file_header_job(f: &DiffFile, palette: &AppPalette) -> LayoutJob {
    let font = FontId::proportional(12.0);
    let small = FontId::proportional(11.0);
    let mut job = LayoutJob::default();
    job.append(&f.display_path, 2.0, fmt(&font, palette.text_primary));
    if let Some(old) = f.old_path.as_deref().filter(|o| *o != f.display_path) {
        job.append(&format!("← {old}"), 8.0, fmt(&small, palette.text_muted));
    }
    if f.omitted {
        job.append(
            "not loaded (large commit)",
            12.0,
            fmt(&small, palette.text_muted),
        );
    } else {
        job.append(
            &format!("+{}", f.additions),
            12.0,
            fmt(&small, palette.diff_add_fg),
        );
        job.append(
            &format!("-{}", f.deletions),
            6.0,
            fmt(&small, palette.diff_del_fg),
        );
    }
    let mut tags = Vec::new();
    if let Some(lang) = &f.language {
        tags.push(lang.as_str());
    }
    if f.is_binary {
        tags.push("binary");
    }
    if f.truncated {
        tags.push("truncated");
    }
    if !tags.is_empty() {
        job.append(&tags.join(" · "), 12.0, fmt(&small, palette.text_muted));
    }
    job
}

/// Matches of the find bar, and the current one.
const FIND_HIT: Color32 = Color32::from_rgba_premultiplied(102, 85, 0, 102);
const FIND_CURRENT: Color32 = Color32::from_rgba_premultiplied(160, 88, 0, 160);

/// `c` for comparing without case.
fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Character ranges where `needle` (already folded) occurs in `hay`, ignoring case.
fn find_all(hay: &str, needle: &[char]) -> Vec<(usize, usize)> {
    if needle.is_empty() {
        return Vec::new();
    }
    let hay: Vec<char> = hay.chars().map(fold).collect();
    let mut found = Vec::new();
    let mut at = 0;
    while at + needle.len() <= hay.len() {
        if hay[at..at + needle.len()] == *needle {
            found.push((at, at + needle.len()));
            at += needle.len();
        } else {
            at += 1;
        }
    }
    found
}

/// Characters a line's galley has before its content: the marker between two spaces.
const MARKER_CHARS: usize = 3;

/// Characters `from..to` of `s`, or `from..` when `to` is `None`.
fn char_slice(s: &str, from: usize, to: Option<usize>) -> String {
    let chars = s.chars().skip(from);
    match to {
        Some(to) => chars.take(to.saturating_sub(from)).collect(),
        None => chars.collect(),
    }
}

/// The word around character `col` of `s` (letters, digits and `_`), else that one character.
fn word_bounds(s: &str, col: usize) -> (usize, usize) {
    let chars: Vec<char> = s.chars().collect();
    let Some(&c) = chars.get(col.min(chars.len().saturating_sub(1))) else {
        return (0, 0);
    };
    let col = col.min(chars.len() - 1);
    let word = |c: char| c.is_alphanumeric() || c == '_';
    if !word(c) {
        return (col, col + 1);
    }
    let start = chars[..col]
        .iter()
        .rposition(|&c| !word(c))
        .map_or(0, |i| i + 1);
    let end = chars[col..]
        .iter()
        .position(|&c| !word(c))
        .map_or(chars.len(), |i| col + i);
    (start, end)
}

fn line_job(line: &DiffLine, palette: &AppPalette) -> LayoutJob {
    let mut job = LayoutJob::default();
    let (marker, base) = match line.kind {
        DiffLineKind::Addition => (" + ", palette.text_primary),
        DiffLineKind::Deletion => (" - ", palette.text_primary),
        DiffLineKind::Context | DiffLineKind::Header => ("   ", palette.text_primary),
        DiffLineKind::BinaryOrMeta => ("   ", palette.text_muted),
    };
    append_code(&mut job, marker, &[], palette, base);
    append_code(&mut job, &line.content, &line.spans, palette, base);
    job
}

/// Appends `text` with a dot for each space.
fn append_visible(job: &mut LayoutJob, text: &str, color: Color32, blank: Color32) {
    let font = fonts::code();
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let spaces = first == ' ';
        let end = rest.find(|c| (c == ' ') != spaces);
        let (run, tail) = rest.split_at(end.unwrap_or(rest.len()));
        rest = tail;
        if spaces {
            job.append(&"·".repeat(run.len()), 0.0, fmt(&font, blank));
        } else {
            job.append(run, 0.0, fmt(&font, color));
        }
    }
}

/// Appends a line of code, coloured by its syntax spans and with `base` elsewhere.
pub fn append_code(
    job: &mut LayoutJob,
    text: &str,
    spans: &[SyntaxSpan],
    palette: &AppPalette,
    base: Color32,
) {
    let blank = palette.bg_card.lerp_to_gamma(Color32::GRAY, 0.57);
    let mut append = |text: &str, color| append_visible(job, text, color, blank);
    let mut pos = 0usize;
    for span in spans {
        let (start, end) = (span.start as usize, span.end as usize);
        let (Some(before), Some(token)) = (text.get(pos..start), text.get(start..end)) else {
            continue;
        };
        append(before, base);
        append(token, syntax_color(palette, span.kind));
        pos = end;
    }
    append(text.get(pos..).unwrap_or(""), base);
}

fn syntax_color(p: &AppPalette, kind: SyntaxKind) -> Color32 {
    match kind {
        SyntaxKind::Keyword => p.syn_keyword,
        SyntaxKind::Type => p.syn_type,
        SyntaxKind::Function => p.syn_function,
        SyntaxKind::String => p.syn_string,
        SyntaxKind::Number => p.syn_number,
        SyntaxKind::Comment => p.syn_comment,
        SyntaxKind::Macro => p.syn_macro,
        SyntaxKind::Variable => p.syn_variable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::{DiffHunk, FileChangeKind};

    fn view(lines: &[&str]) -> VirtualDiffView {
        let line = |s: &&str| DiffLine {
            kind: DiffLineKind::Context,
            old_lineno: Some(1),
            new_lineno: Some(1),
            content: (*s).to_string(),
            spans: Vec::new(),
        };
        let hunk = |lines: &[&str]| DiffHunk {
            header: "@@".into(),
            old_start: 1,
            old_lines: 1,
            new_start: 1,
            new_lines: 1,
            lines: lines.iter().map(line).collect(),
            raw_patch: String::new(),
        };
        let (first, second) = lines.split_at(lines.len() / 2);
        let file = DiffFile {
            old_path: None,
            new_path: Some("a.md".into()),
            display_path: "a.md".into(),
            kind: FileChangeKind::Modified,
            is_binary: false,
            truncated: false,
            omitted: false,
            language: None,
            additions: 0,
            deletions: 0,
            hunks: vec![hunk(first), hunk(second)],
        };
        VirtualDiffView::new(vec![Arc::new(file)], None, "test")
    }

    fn select(v: &mut VirtualDiffView, a: (usize, usize), b: (usize, usize)) {
        v.text_selection = Some(TextSelection {
            anchor: TextPos { row: a.0, col: a.1 },
            head: TextPos { row: b.0, col: b.1 },
        });
    }

    #[test]
    fn selected_text_spans_lines_and_skips_headers() {
        // Rows: 0 file, 1 hunk, 2 "Cây Thông", 3 "Noel", 4 hunk, 5 "a | b", 6 "end".
        let mut v = view(&["Cây Thông", "Noel", "a | b", "end"]);
        select(&mut v, (2, 4), (2, 9));
        assert_eq!(v.selected_text().as_deref(), Some("Thông"));
        // Backwards drag gives the same text.
        select(&mut v, (5, 3), (2, 4));
        assert_eq!(v.selected_text().as_deref(), Some("Thông\nNoel\na |"));
        select(&mut v, (0, 0), (6, 3));
        assert_eq!(
            v.selected_text().as_deref(),
            Some("Cây Thông\nNoel\na | b\nend")
        );
        select(&mut v, (3, 2), (3, 2));
        assert_eq!(v.selected_text(), None);
        assert_eq!(v.text_end(), TextPos { row: 6, col: 3 });
    }

    #[test]
    fn spans_mark_the_selected_part_of_each_row() {
        let mut v = view(&["Cây Thông", "Noel", "a | b", "end"]);
        select(&mut v, (2, 4), (5, 1));
        assert_eq!(v.text_span(1), None);
        assert_eq!(v.text_span(2), Some((4, None)));
        assert_eq!(v.text_span(3), Some((0, None)));
        assert_eq!(v.text_span(4), None);
        assert_eq!(v.text_span(5), Some((0, Some(1))));
        assert_eq!(v.text_span(6), None);
    }

    #[test]
    fn find_all_ignores_case_and_does_not_overlap() {
        let needle = |s: &str| s.chars().map(fold).collect::<Vec<_>>();
        assert_eq!(
            find_all("Cây THÔNG thông", &needle("thông")),
            [(4, 9), (10, 15)]
        );
        assert_eq!(find_all("aaaa", &needle("aa")), [(0, 2), (2, 4)]);
        assert_eq!(find_all("abc", &needle("")), []);
        assert_eq!(find_all("ab", &needle("abc")), []);
    }

    #[test]
    fn search_and_step_walk_every_match() {
        // Rows: 0 file, 1 hunk, 2 "Noel noel", 3 "x", 4 hunk, 5 "NOEL", 6 "y".
        let mut v = view(&["Noel noel", "x", "NOEL", "y"]);
        v.open_find();
        if let Some(f) = v.find.as_mut() {
            f.query = "noel".into();
        }
        v.search();
        let hits = v.find.as_ref().map(|f| f.hits.clone()).unwrap_or_default();
        assert_eq!(hits, [(2, 0, 4), (2, 5, 9), (5, 0, 4)]);
        assert_eq!(v.hits_in(2), (0, &hits[..2]));
        assert_eq!(v.hits_in(5), (2, &hits[2..]));
        assert_eq!(v.hits_in(3).1, []);
        let current = |v: &VirtualDiffView| v.find.as_ref().map(|f| f.current);
        v.step(false);
        assert_eq!(current(&v), Some(2));
        v.step(true);
        assert_eq!(current(&v), Some(0));
        v.step(true);
        assert_eq!(current(&v), Some(1));
    }

    #[test]
    fn words_and_slices() {
        assert_eq!(word_bounds("nộp pool_K 16038", 6), (4, 10));
        assert_eq!(word_bounds("a | b", 2), (2, 3));
        assert_eq!(word_bounds("abc", 99), (0, 3));
        assert_eq!(word_bounds("", 0), (0, 0));
        assert_eq!(char_slice("Gậy Noel", 1, Some(3)), "ậy");
        assert_eq!(char_slice("Gậy Noel", 4, None), "Noel");
    }
}

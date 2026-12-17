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

use crate::fonts::{self, GalleyKey};
use crate::icons;
use crate::theme::AppPalette;
use crate::widgets;
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, Galley, Pos2, Rect, ScrollArea, Sense, Vec2};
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

#[derive(Debug, Clone, Copy)]
enum RowRef {
    File(u32),
    Hunk(u32, u32),
    Line(u32, u32, u32),
}

const FILE_H: f32 = 29.0;
const HUNK_H: f32 = 24.0;
const LINE_H: f32 = 13.0;
/// Galleys kept before the cache is dropped and rebuilt from what is visible.
const MAX_CACHED_GALLEYS: usize = 6_000;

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
        if self.galleys.len() >= MAX_CACHED_GALLEYS {
            self.galleys.clear();
        }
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
        if selectable && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.selection = None;
        }
        let mut area = ScrollArea::both()
            .id_salt(self.id_salt)
            .drag_to_scroll(false)
            .auto_shrink([false, false]);
        if let Some(offset) = self.forced_offset.take() {
            area = area.vertical_scroll_offset(offset);
        }

        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            area.show_viewport(ui, |ui, viewport| {
                let width = ui.available_width().max(content_w);
                let size = Vec2::new(width, self.content_height());
                let (block, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
                let range = self.row_at(viewport.min.y)..self.row_at(viewport.max.y) + 1;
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
                    } else if resp.dragged()
                        && let Some(pos) = resp.interact_pointer_pos()
                        && let Some(anchor) = self.selection.as_ref().map(|s| s.anchor)
                    {
                        self.select_range(anchor, self.row_at(pos.y - block.top()));
                        // Keep extending past the edge of the viewport.
                        let clip = ui.clip_rect();
                        if pos.y < clip.top() + LINE_H || pos.y > clip.bottom() - LINE_H {
                            ui.scroll_to_rect(Rect::from_center_size(pos, Vec2::splat(1.0)), None);
                        }
                    }
                }
                let clip = ui.clip_rect();
                let visible_right = clip.right().min(block.right());
                let painter = ui.painter().clone();
                let code_left = clip.left() + gutter;
                let code_clip = Rect::from_min_max(Pos2::new(code_left, clip.top()), clip.max);
                let code_painter = painter.with_clip_rect(code_clip);
                let line = egui::Stroke::new(1.0_f32, palette.border);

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
                            painter.rect_filled(rect, 0.0, palette.bg_panel);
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
                                code_painter.rect_filled(rect, 0.0, bg);
                            }
                            if self.is_selected(row) {
                                painter.rect_filled(rect, 0.0, palette.diff_selected_bg);
                                let mark = Rect::from_min_size(rect.min, Vec2::new(3.0, LINE_H));
                                painter.rect_filled(mark, 0.0, palette.accent);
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
                            code_painter.galley(at, galley, palette.text_primary);
                        }
                    }
                    if !matches!(self.rows[row], RowRef::File(_)) {
                        painter.vline(code_left - 0.5, rect.y_range(), line);
                    }

                    let clicked = self.header_buttons(ui, row, rect, visible_right, palette, mode);
                    if clicked.is_some() {
                        action = clicked;
                    }
                }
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

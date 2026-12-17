//! Virtualized, syntax-highlighted diff viewer.
//!
//! Cost per frame is proportional to the rows on screen, never to the size of the diff:
//! * rows are `(file, hunk, line)` indices into shared `Arc<DiffFile>`s (nothing is copied);
//! * only the rows in the viewport are touched, and each row's text is laid out once into a
//!   cached galley (line numbers, +/- marker and highlighted code in one galley);
//! * rows are painted directly; the only widgets are the buttons on hunk/file header rows.
//!
//! Syntax spans come precomputed from the worker thread (`git_core::syntax`).
//!
//! Line staging (working copy only): click a +/- line to select it, Shift+click or drag for a
//! range, Ctrl+click to toggle one line, Esc to clear. The hunk's buttons then act on the
//! selected lines only. A selection stays inside one hunk.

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

const ROW_H: f32 = 18.0;
const CODE_FONT: f32 = 12.0;
/// Galleys kept before the cache is dropped and rebuilt from what is visible.
const MAX_CACHED_GALLEYS: usize = 6_000;

pub struct VirtualDiffView {
    files: Vec<Arc<DiffFile>>,
    rows: Vec<RowRef>,
    /// Widest line in bytes (an upper bound on chars) for the horizontal scroll extent.
    max_chars: usize,
    galleys: HashMap<usize, Arc<Galley>>,
    /// Palette the cached galleys were coloured with.
    galley_key: Option<Color32>,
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
                for (li, l) in h.lines.iter().enumerate() {
                    rows.push(RowRef::Line(fi, hi, u32::try_from(li).unwrap_or(u32::MAX)));
                    max_chars = max_chars.max(l.content.len());
                }
            }
        }
        Self {
            files,
            rows,
            max_chars,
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
        let font = FontId::monospace(CODE_FONT);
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
                    let small = FontId::proportional(11.5);
                    job.append(&text, 0.0, fmt(&small, palette.text_muted));
                }
                job
            }
            RowRef::Line(fi, hi, li) => self
                .line(fi, hi, li)
                .map(|l| line_job(l, palette, &font))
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
        top: f32,
        visible_right: f32,
        palette: &AppPalette,
        mode: DiffMode,
    ) -> Option<DiffAction> {
        // Buttons from the right end of the row; `n` is the slot of the button.
        let slot = |w: f32, n: f32| {
            Rect::from_min_size(
                Pos2::new(visible_right - 6.0 - w * n, top + 1.0),
                Vec2::new(w - 5.0, ROW_H - 2.0),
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
        if self.galley_key != Some(palette.bg_panel) {
            self.galleys.clear();
            self.galley_key = Some(palette.bg_panel);
        }

        let mut action: Option<DiffAction> = None;
        let char_w = ui.fonts(|f| f.glyph_width(&FontId::monospace(CODE_FONT), '0'));
        // Two 5-digit line numbers, spaces and the +/- marker, then the code.
        let gutter_chars = 14.0;
        let content_w = (gutter_chars + self.max_chars as f32) * char_w + 24.0;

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
            area.show_rows(ui, ROW_H, self.rows.len(), |ui, range| {
                let width = ui.available_width().max(content_w);
                let height = ROW_H * range.len() as f32;
                let (block, resp) =
                    ui.allocate_exact_size(Vec2::new(width, height), Sense::click_and_drag());
                let row_at = |y: f32| {
                    let k = ((y - block.top()) / ROW_H).floor().max(0.0) as usize;
                    (range.start + k).min(range.end.saturating_sub(1))
                };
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
                        self.click_row(row_at(pos.y), modifiers);
                    } else if resp.dragged()
                        && let Some(pos) = resp.interact_pointer_pos()
                        && let Some(anchor) = self.selection.as_ref().map(|s| s.anchor)
                    {
                        self.select_range(anchor, row_at(pos.y));
                        // Keep extending past the edge of the viewport.
                        let clip = ui.clip_rect();
                        if pos.y < clip.top() + ROW_H || pos.y > clip.bottom() - ROW_H {
                            ui.scroll_to_rect(Rect::from_center_size(pos, Vec2::splat(1.0)), None);
                        }
                    }
                }
                let visible_right = ui.clip_rect().right().min(block.right());
                let painter = ui.painter().clone();

                for (k, row) in range.clone().enumerate() {
                    let top = block.top() + k as f32 * ROW_H;
                    let rect =
                        Rect::from_min_size(Pos2::new(block.left(), top), Vec2::new(width, ROW_H));
                    let bg = match self.rows[row] {
                        RowRef::File(_) => Some(palette.bg_panel),
                        RowRef::Hunk(..) => None,
                        RowRef::Line(fi, hi, li) => match self.line(fi, hi, li).map(|l| l.kind) {
                            Some(DiffLineKind::Addition) => Some(palette.diff_add_bg),
                            Some(DiffLineKind::Deletion) => Some(palette.diff_del_bg),
                            _ => None,
                        },
                    };
                    if let Some(bg) = bg {
                        painter.rect_filled(rect, 0.0, bg);
                    }
                    if self.is_selected(row) {
                        painter.rect_filled(rect, 0.0, palette.diff_selected_bg);
                        painter.rect_filled(
                            Rect::from_min_size(rect.min, Vec2::new(3.0, ROW_H)),
                            0.0,
                            palette.accent,
                        );
                    }
                    let line = egui::Stroke::new(1.0_f32, palette.border);
                    let mut left = rect.left() + 4.0;
                    match self.rows[row] {
                        RowRef::File(fi) => {
                            if let Some(kind) = self.file(fi).map(|f| f.kind) {
                                let at = Pos2::new(rect.left() + 12.0, rect.center().y);
                                let color = palette.change_badge_color(kind);
                                icons::paint_change(&painter, at, kind, color);
                            }
                            left += 18.0;
                            painter.hline(rect.x_range(), rect.bottom() - 0.5, line);
                        }
                        RowRef::Hunk(..) => {
                            painter.hline(rect.x_range(), rect.top() + 0.5, line);
                            left += char_w * 12.0;
                        }
                        RowRef::Line(..) => {}
                    }
                    let galley = self.row_galley(ui, row, palette);
                    let text_pos = Pos2::new(left, top + (ROW_H - galley.size().y) * 0.5);
                    painter.galley(text_pos, galley, palette.text_primary);

                    let clicked = self.header_buttons(ui, row, top, visible_right, palette, mode);
                    if clicked.is_some() {
                        action = clicked;
                    }
                }

                if resp.secondary_clicked()
                    && let Some(pos) = resp.interact_pointer_pos()
                {
                    self.menu_row = Some(row_at(pos.y));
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
    let small = FontId::proportional(11.5);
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

fn line_job(line: &DiffLine, palette: &AppPalette, font: &FontId) -> LayoutJob {
    let mut job = LayoutJob::default();
    let num = |n: Option<u32>| n.map_or_else(|| "     ".to_string(), |n| format!("{n:>5}"));
    job.append(
        &format!("{} {} ", num(line.old_lineno), num(line.new_lineno)),
        0.0,
        fmt(font, palette.text_muted),
    );
    let (marker, marker_color) = match line.kind {
        DiffLineKind::Addition => ("+ ", palette.diff_add_fg),
        DiffLineKind::Deletion => ("- ", palette.diff_del_fg),
        DiffLineKind::Context | DiffLineKind::Header | DiffLineKind::BinaryOrMeta => {
            ("  ", palette.text_muted)
        }
    };
    job.append(marker, 0.0, fmt(font, marker_color));

    let base = if line.kind == DiffLineKind::BinaryOrMeta {
        palette.text_muted
    } else {
        palette.text_primary
    };
    append_code(&mut job, &line.content, &line.spans, palette, font, base);
    job
}

/// Appends `text`, coloured by its syntax spans and with `base` elsewhere.
pub fn append_code(
    job: &mut LayoutJob,
    text: &str,
    spans: &[SyntaxSpan],
    palette: &AppPalette,
    font: &FontId,
    base: Color32,
) {
    let mut pos = 0usize;
    for span in spans {
        let (start, end) = (span.start as usize, span.end as usize);
        let (Some(before), Some(token)) = (text.get(pos..start), text.get(start..end)) else {
            continue;
        };
        if !before.is_empty() {
            job.append(before, 0.0, fmt(font, base));
        }
        job.append(token, 0.0, fmt(font, syntax_color(palette, span.kind)));
        pos = end;
    }
    if let Some(rest) = text.get(pos..)
        && !rest.is_empty()
    {
        job.append(rest, 0.0, fmt(font, base));
    }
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

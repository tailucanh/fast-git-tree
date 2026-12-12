//! Virtualized, syntax-highlighted diff viewer.
//!
//! Cost per frame is proportional to the rows on screen, never to the size of the diff:
//! * rows are `(file, hunk, line)` indices into shared `Arc<DiffFile>`s (nothing is copied);
//! * only the rows in the viewport are touched, and each row's text is laid out once into a
//!   cached galley (line numbers, +/- marker and highlighted code in one galley);
//! * rows are painted directly; the only widgets are the buttons on hunk/file header rows.
//!
//! Syntax spans come precomputed from the worker thread (`git_core::syntax`).

use crate::theme::AppPalette;
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, Galley, Pos2, Rect, ScrollArea, Sense, Vec2};
use git_core::{DiffFile, DiffLine, DiffLineKind, SyntaxKind};
use std::collections::HashMap;
use std::sync::Arc;

/// A button on a header row was clicked.
#[derive(Debug, Clone)]
pub enum DiffAction {
    /// Stage the hunk; carries its patch.
    Stage(String),
    Unstage(String),
    Discard(String),
    /// Load the hunks of `files[idx]`, left out by the commit diff's line budget.
    LoadFile(usize),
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
    /// Benchmark mode: scroll here on the next frame.
    pub forced_offset: Option<f32>,
    id_salt: &'static str,
}

impl VirtualDiffView {
    pub fn empty(id_salt: &'static str) -> Self {
        Self::new(Vec::new(), None, id_salt)
    }

    /// A view of `files`, or only of `files[only]`.
    pub fn new(files: Vec<Arc<DiffFile>>, only: Option<usize>, id_salt: &'static str) -> Self {
        let mut rows = Vec::new();
        let mut max_chars = 0usize;
        for (fi, f) in files.iter().enumerate() {
            if only.is_some_and(|o| o != fi) {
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
                    job.append(&h.header, 6.0, fmt(&font, palette.diff_hunk_fg));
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
        staged_mode: Option<bool>,
    ) -> Option<DiffAction> {
        let slot = |w: f32, n: f32| {
            Rect::from_min_size(
                Pos2::new(visible_right - 8.0 - w * n, top + 1.0),
                Vec2::new(w - 4.0, ROW_H - 2.0),
            )
        };
        let mut button =
            |rect: Rect, text: &str| ui.put(rect, egui::Button::new(text).small()).clicked();
        match self.rows[row] {
            RowRef::File(fi) => {
                let omitted = self.file(fi).is_some_and(|f| f.omitted);
                (omitted && button(slot(90.0, 1.0), "Load diff"))
                    .then_some(DiffAction::LoadFile(fi as usize))
            }
            RowRef::Hunk(fi, hi) => {
                let is_staged = staged_mode?;
                let patch = &self.file(fi)?.hunks.get(hi as usize)?.raw_patch;
                if patch.is_empty() {
                    return None;
                }
                if is_staged {
                    button(slot(100.0, 1.0), "Unstage Hunk")
                        .then(|| DiffAction::Unstage(patch.clone()))
                } else {
                    let stage = button(slot(90.0, 1.0), "Stage Hunk");
                    let discard = button(slot(90.0, 2.0), "Discard Hunk");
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
        staged_mode: Option<bool>,
    ) -> Option<DiffAction> {
        if self.rows.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(
                    egui::RichText::new("Select a file or commit to inspect diff")
                        .color(palette.text_muted),
                );
            });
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

        let mut area = ScrollArea::both()
            .id_salt(self.id_salt)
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
                    ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
                let visible_right = ui.clip_rect().right().min(block.right());
                let painter = ui.painter().clone();

                for (k, row) in range.clone().enumerate() {
                    let top = block.top() + k as f32 * ROW_H;
                    let rect =
                        Rect::from_min_size(Pos2::new(block.left(), top), Vec2::new(width, ROW_H));
                    let bg = match self.rows[row] {
                        RowRef::File(_) => Some(palette.bg_card),
                        RowRef::Hunk(..) => Some(palette.diff_hunk_bg),
                        RowRef::Line(fi, hi, li) => match self.line(fi, hi, li).map(|l| l.kind) {
                            Some(DiffLineKind::Addition) => Some(palette.diff_add_bg),
                            Some(DiffLineKind::Deletion) => Some(palette.diff_del_bg),
                            _ => None,
                        },
                    };
                    if let Some(bg) = bg {
                        painter.rect_filled(rect, 0.0, bg);
                    }
                    let galley = self.row_galley(ui, row, palette);
                    let text_pos =
                        Pos2::new(rect.left() + 4.0, top + (ROW_H - galley.size().y) * 0.5);
                    painter.galley(text_pos, galley, palette.text_primary);

                    if let Some(a) = self.header_buttons(ui, row, top, visible_right, staged_mode) {
                        action = Some(a);
                    }
                }

                if resp.secondary_clicked()
                    && let Some(pos) = resp.interact_pointer_pos()
                {
                    let k = ((pos.y - block.top()) / ROW_H).floor().max(0.0) as usize;
                    self.menu_row = Some(range.start + k);
                }
                resp.context_menu(|ui| {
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
    let font = FontId::proportional(13.0);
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
    let text = line.content.as_str();
    let mut pos = 0usize;
    for span in &line.spans {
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
    job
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

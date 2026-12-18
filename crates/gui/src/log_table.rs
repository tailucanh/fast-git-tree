//! The commit table (Graph | Description | Date | Author | Commit), virtualized and painted
//! directly. Used by the History and Search views and by the Merge dialog.

use crate::fonts;
use crate::graph_painter::{NodeStyle, graph_column_width, paint_graph_row};
use crate::icons::{self, Icon};
use crate::theme::AppPalette;
use crate::widgets::{double_clicked, elided, text_at};
use chrono::{DateTime, Local};
use egui::{Align2, Color32, FontId, Pos2, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2};
use git_core::{CommitEntry, GraphRow, RefKind, RefLabel};

pub const ROW_H: f32 = 19.0;
const HEADER_H: f32 = 20.0;
const FONT: f32 = 12.0;

/// Column widths; the description takes what is left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LogColumns {
    /// `None`: as wide as the graph needs.
    pub graph: Option<f32>,
    pub date: f32,
    pub author: f32,
    pub commit: f32,
}

impl Default for LogColumns {
    fn default() -> Self {
        Self {
            graph: None,
            date: 122.0,
            author: 150.0,
            commit: 64.0,
        }
    }
}

/// What is selected in the history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogSel {
    Worktree,
    Commit(String),
    /// A stash, shown like a commit: its object id.
    Stash(String),
}

impl LogSel {
    /// Object to diff, if any.
    pub fn oid(&self) -> Option<&str> {
        match self {
            Self::Worktree => None,
            Self::Commit(oid) | Self::Stash(oid) => Some(oid),
        }
    }
}

pub enum LogEvent {
    Select(LogSel),
    /// Double click.
    Activate(String),
    /// The end of the list is on screen.
    ReachedEnd,
}

pub struct LogOptions<'a> {
    pub id: &'a str,
    /// Draw the graph column (off when the rows are a filtered selection).
    pub graph: bool,
    /// Row of the uncommitted changes.
    pub worktree: Option<&'a GraphRow>,
    pub head_oid: Option<&'a str>,
    pub selected: Option<&'a LogSel>,
    pub show_branches: bool,
    pub show_tags: bool,
    /// Row to bring to the middle of the table.
    pub scroll_to: Option<usize>,
    /// Row to keep in view, scrolling as little as possible (arrow keys).
    pub keep_visible: Option<usize>,
}

/// Left edges of the columns after the graph, for a table spanning `left..right`.
struct Edges {
    desc: f32,
    date: f32,
    author: f32,
    commit: f32,
    right: f32,
}

fn edges(cols: &LogColumns, graph_w: f32, left: f32, right: f32) -> Edges {
    let commit = right - cols.commit;
    let author = commit - cols.author;
    let date = author - cols.date;
    let desc = left + graph_w;
    Edges {
        desc,
        // On a narrow pane the description keeps some room and covers the other columns.
        date: date.max(desc + 80.0),
        author: author.max(desc + 80.0),
        commit: commit.max(desc + 80.0),
        right,
    }
}

pub fn show(
    ui: &mut Ui,
    p: &AppPalette,
    cols: &mut LogColumns,
    commits: &[&CommitEntry],
    o: &LogOptions<'_>,
    menu: &mut dyn FnMut(&mut Ui, &CommitEntry),
) -> Option<LogEvent> {
    let mut event = None;
    let graph_w = if o.graph {
        cols.graph.unwrap_or_else(|| {
            let lanes = commits.iter().map(|c| c.graph.max_lanes).max().unwrap_or(1);
            graph_column_width(lanes).max(64.0)
        })
    } else {
        0.0
    };
    header(ui, p, cols, graph_w, o);

    let extra = usize::from(o.worktree.is_some());
    let total = commits.len() + extra;
    ui.painter()
        .rect_filled(ui.available_rect_before_wrap(), 0.0, p.bg_card);
    let mut area = ScrollArea::vertical()
        .id_salt(o.id)
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible);
    if let Some(row) = o.scroll_to {
        let middle = row as f32 * ROW_H - ui.available_height() * 0.5;
        area = area.vertical_scroll_offset(middle.max(0.0));
    }
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        crate::widgets::scroll(ui, |ui, plain| {
            area.show_rows(ui, ROW_H, total, |ui, range| {
                plain.apply(ui);
                if range.end == total && total > 0 {
                    event = Some(LogEvent::ReachedEnd);
                }
                if let Some(row) = o.keep_visible {
                    let y = ui.max_rect().top() + (row as f32 - range.start as f32) * ROW_H;
                    let size = Vec2::new(1.0, ROW_H);
                    let target = Rect::from_min_size(Pos2::new(ui.max_rect().left(), y), size);
                    ui.scroll_to_rect(target, None);
                }
                // Rows share one clip rectangle so that egui draws them all at once; the graph,
                // clipped to its column, follows in one go after them.
                let mut graph = Vec::new();
                for idx in range {
                    let (rect, resp) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), ROW_H),
                        Sense::click(),
                    );
                    let e = edges(cols, graph_w, rect.left(), rect.right());
                    let commit = idx.checked_sub(extra).and_then(|i| commits.get(i)).copied();
                    let sel = match commit {
                        Some(c) => LogSel::Commit(c.oid.clone()),
                        None => LogSel::Worktree,
                    };
                    let is_sel = o.selected == Some(&sel);
                    if is_sel {
                        ui.painter().rect_filled(rect, 0.0, p.bg_strong);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 0.0, p.bg_hover);
                    }
                    let graph_rect =
                        Rect::from_min_max(rect.min, Pos2::new(e.desc - 2.0, rect.bottom()));
                    match (commit, o.worktree) {
                        (Some(c), _) => {
                            let is_head = o.head_oid == Some(c.oid.as_str());
                            if o.graph {
                                let style = if is_head {
                                    NodeStyle::Head
                                } else if c.parents.len() > 1 {
                                    NodeStyle::Merge
                                } else {
                                    NodeStyle::Plain
                                };
                                graph.push((graph_rect, &c.graph, style));
                            }
                            commit_row(ui, p, rect, &e, c, is_head, is_sel, o);
                            resp.context_menu(|ui| menu(ui, c));
                            if double_clicked(&resp) {
                                event = Some(LogEvent::Activate(c.oid.clone()));
                            }
                        }
                        (None, Some(row)) => {
                            if o.graph {
                                let style = NodeStyle::Worktree;
                                graph.push((graph_rect, row, style));
                            }
                            let y = rect.center().y;
                            let color = if is_sel { p.strong_fg } else { p.text_primary };
                            let font = fonts::bold(FONT);
                            let w = e.date - e.desc - 10.0;
                            let painter = ui.painter().clone();
                            let text = "Uncommitted changes";
                            text_at(
                                ui,
                                &painter,
                                Pos2::new(e.desc + 6.0, y),
                                text,
                                font,
                                color,
                                w,
                            );
                            let now = Local::now().format("%-d %b %Y %H:%M").to_string();
                            for (x, text) in
                                [(e.date, now.as_str()), (e.author, "*"), (e.commit, "*")]
                            {
                                let font = FontId::proportional(FONT);
                                text_at(
                                    ui,
                                    &painter,
                                    Pos2::new(x + 6.0, y),
                                    text,
                                    font,
                                    color,
                                    400.0,
                                );
                            }
                        }
                        (None, None) => {}
                    }
                    // Right-click selects the row its menu acts on.
                    if (resp.clicked() || resp.secondary_clicked()) && !is_sel {
                        event = Some(LogEvent::Select(sel));
                    }
                }
                if let Some(&(first, ..)) = graph.first() {
                    let clip = ui.clip_rect();
                    let column = Rect::from_x_y_ranges(first.x_range(), clip.y_range());
                    let painter = ui.painter().with_clip_rect(column.intersect(clip));
                    for (rect, row, style) in graph {
                        paint_graph_row(&painter, rect, row, style, p);
                    }
                }
            })
        });
    });
    event
}

fn header(ui: &mut Ui, p: &AppPalette, cols: &mut LogColumns, graph_w: f32, o: &LogOptions<'_>) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), HEADER_H), Sense::hover());
    let scroll = &ui.spacing().scroll;
    let bar = scroll.bar_width + scroll.bar_inner_margin + scroll.bar_outer_margin;
    let e = edges(cols, graph_w, rect.left(), rect.right() - bar);
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, p.bg_card);
    let line = Stroke::new(1.0_f32, p.border);
    painter.hline(rect.x_range(), rect.bottom() - 0.5, line);
    let title = |x0: f32, x1: f32, text: &str| {
        painter.text(
            Pos2::new((x0 + x1) * 0.5, rect.center().y),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(FONT),
            p.text_muted,
        );
    };
    if o.graph {
        title(rect.left(), e.desc, "Graph");
    }
    title(e.desc, e.date, "Description");
    title(e.date, e.author, "Date");
    title(e.author, e.commit, "Author");
    title(e.commit, e.right, "Commit");

    // Dragging an edge resizes the column on its right (the graph: on its left).
    for (k, x) in [e.desc, e.date, e.author, e.commit].into_iter().enumerate() {
        if k == 0 && !o.graph {
            continue;
        }
        painter.vline(x, rect.y_range(), line);
        let hit = Rect::from_center_size(Pos2::new(x, rect.center().y), Vec2::new(8.0, HEADER_H));
        let resp = ui
            .interact(
                hit,
                ui.id().with((o.id, "edge", k)),
                Sense::click_and_drag(),
            )
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        let dx = resp.drag_delta().x;
        if dx != 0.0 {
            match k {
                0 => cols.graph = Some((graph_w + dx).clamp(30.0, 600.0)),
                1 => cols.date = (cols.date - dx).clamp(40.0, 400.0),
                2 => {
                    cols.date = (cols.date + dx).clamp(40.0, 400.0);
                    cols.author = (cols.author - dx).clamp(40.0, 500.0);
                }
                _ => {
                    cols.author = (cols.author + dx).clamp(40.0, 500.0);
                    cols.commit = (cols.commit - dx).clamp(40.0, 300.0);
                }
            }
        }
        if k == 0 && resp.double_clicked() {
            cols.graph = None;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn commit_row(
    ui: &mut Ui,
    p: &AppPalette,
    rect: Rect,
    e: &Edges,
    c: &CommitEntry,
    is_head: bool,
    is_sel: bool,
    o: &LogOptions<'_>,
) {
    let y = rect.center().y;
    let font = if is_head {
        fonts::bold(FONT)
    } else {
        FontId::proportional(FONT)
    };
    let color = if is_sel { p.strong_fg } else { p.text_primary };
    let painter = ui.painter();
    let mut x = e.desc + 6.0;
    if is_head {
        let ring = Pos2::new(x + 4.0, y);
        painter.circle(ring, 3.5, p.bg_card, Stroke::new(1.8_f32, color));
        x += 14.0;
    }
    let shown: Vec<&RefLabel> = c
        .refs
        .iter()
        .filter(|r| match r.kind {
            RefKind::Tag => o.show_tags,
            RefKind::LocalBranch | RefKind::RemoteBranch => {
                o.show_branches && !r.name.ends_with("/HEAD")
            }
        })
        .collect();
    // Labels may use half of the description; the rest is behind a "…" label.
    let limit = e.desc + (e.date - e.desc) * 0.5;
    for (k, r) in shown.iter().enumerate() {
        let (icon, bg) = match r.kind {
            RefKind::Tag => (Icon::Tag, p.tag_bg),
            RefKind::LocalBranch | RefKind::RemoteBranch => (Icon::Branch, p.branch_local_bg),
        };
        let g = elided(ui, &r.name, fonts::label(), p.strong_fg, 220.0);
        let w = 18.0 + g.size().x + 10.0;
        if x + w > limit && k > 0 {
            let more = Rect::from_center_size(Pos2::new(x + 9.0, y), Vec2::new(18.0, 13.0));
            painter.rect_filled(more, 2.0, p.branch_local_bg);
            let white = Color32::WHITE;
            painter.text(
                more.center(),
                Align2::CENTER_CENTER,
                "…",
                fonts::bold(11.0),
                white,
            );
            let rest: Vec<&str> = shown[k..].iter().map(|r| r.name.as_str()).collect();
            ui.interact(more, ui.id().with(("refs", &c.oid)), Sense::hover())
                .on_hover_text(rest.join("\n"));
            x = more.right() + 6.0;
            break;
        }
        let chip = Rect::from_min_size(Pos2::new(x, y - 7.5), Vec2::new(w, 15.0));
        painter.rect(
            chip,
            2.0,
            p.bg_card,
            Stroke::new(1.0_f32, bg),
            StrokeKind::Inside,
        );
        let cap = Rect::from_min_size(chip.min, Vec2::new(16.0, 15.0));
        painter.rect_filled(cap, 2.0, bg);
        icons::paint(painter, cap.shrink(2.5), icon, Color32::WHITE);
        painter.galley(Pos2::new(x + 21.0, y - g.size().y * 0.5), g, p.strong_fg);
        x = chip.right() + 6.0;
    }
    let cell = |x0: f32, x1: f32, text: &str| {
        let at = Pos2::new(x0 + 6.0, y);
        text_at(ui, painter, at, text, font.clone(), color, x1 - x0 - 10.0);
    };
    cell(x - 6.0, e.date, &c.summary);
    cell(e.date, e.author, &short_date(c.timestamp));
    cell(
        e.author,
        e.commit,
        &format!("{} <{}>", c.author_name, c.author_email),
    );
    cell(e.commit, e.right, &c.short_oid);
}

fn local_time(secs: i64) -> Option<DateTime<Local>> {
    DateTime::from_timestamp(secs, 0).map(|d| d.with_timezone(&Local))
}

/// "12 Dec 2026 23:49"
pub fn short_date(secs: i64) -> String {
    local_time(secs)
        .map(|d| d.format("%-d %b %Y %H:%M").to_string())
        .unwrap_or_default()
}

/// "Saturday, December 12, 2026 11:49:25 PM"
pub fn long_date(secs: i64) -> String {
    local_time(secs)
        .map(|d| d.format("%A, %B %-d, %Y %-I:%M:%S %p").to_string())
        .unwrap_or_default()
}

/// Commit whose id starts with `text`, or that carries a ref of that name.
pub fn find_commit(commits: &[CommitEntry], text: &str) -> Option<usize> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let lower = text.to_lowercase();
    commits
        .iter()
        .position(|c| c.refs.iter().any(|r| r.name == text))
        .or_else(|| {
            (lower.len() >= 4)
                .then(|| commits.iter().position(|c| c.oid.starts_with(&lower)))
                .flatten()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(oid: &str, refs: &[&str]) -> CommitEntry {
        CommitEntry {
            oid: oid.to_string(),
            short_oid: oid.chars().take(7).collect(),
            parents: Vec::new(),
            summary: String::new(),
            message: String::new(),
            author_name: String::new(),
            author_email: String::new(),
            committer_name: String::new(),
            timestamp: 0,
            refs: refs
                .iter()
                .map(|n| RefLabel {
                    name: (*n).to_string(),
                    full_name: format!("refs/heads/{n}"),
                    kind: RefKind::LocalBranch,
                    target_oid: oid.to_string(),
                    is_head: false,
                    upstream: None,
                    ahead: 0,
                    behind: 0,
                })
                .collect(),
            graph: GraphRow::default(),
        }
    }

    #[test]
    fn jump_finds_refs_before_ids_and_needs_four_digits() {
        let commits = [commit("abcd1234", &[]), commit("ffff0000", &["abcd"])];
        assert_eq!(find_commit(&commits, "abcd"), Some(1), "a ref named abcd");
        assert_eq!(find_commit(&commits, "ABCD1"), Some(0));
        assert_eq!(find_commit(&commits, "fff"), None);
        assert_eq!(find_commit(&commits, " "), None);
    }

    #[test]
    fn columns_never_cross_on_a_narrow_table() {
        let e = edges(&LogColumns::default(), 64.0, 0.0, 100.0);
        assert!(e.desc < e.date && e.date <= e.author && e.author <= e.commit);
    }
}

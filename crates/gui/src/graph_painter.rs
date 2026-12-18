//! Paints one commit-graph row. Only rows inside the scroll viewport are painted, so cost is
//! proportional to what is on screen, never to the length of history.

use crate::theme::AppPalette;
use egui::epaint::CubicBezierShape;
use egui::{Color32, Painter, Pos2, Rect, Stroke};
use git_core::GraphRow;

const LANE_WIDTH: f32 = 12.0;
const LEFT_PAD: f32 = 12.0;
const LINE_WIDTH: f32 = 2.0;
const MAX_GRAPH_WIDTH: f32 = 260.0;

/// Width of the graph column for `max_lanes` lanes (clamped so a wide history cannot eat the log).
pub fn graph_column_width(max_lanes: usize) -> f32 {
    (LEFT_PAD * 2.0 + (max_lanes.max(1) as f32) * LANE_WIDTH).clamp(36.0, MAX_GRAPH_WIDTH)
}

fn link(painter: &Painter, from: Pos2, to: Pos2, color: Color32) {
    let stroke = Stroke::new(LINE_WIDTH, color);
    if (from.x - to.x).abs() < f32::EPSILON {
        painter.line_segment([from, to], stroke);
    } else {
        let mid_y = (from.y + to.y) * 0.5;
        painter.add(CubicBezierShape::from_points_stroke(
            [from, Pos2::new(from.x, mid_y), Pos2::new(to.x, mid_y), to],
            false,
            Color32::TRANSPARENT,
            stroke,
        ));
    }
}

/// How the dot of a row is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeStyle {
    Plain,
    Merge,
    /// The checked-out commit: a ring.
    Head,
    /// The uncommitted changes: a grey ring.
    Worktree,
}

/// Paints the lanes and node of one commit row into `rect` (the graph cell of that row).
/// `painter` must clip to the graph column: lanes past its width are cut there.
///
/// Row contract (from `git_core::graph::compute_graph_layout`): lanes never move between rows,
/// so the bottom of row N (`edges_down` + `pass_through_lanes`) meets the top of row N+1
/// (`incoming_lanes` + `pass_through_lanes`) at the same x.
pub fn paint_graph_row(
    painter: &Painter,
    rect: Rect,
    row: &GraphRow,
    style: NodeStyle,
    palette: &AppPalette,
) {
    let top = rect.top();
    let bottom = rect.bottom();
    let cy = rect.center().y;
    let lane_x = |lane: usize| rect.left() + LEFT_PAD + (lane as f32) * LANE_WIDTH;

    for &(lane, color_idx) in &row.pass_through_lanes {
        let x = lane_x(lane);
        painter.line_segment(
            [Pos2::new(x, top), Pos2::new(x, bottom)],
            Stroke::new(LINE_WIDTH, palette.lane_color(color_idx)),
        );
    }

    let node = Pos2::new(lane_x(row.lane), cy);

    // Lanes that end in this commit (its children). None for a branch tip: no stub above it.
    for &(lane, color_idx) in &row.incoming_lanes {
        link(
            painter,
            Pos2::new(lane_x(lane), top),
            node,
            palette.lane_color(color_idx),
        );
    }

    for edge in &row.edges_down {
        link(
            painter,
            Pos2::new(lane_x(edge.from_lane), cy),
            Pos2::new(lane_x(edge.to_lane), bottom),
            if style == NodeStyle::Worktree {
                palette.text_muted
            } else {
                palette.lane_color(edge.color_idx)
            },
        );
    }

    let color = palette.lane_color(row.color_idx);
    match style {
        NodeStyle::Plain => {
            painter.circle_filled(node, 3.8, color);
        }
        NodeStyle::Merge => {
            painter.circle_filled(node, 4.4, color);
            painter.circle_filled(node, 1.6, palette.bg_card);
        }
        NodeStyle::Head => {
            painter.circle(node, 4.2, palette.bg_card, Stroke::new(2.0_f32, color));
        }
        NodeStyle::Worktree => {
            let ring = Stroke::new(2.0_f32, palette.text_muted);
            painter.circle(node, 4.0, palette.bg_card, ring);
        }
    }
}

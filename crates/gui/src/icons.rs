//! Line icons drawn with the painter on a 20×20 grid: no icon font, no bitmap, sharp at any
//! scale and tinted by the theme. All shapes are this project's own.

use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2};
use git_core::FileChangeKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Commit,
    Pull,
    Push,
    Fetch,
    Branch,
    Merge,
    Stash,
    Discard,
    Tag,
    Flow,
    Remote,
    Terminal,
    Explorer,
    Settings,
    Workspace,
    Cloud,
    Submodule,
    Search,
    Clock,
    Tree,
    List,
}

/// Maps grid coordinates (0–20) into a square centred in the target rect.
struct Pen<'a> {
    painter: &'a Painter,
    origin: Pos2,
    scale: f32,
    stroke: Stroke,
}

impl Pen<'_> {
    fn at(&self, x: f32, y: f32) -> Pos2 {
        self.origin + Vec2::new(x, y) * self.scale
    }

    fn line(&self, points: &[(f32, f32)]) {
        let pts = points.iter().map(|&(x, y)| self.at(x, y)).collect();
        self.painter.add(Shape::line(pts, self.stroke));
    }

    fn closed(&self, points: &[(f32, f32)]) {
        let pts = points.iter().map(|&(x, y)| self.at(x, y)).collect();
        self.painter.add(Shape::closed_line(pts, self.stroke));
    }

    fn circle(&self, x: f32, y: f32, r: f32) {
        self.painter
            .circle_stroke(self.at(x, y), r * self.scale, self.stroke);
    }

    fn dot(&self, x: f32, y: f32, r: f32, color: Color32) {
        self.painter
            .circle_filled(self.at(x, y), r * self.scale, color);
    }

    fn rect(&self, x0: f32, y0: f32, x1: f32, y1: f32) {
        self.painter.rect_stroke(
            Rect::from_min_max(self.at(x0, y0), self.at(x1, y1)),
            1.0,
            self.stroke,
            StrokeKind::Middle,
        );
    }

    /// Arc from `a0` to `a1` degrees, clockwise from 3 o'clock.
    fn arc(&self, x: f32, y: f32, r: f32, a0: f32, a1: f32) {
        let n = 20;
        let pts = (0..=n)
            .map(|i| {
                let a = (a0 + (a1 - a0) * i as f32 / n as f32).to_radians();
                self.at(x + r * a.cos(), y + r * a.sin())
            })
            .collect();
        self.painter.add(Shape::line(pts, self.stroke));
    }
}

pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let side = rect.width().min(rect.height());
    let pen = Pen {
        painter,
        origin: rect.center() - Vec2::splat(side * 0.5),
        scale: side / 20.0,
        stroke: Stroke::new((side / 16.0).max(1.0), color),
    };
    match icon {
        Icon::Commit => {
            pen.circle(10.0, 10.0, 8.5);
            pen.line(&[(6.5, 10.0), (13.5, 10.0)]);
            pen.line(&[(10.0, 6.5), (10.0, 13.5)]);
        }
        Icon::Pull | Icon::Push => {
            pen.circle(10.0, 10.0, 8.5);
            let (tip, tail) = if icon == Icon::Pull {
                (14.0, 6.0)
            } else {
                (6.0, 14.0)
            };
            let wing = if icon == Icon::Pull { -3.0 } else { 3.0 };
            pen.line(&[(10.0, tail), (10.0, tip)]);
            pen.line(&[(7.0, tip + wing), (10.0, tip), (13.0, tip + wing)]);
        }
        Icon::Fetch => {
            for k in 0..8 {
                let a = k as f32 * 45.0;
                pen.arc(10.0, 10.0, 8.5, a + 6.0, a + 36.0);
            }
            pen.line(&[(10.0, 6.0), (10.0, 14.0)]);
            pen.line(&[(7.0, 11.0), (10.0, 14.0), (13.0, 11.0)]);
        }
        Icon::Branch => {
            pen.circle(6.0, 3.5, 2.0);
            pen.circle(6.0, 16.5, 2.0);
            pen.circle(15.0, 6.5, 2.0);
            pen.line(&[(6.0, 5.5), (6.0, 14.5)]);
            pen.line(&[(15.0, 8.5), (14.2, 11.0), (12.0, 12.2), (6.0, 13.2)]);
        }
        Icon::Merge => {
            pen.circle(5.0, 3.5, 2.0);
            pen.circle(5.0, 16.5, 2.0);
            pen.circle(15.0, 16.5, 2.0);
            pen.line(&[(5.0, 5.5), (5.0, 14.5)]);
            pen.line(&[(5.0, 5.5), (6.5, 8.5), (12.5, 10.5), (15.0, 14.5)]);
        }
        Icon::Stash => {
            pen.rect(2.0, 4.0, 18.0, 17.0);
            pen.line(&[(2.0, 8.0), (18.0, 8.0)]);
            pen.line(&[(7.5, 11.0), (7.5, 13.0), (12.5, 13.0), (12.5, 11.0)]);
        }
        Icon::Discard => {
            pen.arc(10.0, 10.5, 7.5, -20.0, -320.0);
            pen.line(&[(17.2, 3.5), (17.0, 8.0), (12.6, 7.6)]);
        }
        Icon::Tag => {
            pen.closed(&[
                (2.0, 2.0),
                (10.0, 2.0),
                (18.0, 10.5),
                (10.5, 18.0),
                (2.0, 9.5),
            ]);
            pen.circle(6.2, 6.2, 1.4);
        }
        Icon::Flow => {
            pen.circle(4.0, 16.0, 2.0);
            pen.circle(16.0, 4.0, 2.0);
            pen.circle(16.0, 16.0, 2.0);
            pen.line(&[(4.0, 14.0), (4.0, 7.0), (7.0, 4.0), (14.0, 4.0)]);
            pen.line(&[(6.0, 16.0), (14.0, 16.0)]);
            pen.line(&[(16.0, 6.0), (16.0, 14.0)]);
        }
        Icon::Remote => {
            pen.circle(10.0, 10.0, 8.5);
            pen.line(&[(1.5, 10.0), (18.5, 10.0)]);
            pen.line(&[(10.0, 1.5), (6.8, 5.5), (6.8, 14.5), (10.0, 18.5)]);
            pen.line(&[(10.0, 1.5), (13.2, 5.5), (13.2, 14.5), (10.0, 18.5)]);
        }
        Icon::Terminal => {
            pen.rect(1.5, 3.0, 18.5, 17.0);
            pen.line(&[(5.0, 7.0), (8.5, 10.0), (5.0, 13.0)]);
            pen.line(&[(10.0, 13.5), (15.0, 13.5)]);
        }
        Icon::Explorer => {
            pen.line(&[(2.0, 16.5), (2.0, 4.0), (7.5, 4.0), (9.5, 6.5), (18.0, 6.5)]);
            pen.closed(&[(2.0, 16.5), (4.5, 9.5), (19.0, 9.5), (17.0, 16.5)]);
        }
        Icon::Settings => {
            pen.circle(10.0, 10.0, 2.8);
            pen.circle(10.0, 10.0, 6.3);
            for k in 0..8 {
                let a = (k as f32 * 45.0).to_radians();
                let (s, c) = a.sin_cos();
                pen.line(&[
                    (10.0 + 6.3 * c, 10.0 + 6.3 * s),
                    (10.0 + 8.8 * c, 10.0 + 8.8 * s),
                ]);
            }
        }
        Icon::Workspace => {
            pen.rect(1.5, 3.0, 18.5, 14.0);
            pen.line(&[(10.0, 14.0), (10.0, 17.0)]);
            pen.line(&[(5.5, 17.0), (14.5, 17.0)]);
        }
        Icon::Cloud => {
            pen.line(&[(5.0, 15.5), (15.5, 15.5)]);
            pen.arc(5.2, 12.0, 3.5, 90.0, 270.0);
            pen.arc(10.0, 8.8, 4.6, 185.0, 340.0);
            pen.arc(15.2, 11.6, 3.9, -80.0, 90.0);
        }
        Icon::Submodule => {
            pen.line(&[(2.0, 15.5), (2.0, 3.5), (7.0, 3.5), (9.0, 6.0), (17.0, 6.0)]);
            pen.line(&[(17.0, 6.0), (17.0, 8.5)]);
            pen.line(&[(2.0, 15.5), (8.0, 15.5)]);
            pen.rect(10.5, 10.5, 18.0, 17.0);
        }
        Icon::Search => {
            pen.circle(8.5, 8.5, 5.5);
            pen.line(&[(12.6, 12.6), (18.0, 18.0)]);
        }
        Icon::Clock => {
            pen.circle(10.0, 10.0, 8.0);
            pen.line(&[(10.0, 5.0), (10.0, 10.0), (13.5, 11.5)]);
        }
        Icon::Tree => {
            pen.line(&[(3.0, 4.0), (9.0, 4.0)]);
            pen.line(&[(7.0, 9.0), (14.0, 9.0)]);
            pen.line(&[(11.0, 14.0), (18.0, 14.0)]);
        }
        Icon::List => {
            for y in [4.5, 10.0, 15.5] {
                pen.dot(3.0, y, 1.1, color);
                pen.line(&[(6.5, y), (18.0, y)]);
            }
        }
    }
}

/// Coloured square with a sign for the kind of change, 14 points wide.
pub fn paint_change(painter: &Painter, center: Pos2, kind: FileChangeKind, color: Color32) {
    let rect = Rect::from_center_size(center, Vec2::splat(14.0));
    painter.rect_filled(rect, 3.0, color);
    let pen = Pen {
        painter,
        origin: rect.min,
        scale: 14.0 / 20.0,
        stroke: Stroke::new(1.6_f32, Color32::WHITE),
    };
    match kind {
        FileChangeKind::Added => {
            pen.line(&[(5.0, 10.0), (15.0, 10.0)]);
            pen.line(&[(10.0, 5.0), (10.0, 15.0)]);
        }
        FileChangeKind::Modified | FileChangeKind::TypeChange => {
            pen.line(&[(6.0, 14.0), (14.0, 6.0)]);
            pen.dot(5.6, 14.4, 1.3, Color32::WHITE);
        }
        FileChangeKind::Deleted => pen.line(&[(5.0, 10.0), (15.0, 10.0)]),
        FileChangeKind::Renamed | FileChangeKind::Copied => {
            pen.line(&[(4.5, 10.0), (15.0, 10.0)]);
            pen.line(&[(11.0, 6.0), (15.0, 10.0), (11.0, 14.0)]);
        }
        FileChangeKind::Conflicted => {
            pen.line(&[(10.0, 4.5), (10.0, 11.5)]);
            pen.dot(10.0, 15.0, 1.3, Color32::WHITE);
        }
        FileChangeKind::Untracked => {
            pen.arc(10.0, 8.0, 3.2, 180.0, 400.0);
            pen.line(&[(12.4, 10.0), (10.0, 12.0)]);
            pen.dot(10.0, 15.4, 1.3, Color32::WHITE);
        }
    }
}

/// Folder glyph, 14 points wide, vertically centred on `left_center`.
pub fn paint_folder(painter: &Painter, left_center: Pos2, open: bool, color: Color32) {
    let (x, y) = (left_center.x, left_center.y);
    let r = |x0: f32, y0: f32, x1: f32, y1: f32| {
        Rect::from_min_max(Pos2::new(x + x0, y + y0), Pos2::new(x + x1, y + y1))
    };
    if open {
        let outline = vec![
            Pos2::new(x + 0.5, y + 1.0),
            Pos2::new(x + 0.5, y - 5.5),
            Pos2::new(x + 5.0, y - 5.5),
            Pos2::new(x + 6.5, y - 3.5),
            Pos2::new(x + 12.5, y - 3.5),
            Pos2::new(x + 12.5, y - 0.5),
        ];
        painter.add(Shape::line(outline, Stroke::new(1.2_f32, color)));
        painter.rect_filled(r(0.0, -0.5, 14.5, 6.0), 1.5, color);
    } else {
        painter.rect_filled(r(0.0, -6.0, 6.0, -2.0), 1.0, color);
        painter.rect_filled(r(0.0, -4.0, 14.0, 6.0), 1.5, color);
    }
}

pub fn paint_chevron(painter: &Painter, c: Pos2, collapsed: bool, color: Color32) {
    let pts = if collapsed {
        [(-2.0, -4.0), (2.0, 0.0), (-2.0, 4.0)]
    } else {
        [(-4.0, -2.0), (0.0, 2.0), (4.0, -2.0)]
    };
    let pts = pts.iter().map(|&(x, y)| c + Vec2::new(x, y)).collect();
    painter.add(Shape::line(pts, Stroke::new(1.4_f32, color)));
}

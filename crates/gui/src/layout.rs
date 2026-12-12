//! Draggable splitters between panes (SourceTree-style resizable layout).
//!
//! The size of the first pane is kept in egui's memory under the splitter's id, so it stays
//! where the user left it while the app runs (and is shared by all tabs).

use egui::{CursorIcon, Rect, Sense, Ui, UiBuilder, Vec2, pos2};

const HANDLE: f32 = 6.0;

#[derive(Clone, Copy)]
enum Axis {
    /// Panes side by side, the handle is a vertical bar.
    Horizontal,
    /// Panes stacked, the handle is a horizontal bar.
    Vertical,
}

/// Size of the first pane in points, clamped so both panes keep their minimum.
fn clamp(size: f32, total: f32, min_first: f32, min_second: f32) -> f32 {
    let max = (total - HANDLE - min_second).max(min_first);
    size.clamp(min_first.min(max), max)
}

fn split<R>(
    ui: &mut Ui,
    id_salt: &str,
    axis: Axis,
    default_first: f32,
    min_first: f32,
    min_second: f32,
    add: impl FnOnce(&mut Ui, &mut Ui) -> R,
) -> R {
    let id = ui.id().with(("split", id_salt));
    let avail = ui.available_rect_before_wrap();
    let total = match axis {
        Axis::Horizontal => avail.width(),
        Axis::Vertical => avail.height(),
    };
    let stored: f32 = ui.data(|d| d.get_temp(id)).unwrap_or(default_first);
    let mut first = clamp(stored, total, min_first, min_second);

    let handle_rect = |first: f32| match axis {
        Axis::Horizontal => Rect::from_min_size(
            pos2(avail.left() + first, avail.top()),
            Vec2::new(HANDLE, avail.height()),
        ),
        Axis::Vertical => Rect::from_min_size(
            pos2(avail.left(), avail.top() + first),
            Vec2::new(avail.width(), HANDLE),
        ),
    };
    let handle = ui.interact(handle_rect(first), id.with("handle"), Sense::drag());
    if handle.dragged() {
        let d = handle.drag_delta();
        first = clamp(
            first
                + match axis {
                    Axis::Horizontal => d.x,
                    Axis::Vertical => d.y,
                },
            total,
            min_first,
            min_second,
        );
    }
    if handle.dragged() || handle.hovered() {
        ui.ctx().set_cursor_icon(match axis {
            Axis::Horizontal => CursorIcon::ResizeHorizontal,
            Axis::Vertical => CursorIcon::ResizeVertical,
        });
    }
    ui.data_mut(|d| d.insert_temp(id, first));

    let (a, b) = match axis {
        Axis::Horizontal => (
            Rect::from_min_max(avail.min, pos2(avail.left() + first, avail.bottom())),
            Rect::from_min_max(pos2(avail.left() + first + HANDLE, avail.top()), avail.max),
        ),
        Axis::Vertical => (
            Rect::from_min_max(avail.min, pos2(avail.right(), avail.top() + first)),
            Rect::from_min_max(pos2(avail.left(), avail.top() + first + HANDLE), avail.max),
        ),
    };
    let layout = egui::Layout::top_down(egui::Align::Min);
    let clip = ui.clip_rect();
    let mut child = |rect: Rect| {
        let mut c = ui.new_child(UiBuilder::new().max_rect(rect).layout(layout));
        // Long paths and wide diffs must not paint over the neighbouring pane.
        c.set_clip_rect(rect.intersect(clip));
        c
    };
    let mut ua = child(a);
    let mut ub = child(b);
    let result = add(&mut ua, &mut ub);

    let hr = handle_rect(first);
    let stroke = if handle.dragged() || handle.hovered() {
        egui::Stroke::new(2.0_f32, ui.visuals().selection.stroke.color)
    } else {
        ui.visuals().widgets.noninteractive.bg_stroke
    };
    match axis {
        Axis::Horizontal => {
            ui.painter().vline(hr.center().x, hr.y_range(), stroke);
        }
        Axis::Vertical => {
            ui.painter().hline(hr.x_range(), hr.center().y, stroke);
        }
    }
    ui.allocate_rect(avail, Sense::hover());
    result
}

/// Two panes side by side; the left one starts `default_left` wide.
pub fn columns<R>(
    ui: &mut Ui,
    id_salt: &str,
    default_left: f32,
    add: impl FnOnce(&mut Ui, &mut Ui) -> R,
) -> R {
    split(
        ui,
        id_salt,
        Axis::Horizontal,
        default_left,
        160.0,
        200.0,
        add,
    )
}

/// Two panes stacked; the top one starts `default_top` high.
pub fn rows<R>(
    ui: &mut Ui,
    id_salt: &str,
    default_top: f32,
    min_top: f32,
    min_bottom: f32,
    add: impl FnOnce(&mut Ui, &mut Ui) -> R,
) -> R {
    split(
        ui,
        id_salt,
        Axis::Vertical,
        default_top,
        min_top,
        min_bottom,
        add,
    )
}

#[cfg(test)]
mod tests {
    use super::clamp;

    #[test]
    fn both_panes_keep_their_minimum() {
        assert_eq!(clamp(50.0, 1000.0, 160.0, 200.0), 160.0);
        assert_eq!(clamp(990.0, 1000.0, 160.0, 200.0), 794.0);
        assert_eq!(clamp(400.0, 1000.0, 160.0, 200.0), 400.0);
        // Too small for both: the first pane gets its minimum, never a negative size.
        assert_eq!(clamp(400.0, 300.0, 160.0, 200.0), 160.0);
    }
}

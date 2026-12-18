//! Small painted helpers shared by the views.

use crate::fonts;
use crate::icons::{self, Icon};
use crate::theme::AppPalette;
use egui::{Align2, Color32, FontId, Galley, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use std::sync::Arc;

/// One line of text cut with "…" at `max_width`.
pub fn elided(ui: &Ui, text: &str, font: FontId, color: Color32, max_width: f32) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_width.max(1.0));
    ui.fonts(|f| f.layout_job(job))
}

/// Paints `text` vertically centred on `left_center`, cut at `max_width`; returns its right edge.
pub fn text_at(
    ui: &Ui,
    painter: &egui::Painter,
    left_center: Pos2,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> f32 {
    let g = elided(ui, text, font, color, max_width);
    let size = g.size();
    let pos = Pos2::new(left_center.x, left_center.y - size.y * 0.5);
    painter.galley(pos, g, color);
    left_center.x + size.x
}

/// The last two clicks: where they were.
const CLICKS: &str = "last_clicks";

/// Remembers where the user clicks; runs once per frame, before the views.
pub fn note_clicks(ctx: &egui::Context) {
    let click = ctx.input(|i| {
        let clicked = i.pointer.button_clicked(egui::PointerButton::Primary);
        i.pointer.interact_pos().filter(|_| clicked)
    });
    if let Some(pos) = click {
        ctx.data_mut(|d| {
            let last: &mut [Pos2; 2] = d.get_temp_mut_or(Id::new(CLICKS), [Pos2::ZERO; 2]);
            *last = [last[1], pos];
        });
    }
}

/// `Response::double_clicked`, for two clicks on the same spot only: egui counts quick clicks
/// on two rows as one double click on the second.
pub fn double_clicked(resp: &egui::Response) -> bool {
    resp.double_clicked() && {
        let last: Option<[Pos2; 2]> = resp.ctx.data(|d| d.get_temp(Id::new(CLICKS)));
        last.is_some_and(|[a, b]| a.distance(b) < 6.0)
    }
}

/// A fixed-size push button, painted in place (used on virtualized rows).
pub fn small_button(ui: &mut Ui, rect: Rect, text: &str, p: &AppPalette) -> egui::Response {
    let id = ui
        .id()
        .with(("small", rect.min.x as i32, rect.min.y as i32, text));
    let resp = ui.interact(rect, id, Sense::click());
    let (fill, border) = if resp.hovered() {
        (p.bg_hover, p.accent)
    } else {
        (p.button_bg, p.button_border)
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        0.0,
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(12.0),
        p.text_primary,
    );
    resp
}

/// The blue count on a toolbar button.
pub fn count_badge(painter: &egui::Painter, top_left: Pos2, count: usize, p: &AppPalette) {
    if count == 0 {
        return;
    }
    let text = if count > 999 {
        "999+".to_string()
    } else {
        count.to_string()
    };
    let galley = painter.layout_no_wrap(text, fonts::bold(10.0), Color32::WHITE);
    let w = (galley.size().x + 9.0).max(17.0);
    let rect = Rect::from_min_size(top_left, Vec2::new(w, 12.0));
    painter.rect_filled(rect, 6.0, p.title_bg);
    let pos = rect.center() - galley.size() * 0.5;
    painter.galley(pos, galley, Color32::WHITE);
}

/// Text field with a magnifier at its right end.
pub fn search_box(
    ui: &mut Ui,
    text: &mut String,
    hint: &str,
    width: f32,
    p: &AppPalette,
) -> egui::Response {
    let resp = ui.add(
        egui::TextEdit::singleline(text)
            .hint_text(hint)
            .margin(egui::Margin {
                left: 4,
                right: 20,
                top: 2,
                bottom: 2,
            })
            .desired_width(width - 24.0)
            .vertical_align(egui::Align::Center)
            .min_size(Vec2::new(width, 21.0)),
    );
    // The response is the text area: the magnifier goes in the margin right of it.
    let c = Pos2::new(resp.rect.right() + 7.0, resp.rect.center().y);
    if text.is_empty() {
        icons::paint(
            ui.painter(),
            Rect::from_center_size(c, Vec2::splat(12.0)),
            Icon::Search,
            p.button_border,
        );
    } else {
        let hit = Rect::from_center_size(c, Vec2::splat(16.0));
        if ui
            .interact(hit, resp.id.with("clear"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            text.clear();
        }
        ui.painter().text(
            c,
            Align2::CENTER_CENTER,
            "×",
            FontId::proportional(14.0),
            p.text_muted,
        );
    }
    resp
}

/// The "v" of a drop-down.
pub fn combo_icon(
    ui: &Ui,
    rect: Rect,
    visuals: &egui::style::WidgetVisuals,
    _open: bool,
    _above: egui::AboveOrBelow,
) {
    let color = visuals.fg_stroke.color;
    icons::paint_chevron(ui.painter(), rect.center(), false, color);
}

/// Drop-down of fixed choices; returns the new choice when it changes.
pub fn combo<T: Copy + PartialEq>(
    ui: &mut Ui,
    id: &str,
    current: T,
    choices: &[(T, &str)],
) -> Option<T> {
    let label = choices
        .iter()
        .find(|(v, _)| *v == current)
        .map_or("", |&(_, l)| l);
    let mut picked = None;
    popup_scroll(&ui.ctx().clone(), |plain| {
        egui::ComboBox::from_id_salt(id)
            .selected_text(label)
            .width(0.0)
            .icon(combo_icon)
            .show_ui(ui, |ui| {
                plain.apply(ui);
                for &(value, label) in choices {
                    if ui.selectable_label(value == current, label).clicked() && value != current {
                        picked = Some(value);
                    }
                }
            });
    });
    picked
}

/// Fills the full width with `height` points of header background and a line below it, and
/// lays `add` out on it from the left.
pub fn header_bar<R>(
    ui: &mut Ui,
    height: f32,
    p: &AppPalette,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, p.bg_panel);
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0_f32, p.border),
    );
    let inner = rect.shrink2(Vec2::new(4.0, 2.0));
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        add,
    )
    .inner
}

/// Grey text in the middle of an empty pane.
pub fn placeholder(ui: &mut Ui, text: &str, p: &AppPalette) {
    let rect = ui.available_rect_before_wrap();
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(16.0),
        p.text_faint,
    );
    ui.allocate_rect(rect, Sense::hover());
}

/// The style fields a scroll bar is painted with, as they are for ordinary widgets.
#[derive(Clone, Copy)]
pub struct Plain {
    track: Color32,
    fills: [Color32; 3],
}

impl Plain {
    /// Gives a scroll area's content the normal widget colours back.
    pub fn apply(self, ui: &mut Ui) {
        let v = ui.visuals_mut();
        v.extreme_bg_color = self.track;
        let [inactive, hovered, active] = self.fills;
        v.widgets.inactive.bg_fill = inactive;
        v.widgets.hovered.bg_fill = hovered;
        v.widgets.active.bg_fill = active;
    }
}

/// Switches `v` to scroll bar colours like Windows' own (grey track, darker handle that darkens
/// again on hover and drag) and returns what it had.
fn bar_visuals(v: &mut egui::Visuals) -> Plain {
    let plain = Plain {
        track: v.extreme_bg_color,
        fills: [
            v.widgets.inactive.bg_fill,
            v.widgets.hovered.bg_fill,
            v.widgets.active.bg_fill,
        ],
    };
    let rgb = Color32::from_rgb;
    let (track, handle, hover, drag) = if v.dark_mode {
        (
            rgb(0x23, 0x27, 0x2e),
            rgb(0x4d, 0x54, 0x60),
            rgb(0x67, 0x6f, 0x7d),
            rgb(0x8a, 0x93, 0xa2),
        )
    } else {
        (
            rgb(0xf0, 0xf0, 0xf0),
            rgb(0xcd, 0xcd, 0xcd),
            rgb(0xa6, 0xa6, 0xa6),
            rgb(0x78, 0x78, 0x78),
        )
    };
    v.extreme_bg_color = track;
    v.widgets.inactive.bg_fill = handle;
    v.widgets.hovered.bg_fill = hover;
    v.widgets.active.bg_fill = drag;
    plain
}

/// Shows a scroll area with scroll bars that can be seen.
///
/// egui paints the bar's track in `extreme_bg_color` and its handle in the widgets' `bg_fill`,
/// which the theme sets to the card colour (white boxes for checkboxes and text fields), so the
/// bars vanished on every list. `show` runs with bar colours and must call `plain.apply(ui)`
/// first thing inside the area's content.
pub fn scroll<R>(ui: &mut Ui, show: impl FnOnce(&mut Ui, Plain) -> R) -> R {
    let normal = ui.style().clone();
    let plain = bar_visuals(ui.visuals_mut());
    let out = show(ui, plain);
    ui.set_style(normal);
    out
}

/// Like [`scroll`] for the scroll area egui puts in a combo box's list: popups take the
/// context's style, not the parent's, so that is switched while `show` runs.
pub fn popup_scroll<R>(ctx: &egui::Context, show: impl FnOnce(Plain) -> R) -> R {
    let normal = ctx.style();
    let mut bars = (*normal).clone();
    let plain = bar_visuals(&mut bars.visuals);
    ctx.set_style(bars);
    let out = show(plain);
    ctx.set_style(normal);
    out
}

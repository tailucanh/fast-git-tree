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
        FontId::proportional(11.5),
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
    let galley = painter.layout_no_wrap(text, fonts::bold(9.5), Color32::WHITE);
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
    egui::ComboBox::from_id_salt(id)
        .selected_text(label)
        .width(0.0)
        .icon(combo_icon)
        .show_ui(ui, |ui| {
            for &(value, label) in choices {
                if ui.selectable_label(value == current, label).clicked() && value != current {
                    picked = Some(value);
                }
            }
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
        FontId::proportional(15.0),
        p.text_muted.gamma_multiply(0.8),
    );
    ui.allocate_rect(rect, Sense::hover());
}

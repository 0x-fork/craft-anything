//! The live request figures: the label in the title bar.

use crate::i18n::trf;
use crate::theme::{self, Tokens};
use crate::widgets;
use craft_anything_ai::requests::{self, Live};
use egui::{Sense, Ui, Vec2};
use std::time::{Duration, Instant};

/// `Backend · 12 req/min`, from the first request of the app session on. `height` is the title
/// bar's control height and `scale` its scale.
pub(crate) fn label(ui: &mut Ui, height: f32, scale: f32) -> Option<egui::Response> {
    let live = requests::live(Instant::now());
    let text = words(&live)?;
    if live.rates.values().any(|n| *n > 0) {
        // The rate falls with time, with nothing else to ask for a frame.
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }
    Some(button(ui, &text, height, scale))
}

fn words(live: &Live) -> Option<String> {
    let backend = live.newest.as_deref()?;
    let rate = live.rates.get(backend).copied().unwrap_or(0);
    Some(trf("{backend} · {n} req/min", &[("backend", backend), ("n", &rate.to_string())]))
}

/// A pill that is a button, with a target as tall as the bar's other controls.
fn button(ui: &mut Ui, text: &str, height: f32, scale: f32) -> egui::Response {
    let t = Tokens::get(ui.ctx());
    let size = theme::CAPTION * scale;
    let g = widgets::label_galley(ui, text, size, t.text_dim);
    let pill = Vec2::new(g.size().x + size * 18.0 / 11.0, g.size().y + size * 6.0 / 11.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(pill.x, height * scale), Sense::click());
    let shape = egui::Rect::from_center_size(rect.center(), pill);
    let hover = widgets::hover_t(ui, &resp);
    ui.painter().rect_filled(shape, pill.y / 2.0, theme::mix(t.raised, t.hover, hover));
    ui.painter().galley_with_override_text_color(shape.center() - g.size() / 2.0, g, t.text_dim);
    widgets::focus_ring(ui, &resp, shape);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, text));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

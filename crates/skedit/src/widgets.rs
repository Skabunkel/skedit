//! Small pieces used all over the place.

use crate::icons::{self, Icon};
use crate::theme;
use eframe::egui::{
    Align2, Color32, CursorIcon, FontId, Galley, Rect, Response, Sense, Stroke, Ui, Vec2, Widget,
    pos2, vec2,
};
use std::sync::Arc;

/// A square button with only an icon. `tip` says what it does.
pub fn icon_button(ui: &mut Ui, icon: Icon, tip: &str) -> Response {
    icon_toggle(ui, icon, tip, false)
}

pub fn icon_toggle(ui: &mut Ui, icon: Icon, tip: &str, on: bool) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
    if r.hovered() {
        ui.painter().rect_filled(rect, 6, theme::HOVER);
    }
    let color = match (on, r.hovered()) {
        (true, _) => theme::CORAL,
        (_, true) => theme::TEXT,
        _ => theme::TEXT3,
    };
    icons::paint_in(ui.painter(), icon, rect, 16.0, color);
    r.on_hover_text(tip)
}

/// The one button in a dialog or toolbar that matters most.
pub fn primary(ui: &mut Ui, icon: Option<Icon>, text: &str, enabled: bool) -> Response {
    let font = theme::bold(13.5);
    let color = if enabled { theme::WINDOW } else { theme::FAINT };
    let galley = ui.painter().layout_no_wrap(text.into(), font, color);
    let icon_w = if icon.is_some() { 22.0 } else { 0.0 };
    let size = vec2(galley.size().x + icon_w + 24.0, 30.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, r) = ui.allocate_exact_size(size, sense);
    let fill = match (enabled, r.hovered()) {
        (false, _) => theme::HOVER,
        (_, true) => theme::CORAL_SOFT,
        _ => theme::CORAL,
    };
    ui.painter().rect_filled(rect, 6, fill);
    if let Some(i) = icon {
        icons::paint(ui.painter(), i, pos2(rect.left() + 21.0, rect.center().y), 15.0, color);
    }
    let at = pos2(rect.left() + 12.0 + icon_w, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, color);
    if enabled { r.on_hover_cursor(CursorIcon::PointingHand) } else { r }
}

/// A small outlined label, optionally with a status dot.
pub fn chip(ui: &mut Ui, text: &str, color: Color32, dot: bool) -> Response {
    let galley = ui.painter().layout_no_wrap(text.into(), theme::mono(11.5), color);
    let extra = if dot { 12.0 } else { 0.0 };
    let (rect, r) = ui.allocate_exact_size(galley.size() + vec2(16.0 + extra, 8.0), Sense::hover());
    let p = ui.painter();
    p.rect(
        rect,
        5,
        color.gamma_multiply(0.12),
        Stroke::new(1.0, color.gamma_multiply(0.45)),
        eframe::egui::StrokeKind::Inside,
    );
    if dot {
        p.circle_filled(pos2(rect.left() + 11.0, rect.center().y), 2.5, color);
    }
    p.galley(rect.min + vec2(8.0 + extra, 4.0), galley, color);
    r
}

/// An icon in a tinted, rounded square.
pub fn badge(ui: &Ui, rect: Rect, icon: Icon, color: Color32) {
    ui.painter().rect(
        rect,
        (rect.width() / 5.0) as u8,
        color.gamma_multiply(0.14),
        Stroke::new(1.0, color.gamma_multiply(0.4)),
        eframe::egui::StrokeKind::Inside,
    );
    icons::paint_in(ui.painter(), icon, rect, rect.width() * 0.62, color);
}

/// Lays out text on one line, cut off with `…` when it does not fit.
pub fn fit(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> Arc<Galley> {
    use eframe::egui::text::{LayoutJob, TextWrapping};
    let mut job = LayoutJob::simple_singleline(text.into(), font, color);
    job.wrap = TextWrapping::truncate_at_width(width.max(0.0));
    ui.painter().layout_job(job)
}

pub fn text_at(
    ui: &Ui,
    pos: eframe::egui::Pos2,
    align: Align2,
    text: &str,
    font: FontId,
    color: Color32,
) -> Rect {
    ui.painter().text(pos, align, text, font, color)
}

/// A menu entry: icon, label, and what to press instead.
pub struct MenuItem<'a> {
    pub icon: Option<Icon>,
    pub text: &'a str,
    pub key: String,
    pub enabled: bool,
}

impl<'a> MenuItem<'a> {
    pub fn new(icon: Icon, text: &'a str) -> Self {
        MenuItem { icon: Some(icon), text, key: String::new(), enabled: true }
    }
    pub fn plain(text: &'a str) -> Self {
        MenuItem { icon: None, text, key: String::new(), enabled: true }
    }
    pub fn key(mut self, key: String) -> Self {
        self.key = key;
        self
    }
    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }
}

impl Widget for MenuItem<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let color = if self.enabled { theme::TEXT2 } else { theme::FAINT };
        let text = ui.painter().layout_no_wrap(self.text.into(), theme::ui(13.5), color);
        let key = ui.painter().layout_no_wrap(self.key, theme::mono(11.5), theme::FAINT);
        let gap = if key.size().x > 0.0 { 28.0 } else { 0.0 };
        let need = 28.0 + text.size().x + gap + key.size().x + 10.0;
        // Menus first ask how wide everything wants to be.
        let room = if ui.is_sizing_pass() { 0.0 } else { ui.available_width() };
        let size = vec2(room.max(need).max(190.0), ROW);
        let sense = if self.enabled { Sense::click() } else { Sense::hover() };
        let (rect, r) = ui.allocate_exact_size(size, sense);
        let lit = self.enabled && (r.hovered() || r.has_focus());
        if lit {
            ui.painter().rect_filled(rect, 5, theme::BORDER);
        }
        let mid = rect.center().y;
        if let Some(i) = self.icon {
            let c = if lit { theme::CORAL } else { color.gamma_multiply(0.8) };
            icons::paint(ui.painter(), i, pos2(rect.left() + 14.0, mid), 14.0, c);
        }
        let color = if lit { theme::TEXT } else { color };
        let at = pos2(rect.left() + 28.0, mid - text.size().y / 2.0);
        ui.painter().galley_with_override_text_color(at, text, color);
        let at = pos2(rect.right() - 8.0 - key.size().x, mid - key.size().y / 2.0);
        ui.painter().galley(at, key, theme::FAINT);
        r
    }
}

const ROW: f32 = 26.0;

/// Adds a menu entry. Closes the menu and returns true when picked.
pub fn item(ui: &mut Ui, m: MenuItem) -> bool {
    ui.spacing_mut().item_spacing.y = 1.0;
    let hit = ui.add(m).clicked();
    if hit {
        ui.close();
    }
    hit
}

pub fn menu_line(ui: &mut Ui) {
    let width = if ui.is_sizing_pass() { 0.0 } else { ui.available_width() };
    let (rect, _) = ui.allocate_exact_size(vec2(width, 9.0), Sense::hover());
    ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0, theme::BORDER));
}

pub fn section(ui: &mut Ui, text: &str) {
    ui.label(eframe::egui::RichText::new(text).font(theme::bold(12.0)).color(theme::TEXT3));
}

/// A full-width bar at the top of a panel, with a line under it.
pub fn bar<R>(ui: &mut Ui, height: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    ui.painter().hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, theme::BORDER));
    let inner = rect.shrink2(vec2(10.0, 0.0));
    let layout = eframe::egui::Layout::left_to_right(eframe::egui::Align::Center);
    let mut child = ui.new_child(eframe::egui::UiBuilder::new().max_rect(inner).layout(layout));
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    child.spacing_mut().item_spacing.x = 4.0;
    add(&mut child)
}

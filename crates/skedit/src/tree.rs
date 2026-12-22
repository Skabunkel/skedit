//! The tree all three sidebars are made of.
//!
//! Callers hand over the visible rows, top to bottom. Only rows on screen are
//! drawn, so size does not matter. Arrow keys work like everywhere else.

use crate::icons::{self, Icon};
use crate::{theme, widgets};
use eframe::egui::{Color32, Id, Key, Modifiers, Rect, ScrollArea, Sense, Ui, pos2, vec2};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq)]
pub enum Mark {
    None,
    Dot(Color32),
    Check,
    Alert,
}

pub struct Row<N> {
    /// Identifies the row between frames.
    pub key: String,
    pub depth: usize,
    pub text: String,
    /// Shown after the text, quieter.
    pub note: String,
    pub icon: Option<Icon>,
    pub color: Color32,
    /// Icon in a tinted box, for targets.
    pub boxed: bool,
    pub dim: bool,
    pub bold: bool,
    pub expandable: bool,
    pub mark: Mark,
    pub tip: String,
    pub node: N,
}

impl<N> Row<N> {
    pub fn new(key: impl Into<String>, depth: usize, text: impl Into<String>, node: N) -> Self {
        Row {
            key: key.into(),
            depth,
            text: text.into(),
            note: String::new(),
            icon: None,
            color: theme::TEXT3,
            boxed: false,
            dim: false,
            bold: false,
            expandable: false,
            mark: Mark::None,
            tip: String::new(),
            node,
        }
    }
    pub fn icon(mut self, icon: Icon, color: Color32) -> Self {
        self.icon = Some(icon);
        self.color = color;
        self
    }
    pub fn expandable(mut self) -> Self {
        self.expandable = true;
        self
    }
    pub fn note(mut self, s: impl Into<String>) -> Self {
        self.note = s.into();
        self
    }
}

#[derive(Default)]
pub struct Tree {
    /// Keys whose open state differs from the default.
    toggled: HashSet<String>,
    pub selected: Option<String>,
    scroll_to: bool,
}

impl Tree {
    /// `default` is whether such a row starts out open.
    pub fn is_open(&self, key: &str, default: bool) -> bool {
        self.toggled.contains(key) != default
    }

    pub fn set_open(&mut self, key: &str, default: bool, open: bool) {
        if self.is_open(key, default) != open && !self.toggled.remove(key) {
            self.toggled.insert(key.into());
        }
    }

    pub fn toggle(&mut self, key: &str) {
        if !self.toggled.remove(key) {
            self.toggled.insert(key.into());
        }
    }

    pub fn collapse_all(&mut self) {
        self.toggled.clear();
    }

    pub fn select(&mut self, key: impl Into<String>) {
        self.selected = Some(key.into());
        self.scroll_to = true;
    }

    /// Draws the rows. Returns the index of one that was clicked or entered.
    /// `is_open` must agree with how the caller built the rows.
    pub fn show<N>(
        &mut self,
        ui: &mut Ui,
        id: &str,
        rows: &[Row<N>],
        is_open: impl Fn(&Self, &Row<N>) -> bool,
        mut menu: impl FnMut(&mut Ui, &Row<N>),
    ) -> Option<usize> {
        let id = Id::unique(("tree", id));
        let focused = ui.memory(|m| m.has_focus(id));
        let mut picked = None;
        let at = self.selected.as_ref().and_then(|s| rows.iter().position(|r| r.key == *s));
        if focused && !rows.is_empty() {
            let pressed = |k| ui.input_mut(|i| i.consume_key(Modifiers::NONE, k));
            let mut go = None;
            if pressed(Key::ArrowDown) {
                go = Some(at.map_or(0, |i| (i + 1).min(rows.len() - 1)));
            }
            if pressed(Key::ArrowUp) {
                go = Some(at.map_or(0, |i| i.saturating_sub(1)));
            }
            if pressed(Key::Home) {
                go = Some(0);
            }
            if pressed(Key::End) {
                go = Some(rows.len() - 1);
            }
            if let Some(i) = at {
                let (row, open) = (&rows[i], is_open(self, &rows[i]));
                if pressed(Key::ArrowRight) {
                    match row.expandable && !open {
                        true => self.toggle(&row.key),
                        false => go = Some((i + 1).min(rows.len() - 1)),
                    }
                }
                if pressed(Key::ArrowLeft) {
                    match row.expandable && open {
                        true => self.toggle(&row.key),
                        false => go = rows[..i].iter().rposition(|r| r.depth < row.depth),
                    }
                }
                if pressed(Key::Enter) || pressed(Key::Space) {
                    picked = Some(i);
                }
            }
            if let Some(i) = go {
                self.select(rows[i].key.clone());
            }
        }
        // Clicking below the rows still gives the tree the keyboard.
        let back = ui.interact(ui.available_rect_before_wrap(), id, Sense::click());
        ui.memory_mut(|m| {
            let filter = eframe::egui::EventFilter {
                vertical_arrows: true,
                horizontal_arrows: true,
                ..Default::default()
            };
            m.set_focus_lock_filter(id, filter);
        });
        if back.clicked() {
            back.request_focus();
        }

        let mut area = ScrollArea::vertical().id_salt(id).auto_shrink(false);
        if std::mem::take(&mut self.scroll_to)
            && let Some(i) =
                self.selected.as_ref().and_then(|s| rows.iter().position(|r| r.key == *s))
        {
            // Only scroll when the row is out of sight.
            let y = i as f32 * theme::ROW;
            let state = eframe::egui::scroll_area::State::load(ui.ctx(), ui.make_persistent_id(id));
            let (top, height) =
                (state.map_or(0.0, |s| s.clamped_offset().y), ui.available_height());
            if y < top || y + theme::ROW > top + height {
                area = area.vertical_scroll_offset((y - height / 2.0).max(0.0));
            }
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        area.show_rows(ui, theme::ROW, rows.len(), |ui, range| {
            for i in range {
                let row = &rows[i];
                let (rect, r) =
                    ui.allocate_exact_size(vec2(ui.available_width(), theme::ROW), Sense::click());
                let selected = self.selected.as_ref() == Some(&row.key);
                paint(ui, rect, row, selected, focused, r.hovered(), is_open(self, row));
                if r.clicked() {
                    self.selected = Some(row.key.clone());
                    ui.memory_mut(|m| m.request_focus(id));
                    picked = Some(i);
                }
                if r.secondary_clicked() {
                    self.selected = Some(row.key.clone());
                }
                r.context_menu(|ui| menu(ui, row));
                if !row.tip.is_empty() {
                    r.on_hover_text(&row.tip);
                }
            }
        });
        picked
    }
}

fn paint<N>(
    ui: &Ui,
    rect: Rect,
    row: &Row<N>,
    selected: bool,
    focused: bool,
    hovered: bool,
    open: bool,
) {
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, 0, theme::CORAL_DIM);
        let bar = Rect::from_min_size(rect.min, vec2(2.0, rect.height()));
        p.rect_filled(bar, 0, if focused { theme::CORAL } else { theme::BORDER_STRONG });
    } else if hovered {
        p.rect_filled(rect, 0, theme::HOVER);
    }
    let mid = rect.center().y;
    let mut x = rect.left() + 12.0 + row.depth as f32 * 14.0;
    if row.expandable {
        let icon = if open { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT };
        icons::paint(p, icon, pos2(x + 5.0, mid), 12.0, theme::FAINT);
    }
    x += 16.0;
    if let Some(icon) = row.icon {
        let color = if row.dim { theme::FAINT } else { row.color };
        if row.boxed {
            let r = Rect::from_center_size(pos2(x + 9.0, mid), vec2(19.0, 19.0));
            widgets::badge(ui, r, icon, color);
            x += 26.0;
        } else {
            icons::paint(p, icon, pos2(x + 7.0, mid), 14.5, color);
            x += 21.0;
        }
    }
    let right = rect.right() - if row.mark == Mark::None { 8.0 } else { 26.0 };
    let color = match (row.dim, selected || row.bold) {
        (true, _) => theme::FAINT,
        (_, true) => theme::TEXT,
        _ => theme::TEXT2,
    };
    let font = if row.bold { theme::bold(13.0) } else { theme::ui(13.5) };
    let text = widgets::fit(ui, &row.text, font, color, right - x);
    let w = text.size().x;
    p.galley(pos2(x, mid - text.size().y / 2.0), text, color);
    if !row.note.is_empty() && right - x - w > 24.0 {
        let note =
            widgets::fit(ui, &row.note, theme::mono(11.0), theme::FAINT, right - x - w - 8.0);
        p.galley(pos2(x + w + 8.0, mid - note.size().y / 2.0), note, theme::FAINT);
    }
    let at = pos2(rect.right() - 14.0, mid);
    match row.mark {
        Mark::None => {}
        Mark::Dot(c) => {
            p.circle_filled(at, 3.0, c);
        }
        Mark::Check => icons::paint(p, icons::CHECK, at, 13.0, theme::OLIVE),
        Mark::Alert => icons::paint(p, icons::ALERT, at, 13.0, theme::AMBER),
    }
}

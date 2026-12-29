//! Drawing a document and turning input into edits.
//!
//! Only lines on screen are laid out, and only the visible part of very long
//! ones, so a file costs the same to show whatever its size.

use crate::checks::color as color_of;
use crate::doc::{Doc, LONG_LINE, Move, Reveal, decode};
use crate::theme;
use eframe::egui::text::{CCursor, LayoutJob, TextFormat};
use eframe::egui::{
    self, Color32, CursorIcon, Event, EventFilter, Galley, Id, ImeEvent, Key, Modifiers, Pos2,
    Rect, Response, Sense, Stroke, Ui, Vec2, pos2, vec2,
};
use skedit_core::dap::Breakpoint;
use skedit_core::findings::Severity;
use skedit_core::highlight::Class;
use skedit_core::meaning::Style;
use std::ops::Range;
use std::sync::Arc;

/// Room for breakpoints, left of the line numbers.
const SIDE: f32 = 14.0;

pub struct Look<'a> {
    pub font_size: f32,
    pub marks: &'a [Mark],
    /// Text to mark everywhere, and whether to ignore case.
    pub needle: Option<(&'a str, bool)>,
    /// A list is open at the cursor and wants the arrow keys.
    pub popup: bool,
    /// Breakpoints, and whether something can stop there.
    pub breaks: &'a [(Breakpoint, bool)],
    /// Where the program stopped. False: it is further on, in something this calls.
    pub here: Option<(u32, bool)>,
}

/// Something wrong, by where it starts and ends.
pub struct Mark {
    pub at: std::ops::Range<u64>,
    pub lines: std::ops::RangeInclusive<u64>,
    pub severity: Severity,
}

#[derive(Clone, Copy, PartialEq)]
pub enum PopupKey {
    Up,
    Down,
    Accept,
    Close,
}

pub struct Out {
    pub response: Response,
    /// Text was typed, and this is the last character.
    pub typed: Option<char>,
    pub popup_key: Option<PopupKey>,
    /// Ctrl+click.
    pub jump: Option<u64>,
    /// What the pointer rests on, and where that is.
    pub hover: Option<(u64, Pos2)>,
    /// Just under the cursor.
    pub cursor: Pos2,
    pub scrolled: bool,
    /// The line where someone clicked in the space for breakpoints.
    pub gutter: Option<u64>,
}

/// One laid out line, or the visible part of it.
struct Row {
    /// Offset of the first character in `galley`.
    start: u64,
    /// For every character in `galley`. Those of hints are where the hint is.
    offs: Vec<u32>,
    /// The text without hints, if there are any.
    bare: Option<String>,
    galley: Arc<Galley>,
    /// Where `galley` begins, from the left edge of the line.
    x: f32,
}

impl Row {
    /// Where the cursor goes, which is in front of a hint.
    fn x_of(&self, at: u64) -> f32 {
        let rel = at.saturating_sub(self.start).min(u64::from(u32::MAX)) as u32;
        self.x_at(self.offs.partition_point(|&o| o < rel))
    }

    /// Where the text at a place starts, which is after a hint.
    fn x_from(&self, at: u64) -> f32 {
        let rel = at.saturating_sub(self.start).min(u64::from(u32::MAX)) as u32;
        self.x_at(self.offs.partition_point(|&o| o <= rel).saturating_sub(1))
    }

    fn x_at(&self, char: usize) -> f32 {
        let i = char.min(self.offs.len() - 1);
        self.x + self.galley.pos_from_cursor(CCursor::new(i)).left()
    }

    fn at_x(&self, x: f32) -> u64 {
        let c = self.galley.cursor_from_pos(vec2(x - self.x, 1.0));
        let i = usize::from(c.index).min(self.offs.len() - 1);
        self.start + u64::from(self.offs[i])
    }
}

struct Layout<'a> {
    ui: &'a Ui,
    font: egui::FontId,
    char_w: f32,
    view_w: f32,
}

impl Layout<'_> {
    fn format(&self, s: Style) -> TextFormat {
        let class = s.class.unwrap_or(Class::Text);
        let color = theme::class(class);
        let line =
            |on: bool| if on { Stroke::new(1.0, color.gamma_multiply(0.6)) } else { Stroke::NONE };
        TextFormat {
            italics: matches!(class, Class::Comment | Class::Emphasis),
            underline: line(s.changes),
            strikethrough: line(s.old),
            ..TextFormat::simple(self.font.clone(), color)
        }
    }

    fn hint(&self) -> TextFormat {
        let font = theme::mono((self.font.size * 0.86).round());
        TextFormat { valign: egui::Align::Center, ..TextFormat::simple(font, theme::FAINT) }
    }

    fn row(&self, doc: &Doc, line: u64) -> Row {
        let (start, end) = (doc.buffer.line_start(line), doc.buffer.line_end(line));
        let long = end - start > LONG_LINE;
        let (from, to) = if long {
            // Treat a byte as a column. Exact for base64 and minified code, which
            // is what lines like this are made of.
            let first = (doc.left / self.char_w) as u64;
            let from = doc.buffer.snap((start + first.saturating_sub(8)).min(end));
            (from, (from + (self.view_w / self.char_w) as u64 * 4 + 64).min(end))
        } else {
            (start, end)
        };
        let d = decode(&doc.buffer.read(from..to));
        let mut job = LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;
        job.break_on_newline = false;
        let exact = d.text.len() as u64 == to - from;
        let mut spans = if long { vec![] } else { doc.colors(line, &d.text, exact) };
        if spans.is_empty() {
            spans.push((0..d.text.len(), Style::default()));
        }
        let hints = if long || !exact { &[] } else { doc.meaning.hints(start..end) };
        let hinted = !hints.is_empty();
        let mut hints = hints.iter().peekable();
        let (mut offs, mut chars) = (Vec::new(), 0);
        for (r, style) in spans {
            let format = self.format(style);
            let mut put = |job: &mut LayoutJob, offs: &mut Vec<u32>, part: Range<usize>| {
                if part.is_empty() {
                    return;
                }
                let text = &d.text[part];
                job.append(text, 0.0, format.clone());
                if hinted {
                    let n = text.chars().count();
                    offs.extend_from_slice(&d.offs[chars..chars + n]);
                    chars += n;
                }
            };
            let mut at = r.start;
            // A hint between two words belongs to the first.
            while let Some((h, text)) = hints.next_if(|h| (h.0 - start) as usize <= r.end) {
                let h = (h - start) as usize;
                if h < at || !d.text.is_char_boundary(h) {
                    continue;
                }
                put(&mut job, &mut offs, at..h);
                job.append(text, 0.0, self.hint());
                offs.extend(text.chars().map(|_| h as u32));
                at = h;
            }
            put(&mut job, &mut offs, at..r.end);
        }
        let bare = hinted.then_some(d.text);
        let offs = if hinted {
            offs.push((to - from) as u32);
            offs
        } else {
            d.offs
        };
        let galley = self.ui.painter().layout_job(job);
        Row {
            start: from,
            offs,
            bare,
            galley,
            x: (from - start) as f32 * self.char_w * f32::from(u8::from(long)),
        }
    }
}

pub fn show(ui: &mut Ui, id: Id, doc: &mut Doc, look: &Look, menu: impl FnOnce(&mut Ui)) -> Out {
    let rect = ui.available_rect_before_wrap();
    let response = ui.interact(rect, id, Sense::click_and_drag());
    ui.advance_cursor_after_rect(rect);
    let font = theme::mono(look.font_size);
    let (char_w, row_h) = ui.fonts_mut(|f| (f.glyph_width(&font, '0'), f.row_height(&font)));
    let ppp = ui.ctx().pixels_per_point();
    let row_h = (row_h * 1.35 * ppp).round() / ppp;
    let digits = doc.buffer.lines().to_string().len().max(3) as f32;
    let gutter = (digits + 3.0) * char_w + SIDE;
    let text = Rect::from_min_max(rect.min + vec2(gutter, 6.0), rect.max - vec2(14.0, 0.0));
    let l = Layout { ui, font: font.clone(), char_w, view_w: text.width() };

    let mut out = Out {
        typed: None,
        popup_key: None,
        jump: None,
        hover: None,
        cursor: text.min,
        scrolled: false,
        gutter: None,
        response: response.clone(),
    };

    if response.clicked() || response.drag_started() || response.secondary_clicked() {
        response.request_focus();
    }
    let focused = response.has_focus();
    if focused {
        let filter =
            EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };
        ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
        let page = (text.height() / row_h) as i64 - 2;
        keys(&l, doc, look.popup, page.max(1), &mut out);
    }

    // ---- scrolling
    let rows_h = |n: u64| n as f64 * f64::from(row_h);
    if response.contains_pointer() {
        let d = ui.input(|i| i.smooth_scroll_delta());
        if d != Vec2::ZERO {
            doc.top -= f64::from(d.y);
            doc.left -= d.x;
            out.scrolled = true;
        }
    }
    if doc.reveal != Reveal::No {
        let line = doc.buffer.line_of(doc.cursor);
        let (y, h) = (rows_h(line), f64::from(text.height()));
        let margin = f64::from(row_h) * 2.0;
        let hidden = y < doc.top || y + f64::from(row_h) > doc.top + h;
        if doc.reveal == Reveal::Center && hidden {
            doc.top = y - h / 2.0;
        } else if y < doc.top + margin {
            doc.top = y - margin;
        } else if y + f64::from(row_h) + margin > doc.top + h {
            doc.top = y + f64::from(row_h) + margin - h;
        }
        let start = doc.buffer.line_start(line);
        let x = match doc.buffer.line_end(line) - start > LONG_LINE {
            true => (doc.cursor - start) as f32 * char_w,
            false => l.row(doc, line).x_of(doc.cursor),
        };
        let room = char_w * 6.0;
        if x < doc.left + room {
            doc.left = x - room;
        } else if x > doc.left + text.width() - room {
            doc.left = x - text.width() + room;
        }
        doc.width = doc.width.max(x);
        doc.reveal = Reveal::No;
    }
    let max_top = max_top(doc, row_h, text.height());
    doc.top = doc.top.clamp(0.0, max_top);
    doc.left = doc.left.clamp(0.0, (doc.width + char_w * 8.0 - text.width()).max(0.0));

    // ---- layout
    let first = (doc.top / f64::from(row_h)) as u64;
    let shown = (text.height() / row_h) as u64 + 2;
    let last = (first + shown).min(doc.buffer.lines());
    doc.prepare_colors(last);
    doc.view = first..last;
    doc.meaning.follow(&doc.buffer);
    let top = doc.top;
    let y_of = |line: u64| text.top() + (rows_h(line) - top) as f32;
    let rows: Vec<(u64, Row)> = (first..last).map(|n| (n, l.row(doc, n))).collect();
    for (n, r) in &rows {
        let len = doc.buffer.line_end(*n) - doc.buffer.line_start(*n);
        let w = if len > LONG_LINE { len as f32 * char_w } else { r.galley.size().x };
        doc.width = doc.width.max(w);
    }
    let x0 = text.left() - doc.left;

    // ---- pointer
    let offset_at = |doc: &Doc, p: Pos2| {
        let line = (f64::from(p.y - text.top()) + doc.top).max(0.0) / f64::from(row_h);
        let line = (line as u64).min(doc.buffer.lines() - 1);
        match rows.iter().find(|(n, _)| *n == line) {
            Some((_, r)) => r.at_x(p.x - x0),
            None => l.row(doc, line).at_x(p.x - x0),
        }
    };
    let bar = Rect::from_min_max(pos2(rect.right() - 12.0, rect.top()), rect.max);
    let on_text = |p: Pos2| p.x >= rect.left() + gutter - char_w && p.x < bar.left();
    let mods = ui.input(|i| i.modifiers);
    if let Some(p) = response.interact_pointer_pos().filter(|p| p.x < bar.left()) {
        let at = offset_at(doc, p);
        let aside = p.x < rect.left() + SIDE + 4.0;
        if aside && (response.clicked() || response.is_pointer_button_down_on()) {
            if response.clicked() {
                out.gutter = Some(doc.buffer.line_of(at));
            }
        } else if response.triple_clicked() || (response.clicked() && !on_text(p)) {
            doc.go(at, false);
            doc.select_line();
            doc.reveal = Reveal::No;
        } else if response.double_clicked() {
            let w = doc.word_at(at);
            (doc.anchor, doc.cursor) = (w.start, w.end);
        } else if response.clicked() && mods.command {
            out.jump = Some(at);
        } else if response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed())
        {
            doc.go(at, mods.shift);
            doc.reveal = Reveal::No;
            doc.goal = None;
        } else if response.dragged_by(egui::PointerButton::Primary) {
            doc.go(at, true);
            // Past the edge, keep scrolling.
            let past = (p.y - text.bottom()).max(0.0) + (p.y - text.top()).min(0.0);
            doc.top = (doc.top + f64::from(past) * 0.2).clamp(0.0, max_top);
            doc.reveal = Reveal::No;
            ui.ctx().request_repaint();
        } else if response.secondary_clicked() {
            let sel = doc.selection();
            if !(sel.start..=sel.end).contains(&at) {
                doc.go(at, false);
            }
        }
    }
    if let Some(p) = response.hover_pos().filter(|p| on_text(*p)) {
        ui.ctx().set_cursor_icon(if mods.command {
            CursorIcon::PointingHand
        } else {
            CursorIcon::Text
        });
        let line = ((f64::from(p.y - text.top()) + doc.top) / f64::from(row_h)) as u64;
        // Only over actual text, not the empty space after it.
        if let Some((_, r)) = rows.iter().find(|(n, _)| *n == line)
            && p.x - x0 < r.x + r.galley.size().x
        {
            out.hover = Some((offset_at(doc, p), pos2(p.x, y_of(line) + row_h)));
        }
    }

    // Where a click would put a breakpoint.
    let aside = |p: &Pos2| p.x < rect.left() + SIDE + 4.0;
    let pointed = response.hover_pos().filter(aside).map(|p| {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        ((f64::from(p.y - text.top()) + doc.top).max(0.0) / f64::from(row_h)) as u64
    });

    // ---- painting
    let p = ui.painter_at(rect);
    let tp = ui.painter_at(Rect::from_min_max(pos2(text.left() - 1.0, rect.top()), text.max));
    let sel = doc.selection();
    let cursor_line = doc.buffer.line_of(doc.cursor);
    let mid = (row_h - rows.first().map_or(row_h, |(_, r)| r.galley.size().y)) / 2.0;
    let brackets = doc.brackets().filter(|_| focused && !doc.has_selection());
    for (n, r) in &rows {
        let y = y_of(*n);
        let band = |a: f32, b: f32| Rect::from_min_max(pos2(x0 + a, y), pos2(x0 + b, y + row_h));
        let (start, end) = (doc.buffer.line_start(*n), doc.buffer.line_end(*n));
        let here = look.here.filter(|h| u64::from(h.0) == *n);
        if let Some((_, first)) = here {
            let whole = Rect::from_min_max(pos2(rect.left(), y), pos2(bar.left(), y + row_h));
            let color = if first { theme::AMBER } else { theme::SLATE };
            p.rect_filled(whole, 0, color.gamma_multiply(0.18));
        } else if *n == cursor_line && sel.is_empty() {
            let whole = Rect::from_min_max(pos2(rect.left(), y), pos2(bar.left(), y + row_h));
            p.rect_filled(whole, 0, Color32::from_rgb(0x22, 0x1d, 0x1a));
        }
        if let Some((needle, fold)) = look.needle.filter(|(s, _)| !s.is_empty()) {
            let hay = r.bare.as_deref().unwrap_or(r.galley.text());
            let (hay, find) = match fold {
                true => (hay.to_ascii_lowercase(), needle.to_ascii_lowercase()),
                false => (hay.to_string(), needle.to_string()),
            };
            let mut own = std::borrow::Cow::Borrowed(&r.offs);
            if r.bare.is_some() {
                own.to_mut().dedup();
            }
            for (i, _) in hay.match_indices(&find) {
                let from = hay[..i].chars().count();
                let at = |c: usize| r.start + u64::from(own[c.min(own.len() - 1)]);
                let to = from + find.chars().count();
                tp.rect_filled(band(r.x_from(at(from)), r.x_of(at(to))), 2, theme::MATCH);
            }
        }
        if sel.start <= end && sel.end > start && !sel.is_empty() {
            let a = if sel.start > start { r.x_from(sel.start) } else { 0.0 };
            // Selected line breaks show as a sliver after the text.
            let b = if sel.end <= end { r.x_of(sel.end) } else { r.x_of(end) + char_w * 0.6 };
            tp.rect_filled(band(a, b), 0, theme::SELECTION);
        }
        for at in brackets.iter().flat_map(|(a, b)| [*a, *b]).filter(|b| (start..end).contains(b)) {
            let b = band(r.x_from(at), r.x_of(at + 1));
            tp.rect_stroke(
                b.shrink2(vec2(0.0, 2.0)),
                2,
                Stroke::new(1.0, theme::BORDER_STRONG),
                egui::StrokeKind::Inside,
            );
        }
        tp.galley(pos2(x0 + r.x, y + mid), r.galley.clone(), theme::TEXT);

        let mut worst: Option<Severity> = None;
        for d in look.marks.iter().filter(|d| d.lines.contains(n)) {
            if d.lines.start() == n && worst.is_none_or(|w| d.severity < w) {
                worst = Some(d.severity);
            }
            let a = if d.lines.start() == n { d.at.start } else { start };
            let b = if d.lines.end() == n { d.at.end } else { end };
            let (a, b) = (r.x_from(a), r.x_of(b));
            wave(&tp, x0 + a, x0 + b.max(a + char_w), y + row_h - 3.0, color_of(d.severity));
        }
        let color = match worst {
            Some(s) => color_of(s),
            None if *n == cursor_line => theme::TEXT2,
            None => theme::FAINT,
        };
        let dot = pos2(rect.left() + 10.0, y + row_h / 2.0);
        let size = (row_h * 0.27).min(5.5);
        if let Some((b, placed)) = look.breaks.iter().find(|(b, _)| u64::from(b.line) == *n) {
            crate::debug::dot_at(&p, dot, size, b, *placed);
        } else if pointed == Some(*n) {
            p.circle_filled(dot, size, theme::RED.gamma_multiply(0.35));
        }
        if let Some((_, first)) = here {
            let color = if first { theme::AMBER } else { theme::SLATE };
            let (w, h) = (size * 0.9, size * 0.8);
            let points =
                vec![dot + vec2(-w * 0.6, -h), dot + vec2(w, 0.0), dot + vec2(-w * 0.6, h)];
            p.add(egui::Shape::convex_polygon(points, color, Stroke::new(1.0, theme::WINDOW)));
        }
        let right = rect.left() + gutter - char_w * 1.5;
        p.text(
            pos2(right, y + row_h / 2.0),
            egui::Align2::RIGHT_CENTER,
            n + 1,
            font.clone(),
            color,
        );
    }

    let cx = match rows.iter().find(|(n, _)| *n == cursor_line) {
        Some((_, r)) => x0 + r.x_of(doc.cursor),
        None => x0,
    };
    let cy = y_of(cursor_line);
    out.cursor = pos2(cx, cy + row_h);
    if focused && rect.contains(pos2(rect.center().x, cy)) {
        let c = Rect::from_min_size(pos2(cx - 0.5, cy + 2.0), vec2(1.8, row_h - 4.0));
        tp.rect_filled(c, 0, if doc.can_edit() { theme::CORAL } else { theme::FAINT });
        ui.output_mut(|o| {
            o.ime = Some(egui::output::IMEOutput {
                purpose: Default::default(),
                rect: text,
                cursor_rect: c,
                should_interrupt_composition: false,
            });
        });
    }
    if doc.left > 0.0 {
        p.vline(text.left() - 1.0, rect.y_range(), Stroke::new(1.0, theme::BORDER));
    }
    if let Some(done) = doc.buffer.loading() {
        let w = Rect::from_min_size(rect.min, vec2(rect.width() * done, 2.0));
        p.rect_filled(w, 0, theme::CORAL);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    }
    scroll_bar(ui, id, bar, doc, look, row_h, text.height());
    side_scroll_bar(ui, id, text, doc);
    response.context_menu(menu);
    out
}

fn wave(p: &egui::Painter, a: f32, b: f32, y: f32, color: Color32) {
    let clip = p.clip_rect();
    let (a, b) = (a.max(clip.left() - 4.0), b.min(clip.right() + 4.0));
    let n = ((b - a) / 2.0).max(0.0) as usize;
    let points: Vec<Pos2> =
        (0..=n).map(|i| pos2(a + i as f32 * 2.0, y + if i % 2 == 0 { 0.0 } else { 2.0 })).collect();
    if points.len() > 1 {
        p.add(egui::Shape::line(points, Stroke::new(1.0, color)));
    }
}

/// The last line can go up to the top, unless everything fits anyway.
fn max_top(doc: &Doc, row_h: f32, view: f32) -> f64 {
    let rows = doc.buffer.lines() as f64;
    if rows * f64::from(row_h) <= f64::from(view) { 0.0 } else { (rows - 1.0) * f64::from(row_h) }
}

fn scroll_bar(ui: &Ui, id: Id, bar: Rect, doc: &mut Doc, look: &Look, row_h: f32, view: f32) {
    let max_top = max_top(doc, row_h, view);
    let total = max_top + f64::from(view);
    let p = ui.painter();
    for d in look.marks {
        let t = *d.lines.start() as f64 * f64::from(row_h) / total;
        let y = bar.top() + (t * f64::from(bar.height())) as f32;
        p.rect_filled(
            Rect::from_min_size(pos2(bar.left() + 2.0, y), vec2(8.0, 2.0)),
            0,
            color_of(d.severity),
        );
    }
    if max_top <= 0.0 {
        return;
    }
    let h = ((f64::from(view) / total) as f32 * bar.height()).max(28.0);
    let free = bar.height() - h;
    let y = bar.top() + (doc.top / max_top) as f32 * free;
    let handle = Rect::from_min_size(pos2(bar.left() + 2.0, y), vec2(8.0, h));
    let r = ui.interact(bar, id.with("bar"), Sense::click_and_drag());
    if let Some(at) = r.interact_pointer_pos() {
        // Grab the handle where it is, or jump to where the click was.
        let grab_id = id.with("grab");
        if ui.input(|i| i.pointer.any_pressed()) {
            let grab = if handle.y_range().contains(at.y) { at.y - handle.top() } else { h / 2.0 };
            ui.data_mut(|d| d.insert_temp(grab_id, grab));
        }
        let grab: f32 = ui.data(|d| d.get_temp(grab_id)).unwrap_or(h / 2.0);
        doc.top = (f64::from((at.y - grab - bar.top()) / free) * max_top).clamp(0.0, max_top);
        ui.ctx().request_repaint();
    }
    let lit = r.hovered() || r.dragged();
    p.rect_filled(
        handle,
        4,
        if lit { theme::BORDER_STRONG } else { theme::BORDER }.gamma_multiply(0.9),
    );
}

fn side_scroll_bar(ui: &Ui, id: Id, text: Rect, doc: &mut Doc) {
    let max = doc.width + 60.0 - text.width();
    if max <= 0.0 {
        return;
    }
    let bar = Rect::from_min_max(pos2(text.left(), text.bottom() - 10.0), text.max);
    let w = (text.width() / (max + text.width()) * bar.width()).max(28.0);
    let free = bar.width() - w;
    let handle = Rect::from_min_size(
        pos2(bar.left() + doc.left / max * free, bar.top() + 2.0),
        vec2(w, 6.0),
    );
    let r = ui.interact(handle, id.with("side"), Sense::drag());
    if r.dragged() {
        doc.left = (doc.left + r.drag_delta().x / free.max(1.0) * max).max(0.0);
    }
    let lit = r.hovered() || r.dragged();
    ui.painter().rect_filled(
        handle,
        3,
        if lit { theme::BORDER_STRONG } else { theme::BORDER }.gamma_multiply(0.9),
    );
}

/// Moves up or down `n` lines, holding on to the column.
fn vertical(l: &Layout, doc: &mut Doc, n: i64, select: bool) {
    let line = doc.buffer.line_of(doc.cursor);
    let x = doc.goal.unwrap_or_else(|| l.row(doc, line).x_of(doc.cursor));
    let to = line.saturating_add_signed(n).min(doc.buffer.lines() - 1);
    let at = match (to == line, n < 0) {
        (true, true) => 0,
        (true, false) => doc.buffer.len(),
        _ => l.row(doc, to).at_x(x),
    };
    doc.go(at, select);
    doc.goal = Some(x);
}

fn keys(l: &Layout, doc: &mut Doc, popup: bool, page: i64, out: &mut Out) {
    let events = l.ui.input(|i| {
        i.filtered_events(&EventFilter {
            tab: true,
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: true,
        })
    });
    for e in events {
        match e {
            Event::Copy => {
                let had = doc.has_selection();
                let keep = (doc.anchor, doc.cursor);
                if !had {
                    doc.select_line();
                }
                if let Some(t) = doc.selected_text() {
                    l.ui.ctx().copy_text(t);
                }
                (doc.anchor, doc.cursor) = keep;
            }
            Event::Cut => {
                if let Some(t) = doc.cut() {
                    l.ui.ctx().copy_text(t);
                }
            }
            Event::Paste(t) => doc.insert(&t),
            Event::Text(t) | Event::Ime(ImeEvent::Commit(t))
                if !t.is_empty() && t != "\n" && t != "\r" =>
            {
                if doc.can_edit() {
                    doc.type_text(&t);
                    out.typed = t.chars().last();
                }
            }
            Event::Key { key, pressed: true, modifiers, .. } => {
                key_press(l, doc, popup, page, key, modifiers, out)
            }
            _ => {}
        }
    }
}

fn key_press(
    l: &Layout,
    doc: &mut Doc,
    popup: bool,
    page: i64,
    key: Key,
    m: Modifiers,
    out: &mut Out,
) {
    if popup && !m.any() {
        let hit = match key {
            Key::ArrowUp => Some(PopupKey::Up),
            Key::ArrowDown => Some(PopupKey::Down),
            Key::Enter | Key::Tab => Some(PopupKey::Accept),
            Key::Escape => Some(PopupKey::Close),
            _ => None,
        };
        if hit.is_some() {
            out.popup_key = hit;
            return;
        }
    }
    let word = m.command || m.ctrl || (m.alt && cfg!(target_os = "macos"));
    match key {
        Key::ArrowLeft => doc.step(if word { Move::WordLeft } else { Move::Left }, m.shift),
        Key::ArrowRight => doc.step(if word { Move::WordRight } else { Move::Right }, m.shift),
        Key::ArrowUp if m.alt => doc.move_lines(false),
        Key::ArrowDown if m.alt => doc.move_lines(true),
        Key::ArrowUp if word => doc.top -= 60.0,
        Key::ArrowDown if word => doc.top += 60.0,
        Key::ArrowUp => vertical(l, doc, -1, m.shift),
        Key::ArrowDown => vertical(l, doc, 1, m.shift),
        Key::PageUp => vertical(l, doc, -page, m.shift),
        Key::PageDown => vertical(l, doc, page, m.shift),
        Key::Home => doc.step(if word { Move::Top } else { Move::Home }, m.shift),
        Key::End => doc.step(if word { Move::Bottom } else { Move::End }, m.shift),
        Key::Enter if !m.command => doc.enter(),
        Key::Backspace => doc.backspace(word),
        Key::Delete => doc.delete(word),
        Key::Tab if m.shift => doc.dedent_lines(),
        Key::Tab if !m.any() => doc.tab(),
        Key::Escape => {
            doc.anchor = doc.cursor;
        }
        _ => {}
    }
}

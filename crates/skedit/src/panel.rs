//! The panel at the bottom: build output and terminals, with tabs down the side.

use crate::app::{Act, App};
use crate::commands::Cmd;
use crate::icons::{self, Icon};
use crate::terminal::{self, Block, Screen, Spec, Terminal};
use crate::theme;
use crate::widgets::{self, MenuItem, item, menu_line};
use crate::{checks, debug, keys, launch, output, perf};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor};
use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, Event, EventFilter, FontId, Id, Key, Layout,
    PointerButton, Pos2, Rect, Response, ScrollArea, Sense, Stroke, Ui, pos2, vec2,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Slot {
    #[default]
    Output,
    Terminal(u64),
    /// What the debugger says.
    Console,
    Performance,
    /// What checkers and language servers found.
    Problems,
}

pub struct Panel {
    pub open: bool,
    pub slot: Slot,
    /// Tabs with names, not just icons.
    pub wide: bool,
    pub terminals: Vec<Terminal>,
    next: u64,
    /// Columns and lines the last terminal had, a good guess for the next.
    grid: (u16, u16),
    /// Characters the font has at the width of all others, and the font size
    /// that is about.
    regular: (f32, HashMap<char, bool>),
}

impl Default for Panel {
    fn default() -> Self {
        Panel {
            open: false,
            slot: Slot::Output,
            wide: true,
            terminals: vec![],
            next: 1,
            grid: (100, 12),
            regular: (0.0, HashMap::new()),
        }
    }
}

impl Panel {
    pub fn show(&mut self, slot: Slot) {
        self.open = true;
        self.slot = slot;
        if let Some(t) = self.current() {
            t.wants_focus = true;
        }
    }

    pub fn current(&mut self) -> Option<&mut Terminal> {
        let Slot::Terminal(id) = self.slot else { return None };
        self.terminals.iter_mut().find(|t| t.id == id)
    }

    /// The keyboard is in a terminal.
    pub fn focused(&self, ctx: &egui::Context) -> bool {
        let Slot::Terminal(id) = self.slot else { return false };
        self.open && ctx.memory(|m| m.has_focus(terminal_id(id)))
    }

    /// Goes to a neighbour, or to the output when that was the last one.
    pub fn close(&mut self, id: u64) {
        let Some(i) = self.terminals.iter().position(|t| t.id == id) else { return };
        self.terminals.remove(i);
        if self.slot == Slot::Terminal(id) {
            let near = self.terminals.get(i).or(self.terminals.last()).map(|t| t.id);
            self.slot = near.map_or(Slot::Output, Slot::Terminal);
            if let Some(t) = self.current() {
                t.wants_focus = true;
            }
        }
    }
}

fn terminal_id(id: u64) -> Id {
    Id::unique(("terminal", id))
}

impl App {
    pub fn start_terminal(&mut self, spec: Spec, name: Option<String>) -> Option<&mut Terminal> {
        theme::add_symbols(&self.ctx, &self.settings);
        let id = self.panel.next;
        let t = Terminal::start(id, spec, &self.settings.shell, self.panel.grid, &self.ctx);
        match t {
            Ok(mut t) => {
                self.panel.next += 1;
                t.name = name;
                self.panel.terminals.push(t);
                self.panel.show(Slot::Terminal(id));
                self.panel.terminals.last_mut()
            }
            Err(e) => {
                self.fail(e);
                None
            }
        }
    }

    /// A shell, in the folder that makes the most sense.
    pub fn new_terminal(&mut self, dir: Option<PathBuf>) {
        let here = || self.docs.get(self.active)?.path.as_ref()?.parent().map(Path::to_path_buf);
        let dir = dir.or_else(|| self.folder.clone()).or_else(here);
        let dir = dir.or_else(skedit_core::dirs::home);
        self.start_terminal(Spec { dir, ..Spec::default() }, None);
    }

    /// Shells that are done take their tab with them. Programs leave theirs, with
    /// what they said.
    pub fn poll_terminals(&mut self) {
        let over = |t: &Terminal| t.name.is_none() && t.screen.lock().ended.is_some();
        let gone: Vec<u64> =
            self.panel.terminals.iter().filter(|t| over(t)).map(|t| t.id).collect();
        for id in gone {
            let was = self.panel.slot == Slot::Terminal(id);
            self.panel.close(id);
            if was && self.panel.slot == Slot::Output {
                self.panel.open = false;
                self.focus_editor = true;
            }
        }
    }

    pub fn browse(&mut self, url: &str) {
        match launch::browse(url) {
            Ok(()) => self.say(format!("Opened {url}")),
            Err(e) => self.fail(e),
        }
    }

    /// Opens what a word in a terminal is about.
    pub fn follow(&mut self, word: &str, dir: Option<&Path>) {
        if word.starts_with("http://") || word.starts_with("https://") {
            return self.browse(word);
        }
        let root = self.ws.as_ref().map(|w| w.root.clone());
        let dirs: Vec<&Path> = dir.into_iter().chain(root.as_deref()).collect();
        if let Some((p, line, col)) = terminal::file_at(word, &dirs) {
            self.open_at(&p, u64::from(line - 1), u64::from(col - 1));
        }
    }
}

pub fn show(ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) {
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    let wide = app.panel.wide;
    let frame = egui::Frame::new().fill(theme::PANEL);
    let side = egui::Panel::left(if wide { "terminal tabs" } else { "terminal icons" });
    let side = if wide {
        side.default_size(210.0).size_range(130.0..=420.0)
    } else {
        side.exact_size(42.0).resizable(false)
    };
    let side = side.frame(frame).show(ui, |ui| tabs(ui, app, acts)).response;
    // Whoever clicks something here wants to go on typing.
    if side.contains_pointer()
        && ui.input(|i| i.pointer.primary_released())
        && let Some(t) = app.panel.current()
    {
        t.wants_focus = true;
    }
    egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::WINDOW)).show(ui, |ui| {
        let size = app.settings.font_size - 1.0;
        let dialog = app.dialog.is_some() || app.palette.is_some();
        match app.panel.slot {
            Slot::Output => output::show(ui, app, acts),
            Slot::Console => debug::console(ui, app),
            Slot::Performance => perf::show(ui, app, acts),
            Slot::Problems => checks::show(ui, app, acts),
            Slot::Terminal(id) => {
                let Panel { terminals, grid, regular, .. } = &mut app.panel;
                if let Some(t) = terminals.iter_mut().find(|t| t.id == id) {
                    t.wants_focus &= !dialog;
                    ended(ui, t, acts);
                    *grid = view(ui, t, size, regular, acts);
                }
            }
        }
    });
}

// ---- tabs

fn took(d: Duration) -> String {
    match d.as_secs_f32() {
        s if s < 10.0 => format!("{s:.1}s"),
        s if s < 60.0 => format!("{s:.0}s"),
        s => format!("{}m {:02}s", s as u64 / 60, s as u64 % 60),
    }
}

fn status(b: &Block) -> Color32 {
    match b {
        b if b.running() => theme::CORAL,
        b if b.failed() => theme::RED,
        _ => theme::OLIVE,
    }
}

struct Tab<'a> {
    icon: Icon,
    color: Color32,
    title: &'a str,
    sub: &'a str,
    on: bool,
}

struct Hit {
    response: Response,
    close: bool,
}

fn tab(ui: &mut Ui, wide: bool, closes: bool, t: &Tab) -> Hit {
    let height = if wide && !t.sub.is_empty() { 42.0 } else { 34.0 };
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    let inner = rect.shrink2(vec2(5.0, 1.0));
    if t.on {
        ui.painter().rect_filled(inner, 6, theme::CORAL_DIM);
    } else if response.hovered() {
        ui.painter().rect_filled(inner, 6, theme::HOVER);
    }
    if !wide {
        icons::paint_in(ui.painter(), t.icon, rect, 16.0, t.color);
        return Hit { response: response.on_hover_text(t.title), close: false };
    }
    icons::paint(ui.painter(), t.icon, pos2(rect.left() + 20.0, rect.center().y), 15.0, t.color);
    let color = if t.on { theme::TEXT } else { theme::TEXT2 };
    let over = ui.rect_contains_pointer(rect);
    let room = rect.width() - 44.0 - if closes && (over || t.on) { 22.0 } else { 0.0 };
    let title = widgets::fit(ui, t.title, theme::ui(13.0), color, room);
    let y =
        if t.sub.is_empty() { rect.center().y - title.size().y / 2.0 } else { rect.top() + 5.0 };
    ui.painter().galley(pos2(rect.left() + 34.0, y), title, color);
    if !t.sub.is_empty() {
        // The end of a path says more than its start.
        let font = theme::mono(10.5);
        let fits = (room / ui.fonts_mut(|f| f.glyph_width(&font, '0'))) as usize;
        let extra = t.sub.chars().count().saturating_sub(fits);
        let end: String = t.sub.chars().skip(extra + 1).collect();
        let sub = if extra > 0 { &format!("…{end}") } else { t.sub };
        let sub = widgets::fit(ui, sub, font, theme::FAINT, room);
        ui.painter().galley(pos2(rect.left() + 34.0, rect.top() + 22.0), sub, theme::FAINT);
    }
    let mut close = false;
    if closes && over {
        let x =
            Rect::from_center_size(pos2(rect.right() - 17.0, rect.center().y), vec2(18.0, 18.0));
        let r = ui.interact(x, response.id.with("close"), Sense::click());
        if r.hovered() {
            ui.painter().rect_filled(x, 4, theme::BORDER);
        }
        icons::paint(ui.painter(), icons::X, x.center(), 12.0, theme::TEXT3);
        close = r.clicked();
    }
    let close = close || (closes && response.middle_clicked());
    Hit { response, close }
}

fn tabs(ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) {
    let wide = app.panel.wide;
    ui.add_space(4.0);
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 28.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.add_space(8.0);
            let tip = if wide { "Only icons" } else { "Show names" };
            if widgets::icon_button(ui, icons::PANEL_LEFT, tip).clicked() {
                app.panel.wide = !wide;
            }
            if wide {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(8.0);
                    if widgets::icon_button(ui, icons::X, "Hide  Ctrl+J").clicked() {
                        acts.push(Act::Cmd(Cmd::TogglePanel));
                    }
                    if widgets::icon_button(ui, icons::PLUS, "New terminal").clicked() {
                        acts.push(Act::NewTerminal(None));
                    }
                });
            }
        },
    );
    ui.add_space(2.0);
    if !wide && tab(ui, false, false, &plus()).response.clicked() {
        acts.push(Act::NewTerminal(None));
    }
    let color = match app.output.result {
        _ if app.busy() => theme::CORAL,
        Some((true, _)) => theme::OLIVE,
        Some((false, _)) => theme::RED,
        None => theme::TEXT3,
    };
    let t = Tab {
        icon: icons::HAMMER,
        color,
        title: "Build output",
        sub: "",
        on: app.panel.slot == Slot::Output,
    };
    if tab(ui, wide, false, &t).response.clicked() {
        app.panel.show(Slot::Output);
    }
    let (errors, warnings) = app.checks.count();
    let sub = match (errors, warnings) {
        (0, 0) => String::new(),
        (0, w) => crate::projects::plural(w, "warning"),
        (e, 0) => crate::projects::plural(e, "error"),
        (e, w) => format!(
            "{}, {}",
            crate::projects::plural(e, "error"),
            crate::projects::plural(w, "warning")
        ),
    };
    let t = Tab {
        icon: icons::ALERT,
        color: match (errors, warnings) {
            (0, 0) => theme::TEXT3,
            (0, _) => theme::AMBER,
            _ => theme::RED,
        },
        title: "Problems",
        sub: &sub,
        on: app.panel.slot == Slot::Problems,
    };
    if tab(ui, wide, false, &t).response.clicked() {
        app.panel.show(Slot::Problems);
    }
    if let Some(p) = &app.running.perf {
        let summary = perf::summary(p);
        let t = Tab {
            icon: icons::ACTIVITY,
            color: if p.over() { theme::TEXT3 } else { theme::CORAL },
            title: "Performance",
            sub: &summary,
            on: app.panel.slot == Slot::Performance,
        };
        if tab(ui, wide, false, &t).response.clicked() {
            app.panel.show(Slot::Performance);
        }
    }
    if app.running.debug.is_some() {
        let t = Tab {
            icon: icons::BUG,
            color: if app.debugging() { theme::CORAL } else { theme::TEXT3 },
            title: "Debug console",
            sub: "",
            on: app.panel.slot == Slot::Console,
        };
        if tab(ui, wide, false, &t).response.clicked() {
            app.panel.show(Slot::Console);
        }
    }
    let (mut shown, mut closed) = (None, None);
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let slot = app.panel.slot;
        for t in &mut app.panel.terminals {
            let title = t.title();
            let screen = t.screen.clone();
            let s = screen.lock();
            let last = s.blocks.iter().rev().find(|b| b.started.is_some());
            let program = t.name.is_some();
            let color = match (program, s.ended, last) {
                (true, None, _) => theme::CORAL,
                (true, Some(Some(0)), _) => theme::OLIVE,
                (true, ..) => theme::RED,
                (_, _, Some(b)) if b.running() || b.failed() => status(b),
                _ => theme::TEXT3,
            };
            let dir = s.dir.as_deref().map(skedit_core::dirs::shorten).unwrap_or_default();
            let commands = s.blocks.iter().filter(|b| b.started.is_some()).count();
            let look = Tab {
                icon: if program { icons::PLAY } else { icons::TERMINAL },
                color,
                title: if title.is_empty() { "Terminal" } else { &title },
                sub: if program { "" } else { &dir },
                on: slot == Slot::Terminal(t.id),
            };
            let hit = tab(ui, wide, true, &look);
            // The arrow is where the icon was, for as long as you point at it.
            let mut fold = false;
            if wide && commands > 0 {
                let r = hit.response.rect;
                let arrow =
                    Rect::from_center_size(pos2(r.left() + 20.0, r.center().y), vec2(24.0, 24.0));
                let a = ui.interact(arrow, hit.response.id.with("fold"), Sense::click());
                if a.hovered() || t.listed {
                    let fill = if look.on { theme::CORAL_DIM } else { theme::PANEL };
                    ui.painter().rect_filled(arrow.shrink(3.0), 4, fill);
                    let icon = if t.listed { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT };
                    icons::paint_in(ui.painter(), icon, arrow, 14.0, color);
                }
                fold = a.on_hover_text("The commands in here").clicked();
            }
            if hit.close {
                closed = Some(t.id);
            } else if fold {
                t.listed = !t.listed;
            } else if hit.response.clicked() {
                shown = Some(t.id);
            }
            hit.response.context_menu(|ui| {
                if !program && item(ui, MenuItem::new(icons::PLUS, "New terminal here")) {
                    acts.push(Act::NewTerminal(s.dir.clone()));
                }
                if let Some(b) = last {
                    copy_items(ui, &s, b.id);
                    menu_line(ui);
                }
                if item(ui, MenuItem::new(icons::X, "Close")) {
                    closed = Some(t.id);
                }
            });
            if wide && t.listed {
                for b in s.blocks.iter().rev().filter(|b| b.started.is_some()).take(50) {
                    if command(ui, &s, b) {
                        shown = Some(t.id);
                        // Its prompt goes to the top.
                        acts.push(Act::ScrollTerminal(t.id, b.prompt));
                    }
                }
                ui.add_space(4.0);
            }
        }
    });
    if let Some(id) = closed {
        acts.push(Act::CloseTerminal(id));
    } else if let Some(id) = shown {
        app.panel.show(Slot::Terminal(id));
    }
}

fn plus() -> Tab<'static> {
    Tab { icon: icons::PLUS, color: theme::TEXT3, title: "New terminal", sub: "", on: false }
}

/// One command under its terminal. True when it was clicked.
fn command(ui: &mut Ui, s: &Screen, b: &Block) -> bool {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 23.0), Sense::click());
    let over = ui.rect_contains_pointer(rect);
    if over {
        ui.painter().rect_filled(rect.shrink2(vec2(5.0, 0.0)), 5, theme::HOVER);
    }
    let mid = rect.center().y;
    ui.painter().circle_filled(pos2(rect.left() + 38.0, mid), 2.5, status(b));
    let mut right = rect.right() - 12.0;
    if over {
        for (icon, tip, output) in
            [(icons::COPY, "Copy output", true), (icons::TERMINAL, "Copy command", false)]
        {
            let at = Rect::from_center_size(pos2(right - 7.0, mid), vec2(20.0, 20.0));
            let c = ui.interact(at, r.id.with(tip), Sense::click());
            let color = if c.hovered() { theme::CORAL } else { theme::TEXT3 };
            icons::paint_in(ui.painter(), icon, at, 13.0, color);
            if c.on_hover_text(tip).clicked() {
                copy(ui, s, b.id, !output, output);
            }
            right -= 22.0;
        }
    } else {
        let time = b.took.or(b.started.map(|s| s.elapsed())).unwrap_or_default();
        // Most commands are instant. That needs no saying.
        if b.running() || time.as_secs_f32() >= 0.1 {
            let font = theme::mono(10.5);
            let at = pos2(right, mid);
            let r = widgets::text_at(ui, at, Align2::RIGHT_CENTER, &took(time), font, theme::FAINT);
            right = r.left() - 6.0;
        }
    }
    let line = b.command.lines().next().unwrap_or("…");
    let left = rect.left() + 48.0;
    let text = widgets::fit(ui, line, theme::mono(11.5), theme::TEXT3, right - left);
    let cut = text.elided || b.command.lines().nth(1).is_some();
    ui.painter().galley(pos2(left, mid - text.size().y / 2.0), text, theme::TEXT3);
    if b.running() {
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }
    let clicked = r.clicked();
    if cut {
        // Beside it, not over the ones below.
        let mut tip = egui::Tooltip::for_enabled(&r);
        tip.popup = tip.popup.align(egui::RectAlign::RIGHT_START).gap(8.0);
        tip.show(|ui| ui.label(&b.command));
    }
    r.context_menu(|ui| copy_items(ui, s, b.id));
    clicked
}

fn copy_items(ui: &mut Ui, s: &Screen, id: u64) {
    if item(ui, MenuItem::new(icons::TERMINAL, "Copy command")) {
        copy(ui, s, id, true, false);
    }
    if item(ui, MenuItem::new(icons::COPY, "Copy output")) {
        copy(ui, s, id, false, true);
    }
    if item(ui, MenuItem::new(icons::COPY, "Copy both")) {
        copy(ui, s, id, true, true);
    }
}

fn copy(ui: &Ui, s: &Screen, id: u64, command: bool, output: bool) {
    let Some(b) = s.blocks.iter().find(|b| b.id == id) else { return };
    let mut text = String::new();
    if command {
        text.push_str(&b.command);
    }
    if output && let Some((out, _)) = s.output(id) {
        if command {
            text = format!("$ {text}\n");
        }
        text.push_str(&out);
    }
    ui.ctx().copy_text(text);
}

// ---- the screen

/// What a program that is done has to say for itself.
fn ended(ui: &mut Ui, t: &Terminal, acts: &mut Vec<Act>) {
    let s = t.screen.lock();
    let Some(code) = s.ended else { return };
    let time = took(s.took);
    drop(s);
    egui::Panel::bottom("ended").exact_size(34.0).show_separator_line(false).show(ui, |ui| {
        ui.horizontal_centered(|ui| {
            ui.add_space(14.0);
            let (text, color) = match code {
                Some(0) => (format!("finished · {time}"), theme::OLIVE),
                Some(c) => (format!("exit code {c} · {time}"), theme::RED),
                None => (format!("stopped · {time}"), theme::AMBER),
            };
            widgets::chip(ui, &text, color, true);
            ui.add_space(8.0);
            if ui.button("Run again").clicked() {
                acts.push(Act::Restart(t.id));
            }
        });
    });
}

const PALETTE: [u32; 16] = [
    0x3a3633, 0xd97070, 0x96b375, 0xddb060, 0x7c9cc4, 0xb98cb5, 0x7fb3aa, 0xb5ada4, //
    0x6b6560, 0xe88f8f, 0xb2cc93, 0xebc985, 0x9db8da, 0xd0a8cc, 0x9fcfc6, 0xf2ede6,
];

fn hex(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

fn color(c: Color, bold: bool, set: &Colors) -> Color32 {
    let index = match c {
        Color::Spec(c) => return Color32::from_rgb(c.r, c.g, c.b),
        Color::Indexed(i) => usize::from(i),
        Color::Named(n) => n as usize,
    };
    if let Some(c) = set[index] {
        return Color32::from_rgb(c.r, c.g, c.b);
    }
    match index {
        // There is no bold font. Brighter is the next best thing.
        i @ 0..8 if bold => hex(PALETTE[i + 8]),
        i @ 0..16 => hex(PALETTE[i]),
        i @ 16..232 => {
            let level = |n: usize| if n == 0 { 0 } else { 55 + n as u8 * 40 };
            let i = i - 16;
            Color32::from_rgb(level(i / 36), level(i / 6 % 6), level(i % 6))
        }
        i @ 232..256 => Color32::from_gray(8 + (i as u8 - 232) * 10),
        i if i == NamedColor::Background as usize => theme::WINDOW,
        i if i == NamedColor::DimForeground as usize => theme::TEXT3,
        i if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) => {
            hex(PALETTE[i - NamedColor::DimBlack as usize]).gamma_multiply(0.7)
        }
        _ => theme::TEXT,
    }
}

/// Which cell a point on the screen is in, and which half of it.
struct Place {
    origin: Pos2,
    cell: egui::Vec2,
    cols: usize,
    lines: usize,
}

impl Place {
    fn at(&self, p: Pos2) -> (usize, usize, Side) {
        let x = ((p.x - self.origin.x) / self.cell.x).max(0.0);
        let col = (x as usize).min(self.cols - 1);
        let row = (((p.y - self.origin.y) / self.cell.y).max(0.0) as usize).min(self.lines - 1);
        let right = x - col as f32 > 0.5;
        (col, row, if right { Side::Right } else { Side::Left })
    }
}

/// Draws a terminal and passes on what is typed. Returns its columns and lines.
fn view(
    ui: &mut Ui,
    t: &mut Terminal,
    size: f32,
    regular: &mut (f32, HashMap<char, bool>),
    acts: &mut Vec<Act>,
) -> (u16, u16) {
    let rect = ui.available_rect_before_wrap();
    let id = terminal_id(t.id);
    let r = ui.interact(rect, id, Sense::click_and_drag());
    ui.advance_cursor_after_rect(rect);
    let font = theme::mono(size);
    let (w, h) = ui.fonts_mut(|f| (f.glyph_width(&font, '0'), f.row_height(&font)));
    if regular.0 != size {
        *regular = (size, HashMap::new());
    }
    let cell = vec2(w, h.ceil());
    let inner = Rect::from_min_max(rect.min + vec2(14.0, 4.0), rect.max - vec2(12.0, 4.0));
    let cols = ((inner.width() / cell.x) as u16).clamp(2, 1000);
    let lines = ((inner.height() / cell.y) as u16).clamp(1, 500);
    t.resize(cols, lines, (cell.x, cell.y));
    let place = Place { origin: inner.min, cell, cols: cols.into(), lines: lines.into() };

    if std::mem::take(&mut t.wants_focus) || r.clicked() || r.drag_started() {
        r.request_focus();
    }
    let focused = r.has_focus();
    let filter =
        EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };
    if focused {
        ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
        typing(ui, t, filter);
    }
    pointer(ui, t, &r, &place, acts);

    let screen = t.screen.clone();
    let s = screen.lock();
    let content = s.term.renderable_content();
    let first = s.number(Line(-(content.display_offset as i32)));
    let full_screen = content.mode.contains(TermMode::ALT_SCREEN);
    let p = ui.painter_at(rect);
    let y_of = |row: i64| inner.top() + row as f32 * cell.y;

    // ---- which part belongs to which command
    let mut pointed = None;
    for (i, b) in s.blocks.iter().enumerate() {
        if b.started.is_none() || full_screen {
            continue;
        }
        // Up to the next one. Prompts like to have an empty line above them.
        let last = s.blocks.get(i + 1).map_or_else(|| s.last_line(b), |n| n.prompt - 1);
        let (top, bottom) = (b.prompt - first, last.max(b.prompt) - first);
        if bottom < 0 || top >= i64::from(lines) {
            continue;
        }
        let area = Rect::from_min_max(
            pos2(rect.left(), y_of(top.max(0))),
            pos2(rect.right(), y_of((bottom + 1).min(lines.into()))),
        );
        if top > 0 {
            let line = Stroke::new(1.0, theme::BORDER);
            p.hline(rect.left() + 6.0..=rect.right(), area.top(), line);
        }
        let over = r.contains_pointer()
            && ui.input(|i| i.pointer.hover_pos()).is_some_and(|q| area.contains(q));
        if over {
            p.rect_filled(area, 0, theme::PANEL);
            pointed = Some((b, area));
        }
        let bar = Rect::from_min_max(
            pos2(rect.left() + 3.0, area.top() + 2.0),
            pos2(rect.left() + 5.5, area.bottom() - 1.0),
        );
        let strength = if b.running() || b.failed() || over { 1.0 } else { 0.35 };
        p.rect_filled(bar, 1, status(b).gamma_multiply(strength));
    }

    // ---- text
    let grid = s.term.grid();
    for row in 0..i32::from(lines) {
        let line = Line(row - content.display_offset as i32);
        let cells = &grid[line];
        let y = y_of(row.into());
        let mut job = LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;
        job.break_on_newline = false;
        let mut text = String::new();
        let mut style: Option<(Color32, Flags)> = None;
        let mut odd: Vec<(usize, char, Color32, bool)> = Vec::new();
        let mut back: Option<(usize, usize, Color32)> = None;
        let flush_back = |b: &mut Option<(usize, usize, Color32)>| {
            if let Some((a, z, c)) = b.take() {
                let x = |c: usize| inner.left() + c as f32 * cell.x;
                p.rect_filled(Rect::from_x_y_ranges(x(a)..=x(z), y..=y + cell.y), 0, c);
            }
        };
        for col in 0..usize::from(cols) {
            let c = &cells[Column(col)];
            let flags = c.flags;
            let bold = flags.contains(Flags::BOLD);
            let mut fg = color(c.fg, bold, content.colors);
            let mut bg = color(c.bg, false, content.colors);
            if flags.contains(Flags::DIM) {
                fg = fg.gamma_multiply(0.7);
            }
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if content.selection.is_some_and(|r| r.contains(Point::new(line, Column(col)))) {
                bg = theme::SELECTION;
            }
            if bg != theme::WINDOW {
                match &mut back {
                    Some((_, end, was)) if *was == bg && *end == col => *end += 1,
                    _ => {
                        flush_back(&mut back);
                        back = Some((col, col + 1, bg));
                    }
                }
            } else {
                flush_back(&mut back);
            }
            let spacer =
                flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER);
            let mut ch = if spacer || flags.contains(Flags::HIDDEN) { ' ' } else { c.c };
            if ch.is_control() {
                ch = ' ';
            }
            // Characters from other fonts are as wide as they like, and would
            // push everything after them out of its column.
            let fits = ch.is_ascii()
                || *regular.1.entry(ch).or_insert_with(|| {
                    ui.fonts_mut(|f| {
                        f.has_glyph(&font, ch) && (f.glyph_width(&font, ch) - w).abs() < 0.01
                    })
                });
            if !fits {
                odd.push((col, ch, fg, flags.contains(Flags::WIDE_CHAR)));
                ch = ' ';
            }
            let lines = flags & (Flags::ALL_UNDERLINES | Flags::STRIKEOUT | Flags::ITALIC);
            // A space looks the same in every colour.
            let same = |(f, l): &(Color32, Flags)| {
                *l == lines && (*f == fg || (ch == ' ' && lines.is_empty()))
            };
            if !style.as_ref().is_some_and(same) {
                if let Some(s) = style {
                    job.append(&std::mem::take(&mut text), 0.0, format(&font, s));
                }
                style = Some((fg, lines));
            }
            text.push(ch);
        }
        flush_back(&mut back);
        if let Some(s) = style {
            job.append(text.trim_end(), 0.0, format(&font, s));
        }
        if !job.text.trim().is_empty() {
            p.galley(pos2(inner.left(), y), ui.painter().layout_job(job), theme::TEXT);
        }
        for (col, ch, fg, wide) in odd {
            let x = inner.left() + col as f32 * cell.x;
            let room = cell.x * if wide { 2.0 } else { 1.0 };
            symbol(&p, ch, Rect::from_min_size(pos2(x, y), vec2(room, cell.y)), &font, fg);
        }
    }

    // ---- cursor
    let at = content.cursor.point;
    let row = at.line.0 + content.display_offset as i32;
    if content.cursor.shape != CursorShape::Hidden
        && (0..i32::from(lines)).contains(&row)
        && s.ended.is_none()
    {
        let min = pos2(inner.left() + at.column.0 as f32 * cell.x, y_of(row.into()));
        let c = Rect::from_min_size(min, cell);
        match content.cursor.shape {
            _ if !focused => {
                let line = Stroke::new(1.0, theme::FAINT);
                p.rect_stroke(c, 1, line, egui::StrokeKind::Inside);
            }
            CursorShape::Beam => {
                p.rect_filled(c.with_max_x(c.left() + 2.0), 0, theme::CORAL);
            }
            CursorShape::Underline => {
                p.rect_filled(c.with_min_y(c.bottom() - 2.0), 0, theme::CORAL);
            }
            _ => {
                p.rect_filled(c, 1, theme::CORAL);
                let under = grid[at].c;
                p.text(c.left_top(), Align2::LEFT_TOP, under, font.clone(), theme::WINDOW);
            }
        }
        if focused {
            ui.output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput {
                    purpose: Default::default(),
                    rect: inner,
                    cursor_rect: c,
                    should_interrupt_composition: false,
                });
            });
        }
    }

    // ---- on top
    let dragging = r.dragged() || t.mouse.is_some();
    if let Some((b, area)) = pointed.filter(|_| !dragging) {
        buttons(ui, &s, b, area, id);
    }
    let in_block = pointed.map(|(b, _)| b.id);
    let dir = s.dir.clone();
    let selected = s.term.selection.as_ref().is_some_and(|x| !x.is_empty());
    let mut clear = false;
    let menu_id = id.with("block");
    if r.secondary_clicked() {
        ui.data_mut(|d| d.insert_temp(menu_id, in_block));
    }
    r.context_menu(|ui| {
        if item(ui, MenuItem::plain("Copy").key("Ctrl+Shift+C".into()).enabled(selected))
            && let Some(text) = s.term.selection_to_string()
        {
            ui.ctx().copy_text(text);
        }
        if item(ui, MenuItem::plain("Paste").key("Ctrl+V".into())) {
            ui.memory_mut(|m| m.request_focus(id));
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }
        if let Some(b) = ui.data(|d| d.get_temp::<Option<u64>>(menu_id)).flatten() {
            menu_line(ui);
            copy_items(ui, &s, b);
        }
        menu_line(ui);
        clear = item(ui, MenuItem::new(icons::X, "Clear"));
        if item(ui, MenuItem::new(icons::PLUS, "New terminal here")) {
            acts.push(Act::NewTerminal(dir.clone()));
        }
    });
    let (history, offset) = (grid.history_size(), content.display_offset);
    drop(s);
    if clear {
        // Shells draw their prompt again when asked this way.
        screen.lock().forget();
        t.write(b"\x0c".to_vec());
    }
    if history > 0 && !full_screen {
        scroll_bar(ui, t, rect, history, offset, lines.into());
    }
    (cols, lines)
}

fn format(font: &FontId, (color, flags): (Color32, Flags)) -> TextFormat {
    let line = |on| if on { Stroke::new(1.0, color) } else { Stroke::NONE };
    TextFormat {
        italics: flags.contains(Flags::ITALIC),
        underline: line(flags.intersects(Flags::ALL_UNDERLINES)),
        strikethrough: line(flags.contains(Flags::STRIKEOUT)),
        ..TextFormat::simple(font.clone(), color)
    }
}

/// A character from some other font, made to fit its cell. Lines and blocks are
/// drawn, so that they meet.
fn symbol(p: &egui::Painter, ch: char, r: Rect, font: &FontId, color: Color32) {
    let part = |a: f32, b: f32, c: f32, d: f32| {
        let at = |x: f32, y: f32| r.min + vec2(r.width() * x, r.height() * y);
        p.rect_filled(Rect::from_min_max(at(a, b), at(c, d)), 0, color);
    };
    match ch {
        '█' => return part(0.0, 0.0, 1.0, 1.0),
        '▀' => return part(0.0, 0.0, 1.0, 0.5),
        '▄' => return part(0.0, 0.5, 1.0, 1.0),
        '▌' => return part(0.0, 0.0, 0.5, 1.0),
        '▐' => return part(0.5, 0.0, 1.0, 1.0),
        '▁'..='▇' => {
            let n = (ch as u32 - '▁' as u32 + 1) as f32;
            return part(0.0, 1.0 - n / 8.0, 1.0, 1.0);
        }
        _ => {}
    }
    let mut font = font.clone();
    let mut g = p.layout_no_wrap(ch.into(), font.clone(), color);
    let wide = g.size().x / (r.width() * 1.35);
    if wide > 1.0 {
        font.size /= wide;
        g = p.layout_no_wrap(ch.into(), font, color);
    }
    p.galley(r.center() - g.size() / 2.0, g, color);
}

/// Copies a command or its output, from its own top right corner.
fn buttons(ui: &Ui, s: &Screen, b: &Block, area: Rect, id: Id) {
    let mut right = area.right() - 16.0;
    let (top, height) = (area.top() + 1.0, 22.0);
    let running = b.running();
    let time = b.took.or(b.started.map(|s| s.elapsed())).unwrap_or_default();
    for (text, output) in [("Output", true), ("Command", false)] {
        let g = ui.painter().layout_no_wrap(text.into(), theme::ui(11.5), theme::TEXT2);
        let size = vec2(g.size().x + 30.0, height);
        let at = Rect::from_min_size(pos2(right - size.x, top), size);
        let r = ui.interact(at, id.with((b.id, text)), Sense::click());
        let (fill, line) = match r.hovered() {
            true => (theme::HOVER, theme::CORAL),
            false => (theme::RAISED, theme::BORDER),
        };
        let p = ui.painter();
        p.rect(at, 5, fill, Stroke::new(1.0, line), egui::StrokeKind::Inside);
        icons::paint(p, icons::COPY, pos2(at.left() + 13.0, at.center().y), 11.0, theme::TEXT3);
        p.galley(pos2(at.left() + 22.0, at.center().y - g.size().y / 2.0), g, theme::TEXT2);
        let tip = format!("Copy the {}", text.to_lowercase());
        if r.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(tip).clicked() {
            copy(ui, s, b.id, !output, output);
        }
        right = at.left() - 4.0;
    }
    if running || b.failed() || time.as_secs_f32() >= 0.1 {
        let code = b.exit.filter(|c| *c != 0).map(|c| format!("exit {c} · ")).unwrap_or_default();
        let text = format!("{code}{}", took(time));
        let g = ui.painter().layout_no_wrap(text, theme::mono(11.0), status(b));
        let at = Rect::from_min_size(
            pos2(right - g.size().x - 12.0, top),
            vec2(g.size().x + 12.0, height),
        );
        ui.painter().rect_filled(at, 5, theme::PANEL);
        ui.painter().galley(pos2(at.left() + 6.0, at.center().y - g.size().y / 2.0), g, status(b));
    }
}

fn scroll_bar(ui: &Ui, t: &Terminal, rect: Rect, history: usize, offset: usize, lines: usize) {
    let bar = Rect::from_min_max(pos2(rect.right() - 11.0, rect.top()), rect.max);
    let total = (history + lines) as f32;
    let h = (lines as f32 / total * bar.height()).max(24.0);
    let free = bar.height() - h;
    let y = bar.top() + (1.0 - offset as f32 / history as f32) * free;
    let r = ui.interact(bar, terminal_id(t.id).with("bar"), Sense::click_and_drag());
    if let Some(p) = r.interact_pointer_pos() {
        let to = 1.0 - ((p.y - h / 2.0 - bar.top()) / free.max(1.0)).clamp(0.0, 1.0);
        let to = (to * history as f32).round() as i32;
        t.screen.lock().term.scroll_display(Scroll::Delta(to - offset as i32));
        ui.ctx().request_repaint();
    }
    let lit = r.hovered() || r.dragged();
    let color = if lit { theme::BORDER_STRONG } else { theme::BORDER };
    let at = Rect::from_min_size(pos2(bar.left() + 2.0, y), vec2(7.0, h));
    ui.painter().rect_filled(at, 4, color.gamma_multiply(0.9));
}

// ---- input

fn typing(ui: &Ui, t: &Terminal, filter: EventFilter) {
    let (events, mods) = ui.input(|i| (i.filtered_events(&filter), i.modifiers));
    if events.is_empty() {
        return;
    }
    let mode = *t.screen.lock().term.mode();
    let mut out: Vec<u8> = Vec::new();
    let mut paste = None;
    let selection = |clear: bool| {
        let mut s = t.screen.lock();
        let text = s.term.selection_to_string().filter(|t| !t.is_empty());
        if clear {
            s.term.selection = None;
        }
        text
    };
    for e in events {
        match e {
            // egui makes these three out of Ctrl+C, X and V. On a Mac they come
            // from the Command key, and mean only what they say.
            Event::Copy => match selection(true) {
                Some(text) => ui.ctx().copy_text(text),
                None if cfg!(target_os = "macos") => {}
                None => out.push(0x03),
            },
            Event::Cut if !cfg!(target_os = "macos") => out.push(0x18),
            // In vim and the like, Ctrl+V is theirs.
            Event::Paste(_) if mode.contains(TermMode::ALT_SCREEN) && mods.ctrl && !mods.shift => {
                out.push(0x16);
            }
            Event::Paste(text) => paste = Some(text),
            Event::Text(text) | Event::Ime(egui::ImeEvent::Commit(text)) => {
                if mods.alt && !cfg!(target_os = "macos") {
                    out.push(0x1b);
                }
                out.extend(text.as_bytes());
            }
            Event::Key { key: Key::C, pressed: true, modifiers: m, .. } if m.ctrl && m.shift => {
                if let Some(text) = selection(false) {
                    ui.ctx().copy_text(text);
                }
            }
            Event::Key { key: Key::V, pressed: true, modifiers: m, .. } if m.ctrl && m.shift => {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
            Event::Key {
                key: k @ (Key::PageUp | Key::PageDown),
                pressed: true,
                modifiers: m,
                ..
            } if m.shift && !mode.contains(TermMode::ALT_SCREEN) => {
                let by = if k == Key::PageUp { Scroll::PageUp } else { Scroll::PageDown };
                t.screen.lock().term.scroll_display(by);
            }
            Event::Key { key, pressed: true, modifiers, .. } => {
                let app = mode.contains(TermMode::APP_CURSOR);
                out.extend(keys::encode(key, modifiers, app).unwrap_or_default());
            }
            _ => {}
        }
    }
    if out.is_empty() && paste.is_none() {
        return;
    }
    let mut s = t.screen.lock();
    s.term.selection = None;
    s.term.scroll_display(Scroll::Bottom);
    drop(s);
    t.write(out);
    if let Some(text) = paste {
        t.paste(&text);
    }
}

/// Tells the program about the mouse, in whichever way it asked for.
fn report(t: &Terminal, mode: TermMode, code: u8, col: usize, row: usize, press: bool) {
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if press { 'M' } else { 'm' };
        t.write(format!("\x1b[<{code};{};{}{end}", col + 1, row + 1));
    } else if col < 223 && row < 223 {
        let code = if press { code } else { 3 };
        t.write(vec![0x1b, b'[', b'M', 32 + code, 33 + col as u8, 33 + row as u8]);
    }
}

fn pointer(ui: &Ui, t: &mut Terminal, r: &Response, place: &Place, acts: &mut Vec<Act>) {
    let mode = *t.screen.lock().term.mode();
    let mods = ui.input(|i| i.modifiers);
    // With Shift, the mouse is always ours.
    let theirs = mode.intersects(TermMode::MOUSE_MODE) && !mods.shift;
    let hover = r.hover_pos();
    if let Some(p) = hover {
        let (col, row, _) = place.at(p);
        let extra = if mods.alt { 8 } else { 0 } + if mods.ctrl { 16 } else { 0 };
        let scroll = ui.input(|i| i.smooth_scroll_delta().y);
        t.scroll_rest += scroll / place.cell.y;
        let n = t.scroll_rest as i32;
        t.scroll_rest -= n as f32;
        if n != 0 && theirs {
            for _ in 0..n.abs().min(20) {
                report(t, mode, if n > 0 { 64 } else { 65 } + extra, col, row, true);
            }
        } else if n != 0 && mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let key = if n > 0 { Key::ArrowUp } else { Key::ArrowDown };
            let app = mode.contains(TermMode::APP_CURSOR);
            let one = keys::encode(key, egui::Modifiers::NONE, app).unwrap_or_default();
            t.write(one.repeat(n.unsigned_abs().min(50) as usize));
        } else if n != 0 {
            t.screen.lock().term.scroll_display(Scroll::Delta(n));
        }
        ui.ctx().set_cursor_icon(match (theirs, mods.command) {
            (_, true) => CursorIcon::PointingHand,
            (true, _) => CursorIcon::Default,
            _ => CursorIcon::Text,
        });
        if theirs {
            let buttons = [PointerButton::Primary, PointerButton::Middle, PointerButton::Secondary];
            let (down, up) = ui.input(|i| {
                let find = |f: &dyn Fn(PointerButton) -> bool| {
                    buttons.iter().position(|b| f(*b)).map(|i| i as u8)
                };
                (find(&|b| i.pointer.button_pressed(b)), find(&|b| i.pointer.button_released(b)))
            });
            if let Some(b) = down {
                r.request_focus();
                report(t, mode, b + extra, col, row, true);
                t.mouse = Some((b, col, row));
            }
            let moved = t.mouse.filter(|(_, c, l)| (*c, *l) != (col, row));
            if let Some((b, ..)) = moved
                && mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION)
            {
                report(t, mode, b + 32 + extra, col, row, true);
                t.mouse = Some((b, col, row));
            }
            if let Some(b) = up {
                report(t, mode, b + extra, col, row, false);
                t.mouse = None;
            }
            return;
        }
    }
    let Some(p) = r.interact_pointer_pos() else { return };
    let mut s = t.screen.lock();
    let offset = s.term.grid().display_offset() as i32;
    let (col, row, side) = place.at(p);
    let at = Point::new(Line(row as i32 - offset), Column(col));
    if r.clicked() && mods.command {
        // A long path can go on on the next line.
        let mut from = at;
        while from.line > s.term.grid().topmost_line() {
            let above = from.line - 1i32;
            if !s.term.grid()[above][s.term.last_column()].flags.contains(Flags::WRAPLINE) {
                break;
            }
            from.line = above;
        }
        let to = Point::new((at.line + 3i32).min(s.term.bottommost_line()), s.term.last_column());
        let text = s.term.bounds_to_string(Point::new(from.line, Column(0)), to);
        let text = text.lines().next().unwrap_or_default();
        let col = (at.line.0 - from.line.0) as usize * place.cols + col;
        if let Some(w) = terminal::word(text, col) {
            acts.push(Act::Follow(w.to_string(), s.dir.clone()));
        }
    } else if r.triple_clicked() {
        s.term.selection = Some(Selection::new(SelectionType::Lines, at, side));
    } else if r.double_clicked() {
        s.term.selection = Some(Selection::new(SelectionType::Semantic, at, side));
    } else if r.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
        let keep = mods.shift && s.term.selection.is_some();
        if !keep {
            let ty = if mods.alt { SelectionType::Block } else { SelectionType::Simple };
            s.term.selection = Some(Selection::new(ty, at, side));
        } else if let Some(x) = &mut s.term.selection {
            x.update(at, side);
        }
    } else if r.dragged_by(PointerButton::Primary) {
        if let Some(x) = &mut s.term.selection {
            x.update(at, side);
        }
        let bottom = place.origin.y + place.cell.y * place.lines as f32;
        let past = if p.y < place.origin.y { 1 } else { -i32::from(p.y > bottom) };
        if past != 0 {
            s.term.scroll_display(Scroll::Delta(past));
            ui.ctx().request_repaint_after(Duration::from_millis(30));
        }
    }
}

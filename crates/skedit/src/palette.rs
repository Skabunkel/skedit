//! One box that finds things: commands, files, or a line number.

use crate::app::{Act, App};
use crate::commands::{self, Info};
use crate::icons::{self, Icon};
use crate::theme;
use crate::widgets;
use eframe::egui::{
    Align2, Area, Color32, Context, Frame, Id, Key, Margin, Modifiers, Order, Rect, ScrollArea,
    Sense, Stroke, TextEdit, UiBuilder, pos2, vec2,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Commands,
    Files,
    Line,
    Places,
}

/// Somewhere in a file.
#[derive(Clone, Debug)]
pub struct Spot {
    pub label: String,
    pub detail: String,
    pub note: String,
    /// `None`: the file that is open.
    pub path: Option<PathBuf>,
    pub at: Option<u64>,
    pub line: u64,
}

pub struct Palette {
    mode: Mode,
    query: String,
    selected: usize,
    moved: bool,
    top: f32,
    root: PathBuf,
    files: Vec<String>,
    places: Vec<Spot>,
    title: String,
    incoming: Option<Receiver<Vec<String>>>,
    /// Matches for `query`, best first, with how many files there were then.
    hits: Vec<usize>,
    hits_for: Option<(String, usize)>,
    opened: bool,
}

/// How well `query` (lower case) matches, or `None` if it does not. Its letters
/// must appear in order. Runs and word starts count for more.
pub fn fuzzy(query: &str, text: &str) -> Option<i32> {
    let mut want = query.chars().filter(|c| !c.is_whitespace()).peekable();
    let (mut score, mut run) = (0, 0);
    let mut before = '/';
    for c in text.chars() {
        let Some(w) = want.peek() else { break };
        if c.to_lowercase().next() == Some(*w) {
            want.next();
            run += 1;
            let start = !before.is_alphanumeric() || (before.is_lowercase() && c.is_uppercase());
            score += 1 + run * 2 + if start { 6 } else { 0 };
        } else {
            run = 0;
        }
        before = c;
    }
    want.peek().is_none().then(|| score * 4 - text.chars().count() as i32)
}

/// Lists files below `dir` in batches. Stops when nobody is listening.
fn walk(root: &Path, dir: &Path, batch: &mut Vec<String>, tx: &Sender<Vec<String>>) -> bool {
    let mut dirs = Vec::new();
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            let skip = matches!(name.as_str(), ".git" | "buck-out" | "node_modules")
                || e.path().join("CACHEDIR.TAG").is_file();
            if !skip {
                dirs.push(e.path());
            }
        } else if let Ok(rel) = e.path().strip_prefix(root) {
            batch.push(rel.to_string_lossy().into_owned());
        }
    }
    if batch.len() > 2000 && tx.send(std::mem::take(batch)).is_err() {
        return false;
    }
    dirs.iter().all(|d| walk(root, d, batch, tx))
}

impl Palette {
    fn new(mode: Mode) -> Palette {
        Palette {
            mode,
            query: String::new(),
            selected: 0,
            moved: false,
            top: 0.0,
            root: PathBuf::new(),
            files: vec![],
            places: vec![],
            title: String::new(),
            incoming: None,
            hits: vec![],
            hits_for: None,
            opened: false,
        }
    }

    pub fn commands() -> Palette {
        Palette::new(Mode::Commands)
    }

    pub fn line() -> Palette {
        Palette::new(Mode::Line)
    }

    pub fn places(title: String, places: Vec<Spot>) -> Palette {
        Palette { title, places, ..Palette::new(Mode::Places) }
    }

    pub fn files(app: &App) -> Palette {
        let mut p = Palette::new(Mode::Files);
        if let Some(root) = app.folder.clone() {
            let (tx, rx) = channel();
            let ctx = app.ctx.clone();
            p.root.clone_from(&root);
            p.incoming = Some(rx);
            std::thread::spawn(move || {
                let mut batch = Vec::new();
                if walk(&root, &root, &mut batch, &tx) {
                    let _ = tx.send(batch);
                }
                ctx.request_repaint();
            });
        }
        p
    }

    fn find_hits(&mut self) {
        if let Some(rx) = &self.incoming {
            while let Ok(b) = rx.try_recv() {
                self.files.extend(b);
            }
        }
        let query = self.query.trim().to_lowercase();
        let count = if self.mode == Mode::Files { self.files.len() } else { 0 };
        let now = Some((query.clone(), count));
        if self.hits_for == now {
            return;
        }
        if self.hits_for.as_ref().is_some_and(|(q, _)| *q != query) {
            self.selected = 0;
            self.moved = true;
        }
        let score = |text: &str| {
            // The file name matters more than the folders before it.
            let name = text.rsplit('/').next().unwrap_or(text);
            fuzzy(&query, name).map(|s| s + 40).or_else(|| fuzzy(&query, text))
        };
        let mut hits: Vec<(i32, usize)> = match self.mode {
            Mode::Commands => commands::ALL
                .iter()
                .enumerate()
                .filter_map(|(i, c)| Some((fuzzy(&query, c.label)?, i)))
                .collect(),
            Mode::Files => {
                self.files.iter().enumerate().filter_map(|(i, f)| Some((score(f)?, i))).collect()
            }
            Mode::Places => {
                let label = |p: &Spot| fuzzy(&query, &p.label);
                let all = self.places.iter().enumerate();
                all.filter_map(|(i, p)| Some((label(p)?, i))).collect()
            }
            Mode::Line => vec![],
        };
        match (query.is_empty(), self.mode) {
            (true, Mode::Files) => hits.sort_by(|a, b| self.files[a.1].cmp(&self.files[b.1])),
            (true, _) => {}
            _ => hits.sort_by_key(|(s, i)| (-s, *i)),
        }
        self.hits = hits.into_iter().map(|(_, i)| i).take(500).collect();
        self.hits_for = now;
    }

    /// Returns false once it is done.
    pub fn show(&mut self, ctx: &Context, app: &App, acts: &mut Vec<Act>) -> bool {
        self.find_hits();
        let mut open = true;
        let mut pick = None;
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::Escape) {
                open = false;
            }
            let last = self.hits.len().saturating_sub(1);
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                self.selected = if self.selected >= last { 0 } else { self.selected + 1 };
                self.moved = true;
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                self.selected = if self.selected == 0 { last } else { self.selected - 1 };
                self.moved = true;
            }
            if i.consume_key(Modifiers::NONE, Key::Enter) {
                pick = Some(self.selected);
            }
        });

        let screen = ctx.content_rect();
        let width = 600.0_f32.min(screen.width() - 40.0);
        let at = pos2(
            screen.center().x - width / 2.0,
            screen.top() + 90.0_f32.min(screen.height() * 0.12),
        );
        let shadow = ctx.global_style().visuals.window_shadow;
        let area = Area::new(Id::unique("palette")).order(Order::Foreground).fixed_pos(at).show(
            ctx,
            |ui| {
                let frame = Frame::new()
                    .fill(theme::RAISED)
                    .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                    .corner_radius(12)
                    .shadow(shadow);
                frame.show(ui, |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let (head, _) = ui.allocate_exact_size(vec2(width, 48.0), Sense::hover());
                    icons::paint(
                        ui.painter(),
                        icons::SEARCH,
                        pos2(head.left() + 22.0, head.center().y),
                        16.0,
                        theme::TEXT3,
                    );
                    let hint = match self.mode {
                        Mode::Commands => "Type a command".to_string(),
                        Mode::Files => "Type part of a file name".to_string(),
                        Mode::Places => self.title.clone(),
                        Mode::Line => {
                            let n = app.docs.get(app.active).map_or(1, |d| d.buffer.lines());
                            format!("Line number, 1 to {n}. Add :column if you like")
                        }
                    };
                    let edit = TextEdit::singleline(&mut self.query)
                        .hint_text(hint)
                        .frame(Frame::NONE)
                        .font(theme::ui(15.0))
                        .margin(Margin::ZERO)
                        .desired_width(width - 70.0);
                    let line =
                        Rect::from_min_size(head.min + vec2(44.0, 14.0), vec2(width - 60.0, 22.0));
                    // `ui.put` would move the rows below up to this line.
                    let r = ui.new_child(UiBuilder::new().max_rect(line)).add(edit);
                    if !self.opened {
                        r.request_focus();
                        self.opened = true;
                    }
                    if self.mode == Mode::Line {
                        return;
                    }
                    ui.painter().hline(
                        head.x_range(),
                        head.bottom(),
                        Stroke::new(1.0, theme::BORDER),
                    );
                    ui.add_space(6.0);
                    if self.hits.is_empty() {
                        ui.add_space(14.0);
                        ui.vertical_centered(|ui| ui.label("Nothing matches"));
                        ui.add_space(20.0);
                        return;
                    }
                    let row_h = 36.0;
                    let height = (screen.height() * 0.6).min(row_h * 10.0);
                    let mut area = ScrollArea::vertical().max_height(height);
                    if std::mem::take(&mut self.moved) {
                        let y = self.selected as f32 * row_h;
                        self.top = self.top.clamp((y + row_h - height).max(0.0), y);
                        area = area.vertical_scroll_offset(self.top);
                    }
                    let shown = area.show_rows(ui, row_h, self.hits.len(), |ui, range| {
                        for n in range {
                            let (rect, r) =
                                ui.allocate_exact_size(vec2(width, row_h), Sense::click());
                            if n == self.selected {
                                let lit = rect.shrink2(vec2(6.0, 1.0));
                                ui.painter().rect_filled(lit, 6, theme::CORAL_DIM);
                            } else if r.hovered() {
                                ui.painter().rect_filled(
                                    rect.shrink2(vec2(6.0, 1.0)),
                                    6,
                                    theme::HOVER,
                                );
                            }
                            self.row(ui, rect, self.hits[n]);
                            if r.clicked() {
                                pick = Some(n);
                            }
                        }
                    });
                    self.top = shown.state.clamped_offset().y;
                    ui.add_space(6.0);
                    let (foot, _) = ui.allocate_exact_size(vec2(width, 28.0), Sense::hover());
                    ui.painter().hline(foot.x_range(), foot.top(), Stroke::new(1.0, theme::BORDER));
                    let keys = "↑↓ choose    Enter run    Esc close";
                    widgets::text_at(
                        ui,
                        foot.left_center() + vec2(16.0, 0.0),
                        Align2::LEFT_CENTER,
                        keys,
                        theme::ui(11.5),
                        theme::FAINT,
                    );
                    let count = format!("{}", self.hits.len());
                    widgets::text_at(
                        ui,
                        foot.right_center() - vec2(16.0, 0.0),
                        Align2::RIGHT_CENTER,
                        &count,
                        theme::mono(11.0),
                        theme::FAINT,
                    );
                });
            },
        );
        if ctx.input(|i| i.pointer.any_pressed())
            && ctx
                .input(|i| i.pointer.interact_pos())
                .is_some_and(|p| !area.response.rect.contains(p))
        {
            open = false;
        }
        if let Some(n) = pick {
            open = false;
            match self.mode {
                Mode::Commands => {
                    acts.extend(self.hits.get(n).map(|i| Act::Cmd(commands::ALL[*i].cmd)))
                }
                Mode::Files => acts
                    .extend(self.hits.get(n).map(|i| Act::Open(self.root.join(&self.files[*i])))),
                Mode::Places => {
                    acts.extend(self.hits.get(n).map(|i| Act::Spot(self.places[*i].clone())))
                }
                Mode::Line => {
                    let mut parts =
                        self.query.split([':', ',']).map(|s| s.trim().parse::<u64>().ok());
                    let line = parts.next().flatten();
                    let col = parts.next().flatten().unwrap_or(1);
                    if let (Some(line), Some(d)) = (line, app.docs.get(app.active)) {
                        acts.push(Act::Line(d.path.clone(), line.max(1) - 1, col.max(1) - 1));
                    } else {
                        open = true;
                    }
                }
            }
        }
        open
    }

    fn row(&self, ui: &eframe::egui::Ui, rect: Rect, hit: usize) {
        let mid = rect.center().y;
        let left = rect.left() + 18.0;
        let tile = |icon: Icon, color: Color32| {
            widgets::badge(
                ui,
                Rect::from_center_size(pos2(left + 10.0, mid), vec2(22.0, 22.0)),
                icon,
                color,
            );
        };
        let x = left + 32.0;
        match self.mode {
            Mode::Commands => {
                let c: &Info = &commands::ALL[hit];
                tile(c.icon, theme::CORAL);
                let r = widgets::text_at(
                    ui,
                    pos2(x, mid),
                    Align2::LEFT_CENTER,
                    c.label.trim_end_matches('…'),
                    theme::ui(13.5),
                    theme::TEXT,
                );
                widgets::text_at(
                    ui,
                    pos2(r.right() + 10.0, mid),
                    Align2::LEFT_CENTER,
                    c.menu,
                    theme::ui(11.5),
                    theme::FAINT,
                );
                let key = commands::key_text(ui.ctx(), c);
                widgets::text_at(
                    ui,
                    pos2(rect.right() - 20.0, mid),
                    Align2::RIGHT_CENTER,
                    &key,
                    theme::mono(11.5),
                    theme::TEXT3,
                );
            }
            Mode::Files | Mode::Places => {
                let (dir, name) = match self.mode {
                    Mode::Places => {
                        let p = &self.places[hit];
                        (p.note.as_str(), p.label.as_str())
                    }
                    _ => self.files[hit].rsplit_once('/').unwrap_or(("", &self.files[hit])),
                };
                let mut right = rect.right() - 18.0;
                if self.mode == Mode::Places {
                    let kind = &self.places[hit].detail;
                    tile(crate::icons::LINK, theme::SLATE);
                    let at = pos2(right, mid);
                    let font = theme::ui(11.5);
                    let r =
                        widgets::text_at(ui, at, Align2::RIGHT_CENTER, kind, font, theme::TEXT3);
                    right = r.left() - 12.0;
                } else {
                    tile(crate::projects::file_icon(name), theme::SLATE);
                }
                let name = &shorten(name, 60);
                let r = widgets::text_at(
                    ui,
                    pos2(x, mid),
                    Align2::LEFT_CENTER,
                    name,
                    theme::ui(13.5),
                    theme::TEXT,
                );
                let dir = widgets::fit(
                    ui,
                    dir,
                    theme::mono(11.5),
                    theme::FAINT,
                    right - r.right() - 12.0,
                );
                ui.painter().galley(
                    pos2(r.right() + 10.0, mid - dir.size().y / 2.0),
                    dir,
                    theme::FAINT,
                );
            }
            Mode::Line => {}
        }
    }
}

fn shorten(text: &str, most: usize) -> String {
    match text.chars().count() > most {
        true => text.chars().take(most).chain(['…']).collect(),
        false => text.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn better_matches_score_higher() {
        assert_eq!(fuzzy("xyz", "abc"), None);
        assert_eq!(fuzzy("cba", "abc"), None);
        let s = |q, t| fuzzy(q, t).unwrap();
        assert!(s("main", "main.rs") > s("main", "mxaxixn.rs"));
        assert!(s("bp", "Build project") > s("bp", "rubup"));
        assert!(s("foo", "foo.c") > s("foo", "foo_bar_baz.c"));
        assert!(fuzzy("", "anything").is_some());
    }
}

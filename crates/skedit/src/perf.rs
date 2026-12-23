//! What a program costs while it runs: processor time, memory, and which lines
//! of code hold that memory.

use crate::app::{Act, App};
use crate::commands::Cmd;
use crate::debug::How;
use crate::icons;
use crate::theme;
use crate::widgets::{self, MenuItem, item};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, Pos2, Rect, RichText, ScrollArea, Sense, Shape, Stroke, Ui,
    pos2, vec2,
};
use skedit_core::heap::{self, Heap, Report, Site, Spot};
use skedit_core::monitor::{Monitor, Sample};
use skedit_core::workspace::Label;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Told apart by everyone, on our background.
const CPU: Color32 = theme::CORAL;
const MEMORY: Color32 = Color32::from_rgb(0x55, 0x90, 0xd0);

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Live,
    LiveCount,
    All,
}

pub struct Perf {
    pub label: Label,
    pub monitor: Monitor,
    /// Which stop of the debugger it is at. None when it runs.
    held: Option<u64>,
    memory: Option<Memory>,
    sort: Sort,
    open: HashSet<Option<Spot>>,
}

struct Memory {
    read: Arc<Mutex<Result<Report, String>>>,
    stop: Arc<AtomicBool>,
}

impl Drop for Memory {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Perf {
    pub fn start(label: Label, pid: u32, heap: Option<Heap>, root: PathBuf, app: &App) -> Perf {
        let ctx = app.ctx.clone();
        let size = heap.as_ref().map(Heap::size);
        let less = move || size.as_ref().map_or(0, |s| s());
        let every = Duration::from_millis(500);
        let monitor = Monitor::start(pid, every, less, move || ctx.request_repaint());
        let memory = heap.map(|h| watch(h, &monitor, root, app));
        Perf { label, monitor, held: None, memory, sort: Sort::Live, open: HashSet::new() }
    }

    /// Nothing changes while a debugger holds the program at `stop`.
    pub fn hold(&mut self, stop: Option<u64>) {
        if self.held == stop {
            return;
        }
        // From one stop to the next, too fast for us to see it run.
        if self.held.is_some() && stop.is_some() {
            self.monitor.hold(false);
        }
        self.monitor.hold(stop.is_some());
        self.held = stop;
    }

    pub fn over(&self) -> bool {
        self.monitor.watched.lock().is_ok_and(|w| w.over)
    }
}

/// Reads along, and once more when the program is done.
fn watch(mut h: Heap, m: &Monitor, root: PathBuf, app: &App) -> Memory {
    let read = Arc::new(Mutex::new(Err("Waiting for the program…".to_string())));
    let stop = Arc::new(AtomicBool::new(false));
    let (theirs, stopped, watched) = (read.clone(), stop.clone(), m.watched.clone());
    let ctx = app.ctx.clone();
    // Packages are in the workspace too, but they are not what people work on.
    let packages: Vec<PathBuf> = app
        .ws
        .iter()
        .flat_map(|ws| ws.registries().map(|r| ws.root.join(&r.dir)))
        .chain([root.join("buck-out")])
        .collect();
    std::thread::spawn(move || {
        while !stopped.load(Ordering::Relaxed) {
            let over = watched.lock().is_ok_and(|w| w.over);
            let mut r = h.read();
            if let Ok(r) = &mut r {
                r.sites = heap::by_line(&r.sites, |p| {
                    p.starts_with(&root) && !packages.iter().any(|x| p.starts_with(x))
                });
            }
            if let Ok(mut t) = theirs.lock() {
                *t = match (r, over) {
                    (Err(_), true) => {
                        Err("The program did not let us look. Is it linked statically?".into())
                    }
                    (r, _) => r,
                };
            }
            ctx.request_repaint();
            if over {
                return;
            }
            std::thread::sleep(Duration::from_millis(700));
        }
    });
    Memory { read, stop }
}

pub fn bytes(n: u64) -> String {
    let n = n as f64;
    match n {
        n if n < 1000.0 => format!("{n} B"),
        n if n < 1e6 => format!("{:.1} kB", n / 1e3),
        n if n < 1e9 => format!("{:.1} MB", n / 1e6),
        n => format!("{:.2} GB", n / 1e9),
    }
}

fn count(n: u64) -> String {
    match n {
        n if n < 10_000 => n.to_string(),
        n if n < 1_000_000 => format!("{}k", n / 1000),
        n => format!("{:.1}M", n as f64 / 1e6),
    }
}

fn clock(s: f32) -> String {
    format!("{}:{:02}", s as u32 / 60, s as u32 % 60)
}

pub fn show(ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) {
    let root = app.ws.as_ref().map(|w| w.root.clone()).unwrap_or_default();
    let Some(p) = &mut app.running.perf else { return };
    let (samples, over) = match p.monitor.watched.lock() {
        Ok(w) => (w.samples.clone(), w.over),
        Err(_) => return,
    };
    widgets::bar(ui, 34.0, |ui| {
        ui.label(RichText::new("Performance").font(theme::bold(12.5)).color(theme::TEXT));
        ui.add_space(6.0);
        let (text, color) = match p.held {
            _ if over => ("ended", theme::TEXT3),
            Some(_) => ("paused", theme::AMBER),
            None => ("running", theme::CORAL),
        };
        widgets::chip(ui, text, color, true);
        ui.add_space(6.0);
        let l = samples.last().copied().unwrap_or_default();
        let s = if l.threads == 1 { "" } else { "s" };
        let mut about = format!("{} · {} thread{s}", p.label, l.threads);
        if l.processes > 1 {
            about += &format!(" · {} processes", l.processes);
        }
        ui.label(RichText::new(about).font(theme::mono(11.5)).color(theme::TEXT3));
    });
    let area = ui.available_rect_before_wrap();
    let area = area.shrink2(vec2(14.0, 8.0));
    // Beside each other when that leaves both of them wide enough.
    let height = if p.memory.is_some() { (area.height() * 0.4).clamp(70.0, 130.0) } else { 150.0 };
    let height = height.min(area.height());
    let half = (area.width() - 24.0) / 2.0;
    let left = Rect::from_min_size(area.min, vec2(half, height));
    let right = left.translate(vec2(half + 24.0, 0.0));
    let percent = |v: f32| format!("{:.0} %", v);
    chart(ui, left, "CPU", CPU, &samples, |s| s.cpu * 100.0, percent, 100.0);
    chart(ui, right, "Memory", MEMORY, &samples, |s| s.bytes as f32, |v| bytes(v as u64), 1e6);

    let below = Rect::from_min_max(pos2(area.left(), left.bottom() + 10.0), area.max);
    if below.height() < 24.0 {
        return;
    }
    ui.scope_builder(egui::UiBuilder::new().max_rect(below), |ui| {
        let Some(m) = &p.memory else {
            if heap::available() {
                ui.horizontal(|ui| {
                    let text = "Which code holds the memory? That takes a run of its own.";
                    ui.label(RichText::new(text).color(theme::TEXT3));
                    ui.add_space(8.0);
                    if ui.button("Run and watch memory").clicked() {
                        acts.push(Act::Launch(How::Memory, p.label.clone()));
                    }
                });
            }
            return;
        };
        let read = m.read.lock().map(|r| r.clone()).unwrap_or_else(|_| Err(String::new()));
        match read {
            Ok(r) => table(ui, &r, &root, &mut p.sort, &mut p.open, acts),
            Err(e) => drop(ui.label(RichText::new(e).color(theme::TEXT3))),
        }
    });
}

/// One line over time. `least` keeps the scale from zooming in on noise.
#[allow(clippy::too_many_arguments)]
fn chart(
    ui: &Ui,
    rect: Rect,
    name: &str,
    color: Color32,
    all: &[Sample],
    value: impl Fn(&Sample) -> f32,
    text: impl Fn(f32) -> String,
    least: f32,
) {
    let p = ui.painter_at(rect.expand(6.0));
    let head =
        |x, align, t: String, font, c| p.text(pos2(x, rect.top()), align, t, font, c).right() + 8.0;
    let x = head(rect.left(), Align2::LEFT_TOP, name.into(), theme::ui(12.0), theme::TEXT3);
    let now = all.last().map_or(0.0, &value);
    head(x, Align2::LEFT_TOP, text(now), theme::bold(13.0), theme::TEXT);
    let peak = all.iter().map(&value).fold(0.0, f32::max);
    let most = format!("peak {}", text(peak));
    head(rect.right(), Align2::RIGHT_TOP, most, theme::mono(10.5), theme::FAINT);

    let plot = Rect::from_min_max(rect.min + vec2(0.0, 22.0), rect.max - vec2(0.0, 14.0));
    let top = nice((peak * 1.05).max(least));
    // The last two minutes, or everything once it is over that.
    let end = all.last().map_or(0.0, |s| s.at).max(30.0);
    let begin = (end - 120.0).max(0.0);
    let x_of = |at: f32| plot.left() + (at - begin) / (end - begin) * plot.width();
    let y_of = |v: f32| plot.bottom() - v / top * plot.height();
    for part in [0.0, 0.5, 1.0] {
        let y = y_of(top * part);
        p.hline(plot.x_range(), y, Stroke::new(1.0, theme::BORDER));
    }
    p.text(plot.right_top(), Align2::RIGHT_TOP, text(top), theme::mono(10.0), theme::FAINT);
    let below = |x, align, at: f32| {
        p.text(pos2(x, plot.bottom() + 3.0), align, clock(at), theme::mono(10.0), theme::FAINT);
    };
    below(plot.left(), Align2::LEFT_TOP, begin);
    below(plot.right(), Align2::RIGHT_TOP, end);

    let shown: Vec<(f32, f32)> =
        all.iter().filter(|s| s.at >= begin).map(|s| (s.at, value(s))).collect();
    let points: Vec<Pos2> = shown.iter().map(|(at, v)| pos2(x_of(*at), y_of(*v))).collect();
    if points.len() > 1 {
        // egui fills convex shapes only, so slice by slice.
        let mut mesh = egui::Mesh::default();
        let fill = color.gamma_multiply(0.13);
        for (i, q) in points.iter().enumerate() {
            mesh.colored_vertex(*q, fill);
            mesh.colored_vertex(pos2(q.x, plot.bottom()), fill);
            if i > 0 {
                let n = i as u32 * 2;
                mesh.add_triangle(n - 2, n - 1, n);
                mesh.add_triangle(n - 1, n, n + 1);
            }
        }
        p.add(Shape::mesh(mesh));
        p.add(Shape::line(points.clone(), Stroke::new(2.0, color)));
    }
    if let Some(q) = points.last() {
        p.circle_filled(*q, 3.0, color);
    }

    let r = ui.interact(rect, ui.scope_id().with(name), Sense::hover());
    let Some(at) = r.hover_pos() else { return };
    let near = (0..points.len())
        .min_by(|a, b| (points[*a].x - at.x).abs().total_cmp(&(points[*b].x - at.x).abs()));
    let Some(i) = near else { return };
    p.vline(points[i].x, plot.y_range(), Stroke::new(1.0, theme::BORDER_STRONG));
    p.circle(points[i], 4.0, color, Stroke::new(2.0, theme::WINDOW));
    r.on_hover_text_at_pointer(format!("{}  at {}", text(shown[i].1), clock(shown[i].0)));
}

/// The next number up that is easy to read.
fn nice(v: f32) -> f32 {
    let base = 10f32.powf(v.max(1e-6).log10().floor());
    [1.0, 1.5, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0]
        .into_iter()
        .map(|m| m * base)
        .find(|n| *n >= v)
        .unwrap_or(v)
}

const COLUMNS: [f32; 3] = [92.0, 76.0, 92.0];

fn table(
    ui: &mut Ui,
    r: &Report,
    root: &Path,
    sort: &mut Sort,
    open: &mut HashSet<Option<Spot>>,
    acts: &mut Vec<Act>,
) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut sites: Vec<&Site> = r.sites.iter().collect();
    match sort {
        Sort::Live => {}
        Sort::LiveCount => sites.sort_by_key(|s| std::cmp::Reverse(s.live_count)),
        Sort::All => sites.sort_by_key(|s| std::cmp::Reverse(s.all_bytes)),
    }
    let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
    let columns = [
        ("Held now", Sort::Live, "Bytes that were not given back yet"),
        ("Pieces", Sort::LiveCount, "How many pieces that is"),
        ("Ever", Sort::All, "All bytes asked for since the start"),
    ];
    let mut x = head.left();
    for ((name, by, tip), w) in columns.into_iter().zip(COLUMNS) {
        let cell = Rect::from_min_size(pos2(x, head.top()), vec2(w, 20.0));
        let c = ui.interact(cell, ui.scope_id().with(name), Sense::click());
        let color = if *sort == by { theme::TEXT } else { theme::TEXT3 };
        let at = pos2(cell.right() - 10.0, cell.center().y);
        widgets::text_at(ui, at, Align2::RIGHT_CENTER, name, theme::ui(11.5), color);
        if c.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(tip).clicked() {
            *sort = by;
        }
        x += w;
    }
    let total = format!(
        "{} held, {} asked for in {} calls",
        bytes(r.live),
        bytes(r.allocated),
        count(r.count)
    );
    let (font, left) = (theme::ui(11.5), pos2(x + 24.0, head.top() + 10.0));
    widgets::text_at(ui, left, Align2::LEFT_CENTER, &total, font, theme::TEXT3);
    ui.painter().hline(head.x_range(), head.bottom(), Stroke::new(1.0, theme::BORDER));

    let most = sites.iter().map(|s| s.live_bytes).max().unwrap_or(1).max(1);
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        for s in sites.iter().filter(|s| s.all_bytes > 0).take(200) {
            let key = s.calls.first().cloned();
            let is_open = open.contains(&key);
            let size = vec2(ui.available_width(), 22.0);
            let (rect, r) = ui.allocate_exact_size(size, Sense::click());
            if r.hovered() {
                ui.painter().rect_filled(rect, 4, theme::HOVER);
            }
            let share = s.live_bytes as f32 / most as f32 * (COLUMNS[0] - 14.0);
            let bar = Rect::from_min_size(
                pos2(rect.left() + COLUMNS[0] - 8.0 - share, rect.bottom() - 4.0),
                vec2(share, 2.0),
            );
            ui.painter().rect_filled(bar, 1, MEMORY);
            let mut x = rect.left();
            for (text, w) in
                [bytes(s.live_bytes), count(s.live_count), bytes(s.all_bytes)].iter().zip(COLUMNS)
            {
                let at = pos2(x + w - 10.0, rect.center().y);
                widgets::text_at(
                    ui,
                    at,
                    Align2::RIGHT_CENTER,
                    text,
                    theme::mono(11.5),
                    theme::TEXT2,
                );
                x += w;
            }
            let fold = if is_open { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT };
            icons::paint(ui.painter(), fold, pos2(x + 10.0, rect.center().y), 12.0, theme::TEXT3);
            let (what, wher) = describe(key.as_ref());
            place(ui, pos2(x + 24.0, rect.center().y), rect.right(), (&what, &wher), theme::TEXT);
            if r.clicked() && !open.remove(&key) {
                open.insert(key.clone());
            }
            if r.double_clicked() {
                go(key.as_ref(), acts);
            }
            r.context_menu(|ui| {
                if key.as_ref().is_some_and(|k| k.path.is_some())
                    && item(ui, MenuItem::new(icons::FILE_CODE, "Go to line"))
                {
                    go(key.as_ref(), acts);
                }
                if item(ui, MenuItem::new(icons::COPY, "Copy calls")) {
                    let calls = s.calls.iter().map(|c| describe(Some(c)));
                    let calls: String = calls.map(|(a, b)| format!("{a}  {b}\n")).collect();
                    acts.push(Act::Copy(calls));
                }
            });
            if is_open {
                for c in &s.calls {
                    let (what, wher) = describe(Some(c));
                    let size = vec2(ui.available_width(), 20.0);
                    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
                    // Our own lines among those of others.
                    let ours = c.path.as_ref().is_some_and(|p| p.starts_with(root));
                    let color = if ours { theme::TEXT } else { theme::TEXT3 };
                    let left: f32 = COLUMNS.iter().sum::<f32>() + 40.0;
                    if r.hovered() && c.path.is_some() {
                        ui.painter().rect_filled(
                            rect.with_min_x(rect.left() + left),
                            4,
                            theme::HOVER,
                        );
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    place(
                        ui,
                        pos2(rect.left() + left, rect.center().y),
                        rect.right(),
                        (&what, &wher),
                        color,
                    );
                    if r.clicked() {
                        go(Some(c), acts);
                    }
                }
            }
        }
    });
}

fn go(s: Option<&Spot>, acts: &mut Vec<Act>) {
    if let Some((p, line)) = s.and_then(|s| Some((s.path.clone()?, s.line))) {
        acts.push(Act::OpenAt(p, line.into(), 0));
    }
}

fn describe(s: Option<&Spot>) -> (String, String) {
    let Some(s) = s else { return ("somewhere without a name".into(), String::new()) };
    // `<hash>` at the end of Rust names helps nobody.
    let f =
        s.function.rsplit_once("::h").filter(|(_, h)| h.len() == 16).map_or(&*s.function, |x| x.0);
    let file = s.path.as_ref().and_then(|p| p.file_name()).map(|f| f.to_string_lossy());
    let at = file.map(|f| format!("{f}:{}", s.line + 1)).unwrap_or_default();
    (f.to_string(), at)
}

fn place(ui: &Ui, at: Pos2, right: f32, (what, wher): (&str, &str), color: Color32) {
    let side = ui.painter().layout_no_wrap(wher.into(), theme::mono(11.0), theme::TEXT3);
    let room = right - at.x - side.size().x - 24.0;
    let g = widgets::fit(ui, what, theme::mono(12.0), color, room);
    let x = at.x + g.size().x + 12.0;
    let y = |h: f32| at.y - h / 2.0;
    ui.painter().galley(pos2(at.x, y(g.size().y)), g, color);
    ui.painter().galley(pos2(x, y(side.size().y)), side, theme::TEXT3);
}

/// Two words on how it is doing, for the tab.
pub fn summary(p: &Perf) -> String {
    let last = p.monitor.watched.lock().ok().and_then(|w| w.samples.last().copied());
    last.map(|s| format!("{:.0} % · {}", s.cpu * 100.0, bytes(s.bytes))).unwrap_or_default()
}

/// A way in from elsewhere: the performance of what runs, or how to see it.
pub fn button(ui: &mut Ui, app: &App, acts: &mut Vec<Act>) {
    if app.running.perf.as_ref().is_some_and(|p| !p.over())
        && widgets::icon_button(ui, icons::ACTIVITY, "CPU and memory").clicked()
    {
        acts.push(Act::Cmd(Cmd::ShowPerformance));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_well() {
        assert_eq!([bytes(12), bytes(1234), bytes(56_700_000)], ["12 B", "1.2 kB", "56.7 MB"]);
        assert_eq!([count(9999), count(12_345), count(2_500_000)], ["9999", "12k", "2.5M"]);
        assert_eq!([nice(101.0), nice(0.7), nice(4.1e6)], [150.0, 0.8, 5e6]);
        let s = Spot {
            function: "a::b::h0123456789abcdef".into(),
            path: Some("/x/y.rs".into()),
            line: 4,
        };
        assert_eq!(describe(Some(&s)), ("a::b".to_string(), "y.rs:5".to_string()));
    }
}

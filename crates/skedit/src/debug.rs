//! Running programs, and looking into them while they run.

use crate::app::{Act, App, View};
use crate::commands::{self, Cmd};
use crate::dialogs::Dialog;
use crate::doc::Doc;
use crate::icons::{self, Icon};
use crate::panel::Slot;
use crate::perf::Perf;
use crate::terminal::Spec;
use crate::theme;
use crate::widgets::{self, MenuItem, item, menu_line};
use eframe::egui::{
    self, Align, Color32, CursorIcon, Key, Layout, Margin, Rect, Response, RichText, ScrollArea,
    Sense, Stroke, TextEdit, Ui, ViewportCommand, pos2, vec2,
};
use skedit_core::build::{self, Job};
use skedit_core::dap::{Breakpoint, Breakpoints, Launch, Session, State, Step, Variable};
use skedit_core::export;
use skedit_core::heap::Heap;
use skedit_core::json::{Json, obj};
use skedit_core::ops;
use skedit_core::workspace::{Label, Workspace};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum How {
    Run,
    Debug,
    /// With the library that tells what holds memory.
    Memory,
}

impl How {
    fn verb(self) -> &'static str {
        match self {
            How::Run => "Run",
            How::Debug => "Debug",
            How::Memory => "Watch memory of",
        }
    }
}

/// A program in the debugger.
pub struct Debugging {
    pub session: Session,
    label: Label,
    terminal: Option<u64>,
    command: Vec<String>,
    /// Adapters to try when this one does not work.
    left: Vec<Vec<String>>,
    seen: u64,
    /// The view to go back to.
    before: Option<(View, bool)>,
    asked: HashMap<(String, u64, usize), i64>,
    /// Lines typed in the console that have no answer yet. The text is there while
    /// it can still turn out to be a command, and then why it is no expression.
    waiting: Vec<(i64, Option<String>, String)>,
    over: bool,
}

#[derive(Default)]
pub struct Running {
    /// What to do when the build is done.
    pub after: Option<(How, Label)>,
    /// What was started last.
    pub last: Option<Label>,
    pub program: Option<Vec<String>>,
    pub debug: Option<Debugging>,
    pub perf: Option<Perf>,
    pub breakpoints: Breakpoints,
    pub watches: Vec<String>,
    /// Someone said that debug info can wait.
    pub without_info: bool,
    new_watch: String,
    console: String,
    /// What is unfolded, by path from the top. It stays so from stop to stop.
    open: HashSet<String>,
    closed: HashSet<&'static str>,
}

impl App {
    // ---- starting

    /// Builds a program, and then runs it.
    pub fn launch(&mut self, how: How, l: Label) {
        let Some(ws) = &self.ws else { return self.fail("Open a workspace first") };
        let known = ws.target(&l).and_then(|(_, t)| ws.template(t)?.languages.first());
        if how == How::Debug {
            if self.debugging() {
                return self.fail("Something is being debugged already. Stop it first");
            }
            if known.is_none_or(|k| k.debuggers.is_empty()) {
                let what = known.map_or(l.to_string(), |k| k.name.clone());
                return self.fail(format!("No template says how to debug {what}"));
            }
        }
        if how != How::Run && !self.running.without_info && ops::lacks_debug_info(ws) {
            self.dialog = Some(Dialog::DebugInfo { how, label: l });
            return;
        }
        let label = l.clone();
        if self.start_job(vec![l.clone()], move |ws, ctx| {
            Job::program(ws, label, move || ctx.request_repaint())
        }) {
            self.running.last = Some(l.clone());
            self.running.after = Some((how, l));
            self.running.program = None;
        }
    }

    /// The build went well.
    pub fn start_program(&mut self) {
        let (Some((how, l)), Some(command)) =
            (self.running.after.take(), self.running.program.take())
        else {
            return self.fail("The build tool did not say how to run that");
        };
        let Some(ws) = &self.ws else { return };
        let root = ws.root.clone();
        // One tab for each program. What it said last time makes room.
        let old = |t: &&crate::terminal::Terminal| {
            t.origin.as_ref().is_some_and(|(_, x)| *x == l) && t.screen.lock().ended.is_some()
        };
        if let Some(id) = self.panel.terminals.iter().find(old).map(|t| t.id) {
            self.panel.close(id);
        }
        if how == How::Debug {
            let lang = ws.target(&l).and_then(|(_, t)| ws.template(t)?.languages.first());
            let left = lang.map(|k| k.debuggers.clone()).unwrap_or_default();
            return self.start_debugger(l, command, left);
        }
        let heap = match (how == How::Memory).then(|| Heap::prepare(&root)).transpose() {
            Ok(h) => h,
            Err(e) => return self.fail(e),
        };
        let env = heap.as_ref().map(Heap::env).unwrap_or_default();
        let dir = Some(build::starts_in(ws, &l));
        let spec = Spec { program: Some(command), dir, env };
        let watch = how == How::Memory;
        let Some(t) = self.start_terminal(spec, Some(l.name.clone())) else { return };
        t.origin = Some((how, l.clone()));
        if let Some(pid) = t.pid {
            self.running.perf = Some(Perf::start(l, pid, heap, root, self));
        }
        if watch {
            self.panel.show(Slot::Performance);
        }
    }

    fn start_debugger(&mut self, l: Label, command: Vec<String>, mut left: Vec<Vec<String>>) {
        let Some(ws) = &self.ws else { return };
        let root = ws.root.clone();
        let stop_in = ws
            .target(&l)
            .and_then(|(_, t)| ws.template(t)?.languages.first())
            .map(|k| k.stop_in.clone())
            .unwrap_or_default();
        let dir = build::starts_in(ws, &l);
        let names: Vec<String> = left.iter().map(|a| a[0].clone()).collect();
        let mut terminal = self.running.debug.take().and_then(|d| d.terminal);
        let mut tty = None;
        while !left.is_empty() {
            let mut adapter = left.remove(0);
            if adapter.iter().any(|a| a.contains("{{tty}}")) {
                if let Some(id) = terminal.take() {
                    self.panel.close(id);
                }
                let Some((id, name)) = self.hold_terminal(&l, &root) else { continue };
                (terminal, tty) = (Some(id), Some(name));
            }
            for a in &mut adapter {
                *a = a.replace("{{tty}}", tty.as_deref().unwrap_or_default());
            }
            let launch = Launch {
                adapter,
                program: command[0].clone(),
                args: command[1..].to_vec(),
                dir: dir.clone(),
                env: vec![],
                breakpoints: self.running.breakpoints.clone(),
                functions: stop_in.clone(),
            };
            let ctx = self.ctx.clone();
            let Ok(session) = Session::start(launch, move || ctx.request_repaint()) else {
                if let Some(id) = terminal.take() {
                    self.panel.close(id);
                }
                continue;
            };
            self.running.debug = Some(Debugging {
                session,
                label: l,
                terminal,
                command,
                left,
                seen: 0,
                before: None,
                asked: HashMap::new(),
                waiting: vec![],
                over: false,
            });
            return;
        }
        self.fail(format!("None of these debuggers is installed: {}", names.join(", ")));
    }

    /// A terminal with nobody in it, for a debugger to run a program in.
    fn hold_terminal(&mut self, l: &Label, root: &Path) -> Option<(u64, String)> {
        let exe = std::env::current_exe().ok()?;
        let file = skedit_core::dirs::generated().join(format!("tty-{}", std::process::id()));
        let _ = std::fs::create_dir_all(file.parent()?);
        let _ = std::fs::remove_file(&file);
        let program = [exe, "--hold-terminal".into(), file.clone()];
        let program = program.iter().map(|p| p.display().to_string()).collect();
        let spec = Spec { program: Some(program), dir: Some(root.into()), env: vec![] };
        let t = self.start_terminal(spec, Some(l.name.clone()))?;
        t.origin = Some((How::Debug, l.clone()));
        let id = t.id;
        // It takes a few milliseconds.
        let begin = Instant::now();
        while begin.elapsed() < Duration::from_secs(2) {
            if let Ok(name) = std::fs::read_to_string(&file)
                && name.ends_with('\n')
            {
                let _ = std::fs::remove_file(&file);
                return Some((id, name.trim().to_string()));
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        self.panel.close(id);
        None
    }

    // ---- going along

    pub fn debugging(&self) -> bool {
        self.running.debug.as_ref().is_some_and(|d| !d.session.ended())
    }

    /// Has time stand still for the charts when it does for the program.
    pub fn hold_time(&mut self) {
        let Some(p) = &mut self.running.perf else { return };
        let debug = self.running.debug.as_ref().map(|d| &d.session);
        let held = debug.filter(|s| s.stopped() && s.pid == Some(p.monitor.pid));
        p.hold(held.map(|s| s.stops));
    }

    pub fn poll_debugger(&mut self) {
        self.track_breakpoints();
        let Some(mut d) = self.running.debug.take() else { return };
        let starting = d.session.state == State::Starting;
        if !d.session.poll() {
            self.running.debug = Some(d);
            return;
        }
        if d.session.ended() && starting && d.session.pid.is_none() && !d.left.is_empty() {
            // Installed but broken, `rust-gdb` without `gdb` for one.
            let (l, command, left) = (d.label.clone(), d.command.clone(), d.left.clone());
            if let Some(id) = d.terminal {
                self.panel.close(id);
            }
            return self.start_debugger(l, command, left);
        }
        if let Some(t) = d.session.in_terminal.take() {
            let spec = Spec {
                program: Some(t.args.clone()),
                dir: Some(t.dir.clone()),
                env: t.env.clone(),
            };
            let name = d.label.name.clone();
            let started = self.start_terminal(spec, Some(name)).map(|n| {
                n.origin = Some((How::Debug, d.label.clone()));
                (n.id, n.pid)
            });
            d.terminal = started.map(|s| s.0).or(d.terminal);
            d.session.started_in_terminal(&t, started.and_then(|s| s.1));
        }
        if let (Some(pid), Some(ws)) = (d.session.pid, &self.ws)
            && self.running.perf.as_ref().is_none_or(|p| p.monitor.pid != pid)
            && !d.session.ended()
        {
            self.running.perf =
                Some(Perf::start(d.label.clone(), pid, None, ws.root.clone(), self));
        }
        d.waiting.retain_mut(|(id, text, why)| match d.session.result(*id).cloned() {
            // Some debuggers take only commands there, and others both.
            Some(Err(e)) if text.is_some() => {
                *why = e;
                *id = d.session.evaluate(&text.take().unwrap_or_default(), "repl");
                true
            }
            Some(r) => {
                // Neither worked. The first reason is the better one for an expression,
                // and the second one for a command.
                let said = r.map_or_else(|e| format!("{why}\n{e}"), |v| shown(&v));
                d.session.said.extend(said.trim().lines().map(String::from));
                false
            }
            None => true,
        });
        let here = d.session.here().and_then(|f| Some((f.path.clone()?, f.line)));
        if d.session.stopped() && d.session.stops != d.seen && !d.session.frames.is_empty() {
            d.seen = d.session.stops;
            if d.before.is_none() {
                d.before = Some((self.view, self.sidebar));
            }
            (self.view, self.sidebar) = (View::Debug, true);
            if let Some((p, line)) = here {
                self.open_at(&p, line.into(), 0);
            }
            self.ctx.send_viewport_cmd(ViewportCommand::Focus);
            self.ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Informational,
            ));
        }
        if let (State::Ended(code), false) = (&d.session.state, d.over) {
            d.over = true;
            let code = *code;
            if let Some(t) =
                d.terminal.and_then(|id| self.panel.terminals.iter().find(|t| t.id == id))
            {
                t.finish(code);
            }
            if let Some((view, sidebar)) = d.before.take()
                && self.view == View::Debug
            {
                (self.view, self.sidebar) = (view, sidebar);
            }
            match (code, d.session.pid) {
                (Some(c), _) => self.say(format!("{} ended with exit code {c}", d.label.name)),
                (None, Some(_)) => self.say(format!("{} was stopped", d.label.name)),
                (None, None) => {
                    let why = d.session.said.last().cloned().unwrap_or_default();
                    self.fail(format!("The debugger could not start {}: {why}", d.label.name));
                    self.panel.show(Slot::Console);
                }
            }
        }
        self.running.debug = Some(d);
        self.hold_time();
    }

    /// Ends what is running. False when nothing was.
    pub fn stop_program(&mut self) -> bool {
        if let Some(d) = self.running.debug.as_mut().filter(|d| !d.session.ended()) {
            d.session.stop();
            // Comes back to see whether that worked.
            self.ctx.request_repaint_after(Duration::from_millis(2100));
            return true;
        }
        let id = self.panel.slot;
        let runs =
            |t: &&crate::terminal::Terminal| t.origin.is_some() && t.screen.lock().ended.is_none();
        // The one in front, or else the last one.
        let all: Vec<_> = self.panel.terminals.iter().filter(runs).collect();
        let one = all.iter().find(|t| id == Slot::Terminal(t.id)).or(all.last());
        one.map(|t| t.finish(None)).is_some()
    }

    pub fn program_runs(&self) -> bool {
        self.debugging()
            || self
                .panel
                .terminals
                .iter()
                .any(|t| t.origin.is_some() && t.screen.lock().ended.is_none())
    }

    pub fn step(&mut self, s: Step) {
        if let Some(d) = &mut self.running.debug {
            d.session.step(s);
        }
    }

    // ---- breakpoints

    pub fn toggle_breakpoint(&mut self, path: &Path, line: u32) {
        let all = self.running.breakpoints.entry(path.to_path_buf()).or_default();
        match all.iter().position(|b| b.line == line) {
            Some(i) => drop(all.remove(i)),
            None => all.push(Breakpoint { line, condition: None }),
        }
        self.breakpoints_changed(path);
    }

    pub fn set_condition(&mut self, path: &Path, line: u32, condition: &str) {
        let condition = Some(condition.trim().to_string()).filter(|c| !c.is_empty());
        let all = self.running.breakpoints.entry(path.to_path_buf()).or_default();
        match all.iter_mut().find(|b| b.line == line) {
            Some(b) => b.condition = condition,
            None => all.push(Breakpoint { line, condition }),
        }
        self.breakpoints_changed(path);
    }

    fn breakpoints_changed(&mut self, path: &Path) {
        let all = self.running.breakpoints.get_mut(path).map(|all| {
            all.sort_by_key(|b| b.line);
            all.dedup_by_key(|b| b.line);
            all.clone()
        });
        if let Some(d) = &mut self.running.debug {
            d.session.set_breakpoints(path, all.unwrap_or_default());
        }
        self.running.breakpoints.retain(|_, b| !b.is_empty());
        self.keep_breakpoints();
    }

    fn keep_breakpoints(&self) {
        let Some(ws) = &self.ws else { return };
        let one = |(p, all): (&PathBuf, &Vec<Breakpoint>)| {
            let lines = all.iter().map(|b| {
                let c = b.condition.as_deref().map_or(skedit_core::json::NULL, Json::from);
                obj([("line", i64::from(b.line).into()), ("condition", c)])
            });
            (p.display().to_string(), Json::Arr(lines.collect()))
        };
        let all = Json::Obj(self.running.breakpoints.iter().map(one).collect());
        let file = breakpoints_file(ws);
        // Losing these is a pity, not a problem.
        let _ = file.parent().map(std::fs::create_dir_all);
        let _ = ops::write_atomic(&file, all.to_string().as_bytes());
    }

    pub fn load_breakpoints(&mut self) {
        let Some(ws) = &self.ws else { return };
        let text = std::fs::read_to_string(breakpoints_file(ws)).unwrap_or_default();
        let Ok(Json::Obj(all)) = Json::parse(&text) else { return };
        for (path, lines) in all.iter().filter(|(p, _)| Path::new(p).is_file()) {
            let one = |b: &Json| Breakpoint {
                line: b.get("line").num().unwrap_or(0.0) as u32,
                condition: b.get("condition").str().map(String::from),
            };
            self.running.breakpoints.insert(path.into(), lines.arr().iter().map(one).collect());
        }
    }

    /// Breakpoints stay with their code when lines come and go above them.
    fn track_breakpoints(&mut self) {
        let Some(d) = self.docs.get_mut(self.active).filter(|d| d.buffer.loading().is_none())
        else {
            return;
        };
        let now = (d.buffer.revision, d.buffer.lines());
        let was = d.seen.replace(now);
        let Some((revision, lines)) = was.filter(|w| w.1 != now.1 && w.0 != now.0) else { return };
        let _ = revision;
        let Some(all) = d.path.as_ref().and_then(|p| self.running.breakpoints.get_mut(p)) else {
            return;
        };
        let cursor = d.buffer.line_of(d.cursor) as i64;
        let more = now.1 as i64 - lines as i64;
        let at = if more > 0 { cursor - more } else { cursor };
        // A line break at the start of a line pushes that line down.
        let whole = more > 0 && d.line_text(at.max(0) as u64).trim().is_empty();
        for b in all.iter_mut() {
            b.line = moved(b.line, at, more, whole);
        }
        all.dedup_by_key(|b| b.line);
        self.keep_breakpoints();
    }
}

/// Where a line is after `more` lines came in below line `at`, or went.
fn moved(line: u32, at: i64, more: i64, whole: bool) -> u32 {
    let l = i64::from(line);
    let new = if l > at || (whole && l == at) { (l + more).max(at) } else { l };
    new.max(0) as u32
}

fn breakpoints_file(ws: &Workspace) -> PathBuf {
    export::dir(ws).join("breakpoints.json")
}

fn shown(v: &Variable) -> String {
    match (v.value.is_empty(), v.kind.is_empty()) {
        (true, false) => format!("{{{}}}", v.kind),
        _ => v.value.clone(),
    }
}

/// The expression around a place in the text: `a.b->c`, up to the word pointed at.
pub fn expression(d: &Doc, at: u64) -> Option<String> {
    let (line, _) = d.line_col(at);
    let word = d.word_at(at);
    let start = d.buffer.line_start(line);
    let text = d.buffer.text(start..word.end.min(start + 2000));
    let from = usize::try_from(word.start.checked_sub(start)?).ok()?;
    expression_in(&text, from)
}

fn expression_in(text: &str, word: usize) -> Option<String> {
    let first = text.get(word..)?.chars().next()?;
    if !(first.is_alphabetic() || first == '_') {
        return None;
    }
    let mut from = word;
    loop {
        let before = &text[..from];
        let Some(rest) = [".", "->", "::"].iter().find_map(|sep| before.strip_suffix(sep)) else {
            break;
        };
        let name = rest.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
        if name.len() == rest.len() {
            // Something like `f(x).y`. Calling functions to show a tip is asking
            // for trouble.
            return None;
        }
        from = name.len();
    }
    Some(text[from..].to_string())
}

// ---- the panel at the side

fn section(ui: &mut Ui, app: &mut App, name: &'static str, count: usize) -> bool {
    let open = !app.running.closed.contains(name);
    ui.add_space(6.0);
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
    let icon = if open { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT };
    let y = rect.center().y;
    icons::paint(ui.painter(), icon, pos2(rect.left() + 17.0, y), 13.0, theme::TEXT3);
    let at = pos2(rect.left() + 28.0, y);
    let left = egui::Align2::LEFT_CENTER;
    let end = widgets::text_at(ui, at, left, name, theme::bold(12.5), theme::TEXT).right();
    if count > 0 {
        let n = count.to_string();
        widgets::text_at(ui, pos2(end + 8.0, y), left, &n, theme::mono(11.0), theme::FAINT);
    }
    if r.on_hover_cursor(CursorIcon::PointingHand).clicked() {
        match open {
            true => app.running.closed.insert(name),
            false => app.running.closed.remove(name),
        };
    }
    open
}

struct Row<'a> {
    depth: usize,
    /// Whether it is unfolded, for things that have something inside.
    fold: Option<bool>,
    name: &'a str,
    name_color: Color32,
    value: &'a str,
    value_color: Color32,
    /// The value matters more than the name when there is no room for both.
    keep: bool,
    marked: bool,
}

fn row(ui: &mut Ui, r: &Row) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 21.0), Sense::click());
    let inner = rect.shrink2(vec2(6.0, 0.0));
    if r.marked {
        ui.painter().rect_filled(inner, 4, theme::CORAL_DIM);
    } else if response.hovered() {
        ui.painter().rect_filled(inner, 4, theme::HOVER);
    }
    let mut x = rect.left() + 17.0 + r.depth as f32 * 12.0;
    if let Some(open) = r.fold {
        let icon = if open { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT };
        icons::paint(ui.painter(), icon, pos2(x, rect.center().y), 11.0, theme::TEXT3);
    }
    x += 11.0;
    let font = theme::mono(12.0);
    let mut room = rect.right() - x - 14.0;
    if r.keep {
        let value = ui.painter().layout_no_wrap(r.value.into(), font.clone(), r.value_color);
        room = (room - value.size().x - 10.0).max(60.0);
    }
    let name = widgets::fit(ui, r.name, font.clone(), r.name_color, room);
    let y = rect.center().y - name.size().y / 2.0;
    let w = name.size().x;
    ui.painter().galley(pos2(x, y), name, r.name_color);
    x += w + 10.0;
    let value = widgets::fit(ui, r.value, font, r.value_color, rect.right() - x - 14.0);
    ui.painter().galley(pos2(x, y), value, r.value_color);
    response
}

fn note(ui: &mut Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.add_space(28.0);
        ui.label(RichText::new(text).font(theme::ui(12.0)).color(theme::FAINT));
    });
}

/// The buttons for a program that is being debugged.
pub fn controls(ui: &mut Ui, app: &App, acts: &mut Vec<Act>) {
    let Some(d) = app.running.debug.as_ref().filter(|d| !d.session.ended()) else { return };
    let stopped = d.session.stopped();
    let mut one = |ui: &mut Ui, icon: Icon, tip: &str, c: Cmd| {
        let key = commands::key_text(ui.ctx(), commands::info(c));
        if widgets::icon_button(ui, icon, &format!("{tip}  {key}")).clicked() {
            acts.push(Act::Cmd(c));
        }
    };
    match stopped {
        true => one(ui, icons::PLAY, "Go on", Cmd::DebugProject),
        false => one(ui, icons::PAUSE, "Pause", Cmd::Pause),
    }
    ui.add_enabled_ui(stopped, |ui| {
        one(ui, icons::STEP_OVER, "Step over", Cmd::StepOver);
        one(ui, icons::STEP_INTO, "Step into", Cmd::StepInto);
        one(ui, icons::STEP_OUT, "Step out", Cmd::StepOut);
    });
    one(ui, icons::STOP, "Stop", Cmd::StopBuild);
}

pub fn side(ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) {
    widgets::bar(ui, 38.0, |ui| {
        ui.label(RichText::new("Debug").font(theme::bold(13.5)).color(theme::TEXT));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add_space(8.0);
                controls(ui, app, acts);
            });
        });
    });
    ui.spacing_mut().item_spacing.y = 0.0;
    let state = app.running.debug.as_ref().map(|d| d.session.state.clone());
    let live = app.debugging();
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        match state.filter(|_| live) {
            Some(State::Stopped(why)) => widgets::chip(ui, &why, theme::AMBER, true),
            Some(State::Starting) => widgets::chip(ui, "starting", theme::CORAL, true),
            Some(_) => widgets::chip(ui, "running", theme::CORAL, true),
            None => {
                let l = app.program_to_run();
                let text = l.as_ref().map_or("Debug".into(), |l| format!("Debug {}", l.name));
                let on = l.is_some() && !app.busy();
                let r = widgets::primary(ui, Some(icons::BUG), &text, on);
                if let Some(l) = l.filter(|_| r.clicked()) {
                    acts.push(Act::Launch(How::Debug, l));
                }
                r
            }
        };
    });
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        if live {
            variables(ui, app, acts);
            watches(ui, app, acts);
            calls(ui, app, acts);
        }
        breakpoints(ui, app, acts);
        ui.add_space(12.0);
    });
}

fn variables(ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) {
    if !section(ui, app, "Variables", 0) {
        return;
    }
    let Some(d) = &mut app.running.debug else { return };
    let scopes = d.session.scopes.clone();
    if !d.session.stopped() {
        return note(ui, "Shown when the program stops");
    }
    // One scope needs no heading, unless it is one that starts out closed.
    let several = scopes.len() > 1 || scopes.iter().any(|s| s.closed);
    for s in scopes {
        let path = s.name.clone();
        let flipped = app.running.open.contains(&path);
        let open = flipped != !s.closed;
        if several {
            let look = Row {
                depth: 0,
                fold: Some(open),
                name: &s.name,
                name_color: theme::TEXT3,
                value: "",
                value_color: theme::TEXT3,
                keep: false,
                marked: false,
            };
            if row(ui, &look).clicked() && !app.running.open.remove(&path) {
                app.running.open.insert(path.clone());
            }
        }
        if open || !several {
            d.session.expand(s.vars);
            inside(
                ui,
                &mut d.session,
                &mut app.running.open,
                &path,
                s.vars,
                usize::from(several),
                acts,
            );
        }
    }
}

fn inside(
    ui: &mut Ui,
    s: &mut Session,
    open: &mut HashSet<String>,
    path: &str,
    vars: i64,
    depth: usize,
    acts: &mut Vec<Act>,
) {
    let Some(all) = s.variables(vars).map(<[Variable]>::to_vec) else {
        return note(ui, "…");
    };
    if all.is_empty() {
        note(ui, "nothing in here");
    }
    for v in all.iter().take(500) {
        variable(ui, s, open, path, v, depth, acts);
    }
    if all.len() > 500 {
        note(ui, &format!("and {} more", all.len() - 500));
    }
}

fn variable(
    ui: &mut Ui,
    s: &mut Session,
    open: &mut HashSet<String>,
    parent: &str,
    v: &Variable,
    depth: usize,
    acts: &mut Vec<Act>,
) {
    let path = format!("{parent}/{}", v.name);
    let is_open = v.vars != 0 && open.contains(&path);
    let value = shown(v).replace('\n', " ");
    let look = Row {
        depth,
        fold: (v.vars != 0).then_some(is_open),
        name: &v.name,
        name_color: theme::TEXT2,
        value: &value,
        value_color: if v.value.is_empty() { theme::FAINT } else { theme::TEXT },
        keep: false,
        marked: false,
    };
    let r = row(ui, &look);
    if r.clicked() && v.vars != 0 && !open.remove(&path) {
        open.insert(path.clone());
    }
    r.context_menu(|ui| {
        if item(ui, MenuItem::new(icons::COPY, "Copy value")) {
            acts.push(Act::Copy(shown(v)));
        }
        if item(ui, MenuItem::new(icons::EYE, "Watch")) {
            acts.push(Act::Watch(v.name.clone()));
        }
    });
    r.on_hover_ui(|ui| {
        ui.label(RichText::new(&v.kind).font(theme::mono(11.5)).color(theme::TEXT3));
        ui.label(RichText::new(shown(v)).font(theme::mono(12.0)));
    });
    if is_open {
        s.expand(v.vars);
        // Deep enough. Lists can go in circles.
        if depth < 30 {
            inside(ui, s, open, &path, v.vars, depth + 1, acts);
        }
    }
}

impl Debugging {
    /// The value of an expression where we are now. Asks once for each stop.
    pub fn value(&mut self, expression: &str, context: &str) -> Option<Result<Variable, String>> {
        self.session.here()?;
        let key = (expression.to_string(), self.session.stops, self.session.frame);
        let id = match self.asked.get(&key) {
            Some(id) => *id,
            None => {
                self.asked.retain(|(_, stop, _), _| *stop == key.1);
                let id = self.session.evaluate(expression, context);
                self.asked.insert(key, id);
                id
            }
        };
        self.session.result(id).cloned()
    }
}

fn watches(ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) {
    if !section(ui, app, "Watch", app.running.watches.len()) {
        return;
    }
    let run = &mut app.running;
    let Some(d) = &mut run.debug else { return };
    let mut gone = None;
    for (i, w) in run.watches.iter().enumerate() {
        let before = ui.cursor().top();
        match d.value(w, "watch") {
            Some(Ok(v)) => {
                let v = Variable { name: w.clone(), ..v };
                variable(ui, &mut d.session, &mut run.open, "watch", &v, 0, acts);
            }
            other => {
                let value = match &other {
                    Some(Err(e)) => e.as_str(),
                    _ => "",
                };
                let look = Row {
                    depth: 0,
                    fold: None,
                    name: w,
                    name_color: theme::TEXT2,
                    value,
                    value_color: theme::FAINT,
                    keep: false,
                    marked: false,
                };
                row(ui, &look).on_hover_text(value);
            }
        }
        let line =
            Rect::from_min_size(pos2(ui.max_rect().right() - 26.0, before + 1.0), vec2(18.0, 18.0));
        let whole = Rect::from_x_y_ranges(ui.max_rect().x_range(), before..=before + 21.0);
        if ui.rect_contains_pointer(whole) {
            let x = ui.interact(line, ui.scope_id().with(("unwatch", i)), Sense::click());
            ui.painter().rect_filled(line, 4, theme::HOVER);
            icons::paint_in(ui.painter(), icons::X, line, 11.0, theme::TEXT3);
            if x.clicked() {
                gone = Some(i);
            }
        }
    }
    if let Some(i) = gone {
        run.watches.remove(i);
    }
    ui.add_space(3.0);
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        let edit = TextEdit::singleline(&mut run.new_watch)
            .hint_text("Add an expression")
            .font(theme::mono(12.0))
            .desired_width(ui.available_width() - 14.0);
        let r = ui.add(edit.margin(Margin::symmetric(6, 3)));
        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            let w = std::mem::take(&mut run.new_watch).trim().to_string();
            if !w.is_empty() && !run.watches.contains(&w) {
                run.watches.push(w);
            }
            r.request_focus();
        }
    });
}

fn calls(ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) {
    if !section(ui, app, "Call stack", 0) {
        return;
    }
    let root = app.ws.as_ref().map(|w| w.root.clone()).unwrap_or_default();
    let Some(d) = &mut app.running.debug else { return };
    let threads = d.session.threads.clone();
    if d.session.stopped() && threads.len() > 1 {
        for (id, name) in threads {
            let name = if name.is_empty() { format!("thread {id}") } else { name };
            let here = id == d.session.thread;
            let look = Row {
                depth: 0,
                fold: Some(here),
                name: &name,
                name_color: if here { theme::TEXT } else { theme::TEXT3 },
                value: &format!("{id}"),
                value_color: theme::FAINT,
                keep: false,
                marked: false,
            };
            if row(ui, &look).clicked() && !here {
                d.session.look_at(id);
            }
            if here {
                frames(ui, &mut d.session, &root, 1, acts);
            }
        }
    } else {
        frames(ui, &mut d.session, &root, 0, acts);
    }
}

fn frames(ui: &mut Ui, s: &mut Session, root: &Path, depth: usize, acts: &mut Vec<Act>) {
    let mut to = None;
    for (i, f) in s.frames.iter().enumerate() {
        let file = f.path.as_ref().and_then(|p| p.file_name()).map(|f| f.to_string_lossy());
        let at = file.map(|n| format!("{n}:{}", f.line + 1)).unwrap_or_default();
        let known = f.path.as_ref().is_some_and(|p| p.is_file());
        let ours = known && f.path.as_ref().is_some_and(|p| p.starts_with(root));
        let look = Row {
            depth,
            fold: None,
            name: &f.name,
            name_color: if ours { theme::TEXT } else { theme::TEXT3 },
            value: &at,
            value_color: theme::TEXT3,
            keep: true,
            marked: i == s.frame,
        };
        if row(ui, &look).on_hover_text(&f.name).clicked() {
            to = Some(i);
            if let Some(p) = f.path.clone().filter(|_| known) {
                acts.push(Act::OpenAt(p, f.line.into(), 0));
            }
        }
    }
    if let Some(i) = to {
        s.select_frame(i);
    }
}

fn breakpoints(ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) {
    let n = app.running.breakpoints.values().map(Vec::len).sum();
    if !section(ui, app, "Breakpoints", n) {
        return;
    }
    if n == 0 {
        return note(ui, "Click left of a line number to add one");
    }
    for (path, all) in &app.running.breakpoints {
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        for b in all {
            let name = format!("{file}:{}", b.line + 1);
            let look = Row {
                depth: 0,
                fold: None,
                name: &name,
                name_color: theme::TEXT2,
                value: b.condition.as_deref().unwrap_or_default(),
                value_color: theme::AMBER,
                keep: false,
                marked: false,
            };
            let r = row(ui, &look);
            let dot = pos2(r.rect.left() + 17.0, r.rect.center().y);
            dot_at(ui.painter(), dot, 4.0, b, true);
            if r.clicked() {
                acts.push(Act::OpenAt(path.clone(), b.line.into(), 0));
            }
            r.on_hover_text(path.display().to_string()).context_menu(|ui| {
                breakpoint_items(ui, path, b.line, Some(b), acts);
            });
        }
    }
}

/// The dot that is a breakpoint. Hollow when nothing can stop there.
pub fn dot_at(p: &egui::Painter, at: egui::Pos2, size: f32, b: &Breakpoint, placed: bool) {
    let color = if b.condition.is_some() { theme::AMBER } else { theme::RED };
    match placed {
        true => p.circle_filled(at, size, color),
        false => p.circle_stroke(at, size - 0.5, Stroke::new(1.0, color.gamma_multiply(0.7))),
    };
}

pub fn breakpoint_items(
    ui: &mut Ui,
    path: &Path,
    line: u32,
    b: Option<&Breakpoint>,
    acts: &mut Vec<Act>,
) {
    let key = commands::key_text(ui.ctx(), commands::info(Cmd::ToggleBreakpoint));
    let text = if b.is_some() { "Remove breakpoint" } else { "Add breakpoint" };
    if item(ui, MenuItem::new(icons::BUG, text).key(key)) {
        acts.push(Act::Breakpoint(path.to_path_buf(), line));
    }
    let text = if b.is_some() { "Condition…" } else { "Add breakpoint with condition…" };
    if item(ui, MenuItem::plain(text)) {
        let condition = b.and_then(|b| b.condition.clone()).unwrap_or_default();
        acts.push(Act::Dialog(Dialog::Condition { path: path.into(), line, condition }));
    }
}

/// The entries of a menu for a program: run it, one way or the other.
pub fn run_items(ui: &mut Ui, l: &Label, acts: &mut Vec<Act>) {
    let ways = [
        (How::Run, icons::PLAY, Cmd::RunProject),
        (How::Debug, icons::BUG, Cmd::DebugProject),
        (How::Memory, icons::MEMORY, Cmd::WatchMemory),
    ];
    for (how, icon, cmd) in ways {
        if how == How::Memory && !skedit_core::heap::available() {
            continue;
        }
        let i = commands::info(cmd);
        let text = if how == How::Memory { "Run and watch memory" } else { how.verb() };
        if item(ui, MenuItem::new(icon, text).key(commands::key_text(ui.ctx(), i))) {
            acts.push(Act::Launch(how, l.clone()));
        }
    }
    menu_line(ui);
}

// ---- the console

pub fn console(ui: &mut Ui, app: &mut App) {
    let run = &mut app.running;
    let Some(d) = &mut run.debug else { return };
    let live = d.session.stopped();
    egui::Panel::bottom("console input").exact_size(34.0).show_separator_line(true).show(
        ui,
        |ui| {
            ui.horizontal_centered(|ui| {
                ui.add_space(12.0);
                icons::paint(
                    ui.painter(),
                    icons::CHEVRON_RIGHT,
                    pos2(ui.cursor().left() + 6.0, ui.max_rect().center().y),
                    13.0,
                    if live { theme::CORAL } else { theme::FAINT },
                );
                ui.add_space(18.0);
                let hint = if live {
                    "An expression, or a command for the debugger"
                } else {
                    "Works while the program is stopped"
                };
                let edit = TextEdit::singleline(&mut run.console)
                    .hint_text(hint)
                    .font(theme::mono(12.5))
                    .frame(egui::Frame::NONE)
                    .desired_width(ui.available_width() - 16.0);
                let r = ui.add_enabled(live, edit);
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    let text = std::mem::take(&mut run.console);
                    if !text.trim().is_empty() {
                        d.session.said.push(format!("> {}", text.trim()));
                        let id = d.session.evaluate(text.trim(), "watch");
                        d.waiting.push((id, Some(text.trim().to_string()), String::new()));
                    }
                    r.request_focus();
                }
            });
        },
    );
    let said = &d.session.said;
    egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::WINDOW)).show(ui, |ui| {
        ui.add_space(4.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        let area = ScrollArea::vertical().auto_shrink(false).stick_to_bottom(true);
        area.show_rows(ui, 18.0, said.len(), |ui, range| {
            for l in &said[range] {
                let color = if l.starts_with("> ") { theme::CORAL } else { theme::TEXT2 };
                ui.horizontal(|ui| {
                    ui.add_space(14.0);
                    let text = RichText::new(l).font(theme::mono(12.0)).color(color);
                    ui.add(egui::Label::new(text).truncate().selectable(true));
                });
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expressions_to_look_up() {
        let e = |text: &str, word: &str| expression_in(text, text.rfind(word).unwrap());
        assert_eq!(e("  x = pet.name", "pet"), Some("pet.name".into()));
        assert_eq!(e("  x = a->b.name", "name"), Some("a->b.name".into()));
        assert_eq!(e("(self.count", "count"), Some("self.count".into()));
        assert_eq!(e("std::MAX", "MAX"), Some("std::MAX".into()));
        assert_eq!(e("f(x).y", "y"), None);
        assert_eq!(e("x = 12", "12"), None);
    }

    #[test]
    fn breakpoints_move_along() {
        // A line break in the middle of line 5.
        assert_eq!([4, 5, 6].map(|l| moved(l, 5, 1, false)), [4, 5, 7]);
        // At the very start of it.
        assert_eq!([4, 5, 6].map(|l| moved(l, 5, 1, true)), [4, 6, 7]);
        // Three lines gone after line 5.
        assert_eq!([5, 7, 9].map(|l| moved(l, 5, -3, false)), [5, 5, 6]);
    }
}

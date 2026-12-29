//! What is wrong with the code: found by checkers after saving, and by language
//! servers all the time. Shown in the text, in a list, and with ways to fix it.

use crate::app::{Act, App};
use crate::commands::Cmd;
use crate::dialogs::Dialog;
use crate::doc::Doc;
use crate::icons;
use crate::panel::Slot;
use crate::theme;
use crate::widgets::{self, MenuItem, item};
use eframe::egui::{
    Align, Color32, Context, CursorIcon, Layout, RichText, ScrollArea, Sense, Ui, pos2, vec2,
};
use skedit_core::check::{self, Check, Trouble};
use skedit_core::findings::{self, Edit, Finding, Severity, Text, Unit, Way};
use skedit_core::links;
use skedit_core::lsp::Diagnostic;
use skedit_core::refactor::Action;
use skedit_core::workspace::{Label, Workspace};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// Who found something, for when they look again.
const SERVER: &str = "language server";
const LINKS: &str = "build graph";

/// How long to wait after a key before looking at what it links to.
const REST: Duration = Duration::from_millis(250);

/// Larger files are looked at when they are saved.
const LARGE: u64 = 1 << 20;

struct Run {
    check: Check,
    stop: Arc<AtomicBool>,
    done: Receiver<Result<Vec<Finding>, Trouble>>,
}

struct Entry {
    by: String,
    it: Finding,
}

#[derive(Default)]
pub struct Checks {
    queue: VecDeque<Check>,
    run: Option<Run>,
    found: BTreeMap<PathBuf, Vec<Entry>>,
    /// Up to which change of an open file the places are right.
    clock: HashMap<PathBuf, (u64, u64)>,
    /// Checkers that did not work, by name.
    pub trouble: BTreeMap<String, Trouble>,
    /// What has been looked at since the folder was opened.
    seen: HashSet<String>,
    /// The file and the change its links were looked at for, or when they will be.
    linked: Option<(PathBuf, u64, Option<Instant>)>,
}

/// Something that can be done about a finding.
pub enum Remedy {
    Edit(Vec<Edit>),
    Page(String),
    /// What a language server proposes. It may not say how until asked.
    Server(Box<Action>),
    /// A change to the project.
    Way(Way),
}

pub struct Offer {
    pub text: String,
    pub note: String,
    pub what: Remedy,
    /// Low ones go first.
    pub rank: u8,
}

/// The list that Alt+Enter opens.
pub struct Fixing {
    pub offers: Vec<Offer>,
    pub selected: usize,
    /// The tab, cursor and change it was opened for.
    pub at: (usize, u64, (u64, u64)),
    /// The server was asked too, and since when.
    pub wait: Option<(i64, Instant)>,
}

impl Checks {
    /// Looks again at what changed. Whatever is running is about older text.
    pub fn ask(&mut self, checks: Vec<Check>) {
        self.hold();
        self.queue.retain(|c| !checks.contains(c));
        for c in checks.into_iter().rev() {
            self.seen.insert(c.name());
            self.queue.push_front(c);
        }
    }

    /// Looks at what nobody has looked at yet.
    fn ask_once(&mut self, checks: Vec<Check>) {
        for c in checks {
            if self.seen.insert(c.name()) {
                self.queue.push_back(c);
            }
        }
    }

    /// Stops what is running, to do it again later.
    fn hold(&mut self) {
        if let Some(r) = self.run.take() {
            r.stop.store(true, Ordering::Relaxed);
            self.queue.push_front(r.check);
        }
    }

    pub fn is_busy(&self) -> bool {
        self.run.is_some() || !self.queue.is_empty()
    }

    pub fn clear(&mut self) {
        self.hold();
        *self = Checks::default();
    }

    /// The findings follow the text while someone types. True when a file was
    /// read again, and what was found in it is of no use.
    fn follow(&mut self, docs: &[Doc]) -> bool {
        let mut lost = false;
        for d in docs {
            let Some(path) = &d.path else { continue };
            let Some(all) = self.found.get_mut(path) else { continue };
            let now = d.buffer.clock();
            // Someone who opens a file has the text that was checked.
            let then = *self.clock.entry(path.clone()).or_insert((now.0, d.buffer.saved_clock()));
            if then == now {
                continue;
            }
            self.clock.insert(path.clone(), now);
            let Some(changes) = (then.0 == now.0).then(|| d.buffer.since(then.1)).flatten() else {
                all.clear();
                lost = true;
                continue;
            };
            all.retain_mut(|e| changes.iter().all(|c| e.it.moved(c.at, c.removed, c.added)));
            for e in all {
                e.it.line = d.buffer.line_of(e.it.at.start);
            }
        }
        lost
    }

    /// Forgets about a file that is no longer open, unless it was saved as it is.
    pub fn closed(&mut self, d: &Doc) {
        let Some(path) = &d.path else { return };
        self.clock.remove(path);
        if d.buffer.is_dirty() {
            self.found.remove(path);
        }
    }

    fn take_in(&mut self, check: &Check, found: Vec<Finding>, docs: &[Doc]) {
        let by = check.name();
        let own = |path: &Path| check.covers.iter().any(|c| path.starts_with(c));
        let same = |e: &Entry| e.by.starts_with(&format!("{} ", check.checker.name));
        for (path, all) in &mut self.found {
            all.retain(|e| e.by != by && !(same(e) && own(path)));
        }
        for mut f in found {
            // It looked at the file on disk. Some typing may have happened since.
            if let Some(d) = docs.iter().find(|d| d.path.as_ref() == Some(&f.path)) {
                let since = d.buffer.since(d.buffer.saved_clock());
                let Some(changes) = since else { continue };
                if !changes.iter().all(|c| f.moved(c.at, c.removed, c.added)) {
                    continue;
                }
                f.line = d.buffer.line_of(f.at.start);
                self.clock.insert(f.path.clone(), d.buffer.clock());
            }
            let all = self.found.entry(f.path.clone()).or_default();
            if !all.iter().any(|e| e.it.at == f.at && e.it.message == f.message) {
                all.push(Entry { by: by.clone(), it: f });
            }
        }
        self.tidy();
    }

    /// Takes in what is known about the links in all files, as they were saved.
    pub fn take_links(&mut self, found: Vec<Finding>, docs: &[Doc]) {
        let dirty =
            |p: &Path| docs.iter().any(|d| d.path.as_deref() == Some(p) && d.buffer.is_dirty());
        for (path, all) in &mut self.found {
            if !dirty(path) {
                all.retain(|e| e.by != LINKS);
            }
        }
        for f in found.into_iter().filter(|f| !dirty(&f.path)) {
            if let Some(d) = docs.iter().find(|d| d.path.as_ref() == Some(&f.path)) {
                self.clock.insert(f.path.clone(), d.buffer.clock());
            }
            let all = self.found.entry(f.path.clone()).or_default();
            all.push(Entry { by: LINKS.into(), it: f });
        }
        self.linked = None;
        self.tidy();
    }

    /// Whether nothing in the files of `from` links to `to`. With `shared`, targets in
    /// one package have one list of dependencies.
    pub fn is_unused(&self, from: &Label, to: &Label, shared: bool) -> bool {
        let same =
            |l: &Label| l == from || (shared && l.package == from.package && l.cell == from.cell);
        let is = |w: &Way| matches!(w, Way::Drop { from: f, to: t } if t == to && same(f));
        self.found.values().flatten().any(|e| e.by == LINKS && e.it.ways.iter().any(is))
    }

    fn tidy(&mut self) {
        self.found.retain(|_, all| !all.is_empty());
        for all in self.found.values_mut() {
            all.sort_by_key(|e| (e.it.at.start, e.it.severity));
        }
    }

    /// The findings in a file, without what a server and a checker both say.
    pub fn of<'a>(&'a self, path: &Path) -> impl Iterator<Item = &'a Finding> + use<'a> {
        let all = self.found.get(path).map_or(&[][..], Vec::as_slice);
        let checked: HashSet<(u64, &str)> =
            all.iter().filter(|e| e.by != SERVER).map(|e| (e.it.line, e.it.rule())).collect();
        // That something is missing is said once, by who knows best what it means.
        let wrong: HashSet<u64> = all
            .iter()
            .filter(|e| e.by != LINKS && e.it.severity == Severity::Error)
            .map(|e| e.it.line)
            .collect();
        all.iter()
            .filter(move |e| e.by != SERVER || !checked.contains(&(e.it.line, e.it.rule())))
            .filter(move |e| {
                e.by != LINKS || e.it.code != links::NOT_FOUND || !wrong.contains(&e.it.line)
            })
            .map(|e| &e.it)
    }

    /// What can be done about links, also when a server says what is wrong.
    fn of_links(&self, path: &Path) -> impl Iterator<Item = &Finding> {
        let all = self.found.get(path).into_iter().flatten();
        all.filter(|e| e.by == LINKS).map(|e| &e.it)
    }

    pub fn all(&self) -> impl Iterator<Item = &Finding> {
        self.found.keys().flat_map(|p| self.of(p))
    }

    /// Errors and warnings.
    pub fn count(&self) -> (usize, usize) {
        let mut n = (0, 0);
        for f in self.all() {
            match f.severity {
                Severity::Error => n.0 += 1,
                Severity::Warning => n.1 += 1,
                Severity::Hint => {}
            }
        }
        n
    }
}

/// Puts what a server said in the same shape as all the rest.
fn from_server(path: &Path, d: &Diagnostic, at: impl Fn(u32, u32) -> u64) -> Finding {
    let (start, end) = (at(d.start.line, d.start.col), at(d.end.line, d.end.col));
    Finding {
        path: path.into(),
        at: start..end.max(start),
        line: u64::from(d.start.line),
        col: u64::from(d.start.col),
        severity: d.severity,
        source: d.source.clone(),
        code: d.code.clone(),
        message: d.message.clone(),
        link: d.link.clone(),
        fixes: vec![],
        ways: vec![],
    }
}

/// What a way out is called in the list.
fn title(way: &Way, several: bool) -> String {
    match way {
        Way::Depend { from, to, users } => {
            let who = if several { format!(" to {from}") } else { String::new() };
            let users = if *users { ", for its users too" } else { "" };
            format!("Add dependency on {to}{who}{users}")
        }
        Way::Drop { to, .. } => format!("Remove the dependency on {to}"),
        Way::Create { path, .. } => {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            format!("Create {name}")
        }
        Way::Package { name, .. } => format!("Look for {name}…"),
    }
}

impl App {
    /// Looks at what the open file includes and imports, once someone stops typing.
    fn look_at_links(&mut self) {
        let Some(ws) = &self.ws else { return };
        let Some(d) = self.docs.get_mut(self.active) else { return };
        let (Some(path), Some(l)) = (d.path.clone(), d.language.clone()) else { return };
        if l.syntax.links.is_empty() || d.buffer.len() > LARGE {
            return;
        }
        let now = d.buffer.revision;
        match &self.checks.linked {
            Some((p, r, None)) if *p == path && *r == now => return,
            Some((p, r, Some(since))) if *p == path && *r == now => {
                if let Some(left) = REST.checked_sub(since.elapsed()) {
                    return self.ctx.request_repaint_after(left);
                }
            }
            // The first look at a file does not have to wait.
            Some((p, ..)) if *p == path => {
                self.checks.linked = Some((path, now, Some(Instant::now())));
                return self.ctx.request_repaint_after(REST);
            }
            _ => {}
        }
        let Some(o) = d.outline() else { return };
        let found = self.symbols.shelf.look(ws, &path, &l, &o);
        self.checks.linked = Some((path.clone(), now, None));
        self.checks.clock.insert(path.clone(), d.buffer.clock());
        let all = self.checks.found.entry(path).or_default();
        // What nobody uses is not about one file.
        all.retain(|e| e.by != LINKS || e.it.code == links::UNUSED);
        all.extend(found.into_iter().map(|it| Entry { by: LINKS.into(), it }));
        self.checks.tidy();
    }

    pub fn poll_checks(&mut self) {
        if self.checks.follow(&self.docs) {
            self.checks.seen.clear();
            self.looked_at = None;
        }
        self.hear_servers();
        self.look_at_links();
        let done = self.checks.run.as_ref().and_then(|r| r.done.try_recv().ok());
        if let Some(result) = done
            && let Some(run) = self.checks.run.take()
        {
            let name = run.check.checker.name.clone();
            match result {
                Ok(found) => {
                    self.checks.trouble.remove(&name);
                    self.checks.take_in(&run.check, found, &self.docs);
                }
                Err(Trouble::Stopped) => {}
                Err(t) => {
                    // No use in asking a program that is not there again.
                    if matches!(t, Trouble::Missing(..)) {
                        self.checks.queue.retain(|c| c.checker.name != name);
                    }
                    self.checks.trouble.insert(name, t);
                }
            }
        }
        if self.busy() {
            // They would wait for each other, and people wait for the build.
            return self.checks.hold();
        }
        if self.settings.check_on_save
            && let (Some(ws), Some(path)) =
                (&self.ws, self.docs.get(self.active).and_then(|d| d.path.clone()))
            && self.looked_at.as_ref() != Some(&path)
        {
            self.checks.ask_once(check::for_file(ws, &path));
            self.looked_at = Some(path);
        }
        if self.checks.run.is_none()
            && let Some(check) = self.checks.queue.pop_front()
        {
            self.checks.run = Some(start(check, &self.ctx));
        }
    }

    fn hear_servers(&mut self) {
        let news: Vec<PathBuf> = self.servers.news.iter().cloned().collect();
        for path in news {
            let Some((utf8, list)) = self.servers.problems.get(&path) else { continue };
            let utf8 = *utf8;
            let new: Vec<Finding> = match self.docs.iter().find(|d| d.path.as_ref() == Some(&path))
            {
                // About older text. It says so again, or this is right by the
                // time it has caught up.
                Some(d) if d.sent != Some(d.buffer.revision) => continue,
                Some(d) => {
                    let at = |line, col| d.offset_of(skedit_core::lsp::Pos { line, col }, utf8);
                    self.checks.clock.insert(path.clone(), d.buffer.clock());
                    list.iter().map(|x| from_server(&path, x, at)).collect()
                }
                None => {
                    let text = std::fs::read_to_string(&path).unwrap_or_default();
                    let text = Text::new(text);
                    let unit = if utf8 { Unit::Bytes } else { Unit::Utf16 };
                    let at = |line: u32, col: u32| text.at(line.into(), col.into(), unit);
                    list.iter().map(|x| from_server(&path, x, at)).collect()
                }
            };
            self.servers.news.remove(&path);
            let all = self.checks.found.entry(path).or_default();
            all.retain(|e| e.by != SERVER);
            all.extend(new.into_iter().map(|it| Entry { by: SERVER.into(), it }));
            self.checks.tidy();
        }
    }

    pub fn check_file(&mut self, path: &Path) {
        if let Some(ws) = &self.ws {
            self.checks.ask(check::for_file(ws, path));
        }
    }

    pub fn check_all(&mut self) {
        let Some(ws) = &self.ws else { return };
        let all = check::for_project(ws, None);
        if all.is_empty() {
            return self.fail("No template says how to check what is in here");
        }
        self.checks.ask(all);
        self.panel.show(Slot::Problems);
    }

    /// Goes to the next finding, or the one before, in this file and then others.
    pub fn next_problem(&mut self, back: bool) {
        let here = self.docs.get(self.active).and_then(|d| Some((d.path.clone()?, d.cursor)));
        let all: Vec<(&Path, u64)> = self
            .checks
            .all()
            .filter(|f| f.severity != Severity::Hint)
            .map(|f| (f.path.as_path(), f.at.start))
            .collect();
        if all.is_empty() {
            let text = if self.checks.is_busy() { "Still looking" } else { "No problems found" };
            return self.say(text);
        }
        let here = here.as_ref().map(|(p, c)| (p.as_path(), *c));
        let next = match (here, back) {
            (None, _) => all.first(),
            (Some(h), false) => all.iter().find(|x| **x > h).or(all.first()),
            (Some(h), true) => all.iter().rev().find(|x| **x < h).or(all.last()),
        };
        if let Some((path, at)) = next.map(|(p, a)| (p.to_path_buf(), *a)) {
            self.go_to_problem(&path, at);
        }
    }

    pub fn go_to_problem(&mut self, path: &Path, at: u64) {
        if !self.open(path) {
            return;
        }
        let what = self.checks.of(path).find(|f| f.at.start == at);
        let what = what.map(|f| format!("{}: {}", f.severity.name(), f.title()));
        if let Some(d) = self.doc() {
            d.go(at.min(d.buffer.len()), false);
            d.reveal = crate::doc::Reveal::Center;
        }
        if let Some(w) = what {
            self.say(w);
        }
    }

    /// Everything that can be done about what is at the cursor.
    pub fn offers(&mut self) -> Vec<Offer> {
        let Some(ws) = &self.ws else { return vec![] };
        let Some(d) = self.docs.get_mut(self.active) else { return vec![] };
        let Some(path) = d.path.clone() else { return vec![] };
        let line = d.buffer.line_of(d.cursor);
        let on_line = |f: &&Finding| (f.line..=d.buffer.line_of(f.at.end)).contains(&line);
        let mut near: Vec<Finding> = self.checks.of(&path).filter(on_line).cloned().collect();
        let cursor = d.cursor;
        near.sort_by_key(|f| (!(f.at.start..=f.at.end).contains(&cursor), f.severity));
        let mut out = Vec::new();
        let rule = |f: &Finding| f.rule().to_string();
        for f in &near {
            for x in &f.fixes {
                out.push(Offer {
                    text: x.title.clone(),
                    note: rule(f),
                    what: Remedy::Edit(x.edits.clone()),
                    rank: 0,
                });
            }
        }
        let links: Vec<Finding> = self.checks.of_links(&path).filter(on_line).cloned().collect();
        for f in &links {
            let mut who: Vec<_> = f
                .ways
                .iter()
                .map(|w| match w {
                    Way::Depend { from, .. } | Way::Drop { from, .. } => from,
                    Way::Create { to, .. } | Way::Package { to, .. } => to,
                })
                .collect();
            who.dedup();
            for w in &f.ways {
                let note = match w {
                    Way::Create { path, .. } => ws.relative(path.parent().unwrap_or(Path::new(""))),
                    Way::Package { to, .. } => {
                        let from = ws.target(to).and_then(|(_, t)| ws.registry(t));
                        from.map_or(String::new(), |p| p.name.clone())
                    }
                    _ => String::new(),
                };
                out.push(Offer {
                    text: title(w, who.len() > 1),
                    note,
                    what: Remedy::Way(w.clone()),
                    rank: 0,
                });
            }
        }
        // A change to the project says more than one to the text.
        out.sort_by_key(|o| !matches!(o.what, Remedy::Way(_)));
        // One edit for all of them, as far as they stay out of each other's way.
        let sure = findings::sure(self.checks.of(&path));
        if sure.len() > 1 {
            let (edits, n) = findings::fitting(sure);
            out.push(Offer {
                text: format!("Do all {n} safe fixes in this file"),
                note: String::new(),
                what: Remedy::Edit(edits),
                rank: 2,
            });
        }
        let text = if near.is_empty() || d.plain {
            String::new()
        } else {
            d.buffer.text(0..d.buffer.len())
        };
        for f in &near {
            let outline = d.outline();
            let whole = outline.as_ref().and_then(|o| {
                let def = &o.defs[o.within(f.at.start as u32)? as usize];
                Some(u64::from(def.whole.start))
            });
            if let Some(e) = check::ignore(ws, &text, f, whole) {
                out.push(Offer {
                    text: format!("Ignore {} here", rule(f)),
                    note: e.text.trim().to_string(),
                    what: Remedy::Edit(vec![e]),
                    rank: 4,
                });
            }
            if !f.link.is_empty() {
                out.push(Offer {
                    text: format!("Read about {}", rule(f)),
                    note: f.source.clone(),
                    what: Remedy::Page(f.link.clone()),
                    rank: 4,
                });
            }
        }
        let mut seen = HashSet::new();
        out.retain(|o| seen.insert((o.text.clone(), o.note.clone())));
        out
    }

    pub fn quick_fix(&mut self) {
        let offers = self.offers();
        let wait = self.ask_actions();
        let Some(d) = self.docs.get(self.active) else { return };
        if offers.is_empty() && wait.is_none() {
            return self.say("Nothing to fix here");
        }
        let at = (self.active, d.cursor, d.buffer.clock());
        self.completing = None;
        self.fixing = Some(Fixing { offers, selected: 0, at, wait });
        self.focus_editor = true;
    }

    pub fn accept_fix(&mut self, n: usize) {
        let Some(mut f) = self.fixing.take() else { return };
        if n >= f.offers.len() {
            return;
        }
        match f.offers.swap_remove(n).what {
            Remedy::Edit(edits) => {
                if let Some(d) = self.docs.get_mut(self.active) {
                    d.apply(&edits);
                }
            }
            Remedy::Page(url) => self.browse(&url),
            Remedy::Server(a) => self.do_action(&a),
            Remedy::Way(Way::Package { to, name }) => {
                let ws = self.ws.as_ref();
                let from = ws.and_then(|ws| ws.registry(ws.target(&to)?.1)).cloned();
                self.dialog = from.map(|f| Dialog::find_package(f, to, &name));
            }
            Remedy::Way(w) => {
                self.try_run(|ws| w.plan(ws).unwrap_or_else(|| Err("nothing to do".into())));
            }
        }
    }
}

fn start(check: Check, ctx: &Context) -> Run {
    let (tx, done) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    let (c, s, ctx) = (check.clone(), stop.clone(), ctx.clone());
    std::thread::spawn(move || {
        let _ = tx.send(c.run(&s));
        ctx.request_repaint();
    });
    Run { check, stop, done }
}

pub fn color(s: Severity) -> Color32 {
    match s {
        Severity::Error => theme::RED,
        Severity::Warning => theme::AMBER,
        Severity::Hint => theme::SLATE,
    }
}

enum Line<'a> {
    File(&'a Path, usize),
    Found(&'a Finding),
    Trouble(String),
}

pub fn show(ui: &mut Ui, app: &mut App, acts: &mut Vec<Act>) {
    let (errors, warnings) = app.checks.count();
    widgets::bar(ui, 34.0, |ui| {
        ui.label(RichText::new("Problems").font(theme::bold(12.5)).color(theme::TEXT));
        ui.add_space(6.0);
        for (n, what, c) in [(errors, "error", theme::RED), (warnings, "warning", theme::AMBER)] {
            if n > 0 {
                widgets::chip(ui, &crate::projects::plural(n, what), c, true);
                ui.add_space(4.0);
            }
        }
        if let Some(r) = &app.checks.run {
            let text = format!("{} is looking at {}", r.check.checker.name, r.check.about);
            ui.label(RichText::new(text).font(theme::ui(12.0)).color(theme::TEXT3));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if widgets::icon_button(ui, icons::X, "Close").clicked() {
                app.panel.open = false;
            }
            if widgets::icon_button(ui, icons::REFRESH, "Check everything").clicked() {
                acts.push(Act::Cmd(Cmd::CheckAll));
            }
        });
    });
    let mut lines = Vec::new();
    for (name, t) in &app.checks.trouble {
        for (i, l) in t.to_string().lines().enumerate() {
            lines.push(Line::Trouble(if i == 0 { format!("{name}: {l}") } else { l.into() }));
        }
    }
    for path in app.checks.found.keys() {
        let at = lines.len();
        lines.extend(app.checks.of(path).map(Line::Found));
        if lines.len() > at {
            lines.insert(at, Line::File(path, lines.len() - at));
        }
    }
    if lines.is_empty() {
        let text = match app.checks.is_busy() {
            true => "Looking…",
            false => "Nothing wrong with what was checked so far",
        };
        ui.centered_and_justified(|ui| ui.label(RichText::new(text).color(theme::FAINT)));
        return;
    }
    let root: Option<&Workspace> = app.ws.as_ref();
    ui.spacing_mut().item_spacing.y = 0.0;
    ScrollArea::vertical().auto_shrink(false).show_rows(ui, 22.0, lines.len(), |ui, range| {
        for l in &lines[range] {
            let size = vec2(ui.available_width(), 22.0);
            let (rect, r) = ui.allocate_exact_size(size, Sense::click());
            let mid = rect.center().y;
            let put = |ui: &Ui, x: f32, text: &str, font, color: Color32, width: f32| -> f32 {
                let t = widgets::fit(ui, text, font, color, width);
                let w = t.size().x;
                ui.painter().galley(pos2(x, mid - t.size().y / 2.0), t, color);
                x + w
            };
            match l {
                Line::Trouble(t) => {
                    icons::paint(
                        ui.painter(),
                        icons::ALERT,
                        pos2(rect.left() + 16.0, mid),
                        12.0,
                        theme::FAINT,
                    );
                    let width = rect.width() - 40.0;
                    put(ui, rect.left() + 28.0, t, theme::ui(12.0), theme::TEXT3, width);
                    r.on_hover_text(t).context_menu(|ui| {
                        if item(ui, MenuItem::new(icons::COPY, "Copy")) {
                            acts.push(Act::Copy(t.clone()));
                        }
                    });
                }
                Line::File(path, n) => {
                    let name =
                        root.map_or_else(|| path.display().to_string(), |w| w.relative(path));
                    let x = put(
                        ui,
                        rect.left() + 10.0,
                        &name,
                        theme::bold(12.5),
                        theme::TEXT2,
                        rect.width() - 60.0,
                    );
                    put(ui, x + 8.0, &n.to_string(), theme::ui(12.0), theme::FAINT, 40.0);
                    if r.clicked() {
                        acts.push(Act::Open(path.to_path_buf()));
                    }
                }
                Line::Found(f) => {
                    if r.hovered() {
                        ui.painter().rect_filled(rect, 0, theme::HOVER);
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    let c = color(f.severity);
                    ui.painter().circle_filled(pos2(rect.left() + 24.0, mid), 3.0, c);
                    let line = format!("{}", f.line + 1);
                    put(ui, rect.left() + 36.0, &line, theme::mono(11.5), theme::FAINT, 50.0);
                    let left = rect.left() + 80.0;
                    let room = rect.right() - left;
                    let title = f.title();
                    let x = put(ui, left, title, theme::ui(12.5), theme::TEXT2, room * 0.72);
                    let font = theme::mono(11.0);
                    put(ui, x + 12.0, &f.code, font, theme::FAINT, rect.right() - x - 20.0);
                    if r.clicked() {
                        acts.push(Act::Problem(f.path.clone(), f.at.start));
                    }
                    r.on_hover_text(&f.message).context_menu(|ui| {
                        if item(ui, MenuItem::new(icons::COPY, "Copy")) {
                            let root = root.map_or(Path::new(""), |w| &w.root);
                            acts.push(Act::Copy(findings::show(f, root)));
                        }
                        if !f.link.is_empty()
                            && item(ui, MenuItem::new(icons::EXTERNAL, "Read about it"))
                        {
                            acts.push(Act::Browse(f.link.clone()));
                        }
                    });
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use skedit_core::buffer::Buffer;

    fn finding(at: std::ops::Range<u64>, code: &str) -> Finding {
        Finding {
            path: "/x.rs".into(),
            at,
            line: 1,
            col: 0,
            severity: Severity::Warning,
            source: String::new(),
            code: code.into(),
            message: code.into(),
            link: String::new(),
            fixes: vec![],
            ways: vec![],
        }
    }

    fn setup(found: Vec<(&str, Finding)>) -> (Checks, Doc) {
        let mut d = Doc::unsaved(Path::new("/x.rs"));
        d.buffer = Buffer::from_bytes(b"one\ntwo three\n".to_vec());
        let mut c = Checks::default();
        let all = found.into_iter().map(|(by, it)| Entry { by: by.into(), it }).collect();
        c.found.insert("/x.rs".into(), all);
        (c, d)
    }

    #[test]
    fn they_follow_what_is_typed() {
        let (mut c, d) = setup(vec![("clippy //x", finding(8..13, "a"))]);
        let mut docs = [d];
        assert!(!c.follow(&docs));
        docs[0].apply(&[Edit { at: 0..0, text: "new\nlines\n".into() }]);
        c.follow(&docs);
        let f = c.all().next().unwrap();
        assert_eq!((f.at.clone(), f.line), (18..23, 3));
        docs[0].undo();
        c.follow(&docs);
        assert_eq!(c.all().next().unwrap().at, 8..13);
        // Now it is about something else.
        docs[0].apply(&[Edit { at: 9..10, text: String::new() }]);
        c.follow(&docs);
        assert_eq!(c.all().count(), 0);
    }

    #[test]
    fn a_file_that_was_read_again_starts_over() {
        let (mut c, d) = setup(vec![("clippy //x", finding(8..13, "a"))]);
        let mut docs = [d];
        c.follow(&docs);
        docs[0].buffer = Buffer::from_bytes(b"other\n".to_vec());
        assert!(c.follow(&docs));
        assert_eq!(c.all().count(), 0);
    }

    #[test]
    fn links_give_way_to_errors_but_can_still_be_fixed() {
        let link = |code: &str| Finding {
            severity: Severity::Hint,
            ways: vec![Way::Create { to: Label::parse("//a:a", &here()), path: "/y".into() }],
            ..finding(8..13, code)
        };
        fn here() -> Label {
            Label { cell: String::new(), package: String::new(), name: String::new() }
        }
        let error = Finding { severity: Severity::Error, ..finding(8..13, "pp_file_not_found") };
        let (mut c, d) = setup(vec![(SERVER, error)]);
        let mut docs = [d];
        c.take_links(vec![link(links::NOT_FOUND)], &docs);
        assert_eq!(c.all().count(), 1);
        assert_eq!(c.of_links(Path::new("/x.rs")).count(), 1);
        c.take_links(vec![link(links::MISSING)], &docs);
        assert_eq!(c.all().count(), 2);
        // What was saved says nothing about what was typed since.
        docs[0].apply(&[Edit { at: 0..0, text: "x".into() }]);
        c.take_links(vec![], &docs);
        assert_eq!(c.all().count(), 2);
        docs[0].undo();
        c.take_links(vec![], &docs);
        assert_eq!(c.all().count(), 1);
    }

    #[test]
    fn the_same_thing_is_said_once() {
        let (c, _) = setup(vec![
            (SERVER, finding(8..12, "needless_return")),
            ("clippy //x", finding(8..13, "clippy::needless_return")),
            (SERVER, finding(8..13, "other")),
        ]);
        let all: Vec<&str> = c.all().map(|f| f.code.as_str()).collect();
        assert_eq!(all, ["clippy::needless_return", "other"]);
        assert_eq!(c.count(), (0, 2));
    }
}

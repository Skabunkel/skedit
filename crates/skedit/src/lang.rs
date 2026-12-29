//! Keeps language servers running and in step with what is on screen.

use crate::doc::Doc;
use eframe::egui::Context;
use skedit_core::json::Json;
use skedit_core::lsp::{Can, Client, Diagnostic, Event};
use skedit_core::template::{Language, Packages, Template, fill};
use skedit_core::workspace::Workspace;
use skedit_core::{export, lsp, packages};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

pub struct Server {
    pub client: Client,
    pub name: String,
    pub ready: bool,
    /// What it says it is doing.
    pub busy: String,
    language: Language,
}

#[derive(Default)]
pub struct Servers {
    /// By command line, so C and C++ share one clangd.
    running: HashMap<String, Server>,
    /// Ones that would not start or gave up. Not tried again until asked.
    pub failed: HashMap<String, String>,
    pub problems: HashMap<PathBuf, (bool, Vec<Diagnostic>)>,
    /// The files they have said something new about.
    pub news: HashSet<PathBuf>,
    /// Finding out what packages there are, for servers to know them too.
    learning: Option<Receiver<bool>>,
    /// Lists of packages we have asked about.
    asked: HashSet<String>,
}

/// Who said something.
#[derive(Clone)]
pub struct From {
    pub utf8: bool,
    key: String,
}

fn key(l: &Language) -> String {
    l.lsp.join(" ")
}

/// The names servers expect. Ours are for people.
fn language_id(name: &str) -> String {
    match name {
        "C++" => "cpp".into(),
        n => n.to_lowercase(),
    }
}

fn fill_json(j: &Json, vars: &[(&str, &str)]) -> Json {
    match j {
        Json::Str(s) => Json::Str(fill(s, vars)),
        Json::Arr(a) => Json::Arr(a.iter().map(|v| fill_json(v, vars)).collect()),
        Json::Obj(o) => Json::Obj(o.iter().map(|(k, v)| (k.clone(), fill_json(v, vars))).collect()),
        j => j.clone(),
    }
}

impl Servers {
    pub fn of(&mut self, l: &Language) -> Option<&mut Server> {
        self.running.get_mut(&key(l))
    }

    /// Starts the server for a document if need be, and sends it the latest text.
    pub fn sync(&mut self, ctx: &Context, ws: &Workspace, doc: &mut Doc) {
        let (Some(path), Some(lang)) = (doc.path.clone(), doc.language.clone()) else { return };
        if lang.lsp.is_empty()
            || doc.plain
            || doc.read_only
            || self.failed.contains_key(&key(&lang))
        {
            return;
        }
        if !self.running.contains_key(&key(&lang)) && !self.start(ctx, ws, &lang) {
            return;
        }
        let Some(s) = self.running.get_mut(&key(&lang)) else { return };
        let now = doc.buffer.revision;
        if !s.client.is_open(&path) {
            let text = doc.buffer.text(0..doc.buffer.len());
            s.client.open(&path, &language_id(&lang.name), &text);
            // Another server may still owe us an answer, but it is gone.
            doc.meaning.again();
            doc.sent = Some(now);
        } else if doc.sent != Some(now) {
            // Sending all of a large file on every key would be felt. So would
            // comparing all of a very large one.
            let small = s.client.can().is_some_and(|c| c.changes);
            let most = if small { 3_000_000 } else { 300_000 };
            if doc.buffer.len() > most && ctx.input(|i| !i.events.is_empty()) {
                ctx.request_repaint_after(Duration::from_millis(300));
                return;
            }
            s.client.change(&path, &doc.buffer.text(0..doc.buffer.len()));
            doc.sent = Some(now);
        }
    }

    /// Whether a server has this file open.
    pub fn knows(&self, doc: &Doc) -> bool {
        let s = doc.language.as_ref().and_then(|l| self.running.get(&key(l)));
        s.zip(doc.path.as_ref()).is_some_and(|(s, p)| s.client.is_open(p))
    }

    /// Asks about packages that someone else put on the list, like in a fresh
    /// clone. The server can start without them.
    fn learn(&mut self, ctx: &Context, ws: &Workspace, lang: &Language) {
        let owns = |t: &&Template| t.languages.iter().any(|l| l.name == lang.name);
        if let Some(from) = ws.templates.all.iter().find(owns).and_then(|t| t.packages(ws.engine)) {
            self.learn_from(ctx, ws, from);
        }
    }

    /// The same, for one list. Nothing happens when we know all there is.
    pub fn learn_from(&mut self, ctx: &Context, ws: &Workspace, from: &Packages) {
        if self.learning.is_some() {
            return;
        }
        if let Some(what) = packages::unknown(ws, from)
            && self.asked.insert(what)
        {
            let (tx, rx) = channel();
            let (ws, ctx, from) = (ws.clone(), ctx.clone(), from.clone());
            self.learning = Some(rx);
            std::thread::spawn(move || {
                let _ = tx.send(packages::learn(&ws, &from).is_ok());
                ctx.request_repaint();
            });
        }
    }

    pub fn is_learning(&self) -> bool {
        self.learning.is_some()
    }

    /// True once, when there is news about packages.
    pub fn learned(&mut self) -> bool {
        let news = self.learning.as_ref().and_then(|l| l.try_recv().ok());
        if news.is_some() {
            self.learning = None;
        }
        news == Some(true)
    }

    fn start(&mut self, ctx: &Context, ws: &Workspace, lang: &Language) -> bool {
        self.learn(ctx, ws, lang);
        let dir = export::dir(ws).display().to_string();
        let project = export::project_file(ws, lang).display().to_string();
        let vars = [("generated", dir.as_str()), ("project", project.as_str())];
        // A missing description makes a server less clever, not useless.
        let _ = export::write(ws, lang);
        let command: Vec<String> = lang.lsp.iter().map(|a| fill(a, &vars)).collect();
        let options = lang.lsp_options.as_ref().map(|j| fill_json(j, &vars));
        let ctx = ctx.clone();
        match Client::start(&command, &ws.root, options, move || ctx.request_repaint()) {
            Ok(client) => {
                let s = Server {
                    client,
                    name: lang.lsp[0].clone(),
                    ready: false,
                    busy: String::new(),
                    language: lang.clone(),
                };
                self.running.insert(key(lang), s);
                true
            }
            Err(e) => {
                let why = match e.kind() {
                    std::io::ErrorKind::NotFound => "not installed".to_string(),
                    _ => e.to_string(),
                };
                self.failed.insert(key(lang), format!("{}: {why}", lang.lsp[0]));
                false
            }
        }
    }

    /// After the build files changed: describe the project again, and restart
    /// the servers whose description is different now.
    pub fn project_changed(&mut self, ws: &Workspace) {
        self.running.retain(|_, s| !export::write(ws, &s.language).unwrap_or(false));
    }

    pub fn stop_all(&mut self) {
        self.running.clear();
        self.failed.clear();
        self.problems.clear();
    }

    pub fn closed(&mut self, path: &Path) {
        for s in self.running.values_mut() {
            s.client.close(path);
        }
        self.problems.remove(path);
    }

    pub fn saved(&self, path: &Path) {
        self.running.values().for_each(|s| s.client.saved(path));
    }

    pub fn files_changed(&self, paths: &[PathBuf]) {
        self.running.values().for_each(|s| s.client.files_changed(paths));
    }

    /// Takes in what servers sent. Returns the parts that answer a request.
    pub fn poll(&mut self) -> Vec<(From, Event)> {
        let mut out = Vec::new();
        let mut gone = Vec::new();
        for (key, s) in &mut self.running {
            while let Ok(e) = s.client.events.try_recv() {
                match e {
                    Event::Ready => s.ready = true,
                    Event::Status(t) => s.busy = t,
                    Event::Diagnostics(path, list) => {
                        self.news.insert(path.clone());
                        self.problems.insert(path, (s.client.utf8(), list));
                    }
                    Event::Exited(why) => gone.push((key.clone(), format!("{}: {why}", s.name))),
                    e => out.push((From { utf8: s.client.utf8(), key: key.clone() }, e)),
                }
            }
        }
        for (key, why) in gone {
            self.running.remove(&key);
            self.failed.insert(key, why);
        }
        out
    }

    /// Answers a server that wanted something changed.
    pub fn applied(&self, to: &From, id: Json, ok: bool) {
        if let Some(s) = self.running.get(&to.key) {
            s.client.applied(id, ok);
        }
    }

    /// Asks something not every server can answer, about the text as it is now.
    pub fn ask_if(
        &mut self,
        doc: &Doc,
        at: u64,
        can: impl FnOnce(&Can) -> bool,
        f: impl FnOnce(&mut Client, &Path, lsp::Pos) -> i64,
    ) -> Option<i64> {
        let s = self.of(doc.language.as_ref()?)?;
        let fine = doc.sent == Some(doc.buffer.revision) && s.client.can().is_some_and(can);
        if fine { self.ask(doc, at, f) } else { None }
    }

    pub fn ask(
        &mut self,
        doc: &Doc,
        at: u64,
        f: impl FnOnce(&mut Client, &Path, lsp::Pos) -> i64,
    ) -> Option<i64> {
        let s = self.of(doc.language.as_ref()?)?;
        if !s.ready {
            return None;
        }
        let pos = doc.lsp_pos(at, s.client.utf8());
        Some(f(&mut s.client, doc.path.as_ref()?, pos))
    }
}

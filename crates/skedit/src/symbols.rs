//! Names without a language server: where they are defined, who uses them, and
//! what to suggest.

use crate::app::{App, Completing};
use crate::doc::Doc;
use crate::palette::{Palette, Spot};
use skedit_core::dirs;
use skedit_core::findings::Finding;
use skedit_core::highlight::Class;
use skedit_core::links::{self, Shelf};
use skedit_core::lsp::Completion;
use skedit_core::names::{Id, Names, Reach, Stand};
use skedit_core::tree::{Def, Outline};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

/// More than anyone reads, and few enough to sort on every key.
const MOST: usize = 2000;

/// The names of the workspace, kept up to date in the background.
#[derive(Default)]
pub struct Symbols {
    pub names: Arc<Names>,
    /// What there is to include and import.
    pub shelf: Arc<Shelf>,
    incoming: Option<Receiver<(Names, Shelf, Vec<Finding>)>>,
    /// Something changed while it was reading.
    again: bool,
}

/// The word somebody points at.
pub struct Word {
    pub name: String,
    pub at: u32,
    pub member: bool,
    /// It is defined right here.
    pub def: Option<u32>,
}

pub fn word_at(o: &Outline, at: u64) -> Option<Word> {
    let at = at as u32;
    let near =
        |start: u32, name: u32| (start..=start + o.names[name as usize].len() as u32).contains(&at);
    if let Some(i) = o.defs.iter().position(|d| near(d.at.start, d.name)) {
        let d = &o.defs[i];
        let name = o.name(d).to_string();
        return Some(Word { name, at: d.at.start, member: false, def: Some(i as u32) });
    }
    let u = o.uses.iter().find(|u| near(u.at, u.name))?;
    let name = o.names[u.name as usize].to_string();
    Some(Word { name, at: u.at, member: u.member, def: None })
}

impl App {
    /// Reads what changed in the workspace, in the background.
    pub fn index(&mut self) {
        if self.symbols.incoming.is_some() {
            self.symbols.again = true;
            return;
        }
        let Some(ws) = self.ws.clone() else {
            self.symbols = Symbols::default();
            return;
        };
        let (tx, rx) = channel();
        let (before, ctx) = (self.symbols.names.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let (names, shelf) = (Names::of(&ws, &before), Shelf::of(&ws));
            let found = links::check(&ws, &shelf, &names);
            let _ = tx.send((names, shelf, found));
            ctx.request_repaint();
        });
        self.symbols.incoming = Some(rx);
    }

    pub fn indexed(&mut self) {
        let Some(rx) = &self.symbols.incoming else { return };
        match rx.try_recv() {
            Ok((names, shelf, found)) => {
                (self.symbols.names, self.symbols.shelf) = (Arc::new(names), Arc::new(shelf));
                self.checks.take_links(found, &self.docs);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(_) => {}
        }
        self.symbols.incoming = None;
        if std::mem::take(&mut self.symbols.again) {
            self.index();
        }
    }

    fn stand(&self, d: &Doc) -> Option<Stand> {
        let l = d.language.as_ref()?;
        Some(Stand::new(self.ws.as_ref(), d.path.as_deref()?, &l.name))
    }

    fn place(&self, path: &Path, o: &Outline, d: &Def) -> Spot {
        let shown = match &self.ws {
            Some(ws) => ws.relative(path),
            None => dirs::shorten(path),
        };
        Spot {
            label: o.name(d).into(),
            detail: d.kind.to_string(),
            note: format!("{shown}:{}", d.line + 1),
            path: Some(path.to_path_buf()),
            at: Some(u64::from(d.at.start)),
            line: u64::from(d.line),
        }
    }

    fn place_of(&self, names: &Names, id: Id) -> Spot {
        let (e, d) = names.def(id);
        self.place(&e.path, &e.outline, d)
    }

    /// Goes to the only one, or lets people pick.
    fn go_or_pick(&mut self, title: String, mut places: Vec<Spot>) {
        match places.len() {
            0 => {}
            1 => self.go_to_place(&places.remove(0)),
            _ => self.palette = Some(Palette::places(title, places)),
        }
    }

    pub fn go_to_place(&mut self, p: &Spot) {
        if let Some(path) = &p.path
            && !self.open(path)
        {
            return;
        }
        let line = p.line;
        let Some(d) = self.doc() else { return };
        // The offset is exact, unless the file changed since we read it.
        let at = p.at.filter(|at| *at <= d.buffer.len() && d.buffer.line_of(*at) == line);
        let col = at.map_or(0, |at| d.line_col(at).1);
        d.go_to_line(line, col);
        self.focus_editor = true;
    }

    /// The file that an include or an import at a place is about.
    pub fn linked(&mut self, at: u64, only_quoted: bool) -> Option<PathBuf> {
        let d = self.docs.get_mut(self.active)?;
        let o = d.outline()?;
        let link = o.link_at(at as u32).filter(|l| l.quote.is_some() || !only_quoted)?;
        let d = &self.docs[self.active];
        let (path, language) = (d.path.as_ref()?, d.language.as_ref()?);
        self.symbols.shelf.file(self.ws.as_ref()?, path, language, &o, link)
    }

    /// Looks for a definition by name. Says so when there is none.
    pub fn definition_by_name(&mut self, at: u64) {
        if let Some(path) = self.linked(at, false) {
            self.open(&path);
            return;
        }
        let Some(d) = self.docs.get_mut(self.active) else { return };
        let Some(o) = d.outline() else {
            let names = d.language.as_ref().is_some_and(|l| !l.syntax.defines.is_empty());
            return self.say(match names {
                true => "This file is too large to look for names",
                false => "No language server is running for this file",
            });
        };
        let Some(w) = word_at(&o, at) else { return self.say("There is no name here") };
        // Whoever is there already wants to know the other direction.
        if w.def.is_some() {
            return self.find_uses(at);
        }
        let d = &self.docs[self.active];
        if let Some(i) = o.resolve(&w.name, w.at, w.member) {
            let to = &o.defs[i as usize];
            let (line, col) = d.line_col(u64::from(to.at.start));
            if let Some(d) = self.doc() {
                d.go_to_line(line, col);
            }
            return;
        }
        let names = self.symbols.names.clone();
        let hits = self.stand(d).map(|s| names.elsewhere(&w.name, w.member, &s));
        let hits = hits.unwrap_or_default();
        // As long as something close has that name, others do not matter.
        let best = hits.first().map(|h| h.0.max(Reach::Dependency));
        let near = hits.iter().filter(|h| Some(h.0.max(Reach::Dependency)) == best);
        let mut places: Vec<Spot> = near.map(|(_, id)| self.place_of(&names, *id)).collect();
        // A header only says that it exists somewhere.
        if places.iter().any(|p| p.detail != "declaration") {
            places.retain(|p| p.detail != "declaration");
        }
        if places.is_empty() {
            let own = o.defs.iter().filter(|x| o.name(x) == w.name && o.shared(x));
            places.extend(own.map(|x| Spot { path: None, ..self.place(Path::new(""), &o, x) }));
        }
        if places.is_empty() {
            return self.say(format!("Found no definition of {}", w.name));
        }
        self.go_or_pick(format!("Definitions of {}", w.name), places);
    }

    /// Lists where a name is used, as far as names tell.
    pub fn uses_of(&mut self, at: u64) {
        let Some(d) = self.docs.get_mut(self.active) else { return };
        let Some(o) = d.outline() else {
            return self.say("The syntax of this file says nothing about names");
        };
        let Some(w) = word_at(&o, at) else { return self.say("There is no name here") };
        let d = &self.docs[self.active];
        let text = |line: u32| d.line_text(u64::from(line)).trim().to_string();
        let here = d.path.clone();
        let mut places = Vec::new();
        let own = w.def.or_else(|| o.resolve(&w.name, w.at, w.member));
        // In this file, as it is now and not as it was saved.
        for u in o.uses.iter().filter(|u| *o.names[u.name as usize] == *w.name) {
            if own.is_none() || o.resolve(&w.name, u.at, u.member) == own {
                places.push(Spot {
                    label: text(u.line),
                    detail: String::new(),
                    note: format!("{}:{}", d.name, u.line + 1),
                    path: None,
                    at: Some(u64::from(u.at)),
                    line: u64::from(u.line),
                });
            }
        }
        // Nobody else can use a variable in a function.
        if own.is_none_or(|i| o.shared(&o.defs[i as usize])) {
            let names = self.symbols.names.clone();
            let ws = self.ws.as_ref();
            let target = match (own, &here) {
                (Some(i), Some(p)) => names.called(&w.name).iter().copied().find(|id| {
                    let (e, d) = names.def(*id);
                    e.path == *p && d.kind == o.defs[i as usize].kind
                }),
                (None, _) => {
                    let s = self.stand(d);
                    let hit =
                        s.and_then(|s| names.elsewhere(&w.name, w.member, &s).into_iter().next());
                    hit.map(|h| h.1)
                }
                _ => None,
            };
            for (f, u) in target.map(|t| names.users(ws, t)).unwrap_or_default() {
                let path = &names.files[f as usize].path;
                if Some(path) == here.as_ref() {
                    continue;
                }
                let shown = ws.map_or_else(|| dirs::shorten(path), |ws| ws.relative(path));
                let within = u.within.map(|i| {
                    let o = &names.files[f as usize].outline;
                    o.name(&o.defs[i as usize]).to_string()
                });
                places.push(Spot {
                    label: within.map_or_else(|| w.name.clone(), |n| format!("in {n}")),
                    detail: String::new(),
                    note: format!("{shown}:{}", u.line + 1),
                    path: Some(path.clone()),
                    at: Some(u64::from(u.at)),
                    line: u64::from(u.line),
                });
            }
        }
        if places.is_empty() {
            return self.say(format!("Nothing seems to use {}", w.name));
        }
        self.palette = Some(Palette::places(format!("Uses of {}", w.name), places));
    }

    /// Everything the open file defines, in order.
    pub fn symbols_here(&mut self) {
        let Some(d) = self.docs.get_mut(self.active) else { return };
        let Some(o) = d.outline() else {
            if self.ask_symbols() {
                return;
            }
            return self.say("The syntax of this file says nothing about names");
        };
        let mut all: Vec<&Def> = o.defs.iter().filter(|d| o.shared(d)).collect();
        all.sort_by_key(|d| d.at.start);
        let place = |x: &&Def| {
            let within = x.parent.map_or("", |p| o.name(&o.defs[p as usize]));
            let p = self.place(Path::new(""), &o, x);
            let note = format!("{within}  {}", x.line + 1).trim_start().to_string();
            Spot { path: None, note, ..p }
        };
        let places: Vec<Spot> = all.iter().map(place).collect();
        if places.is_empty() {
            return self.say("This file defines nothing");
        }
        self.palette = Some(Palette::places("Type part of a name in this file".into(), places));
    }

    /// Everything the workspace defines.
    pub fn symbols_anywhere(&mut self) {
        let names = self.symbols.names.clone();
        let mut places = Vec::new();
        for e in &names.files {
            let o = &e.outline;
            let shared = o.defs.iter().filter(|d| o.shared(d) && &*d.kind != "declaration");
            places.extend(shared.map(|d| self.place(&e.path, o, d)));
        }
        if places.is_empty() {
            return self.say(match self.symbols.incoming {
                Some(_) => "Still reading the workspace",
                None => "No names found in what is built here",
            });
        }
        self.palette = Some(Palette::places("Type part of a name".into(), places));
    }

    /// Suggestions from the names we know. For when no server has any.
    pub fn complete_by_name(&mut self) {
        self.completing = None;
        let Some(d) = self.docs.get_mut(self.active) else { return };
        let solid = [Class::Comment, Class::String, Class::Number, Class::Escape, Class::Preproc];
        let word = d.typed_word();
        if d.class_before(d.cursor).is_some_and(|c| solid.contains(&c)) {
            return;
        }
        let Some(o) = d.outline() else { return };
        let Some(syntax) = d.language.as_ref().map(|l| l.syntax.clone()) else { return };
        let before = d.buffer.text(word.start.saturating_sub(2)..word.start);
        let member = before.ends_with('.') || before == "::" || before == "->";
        let at = word.start as u32;
        // Someone is making up a name. Ours are taken already.
        if o.defs.iter().any(|d| d.at.start == at && d.at.end > at) {
            return;
        }
        let mut seen = HashSet::from([d.buffer.text(word)]);
        let mut items: Vec<Completion> = Vec::new();
        let mut add = |name: &str, detail: String| {
            if items.len() < MOST && seen.insert(name.to_string()) {
                items.push(Completion {
                    label: name.into(),
                    detail,
                    insert: name.into(),
                    range: None,
                    sort: String::new(),
                });
            }
        };
        // Closest first: this block, this file, this project, what it depends on.
        let mut own: Vec<&Def> = o
            .defs
            .iter()
            .filter(|d| match member {
                true => o.shared(d) && (d.seen.start != 0 || before == "::"),
                false => d.seen.contains(&at),
            })
            .collect();
        own.sort_by_key(|d| (d.seen.len(), d.at.start.abs_diff(at)));
        own.iter().for_each(|d| add(o.name(d), d.kind.to_string()));
        if !member {
            syntax.words.iter().for_each(|(w, c)| add(w, c.name().into()));
        }
        let d = &self.docs[self.active];
        if let Some(from) = self.stand(d) {
            let names = &self.symbols.names;
            let mut others: Vec<_> = names
                .files
                .iter()
                .map(|e| (from.reach(e), e))
                .filter(|(r, e)| {
                    matches!(r, Reach::Project | Reach::Dependency) && e.language == from.language
                })
                .collect();
            others.sort_by_key(|(r, _)| *r);
            for (reach, e) in others {
                for d in &e.outline.defs {
                    let fits = if member {
                        d.seen.start != 0 || before == "::"
                    } else {
                        d.seen.start == 0
                    };
                    if fits && e.outline.shared(d) && (d.public || reach == Reach::Project) {
                        let file = e.path.file_name().unwrap_or_default().to_string_lossy();
                        add(e.outline.name(d), format!("{}, {file}", d.kind));
                    }
                }
            }
        }
        // Names from elsewhere that this file mentions, such as those of a package.
        for u in o.uses.iter().filter(|u| u.member == member && u.at != at) {
            add(&o.names[u.name as usize], String::new());
        }
        if !items.is_empty() {
            self.completing =
                Some(Completing { id: None, utf8: true, items, shown: vec![], selected: 0 });
            self.filter_completions();
        }
    }
}

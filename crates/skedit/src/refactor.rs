//! What a language server does across files: who uses a name, giving it another
//! one, and the changes it offers for a place in the code.

use crate::app::App;
use crate::checks::{Offer, Remedy};
use crate::doc::Doc;
use crate::lang::From;
use crate::palette::{Palette, Spot};
use skedit_core::dirs;
use skedit_core::findings::{Edit, Text, Unit};
use skedit_core::lsp::{Event, Pos};
use skedit_core::ops::{self, Plan};
use skedit_core::refactor::{Action, Edits, Symbol, changed, in_bytes};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// More than anyone reads.
const MOST: usize = 2000;
/// How long a list waits for the server, so that it does not change under
/// someone's hands.
const PATIENCE: Duration = Duration::from_millis(250);
/// After this we no longer wait for it.
const ENOUGH: Duration = Duration::from_secs(4);

/// The box that F2 opens.
pub struct Renaming {
    /// The tab, cursor and change it was opened for.
    pub at: (usize, u64, (u64, u64)),
    pub old: String,
    pub new: String,
    /// Why this may not find everything.
    pub doubt: String,
    pub shown: bool,
}

enum Want {
    Uses { at: u64 },
    Symbols,
    Rename { old: String, new: String },
    Resolve,
    Command,
}

/// A question to a server that is under way.
pub struct Asked {
    id: i64,
    what: Want,
    /// All open files as they were. Answers are about those.
    texts: Vec<(u64, u64)>,
}

/// What came of a change, in places and files.
struct Done(usize, usize);

impl Done {
    fn text(&self) -> String {
        let many = crate::projects::plural;
        format!("{} in {}", many(self.0, "place"), many(self.1, "file"))
    }
}

/// The last change to more than one file, to undo it in all of them.
#[derive(Default)]
pub struct Wide {
    /// Open files, as they were right after it, and whether it saved them.
    docs: Vec<((u64, u64), bool)>,
    /// Others, with their text before and after. A file can also be new.
    files: Vec<(PathBuf, Option<String>, Option<String>)>,
    moves: Vec<(PathBuf, PathBuf)>,
    undone: bool,
}

impl App {
    fn texts(&self) -> Vec<(u64, u64)> {
        self.docs.iter().map(|d| d.buffer.clock()).collect()
    }

    fn wait_for(&mut self, id: i64, what: Want) {
        self.asked = Some(Asked { id, what, texts: self.texts() });
    }

    /// Sends what was just typed, so that questions are about that.
    fn send_text(&mut self) {
        if let (true, Some(ws), Some(d)) =
            (self.settings.language_servers, &self.ws, self.docs.get_mut(self.active))
        {
            self.servers.sync(&self.ctx, ws, d);
        }
    }

    // ---- who uses it

    /// Lists where a name is used. Asks the server, or goes by names.
    pub fn find_uses(&mut self, at: u64) {
        self.send_text();
        let Some(d) = self.docs.get(self.active) else { return };
        let can = |c: &skedit_core::lsp::Can| c.uses;
        match self.servers.ask_if(d, at, can, |c, p, pos| c.uses(p, pos, true)) {
            Some(id) => self.wait_for(id, Want::Uses { at }),
            None => self.uses_of(at),
        }
    }

    fn show_uses(&mut self, mut found: Vec<(PathBuf, Pos)>, at: u64, utf8: bool) {
        let Some(d) = self.docs.get(self.active) else { return };
        let word = d.word_at(at);
        let name = d.buffer.text(word.clone());
        let here = d.path.clone();
        let start = d.lsp_pos(word.start, utf8);
        if found.iter().all(|(p, pos)| Some(p) == here.as_ref() && *pos == start) {
            return self.say(format!("Nothing else uses {name}"));
        }
        // This file first, and then the others by name.
        found.sort_by(|a, b| {
            let rank = |x: &(PathBuf, Pos)| Some(&x.0) != here.as_ref();
            (rank(a), a).cmp(&(rank(b), b))
        });
        found.dedup();
        found.truncate(MOST);
        let unit = if utf8 { Unit::Bytes } else { Unit::Utf16 };
        let mut files: HashMap<PathBuf, Text> = HashMap::new();
        let mut places = Vec::new();
        for (path, pos) in found {
            let line = u64::from(pos.line);
            let open = self.docs.iter().find(|d| d.path.as_ref() == Some(&path));
            let (label, at) = match open {
                Some(d) if line < d.buffer.lines() => (d.line_text(line), d.offset_of(pos, utf8)),
                Some(_) => continue,
                None => {
                    let text = files.entry(path.clone()).or_insert_with(|| {
                        Text::new(fs::read_to_string(&path).unwrap_or_default())
                    });
                    (text.line(line).to_string(), text.at(line, pos.col.into(), unit))
                }
            };
            places.push(Spot {
                label: label.trim().to_string(),
                detail: String::new(),
                note: format!("{}:{}", self.shown(&path), line + 1),
                path: Some(path),
                at: Some(at),
                line,
            });
        }
        self.palette = Some(Palette::places(format!("Uses of {name}"), places));
    }

    fn shown(&self, path: &Path) -> String {
        self.ws.as_ref().map_or_else(|| dirs::shorten(path), |ws| ws.relative(path))
    }

    // ---- what is in here

    /// Asks the server what the open file defines. False when it cannot say.
    pub fn ask_symbols(&mut self) -> bool {
        self.send_text();
        let Some(d) = self.docs.get(self.active) else { return false };
        let id = self.servers.ask_if(d, 0, |c| c.symbols, |c, p, _| c.symbols(p));
        if let Some(id) = id {
            self.wait_for(id, Want::Symbols);
        }
        id.is_some()
    }

    fn show_symbols(&mut self, all: Vec<Symbol>, utf8: bool) {
        let Some(d) = self.docs.get(self.active) else { return };
        if all.is_empty() {
            return self.say("This file defines nothing");
        }
        let place = |s: Symbol| Spot {
            note: format!("{}  {}", s.within, s.at.line + 1).trim_start().to_string(),
            label: s.name,
            detail: s.kind.into(),
            path: None,
            at: Some(d.offset_of(s.at, utf8)),
            line: s.at.line.into(),
        };
        let places = all.into_iter().map(place).collect();
        self.palette = Some(Palette::places("Type part of a name in this file".into(), places));
    }

    // ---- another name

    /// Opens the box for a new name.
    pub fn start_rename(&mut self) {
        let Some(d) = self.docs.get(self.active) else { return };
        if !d.can_edit() {
            return self.say("This file cannot be changed");
        }
        let old = d.buffer.text(d.word_at(d.cursor));
        if !old.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            return self.say("There is no name here");
        }
        let at = (self.active, d.cursor, d.buffer.clock());
        let s = d.language.as_ref().and_then(|l| self.servers.of(l));
        let doubt = match s {
            Some(s) if !s.ready => format!("{} has only just started", s.name),
            Some(s) if !s.busy.is_empty() => {
                format!("{} is still reading the project, and may miss some", s.name)
            }
            _ => String::new(),
        };
        self.completing = None;
        self.fixing = None;
        self.renaming = Some(Renaming { at, new: old.clone(), old, doubt, shown: false });
    }

    pub fn accept_rename(&mut self) {
        let Some(r) = self.renaming.take() else { return };
        self.focus_editor = true;
        let new = r.new.trim().to_string();
        if new.is_empty() || new == r.old {
            return;
        }
        self.send_text();
        let Some(d) = self.docs.get(self.active) else { return };
        match self.servers.ask_if(d, r.at.1, |c| c.rename, |c, p, at| c.rename(p, at, &new)) {
            Some(id) => self.wait_for(id, Want::Rename { old: r.old, new }),
            None => match self.rename_by_name(r.at.1, &new) {
                Ok(n) => {
                    let n = crate::projects::plural(n, "place");
                    self.say(format!("Renamed {} in {n}, going by names only", r.old));
                }
                Err(e) => self.fail(e),
            },
        }
    }

    /// Without a server only what nobody else can see: the variables in a function.
    fn rename_by_name(&mut self, at: u64, new: &str) -> Result<usize, String> {
        if !new.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return Err(format!("`{new}` is not a name"));
        }
        let none = "This needs a language server, and none is running for this file";
        let d = self.docs.get_mut(self.active).ok_or(none)?;
        let o = d.outline().ok_or(none)?;
        let w = crate::symbols::word_at(&o, at).ok_or("There is no name here")?;
        let def = w.def.or_else(|| o.resolve(&w.name, w.at, w.member)).ok_or(none)?;
        if o.shared(&o.defs[def as usize]) {
            return Err(format!(
                "Other files may use {} too. Finding them needs a language server, and none is \
                 running for this file",
                w.name
            ));
        }
        let same = |u: &&skedit_core::tree::Use| {
            *o.names[u.name as usize] == *w.name && o.resolve(&w.name, u.at, u.member) == Some(def)
        };
        let mut at: Vec<u32> = o.uses.iter().filter(same).map(|u| u.at).collect();
        at.push(o.defs[def as usize].at.start);
        at.sort_unstable();
        at.dedup();
        let len = w.name.len() as u64;
        let edit = |a: &u32| Edit { at: (*a).into()..u64::from(*a) + len, text: new.into() };
        let edits: Vec<Edit> = at.iter().map(edit).collect();
        d.apply(&edits);
        Ok(edits.len())
    }

    // ---- fixes and more

    /// Asks the server what it can do about the cursor or the selection.
    pub fn ask_actions(&mut self) -> Option<(i64, Instant)> {
        self.send_text();
        let d = self.docs.get(self.active)?;
        let (path, r) = (d.path.clone()?, d.selection());
        let utf8 = self.servers.of(d.language.as_ref()?)?.client.utf8();
        let (from, to) = (d.lsp_pos(r.start, utf8), d.lsp_pos(r.end, utf8));
        let known = self.servers.problems.get(&path).map_or(&[][..], |p| &p.1);
        let near = known.iter().filter(|x| x.start.line <= to.line && from.line <= x.end.line);
        let near = near.map(|x| x.raw.clone()).collect();
        let ask = |c: &mut skedit_core::lsp::Client, p: &Path, _| c.actions(p, from, to, near);
        let id = self.servers.ask_if(d, r.start, |c| c.actions, ask)?;
        Some((id, Instant::now()))
    }

    /// Whether the list should wait a little longer before it is shown.
    pub fn holds_fixes(&mut self) -> bool {
        let Some(f) = &mut self.fixing else { return false };
        let Some((_, since)) = f.wait else { return false };
        let left = |d: Duration| d.checked_sub(since.elapsed()).filter(|d| !d.is_zero());
        if let Some(d) = left(PATIENCE).or(left(ENOUGH)) {
            self.ctx.request_repaint_after(d);
        } else {
            f.wait = None;
            if f.offers.is_empty() {
                self.fixing = None;
                self.say("The language server does not answer");
            }
            return false;
        }
        left(PATIENCE).is_some() || f.offers.is_empty()
    }

    /// Whether arrows and Enter are for the list of fixes.
    pub fn picks_fixes(&self) -> bool {
        self.fixing.as_ref().is_some_and(|f| {
            !f.offers.is_empty() || f.wait.is_some_and(|w| w.1.elapsed() < PATIENCE)
        })
    }

    /// Puts what the server can do in the list.
    fn add_actions(&mut self, id: i64, actions: Vec<Action>) {
        let Some(d) = self.docs.get(self.active) else { return };
        let server = d.language.as_ref().and_then(|l| self.servers.of(l));
        let Some(f) = self.fixing.as_mut().filter(|f| f.wait.is_some_and(|w| w.0 == id)) else {
            return;
        };
        f.wait = None;
        if let Some(s) = server
            && let Some(can) = s.client.can()
        {
            let runs = |a: &Action| a.command.as_ref().is_some_and(|c| can.commands.contains(&c.0));
            // Some are only meant for the editor they were written for.
            let fine =
                |a: &Action| a.edits.is_some() || runs(a) || (a.command.is_none() && can.resolve);
            let chosen = f.offers.get(f.selected).map(|o| o.text.clone());
            for a in actions.into_iter().filter(fine) {
                if f.offers.iter().any(|o| o.text == a.title) {
                    continue;
                }
                let fix = a.preferred || a.kind.starts_with("quickfix");
                let kind = a.kind.split('.').nth(1).unwrap_or_default();
                f.offers.push(Offer {
                    text: a.title.clone(),
                    note: if kind.is_empty() { s.name.clone() } else { kind.into() },
                    what: Remedy::Server(Box::new(a)),
                    rank: if fix { 1 } else { 3 },
                });
            }
            f.offers.sort_by_key(|o| o.rank);
            // Whoever moved already keeps what they had.
            if let Some(t) = chosen.filter(|_| f.selected > 0) {
                f.selected = f.offers.iter().position(|o| o.text == t).unwrap_or(0);
            }
        }
        if f.offers.is_empty() {
            self.fixing = None;
            self.say("Nothing to fix here");
        }
    }

    pub fn do_action(&mut self, a: &Action) {
        let Some(d) = self.docs.get(self.active) else { return };
        let Some(s) = d.language.as_ref().and_then(|l| self.servers.of(l)) else { return };
        // Working out the change is left for when somebody wants it.
        let open = a.edits.is_none() && a.command.is_none();
        if open && s.client.can().is_some_and(|c| c.resolve) {
            let id = s.client.resolve(a);
            return self.wait_for(id, Want::Resolve);
        }
        self.finish_action(a);
    }

    fn finish_action(&mut self, a: &Action) {
        let Some(d) = self.docs.get(self.active) else { return };
        let Some(s) = d.language.as_ref().and_then(|l| self.servers.of(l)) else { return };
        let utf8 = s.client.utf8();
        if let Some(e) = &a.edits {
            match self.carry_out(e, utf8) {
                Ok(done) if done.1 > 1 => self.say(format!("Changed {}", done.text())),
                Ok(_) => {}
                Err(e) => return self.fail(e),
            }
        }
        let Some((name, args)) = &a.command else {
            if a.edits.is_none() {
                self.fail(format!("The server did not say how to do this: {}", a.title));
            }
            return;
        };
        self.send_text();
        let Some(d) = self.docs.get(self.active) else { return };
        let Some(s) = d.language.as_ref().and_then(|l| self.servers.of(l)) else { return };
        if s.client.can().is_some_and(|c| c.commands.contains(name)) {
            let id = s.client.command(name, args.clone());
            self.wait_for(id, Want::Command);
        }
    }

    // ---- answers

    /// Takes in answers to the questions above. Gives back what is something else.
    pub fn hear_refactor(&mut self, from: &From, e: Event) -> Option<Event> {
        if let Event::Apply { id, edits } = e {
            // Only as part of something somebody asked for.
            let fine = self
                .asked
                .as_ref()
                .is_some_and(|a| matches!(a.what, Want::Command) && a.texts == self.texts());
            let r = match fine {
                true => self.carry_out(&edits, from.utf8),
                false => Err("The files changed in the meantime. Try again".into()),
            };
            self.servers.applied(from, id, r.is_ok());
            let texts = self.texts();
            if let Some(a) = &mut self.asked {
                a.texts = texts;
            }
            match r {
                Ok(done) if done.1 > 1 => self.say(format!("Changed {}", done.text())),
                Ok(_) => {}
                Err(e) => self.fail(e),
            }
            return None;
        }
        if let Event::Actions { id, actions } = e {
            self.add_actions(id, actions);
            return None;
        }
        let id = match &e {
            Event::Uses { id, .. }
            | Event::Symbols { id, .. }
            | Event::Resolved { id, .. }
            | Event::Renamed { id, .. }
            | Event::Nothing { id, .. } => *id,
            _ => return Some(e),
        };
        if self.fixing.as_ref().is_some_and(|f| f.wait.is_some_and(|w| w.0 == id)) {
            self.add_actions(id, vec![]);
            return None;
        }
        let Some(asked) = self.asked.take_if(|a| a.id == id) else { return Some(e) };
        let same = asked.texts == self.texts();
        match (e, asked.what) {
            (Event::Nothing { .. }, Want::Uses { at }) => self.uses_of(at),
            (Event::Nothing { why, .. }, what) if !why.is_empty() => {
                self.fail(match what {
                    Want::Rename { old, .. } => format!("Could not rename {old}: {why}"),
                    _ => why,
                });
            }
            (Event::Nothing { .. }, _) => {}
            (Event::Uses { places, .. }, Want::Uses { at }) if same => {
                self.show_uses(places, at, from.utf8);
            }
            (Event::Symbols { symbols, .. }, Want::Symbols) if same => {
                self.show_symbols(symbols, from.utf8);
            }
            (Event::Resolved { action, .. }, _) if same => self.finish_action(&action),
            (Event::Renamed { edits, .. }, Want::Rename { old, new }) if same => {
                match self.carry_out(&edits, from.utf8) {
                    Ok(Done(0, _)) => self.fail(format!("The server found no {old} to rename")),
                    Ok(done) => self.say(format!("{old} is now {new}, {}", done.text())),
                    Err(e) => self.fail(e),
                }
            }
            _ => self.say("The files changed in the meantime. Try again"),
        }
        None
    }

    // ---- changing files

    /// Changes open files as if someone typed it, and others on disk. A change to
    /// nothing but the open file is left for them to save. With more files, half
    /// of it on disk would not even build, so those that had no other changes are
    /// saved.
    fn carry_out(&mut self, e: &Edits, utf8: bool) -> Result<Done, String> {
        if let Some(why) = &e.refused {
            return Err(format!("skedit cannot do this: {why}"));
        }
        let root = self.ws.as_ref().map(|w| w.root.clone()).ok_or("No folder is open")?;
        let real = |p: &PathBuf| dirs::real(p).unwrap_or_else(|_| p.clone());
        let named = e.files.keys().chain(&e.creates);
        let named = named.chain(e.moves.iter().flat_map(|(a, b)| [a, b]));
        let out = |p: &PathBuf| {
            !p.starts_with(&root) || p.components().any(|c| c == std::path::Component::ParentDir)
        };
        if let Some(p) = named.map(real).find(out) {
            return Err(format!("This would change {}, which is not in here", dirs::shorten(&p)));
        }
        let mut plan = Plan::default();
        let mut wide = Wide { moves: e.moves.clone(), ..Wide::default() };
        let mut tabs: Vec<(usize, Vec<Edit>)> = Vec::new();
        for p in &e.creates {
            if p.exists() {
                return Err(format!("{} exists already", self.shown(p)));
            }
            plan.writes.insert(p.clone(), String::new());
        }
        for (path, edits) in e.files.iter().filter(|f| !f.1.is_empty()) {
            let path = real(path);
            let name = self.shown(&path);
            let fail = |e| format!("{name}: {e}");
            if let Some(text) = plan.writes.get_mut(&path) {
                *text = changed(text, edits, utf8).map_err(fail)?;
            } else if let Some(i) = self.docs.iter().position(|d| d.path.as_ref() == Some(&path)) {
                let d = &self.docs[i];
                if !d.can_edit() || d.conflict {
                    return Err(format!("{name} cannot be changed right now"));
                }
                if d.buffer.is_dirty() && d.sent != Some(d.buffer.revision) {
                    return Err(format!("{name} changed in the meantime. Try again"));
                }
                tabs.push((i, in_bytes(edits, |p| d.offset_of(p, utf8)).map_err(fail)?));
            } else {
                let old = fs::read_to_string(&path).map_err(|e| format!("{name}: {e}"))?;
                plan.writes.insert(path.clone(), changed(&old, edits, utf8).map_err(fail)?);
                wide.files.push((path, Some(old), None));
            }
        }
        let done = Done(e.count(), tabs.len() + plan.writes.len());
        let several = done.1 > 1 || !plan.writes.is_empty() || !e.moves.is_empty();
        wide.files.extend(e.creates.iter().map(|p| (p.clone(), None, None)));
        for (path, _, new) in &mut wide.files {
            *new = plan.writes.get(path).cloned();
        }
        plan.apply()?;
        let mut paths = Vec::new();
        for (i, edits) in tabs {
            let d = &mut self.docs[i];
            let clean = !d.buffer.is_dirty();
            d.apply(&edits);
            if several && clean {
                d.save().map_err(|e| format!("could not save {}: {e}", d.name))?;
                paths.extend(d.path.clone());
            }
            wide.docs.push((d.buffer.clock(), clean));
        }
        if !several {
            return Ok(done);
        }
        self.settle(&plan, paths, &e.moves)?;
        self.wide = Some(wide);
        Ok(done)
    }

    /// What has to happen after files changed: those that should move do, and
    /// everyone who reads them hears about it.
    fn settle(
        &mut self,
        plan: &Plan,
        mut paths: Vec<PathBuf>,
        moves: &[(PathBuf, PathBuf)],
    ) -> Result<(), String> {
        paths.extend(plan.writes.keys().cloned());
        if !plan.writes.is_empty() || !plan.deletes.is_empty() {
            self.applied(plan);
        }
        for (a, b) in moves {
            let a = dirs::real(a).unwrap_or_else(|_| a.clone());
            let r = self.run(|ws| ops::rename(ws, &a, b));
            r.map_err(|e| format!("The names are changed, but not that of the file. {e}"))?;
        }
        self.catch_up();
        for p in paths.iter().filter(|p| p.exists()) {
            self.servers.saved(p);
            if self.settings.check_on_save {
                self.check_file(p);
            }
        }
        self.index();
        Ok(())
    }

    /// Undoes or redoes a change to several files in all of them, when that was the
    /// last thing that happened to the open file. False when there is no such
    /// change, or when it can only be done in this file.
    pub fn undo_wide(&mut self, redo: bool) -> bool {
        let here = self.docs.get(self.active).map(|d| d.buffer.clock());
        let last = |w: &mut Wide| w.undone == redo && w.docs.iter().any(|d| Some(d.0) == here);
        let Some(mut w) = self.wide.take_if(last) else { return false };
        let place = |p: &Path| {
            let to = w.moves.iter().find_map(|(a, b)| Some((b, p.strip_prefix(a).ok()?)));
            match to.filter(|_| !redo) {
                Some((b, rest)) if rest.as_os_str().is_empty() => b.clone(),
                Some((b, rest)) => b.join(rest),
                None => p.to_path_buf(),
            }
        };
        let mut plan = Plan::default();
        let mut same = w.docs.iter().all(|x| self.docs.iter().any(|d| d.buffer.clock() == x.0));
        for (path, old, new) in &w.files {
            let (is, then) = if redo { (old, new) } else { (new, old) };
            let path = place(path);
            let busy =
                self.docs.iter().any(|d| d.path.as_ref() == Some(&path) && d.buffer.is_dirty());
            same &= !busy && fs::read_to_string(&path).ok() == *is;
            match then {
                Some(text) => drop(plan.writes.insert(path, text.clone())),
                None => plan.deletes.push(path),
            }
        }
        if !same {
            self.say("Other files have changed since, so this is only about this one");
            return false;
        }
        if let Err(e) = plan.apply() {
            self.fail(e);
            return true;
        }
        let mut paths = Vec::new();
        for (clock, save) in &mut w.docs {
            let Some(d) = self.docs.iter_mut().find(|d| d.buffer.clock() == *clock) else {
                continue;
            };
            if redo {
                d.redo()
            } else {
                d.undo()
            }
            *clock = d.buffer.clock();
            if *save {
                if let Err(e) = d.save() {
                    let text = format!("could not save {}: {e}", d.name);
                    self.fail(text);
                    return true;
                }
                paths.extend(d.path.clone());
            }
        }
        let moves: Vec<_> = match redo {
            true => w.moves.clone(),
            false => w.moves.iter().rev().map(|(a, b)| (b.clone(), a.clone())).collect(),
        };
        let n = crate::projects::plural(w.docs.len() + w.files.len(), "file");
        match self.settle(&plan, paths, &moves) {
            Ok(()) => self.say(format!("{} in {n}", if redo { "Redone" } else { "Undone" })),
            Err(e) => self.fail(e),
        }
        w.undone = !redo;
        self.wide = Some(w);
        true
    }

    /// Tells servers about files that changed without being looked at.
    pub fn catch_up(&mut self) {
        let Some(ws) = self.ws.as_ref().filter(|_| self.settings.language_servers) else { return };
        let behind = |d: &&mut Doc| d.sent != Some(d.buffer.revision);
        for d in self.docs.iter_mut().filter(behind) {
            if self.servers.knows(d) {
                self.servers.sync(&self.ctx, ws, d);
            }
        }
    }
}

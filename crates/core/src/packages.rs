//! Packages from outside the workspace, like crates from crates.io.
//!
//! skedit knows no registry. A template names the programs that search, add and
//! remove, and the one that turns the result into build rules. The order is
//! always the same: change the list, find out what is on it now, write the
//! build file, and only then let a target depend on something. When a step
//! fails, every file goes back to what it was.

use crate::build::{Output, read_lines};
use crate::cargo;
use crate::engine::{Engine, on_path};
use crate::export;
use crate::info::{self, Link};
use crate::json::{Json, obj};
use crate::manifest;
use crate::ops::{self, write_atomic};
use crate::template::{Packages, fill, ident};
use crate::workspace::{Label, Target, Workspace};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;
use std::{fs, thread};

type Res<T> = Result<T, String>;

/// A search result.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub name: String,
    pub version: String,
    pub about: String,
}

#[derive(Clone, Debug)]
pub enum Change {
    /// Without a version, the newest. Without `to`, nothing uses it yet.
    /// Also changes one that is here: `features` go on and `without` goes off.
    /// `defaults` is about the features that are on unless someone objects. None
    /// leaves that as it is.
    Add {
        name: String,
        version: String,
        features: String,
        without: Vec<String>,
        defaults: Option<bool>,
        to: Option<Label>,
    },
    /// Also takes it out of everything that depends on it.
    Remove { name: String },
    /// Moves everything to the newest version its list allows.
    Update,
    /// Only writes the build file again.
    Sync,
}

/// What is known about a package on the list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Known {
    pub version: String,
    /// All that are on, whoever asked for them.
    pub features: Vec<String>,
    /// The ones the list asks for.
    pub asked: Vec<String>,
    /// What other packages ask for, with their names.
    pub others: Vec<(String, String)>,
    pub links: Vec<Link>,
}

impl Known {
    /// Who has this feature on, other than the list. None when it is off.
    pub fn needed_by(&self, feature: &str) -> Option<&str> {
        if !self.features.iter().any(|f| f == feature) {
            return None;
        }
        let who = self.others.iter().find(|(f, _)| f == feature);
        Some(who.map_or("something else", |(_, by)| by))
    }
}

/// The program a change needs that is not there, and how to get it.
pub fn missing(from: &Packages) -> Option<(&str, &str)> {
    let programs = [&from.add, &from.metadata, &from.sync].into_iter().filter_map(|c| c.first());
    let gone = programs.map(String::as_str).find(|p| !on_path(p))?;
    let how = from.install.iter().find(|(p, _)| p == gone).map_or("", |(_, how)| how);
    Some((gone, how))
}

/// Fills in a command. An argument about something that was not given is left
/// out, so `--features={{features}}` is only there when there are features.
fn arguments(command: &[String], vars: &[(&str, &str)]) -> Vec<String> {
    let empty =
        |a: &&String| vars.iter().any(|(k, v)| v.is_empty() && fill(a, &[(k, "")]).len() < a.len());
    command.iter().filter(|a| !empty(a)).map(|a| fill(a, vars)).collect()
}

/// Runs programs in one folder, passing on what they say.
pub(crate) struct Runner<'a> {
    pub dir: &'a Path,
    pub stop: &'a AtomicBool,
    pub say: &'a mut dyn FnMut(String),
}

impl Runner<'_> {
    /// Returns standard output if `quiet`, and says it line by line if not.
    pub fn run(&mut self, command: &[String], vars: &[(&str, &str)], quiet: bool) -> Res<String> {
        let args = arguments(command, vars);
        let Some((program, rest)) = args.split_first() else { return Ok(String::new()) };
        (self.say)(format!("> {}", args.join(" ")));
        let mut child = Command::new(program)
            .args(rest)
            .current_dir(self.dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not start {program}: {e}"))?;
        let (tx, lines) = channel();
        let err = child.stderr.take().map(|r| read_lines(r, tx.clone(), || {}));
        let mut kept = None;
        let mut out = None;
        if let Some(mut r) = child.stdout.take() {
            if quiet {
                kept = Some(thread::spawn(move || {
                    let mut raw = Vec::new();
                    let _ = r.read_to_end(&mut raw);
                    String::from_utf8_lossy(&raw).into_owned()
                }));
            } else {
                out = Some(read_lines(r, tx.clone(), || {}));
            }
        }
        drop(tx);
        let mut said: Vec<String> = Vec::new();
        let stopped = loop {
            if self.stop.load(Ordering::Relaxed) {
                break true;
            }
            match lines.recv_timeout(Duration::from_millis(100)) {
                Ok(Output::Line(l)) => {
                    said.push(l.clone());
                    (self.say)(l);
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break false,
            }
        };
        if stopped {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Stopped".into());
        }
        // With both pipes read to the end, all that is left is the exit code.
        let text = kept.and_then(|k| k.join().ok()).unwrap_or_default();
        for t in [err, out].into_iter().flatten() {
            let _ = t.join();
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        if status.success() { Ok(text) } else { Err(format!("{program}: {}", reason(&said))) }
    }
}

/// The part of the output that says what went wrong.
fn reason(said: &[String]) -> String {
    let said: Vec<&str> = said.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    let start = said.iter().position(|l| l.to_lowercase().contains("error"));
    let start = start.unwrap_or(said.len().saturating_sub(1));
    let text = said[start.min(said.len())..].iter().take(4).copied().collect::<Vec<_>>().join("\n");
    match text.strip_prefix("error: ") {
        Some(t) => t.to_string(),
        None if text.is_empty() => "it failed without saying why".into(),
        None => text,
    }
}

/// Looks for packages by name. Takes as long as the network does.
pub fn search(from: &Packages, root: &Path, text: &str) -> Res<Vec<Found>> {
    let stop = AtomicBool::new(false);
    let mut lines = Vec::new();
    let mut say = |l: String| lines.push(l);
    let mut runner = Runner { dir: root, stop: &stop, say: &mut say };
    // Not an option for whatever program this goes to.
    let text = text.trim().trim_start_matches('-');
    let out = runner.run(&from.search, &[("text", text)], true)?;
    Ok(out.lines().filter_map(found).collect())
}

/// `serde = "1.0.230"    # A generic serialization framework`
fn found(line: &str) -> Option<Found> {
    let (name, rest) = line.split_once(" = \"")?;
    let (version, rest) = rest.split_once('"')?;
    let about = rest.split_once('#').map_or("", |(_, a)| a.trim());
    let name = name.trim();
    (!name.is_empty() && !name.contains(char::is_whitespace)).then(|| Found {
        name: name.into(),
        version: version.into(),
        about: about.into(),
    })
}

/// The label a package has, or will have.
pub fn label(ws: &Workspace, from: &Packages, name: &str) -> Label {
    if ws.engine == Engine::Cargo {
        return cargo::elsewhere(name);
    }
    let (cell, package) = ws.cell_and_package(&from.dir);
    Label { cell, package, name: name.into() }
}

/// What to put back when something fails.
struct Undo {
    dir: PathBuf,
    /// The first folder that was not there before.
    made: Option<PathBuf>,
    before: BTreeMap<PathBuf, Option<Vec<u8>>>,
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    let all = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    all.filter(|p| p.is_file()).collect()
}

impl Undo {
    fn new(dir: &Path) -> Undo {
        let made = dir.ancestors().take_while(|a| !a.exists()).last().map(Path::to_path_buf);
        let mut undo = Undo { dir: dir.into(), made, before: BTreeMap::new() };
        files_in(dir).iter().for_each(|f| undo.keep(f));
        undo
    }

    fn keep(&mut self, path: &Path) {
        self.before.entry(path.into()).or_insert_with(|| fs::read(path).ok());
    }

    fn run(self) {
        for f in files_in(&self.dir) {
            if !self.before.contains_key(&f) {
                let _ = fs::remove_file(f);
            }
        }
        for (path, content) in self.before {
            let _ = match content {
                Some(c) if fs::read(&path).is_ok_and(|now| now == c) => Ok(()),
                Some(c) => write_atomic(&path, &c),
                None => fs::remove_file(&path),
            };
            // Folders made for a file that is gone again. Others are not empty.
            for d in path.ancestors().skip(1).take_while(|d| *d != self.dir) {
                if !d.starts_with(&self.dir) || fs::remove_dir(d).is_err() {
                    break;
                }
            }
        }
        if let Some(dir) = self.made {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// Makes a change, from the list down to the build files. Returns what
/// happened, in words. Takes a while; set `stop` to give up and go back.
pub fn change(
    ws: &mut Workspace,
    from: &Packages,
    what: &Change,
    stop: &AtomicBool,
    say: &mut dyn FnMut(String),
) -> Res<String> {
    let dir = ws.root.join(&from.dir);
    let mut undo = Undo::new(&dir);
    let result = match ws.engine {
        Engine::Cargo => in_place(ws, from, what, &mut undo, stop, say),
        _ => attempt(ws, from, what, &mut undo, stop, say),
    };
    if result.is_err() {
        undo.run();
        ws.reload();
    }
    result
}

/// Is everything there that this needs, and does it make sense?
fn check(from: &Packages, what: &Change) -> Res<()> {
    if let Some((program, how)) = missing(from) {
        let how = if how.is_empty() { String::new() } else { format!(". Install it with: {how}") };
        return Err(format!("{program} is not installed{how}"));
    }
    if let Change::Add { name, version, features, .. } = what {
        for part in [name, version, features] {
            if part.starts_with('-') || part.contains(char::is_whitespace) {
                return Err(format!("\"{part}\" will not do here"));
            }
        }
    }
    Ok(())
}

/// Runs the command that puts a package on a list. `sort` is for one that only
/// some targets get: `dev`.
fn get(runner: &mut Runner, from: &Packages, what: &Change, sort: &str) -> Res<()> {
    let Change::Add { name, version, features, defaults, .. } = what else { return Ok(()) };
    let package = if version.is_empty() { name.clone() } else { format!("{name}@{version}") };
    let defaults = match defaults {
        None => "",
        Some(true) => "default",
        Some(false) => "no-default",
    };
    let vars = [
        ("package", package.as_str()),
        ("name", name),
        ("version", version),
        ("features", features),
        ("defaults", defaults),
        ("sort", sort),
    ];
    runner.run(&from.add, &vars, false).map(drop)
}

/// The same for Cargo, where every project has a list of its own and nobody has
/// to write rules.
fn in_place(
    ws: &mut Workspace,
    from: &Packages,
    what: &Change,
    undo: &mut Undo,
    stop: &AtomicBool,
    say: &mut dyn FnMut(String),
) -> Res<String> {
    let root = ws.root.clone();
    match what {
        Change::Add { name, version, features, without, defaults, to } => {
            check(from, what)?;
            let it = label(ws, from, name);
            let more = !version.is_empty() || !features.is_empty() || defaults.is_some();
            let users: Vec<&Target> = match to {
                Some(l) => vec![ws.target(l).ok_or_else(|| format!("no target {l}"))?.1],
                None => ws.dependents(&it),
            };
            if users.is_empty() {
                return Err(format!("Which project is {name} for? Cargo keeps no others"));
            }
            let has = |t: &&Target| t.deps.iter().any(|d| d.label == it);
            let old = users.iter().all(has);
            if old && !more && without.is_empty() {
                return Err(format!("{} already depends on {name}", users[0].label));
            }
            // One project can have several targets, and still has one list.
            let mut lists: Vec<(String, &str)> = Vec::new();
            for t in users {
                let sort = if cargo::table(t) == "dev-dependencies" { "dev" } else { "" };
                let dir = t.label.package.clone();
                match lists.iter_mut().find(|l| l.0 == dir) {
                    Some(l) if sort.is_empty() => l.1 = "",
                    Some(_) => {}
                    None => lists.push((dir, sort)),
                }
            }
            undo.keep(&root.join("Cargo.lock"));
            for (dir, sort) in &lists {
                let dir = root.join(dir);
                let path = dir.join(&from.manifest);
                undo.keep(&path);
                if !without.is_empty() {
                    let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
                    // Someone else may be the one who asked for it. That shows below.
                    if let Some(text) = manifest::take_out(&text, name, without) {
                        write_atomic(&path, text.as_bytes()).map_err(|e| e.to_string())?;
                        say(format!("Turned off {} in {name}", without.join(", ")));
                    }
                }
                if more || without.is_empty() {
                    get(&mut Runner { dir: &dir, stop, say }, from, what, sort)?;
                }
            }
            ws.reload();
            let still = |f: &&String| ws.known.get(&it).is_some_and(|k| k.asked.contains(f));
            if let Some(f) = without.iter().find(still)
                && to.is_none()
            {
                return Err(format!("Cannot turn {f} off the way it is written. Do that by hand"));
            }
            let titled = titled(ws, from, name);
            Ok(match to {
                Some(to) if !old => format!("{to} now depends on {titled}"),
                _ => format!("Changed the features of {titled}"),
            })
        }
        Change::Remove { name } => {
            let gone = label(ws, from, name);
            let mut users = Vec::new();
            while let Some(user) = ws.dependents(&gone).first().map(|t| t.label.clone()) {
                let plan = ops::remove_dep(ws, &user, &gone)?;
                plan.touches().for_each(|p| undo.keep(p));
                plan.apply()?;
                ws.reload();
                if users.contains(&user) {
                    return Err(format!("{user} keeps depending on {name}"));
                }
                users.push(user);
            }
            match users.is_empty() {
                true => Err(format!("{name} is not here")),
                false => Ok(format!("Removed {name}")),
            }
        }
        Change::Update => {
            check(from, what)?;
            undo.keep(&root.join("Cargo.lock"));
            Runner { dir: &root, stop, say }.run(&from.update, &[], false)?;
            ws.reload();
            Ok(format!("Updated everything from {}", from.name))
        }
        Change::Sync => Ok("Cargo needs no rules for that".into()),
    }
}

fn attempt(
    ws: &mut Workspace,
    from: &Packages,
    what: &Change,
    undo: &mut Undo,
    stop: &AtomicBool,
    say: &mut dyn FnMut(String),
) -> Res<String> {
    let dir = ws.root.join(&from.dir);
    // Already here, and good as it is: nothing to download.
    if let Change::Add { name, version, features, without, defaults: None, to: Some(to) } = what
        && version.is_empty()
        && features.is_empty()
        && without.is_empty()
        && ws.target(&label(ws, from, name)).is_some()
    {
        return use_it(ws, from, name, to, undo);
    }
    check(from, what)?;
    let changed = is_change(ws, from, what);
    if let Change::Add { name, .. } = what
        && changed
        && unknown(ws, from).is_none()
        && let Some(k) = ws.known.get(&label(ws, from, name))
        && let Some(f) = goes(what).find(|f| !k.asked.iter().any(|a| a == f))
    {
        return Err(match k.needed_by(f) {
            Some(by) => format!("{f} is on in {name} because {by} needs it"),
            None => format!("{f} is not on in {name}"),
        });
    }
    set_up(ws, from, undo, say)?;
    let mut runner = Runner { dir: &dir, stop, say };
    match what {
        Change::Add { name, version, features, without, defaults, .. } => {
            if !without.is_empty() {
                let path = dir.join(&from.manifest);
                let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
                let text = manifest::take_out(&text, name, without)
                    .ok_or_else(|| by_hand(ws, from, name))?;
                write_atomic(&path, text.as_bytes()).map_err(|e| e.to_string())?;
                (runner.say)(format!("Turned off {} in {name}", without.join(", ")));
            }
            let more = !version.is_empty() || !features.is_empty() || defaults.is_some();
            if more || without.is_empty() {
                get(&mut runner, from, what, "")?;
            }
        }
        Change::Remove { name } => {
            runner.run(&from.remove, &[("name", name)], false)?;
        }
        Change::Update => {
            runner.run(&from.update, &[], false)?;
        }
        Change::Sync => {}
    }
    if !from.metadata.is_empty() {
        let all = Json::parse(&runner.run(&from.metadata, &[], true)?)?;
        // Did that do what it had to? If not, everything goes back.
        if let Change::Add { name, without, .. } = what
            && asked(&all, name).iter().any(|f| without.contains(f))
        {
            return Err(by_hand(ws, from, name));
        }
        for name in with_build_script(&all) {
            for (file, text) in &from.build_scripts {
                let path = dir.join(fill(file, &[("name", name)]));
                if !path.exists() {
                    undo.keep(&path);
                    write_atomic(&path, text.as_bytes())
                        .map_err(|e| format!("{}: {e}", path.display()))?;
                    (runner.say)(format!("Wrote {}", ws.relative(&path)));
                }
            }
        }
        remember(ws, from, &all)?;
    }
    runner.run(&from.sync, &[], false)?;
    ws.reload();
    match what {
        Change::Add { name, to, .. } => {
            if ws.target(&label(ws, from, name)).is_none() {
                let by = from.sync.first().map_or("the last step", String::as_str);
                return Err(format!("{by} made no rule for {name}. Its output may say why"));
            }
            let it = label(ws, from, name);
            let uses = |to: &Label| {
                ws.target(to).is_some_and(|(_, t)| t.deps.iter().any(|d| d.label == it))
            };
            match to {
                to if changed && to.as_ref().is_none_or(uses) => {
                    let known = ws.known.get(&it);
                    let still =
                        |f| Some(format!(". {f} stays on: {} needs it", known?.needed_by(f)?));
                    let still: String = goes(what).filter_map(still).collect();
                    Ok(format!("Changed the features of {}{still}", titled(ws, from, name)))
                }
                Some(to) => use_it(ws, from, name, to, undo),
                None => Ok(format!("{} is ready to be used", titled(ws, from, name))),
            }
        }
        Change::Remove { name } => {
            let gone = label(ws, from, name);
            let users: Vec<Label> = ws.dependents(&gone).iter().map(|t| t.label.clone()).collect();
            for user in &users {
                let plan = ops::remove_dep(ws, user, &gone)?;
                plan.touches().for_each(|p| undo.keep(p));
                plan.apply()?;
                ws.reload();
            }
            let from_them = match users.len() {
                0 => String::new(),
                1 => format!(", also from {}", users[0]),
                n => format!(", also from {n} targets"),
            };
            Ok(format!("Removed {name}{from_them}"))
        }
        Change::Update => Ok(format!("Updated everything from {}", from.name)),
        Change::Sync => Ok(format!("Wrote the rules for everything from {}", from.name)),
    }
}

/// Is this about features of a package that is here already?
pub fn is_change(ws: &Workspace, from: &Packages, what: &Change) -> bool {
    let Change::Add { name, features, without, defaults, .. } = what else { return false };
    let any = !features.is_empty() || !without.is_empty() || defaults.is_some();
    any && ws.target(&label(ws, from, name)).is_some()
}

/// The features someone wants to turn off.
fn goes(what: &Change) -> impl Iterator<Item = &str> {
    let (without, usual) = match what {
        Change::Add { without, defaults, .. } => (&without[..], *defaults == Some(false)),
        _ => (&[][..], false),
    };
    without.iter().map(String::as_str).chain(usual.then_some(info::DEFAULT))
}

fn by_hand(ws: &Workspace, from: &Packages, name: &str) -> String {
    let at = ws.relative(&ws.root.join(&from.dir).join(&from.manifest));
    format!("Cannot turn that off for {name} the way it is written in {at}. Edit that by hand")
}

fn titled(ws: &Workspace, from: &Packages, name: &str) -> String {
    match ws.known.get(&label(ws, from, name)) {
        Some(k) => format!("{name} {}", k.version),
        None => name.to_string(),
    }
}

fn use_it(
    ws: &mut Workspace,
    from: &Packages,
    name: &str,
    to: &Label,
    undo: &mut Undo,
) -> Res<String> {
    let it = label(ws, from, name);
    let title = titled(ws, from, name);
    if ws.target(to).is_some_and(|(_, t)| t.deps.iter().any(|d| d.label == it)) {
        return Ok(format!("{to} uses {title}"));
    }
    let plan = ops::add_dep(ws, to, &it)?;
    plan.touches().for_each(|p| undo.keep(p));
    plan.apply()?;
    ws.reload();
    Ok(format!("{to} can now use {title}"))
}

/// The first time: puts the template's files in place.
fn set_up(
    ws: &Workspace,
    from: &Packages,
    undo: &mut Undo,
    say: &mut dyn FnMut(String),
) -> Res<()> {
    let dir = ws.root.join(&from.dir);
    if dir.join(&from.manifest).is_file() {
        return Ok(());
    }
    // The build file in there is going to be written by a program. Never over
    // one that somebody made.
    if let Some(f) = ws.build_file_in(&dir) {
        return Err(format!(
            "{} is in the way. {} needs that folder for itself",
            ws.relative(&f),
            from.name
        ));
    }
    fn go(at: &Path, to: &Path, undo: &mut Undo) -> std::io::Result<()> {
        for e in fs::read_dir(at)?.flatten() {
            let (path, to) = (e.path(), to.join(e.file_name()));
            if path.is_dir() {
                go(&path, &to, undo)?;
            } else if !to.exists() {
                undo.keep(&to);
                write_atomic(&to, &fs::read(&path)?)?;
            }
        }
        Ok(())
    }
    go(&from.files, &dir, undo).map_err(|e| format!("could not set up {}: {e}", from.dir))?;
    say(format!("Created {}", from.dir));
    Ok(())
}

// ---- what `cargo metadata` says

fn kinds(target: &Json) -> impl Iterator<Item = &str> {
    target.get("kind").arr().iter().filter_map(Json::str)
}

fn with_build_script(all: &Json) -> Vec<&str> {
    let has =
        |p: &&Json| p.get("targets").arr().iter().any(|t| kinds(t).any(|k| k == "custom-build"));
    let mut names: Vec<&str> =
        all.get("packages").arr().iter().filter(has).filter_map(|p| p.get("name").str()).collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// What the list itself says about its packages.
fn wishes(all: &Json) -> &[Json] {
    let root = all.path("resolve/root").str().unwrap_or_default();
    let listed = all.get("packages").arr().iter().find(|p| p.get("id").str() == Some(root));
    listed.map_or(&[], |p| p.get("dependencies").arr())
}

/// The features one entry in a list of dependencies asks for.
fn features_in(d: &Json) -> Vec<String> {
    let usual = d.get("uses_default_features") != &Json::Bool(false);
    let more = d.get("features").arr().iter().filter_map(Json::str);
    usual.then_some(info::DEFAULT).into_iter().chain(more).map(String::from).collect()
}

/// The features the list asks for. `name` is what the list calls the package.
fn asked(all: &Json, name: &str) -> Vec<String> {
    let called = |d: &&Json| d.get("rename").str().or(d.get("name").str()) == Some(name);
    // Not those for building and testing.
    let ours = wishes(all).iter().filter(|d| d.get("kind").is_null()).filter(called);
    let mut out: Vec<String> = ours.flat_map(features_in).collect();
    out.sort();
    out.dedup();
    out
}

/// Boils the metadata down to what we show, and what rust-analyzer needs.
fn digest(all: &Json) -> Json {
    let library = |p: &Json| {
        let lib = |t: &&Json| kinds(t).any(|k| k.ends_with("lib") || k == "proc-macro");
        p.get("targets").arr().iter().find(lib).cloned()
    };
    let packages: Vec<(&Json, Json)> =
        all.get("packages").arr().iter().filter_map(|p| Some((p, library(p)?))).collect();
    let id = |p: &Json| p.get("id").str().unwrap_or_default().to_string();
    let index: HashMap<String, usize> =
        packages.iter().enumerate().map(|(i, (p, _))| (id(p), i)).collect();
    let nodes: HashMap<&str, &Json> = all
        .path("resolve/nodes")
        .arr()
        .iter()
        .filter_map(|n| Some((n.get("id").str()?, n)))
        .collect();
    // Build and test dependencies are of no concern to those who use it.
    let needs = |id: &str| -> Vec<(String, usize)> {
        let deps = nodes.get(id).map_or(&[][..], |n| n.get("deps").arr());
        let normal = |d: &&Json| d.get("dep_kinds").arr().iter().any(|k| k.get("kind").is_null());
        let one =
            |d: &Json| Some((d.get("name").str()?.to_string(), *index.get(d.get("pkg").str()?)?));
        deps.iter().filter(normal).filter_map(one).collect()
    };
    let entries = packages.iter().map(|(p, lib)| {
        let deps = needs(&id(p)).into_iter().map(|(n, i)| Json::Arr(vec![n.into(), i.into()]));
        let features = nodes.get(id(p).as_str()).map(|n| n.get("features").clone());
        let dir = p.get("manifest_path").str().and_then(|m| Path::new(m).parent());
        obj([
            ("name", p.get("name").clone()),
            ("version", p.get("version").clone()),
            ("crate", ident(lib.get("name").str().unwrap_or_default()).into()),
            ("root", lib.get("src_path").clone()),
            ("dir", dir.map(|d| d.display().to_string()).unwrap_or_default().into()),
            ("edition", lib.get("edition").clone()),
            ("macro", kinds(lib).any(|k| k == "proc-macro").into()),
            ("features", features.unwrap_or(Json::Arr(vec![]))),
            ("deps", Json::Arr(deps.collect())),
            ("repository", p.get("repository").clone()),
            ("documentation", p.get("documentation").clone()),
            ("homepage", p.get("homepage").clone()),
        ])
    });
    // The build file calls a package what the list calls it.
    let root = all.path("resolve/root").str().unwrap_or_default();
    // Who else asks package `i` for features.
    let others = |i: usize| -> Vec<Json> {
        let it = packages[i].0.get("name");
        let of = |(p, _): &(&Json, Json)| -> Vec<Json> {
            if !needs(&id(p)).iter().any(|(_, n)| *n == i) {
                return vec![];
            }
            let about = p.get("dependencies").arr().iter();
            let about = about.filter(|d| d.get("name") == it && d.get("kind").is_null());
            let all = about.flat_map(features_in);
            all.map(|f| Json::Arr(vec![f.into(), p.get("name").clone()])).collect()
        };
        packages.iter().flat_map(of).collect()
    };
    let direct = needs(root).into_iter().map(|(called, i)| {
        let renamed = wishes(all)
            .iter()
            .filter_map(|d| d.get("rename").str())
            .find(|r| ident(r) == called)
            .map(Json::from);
        let name = renamed.unwrap_or_else(|| packages[i].0.get("name").clone());
        let asked = asked(all, name.str().unwrap_or_default());
        let asked = asked.into_iter().map(Json::from).collect();
        obj([
            ("name", name),
            ("package", i.into()),
            ("asked", Json::Arr(asked)),
            ("others", Json::Arr(others(i))),
        ])
    });
    obj([("direct", Json::Arr(direct.collect())), ("packages", Json::Arr(entries.collect()))])
}

fn cache(ws: &Workspace, from: &Packages) -> PathBuf {
    export::dir(ws).join(format!("packages-{}.json", ident(&from.name)))
}

/// Changes when the list of packages does.
fn stamp(ws: &Workspace, from: &Packages) -> String {
    let mut files = files_in(&ws.root.join(&from.dir));
    files.retain(|f| !ws.is_build_file(f));
    files.sort();
    let bytes = files.iter().filter_map(|f| fs::read(f).ok()).flatten();
    // The number is for when we remember more than we used to.
    format!("3-{:016x}", export::hash(bytes))
}

fn remember(ws: &Workspace, from: &Packages, all: &Json) -> Res<()> {
    let known = obj([("stamp", stamp(ws, from).into()), ("known", digest(all))]);
    let path = cache(ws, from);
    write_atomic(&path, known.to_string().as_bytes())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// What we know about the packages, from the last time we asked.
pub(crate) fn known(ws: &Workspace, from: &Packages) -> Json {
    let text = fs::read_to_string(cache(ws, from)).unwrap_or_default();
    Json::parse(&text).map(|j| j.get("known").clone()).unwrap_or(crate::json::NULL)
}

/// The same for everything on the list, ready for use.
pub(crate) fn listed(ws: &Workspace, from: &Packages) -> Vec<(Label, Known)> {
    let known = known(ws, from);
    let all = known.get("packages").arr();
    let one = |d: &Json| {
        let p = all.get(d.get("package").num()? as usize)?;
        let version = p.get("version").str()?.to_string();
        let features = p.get("features").arr().iter().filter_map(Json::str);
        let links = ["repository", "documentation", "homepage"];
        let links = links.iter().filter_map(|k| info::link(k, p.get(k).str()?));
        let asked = d.get("asked").arr().iter().filter_map(Json::str);
        let others = d.get("others").arr().iter().filter_map(|o| match o.arr() {
            [f, by] => Some((f.str()?.to_string(), by.str()?.to_string())),
            _ => None,
        });
        let known = Known {
            version,
            features: features.map(String::from).collect(),
            asked: asked.map(String::from).collect(),
            others: others.collect(),
            links: links.collect(),
        };
        Some((label(ws, from, d.get("name").str()?), known))
    };
    known.get("direct").arr().iter().filter_map(one).collect()
}

/// Whether [`learn`] has something to find out. The answer is a name for the
/// current state of the list, so that nobody has to try twice.
pub fn unknown(ws: &Workspace, from: &Packages) -> Option<String> {
    if from.metadata.is_empty() || !ws.root.join(&from.dir).join(&from.manifest).is_file() {
        return None;
    }
    let now = stamp(ws, from);
    let text = fs::read_to_string(cache(ws, from)).unwrap_or_default();
    let then = Json::parse(&text).ok().and_then(|j| j.get("stamp").str().map(String::from));
    (then.as_ref() != Some(&now)).then_some(now)
}

/// Finds out about packages someone else put on the list. Can take a while.
pub fn learn(ws: &Workspace, from: &Packages) -> Res<()> {
    let (dir, stop) = (ws.root.join(&from.dir), AtomicBool::new(false));
    let mut runner = Runner { dir: &dir, stop: &stop, say: &mut |_| {} };
    let text = runner.run(&from.metadata, &[], true)?;
    remember(ws, from, &Json::parse(&text)?)
}

/// The packages in a workspace that targets can depend on.
pub fn list<'a>(ws: &'a Workspace, from: &'a Packages) -> impl Iterator<Item = &'a Label> {
    let here = ws.projects.iter().filter(|p| p.dir == from.dir);
    here.flat_map(move |p| p.targets.iter().filter(move |t| !ws.is_internal(p, t)))
        .map(|t| &t.label)
}

/// Shows a package's version, as well as we know it.
pub fn version(ws: &Workspace, l: &Label) -> String {
    if let Some(k) = ws.known.get(l) {
        return k.version.clone();
    }
    let actual = ws.target(l).and_then(|(_, t)| t.attrs.get("actual")?.first().cloned());
    let actual = actual.unwrap_or_default();
    actual.strip_prefix(&format!(":{}-", l.name)).unwrap_or_default().to_string()
}

/// Entries for `rust-project.json`, with the first one at number `first`. Also
/// returns which entry each package's label stands for.
pub(crate) fn crates(
    ws: &Workspace,
    from: &Packages,
    first: usize,
) -> (Vec<Json>, HashMap<String, usize>) {
    let known = known(ws, from);
    let entries = known.get("packages").arr().iter().map(|p| {
        let deps = p.get("deps").arr().iter().filter_map(|d| {
            let [name, i] = d.arr() else { return None };
            Some(obj([("crate", (first + i.num()? as usize).into()), ("name", name.clone())]))
        });
        let features = p.get("features").arr().iter().filter_map(Json::str);
        obj([
            ("display_name", p.get("crate").clone()),
            ("root_module", p.get("root").clone()),
            ("edition", p.get("edition").clone()),
            ("version", p.get("version").clone()),
            ("deps", deps.collect::<Vec<_>>().into()),
            ("cfg", features.map(|f| format!("feature=\"{f}\"").into()).collect::<Vec<_>>().into()),
            (
                "env",
                obj([
                    ("CARGO_PKG_NAME", p.get("name").clone()),
                    ("CARGO_PKG_VERSION", p.get("version").clone()),
                    ("CARGO_MANIFEST_DIR", p.get("dir").clone()),
                ]),
            ),
            (
                "source",
                obj([
                    ("include_dirs", vec![p.get("dir").clone()].into()),
                    ("exclude_dirs", Json::Arr(vec![])),
                ]),
            ),
            ("is_proc_macro", p.get("macro").clone()),
            ("is_workspace_member", false.into()),
        ])
    });
    let ids = known.get("direct").arr().iter().filter_map(|d| {
        let i = d.get("package").num()? as usize;
        Some((label(ws, from, d.get("name").str()?).to_string(), first + i))
    });
    (entries.collect(), ids.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strs(all: &[&str]) -> Vec<String> {
        all.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn what_was_not_given_is_left_out() {
        let add = strs(&["cargo", "add", "{{package}}", "--features={{features}}"]);
        let all = arguments(&add, &[("package", "a@1"), ("features", "x,y")]);
        assert_eq!(all, ["cargo", "add", "a@1", "--features=x,y"]);
        let few = arguments(&add, &[("package", "a"), ("features", "")]);
        assert_eq!(few, ["cargo", "add", "a"]);
        let plain = arguments(&strs(&["--{{defaults}}-features"]), &[("defaults", "no-default")]);
        assert_eq!(plain, ["--no-default-features"]);
    }

    #[test]
    fn search_results_are_read() {
        let f = found("serde = \"1.0.2\"    # Fast # and \"good\"").unwrap();
        assert_eq!((&*f.name, &*f.version, &*f.about), ("serde", "1.0.2", "Fast # and \"good\""));
        assert_eq!(found("bare = \"0.1.0\"").unwrap().about, "");
        assert_eq!(found("... and 1062 crates more (use --limit N to see more)"), None);
        assert_eq!(found("note: to learn more, run `cargo info <package>`"), None);
    }

    #[test]
    fn the_reason_is_not_the_first_line() {
        let said = strs(&["  Updating index", "error: no crate `x`", "", "  try again"]);
        assert_eq!(reason(&said), "no crate `x`\ntry again");
        assert_eq!(reason(&strs(&["one", "it broke"])), "it broke");
        assert_eq!(reason(&[]), "it failed without saying why");
    }

    #[test]
    fn metadata_is_boiled_down() {
        let all = Json::parse(
            r#"{"packages": [
              {"id": "top", "name": "third-party", "version": "0.0.0", "manifest_path": "/t/Cargo.toml",
               "dependencies": [{"name": "my-lib", "rename": "their-lib", "features": ["x"], "uses_default_features": false},
                                {"name": "mac", "rename": null}, {"name": "mac", "kind": "build", "features": ["no"]}],
               "targets": [{"kind": ["bin"], "name": "top", "src_path": "/t/top/main.rs", "edition": "2024"}]},
              {"id": "lib", "name": "my-lib", "version": "1.2.3", "manifest_path": "/r/my-lib/Cargo.toml",
               "targets": [{"kind": ["custom-build"], "name": "build", "src_path": "/r/my-lib/build.rs", "edition": "2021"},
                           {"kind": ["lib"], "name": "my_lib", "src_path": "/r/my-lib/src/lib.rs", "edition": "2021"}]},
              {"id": "mac", "name": "mac", "version": "0.1.0", "manifest_path": "/r/mac/Cargo.toml",
               "targets": [{"kind": ["proc-macro"], "name": "mac", "src_path": "/r/mac/src/lib.rs", "edition": "2018"}]}
            ], "resolve": {"root": "top", "nodes": [
              {"id": "top", "features": [], "deps": [
                {"name": "their_lib", "pkg": "lib", "dep_kinds": [{"kind": null, "target": null}]},
                {"name": "mac", "pkg": "mac", "dep_kinds": [{"kind": null, "target": null}]}]},
              {"id": "lib", "features": ["std"], "deps": [
                {"name": "mac", "pkg": "mac", "dep_kinds": [{"kind": "build", "target": null}]}]},
              {"id": "mac", "features": [], "deps": []}]}}"#,
        )
        .unwrap();
        assert_eq!(with_build_script(&all), ["my-lib"]);
        let d = digest(&all);
        // What is renamed goes by its new name, as in the build file.
        let direct = d.get("direct").arr();
        let name = |i: usize| (direct[i].get("name").str(), direct[i].get("package").num());
        assert_eq!((name(0), name(1)), ((Some("their-lib"), Some(0.0)), (Some("mac"), Some(1.0))));
        assert_eq!(direct[0].get("asked").to_string(), r#"["x"]"#);
        assert_eq!(direct[1].get("asked").to_string(), r#"["default"]"#);
        let lib = &d.get("packages").arr()[0];
        assert_eq!(lib.get("root").str(), Some("/r/my-lib/src/lib.rs"));
        assert_eq!(lib.get("dir").str(), Some("/r/my-lib"));
        assert_eq!(lib.get("features").to_string(), r#"["std"]"#);
        // Only its build script needs that one.
        assert!(lib.get("deps").arr().is_empty());
        assert_eq!(d.get("packages").arr()[1].get("macro").to_string(), "true");
    }
}

//! What files use from elsewhere, joined with the build graph.
//!
//! A syntax file says what an include or an import looks like, and where to look
//! for it. The build files say what a target may use. Together they know that a
//! dependency is missing before a compiler does, and that nobody uses another.

use crate::cargo;
use crate::engine::Engine;
use crate::export::{crate_name, crate_root, include_dirs};
use crate::findings::{Edit, Finding, Fix, Severity, Text, Way};
use crate::info;
use crate::manifest;
use crate::names::{Entry, Names};
use crate::starlark::{BuildFile, Expr, ExprKind};
use crate::syntax::{LABEL, LIBRARY, Must};
use crate::template::{Kind, Language, fill, ident};
use crate::tree::{Link, Outline};
use crate::workspace::{Label, Project, Target, Workspace, join, reach};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Who says these things.
pub const SOURCE: &str = "skedit";
pub const MISSING: &str = "missing-dependency";
pub const UNUSED: &str = "unused-dependency";
pub const NOT_FOUND: &str = "not-found";

/// In a comment behind a dependency: leave it, whatever it looks like.
const KEEP: &str = "keep";

/// More places than this to get something from is not a choice, it is a list.
const MOST_WAYS: usize = 4;

struct Kept {
    label: Label,
    /// The folder of its project, from the root.
    dir: String,
    /// This and all it can use.
    reach: HashSet<usize>,
    /// Others can depend on it.
    usable: bool,
    /// Made by hand, by a rule we know.
    ours: bool,
    /// Has headers for others.
    headers: bool,
    /// What its template is for.
    languages: Vec<String>,
    /// Folders with its headers, from the root.
    own_dirs: Vec<String>,
    /// Its files, by their names without the extension, and its folders.
    stems: HashSet<String>,
    /// What code can call its dependencies, when that is written down.
    named: Vec<(String, Option<usize>)>,
    /// Where it starts, if it is one that starts somewhere.
    root: Option<PathBuf>,
    /// Part of what it uses is made while building, or comes from the system.
    vague: bool,
}

struct Header {
    path: PathBuf,
    owner: usize,
}

/// Everything there is to link to.
#[derive(Default)]
pub struct Shelf {
    targets: Vec<Kept>,
    /// By what to write to include them.
    headers: HashMap<String, Vec<Header>>,
    /// By what code calls them.
    libraries: HashMap<String, Vec<usize>>,
    owners: HashMap<PathBuf, Vec<usize>>,
    /// Files whoever uses their target can include.
    public: HashSet<PathBuf>,
}

/// Where a link leads.
#[derive(Clone, Debug, PartialEq)]
enum Goes {
    /// To a file or a library, with those that have it.
    To(Option<PathBuf>, Vec<usize>),
    /// Nothing to say about it.
    Fine,
    Nowhere,
}

/// The same path without `.` and `..`.
fn plain(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => drop(out.pop()),
            c => out.push(c),
        }
    }
    out
}

fn attr<'a>(t: &'a Target, name: &str) -> &'a [String] {
    t.attrs.get(name).map_or(&[], Vec::as_slice)
}

/// `a.b::c` is at `a/b/c`.
fn as_path(text: &str) -> String {
    text.replace("::", "/").replace("->", "/").replace('.', "/")
}

impl Shelf {
    pub fn of(ws: &Workspace) -> Shelf {
        let index: HashMap<&Label, &Target> = ws.targets().map(|(_, t)| (&t.label, t)).collect();
        let numbers: HashMap<&Label, usize> =
            ws.targets().enumerate().map(|(i, (_, t))| (&t.label, i)).collect();
        let mut s = Shelf::default();
        for (i, (p, t)) in ws.targets().enumerate() {
            let ours = p.packages.is_none() && t.rule.is_some();
            let template = p.packages.and_then(|n| ws.templates.all.get(n)).or(ws.template(t));
            let public = include_dirs(p, t, true);
            let mut own_dirs = include_dirs(p, t, false);
            own_dirs.extend(public.iter().cloned());
            let prefix = attr(t, "include_prefix").first().map_or("", String::as_str);
            let namespace = attr(t, "header_namespace").first();
            let mut k = Kept {
                label: t.label.clone(),
                dir: p.dir.clone(),
                reach: HashSet::new(),
                usable: matches!(t.kind, Kind::Library | Kind::Other) && !ws.is_internal(p, t),
                ours,
                headers: false,
                languages: template
                    .map_or(vec![], |t| t.languages.iter().map(|l| l.name.clone()).collect()),
                own_dirs,
                stems: HashSet::new(),
                named: vec![],
                root: None,
                vague: false,
            };
            if ours {
                let all = reach(&index, &t.label);
                k.vague = all.iter().any(|l| index.get(l).is_none_or(|t| t.rule.is_none()))
                    || ["compiler_flags", "copts", "preprocessor_flags"]
                        .iter()
                        .any(|a| attr(t, a).iter().any(|f| f.starts_with("-I")));
                k.reach = all.iter().filter_map(|l| numbers.get(l).copied()).collect();
                if ws.engine == Engine::Cargo {
                    // In `Cargo.toml` a dependency can get any name.
                    let named = t.deps.iter().filter(|d| !d.raw.is_empty());
                    k.named =
                        named.map(|d| (ident(&d.raw), numbers.get(&d.label).copied())).collect();
                    k.named.extend(attr(t, cargo::UNSEEN).iter().map(|n| (ident(n), None)));
                }
                let root = crate_root(t).map(|r| plain(&ws.root.join(&p.dir).join(r)));
                k.root = root.filter(|r| r.is_file());
            }
            for f in t.sources.iter().filter(|f| !f.missing) {
                let rel = join(&p.dir, &f.path);
                let path = plain(&ws.root.join(&rel));
                k.stems.extend(
                    f.path.split('/').map(|part| {
                        part.split_once('.').map_or(part, |(stem, _)| stem).to_string()
                    }),
                );
                let mut ways: Vec<String> = Vec::new();
                for d in &public {
                    let inside = match d.is_empty() {
                        true => Some(rel.as_str()),
                        false => rel.strip_prefix(d.as_str()).and_then(|r| r.strip_prefix('/')),
                    };
                    ways.extend(inside.map(|r| join(prefix.trim_matches('/'), r)));
                }
                // buck2 puts these under the package, or under a name of their own.
                if f.attr == "exported_headers" {
                    ways.push(namespace.map_or(rel.clone(), |n| join(n, &f.path)));
                }
                if !ways.is_empty() {
                    k.headers = true;
                    s.public.insert(path.clone());
                }
                for w in ways {
                    s.headers.entry(w).or_default().push(Header { path: path.clone(), owner: i });
                }
                s.owners.entry(path).or_default().push(i);
            }
            if k.usable && (ours && t.kind == Kind::Library || p.packages.is_some()) {
                s.libraries.entry(called(ws, &index, p, t)).or_default().push(i);
            }
            s.targets.push(k);
        }
        s
    }

    /// The targets a file is in that we have something to say about.
    fn mine(&self, path: &Path) -> Vec<usize> {
        let all = self.owners.get(path).into_iter().flatten().copied();
        all.filter(|i| self.targets[*i].ours).collect()
    }

    /// Follows a link. With `disk`, also to files that are in no target.
    fn follow(&self, ws: &Workspace, from: &From, link: &Link, disk: bool) -> Goes {
        let Some(rule) = from.language.syntax.links.get(link.rule as usize) else {
            return Goes::Fine;
        };
        if rule.known.iter().any(|k| **k == *link.text) {
            return Goes::Fine;
        }
        let in_path = as_path(&link.text);
        for to in &rule.to {
            if let Some(what) = to.strip_prefix(LIBRARY) {
                let name = [("name", &*link.text), ("path", &link.text), ("string", &link.text)];
                match self.library(from, link, &fill(what, &name)) {
                    Goes::Nowhere => continue,
                    hit => return hit,
                }
            }
            if let Some(what) = to.strip_prefix(LABEL) {
                if let Some(path) = labelled(ws, from.path, &fill(what, &[("string", &link.text)]))
                {
                    let owners = self.owners.get(&path).cloned().unwrap_or_default();
                    return Goes::To(Some(path), owners);
                }
                continue;
            }
            let file = |name: &str| from.path.parent().map(|d| d.join(name));
            let shown = |p: PathBuf| p.to_string_lossy().into_owned();
            let dir = file("").map(shown).unwrap_or_default();
            let stem = from.path.file_stem().unwrap_or_default().to_string_lossy();
            let root = shown(ws.root.clone());
            let project = to.contains("{{project}}").then_some(ws);
            let project = project.and_then(|ws| ws.project_of(from.path));
            let project = project.map(|p| shown(ws.root.join(&p.dir)));
            let vars = [
                ("dir", dir.trim_end_matches(['/', '\\'])),
                ("stem", &stem),
                ("root", &root),
                ("project", project.as_deref().unwrap_or(&root)),
                ("name", &*link.text),
                ("path", &in_path),
                ("string", &link.text),
            ];
            let hit = match to.strip_prefix("{{headers}}/") {
                Some(rest) => self.header(ws, from, &fill(rest, &vars), disk),
                None => self.at(&plain(Path::new(&fill(to, &vars))), disk),
            };
            if let Some(hit) = hit {
                return hit;
            }
        }
        Goes::Nowhere
    }

    fn at(&self, path: &Path, disk: bool) -> Option<Goes> {
        let owners = self.owners.get(path);
        (owners.is_some() || (disk && path.is_file()))
            .then(|| Goes::To(Some(path.into()), owners.cloned().unwrap_or_default()))
    }

    fn header(&self, ws: &Workspace, from: &From, name: &str, disk: bool) -> Option<Goes> {
        for d in from.owners.iter().flat_map(|i| &self.targets[*i].own_dirs) {
            if let Some(hit) = self.at(&plain(&ws.root.join(d).join(name)), disk) {
                return Some(hit);
            }
        }
        if let Some(all) = self.headers.get(name) {
            let near =
                |h: &&Header| from.owners.iter().any(|i| self.targets[*i].reach.contains(&h.owner));
            let best = all.iter().find(near).unwrap_or(&all[0]);
            let mut owners: Vec<usize> = all.iter().map(|h| h.owner).collect();
            owners.dedup();
            return Some(Goes::To(Some(best.path.clone()), owners));
        }
        // Both build systems let you include by path from the root.
        self.at(&plain(&ws.root.join(name)), disk)
    }

    fn library(&self, from: &From, link: &Link, name: &str) -> Goes {
        for i in &from.owners {
            if let Some((_, to)) = self.targets[*i].named.iter().find(|(n, _)| n == name) {
                return to.map_or(Goes::Fine, |t| Goes::To(self.targets[t].root.clone(), vec![t]));
            }
        }
        let speaks = |i: &&usize| self.targets[**i].languages.contains(&from.language.name);
        let all = self.libraries.get(name).into_iter().flatten();
        let mut all: Vec<usize> = all.filter(speaks).copied().collect();
        let near = |i: &usize| from.owners.iter().any(|o| self.targets[*o].reach.contains(i));
        if let Some(i) = all.iter().copied().find(near) {
            return Goes::To(self.targets[i].root.clone(), vec![i]);
        }
        // Something of our own can be called the same as somebody's library.
        let o = from.outline;
        let said = o.names.iter().position(|n| **n == *name).map(|n| n as u32);
        let own = o.defs.iter().any(|d| Some(d.name) == said)
            || o.uses.iter().any(|u| Some(u.name) == said && u.member && u.at != link.at.start)
            || from.owners.iter().any(|i| self.targets[*i].stems.contains(name));
        if own {
            return Goes::Fine;
        }
        // Where there is a choice, the ones made here come first.
        all.sort_by_key(|i| !self.targets[*i].ours);
        match all.first() {
            Some(i) => Goes::To(self.targets[*i].root.clone(), all),
            None => Goes::Nowhere,
        }
    }

    /// The file a link leads to.
    pub fn file(
        &self,
        ws: &Workspace,
        path: &Path,
        language: &Language,
        outline: &Outline,
        link: &Link,
    ) -> Option<PathBuf> {
        let from = From { path, language, outline, owners: self.mine(path) };
        match self.follow(ws, &from, link, true) {
            Goes::To(path, _) => path,
            _ => None,
        }
    }

    /// The targets that have what a link leads to.
    pub fn targets(
        &self,
        ws: &Workspace,
        path: &Path,
        language: &Language,
        outline: &Outline,
        link: &Link,
    ) -> Vec<&Label> {
        let from = From { path, language, outline, owners: self.mine(path) };
        match self.follow(ws, &from, link, true) {
            Goes::To(_, all) => all.into_iter().map(|i| &self.targets[i].label).collect(),
            _ => vec![],
        }
    }

    /// What is wrong with the links in one file.
    pub fn look(
        &self,
        ws: &Workspace,
        path: &Path,
        language: &Language,
        outline: &Outline,
    ) -> Vec<Finding> {
        let from = From { path, language, outline, owners: self.mine(path) };
        let mut used = HashSet::new();
        self.look_from(ws, &from, &mut used)
    }

    fn look_from(&self, ws: &Workspace, from: &From, used: &mut HashSet<usize>) -> Vec<Finding> {
        let mut out = Vec::new();
        if from.owners.is_empty() {
            return out;
        }
        // Saying it once is enough, however often it is used.
        let mut said: HashSet<&str> = HashSet::new();
        let mut seen: HashSet<(u16, &str)> = HashSet::new();
        for l in &from.outline.links {
            if said.contains(&*l.text) || !seen.insert((l.rule, &*l.text)) {
                continue;
            }
            // Asking the disk is slow, and for most it is not needed.
            let mut goes = self.follow(ws, from, l, false);
            if goes == Goes::Nowhere {
                goes = self.follow(ws, from, l, true);
            }
            let new = match goes {
                Goes::Fine => None,
                Goes::To(_, to) => {
                    used.extend(&to);
                    self.missing(ws, from, l, &to)
                }
                Goes::Nowhere => self.nowhere(ws, from, l),
            };
            if let Some(f) = new {
                said.insert(&l.text);
                out.push(f);
            }
        }
        out
    }

    fn missing(&self, ws: &Workspace, from: &From, l: &Link, to: &[usize]) -> Option<Finding> {
        let lacks = |i: &&usize| !to.iter().any(|t| self.targets[**i].reach.contains(t));
        let mut who: Vec<&Kept> =
            from.owners.iter().filter(lacks).map(|i| &self.targets[*i]).collect();
        if ws.engine == Engine::Cargo {
            // They share one list, except that tests have more.
            let table = |k: &Kept| ws.target(&k.label).map(|(_, t)| cargo::table(t));
            let mut seen = HashSet::new();
            who.retain(|k| seen.insert((&k.dir, table(k))));
        }
        let has: Vec<&Kept> =
            to.iter().map(|i| &self.targets[*i]).filter(|k| k.usable).take(MOST_WAYS).collect();
        let (first, one) = (who.first()?, has.first()?);
        let users = self.public.contains(from.path);
        let ways = who.iter().flat_map(|w| {
            has.iter().map(move |h| Way::Depend {
                from: w.label.clone(),
                to: h.label.clone(),
                users,
            })
        });
        let more = match has.len() {
            1 => String::new(),
            n => format!(", or on {} others that have it", n - 1),
        };
        let message = format!("{} does not depend on {}{more}", first.label, one.label);
        let ways = ways.take(MOST_WAYS).collect();
        Some(found(from.path, l, Severity::Warning, MISSING, message, ways))
    }

    fn nowhere(&self, ws: &Workspace, from: &From, l: &Link) -> Option<Finding> {
        let rule = &from.language.syntax.links[l.rule as usize];
        // Something that is made while building looks just like this.
        let must = match rule.must {
            Must::Always => true,
            Must::In(q) => l.quote == Some(q),
            Must::Never => false,
        };
        if !must || from.owners.iter().any(|i| self.targets[*i].vague) {
            return None;
        }
        let own = &self.targets[from.owners[0]];
        let (message, way) = match rule.to.iter().all(|t| t.starts_with(LIBRARY)) {
            true => {
                let (_, t) = ws.target(&own.label)?;
                let from = ws.registry(t)?;
                let message = format!("There is no {} called {} here", from.label, l.text);
                (message, Way::Package { to: own.label.clone(), name: l.text.to_string() })
            }
            false => {
                let path = self.new_file(ws, from, own, &l.text)?;
                let message = format!("There is no {} here", l.text);
                (message, Way::Create { to: own.label.clone(), path })
            }
        };
        Some(found(from.path, l, Severity::Hint, NOT_FOUND, message, vec![way]))
    }

    /// Where a file that is not there would go: next to others in the same folder,
    /// or next to the file that wants it.
    fn new_file(&self, ws: &Workspace, from: &From, own: &Kept, text: &str) -> Option<PathBuf> {
        let folder = |d: &String| {
            let path = plain(&ws.root.join(d).join(text));
            path.parent().is_some_and(Path::is_dir).then_some(path)
        };
        let there = || own.own_dirs.iter().find_map(folder);
        let path = if text.contains('/') { there() } else { None };
        let path = path.unwrap_or_else(|| plain(&from.path.with_file_name(text)));
        path.starts_with(ws.root.join(&own.dir)).then_some(path)
    }
}

/// A file that links to others.
struct From<'a> {
    path: &'a Path,
    language: &'a Language,
    outline: &'a Outline,
    /// The targets it is in.
    owners: Vec<usize>,
}

fn found(
    path: &Path,
    l: &Link,
    severity: Severity,
    code: &str,
    message: String,
    ways: Vec<Way>,
) -> Finding {
    Finding {
        path: path.into(),
        at: l.at.start.into()..l.at.end.into(),
        line: l.line.into(),
        col: l.col.into(),
        severity,
        source: SOURCE.into(),
        code: code.into(),
        message,
        link: String::new(),
        fixes: vec![],
        ways,
    }
}

/// The file `//some/package:file.bzl` is about.
fn labelled(ws: &Workspace, from: &Path, raw: &str) -> Option<PathBuf> {
    let dir = from.parent()?;
    // A folder without a build file is part of the package above it.
    let mut above = dir.ancestors().take_while(|d| d.starts_with(&ws.root));
    let package = above.find(|d| ws.build_file_in(d).is_some()).unwrap_or(dir);
    let path =
        plain(&ws.folder_of(&Label::parse(raw, &ws.here(package)))?.join(raw.rsplit(':').next()?));
    path.is_file().then_some(path)
}

/// What code calls a library. Packages can be a name for something else.
fn called(ws: &Workspace, index: &HashMap<&Label, &Target>, p: &Project, t: &Target) -> String {
    if p.packages.is_none() {
        return crate_name(t);
    }
    if ws.engine == Engine::Cargo {
        return ident(&t.label.name);
    }
    let real = attr(t, "actual").first().map(|a| Label::parse(a, &t.label));
    let real = real.and_then(|l| index.get(&l).copied()).filter(|r| !attr(r, "crate").is_empty());
    crate_name(real.unwrap_or(t))
}

/// What the author of a package calls it in code, when we can find out.
fn real_name(ws: &Workspace, p: &Project, t: &Target) -> Option<String> {
    if ws.engine != Engine::Cargo {
        // The build file of the package says so.
        let actual = attr(t, "actual").first().map(|a| Label::parse(a, &t.label));
        let t = actual.map_or(Some(t), |l| p.targets.iter().find(|t| t.label == l))?;
        return attr(t, "crate").first().map(|c| ident(c));
    }
    let from = ws.packages_in(p)?;
    let package = attr(t, "crate").first()?;
    let version = &ws.known.get(&t.label)?.version;
    let text = fs::read_to_string(info::source(from, package, version)?).ok()?;
    let m = manifest::read(&text).ok()?;
    Some(ident(m.path("lib/name").str().unwrap_or(package)))
}

/// What is wrong with the links in a whole workspace, and which dependencies
/// nobody uses.
pub fn check(ws: &Workspace, shelf: &Shelf, names: &Names) -> Vec<Finding> {
    let mut languages: HashMap<(Option<&str>, &str), Option<&Language>> = HashMap::new();
    let mut out = Vec::new();
    let mut used: HashMap<&Path, HashSet<usize>> = HashMap::new();
    for e in &names.files {
        let key = (e.project.as_deref(), e.language.as_str());
        let language = *languages.entry(key).or_insert_with(|| ws.language(&e.path));
        let Some(l) = language.filter(|l| l.name == e.language && !l.syntax.links.is_empty())
        else {
            continue;
        };
        let from =
            From { path: &e.path, language: l, outline: &e.outline, owners: shelf.mine(&e.path) };
        let mut links = HashSet::new();
        out.extend(shelf.look_from(ws, &from, &mut links));
        used.insert(&e.path, links);
    }
    out.extend(unused(ws, shelf, names, &used));
    out.sort_by(|a, b| (&a.path, a.at.start).cmp(&(&b.path, b.at.start)));
    out
}

fn unused(
    ws: &Workspace,
    shelf: &Shelf,
    names: &Names,
    used: &HashMap<&Path, HashSet<usize>>,
) -> Vec<Finding> {
    let mut out = Vec::new();
    for p in ws.projects.iter().filter(|p| p.packages.is_none() && p.error.is_none()) {
        // The targets of a Cargo package share what they depend on.
        let groups: Vec<Vec<&Target>> = match ws.engine {
            Engine::Cargo => vec![p.targets.iter().collect()],
            _ => p.targets.iter().map(|t| vec![t]).collect(),
        };
        let mut build_file = None;
        for g in groups {
            let candidates = suspects(ws, shelf, names, used, p, &g);
            if candidates.is_empty() {
                continue;
            }
            let file = build_file.get_or_insert_with(|| {
                Text::new(fs::read_to_string(&p.build_file).unwrap_or_default())
            });
            for (t, raw, to) in candidates {
                let Some(at) = listed(ws, file, t, &raw) else { continue };
                let at = at.start as u64..at.end as u64;
                let (line, col) = file.place(at.start);
                let whole = file.line(line);
                if whole.split_once('#').is_some_and(|(_, c)| c.trim_start().starts_with(KEEP)) {
                    continue;
                }
                let start = file.at(line, 0, crate::findings::Unit::Bytes);
                let end = start + whole.trim_end().len() as u64;
                let who = match ws.engine {
                    Engine::Cargo => cargo::package_name(t).to_string(),
                    _ => t.label.to_string(),
                };
                out.push(Finding {
                    path: p.build_file.clone(),
                    at,
                    line,
                    col,
                    severity: Severity::Hint,
                    source: SOURCE.into(),
                    code: UNUSED.into(),
                    message: format!("Nothing in {who} seems to use {to}{}", cargo_note(ws)),
                    link: String::new(),
                    fixes: vec![Fix {
                        title: "Keep it, with a comment that says so".into(),
                        edits: vec![Edit { at: end..end, text: format!("  # {KEEP}") }],
                        safe: false,
                    }],
                    ways: vec![Way::Drop { from: t.label.clone(), to }],
                });
            }
        }
    }
    out
}

/// What else a dependency can be good for.
fn cargo_note(ws: &Workspace) -> &'static str {
    match ws.engine {
        Engine::Cargo => "\nIt can be there for the features it turns on in something else.",
        _ => "",
    }
}

/// Dependencies that no file of these targets links to, after ruling out all the
/// ways we know of to be wrong about that.
fn suspects<'a>(
    ws: &Workspace,
    shelf: &Shelf,
    names: &Names,
    used: &HashMap<&Path, HashSet<usize>>,
    p: &Project,
    group: &[&'a Target],
) -> Vec<(&'a Target, String, Label)> {
    let mut files: Vec<(&Arc<Entry>, &Language)> = Vec::new();
    let mut known: HashMap<&str, Option<&Language>> = HashMap::new();
    for t in group {
        // Not knowing one file means not knowing what it uses.
        if t.rule.is_none() || t.sources.is_empty() {
            return vec![];
        }
        for s in &t.sources {
            let path = plain(&ws.root.join(&p.dir).join(&s.path));
            let Some(e) = names.file(&path) else { return vec![] };
            let l = known.entry(&e.language).or_insert_with(|| ws.language(&path));
            let Some(l) = l.filter(|l| !l.syntax.links.is_empty()) else { return vec![] };
            files.push((e, l));
        }
    }
    let links = |way: &str| {
        let way = way.to_string();
        move |l: &Language| l.syntax.links.iter().any(|r| r.to.iter().any(|t| t.starts_with(&way)))
    };
    let (by_name, by_header) = (links(LIBRARY), links("{{headers}}"));
    let reached: HashSet<usize> =
        files.iter().filter_map(|(e, _)| used.get(e.path.as_path())).flatten().copied().collect();
    let numbers: HashMap<&Label, usize> =
        shelf.targets.iter().enumerate().map(|(i, k)| (&k.label, i)).collect();
    let mut out: Vec<(&Target, String, Label)> = Vec::new();
    for t in group {
        let main = t.rule.as_ref().map_or("", |(_, r)| r.deps.as_str());
        for d in &t.deps {
            // What is passed on is there for others.
            let plain_dep =
                if ws.engine == Engine::Cargo { !d.raw.is_empty() } else { d.attr == main };
            let known = numbers.get(&d.label).map(|i| (*i, &shelf.targets[*i]));
            let Some((i, k)) = known.filter(|_| plain_dep) else { continue };
            if out.iter().any(|o| o.1 == d.raw) {
                continue;
            }
            let speaks = |l: &Language| k.languages.contains(&l.name);
            let named = files.iter().any(|(_, l)| by_name(l) && speaks(l));
            let included = k.headers && files.iter().any(|(_, l)| by_header(l));
            let through = || reached.iter().any(|r| *r == i || (k.ours && k.reach.contains(r)));
            if !(named || included) || through() {
                continue;
            }
            if named && !unnamed(ws, &d.raw, &d.label, &files) {
                continue;
            }
            if by_hand(ws, p, t, &d.raw, &d.label) {
                continue;
            }
            out.push((t, d.raw.clone(), d.label.clone()));
        }
    }
    out
}

/// Whether none of the files so much as mentions a library.
fn unnamed(ws: &Workspace, raw: &str, to: &Label, files: &[(&Arc<Entry>, &Language)]) -> bool {
    let Some((p, t)) = ws.target(to) else { return false };
    let theirs = match p.packages {
        Some(_) => real_name(ws, p, t),
        None => Some(crate_name(t)),
    };
    let Some(theirs) = theirs else { return false };
    let mut all = vec![theirs];
    if ws.engine == Engine::Cargo {
        all.push(ident(raw));
    }
    // Bindings are there for the linker.
    if all.iter().any(|n| n.ends_with("_sys")) {
        return false;
    }
    let has = |n: &String| files.iter().any(|(e, _)| e.outline.names.iter().any(|x| **x == **n));
    // The index leaves out comments, and those can have examples that are tested.
    let said = |n: &String| {
        let text = |(e, _): &(&Arc<Entry>, _)| fs::read_to_string(&e.path).ok();
        files.iter().any(|f| text(f).is_none_or(|t| has_word(&t, n)))
    };
    !all.iter().any(has) && !all.iter().any(said)
}

fn has_word(text: &str, word: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(word)
        .any(|(i, _)| !text[..i].ends_with(part) && !text[i + word.len()..].starts_with(part))
}

/// Whether the build files give another reason for a dependency.
fn by_hand(ws: &Workspace, p: &Project, t: &Target, raw: &str, to: &Label) -> bool {
    if ws.engine == Engine::Cargo {
        // `foo/feature` turns something on for everyone.
        let text = fs::read_to_string(&p.build_file).unwrap_or_default();
        return [format!("\"{raw}/"), format!("\"{raw}?/")].iter().any(|s| text.contains(s));
    }
    if t.attrs.values().flatten().any(|v| v.contains(raw)) {
        return true;
    }
    // One that has to be linked in does its work by being there.
    let Some((theirs, _)) = ws.target(to) else { return true };
    let text = fs::read_to_string(&theirs.build_file).unwrap_or_default();
    let Ok(f) = BuildFile::parse(text) else { return true };
    f.rule(&to.name).is_none_or(|r| r.has("link_whole") || r.has("alwayslink"))
}

/// Where a build file lists a dependency. None when that is computed.
fn listed(ws: &Workspace, file: &Text, t: &Target, raw: &str) -> Option<Range<usize>> {
    if ws.engine == Engine::Cargo {
        return cargo::place(&file.text, raw);
    }
    fn walk(e: &Expr, raw: &str) -> Option<Range<usize>> {
        match &e.kind {
            ExprKind::Str { value, .. } => (value == raw).then(|| e.span.clone()),
            ExprKind::Seq(_, items) => items.items.iter().find_map(|i| walk(&i.value, raw)),
            ExprKind::Concat(all) => all.iter().find_map(|e| walk(e, raw)),
            _ => None,
        }
    }
    let f = BuildFile::parse(file.text.clone()).ok()?;
    let attr = t.deps.iter().find(|d| d.raw == raw)?.attr.clone();
    walk(f.rule(&t.label.name)?.attr(&attr)?, raw)
}

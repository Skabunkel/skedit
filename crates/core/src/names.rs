//! Who defines a name, and who uses it, across a workspace.
//!
//! Every file is cut up by [`tree::outline`]. This joins the files, with the build
//! graph as the judge: of two things with the same name, the one in this project
//! is meant, then one in something it depends on.

use crate::highlight::Highlighter;
use crate::template::{Language, Templates};
use crate::tree::{self, Def, Outline, Use};
use crate::workspace::{Workspace, main_target};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

/// Larger ones are generated, or data.
const LARGEST: u64 = 2 << 20;
const MOST_FILES: usize = 50_000;

#[derive(Debug)]
pub struct Entry {
    pub path: PathBuf,
    /// The folder of its project, from the root.
    pub project: Option<String>,
    pub language: String,
    pub outline: Outline,
    /// When it was last written, and how long it was.
    stamp: Option<(SystemTime, u64)>,
    /// Which rules it was read by.
    rules: usize,
}

/// A definition: which file, and which one in there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Id {
    pub file: u32,
    pub def: u32,
}

/// How far away something is defined.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reach {
    File,
    Project,
    Dependency,
    Elsewhere,
}

#[derive(Clone, Debug, Default)]
pub struct Names {
    pub files: Vec<Arc<Entry>>,
    ids: HashMap<PathBuf, u32>,
    by_name: HashMap<Box<str>, Vec<Id>>,
}

/// Where someone stands when they ask what a name means.
#[derive(Clone, Debug, Default)]
pub struct Stand {
    pub path: PathBuf,
    pub language: String,
    project: Option<String>,
    deps: HashSet<String>,
}

impl Stand {
    pub fn new(ws: Option<&Workspace>, path: &Path, language: &str) -> Stand {
        let p = ws.and_then(|ws| Some((ws, ws.project_of(path)?)));
        let deps = p.map(|(ws, p)| {
            let mut from: Vec<_> = ws.owners(path).iter().map(|(_, t)| t.label.clone()).collect();
            if from.is_empty() && !p.targets.is_empty() {
                from.push(main_target(p).label.clone());
            }
            let all: HashSet<_> = from.iter().flat_map(|l| ws.closure(l)).collect();
            let dirs = ws.targets().filter(|(_, t)| all.contains(&t.label));
            dirs.map(|(p, _)| p.dir.clone()).collect()
        });
        Stand {
            path: path.to_path_buf(),
            language: language.into(),
            project: p.map(|(_, p)| p.dir.clone()),
            deps: deps.unwrap_or_default(),
        }
    }

    pub fn reach(&self, e: &Entry) -> Reach {
        match &e.project {
            _ if e.path == self.path => Reach::File,
            p if *p == self.project => Reach::Project,
            Some(p) if self.deps.contains(p) => Reach::Dependency,
            _ => Reach::Elsewhere,
        }
    }
}

fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let m = fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// Everything that is built, with its language. Without projects: all files.
fn sources(ws: &Workspace) -> Vec<(PathBuf, Option<String>, Language)> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut add = |path: PathBuf, project: Option<String>, l: Option<&Language>| {
        if let Some(l) = l.filter(|l| !l.syntax.defines.is_empty())
            && out.len() < MOST_FILES
            && seen.insert(path.clone())
        {
            out.push((path, project, l.clone()));
        }
    };
    for (p, t) in ws.targets() {
        let dir = ws.root.join(&p.dir);
        for s in t.sources.iter().filter(|s| !s.missing) {
            let path = dir.join(&s.path);
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            let own = ws.template(t).into_iter().flat_map(|t| &t.languages);
            let own = own.into_iter().find(|l| l.exts.iter().any(|e| e == ext));
            let l = own.or_else(|| ws.templates.language(&path));
            add(path.clone(), Some(p.dir.clone()), l);
        }
    }
    if !ws.has_projects() {
        for f in ws.package_files("") {
            let path = ws.root.join(f);
            add(path.clone(), None, ws.templates.language(&path));
        }
    }
    out
}

pub fn read(text: &str, l: &Language, all: &Arc<Templates>) -> Outline {
    tree::outline(&Highlighter::new(&l.syntax).with(all), text)
}

impl Names {
    /// Reads all of a workspace. Files that `before` knows and that did not change
    /// are not read again.
    pub fn of(ws: &Workspace, before: &Names) -> Names {
        let all = sources(ws);
        let next = AtomicUsize::new(0);
        let work = || {
            let mut out = Vec::new();
            // Files in a row are often of one language. Its rules stay warm.
            let mut warm: Option<(usize, Highlighter)> = None;
            while let Some((path, project, l)) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
                let stamp = stamp(path);
                let rules = Arc::as_ptr(&l.syntax) as usize;
                let old = before.ids.get(path).map(|i| &before.files[*i as usize]);
                if let Some(old) = old
                    && old.stamp == stamp
                    && old.rules == rules
                    && old.project == *project
                {
                    out.push(old.clone());
                    continue;
                }
                if stamp.is_none_or(|s| s.1 > LARGEST) {
                    continue;
                }
                let Ok(text) = fs::read_to_string(path) else { continue };
                if warm.as_ref().is_none_or(|(r, _)| *r != rules) {
                    warm = Some((rules, Highlighter::new(&l.syntax)));
                }
                let outline = tree::outline(&warm.as_ref().expect("just made").1, &text);
                out.push(Arc::new(Entry {
                    path: path.clone(),
                    project: project.clone(),
                    language: l.name.clone(),
                    outline,
                    stamp,
                    rules,
                }));
            }
            out
        };
        // This is never urgent, so it leaves room for others.
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get() / 2);
        let mut files: Vec<Arc<Entry>> = std::thread::scope(|s| {
            let all: Vec<_> = (0..threads.clamp(1, 8)).map(|_| s.spawn(work)).collect();
            all.into_iter().flat_map(|t| t.join().unwrap_or_default()).collect()
        });
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Names::from(files)
    }

    fn from(files: Vec<Arc<Entry>>) -> Names {
        let mut n = Names::default();
        for (i, e) in files.iter().enumerate() {
            n.ids.insert(e.path.clone(), i as u32);
            for (d, def) in e.outline.defs.iter().enumerate() {
                if e.outline.shared(def) {
                    let id = Id { file: i as u32, def: d as u32 };
                    match n.by_name.get_mut(e.outline.name(def)) {
                        Some(all) => all.push(id),
                        None => drop(n.by_name.insert(e.outline.name(def).into(), vec![id])),
                    }
                }
            }
        }
        n.files = files;
        n
    }

    pub fn file(&self, path: &Path) -> Option<&Arc<Entry>> {
        self.ids.get(path).map(|i| &self.files[*i as usize])
    }

    pub fn def(&self, id: Id) -> (&Entry, &Def) {
        let e = &self.files[id.file as usize];
        (e, &e.outline.defs[id.def as usize])
    }

    /// Everything a name can mean in another file, best guess first.
    pub fn elsewhere(&self, name: &str, member: bool, from: &Stand) -> Vec<(Reach, Id)> {
        let all = self.by_name.get(name).into_iter().flatten();
        let mut hits: Vec<_> = all
            .filter(|id| self.files[id.file as usize].path != from.path)
            .map(|id| {
                let (e, d) = self.def(*id);
                let reach = from.reach(e);
                // `greet()` is rarely the method of something, and `x.greet()` often.
                let inner = d.seen.start != 0;
                let hidden = !d.public && reach > Reach::Project;
                let rank = (
                    e.language != from.language,
                    reach.max(Reach::Project),
                    hidden,
                    inner != member,
                    &*d.kind == "declaration",
                );
                (rank, reach, *id)
            })
            .collect();
        hits.sort_by_key(|(rank, _, id)| (*rank, id.file, id.def));
        // C can use C++, but only when nothing closer is called that.
        let same = hits.iter().filter(|(r, ..)| !r.0).count();
        hits.truncate(if same > 0 { same } else { hits.len() });
        hits.into_iter().map(|(_, r, id)| (r, id)).collect()
    }

    /// What a use in a file most likely means.
    fn meant(&self, file: u32, u: &Use, from: &Stand) -> Option<Id> {
        let o = &self.files[file as usize].outline;
        let name = &o.names[u.name as usize];
        if let Some(def) = o.resolve(name, u.at, u.member) {
            return Some(Id { file, def });
        }
        let hit = self.elsewhere(name, u.member, from).into_iter().next();
        // Two that have nothing to do with each other can have the same name.
        hit.filter(|(r, _)| *r < Reach::Elsewhere).map(|(_, id)| id).or_else(|| {
            let def = o.defs.iter().position(|d| d.name == u.name && o.shared(d))?;
            Some(Id { file, def: def as u32 })
        })
    }

    /// All definitions with this name.
    pub fn called(&self, name: &str) -> &[Id] {
        self.by_name.get(name).map_or(&[], Vec::as_slice)
    }

    /// What a definition uses, each once, in order.
    pub fn uses(&self, ws: Option<&Workspace>, id: Id) -> Vec<Id> {
        let (e, d) = self.def(id);
        let from = Stand::new(ws, &e.path, &e.language);
        let mut out = Vec::new();
        for u in e.outline.uses.iter().filter(|u| d.whole.contains(&u.at)) {
            if let Some(to) = self.meant(id.file, u, &from) {
                let (f, t) = self.def(to);
                // Its own parts say nothing about others.
                let own = to.file == id.file && d.whole.contains(&t.at.start);
                if !own && f.outline.shared(t) && !out.contains(&to) {
                    out.push(to);
                }
            }
        }
        out
    }

    /// Who uses a definition: the file, and the use in there.
    pub fn users(&self, ws: Option<&Workspace>, id: Id) -> Vec<(u32, Use)> {
        let (e, d) = self.def(id);
        let name = e.outline.name(d);
        let mut out = Vec::new();
        for (i, f) in self.files.iter().enumerate() {
            let Some(n) = f.outline.names.iter().position(|x| **x == *name) else { continue };
            let from = Stand::new(ws, &f.path, &f.language);
            let uses = f.outline.uses.iter().filter(|u| u.name == n as u32);
            out.extend(
                uses.filter(|u| self.meant(i as u32, u, &from) == Some(id)).map(|u| (i as u32, *u)),
            );
        }
        out
    }
}

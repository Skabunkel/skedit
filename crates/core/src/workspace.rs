//! What is in a workspace: projects, targets, and which file belongs to what.
//!
//! Read straight from the build files, so it works without buck2 installed and
//! without waiting for a daemon. The price: targets created by macros are
//! invisible here.

use crate::cargo;
use crate::dirs;
use crate::engine::{self, BuckConfig, Engine};
use crate::glob;
use crate::packages;
use crate::starlark::{BuildFile, Node, NodeKind, Rule as Call};
use crate::template::{self, Category, Kind, Language, Packages, Rule, Template, Templates};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::{fmt, fs};

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Label {
    /// Empty for the root cell.
    pub cell: String,
    pub package: String,
    pub name: String,
}

impl Label {
    /// Reads `cell//pkg:name`, `//pkg`, `:name` or `name`. `here` is where it
    /// was written.
    pub fn parse(raw: &str, here: &Label) -> Label {
        // `//a:b[shared]` picks an output of `//a:b`.
        let raw = raw.split('[').next().unwrap_or(raw).trim_start_matches('@');
        let Some((cell, rest)) = raw.split_once("//") else {
            return Label { name: raw.trim_start_matches(':').into(), ..here.clone() };
        };
        let (package, name) = match rest.split_once(':') {
            Some((p, n)) => (p, n),
            None => (rest, rest.rsplit('/').next().unwrap_or(rest)),
        };
        Label {
            cell: if cell.is_empty() { here.cell.clone() } else { cell.into() },
            package: package.trim_end_matches('/').into(),
            name: name.into(),
        }
    }

    /// The shortest way to write this label from package `here`.
    pub fn from_package(&self, here: &Label) -> String {
        if self.cell == here.cell && self.package == here.package {
            format!(":{}", self.name)
        } else if self.cell == here.cell {
            format!("//{}:{}", self.package, self.name)
        } else {
            self.to_string()
        }
    }
}

impl fmt::Display for Label {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}//{}:{}", self.cell, self.package, self.name)
    }
}

/// A file a target is built from.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    /// Relative to the project folder, `/`-separated.
    pub path: String,
    pub category: String,
    pub attr: String,
    /// Matched by a glob rather than listed.
    pub globbed: bool,
    /// Listed, but not on disk.
    pub missing: bool,
}

#[derive(Clone, Debug)]
pub struct Dep {
    pub raw: String,
    pub label: Label,
    /// The attribute it is listed in. Empty for Cargo.
    pub attr: String,
}

#[derive(Clone, Debug)]
pub struct Target {
    pub label: Label,
    pub call: String,
    pub kind: Kind,
    /// Index into `Templates::all`, with the rule that applied.
    pub rule: Option<(usize, Rule)>,
    pub sources: Vec<Source>,
    pub deps: Vec<Dep>,
    pub visibility: Option<Vec<String>>,
    /// The other attributes that are plain strings or lists of them.
    pub attrs: BTreeMap<String, Vec<String>>,
    pub line: usize,
}

/// A folder with a build file.
#[derive(Clone, Debug)]
pub struct Project {
    /// Relative to the workspace root. Empty for the root itself.
    pub dir: String,
    pub cell: String,
    /// Path inside its cell; what labels use.
    pub package: String,
    pub build_file: PathBuf,
    /// Not made by hand: the packages of this template.
    pub packages: Option<usize>,
    pub targets: Vec<Target>,
    /// Why the build file could not be read.
    pub error: Option<String>,
}

impl Project {
    pub fn name(&self) -> &str {
        match self.dir.rsplit('/').next() {
            Some("") | None => "(root)",
            Some(n) => n,
        }
    }

    fn here(&self) -> Label {
        Label { cell: self.cell.clone(), package: self.package.clone(), name: String::new() }
    }
}

#[derive(Clone, Debug)]
pub struct Workspace {
    pub root: PathBuf,
    pub engine: Engine,
    /// Has a workspace marker, so building can work.
    pub buildable: bool,
    pub templates: Arc<Templates>,
    pub projects: Vec<Project>,
    pub build_files: Vec<String>,
    cells: Vec<(String, String)>,
    ignored: Vec<String>,
    /// About packages from elsewhere, where known.
    pub known: HashMap<Label, packages::Known>,
}

/// A path as build files write it.
pub fn slashed(path: &Path) -> String {
    let parts: Vec<_> = path.components().map(|c| c.as_os_str().to_string_lossy()).collect();
    parts.join("/")
}

impl Workspace {
    /// Opens the workspace `dir` is part of.
    pub fn open(dir: &Path, templates: Arc<Templates>) -> Workspace {
        let dir = dirs::real(dir).unwrap_or_else(|_| dir.to_path_buf());
        let found = engine::find_root(&dir);
        let buildable = found.is_some();
        let (root, engine) = found.unwrap_or_else(|| {
            let bazel = Engine::Bazel.default_build_files();
            let is_bazel = bazel.iter().any(|f| dir.join(f).is_file());
            (dir.clone(), if is_bazel { Engine::Bazel } else { Engine::Buck2 })
        });
        let ws = Workspace::read(root, engine, buildable, templates);
        // Set up for buck2, but so far everything is with Cargo.
        if ws.engine != Engine::Cargo
            && ws.targets().next().is_none()
            && let Some(root) = cargo::root(&dir)
        {
            let plain = Workspace::read(root, Engine::Cargo, true, ws.templates.clone());
            if plain.targets().next().is_some() {
                return plain;
            }
        }
        ws
    }

    fn read(
        root: PathBuf,
        engine: Engine,
        buildable: bool,
        templates: Arc<Templates>,
    ) -> Workspace {
        let mut ws = Workspace {
            root,
            engine,
            buildable,
            templates,
            projects: vec![],
            build_files: engine.default_build_files(),
            cells: vec![],
            ignored: vec![],
            known: HashMap::new(),
        };
        ws.reload();
        ws
    }

    /// Reads everything from disk again.
    pub fn reload(&mut self) {
        if self.engine == Engine::Buck2 {
            let config = BuckConfig::load(&self.root);
            if let Some(names) = config.build_files() {
                self.build_files = names;
            }
            self.ignored = config.ignored();
            self.cells = config.cells();
        }
        // Any folder can be opened, home folders included. Without a workspace
        // marker there is no reason to think all of it is one big project.
        let found = self.walk(if self.buildable { usize::MAX } else { 5000 });
        if self.engine == Engine::Cargo {
            (self.projects, self.known) = cargo::projects(self, &cargo::dirs_of(&found));
            self.projects.sort_by(|a, b| a.dir.cmp(&b.dir));
            return;
        }
        self.projects = found.iter().filter_map(|(d, f)| self.read_project(d, f)).collect();
        self.projects.sort_by(|a, b| a.dir.cmp(&b.dir));
        let known: Vec<_> = self.registries().flat_map(|r| packages::listed(self, r)).collect();
        self.known = known.into_iter().collect();
    }

    /// The places packages can come from here, used or not.
    pub fn registries(&self) -> impl Iterator<Item = &Packages> {
        self.templates.all.iter().filter_map(|t| t.packages(self.engine))
    }

    /// Where a target of this kind gets its packages from.
    pub fn registry(&self, t: &Target) -> Option<&Packages> {
        self.template(t)?.packages(self.engine)
    }

    /// Where the packages in this project came from, if that is what it holds.
    pub fn packages_in(&self, p: &Project) -> Option<&Packages> {
        self.templates.all.get(p.packages?)?.packages(self.engine)
    }

    /// Something only the packages themselves use. There can be hundreds.
    pub fn is_internal(&self, p: &Project, t: &Target) -> bool {
        let public = self.engine.public();
        p.packages.is_some() && !t.visibility.iter().flatten().any(|v| v == public)
    }

    /// Is this a package from elsewhere?
    pub fn is_package(&self, l: &Label) -> bool {
        self.target(l).is_some_and(|(p, _)| p.packages.is_some())
    }

    /// The targets people care about.
    pub fn shown(&self) -> impl Iterator<Item = (&Project, &Target)> {
        self.targets().filter(|(p, t)| !self.is_internal(p, t))
    }

    /// The files that say what is in here, to notice when they change.
    pub fn watched(&self) -> Vec<PathBuf> {
        let mut all: Vec<PathBuf> = self.projects.iter().map(|p| p.build_file.clone()).collect();
        if self.engine == Engine::Cargo {
            all.extend([cargo::MANIFEST, "Cargo.lock"].map(|f| self.root.join(f)));
            all.sort();
            all.dedup();
        }
        all
    }

    /// Is there anything here skedit knows how to show as projects?
    pub fn has_projects(&self) -> bool {
        self.buildable || !self.projects.is_empty()
    }

    pub fn build_file_in(&self, dir: &Path) -> Option<PathBuf> {
        self.build_files.iter().map(|n| dir.join(n)).find(|p| p.is_file())
    }

    pub fn is_build_file(&self, path: &Path) -> bool {
        path.file_name().is_some_and(|n| self.build_files.iter().any(|b| n == b.as_str()))
    }

    fn skips(&self, name: &str, rel: &str, path: &Path) -> bool {
        name.starts_with('.')
            || matches!(name, "buck-out" | "node_modules")
            || (self.engine == Engine::Bazel && name.starts_with("bazel-"))
            // Written by cargo and others to say "generated, look away".
            || path.join("CACHEDIR.TAG").is_file()
            || self.ignored.iter().any(|i| i == rel || glob::matches(i, rel))
    }

    /// Finds build files, nearest first. `budget` is how many folders to look at.
    fn walk(&self, mut budget: usize) -> Vec<(String, PathBuf)> {
        let mut out = Vec::new();
        let mut queue = VecDeque::from([(String::new(), self.root.clone())]);
        while let Some((rel, dir)) = queue.pop_front().filter(|_| budget > 0) {
            budget -= 1;
            // The build files in a template are not for building yet.
            if dir.join(template::MANIFEST).is_file() {
                continue;
            }
            // Toolchains are how things are built, not something to work on.
            if self.engine == Engine::Buck2 && self.cell_dir("toolchains") == Some(rel.as_str()) {
                continue;
            }
            if let Some(f) = self.build_file_in(&dir) {
                out.push((rel.clone(), f));
            }
            for (name, path) in subdirs(&dir) {
                let rel = join(&rel, &name);
                // A workspace inside this one minds its own business, unless it
                // is one of our cells.
                let foreign = || match Engine::at(&path) {
                    Some(Engine::Cargo) => self.engine == Engine::Cargo && cargo::is_root(&path),
                    Some(_) => !self.cells.iter().any(|(_, p)| *p == rel),
                    None => false,
                };
                if !self.skips(&name, &rel, &path) && !foreign() {
                    queue.push_back((rel, path));
                }
            }
        }
        out
    }

    /// Every file in a package. Stops at folders that are packages themselves.
    pub fn package_files(&self, dir: &str) -> Vec<String> {
        fn go(ws: &Workspace, base: &str, dir: &Path, rel: &str, out: &mut Vec<String>) {
            let Ok(entries) = fs::read_dir(dir) else { return };
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let (sub, path) = (join(rel, &name), e.path());
                if path.is_file() {
                    if !ws.is_build_file(&path) {
                        out.push(sub);
                    }
                } else if e.file_type().is_ok_and(|t| t.is_dir())
                    && !ws.skips(&name, &join(base, &sub), &path)
                    && ws.build_file_in(&path).is_none()
                {
                    go(ws, base, &path, &sub, out);
                }
            }
        }
        let mut out = Vec::new();
        go(self, dir, &self.root.join(dir), "", &mut out);
        out.sort();
        out
    }

    /// `path` relative to the workspace, or as it is when outside.
    pub fn relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.root).map_or_else(|_| path.display().to_string(), slashed)
    }

    /// The folder of a cell, from the root.
    pub fn cell_dir(&self, name: &str) -> Option<&str> {
        self.cells.iter().find(|(n, _)| n == name).map(|(_, dir)| dir.as_str())
    }

    pub fn cell_and_package(&self, dir: &str) -> (String, String) {
        let inside = |path: &str| dir == path || dir.starts_with(&format!("{path}/"));
        let best = self
            .cells
            .iter()
            .filter(|(_, p)| p != "." && !p.is_empty() && inside(p))
            .max_by_key(|(_, p)| p.len());
        match best {
            Some((name, p)) => (name.clone(), dir[p.len()..].trim_start_matches('/').into()),
            None => (String::new(), dir.into()),
        }
    }

    /// A label without a name, for what is written in a folder.
    pub(crate) fn here(&self, dir: &Path) -> Label {
        let rel = dir.strip_prefix(&self.root).map(slashed).unwrap_or_default();
        let (cell, package) = self.cell_and_package(&rel);
        Label { cell, package, name: String::new() }
    }

    /// The folder of a label's package. None when its cell is not one of ours.
    pub(crate) fn folder_of(&self, l: &Label) -> Option<PathBuf> {
        let l = self.normal(l.clone());
        let base = if l.cell.is_empty() { "" } else { self.cell_dir(&l.cell)? };
        Some(self.root.join(base).join(l.package))
    }

    /// `root//x:y` and `//x:y` are the same thing.
    fn normal(&self, mut l: Label) -> Label {
        if self.cells.iter().any(|(n, p)| *n == l.cell && (p == "." || p.is_empty())) {
            l.cell.clear();
        }
        l
    }

    fn read_project(&self, dir: &str, build_file: &Path) -> Option<Project> {
        let (cell, package) = self.cell_and_package(dir);
        let mut project = Project {
            dir: dir.into(),
            cell,
            package,
            build_file: build_file.into(),
            packages: self
                .templates
                .all
                .iter()
                .position(|t| t.packages(self.engine).is_some_and(|p| p.dir == dir)),
            targets: vec![],
            error: None,
        };
        let parsed = fs::read_to_string(build_file)
            .map_err(|e| e.to_string())
            .and_then(|t| BuildFile::parse(t).map_err(|e| e.to_string()));
        match parsed {
            Ok(file) => {
                let mut files = None;
                project.targets =
                    file.rules().map(|r| self.read_target(&project, &r, &mut files)).collect();
                // Nothing we can show, such as a file full of toolchain macros.
                let code = |n: &Node| !matches!(n.kind, NodeKind::Comment);
                if project.targets.is_empty() && file.nodes().iter().any(code) {
                    return None;
                }
            }
            Err(e) => project.error = Some(e),
        }
        Some(project)
    }

    fn read_target(&self, p: &Project, r: &Call, files: &mut Option<Vec<String>>) -> Target {
        let here = p.here();
        let rule = self.pick_rule(r);
        // Without a template, `srcs`, `hdrs` and `deps` still mean what they say.
        let guess = [("srcs", "srcs"), ("hdrs", "hdrs"), ("headers", "headers")];
        let guess = || guess.map(|(a, b)| (a.to_string(), b.to_string())).to_vec();
        let attrs = rule.as_ref().map_or_else(guess, |(_, r)| r.files.clone());

        let mut sources: Vec<Source> = Vec::new();
        let mut done = HashSet::new();
        for (_, attr) in &attrs {
            if !done.insert(attr) {
                continue;
            }
            let found = r.values(attr);
            let mut add = |path: String, globbed: bool| {
                if sources.iter().any(|s| s.path == path && s.attr == *attr) {
                    return;
                }
                // Several categories can share an attribute; the extension decides.
                let shared = attrs.iter().filter(|(_, a)| a == attr).map(|(c, _)| c.as_str());
                let category = self.category_among(rule.as_ref(), shared, &path);
                let missing = !globbed && !self.root.join(&p.dir).join(&path).exists();
                sources.push(Source { path, category, attr: attr.clone(), globbed, missing });
            };
            let listed = found.strings.iter().chain(found.mapped.iter().map(|(_, v)| v));
            for s in listed {
                // `:gen` and `//a:b` are outputs of other targets, not files.
                if !s.contains(':') {
                    add(s.trim_start_matches("./").to_string(), false);
                }
            }
            for g in &found.globs {
                let all = files.get_or_insert_with(|| self.package_files(&p.dir));
                let hit = |pats: &[String], f: &str| pats.iter().any(|p| glob::matches(p, f));
                for f in all.iter().filter(|f| hit(&g.include, f) && !hit(&g.exclude, f)) {
                    add(f.clone(), true);
                }
            }
        }

        let deps_in = deps_in(rule.as_ref().map(|(_, r)| r));
        let deps = deps_in.iter().flat_map(|a| {
            let dep = |raw: String| Dep {
                label: self.normal(Label::parse(&raw, &here)),
                raw,
                attr: a.to_string(),
            };
            r.values(a).strings.into_iter().map(dep)
        });
        let known: HashSet<&str> = attrs
            .iter()
            .map(|(_, a)| a.as_str())
            .chain(["name", "visibility"])
            .chain(deps_in.iter().copied())
            .collect();
        Target {
            label: Label { name: r.name.into(), ..here.clone() },
            call: r.call.into(),
            kind: rule.as_ref().map_or(Kind::Other, |(_, r)| r.kind),
            sources,
            deps: deps.collect(),
            visibility: r.has("visibility").then(|| r.values("visibility").strings),
            attrs: r
                .attr_names()
                .filter(|a| !known.contains(a))
                .map(|a| (a.to_string(), r.values(a).strings))
                .filter(|(_, v)| !v.is_empty())
                .collect(),
            line: r.line(),
            rule,
        }
    }

    fn category_among<'a>(
        &self,
        rule: Option<&(usize, Rule)>,
        names: impl Iterator<Item = &'a str> + Clone,
        path: &str,
    ) -> String {
        let by_ext = rule.and_then(|(t, _)| {
            let t = &self.templates.all[*t];
            names.clone().find(|n| t.category(n).is_some_and(|c| has_ext(c, path)))
        });
        by_ext.or_else(|| names.clone().next()).unwrap_or_default().to_string()
    }

    /// C and C++ both build with `cxx_library`. The files settle which it is.
    fn pick_rule(&self, r: &Call) -> Option<(usize, Rule)> {
        let score = |t: &Template, rule: &Rule| {
            let mut n = 0;
            for (cat, attr) in &rule.files {
                let v = r.values(attr);
                let globs = v.globs.iter().flat_map(|g| &g.include);
                let paths = v.strings.iter().chain(v.mapped.iter().map(|(_, p)| p)).chain(globs);
                if let Some((first, c)) = t.category(cat).and_then(|c| Some((c.exts.first()?, c))) {
                    // The main extension counts double, which settles `.h`.
                    n += paths
                        .filter(|p| has_ext(c, p))
                        .map(|p| if p.ends_with(&format!(".{first}")) { 2 } else { 1 })
                        .sum::<i32>();
                }
            }
            n
        };
        let mut best: Option<(i32, usize, &Rule)> = None;
        for (t, rule) in self.templates.rules(r.call, self.engine) {
            let s = score(t, rule);
            if best.is_none_or(|(b, ..)| s > b) {
                let i = self.templates.all.iter().position(|x| std::ptr::eq(x, t))?;
                best = Some((s, i, rule));
            }
        }
        best.map(|(_, i, r)| (i, r.clone()))
    }

    pub fn template(&self, t: &Target) -> Option<&Template> {
        t.rule.as_ref().map(|(i, _)| &self.templates.all[*i])
    }

    pub fn targets(&self) -> impl Iterator<Item = (&Project, &Target)> {
        self.projects.iter().flat_map(|p| p.targets.iter().map(move |t| (p, t)))
    }

    pub fn target(&self, label: &Label) -> Option<(&Project, &Target)> {
        self.targets().find(|(_, t)| t.label == *label)
    }

    /// Finds a target from what a person typed: a label, a folder, a project
    /// name or a target name. `cwd` is where they typed it.
    pub fn find(&self, text: &str, cwd: &Path) -> Result<(&Project, &Target), String> {
        let cwd = dirs::real(cwd).unwrap_or_else(|_| cwd.to_path_buf());
        if text.contains("//") || text.starts_with(':') {
            let package = cwd.strip_prefix(&self.root).map(slashed).unwrap_or_default();
            let (cell, package) = self.cell_and_package(&package);
            let here = Label { cell, package, name: String::new() };
            let label = self.normal(Label::parse(text, &here));
            return self.target(&label).ok_or_else(|| {
                let near: Vec<_> = self
                    .targets()
                    .filter(|(_, t)| t.label.package == label.package || t.label.name == label.name)
                    .map(|(_, t)| t.label.to_string())
                    .collect();
                match near.is_empty() {
                    true => format!("no target {label}"),
                    false => format!("no target {label}. Did you mean {}?", near.join(" or ")),
                }
            });
        }
        let path = dirs::real(&cwd.join(text)).ok();
        let as_dir = path.and_then(|p| p.strip_prefix(&self.root).ok().map(slashed));
        let by_dir = |p: &&Project| Some(&p.dir) == as_dir.as_ref();
        if let Some(p) = self.projects.iter().find(by_dir).filter(|p| !p.targets.is_empty()) {
            return Ok((p, main_target(p)));
        }
        let hits: Vec<_> = self.targets().filter(|(_, t)| t.label.name == text).collect();
        match &hits[..] {
            [one] => Ok(*one),
            [] => match self.projects.iter().find(|p| p.name() == text && !p.targets.is_empty()) {
                Some(p) => Ok((p, main_target(p))),
                None => Err(format!("no project or target called \"{text}\"")),
            },
            many => {
                let all: Vec<_> = many.iter().map(|(_, t)| t.label.to_string()).collect();
                Err(format!("\"{text}\" could be {}", all.join(" or ")))
            }
        }
    }

    /// The package a path is in: the closest folder above it with a build file.
    pub fn project_of(&self, path: &Path) -> Option<&Project> {
        let rel = path.strip_prefix(&self.root).ok()?;
        rel.ancestors().skip(1).find_map(|d| self.projects.iter().find(|p| p.dir == slashed(d)))
    }

    /// Everything built from `path`.
    pub fn owners(&self, path: &Path) -> Vec<(&Project, &Target)> {
        let Some(p) = self.project_of(path) else { return vec![] };
        let Some(rel) = self.in_project(p, path) else { return vec![] };
        p.targets
            .iter()
            .filter(|t| t.sources.iter().any(|s| s.path == rel))
            .map(|t| (p, t))
            .collect()
    }

    pub fn in_project(&self, p: &Project, path: &Path) -> Option<String> {
        path.strip_prefix(self.root.join(&p.dir)).ok().map(slashed)
    }

    /// The language of a file. The project it is in breaks ties: `.h` is C++ in
    /// a C++ project.
    pub fn language(&self, path: &Path) -> Option<&Language> {
        if let Some(l) = self.templates.choice(path) {
            return Some(l);
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        self.owners(path)
            .iter()
            .filter_map(|(_, t)| self.template(t))
            .flat_map(|t| &t.languages)
            .find(|l| l.exts.iter().any(|e| e == ext))
            .or_else(|| self.templates.language(path))
    }

    /// Everything that depends on `label` directly.
    pub fn dependents(&self, label: &Label) -> Vec<&Target> {
        let hits = self.targets().filter(|(_, t)| t.deps.iter().any(|d| d.label == *label));
        hits.map(|(_, t)| t).collect()
    }

    /// `label` and everything it needs, nearest first.
    pub fn closure(&self, label: &Label) -> Vec<Label> {
        let index: HashMap<&Label, &Target> = self.targets().map(|(_, t)| (&t.label, t)).collect();
        let mut seen = BTreeSet::from([label.clone()]);
        let mut out = vec![label.clone()];
        let mut i = 0;
        while i < out.len() {
            if let Some(t) = index.get(&out[i]) {
                for d in &t.deps {
                    if seen.insert(d.label.clone()) {
                        out.push(d.label.clone());
                    }
                }
            }
            i += 1;
        }
        out
    }

    /// What `label` can use: its dependencies, and what those pass on.
    pub fn reach(&self, label: &Label) -> Vec<Label> {
        let index: HashMap<&Label, &Target> = self.targets().map(|(_, t)| (&t.label, t)).collect();
        reach(&index, label)
    }

    /// The chain of dependencies leading from one target to another.
    pub fn dep_path(&self, from: &Label, to: &Label) -> Option<Vec<Label>> {
        let index: HashMap<&Label, &Target> = self.targets().map(|(_, t)| (&t.label, t)).collect();
        let mut came_from: HashMap<Label, Label> = HashMap::new();
        let mut queue = vec![from.clone()];
        let mut i = 0;
        while i < queue.len() {
            let at = queue[i].clone();
            i += 1;
            if at == *to {
                let mut path = vec![at];
                while let Some(prev) = came_from.get(&path[path.len() - 1]) {
                    path.push(prev.clone());
                }
                path.reverse();
                return Some(path);
            }
            for d in index.get(&at).map_or(&[][..], |t| &t.deps) {
                if d.label != *from && !came_from.contains_key(&d.label) {
                    came_from.insert(d.label.clone(), at.clone());
                    queue.push(d.label.clone());
                }
            }
        }
        None
    }
}

/// The attributes of a rule that list dependencies.
pub(crate) fn deps_in(rule: Option<&Rule>) -> Vec<&str> {
    rule.map_or(vec!["deps"], |r| r.deps_in().collect())
}

/// See [`Workspace::reach`].
pub(crate) fn reach(index: &HashMap<&Label, &Target>, label: &Label) -> Vec<Label> {
    let mut out = vec![label.clone()];
    let mut i = 0;
    while i < out.len() {
        let deps = index.get(&out[i]).into_iter().flat_map(|t| {
            let on = t.rule.as_ref().map_or(&[][..], |(_, r)| &r.passes_on);
            t.deps.iter().filter(move |d| i == 0 || on.contains(&d.attr))
        });
        let new: Vec<Label> = deps.map(|d| d.label.clone()).collect();
        for l in new {
            if !out.contains(&l) {
                out.push(l);
            }
        }
        i += 1;
    }
    out
}

/// When a folder stands for a target: the one named after it, else a library or
/// program before a test.
pub fn main_target(p: &Project) -> &Target {
    let rank = |t: &&Target| match t.kind {
        _ if t.label.name == p.name() => 0,
        Kind::Library => 1,
        Kind::Binary => 2,
        Kind::Test => 3,
        Kind::Other => 4,
    };
    p.targets.iter().min_by_key(rank).expect("caller checked for targets")
}

pub fn has_ext(c: &Category, path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| c.exts.iter().any(|e| e == ext))
}

pub fn join(a: &str, b: &str) -> String {
    if a.is_empty() { b.to_string() } else { format!("{a}/{b}") }
}

fn subdirs(dir: &Path) -> Vec<(String, PathBuf)> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    // `file_type` does not follow links, so a link cannot send us in circles.
    entries
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect()
}

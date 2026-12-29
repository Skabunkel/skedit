//! The things people do to projects: add a file, add a dependency, rename.
//!
//! Each one works out a [`Plan`] first and touches nothing. Applying a plan
//! either does all of it or puts everything back.

use crate::cargo;
use crate::dirs;
use crate::engine::Engine;
use crate::glob;
use crate::manifest;
use crate::starlark::BuildFile;
use crate::template::{Category, Kind, Module, Templates, fill, ident};
use crate::workspace::{Label, Project, Target, Workspace, deps_in, has_ext, join, slashed};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::{fs, io};

type Res<T> = Result<T, String>;

#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub moves: Vec<(PathBuf, PathBuf)>,
    /// New contents, by path. The file may or may not exist yet.
    pub writes: BTreeMap<PathBuf, String>,
    /// Files copied as they are, because they are not text.
    pub copies: Vec<(PathBuf, PathBuf)>,
    pub deletes: Vec<PathBuf>,
    /// What this does, in words.
    pub notes: Vec<String>,
    /// A good file to look at afterwards.
    pub open: Option<PathBuf>,
}

/// Replaces a file in one step, so a crash never leaves half of it.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // Write through links instead of replacing them.
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = dir.join(format!(".{name}.skedit-{}", std::process::id()));
    let result = fs::write(&tmp, bytes)
        .and_then(|()| match fs::metadata(&path) {
            Ok(m) => fs::set_permissions(&tmp, m.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|()| fs::rename(&tmp, &path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

impl Plan {
    /// Files whose contents this plan reads and changes.
    pub fn touches(&self) -> impl Iterator<Item = &PathBuf> {
        self.writes.keys().chain(self.moves.iter().map(|(a, _)| a)).chain(&self.deletes)
    }

    pub fn apply(&self) -> Res<()> {
        let mut undo: Vec<Box<dyn FnOnce() -> io::Result<()>>> = Vec::new();
        let result = self.run(&mut undo);
        if let Err(e) = result {
            let failed = undo.into_iter().rev().filter_map(|u| u().err()).count();
            return Err(match failed {
                0 => format!("{e}. Nothing was changed."),
                n => format!("{e}. {n} changes could not be undone, check your version control."),
            });
        }
        Ok(())
    }

    fn run(&self, undo: &mut Vec<Box<dyn FnOnce() -> io::Result<()>>>) -> Res<()> {
        for (from, to) in &self.moves {
            if to.exists() {
                return Err(format!("{} already exists", to.display()));
            }
            let act = || {
                fs::create_dir_all(to.parent().unwrap_or(to))?;
                fs::rename(from, to)
            };
            act().map_err(|e| format!("could not move {}: {e}", from.display()))?;
            let (from, to) = (from.clone(), to.clone());
            undo.push(Box::new(move || fs::rename(to, from)));
        }
        for (from, to) in &self.copies {
            let act = || {
                fs::create_dir_all(to.parent().unwrap_or(to))?;
                fs::copy(from, to)
            };
            act().map_err(|e| format!("could not write {}: {e}", to.display()))?;
            let to = to.clone();
            undo.push(Box::new(move || fs::remove_file(to)));
        }
        for (path, text) in &self.writes {
            let before = fs::read(path).ok();
            write_atomic(path, text.as_bytes())
                .map_err(|e| format!("could not write {}: {e}", path.display()))?;
            let path = path.clone();
            undo.push(Box::new(move || match before {
                Some(b) => write_atomic(&path, &b),
                None => fs::remove_file(&path),
            }));
        }
        // Deleting comes last, because it is the one thing we cannot take back.
        for path in &self.deletes {
            let gone = if path.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) };
            gone.map_err(|e| format!("could not delete {}: {e}", path.display()))?;
        }
        Ok(())
    }
}

/// Makes `path` absolute and clean, even when it does not exist yet.
pub fn resolve(cwd: &Path, path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for c in cwd.join(path).components() {
        match c {
            Component::ParentDir => {
                clean.pop();
            }
            Component::CurDir => {}
            c => clean.push(c),
        }
    }
    for a in clean.ancestors() {
        if let Ok(real) = dirs::real(a) {
            let rest = clean.strip_prefix(a).unwrap_or(Path::new(""));
            return if rest.as_os_str().is_empty() { real } else { real.join(rest) };
        }
    }
    clean
}

/// Collects edits. Several edits to one file build on each other.
struct Draft<'a> {
    ws: &'a Workspace,
    plan: Plan,
}

fn split(rel: &str) -> (&str, &str) {
    rel.rsplit_once('/').unwrap_or(("", rel))
}

fn stem(file: &str) -> &str {
    file.rsplit_once('.').map_or(file, |(s, _)| s)
}

impl<'a> Draft<'a> {
    fn new(ws: &'a Workspace) -> Self {
        Draft { ws, plan: Plan::default() }
    }

    fn note(&mut self, text: impl Into<String>) {
        self.plan.notes.push(text.into());
    }

    fn show(&self, path: &Path) -> String {
        self.ws.relative(path)
    }

    fn read(&self, path: &Path) -> Res<String> {
        match self.plan.writes.get(path) {
            Some(t) => Ok(t.clone()),
            None => fs::read_to_string(path)
                .map_err(|e| format!("could not read {}: {e}", self.show(path))),
        }
    }

    fn exists(&self, path: &Path) -> bool {
        self.plan.writes.contains_key(path) || path.exists()
    }

    fn edit_build<T>(
        &mut self,
        path: &Path,
        f: impl FnOnce(&mut BuildFile) -> Result<T, crate::starlark::SyntaxError>,
    ) -> Res<T> {
        let fail = |e| format!("{}:{e}", self.show(path));
        let mut file = BuildFile::parse(self.read(path)?).map_err(fail)?;
        let before = file.text().to_string();
        let out = f(&mut file).map_err(fail)?;
        if file.text() != before {
            let project = self.ws.projects.iter().find(|p| p.build_file == path);
            if let Some(from) = project.and_then(|p| self.ws.packages_in(p)) {
                let by = from.sync.first().map_or(from.name.as_str(), String::as_str);
                return Err(format!("{} is written by {by}, not by hand", self.show(path)));
            }
            self.plan.writes.insert(path.to_path_buf(), file.text().to_string());
        }
        Ok(out)
    }

    fn cargo(&self) -> bool {
        self.ws.engine == Engine::Cargo
    }

    /// Changes a file as text. `f` returns `None` when there is nothing to do.
    fn edit_text(&mut self, path: &Path, f: impl FnOnce(&str) -> Option<String>) -> Res<bool> {
        let new = f(&self.read(path)?);
        let changed = new.is_some();
        self.plan.writes.extend(new.map(|n| (path.to_path_buf(), n)));
        Ok(changed)
    }

    /// The manifest that says who is in a Cargo workspace.
    fn top(&self) -> PathBuf {
        self.ws.root.join(cargo::MANIFEST)
    }

    /// Puts `rel` in the target's build rule, unless a glob already covers it.
    fn list_file(&mut self, p: &Project, t: &Target, attr: &str, rel: &str) -> Res<()> {
        if self.cargo() {
            return Ok(());
        }
        let name = &t.label.name;
        let how = self.edit_build(&p.build_file, |f| {
            let found = f.rule(name).map(|r| r.values(attr)).unwrap_or_default();
            if found.strings.iter().chain(found.mapped.iter().map(|(_, v)| v)).any(|s| s == rel) {
                return Ok("was already listed in");
            }
            let covers = |pats: &[String]| pats.iter().any(|g| glob::matches(g, rel));
            if found.globs.iter().any(|g| covers(&g.include) && !covers(&g.exclude)) {
                return Ok("is already matched by a glob in");
            }
            f.include_in_globs(name, attr, rel)?;
            let found = f.rule(name).map(|r| r.values(attr)).unwrap_or_default();
            if found.globs.iter().any(|g| covers(&g.include) && !covers(&g.exclude)) {
                return Ok("is no longer excluded in");
            }
            f.add_to_list(name, attr, rel)?;
            Ok("added to")
        })?;
        let line = format!("{rel} {how} {attr} of {}", t.label);
        self.note(line);
        Ok(())
    }

    /// Finds the file that must mention `rel`, and the name it goes by there.
    fn module_parent(
        &self,
        p: &Project,
        t: &Target,
        m: &Module,
        rel: &str,
    ) -> Option<(PathBuf, String)> {
        let (mut dir, file) = split(rel);
        let mut name = stem(file);
        if file == m.index {
            (dir, name) = split(dir);
        } else if m.parents.iter().any(|p| p.strip_prefix("{{dir}}/") == Some(file)) {
            // `main.rs` and `lib.rs` are roots. Nobody declares those.
            return None;
        }
        let attrs = t.attrs.iter().filter(|(_, v)| v.len() == 1);
        let mut vars: Vec<(&str, &str)> = attrs.map(|(k, v)| (k.as_str(), v[0].as_str())).collect();
        vars.push(("dir", dir));
        for pattern in &m.parents {
            let parent = fill(pattern, &vars);
            let parent = parent.trim_start_matches('/');
            // Only a neighbour, or `net.rs` for files in `net/`, can declare it.
            let near = split(parent).0 == dir || (stem(parent) == dir && !dir.is_empty());
            if parent == rel && pattern.starts_with("{{") && !pattern.starts_with("{{dir}}") {
                return None;
            }
            let path = self.ws.root.join(&p.dir).join(parent);
            if near && !parent.contains("{{") && parent != rel && self.exists(&path) {
                return Some((path, name.to_string()));
            }
        }
        None
    }

    fn declare(&mut self, p: &Project, t: &Target, m: &Module, rel: &str, line: &str) -> Res<()> {
        if self.cargo() && cargo::stands_alone(rel) {
            self.note(format!("Cargo finds {rel} by itself, as a target of its own"));
            return Ok(());
        }
        let is_root = m.parents.iter().any(|p| p.strip_prefix("{{dir}}/") == Some(split(rel).1));
        let Some((parent, name)) = self.module_parent(p, t, m, rel) else {
            if !is_root && t.attrs.get("crate_root").is_none_or(|r| r != &[rel]) {
                let line = fill(line, &[("stem", stem(split(rel).1))]);
                self.note(format!(
                    "Found no file to put `{line}` in. {rel} is unused until you do."
                ));
            }
            return Ok(());
        };
        let text = self.read(&parent)?;
        if let Some(new) = add_line(&text, m, line, &name) {
            self.note(format!(
                "{} now says `{}`",
                self.show(&parent),
                fill(line, &[("stem", &name)])
            ));
            self.plan.writes.insert(parent, new);
        }
        Ok(())
    }

    /// Takes the declaration of `rel` out of its parent. Returns how it was spelled.
    fn undeclare(&mut self, p: &Project, t: &Target, m: &Module, rel: &str) -> Res<Option<String>> {
        let Some((parent, name)) = self.module_parent(p, t, m, rel) else { return Ok(None) };
        let Ok(text) = self.read(&parent) else { return Ok(None) };
        let Some((new, spelling)) = remove_line(&text, m, &name) else { return Ok(None) };
        let gone = fill(&spelling, &[("stem", &name)]);
        self.note(format!("{} no longer says `{gone}`", self.show(&parent)));
        self.plan.writes.insert(parent, new);
        Ok(Some(spelling))
    }

    fn add_dep(&mut self, from: &NewDep, to: &Label) -> Res<()> {
        let (tp, tt) = self.ws.target(to).ok_or_else(|| format!("no target {to}"))?;
        if from.label == *to {
            return Err(format!("{to} cannot depend on itself"));
        }
        if !from.accepts.contains(&tt.kind) {
            return Err(format!("{to} is a {}. Other targets cannot use it", tt.kind.name()));
        }
        if let Some(path) = self.ws.dep_path(to, &from.label) {
            let path: Vec<_> = path.iter().map(Label::to_string).collect();
            return Err(format!(
                "that would go in a circle: {} already needs {} ({})",
                to,
                from.label,
                path.join(" -> ")
            ));
        }
        let text = to.from_package(&from.label);
        self.edit_build(&from.build_file, |f| f.add_to_list(&from.label.name, &from.attr, &text))?;
        self.note(format!("{} now depends on {to}", from.label));

        // A dependency nobody lets you see is no use. Open the door just enough.
        let same_package = from.label.package == to.package && from.label.cell == to.cell;
        let (engine, package) = (self.ws.engine, &from.label.package);
        let inherited = self.package_visibility(&tp.dir);
        let current = tt.visibility.clone().unwrap_or_else(|| inherited.clone());
        if !same_package && !current.iter().any(|v| engine.lets_in(v, package)) {
            let entry = match from.label.cell == to.cell {
                true => engine.visible_to(package),
                false => format!("{}{}", from.label.cell, engine.visible_to(package)),
            };
            self.edit_build(&tp.build_file, |f| {
                if tt.visibility.is_none() {
                    // Setting the attribute hides the inherited value, so keep that.
                    for v in &inherited {
                        f.add_to_list(&to.name, "visibility", v)?;
                    }
                }
                f.add_to_list(&to.name, "visibility", &entry)
            })?;
            self.note(format!("{to} is now visible to {entry}"));
        }
        Ok(())
    }

    /// The same for a package in a Cargo workspace. `dir` is where it is.
    fn add_crate(
        &mut self,
        from: &Label,
        dir: &str,
        file: &Path,
        table: &str,
        to: &Label,
    ) -> Res<()> {
        let (tp, tt) = self.ws.target(to).ok_or_else(|| format!("no target {to}"))?;
        if tt.kind != Kind::Library {
            return Err(format!("{to} is a {}. Other targets cannot use it", tt.kind.name()));
        }
        if tp.dir == dir {
            return Err(format!("{to} is the library {from} comes with"));
        }
        // Tests may go in circles, because nobody needs those.
        if table == "dependencies" && self.ws.dep_path(to, from).is_some() {
            return Err(format!("that would go in a circle: {to} already needs {from}"));
        }
        let top = self.read(&self.top())?;
        let line = cargo::dependency(self.ws, &top, tt, dir, &tp.dir);
        self.edit_text(file, |t| Some(manifest::add(t, table, &line)))?;
        self.note(format!("{from} now depends on {to}"));
        Ok(())
    }

    /// buck2 packages inherit visibility from the closest `PACKAGE` file.
    fn package_visibility(&self, dir: &str) -> Vec<String> {
        if self.ws.engine != Engine::Buck2 {
            return vec![];
        }
        let dir = self.ws.root.join(dir);
        let above = dir.ancestors().take_while(|d| d.starts_with(&self.ws.root));
        for d in above {
            let Ok(text) = fs::read_to_string(d.join("PACKAGE")) else { continue };
            // `package()` has no name; give it one so it reads like any rule.
            let text = text.replacen("package(", "package(name = \"p\", ", 1);
            if let Ok(f) = BuildFile::parse(text)
                && let Some(r) = f.rule("p").filter(|r| r.has("visibility"))
            {
                return r.values("visibility").strings;
            }
        }
        vec![]
    }

    fn finish(self) -> Plan {
        self.plan
    }
}

struct NewDep {
    label: Label,
    build_file: PathBuf,
    attr: String,
    accepts: Vec<Kind>,
}

fn spellings(m: &Module) -> impl Iterator<Item = &String> {
    std::iter::once(&m.line).chain(&m.also)
}

/// Returns the text with the declaration added, or `None` if it is there already.
fn add_line(text: &str, m: &Module, line: &str, name: &str) -> Option<String> {
    let vars = [("stem", name)];
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    if lines.iter().any(|l| spellings(m).any(|s| fill(s, &vars) == l.trim())) {
        return None;
    }
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let new = format!("{}{nl}", fill(line, &vars));
    let is_decl = |l: &str| {
        spellings(m).any(|s| {
            let (before, after) = s.split_once("{{stem}}").unwrap_or((s, ""));
            let l = l.trim_end();
            l.len() > before.len() + after.len() && l.starts_with(before) && l.ends_with(after)
        })
    };
    let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    if let Some(last) = out.last_mut().filter(|l| !l.ends_with('\n')) {
        last.push_str(nl);
    }
    if let Some(i) = lines.iter().rposition(|l| is_decl(l)) {
        out.insert(i + 1, new);
        return Some(out.concat());
    }
    // First one in this file: below the header, with a blank line around it.
    let is_header = |l: &str| m.header.iter().any(|h| l.trim_start().starts_with(h.as_str()));
    let end = lines
        .iter()
        .take_while(|l| is_header(l) || l.trim().is_empty())
        .collect::<Vec<_>>()
        .iter()
        .rposition(|l| is_header(l))
        .map_or(0, |i| i + 1);
    let mut block = new;
    if end > 0 {
        block.insert_str(0, nl);
    }
    if out.get(end).is_some_and(|l| !l.trim().is_empty()) {
        block.push_str(nl);
    }
    out.insert(end, block);
    Some(out.concat())
}

fn remove_line(text: &str, m: &Module, name: &str) -> Option<(String, String)> {
    let vars = [("stem", name)];
    let mut lines: Vec<&str> = text.split_inclusive('\n').collect();
    let (at, spelling) = lines.iter().enumerate().find_map(|(i, l)| {
        let s = spellings(m).find(|s| fill(s, &vars) == l.trim())?;
        Some((i, s.clone()))
    })?;
    let glued = |l: &str| m.above.iter().any(|a| l.trim_start().starts_with(a.as_str()));
    let first = (0..at).rev().take_while(|&i| glued(lines[i])).last().unwrap_or(at);
    lines.drain(first..=at);
    // Do not leave two blank lines, or one at the very top.
    let blank = |i: usize| lines.get(i).is_some_and(|l| l.trim().is_empty());
    if blank(first) && (first == 0 || blank(first - 1)) {
        lines.remove(first);
    }
    Some((lines.concat(), spelling))
}

fn swap_line(text: &str, m: &Module, old: &str, new: &str) -> Option<String> {
    let mut hit = false;
    let lines = text.split_inclusive('\n').map(|l| {
        let (was, now) =
            (|s: &String| fill(s, &[("stem", old)]), |s: &String| fill(s, &[("stem", new)]));
        match spellings(m).find(|s| was(s) == l.trim()) {
            Some(s) => {
                hit = true;
                l.replacen(&was(s), &now(s), 1)
            }
            None => l.to_string(),
        }
    });
    let out: String = lines.collect();
    hit.then_some(out)
}

fn need<'a>(ws: &'a Workspace, label: &Label) -> Res<(&'a Project, &'a Target)> {
    ws.target(label).ok_or_else(|| format!("no target {label}"))
}

/// The categories a target accepts, with where new files of each would go.
pub fn categories<'a>(ws: &'a Workspace, t: &'a Target) -> Vec<(&'a Category, String)> {
    let (Some(template), Some((_, rule))) = (ws.template(t), &t.rule) else { return vec![] };
    let of = |name: &String| {
        let c = template.category(name)?;
        let dir = rule.dirs.iter().find(|(c, _)| c == name).map_or(&c.dir, |(_, d)| d);
        Some((c, fill(dir, &[("name", &t.label.name), ("ident", &ident(&t.label.name))])))
    };
    rule.files.iter().filter_map(|(c, _)| of(c)).collect()
}

/// The target a file most likely belongs to, going by its folder and extension.
pub fn best_target<'a>(ws: &'a Workspace, path: &Path) -> Option<&'a Target> {
    let p = ws.project_of(path)?;
    let rel = ws.in_project(p, path)?;
    let dir = split(&rel).0;
    let score = |t: &Target| {
        let fits: Vec<_> =
            categories(ws, t).into_iter().filter(|(c, _)| has_ext(c, &rel)).collect();
        if fits.is_empty() {
            return 0;
        }
        let at_home = fits.iter().any(|(_, d)| dir == d || dir.starts_with(&format!("{d}/")));
        let neighbours = t.sources.iter().any(|s| split(&s.path).0 == dir);
        1 + 2 * i32::from(at_home) + 4 * i32::from(neighbours)
    };
    // On a tie the first one wins, so start with the project's main target. With
    // Cargo a program is often just the front of the library beside it.
    let library = || p.targets.iter().find(|t| t.kind == Kind::Library);
    let main = p.targets.first().map(|_| crate::workspace::main_target(p));
    let main = if ws.engine == Engine::Cargo { library().or(main) } else { main };
    let mut best: Option<(i32, &Target)> = None;
    for t in main.into_iter().chain(&p.targets) {
        let s = score(t);
        if s > 0 && best.is_none_or(|(b, _)| s > b) {
            best = Some((s, t));
        }
    }
    best.map(|(_, t)| t)
}

/// Adds a file to a target, creating it if it is not there yet.
pub fn add_file(ws: &Workspace, to: &Label, path: &Path, category: Option<&str>) -> Res<Plan> {
    let (p, t) = need(ws, to)?;
    let mut d = Draft::new(ws);
    let Some((_, rule)) = &t.rule else {
        return Err(format!(
            "no template knows `{}`, so skedit cannot tell where files go",
            t.call
        ));
    };
    let options = categories(ws, t);
    let mut path = path.to_path_buf();
    let base = ws.root.join(&p.dir);
    let outside = || format!("{} is outside project {}", d.show(&path), p.name());
    let mut rel = ws.in_project(p, &path).filter(|r| !r.is_empty()).ok_or_else(outside)?;

    let cat = match category {
        Some(name) => {
            let hit = options.iter().find(|(c, _)| c.name == name);
            hit.map(|(c, _)| *c).ok_or_else(|| {
                let all: Vec<_> = options.iter().map(|(c, _)| c.name.as_str()).collect();
                format!("{to} takes no \"{name}\" files. It takes: {}", all.join(", "))
            })?
        }
        None => {
            let fits = || options.iter().filter(|(c, _)| has_ext(c, &rel));
            let in_place = fits().find(|(_, dir)| rel.starts_with(&format!("{dir}/")));
            in_place.or_else(|| fits().next()).map(|(c, _)| *c).ok_or_else(|| {
                let exts: Vec<_> = options.iter().flat_map(|(c, _)| &c.exts).collect();
                let exts: Vec<_> = exts.iter().map(|e| format!(".{e}")).collect();
                format!("{to} does not take {rel}. It takes: {}", exts.join(", "))
            })?
        }
    };
    if !split(&rel).1.contains('.')
        && !path.exists()
        && let Some(ext) = cat.exts.first()
    {
        rel = format!("{rel}.{ext}");
        path = base.join(&rel);
    }
    if path.is_dir() {
        return Err(format!("{rel} is a folder"));
    }
    if let Some(inner) = ws.project_of(&path).filter(|q| q.dir != p.dir) {
        return Err(format!(
            "{rel} is inside project {}, which has its own build file. Add it there",
            inner.dir
        ));
    }
    if ws.is_build_file(&path) {
        return Err(format!("{rel} is a build file"));
    }
    if t.sources.iter().any(|s| s.path == rel && !s.missing) {
        return Err(format!("{rel} is already part of {to}"));
    }

    if !path.exists() {
        let (name, id) = (&t.label.name, ident(&t.label.name));
        let file_stem = stem(split(&rel).1);
        let upper = (id.to_uppercase(), ident(file_stem).to_uppercase());
        let vars = [
            ("name", name.as_str()),
            ("ident", &id),
            ("IDENT", &upper.0),
            ("stem", file_stem),
            ("STEM", &upper.1),
            ("file", split(&rel).1),
            ("dir", split(&rel).0),
        ];
        let text = match (&cat.starter, ws.template(t)) {
            (Some(s), Some(tpl)) => {
                let from = tpl.dir.join(s);
                let raw = fs::read_to_string(&from);
                fill(&raw.map_err(|e| format!("template file {}: {e}", from.display()))?, &vars)
            }
            _ if d.cargo() && ["src/bin/", "examples/"].iter().any(|f| rel.starts_with(f)) => {
                "fn main() {}\n".into()
            }
            _ => String::new(),
        };
        d.note(format!("Created {}", d.show(&path)));
        d.plan.writes.insert(path.clone(), text);
    }
    let attr = rule.files.iter().find(|(c, _)| *c == cat.name).map_or("srcs", |(_, a)| a);
    d.list_file(p, t, attr, &rel)?;
    if let Some(m) = &cat.module {
        d.declare(p, t, m, &rel, &m.line)?;
    }
    d.plan.open = Some(path);
    Ok(d.finish())
}

/// The module settings that apply to one of a target's sources.
fn module_of<'a>(ws: &'a Workspace, t: &'a Target, rel: &str) -> Option<&'a Module> {
    let s = t.sources.iter().find(|s| s.path == rel)?;
    ws.template(t)?.category(&s.category)?.module.as_ref()
}

/// Takes a file or folder out of the build. With `delete`, off the disk too.
/// `only` limits it to one target.
pub fn remove(ws: &Workspace, path: &Path, only: Option<&Label>, delete: bool) -> Res<Plan> {
    let mut d = Draft::new(ws);
    let inside: Vec<&Project> = match path.is_dir() {
        true => ws.projects.iter().filter(|p| ws.root.join(&p.dir).starts_with(path)).collect(),
        false => vec![],
    };
    if path == ws.root {
        return Err("that is the whole workspace".into());
    }
    if ws.is_build_file(path)
        && let Some(p) = ws.projects.iter().find(|p| p.build_file == path)
        && !p.targets.is_empty()
    {
        return Err(format!(
            "{} defines {} targets. Remove those first",
            d.show(path),
            p.targets.len()
        ));
    }
    let going = |l: &Label| inside.iter().any(|p| p.targets.iter().any(|t| t.label == *l));
    for t in inside.iter().flat_map(|p| &p.targets) {
        let users = ws.dependents(&t.label);
        if let Some(user) = users.iter().find(|u| !going(&u.label)) {
            return Err(format!("{} still depends on {}. Remove that first", user.label, t.label));
        }
    }

    let mut hits = 0;
    if inside.is_empty()
        && let Some(p) = ws.project_of(path)
    {
        let rel = ws.in_project(p, path).unwrap_or_default();
        let below = format!("{rel}/");
        for t in p.targets.iter().filter(|t| only.is_none_or(|o| t.label == *o)) {
            let gone: Vec<_> =
                t.sources.iter().filter(|s| s.path == rel || s.path.starts_with(&below)).collect();
            for s in &gone {
                hits += 1;
                let name = &t.label.name;
                if !d.cargo() {
                    d.edit_build(&p.build_file, |f| match s.globbed {
                        // Once deleted, a glob stops matching by itself.
                        true if delete => Ok(0),
                        true => f.exclude_from_globs(name, &s.attr, &s.path),
                        false => f.remove_from_list(name, &s.attr, &|v| {
                            v.trim_start_matches("./") == s.path
                        }),
                    })?;
                } else if !delete && cargo::stands_alone(&s.path) {
                    return Err(format!(
                        "Cargo builds {} because of where it is. Move it, or delete it",
                        s.path
                    ));
                }
                d.note(format!("{} removed from {}", s.path, t.label));
                let kept = |o: &Target| {
                    o.label != t.label
                        && only.is_some()
                        && o.sources.iter().any(|x| x.path == s.path)
                };
                if let Some(m) = module_of(ws, t, &s.path).filter(|_| !p.targets.iter().any(kept)) {
                    d.undeclare(p, t, m, &s.path)?;
                }
            }
        }
    }
    if delete && d.cargo() {
        for p in &inside {
            d.edit_text(&d.top(), |t| cargo::delist(t, &p.dir))?;
        }
    }
    if delete {
        d.plan.writes.retain(|w, _| !w.starts_with(path));
        d.plan.deletes.push(path.to_path_buf());
        d.note(format!("Deleted {}", d.show(path)));
    } else if hits == 0 {
        return Err(format!("{} is not part of any target", d.show(path)));
    }
    Ok(d.finish())
}

/// Moves a file or folder, and fixes every build file that mentions it.
pub fn rename(ws: &Workspace, from: &Path, to: &Path) -> Res<Plan> {
    let mut d = Draft::new(ws);
    if !from.exists() {
        return Err(format!("{} does not exist", d.show(from)));
    }
    if to.exists() {
        return Err(format!("{} already exists", d.show(to)));
    }
    if to.starts_with(from) || !to.starts_with(&ws.root) {
        return Err(format!("cannot move {} to {}", d.show(from), d.show(to)));
    }
    if from == ws.root {
        return Err("that is the whole workspace".into());
    }
    let has_projects = ws.projects.iter().any(|p| ws.root.join(&p.dir).starts_with(from));
    if has_projects {
        rename_packages(&mut d, from, to)?;
    } else if let Some(p) = ws.project_of(from) {
        let old = ws.in_project(p, from).unwrap_or_default();
        let owned = p.targets.iter().any(|t| {
            t.sources.iter().any(|s| s.path == old || s.path.starts_with(&format!("{old}/")))
        });
        let same = ws.project_of(to).is_some_and(|q| q.dir == p.dir);
        if owned && !same {
            return Err(format!(
                "{} belongs to project {}. Remove it there and add it to the other project",
                d.show(from),
                p.name()
            ));
        }
        let new = ws.in_project(p, to).unwrap_or_default();
        rename_sources(&mut d, p, &old, &new)?;
    }
    d.plan.moves.push((from.to_path_buf(), to.to_path_buf()));
    // Anything we edited inside the moved folder must be written to its new home.
    let writes = std::mem::take(&mut d.plan.writes);
    let moved = |w: PathBuf| match w.strip_prefix(from) {
        Ok(rest) if rest.as_os_str().is_empty() => to.to_path_buf(),
        Ok(rest) => to.join(rest),
        Err(_) => w,
    };
    d.plan.writes = writes.into_iter().map(|(w, t)| (moved(w), t)).collect();
    d.note(format!("Moved {} to {}", d.show(from), d.show(to)));
    Ok(d.finish())
}

fn rename_sources(d: &mut Draft, p: &Project, old: &str, new: &str) -> Res<()> {
    let below = format!("{old}/");
    let moved = |s: &str| {
        let s = s.trim_start_matches("./");
        if s == old {
            Some(new.to_string())
        } else {
            s.strip_prefix(&below).map(|rest| format!("{new}/{rest}"))
        }
    };
    for t in &p.targets {
        let name = &t.label.name;
        if d.cargo() {
            // The manifest names files only when they are in unusual places.
            let swap = |text: &str| {
                let new = manifest::swap(text, &|_, v| moved(v).filter(|_| v.ends_with(".rs")));
                (new != text).then_some(new)
            };
            if d.edit_text(&p.build_file, swap)? {
                d.note(format!("{} updated", d.show(&p.build_file)));
            }
        }
        let mut n = 0;
        let mut attrs: Vec<&String> = t.sources.iter().map(|s| &s.attr).collect();
        // Attributes like `crate_root` name files too.
        attrs.extend(
            t.attrs.iter().filter(|(_, v)| v.iter().any(|v| moved(v).is_some())).map(|(k, _)| k),
        );
        attrs.sort();
        attrs.dedup();
        attrs.retain(|_| !d.cargo());
        for attr in attrs {
            let single = t.attrs.get(attr).filter(|v| v.len() == 1).and_then(|v| moved(&v[0]));
            n += d.edit_build(&p.build_file, |f| {
                match (f.rule(name).and_then(|r| r.str(attr)), single) {
                    (Some(_), Some(new)) => f.set_str(name, attr, &new).map(|()| 1),
                    _ => f.replace_in_list(name, attr, &moved),
                }
            })?;
        }
        if n > 0 {
            d.note(format!("{} updated", t.label));
        }
        let hits: Vec<_> = t.sources.iter().filter(|s| moved(&s.path).is_some()).cloned().collect();
        for s in hits {
            let Some(to) = moved(&s.path) else { continue };
            if s.globbed && !d.cargo() {
                let found = d.edit_build(&p.build_file, |f| {
                    Ok(f.rule(name).map(|r| r.values(&s.attr)).unwrap_or_default())
                })?;
                let covered = found.globs.iter().any(|g| {
                    g.include.iter().any(|i| glob::matches(i, &to))
                        && !g.exclude.iter().any(|i| glob::matches(i, &to))
                });
                if !covered {
                    d.edit_build(&p.build_file, |f| f.add_to_list(name, &s.attr, &to))?;
                    d.note(format!("{to} no longer matches the glob, so it is now listed"));
                }
            }
            let Some(m) = module_of(d.ws, t, &s.path) else { continue };
            // Files moving along with their parent keep their declaration.
            let parent = d.module_parent(p, t, m, &s.path);
            let base = d.ws.root.join(&p.dir);
            if parent.as_ref().is_some_and(|(f, _)| f.starts_with(base.join(old))) {
                continue;
            }
            // Same parent, new name: swap it on the spot, keeping what is around it.
            let next = d.module_parent(p, t, m, &to);
            if let (Some((file, old)), Some((same, new))) = (&parent, &next)
                && file == same
            {
                let text = d.read(file)?;
                if let Some(text) = swap_line(&text, m, old, new) {
                    d.note(format!("{} updated", d.show(file)));
                    d.plan.writes.insert(file.clone(), text);
                }
                continue;
            }
            if let Some(spelling) = d.undeclare(p, t, m, &s.path)? {
                d.declare(p, t, m, &to, &spelling)?;
            }
        }
    }
    Ok(())
}

/// In a Cargo workspace, packages find each other by path.
fn move_crates(d: &mut Draft, from: &Path, to: &Path) -> Res<()> {
    let ws = d.ws;
    let (old, new) = (ws.relative(from), ws.relative(to));
    let moved = |dir: &str| match dir.strip_prefix(&old) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{new}{rest}"),
        _ => dir.to_string(),
    };
    let ours = ws.projects.iter().filter(|p| p.packages.is_none());
    let own = ours.map(|p| (p.dir.clone(), p.build_file.clone()));
    let mut all: BTreeMap<String, PathBuf> = own.collect();
    all.insert(String::new(), d.top());
    for (dir, file) in &all {
        let edit = |t: &str| {
            let new = cargo::repoint(t, dir, &moved(dir), &old, &new);
            (new != t).then_some(new)
        };
        if d.edit_text(file, edit)? {
            d.note(format!("{} updated", d.show(file)));
        }
    }
    for dir in all.keys().filter(|dir| moved(dir) != **dir) {
        d.edit_text(&d.top(), |t| cargo::enlist(t, &moved(dir)))?;
    }
    Ok(())
}

fn rename_packages(d: &mut Draft, from: &Path, to: &Path) -> Res<()> {
    if d.cargo() {
        return move_crates(d, from, to);
    }
    let ws = d.ws;
    let inside = |p: &&Project| ws.root.join(&p.dir).starts_with(from);
    // Old package path to new, both as labels write them.
    let mut renames: Vec<(Label, String)> = Vec::new();
    for p in ws.projects.iter().filter(inside) {
        let Ok(rest) = ws.root.join(&p.dir).strip_prefix(from).map(slashed) else { continue };
        let new_dir = ws.relative(to);
        let new = if rest.is_empty() { new_dir } else { format!("{new_dir}/{rest}") };
        let base = p.dir.len() - p.package.len();
        let new = new.get(base..).unwrap_or(&new).to_string();
        renames.push((
            Label { cell: p.cell.clone(), package: p.package.clone(), name: String::new() },
            new,
        ));
    }
    let new_package = |cell: &str, package: &str| {
        renames.iter().find(|(l, _)| l.cell == cell && l.package == package).map(|(_, n)| n)
    };
    for p in &ws.projects {
        for t in &p.targets {
            let here = Label { name: String::new(), ..t.label.clone() };
            let deps = deps_in(t.rule.as_ref().map(|(_, r)| r));
            let fix = |raw: &str| {
                if !raw.contains("//") {
                    return None;
                }
                let dep = t.deps.iter().find(|d| d.raw == raw)?;
                let new = new_package(&dep.label.cell, &dep.label.package)?;
                let l = Label { package: new.clone(), ..dep.label.clone() };
                Some(l.from_package(&here))
            };
            let door = |raw: &str| {
                let (cell, rest) = raw.split_once("//")?;
                let (package, tail) = rest.split_once(':')?;
                let new = new_package(cell, package)?;
                Some(format!("{cell}//{new}:{tail}"))
            };
            let name = &t.label.name;
            let n = d.edit_build(&p.build_file, |f| {
                let mut n = f.replace_in_list(name, "visibility", &door)?;
                for attr in &deps {
                    n += f.replace_in_list(name, attr, &fix)?;
                }
                Ok(n)
            })?;
            if n > 0 {
                d.note(format!("{} updated", t.label));
            }
        }
    }
    Ok(())
}

pub fn add_dep(ws: &Workspace, from: &Label, to: &Label) -> Res<Plan> {
    add_dep_for(ws, from, to, false)
}

/// The same. With `users`, whoever uses `from` gets to use `to` as well.
pub fn add_dep_for(ws: &Workspace, from: &Label, to: &Label, users: bool) -> Res<Plan> {
    let (p, t) = need(ws, from)?;
    if t.deps.iter().any(|x| x.label == *to) {
        return Err(format!("{from} already depends on {to}"));
    }
    let mut d = Draft::new(ws);
    if d.cargo() {
        let (file, table) = (p.build_file.clone(), cargo::table(t));
        d.add_crate(from, &p.dir, &file, table, to)?;
        return Ok(d.finish());
    }
    let rule = t.rule.as_ref().map(|(_, r)| r);
    let from = NewDep {
        label: from.clone(),
        build_file: p.build_file.clone(),
        attr: rule.map_or("deps".into(), |r| {
            r.passes_on.first().filter(|_| users).unwrap_or(&r.deps).clone()
        }),
        accepts: rule.map_or(vec![Kind::Library, Kind::Other], |r| r.deps_on.clone()),
    };
    d.add_dep(&from, to)?;
    Ok(d.finish())
}

pub fn remove_dep(ws: &Workspace, from: &Label, to: &Label) -> Res<Plan> {
    let (p, t) = need(ws, from)?;
    let raws: Vec<&str> =
        t.deps.iter().filter(|x| x.label == *to).map(|x| x.raw.as_str()).collect();
    if raws.is_empty() {
        return Err(format!("{from} does not depend on {to}"));
    }
    let mut d = Draft::new(ws);
    if d.cargo() {
        let name = raws[0];
        if name.is_empty() {
            return Err(format!("{to} is the library {from} comes with"));
        }
        let gone = d.edit_text(&p.build_file, |t| cargo::without(t, name))?;
        d.note(format!("{} no longer depends on {name}", cargo::package_name(t)));
        let odd = || format!("cannot tell where {} says that", d.show(&p.build_file));
        return if gone { Ok(d.finish()) } else { Err(odd()) };
    }
    let attrs = deps_in(t.rule.as_ref().map(|(_, r)| r));
    let n = d.edit_build(&p.build_file, |f| {
        let one = |a: &&str| f.remove_from_list(&from.name, a, &|v| raws.contains(&v));
        attrs.iter().map(one).sum::<Result<usize, _>>()
    })?;
    if n == 0 {
        return Err(format!(
            "the dependency on {to} is computed. Edit {} by hand",
            d.show(&p.build_file)
        ));
    }
    d.note(format!("{from} no longer depends on {to}"));
    Ok(d.finish())
}

fn check_target_name(name: &str) -> Res<()> {
    let ok = !name.is_empty()
        && !name.starts_with(['-', '.'])
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "_-.+".contains(c));
    let hint = "Use letters, digits, `-`, `_`, `.` and `+`";
    if ok { Ok(()) } else { Err(format!("\"{name}\" will not do as a name. {hint}")) }
}

/// Creates a project in `dir` (relative to the root) from `template:project`.
/// If there already is a project in that folder, it gains a target.
pub fn new_project(
    ws: &Workspace,
    dir: &str,
    spec: &str,
    name: Option<&str>,
    deps: &[Label],
) -> Res<Plan> {
    let (template, project) = ws.templates.project(spec, ws.engine)?;
    let dir = dir.trim_matches('/').trim_start_matches("./");
    let dir = if dir == "." { "" } else { dir };
    let odd = |c: Component| !matches!(c, Component::Normal(_));
    if Path::new(dir).components().any(odd) {
        return Err(format!("\"{dir}\" is not a folder inside the workspace"));
    }
    let folder = ws.root.join(dir);
    let last = match dir.rsplit('/').next() {
        Some("") | None => ws.root.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        Some(n) => n.to_string(),
    };
    let name = name.map_or_else(|| format!("{last}{}", project.suffix), String::from);
    check_target_name(&name)?;
    if let Some(outer) = ws.project_of(&folder.join("x")).filter(|p| p.dir != dir) {
        // Our build file would cut these off from the project that lists them.
        let rel = ws.in_project(outer, &folder).unwrap_or_default();
        let taken = outer.targets.iter().flat_map(|t| &t.sources);
        if let Some(s) = taken.into_iter().find(|s| s.path.starts_with(&format!("{rel}/"))) {
            return Err(format!("project {} already uses {}", outer.dir, s.path));
        }
    }

    let mut d = Draft::new(ws);
    let (id, upper) = (ident(&name), ident(&name).to_uppercase());
    let vars = [("name", name.as_str()), ("ident", &id), ("IDENT", &upper), ("dir", dir)];
    if d.cargo() {
        let from = template.dir.join(&project.files);
        new_crate(&mut d, dir, &from, project, &vars, deps)?;
        return Ok(d.finish());
    }
    let mut files = Vec::new();
    list_files(&template.dir.join(&project.files), "", &mut files)
        .map_err(|e| format!("template {spec}: {e}"))?;
    let mut rules = None;
    for (rel, path) in files {
        let text = fs::read_to_string(&path).ok().map(|t| fill(&t, &vars));
        if rel == "BUCK" {
            rules = text;
            continue;
        }
        let to = folder.join(fill(&rel, &vars));
        if to.exists() {
            return Err(format!("{} already exists", d.show(&to)));
        }
        d.note(format!("Created {}", d.show(&to)));
        match text {
            Some(t) => {
                if d.plan.open.is_none() || rel.contains("src/") {
                    d.plan.open = Some(to.clone());
                }
                d.plan.writes.insert(to, t);
            }
            None => d.plan.copies.push((path, to)),
        }
    }
    let rules = rules.ok_or_else(|| format!("template {spec} has no BUCK file"))?;
    let parsed =
        BuildFile::parse(rules.clone()).map_err(|e| format!("template {spec}, BUCK:{e}"))?;
    let build_file = ws.build_file_in(&folder);
    let is_new = build_file.is_none();
    let build_file = build_file.unwrap_or_else(|| {
        let usual = ws.engine.new_build_file().to_string();
        let own = ws.build_files.last().unwrap_or(&usual);
        folder.join(if ws.build_files.contains(&usual) { &usual } else { own })
    });
    if is_new {
        d.plan.writes.insert(build_file.clone(), String::new());
        d.note(format!("Created {}", d.show(&build_file)));
    }
    d.edit_build(&build_file, |f| {
        if let Some(r) = parsed.rules().find(|r| f.rule(r.name).is_some()) {
            return Ok(Err(format!("//{dir}:{} already exists", r.name)));
        }
        f.append(&rules)?;
        for r in parsed.rules() {
            let load = ws.templates.rules(r.call, ws.engine).find_map(|(_, r)| r.load.clone());
            if let Some(bzl) = load {
                f.ensure_load(&bzl, r.call)?;
            }
        }
        Ok(Ok(()))
    })??;
    let main = parsed.rule(&name).or_else(|| parsed.rules().next());
    let main = main.ok_or_else(|| format!("template {spec} defines no target"))?;
    let (cell, package) = ws.cell_and_package(dir);
    let label = Label { cell, package, name: main.name.into() };
    d.plan.notes.insert(0, format!("New {} {label}", project.label));
    let rule = ws.templates.rules(main.call, ws.engine).find(|(t, _)| t.name == template.name);
    let from = NewDep {
        label,
        build_file,
        attr: rule.map_or("deps".into(), |(_, r)| r.deps.clone()),
        accepts: rule.map_or(vec![Kind::Library], |(_, r)| r.deps_on.clone()),
    };
    for dep in deps {
        d.add_dep(&from, dep)?;
    }
    Ok(d.finish())
}

/// A package in a Cargo workspace. In one that is there already, a target.
fn new_crate(
    d: &mut Draft,
    dir: &str,
    from: &Path,
    project: &crate::template::Project,
    vars: &[(&str, &str)],
    deps: &[Label],
) -> Res<()> {
    let (ws, name) = (d.ws, vars[0].1);
    let folder = ws.root.join(dir);
    let build_file = folder.join(cargo::MANIFEST);
    let there = ws.projects.iter().find(|p| p.dir == dir);
    let taken = |t: &Target| cargo::package_name(t) == name;
    if there.is_none() && ws.targets().any(|(_, t)| taken(t)) {
        return Err(format!("there already is a package called {name}"));
    }
    let mut files = Vec::new();
    list_files(from, "", &mut files).map_err(|e| format!("{}: {e}", from.display()))?;
    if there.is_none() && !files.iter().any(|(f, _)| f == cargo::MANIFEST) {
        return Err(format!("a {} goes in a package that is there already", project.label));
    }
    let mut own = false;
    for (rel, path) in files {
        if rel == cargo::MANIFEST && there.is_some() {
            continue;
        }
        let mut to = folder.join(fill(&rel, vars));
        if to.exists() && rel == "src/main.rs" {
            to = folder.join(format!("src/bin/{name}.rs"));
        }
        // An empty workspace has a manifest without a package.
        if to == d.top() {
            let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let text = fill(&text, vars);
            d.edit_text(&d.top(), |t| Some(format!("{}\n{t}", text.trim_end())))?;
            own = true;
            continue;
        }
        if to.exists() {
            return Err(format!("{} already exists", d.show(&to)));
        }
        d.note(format!("Created {}", d.show(&to)));
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if d.plan.open.is_none() || rel.contains("src/") {
            d.plan.open = Some(to.clone());
        }
        d.plan.writes.insert(to, fill(&text, vars));
    }
    if there.is_none() && !own && d.edit_text(&d.top(), |t| cargo::enlist(t, dir))? {
        d.note(format!("{} updated", d.show(&d.top())));
    }
    // The file of a test is what it is called after.
    let own = if project.name == "test" { vars[1].1 } else { name };
    let label = Label { cell: String::new(), package: dir.into(), name: own.into() };
    d.plan.notes.insert(0, format!("New {} {label}", project.label));
    let table = if project.name == "test" { "dev-dependencies" } else { "dependencies" };
    for dep in deps {
        d.add_crate(&label, dir, &build_file, table, dep)?;
    }
    Ok(())
}

/// Takes a package out of a Cargo workspace, or a target out of a package.
fn remove_crate(ws: &Workspace, p: &Project, t: &Target, delete: bool) -> Res<Plan> {
    let mut d = Draft::new(ws);
    let whole = p.targets.len() == 1 || t.kind == Kind::Library;
    if !whole {
        let root = t.attrs.get("crate_root").and_then(|v| v.first()).cloned().unwrap_or_default();
        if !delete {
            return Err(format!("Cargo builds {root} because it is there. Delete it instead"));
        }
        d.plan.deletes.push(ws.root.join(&p.dir).join(&root));
        d.note(format!("Deleted {}", join(&p.dir, &root)));
        return Ok(d.finish());
    }
    if p.dir.is_empty() {
        return Err("that is the whole workspace".into());
    }
    let mine: Vec<&Label> = p.targets.iter().map(|t| &t.label).collect();
    for (up, u) in ws.targets().filter(|(up, _)| up.dir != p.dir) {
        for x in u.deps.iter().filter(|x| mine.contains(&&x.label)) {
            // The targets of a package share this, so it can be gone already.
            if d.edit_text(&up.build_file, |t| cargo::without(t, &x.raw))? {
                d.note(format!("{} no longer depends on {}", up.dir, x.raw));
            }
        }
    }
    let listed = d.edit_text(&d.top(), |t| cargo::delist(t, &p.dir))?;
    if !listed && !delete {
        return Err(format!(
            "{} is in the workspace because of a pattern in Cargo.toml. Delete it, or change that",
            p.dir
        ));
    }
    d.note(format!("Removed {}", p.dir));
    if delete {
        d.plan.deletes.push(ws.root.join(&p.dir));
        d.note(format!("Deleted {}", p.dir));
    }
    Ok(d.finish())
}

fn list_files(dir: &Path, rel: &str, out: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<io::Result<_>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let rel = join(rel, &e.file_name().to_string_lossy());
        if e.path().is_dir() {
            list_files(&e.path(), &rel, out)?;
        } else {
            out.push((rel, e.path()));
        }
    }
    Ok(())
}

/// Removes a target. With `force`, also from everything that depends on it.
/// With `delete`, its files go too, except those another target still uses.
pub fn remove_target(ws: &Workspace, label: &Label, force: bool, delete: bool) -> Res<Plan> {
    let (p, t) = need(ws, label)?;
    let users = ws.dependents(label);
    if !users.is_empty() && !force {
        let all: Vec<_> = users.iter().map(|u| u.label.to_string()).collect();
        return Err(format!("{label} is still used by {}", all.join(", ")));
    }
    if ws.engine == Engine::Cargo {
        return remove_crate(ws, p, t, delete);
    }
    let mut d = Draft::new(ws);
    for u in users {
        let (up, _) = need(ws, &u.label)?;
        let attrs = deps_in(u.rule.as_ref().map(|(_, r)| r));
        let raws: Vec<_> = u.deps.iter().filter(|x| x.label == *label).map(|x| &x.raw).collect();
        d.edit_build(&up.build_file, |f| {
            let gone = |v: &str| raws.iter().any(|r| *r == v);
            let one = |a: &&str| f.remove_from_list(&u.label.name, a, &gone);
            attrs.iter().map(one).sum::<Result<usize, _>>()
        })?;
        d.note(format!("{} no longer depends on {label}", u.label));
    }
    d.edit_build(&p.build_file, |f| f.remove_rule(&label.name))?;
    d.note(format!("Removed {label}"));
    if delete {
        let shared = |path: &str| {
            let others = p.targets.iter().filter(|o| o.label != t.label);
            others.into_iter().any(|o| o.sources.iter().any(|s| s.path == path))
        };
        for s in t.sources.iter().filter(|s| !s.missing && !shared(&s.path)) {
            let path = ws.root.join(&p.dir).join(&s.path);
            if !d.plan.deletes.contains(&path) {
                d.plan.deletes.push(path);
            }
        }
        d.note(format!("Deleted {} files", d.plan.deletes.len()));
        let left = d.edit_build(&p.build_file, |f| Ok(f.nodes().is_empty()))?;
        if left {
            d.plan.writes.remove(&p.build_file);
            d.plan.deletes.push(p.build_file.clone());
        }
    }
    Ok(d.finish())
}

/// Renames a target and every reference to it.
pub fn rename_target(ws: &Workspace, label: &Label, name: &str) -> Res<Plan> {
    let (p, _) = need(ws, label)?;
    check_target_name(name)?;
    if ws.engine == Engine::Cargo {
        return Err("The code uses the names of crates too, so change this one by hand".into());
    }
    if p.targets.iter().any(|t| t.label.name == name) {
        return Err(format!("{} already has a target called {name}", p.dir));
    }
    let mut d = Draft::new(ws);
    let new = Label { name: name.into(), ..label.clone() };
    for u in ws.dependents(label) {
        let (up, _) = need(ws, &u.label)?;
        let attrs = deps_in(u.rule.as_ref().map(|(_, r)| r));
        let fix = |raw: &str| {
            let hit = u.deps.iter().any(|x| x.raw == raw && x.label == *label);
            hit.then(|| new.from_package(&u.label))
        };
        d.edit_build(&up.build_file, |f| {
            let one = |a: &&str| f.replace_in_list(&u.label.name, a, &fix);
            attrs.iter().map(one).sum::<Result<usize, _>>()
        })?;
        d.note(format!("{} updated", u.label));
    }
    d.edit_build(&p.build_file, |f| f.set_str(&label.name, "name", name))?;
    d.note(format!("{label} is now {new}"));
    Ok(d.finish())
}

/// Formats build files. The plan only contains files that change.
pub fn format(ws: &Workspace, paths: &[PathBuf]) -> Res<Plan> {
    let mut d = Draft::new(ws);
    if d.cargo() && paths.iter().any(|p| ws.is_build_file(p)) {
        return Err("There is no formatter for Cargo.toml".into());
    }
    for path in paths {
        let before = d.read(path)?;
        let after =
            crate::starlark::format(&before).map_err(|e| format!("{}:{e}", d.show(path)))?;
        if after != before {
            d.note(format!("Formatted {}", d.show(path)));
            d.plan.writes.insert(path.clone(), after);
        }
    }
    Ok(d.finish())
}

const BUCKCONFIG: &str = "\
[cells]
  root = .
  prelude = prelude
  toolchains = toolchains
  none = none

[cell_aliases]
  config = prelude
  ovr_config = prelude
  fbcode = none
  fbsource = none
  fbcode_macros = none
  buck = none

# Uses the prelude that comes with buck2.
[external_cells]
  prelude = bundled

[parser]
  target_platform_detector_spec = target:root//...->prelude//platforms:default \\
    target:prelude//...->prelude//platforms:default \\
    target:toolchains//...->prelude//platforms:default

[build]
  execution_platforms = prelude//platforms:default
";

const TOOLCHAINS: &str = r#"load("@prelude//toolchains:cxx.bzl", "system_cxx_toolchain")
load("@prelude//toolchains:rust.bzl", "system_rust_toolchain")
load("//demo:others.bzl", "other_demo_toolchains")

# Uses the compilers installed on this machine. Fine to start with. Replace it
# when builds have to be the same everywhere.
#
# The flags add debug info. Without it a debugger knows nothing about lines and
# variables.

_C_FLAGS = select({
    "DEFAULT": ["-g"],
    "prelude//os:windows": ["/Z7"],
})

system_cxx_toolchain(
    name = "cxx",
    c_flags = _C_FLAGS,
    cxx_flags = _C_FLAGS,
    link_flags = select({
        "DEFAULT": [],
        "prelude//os:windows": ["/DEBUG"],
    }),
    visibility = ["PUBLIC"],
)

system_rust_toolchain(
    name = "rust",
    default_edition = "2021",
    rustc_flags = ["-Cdebuginfo=2"],
    visibility = ["PUBLIC"],
)

other_demo_toolchains()
"#;

const DEMO_TOOLCHAINS: &str = r#"load("@prelude//toolchains:demo.bzl", "system_demo_toolchains")

# Everything buck2 comes with. toolchains/BUCK picks from these.
system_demo_toolchains()
"#;

const OTHER_TOOLCHAINS: &str = r#"_NAMES = [
    "android",
    "android-hack",
    "dex",
    "empty_dex",
    "erlang-default",
    "genrule",
    "go",
    "go_bootstrap",
    "haskell",
    "java",
    "java_bootstrap",
    "java_for_android",
    "java_for_host_test",
    "java_test",
    "kotlin",
    "kotlin_bootstrap",
    "kotlin_for_android",
    "ocaml",
    "prebuilt_jar",
    "prebuilt_jar_bootstrap",
    "prebuilt_jar_bootstrap_no_snapshot",
    "python",
    "python_bootstrap",
    "python_wheel",
    "remote_test_execution",
    "test",
    "zip_file",
]

def other_demo_toolchains():
    """The toolchains that come with buck2, without the ones for C and Rust."""
    for name in _NAMES:
        native.toolchain_alias(
            name = name,
            actual = "//demo:" + name,
            visibility = ["PUBLIC"],
        )
"#;

const DEMO_CALL: &str = "system_demo_toolchains()";

fn toolchains_file(ws: &Workspace) -> Option<PathBuf> {
    if ws.engine != Engine::Buck2 {
        return None;
    }
    let dir = ws.root.join(ws.cell_dir("toolchains")?);
    ["BUCK", "BUCK.v2"].iter().map(|f| dir.join(f)).find(|p| p.is_file())
}

/// The toolchains that come with buck2 make programs without debug info, and
/// have no switch for it.
pub fn lacks_debug_info(ws: &Workspace) -> bool {
    let text = toolchains_file(ws).and_then(|p| fs::read_to_string(p).ok());
    text.is_some_and(|t| t.lines().any(|l| l.trim() == DEMO_CALL))
}

/// Swaps those for the same ones with debug info.
pub fn add_debug_info(ws: &Workspace) -> Res<Plan> {
    let path = toolchains_file(ws).ok_or("there is no toolchains/BUCK here")?;
    let dir = path.parent().ok_or("there is no toolchains folder here")?.join("demo");
    let old = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if dir.exists() {
        return Err(format!("{} exists already", ws.relative(&dir)));
    }
    let ours = |l: &str| {
        // What people wrote themselves stays. What we wrote is said again below.
        let l = l.trim();
        l == DEMO_CALL
            || (l.starts_with("load(") && l.contains("toolchains:demo.bzl"))
            || l == "# Uses the compilers installed on this machine. Fine to start with. Replace it"
            || l == "# when builds have to be the same everywhere."
    };
    let rest: Vec<&str> = old.lines().filter(|l| !ours(l)).collect();
    let (loads, rest): (Vec<&str>, Vec<&str>) = rest.iter().partition(|l| l.starts_with("load("));
    let (loads, rest) = (loads.join("\n"), rest.join("\n"));
    let mut text = TOOLCHAINS.to_string();
    if !loads.trim().is_empty() {
        text = format!("{loads}\n{text}");
    }
    if !rest.trim().is_empty() {
        text = format!("{text}\n{}\n", rest.trim());
    }
    let mut plan = Plan::default();
    plan.writes.insert(path, text);
    plan.writes.insert(dir.join("BUCK"), DEMO_TOOLCHAINS.into());
    plan.writes.insert(dir.join("others.bzl"), OTHER_TOOLCHAINS.into());
    plan.notes.push("Builds have debug info from now on".into());
    Ok(plan)
}

/// Where a workspace's first project goes unless told otherwise.
pub fn first_project(root: &Path) -> String {
    let name = root.file_name().map(|n| n.to_string_lossy().trim().replace(' ', "-"));
    format!("apps/{}", name.filter(|n| !n.is_empty()).unwrap_or_else(|| "hello".into()))
}

/// What new workspaces are for, unless told otherwise: buck2, or Cargo where
/// there is no buck2.
pub fn usual_engine() -> Engine {
    let plain = !Engine::Buck2.is_installed() && Engine::Cargo.is_installed();
    if plain { Engine::Cargo } else { Engine::Buck2 }
}

const CARGO_WORKSPACE: &str = "[workspace]\nresolver = \"3\"\nmembers = []\n";

/// Creates a workspace, with a first project if `project` is given as (folder,
/// `template:project`).
pub fn new_workspace(
    root: &Path,
    engine: Engine,
    templates: Arc<Templates>,
    project: Option<(&str, &str)>,
) -> Res<(Workspace, Plan)> {
    if engine == Engine::Bazel {
        return Err("skedit cannot create workspaces for Bazel".into());
    }
    // buck2 can move in with Cargo.
    let taken = Engine::at(root).filter(|e| *e != Engine::Cargo || engine == Engine::Cargo);
    if let Some(e) = taken {
        return Err(format!("{} is already a {} workspace", root.display(), e.name()));
    }
    let existed = root.exists();
    let mut plan = Plan::default();
    let mut put = |rel: &str, text: &str| {
        let path = root.join(rel);
        if !path.exists() {
            plan.writes.insert(path, text.into());
        }
    };
    if engine == Engine::Cargo {
        put(cargo::MANIFEST, CARGO_WORKSPACE);
        put(".gitignore", "/target\n");
    } else {
        put(".buckconfig", BUCKCONFIG);
        put(".buckroot", "");
        put(".gitignore", "/buck-out\n");
        if !root.join("toolchains/BUCK").exists() {
            put("toolchains/demo/BUCK", DEMO_TOOLCHAINS);
            put("toolchains/demo/others.bzl", OTHER_TOOLCHAINS);
        }
        put("toolchains/BUCK", TOOLCHAINS);
    }
    plan.notes.push(format!("New workspace in {}", root.display()));
    plan.apply()?;
    let ws = Workspace::open(root, templates.clone());
    let Some((dir, spec)) = project else { return Ok((ws, plan)) };
    let first = new_project(&ws, dir, spec, None, &[]).and_then(|p| p.apply().map(|()| p));
    match first {
        Ok(p) => {
            plan.notes.extend(p.notes);
            plan.open = p.open;
            Ok((Workspace::open(root, templates), plan))
        }
        Err(e) => {
            // Leave the folder as we found it.
            for path in plan.writes.keys() {
                let _ = fs::remove_file(path);
            }
            let _ = fs::remove_dir(root.join("toolchains"));
            if !existed {
                let _ = fs::remove_dir(root);
            }
            Err(e)
        }
    }
}

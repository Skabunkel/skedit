//! Plain Cargo projects, for people without buck2 or Bazel.
//!
//! Read from the `Cargo.toml` files themselves, by Cargo's own rules, so that
//! opening a folder runs nothing and waits for nobody. A package becomes a
//! project, and its library, programs and tests become targets.

use crate::engine::Engine;
use crate::info::Link;
use crate::json::{Json, NULL};
use crate::packages::Known;
use crate::template::Kind;
use crate::workspace::{Dep, Label, Project, Source, Target, Workspace, join, slashed};
use crate::{glob, manifest};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::{fs, mem};

pub const MANIFEST: &str = "Cargo.toml";

/// Stands where the cell goes, in labels of crates from a registry.
pub const ELSEWHERE: &str = "crates.io";

/// The attribute with dependencies that are not shown as such: what only the tests of
/// a library get, and crates from other workspaces.
pub(crate) const UNSEEN: &str = "unseen_deps";

/// The sorts of targets: what templates call them, the switch that picks one,
/// where Cargo looks for them, and what they are to us.
const SORTS: [(&str, &str, &str, Kind); 5] = [
    ("cargo_binary", "bin", "src/bin", Kind::Binary),
    ("cargo_library", "lib", "", Kind::Library),
    ("cargo_example", "example", "examples", Kind::Binary),
    ("cargo_test", "test", "tests", Kind::Test),
    ("cargo_bench", "bench", "benches", Kind::Other),
];

/// The tables with dependencies, and whether only tests and examples get those.
const TABLES: [(&str, bool); 3] =
    [("dependencies", false), ("build-dependencies", false), ("dev-dependencies", true)];

/// The folder of the workspace that `dir` is part of.
pub fn root(dir: &Path) -> Option<PathBuf> {
    let own = dir.ancestors().find(|d| d.join(MANIFEST).is_file())?;
    let top = own.ancestors().find(|d| is_root(d));
    Some(top.unwrap_or(own).to_path_buf())
}

/// Does the `Cargo.toml` in here start a workspace?
pub fn is_root(dir: &Path) -> bool {
    let text = fs::read_to_string(dir.join(MANIFEST)).unwrap_or_default();
    text.lines().any(|l| {
        let l = l.trim_start();
        l.starts_with("[workspace]") || l.starts_with("[workspace.")
    })
}

/// How to pick a target on Cargo's command line.
pub fn selector(t: &Target) -> Vec<String> {
    let switch = SORTS.iter().find(|s| s.0 == t.call).map_or("", |s| s.1);
    let mut out = vec!["-p".to_string(), package_name(t).to_string()];
    match switch {
        "" => {}
        "lib" => out.push("--lib".into()),
        s => out.extend([format!("--{s}"), real_name(t).to_string()]),
    }
    out
}

pub fn package_name(t: &Target) -> &str {
    one(t, "package")
}

/// What Cargo calls it. Our own names differ when two targets share one.
pub fn real_name(t: &Target) -> &str {
    one(t, "cargo_name")
}

fn one<'a>(t: &'a Target, attr: &str) -> &'a str {
    t.attrs.get(attr).and_then(|v| v.first()).map_or("", String::as_str)
}

/// The target Cargo talks about in `error: could not compile …` or in `error:
/// test failed, to rerun pass …`.
pub fn mentioned<'a>(ws: &'a Workspace, line: &str) -> Option<&'a Target> {
    let of = |package: &str, switch: &str, name: &str| {
        let call = SORTS.iter().find(|s| s.1 == switch)?.0;
        ws.targets().map(|(_, t)| t).find(|t| {
            t.call == call
                && package_name(t) == package
                && (switch == "lib" || real_name(t) == name)
        })
    };
    if let Some(rest) = line.split_once("could not compile `").map(|(_, r)| r) {
        let (package, rest) = rest.split_once('`')?;
        // ` (bin "app" test) due to …`, ` (lib) due to …`
        let (sort, _) = rest.split_once('(')?.1.split_once(')')?;
        let (switch, name) = sort.split_once(' ').unwrap_or((sort, ""));
        return of(package, switch, name.split('"').nth(1).unwrap_or(""));
    }
    let rest = line.split_once("to rerun pass `-p ")?.1;
    let mut words = rest.trim_end_matches('`').split(' ');
    let (package, switch) = (words.next()?, words.next()?.trim_start_matches('-'));
    of(package, switch, words.next().unwrap_or(""))
}

/// `a/b/../c` is `a/c`. None when it leads out of the workspace.
pub(crate) fn tidy(path: &str) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    for c in Path::new(path).components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => drop(out.pop()?),
            Component::Normal(n) => out.push(n.to_string_lossy().into_owned()),
            _ => return None,
        }
    }
    Some(out.join("/"))
}

/// The way from one folder to another, both from the root.
pub fn way(from: &str, to: &str) -> String {
    let parts = |p: &str| -> Vec<String> {
        p.split('/').filter(|s| !s.is_empty()).map(String::from).collect()
    };
    let (from, to) = (parts(from), parts(to));
    let same = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let up = from[same..].iter().map(|_| "..".to_string());
    let all: Vec<String> = up.chain(to[same..].iter().cloned()).collect();
    if all.is_empty() { ".".into() } else { all.join("/") }
}

/// Everything `[workspace]` says about who is in it.
struct Members {
    listed: Vec<String>,
    excluded: Vec<String>,
}

impl Members {
    fn of(top: &Json) -> Members {
        let list = |key: &str| -> Vec<String> {
            let all = top.get("workspace").get(key).arr().iter().filter_map(Json::str);
            all.map(|s| s.trim_start_matches("./").trim_end_matches('/').to_string()).collect()
        };
        Members { listed: list("members"), excluded: list("exclude") }
    }

    fn has(&self, dir: &str) -> bool {
        self.listed.iter().any(|m| (m == "." && dir.is_empty()) || glob::matches(m, dir))
    }

    fn excludes(&self, dir: &str) -> bool {
        let below = |x: &String| dir.strip_prefix(x.as_str()).is_some_and(|r| r.starts_with('/'));
        self.excluded.iter().any(|x| x == dir || below(x) || glob::matches(x, dir))
    }
}

/// One entry in a table of dependencies, after looking up what it inherits.
struct Need<'a> {
    name: &'a str,
    /// What the registry calls it.
    package: &'a str,
    version: &'a str,
    /// Where it is, from the root.
    dir: Option<String>,
    for_tests: bool,
    features: Vec<String>,
}

fn needs<'a>(m: &'a Json, top: &'a Json, dir: &str) -> Vec<Need<'a>> {
    let mut out: Vec<Need> = Vec::new();
    let more = match m.get("target") {
        Json::Obj(o) => o.iter().map(|(_, t)| t).collect(),
        _ => vec![],
    };
    for place in std::iter::once(m).chain(more) {
        for (table, for_tests) in TABLES {
            let Json::Obj(all) = place.get(table) else { continue };
            for (name, d) in all {
                let (d, base) = match d.get("workspace") {
                    Json::Bool(true) => (top.path("workspace/dependencies").get(name), ""),
                    _ => (d, dir),
                };
                // A member can only ask for more than the workspace does.
                let shared = place.get(table).get(name);
                let mut features: Vec<String> = [d, shared]
                    .iter()
                    .flat_map(|d| d.get("features").arr())
                    .filter_map(|f| f.str().map(String::from))
                    .collect();
                if *d.get("default-features") != Json::Bool(false) {
                    features.push(crate::info::DEFAULT.into());
                }
                let path = d.get("path").str().and_then(|p| tidy(&join(base, p)));
                if out.iter().any(|n| n.name == name && n.for_tests == for_tests) {
                    continue;
                }
                out.push(Need {
                    name,
                    package: d.get("package").str().unwrap_or(name),
                    version: d.str().or(d.get("version").str()).unwrap_or_default(),
                    dir: path,
                    for_tests,
                    features,
                });
            }
        }
    }
    out
}

/// A target before we know who else is in the package.
struct Found {
    sort: usize,
    name: String,
    /// Where it starts, from the package.
    root: String,
    line: usize,
}

/// Finds the targets of a package the way Cargo does.
fn find_targets(m: &Json, text: &str, dir: &Path, package: &str) -> Vec<Found> {
    let is_file = |p: &str| dir.join(p).is_file();
    let mut out: Vec<Found> = Vec::new();
    for (sort, (_, switch, folder, _)) in SORTS.iter().enumerate() {
        // Where each `[[bin]]` is, to be able to go there.
        let double = format!("[[{switch}]]");
        let mut lines =
            text.lines().enumerate().filter(|(_, l)| l.trim().starts_with(&double)).map(|l| l.0);
        if *switch == "lib" {
            let lib = m.get("lib");
            let root = lib.get("path").str().unwrap_or("src/lib.rs");
            if !lib.is_null() || is_file(root) {
                let line = text.lines().position(|l| l.trim().starts_with("[lib]"));
                out.push(Found {
                    sort,
                    name: lib.get("name").str().unwrap_or(package).into(),
                    root: tidy(root).unwrap_or_else(|| root.into()),
                    line: line.map_or(1, |l| l + 1),
                });
            }
            continue;
        }
        for t in m.get(switch).arr() {
            let line = lines.next().map_or(1, |l| l + 1);
            let Some(name) = t.get("name").str() else { continue };
            let usual = [
                format!("{folder}/{name}.rs"),
                format!("{folder}/{name}/main.rs"),
                "src/main.rs".to_string(),
            ];
            let root = t.get("path").str().and_then(tidy);
            let root = root.or_else(|| usual.iter().find(|p| is_file(p)).cloned());
            out.push(Found {
                sort,
                name: name.into(),
                root: root.unwrap_or_else(|| usual[0].clone()),
                line,
            });
        }
        let auto = m.path(&format!("package/auto{}", folder.rsplit('/').next().unwrap_or("")));
        let auto = match *switch {
            "bin" => m.path("package/autobins"),
            _ => auto,
        };
        if *auto == Json::Bool(false) {
            continue;
        }
        let mut found: Vec<(String, String)> = Vec::new();
        if *switch == "bin" && is_file("src/main.rs") {
            found.push((package.into(), "src/main.rs".into()));
        }
        for e in fs::read_dir(dir.join(folder)).into_iter().flatten().flatten() {
            let file = e.file_name().to_string_lossy().into_owned();
            match file.strip_suffix(".rs") {
                Some(name) if !file.starts_with('.') => {
                    found.push((name.into(), format!("{folder}/{file}")));
                }
                _ => {
                    let root = format!("{folder}/{file}/main.rs");
                    if is_file(&root) {
                        found.push((file, root));
                    }
                }
            }
        }
        found.sort();
        for (name, root) in found {
            let known = |f: &Found| f.sort == sort && (f.name == name || f.root == root);
            if !out.iter().any(known) {
                out.push(Found { sort, name, root, line: 1 });
            }
        }
        // The one people mean by the name of the package.
        if let Some(i) = out.iter().position(|f| f.sort == sort && f.root == "src/main.rs") {
            out[..=i].rotate_right(1);
        }
    }
    out
}

/// The files a crate is made of: where it starts, and every `mod` from there.
fn files_of(dir: &Path, root: &str) -> Vec<String> {
    let mut out = vec![root.to_string()];
    let mut seen: HashSet<String> = out.iter().cloned().collect();
    let mut i = 0;
    while i < out.len() {
        let file = out[i].clone();
        i += 1;
        let Ok(text) = fs::read_to_string(dir.join(&file)) else { continue };
        let (folder, name) = file.rsplit_once('/').unwrap_or(("", &file));
        // These speak for their folder. The others have one of their own.
        let own = i == 1 || name == "mod.rs";
        let base = if own { folder.to_string() } else { file.trim_end_matches(".rs").to_string() };
        for (name, path) in modules(&text) {
            let options = match path {
                Some(p) => vec![join(folder, &p)],
                None => {
                    vec![join(&base, &format!("{name}.rs")), join(&base, &format!("{name}/mod.rs"))]
                }
            };
            let hit = options.iter().filter_map(|p| tidy(p)).find(|p| dir.join(p).is_file());
            if let Some(p) = hit
                && seen.insert(p.clone())
            {
                out.push(p);
            }
        }
    }
    out
}

/// Every `mod name;`, with the `#[path]` it was given.
fn modules(text: &str) -> Vec<(String, Option<String>)> {
    let (mut out, mut path) = (Vec::new(), None);
    for line in text.lines() {
        let l = line.trim();
        if let Some(p) = l.strip_prefix("#[path") {
            path = p.split('"').nth(1).map(String::from);
        }
        let mut rest = l;
        // `#[cfg(x)] mod name;` on one line.
        while let Some(r) = rest.strip_prefix("#[").and_then(|r| r.split_once(']')) {
            rest = r.1.trim_start();
        }
        if let Some(r) = rest.strip_prefix("pub") {
            rest = match r.strip_prefix('(') {
                Some(r) => r.split_once(')').map_or("", |(_, r)| r),
                None => r,
            };
        }
        let name = rest.trim_start().strip_prefix("mod ").and_then(|r| r.split_once(';'));
        let Some((name, _)) = name else {
            if !l.starts_with("#[") && !l.starts_with("//") {
                path = None;
            }
            continue;
        };
        let name = name.trim().trim_start_matches("r#");
        if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            out.push((name.to_string(), mem::take(&mut path)));
        }
    }
    out
}

struct Package {
    dir: String,
    manifest: Json,
    text: String,
    error: Option<String>,
}

impl Package {
    fn read(ws: &Workspace, dir: &str) -> Package {
        let text = fs::read_to_string(ws.root.join(dir).join(MANIFEST)).unwrap_or_default();
        let (manifest, error) = match manifest::read(&text) {
            Ok(m) => (m, None),
            Err(e) => (NULL, Some(e)),
        };
        Package { dir: dir.into(), manifest, text, error }
    }

    fn name(&self) -> &str {
        self.manifest.path("package/name").str().unwrap_or_default()
    }
}

/// Reads all packages in the workspace. `dirs` are the folders with a manifest.
pub(crate) fn projects(ws: &Workspace, dirs: &[String]) -> (Vec<Project>, HashMap<Label, Known>) {
    let top = Package::read(ws, "");
    let members = Members::of(&top.manifest);
    let mut packages: Vec<Package> = Vec::new();
    let mut queue: Vec<String> = vec![String::new()];
    queue.extend(
        dirs.iter().filter(|d| !d.is_empty() && members.has(d) && !members.excludes(d)).cloned(),
    );
    let mut seen: HashSet<String> = queue.iter().cloned().collect();
    let mut i = 0;
    while i < queue.len() {
        let p = Package::read(ws, &queue[i]);
        i += 1;
        // Whoever is needed by a member, and lives here, is a member too.
        for d in needs(&p.manifest, &top.manifest, &p.dir).into_iter().filter_map(|n| n.dir) {
            let here = !members.excludes(&d) && ws.root.join(&d).join(MANIFEST).is_file();
            if here && seen.insert(d.clone()) {
                queue.push(d);
            }
        }
        packages.push(p);
    }

    let mut projects: Vec<Project> = packages.iter().filter_map(|p| project(ws, p, &top)).collect();
    // Now that everyone has a name, say who needs whom.
    let libraries: HashMap<String, Label> = projects
        .iter()
        .filter_map(|p| {
            let lib = p.targets.iter().find(|t| t.call == "cargo_library")?;
            Some((p.dir.clone(), lib.label.clone()))
        })
        .collect();
    let locked = locked(&ws.root);
    let (mut known, mut real) = (HashMap::new(), HashMap::new());
    for p in &mut projects {
        let Some(package) = packages.iter().find(|q| q.dir == p.dir) else { continue };
        let needs = needs(&package.manifest, &top.manifest, &package.dir);
        let own = libraries.get(&p.dir);
        for t in &mut p.targets {
            let tests = matches!(t.call.as_str(), "cargo_test" | "cargo_example" | "cargo_bench");
            if let Some(l) = own.filter(|l| **l != t.label) {
                t.deps.push(Dep { raw: String::new(), label: l.clone(), attr: String::new() });
            }
            let lost = |n: &&Need| n.dir.as_ref().is_some_and(|d| !libraries.contains_key(d));
            let unseen = needs.iter().filter(|n| (n.for_tests && !tests) || lost(n));
            t.attrs.insert(UNSEEN.into(), unseen.map(|n| n.name.to_string()).collect());
            for n in needs.iter().filter(|n| tests || !n.for_tests) {
                let label = match &n.dir {
                    Some(d) => libraries.get(d).cloned(),
                    None => {
                        let l = elsewhere(n.name);
                        real.insert(l.clone(), n.package.to_string());
                        let k = known.entry(l.clone()).or_insert_with(|| about(n, &locked));
                        for f in &n.features {
                            if !k.asked.contains(f) {
                                k.asked.push(f.clone());
                                k.features.push(f.clone());
                            }
                        }
                        Some(l)
                    }
                };
                let Some(label) = label.filter(|l| t.deps.iter().all(|d| d.label != *l)) else {
                    continue;
                };
                t.deps.push(Dep { raw: n.name.into(), label, attr: String::new() });
            }
        }
    }
    if !known.is_empty() {
        projects.push(crates(ws, &known, &real));
    }
    (projects, known)
}

fn about(n: &Need, locked: &HashMap<String, Vec<String>>) -> Known {
    // Of several versions, the one that starts like what was asked for.
    let wanted = n.version.trim_start_matches(['^', '=', '~', '>', ' ']);
    let all = locked.get(n.package).map_or(&[][..], Vec::as_slice);
    let hit = all.iter().rev().find(|v| v.starts_with(wanted)).or(all.last());
    let link = |label: &str, url: String| Link { label: label.into(), url };
    Known {
        version: hit.map_or(n.version, String::as_str).into(),
        links: vec![
            link("crates.io", format!("https://crates.io/crates/{}", n.package)),
            link("Documentation", format!("https://docs.rs/{}", n.package)),
        ],
        ..Known::default()
    }
}

/// The versions in `Cargo.lock`, by name.
fn locked(root: &Path) -> HashMap<String, Vec<String>> {
    let text = fs::read_to_string(root.join("Cargo.lock")).unwrap_or_default();
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    let mut name = "";
    for l in text.lines() {
        let said = |key: &str| l.strip_prefix(key)?.strip_suffix('"');
        if let Some(n) = said("name = \"") {
            name = n;
        } else if let Some(v) = said("version = \"") {
            out.entry(name.into()).or_default().push(v.into());
        }
    }
    out
}

fn project(ws: &Workspace, p: &Package, top: &Package) -> Option<Project> {
    let mut out = Project {
        dir: p.dir.clone(),
        cell: String::new(),
        package: p.dir.clone(),
        build_file: ws.root.join(&p.dir).join(MANIFEST),
        packages: None,
        targets: vec![],
        error: p.error.clone(),
    };
    if out.error.is_some() {
        return Some(out);
    }
    if p.name().is_empty() {
        // The root of a workspace does not have to be a package.
        if p.dir.is_empty() && !p.manifest.get("workspace").is_null() {
            return None;
        }
        out.error = Some("1: there is no `name` in `[package]`".into());
        return Some(out);
    }
    let dir = ws.root.join(&p.dir);
    let edition = match p.manifest.path("package/edition") {
        e if *e.get("workspace") == Json::Bool(true) => {
            top.manifest.path("workspace/package/edition").str()
        }
        e => e.str(),
    };
    let found = find_targets(&p.manifest, &p.text, &dir, p.name());
    let mut taken: HashSet<String> = HashSet::new();
    for f in &found {
        let (call, switch, _, kind) = SORTS[f.sort];
        // `src/lib.rs` beside `src/main.rs` is normal, and both are called the same.
        let mut name = f.name.clone();
        if !taken.insert(name.clone()) {
            name = if switch == "lib" { "lib".into() } else { format!("{switch}-{name}") };
            taken.insert(name.clone());
        }
        let mut attrs: BTreeMap<String, Vec<String>> = [
            ("cargo_name", f.name.as_str()),
            ("package", p.name()),
            ("crate_root", f.root.as_str()),
            ("edition", edition.unwrap_or("2015")),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), vec![v.to_string()]))
        .collect();
        if switch == "lib" {
            attrs.insert("crate".into(), vec![f.name.replace('-', "_")]);
        }
        let rule = ws.templates.rules(call, Engine::Cargo).next().and_then(|(t, r)| {
            let i = ws.templates.all.iter().position(|x| std::ptr::eq(x, t))?;
            Some((i, r.clone()))
        });
        let (category, attr) = rule
            .as_ref()
            .and_then(|(_, r)| r.files.first().cloned())
            .unwrap_or_else(|| (String::new(), "srcs".into()));
        let source = |path: String| Source {
            category: category.clone(),
            attr: attr.clone(),
            globbed: true,
            missing: !dir.join(&path).is_file(),
            path,
        };
        let mut sources: Vec<Source> = files_of(&dir, &f.root).into_iter().map(source).collect();
        sources.sort_by(|a, b| a.path.cmp(&b.path));
        out.targets.push(Target {
            label: Label { cell: String::new(), package: p.dir.clone(), name },
            call: call.into(),
            kind: kind.to_owned(),
            rule,
            sources,
            deps: vec![],
            visibility: None,
            attrs,
            line: f.line,
        });
    }
    // Runs before everything else in the package.
    let script = p.manifest.path("package/build").str().unwrap_or("build.rs");
    if dir.join(script).is_file() && !out.targets.is_empty() {
        let lib = out.targets.iter().position(|t| t.kind == Kind::Library);
        let t = &mut out.targets[lib.unwrap_or(0)];
        let like = t.sources.first().cloned();
        t.sources.extend(like.map(|s| Source { path: script.into(), missing: false, ..s }));
    }
    Some(out)
}

/// Is a file its own target just for being where it is?
pub fn stands_alone(rel: &str) -> bool {
    let folder = |f: &str| {
        let rest = rel.strip_prefix(f).and_then(|r| r.strip_prefix('/'));
        rest.is_some_and(|r| !r.contains('/') || r.ends_with("/main.rs"))
    };
    matches!(rel, "src/main.rs" | "src/lib.rs" | "build.rs")
        || SORTS.iter().any(|s| !s.2.is_empty() && folder(s.2))
}

/// The label of a crate from a registry.
pub fn elsewhere(name: &str) -> Label {
    Label { cell: ELSEWHERE.into(), package: String::new(), name: name.into() }
}

/// The crates people asked for, looking like a project so that everyone can
/// treat them as they treat ours.
fn crates(ws: &Workspace, known: &HashMap<Label, Known>, real: &HashMap<Label, String>) -> Project {
    let mut labels: Vec<&Label> = known.keys().collect();
    labels.sort();
    let target = |l: &&Label| {
        let name = real.get(*l).map_or(l.name.as_str(), String::as_str);
        let version = known[*l].version.as_str();
        // The same crate can be here in several versions.
        let exact = version.split('.').count() == 3;
        let package = if exact { format!("{name}@{version}") } else { name.to_string() };
        let attrs = [("package", package), ("crate", name.to_string())];
        Target {
            label: (*l).clone(),
            call: "crate".into(),
            kind: Kind::Library,
            rule: None,
            sources: vec![],
            deps: vec![],
            visibility: Some(vec![Engine::Cargo.public().into()]),
            attrs: attrs.into_iter().map(|(k, v)| (k.to_string(), vec![v])).collect(),
            line: 1,
        }
    };
    let ours = |t: &crate::template::Template| {
        t.packages(Engine::Cargo).is_some_and(|p| p.dir == ELSEWHERE)
    };
    Project {
        dir: ELSEWHERE.into(),
        cell: ELSEWHERE.into(),
        package: String::new(),
        build_file: ws.root.join("Cargo.lock"),
        packages: ws.templates.all.iter().position(ours),
        targets: labels.iter().map(target).collect(),
        error: None,
    }
}

/// The table a target's dependencies go in.
pub fn table(t: &Target) -> &'static str {
    match t.call.as_str() {
        "cargo_test" | "cargo_example" | "cargo_bench" => "dev-dependencies",
        _ => "dependencies",
    }
}

/// Every table something can be a dependency in, for taking it out.
fn tables(m: &Json) -> Vec<String> {
    let mut out: Vec<String> = TABLES.iter().map(|t| t.0.to_string()).collect();
    if let Json::Obj(all) = m.get("target") {
        for (on, _) in all {
            out.extend(TABLES.iter().map(|t| format!("target.'{on}'.{}", t.0)));
        }
    }
    out
}

/// Where a manifest asks for a dependency.
pub fn place(text: &str, name: &str) -> Option<std::ops::Range<usize>> {
    let all = tables(&manifest::read(text).ok()?);
    all.iter().find_map(|t| manifest::place(text, t, name))
}

/// Takes a dependency out of every table it is in.
pub fn without(text: &str, name: &str) -> Option<String> {
    let all = tables(&manifest::read(text).ok()?);
    let mut out = None;
    for table in all {
        let now = out.as_deref().unwrap_or(text);
        if let Some(less) = manifest::remove(now, &table, name) {
            out = Some(less);
        }
    }
    out
}

/// Changes the paths in a manifest in folder `at`, after `old` moved to `new`.
pub fn repoint(text: &str, at: &str, now_at: &str, old: &str, new: &str) -> String {
    let moved = |dir: &str| -> Option<String> {
        if dir == old {
            return Some(new.to_string());
        }
        dir.strip_prefix(&format!("{old}/")).map(|rest| join(new, rest))
    };
    manifest::swap(text, &|place, value| match place {
        ["workspace", "members" | "exclude" | "default-members"] => moved(value),
        [.., "path"] if place.iter().any(|p| p.ends_with("dependencies")) => {
            let to = tidy(&join(at, value))?;
            let to_now = moved(&to).unwrap_or(to);
            let new = way(now_at, &to_now);
            (new != value).then_some(new)
        }
        _ => None,
    })
}

/// The manifest of a workspace, with `dir` in it. None when nothing has to change.
pub fn enlist(text: &str, dir: &str) -> Option<String> {
    let top = manifest::read(text).ok()?;
    if Members::of(&top).has(dir) {
        return None;
    }
    let list = ["workspace", "members"];
    let line = format!("members = [\"{dir}\"]");
    let new = manifest::add_to_list(text, &list, dir);
    Some(new.unwrap_or_else(|| manifest::add(text, "workspace", &line)))
}

/// The same without `dir`, if it is on the list by name.
pub fn delist(text: &str, dir: &str) -> Option<String> {
    manifest::remove_from_list(text, &["workspace", "members"], dir)
}

/// A line that makes `t`, in folder `to`, a dependency of a package in `from`.
pub fn dependency(ws: &Workspace, top: &str, t: &Target, from: &str, to: &str) -> String {
    let theirs = t.label.cell == ELSEWHERE;
    let name = if theirs { &t.label.name } else { package_name(t) };
    let shared = manifest::read(top).unwrap_or(NULL);
    let shared = shared.path("workspace/dependencies").get(name);
    if !shared.is_null() && (theirs || !shared.get("path").is_null()) {
        return format!("{name}.workspace = true");
    }
    if !theirs {
        return format!("{name} = {{ path = \"{}\" }}", way(from, to));
    }
    let version = ws.known.get(&t.label).map_or("*", |k| k.version.as_str());
    match one(t, "crate") {
        real if real == name => format!("{name} = \"{version}\""),
        real => format!("{name} = {{ version = \"{version}\", package = \"{real}\" }}"),
    }
}

/// Folders with a manifest, from where [`Workspace`] found them.
pub(crate) fn dirs_of(found: &[(String, PathBuf)]) -> Vec<String> {
    found.iter().map(|(d, _)| slashed(Path::new(d))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modules_are_followed() {
        let text = "mod a;\npub mod b;\npub(crate) mod c;\n// mod no;\nmod d {\n    mod e;\n}\n\
                    #[path = \"x/y.rs\"]\n#[cfg(unix)]\nmod f;\n#[cfg(test)] mod g;\nlet mod_h = 1;\nmod r#i;";
        let all = modules(text);
        let names: Vec<&str> = all.iter().map(|m| m.0.as_str()).collect();
        assert_eq!(names, ["a", "b", "c", "e", "f", "g", "i"]);
        assert_eq!(all[4].1.as_deref(), Some("x/y.rs"));
        assert!(all.iter().filter(|m| m.1.is_some()).count() == 1);
    }

    #[test]
    fn ways() {
        assert_eq!(way("apps/a", "libs/b"), "../../libs/b");
        assert_eq!(way("", "libs/b"), "libs/b");
        assert_eq!(way("a/b", "a"), "..");
        assert_eq!(way("a", "a"), ".");
        assert_eq!(tidy("a/../b/./c").as_deref(), Some("b/c"));
        assert_eq!(tidy("../b"), None);
    }

    #[test]
    fn some_files_are_targets() {
        for yes in ["src/main.rs", "src/bin/x.rs", "src/bin/x/main.rs", "tests/a.rs", "build.rs"] {
            assert!(stands_alone(yes), "{yes}");
        }
        for no in ["src/a.rs", "src/bin/x/util.rs", "tests/common/mod.rs", "x.rs"] {
            assert!(!stands_alone(no), "{no}");
        }
    }

    #[test]
    fn paths_follow_a_move() {
        let text = "[dependencies]\nb = { path = \"../../libs/b\" }\nc = { path = \"../c\" }\n";
        // Someone else moved.
        let out = repoint(text, "apps/a", "apps/a", "libs/b", "core/b");
        assert_eq!(out, text.replace("libs/b", "core/b"));
        // This one moved.
        let out = repoint(text, "apps/a", "a", "apps/a", "a");
        assert_eq!(out, text.replace("../../libs/b", "../libs/b").replace("../c", "../apps/c"));
        let top = "[workspace]\nmembers = [\"apps/a\", \"libs/*\"]\n";
        assert_eq!(repoint(top, "", "", "apps/a", "a"), top.replace("apps/a", "a"));
    }
}

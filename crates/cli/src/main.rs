//! `ske`: skedit's project handling, without the editor.

/// Prints, and quits quietly when the reader has gone (`ske tree | head`).
macro_rules! say {
    ($($t:tt)*) => {
        if let Err(e) = writeln!(std::io::stdout(), $($t)*) {
            std::process::exit(if e.kind() == ErrorKind::BrokenPipe { 0 } else { 1 });
        }
    };
}

mod args;
mod syntax;

use args::Args;
use skedit_core::build::{self, Verb};
use skedit_core::engine::Engine;
use skedit_core::info;
use skedit_core::links::{self, Shelf};
use skedit_core::names::Names;
use skedit_core::ops::{self, Plan};
use skedit_core::packages::{self, Change};
use skedit_core::share::{self, Fetched, Profile, Updated};
use skedit_core::template::{Kind, Origin, Template, Templates};
use skedit_core::workspace::{Label, Source, Target, Workspace};
use skedit_core::{builtin, check, dirs, findings};
use std::collections::{BTreeMap, HashSet};
use std::io::{ErrorKind, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::{env, fs};

const HELP: &str = "\
ske - manage buck2, Bazel and Cargo projects

  ske new <folder> [-t rust:binary]            Create a workspace with a first project
      [-p apps/<name>] [--empty] [--engine buck2|cargo]
  ske tree [project]                           Show projects, their files and dependencies

  ske project new <folder> -t <template>       Create a project, or add a target to one
      [-N name] [-d dependency]...
  ske project mv <folder> <folder>             Move it and update everyone who uses it
  ske project rename <target> <name>           Rename a target everywhere
  ske project rm <project> [--force] [--delete]

  ske file add <path>... [-p project] [-c category]
                                               Add files to the build, creating new ones
  ske file mv <path> <path>
  ske file rm <path>... [-p project] [--delete]
                                               Take files out of the build

  ske dep add <project> <dependency>...
  ske dep rm <project> <dependency>...
  ske dep ls <project> [--all]

  ske package search <text>                    Look on crates.io
  ske package info <name>[@version]            Its features, and links
  ske package add <project> <name>[@version]... [-F features] [--no-default-features]
                                               Get a crate and let a project use it
  ske package off <name> <feature>...          Turn features off
  ske package rm <name>... [--force]
  ske package ls | update | sync               sync writes the build rules again

  ske build|test|run [project]... [-- args]
  ske fmt [path]... [--check]                  Format build files
  ske check [project | file]... [--fix]        Run clippy and its like, and find missing
                                               and unused dependencies. --fix does what
                                               is sure, and adds what is missing

  ske template ls | show <name> | check <folder>
  ske template find <words | @someone>         Look on GitHub for languages people share
  ske template add <folder | git url | github:user/repo[/folder]>[@ref] [--yes]
  ske template update [name]... [--yes] | rm <name> | restore [name]
  ske template use <file> <name>               Which one decides for files like this

  ske profile                                  Show what is in yours
  ske profile new                              Make one from the languages you have
  ske profile use github:<name> [--yes]        Get all that someone uses, or you do
  ske profile update [--yes] | rm [--yes]

  ske syntax show <file>                       Every token, and which rule made it
  ske syntax test <file | folder>...           Check colours against comments like
                                               `//  ^^^ keyword` below a line
  ske syntax names <file>                      What a file defines, and what it links to
  ske syntax graph <name>                      Who defines it, uses it, and what it uses

A project is a folder with a build file. Name one by folder, name or label:
libs/greet, greet and //libs/greet:greet are the same thing.

  -n, --dry-run    Say what would happen, change nothing
  -h, --help       Show this
  -V, --version    Show the version
";

type Res<T = ()> = Result<T, String>;

fn main() -> ExitCode {
    match Args::parse(env::args().skip(1)).and_then(run) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("ske: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Ctx {
    args: Args,
    cwd: PathBuf,
    templates: Arc<Templates>,
}

fn run(args: Args) -> Res<ExitCode> {
    if args.has("--version") {
        say!("ske {}", env!("CARGO_PKG_VERSION"));
        return Ok(ExitCode::SUCCESS);
    }
    if args.has("--help") || args.words.is_empty() || args.words[0] == "help" {
        say!("{}", HELP.trim_end());
        return Ok(ExitCode::SUCCESS);
    }
    let cwd = env::current_dir().map_err(|e| format!("no current folder: {e}"))?;
    let templates = Templates::load();
    for e in &templates.errors {
        eprintln!("ske: skipping a template. {e}");
    }
    let c = Ctx { cwd, templates: Arc::new(templates), args };
    let words: Vec<&str> = c.args.words.iter().map(String::as_str).collect();
    match &words[..] {
        ["new", dir] => c.new_workspace(dir)?,
        ["tree" | "ls"] => c.tree(None)?,
        ["tree" | "ls", which] => c.tree(Some(which))?,
        ["project", "ls"] => c.projects()?,
        ["project", "new", dir] => c.project_new(dir)?,
        ["project", "mv", from, to] | ["file", "mv", from, to] => {
            let ws = c.workspace()?;
            c.finish(&ws, ops::rename(&ws, &c.path(from), &c.path(to))?)?;
        }
        ["project", "rename", which, name] => {
            let ws = c.workspace()?;
            c.finish(&ws, ops::rename_target(&ws, &c.label(&ws, which)?, name)?)?;
        }
        ["project", "rm", which] => {
            let ws = c.workspace()?;
            let (force, delete) = (c.args.has("--force"), c.args.has("--delete"));
            let plan = ops::remove_target(&ws, &c.label(&ws, which)?, force, delete);
            let hint = |e: String| {
                if e.contains("still used") {
                    format!("{e}. Use --force to cut them loose")
                } else {
                    e
                }
            };
            c.finish(&ws, plan.map_err(hint)?)?;
        }
        ["file", "add", paths @ ..] if !paths.is_empty() => c.file_add(paths)?,
        ["file", "rm", paths @ ..] if !paths.is_empty() => c.file_rm(paths)?,
        ["dep", "add", from, to @ ..] if !to.is_empty() => c.deps(from, to, ops::add_dep)?,
        ["dep", "rm", from, to @ ..] if !to.is_empty() => c.deps(from, to, ops::remove_dep)?,
        ["dep", "ls", which] => c.dep_ls(which)?,
        ["package", rest @ ..] => c.package(rest)?,
        ["fmt", paths @ ..] => return c.fmt(paths),
        ["check", which @ ..] => return c.check(which),
        ["build", which @ ..] => return c.build(Verb::Build, which),
        ["test", which @ ..] => return c.build(Verb::Test, which),
        ["run", which @ ..] => return c.build(Verb::Run, which),
        ["template" | "language", rest @ ..] => c.template(rest)?,
        ["profile", rest @ ..] => c.profile(rest)?,
        ["syntax", rest @ ..] => c.syntax(rest)?,
        _ => return Err(format!("do not know how to \"{}\". See ske --help", words.join(" "))),
    }
    Ok(ExitCode::SUCCESS)
}

impl Ctx {
    fn path(&self, p: &str) -> PathBuf {
        ops::resolve(&self.cwd, Path::new(p))
    }

    fn workspace(&self) -> Res<Workspace> {
        let ws = Workspace::open(&self.cwd, self.templates.clone());
        if ws.has_projects() {
            return Ok(ws);
        }
        Err("not in a workspace. Create one with: ske new <folder>".into())
    }

    fn label(&self, ws: &Workspace, which: &str) -> Res<Label> {
        Ok(ws.find(which, &self.cwd)?.1.label.clone())
    }

    /// Applies a plan and says what it did.
    fn finish(&self, _ws: &Workspace, plan: Plan) -> Res {
        let dry = self.args.has("--dry-run");
        if !dry {
            plan.apply()?;
        }
        for n in &plan.notes {
            say!("{}{n}", if dry { "would: " } else { "" });
        }
        Ok(())
    }

    fn new_workspace(&self, dir: &str) -> Res {
        let spec = self.args.get("--template").unwrap_or("rust:binary");
        let root = self.path(dir);
        let folder =
            self.args.get("--project").map_or_else(|| ops::first_project(&root), String::from);
        let first = (!self.args.has("--empty")).then_some((folder.as_str(), spec));
        let engine = match self.args.get("--engine") {
            Some(e) => Engine::from_name(e).ok_or(format!("\"{e}\" is not buck2 or cargo"))?,
            None => ops::usual_engine(),
        };
        if let Some((_, spec)) = first {
            self.templates.project(spec, engine)?;
        }
        if self.args.has("--dry-run") {
            say!("would: create a workspace for {} in {}", engine.name(), root.display());
            return Ok(());
        }
        let (_, plan) = ops::new_workspace(&root, engine, self.templates.clone(), first)?;
        plan.notes.iter().for_each(|n| say!("{n}"));
        Ok(())
    }

    fn project_new(&self, dir: &str) -> Res {
        let ws = self.workspace()?;
        let Some(spec) = self.args.get("--template") else {
            return Err("which kind? Pass -t <template>, see: ske template ls".into());
        };
        let path = self.path(dir);
        let rel = path.strip_prefix(&ws.root).map_err(|_| {
            format!("{} is outside the workspace {}", path.display(), ws.root.display())
        })?;
        let deps: Vec<Label> =
            self.args.all("--dep").map(|d| self.label(&ws, d)).collect::<Res<_>>()?;
        let rel = skedit_core::workspace::slashed(rel);
        self.finish(&ws, ops::new_project(&ws, &rel, spec, self.args.get("--name"), &deps)?)
    }

    fn file_add(&self, paths: &[&str]) -> Res {
        for p in paths {
            // Read again each time, so every file sees the ones before it.
            let ws = self.workspace()?;
            let path = self.path(p);
            let to = match self.args.get("--project") {
                Some(which) => self.label(&ws, which)?,
                None => {
                    let guess = ops::best_target(&ws, &path).map(|t| t.label.clone());
                    guess
                        .ok_or(format!("no project around {p} takes this file. Pick one with -p"))?
                }
            };
            self.finish(&ws, ops::add_file(&ws, &to, &path, self.args.get("--category"))?)?;
        }
        Ok(())
    }

    fn file_rm(&self, paths: &[&str]) -> Res {
        for p in paths {
            let ws = self.workspace()?;
            let only = self.args.get("--project").map(|w| self.label(&ws, w)).transpose()?;
            let path = self.path(p);
            // A file can be gone already and still be listed.
            let listed = !ws.owners(&path).is_empty();
            if !path.exists() && !listed {
                return Err(format!("{p} does not exist"));
            }
            let delete = self.args.has("--delete") && path.exists();
            self.finish(&ws, ops::remove(&ws, &path, only.as_ref(), delete)?)?;
        }
        Ok(())
    }

    fn deps(
        &self,
        from: &str,
        to: &[&str],
        op: fn(&Workspace, &Label, &Label) -> Result<Plan, String>,
    ) -> Res {
        for t in to {
            let ws = self.workspace()?;
            let from = self.label(&ws, from)?;
            // Something we no longer have can still be removed by its label.
            let to = self.label(&ws, t).or_else(|e| {
                let (_, target) = ws.target(&from).ok_or(e.clone())?;
                target.deps.iter().find(|d| d.raw == *t).map(|d| d.label.clone()).ok_or(e)
            })?;
            self.finish(&ws, op(&ws, &from, &to)?)?;
        }
        Ok(())
    }

    fn dep_ls(&self, which: &str) -> Res {
        let ws = self.workspace()?;
        let (_, t) = ws.find(which, &self.cwd)?;
        if self.args.has("--all") {
            ws.closure(&t.label).iter().skip(1).for_each(|l| say!("{l}"));
        } else {
            t.deps.iter().for_each(|d| say!("{}", d.label));
        }
        Ok(())
    }

    fn projects(&self) -> Res {
        let ws = self.workspace()?;
        for p in &ws.projects {
            if let Some(e) = &p.error {
                say!("{:<40} broken: {}:{e}", p.dir, ws.relative(&p.build_file));
            }
            for t in p.targets.iter().filter(|_| p.packages.is_none()) {
                say!("{:<40} {:<8} {}", t.label.to_string(), t.kind.name(), t.call);
            }
        }
        Ok(())
    }

    fn tree(&self, which: Option<&str>) -> Res {
        let ws = self.workspace()?;
        let only = which.map(|w| self.label(&ws, w)).transpose()?;
        say!("{} ({})", ws.root.display(), ws.engine.name());
        for p in &ws.projects {
            let shown: Vec<&Target> =
                p.targets.iter().filter(|t| only.as_ref().is_none_or(|o| *o == t.label)).collect();
            if let (Some(e), None) = (&p.error, &only) {
                say!("\n{}  (broken)\n  {}:{e}", p.dir, ws.relative(&p.build_file));
            }
            if let Some(from) = ws.packages_in(p) {
                let all: Vec<&Label> =
                    shown.iter().filter(|t| !ws.is_internal(p, t)).map(|t| &t.label).collect();
                if !all.is_empty() {
                    say!("\n{}  from {}", p.dir, from.name);
                }
                all.iter().for_each(|l| say!("  {} {}", l.name, packages::version(&ws, l)));
                continue;
            }
            for t in shown {
                say!("\n{}  {} [{}]", t.label, t.kind.name(), t.call);
                let mut groups: BTreeMap<usize, (String, Vec<&Source>)> = BTreeMap::new();
                let cats = ops::categories(&ws, t);
                for s in &t.sources {
                    let i = cats.iter().position(|(c, _)| c.name == s.category);
                    let name = i.map_or(s.category.clone(), |i| cats[i].0.label.clone());
                    groups.entry(i.unwrap_or(99)).or_insert((name, vec![])).1.push(s);
                }
                for (name, files) in groups.values() {
                    say!("  {name}");
                    for s in files {
                        let note = if s.missing { "  (missing)" } else { "" };
                        say!("    {}{note}", s.path);
                    }
                }
                if !t.deps.is_empty() {
                    say!("  Depends on");
                    for d in &t.deps {
                        let known = ws.target(&d.label).is_some() || !d.label.cell.is_empty();
                        say!("    {}{}", d.label, if known { "" } else { "  (missing)" });
                    }
                }
            }
        }
        Ok(())
    }

    fn fmt(&self, paths: &[&str]) -> Res<ExitCode> {
        let ws = Workspace::open(&self.cwd, self.templates.clone());
        let mut files = Vec::new();
        let ours = ws.projects.iter().filter(|p| p.packages.is_none());
        let ours: Vec<&PathBuf> = ours.map(|p| &p.build_file).collect();
        if paths.is_empty() {
            files.extend(ours.iter().copied().cloned());
        }
        for p in paths {
            let path = self.path(p);
            if path.is_dir() {
                files.extend(ours.iter().filter(|f| f.starts_with(&path)).copied().cloned());
            } else {
                files.push(path);
            }
        }
        let plan = ops::format(&ws, &files)?;
        if self.args.has("--check") {
            for w in plan.writes.keys() {
                say!("needs formatting: {}", ws.relative(w));
            }
            return Ok(if plan.writes.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE });
        }
        self.finish(&ws, plan)?;
        Ok(ExitCode::SUCCESS)
    }

    fn check(&self, which: &[&str]) -> Res<ExitCode> {
        let mut ws = Workspace::open(&self.cwd, self.templates.clone());
        let mut checks: Vec<check::Check> = Vec::new();
        let mut only: Vec<PathBuf> = Vec::new();
        for w in which {
            let path = self.path(w);
            let new = if path.is_file() {
                let new = check::for_file(&ws, &path);
                let links = ws.language(&path).is_some_and(|l| !l.syntax.links.is_empty());
                if new.is_empty() && !links {
                    return Err(format!("no template says how to check {w}"));
                }
                only.push(path);
                new
            } else {
                let (p, _) = ws.find(w, &self.cwd)?;
                only.push(ws.root.join(&p.dir));
                check::for_project(&ws, Some(p))
            };
            checks.extend(new);
        }
        if which.is_empty() {
            if !ws.has_projects() {
                return Err("not in a workspace. Name the files to check".into());
            }
            checks = check::for_project(&ws, None);
        }
        let mut found: Vec<findings::Finding> = Vec::new();
        let mut trouble: Vec<String> = Vec::new();
        for c in &checks {
            match c.run(&AtomicBool::new(false)) {
                Ok(new) => found.extend(new),
                Err(e) => {
                    let e = format!("{}: {e}", c.checker.name);
                    if !trouble.contains(&e) {
                        trouble.push(e);
                    }
                }
            }
        }
        found.extend(links::check(&ws, &Shelf::of(&ws), &Names::of(&ws, &Names::default())));
        found.sort_by(|a, b| (&a.path, a.at.start).cmp(&(&b.path, b.at.start)));
        found.dedup();
        // Checking a project checks what it needs as well.
        found.retain(|f| only.is_empty() || only.iter().any(|o| f.path.starts_with(o)));
        if self.args.has("--fix") {
            let mut files: BTreeMap<PathBuf, Vec<_>> = BTreeMap::new();
            for f in found.iter().filter(|f| f.fixes.iter().any(|x| x.safe)) {
                files.entry(f.path.clone()).or_default().push(f);
            }
            for (path, all) in &files {
                let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
                let (new, n) = findings::apply(&text, findings::sure(all.iter().copied()));
                let n = if n == 1 { "1 fix".into() } else { format!("{n} fixes") };
                if self.args.has("--dry-run") {
                    say!("would: {n} in {}", ws.relative(path));
                } else {
                    ops::write_atomic(path, new.as_bytes()).map_err(|e| e.to_string())?;
                    say!("{n} in {}", ws.relative(path));
                }
            }
            found.retain(|f| !f.fixes.iter().any(|x| x.safe));
            let mut done: HashSet<findings::Way> = HashSet::new();
            let mut left = Vec::new();
            for f in found {
                // With more than one to pick from, that is up to a person.
                let [way @ findings::Way::Depend { .. }] = &f.ways[..] else {
                    left.push(f);
                    continue;
                };
                if done.contains(way) {
                    continue;
                }
                match way.plan(&ws).expect("this one has a plan") {
                    Ok(plan) => {
                        done.insert(way.clone());
                        self.finish(&ws, plan)?;
                        ws.reload();
                    }
                    Err(e) => {
                        trouble.push(e);
                        left.push(f);
                    }
                }
            }
            found = left;
        }
        found.iter().for_each(|f| say!("{}", findings::show(f, &ws.root)));
        trouble.iter().for_each(|t| eprintln!("ske: {t}"));
        let bad = found.iter().any(|f| f.severity == findings::Severity::Error);
        Ok(if bad || !trouble.is_empty() { ExitCode::FAILURE } else { ExitCode::SUCCESS })
    }

    fn build(&self, verb: Verb, which: &[&str]) -> Res<ExitCode> {
        let ws = self.workspace()?;
        let mut labels = which.iter().map(|w| self.label(&ws, w)).collect::<Res<Vec<_>>>()?;
        if verb == Verb::Run && labels.is_empty() {
            let programs: Vec<_> = ws.targets().filter(|(_, t)| t.kind == Kind::Binary).collect();
            match &programs[..] {
                [(_, one)] => labels.push(one.label.clone()),
                [] => return Err("there is no program to run".into()),
                many => {
                    let all: Vec<_> = many.iter().map(|(_, t)| t.label.to_string()).collect();
                    return Err(format!("run which one? {}", all.join(", ")));
                }
            }
        }
        let mut cmd = build::command(&ws, verb, &labels, &self.args.rest);
        let status =
            cmd.status().map_err(|e| format!("could not run {}: {e}", ws.engine.name()))?;
        Ok(ExitCode::from(status.code().map_or(1, |c| c.clamp(0, 255) as u8)))
    }

    fn package(&self, words: &[&str]) -> Res {
        let mut ws = self.workspace()?;
        // The project decides where from. Without one, there is mostly one choice.
        let to = match words {
            ["add", project, _, ..] => Some(self.label(&ws, project)?),
            _ => None,
        };
        let only = self.args.get("--template").map(|t| {
            let t = self.templates.get(t).ok_or(format!("no template called \"{t}\""))?;
            // The workspace decides which, where a template has several.
            t.packages(ws.engine).cloned().ok_or(format!("{} has no packages to offer", t.name))
        });
        let from = match (&to, only) {
            (Some(l), _) => {
                let (_, t) = ws.target(l).ok_or(format!("no target {l}"))?;
                ws.registry(t).cloned().ok_or(format!(
                    "skedit does not know where {l} ({}) could get packages from",
                    t.call
                ))?
            }
            (_, Some(from)) => from?,
            _ => {
                let all: Vec<_> = ws.registries().cloned().collect();
                match &all[..] {
                    [one] => one.clone(),
                    [] => return Err("no template here has packages to offer".into()),
                    _ => return Err("which kind? Pass -t <template>".into()),
                }
            }
        };
        let features = self.args.get("--features").unwrap_or_default().replace(' ', "");
        let changes: Vec<Change> = match words {
            ["search", text @ ..] if !text.is_empty() => {
                for f in packages::search(&from, &ws.root, &text.join(" "))? {
                    say!("{:<28} {:<10} {}", f.name, f.version, f.about);
                }
                return Ok(());
            }
            ["info", name] => {
                let (name, version) = name.split_once('@').unwrap_or((name, ""));
                if packages::unknown(&ws, &from).is_some() && packages::learn(&ws, &from).is_ok() {
                    ws.reload();
                }
                // Of one that is here already, the version that is here.
                let here = ws.known.get(&packages::label(&ws, &from, name));
                let version = match version {
                    "" => here.map_or("", |k| k.version.as_str()),
                    v => v,
                };
                let i = info::ask(&from, &ws.root, name, version)?;
                say!("{} {}  {}\n{}\n", i.name, i.version, i.license, i.about);
                i.links.iter().for_each(|l| say!("{:<14} {}", l.label, l.url));
                let picked = match here {
                    Some(k) => k.features.clone(),
                    None => vec![info::DEFAULT.to_string()],
                };
                let on = i.turned_on(&picked);
                if !i.features.is_empty() {
                    let when = if here.is_some() { "on" } else { "on without asking" };
                    say!("\nFeatures. The ones with * are {when}.");
                }
                let mut plumbing = false;
                for f in &i.features {
                    if f.is_plumbing() && !plumbing {
                        plumbing = true;
                        say!("\nPackages it can use:");
                    }
                    let mark = if on.contains_key(f.name.as_str()) { "*" } else { " " };
                    let effect = f.effect(&i);
                    let about = f.about.replace('\n', " ");
                    let about = if about.is_empty() { &effect } else { &about };
                    say!("{}", format!("{mark} {:<22} {about}", f.name).trim_end());
                }
                return Ok(());
            }
            [] | ["ls"] => {
                for l in packages::list(&ws, &from) {
                    let users: Vec<String> =
                        ws.dependents(l).iter().map(|t| t.label.to_string()).collect();
                    say!("{:<28} {:<10} {}", l.name, packages::version(&ws, l), users.join(" "));
                }
                return Ok(());
            }
            ["add", _, names @ ..] if !names.is_empty() => names
                .iter()
                .map(|n| {
                    let (name, version) = n.split_once('@').unwrap_or((n, ""));
                    let (name, version) = (name.to_string(), version.to_string());
                    let (features, to) = (features.clone(), to.clone());
                    let defaults = self.args.has("--no-default-features").then_some(false);
                    Change::Add { name, version, features, without: vec![], defaults, to }
                })
                .collect(),
            ["off", name, gone @ ..] if !gone.is_empty() => {
                if packages::unknown(&ws, &from).is_some() && packages::learn(&ws, &from).is_ok() {
                    ws.reload();
                }
                if ws.target(&packages::label(&ws, &from, name)).is_none() {
                    return Err(format!("{name} is not here"));
                }
                let usual = gone.contains(&info::DEFAULT);
                let gone = gone.iter().filter(|f| **f != info::DEFAULT);
                vec![Change::Add {
                    name: name.to_string(),
                    version: String::new(),
                    features: String::new(),
                    without: gone.map(|f| f.to_string()).collect(),
                    defaults: usual.then_some(false),
                    to: None,
                }]
            }
            ["rm", names @ ..] if !names.is_empty() => {
                for n in names {
                    let users = ws.dependents(&packages::label(&ws, &from, n));
                    if !users.is_empty() && !self.args.has("--force") {
                        let users: Vec<_> = users.iter().map(|t| t.label.to_string()).collect();
                        return Err(format!(
                            "{n} is still used by {}. Use --force to take it out there too",
                            users.join(", ")
                        ));
                    }
                }
                names.iter().map(|n| Change::Remove { name: n.to_string() }).collect()
            }
            ["update"] => vec![Change::Update],
            ["sync"] => vec![Change::Sync],
            _ => return Err("see ske --help for what packages can do".into()),
        };
        for c in changes {
            if self.args.has("--dry-run") {
                say!("would: {c:?}");
                continue;
            }
            let mut tell = |l: String| eprintln!("{l}");
            let done = packages::change(&mut ws, &from, &c, &AtomicBool::new(false), &mut tell)?;
            say!("{done}");
        }
        Ok(())
    }

    fn template(&self, words: &[&str]) -> Res {
        let get = |n: &str| self.templates.get(n).ok_or(format!("no template called \"{n}\""));
        match words {
            [] | ["ls"] => {
                for t in self.templates.all.iter().filter(|t| !t.projects.is_empty()) {
                    say!("{t}");
                    for p in &t.projects {
                        say!("  {:<20} {}", format!("{}:{}", t.name, p.name), p.label);
                    }
                }
                let langs = self.templates.all.iter().filter(|t| t.projects.is_empty());
                for t in langs {
                    say!("{t}");
                }
            }
            ["show", name] => show(get(name)?),
            ["check", dir] => {
                let t = Template::load(&self.path(dir))?;
                show(&t);
                t.mistakes.iter().for_each(|m| say!("  mistake: {m}"));
                match t.warnings.len() + t.mistakes.len() {
                    0 => {}
                    1 => return Err("1 problem".into()),
                    n => return Err(format!("{n} problems")),
                }
            }
            ["find", text @ ..] if !text.is_empty() => {
                let text = text.join(" ");
                let hits = share::find(&text)?;
                if hits.is_empty() {
                    say!("Nobody shares anything like \"{text}\" yet");
                    return Ok(());
                }
                let width = hits.iter().map(|h| h.source.len()).max().unwrap_or(0).min(50);
                for h in &hits {
                    let stars = if h.stars > 0 { format!("  * {}", h.stars) } else { "".into() };
                    say!("{:<width$}  {}{stars}", h.source, h.about);
                }
                say!("\nTo use one: ske template add {}", hits[0].source);
            }
            ["add", source] => self.add(share::fetch(source)?)?,
            ["use", file, name] => {
                let path = self.path(file);
                let mut all = (*self.templates).clone();
                let know: Vec<String> =
                    all.languages(&path).iter().map(|(t, _)| t.name.clone()).collect();
                if !know.iter().any(|k| k == name) {
                    return Err(match know.len() {
                        0 => format!("no template knows {file}"),
                        _ => format!("these know {file}: {}", know.join(", ")),
                    });
                }
                all.choose(&path, name).map_err(|e| e.to_string())?;
                let like = all.like(&path).unwrap_or_default();
                say!("{name} decides how {like} files work from now on");
            }
            ["update", names @ ..] => {
                let from_git = |t: &&Template| t.origin == Origin::Shared;
                let which: Vec<&Template> = match names {
                    [] => self.templates.all.iter().filter(from_git).collect(),
                    names => names.iter().map(|n| get(n)).collect::<Res<_>>()?,
                };
                if which.is_empty() {
                    say!("No templates came from git, nothing to update");
                }
                for t in which {
                    self.update(&t.name, |agreed| share::update(t, agreed))?;
                }
            }
            ["rm", name] => {
                let t = get(name)?;
                fs::remove_dir_all(&t.dir).map_err(|e| format!("{}: {e}", t.dir.display()))?;
                say!("Removed {}", dirs::shorten(&t.dir));
            }
            ["restore"] | ["restore", _] => {
                let only = words.get(1).copied();
                let mut names = Vec::new();
                for kind in ["proj_templates", "lang_templates"] {
                    names.extend(builtin::install(kind, only).map_err(|e| e.to_string())?);
                }
                if names.is_empty() {
                    return Err("skedit does not come with that template".into());
                }
                say!("Restored {}", names.join(", "));
            }
            _ => return Err("see ske --help for what templates can do".into()),
        }
        Ok(())
    }

    /// Installs a template, after a look at what it would run.
    fn add(&self, new: Fetched) -> Res {
        show(&new.template);
        let harmless = !new.is_remote || new.template.commands().is_empty();
        if !harmless && !self.args.has("--yes") && !sure("Add it?")? {
            say!("{}: not added", new.template.name);
            return Ok(());
        }
        let t = new.install()?;
        say!("Installed in {}", dirs::shorten(&t.dir));
        Ok(())
    }

    fn update(&self, name: &str, go: impl Fn(Option<&str>) -> Res<Updated>) -> Res {
        let mut done = go(None)?;
        if let Updated::Asks { commands, version } = &done {
            say!("The new version of {name} runs programs this one does not:");
            commands.iter().for_each(|c| say!("    {}", share::clean(c)));
            if !self.args.has("--yes") && !sure("Update it?")? {
                say!("{name}: left as it was");
                return Ok(());
            }
            done = go(Some(version))?;
        }
        match done {
            Updated::Done(what) => say!("{what}"),
            Updated::Asks { .. } => say!("{name}: it changed again just now. Try once more"),
        }
        Ok(())
    }

    fn profile(&self, words: &[&str]) -> Res {
        let mine = || {
            Profile::mine().unwrap_or_else(|| {
                Err("you have no profile here. See: ske profile new, ske profile use".into())
            })
        };
        match words {
            [] | ["show"] => {
                let p = mine()?;
                say!("{}", dirs::shorten(&p.dir));
                if let Some(s) = share::source_of(&p.dir) {
                    say!("from {s}");
                }
                let missing = p.missing(&self.templates);
                for l in &p.languages {
                    let gone =
                        if missing.contains(l) { "  (not here: ske template add)" } else { "" };
                    say!("  {l}{gone}");
                }
                if let Some(why) = p.only_here() {
                    say!("{why}");
                }
            }
            ["new"] => {
                let p = share::new_profile(&self.templates)?;
                say!("Your profile is in {}", dirs::shorten(&p.dir));
                p.languages.iter().for_each(|l| say!("  {l}"));
                say!("\nMake an empty repository called skedit on https://github.com/new, then:\n");
                say!("{}", share::how_to_publish(&p.dir).trim_end());
            }
            ["use", source] => {
                let plan = share::fetch_profile(source)?;
                plan.templates().for_each(show);
                plan.trouble.iter().for_each(|t| say!("Could not get: {t}"));
                let harmless = plan.templates().all(|t| t.commands().is_empty());
                if !harmless && !self.args.has("--yes") && !sure("Use this profile?")? {
                    say!("Nothing was changed");
                    return Ok(());
                }
                let n = plan.templates().count();
                let said = plan.install()?;
                said.iter().for_each(|s| say!("{s}"));
                say!("Your profile is in {}, with {n} languages", dirs::shorten(&dirs::profile()));
            }
            ["update"] => {
                let p = mine()?;
                self.update("profile", |agreed| p.update(agreed))?;
                for source in mine()?.missing(&self.templates) {
                    say!("\nNew in your profile: {source}");
                    match share::fetch(&source).and_then(|f| self.add(f)) {
                        Ok(()) => {}
                        Err(e) => say!("{e}"),
                    }
                }
            }
            ["rm"] => {
                let p = mine()?;
                if let Some(why) = p.only_here()
                    && !self.args.has("--yes")
                {
                    say!("{why}");
                    if !sure("Remove it anyway?")? {
                        return Ok(());
                    }
                }
                fs::remove_dir_all(&p.dir).map_err(|e| format!("{}: {e}", p.dir.display()))?;
                say!("Removed {}", dirs::shorten(&p.dir));
            }
            _ => return Err("see ske --help for what profiles can do".into()),
        }
        Ok(())
    }
}

/// Asks on the terminal. Without one, nobody can say yes.
fn sure(question: &str) -> Res<bool> {
    if !std::io::stdin().is_terminal() {
        return Err("nothing was changed. With --yes it goes on without asking".into());
    }
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).map_err(|e| e.to_string())?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}

fn show(t: &Template) {
    say!("{}", share::clean(&t.to_string()));
    say!("  {}", dirs::shorten(&t.dir));
    for c in &t.categories {
        say!("  files     {:<14} {} in {}/", c.name, c.exts.join(" "), c.dir);
    }
    for r in &t.rules {
        let files: Vec<_> = r.files.iter().map(|(c, a)| format!("{c} -> {a}")).collect();
        say!("  rule      {:<14} {} ({})", r.call, r.kind.name(), files.join(", "));
    }
    for p in &t.projects {
        say!("  project   {:<14} {}", p.name, p.label);
    }
    for p in &t.packages {
        say!("  packages  {:<14} {} in {}/", p.name, p.label, p.dir);
    }
    for c in &t.checkers {
        say!("  checker   {:<14} {}", c.name, c.language);
    }
    for l in &t.languages {
        say!("  language  {:<14} {}", l.name, l.exts.join(" "));
    }
    let commands = t.commands();
    if !commands.is_empty() {
        say!("  The editor will run these programs:");
        commands.iter().for_each(|c| say!("    {}", share::clean(c)));
    }
    t.warnings.iter().for_each(|w| say!("  warning: {w}"));
}

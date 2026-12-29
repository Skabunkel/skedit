//! Running checkers: clippy, shellcheck and whatever else templates know.

use crate::findings::{self, Finding, Severity};
use crate::template::{Checker, Format, Language, Place, Scope, fill};
use crate::workspace::{Project, Target, Workspace};
use std::collections::HashSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

/// One run of a checker.
#[derive(Clone, Debug)]
pub struct Check {
    pub checker: Checker,
    /// What it is about: a target, a project, a file or everything.
    pub about: String,
    /// The files and folders this has the last word on.
    pub covers: Vec<PathBuf>,
    command: Vec<String>,
    root: PathBuf,
}

/// Why there are no findings.
#[derive(Clone, Debug, PartialEq)]
pub enum Trouble {
    Stopped,
    /// The program is not there. With how to get it, if anyone knows.
    Missing(String, String),
    Failed(String),
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Trouble::Stopped => f.write_str("stopped"),
            Trouble::Missing(p, how) if how.is_empty() => write!(f, "{p} is not installed"),
            Trouble::Missing(p, how) => write!(f, "{p} is not installed. Get it with: {how}"),
            Trouble::Failed(why) => f.write_str(why),
        }
    }
}

impl PartialEq for Check {
    fn eq(&self, o: &Check) -> bool {
        self.checker.name == o.checker.name && self.about == o.about
    }
}

impl Check {
    /// Findings of an earlier run with the same name are out of date.
    pub fn name(&self) -> String {
        format!("{} {}", self.checker.name, self.about)
    }

    /// Runs it, and waits. Set `stop` to give up.
    pub fn run(&self, stop: &AtomicBool) -> Result<Vec<Finding>, Trouble> {
        let c = &self.checker;
        let (out, err, ok) = self.output(stop)?;
        let mut text = out;
        if !c.build.is_empty() {
            if !ok {
                return Err(Trouble::Failed(reason(&err)));
            }
            // The build says where the findings are.
            let files: Vec<PathBuf> =
                text.lines().map(|l| self.root.join(l.trim())).filter(|p| p.is_file()).collect();
            text = files.iter().filter_map(|p| fs::read_to_string(p).ok()).collect();
        }
        let mut found = findings::read(&c.format, &c.name, &text, &self.root);
        // Most checkers call it a failure when they find something.
        if !ok && found.is_empty() && !err.trim().is_empty() {
            return Err(Trouble::Failed(reason(&err)));
        }
        found.retain(|f| f.path.starts_with(&self.root));
        for f in found.iter_mut().filter(|f| f.link.is_empty() && !f.code.is_empty()) {
            f.link = fill(&c.link, &[("code", &f.code)]);
        }
        Ok(found)
    }

    fn output(&self, stop: &AtomicBool) -> Result<(String, String, bool), Trouble> {
        let mut child = Command::new(&self.command[0])
            .args(&self.command[1..])
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| match e.kind() {
                io::ErrorKind::NotFound => {
                    Trouble::Missing(self.command[0].clone(), self.checker.install.clone())
                }
                _ => Trouble::Failed(format!("{}: {e}", self.command[0])),
            })?;
        let out = child.stdout.take().map(|r| thread::spawn(move || all_of(r)));
        let err = child.stderr.take().map(|r| thread::spawn(move || all_of(r)));
        let mut wait = Duration::from_millis(1);
        let status = loop {
            if stop.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Trouble::Stopped);
            }
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) => thread::sleep(wait),
                Err(e) => return Err(Trouble::Failed(e.to_string())),
            }
            wait = (wait * 2).min(Duration::from_millis(40));
        };
        let text = |t: Option<thread::JoinHandle<String>>| {
            t.and_then(|t| t.join().ok()).unwrap_or_default()
        };
        Ok((text(out), text(err), status.success()))
    }
}

fn all_of(mut r: impl Read) -> String {
    let mut raw = Vec::new();
    let _ = r.read_to_end(&mut raw);
    String::from_utf8_lossy(&raw).into_owned()
}

/// The lines that say what went wrong.
fn reason(err: &str) -> String {
    let said: Vec<String> = err.lines().map(crate::build::plain).collect();
    let said: Vec<&str> = said.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    let start = said.iter().position(|l| l.to_lowercase().contains("error"));
    let start = start.unwrap_or(said.len().saturating_sub(3));
    let text = said[start..].iter().take(6).copied().collect::<Vec<_>>().join("\n");
    if text.is_empty() { "it failed without saying why".into() } else { text }
}

fn make(
    ws: &Workspace,
    c: &Checker,
    about: String,
    covers: Vec<PathBuf>,
    vars: &[(&str, &str)],
) -> Check {
    let command = match c.build.as_str() {
        "" => c.command.iter().map(|a| fill(a, vars)).collect(),
        output => {
            let output = fill(output, vars);
            let words = ["buck2", "build", &output, "--show-full-simple-output"];
            words.map(String::from).to_vec()
        }
    };
    Check { checker: c.clone(), about, covers, command, root: ws.root.clone() }
}

fn checkers<'a>(ws: &'a Workspace, lang: &'a str) -> impl Iterator<Item = &'a Checker> {
    let all = ws.templates.all.iter().flat_map(|t| &t.checkers);
    all.filter(move |c| c.language == lang && c.engine.is_none_or(|e| e == ws.engine))
}

fn of_file(ws: &Workspace, c: &Checker, path: &Path) -> Check {
    let file = path.display().to_string();
    make(ws, c, ws.relative(path), vec![path.into()], &[("file", &file)])
}

fn of_all(ws: &Workspace, c: &Checker) -> Check {
    make(ws, c, "everything".into(), vec![ws.root.clone()], &[])
}

fn takes(c: &Checker, path: &Path) -> bool {
    let ext = path.extension().unwrap_or_default();
    c.exts.is_empty() || c.exts.iter().any(|e| ext == e.as_str())
}

fn of_target(ws: &Workspace, c: &Checker, p: &Project, t: &Target) -> Check {
    let (label, dir) = (t.label.to_string(), ws.root.join(&p.dir).display().to_string());
    let about = if c.scope() == Scope::Target { label.clone() } else { format!("//{}", p.dir) };
    let covers = match c.scope() {
        Scope::Target => t.sources.iter().map(|s| Path::new(&dir).join(&s.path)).collect(),
        _ => vec![PathBuf::from(&dir)],
    };
    make(ws, c, about, covers, &[("target", &label), ("project", &dir)])
}

fn is_ours(ws: &Workspace, p: &Project, t: &Target) -> bool {
    p.packages.is_none() && ws.buildable && t.rule.is_some()
}

/// Everything there is to run for one file. It has to be in the build for the
/// checkers that need one.
pub fn for_file(ws: &Workspace, path: &Path) -> Vec<Check> {
    let Some(lang) = ws.language(path) else { return vec![] };
    let owners = ws.owners(path);
    let mut out: Vec<Check> = Vec::new();
    for c in checkers(ws, &lang.name).filter(|c| takes(c, path)) {
        match c.scope() {
            Scope::File => out.push(of_file(ws, c, path)),
            Scope::Workspace if ws.buildable => out.push(of_all(ws, c)),
            Scope::Workspace => {}
            // A file can be in a library and in its tests, but not in many more.
            _ => {
                let ours = owners.iter().filter(|(p, t)| is_ours(ws, p, t));
                out.extend(ours.take(4).map(|(p, t)| of_target(ws, c, p, t)));
            }
        }
    }
    unique(out)
}

/// The same for a project, or for everything when there is none.
pub fn for_project(ws: &Workspace, only: Option<&Project>) -> Vec<Check> {
    let mut out = Vec::new();
    let projects = ws.projects.iter().filter(|p| only.is_none_or(|o| o.dir == p.dir));
    for (p, t) in projects.flat_map(|p| p.targets.iter().map(move |t| (p, t))) {
        if !is_ours(ws, p, t) {
            continue;
        }
        let names = |l: &'_ Language| l.name.clone();
        let langs: HashSet<String> = t
            .sources
            .iter()
            .filter_map(|s| ws.language(&ws.root.join(&p.dir).join(&s.path)).map(names))
            .collect();
        for c in langs.iter().flat_map(|l| checkers(ws, l)) {
            match c.scope() {
                Scope::Workspace => out.push(of_all(ws, c)),
                Scope::File => {
                    for s in &t.sources {
                        let path = ws.root.join(&p.dir).join(&s.path);
                        let same = ws.language(&path).is_some_and(|l| l.name == c.language);
                        if same && takes(c, &path) {
                            out.push(of_file(ws, c, &path));
                        }
                    }
                }
                _ => out.push(of_target(ws, c, p, t)),
            }
        }
    }
    unique(out)
}

fn unique(all: Vec<Check>) -> Vec<Check> {
    let mut seen = HashSet::new();
    all.into_iter().filter(|c| seen.insert(c.name())).collect()
}

/// The text to add to tell a checker to leave something be, and where. `above`
/// is the start of the definition around the finding, when there is one.
pub fn ignore(
    ws: &Workspace,
    text: &str,
    f: &Finding,
    definition: Option<u64>,
) -> Option<findings::Edit> {
    let mut all = ws.templates.all.iter().flat_map(|t| &t.checkers);
    let rustc = matches!(f.source.as_str(), "rustc" | "clippy");
    let c = all.find(|c| c.name == f.source || (rustc && c.format == Format::Rustc))?;
    let i = c.ignore.as_ref()?;
    // Errors of a compiler do not go away because someone asks.
    if f.code.is_empty() || (rustc && f.severity == Severity::Error) {
        return None;
    }
    let mut new = fill(&i.text, &[("code", &f.code)]);
    let place = if i.place == Place::Definition { definition } else { None };
    let at = place.unwrap_or(f.at.start) as usize;
    let start = text.get(..at)?.rfind('\n').map_or(0, |i| i + 1);
    let line = text[start..].split_inclusive('\n').next().unwrap_or("");
    let at = match i.place {
        Place::End => {
            new = format!("  {new}");
            start + line.trim_end().len()
        }
        _ => {
            let lead = &line[..line.len() - line.trim_start().len()];
            let nl = if line.ends_with("\r\n") { "\r\n" } else { "\n" };
            new = format!("{lead}{new}{nl}");
            start
        }
    };
    Some(findings::Edit { at: at as u64..at as u64, text: new })
}

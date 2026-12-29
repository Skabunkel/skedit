//! Templates: how skedit learns about languages.
//!
//! A template is a folder with a `template.star` in it. The file looks like
//! Starlark, but it is only ever *read*. Nothing in it runs, so reading one is
//! enough to know what it does.

use crate::engine::Engine;
use crate::share::{self, Profile};
use crate::starlark::{BuildFile, Expr, Items, Key, Kind as K, NodeKind};
use crate::syntax::{Switches, Syntax};
use crate::{builtin, dirs};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::{fmt, fs, io};

pub const MANIFEST: &str = "template.star";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Binary,
    Library,
    Test,
    Other,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Binary => "binary",
            Kind::Library => "library",
            Kind::Test => "test",
            Kind::Other => "other",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Template {
    pub name: String,
    pub description: String,
    pub origin: Origin,
    pub dir: PathBuf,
    pub languages: Vec<Language>,
    pub categories: Vec<Category>,
    pub rules: Vec<Rule>,
    pub projects: Vec<Project>,
    /// At most one for each engine.
    pub packages: Vec<Packages>,
    pub checkers: Vec<Checker>,
    /// Things we did not understand. Usually typos.
    pub warnings: Vec<String>,
    /// Mistakes in syntax files. The rest of the template works without.
    pub mistakes: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Language {
    pub name: String,
    pub exts: Vec<String>,
    pub filenames: Vec<String>,
    pub indent: String,
    /// The language server command.
    pub lsp: Vec<String>,
    /// How to get it, for people to read. We never run this.
    pub lsp_install: Option<String>,
    /// Sent as `initializationOptions`. Already JSON.
    pub lsp_options: Option<crate::json::Json>,
    /// Which project description to generate for the server, if any.
    pub lsp_project: Option<String>,
    /// Extra compiler flags for that description.
    pub lsp_flags: Vec<String>,
    /// Reads code on stdin, writes it formatted to stdout.
    pub formatter: Vec<String>,
    /// Debug adapters for programs in this language. The first one that starts is
    /// used. `{{tty}}` is the terminal the program is to run in.
    pub debuggers: Vec<Vec<String>>,
    /// Functions a debugger always stops in: where a program goes to die.
    pub stop_in: Vec<String>,
    /// The file that says what it looks like, in the template's folder.
    pub syntax_file: Option<String>,
    pub syntax: Arc<Syntax>,
    /// The syntax file has a mistake in it.
    pub broken: bool,
}

/// A sort of file that can be added to a project.
#[derive(Clone, Debug, Default)]
pub struct Category {
    pub name: String,
    pub label: String,
    pub exts: Vec<String>,
    /// Where new files go, relative to the project.
    pub dir: String,
    /// Initial content for new files, relative to the template.
    pub starter: Option<String>,
    pub module: Option<Module>,
}

/// Where to get packages other people made, and how to have them built.
#[derive(Clone, Debug, Default)]
pub struct Packages {
    /// The place they come from: `crates.io`.
    pub name: String,
    /// What one is called: `crate`.
    pub label: String,
    /// The folder, from the root, with the list of packages and their rules.
    pub dir: String,
    /// The list, in that folder.
    pub manifest: String,
    /// What to start that folder with.
    pub files: PathBuf,
    pub engine: Option<Engine>,
    // Commands. All but `search` run in `dir`.
    pub search: Vec<String>,
    /// Prints what `cargo info` prints.
    pub info: Vec<String>,
    /// Where comments say what features are for: paths to a `Cargo.toml`.
    pub described_in: Vec<String>,
    pub add: Vec<String>,
    pub remove: Vec<String>,
    pub update: Vec<String>,
    /// Prints what `cargo metadata` prints.
    pub metadata: Vec<String>,
    /// Writes the build file.
    pub sync: Vec<String>,
    /// Files to write, unless they exist, for packages with a build script.
    pub build_scripts: Vec<(String, String)>,
    /// How to get the programs above, for people to read. We never run this.
    pub install: Vec<(String, String)>,
}

/// A program that finds mistakes: clippy, shellcheck.
#[derive(Clone, Debug)]
pub struct Checker {
    pub name: String,
    /// The language of the files it is for.
    pub language: String,
    /// Only for some of that language's files.
    pub exts: Vec<String>,
    pub engine: Option<Engine>,
    /// An output to build that has the findings in it: `{{target}}[clippy.json]`.
    pub build: String,
    /// Or a command that prints them.
    pub command: Vec<String>,
    pub format: Format,
    /// The page about a rule. `{{code}}` is its name.
    pub link: String,
    pub ignore: Option<Ignore>,
    /// How to get it, for people to read.
    pub install: String,
}

/// How the output of a checker is written.
#[derive(Clone, Debug, PartialEq)]
pub enum Format {
    /// JSON lines from rustc, clippy or cargo.
    Rustc,
    Sarif,
    /// Lines like this pattern: `<file>:<line>:<column>: <severity>: <message>`.
    Lines(String),
}

/// How to tell a checker to leave something be.
#[derive(Clone, Debug)]
pub struct Ignore {
    pub text: String,
    pub place: Place,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// On the line above the function it is in.
    Definition,
    /// On the line above.
    Above,
    /// At the end of the line.
    End,
}

/// How much a checker looks at in one go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scope {
    File,
    Target,
    Project,
    Workspace,
}

impl Checker {
    /// What the command speaks of is what it is about.
    pub fn scope(&self) -> Scope {
        let has = |v: &str| self.build.contains(v) || self.command.iter().any(|a| a.contains(v));
        match () {
            _ if has("{{file}}") => Scope::File,
            _ if has("{{target}}") => Scope::Target,
            _ if has("{{project}}") => Scope::Project,
            _ => Scope::Workspace,
        }
    }
}

fn checker(a: &mut Args) -> Res<Checker> {
    let line = a.line;
    let wrong = |what: &str| Err(format!("line {line}: checker(): {what}"));
    let c = Checker {
        name: a.need("name")?,
        language: a.need("language")?,
        exts: a.strs("exts")?,
        engine: a.engine()?,
        build: a.text("build")?,
        command: a.strs("command")?,
        format: match (a.need("format")?.as_str(), a.str("match")?) {
            ("rustc", None) => Format::Rustc,
            ("sarif", None) => Format::Sarif,
            ("lines", Some(m)) => Format::Lines(m),
            ("lines", None) => return wrong("lines need `match`"),
            _ => return wrong("`format` is \"rustc\", \"sarif\", or \"lines\" with `match`"),
        },
        link: a.text("link")?,
        ignore: match a.pairs("ignore")? {
            all if all.is_empty() => None,
            all => {
                let get = |k: &str| all.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
                let place = match get("place") {
                    Some("definition") => Place::Definition,
                    Some("above") | None => Place::Above,
                    Some("end") => Place::End,
                    _ => return wrong("`place` is \"definition\", \"above\" or \"end\""),
                };
                let Some(text) = get("text") else { return wrong("`ignore` needs `text`") };
                Some(Ignore { text: text.into(), place })
            }
        },
        install: a.text("install")?,
    };
    if c.build.is_empty() == c.command.is_empty() {
        return wrong("give either `build` or `command`");
    }
    if !c.build.is_empty() && c.engine != Some(Engine::Buck2) {
        return wrong("`build` is for engine = \"buck2\"");
    }
    Ok(c)
}

/// How a file is made known to its neighbours, for languages where being listed
/// in the build file is not enough (`mod foo;` in Rust).
#[derive(Clone, Debug, Default)]
pub struct Module {
    pub line: String,
    /// Other spellings that count as already there.
    pub also: Vec<String>,
    /// Where to look for the parent module. First one that exists wins.
    pub parents: Vec<String>,
    /// A file with this name stands for its folder.
    pub index: String,
    /// Lines at the top of a file that `line` must stay below.
    pub header: Vec<String>,
    /// Lines directly on top of `line` that leave with it, like attributes.
    pub above: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Rule {
    /// The build function: `rust_library`.
    pub call: String,
    pub kind: Kind,
    /// Category name to attribute name, in order of preference.
    pub files: Vec<(String, String)>,
    /// Where new files of a category go, when not the category's own `dir`.
    pub dirs: Vec<(String, String)>,
    pub deps: String,
    /// The attributes with dependencies that whoever uses this one gets as well.
    pub passes_on: Vec<String>,
    /// What a target of this rule can depend on.
    pub deps_on: Vec<Kind>,
    /// The `.bzl` file `call` comes from, when it is not built in.
    pub load: Option<String>,
    pub engine: Option<Engine>,
}

#[derive(Clone, Debug, Default)]
pub struct Project {
    pub name: String,
    pub label: String,
    /// Folder to copy, relative to the template.
    pub files: String,
    /// Added to the folder name to get the default target name.
    pub suffix: String,
    pub engine: Option<Engine>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    Str(String),
    Num(f64),
    Bool(bool),
    None,
    List(Vec<Value>),
    Dict(Vec<(String, Value)>),
}

impl Value {
    fn json(&self) -> crate::json::Json {
        use crate::json::Json;
        match self {
            Value::Str(s) => Json::Str(s.clone()),
            Value::Num(n) => Json::Num(*n),
            Value::Bool(b) => Json::Bool(*b),
            Value::None => Json::Null,
            Value::List(l) => Json::Arr(l.iter().map(Value::json).collect()),
            Value::Dict(d) => Json::Obj(d.iter().map(|(k, v)| (k.clone(), v.json())).collect()),
        }
    }
}

/// One `call(key = value, ...)`. Remembers which keys were asked for.
pub(crate) struct Args {
    pub line: usize,
    pub call: String,
    pub values: Vec<(String, Value)>,
}

pub(crate) type Res<T> = Result<T, String>;

impl Args {
    pub fn take(&mut self, key: &str) -> Option<Value> {
        let i = self.values.iter().position(|(k, _)| k == key)?;
        Some(self.values.swap_remove(i).1)
    }

    pub fn wrong<T>(&self, key: &str, want: &str) -> Res<T> {
        Err(format!("line {}: `{key}` in {}() must be {want}", self.line, self.call))
    }

    pub fn str(&mut self, key: &str) -> Res<Option<String>> {
        match self.take(key) {
            Some(Value::Str(s)) => Ok(Some(s)),
            None | Some(Value::None) => Ok(None),
            _ => self.wrong(key, "a string"),
        }
    }

    pub fn need(&mut self, key: &str) -> Res<String> {
        match self.str(key)? {
            Some(s) if !s.is_empty() => Ok(s),
            _ => Err(format!("line {}: {}() needs `{key}`", self.line, self.call)),
        }
    }

    pub fn text(&mut self, key: &str) -> Res<String> {
        Ok(self.str(key)?.unwrap_or_default())
    }

    pub fn bool(&mut self, key: &str) -> Res<bool> {
        match self.take(key) {
            Some(Value::Bool(b)) => Ok(b),
            None => Ok(false),
            _ => self.wrong(key, "True or False"),
        }
    }

    pub fn num(&mut self, key: &str) -> Res<Option<f64>> {
        match self.take(key) {
            Some(Value::Num(n)) => Ok(Some(n)),
            None => Ok(None),
            _ => self.wrong(key, "a number"),
        }
    }

    pub fn strs(&mut self, key: &str) -> Res<Vec<String>> {
        let Some(v) = self.take(key) else { return Ok(vec![]) };
        strings(&v).map_or_else(|| self.wrong(key, "a list of strings"), Ok)
    }

    fn commands(&mut self, key: &str) -> Res<Vec<Vec<String>>> {
        let all = match self.take(key) {
            None => return Ok(vec![]),
            Some(Value::List(all)) => all.iter().map(strings).collect::<Option<Vec<_>>>(),
            Some(_) => None,
        };
        let all = all.filter(|all| all.iter().all(|c| !c.is_empty()));
        all.map_or_else(|| self.wrong(key, "a list of commands, each a list of strings"), Ok)
    }

    pub fn pairs(&mut self, key: &str) -> Res<Vec<(String, String)>> {
        match self.take(key) {
            Some(Value::Dict(d)) => {
                let all: Option<Vec<_>> = d
                    .into_iter()
                    .map(|(k, v)| if let Value::Str(s) = v { Some((k, s)) } else { None })
                    .collect();
                all.map_or_else(|| self.wrong(key, "a dict of strings"), Ok)
            }
            None => Ok(vec![]),
            _ => self.wrong(key, "a dict of strings"),
        }
    }

    fn engine(&mut self) -> Res<Option<Engine>> {
        match self.str("engine")? {
            None => Ok(None),
            Some(s) => match Engine::from_name(&s) {
                Some(e) => Ok(Some(e)),
                None => self.wrong("engine", "\"buck2\", \"bazel\" or \"cargo\""),
            },
        }
    }

    fn kind(&self, text: &str) -> Res<Kind> {
        match text {
            "binary" => Ok(Kind::Binary),
            "library" => Ok(Kind::Library),
            "test" => Ok(Kind::Test),
            "other" => Ok(Kind::Other),
            _ => self.wrong("kind", "\"binary\", \"library\", \"test\" or \"other\""),
        }
    }
}

pub(crate) fn strings(v: &Value) -> Option<Vec<String>> {
    let Value::List(l) = v else { return None };
    l.iter().map(|v| if let Value::Str(s) = v { Some(s.clone()) } else { None }).collect()
}

/// Reads every top-level call in a data-only Starlark file.
pub(crate) fn read_calls(text: &str) -> Res<Vec<Args>> {
    let file = BuildFile::parse(text).map_err(|e| e.to_string())?;
    let mut vars: HashMap<String, Value> = HashMap::new();
    let mut calls = Vec::new();
    for node in file.nodes() {
        let line = text[..node.span.start].matches('\n').count() + 1;
        let fail = |what: &str| format!("line {line}: {what}");
        match &node.kind {
            NodeKind::Comment => {}
            NodeKind::Assign { name, op, value } if op == "=" => {
                let value = eval(value, &vars).map_err(|e| fail(&e))?;
                vars.insert(name.clone(), value);
            }
            NodeKind::Expr(Expr { kind: K::Call(call, items), .. }) => {
                let values = named(items, &vars).map_err(|e| fail(&e))?;
                calls.push(Args { line, call: call.clone(), values });
            }
            _ => return Err(fail("only `name = value` and calls are allowed here")),
        }
    }
    Ok(calls)
}

fn named(items: &Items, vars: &HashMap<String, Value>) -> Res<Vec<(String, Value)>> {
    let mut out = Vec::new();
    for i in &items.items {
        let Key::Named(k) = &i.key else { return Err("every argument needs a name".into()) };
        out.push((k.clone(), eval(&i.value, vars)?));
    }
    Ok(out)
}

fn eval(e: &Expr, vars: &HashMap<String, Value>) -> Res<Value> {
    match &e.kind {
        K::Str { value, .. } => Ok(Value::Str(value.clone())),
        K::Atom(a) => match a.as_str() {
            "True" => Ok(Value::Bool(true)),
            "False" => Ok(Value::Bool(false)),
            "None" => Ok(Value::None),
            _ => match (a.parse(), vars.get(a)) {
                (Ok(n), _) => Ok(Value::Num(n)),
                (_, Some(v)) => Ok(v.clone()),
                _ => Err(format!("`{a}` is not defined")),
            },
        },
        K::Seq('{', items) => {
            let mut out = Vec::new();
            for i in &items.items {
                let Key::Dict(k) = &i.key else { return Err("sets are not supported".into()) };
                let k = k.as_str().ok_or("dict keys must be strings")?;
                out.push((k.to_string(), eval(&i.value, vars)?));
            }
            Ok(Value::Dict(out))
        }
        K::Seq(_, items) => {
            Ok(Value::List(items.items.iter().map(|i| eval(&i.value, vars)).collect::<Res<_>>()?))
        }
        K::Concat(parts) => {
            let mut parts =
                parts.iter().map(|p| eval(p, vars)).collect::<Res<Vec<_>>>()?.into_iter();
            let first = parts.next().unwrap_or(Value::None);
            parts.try_fold(first, |a, b| match (a, b) {
                (Value::Str(a), Value::Str(b)) => Ok(Value::Str(a + &b)),
                (Value::List(mut a), Value::List(b)) => {
                    a.extend(b);
                    Ok(Value::List(a))
                }
                _ => Err("`+` works on two strings or two lists".into()),
            })
        }
        K::Call(..) | K::Opaque(_) => {
            Err("only plain values are allowed here; templates are data, not programs".into())
        }
    }
}

impl Rule {
    /// Every attribute that lists dependencies.
    pub fn deps_in(&self) -> impl Iterator<Item = &str> {
        let more = self.passes_on.iter().filter(|a| **a != self.deps);
        std::iter::once(&self.deps).chain(more).map(String::as_str)
    }
}

impl Template {
    pub fn load(dir: &Path) -> Res<Template> {
        let path = dir.join(MANIFEST);
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut t = Template::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        t.dir = dir.to_path_buf();
        t.origin = Origin::of(dir);
        for l in &mut t.languages {
            let Some(name) = &l.syntax_file else { continue };
            match read_syntax(dir, name) {
                Ok((mut s, warnings)) => {
                    if s.line_comment.is_empty() {
                        s.line_comment.clone_from(&l.syntax.line_comment);
                    }
                    l.syntax = Arc::new(s);
                    t.warnings.extend(warnings.iter().map(|w| format!("{name}: {w}")));
                }
                Err(e) => {
                    l.broken = true;
                    t.mistakes.push(e);
                }
            }
        }
        for p in &t.projects {
            if !dir.join(&p.files).is_dir() {
                t.warnings.push(format!("project \"{}\": no folder `{}`", p.name, p.files));
            }
        }
        for p in &mut t.packages {
            let none = p.files.as_os_str().is_empty();
            p.files = dir.join(&p.files);
            if !none && !p.files.join(&p.manifest).is_file() {
                let w = format!("packages: no `{}` in {}", p.manifest, p.files.display());
                t.warnings.push(w);
            }
        }
        for c in &t.categories {
            if let Some(s) = c.starter.as_ref().filter(|s| !dir.join(s).is_file()) {
                t.warnings.push(format!("category \"{}\": no file `{s}`", c.name));
            }
        }
        Ok(t)
    }

    pub fn parse(text: &str) -> Res<Template> {
        let mut t = Template::default();
        for mut a in read_calls(text)? {
            match a.call.as_str() {
                "template" => {
                    t.name = a.need("name")?;
                    t.description = a.text("description")?;
                }
                "language" => t.languages.push(language(&mut a)?),
                "category" => {
                    let name = a.need("name")?;
                    t.categories.push(Category {
                        label: a.str("label")?.unwrap_or_else(|| name.clone()),
                        name,
                        exts: a.strs("exts")?,
                        dir: a.text("dir")?.trim_matches('/').to_string(),
                        starter: a.str("starter")?,
                        module: module(&mut a)?,
                    });
                }
                "rule" => {
                    let kind = a.need("kind")?;
                    let deps_on = a.strs("deps_on")?;
                    let deps_on: Vec<Kind> =
                        deps_on.iter().map(|k| a.kind(k)).collect::<Res<_>>()?;
                    t.rules.push(Rule {
                        call: a.need("call")?,
                        kind: a.kind(&kind)?,
                        files: a.pairs("files")?,
                        dirs: a.pairs("dirs")?,
                        deps: a.str("deps")?.unwrap_or_else(|| "deps".into()),
                        passes_on: a.strs("passes_on")?,
                        deps_on: if deps_on.is_empty() {
                            vec![Kind::Library, Kind::Other]
                        } else {
                            deps_on
                        },
                        load: a.str("load")?,
                        engine: a.engine()?,
                    });
                }
                "project" => {
                    let name = a.need("name")?;
                    t.projects.push(Project {
                        label: a.str("label")?.unwrap_or_else(|| name.clone()),
                        files: a.str("files")?.unwrap_or_else(|| name.clone()),
                        suffix: a.text("suffix")?,
                        engine: a.engine()?,
                        name,
                    });
                }
                "checker" => t.checkers.push(checker(&mut a)?),
                "packages" => {
                    let name = a.need("name")?;
                    t.packages.push(Packages {
                        label: a.str("label")?.unwrap_or_else(|| "package".into()),
                        dir: a.need("dir")?.trim_matches('/').to_string(),
                        manifest: a.need("manifest")?,
                        files: a.str("files")?.unwrap_or_default().into(),
                        engine: a.engine()?,
                        search: a.strs("search")?,
                        info: a.strs("info")?,
                        described_in: a.strs("described_in")?,
                        add: a.strs("add")?,
                        remove: a.strs("remove")?,
                        update: a.strs("update")?,
                        metadata: a.strs("metadata")?,
                        sync: a.strs("sync")?,
                        build_scripts: a.pairs("build_scripts")?,
                        install: a.pairs("install")?,
                        name,
                    });
                }
                other => {
                    t.warnings.push(format!("line {}: `{other}()` is unknown, skipped", a.line));
                    continue;
                }
            }
            for (key, _) in &a.values {
                let w = format!("line {}: {}() has no `{key}`, ignored", a.line, a.call);
                t.warnings.push(w);
            }
        }
        if t.name.is_empty() {
            return Err("missing `template(name = \"...\")`".into());
        }
        for r in &t.rules {
            for (c, _) in &r.files {
                if !t.categories.iter().any(|k| &k.name == c) {
                    let w = format!("rule \"{}\" uses unknown category \"{c}\"", r.call);
                    t.warnings.push(w);
                }
            }
        }
        Ok(t)
    }

    /// Where people get packages from in a workspace of this kind.
    pub fn packages(&self, engine: Engine) -> Option<&Packages> {
        self.packages.iter().find(|p| p.engine.is_none_or(|e| e == engine))
    }

    pub fn category(&self, name: &str) -> Option<&Category> {
        self.categories.iter().find(|c| c.name == name)
    }

    /// Every command this template would have skedit run.
    pub fn commands(&self) -> Vec<String> {
        let of = |l: &'_ Language| {
            let two = [l.lsp.clone(), l.formatter.clone()];
            two.into_iter().chain(l.debuggers.clone()).collect::<Vec<_>>()
        };
        let cmds = self.languages.iter().flat_map(of);
        let more = self.packages.iter().flat_map(|p| {
            [&p.search, &p.info, &p.add, &p.remove, &p.update, &p.metadata, &p.sync].map(Vec::clone)
        });
        let checks = self.checkers.iter().map(|c| c.command.clone());
        cmds.chain(more).chain(checks).filter(|c| !c.is_empty()).map(|c| c.join(" ")).collect()
    }

    /// What `newer` could do to a computer that this one cannot.
    pub fn gains(&self, newer: &Template) -> Vec<String> {
        // Servers can be told to run programs as well.
        let all = |t: &Template| {
            let options = t.languages.iter().filter_map(|l| {
                Some(format!("{} with {}", l.lsp.first()?, l.lsp_options.as_ref()?))
            });
            t.commands().into_iter().chain(options).collect::<Vec<_>>()
        };
        let had = all(self);
        let mut new = all(newer);
        new.retain(|c| !had.contains(c));
        new.dedup();
        new
    }
}

fn read_syntax(dir: &Path, name: &str) -> Res<(Syntax, Vec<String>)> {
    let path = dir.join(name);
    // A template has no business anywhere else.
    if Path::new(name).components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
        return Err(format!("{}: `{name}` is not in the template's folder", dir.display()));
    }
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    Syntax::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn language(a: &mut Args) -> Res<Language> {
    let block = a.strs("block_comment")?;
    let long = match a.take("long_strings") {
        None => vec![],
        Some(Value::List(l)) => {
            let one = |v: &Value| match v {
                Value::Str(s) => Some((s.clone(), s.clone())),
                v => match &strings(v)?[..] {
                    [o, c] => Some((o.clone(), c.clone())),
                    _ => None,
                },
            };
            match l.iter().map(one).collect() {
                Some(l) => l,
                None => return a.wrong("long_strings", "strings or [open, close] pairs"),
            }
        }
        _ => return a.wrong("long_strings", "a list"),
    };
    Ok(Language {
        name: a.need("name")?,
        exts: a.strs("exts")?,
        filenames: a.strs("filenames")?,
        indent: a.str("indent")?.unwrap_or_else(|| "    ".into()),
        lsp: a.strs("lsp")?,
        lsp_install: a.str("lsp_install")?.filter(|s| !s.is_empty()),
        lsp_options: a.take("lsp_options").map(|v| v.json()),
        lsp_project: a.str("lsp_project")?,
        lsp_flags: a.strs("lsp_flags")?,
        formatter: a.strs("formatter")?,
        debuggers: a.commands("debuggers")?,
        stop_in: a.strs("stop_in")?,
        syntax_file: a.str("syntax")?,
        syntax: Arc::new(
            Switches {
                line_comment: a.text("line_comment")?,
                block_comment: match &block[..] {
                    [] => None,
                    [o, c] => Some((o.clone(), c.clone())),
                    _ => return a.wrong("block_comment", "[open, close]"),
                },
                nested_comments: a.bool("nested_comments")?,
                strings: a.strs("strings")?,
                long_strings: long,
                char_quote: a.bool("char_quote")?,
                keywords: a.strs("keywords")?,
                types: a.strs("types")?,
                constants: a.strs("constants")?,
                capitalized_types: a.bool("capitalized_types")?,
                bang_macros: a.bool("bang_macros")?,
                line_starts: a.pairs("line_starts")?,
            }
            .syntax(),
        ),
        broken: false,
    })
}

fn module(a: &mut Args) -> Res<Option<Module>> {
    let values = match a.take("module") {
        None | Some(Value::None) => return Ok(None),
        Some(Value::Dict(values)) => values,
        _ => return a.wrong("module", "a dict"),
    };
    let mut m = Args { line: a.line, call: "module".into(), values };
    let out = Module {
        line: m.need("line")?,
        also: m.strs("also")?,
        parents: m.strs("parents")?,
        index: m.text("index")?,
        header: m.strs("header")?,
        above: m.strs("above")?,
    };
    match m.values.first() {
        Some((k, _)) => Err(format!("line {}: `module` has no `{k}`", m.line)),
        None => Ok(Some(out)),
    }
}

/// Fills in `{{name}}` style placeholders. Unknown ones are left as they are.
pub fn fill(text: &str, vars: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let value = rest.find("}}").and_then(|end| {
            let key = rest[2..end].trim();
            let (_, v) = vars.iter().find(|(k, _)| *k == key)?;
            Some((v, end + 2))
        });
        match value {
            Some((v, len)) => {
                out.push_str(v);
                rest = &rest[len..];
            }
            None => {
                out.push_str("{{");
                rest = &rest[2..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// `my-lib` as something C and Rust accept as a name: `my_lib`.
pub fn ident(name: &str) -> String {
    let mut out: String = name.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

/// All installed templates.
#[derive(Clone, Debug, Default)]
pub struct Templates {
    pub all: Vec<Template>,
    pub errors: Vec<String>,
    /// Which template someone picked, by the ending or name of a file.
    pub chosen: BTreeMap<String, String>,
}

fn chosen() -> BTreeMap<String, String> {
    let text = fs::read_to_string(dirs::choices_file()).unwrap_or_default();
    let line = |l: &str| l.split_once(" = ").map(|(k, v)| (k.trim().into(), v.trim().into()));
    text.lines().filter_map(line).collect()
}

/// Whose template it is. The first ones decide when two know the same file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    /// Made here, or changed here.
    #[default]
    Own,
    /// Someone else's.
    Shared,
    /// As it comes with skedit.
    Bundled,
}

impl Origin {
    fn of(dir: &Path) -> Origin {
        match () {
            _ if share::can_update(dir) => Origin::Shared,
            _ if builtin::is_untouched(dir) => Origin::Bundled,
            _ => Origin::Own,
        }
    }
}

impl Templates {
    /// Loads the user's templates, installing the bundled ones first time around.
    /// What someone made comes before what they got from others, and that before
    /// what comes with skedit.
    pub fn load() -> Templates {
        let mut out = Templates { chosen: chosen(), ..Templates::default() };
        match Profile::mine() {
            Some(Ok(p)) => p.own().for_each(|d| out.load_one(&d)),
            Some(Err(e)) => out.errors.push(e),
            None => {}
        }
        for (kind, dir) in [
            ("proj_templates", dirs::project_templates()),
            ("lang_templates", dirs::language_templates()),
        ] {
            let ready = if dir.exists() {
                builtin::refresh(kind)
            } else {
                builtin::install(kind, None).map(|_| ())
            };
            if let Err(e) = ready {
                out.errors.push(format!("{}: {e}", dir.display()));
            }
            out.load_dir(&dir);
        }
        out.all.sort_by_key(|t| t.origin);
        let mut names = HashSet::new();
        out.all.retain(|t| names.insert(t.name.clone()));
        out
    }

    pub fn load_dir(&mut self, dir: &Path) {
        let mut dirs: Vec<PathBuf> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.join(MANIFEST).is_file())
            .collect();
        dirs.sort();
        dirs.iter().for_each(|d| self.load_one(d));
    }

    fn load_one(&mut self, dir: &Path) {
        match Template::load(dir) {
            Ok(t) => {
                self.errors.extend(t.mistakes.iter().cloned());
                self.all.push(t);
            }
            Err(e) => self.errors.push(e),
        }
    }

    pub fn get(&self, name: &str) -> Option<&Template> {
        self.all.iter().find(|t| t.name == name)
    }

    /// Finds `template:project`, or just `template` for its first project.
    pub fn project(&self, spec: &str, engine: Engine) -> Res<(&Template, &Project)> {
        let (name, kind) = spec.split_once(':').map_or((spec, None), |(a, b)| (a, Some(b)));
        let fits = |p: &&Project| p.engine.is_none_or(|e| e == engine);
        let have = |t: &Template| {
            let names = t.projects.iter().filter(fits);
            names.map(|p| format!("{}:{}", t.name, p.name)).collect::<Vec<_>>().join(", ")
        };
        let Some(t) = self.get(name) else {
            let all: Vec<_> =
                self.all.iter().filter(|t| !t.projects.is_empty()).map(have).collect();
            return Err(format!("no template \"{name}\". There is: {}", all.join(", ")));
        };
        let mut projects = t.projects.iter().filter(fits);
        let hit = match kind {
            Some(k) => projects.find(|p| p.name == k),
            None => projects.next(),
        };
        hit.map(|p| (t, p)).ok_or_else(|| format!("no project \"{spec}\". There is: {}", have(t)))
    }

    /// Rules for a build function. Several templates can share one: C and C++
    /// both build with `cxx_library`.
    pub fn rules<'a>(
        &'a self,
        call: &'a str,
        engine: Engine,
    ) -> impl Iterator<Item = (&'a Template, &'a Rule)> {
        self.all
            .iter()
            .flat_map(|t| t.rules.iter().map(move |r| (t, r)))
            .filter(move |(_, r)| r.call == call && r.engine.is_none_or(|e| e == engine))
    }

    /// Finds a language by what people call it: `Rust`, `rust` or `rs`.
    pub fn language_called(&self, name: &str) -> Option<&Language> {
        let langs = || self.all.iter().flat_map(|t| &t.languages);
        let ext = |l: &&Language| l.exts.iter().any(|e| e.eq_ignore_ascii_case(name));
        langs().find(|l| l.name.eq_ignore_ascii_case(name)).or_else(|| langs().find(ext))
    }

    /// Takes over how a language looked before someone made a mistake in its file.
    pub fn mend(&mut self, before: &Templates) {
        for l in self.all.iter_mut().flat_map(|t| &mut t.languages).filter(|l| l.broken) {
            if let Some(old) = before.language_called(&l.name) {
                l.syntax = old.syntax.clone();
            }
        }
    }

    pub fn language(&self, path: &Path) -> Option<&Language> {
        self.choice(path).or_else(|| self.languages(path).first().map(|(_, l)| *l))
    }

    /// The language someone picked for files like this one.
    pub fn choice(&self, path: &Path) -> Option<&Language> {
        let picked = self.chosen.get(&self.like(path)?)?;
        self.languages(path).into_iter().find(|(t, _)| t.name == *picked).map(|(_, l)| l)
    }

    /// Everything that knows what to do with a file, best first.
    pub fn languages(&self, path: &Path) -> Vec<(&Template, &Language)> {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return vec![] };
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
        let all = || self.all.iter().flat_map(|t| t.languages.iter().map(move |l| (t, l)));
        let named = all().filter(|(_, l)| l.filenames.iter().any(|f| f == name));
        let by_ext = all().filter(|(_, l)| {
            l.exts.iter().any(|e| e == ext) && !l.filenames.iter().any(|f| f == name)
        });
        named.chain(by_ext).collect()
    }

    /// What a choice is about: all files with this ending, or with this name.
    pub fn like(&self, path: &Path) -> Option<String> {
        let name = path.file_name()?.to_str()?;
        let mut langs = self.all.iter().flat_map(|t| &t.languages);
        if langs.any(|l| l.filenames.iter().any(|f| f == name)) {
            return Some(name.into());
        }
        path.extension()?.to_str().map(|e| format!(".{e}"))
    }

    /// Picks the template that decides for files like this one, from now on.
    pub fn choose(&mut self, path: &Path, template: &str) -> io::Result<()> {
        let Some(like) = self.like(path) else { return Ok(()) };
        self.chosen.insert(like, template.into());
        let lines: String = self.chosen.iter().map(|(k, v)| format!("{k} = {v}\n")).collect();
        fs::create_dir_all(dirs::config())?;
        fs::write(dirs::choices_file(), lines)
    }
}

pub fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// What a person can tune. Same file format as templates, one `settings()` call.
#[derive(Clone, Debug)]
pub struct Settings {
    pub ui_font: Option<String>,
    pub code_font: Option<String>,
    /// The program terminals start, with arguments. Empty is the usual one.
    pub shell: Vec<String>,
    pub font_size: f32,
    pub zoom: f32,
    /// Above this many megabytes, a file is shown without highlighting.
    pub plain_above_mb: f64,
    pub language_servers: bool,
    /// Run the language's formatter when saving.
    pub format_on_save: bool,
    /// Run clippy and its like after saving.
    pub check_on_save: bool,
    /// Show types and the names of parameters between the code.
    pub inlay_hints: bool,
    pub problems: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            ui_font: None,
            code_font: None,
            shell: vec![],
            font_size: 14.0,
            zoom: 1.0,
            plain_above_mb: 4.0,
            language_servers: true,
            format_on_save: false,
            check_on_save: true,
            inlay_hints: true,
            problems: vec![],
        }
    }
}

pub const SETTINGS_EXAMPLE: &str = "\
# skedit settings. Save the file to apply it.
settings(
    font_size = 14,
    zoom = 1.0,
    # Path to a .ttf or .otf file. None uses the built-in font.
    code_font = None,
    ui_font = None,
    # Files larger than this open without syntax highlighting.
    plain_above_mb = 4,
    language_servers = True,
    format_on_save = False,
    # Run clippy and its like after saving.
    check_on_save = True,
    # Show types and names of parameters between the code.
    inlay_hints = True,
    # What terminals start, like [\"zsh\"]. Empty is your usual shell.
    shell = [],
)
";

impl Settings {
    pub fn load() -> Settings {
        match fs::read_to_string(dirs::settings_file()) {
            Ok(text) => Settings::parse(&text),
            Err(_) => Settings::default(),
        }
    }

    pub fn parse(text: &str) -> Settings {
        let mut s = Settings::default();
        if let Err(e) = s.read(text) {
            s.problems.push(format!("settings.star: {e}"));
        }
        s
    }

    fn read(&mut self, text: &str) -> Res<()> {
        for mut a in read_calls(text)? {
            if a.call != "settings" {
                return Err(format!("line {}: expected settings(...)", a.line));
            }
            self.ui_font = a.str("ui_font")?;
            self.code_font = a.str("code_font")?;
            self.shell = a.strs("shell")?;
            self.font_size = a.num("font_size")?.unwrap_or(14.0).clamp(6.0, 60.0) as f32;
            self.zoom = a.num("zoom")?.unwrap_or(1.0).clamp(0.5, 4.0) as f32;
            self.plain_above_mb = a.num("plain_above_mb")?.unwrap_or(4.0).clamp(0.0, 64.0);
            if a.values.iter().any(|(k, _)| k == "language_servers") {
                self.language_servers = a.bool("language_servers")?;
            }
            self.format_on_save = a.bool("format_on_save")?;
            if a.values.iter().any(|(k, _)| k == "check_on_save") {
                self.check_on_save = a.bool("check_on_save")?;
            }
            if a.values.iter().any(|(k, _)| k == "inlay_hints") {
                self.inlay_hints = a.bool("inlay_hints")?;
            }
            if let Some((k, _)) = a.values.first() {
                return Err(format!("there is no setting `{k}`"));
            }
        }
        Ok(())
    }
}

impl fmt::Display for Template {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.name, self.description)
    }
}

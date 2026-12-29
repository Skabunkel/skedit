//! What checkers and language servers have to say about code, in one shape
//! whoever says it, with the changes that would fix it.

use crate::json::Json;
use crate::ops::{self, Plan};
use crate::template::Format;
use crate::workspace::{Label, Workspace, slashed};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Error,
    Warning,
    Hint,
}

impl Severity {
    pub fn name(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Hint => "hint",
        }
    }
}

/// One change to the text, in bytes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Edit {
    pub at: Range<u64>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Fix {
    pub title: String,
    pub edits: Vec<Edit>,
    /// The checker is sure that this changes nothing but what it is about.
    pub safe: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Finding {
    pub path: PathBuf,
    /// In bytes.
    pub at: Range<u64>,
    /// From 0.
    pub line: u64,
    pub col: u64,
    pub severity: Severity,
    /// Who says so: `clippy`.
    pub source: String,
    /// The rule: `clippy::needless_return`. Not everything has one.
    pub code: String,
    pub message: String,
    /// The page about the rule.
    pub link: String,
    pub fixes: Vec<Fix>,
    pub ways: Vec<Way>,
}

/// Something to do about a finding that is not a change to the file it is in.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Way {
    /// Adds a dependency. With `users`, for whoever uses `from` as well.
    Depend { from: Label, to: Label, users: bool },
    /// Takes one away.
    Drop { from: Label, to: Label },
    /// Makes a file, as part of a target.
    Create { to: Label, path: PathBuf },
    /// Looks for a package with this name.
    Package { to: Label, name: String },
}

impl Way {
    /// How to carry it out. A package is for people to pick.
    pub fn plan(&self, ws: &Workspace) -> Option<Result<Plan, String>> {
        Some(match self {
            Way::Depend { from, to, users } => ops::add_dep_for(ws, from, to, *users),
            Way::Drop { from, to } => ops::remove_dep(ws, from, to),
            Way::Create { to, path } => ops::add_file(ws, to, path, None),
            Way::Package { .. } => return None,
        })
    }
}

impl Finding {
    /// Follows a change to the text. False when the change was in the middle of
    /// it, because then nobody knows whether it still holds.
    pub fn moved(&mut self, at: u64, removed: u64, added: u64) -> bool {
        let shift = |r: &mut Range<u64>| {
            let end = at + removed;
            if end <= r.start {
                r.start = r.start - removed + added;
                r.end = r.end - removed + added;
                return true;
            }
            // A word that gets longer is another word.
            at > r.end || (at == r.end && added == 0)
        };
        let all = self.fixes.iter_mut().flat_map(|f| &mut f.edits).map(|e| &mut e.at);
        let mut fine = shift(&mut self.at);
        for r in all {
            fine &= shift(r);
        }
        fine
    }

    /// The first line, for lists.
    pub fn title(&self) -> &str {
        self.message.lines().next().unwrap_or("")
    }

    /// The rule without who made it: `needless_return`.
    pub fn rule(&self) -> &str {
        self.code.rsplit("::").next().unwrap_or("")
    }
}

/// Carries out fixes, except those that get in the way of an earlier one.
/// Returns how many it did.
pub fn apply<'a>(text: &str, fixes: impl IntoIterator<Item = &'a Fix>) -> (String, usize) {
    let (edits, n) = fitting(fixes);
    let mut out = text.to_string();
    for e in edits.iter().rev() {
        let (a, b) = (e.at.start as usize, e.at.end as usize);
        if out.get(a..b).is_some() {
            out.replace_range(a..b, &e.text);
        }
    }
    (out, n)
}

/// The edits of all fixes that go together, in order, and how many fixes that is.
pub fn fitting<'a>(fixes: impl IntoIterator<Item = &'a Fix>) -> (Vec<Edit>, usize) {
    let (mut taken, mut n) = (Vec::<Edit>::new(), 0);
    for f in fixes {
        let hits = |e: &Edit| {
            let hit = |t: &Edit| {
                (e.at.start < t.at.end && t.at.start < e.at.end) || e.at.start == t.at.start
            };
            taken.iter().any(hit)
        };
        if !f.edits.iter().any(hits) {
            taken.extend(f.edits.iter().cloned());
            n += 1;
        }
    }
    taken.sort_by_key(|e| (e.at.start, e.at.end));
    (taken, n)
}

/// Turns lines and columns into bytes. Checkers speak of files as they are on
/// disk, so that is where this looks.
#[derive(Default)]
struct Files {
    known: HashMap<PathBuf, Option<Text>>,
}

pub struct Text {
    pub text: String,
    lines: Vec<usize>,
}

/// What a column counts.
#[derive(Clone, Copy, PartialEq)]
pub enum Unit {
    Bytes,
    Chars,
    Utf16,
}

impl Text {
    pub fn new(text: String) -> Text {
        let starts = text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i + 1);
        let lines = std::iter::once(0).chain(starts).collect();
        Text { text, lines }
    }

    /// A line without its end.
    pub fn line(&self, n: u64) -> &str {
        let n = n as usize;
        let Some(&start) = self.lines.get(n) else { return "" };
        let end = self.lines.get(n + 1).copied().unwrap_or(self.text.len());
        self.text[start..end].trim_end_matches(['\n', '\r'])
    }

    /// The byte at a line and column, both from 0.
    pub fn at(&self, line: u64, col: u64, unit: Unit) -> u64 {
        let Some(&start) = self.lines.get(line as usize) else { return self.text.len() as u64 };
        let l = self.line(line);
        let mut left = col;
        let mut at = 0;
        for c in l.chars() {
            let n = match unit {
                Unit::Bytes => c.len_utf8(),
                Unit::Chars => 1,
                Unit::Utf16 => c.len_utf16(),
            } as u64;
            if left < n {
                break;
            }
            left -= n;
            at += c.len_utf8();
        }
        (start + at) as u64
    }

    /// The word at a place, or at least one character.
    fn word(&self, at: u64) -> Range<u64> {
        let rest = self.text.get(at as usize..).unwrap_or("");
        let n: usize =
            rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').map(char::len_utf8).sum();
        let one = rest.chars().next().filter(|c| *c != '\n').map_or(0, char::len_utf8);
        at..at + n.max(one) as u64
    }

    /// Line and column of a byte, for people.
    pub fn place(&self, at: u64) -> (u64, u64) {
        let at = (at as usize).min(self.text.len());
        let line = self.lines.partition_point(|&s| s <= at) - 1;
        let start = self.lines[line];
        let col = self.text.get(start..at).map_or(0, |t| t.chars().count());
        (line as u64, col as u64)
    }
}

impl Files {
    fn get(&mut self, path: &Path) -> Option<&Text> {
        if !self.known.contains_key(path) {
            let bytes = fs::read(path).ok();
            let text = bytes.and_then(|b| String::from_utf8(b).ok()).map(Text::new);
            self.known.insert(path.into(), text);
        }
        self.known.get(path)?.as_ref()
    }
}

/// Reads what a checker wrote. `base` is where its paths start.
pub fn read(format: &Format, name: &str, out: &str, base: &Path) -> Vec<Finding> {
    let mut files = Files::default();
    let mut all = match format {
        Format::Rustc => rustc(out, base, &mut files),
        Format::Sarif => sarif(out, name, base, &mut files),
        Format::Lines(pattern) => lines(out, name, pattern, base, &mut files),
    };
    // A library is checked once for itself and once for its tests.
    let mut seen = HashSet::new();
    all.retain(|f| seen.insert((f.path.clone(), f.at.clone(), f.code.clone(), f.message.clone())));
    all.sort_by(|a, b| (&a.path, a.at.start).cmp(&(&b.path, b.at.start)));
    all
}

fn rustc(out: &str, base: &Path, files: &mut Files) -> Vec<Finding> {
    let said = out.lines().filter_map(|l| Json::parse(l).ok()).filter_map(|j| {
        // Cargo puts it in an envelope, next to news about other things.
        match j.get("reason").str() {
            Some("compiler-message") => Some(j.get("message").clone()),
            Some(_) => None,
            None => Some(j),
        }
    });
    said.filter_map(|m| rustc_one(&m, base, files)).collect()
}

/// Errors can be in what a macro made. This is the closest place in a file here.
fn outside(mut span: &Json, base: &Path) -> Option<(PathBuf, Range<u64>)> {
    loop {
        let path = base.join(span.get("file_name").str()?);
        if path.starts_with(base) && path.is_file() {
            let at = span.get("byte_start").num()? as u64..span.get("byte_end").num()? as u64;
            return Some((path, at));
        }
        span = span.path("expansion/span");
    }
}

fn rustc_one(m: &Json, base: &Path, files: &mut Files) -> Option<Finding> {
    let severity = match m.get("level").str()? {
        l if l.starts_with("error") => Severity::Error,
        "warning" => Severity::Warning,
        _ => Severity::Hint,
    };
    let spans = m.get("spans").arr();
    let main = spans.iter().find(|s| *s.get("is_primary") == Json::Bool(true))?;
    let (path, at) = outside(main, base)?;
    let text = files.get(&path)?;
    let (line, col) = text.place(at.start);
    let code = m.path("code/code").str().unwrap_or_default().to_string();
    let head = m.get("message").str()?;
    let mut message = head.to_string();
    let mut link = match code.strip_prefix('E') {
        Some(n) if n.parse::<u32>().is_ok() => {
            format!("https://doc.rust-lang.org/error_codes/{code}.html")
        }
        _ => String::new(),
    };
    if let Some(l) = main.get("label").str().filter(|l| !l.is_empty() && !head.contains(l)) {
        message.push_str(&format!("\n{l}"));
    }
    let mut fixes = Vec::new();
    for c in m.get("children").arr() {
        let said = c.get("message").str().unwrap_or_default();
        if let Some((_, url)) = said.split_once("for further information visit ") {
            link = url.trim().into();
            continue;
        }
        let new = suggestions(said, c.get("spans").arr(), &path, base, text);
        // About how to set up the lint, not about the code.
        let setup = said.starts_with("`#[") || said.starts_with("requested on the command line");
        if new.is_empty() && !setup && !said.is_empty() {
            let level = c.get("level").str().unwrap_or("note");
            message.push_str(&format!("\n{level}: {said}"));
        }
        fixes.extend(new);
    }
    let source = if code.starts_with("clippy::") { "clippy" } else { "rustc" };
    let source = source.to_string();
    Some(Finding {
        path,
        at,
        line,
        col,
        severity,
        source,
        code,
        message,
        link,
        fixes,
        ways: vec![],
    })
}

fn suggestions(said: &str, spans: &[Json], path: &Path, base: &Path, text: &Text) -> Vec<Fix> {
    let mut edits = Vec::new();
    let mut safe = true;
    for s in spans {
        let Some(new) = s.get("suggested_replacement").str() else { continue };
        match s.get("suggestion_applicability").str() {
            Some("HasPlaceholders") => return vec![],
            Some("MachineApplicable") => {}
            _ => safe = false,
        }
        // In what a macro made, or in another file: not something to do here.
        if !s.get("expansion").is_null()
            || s.get("file_name").str().is_none_or(|f| base.join(f) != path)
        {
            return vec![];
        }
        let (Some(a), Some(b)) = (s.get("byte_start").num(), s.get("byte_end").num()) else {
            return vec![];
        };
        edits.push(Edit { at: a as u64..b as u64, text: new.into() });
    }
    let titled = |e: &Edit| {
        let old = text.text.get(e.at.start as usize..e.at.end as usize).unwrap_or("");
        let (new, old) = (e.text.trim(), old.trim());
        let short = |s: &str| !s.is_empty() && !s.contains('\n') && s.chars().count() < 60;
        // A list has room for one of the two, and the code says more.
        let wordy = said.is_empty() || said == "try" || said.chars().count() > 30;
        match () {
            _ if wordy && short(new) && old.is_empty() => format!("Insert `{new}`"),
            _ if wordy && short(new) => format!("Replace with `{new}`"),
            _ if short(new) => format!("{}: `{new}`", capital(said)),
            _ if new.is_empty() && short(old) => format!("{}: `{old}`", capital(said)),
            _ => capital(said),
        }
    };
    let Some(first) = edits.first() else { return vec![] };
    // Several things for one place are a choice. In several places, they are all
    // part of one change.
    if edits.len() > 1 && edits.iter().all(|e| e.at == first.at) {
        let one = |e: &Edit| Fix { title: titled(e), edits: vec![e.clone()], safe: false };
        return edits.iter().map(one).collect();
    }
    let title = if edits.len() == 1 { titled(first) } else { capital(said) };
    edits.sort_by_key(|e| (e.at.start, e.at.end));
    if edits.windows(2).any(|w| w[1].at.start < w[0].at.end) {
        return vec![];
    }
    vec![Fix { title, edits, safe }]
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}

/// `file:///a%20b` and plain paths.
fn uri(s: &str, base: &Path) -> PathBuf {
    let path = s.strip_prefix("file://").unwrap_or(s);
    let mut out = Vec::new();
    let mut bytes = path.bytes();
    while let Some(b) = bytes.next() {
        let hex = |b: Option<u8>| (b? as char).to_digit(16);
        match b {
            b'%' => {
                let (Some(a), Some(b)) = (hex(bytes.next()), hex(bytes.next())) else { break };
                out.push((a * 16 + b) as u8);
            }
            b => out.push(b),
        }
    }
    let path = String::from_utf8_lossy(&out).into_owned();
    // `/C:/x` on Windows.
    let drive = path.len() > 2 && path.starts_with('/') && path.as_bytes()[2] == b':';
    base.join(if drive { &path[1..] } else { &path })
}

fn sarif(out: &str, name: &str, base: &Path, files: &mut Files) -> Vec<Finding> {
    let Ok(all) = Json::parse(out) else { return vec![] };
    let mut found = Vec::new();
    for run in all.get("runs").arr() {
        let unit = match run.get("columnKind").str() {
            Some("unicodeCodePoints") => Unit::Chars,
            _ => Unit::Utf16,
        };
        let range = |r: &Json, t: &Text| -> Option<Range<u64>> {
            let n = |k: &str| r.get(k).num().map(|n| (n as u64).saturating_sub(1));
            let line = n("startLine")?;
            let start = t.at(line, n("startColumn").unwrap_or(0), unit);
            let last = n("endLine").unwrap_or(line);
            let end = n("endColumn").unwrap_or(u64::MAX);
            Some(start..t.at(last, end, unit).max(start))
        };
        let rules = run.path("tool/driver/rules").arr();
        for r in run.get("results").arr() {
            let place = r.get("locations").arr().first().map(|l| l.get("physicalLocation"));
            let Some(place) = place else { continue };
            let Some(path) = place.path("artifactLocation/uri").str().map(|u| uri(u, base)) else {
                continue;
            };
            let Some(text) = files.get(&path) else { continue };
            let Some(at) = range(place.get("region"), text) else { continue };
            let code = r.get("ruleId").str().unwrap_or_default().to_string();
            let rule = rules.iter().find(|x| x.get("id").str() == Some(&code));
            let mut fixes = Vec::new();
            for f in r.get("fixes").arr() {
                let changes = f.get("artifactChanges").arr();
                let edits = changes.iter().flat_map(|c| {
                    let same = c.path("artifactLocation/uri").str().map(|u| uri(u, base));
                    let own = same.as_ref() == Some(&path);
                    c.get("replacements").arr().iter().map(move |e| own.then_some(e))
                });
                let edit = |e: Option<&Json>| {
                    let e = e?;
                    let new = e.path("insertedContent/text").str().unwrap_or_default();
                    Some(Edit { at: range(e.get("deletedRegion"), text)?, text: new.into() })
                };
                let Some(edits) = edits.map(edit).collect::<Option<Vec<_>>>() else { continue };
                let title = f.path("description/text").str().unwrap_or("Fix this");
                if !edits.is_empty() {
                    fixes.push(Fix { title: capital(title), edits, safe: false });
                }
            }
            let (line, col) = text.place(at.start);
            found.push(Finding {
                at,
                line,
                col,
                severity: match r.get("level").str() {
                    Some("error") => Severity::Error,
                    Some("note" | "none") => Severity::Hint,
                    _ => Severity::Warning,
                },
                source: name.into(),
                message: r.path("message/text").str().unwrap_or_default().into(),
                link: rule.and_then(|r| r.get("helpUri").str()).unwrap_or_default().into(),
                fixes,
                ways: vec![],
                code,
                path,
            });
        }
    }
    found
}

/// Reads lines that look like `pattern`, for the many programs that only write
/// for people. Other lines are left alone.
fn lines(out: &str, name: &str, pattern: &str, base: &Path, files: &mut Files) -> Vec<Finding> {
    let parts = parts(pattern);
    let mut found = Vec::new();
    for l in out.lines() {
        let mut got = HashMap::new();
        if !fits(&parts, l.trim_end(), &mut got) {
            continue;
        }
        let get = |k: &str| got.get(k).copied().unwrap_or_default();
        let path = base.join(get("file"));
        let Some(text) = files.get(&path) else { continue };
        let number = |k: &str| get(k).parse::<u64>().ok().map(|n| n.saturating_sub(1));
        let line = number("line").unwrap_or(0);
        let at = match number("column") {
            Some(col) => text.word(text.at(line, col, Unit::Chars)),
            None => {
                let start = text.at(line, 0, Unit::Bytes);
                let l = text.line(line);
                let lead = (l.len() - l.trim_start().len()) as u64;
                start + lead..start + l.trim_end().len().max(lead as usize) as u64
            }
        };
        let (line, col) = text.place(at.start);
        found.push(Finding {
            path,
            at,
            line,
            col,
            severity: match get("severity").to_lowercase() {
                s if s.contains("error") || s.contains("fatal") => Severity::Error,
                s if ["note", "info", "hint", "style"].iter().any(|h| s.contains(h)) => {
                    Severity::Hint
                }
                _ => Severity::Warning,
            },
            source: name.into(),
            code: get("code").into(),
            message: get("message").trim().into(),
            link: String::new(),
            fixes: vec![],
            ways: vec![],
        });
    }
    found
}

#[derive(Debug, PartialEq)]
enum Part<'a> {
    Text(&'a str),
    Field(&'a str),
}

const FIELDS: [&str; 6] = ["file", "line", "column", "severity", "message", "code"];

/// `<file>:<line>` in pieces. A `<` that starts no field is just a `<`.
fn parts(pattern: &str) -> Vec<Part<'_>> {
    let (mut out, mut rest, mut from) = (Vec::new(), pattern, 0);
    while let Some(i) = rest[from..].find('<').map(|i| i + from) {
        let field = rest[i + 1..].split_once('>').filter(|(f, _)| FIELDS.contains(f));
        let Some((field, after)) = field else {
            from = i + 1;
            continue;
        };
        if i > 0 {
            out.push(Part::Text(&rest[..i]));
        }
        out.push(Part::Field(field));
        (rest, from) = (after, 0);
    }
    if !rest.is_empty() {
        out.push(Part::Text(rest));
    }
    out
}

fn fits<'a>(parts: &[Part<'a>], s: &'a str, got: &mut HashMap<&'a str, &'a str>) -> bool {
    match parts {
        [] => s.is_empty(),
        [Part::Text(t), more @ ..] => s.strip_prefix(t).is_some_and(|s| fits(more, s, got)),
        [Part::Field(f), more @ ..] => {
            let good = |v: &str| match *f {
                "line" | "column" => !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()),
                "severity" => !v.is_empty() && v.chars().all(|c| c.is_alphabetic() || c == ' '),
                "code" => !v.is_empty() && !v.contains(char::is_whitespace),
                _ => !v.is_empty(),
            };
            let ends: Vec<usize> = match more.first() {
                None => vec![s.len()],
                Some(Part::Text(t)) => s.match_indices(t).map(|(i, _)| i).collect(),
                Some(Part::Field(_)) => s.char_indices().map(|(i, _)| i).skip(1).collect(),
            };
            for end in ends {
                if good(&s[..end]) && fits(more, &s[end..], got) {
                    got.insert(f, &s[..end]);
                    return true;
                }
            }
            false
        }
    }
}

/// How a finding looks in a terminal, the way everyone else writes it.
pub fn show(f: &Finding, root: &Path) -> String {
    let path = f.path.strip_prefix(root).map_or_else(|_| f.path.display().to_string(), slashed);
    let code = if f.code.is_empty() { String::new() } else { format!(" [{}]", f.code) };
    let place = format!("{path}:{}:{}", f.line + 1, f.col + 1);
    format!("{place}: {}: {}{code}", f.severity.name(), f.title())
}

/// The fixes to take without asking, best first where there is a choice.
pub fn sure<'a>(all: impl IntoIterator<Item = &'a Finding>) -> Vec<&'a Fix> {
    let mut out: Vec<&Fix> =
        all.into_iter().filter_map(|f| f.fixes.iter().find(|x| x.safe)).collect();
    out.sort_by_key(|f| (f.edits[0].at.start, Reverse(f.edits.len())));
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(files: &[(&str, &str)]) -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("skedit-find-{}-{n}", std::process::id()));
        for (name, text) in files {
            fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
            fs::write(dir.join(name), text).unwrap();
        }
        dir
    }

    fn taken<'a>(pattern: &'a str, line: &'a str) -> Option<Vec<(&'a str, &'a str)>> {
        let mut got = HashMap::new();
        let ok = fits(&parts(pattern), line, &mut got);
        ok.then(|| FIELDS.iter().filter_map(|f| Some((*f, *got.get(f)?))).collect())
    }

    #[test]
    fn patterns() {
        const GCC: &str = "<file>:<line>:<column>: <severity>: <message> [<code>]";
        let all = taken(GCC, r"C:\a b\x.sh:3:14: note: Double [quote] it: now [SC2086]").unwrap();
        let want = [
            ("file", r"C:\a b\x.sh"),
            ("line", "3"),
            ("column", "14"),
            ("severity", "note"),
            ("message", "Double [quote] it: now"),
            ("code", "SC2086"),
        ];
        assert_eq!(all, want);
        for no in ["", "x.sh: 3 things", "a:b:c: note: x [y]", "a:1:2: note: x"] {
            assert_eq!(taken(GCC, no), None, "{no}");
        }
        assert_eq!(parts("a < b <x> <line>"), [Part::Text("a < b <x> "), Part::Field("line")]);
    }

    #[test]
    fn lines_have_places() {
        let dir = folder(&[("x.sh", "#!/bin/sh\n  echo é $foo_1 bar\n")]);
        let out = "In x.sh:\nx.sh:2:10: warning: Quote this [SC2086]\ngone.sh:1:1: error: x [y]\n";
        let pattern = "<file>:<line>:<column>: <severity>: <message> [<code>]";
        let all = read(&Format::Lines(pattern.into()), "shellcheck", out, &dir);
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].at.clone(), all[0].line, all[0].col), (20..21, 1, 9));
        assert_eq!(show(&all[0], &dir), "x.sh:2:10: warning: Quote this [SC2086]");
        let all = read(&Format::Lines("<file>:<line>: <message>".into()), "x", "x.sh:2: hm", &dir);
        assert_eq!(all[0].at, 12..30);
        fs::remove_dir_all(dir).unwrap();
    }

    /// What cargo writes, with everything that is not used left out.
    fn message(code: &str, at: (usize, usize), children: &str, expansion: &str) -> String {
        let (a, b) = at;
        format!(
            "{{\"reason\":\"compiler-message\",\"message\":{{\"level\":\"warning\",\
             \"code\":{{\"code\":\"{code}\"}},\"message\":\"no good\",\"children\":[{children}],\
             \"spans\":[{{\"file_name\":\"src/a.rs\",\"byte_start\":{a},\"byte_end\":{b},\
             \"is_primary\":true,\"label\":\"here\",\"expansion\":{expansion}}}]}}}}"
        )
    }

    fn suggestion(said: &str, sure: &str, all: &[(usize, usize, &str)]) -> String {
        let spans: Vec<String> = all
            .iter()
            .map(|(a, b, new)| {
                format!(
                    "{{\"file_name\":\"src/a.rs\",\"byte_start\":{a},\"byte_end\":{b},\
                     \"suggested_replacement\":\"{new}\",\"suggestion_applicability\":\"{sure}\",\
                     \"expansion\":null}}"
                )
            })
            .collect();
        format!("{{\"level\":\"help\",\"message\":\"{said}\",\"spans\":[{}]}}", spans.join(","))
    }

    #[test]
    fn rustc_and_its_fixes() {
        let text = "fn f() -> i32 {\n    return 1;\n}\n";
        let dir = folder(&[("src/a.rs", text)]);
        let sure = "MachineApplicable";
        let children = [
            "{\"level\":\"help\",\"message\":\"for further information visit https://x.org/#a\",\"spans\":[]}".to_string(),
            "{\"level\":\"note\",\"message\":\"`#[warn(x)]` on by default\",\"spans\":[]}".to_string(),
            "{\"level\":\"note\",\"message\":\"think\",\"spans\":[]}".to_string(),
            suggestion("remove `return`", sure, &[(20, 29, "1")]),
        ];
        let one = message("clippy::needless_return", (20, 28), &children.join(","), "null");
        let noise = "{\"reason\":\"compiler-artifact\"}\nnot json\n";
        let all = read(&Format::Rustc, "clippy", &format!("{noise}{one}\n{one}\n"), &dir);
        assert_eq!(all.len(), 1);
        let f = &all[0];
        assert_eq!((f.line, f.col, f.source.as_str()), (1, 4, "clippy"));
        assert_eq!(f.rule(), "needless_return");
        assert_eq!(f.message, "no good\nhere\nnote: think");
        assert_eq!(f.link, "https://x.org/#a");
        assert_eq!(f.fixes[0].title, "Remove `return`: `1`");
        let (new, n) = apply(text, sure_of(&all));
        assert_eq!((new.as_str(), n), ("fn f() -> i32 {\n    1\n}\n", 1));

        // Two for one place are a choice, two places are one change.
        let kids = [
            suggestion("import one", "MaybeIncorrect", &[(0, 0, "use a;"), (0, 0, "use b;")]),
            suggestion("wrap it", sure, &[(20, 20, "("), (28, 28, ")")]),
            suggestion("fill this in", "HasPlaceholders", &[(20, 20, "/* x */")]),
        ];
        let all =
            read(&Format::Rustc, "", &message("E0432", (20, 28), &kids.join(","), "null"), &dir);
        let titles: Vec<_> = all[0].fixes.iter().map(|f| (f.title.as_str(), f.safe)).collect();
        let want =
            [("Import one: `use a;`", false), ("Import one: `use b;`", false), ("Wrap it", true)];
        assert_eq!(titles, want);
        assert_eq!(all[0].link, "https://doc.rust-lang.org/error_codes/E0432.html");
        fs::remove_dir_all(dir).unwrap();
    }

    fn sure_of(all: &[Finding]) -> Vec<&Fix> {
        sure(all)
    }

    #[test]
    fn macros_lead_back_to_us() {
        let dir = folder(&[("src/a.rs", "fn f() {}\nmac!();\n")]);
        let there = message("x", (5, 6), "", "null").replace("src/a.rs", "/rustc/lib/mac.rs");
        let back = "{\"span\":{\"file_name\":\"src/a.rs\",\"byte_start\":10,\"byte_end\":16,\"expansion\":null}}";
        let there = there.replace("\"expansion\":null", &format!("\"expansion\":{back}"));
        let all = read(&Format::Rustc, "", &there, &dir);
        assert_eq!(all[0].at, 10..16);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sarif_and_its_fixes() {
        let dir = folder(&[("a b.py", "import os\nx = 1\n")]);
        let out = r#"{"runs":[{"tool":{"driver":{"rules":[{"id":"F401","helpUri":"https://x.org"}]}},
            "results":[{"ruleId":"F401","level":"error","message":{"text":"unused"},
            "locations":[{"physicalLocation":{"artifactLocation":{"uri":"a%20b.py"},
              "region":{"startLine":1,"startColumn":8,"endLine":1,"endColumn":10}}}],
            "fixes":[{"description":{"text":"remove it"},"artifactChanges":[{"artifactLocation":{"uri":"a%20b.py"},
              "replacements":[{"deletedRegion":{"startLine":1,"startColumn":1,"endLine":2,"endColumn":1}}]}]}]}]}]}"#;
        let all = read(&Format::Sarif, "ruff", out, &dir);
        let f = &all[0];
        assert_eq!((f.at.clone(), f.link.as_str()), (7..9, "https://x.org"));
        assert_eq!(f.fixes[0].edits, [Edit { at: 0..10, text: String::new() }]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn findings_move_with_the_text() {
        let f = Finding {
            path: "x".into(),
            at: 10..14,
            line: 0,
            col: 0,
            severity: Severity::Hint,
            source: String::new(),
            code: String::new(),
            message: String::new(),
            link: String::new(),
            fixes: vec![],
            ways: vec![],
        };
        let after = |at, removed, added| {
            let mut f = f.clone();
            f.moved(at, removed, added).then_some(f.at)
        };
        assert_eq!(after(0, 0, 3), Some(13..17));
        assert_eq!(after(10, 0, 1), Some(11..15));
        assert_eq!(after(4, 3, 0), Some(7..11));
        assert_eq!(after(20, 5, 1), Some(10..14));
        assert_eq!(after(12, 0, 1), None);
        assert_eq!(after(14, 0, 1), None);
        assert_eq!(after(9, 1, 0), Some(9..13));
        assert_eq!(after(8, 4, 0), None);
    }

    #[test]
    fn fixes_do_not_fight() {
        let fix = |a, b, t: &str| Fix {
            title: String::new(),
            edits: vec![Edit { at: a..b, text: t.into() }],
            safe: true,
        };
        let all = [fix(0, 3, "A"), fix(2, 5, "B"), fix(5, 6, "C"), fix(9, 99, "D")];
        assert_eq!(apply("abcdefg", &all), ("AdeCg".into(), 3));
    }

    #[test]
    fn columns_of_all_sorts() {
        let t = Text::new("a\r\né😀x\n".into());
        assert_eq!(t.at(1, 2, Unit::Bytes), 5);
        assert_eq!(t.at(1, 2, Unit::Chars), 9);
        assert_eq!(t.at(1, 3, Unit::Utf16), 9);
        assert_eq!(t.at(1, 99, Unit::Chars), 10);
        assert_eq!(t.at(9, 0, Unit::Chars), 11);
        assert_eq!(t.place(9), (1, 2));
    }
}

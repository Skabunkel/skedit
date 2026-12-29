//! Changes a language server proposes: to several files at once, and by name.

use crate::findings::{Edit, Text, Unit};
use crate::json::Json;
use crate::lsp::{Pos, path_of, pos};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Changes to any number of files, in lines and columns.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edits {
    pub files: BTreeMap<PathBuf, Vec<(Pos, Pos, String)>>,
    /// New files. Their text is in `files`.
    pub creates: Vec<PathBuf>,
    pub moves: Vec<(PathBuf, PathBuf)>,
    /// Something we do not do, in words.
    pub refused: Option<String>,
}

/// Something the server can do about a place in the code.
#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub title: String,
    /// `quickfix`, `refactor.extract` and so on.
    pub kind: String,
    /// The server would do this one first.
    pub preferred: bool,
    pub edits: Option<Edits>,
    /// What to ask the server to run, with what.
    pub command: Option<(String, Json)>,
    /// As it came. The server wants it back when `edits` are still missing.
    pub raw: Json,
}

/// Something a file defines.
#[derive(Clone, Debug, PartialEq)]
pub struct Symbol {
    pub name: String,
    pub kind: &'static str,
    pub within: String,
    pub at: Pos,
}

impl Edits {
    pub fn read(j: &Json) -> Edits {
        let mut out = Edits::default();
        let mut add = |uri: &Json, edits: &Json| {
            let Some(path) = uri.str().and_then(path_of) else { return };
            let one = |e: &Json| {
                let r = e.get("range");
                let text = e.get("newText").str().unwrap_or_default().to_string();
                (pos(r.get("start")), pos(r.get("end")), text)
            };
            out.files.entry(path).or_default().extend(edits.arr().iter().map(one));
        };
        let changes = j.get("documentChanges");
        if let (Json::Obj(all), true) = (j.get("changes"), changes.is_null()) {
            all.iter().for_each(|(uri, edits)| add(&uri.as_str().into(), edits));
        }
        for c in changes.arr().iter().filter(|c| c.get("kind").is_null()) {
            add(c.path("textDocument/uri"), c.get("edits"));
        }
        for c in changes.arr() {
            let path = |k| c.get(k).str().and_then(path_of);
            match c.get("kind").str() {
                Some("create") => out.creates.extend(path("uri")),
                Some("rename") => out.moves.extend(path("oldUri").zip(path("newUri"))),
                Some(other) => out.refused = Some(format!("it wants to {other} a file")),
                None => {}
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.files.values().all(Vec::is_empty) && self.creates.is_empty() && self.moves.is_empty()
    }

    /// How many places change.
    pub fn count(&self) -> usize {
        self.files.values().map(Vec::len).sum()
    }
}

/// Turns edits into bytes with `at`, in order. Two that overlap are a mistake of
/// whoever made them, and doing only one could leave nonsense.
pub fn in_bytes(
    edits: &[(Pos, Pos, String)],
    at: impl Fn(Pos) -> u64,
) -> Result<Vec<Edit>, String> {
    let mut out: Vec<Edit> =
        edits.iter().map(|(a, b, t)| Edit { at: at(*a)..at(*b), text: t.clone() }).collect();
    out.sort_by_key(|e| (e.at.start, e.at.end));
    let fine = out.iter().all(|e| e.at.start <= e.at.end)
        && out.windows(2).all(|w| w[0].at.end <= w[1].at.start);
    if fine { Ok(out) } else { Err("the server sent changes that overlap".into()) }
}

/// Carries out edits on a whole text.
pub fn changed(text: &str, edits: &[(Pos, Pos, String)], utf8: bool) -> Result<String, String> {
    let lines = Text::new(text.to_string());
    let unit = if utf8 { Unit::Bytes } else { Unit::Utf16 };
    let edits = in_bytes(edits, |p| lines.at(p.line.into(), p.col.into(), unit))?;
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for e in &edits {
        out += &text[done..e.at.start as usize];
        out += &e.text;
        done = e.at.end as usize;
    }
    Ok(out + &text[done..])
}

pub fn actions(j: &Json) -> Vec<Action> {
    let mut all: Vec<Action> = j.arr().iter().filter_map(action).collect();
    let rank = |a: &Action| match a.kind.as_str() {
        _ if a.preferred => 0,
        k if k.starts_with("quickfix") => 1,
        k if k.starts_with("source") => 3,
        _ => 2,
    };
    all.sort_by_key(rank);
    all
}

/// Reads one. `None` when the server says it is of no use here.
pub fn action(j: &Json) -> Option<Action> {
    let title = j.get("title").str()?.trim();
    if title.is_empty() || !j.get("disabled").is_null() {
        return None;
    }
    // A bare command has its name where others have an object.
    let c = if j.get("command").str().is_some() { j } else { j.get("command") };
    let command = c.get("command").str().map(|n| (n.to_string(), c.get("arguments").clone()));
    let edit = j.get("edit");
    Some(Action {
        title: title.lines().next()?.to_string(),
        kind: j.get("kind").str().unwrap_or_default().to_string(),
        preferred: *j.get("isPreferred") == Json::Bool(true),
        edits: (!edit.is_null()).then(|| Edits::read(edit)),
        command,
        raw: j.clone(),
    })
}

/// Where something is, from a `Location` or a `LocationLink`.
pub fn place(j: &Json) -> Option<(PathBuf, Pos)> {
    let (uri, range) = match j.get("targetUri") {
        Json::Null => (j.get("uri"), j.get("range")),
        t => (t, j.get("targetSelectionRange")),
    };
    Some((path_of(uri.str()?)?, pos(range.get("start"))))
}

pub fn symbols(j: &Json) -> Vec<Symbol> {
    fn go(j: &Json, within: &str, out: &mut Vec<Symbol>) {
        for s in j.arr() {
            let Some(name) = s.get("name").str() else { continue };
            // An older kind of answer is flat, and says where in `location`.
            let (range, within) = match s.get("selectionRange") {
                Json::Null => (
                    s.path("location/range"),
                    s.get("containerName").str().unwrap_or(within).to_string(),
                ),
                r => (r, within.to_string()),
            };
            out.push(Symbol {
                name: name.into(),
                kind: kind(s.get("kind").num().unwrap_or(0.0) as usize),
                within,
                at: pos(range.get("start")),
            });
            go(s.get("children"), name, out);
        }
    }
    let mut out = Vec::new();
    go(j, "", &mut out);
    out.sort_by_key(|s| s.at);
    out
}

fn kind(n: usize) -> &'static str {
    const NAMES: [&str; 26] = [
        "file",
        "module",
        "namespace",
        "package",
        "class",
        "method",
        "property",
        "field",
        "constructor",
        "enum",
        "interface",
        "function",
        "variable",
        "constant",
        "string",
        "number",
        "boolean",
        "array",
        "object",
        "key",
        "null",
        "variant",
        "struct",
        "event",
        "operator",
        "type parameter",
    ];
    n.checked_sub(1).and_then(|n| NAMES.get(n)).copied().unwrap_or("")
}

/// The part of a text that is different: from where, up to where in the old and in
/// the new one. All of these are places where both can be cut.
pub fn difference(old: &str, new: &str) -> (usize, usize, usize) {
    let (a, b) = (old.as_bytes(), new.as_bytes());
    // Not in the middle of a character, or of a Windows line end.
    let cut = |s: &str, i: usize| {
        let b = s.as_bytes();
        s.is_char_boundary(i) && !(i > 0 && b[i - 1] == b'\r' && b.get(i) == Some(&b'\n'))
    };
    let mut start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    while !cut(old, start) || !cut(new, start) {
        start -= 1;
    }
    let most = a.len().min(b.len()) - start;
    let mut same =
        a.iter().rev().zip(b.iter().rev()).take(most).take_while(|(x, y)| x == y).count();
    while !cut(old, a.len() - same) || !cut(new, b.len() - same) {
        same -= 1;
    }
    (start, a.len() - same, b.len() - same)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(s: &str) -> Json {
        Json::parse(s).unwrap()
    }

    #[test]
    fn differences_are_small_and_cut_right() {
        let diff = |a: &str, b: &str| {
            let (s, x, y) = difference(a, b);
            assert_eq!(format!("{}{}{}", &a[..s], &b[s..y], &a[x..]), b, "{a:?} -> {b:?}");
            (a[s..x].to_string(), b[s..y].to_string())
        };
        assert_eq!(diff("one two", "one 2 two"), ("".into(), "2 ".into()));
        assert_eq!(diff("aaa", "aa"), ("a".into(), "".into()));
        assert_eq!(diff("same", "same"), ("".into(), "".into()));
        // These two letters share their first byte.
        assert_eq!(diff("xåy", "xäy"), ("å".into(), "ä".into()));
        assert_eq!(diff("a\r\nb", "a\nb"), ("\r\n".into(), "\n".into()));
        assert_eq!(diff("a\r\nb", "a\r\n\r\nb"), ("".into(), "\r\n".into()));
        assert_eq!(diff("", "new"), ("".into(), "new".into()));
    }

    #[test]
    fn edits_of_several_files() {
        let uri = |p: &str| crate::lsp::uri(&std::env::temp_dir().join(p));
        let edit = |l: u32, a: u32, b: u32, t: &str| {
            format!(
                r#"{{"range": {{"start": {{"line": {l}, "character": {a}}}, "end": {{"line": {l}, "character": {b}}}}}, "newText": "{t}"}}"#
            )
        };
        let two = format!(
            r#"{{"documentChanges": [
                {{"textDocument": {{"uri": "{}", "version": 3}}, "edits": [{}, {}]}},
                {{"kind": "rename", "oldUri": "{}", "newUri": "{}"}}]}}"#,
            uri("a"),
            edit(1, 2, 3, "y"),
            edit(0, 0, 1, "x"),
            uri("a"),
            uri("b")
        );
        let e = Edits::read(&json(&two));
        assert_eq!((e.count(), e.moves.len(), e.refused.clone()), (2, 1, None));
        let edits = e.files.values().next().unwrap();
        assert_eq!(changed("å1\n😀2\n", edits, false).unwrap(), "x1\n😀y\n");
        let old = format!(r#"{{"changes": {{"{}": [{}]}}}}"#, uri("a"), edit(1, 2, 3, "3"));
        let e = Edits::read(&json(&old));
        let edits = e.files.values().next().unwrap();
        assert_eq!(changed("å1\n😀2\n", edits, false).unwrap(), "å1\n😀3\n");
        let bad = r#"{"documentChanges": [{"kind": "delete", "uri": "file:///x"}]}"#;
        assert!(Edits::read(&json(bad)).refused.unwrap().contains("delete"));

        let both = [(Pos { line: 0, col: 0 }, Pos { line: 0, col: 3 }, String::new())];
        let both =
            [both[0].clone(), (Pos { line: 0, col: 2 }, Pos { line: 0, col: 4 }, "x".into())];
        assert!(changed("abcdef", &both, true).is_err());
    }

    #[test]
    fn actions_in_all_shapes() {
        let all = actions(&json(
            r#"[{"title": "Extract", "kind": "refactor.extract", "data": 1},
                {"title": "Import x", "kind": "quickfix", "edit": {"changes": {}}},
                {"title": "No", "disabled": {"reason": "never"}},
                {"title": "Old way", "command": "do.it", "arguments": [1]},
                {"title": "Best", "isPreferred": true, "command": {"command": "c", "arguments": []}}]"#,
        ));
        let titles: Vec<&str> = all.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(titles, ["Best", "Import x", "Extract", "Old way"]);
        assert!(all[1].edits.is_some() && all[2].edits.is_none() && all[2].command.is_none());
        assert_eq!(all[3].command, Some(("do.it".into(), json("[1]"))));
    }
}

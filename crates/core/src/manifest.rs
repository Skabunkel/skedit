//! Reading and changing `Cargo.toml`.
//!
//! Changes touch only what they are about. Comments, spacing and whatever else is
//! in the file stay as they are.

use crate::json::Json;
use std::ops::Range;

/// The whole file as data. Tables are objects, and `[[x]]` are lists of those.
pub fn read(s: &str) -> Result<Json, String> {
    let mut out = Json::Obj(vec![]);
    let mut section: Vec<&str> = Vec::new();
    let mut at = 0;
    while let Some(all) = statement(s, at) {
        at = all.end;
        let fail = |what: &str| format!("{}: {what}", s[..all.start].matches('\n').count() + 1);
        let text = &s[all.clone()];
        if text.starts_with('[') {
            let list = text.strip_prefix("[[").and_then(|t| t.strip_suffix("]]"));
            let name = list.or_else(|| text.strip_prefix('[')?.strip_suffix(']'));
            section = path(name.ok_or_else(|| fail("this section has no end"))?);
            let slot = slot(&mut out, &section).ok_or_else(|| fail("this is something else"))?;
            match (list, &mut *slot) {
                (Some(_), Json::Arr(a)) => a.push(Json::Obj(vec![])),
                (Some(_), j) => *j = Json::Arr(vec![Json::Obj(vec![])]),
                (None, j @ Json::Null) => *j = Json::Obj(vec![]),
                _ => {}
            }
            continue;
        }
        let (key, value) =
            pair(s, all.clone()).ok_or_else(|| fail("expected `name = value` here"))?;
        let mut place = section.clone();
        place.extend(path(&s[key]));
        let slot = slot(&mut out, &place).ok_or_else(|| fail("this is something else"))?;
        *slot = data(s, value).ok_or_else(|| fail("cannot read this value"))?;
    }
    Ok(out)
}

/// The place for something, made when it is not there. Of a list, the last one.
fn slot<'a>(mut j: &'a mut Json, path: &[&str]) -> Option<&'a mut Json> {
    for key in path {
        if let Json::Arr(a) = j {
            j = a.last_mut()?;
        }
        if j.is_null() {
            *j = Json::Obj(vec![]);
        }
        let Json::Obj(o) = j else { return None };
        let i = o.iter().position(|(k, _)| k == key).unwrap_or_else(|| {
            o.push((key.to_string(), Json::Null));
            o.len() - 1
        });
        j = &mut o[i].1;
    }
    Some(j)
}

fn data(s: &str, value: Range<usize>) -> Option<Json> {
    let text = &s[value.clone()];
    let inside = value.start + 1..value.end.max(value.start + 2) - 1;
    Some(match text.chars().next()? {
        '"' | '\'' => Json::Str(plain(text)?),
        '[' if text.len() > 1 && text.ends_with(']') => {
            Json::Arr(entries(s, inside).into_iter().map(|e| data(s, e)).collect::<Option<_>>()?)
        }
        '{' if text.len() > 1 && text.ends_with('}') => {
            let mut out = Json::Obj(vec![]);
            for e in entries(s, inside) {
                let (key, value) = pair(s, e)?;
                *slot(&mut out, &path(&s[key]))? = data(s, value)?;
            }
            out
        }
        '[' | '{' => return None,
        _ => match text {
            "true" => Json::Bool(true),
            "false" => Json::Bool(false),
            _ => text.parse().map_or_else(|_| Json::Str(text.into()), Json::Num),
        },
    })
}

/// What a quoted string says.
fn plain(text: &str) -> Option<String> {
    let quote = &text[..1];
    let long = quote.repeat(3);
    let inner = match text.strip_prefix(&long) {
        Some(t) => t.strip_suffix(&long)?.trim_start_matches('\n'),
        None => text.strip_prefix(quote)?.strip_suffix(quote)?,
    };
    if quote == "'" || !inner.contains('\\') {
        return Some(inner.into());
    }
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            'u' => {
                let hex: String = chars.by_ref().take(4).collect();
                out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
            }
            c => out.push(c),
        }
    }
    Some(out)
}

/// Changes strings, given where they are and what they say.
pub fn swap(s: &str, f: &dyn Fn(&[&str], &str) -> Option<String>) -> String {
    fn walk<'a>(
        s: &'a str,
        at: &[&'a str],
        value: Range<usize>,
        out: &mut Vec<(Range<usize>, String)>,
        f: &dyn Fn(&[&str], &str) -> Option<String>,
    ) {
        let inside = value.start + 1..value.end.max(value.start + 2) - 1;
        match s[value.clone()].chars().next() {
            Some('"' | '\'') if value.len() > 1 => {
                out.extend(f(at, &s[inside.clone()]).map(|new| (inside, new)));
            }
            Some('[') => entries(s, inside).into_iter().for_each(|e| walk(s, at, e, out, f)),
            Some('{') => {
                for (key, value) in entries(s, inside).into_iter().filter_map(|e| pair(s, e)) {
                    let mut at = at.to_vec();
                    at.extend(path(&s[key]));
                    walk(s, &at, value, out, f);
                }
            }
            _ => {}
        }
    }
    let mut edits = Vec::new();
    for (section, all) in statements(s) {
        if let Some((key, value)) = pair(s, all) {
            let mut at = section;
            at.extend(path(&s[key]));
            walk(s, &at, value, &mut edits, f);
        }
    }
    let mut out = s.to_string();
    edits.into_iter().rev().for_each(|(r, new)| out.replace_range(r, &new));
    out
}

/// Every `name = value`, with the section it is in.
fn statements(s: &str) -> Vec<(Vec<&str>, Range<usize>)> {
    let (mut section, mut at, mut out) = (Vec::new(), 0, Vec::new());
    while let Some(all) = statement(s, at) {
        at = all.end;
        if s[all.clone()].starts_with('[') {
            section = path(s[all].trim_matches(['[', ']']));
        } else {
            out.push((section.clone(), all));
        }
    }
    out
}

/// The end of the line something is on, with its line break.
fn line_end(s: &str, at: usize) -> usize {
    s[at..].find('\n').map_or(s.len(), |i| at + i + 1)
}

/// Puts a line at the end of a section, which is made when there is none.
pub fn add(s: &str, section: &str, line: &str) -> String {
    let want = path(section);
    let mut at = 0;
    let mut end = None;
    let mut here = false;
    while let Some(all) = statement(s, at) {
        at = all.end;
        if s[all.clone()].starts_with('[') {
            let single = !s[all.clone()].starts_with("[[");
            here = single && path(s[all.clone()].trim_matches(['[', ']'])) == want;
        }
        if here {
            end = Some(line_end(s, all.end));
        }
    }
    let nl = if s.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = s.to_string();
    match end {
        Some(end) => {
            let before = if s[..end].ends_with('\n') { "" } else { nl };
            out.insert_str(end, &format!("{before}{line}{nl}"));
        }
        None => {
            let kept = out.trim_end().len();
            out.truncate(kept);
            let gap = if out.is_empty() { String::new() } else { format!("{nl}{nl}") };
            out.push_str(&format!("{gap}[{section}]{nl}{line}{nl}"));
        }
    }
    out
}

/// Takes `name` out of a section, however it is written. None when it is not there.
pub fn remove(s: &str, section: &str, name: &str) -> Option<String> {
    let mut want = path(section);
    want.push(name);
    let mut gone: Vec<Range<usize>> = Vec::new();
    let line = |at: usize| s[..at].rfind('\n').map_or(0, |i| i + 1);
    let mut at = 0;
    let mut here: Vec<&str> = Vec::new();
    let mut table = false;
    while let Some(all) = statement(s, at) {
        at = all.end;
        let text = &s[all.clone()];
        if text.starts_with('[') {
            here = path(text.trim_matches(['[', ']']));
            table = here.starts_with(&want);
            if table {
                gone.push(line(all.start)..line_end(s, all.end));
            }
            continue;
        }
        if table {
            if let Some(g) = gone.last_mut() {
                g.end = line_end(s, all.end);
            }
            continue;
        }
        let Some((key, _)) = pair(s, all.clone()) else { continue };
        let mut place = here.clone();
        place.extend(path(&s[key]));
        if place.starts_with(&want) {
            gone.push(line(all.start)..line_end(s, all.end));
        }
    }
    if gone.is_empty() {
        return None;
    }
    let mut out = s.to_string();
    for mut g in gone.into_iter().rev() {
        // No two blank lines where a table was.
        while out[..g.start].ends_with("\n\n") && out[g.end..].starts_with('\n') {
            g.end += 1;
        }
        out.replace_range(g, "");
    }
    Some(out)
}

/// Where a section says `name`, however it is written.
pub fn place(s: &str, section: &str, name: &str) -> Option<Range<usize>> {
    let mut want = path(section);
    want.push(name);
    let mut at = 0;
    let mut here: Vec<&str> = Vec::new();
    while let Some(all) = statement(s, at) {
        at = all.end;
        let text = &s[all.clone()];
        if text.starts_with('[') {
            here = path(text.trim_matches(['[', ']']));
            if here.starts_with(&want) {
                return Some(all.start..all.start + text.trim_end().len());
            }
            continue;
        }
        let Some((key, _)) = pair(s, all) else { continue };
        let mut place = here.clone();
        place.extend(path(&s[key.clone()]));
        if place.starts_with(&want) {
            return Some(key.start..key.start + s[key].trim_end().len());
        }
    }
    None
}

/// Puts something on a list of strings, on a line of its own when the others are.
/// None when there is no such list.
pub fn add_to_list(s: &str, list: &[&str], item: &str) -> Option<String> {
    let (value, last) = statements(s).into_iter().find_map(|(mut place, all)| {
        let (key, value) = pair(s, all)?;
        place.extend(path(&s[key]));
        let text = &s[value.clone()];
        let ok = place == list && text.starts_with('[') && text.ends_with(']') && text.len() > 1;
        let last = ok.then(|| entries(s, value.start + 1..value.end - 1).pop())?;
        Some((value, last))
    })?;
    let mut out = s.to_string();
    let Some(last) = last else {
        out.replace_range(value, &format!("[\"{item}\"]"));
        return Some(out);
    };
    let start = s[..last.start].rfind('\n').map_or(0, |i| i + 1);
    let lead = &s[start..last.start];
    let text = match lead.trim().is_empty() && start > value.start {
        true => format!(",\n{lead}\"{item}\""),
        false => format!(", \"{item}\""),
    };
    out.insert_str(last.end, &text);
    Some(out)
}

/// Takes features away from a package on the list. None when it is not listed in
/// a way we know, or does not have all of them.
pub fn take_out(toml: &str, name: &str, gone: &[String]) -> Option<String> {
    let mut out = toml.to_string();
    // One at a time. The next one is somewhere else after that.
    let mut left: Vec<&String> = gone.iter().collect();
    while let Some(list) = features_of(&out, name) {
        let all = entries(&out, list.value.start + 1..list.value.end - 1);
        let goes = |e: &Range<usize>| gone.iter().any(|g| unquote(&out[e.clone()]) == g);
        let Some(one) = all.iter().find(|e| goes(e)) else { break };
        left.retain(|g| *g != unquote(&out[one.clone()]));
        if all.len() > 1 {
            cut(&mut out, one.clone());
        } else if list.inline {
            cut(&mut out, list.all);
        } else {
            // A line of its own, with whatever is behind it.
            let start = out[..list.all.start].rfind('\n').map_or(0, |i| i + 1);
            let end = out[list.all.end..].find('\n').map_or(out.len(), |i| list.all.end + i + 1);
            out.replace_range(start..end, "");
        }
    }
    left.is_empty().then_some(out)
}

/// `features = ["a", "b"]`, wherever that is.
struct List {
    all: Range<usize>,
    value: Range<usize>,
    /// Between other things in braces.
    inline: bool,
}

fn features_of(s: &str, name: &str) -> Option<List> {
    let mut section: Vec<&str> = Vec::new();
    let mut at = 0;
    while let Some(all) = statement(s, at) {
        at = all.end;
        let text = &s[all.clone()];
        if text.starts_with('[') {
            section = path(text.trim_matches(['[', ']']));
            continue;
        }
        let Some((key, value)) = pair(s, all.clone()) else { continue };
        let mut place = section.clone();
        place.extend(path(&s[key]));
        // Closed as well: people can be halfway through typing it.
        let within = |value: &Range<usize>, open: char, close: char| {
            value.len() > 1 && s[value.clone()].starts_with(open) && s[..value.end].ends_with(close)
        };
        let list = |value: &Range<usize>| within(value, '[', ']');
        if place == ["dependencies", name, "features"] && list(&value) {
            return Some(List { all, value, inline: false });
        }
        if place == ["dependencies", name] && within(&value, '{', '}') {
            let inside = entries(s, value.start + 1..value.end - 1);
            let found = inside.into_iter().find_map(|all| {
                let (key, value) = pair(s, all.clone())?;
                (path(&s[key]) == ["features"] && list(&value)).then_some((all, value))
            });
            let (all, value) = found?;
            return Some(List { all, value, inline: true });
        }
    }
    None
}

/// Cuts something out of a list, with the comma that went with it.
fn cut(s: &mut String, one: Range<usize>) {
    let blank = [' ', '\t'];
    let Range { mut start, mut end } = one;
    let rest = &s[end..];
    if let Some(after) = rest.trim_start_matches(blank).strip_prefix(',') {
        end = s.len() - after.trim_start_matches(blank).len();
    } else if let Some(before) = s[..start].trim_end().strip_suffix(',') {
        start = before.len();
    }
    // Nothing else on that line: then the line goes too.
    let line = s[..start].rfind('\n').map_or(0, |i| i + 1);
    if s[line..start].trim().is_empty() && s[end..].starts_with('\n') && line > 0 {
        (start, end) = (line, end + 1);
    }
    s.replace_range(start..end, "");
}

/// The next `key = value` or `[section]`, from its first letter to its last.
fn statement(s: &str, from: usize) -> Option<Range<usize>> {
    let mut start = from;
    loop {
        start += s[start..].len() - s[start..].trim_start().len();
        match s[start..].chars().next()? {
            '#' => start = scan(s, start, |c| c == '\n'),
            _ => break,
        }
    }
    let end = scan(s, start, |c| c == '\n' || c == '#');
    Some(start..start + s[start..end].trim_end().len())
}

/// The parts of a list or of what is in braces, without commas and comments.
fn entries(s: &str, inside: Range<usize>) -> Vec<Range<usize>> {
    let (mut out, mut at) = (Vec::new(), inside.start);
    let s = &s[..inside.end];
    while let Some(all) = statement_in(s, at) {
        at = (all.end..s.len()).find(|i| s.as_bytes()[*i] == b',').map_or(s.len(), |i| i + 1);
        // A comment before the comma can have commas too.
        if let Some(c) = s[all.end..at].find('#') {
            at = scan(s, all.end + c, |c| c == '\n');
            at = s[at..].find(',').map_or(s.len(), |i| at + i + 1);
        }
        out.push(all);
    }
    out
}

fn statement_in(s: &str, from: usize) -> Option<Range<usize>> {
    let start = statement(s, from)?.start;
    let end = scan(s, start, |c| matches!(c, ',' | '#' | '\n'));
    Some(start..start + s[start..end].trim_end().len())
}

/// Where the key and the value of `key = value` are.
fn pair(s: &str, all: Range<usize>) -> Option<(Range<usize>, Range<usize>)> {
    let sign = scan(&s[..all.end], all.start, |c| c == '=');
    let value = s.get(sign + 1..all.end)?;
    let start = all.end - value.trim_start().len();
    let key = all.start..all.start + s[all.start..sign].trim_end().len();
    (start < all.end).then_some((key, start..all.end))
}

/// Goes to the first letter that will do, outside strings, lists and braces.
fn scan(s: &str, from: usize, stop: impl Fn(char) -> bool) -> usize {
    let (mut depth, mut at) = (0usize, from);
    while let Some(c) = s[at..].chars().next() {
        if depth == 0 && at > from && stop(c) {
            return at;
        }
        match c {
            '[' | '{' => depth += 1,
            ']' | '}' => depth = depth.saturating_sub(1),
            '"' | '\'' => {
                at = string(s, at, c);
                continue;
            }
            // Of no use for finding brackets.
            '#' => {
                at += s[at..].find('\n').unwrap_or(s.len() - at);
                continue;
            }
            _ => {}
        }
        at += c.len_utf8();
    }
    s.len()
}

/// The end of the string that starts here.
fn string(s: &str, from: usize, quote: char) -> usize {
    let long = quote.to_string().repeat(3);
    if s[from..].starts_with(&long) {
        return s[from + 3..].find(&long).map_or(s.len(), |i| from + i + 6);
    }
    let mut skip = false;
    for (i, c) in s[from + 1..].char_indices() {
        match c {
            _ if skip => skip = false,
            '\\' if quote == '"' => skip = true,
            c if c == quote => return from + 1 + i + 1,
            _ => {}
        }
    }
    s.len()
}

fn unquote(s: &str) -> &str {
    s.trim_matches(['"', '\''])
}

/// `target.'cfg(unix)'.dependencies` in parts.
fn path(s: &str) -> Vec<&str> {
    let (mut out, mut at) = (Vec::new(), 0);
    while at < s.len() {
        let end = scan(s, at, |c| c == '.');
        out.push(unquote(s[at..end].trim()));
        at = end + 1;
    }
    out
}

/// Takes a string off a list. None when it is not on there.
pub fn remove_from_list(s: &str, list: &[&str], item: &str) -> Option<String> {
    let hit = statements(s).into_iter().find_map(|(mut place, all)| {
        let (key, value) = pair(s, all)?;
        place.extend(path(&s[key]));
        let ok = place == list && s[value.clone()].starts_with('[') && value.len() > 1;
        let all = ok.then(|| entries(s, value.start + 1..value.end - 1))?;
        all.into_iter().find(|e| unquote(&s[e.clone()]) == item)
    })?;
    let mut out = s.to_string();
    cut(&mut out, hit);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn without(toml: &str, gone: &[&str]) -> Option<String> {
        take_out(toml, "a-b", &gone.iter().map(|g| g.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn features_go_and_the_rest_stays() {
        let toml = |list: &str| {
            format!(
                "# mine\n[dependencies]\nx = {{ features = [\"one\"] }}\na-b = {{ version = \"1\"{list} }} # keep\n[other]\nfeatures = [\"one\"]\n"
            )
        };
        let all = toml(", features = [\"one\", \"two\", 'three']");
        let out = |gone: &[&str]| without(&all, gone).unwrap();
        assert_eq!(out(&["one"]), toml(", features = [\"two\", 'three']"));
        assert_eq!(out(&["two"]), toml(", features = [\"one\", 'three']"));
        assert_eq!(out(&["three"]), toml(", features = [\"one\", \"two\"]"));
        assert_eq!(out(&["three", "one"]), toml(", features = [\"two\"]"));
        assert_eq!(out(&["three", "one", "two"]), toml(""));
        assert_eq!(without(&all, &["four"]), None);
        assert_eq!(without(&all, &["one", "four"]), None);
        assert_eq!(take_out(&all, "b", &["one".into()]), None);
    }

    const TOML: &str = r#"# mine
[workspace]
members = [
    "app", # this one
    "libs/*",
]
[package]
name = "a" # x = "y"
"quoted key" = 'C:\new'
edition.workspace = true
[[bin]]
name = "one"
[[bin]]
name = "two"
[dependencies]
b = { path = "../b", features = ["x", "y"] }
c = "1.0"

[dependencies.d]
path = "../d"
version = "2"

[target.'cfg(unix)'.dependencies]
e = "1"
"#;

    #[test]
    fn reads_what_cargo_reads() {
        let j = read(TOML).unwrap();
        let members: Vec<_> = j.path("workspace/members").arr().iter().map(|m| m.str()).collect();
        assert_eq!(members, [Some("app"), Some("libs/*")]);
        assert_eq!(j.path("package/quoted key").str(), Some("C:\\new"));
        assert_eq!(*j.path("package/edition/workspace"), Json::Bool(true));
        assert_eq!(j.get("bin").arr()[1].get("name").str(), Some("two"));
        assert_eq!(j.path("dependencies/b/features").arr().len(), 2);
        assert_eq!(j.path("dependencies/d/path").str(), Some("../d"));
        assert_eq!(j.get("target").get("cfg(unix)").path("dependencies/e").str(), Some("1"));
        assert_eq!(read("a = \"x\\ty\\u00e9\"").unwrap().get("a").str(), Some("x\tyé"));
        for (bad, line) in
            [("[a", 1), ("\nb", 2), ("a = [", 1), ("a = {", 1), ("a = 1\na.b = 2", 2)]
        {
            let e = read(bad).unwrap_err();
            assert!(e.starts_with(&format!("{line}:")), "{bad}: {e}");
        }
    }

    #[test]
    fn small_changes_stay_small() {
        let new = add(TOML, "dependencies", "z = \"3\"");
        assert_eq!(new, TOML.replace("c = \"1.0\"\n", "c = \"1.0\"\nz = \"3\"\n"));
        let new = add("[package]\nname = \"a\"\n\n", "dependencies", "z = \"3\"");
        assert_eq!(new, "[package]\nname = \"a\"\n\n[dependencies]\nz = \"3\"\n");
        assert_eq!(add("[dependencies]", "dependencies", "z = 1"), "[dependencies]\nz = 1\n");

        assert_eq!(remove(TOML, "dependencies", "c").unwrap(), TOML.replace("c = \"1.0\"\n", ""));
        let table = "\n[dependencies.d]\npath = \"../d\"\nversion = \"2\"\n";
        assert_eq!(remove(TOML, "dependencies", "d").unwrap(), TOML.replace(table, ""));
        assert_eq!(remove(TOML, "dependencies", "e"), None);

        let new = add_to_list(TOML, &["workspace", "members"], "new").unwrap();
        assert_eq!(new, TOML.replace("\"libs/*\",", "\"libs/*\",\n    \"new\","));
        let one = add_to_list("a = [\"x\"]", &["a"], "y").unwrap();
        assert_eq!(one, "a = [\"x\", \"y\"]");
        assert_eq!(add_to_list("a = []", &["a"], "y").unwrap(), "a = [\"y\"]");
        assert_eq!(add_to_list("a = 1", &["a"], "y"), None);
        let less = remove_from_list(TOML, &["workspace", "members"], "libs/*").unwrap();
        assert_eq!(less, TOML.replace("    \"libs/*\",\n", ""));
        assert_eq!(remove_from_list("a = [\"x\", \"y\"]", &["a"], "x").unwrap(), "a = [\"y\"]");
        assert_eq!(remove_from_list(TOML, &["workspace", "members"], "x"), None);

        let new = swap(TOML, &|at, text| {
            (at.last() == Some(&"path")).then(|| text.replace("..", "../.."))
        });
        assert_eq!(new, TOML.replace("../", "../../"));
    }

    #[test]
    fn every_way_to_write_it() {
        // First in the braces.
        let s = "dependencies.a-b = { features = [\"x\"], version = \"1\" }";
        assert_eq!(without(s, &["x"]).unwrap(), "dependencies.a-b = { version = \"1\" }");
        // A section, and a list over several lines with remarks.
        let s = "[dependencies.\"a-b\"]\nversion = \"1\" # ] \"\nfeatures = [\n  \"x\", # why, x\n  # about y\n  \"y\",\n  \"z\"\n]\n";
        let y = "[dependencies.\"a-b\"]\nversion = \"1\" # ] \"\nfeatures = [\n  \"x\", # why, x\n  # about y\n  \"z\"\n]\n";
        assert_eq!(without(s, &["y"]).unwrap(), y);
        let z = without(s, &["z"]).unwrap();
        assert!(z.ends_with("  # about y\n  \"y\"\n]\n"), "{z}");
        let none = without(s, &["x", "y", "z"]).unwrap();
        assert_eq!(none, "[dependencies.\"a-b\"]\nversion = \"1\" # ] \"\n");
        // In dots.
        let s = "[dependencies]\na-b.version = \"1\"\na-b.features = [\"x\"]\nc = \"1\"\n";
        assert_eq!(without(s, &["x"]).unwrap(), "[dependencies]\na-b.version = \"1\"\nc = \"1\"\n");
        // Not ours to touch, or not there.
        for s in [
            "[dev-dependencies]\na-b = { features = [\"x\"] }\n",
            "[dependencies]\na-b = \"1\"\n",
            "[dependencies]\n# a-b = { features = [\"x\"] }\n",
            "x = \"\"\"\n[dependencies]\na-b = { features = [\"x\"] }\n\"\"\"\n",
            "",
            "[",
            "a = ",
            "[dependencies]\na-b = { features = [\"é",
            "[dependencies.a-b]\nfeatures = [\"x\", é",
            "= [",
        ] {
            assert_eq!(without(s, &["x"]), None, "{s}");
        }
    }
}

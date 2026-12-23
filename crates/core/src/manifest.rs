//! Turning features off in a `Cargo.toml`. Cargo itself can only turn them on.
//!
//! Only the names that have to go are cut out. Comments, spacing and whatever
//! else is said about a package stay as they are.

use std::ops::Range;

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

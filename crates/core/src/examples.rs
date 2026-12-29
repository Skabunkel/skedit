//! Checks a syntax file with examples. What should come out is in comments below
//! the line it is about:
//!
//! ```text
//! const x = 1;
//! // <- keyword
//! //        ^ number
//! ```

use crate::highlight::{Class, Highlighter, State};
use std::collections::BTreeSet;

struct Want<'a> {
    from: usize,
    to: usize,
    class: &'a str,
}

/// Reads one of those comments.
fn want<'a>(line: &'a str, comment: &str) -> Option<Want<'a>> {
    let marks = [comment, "<!--"];
    let start = line.len() - line.trim_start().len();
    let mark = marks.iter().find(|m| !m.is_empty() && line[start..].starts_with(**m))?;
    let rest = line[start + mark.len()..].trim_end_matches("-->").trim_end();
    let (what, class) = rest.trim_start().split_once(' ')?;
    let class = class.trim();
    let from = start + mark.len() + (rest.len() - rest.trim_start().len());
    let one = class.bytes().all(|c| c.is_ascii_lowercase());
    match what {
        _ if !one || class.is_empty() => None,
        "<-" => Some(Want { from: start, to: start + 1, class }),
        w if w.bytes().all(|c| c == b'^') => Some(Want { from, to: from + w.len(), class }),
        _ => None,
    }
}

/// How many were right, and what was not: the line, and why.
pub fn check(h: &Highlighter, text: &str) -> (usize, Vec<(usize, String)>) {
    let (mut good, mut bad) = (0, Vec::new());
    let mut state = State::default();
    let mut above = (0, "", Vec::new());
    for (n, line) in text.lines().enumerate() {
        let mut spans = Vec::new();
        state = h.line(state, line, &mut spans);
        let Some(w) = want(line, &h.syntax().line_comment) else {
            above = (n + 1, line, spans);
            continue;
        };
        if let Err(e) = Class::from_name(w.class) {
            bad.push((n + 1, e));
            continue;
        }
        let (at, code, spans) = &above;
        let inside = |s: &&(std::ops::Range<usize>, Class)| s.0.start < w.to && s.0.end > w.from;
        let got: BTreeSet<&str> = spans.iter().filter(inside).map(|s| s.1.name()).collect();
        if got.len() == 1 && got.contains(w.class) {
            good += 1;
            continue;
        }
        let what = code.get(w.from..w.to.min(code.len())).unwrap_or("");
        let got = got.into_iter().collect::<Vec<_>>().join(" and ");
        let got = if got.is_empty() { "nothing, the line is shorter" } else { &got };
        bad.push((*at, format!("`{what}` should be {}, and is {got}", w.class)));
    }
    (good, bad)
}

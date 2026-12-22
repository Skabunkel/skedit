//! Colouring code, driven entirely by what a template says about a language.

use crate::template::Syntax;
use std::collections::HashMap;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Text,
    Keyword,
    Type,
    Constant,
    Function,
    Macro,
    String,
    Number,
    Comment,
    Punct,
    Preproc,
    Heading,
}

/// What a line starts inside of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Code,
    Comment(u8),
    /// Index into the long strings.
    Str(u8),
}

pub struct Highlighter {
    s: Syntax,
    words: HashMap<String, Class>,
}

pub type Spans = Vec<(Range<usize>, Class)>;

impl Highlighter {
    pub fn new(s: &Syntax) -> Self {
        let mut words = HashMap::new();
        for (list, class) in [
            (&s.types, Class::Type),
            (&s.constants, Class::Constant),
            (&s.keywords, Class::Keyword),
        ] {
            words.extend(list.iter().map(|w| (w.clone(), class)));
        }
        let mut s = s.clone();
        s.strings.sort_by_key(|q| std::cmp::Reverse(q.len()));
        Highlighter { s, words }
    }

    /// Colours one line. Returns the state the next line starts in.
    pub fn line(&self, mut state: State, text: &str, out: &mut Spans) -> State {
        let b = text.as_bytes();
        let mut i = 0;
        if state == State::Code {
            let lead = text.len() - text.trim_start().len();
            let hit = self.s.line_starts.iter().find(|(p, _)| text[lead..].starts_with(p.as_str()));
            match hit.map(|(p, style)| (p, style.as_str())) {
                Some((_, "heading")) => {
                    out.push((lead..text.len(), Class::Heading));
                    return state;
                }
                Some((_, "comment")) => {
                    out.push((lead..text.len(), Class::Comment));
                    return state;
                }
                // `#include <x>  // why`: only the directive itself.
                Some((p, _)) => {
                    let word = |c: &u8| c.is_ascii_alphanumeric() || *c == b'_' || *c == b' ';
                    i = lead + p.len();
                    i += b[i..].iter().take_while(|c| **c == b' ').count();
                    i += b[i..].iter().take_while(|c| word(c) && **c != b' ').count();
                    out.push((lead..i, Class::Preproc));
                }
                None => {}
            }
        }
        while i < b.len() {
            let start = i;
            match state {
                State::Comment(depth) => {
                    let Some((open, close)) = &self.s.block_comment else { return State::Code };
                    let mut depth = depth;
                    while i < b.len() && depth > 0 {
                        if text[i..].starts_with(close.as_str()) {
                            depth -= 1;
                            i += close.len();
                        } else if self.s.nested_comments && text[i..].starts_with(open.as_str()) {
                            depth = depth.saturating_add(1);
                            i += open.len();
                        } else {
                            i += step(text, i);
                        }
                    }
                    state = if depth == 0 { State::Code } else { State::Comment(depth) };
                    out.push((start..i, Class::Comment));
                }
                State::Str(n) => {
                    let Some((open, close)) = self.s.long_strings.get(n as usize) else {
                        return State::Code;
                    };
                    let (end, closed) = string_end(text, i, close, open == close);
                    i = end;
                    if closed {
                        state = State::Code;
                    }
                    out.push((start..i, Class::String));
                }
                State::Code => {
                    let (len, class, next) = self.token(text, i);
                    i += len;
                    state = next;
                    match out.last_mut() {
                        Some((r, c)) if *c == class && r.end == start => r.end = i,
                        _ => out.push((start..i, class)),
                    }
                }
            }
        }
        state
    }

    fn token(&self, text: &str, i: usize) -> (usize, Class, State) {
        let rest = &text[i..];
        let b = rest.as_bytes();
        let s = &self.s;
        let code = |n: usize, c: Class| (n, c, State::Code);
        if b[0].is_ascii_whitespace() {
            return code(b.iter().take_while(|c| c.is_ascii_whitespace()).count(), Class::Text);
        }
        if !s.line_comment.is_empty() && rest.starts_with(&s.line_comment) {
            return code(rest.len(), Class::Comment);
        }
        if let Some((open, _)) = &s.block_comment
            && rest.starts_with(open.as_str())
        {
            return (open.len(), Class::Comment, State::Comment(1));
        }
        // The longest opener wins: `"""` over `"`.
        let long = s.long_strings.iter().enumerate();
        let long = long
            .filter(|(_, (o, _))| rest.starts_with(o.as_str()))
            .max_by_key(|(_, (o, _))| o.len());
        let short = s.strings.iter().find(|q| rest.starts_with(q.as_str()));
        if let Some((n, (open, _))) = long
            && short.is_none_or(|q| q.len() <= open.len())
        {
            return (open.len(), Class::String, State::Str(n as u8));
        }
        if let Some(q) = short {
            return code(string_end(rest, q.len(), q, true).0, Class::String);
        }
        if s.char_quote && b[0] == b'\'' {
            // `'a'` and `'\n'` are characters, `'a` is a Rust lifetime.
            if b.get(1) == Some(&b'\\') {
                return code(string_end(rest, 1, "'", true).0, Class::String);
            }
            let c = rest[1..].chars().next().map_or(0, char::len_utf8);
            if c > 0 && b.get(1 + c) == Some(&b'\'') {
                return code(c + 2, Class::String);
            }
            let name = b[1..].iter().take_while(|c| word_byte(**c)).count();
            return code(1 + name, if name > 0 { Class::Constant } else { Class::Punct });
        }
        if b[0].is_ascii_digit() {
            let mut n = 1;
            while let Some(&c) = b.get(n) {
                let dot = c == b'.' && b.get(n + 1).is_some_and(u8::is_ascii_digit);
                let sign = matches!(c, b'+' | b'-')
                    && matches!(b[n - 1], b'e' | b'E')
                    && !rest.starts_with("0x");
                if !(word_byte(c) || dot || sign) {
                    break;
                }
                n += 1;
            }
            return code(n, Class::Number);
        }
        if word_byte(b[0]) {
            let n = b.iter().take_while(|c| word_byte(**c)).count();
            let word = &rest[..n];
            if let Some(c) = self.words.get(word) {
                return code(n, *c);
            }
            if s.bang_macros && b.get(n) == Some(&b'!') && b.get(n + 1) != Some(&b'=') {
                return code(n + 1, Class::Macro);
            }
            if rest[n..].trim_start_matches(' ').starts_with('(') {
                let ty = s.capitalized_types && word.starts_with(|c: char| c.is_uppercase());
                return code(n, if ty { Class::Type } else { Class::Function });
            }
            let shouting = n > 1 && !word.contains(|c: char| c.is_lowercase());
            if shouting && word.starts_with(|c: char| c.is_ascii_uppercase()) {
                return code(n, Class::Constant);
            }
            if s.capitalized_types && word.starts_with(|c: char| c.is_uppercase()) {
                return code(n, Class::Type);
            }
            return code(n, Class::Text);
        }
        code(step(rest, 0), Class::Punct)
    }
}

fn word_byte(c: u8) -> bool {
    c == b'_' || c.is_ascii_alphanumeric() || c >= 0x80
}

fn step(text: &str, i: usize) -> usize {
    text[i..].chars().next().map_or(1, char::len_utf8)
}

/// From inside a string at `i`: where it ends, and whether it does on this line.
fn string_end(text: &str, mut i: usize, close: &str, escapes: bool) -> (usize, bool) {
    while i < text.len() {
        if text[i..].starts_with(close) {
            return (i + close.len(), true);
        }
        if escapes && text.as_bytes()[i] == b'\\' && i + 1 < text.len() {
            i += 1;
        }
        i += step(text, i);
    }
    (text.len(), false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template::Template;

    fn run(template: &str, code: &str) -> Vec<(String, Class)> {
        let t = Template::parse(template).unwrap();
        let h = Highlighter::new(&t.languages[0].syntax);
        let mut state = State::Code;
        let mut out = Vec::new();
        for line in code.lines() {
            let mut spans = Vec::new();
            state = h.line(state, line, &mut spans);
            let joined: String = spans.iter().map(|(r, _)| &line[r.clone()]).collect();
            assert_eq!(joined, line, "every byte is covered once");
            let real = spans.into_iter().filter(|(_, c)| !matches!(c, Class::Text | Class::Punct));
            out.extend(real.map(|(r, c)| (line[r].to_string(), c)));
        }
        out
    }

    #[test]
    fn rust() {
        use Class::*;
        let code = "#[derive(X)]\nfn f<'a>(x: &'a str) { /* a /* b */\n c */ g!('\\'', 'ø', 1.5e-3, \"a\\\"\nb\") }\nr#\"raw \"q\" \"# // é";
        let got = run(include_str!("../../../templates/proj_templates/rust/template.star"), code);
        let want = [
            ("#[derive", Preproc),
            ("X", Type),
            ("fn", Keyword),
            ("f", Text),
            ("'a", Constant),
            ("'a", Constant),
            ("str", Type),
            ("/* a /* b */", Comment),
            (" c */", Comment),
            ("g!", Macro),
            ("'\\''", String),
            ("'ø'", String),
            ("1.5e-3", Number),
            ("\"a\\\"", String),
            ("b\"", String),
            ("r#\"raw \"q\" \"#", String),
            ("// é", Comment),
        ];
        let want: Vec<_> =
            want.iter().filter(|w| w.1 != Text).map(|(s, c)| (s.to_string(), *c)).collect();
        // Openers and bodies may come as separate spans of one class.
        let mut merged: Vec<(std::string::String, Class)> = vec![];
        for (s, c) in got {
            match merged.last_mut() {
                Some((p, k))
                    if *k == c
                        && (p.starts_with("/*") && !p.ends_with("*/")
                            || p == "\""
                            || p == "r#\"") =>
                {
                    p.push_str(&s)
                }
                _ => merged.push((s, c)),
            }
        }
        assert_eq!(merged, want);
    }
}

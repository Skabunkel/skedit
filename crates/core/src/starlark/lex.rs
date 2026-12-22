//! Starlark tokens. Comments are kept: we edit files people wrote by hand.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxError {
    /// 1-based.
    pub line: usize,
    /// 1-based, in characters.
    pub col: usize,
    pub msg: String,
}

impl SyntaxError {
    pub fn at(src: &str, offset: usize, msg: impl Into<String>) -> Self {
        let before = &src[..offset.min(src.len())];
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        SyntaxError {
            line: before.matches('\n').count() + 1,
            col: before[line_start..].chars().count() + 1,
            msg: msg.into(),
        }
    }
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.col, self.msg)
    }
}

impl std::error::Error for SyntaxError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tok {
    Ident,
    Num,
    Str,
    Op,
    Comment,
    /// End of a logical line. Never produced inside brackets.
    Newline,
}

#[derive(Clone, Copy, Debug)]
pub struct Token {
    pub kind: Tok,
    pub start: usize,
    pub end: usize,
}

const OPS3: [&str; 4] = ["**=", "//=", ">>=", "<<="];
const OPS2: [&str; 17] = [
    "==", "!=", "<=", ">=", "->", "**", "//", "+=", "-=", "*=", "/=", "%=", "|=", "&=", "^=", "<<",
    ">>",
];

pub fn lex(src: &str) -> Result<Vec<Token>, SyntaxError> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut open: Vec<(u8, usize)> = Vec::new();
    let mut i = if src.starts_with('\u{feff}') { 3 } else { 0 };

    while i < b.len() {
        let start = i;
        let kind = match b[i] {
            b' ' | b'\t' | b'\r' | 0x0c => {
                i += 1;
                continue;
            }
            b'\\' if b.get(i + 1) == Some(&b'\n') => {
                i += 2;
                continue;
            }
            b'\\' if b[i + 1..].starts_with(b"\r\n") => {
                i += 3;
                continue;
            }
            b'\n' => {
                i += 1;
                if !open.is_empty() {
                    continue;
                }
                Tok::Newline
            }
            b'#' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                let end = start + src[start..i].trim_end().len();
                out.push(Token { kind: Tok::Comment, start, end });
                continue;
            }
            b'"' | b'\'' => {
                i = string_end(src, i)?;
                Tok::Str
            }
            c if c.is_ascii_digit()
                || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) =>
            {
                while i < b.len()
                    && (b[i].is_ascii_alphanumeric()
                        || b[i] == b'.'
                        || (matches!(b[i], b'+' | b'-') && matches!(b[i - 1], b'e' | b'E')))
                {
                    i += 1;
                }
                Tok::Num
            }
            c if c == b'_' || c.is_ascii_alphabetic() || c >= 0x80 => {
                while i < b.len() && (b[i] == b'_' || b[i].is_ascii_alphanumeric() || b[i] >= 0x80)
                {
                    i += 1;
                }
                let word = &src[start..i];
                let prefix = matches!(word.to_ascii_lowercase().as_str(), "r" | "b" | "rb" | "br");
                if prefix && matches!(b.get(i), Some(b'"' | b'\'')) {
                    i = string_end(src, i)?;
                    Tok::Str
                } else {
                    Tok::Ident
                }
            }
            c @ (b'(' | b'[' | b'{') => {
                open.push((c, i));
                i += 1;
                Tok::Op
            }
            c @ (b')' | b']' | b'}') => {
                let want = match open.pop() {
                    Some((b'(', _)) => b')',
                    Some((b'[', _)) => b']',
                    Some((b'{', _)) => b'}',
                    _ => {
                        let msg = format!("`{}` closes nothing", c as char);
                        return Err(SyntaxError::at(src, i, msg));
                    }
                };
                if c != want {
                    let msg = format!("expected `{}`, found `{}`", want as char, c as char);
                    return Err(SyntaxError::at(src, i, msg));
                }
                i += 1;
                Tok::Op
            }
            _ => {
                let rest = &b[i..];
                if OPS3.iter().any(|o| rest.starts_with(o.as_bytes())) {
                    i += 3;
                } else if OPS2.iter().any(|o| rest.starts_with(o.as_bytes())) {
                    i += 2;
                } else if b"+-*/%|&^~<>=.,:;@".contains(&b[i]) {
                    i += 1;
                } else {
                    let c = src[i..].chars().next().unwrap_or('?');
                    return Err(SyntaxError::at(src, i, format!("unexpected character `{c}`")));
                }
                Tok::Op
            }
        };
        out.push(Token { kind, start, end: i });
    }
    match open.pop() {
        Some((c, at)) => Err(SyntaxError::at(src, at, format!("`{}` is never closed", c as char))),
        None => Ok(out),
    }
}

/// `i` points at the opening quote. Returns the offset just past the closing one.
fn string_end(src: &str, i: usize) -> Result<usize, SyntaxError> {
    let b = src.as_bytes();
    let q = b[i];
    let triple = b[i..].starts_with(&[q, q, q]);
    let mut j = i + if triple { 3 } else { 1 };
    while j < b.len() {
        match b[j] {
            // A raw string keeps the backslash, but it still protects the quote.
            b'\\' => j += 2,
            b'\n' if !triple => break,
            c if c == q && !triple => return Ok(j + 1),
            c if c == q && b[j..].starts_with(&[q, q, q]) => return Ok(j + 3),
            _ => j += 1,
        }
    }
    Err(SyntaxError::at(src, i, "string is never closed"))
}

/// The value of a string literal, prefix and quotes included in `raw`.
pub fn unquote(raw: &str) -> String {
    let body = raw.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    let is_raw = raw[..raw.len() - body.len()].to_ascii_lowercase().contains('r');
    let n = if body.len() >= 6 && (body.starts_with("\"\"\"") || body.starts_with("'''")) {
        3
    } else {
        1
    };
    let body = &body[n..body.len() - n];
    if is_raw || !body.contains('\\') {
        return body.to_string();
    }
    let mut out = String::with_capacity(body.len());
    let mut it = body.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let digits = match it.next() {
            Some('n') => {
                out.push('\n');
                0
            }
            Some('t') => {
                out.push('\t');
                0
            }
            Some('r') => {
                out.push('\r');
                0
            }
            Some('0') => {
                out.push('\0');
                0
            }
            Some('\n') => 0,
            Some(c @ ('\\' | '"' | '\'')) => {
                out.push(c);
                0
            }
            Some('x') => 2,
            Some('u') => 4,
            Some('U') => 8,
            Some(c) => {
                out.push('\\');
                out.push(c);
                0
            }
            None => {
                out.push('\\');
                0
            }
        };
        if digits > 0 {
            let hex: String = it.by_ref().take(digits).collect();
            out.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
        }
    }
    out
}

/// `value` as a double-quoted Starlark literal.
pub fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

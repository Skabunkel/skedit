//! Just enough JSON to talk to language servers.

use std::fmt::{self, Write};

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

pub const NULL: Json = Json::Null;

/// `obj([("a", 1.into())])`
pub fn obj<const N: usize>(entries: [(&str, Json); N]) -> Json {
    Json::Obj(entries.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

macro_rules! from {
    ($($t:ty => |$v:ident| $e:expr),* $(,)?) => {
        $(impl From<$t> for Json { fn from($v: $t) -> Json { $e } })*
    };
}
from! {
    bool => |v| Json::Bool(v),
    i64 => |v| Json::Num(v as f64),
    u64 => |v| Json::Num(v as f64),
    usize => |v| Json::Num(v as f64),
    i32 => |v| Json::Num(v.into()),
    &str => |v| Json::Str(v.into()),
    String => |v| Json::Str(v),
    Vec<Json> => |v| Json::Arr(v),
}

impl Json {
    /// An object with one more entry.
    pub fn with(self, key: &str, value: Json) -> Json {
        let Json::Obj(mut all) = self else { return self };
        all.push((key.into(), value));
        Json::Obj(all)
    }

    /// Member lookup that never fails: missing things are `Null`.
    pub fn get(&self, key: &str) -> &Json {
        match self {
            Json::Obj(o) => o.iter().find(|(k, _)| k == key).map_or(&NULL, |(_, v)| v),
            _ => &NULL,
        }
    }

    /// `a.b.c` as `path("a/b/c")`.
    pub fn path(&self, path: &str) -> &Json {
        path.split('/').fold(self, |j, k| j.get(k))
    }

    pub fn str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn num(&self) -> Option<f64> {
        match self {
            Json::Num(n) => Some(*n),
            _ => None,
        }
    }

    pub fn arr(&self) -> &[Json] {
        match self {
            Json::Arr(a) => a,
            _ => &[],
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Json::Null)
    }

    pub fn parse(text: &str) -> Result<Json, String> {
        let mut p = P { b: text.as_bytes(), src: text, i: 0 };
        let v = p.value(0)?;
        p.space();
        if p.i == p.b.len() { Ok(v) } else { p.fail("extra text") }
    }
}

impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Json::Null => f.write_str("null"),
            Json::Bool(b) => write!(f, "{b}"),
            Json::Num(n) if n.is_finite() => write!(f, "{n}"),
            Json::Num(_) => f.write_str("null"),
            Json::Str(s) => string(s, f),
            Json::Arr(a) => {
                f.write_char('[')?;
                for (i, v) in a.iter().enumerate() {
                    if i > 0 {
                        f.write_char(',')?;
                    }
                    write!(f, "{v}")?;
                }
                f.write_char(']')
            }
            Json::Obj(o) => {
                f.write_char('{')?;
                for (i, (k, v)) in o.iter().enumerate() {
                    if i > 0 {
                        f.write_char(',')?;
                    }
                    string(k, f)?;
                    write!(f, ":{v}")?;
                }
                f.write_char('}')
            }
        }
    }
}

fn string(s: &str, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_char('"')?;
    for c in s.chars() {
        match c {
            '"' => f.write_str("\\\"")?,
            '\\' => f.write_str("\\\\")?,
            '\n' => f.write_str("\\n")?,
            '\r' => f.write_str("\\r")?,
            '\t' => f.write_str("\\t")?,
            c if (c as u32) < 0x20 => write!(f, "\\u{:04x}", c as u32)?,
            c => f.write_char(c)?,
        }
    }
    f.write_char('"')
}

struct P<'a> {
    b: &'a [u8],
    src: &'a str,
    i: usize,
}

impl P<'_> {
    fn fail<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("bad JSON at byte {}: {what}", self.i))
    }

    fn space(&mut self) {
        while matches!(self.b.get(self.i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        self.space();
        let hit = self.b.get(self.i) == Some(&c);
        self.i += usize::from(hit);
        hit
    }

    fn value(&mut self, depth: usize) -> Result<Json, String> {
        if depth > 200 {
            return self.fail("nested too deep");
        }
        self.space();
        for (word, v) in [("null", Json::Null), ("true", true.into()), ("false", false.into())] {
            if self.b[self.i..].starts_with(word.as_bytes()) {
                self.i += word.len();
                return Ok(v);
            }
        }
        match self.b.get(self.i) {
            Some(b'"') => Ok(Json::Str(self.string()?)),
            Some(b'[') => {
                self.i += 1;
                let mut out = Vec::new();
                if self.eat(b']') {
                    return Ok(Json::Arr(out));
                }
                loop {
                    out.push(self.value(depth + 1)?);
                    if self.eat(b']') {
                        return Ok(Json::Arr(out));
                    }
                    if !self.eat(b',') {
                        return self.fail("expected `,` or `]`");
                    }
                }
            }
            Some(b'{') => {
                self.i += 1;
                let mut out = Vec::new();
                if self.eat(b'}') {
                    return Ok(Json::Obj(out));
                }
                loop {
                    self.space();
                    let k = self.string()?;
                    if !self.eat(b':') {
                        return self.fail("expected `:`");
                    }
                    out.push((k, self.value(depth + 1)?));
                    if self.eat(b'}') {
                        return Ok(Json::Obj(out));
                    }
                    if !self.eat(b',') {
                        return self.fail("expected `,` or `}`");
                    }
                }
            }
            _ => {
                let start = self.i;
                while matches!(
                    self.b.get(self.i),
                    Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')
                ) {
                    self.i += 1;
                }
                match self.src[start..self.i].parse() {
                    Ok(n) => Ok(Json::Num(n)),
                    Err(_) => self.fail("expected a value"),
                }
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let digits = self.b.get(self.i..self.i + 4).and_then(|h| std::str::from_utf8(h).ok());
        match digits.and_then(|h| u32::from_str_radix(h, 16).ok()) {
            Some(n) => {
                self.i += 4;
                Ok(n)
            }
            None => self.fail("bad \\u escape"),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        if self.b.get(self.i) != Some(&b'"') {
            return self.fail("expected a string");
        }
        self.i += 1;
        let mut out = String::new();
        loop {
            let start = self.i;
            while !matches!(self.b.get(self.i), None | Some(b'"' | b'\\')) {
                self.i += 1;
            }
            out.push_str(&self.src[start..self.i]);
            if self.b.get(self.i) == Some(&b'"') {
                self.i += 1;
                return Ok(out);
            }
            let Some(&c) = self.b.get(self.i + 1) else { return self.fail("string never ends") };
            self.i += 2;
            match c {
                b'n' => out.push('\n'),
                b't' => out.push('\t'),
                b'r' => out.push('\r'),
                b'b' => out.push('\u{8}'),
                b'f' => out.push('\u{c}'),
                b'u' => {
                    let mut n = self.hex4()?;
                    if (0xd800..0xdc00).contains(&n) && self.b[self.i..].starts_with(b"\\u") {
                        self.i += 2;
                        let low = self.hex4()?;
                        n = 0x10000 + ((n - 0xd800) << 10) + (low.wrapping_sub(0xdc00) & 0x3ff);
                    }
                    out.push(char::from_u32(n).unwrap_or('\u{fffd}'));
                }
                c @ (b'"' | b'\\' | b'/') => out.push(c as char),
                _ => return self.fail("bad escape"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let text = r#"{"a":[1,-2.5,true,null],"b":{"c":"x\"\\\n\u0001"},"d":[],"e":{}}"#;
        let j = Json::parse(text).unwrap();
        assert_eq!(j.to_string(), text);
        assert_eq!(j.path("b/c").str(), Some("x\"\\\n\u{1}"));
        assert_eq!(j.path("b/nope/deeper"), &Json::Null);
        assert_eq!(Json::parse(r#" "\ud83e\udd86 \u00e5" "#).unwrap().str(), Some("🦆 å"));
    }

    #[test]
    fn rejects_nonsense() {
        for bad in ["", "{", "[1,]", "{\"a\"}", "\"x", "1 2", "nul", "\"\\q\"", "\"\\u12"] {
            assert!(Json::parse(bad).is_err(), "{bad}");
        }
    }
}

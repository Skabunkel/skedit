//! What names mean, according to a language server. It knows a parameter from a
//! constant where our own rules only see a word.

use crate::highlight::Class;
use crate::json::Json;
use crate::lsp::{Pos, pos};

/// How a name differs from how it would look without a server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    /// `None` leaves the colour alone.
    pub class: Option<Class>,
    /// It can change: `let mut x`, or a reference that something writes to.
    pub changes: bool,
    /// Not to be used any more.
    pub old: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub at: Pos,
    /// In what `at` counts in.
    pub len: u32,
    pub style: Style,
}

/// A few words between the code that are not in the file, like the type of a
/// variable.
#[derive(Clone, Debug, PartialEq)]
pub struct Hint {
    pub at: Pos,
    pub text: String,
}

/// What the numbers a server sends stand for.
#[derive(Clone, Debug, Default)]
pub struct Legend {
    kinds: Vec<Option<Class>>,
    /// The kinds that are operators.
    signs: Vec<u32>,
    changes: u32,
    old: u32,
}

/// Servers have dozens of kinds. Words, strings and signs are left to our own
/// rules, which see more in them.
fn class(kind: &str) -> Option<Class> {
    Some(match kind {
        "function" | "method" | "member" => Class::Function,
        "macro" | "derive" | "attribute" | "decorator" | "builtinAttribute" | "toolModule" => {
            Class::Macro
        }
        "type" | "class" | "struct" | "enum" | "interface" | "typeParameter" | "typeAlias"
        | "union" | "concept" | "builtinType" | "deriveHelper" => Class::Type,
        "enumMember" | "const" | "static" | "constParameter" => Class::Constant,
        "parameter" => Class::Parameter,
        "property" | "event" => Class::Property,
        "variable" => Class::Text,
        // clangd says this about code that `#if` leaves out.
        "comment" => Class::Comment,
        _ => return None,
    })
}

/// What we tell servers we know.
pub const KINDS: [&str; 17] = [
    "namespace",
    "type",
    "class",
    "enum",
    "interface",
    "struct",
    "typeParameter",
    "parameter",
    "variable",
    "property",
    "enumMember",
    "function",
    "method",
    "macro",
    "keyword",
    "comment",
    "decorator",
];
pub const MODIFIERS: [&str; 5] = ["declaration", "readonly", "static", "deprecated", "mutable"];

impl Legend {
    pub fn read(j: &Json) -> Legend {
        let names = |k| j.get(k).arr().iter().map(|n| n.str().unwrap_or_default());
        let bits = |want: &[&str]| {
            let hit = names("tokenModifiers").take(32).enumerate();
            hit.filter(|(_, n)| want.contains(n)).fold(0, |a, (i, _)| a | 1 << i)
        };
        const SIGNS: [&str; 6] =
            ["operator", "arithmetic", "bitwise", "comparison", "logical", "punctuation"];
        let signs = names("tokenTypes").zip(0..).filter(|(n, _)| SIGNS.contains(n));
        Legend {
            signs: signs.map(|(_, i)| i).collect(),
            kinds: names("tokenTypes").map(class).collect(),
            changes: bits(&["mutable", "usedAsMutableReference", "usedAsMutablePointer"]),
            old: bits(&["deprecated"]),
        }
    }

    /// Five numbers for each: lines and columns since the one before, length, kind
    /// and modifiers.
    pub fn tokens(&self, data: &[Json]) -> Vec<Token> {
        let mut at = Pos::default();
        let mut out = Vec::new();
        for five in data.as_chunks::<5>().0 {
            let n = |i: usize| five[i].num().unwrap_or(0.0) as u32;
            if n(0) > 0 {
                at.col = 0;
            }
            at.line = at.line.saturating_add(n(0));
            at.col = at.col.saturating_add(n(1));
            // `+=` changes something, but the name in front of it says so already.
            let signs = self.signs.contains(&n(3));
            let style = Style {
                class: self.kinds.get(n(3) as usize).copied().flatten(),
                changes: n(4) & self.changes != 0 && !signs,
                old: n(4) & self.old != 0,
            };
            if style != Style::default() {
                out.push(Token { at, len: n(2), style });
            }
        }
        out
    }
}

/// Longer ones push the code itself off the screen.
const LONGEST: usize = 40;

pub fn hints(j: &Json) -> Vec<Hint> {
    let one = |h: &Json| {
        let label = h.get("label");
        let mut text = match label.str() {
            Some(s) => s.to_string(),
            None => label.arr().iter().filter_map(|p| p.get("value").str()).collect(),
        };
        text.retain(|c| !c.is_control());
        if text.trim().is_empty() {
            return None;
        }
        if text.chars().count() > LONGEST {
            text = text.chars().take(LONGEST - 1).chain(['…']).collect();
        }
        let pad =
            |k, s: &str| if *h.get(k) == Json::Bool(true) { s.to_string() } else { "".into() };
        let text = format!("{}{text}{}", pad("paddingLeft", " "), pad("paddingRight", " "));
        Some(Hint { at: pos(h.get("position")), text })
    };
    let mut all: Vec<Hint> = j.arr().iter().filter_map(one).collect();
    all.sort_by_key(|h| h.at);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(s: &str) -> Json {
        Json::parse(s).unwrap()
    }

    #[test]
    fn tokens_count_from_each_other() {
        let l = Legend::read(&json(
            r#"{"tokenTypes": ["keyword", "variable", "parameter", "operator"],
                "tokenModifiers": ["declaration", "mutable", "deprecated"]}"#,
        ));
        let data = json("[1,4,3,0,0, 0,4,1,1,2, 0,2,2,3,2, 2,2,5,2,5, 0,9,1,9,0]");
        let got = l.tokens(data.arr());
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].at, got[0].len), (Pos { line: 1, col: 8 }, 1));
        assert!(got[0].style.changes && !got[0].style.old);
        assert_eq!(got[1].at, Pos { line: 3, col: 2 });
        assert_eq!(
            got[1].style,
            Style { class: Some(Class::Parameter), changes: false, old: true }
        );
    }

    #[test]
    fn hints_in_both_spellings() {
        let got = hints(&json(
            r#"[{"position": {"line": 2, "character": 1}, "label": [{"value": "n"}, {"value": ":"}],
                 "paddingRight": true},
                {"position": {"line": 0, "character": 5}, "label": ": i32"},
                {"position": {"line": 0, "character": 5}, "label": " "}]"#,
        ));
        let texts: Vec<&str> = got.iter().map(|h| h.text.as_str()).collect();
        assert_eq!(texts, [": i32", "n: "]);
    }
}

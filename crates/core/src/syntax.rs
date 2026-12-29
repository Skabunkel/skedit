//! Syntax files: how a language looks, and how its names hang together.
//!
//! Like templates they are only read, never run. `docs/syntax.md` has the whole
//! story.

use crate::highlight::Class;
use crate::pattern::{Matcher, Pattern, quote};
use crate::template::{Args, Value, read_calls};
use crate::tree::Shape;

/// What this version of skedit understands.
pub const VERSION: f64 = 1.0;

type Res<T> = Result<T, String>;

/// Everything skedit knows about how one language is written.
#[derive(Clone, Debug, Default)]
pub struct Syntax {
    /// Put in front of lines to switch them off.
    pub line_comment: String,
    /// What a name looks like.
    pub identifier: String,
    pub ignore_case: bool,
    pub words: Vec<(String, Class)>,
    /// In the order of the file. That decides between two that match as much.
    pub rules: Vec<Rule>,
    pub brackets: Vec<(String, String)>,
    /// Blocks are lines further in, and not brackets.
    pub indented: bool,
    pub defines: Vec<Define>,
    pub links: Vec<LinkRule>,
}

impl Syntax {
    /// Whether it says anything about what names mean.
    pub fn has_names(&self) -> bool {
        !self.defines.is_empty() || !self.links.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct Rule {
    /// Where it is in the file. 0 when it comes from a switch in `language()`.
    pub line: usize,
    pub name: String,
    pub class: Class,
    pub what: What,
}

#[derive(Clone, Debug)]
pub enum What {
    /// Something on one line.
    Token {
        pattern: String,
        followed_by: Option<String>,
        not_followed_by: Option<String>,
    },
    Region(Region),
}

/// Something with a beginning and an end, and maybe other things in between.
#[derive(Clone, Debug, Default)]
pub struct Region {
    pub begin: String,
    /// Can have `{{name}}`, for what `(?<name>…)` matched at the beginning.
    pub end: String,
    pub ends_at_line: bool,
    /// Begins on the line after, as in a shell's `<<END`.
    pub next_line: bool,
    pub inside: Vec<(String, Class)>,
    /// Other regions that can be in here.
    pub contains: Vec<String>,
    /// Everything can be in here, as in `${…}`.
    pub code: bool,
    /// Only counts in regions that name it in `contains`.
    pub only_inside: bool,
    /// Another language is in here. Can have `{{name}}` too.
    pub language: Option<String>,
}

/// What it looks like when something gets a name.
#[derive(Clone, Debug)]
pub struct Define {
    pub line: usize,
    pub kind: String,
    pub shape: Shape,
    /// Seen from outside when one of these words is in front. Empty: always.
    pub public_if: Vec<String>,
    /// The brackets that come after belong to it.
    pub body: bool,
    /// Only directly in the body of a definition of these kinds.
    pub body_of: Vec<String>,
    /// Only between the name and the body of one of these, as parameters are.
    pub head_of: Vec<String>,
}

/// What it looks like when a file uses something from elsewhere.
#[derive(Clone, Debug)]
pub struct LinkRule {
    pub line: usize,
    pub shape: Shape,
    /// Places to look, best first: `{{headers}}/{{string}}`.
    pub to: Vec<String>,
    /// Something is wrong when it is in none of them.
    pub must: Must,
    /// These come with the language.
    pub known: Vec<String>,
    /// A file with one of these in it can get the name some other way.
    pub unless: Vec<Shape>,
}

/// When something that is linked to has to be there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Must {
    Always,
    /// When it is in these quotes.
    In(char),
    Never,
}

/// What can be filled in in the places of a link.
const HOLES: [&str; 8] = ["name", "path", "string", "dir", "stem", "project", "root", "headers"];

/// Places that are not a path start with one of these.
pub const LIBRARY: &str = "library:";
pub const LABEL: &str = "label:";

impl Class {
    const NAMES: [(&str, Class); 19] = [
        ("text", Class::Text),
        ("keyword", Class::Keyword),
        ("type", Class::Type),
        ("constant", Class::Constant),
        ("function", Class::Function),
        ("macro", Class::Macro),
        ("property", Class::Property),
        ("parameter", Class::Parameter),
        ("string", Class::String),
        ("escape", Class::Escape),
        ("number", Class::Number),
        ("comment", Class::Comment),
        ("punct", Class::Punct),
        ("preproc", Class::Preproc),
        ("heading", Class::Heading),
        ("strong", Class::Strong),
        ("emphasis", Class::Emphasis),
        ("link", Class::Link),
        ("code", Class::Code),
    ];

    pub fn name(self) -> &'static str {
        Class::NAMES.iter().find(|(_, c)| *c == self).map_or("text", |(n, _)| n)
    }

    pub fn from_name(name: &str) -> Res<Class> {
        Class::NAMES.iter().find(|(n, _)| *n == name).map(|(_, c)| *c).ok_or_else(|| {
            let all: Vec<&str> = Class::NAMES.iter().map(|(n, _)| *n).collect();
            format!("there is no kind \"{name}\". There is: {}", all.join(", "))
        })
    }
}

/// The switches in `language()`, for languages that need no file of their own.
#[derive(Clone, Debug, Default)]
pub struct Switches {
    pub line_comment: String,
    pub block_comment: Option<(String, String)>,
    pub nested_comments: bool,
    /// Delimiters of one-line strings.
    pub strings: Vec<String>,
    /// Open and close of strings that may span lines. When both are the same,
    /// `\` escapes.
    pub long_strings: Vec<(String, String)>,
    /// `'x'`, where a lone `'` can mean something else.
    pub char_quote: bool,
    pub keywords: Vec<String>,
    pub types: Vec<String>,
    pub constants: Vec<String>,
    pub capitalized_types: bool,
    /// `name!` is a macro call.
    pub bang_macros: bool,
    /// Lines starting like this are drawn in one style: `#include`, `# Heading`.
    pub line_starts: Vec<(String, String)>,
}

const IDENTIFIER: &str = r"[a-zA-Z_\w]\w*";
const NUMBER: &str =
    r"0[xX]\w*|[1-9](\w|\.\d|[eE][+-])*|0([0-9a-wyzA-WYZ_]|\.\d|[eE][+-])(\w|\.\d|[eE][+-])*|0";

fn token(name: &str, class: Class, pattern: impl Into<String>) -> Rule {
    let what = What::Token { pattern: pattern.into(), followed_by: None, not_followed_by: None };
    Rule { line: 0, name: name.into(), class, what }
}

fn region(name: &str, class: Class, r: Region) -> Rule {
    Rule { line: 0, name: name.into(), class, what: What::Region(r) }
}

impl Switches {
    pub fn syntax(self) -> Syntax {
        let mut rules = Vec::new();
        for (start, style) in &self.line_starts {
            let start = quote(start);
            rules.push(match style.as_str() {
                "heading" => token("line_starts", Class::Heading, format!(r"^\s*{start}.*")),
                "comment" => token("line_starts", Class::Comment, format!(r"^\s*{start}.*")),
                // `#include <x>  // why`: only the directive itself.
                _ => token("line_starts", Class::Preproc, format!(r"^\s*{start} *\w*")),
            });
        }
        if !self.line_comment.is_empty() {
            let p = format!("{}.*", quote(&self.line_comment));
            rules.push(token("line_comment", Class::Comment, p));
        }
        if let Some((open, close)) = &self.block_comment {
            let r = Region {
                begin: quote(open),
                end: quote(close),
                contains: self
                    .nested_comments
                    .then(|| "block_comment".into())
                    .into_iter()
                    .collect(),
                ..Region::default()
            };
            rules.push(region("block_comment", Class::Comment, r));
        }
        let escapes = || vec![(r"\\.".to_string(), Class::String)];
        for (open, close) in &self.long_strings {
            let r = Region {
                begin: quote(open),
                end: quote(close),
                inside: if open == close { escapes() } else { vec![] },
                ..Region::default()
            };
            rules.push(region("long_strings", Class::String, r));
        }
        for q in &self.strings {
            let r = Region {
                begin: quote(q),
                end: quote(q),
                ends_at_line: true,
                inside: escapes(),
                ..Region::default()
            };
            rules.push(region("strings", Class::String, r));
        }
        if self.char_quote {
            // `'a'` and `'\n'` are characters, `'a` is a Rust lifetime.
            rules.push(token("char_quote", Class::String, r"'(\\.([^'\\]|\\.)*'?|[^'\\]')"));
            rules.push(token("char_quote", Class::Constant, r"'\w+"));
        }
        rules.push(token("number", Class::Number, NUMBER));
        if self.bang_macros {
            let mut r = token("bang_macros", Class::Macro, format!("{IDENTIFIER}!"));
            if let What::Token { not_followed_by, .. } = &mut r.what {
                *not_followed_by = Some("=".into());
            }
            rules.push(r);
        }
        let called = |name: &str, class, pattern: &str| {
            let mut r = token(name, class, pattern);
            if let What::Token { followed_by, .. } = &mut r.what {
                *followed_by = Some(r" *\(".into());
            }
            r
        };
        if self.capitalized_types {
            rules.push(called("capitalized_types", Class::Type, r"[A-Z]\w*"));
        }
        rules.push(called("function", Class::Function, IDENTIFIER));
        rules.push(token("constant", Class::Constant, "[A-Z][A-Z0-9_]+"));
        if self.capitalized_types {
            rules.push(token("capitalized_types", Class::Type, r"[A-Z]\w*"));
        }
        let lists = [
            (self.types, Class::Type),
            (self.constants, Class::Constant),
            (self.keywords, Class::Keyword),
        ];
        let words = lists.into_iter().flat_map(|(l, c)| l.into_iter().map(move |w| (w, c)));
        Syntax {
            line_comment: self.line_comment,
            identifier: IDENTIFIER.into(),
            words: words.collect(),
            rules,
            brackets: usual_brackets(),
            ..Syntax::default()
        }
    }
}

fn usual_brackets() -> Vec<(String, String)> {
    [("(", ")"), ("[", "]"), ("{", "}")].map(|(a, b)| (a.into(), b.into())).to_vec()
}

fn inside(a: &mut Args) -> Res<Vec<(String, Class)>> {
    let line = a.line;
    let all = a.pairs("inside")?.into_iter();
    all.map(|(p, c)| Ok((p, Class::from_name(&c).map_err(|e| format!("line {line}: {e}"))?)))
        .collect()
}

/// One word, or a list of them.
fn words(a: &mut Args, key: &str) -> Res<Vec<String>> {
    match a.take(key) {
        None => Ok(vec![]),
        Some(Value::Str(w)) => Ok(vec![w]),
        Some(v) => match crate::template::strings(&v) {
            Some(l) => Ok(l),
            None => a.wrong(key, "a word or a list of words"),
        },
    }
}

impl Syntax {
    /// Reads a syntax file. The second part is about things we did not understand.
    pub fn parse(text: &str) -> Res<(Syntax, Vec<String>)> {
        let mut s = Syntax { identifier: IDENTIFIER.into(), ..Syntax::default() };
        let mut warnings = Vec::new();
        let mut seen = false;
        for mut a in read_calls(text)? {
            let line = a.line;
            let at = |e: String| format!("line {line}: {e}");
            if a.call == "syntax" {
                let v = a.num("version")?.ok_or_else(|| at("syntax() needs `version`".into()))?;
                if v > VERSION {
                    return Err(at(format!("this needs a newer skedit, that knows version {v}")));
                }
                seen = true;
                a.str("name")?;
                s.line_comment = a.text("line_comment")?;
                s.ignore_case = a.bool("ignore_case")?;
                s.identifier = a.str("identifier")?.unwrap_or(s.identifier);
                s.indented = match a.str("blocks")?.as_deref() {
                    None | Some("brackets") => false,
                    Some("indent") => true,
                    _ => return a.wrong("blocks", "\"brackets\" or \"indent\""),
                };
            } else if !seen {
                return Err(at("the first call has to be `syntax(version = 1)`".into()));
            }
            let class = |a: &mut Args| Class::from_name(&a.need("kind")?).map_err(at);
            match a.call.as_str() {
                "syntax" => {}
                "words" => {
                    let class = class(&mut a)?;
                    s.words.extend(a.strs("list")?.into_iter().map(|w| (w, class)));
                }
                "token" => {
                    let class = class(&mut a)?;
                    let name = a.str("name")?.unwrap_or_else(|| class.name().into());
                    let what = What::Token {
                        pattern: a.need("match")?,
                        followed_by: a.str("followed_by")?,
                        not_followed_by: a.str("not_followed_by")?,
                    };
                    s.rules.push(Rule { line, name, class, what });
                }
                "region" => {
                    let class = class(&mut a)?;
                    let name = a.str("name")?.unwrap_or_else(|| class.name().into());
                    let mut contains = a.strs("contains")?;
                    if a.bool("nested")? {
                        contains.push(name.clone());
                    }
                    let ends_at_line = a.bool("ends_at_line")?;
                    let r = Region {
                        begin: a.need("begin")?,
                        // The end of the line can be all there is.
                        end: if ends_at_line { a.text("end")? } else { a.need("end")? },
                        ends_at_line,
                        next_line: a.bool("next_line")?,
                        inside: inside(&mut a)?,
                        contains,
                        code: a.bool("code")?,
                        only_inside: a.bool("only_inside")?,
                        language: a.str("language")?,
                    };
                    s.rules.push(Rule { line, name, class, what: What::Region(r) });
                }
                "brackets" => match a.take("pairs") {
                    Some(Value::List(l)) => {
                        for v in &l {
                            match crate::template::strings(v).as_deref() {
                                Some([o, c]) => s.brackets.push((o.clone(), c.clone())),
                                _ => return a.wrong("pairs", "a list of [open, close]"),
                            }
                        }
                    }
                    _ => return a.wrong("pairs", "a list of [open, close]"),
                },
                "define" => {
                    let kind = a.need("kind")?;
                    let text = a.need("match")?;
                    let shape = Shape::new(&text).map_err(|e| at(format!("\"{text}\": {e}")))?;
                    if !shape.has_name() {
                        return Err(at(format!("\"{text}\" has no <name> in it")));
                    }
                    let public_if = words(&mut a, "public_if")?;
                    let small = ["variable", "constant", "field", "declaration"];
                    let body = match a.take("body") {
                        None => !small.contains(&kind.as_str()),
                        Some(Value::Bool(b)) => b,
                        Some(_) => return a.wrong("body", "True or False"),
                    };
                    let (body_of, head_of) = (words(&mut a, "body_of")?, words(&mut a, "head_of")?);
                    s.defines.push(Define { line, kind, shape, public_if, body, body_of, head_of });
                }
                "link" => {
                    let text = a.need("match")?;
                    let shape = Shape::new(&text).map_err(|e| at(format!("\"{text}\": {e}")))?;
                    if !shape.catches() {
                        let e = "has no <name>, <path> or <string> in it";
                        return Err(at(format!("\"{text}\" {e}")));
                    }
                    let to = words(&mut a, "to")?;
                    if to.is_empty() {
                        return Err(at("a link needs `to`: a list of places to look".into()));
                    }
                    let all = to.iter().flat_map(|t| holes(t));
                    if let Some(h) = all.into_iter().find(|h| !HOLES.contains(&h.as_str())) {
                        let e = format!("there is no {{{{{h}}}}}. There is: {}", HOLES.join(", "));
                        return Err(at(e));
                    }
                    let must = match a.take("must") {
                        None | Some(Value::Bool(false)) => Must::Never,
                        Some(Value::Bool(true)) => Must::Always,
                        Some(Value::Str(s)) if s.chars().count() == 1 => {
                            Must::In(s.chars().next().expect("there is one"))
                        }
                        Some(_) => return a.wrong("must", "True, False or a quote"),
                    };
                    let known = words(&mut a, "known")?;
                    let unless = words(&mut a, "unless")?;
                    let unless = unless
                        .iter()
                        .map(|u| Shape::new(u).map_err(|e| at(format!("\"{u}\": {e}"))));
                    let unless = unless.collect::<Res<_>>()?;
                    s.links.push(LinkRule { line, shape, to, must, known, unless });
                }
                other => {
                    warnings.push(at(format!("`{other}()` is unknown, skipped")));
                    continue;
                }
            }
            for (key, _) in &a.values {
                warnings.push(at(format!("{}() has no `{key}`, ignored", a.call)));
            }
        }
        if !seen {
            return Err("missing `syntax(version = 1)`".into());
        }
        if s.brackets.is_empty() {
            s.brackets = usual_brackets();
        }
        s.check()?;
        Ok((s, warnings))
    }

    /// Tries every pattern, so that mistakes have a line and turn up right away.
    fn check(&self) -> Res<()> {
        let try_one = |line: usize, text: &str| -> Res<Pattern> {
            let fail = |e: String| match line {
                0 => format!("\"{text}\": {e}"),
                n => format!("line {n}: \"{text}\": {e}"),
            };
            let p = Pattern::new(text).map_err(fail)?;
            match Matcher::new(&[(&p, false)], self.ignore_case) {
                Ok(_) => Ok(p),
                Err(e) if e == "0" => Err(fail("this can match nothing at all".into())),
                Err(e) => Err(fail(e)),
            }
        };
        try_one(0, &self.identifier)?;
        for r in &self.rules {
            match &r.what {
                What::Token { pattern, followed_by, not_followed_by } => {
                    try_one(r.line, pattern)?;
                    for p in [followed_by, not_followed_by].into_iter().flatten() {
                        try_one(r.line, p)?;
                    }
                }
                What::Region(g) => {
                    let begin = try_one(r.line, &g.begin)?;
                    let mut end = g.end.clone();
                    for name in
                        holes(&g.end).into_iter().chain(holes(g.language.as_deref().unwrap_or("")))
                    {
                        if !begin.has(&name) {
                            let e = format!("`begin` has no `(?<{name}>…)` for `{{{{{name}}}}}`");
                            return Err(format!("line {}: {e}", r.line));
                        }
                        end = end.replace(&format!("{{{{{name}}}}}"), "x");
                    }
                    if !(end.is_empty() && g.ends_at_line) {
                        try_one(r.line, &end)?;
                    }
                    for (p, _) in &g.inside {
                        try_one(r.line, p)?;
                    }
                    let is_region = |n: &str| {
                        self.rules.iter().any(|r| r.name == n && matches!(r.what, What::Region(_)))
                    };
                    if let Some(n) = g.contains.iter().find(|n| !is_region(n)) {
                        return Err(format!("line {}: there is no region \"{n}\"", r.line));
                    }
                }
            }
        }
        Ok(())
    }
}

/// The names in `{{name}}`.
pub fn holes(text: &str) -> Vec<String> {
    let parts = text.split("{{").skip(1);
    parts.filter_map(|p| p.split_once("}}").map(|(n, _)| n.to_string())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mistakes_have_a_line() {
        for (text, why) in [
            ("token()", "line 1: the first call"),
            ("syntax(version = 9)", "newer skedit"),
            (
                "syntax(version = 1)\n\ntoken(kind = \"comment\", match = \"[a-\")",
                "line 3: \"[a-\"",
            ),
            (
                "syntax(version = 1)\ntoken(kind = \"colour\", match = \"a\")",
                "There is: text, keyword",
            ),
            ("syntax(version = 1)\ntoken(kind = \"string\", match = \"a*\")", "nothing at all"),
            (
                "syntax(version = 1)\nregion(kind = \"string\", begin = \"a\", end = \"{{n}}\")",
                "line 2: `begin` has no `(?<n>…)`",
            ),
            (
                "syntax(version = 1)\nregion(kind = \"string\", begin = \"a\", end = \"b\", contains = [\"c\"])",
                "no region \"c\"",
            ),
            ("syntax(version = 1)\ndefine(kind = \"x\", match = \"fn\")", "has no <name>"),
        ] {
            let e = Syntax::parse(text).unwrap_err();
            assert!(e.contains(why), "{text}: {e}");
        }
        let (_, w) = Syntax::parse("syntax(version = 1, x = 2)\nnew()").unwrap();
        assert_eq!(
            w,
            ["line 1: syntax() has no `x`, ignored", "line 2: `new()` is unknown, skipped"]
        );
    }
}

//! A parser for the part of Starlark that build files are made of.
//!
//! Lists, dicts, calls and `+` get a real tree, because those are what we edit.
//! Anything cleverer (comprehensions, `if`/`else`, `def` blocks) is kept as the
//! exact text the author wrote.

use super::lex::{SyntaxError, Tok, Token, lex, quote, unquote};
use std::ops::Range;

#[derive(Clone, Debug)]
pub struct Expr {
    /// Where it came from. `0..0` for expressions we made ourselves.
    pub span: Range<usize>,
    pub kind: Kind,
}

#[derive(Clone, Debug)]
pub enum Kind {
    Str {
        raw: String,
        value: String,
    },
    /// A number, a name, or a dotted name.
    Atom(String),
    /// `[...]`, `(...)` or `{...}`.
    Seq(char, Items),
    Call(String, Items),
    /// `a + b + c`
    Concat(Vec<Expr>),
    /// Verbatim source text.
    Opaque(String),
}

#[derive(Clone, Debug, Default)]
pub struct Items {
    pub items: Vec<Item>,
    /// Comments between the last item and the closing bracket.
    pub tail: Vec<String>,
    /// Written one-per-line with a trailing comma. We keep it that way.
    pub broken: bool,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub leading: Vec<String>,
    pub key: Key,
    pub value: Expr,
    pub trailing: Option<String>,
    pub start: usize,
}

#[derive(Clone, Debug)]
pub enum Key {
    None,
    Named(String),
    Dict(Expr),
    /// `*args` or `**kwargs`
    Star(&'static str),
}

impl Item {
    pub fn plain(value: Expr) -> Self {
        Item { leading: vec![], key: Key::None, value, trailing: None, start: 0 }
    }
    pub fn named(name: &str, value: Expr) -> Self {
        Item { key: Key::Named(name.into()), ..Item::plain(value) }
    }
}

impl Expr {
    pub fn new(kind: Kind) -> Self {
        Expr { span: 0..0, kind }
    }
    pub fn str(value: &str) -> Self {
        Expr::new(Kind::Str { raw: quote(value), value: value.into() })
    }
    pub fn list(items: impl IntoIterator<Item = Expr>) -> Self {
        let items = items.into_iter().map(Item::plain).collect();
        Expr::new(Kind::Seq('[', Items { items, ..Items::default() }))
    }
    pub fn as_str(&self) -> Option<&str> {
        match &self.kind {
            Kind::Str { value, .. } => Some(value),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Node {
    pub span: Range<usize>,
    /// Blank lines above it.
    pub blanks: usize,
    pub kind: NodeKind,
    /// A comment on the same line, after the statement.
    pub trailing: Option<String>,
    /// Holds a comment in a spot the tree cannot represent, so never reprint it.
    pub stray: bool,
}

#[derive(Clone, Debug)]
pub enum NodeKind {
    Comment,
    Expr(Expr),
    Assign {
        name: String,
        op: String,
        value: Expr,
    },
    /// `def`, `if`, `for`, tuple assignment, ...
    Other,
}

pub fn parse(src: &str) -> Result<Vec<Node>, SyntaxError> {
    let toks = lex(src)?;
    let mut nodes: Vec<Node> = Vec::new();
    let mut i = 0;
    let mut prev_end = None;
    while i < toks.len() {
        if toks[i].kind == Tok::Newline {
            i += 1;
            continue;
        }
        let start = toks[i].start;
        let gap = prev_end.map_or(1, |e| src[e..start].matches('\n').count());
        let blanks = gap.saturating_sub(1);
        if toks[i].kind == Tok::Comment {
            let span = start..toks[i].end;
            prev_end = Some(span.end);
            nodes.push(Node {
                span,
                blanks,
                kind: NodeKind::Comment,
                trailing: None,
                stray: false,
            });
            i += 1;
            continue;
        }

        let (end_i, compound) = statement_extent(src, &toks, i);
        let line = &toks[i..end_i];
        let mut body = line;
        let mut trailing = None;
        if !compound
            && let [rest @ .., last] = line
            && last.kind == Tok::Comment
        {
            trailing = Some(src[last.start..last.end].to_string());
            body = rest;
        }
        let span = start..body.last().map_or(start, |t| t.end);
        let mut stray = false;
        let kind = if compound {
            NodeKind::Other
        } else {
            let mut p = Parser { src, t: body, i: 0, last_end: start, strays: vec![] };
            let kind = p.statement();
            stray = !p.strays.is_empty();
            match kind {
                Ok(k) => k,
                // A rule we fail to read must be reported, not silently dropped.
                Err(e) if body.len() > 1 && is(src, &body[1], "(") => return Err(e),
                Err(_) => NodeKind::Other,
            }
        };
        prev_end = line.last().map(|t| t.end);
        nodes.push(Node { span, blanks, kind, trailing, stray });
        i = end_i;
    }
    Ok(nodes)
}

fn is(src: &str, t: &Token, text: &str) -> bool {
    t.kind != Tok::Str && &src[t.start..t.end] == text
}

/// Finds where the top-level statement at `i` stops. An indented line, or an
/// `else`, belongs to the statement above it.
fn statement_extent(src: &str, toks: &[Token], mut i: usize) -> (usize, bool) {
    let word = &src[toks[i].start..toks[i].end];
    let mut compound = matches!(word, "def" | "if" | "for" | "while" | "return" | "pass");
    let line_end = |mut i: usize| {
        while i < toks.len() && toks[i].kind != Tok::Newline {
            i += 1;
        }
        i
    };
    let mut end = line_end(i);
    i = end;
    loop {
        while i < toks.len() && matches!(toks[i].kind, Tok::Newline | Tok::Comment) {
            i += 1;
        }
        let Some(t) = toks.get(i) else { break };
        let indented = matches!(src.as_bytes()[..t.start].last(), Some(b' ' | b'\t'));
        if !indented && !is(src, t, "else") && !is(src, t, "elif") {
            break;
        }
        compound = true;
        end = line_end(i);
        i = end;
    }
    (end, compound)
}

struct Parser<'a> {
    src: &'a str,
    t: &'a [Token],
    i: usize,
    last_end: usize,
    strays: Vec<usize>,
}

const BINARY: [&str; 18] = [
    "-", "*", "/", "//", "%", "|", "&", "^", "<<", ">>", "==", "!=", "<", ">", "<=", ">=", "and",
    "or",
];
const RESERVED: [&str; 8] = ["for", "if", "else", "in", "and", "or", "not", "lambda"];

impl<'a> Parser<'a> {
    fn text(&self, t: &Token) -> &'a str {
        &self.src[t.start..t.end]
    }

    /// The next real token. A comment skipped here has no home in the tree.
    fn peek(&mut self) -> Option<Token> {
        while let Some(t) = self.t.get(self.i) {
            if t.kind != Tok::Comment {
                return Some(*t);
            }
            self.strays.push(t.start);
            self.i += 1;
        }
        None
    }

    fn at(&mut self, text: &str) -> bool {
        self.peek().is_some_and(|t| is(self.src, &t, text))
    }

    fn bump(&mut self) {
        if let Some(t) = self.t.get(self.i) {
            self.last_end = t.end;
        }
        self.i += 1;
    }

    fn eat(&mut self, text: &str) -> bool {
        let hit = self.at(text);
        if hit {
            self.bump();
        }
        hit
    }

    fn fail<T>(&mut self, wanted: &str) -> Result<T, SyntaxError> {
        Err(match self.peek() {
            Some(t) => {
                let msg = format!("expected {wanted}, found `{}`", self.text(&t));
                SyntaxError::at(self.src, t.start, msg)
            }
            None => SyntaxError::at(self.src, self.last_end, format!("expected {wanted}")),
        })
    }

    fn expect(&mut self, text: &str) -> Result<(), SyntaxError> {
        if self.eat(text) { Ok(()) } else { self.fail(&format!("`{text}`")) }
    }

    fn statement(&mut self) -> Result<NodeKind, SyntaxError> {
        if let [name, op, ..] = self.t
            && name.kind == Tok::Ident
            && op.kind == Tok::Op
            && matches!(self.text(op), "=" | "+=" | "|=")
        {
            let (name, op) = (self.text(name).to_string(), self.text(op).to_string());
            self.i = 2;
            let value = self.expr()?;
            return if self.peek().is_none() {
                Ok(NodeKind::Assign { name, op, value })
            } else {
                self.fail("end of line")
            };
        }
        let e = self.expr()?;
        if self.peek().is_none() { Ok(NodeKind::Expr(e)) } else { self.fail("end of line") }
    }

    fn opaque(&mut self, start: usize) -> Expr {
        let span = start..self.last_end;
        // Verbatim text carries its comments along.
        self.strays.retain(|s| !span.contains(s));
        Expr { kind: Kind::Opaque(self.src[span.clone()].to_string()), span }
    }

    fn expr(&mut self) -> Result<Expr, SyntaxError> {
        let Some(first) = self.peek() else { return self.fail("a value") };
        let start = first.start;
        let mut parts = Vec::new();
        let mut opaque = false;
        loop {
            while self.at("-") || self.at("+") || self.at("~") || self.at("not") {
                self.bump();
                opaque = true;
            }
            if self.eat("lambda") {
                while !self.at(":") {
                    if self.peek().is_none() {
                        return self.fail("`:`");
                    }
                    self.bump();
                }
                self.bump();
                self.expr()?;
                opaque = true;
                break;
            }
            parts.push(self.operand()?);
            if self.eat("+") {
                continue;
            }
            if self.eat("not") {
                self.expect("in")?;
                opaque = true;
                continue;
            }
            if self.eat("in") || BINARY.iter().any(|op| self.eat(op)) {
                opaque = true;
                continue;
            }
            if self.eat("if") {
                self.expr()?;
                self.expect("else")?;
                self.expr()?;
                opaque = true;
            }
            break;
        }
        if opaque {
            return Ok(self.opaque(start));
        }
        Ok(match parts.len() {
            1 => parts.remove(0),
            _ => Expr { span: start..self.last_end, kind: Kind::Concat(parts) },
        })
    }

    fn operand(&mut self) -> Result<Expr, SyntaxError> {
        let Some(t) = self.peek() else { return self.fail("a value") };
        let text = self.text(&t);
        let mut base = match t.kind {
            Tok::Str => {
                self.bump();
                Kind::Str { raw: text.into(), value: unquote(text) }
            }
            Tok::Num => {
                self.bump();
                Kind::Atom(text.into())
            }
            Tok::Ident if !RESERVED.contains(&text) => {
                self.bump();
                Kind::Atom(text.into())
            }
            Tok::Op if matches!(text, "(" | "[" | "{") => {
                let open = text.as_bytes()[0] as char;
                match self.items(open, false)? {
                    // `(x)` is grouping, `(x,)` is a tuple.
                    Some((items, comma)) if open != '(' || comma || items.items.is_empty() => {
                        Kind::Seq(open, items)
                    }
                    _ => self.opaque(t.start).kind,
                }
            }
            _ => return self.fail("a value"),
        };
        loop {
            if self.eat(".") {
                let Some(name) = self.peek().filter(|t| t.kind == Tok::Ident) else {
                    return self.fail("a name");
                };
                self.bump();
                base = match base {
                    Kind::Atom(a) => Kind::Atom(format!("{a}.{}", self.text(&name))),
                    _ => self.opaque(t.start).kind,
                };
            } else if self.at("(") {
                let args = self.items('(', true)?;
                base = match (base, args) {
                    (Kind::Atom(callee), Some((args, _))) => Kind::Call(callee, args),
                    _ => self.opaque(t.start).kind,
                };
            } else if self.at("[") {
                self.skip_brackets();
                base = self.opaque(t.start).kind;
            } else {
                return Ok(Expr { span: t.start..self.last_end, kind: base });
            }
        }
    }

    /// Skips from an opening bracket to just past its partner. The lexer has
    /// already checked that brackets balance.
    fn skip_brackets(&mut self) {
        let mut depth = 0;
        while let Some(t) = self.peek() {
            self.bump();
            if t.kind == Tok::Op {
                match self.text(&t) {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => depth -= 1,
                    _ => {}
                }
            }
            if depth == 0 {
                return;
            }
        }
    }

    fn own_line_comments(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        while let Some(t) = self.t.get(self.i).filter(|t| t.kind == Tok::Comment) {
            out.push(self.text(t).to_string());
            self.bump();
        }
        out
    }

    fn same_line_comment(&mut self) -> Option<String> {
        let t = self.t.get(self.i).filter(|t| t.kind == Tok::Comment)?;
        if self.src[self.last_end..t.start].contains('\n') {
            return None;
        }
        self.bump();
        Some(self.text(t).to_string())
    }

    /// Everything between brackets, plus whether it ended in a comma.
    /// `None` means it was a comprehension.
    fn items(&mut self, open: char, call: bool) -> Result<Option<(Items, bool)>, SyntaxError> {
        let close = match open {
            '(' => ")",
            '[' => "]",
            _ => "}",
        };
        let opened_at = self.i;
        self.bump();
        let multiline =
            self.t.get(self.i).is_some_and(|t| self.src[self.last_end..t.start].contains('\n'));
        let mut out = Items::default();
        let mut comma = false;
        loop {
            let leading = self.own_line_comments();
            if self.eat(close) {
                out.tail = leading;
                out.broken = multiline && comma;
                return Ok(Some((out, comma)));
            }
            if !out.items.is_empty() && !comma {
                return self.fail(&format!("`,` or `{close}`"));
            }
            let start = self.peek().map_or(self.last_end, |t| t.start);
            let mut key = Key::None;
            if call {
                let named = self.t.get(self.i).is_some_and(|t| t.kind == Tok::Ident)
                    && self.t.get(self.i + 1).is_some_and(|t| is(self.src, t, "="));
                if named {
                    key = Key::Named(self.text(&self.t[self.i]).to_string());
                    self.bump();
                    self.bump();
                } else if self.eat("**") {
                    key = Key::Star("**");
                } else if self.eat("*") {
                    key = Key::Star("*");
                }
            }
            let mut value = self.expr()?;
            if open == '{' {
                self.expect(":")?;
                key = Key::Dict(value);
                value = self.expr()?;
            }
            if self.at("for") {
                self.i = opened_at;
                self.skip_brackets();
                return Ok(None);
            }
            let mut trailing = self.same_line_comment();
            comma = self.t.get(self.i).is_some_and(|t| is(self.src, t, ","));
            if comma {
                self.bump();
                trailing = trailing.or_else(|| self.same_line_comment());
            }
            out.items.push(Item { leading, key, value, trailing, start });
        }
    }
}

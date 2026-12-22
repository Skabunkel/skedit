//! Turning expressions back into text, and formatting whole files.
//!
//! House style: four spaces, double-space before trailing comments, `a = b` in
//! calls. A list stays on one line while it fits, then goes one item per line.

use super::lex::{SyntaxError, Tok, lex};
use super::parse::{Expr, Item, Items, Key, Kind, Node, NodeKind, parse};

pub const WIDTH: usize = 80;
const INDENT: usize = 4;

/// Prints `e` for a spot at `col`, on a line indented by `indent`. `reserve` is
/// room to leave after it, for a comma.
pub fn expr(e: &Expr, indent: usize, col: usize, reserve: usize) -> String {
    let mut out = String::new();
    write(e, indent, col, reserve, &mut out);
    out
}

/// Prints a top-level statement expression. Rules always get a line per attribute.
pub fn statement(e: &Expr) -> String {
    if let Kind::Call(callee, args) = &e.kind {
        let named = args.items.iter().filter(|a| matches!(a.key, Key::Named(_))).count();
        if named >= 2 && callee != "load" {
            let mut out = format!("{callee}(");
            write_items(args, ')', 0, &mut out);
            return out;
        }
    }
    expr(e, 0, 0, 0)
}

fn close_of(open: char) -> char {
    match open {
        '(' => ')',
        '[' => ']',
        _ => '}',
    }
}

fn flat(e: &Expr) -> Option<String> {
    let one_line = |s: &String| (!s.contains('\n')).then(|| s.clone());
    match &e.kind {
        Kind::Str { raw, .. } => one_line(raw),
        Kind::Atom(s) | Kind::Opaque(s) => one_line(s),
        Kind::Seq(open, items) => {
            let comma = if *open == '(' && items.items.len() == 1 { "," } else { "" };
            Some(format!("{open}{}{comma}{}", flat_items(items)?, close_of(*open)))
        }
        Kind::Call(callee, args) => Some(format!("{callee}({})", flat_items(args)?)),
        Kind::Concat(parts) => {
            Some(parts.iter().map(flat).collect::<Option<Vec<_>>>()?.join(" + "))
        }
    }
}

fn flat_items(items: &Items) -> Option<String> {
    let commented = |i: &Item| !i.leading.is_empty() || i.trailing.is_some();
    if items.broken || !items.tail.is_empty() || items.items.iter().any(commented) {
        return None;
    }
    let one = |i: &Item| Some(format!("{}{}", key(&i.key, 0), flat(&i.value)?));
    Some(items.items.iter().map(one).collect::<Option<Vec<_>>>()?.join(", "))
}

fn key(k: &Key, indent: usize) -> String {
    match k {
        Key::None => String::new(),
        Key::Named(n) => format!("{n} = "),
        Key::Star(s) => s.to_string(),
        Key::Dict(k) => format!("{}: ", expr(k, indent, indent, 1)),
    }
}

fn column(out: &str, start_col: usize) -> usize {
    match out.rfind('\n') {
        Some(i) => out[i + 1..].chars().count(),
        None => start_col + out.chars().count(),
    }
}

fn write(e: &Expr, indent: usize, start_col: usize, reserve: usize, out: &mut String) {
    let col = column(out, start_col);
    if let Some(f) = flat(e)
        && col + f.chars().count() + reserve <= WIDTH
    {
        out.push_str(&f);
        return;
    }
    match &e.kind {
        Kind::Str { raw, .. } => out.push_str(raw),
        Kind::Atom(s) | Kind::Opaque(s) => out.push_str(s),
        Kind::Seq(open, items) => {
            out.push(*open);
            write_items(items, close_of(*open), indent, out);
        }
        Kind::Call(callee, args) => {
            out.push_str(callee);
            out.push('(');
            // `glob([...])`: let the list open on the same line as the call.
            let tall = |s: &String| s.contains('\n');
            if let [only] = &args.items[..]
                && matches!(only.key, Key::None)
                && match &only.value.kind {
                    Kind::Seq(..) => true,
                    Kind::Str { raw, .. } => tall(raw),
                    Kind::Opaque(s) => tall(s),
                    _ => false,
                }
                && only.leading.is_empty()
                && only.trailing.is_none()
                && args.tail.is_empty()
            {
                write(&only.value, indent, start_col, reserve + 1, out);
                out.push(')');
            } else {
                write_items(args, ')', indent, out);
            }
        }
        Kind::Concat(parts) => {
            for (i, p) in parts.iter().enumerate() {
                if i > 0 {
                    out.push_str(" + ");
                }
                write(p, indent, start_col, reserve, out);
            }
        }
    }
}

fn write_items(items: &Items, close: char, indent: usize, out: &mut String) {
    if items.items.is_empty() && items.tail.is_empty() {
        out.push(close);
        return;
    }
    let inner = indent + INDENT;
    let pad = " ".repeat(inner);
    out.push('\n');
    for item in &items.items {
        for c in &item.leading {
            out.push_str(&format!("{pad}{c}\n"));
        }
        out.push_str(&pad);
        out.push_str(&key(&item.key, inner));
        write(&item.value, inner, 0, 1, out);
        out.push(',');
        if let Some(c) = &item.trailing {
            out.push_str(&format!("  {c}"));
        }
        out.push('\n');
    }
    for c in &items.tail {
        out.push_str(&format!("{pad}{c}\n"));
    }
    out.push_str(&" ".repeat(indent));
    out.push(close);
}

pub fn node(src: &str, n: &Node) -> String {
    let original = src[n.span.clone()].trim_end();
    let printed = match &n.kind {
        _ if n.stray => original.to_string(),
        NodeKind::Expr(e) => statement(e),
        NodeKind::Assign { name, op, value } => {
            let head = format!("{name} {op} ");
            format!("{head}{}", expr(value, 0, head.chars().count(), 0))
        }
        NodeKind::Comment | NodeKind::Other => original.to_string(),
    };
    // The formatter may only move whitespace around. If it did anything else,
    // that is our bug, and the author's text wins.
    if meaning(&printed) == meaning(original) { printed } else { original.to_string() }
}

/// Tokens and comments, minus the trailing commas formatting may add or drop.
fn meaning(src: &str) -> Option<(Vec<&str>, Vec<&str>)> {
    let toks = lex(src).ok()?;
    let text = |t: &super::lex::Token| &src[t.start..t.end];
    let comments = toks.iter().filter(|t| t.kind == Tok::Comment).map(text).collect();
    let code: Vec<_> =
        toks.iter().filter(|t| !matches!(t.kind, Tok::Comment | Tok::Newline)).map(text).collect();
    let closes = |t: Option<&&str>| matches!(t, Some(&(")" | "]" | "}")));
    let kept = (0..code.len())
        // `(x,)` is not `(x)`; keep that comma by leaving parentheses that hold
        // a single comma alone.
        .filter(|&i| code[i] != "," || !closes(code.get(i + 1)) || is_tuple_comma(&code, i))
        .map(|i| code[i])
        .collect();
    Some((kept, comments))
}

fn is_tuple_comma(code: &[&str], comma: usize) -> bool {
    if code[comma + 1] != ")" {
        return false;
    }
    let mut depth = 0;
    for i in (0..comma).rev() {
        match code[i] {
            ")" | "]" | "}" => depth += 1,
            "(" if depth == 0 => {
                let callee = i.checked_sub(1).map(|j| code[j]);
                let called = callee.is_some_and(|c| {
                    c.ends_with(|c: char| c == '_' || c.is_alphanumeric()) || c == ")" || c == "]"
                });
                return !called;
            }
            "(" | "[" | "{" => depth -= 1,
            "," if depth == 0 => return false,
            _ => {}
        }
    }
    false
}

/// Formats a whole file. Comments, order and meaning are left alone.
pub fn format(src: &str) -> Result<String, SyntaxError> {
    let nodes = parse(src)?;
    let mut out = String::with_capacity(src.len());
    let mut prev_tall = false;
    let mut prev_comment = false;
    for (i, n) in nodes.iter().enumerate() {
        let text = node(src, n);
        let comment = matches!(n.kind, NodeKind::Comment);
        let tall = text.contains('\n');
        if i > 0 {
            out.push('\n');
            let blanks = n.blanks.min(if matches!(n.kind, NodeKind::Other) { 2 } else { 1 });
            // Multi-line statements get air around them. A comment sticks to what
            // is below it.
            let wanted = usize::from(prev_tall || (tall && !prev_comment));
            out.push_str(&"\n".repeat(blanks.max(wanted)));
        }
        out.push_str(&text);
        if let Some(c) = &n.trailing {
            out.push_str("  ");
            out.push_str(c);
        }
        prev_tall = tall;
        prev_comment = comment;
    }
    if !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

//! A build file, and the edits skedit makes to it.
//!
//! Every edit replaces the smallest piece of text it can and then reparses, so
//! the tree never drifts from the file.

use super::lex::SyntaxError;
use super::parse::{Expr, Item, Items, Key, Kind, Node, NodeKind, parse};
use super::print;
use std::ops::Range;

#[derive(Clone, Debug)]
pub struct BuildFile {
    text: String,
    nodes: Vec<Node>,
}

/// A top-level `something(name = "...", ...)`.
#[derive(Clone, Copy)]
pub struct Rule<'a> {
    file: &'a BuildFile,
    node: usize,
    pub call: &'a str,
    pub name: &'a str,
    args: &'a Items,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Glob {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

/// What an attribute holds, as far as it can be known without running anything.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    pub strings: Vec<String>,
    /// `{"key": "value"}` entries.
    pub mapped: Vec<(String, String)>,
    pub globs: Vec<Glob>,
    /// Part of the value is computed, so the lists above may be incomplete.
    pub computed: bool,
}

impl<'a> Rule<'a> {
    pub fn attr(&self, name: &str) -> Option<&'a Expr> {
        find_arg(self.args, name).map(|i| &self.args.items[i].value)
    }

    pub fn has(&self, name: &str) -> bool {
        self.attr(name).is_some()
    }

    pub fn str(&self, name: &str) -> Option<&'a str> {
        self.attr(name).and_then(Expr::as_str)
    }

    /// Strings, dict entries and globs in an attribute. Looks through `+`,
    /// `select()` and top-level variables.
    pub fn values(&self, name: &str) -> Found {
        let mut found = Found::default();
        if let Some(e) = self.attr(name) {
            self.file.collect(e, &mut found, 0);
        }
        found
    }

    pub fn attr_names(&self) -> impl Iterator<Item = &'a str> {
        self.args.items.iter().filter_map(|i| match &i.key {
            Key::Named(n) => Some(n.as_str()),
            _ => None,
        })
    }

    /// 1-based.
    pub fn line(&self) -> usize {
        let start = self.file.nodes[self.node].span.start;
        self.file.text[..start].matches('\n').count() + 1
    }
}

fn find_arg(args: &Items, name: &str) -> Option<usize> {
    args.items.iter().position(|i| matches!(&i.key, Key::Named(n) if n == name))
}

fn string_list(e: Option<&Expr>) -> Vec<String> {
    match e.map(|e| &e.kind) {
        Some(Kind::Seq(_, items)) => {
            items.items.iter().filter_map(|i| i.value.as_str().map(String::from)).collect()
        }
        Some(Kind::Str { value, .. }) => vec![value.clone()],
        _ => vec![],
    }
}

/// Conventional attribute order. New attributes slot in accordingly.
fn rank(attr: &str) -> u8 {
    match attr {
        "name" => 0,
        "srcs" => 10,
        _ if attr.contains("headers") || attr.contains("hdrs") => 20,
        _ if attr.contains("deps") => 80,
        "visibility" => 90,
        _ => 50,
    }
}

impl BuildFile {
    pub fn parse(text: impl Into<String>) -> Result<Self, SyntaxError> {
        let text = text.into();
        let nodes = parse(&text)?;
        Ok(BuildFile { text, nodes })
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    pub fn rules(&self) -> impl Iterator<Item = Rule<'_>> {
        self.nodes.iter().enumerate().filter_map(|(node, n)| match &n.kind {
            NodeKind::Expr(Expr { kind: Kind::Call(call, args), .. }) => {
                let name = args.items[find_arg(args, "name")?].value.as_str()?;
                Some(Rule { file: self, node, call, name, args })
            }
            _ => None,
        })
    }

    pub fn rule(&self, name: &str) -> Option<Rule<'_>> {
        self.rules().find(|r| r.name == name)
    }

    fn variable(&self, name: &str) -> impl Iterator<Item = (usize, &Expr)> {
        self.nodes.iter().enumerate().filter_map(move |(i, n)| match &n.kind {
            NodeKind::Assign { name: n, value, .. } if n == name => Some((i, value)),
            _ => None,
        })
    }

    fn collect(&self, e: &Expr, out: &mut Found, depth: usize) {
        match &e.kind {
            Kind::Str { value, .. } => out.strings.push(value.clone()),
            Kind::Seq('{', items) => {
                for i in &items.items {
                    match (&i.key, i.value.as_str()) {
                        (Key::Dict(k), Some(v)) if k.as_str().is_some() => {
                            out.mapped.push((k.as_str().unwrap_or_default().into(), v.into()));
                        }
                        _ => out.computed = true,
                    }
                }
            }
            Kind::Seq(_, items) => {
                for i in &items.items {
                    self.collect(&i.value, out, depth);
                }
            }
            Kind::Concat(parts) => parts.iter().for_each(|p| self.collect(p, out, depth)),
            Kind::Call(f, args) if f == "glob" || f == "native.glob" => {
                let first = args.items.first().filter(|i| matches!(i.key, Key::None));
                let named = |n| find_arg(args, n).map(|i| &args.items[i].value);
                out.globs.push(Glob {
                    include: string_list(first.map(|i| &i.value).or_else(|| named("include"))),
                    exclude: string_list(named("exclude")),
                });
            }
            Kind::Call(f, args) if f == "select" => {
                if let Some(Kind::Seq('{', cases)) = args.items.first().map(|i| &i.value.kind) {
                    cases.items.iter().for_each(|c| self.collect(&c.value, out, depth));
                }
            }
            Kind::Atom(name) if depth < 8 => {
                let mut known = matches!(name.as_str(), "None" | "True" | "False");
                for (_, value) in self.variable(name) {
                    known = true;
                    self.collect(value, out, depth + 1);
                }
                out.computed |= !known;
            }
            _ => out.computed = true,
        }
    }

    fn splice(&mut self, span: Range<usize>, new: &str) -> Result<(), SyntaxError> {
        let mut text = self.text.clone();
        text.replace_range(span, new);
        *self = BuildFile::parse(text)?;
        Ok(())
    }

    fn call_mut(&mut self, rule: &str) -> Option<(usize, &mut Items)> {
        let node = self.rule(rule)?.node;
        match &mut self.nodes[node].kind {
            NodeKind::Expr(Expr { kind: Kind::Call(_, args), .. }) => Some((node, args)),
            _ => None,
        }
    }

    /// Applies `change` to one attribute's expression and writes back only that.
    /// `change` returns how many things it touched.
    fn edit_attr(
        &mut self,
        rule: &str,
        attr: &str,
        change: impl FnOnce(&mut Expr) -> usize,
    ) -> Result<usize, SyntaxError> {
        let Some((node, args)) = self.call_mut(rule) else { return Ok(0) };
        let Some(i) = find_arg(args, attr) else { return Ok(0) };
        let item = &mut args.items[i];
        let touched = change(&mut item.value);
        if touched == 0 {
            return Ok(0);
        }
        let (item_start, span, value) = (item.start, item.value.span.clone(), item.value.clone());
        let line_start = self.text[..item_start].rfind('\n').map_or(0, |i| i + 1);
        let lead = &self.text[line_start..item_start];
        if lead.trim().is_empty() && !lead.is_empty() {
            // The usual layout: this attribute starts its own line.
            let col = self.text[line_start..span.start].chars().count();
            let new = print::expr(&value, lead.chars().count(), col, 1);
            self.splice(span, &new)?;
        } else {
            self.reprint(node)?;
        }
        Ok(touched)
    }

    /// Rewrites a whole statement from its (modified) tree.
    fn reprint(&mut self, node: usize) -> Result<(), SyntaxError> {
        let n = &self.nodes[node];
        let (span, new) = match &n.kind {
            NodeKind::Expr(e) => (n.span.clone(), print::statement(e)),
            NodeKind::Assign { name, op, value } => {
                let head = format!("{name} {op} ");
                (n.span.clone(), format!("{head}{}", print::expr(value, 0, head.len(), 0)))
            }
            _ => return Ok(()),
        };
        self.splice(span, &new)
    }

    fn insert_attr(&mut self, rule: &str, attr: &str, value: Expr) -> Result<(), SyntaxError> {
        let Some((node, args)) = self.call_mut(rule) else { return Ok(()) };
        let at = args
            .items
            .iter()
            .rposition(|i| matches!(&i.key, Key::Named(n) if rank(n) <= rank(attr)))
            .map_or(args.items.len(), |i| i + 1);
        args.items.insert(at, Item::named(attr, value));
        self.reprint(node)
    }

    /// Adds `value` to a list attribute, creating the attribute if needed. In a
    /// dict attribute it is filed under its file name.
    pub fn add_to_list(&mut self, rule: &str, attr: &str, value: &str) -> Result<(), SyntaxError> {
        match self.rule(rule) {
            Some(r) if r.has(attr) => {}
            _ => return self.insert_attr(rule, attr, Expr::list([Expr::str(value)])),
        }
        self.edit_attr(rule, attr, |e| {
            if !insert_value(e, value) {
                // `glob(...)`, `select(...)` or a variable: leave it be, add beside it.
                let new = Expr::list([Expr::str(value)]);
                let old = std::mem::replace(e, Expr::new(Kind::Concat(vec![])));
                let span = old.span.clone();
                let mut parts = match old.kind {
                    Kind::Concat(parts) => parts,
                    _ => vec![old],
                };
                parts.push(new);
                *e = Expr { span, kind: Kind::Concat(parts) };
            }
            1
        })?;
        Ok(())
    }

    /// Removes every string in `attr` that `matches`. Returns how many went.
    pub fn remove_from_list(
        &mut self,
        rule: &str,
        attr: &str,
        matches: &dyn Fn(&str) -> bool,
    ) -> Result<usize, SyntaxError> {
        let vars = self.variables_in(rule, attr);
        let mut n = self.edit_attr(rule, attr, |e| remove_value(e, matches))?;
        for v in vars {
            n += self.edit_variable(&v, |e| remove_value(e, matches))?;
        }
        Ok(n)
    }

    /// Swaps strings in `attr` in place. `f` returns the replacement, if any.
    pub fn replace_in_list(
        &mut self,
        rule: &str,
        attr: &str,
        f: &dyn Fn(&str) -> Option<String>,
    ) -> Result<usize, SyntaxError> {
        let vars = self.variables_in(rule, attr);
        let mut n = self.edit_attr(rule, attr, |e| replace_value(e, f))?;
        for v in vars {
            n += self.edit_variable(&v, |e| replace_value(e, f))?;
        }
        Ok(n)
    }

    fn variables_in(&self, rule: &str, attr: &str) -> Vec<String> {
        fn walk(e: &Expr, out: &mut Vec<String>) {
            match &e.kind {
                Kind::Atom(a) => out.push(a.clone()),
                Kind::Concat(parts) => parts.iter().for_each(|p| walk(p, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        if let Some(e) = self.rule(rule).and_then(|r| r.attr(attr)) {
            walk(e, &mut out);
        }
        out.retain(|v| self.variable(v).next().is_some());
        out
    }

    fn edit_variable(
        &mut self,
        name: &str,
        change: impl Fn(&mut Expr) -> usize,
    ) -> Result<usize, SyntaxError> {
        let nodes: Vec<usize> = self.variable(name).map(|(i, _)| i).collect();
        let mut total = 0;
        for i in nodes {
            if let NodeKind::Assign { value, .. } = &mut self.nodes[i].kind {
                let n = change(value);
                if n > 0 {
                    total += n;
                    self.reprint(i)?;
                }
            }
        }
        Ok(total)
    }

    /// Makes the globs in `attr` skip `path`.
    pub fn exclude_from_globs(
        &mut self,
        rule: &str,
        attr: &str,
        path: &str,
    ) -> Result<usize, SyntaxError> {
        fn walk(e: &mut Expr, path: &str) -> usize {
            match &mut e.kind {
                Kind::Concat(parts) => parts.iter_mut().map(|p| walk(p, path)).sum(),
                Kind::Call(f, args) if f == "glob" || f == "native.glob" => {
                    match find_arg(args, "exclude") {
                        Some(i) => {
                            insert_value(&mut args.items[i].value, path);
                        }
                        None => {
                            let list = Expr::list([Expr::str(path)]);
                            args.items.push(Item::named("exclude", list));
                        }
                    }
                    1
                }
                _ => 0,
            }
        }
        self.edit_attr(rule, attr, |e| walk(e, path))
    }

    /// Undoes `exclude_from_globs`.
    pub fn include_in_globs(
        &mut self,
        rule: &str,
        attr: &str,
        path: &str,
    ) -> Result<usize, SyntaxError> {
        fn walk(e: &mut Expr, path: &str) -> usize {
            match &mut e.kind {
                Kind::Concat(parts) => parts.iter_mut().map(|p| walk(p, path)).sum(),
                Kind::Call(f, args) if f == "glob" || f == "native.glob" => {
                    let Some(i) = find_arg(args, "exclude") else { return 0 };
                    let n = remove_value(&mut args.items[i].value, &|v| v == path);
                    let empty = |e: &Expr| matches!(&e.kind, Kind::Seq(_, i) if i.items.is_empty());
                    if n > 0 && empty(&args.items[i].value) {
                        args.items.remove(i);
                    }
                    n
                }
                _ => 0,
            }
        }
        self.edit_attr(rule, attr, |e| walk(e, path))
    }

    pub fn set_str(&mut self, rule: &str, attr: &str, value: &str) -> Result<(), SyntaxError> {
        if !self.rule(rule).is_some_and(|r| r.has(attr)) {
            return self.insert_attr(rule, attr, Expr::str(value));
        }
        self.edit_attr(rule, attr, |e| {
            e.kind = Expr::str(value).kind;
            1
        })?;
        Ok(())
    }

    /// Appends statements at the end of the file, one blank line apart.
    pub fn append(&mut self, statements: &str) -> Result<(), SyntaxError> {
        let mut text = self.text.trim_end().to_string();
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(statements.trim());
        text.push('\n');
        *self = BuildFile::parse(text)?;
        Ok(())
    }

    /// Removes a rule and the comments sitting directly on top of it.
    pub fn remove_rule(&mut self, rule: &str) -> Result<bool, SyntaxError> {
        let Some(node) = self.rule(rule).map(|r| r.node) else { return Ok(false) };
        let mut first = node;
        while first > 0
            && self.nodes[first].blanks == 0
            && matches!(self.nodes[first - 1].kind, NodeKind::Comment)
        {
            first -= 1;
        }
        let start = self.nodes[first].span.start;
        let rest = &self.text[self.nodes[node].span.end..];
        // Through the end of the line (taking any trailing comment), then the gap.
        let rest = rest.find('\n').map_or("", |i| &rest[i..]).trim_start_matches(['\r', '\n']);
        let mut text = self.text[..start].to_string();
        if rest.is_empty() {
            text.truncate(text.trim_end().len());
            if !text.is_empty() {
                text.push('\n');
            }
        }
        text.push_str(rest);
        *self = BuildFile::parse(text)?;
        Ok(true)
    }

    /// Makes sure `symbol` is loaded from `bzl`.
    pub fn ensure_load(&mut self, bzl: &str, symbol: &str) -> Result<(), SyntaxError> {
        let mut last_load = None;
        let mut same_file = None;
        for (i, n) in self.nodes.iter().enumerate() {
            let NodeKind::Expr(Expr { kind: Kind::Call(f, args), .. }) = &n.kind else { continue };
            if f != "load" {
                continue;
            }
            last_load = Some(i);
            for (pos, item) in args.items.iter().enumerate() {
                let bound = match &item.key {
                    Key::Named(n) => Some(n.as_str()),
                    _ => item.value.as_str(),
                };
                if pos == 0 && bound == Some(bzl) {
                    same_file = Some(i);
                } else if pos > 0 && bound == Some(symbol) {
                    return Ok(());
                }
            }
        }
        if let Some(i) = same_file
            && let NodeKind::Expr(Expr { kind: Kind::Call(_, args), .. }) = &mut self.nodes[i].kind
        {
            args.items.push(Item::plain(Expr::str(symbol)));
            return self.reprint(i);
        }
        let line = format!("load({}, {})", super::quote(bzl), super::quote(symbol));
        if let Some(i) = last_load {
            let at = self.nodes[i].span.end;
            let at = self.text[at..].find('\n').map_or(self.text.len(), |n| at + n);
            return self.splice(at..at, &format!("\n{line}"));
        }
        // No loads yet: after the comment block that opens the file.
        let mut at = 0;
        for (i, n) in self.nodes.iter().enumerate() {
            if !matches!(n.kind, NodeKind::Comment) || (i > 0 && n.blanks > 0) {
                break;
            }
            at = n.span.end;
        }
        let first_is_glued =
            self.nodes.iter().find(|n| n.span.start >= at).is_some_and(|n| n.blanks == 0);
        if at == 0 || first_is_glued {
            self.splice(0..0, &format!("{line}\n\n"))
        } else {
            self.splice(at..at, &format!("\n\n{line}"))
        }
    }

    pub fn format(&mut self) -> Result<(), SyntaxError> {
        *self = BuildFile::parse(print::format(&self.text)?)?;
        Ok(())
    }
}

/// Adds to the first literal list or dict in `e`. Keeps sorted lists sorted.
fn insert_value(e: &mut Expr, value: &str) -> bool {
    match &mut e.kind {
        Kind::Seq('{', items) => {
            let name = value.rsplit('/').next().unwrap_or(value);
            let item = Item { key: Key::Dict(Expr::str(name)), ..Item::plain(Expr::str(value)) };
            items.items.push(item);
            true
        }
        Kind::Seq('[', items) => {
            let texts: Vec<_> =
                items.items.iter().map(|i| i.value.as_str().unwrap_or("")).collect();
            let sorted = texts.len() > 1 && texts.windows(2).all(|w| w[0] <= w[1]);
            let at = match texts.iter().position(|t| *t > value) {
                Some(i) if sorted => i,
                _ => texts.len(),
            };
            items.items.insert(at, Item::plain(Expr::str(value)));
            true
        }
        Kind::Concat(parts) => parts.iter_mut().any(|p| insert_value(p, value)),
        _ => false,
    }
}

/// Runs `f` on every item list in `e` that could hold plain values.
fn each_list(e: &mut Expr, f: &mut dyn FnMut(&mut Items)) {
    match &mut e.kind {
        Kind::Seq(_, items) => f(items),
        Kind::Concat(parts) => parts.iter_mut().for_each(|p| each_list(p, f)),
        Kind::Call(name, args) if name == "select" => {
            if let Some(Kind::Seq('{', cases)) = args.items.first_mut().map(|i| &mut i.value.kind) {
                cases.items.iter_mut().for_each(|c| each_list(&mut c.value, f));
            }
        }
        Kind::Call(name, args) if name == "glob" || name == "native.glob" => {
            if let Some(first) = args.items.first_mut().filter(|i| matches!(i.key, Key::None)) {
                each_list(&mut first.value, f);
            }
        }
        _ => {}
    }
}

fn remove_value(e: &mut Expr, matches: &dyn Fn(&str) -> bool) -> usize {
    let mut n = 0;
    each_list(e, &mut |items| {
        let before = items.items.len();
        items.items.retain(|i| !i.value.as_str().is_some_and(matches));
        n += before - items.items.len();
        if items.items.is_empty() && items.tail.is_empty() {
            items.broken = false;
        }
    });
    // `glob([...]) + []` reads like a leftover, because it is one.
    if n > 0
        && let Kind::Concat(parts) = &mut e.kind
    {
        let empty = |p: &Expr| matches!(&p.kind, Kind::Seq('[', i) if i.items.is_empty() && i.tail.is_empty());
        if parts.iter().any(|p| !empty(p)) {
            parts.retain(|p| !empty(p));
        } else {
            parts.truncate(1);
        }
        if parts.len() == 1 {
            e.kind = parts.remove(0).kind;
        }
    }
    n
}

fn replace_value(e: &mut Expr, f: &dyn Fn(&str) -> Option<String>) -> usize {
    let mut n = 0;
    each_list(e, &mut |items| {
        for i in &mut items.items {
            let Some(old) = i.value.as_str() else { continue };
            let Some(new) = f(old) else { continue };
            if let Key::Dict(k) = &mut i.key
                && k.as_str() == old.rsplit('/').next()
            {
                *k = Expr::str(new.rsplit('/').next().unwrap_or(&new));
            }
            i.value = Expr::str(&new);
            n += 1;
        }
    });
    n
}

//! What code is made of beyond its colours: a tree of brackets or indentation, and
//! in it the names that are not words of the language. Who gives something a name,
//! who uses it, and in what.

use crate::highlight::{Class, Highlighter, State, Token};
use crate::syntax::{Define, Syntax};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// One token. Spaces and comments are left out, and a string is one of these.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tok {
    pub at: u32,
    pub len: u32,
    pub line: u32,
    pub class: Class,
    /// Not a word of the language, so someone made it up.
    pub name: bool,
    /// The first one on its line.
    pub first: bool,
    /// The other bracket of a pair.
    pub mate: Option<u32>,
}

impl Tok {
    pub fn range(&self) -> Range<usize> {
        self.at as usize..(self.at + self.len) as usize
    }

    /// Only the name, when it is one: `println` for `println!`.
    fn word(&self, text: &str) -> Range<usize> {
        let r = self.range();
        let kept = text[r.clone()].trim_end_matches(|c: char| c.is_ascii_punctuation() && c != '_');
        r.start..r.start + kept.len()
    }
}

/// Cuts up a whole file and pairs the brackets.
pub fn cut(h: &Highlighter, text: &str) -> Vec<Tok> {
    let mut out: Vec<Tok> = Vec::new();
    let mut line_toks: Vec<Token> = Vec::new();
    let mut state = State::default();
    let mut start = 0;
    for (n, line) in text.split('\n').enumerate() {
        line_toks.clear();
        state = h.tokens(state, line.strip_suffix('\r').unwrap_or(line), &mut line_toks);
        let mut first = true;
        for t in line_toks.iter().filter(|t| !t.foreign) {
            let at = start + t.range.start;
            if t.class == Class::Comment || text[at..at + t.range.len()].trim().is_empty() {
                continue;
            }
            let stringy = |c| matches!(c, Class::String | Class::Escape);
            if let Some(last) = out.last_mut()
                && stringy(t.class)
                && stringy(last.class)
                && last.range().end == at
            {
                last.len += t.range.len() as u32;
                continue;
            }
            out.push(Tok {
                at: at as u32,
                len: t.range.len() as u32,
                line: n as u32,
                class: t.class,
                name: t.name,
                first,
                mate: None,
            });
            first = false;
        }
        start += line.len() + 1;
    }
    let pairs = &h.syntax().brackets;
    let mut open: Vec<(usize, usize)> = Vec::new();
    for i in 0..out.len() {
        if matches!(out[i].class, Class::String | Class::Escape) {
            continue;
        }
        let t = &text[out[i].range()];
        if let Some(p) = pairs.iter().position(|(o, _)| o == t) {
            open.push((i, p));
        } else if let Some(p) = pairs.iter().position(|(_, c)| c == t)
            // When one is missing, the ones in between have no partner.
            && let Some(n) = open.iter().rposition(|(_, q)| *q == p)
        {
            let (o, _) = open[n];
            open.truncate(n);
            (out[o].mate, out[i].mate) = (Some(i as u32), Some(o as u32));
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
enum Item {
    /// One of these, as they are.
    Is(Vec<String>),
    Name,
    Path,
    Type,
    Text,
    /// A pair of brackets and all that is in it.
    Group,
    Any,
    LineStart,
}

/// A pattern over tokens: `pub? fn <name>`.
#[derive(Clone, Debug)]
pub struct Shape(Vec<(Item, bool)>);

impl Shape {
    pub fn new(text: &str) -> Result<Shape, String> {
        let one = |w: &str| {
            let (w, maybe) = match w.strip_suffix('?') {
                Some(rest) if !rest.is_empty() => (rest, true),
                _ => (w, false),
            };
            let inner = w.strip_prefix('<').and_then(|r| r.strip_suffix('>'));
            let item = match inner {
                Some("name") => Item::Name,
                Some("path") => Item::Path,
                Some("type") => Item::Type,
                Some("string") => Item::Text,
                Some("group") => Item::Group,
                Some("any") => Item::Any,
                Some(n) if !n.is_empty() && n.bytes().all(|c| c.is_ascii_lowercase()) => {
                    return Err(format!(
                        "there is no <{n}>. There is: name, path, type, string, group, any"
                    ));
                }
                _ if w == "^" => Item::LineStart,
                // `|` and `||` can be meant as they are.
                _ if w.trim_matches('|').is_empty() => Item::Is(vec![w.into()]),
                _ => {
                    // `(a|b)` is the same as `a|b`, and easier to read.
                    let inner = w.strip_prefix('(').and_then(|r| r.strip_suffix(')'));
                    let w = inner.filter(|i| i.contains('|')).unwrap_or(w);
                    Item::Is(w.split('|').map(String::from).collect())
                }
            };
            Ok((item, maybe))
        };
        let all: Vec<_> = text.split_whitespace().map(one).collect::<Result<_, String>>()?;
        match all.last() {
            None => Err("this is empty".into()),
            Some((Item::Any, _)) => Err("something has to come after <any>".into()),
            _ => Ok(Shape(all)),
        }
    }

    pub fn has_name(&self) -> bool {
        self.0.iter().any(|(i, _)| *i == Item::Name)
    }

    /// Whether there is something in it to look for elsewhere.
    pub fn catches(&self) -> bool {
        self.0.iter().any(|(i, _)| matches!(i, Item::Name | Item::Path | Item::Text))
    }

    /// Where it ends when it starts at `at`, and which token is the `<name>`.
    fn find(&self, text: &str, toks: &[Tok], at: usize) -> Option<(usize, usize)> {
        let mut steps = 200;
        let mut caught = Caught::default();
        let end = go(&self.0, text, toks, (at, at), &mut caught, &mut steps)?;
        Some((end, caught.name?))
    }

    /// The tokens of the first `<name>`, `<path>` or `<string>`.
    fn catch(&self, text: &str, toks: &[Tok], at: usize) -> Option<(usize, usize)> {
        let mut caught = Caught::default();
        go(&self.0, text, toks, (at, at), &mut caught, &mut 200)?;
        caught.any
    }
}

fn is(text: &str, toks: &[Tok], at: usize, want: &str) -> Option<usize> {
    let (mut i, start) = (at, toks.get(at)?.at as usize);
    // `#  include` is one word to C.
    if toks[at].class == Class::Preproc {
        let word = text[toks[at].range()].split_whitespace();
        if word.flat_map(str::chars).eq(want.chars()) {
            return Some(at + 1);
        }
    }
    // `::` can be two tokens, as long as nothing is in between.
    while i < toks.len() && toks[i].range().end <= start + want.len() {
        i += 1;
        if toks[i - 1].range().end == start + want.len() {
            return (text[start..start + want.len()] == *want).then_some(i);
        }
        if toks.get(i).is_some_and(|t| t.at as usize != toks[i - 1].range().end) {
            return None;
        }
    }
    None
}

fn path(text: &str, toks: &[Tok], at: usize, kind: bool) -> Option<usize> {
    let part =
        |i: usize| toks.get(i).is_some_and(|t| t.name || (kind && matches!(t.class, Class::Type)));
    if !part(at) {
        return None;
    }
    let mut i = at + 1;
    while let Some(next) = [".", "::", "/", "->"].iter().find_map(|s| is(text, toks, i, s))
        && part(next)
    {
        i = next + 1;
    }
    Some(i)
}

/// What a shape is about.
#[derive(Clone, Copy, Default)]
struct Caught {
    name: Option<usize>,
    /// From which token to which.
    any: Option<(usize, usize)>,
}

fn go(
    items: &[(Item, bool)],
    text: &str,
    toks: &[Tok],
    (start, at): (usize, usize),
    caught: &mut Caught,
    steps: &mut u32,
) -> Option<usize> {
    let Some(((item, maybe), rest)) = items.split_first() else { return Some(at) };
    *steps = steps.checked_sub(1)?;
    let had = *caught;
    let after = match item {
        Item::Is(all) => all.iter().find_map(|w| is(text, toks, at, w)),
        Item::Name => toks.get(at).filter(|t| t.name).map(|_| {
            caught.name = caught.name.or(Some(at));
            at + 1
        }),
        Item::Path => path(text, toks, at, false),
        Item::Type => path(text, toks, at, true),
        Item::Text => toks.get(at).filter(|t| t.class == Class::String).map(|_| at + 1),
        // In `pub? <group>? fn` the group is that of `pub`, not what was before.
        Item::Group if *maybe && at == start => None,
        Item::Group => {
            toks.get(at).and_then(|t| t.mate).map(|m| m as usize + 1).filter(|m| *m > at)
        }
        Item::LineStart => toks.get(at).filter(|t| t.first).map(|_| at),
        Item::Any => {
            let mut i = at;
            for _ in 0..60 {
                if let Some(end) = go(rest, text, toks, (start, i), caught, steps) {
                    return Some(end);
                }
                *caught = had;
                let t = toks.get(i)?;
                i = match t.mate {
                    Some(m) if m as usize > i => m as usize + 1,
                    // The end of what we are in.
                    Some(_) => return None,
                    None => i + 1,
                };
            }
            None
        }
    };
    if let Some(i) = after
        && matches!(item, Item::Name | Item::Path | Item::Text)
    {
        caught.any = caught.any.or(Some((at, i)));
    }
    if let Some(end) = after.and_then(|i| go(rest, text, toks, (start, i), caught, steps)) {
        return Some(end);
    }
    *caught = had;
    if *maybe { go(rest, text, toks, (start, at), caught, steps) } else { None }
}

/// Something that gets a name.
#[derive(Clone, Debug, PartialEq)]
pub struct Def {
    /// Number in [`Outline::names`].
    pub name: u32,
    /// What the syntax file calls this: `function`.
    pub kind: Box<str>,
    /// The name itself, in bytes.
    pub at: Range<u32>,
    pub line: u32,
    /// All of it, with its body.
    pub whole: Range<u32>,
    /// Where it can be seen from within the file.
    pub seen: Range<u32>,
    /// The definition this one is in.
    pub parent: Option<u32>,
    /// Can be used by other files.
    pub public: bool,
}

/// A name in use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Use {
    pub name: u32,
    pub at: u32,
    pub line: u32,
    /// The definition it is in.
    pub within: Option<u32>,
    /// It comes after a dot or `::`, so it is part of something.
    pub member: bool,
}

/// Something that comes from elsewhere.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    /// Number in [`crate::syntax::Syntax::links`].
    pub rule: u16,
    /// What it says, without quotes, and where that is.
    pub text: Box<str>,
    pub at: Range<u32>,
    pub line: u32,
    /// In characters.
    pub col: u32,
    /// What it is quoted with.
    pub quote: Option<char>,
}

/// The names in one file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outline {
    pub names: Vec<Box<str>>,
    pub defs: Vec<Def>,
    pub uses: Vec<Use>,
    /// In order, with one for each place.
    pub links: Vec<Link>,
}

impl Outline {
    pub fn name(&self, d: &Def) -> &str {
        &self.names[d.name as usize]
    }

    /// The link at a place.
    pub fn link_at(&self, at: u32) -> Option<&Link> {
        self.links.iter().find(|l| (l.at.start..=l.at.end).contains(&at))
    }

    /// The innermost definition around a place.
    pub fn within(&self, at: u32) -> Option<u32> {
        let all = self.defs.iter().enumerate().filter(|(_, d)| d.whole.contains(&at));
        all.min_by_key(|(_, d)| d.whole.len()).map(|(i, _)| i as u32)
    }

    /// The name at a place, whether it is defined or used there.
    pub fn name_at(&self, at: u32) -> Option<u32> {
        let near = |start: u32, name: u32| {
            (start..=start + self.names[name as usize].len() as u32).contains(&at)
        };
        let def = self.defs.iter().find(|d| near(d.at.start, d.name)).map(|d| d.name);
        def.or_else(|| self.uses.iter().find(|u| near(u.at, u.name)).map(|u| u.name))
    }

    /// What a name means at a place in this file: the closest one that can be seen
    /// from there. A `member` comes after a dot or `::`, and is never something local.
    pub fn resolve(&self, name: &str, at: u32, member: bool) -> Option<u32> {
        let fits = |d: &Def| {
            self.name(d) == name
                && if member { &*d.kind != "variable" } else { d.seen.contains(&at) }
        };
        let all = self.defs.iter().enumerate().filter(|(_, d)| fits(d));
        // Of two in the same block, the last one before the place.
        all.min_by_key(|(_, d)| {
            let says_little = &*d.kind == "declaration";
            (d.seen.len(), says_little, d.at.start > at, at.abs_diff(d.at.start))
        })
        .map(|(i, _)| i as u32)
    }

    /// Whether others can have a use for it: not a variable in some function.
    pub fn shared(&self, d: &Def) -> bool {
        let mut up = d.parent;
        while let Some(p) = up.map(|p| &self.defs[p as usize]) {
            if &*p.kind == "function" {
                return false;
            }
            up = p.parent;
        }
        &*d.kind != "variable" || d.seen.start == 0
    }
}

/// Finds the names in a file.
pub fn outline(h: &Highlighter, text: &str) -> Outline {
    let toks = cut(h, text);
    let s = h.syntax();
    let end = text.len() as u32;
    // For each token the bracket it is in.
    let mut around: Vec<Option<u32>> = Vec::with_capacity(toks.len());
    let mut open: Vec<u32> = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        let closes = t.mate.is_some_and(|m| (m as usize) < i);
        if closes {
            open.pop();
        }
        around.push(open.last().copied());
        if t.mate.is_some() && !closes {
            open.push(i as u32);
        }
    }
    let blocks = if s.indented { indents(text, &toks) } else { vec![] };

    let mut o = Outline::default();
    let mut ids: HashMap<&str, u32> = HashMap::new();
    let mut id = |o: &mut Outline, r: Range<usize>| -> u32 {
        *ids.entry(&text[r.clone()]).or_insert_with(|| {
            o.names.push(text[r].into());
            o.names.len() as u32 - 1
        })
    };
    // Which token is the name of what.
    let mut named: HashMap<usize, usize> = HashMap::new();
    // From where to where the part before the body goes.
    let mut heads: Vec<Range<u32>> = Vec::new();
    // Where the bodies are, and the kinds of those they are of.
    let mut bodies: Vec<(Range<u32>, usize)> = Vec::new();
    let small = |d: &&Define| !d.body_of.is_empty() || !d.head_of.is_empty();
    for pass in [false, true] {
        let defines: Vec<&Define> = s.defines.iter().filter(|d| small(d) == pass).collect();
        if defines.is_empty() {
            continue;
        }
        let mut cover = Cover::new(&o, &heads);
        for i in 0..toks.len() {
            for d in &defines {
                let Some((after, name)) = d.shape.find(text, &toks, i) else { continue };
                let known = named.get(&name).copied();
                // `int x;` looks like a variable. In a struct it is more than that.
                if known.is_some_and(|k| !pass || &*o.defs[k].kind != "variable") {
                    continue;
                }
                let at = toks[name].at;
                let level = match (s.indented, around[name]) {
                    // Brackets in Python are for one line of thought.
                    (true, None) => blocks[name].clone(),
                    (_, Some(b)) => {
                        let b = &toks[b as usize];
                        b.at..toks[b.mate.expect("it has one") as usize].at
                    }
                    (_, None) => 0..end + 1,
                };
                if pass {
                    let Some(p) = cover.innermost(at, known) else { continue };
                    let kind = &*o.defs[p].kind;
                    let is = |l: &[String]| l.iter().any(|k| k == kind);
                    let in_head = heads[p].contains(&at);
                    // Directly in the brackets, not in others in there.
                    let direct = match in_head {
                        true => around[name].is_some_and(|b| {
                            let b = &toks[b as usize];
                            heads[p].contains(&b.at)
                                && around_of(&around, &toks, b.at)
                                    == around_of(&around, &toks, o.defs[p].at.start)
                        }),
                        false => bodies.iter().any(|(b, q)| *q == p && b.start == level.start),
                    };
                    if !direct || !is(if in_head { &d.head_of } else { &d.body_of }) {
                        continue;
                    }
                    if let Some(k) = known {
                        o.defs[k].kind = d.kind.as_str().into();
                        continue;
                    }
                } else if heads.last().is_some_and(|h| h.contains(&at)) {
                    // `Point(int a) : x(a) {}` does not define `x`.
                    continue;
                }
                let (from, to) = (toks[i].at, toks[after - 1].range().end as u32);
                let body = match (d.body, s.indented) {
                    (false, _) => None,
                    (_, true) => below(&toks, &blocks, i, after),
                    (_, false) => body(text, &toks, after),
                };
                let public = d.public_if.is_empty()
                    || toks[i..name]
                        .iter()
                        .any(|t| d.public_if.iter().any(|p| *p == text[t.range()]));
                named.insert(name, o.defs.len());
                heads.push(from..body.as_ref().map_or(to, |b| b.start));
                if let Some(b) = &body {
                    bodies.push((b.clone(), o.defs.len()));
                }
                let word = toks[name].word(text);
                let n = id(&mut o, word.clone());
                o.defs.push(Def {
                    name: n,
                    kind: d.kind.as_str().into(),
                    at: word.start as u32..word.end as u32,
                    line: toks[name].line,
                    whole: from..body.map_or(to, |b| b.end),
                    seen: level,
                    parent: None,
                    public,
                });
            }
        }
    }
    o.links = links(s, text, &toks);
    // Innermost ones, by going along with a stack.
    let mut order: Vec<u32> = (0..o.defs.len() as u32).collect();
    let whole = |o: &Outline, i: u32| o.defs[i as usize].whole.clone();
    order.sort_by_key(|i| (whole(&o, *i).start, std::cmp::Reverse(whole(&o, *i).end)));
    let mut stack: Vec<u32> = Vec::new();
    for i in &order {
        let at = o.defs[*i as usize].at.start;
        stack.retain(|p| whole(&o, *p).end > at);
        let parent = stack.last().copied();
        o.defs[*i as usize].parent = parent;
        if let Some(p) = parent
            && heads[p as usize].contains(&at)
        {
            // A parameter. Those are for the body too.
            o.defs[*i as usize].seen = whole(&o, p);
        }
        stack.push(*i);
    }
    let mut next = order.into_iter().peekable();
    stack.clear();
    for (i, t) in toks.iter().enumerate() {
        while let Some(d) = next.next_if(|d| o.defs[*d as usize].whole.start <= t.at) {
            stack.push(d);
        }
        stack.retain(|p| o.defs[*p as usize].whole.end > t.at);
        if !t.name || named.contains_key(&i) {
            continue;
        }
        let back = |n: usize| i.checked_sub(n).map_or("", |p| &text[toks[p].range()]);
        let two = (back(2), back(1));
        let name = id(&mut o, t.word(text));
        o.uses.push(Use {
            name,
            at: t.at,
            line: t.line,
            within: stack.last().copied(),
            member: two.1 == "." || two == ("-", ">") || two == (":", ":"),
        });
    }
    o
}

fn links(s: &Syntax, text: &str, toks: &[Tok]) -> Vec<Link> {
    let mut out: Vec<Link> = Vec::new();
    if s.links.is_empty() {
        return out;
    }
    // In the middle of a path is where it goes on, not where it starts. That can be
    // in brackets too: `use a::{b::c, d::e}`.
    let mut until = 0;
    let inside = |i: usize| {
        let after = (i > 1 && is(text, toks, i - 2, "::") == Some(i))
            || (i > 0 && text[toks[i - 1].range()] == *".");
        if let Some(m) = toks[i].mate.filter(|_| after) {
            until = until.max(m as usize);
        }
        after || i < until
    };
    // Names that are brought in from inside something else.
    let brought: HashSet<&str> = (0..toks.len())
        .map(inside)
        .zip(toks)
        .filter(|x| x.0)
        .map(|(_, t)| &text[t.range()])
        .collect();
    let found = |shape: &Shape| {
        (0..toks.len())
            .any(|i| go(&shape.0, text, toks, (i, i), &mut Caught::default(), &mut 200).is_some())
    };
    let unsure: Vec<bool> = s.links.iter().map(|l| l.unless.iter().any(found)).collect();
    // The first token that is not part of an earlier link.
    let mut free = 0;
    for i in 0..toks.len() {
        for (n, l) in s.links.iter().enumerate().filter(|(n, _)| !unsure[*n]) {
            let Some((from, to)) = l.shape.catch(text, toks, i) else { continue };
            // On its own, a name means whatever it was brought in as.
            if from < free || (from == i && brought.contains(&text[toks[i].range()])) {
                continue;
            }
            let mut at = toks[from].range().start..toks[to - 1].range().end;
            let mut quote = None;
            if toks[from].class == Class::String {
                (at, quote) = unquoted(text, at);
            }
            if at.is_empty() {
                continue;
            }
            free = to;
            let start = text[..at.start].rfind('\n').map_or(0, |i| i + 1);
            out.push(Link {
                rule: n as u16,
                text: text[at.clone()].into(),
                at: at.start as u32..at.end as u32,
                line: toks[from].line,
                col: text[start..at.start].chars().count() as u32,
                quote,
            });
            break;
        }
    }
    out
}

/// What is between the quotes, and what those are.
fn unquoted(text: &str, at: Range<usize>) -> (Range<usize>, Option<char>) {
    let s = &text[at.clone()];
    let Some(open) = s.find(['"', '\'', '`', '<']) else { return (at, None) };
    let quote = s[open..].chars().next();
    let close = if quote == Some('<') { Some('>') } else { quote };
    let from = open + 1;
    let to = close.and_then(|c| s[from..].find(c)).map_or(s.len(), |i| from + i);
    (at.start + from..at.start + to, quote)
}

/// Which definition a place is in, asked from front to back.
struct Cover {
    all: Vec<(Range<u32>, usize)>,
    next: usize,
    open: Vec<usize>,
}

impl Cover {
    fn new(o: &Outline, heads: &[Range<u32>]) -> Cover {
        let whole = |(i, d): (usize, &Def)| (heads[i].start..d.whole.end, i);
        let mut all: Vec<_> = o.defs.iter().enumerate().map(whole).collect();
        all.sort_by_key(|(r, _)| (r.start, std::cmp::Reverse(r.end)));
        Cover { all, next: 0, open: vec![] }
    }

    fn innermost(&mut self, at: u32, but: Option<usize>) -> Option<usize> {
        while self.all.get(self.next).is_some_and(|(r, _)| r.start <= at) {
            self.open.push(self.next);
            self.next += 1;
        }
        // One further on may have been asked about already.
        self.open.retain(|n| self.all[*n].0.end > at);
        let hit = self.open.iter().rev().map(|n| &self.all[*n]);
        hit.into_iter().find(|(r, i)| r.start <= at && Some(*i) != but).map(|(_, i)| *i)
    }
}

fn around_of(around: &[Option<u32>], toks: &[Tok], at: u32) -> Option<u32> {
    around[toks.partition_point(|t| t.at < at)]
}

/// The brackets after a definition, when they belong to it.
fn body(text: &str, toks: &[Tok], after: usize) -> Option<Range<u32>> {
    // The shape can go up to the bracket.
    let mut i = after.saturating_sub(1);
    if text[toks[i].range()] != *"{" {
        i = after;
    }
    for _ in 0..200 {
        let t = toks.get(i)?;
        let mate = t.mate.map(|m| m as usize);
        match &text[t.range()] {
            "{" => return mate.map(|m| t.at..toks[m].range().end as u32),
            ";" => return None,
            _ => {}
        }
        i = match mate {
            Some(m) if m > i => m + 1,
            Some(_) => return None,
            None => i + 1,
        };
    }
    None
}

/// For each token, the lines around it that are at least as far in.
fn indents(text: &str, toks: &[Tok]) -> Vec<Range<u32>> {
    let mut out = vec![0..text.len() as u32 + 1; toks.len()];
    let column = |t: &Tok| {
        let start = text[..t.at as usize].rfind('\n').map_or(0, |i| i + 1);
        t.at as usize - start
    };
    // Indentation, the first token, and the tokens directly in it.
    let mut open: Vec<(usize, u32, Vec<usize>)> = vec![(0, 0, vec![])];
    let mut depth = 0i32;
    let mut close = |b: (usize, u32, Vec<usize>), end: u32| {
        b.2.into_iter().for_each(|i| out[i] = b.1..end);
    };
    for (i, t) in toks.iter().enumerate() {
        // Lines in brackets are part of the line before.
        if t.first && depth == 0 {
            let n = column(t);
            while open.len() > 1 && open.last().is_some_and(|b| b.0 > n) {
                close(open.pop().expect("there are two"), t.at);
            }
            if open.last().is_some_and(|b| b.0 < n) {
                open.push((n, t.at, vec![]));
            }
        }
        match t.mate {
            Some(m) if m as usize > i => depth += 1,
            Some(_) => depth -= 1,
            None => {}
        }
        open.last_mut().expect("the first one stays").2.push(i);
    }
    open.into_iter().for_each(|b| close(b, text.len() as u32 + 1));
    out
}

/// The lines below a definition that are further in.
fn below(toks: &[Tok], blocks: &[Range<u32>], i: usize, after: usize) -> Option<Range<u32>> {
    let next = (after..toks.len()).find(|n| toks[*n].first && blocks[*n].start != blocks[i].start);
    let next = next.filter(|n| {
        // Directly below, not after other lines like this one.
        let same = |k: &usize| toks[*k].first && blocks[*k].start == blocks[i].start;
        !(after..*n).any(|k| same(&k)) && blocks[*n].start > blocks[i].start
    })?;
    // Not the space in front of what comes after.
    let end = blocks[next].end;
    let last = toks.partition_point(|t| t.at < end);
    Some(toks[next].at..toks[last - 1].range().end as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::Syntax;
    use std::sync::Arc;

    fn defs(syntax: &str, code: &str) -> Vec<String> {
        let (s, w) = Syntax::parse(syntax).unwrap();
        assert!(w.is_empty(), "{w:?}");
        let o = outline(&Highlighter::new(&Arc::new(s)), code);
        let up = |d: &Def| d.parent.map_or("", |p| o.name(&o.defs[p as usize])).to_string();
        let mut all: Vec<&Def> = o.defs.iter().collect();
        all.sort_by_key(|d| d.at.start);
        all.iter().map(|d| format!("{} {}<{}", d.kind, o.name(d), up(d))).collect()
    }

    const BRACES: &str = r#"
syntax(version = 1)
words(kind = "keyword", list = ["fn", "let", "enum", "pub"])
token(kind = "comment", match = r"//.*")
define(kind = "function", match = "pub? fn <name>", public_if = "pub")
define(kind = "variable", match = "let <name>")
define(kind = "enum", match = "enum <name>")
define(kind = "variant", match = "<name>", body_of = "enum")
define(kind = "variable", match = "((|,) <name> :", head_of = "function")
"#;

    #[test]
    fn definitions_nest() {
        let code = "enum Color { Red(Inner), Blue }\n\
                    pub fn paint(a: Color, b: fn(c: X)) { // {\n let x = a; fn inner() {} }\n\
                    fn next() { paint(x: 1) }";
        assert_eq!(
            defs(BRACES, code),
            [
                "enum Color<",
                "variant Red<Color",
                "variant Blue<Color",
                "function paint<",
                "variable a<paint",
                "variable b<paint",
                "variable x<paint",
                "function inner<paint",
                "function next<",
            ]
        );
    }

    #[test]
    fn names_mean_the_closest_one() {
        let (s, _) = Syntax::parse(BRACES).unwrap();
        let code = "fn a() { let x = 1; { let x = 2; x } x }\nfn x() {}\nfn b() { x }";
        let o = outline(&Highlighter::new(&Arc::new(s)), code);
        let means = |at: usize| {
            let d = o.resolve("x", at as u32, false).unwrap();
            o.defs[d as usize].at.start as usize
        };
        let lets: Vec<usize> = code.match_indices("let x").map(|(i, _)| i + 4).collect();
        assert_eq!(means(code.find("x }").unwrap()), lets[1]);
        assert_eq!(means(code.find("x }\nfn").unwrap()), lets[0]);
        assert_eq!(means(code.rfind('x').unwrap()), code.find("fn x").unwrap() + 3);
        assert_eq!(o.within(code.rfind('x').unwrap() as u32), o.resolve("b", 0, false));
    }

    #[test]
    fn indentation_makes_blocks() {
        let syntax = r##"
syntax(version = 1, blocks = "indent")
words(kind = "keyword", list = ["def", "class"])
define(kind = "class", match = "class <name>")
define(kind = "function", match = "def <name>")
define(kind = "variable", match = "^ <name> =")
define(kind = "variable", match = "((|,) <name>", head_of = "function")
"##;
        let code = "class A:\n    b = f(\n1)\n\n    def c(self, d=2):\n        e = d\n\nx = 1\ndef g(): pass\n";
        assert_eq!(
            defs(syntax, code),
            [
                "class A<",
                "variable b<A",
                "function c<A",
                "variable self<c",
                "variable d<c",
                "variable e<c",
                "variable x<",
                "function g<",
            ]
        );
    }

    #[test]
    fn unfinished_code_is_fine() {
        for code in ["fn", "fn a(", "fn a) {", "}}}", "enum A { ((", "fn a() { let", "fn a(b: {"] {
            defs(BRACES, code);
        }
    }
}

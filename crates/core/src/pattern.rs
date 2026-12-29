//! The patterns in syntax files: a small sort of regular expression.
//!
//! Syntax files come from strangers, so no pattern may keep the editor busy. All
//! patterns that can match at a place are one automaton. It reads each byte once
//! and does not go back, and [`Fuel`] limits what it may cost to build. There is no
//! look-behind and no `\1`; those are what makes others slow.

use std::collections::HashMap;

/// Room for one automaton. Past this a pattern is refused.
const MOST_STEPS: usize = 6000;
/// Built as they are needed, and forgotten when there are more.
const MOST_STATES: usize = 1500;

#[derive(Clone, Debug)]
enum Node {
    /// ASCII characters, and whether the others match as well.
    Class(u128, bool),
    Char(char),
    Seq(Vec<Node>),
    Any(Vec<Node>),
    Repeat(Box<Node>, u32, Option<u32>),
    Named(String, Box<Node>),
}

/// One pattern, understood but not yet of use.
#[derive(Clone, Debug)]
pub struct Pattern {
    node: Node,
    /// Starts with `^`: only at the start of a line.
    pub first: bool,
    /// Ends with `$`: only at the end of a line.
    pub last: bool,
}

fn set(chars: impl IntoIterator<Item = u8>) -> u128 {
    chars.into_iter().fold(0, |s, c| s | 1 << c)
}

fn digits() -> u128 {
    set(b'0'..=b'9')
}

fn word() -> u128 {
    digits() | set(b'a'..=b'z') | set(b'A'..=b'Z') | 1 << b'_'
}

fn space() -> u128 {
    set([b' ', b'\t', b'\r', b'\n', 0x0b, 0x0c])
}

/// Text that stands for itself.
pub fn quote(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
    depth: usize,
}

type Res<T> = Result<T, String>;

impl Reader<'_> {
    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    fn eat(&mut self, what: &str) -> bool {
        let hit = self.text[self.at..].starts_with(what);
        if hit {
            self.at += what.len();
        }
        hit
    }

    fn any(&mut self) -> Res<Node> {
        self.depth += 1;
        if self.depth > 50 {
            return Err("there are too many groups in groups".into());
        }
        let mut all = vec![self.seq()?];
        while self.eat("|") {
            all.push(self.seq()?);
        }
        self.depth -= 1;
        Ok(if all.len() == 1 { all.remove(0) } else { Node::Any(all) })
    }

    fn seq(&mut self) -> Res<Node> {
        let mut out = Vec::new();
        while let Some(c) = self.peek().filter(|c| !matches!(c, '|' | ')')) {
            if matches!(c, '*' | '+' | '?' | '{') {
                return Err(format!("nothing in front of the `{c}` to repeat"));
            }
            let mut one = self.one()?;
            loop {
                let (min, max) = match self.peek() {
                    Some('*') => (0, None),
                    Some('+') => (1, None),
                    Some('?') => (0, Some(1)),
                    Some('{') => {
                        let end = self.text[self.at..].find('}').ok_or("a `{` without a `}`")?;
                        let inner = &self.text[self.at + 1..self.at + end];
                        let n = |s: &str| {
                            s.trim().parse::<u32>().map_err(|_| {
                                format!(
                                    "`{{{inner}}}` is not a count. For the character, write `\\{{`"
                                )
                            })
                        };
                        let r = match inner.split_once(',') {
                            None => (n(inner)?, Some(n(inner)?)),
                            Some((a, "")) => (n(a)?, None),
                            Some((a, b)) => (n(a)?, Some(n(b)?)),
                        };
                        if r.1.is_some_and(|m| m < r.0 || m > 1000) || r.0 > 1000 {
                            return Err(format!(
                                "`{{{inner}}}` is too much, or the wrong way round"
                            ));
                        }
                        self.at += end;
                        r
                    }
                    _ => break,
                };
                self.next();
                one = Node::Repeat(Box::new(one), min, max);
            }
            out.push(one);
        }
        Ok(if out.len() == 1 { out.remove(0) } else { Node::Seq(out) })
    }

    fn one(&mut self) -> Res<Node> {
        match self.next().unwrap_or_default() {
            '.' => Ok(Node::Class(!(1 << b'\n'), true)),
            '[' => self.class(),
            '(' => {
                let name = if self.eat("?<") {
                    if self.peek().is_some_and(|c| matches!(c, '=' | '!')) {
                        return Err("looking back with `(?<=` is not possible here".into());
                    }
                    let end = self.text[self.at..].find('>').ok_or("a `(?<` without a `>`")?;
                    let name = self.text[self.at..self.at + end].to_string();
                    self.at += end + 1;
                    Some(name)
                } else if self.eat("?:") {
                    None
                } else if self.eat("?") {
                    return Err("after `(?` only `:` and `<name>` are possible. \
                                For looking ahead there is `followed_by`"
                        .into());
                } else {
                    None
                };
                let node = self.any()?;
                if !self.eat(")") {
                    return Err("a `(` without a `)`".into());
                }
                Ok(match name {
                    Some(n) => Node::Named(n, Box::new(node)),
                    None => node,
                })
            }
            '^' => Err("`^` can only be at the very start. For the character, write `\\^`".into()),
            '$' => Err("`$` can only be at the very end. For the character, write `\\$`".into()),
            '\\' => match self.escape()? {
                Ok((ascii, others)) => Ok(Node::Class(ascii, others)),
                Err(c) => Ok(Node::Char(c)),
            },
            c => Ok(Node::Char(c)),
        }
    }

    /// A set of characters, or one.
    #[allow(clippy::type_complexity)]
    fn escape(&mut self) -> Res<Result<(u128, bool), char>> {
        let c = self.next().ok_or("a `\\` with nothing behind it")?;
        Ok(match c {
            'w' => Ok((word(), true)),
            'W' => Ok((!word(), false)),
            'd' => Ok((digits(), false)),
            'D' => Ok((!digits(), true)),
            's' => Ok((space(), false)),
            'S' => Ok((!space(), true)),
            't' => Err('\t'),
            'n' => Err('\n'),
            'r' => Err('\r'),
            'b' => {
                return Err("`\\b` is not needed: the longest match wins, so `in` \
                            does not match in `int`"
                    .into());
            }
            c if c.is_ascii_alphanumeric() => return Err(format!("`\\{c}` means nothing here")),
            c => Err(c),
        })
    }

    fn class(&mut self) -> Res<Node> {
        let not = self.eat("^");
        let (mut ascii, mut others, mut chars) = (0u128, false, Vec::new());
        let mut first = true;
        loop {
            let c = self.next().ok_or("a `[` without a `]`")?;
            let low = match c {
                ']' if !first => break,
                '\\' => match self.escape()? {
                    Ok((a, o)) => {
                        (ascii, others) = (ascii | a, others | o);
                        first = false;
                        continue;
                    }
                    Err(c) => c,
                },
                c => c,
            };
            first = false;
            let mut high = low;
            let rest = &self.text[self.at..];
            if rest.starts_with('-') && !rest.starts_with("-]") {
                self.next();
                high = match self.next().ok_or("a `[` without a `]`")? {
                    '\\' => self.escape()?.err().ok_or("a range cannot end in a set")?,
                    c => c,
                };
            }
            match (u8::try_from(low), u8::try_from(high)) {
                _ if high < low => return Err(format!("`{low}-{high}` is the wrong way round")),
                (Ok(a), Ok(b)) if b < 128 => ascii |= set(a..=b),
                _ if low == high => chars.push(Node::Char(low)),
                // Fine distinctions there are of no use for code.
                _ => {
                    others = true;
                    if (low as u32) < 128 {
                        ascii |= set(low as u8..=127);
                    }
                }
            }
        }
        if not {
            if !chars.is_empty() {
                return Err("`[^…]` can only leave out letters without accents and signs".into());
            }
            return Ok(Node::Class(!ascii, !others));
        }
        if chars.is_empty() {
            return Ok(Node::Class(ascii, others));
        }
        chars.push(Node::Class(ascii, others));
        Ok(Node::Any(chars))
    }
}

impl Pattern {
    pub fn new(text: &str) -> Res<Pattern> {
        let (first, rest) = text.strip_prefix('^').map_or((false, text), |r| (true, r));
        let slashes = |s: &str| s.len() - s.trim_end_matches('\\').len();
        let (last, rest) = match rest.strip_suffix('$') {
            Some(r) if slashes(r) % 2 == 0 => (true, r),
            _ => (false, rest),
        };
        let mut r = Reader { text: rest, at: 0, depth: 0 };
        let node = r.any()?;
        if r.peek().is_some() {
            return Err("a `)` without a `(`".into());
        }
        Ok(Pattern { node, first, last })
    }

    pub fn has(&self, name: &str) -> bool {
        fn go(n: &Node, name: &str) -> bool {
            match n {
                Node::Named(k, n) => k == name || go(n, name),
                Node::Seq(all) | Node::Any(all) => all.iter().any(|n| go(n, name)),
                Node::Repeat(n, ..) => go(n, name),
                _ => false,
            }
        }
        go(&self.node, name)
    }

    /// The parts with a name, in something this pattern matches from start to end.
    pub fn parts(&self, text: &str, ignore_case: bool) -> Vec<(String, String)> {
        let mut p = Program { steps: vec![], names: vec![], ignore_case };
        if p.add(&self.node).is_err() {
            return vec![];
        }
        p.steps.push(Step::Done(0));
        p.parts(text)
    }
}

#[derive(Clone, Debug)]
enum Step {
    Ascii(u128),
    Bytes(u8, u8),
    /// Either of these. The first one is liked better.
    Split(usize, usize),
    Jump(usize),
    Mark(usize),
    Done(u16),
}

struct Program {
    steps: Vec<Step>,
    names: Vec<String>,
    ignore_case: bool,
}

impl Program {
    fn push(&mut self, s: Step) -> Res<usize> {
        if self.steps.len() >= MOST_STEPS {
            return Err("this is too large. Counts like `{100}` add up".into());
        }
        self.steps.push(s);
        Ok(self.steps.len() - 1)
    }

    fn add(&mut self, n: &Node) -> Res<()> {
        match n {
            Node::Class(ascii, others) => {
                if !others {
                    self.push(Step::Ascii(*ascii))?;
                    return Ok(());
                }
                // Or any other character, however many bytes that has.
                let split = self.push(Step::Jump(0))?;
                self.push(Step::Ascii(*ascii))?;
                let mut ends = vec![self.push(Step::Jump(0))?];
                self.steps[split] = Step::Split(split + 1, self.steps.len());
                for (i, (low, high, more)) in
                    [(0xc2, 0xdf, 1), (0xe0, 0xef, 2), (0xf0, 0xf4, 3)].into_iter().enumerate()
                {
                    let split = (i < 2).then(|| self.push(Step::Jump(0))).transpose()?;
                    self.push(Step::Bytes(low, high))?;
                    for _ in 0..more {
                        self.push(Step::Bytes(0x80, 0xbf))?;
                    }
                    if let Some(s) = split {
                        ends.push(self.push(Step::Jump(0))?);
                        self.steps[s] = Step::Split(s + 1, self.steps.len());
                    }
                }
                let end = self.steps.len();
                ends.into_iter().for_each(|e| self.steps[e] = Step::Jump(end));
            }
            Node::Char(c) if self.ignore_case && c.is_ascii_alphabetic() => {
                let both = [c.to_ascii_lowercase() as u8, c.to_ascii_uppercase() as u8];
                self.push(Step::Ascii(set(both)))?;
            }
            Node::Char(c) => {
                for b in c.encode_utf8(&mut [0; 4]).bytes() {
                    self.push(Step::Bytes(b, b))?;
                }
            }
            Node::Seq(all) => all.iter().try_for_each(|n| self.add(n))?,
            Node::Any(all) => {
                let mut ends = Vec::new();
                for (i, n) in all.iter().enumerate() {
                    let split =
                        (i + 1 < all.len()).then(|| self.push(Step::Jump(0))).transpose()?;
                    self.add(n)?;
                    if let Some(s) = split {
                        ends.push(self.push(Step::Jump(0))?);
                        self.steps[s] = Step::Split(s + 1, self.steps.len());
                    }
                }
                let end = self.steps.len();
                ends.into_iter().for_each(|e| self.steps[e] = Step::Jump(end));
            }
            Node::Repeat(n, min, max) => {
                for _ in 0..*min {
                    self.add(n)?;
                }
                match max {
                    None => {
                        let split = self.push(Step::Jump(0))?;
                        self.add(n)?;
                        self.push(Step::Jump(split))?;
                        self.steps[split] = Step::Split(split + 1, self.steps.len());
                    }
                    Some(max) => {
                        let mut splits = Vec::new();
                        for _ in *min..*max {
                            splits.push(self.push(Step::Jump(0))?);
                            self.add(n)?;
                        }
                        let end = self.steps.len();
                        splits.into_iter().for_each(|s| self.steps[s] = Step::Split(s + 1, end));
                    }
                }
            }
            Node::Named(name, n) => {
                let i = self.names.len();
                self.names.push(name.clone());
                self.push(Step::Mark(i * 2))?;
                self.add(n)?;
                self.push(Step::Mark(i * 2 + 1))?;
            }
        }
        Ok(())
    }

    /// Follows everything that needs no byte. `out` gets the steps that do.
    fn reach(&self, from: usize, seen: &mut [bool], out: &mut Vec<u32>) {
        let mut todo = vec![from];
        while let Some(i) = todo.pop() {
            if std::mem::replace(&mut seen[i], true) {
                continue;
            }
            match self.steps[i] {
                Step::Split(a, b) => todo.extend([b, a]),
                Step::Jump(a) => todo.push(a),
                Step::Mark(_) => todo.push(i + 1),
                _ => out.push(i as u32),
            }
        }
    }

    fn parts(&self, text: &str) -> Vec<(String, String)> {
        type Marks = Vec<usize>;
        // In order of preference, each with where its names began and ended.
        let follow = |from: usize, at: usize, marks: Marks, seen: &mut [bool], out: &mut Vec<_>| {
            let mut todo = vec![(from, marks)];
            while let Some((i, mut marks)) = todo.pop() {
                if std::mem::replace(&mut seen[i], true) {
                    continue;
                }
                match self.steps[i] {
                    Step::Split(a, b) => todo.extend([(b, marks.clone()), (a, marks)]),
                    Step::Jump(a) => todo.push((a, marks)),
                    Step::Mark(m) => {
                        marks[m] = at;
                        todo.push((i + 1, marks));
                    }
                    _ => out.push((i, marks)),
                }
            }
        };
        let mut now: Vec<(usize, Marks)> = vec![];
        let none = vec![0; self.names.len() * 2];
        follow(0, 0, none, &mut vec![false; self.steps.len()], &mut now);
        for (at, b) in text.bytes().enumerate() {
            let mut next = vec![];
            let mut seen = vec![false; self.steps.len()];
            for (i, marks) in now {
                if takes(&self.steps[i], b) {
                    follow(i + 1, at + 1, marks, &mut seen, &mut next);
                }
            }
            now = next;
        }
        let done = now.into_iter().find(|(i, _)| matches!(self.steps[*i], Step::Done(_)));
        let marks = done.map(|d| d.1).unwrap_or_default();
        let part = |m: &[usize]| text.get(m[0]..m[1]).unwrap_or_default().to_string();
        self.names.iter().cloned().zip(marks.chunks(2).map(part)).collect()
    }
}

fn takes(s: &Step, b: u8) -> bool {
    match s {
        Step::Ascii(set) => b < 128 && set >> b & 1 == 1,
        Step::Bytes(low, high) => (*low..=*high).contains(&b),
        _ => false,
    }
}

/// How much work may still be done. One is about one byte read.
pub struct Fuel(pub u32);

impl Fuel {
    fn burn(&mut self, n: usize) -> bool {
        let n = u32::try_from(n).unwrap_or(u32::MAX);
        let enough = self.0 >= n;
        self.0 = self.0.saturating_sub(n);
        enough
    }
}

const DEAD: u32 = 0;
const UNKNOWN: u32 = u32::MAX;

/// Many patterns at once.
pub struct Matcher {
    program: Program,
    /// Where each pattern starts, and whether that is only at the start of a line.
    begins: Vec<(usize, bool)>,
    /// Which patterns only match under some condition.
    maybe: Vec<bool>,
    /// Bytes that no pattern tells apart have the same number.
    class: [u8; 256],
    classes: usize,
    /// For each state and class, the next state.
    next: Vec<u32>,
    sets: Vec<Box<[u32]>>,
    /// The patterns that are done in a state, by number.
    done: Vec<Box<[u16]>>,
    /// Whether one of those needs nothing else.
    sure: Vec<bool>,
    ids: HashMap<Box<[u32]>, u32>,
    /// The first state in the middle of a line, and at its start.
    start: [u32; 2],
    hits: Vec<(usize, u32)>,
}

impl Matcher {
    /// `maybe` says that a pattern can still be turned down after it matched.
    pub fn new(all: &[(&Pattern, bool)], ignore_case: bool) -> Res<Matcher> {
        let mut program = Program { steps: vec![], names: vec![], ignore_case };
        let mut begins = Vec::new();
        for (i, (p, _)) in all.iter().enumerate() {
            begins.push((program.steps.len(), p.first));
            program.add(&p.node)?;
            program.push(Step::Done(i as u16))?;
        }
        let mut class = [0u8; 256];
        let mut classes = 1;
        let mut done = std::collections::HashSet::new();
        for s in &program.steps {
            let key = match s {
                Step::Ascii(set) => (*set, 0, 0),
                Step::Bytes(a, b) => (0, *a, *b),
                _ => continue,
            };
            if !done.insert(key) {
                continue;
            }
            // Splits every class in those it takes and those it does not.
            let mut new: HashMap<(u8, bool), u8> = HashMap::new();
            for b in 0..=255u8 {
                let n = new.len() as u8;
                class[b as usize] = *new.entry((class[b as usize], takes(s, b))).or_insert(n);
            }
            classes = new.len();
        }
        let mut m = Matcher {
            program,
            begins,
            maybe: all.iter().map(|(p, maybe)| *maybe || p.last).collect(),
            class,
            classes,
            next: vec![],
            sets: vec![],
            done: vec![],
            sure: vec![],
            ids: HashMap::new(),
            start: [0; 2],
            hits: vec![],
        };
        m.reset();
        if let Some(i) = m.start.iter().find_map(|s| m.done[*s as usize].first()) {
            return Err(format!("{i}"));
        }
        Ok(m)
    }

    fn reset(&mut self) {
        self.next.clear();
        self.sets.clear();
        self.done.clear();
        self.sure.clear();
        self.ids.clear();
        self.state(vec![]);
        for first in [false, true] {
            let mut seen = vec![false; self.program.steps.len()];
            let mut set = vec![];
            for (at, only_first) in &self.begins {
                if first || !only_first {
                    self.program.reach(*at, &mut seen, &mut set);
                }
            }
            self.start[usize::from(first)] = self.state(set);
        }
    }

    fn state(&mut self, mut set: Vec<u32>) -> u32 {
        set.sort_unstable();
        let set: Box<[u32]> = set.into();
        if let Some(i) = self.ids.get(&set) {
            return *i;
        }
        let done = set.iter().filter_map(|i| match self.program.steps[*i as usize] {
            Step::Done(n) => Some(n),
            _ => None,
        });
        let mut done: Vec<u16> = done.collect();
        done.sort_unstable();
        self.sure.push(done.iter().any(|i| !self.maybe[*i as usize]));
        self.done.push(done.into());
        let id = self.sets.len() as u32;
        // Nowhere to go from the empty one.
        let next = if set.is_empty() { DEAD } else { UNKNOWN };
        self.next.extend(std::iter::repeat_n(next, self.classes));
        self.ids.insert(set.clone(), id);
        self.sets.push(set);
        id
    }

    /// Nothing begins with this byte, as far as we know. Quick to ask.
    pub fn dull(&self, b: u8) -> bool {
        let slot = self.start[0] as usize * self.classes + self.class[b as usize] as usize;
        self.next[slot] == DEAD
    }

    /// Finds what is at `at`. `ok` is asked about patterns in order, the longest
    /// match first, until it takes one: with the number and where it ends.
    pub fn find<T>(
        &mut self,
        text: &[u8],
        at: usize,
        fuel: &mut Fuel,
        mut ok: impl FnMut(usize, usize) -> Option<T>,
    ) -> Option<T> {
        self.hits.clear();
        let mut state = self.start[usize::from(at == 0)];
        let mut i = at;
        let mut again = false;
        while let Some(b) = text.get(i) {
            let slot = state as usize * self.classes + self.class[*b as usize] as usize;
            let mut to = self.next[slot];
            if to == UNKNOWN {
                if !fuel.burn(self.sets[state as usize].len() * 4 + 20) {
                    return None;
                }
                if self.sets.len() >= MOST_STATES {
                    // Start over with an empty memory. Once: it should be enough.
                    if std::mem::replace(&mut again, true) {
                        fuel.0 = 0;
                        return None;
                    }
                    self.reset();
                    self.hits.clear();
                    (state, i) = (self.start[usize::from(at == 0)], at);
                    continue;
                }
                let mut seen = vec![false; self.program.steps.len()];
                let mut set = vec![];
                for s in self.sets[state as usize].iter() {
                    if takes(&self.program.steps[*s as usize], *b) {
                        self.program.reach(*s as usize + 1, &mut seen, &mut set);
                    }
                }
                to = self.state(set);
                self.next[slot] = to;
            }
            if to == DEAD {
                break;
            }
            (state, i) = (to, i + 1);
            if !self.done[state as usize].is_empty() {
                // One that is sure is better than anything shorter.
                if self.sure[state as usize] {
                    self.hits.clear();
                }
                self.hits.push((i, state));
            }
        }
        if !fuel.burn(i - at + 1) {
            return None;
        }
        for (end, state) in self.hits.iter().rev() {
            for n in self.done[*state as usize].iter() {
                if let Some(t) = ok(*n as usize, *end) {
                    return Some(t);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn longest(pattern: &str, text: &str) -> Option<usize> {
        let p = Pattern::new(pattern).unwrap();
        let mut m = Matcher::new(&[(&p, false)], false).unwrap();
        m.find(text.as_bytes(), 0, &mut Fuel(1 << 20), |_, end| Some(end))
    }

    #[test]
    fn patterns_match_what_they_say() {
        for (p, text, want) in [
            ("abc", "abcd", Some(3)),
            ("a|ab|b", "abc", Some(2)),
            ("[a-c]+", "abcd", Some(3)),
            (r"[^\]x]+", "ab]", Some(2)),
            ("[]a]+", "]a]b", Some(3)),
            ("[a-]+", "a-b", Some(2)),
            (r"\d+(\.\d+)?", "12.x", Some(2)),
            (r"\w+", "ærlig talt", Some(6)),
            (".", "€", Some(3)),
            ("[^a]", "𝄞", Some(4)),
            ("å|ø", "ø", Some(2)),
            ("[åø]+", "øå", Some(4)),
            ("[a-ø]+", "zø!", Some(3)),
            ("a{2,3}", "aaaa", Some(3)),
            ("a{2}", "a", None),
            ("(ab){2,}", "ababab", Some(6)),
            (r"\(\*", "(*", Some(2)),
            ("x?y", "y", Some(1)),
            (r"a\$", "a$", Some(2)),
        ] {
            assert_eq!(longest(p, text), want, "{p} on {text}");
        }
    }

    #[test]
    fn mistakes_are_explained() {
        for (p, why) in [
            ("[a-", "without a `]`"),
            ("(a", "without a `)`"),
            ("a)", "without a `(`"),
            ("*a", "nothing in front"),
            ("a{x}", "is not a count"),
            ("a{3,1}", "wrong way round"),
            ("(?=a)", "followed_by"),
            ("(?<!a)", "looking back"),
            (r"\ba", "not needed"),
            (r"\q", "means nothing"),
            ("a^b", "very start"),
            ("a\\", "nothing behind"),
        ] {
            let e = Pattern::new(p).unwrap_err();
            assert!(e.contains(why), "{p}: {e}");
        }
        let nothing = Pattern::new("a*").unwrap();
        assert!(Matcher::new(&[(&nothing, false)], false).is_err());
        let huge = Pattern::new("((a{500}){500}){500}").unwrap();
        assert!(Matcher::new(&[(&huge, false)], false).is_err());
    }

    #[test]
    fn parts_have_names() {
        let p = Pattern::new("r(?<n>#*)\"").unwrap();
        assert_eq!(p.parts("r##\"", false), [("n".into(), "##".into())]);
        assert_eq!(p.parts("r\"", false), [("n".into(), "".into())]);
        let p = Pattern::new("(?<a>x*)(?<b>xy)?").unwrap();
        assert_eq!(p.parts("xxxy", false)[1].1, "xy");
    }

    #[test]
    fn nasty_ones_end_too() {
        // These take others longer than anyone will wait.
        let text = "a".repeat(10_000);
        for p in ["(a*)*b", "(a|a)*b", "(a|b)*a(a|b){60}c", "(a+)+$"] {
            let p = Pattern::new(p).unwrap();
            let mut m = Matcher::new(&[(&p, true)], false).unwrap();
            let start = std::time::Instant::now();
            let mut fuel = Fuel(1 << 20);
            for at in 0..text.len() {
                m.find(text.as_bytes(), at, &mut fuel, |_, _| None::<()>);
            }
            assert!(start.elapsed().as_secs_f32() < 2.0, "{:?}", start.elapsed());
        }
    }
}

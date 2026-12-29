//! Cutting code in pieces and colouring them, by the rules of a syntax file.
//!
//! Works a line at a time. All that goes from one line to the next is a [`State`],
//! a number for the regions a line starts in. After an edit it is enough to go on
//! until a line starts in the state it had before.

use crate::pattern::{Fuel, Matcher, Pattern, quote};
use crate::syntax::{Region, Syntax, What, holes};
use crate::template::Templates;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
    Text,
    Keyword,
    Type,
    Constant,
    Function,
    Macro,
    Property,
    Parameter,
    String,
    Escape,
    Number,
    Comment,
    Punct,
    Preproc,
    Heading,
    Strong,
    Emphasis,
    Link,
    Code,
}

/// What a line starts inside of. Only means something to the highlighter it is from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct State(u32);

pub type Spans = Vec<(Range<usize>, Class)>;

/// Who decided on a token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    /// The rule with this number.
    Rule(u16),
    Words,
    /// The end of a region, or what is in it.
    Region(u16),
    Identifier,
    /// No rule at all.
    Nothing,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub range: Range<usize>,
    pub class: Class,
    pub by: By,
    /// Looks like a name, and is not one of the language's own words.
    pub name: bool,
    /// Of another language than the file.
    pub foreign: bool,
}

/// One region we are in.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Level {
    /// The patterns that count here.
    place: u32,
    region: Spot,
    /// The other language in here, and how far along that is.
    other: Option<(u16, State)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Spot {
    Rule(u16),
    /// Brackets in code that is in a region, so that `${ {}.x }` ends right.
    Bracket(u16),
}

#[derive(Clone, Copy)]
enum Then {
    End,
    Token(u16),
    Enter(u16),
    Inside(u16, Class),
    Name,
}

/// What can be at one place, and how to find out.
struct Place {
    all: Matcher,
    then: Vec<Then>,
    /// Patterns for what must come after, or must not, by number in `then`.
    after: Vec<(Option<Matcher>, Option<Matcher>, bool)>,
}

/// Regions in regions, at most.
const DEEPEST: usize = 40;
/// Lines that were too much, before we stop trying.
const PATIENCE: u32 = 30;

#[derive(Default)]
struct Memory {
    states: Vec<Arc<[Level]>>,
    ids: HashMap<Arc<[Level]>, u32>,
    places: Vec<Place>,
    /// By region and what is in the holes of its end.
    known: HashMap<(Option<Spot>, String), Option<u32>>,
    others: Vec<(String, Option<Highlighter>)>,
    tired: u32,
}

pub struct Highlighter {
    s: Arc<Syntax>,
    words: HashMap<String, Class>,
    templates: Option<Arc<Templates>>,
    depth: u8,
    memory: RefCell<Memory>,
}

impl Highlighter {
    pub fn new(s: &Arc<Syntax>) -> Highlighter {
        let fold = |w: &String| if s.ignore_case { w.to_lowercase() } else { w.clone() };
        // The first one counts, as with everything else.
        let words = s.words.iter().rev().map(|(w, c)| (fold(w), *c)).collect();
        let mut memory = Memory::default();
        let top: Arc<[Level]> = Arc::new([]);
        memory.states.push(top.clone());
        memory.ids.insert(top, 0);
        Highlighter { s: s.clone(), words, templates: None, depth: 0, memory: RefCell::new(memory) }
    }

    /// Lets it find other languages, for files with several of them.
    pub fn with(mut self, all: &Arc<Templates>) -> Highlighter {
        self.templates = Some(all.clone());
        self
    }

    pub fn syntax(&self) -> &Syntax {
        &self.s
    }

    /// The rules take too long on this text. There are no colours any more.
    pub fn gave_up(&self) -> bool {
        self.memory.borrow().tired > PATIENCE
    }

    /// Colours one line. Returns the state the next line starts in.
    pub fn line(&self, state: State, text: &str, out: &mut Spans) -> State {
        self.pieces(state, text, &mut |t| match out.last_mut() {
            Some((r, c)) if *c == t.class && r.end == t.range.start => r.end = t.range.end,
            _ => out.push((t.range, t.class)),
        })
    }

    /// The same in single tokens, for those who want to know more.
    pub fn tokens(&self, state: State, text: &str, out: &mut Vec<Token>) -> State {
        self.pieces(state, text, &mut |t| out.push(t))
    }

    fn pieces(&self, state: State, text: &str, out: &mut dyn FnMut(Token)) -> State {
        let mut m = self.memory.borrow_mut();
        if m.tired > PATIENCE {
            out(whole(0..text.len(), Class::Text));
            return State(0);
        }
        // Enough for any line that anyone means well with.
        let mut fuel = Fuel(300_000 + text.len() as u32 * 64);
        let mut levels: Vec<Level> =
            m.states.get(state.0 as usize).map(|l| l.to_vec()).unwrap_or_default();
        let mut later: Option<Level> = None;
        let mut i = 0;
        while i < text.len() {
            if fuel.0 == 0 {
                out(whole(i..text.len(), Class::Text));
                break;
            }
            i = self.step(&mut m, &mut levels, &mut later, text, i, &mut fuel, out);
        }
        if fuel.0 == 0 {
            m.tired += 1;
        }
        // One that ends here takes what is in it along.
        let ends = |l: &Level| match l.region {
            Spot::Rule(r) => {
                matches!(&self.s.rules[r as usize].what, What::Region(g) if g.ends_at_line)
            }
            Spot::Bracket(_) => false,
        };
        if let Some(n) = levels.iter().position(ends) {
            levels.truncate(n);
        }
        levels.extend(later);
        let levels: Arc<[Level]> = levels.into();
        if let Some(id) = m.ids.get(&levels) {
            return State(*id);
        }
        let id = m.states.len() as u32;
        m.states.push(levels.clone());
        m.ids.insert(levels, id);
        State(id)
    }

    /// One token. Returns where the next one starts.
    #[allow(clippy::too_many_arguments)]
    fn step(
        &self,
        m: &mut Memory,
        levels: &mut Vec<Level>,
        later: &mut Option<Level>,
        text: &str,
        i: usize,
        fuel: &mut Fuel,
        out: &mut dyn FnMut(Token),
    ) -> usize {
        let b = text.as_bytes();
        let (place, region) = match levels.last() {
            Some(l) => (Some(l.place), Some(l.region)),
            None => (self.place(m, None, ""), None),
        };
        let Some(place) = place else {
            out(whole(i..text.len(), Class::Text));
            return text.len();
        };
        if let Some((n, inner)) = levels.last().and_then(|l| l.other) {
            // The other language gets everything up to our end.
            let ends = |p: &mut Place, at: usize, fuel: &mut Fuel| {
                find(p, text, at, fuel).filter(|(t, _)| matches!(t, Then::End)).map(|(_, e)| e)
            };
            let p = &mut m.places[place as usize];
            let mut starts = text[i..].char_indices().map(|(o, _)| i + o);
            let end = starts.find_map(|at| ends(p, at, fuel).map(|e| (at, e)));
            let upto = end.map_or(text.len(), |(at, _)| at);
            if upto > i
                && let Some((_, Some(h))) = m.others.get(n as usize)
            {
                let next = h.pieces(inner, &text[i..upto], &mut |mut t| {
                    t.range = t.range.start + i..t.range.end + i;
                    t.foreign = true;
                    out(t);
                });
                levels.last_mut().expect("we are in one").other = Some((n, next));
            }
            let Some((at, end)) = end else { return text.len() };
            let l = levels.pop().expect("we are in one");
            out(self.edge(at..end, l.region));
            return end;
        }
        let in_code = match region {
            None => true,
            Some(Spot::Bracket(_)) => true,
            Some(Spot::Rule(r)) => {
                matches!(&self.s.rules[r as usize].what, What::Region(g) if g.code)
            }
        };
        let hit = find(&mut m.places[place as usize], text, i, fuel);
        let Some((then, end)) = hit else {
            if !in_code && let Some(Spot::Rule(r)) = region {
                // What a region is made of, up to the next thing with a meaning.
                let mut end = i + char_len(b[i]);
                let p = &mut m.places[place as usize];
                while end < b.len()
                    && (p.all.dull(b[end]) || find(p, text, end, fuel).is_none())
                    && fuel.0 > 0
                {
                    end += char_len(b[end]);
                }
                out(Token { by: By::Region(r), ..whole(i..end, self.s.rules[r as usize].class) });
                return end;
            }
            if b[i].is_ascii_whitespace() {
                let n = b[i..].iter().take_while(|c| c.is_ascii_whitespace()).count();
                out(whole(i..i + n, Class::Text));
                return i + n;
            }
            let end = i + char_len(b[i]);
            // Inside of regions, brackets have to add up.
            if !levels.is_empty() && levels.len() < DEEPEST {
                let one = &text[i..end];
                if let Some(n) = self.s.brackets.iter().position(|(o, _)| o == one) {
                    let spot = Spot::Bracket(n as u16);
                    if let Some(place) = self.place(m, Some(spot), "") {
                        levels.push(Level { place, region: spot, other: None });
                    }
                }
            }
            out(whole(i..end, Class::Punct));
            return end;
        };
        let range = i..end;
        match then {
            Then::End => {
                let l = levels.pop().expect("only regions have an end");
                out(self.edge(range, l.region));
            }
            Then::Inside(r, class) => out(Token { by: By::Region(r), ..whole(range, class) }),
            Then::Token(r) => {
                let class = self.s.rules[r as usize].class;
                let solid = matches!(
                    class,
                    Class::Comment | Class::String | Class::Escape | Class::Number | Class::Preproc
                );
                let word = word_byte(b[i]) && !solid;
                match self.word(&text[range.clone()]).filter(|_| word) {
                    Some(c) => out(Token { by: By::Words, ..whole(range, c) }),
                    None => out(Token {
                        by: By::Rule(r),
                        name: word && class != Class::Keyword,
                        ..whole(range, class)
                    }),
                }
            }
            Then::Name => match self.word(&text[range.clone()]) {
                Some(c) => out(Token { by: By::Words, ..whole(range, c) }),
                None => out(Token { by: By::Identifier, name: true, ..whole(range, Class::Text) }),
            },
            Then::Enter(r) => {
                let rule = &self.s.rules[r as usize];
                out(Token { by: By::Rule(r), ..whole(range.clone(), rule.class) });
                let What::Region(g) = &rule.what else { return end };
                if levels.len() >= DEEPEST {
                    return end;
                }
                if let Some(l) = self.enter(m, r, g, &text[range]) {
                    match g.next_line {
                        true => *later = Some(l),
                        false => levels.push(l),
                    }
                }
            }
        }
        end
    }

    fn edge(&self, range: Range<usize>, spot: Spot) -> Token {
        match spot {
            Spot::Rule(r) => {
                Token { by: By::Region(r), ..whole(range, self.s.rules[r as usize].class) }
            }
            Spot::Bracket(_) => whole(range, Class::Punct),
        }
    }

    fn word(&self, w: &str) -> Option<Class> {
        match self.s.ignore_case {
            true => self.words.get(&w.to_lowercase()).copied(),
            false => self.words.get(w).copied(),
        }
    }

    fn enter(&self, m: &mut Memory, r: u16, g: &Region, begin: &str) -> Option<Level> {
        let mut end = g.end.clone();
        let mut language = g.language.clone();
        if !holes(&end).is_empty() || language.as_ref().is_some_and(|l| !holes(l).is_empty()) {
            let parts = Pattern::new(&g.begin).ok()?.parts(begin, self.s.ignore_case);
            for (name, value) in parts {
                let hole = format!("{{{{{name}}}}}");
                end = end.replace(&hole, &quote(&value));
                language = language.map(|l| l.replace(&hole, &value));
            }
        }
        let place = self.place(m, Some(Spot::Rule(r)), &end)?;
        let other = language.and_then(|l| self.other(m, &l)).map(|n| (n, State(0)));
        Some(Level { place, region: Spot::Rule(r), other })
    }

    /// The number of another language, if there is one with that name.
    fn other(&self, m: &mut Memory, name: &str) -> Option<u16> {
        let i = match m.others.iter().position(|(n, _)| n == name) {
            Some(i) => i,
            None => {
                let l = self.templates.as_ref().filter(|_| self.depth < 3);
                let l = l.and_then(|t| t.language_called(name).map(|l| (t, l)));
                let h = l.map(|(t, l)| {
                    let h = Highlighter::new(&l.syntax).with(t);
                    Highlighter { depth: self.depth + 1, ..h }
                });
                if m.others.len() > 200 {
                    return None;
                }
                m.others.push((name.into(), h));
                m.others.len() - 1
            }
        };
        m.others[i].1.is_some().then_some(i as u16)
    }

    /// Puts together what can be in a region, or at the top. `end` has no holes.
    fn place(&self, m: &mut Memory, spot: Option<Spot>, end: &str) -> Option<u32> {
        // Asked for every token, so this must not cost anything.
        if spot.is_none() && !m.places.is_empty() {
            return Some(0);
        }
        let key = (spot, end.to_string());
        if let Some(p) = m.known.get(&key) {
            return *p;
        }
        if spot.is_some() && m.places.is_empty() {
            self.place(m, None, "");
        }
        // Someone is making up new ones all the time.
        if m.places.len() > 500 {
            return None;
        }
        let p = self.build(spot, end);
        let id = p.map(|p| {
            m.places.push(p);
            m.places.len() as u32 - 1
        });
        m.known.insert(key, id);
        id
    }

    fn build(&self, spot: Option<Spot>, end: &str) -> Option<Place> {
        let mut list: Vec<(Pattern, Then, Option<&String>, Option<&String>)> = vec![];
        let mut add = |p: &str, then, yes, no| {
            if let Ok(p) = Pattern::new(p) {
                list.push((p, then, yes, no));
            }
        };
        let region = match spot {
            None => None,
            Some(Spot::Bracket(n)) => {
                add(&quote(&self.s.brackets[n as usize].1), Then::End, None, None);
                None
            }
            Some(Spot::Rule(r)) => {
                if !end.is_empty() {
                    add(end, Then::End, None, None);
                }
                match &self.s.rules[r as usize].what {
                    What::Region(g) => {
                        g.inside.iter().for_each(|(p, c)| add(p, Then::Inside(r, *c), None, None));
                        Some(g)
                    }
                    What::Token { .. } => None,
                }
            }
        };
        let code = region.is_none_or(|g| g.code);
        for (i, r) in self.s.rules.iter().enumerate() {
            match &r.what {
                What::Token { pattern, followed_by, not_followed_by } if code => {
                    let (yes, no) = (followed_by.as_ref(), not_followed_by.as_ref());
                    add(pattern, Then::Token(i as u16), yes, no);
                }
                What::Region(g)
                    if (code && !g.only_inside)
                        || region.is_some_and(|x| x.contains.contains(&r.name)) =>
                {
                    add(&g.begin, Then::Enter(i as u16), None, None);
                }
                _ => {}
            }
        }
        if code {
            add(&self.s.identifier, Then::Name, None, None);
        }
        let case = self.s.ignore_case;
        let all: Vec<_> =
            list.iter().map(|(p, _, yes, no)| (p, yes.is_some() || no.is_some())).collect();
        let one = |p: Option<&String>| {
            let p = Pattern::new(p?).ok()?;
            Matcher::new(&[(&p, false)], case).ok()
        };
        Some(Place {
            all: Matcher::new(&all, case).ok()?,
            then: list.iter().map(|l| l.1).collect(),
            after: list.iter().map(|(p, _, yes, no)| (one(*yes), one(*no), p.last)).collect(),
        })
    }
}

/// What is at `i`, and where that ends.
fn find(p: &mut Place, text: &str, i: usize, fuel: &mut Fuel) -> Option<(Then, usize)> {
    let Place { all, then, after } = p;
    let b = text.as_bytes();
    // Looking ahead is paid for as well.
    let mut more = Fuel(fuel.0 / 2);
    let had = more.0;
    let found = all.find(b, i, fuel, |n, end| {
        let (yes, no, last) = &mut after[n];
        if *last && end != b.len() {
            return None;
        }
        // At its own start `at` is never 0, so `^` does not match in there.
        let mut is = |m: &mut Matcher| m.find(b, end, &mut more, |_, _| Some(())).is_some();
        if yes.as_mut().is_some_and(|m| !is(m)) || no.as_mut().is_some_and(is) {
            return None;
        }
        Some((then[n], end))
    });
    fuel.0 = fuel.0.saturating_sub(had - more.0);
    found
}

fn whole(range: Range<usize>, class: Class) -> Token {
    Token { range, class, by: By::Nothing, name: false, foreign: false }
}

fn word_byte(c: u8) -> bool {
    c == b'_' || c.is_ascii_alphanumeric() || c >= 0x80
}

fn char_len(first: u8) -> usize {
    match first {
        ..0x80 => 1,
        0x80..0xe0 => 2,
        0xe0..0xf0 => 3,
        _ => 4,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::template::Template;

    fn run(template: &str, code: &str) -> Vec<(String, Class)> {
        let t = Template::parse(template).unwrap();
        let h = Highlighter::new(&t.languages[0].syntax);
        let mut state = State::default();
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

    /// Rust as it was before there were syntax files. Templates like this go on.
    const SWITCHES: &str = r###"
template(name = "x")
language(
    name = "Rust",
    exts = ["rs"],
    line_comment = "//",
    block_comment = ["/*", "*/"],
    nested_comments = True,
    long_strings = ["\"", ["r#\"", "\"#"], ["r\"", "\""]],
    char_quote = True,
    capitalized_types = True,
    bang_macros = True,
    line_starts = {"#[": "preproc", "#![": "preproc"},
    keywords = [
        "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else",
        "enum", "extern", "fn", "for", "if", "impl", "in", "let", "loop", "match",
        "mod", "move", "mut", "pub", "ref", "return", "self", "static", "struct",
        "super", "trait", "type", "union", "unsafe", "use", "where", "while",
    ],
    types = [
        "bool", "char", "f32", "f64", "i128", "i16", "i32", "i64", "i8", "isize",
        "str", "u128", "u16", "u32", "u64", "u8", "usize",
    ],
    constants = ["false", "true"],
)
"###;

    #[test]
    fn rust() {
        use Class::*;
        let code = "#[derive(X)]\nfn f<'a>(x: &'a str) { /* a /* b */\n c */ g!('\\'', 'ø', 1.5e-3, \"a\\\"\nb\") }\nr#\"raw \"q\" \"# // é";
        let got = run(SWITCHES, code);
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

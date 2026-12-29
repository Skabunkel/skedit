//! What a language server knows about the names on screen: colours that depend on
//! what a name is, and types between the code. Both come late and follow the text
//! until there is something newer.

use crate::app::App;
use crate::doc::{Doc, LONG_LINE};
use skedit_core::buffer::{Buffer, Change};
use skedit_core::highlight::{Class, Spans};
use skedit_core::lsp::{Event, Pos};
use skedit_core::meaning::{Hint, Style, Token};
use std::ops::Range;
use std::time::{Duration, Instant};

/// Asking on every key makes servers slow at what matters more then.
const QUIET: Duration = Duration::from_millis(150);
/// Larger files get hints only around what is on screen.
const WHOLE: u64 = 3000;
const AROUND: u64 = 1000;

struct Name {
    at: Range<u64>,
    style: Style,
    /// Somebody typed in it, so it may be longer than the name.
    rough: bool,
}

struct Known<T> {
    list: Vec<T>,
    /// A question under way, and the text it is about.
    asked: Option<(i64, u64)>,
    /// The text that `list` is right for.
    of: Option<u64>,
    /// The lines that `list` covers, or will.
    lines: Range<u64>,
    /// How often the server did not manage, and when to try again.
    failed: (u32, Option<Instant>),
}

impl<T> Default for Known<T> {
    fn default() -> Self {
        Known { list: vec![], asked: None, of: None, lines: 0..0, failed: (0, None) }
    }
}

#[derive(Default)]
pub struct Meaning {
    names: Known<Name>,
    hints: Known<(u64, String)>,
    /// Up to which change of the buffer the places are right.
    clock: (u64, u64),
    /// The text we saw last, and since when it is like that.
    still: Option<(u64, Instant)>,
}

impl<T> Known<T> {
    fn wants(&self, now: u64, view: &Range<u64>) -> bool {
        let covered = self.lines.start <= view.start && view.end <= self.lines.end;
        let waits = self.failed.1.is_some_and(|at| at > Instant::now());
        self.asked.is_none() && !waits && (self.of != Some(now) || !covered)
    }

    fn ask(&mut self, id: i64, now: u64, lines: Range<u64>) {
        (self.asked, self.lines) = (Some((id, now)), lines);
    }

    /// Whether this answers our question, and the text is still the same.
    fn take(&mut self, id: i64, now: u64) -> bool {
        let Some((_, about)) = self.asked.take_if(|a| a.0 == id) else { return false };
        if about == now {
            self.of = Some(now);
            self.failed = (0, None);
        }
        about == now
    }

    /// The server could not answer. Often it was busy, so ask again, but not for
    /// ever.
    fn no_answer(&mut self, id: i64, now: u64) -> bool {
        if self.asked.take_if(|a| a.0 == id).is_none() {
            return false;
        }
        self.failed.0 += 1;
        if self.failed.0 > 5 {
            self.of = Some(now);
        }
        self.failed.1 = Some(Instant::now() + Duration::from_millis(500));
        true
    }

    fn again(&mut self) {
        (self.of, self.asked, self.failed) = (None, None, (0, None));
    }
}

/// Moves a name along with a change. False when it is gone.
fn moved(n: &mut Name, c: &Change) -> bool {
    let end = c.at + c.removed;
    if end < n.at.start || (end == n.at.start && c.at < n.at.start) {
        n.at.start = n.at.start - c.removed + c.added;
        n.at.end = n.at.end - c.removed + c.added;
    } else if c.at <= n.at.end {
        if c.at < n.at.start || end > n.at.end {
            return false;
        }
        n.at.end = n.at.end - c.removed + c.added;
        n.rough = true;
    }
    n.at.start < n.at.end
}

/// A hint stays behind what it is about, and goes when that goes.
fn hint_moved(at: &mut u64, c: &Change) -> bool {
    if c.at + c.removed <= *at {
        *at = *at - c.removed + c.added;
        return true;
    }
    c.at >= *at
}

impl Meaning {
    /// Everything follows what was typed since.
    pub fn follow(&mut self, b: &Buffer) {
        let now = b.clock();
        if self.clock == now {
            return;
        }
        let changes = (self.clock.0 == now.0).then(|| b.since(self.clock.1)).flatten();
        match changes {
            Some(all) => {
                self.names.list.retain_mut(|n| all.iter().all(|c| moved(n, c)));
                self.hints.list.retain_mut(|(at, _)| all.iter().all(|c| hint_moved(at, c)));
            }
            None => self.forget(),
        }
        self.clock = now;
    }

    pub fn forget(&mut self) {
        *self = Meaning { clock: self.clock, ..Meaning::default() };
    }

    /// Something the server knows has changed. What we have is better than nothing
    /// until it answers.
    pub fn again(&mut self) {
        self.names.again();
        self.hints.again();
    }

    /// How long to wait until the text has been the same for a moment.
    fn restless(&mut self, now: u64) -> Option<Duration> {
        let first = self.still.is_none();
        let since = match self.still {
            Some((of, since)) if of == now => since,
            _ if first => Instant::now().checked_sub(QUIET).unwrap_or_else(Instant::now),
            _ => Instant::now(),
        };
        self.still = Some((now, since));
        QUIET.checked_sub(since.elapsed()).filter(|d| !d.is_zero())
    }

    /// The hints from one place up to and including another.
    pub fn hints(&self, r: Range<u64>) -> &[(u64, String)] {
        let all = &self.hints.list;
        let (a, b) =
            (all.partition_point(|h| h.0 < r.start), all.partition_point(|h| h.0 <= r.end));
        &all[a..b.max(a)]
    }

    /// Changes the colours of a line to what its names mean. `text` is the line,
    /// which starts at `start`.
    pub fn paint(&self, start: u64, text: &str, spans: Spans) -> Vec<(Range<usize>, Style)> {
        let plain = |(r, class): (Range<usize>, Class)| {
            (r, Style { class: Some(class), ..Style::default() })
        };
        let mut out: Vec<_> = spans.into_iter().map(plain).collect();
        let end = start + text.len() as u64;
        let all = &self.names.list;
        let first = all.partition_point(|n| n.at.end <= start);
        for n in all[first..].iter().take_while(|n| n.at.start < end) {
            let a = n.at.start.saturating_sub(start) as usize;
            let mut b = (n.at.end.min(end) - start) as usize;
            let Some(mut part) = text.get(a..b) else { continue };
            if n.rough {
                part = &part
                    [..part.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(part.len())];
                b = a + part.len();
            }
            if a < b {
                lay_over(&mut out, a..b, n.style);
            }
        }
        out
    }
}

/// Puts a style on a part of a line, cutting up what is there.
fn lay_over(spans: &mut Vec<(Range<usize>, Style)>, r: Range<usize>, style: Style) {
    let first = spans.partition_point(|(s, _)| s.end <= r.start);
    let last = spans.partition_point(|(s, _)| s.start < r.end);
    let mut new = Vec::new();
    for (s, old) in &spans[first..last.max(first)] {
        let mut put = |part: Range<usize>, style: Style| {
            if !part.is_empty() {
                new.push((part, style));
            }
        };
        put(s.start..r.start.min(s.end), *old);
        let class = style.class.or(old.class);
        put(s.start.max(r.start)..s.end.min(r.end), Style { class, ..style });
        put(r.end.max(s.start)..s.end, *old);
    }
    spans.splice(first..last.max(first), new);
}

/// Turns places of a server into bytes, for many places in order.
struct Places<'a> {
    doc: &'a Doc,
    utf8: bool,
    line: Option<(u32, u64, u64, String)>,
}

impl Places<'_> {
    fn at(&mut self, p: Pos) -> Option<u64> {
        if u64::from(p.line) >= self.doc.buffer.lines() {
            return None;
        }
        if self.line.as_ref().is_none_or(|l| l.0 != p.line) {
            let (start, end) = {
                let n = u64::from(p.line);
                (self.doc.buffer.line_start(n), self.doc.buffer.line_end(n))
            };
            let text = match self.utf8 {
                true => String::new(),
                false => self.doc.buffer.text(start..end.min(start + LONG_LINE)),
            };
            self.line = Some((p.line, start, end, text));
        }
        let (_, start, end, text) = self.line.as_ref()?;
        if self.utf8 {
            return Some((start + u64::from(p.col)).min(*end));
        }
        let mut left = p.col as usize;
        let mut at = 0;
        for c in text.chars() {
            if left < c.len_utf16() {
                break;
            }
            left -= c.len_utf16();
            at += c.len_utf8() as u64;
        }
        Some(start + at)
    }
}

impl Doc {
    fn take_tokens(&mut self, tokens: &[Token], utf8: bool) {
        let mut places = Places { doc: self, utf8, line: None };
        let one = |t: &Token| {
            let start = places.at(t.at)?;
            let end = places.at(Pos { col: t.at.col.saturating_add(t.len), ..t.at })?;
            (start < end).then_some(Name { at: start..end, style: t.style, rough: false })
        };
        let list = tokens.iter().filter_map(one).collect();
        self.meaning.names.list = list;
        self.meaning.clock = self.buffer.clock();
    }

    fn take_hints(&mut self, hints: Vec<Hint>, utf8: bool) {
        let mut places = Places { doc: self, utf8, line: None };
        let list = hints.into_iter().filter_map(|h| Some((places.at(h.at)?, h.text))).collect();
        self.meaning.hints.list = list;
        self.meaning.clock = self.buffer.clock();
    }
}

impl App {
    /// Asks what the names on screen mean, once the text has been the same for a
    /// moment.
    pub fn ask_meaning(&mut self) {
        let Some(d) = self.docs.get_mut(self.active) else { return };
        d.meaning.follow(&d.buffer);
        let now = d.buffer.revision;
        if d.plain || d.sent != Some(now) {
            return;
        }
        let Some(s) = d.language.as_ref().and_then(|l| self.servers.of(l)) else { return };
        let (Some(can), Some(path), true) = (s.client.can(), d.path.as_ref(), s.ready) else {
            return;
        };
        let (tokens, hints) = (can.tokens, can.hints && self.settings.inlay_hints);
        let lines = d.buffer.lines();
        let view = d.view.start.min(lines)..d.view.end.min(lines);
        let m = &mut d.meaning;
        if !self.settings.inlay_hints {
            m.hints = Known::default();
        }
        let tokens = tokens && m.names.wants(now, &(0..0));
        let hints = hints && m.hints.wants(now, &view);
        if !tokens && !hints {
            // Something that failed gets another chance even if nobody moves.
            let next = [m.names.failed.1, m.hints.failed.1].into_iter().flatten().max();
            if let Some(d) = next.and_then(|t| t.checked_duration_since(Instant::now())) {
                self.ctx.request_repaint_after(d);
            }
            return;
        }
        if let Some(wait) = m.restless(now) {
            return self.ctx.request_repaint_after(wait);
        }
        if tokens {
            m.names.ask(s.client.tokens(path), now, 0..lines);
        }
        if hints {
            let range = match lines <= WHOLE {
                true => 0..lines,
                false => view.start.saturating_sub(AROUND)..(view.end + AROUND).min(lines),
            };
            let utf8 = s.client.utf8();
            let from = d.lsp_pos(d.buffer.line_start(range.start), utf8);
            let to = d.lsp_pos(d.buffer.line_end(range.end.max(1) - 1), utf8);
            let id = s.client.hints(path, from, to);
            d.meaning.hints.ask(id, now, range);
        }
    }

    /// Takes in what a server says about names. Gives back what is something else.
    pub fn hear_meaning(&mut self, utf8: bool, e: Event) -> Option<Event> {
        match e {
            Event::Refresh => self.docs.iter_mut().for_each(|d| d.meaning.again()),
            Event::Tokens { id, tokens } => {
                for d in &mut self.docs {
                    if d.meaning.names.take(id, d.buffer.revision) {
                        d.take_tokens(&tokens, utf8);
                    }
                }
            }
            Event::Hints { id, hints } => {
                let hit = self
                    .docs
                    .iter_mut()
                    .find_map(|d| d.meaning.hints.take(id, d.buffer.revision).then_some(d));
                if let Some(d) = hit {
                    d.take_hints(hints, utf8);
                }
            }
            Event::Nothing { id, .. }
                if self.docs.iter_mut().any(|d| {
                    let now = d.buffer.revision;
                    d.meaning.names.no_answer(id, now) || d.meaning.hints.no_answer(id, now)
                }) => {}
            e => return Some(e),
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skedit_core::findings::Edit;
    use std::path::Path;

    fn style(class: Class, changes: bool) -> Style {
        Style { class: Some(class), changes, old: false }
    }

    fn doc(text: &str) -> Doc {
        let mut d = Doc::unsaved(Path::new("/x.rs"));
        d.buffer = Buffer::from_bytes(text.into());
        d
    }

    fn token(line: u32, col: u32, len: u32) -> Token {
        Token { at: Pos { line, col }, len, style: style(Class::Parameter, true) }
    }

    #[test]
    fn styles_cut_up_what_is_there() {
        let base = vec![(0..4, Class::Text), (4..10, Class::String)];
        let m = |at| Meaning {
            names: Known {
                list: vec![Name { at, style: style(Class::Type, false), rough: false }],
                ..Known::default()
            },
            ..Meaning::default()
        };
        let got = |at| {
            let all = m(at).paint(100, "abcdefghij", base.clone());
            all.into_iter().map(|(r, s)| (r, s.class.unwrap())).collect::<Vec<_>>()
        };
        use Class::{String as S, Text as T, Type as Y};
        assert_eq!(got(101..103), [(0..1, T), (1..3, Y), (3..4, T), (4..10, S)]);
        assert_eq!(got(102..106), [(0..2, T), (2..4, Y), (4..6, Y), (6..10, S)]);
        assert_eq!(got(100..110), [(0..4, Y), (4..10, Y)]);
        // Of another line.
        assert_eq!(got(110..112), [(0..4, T), (4..10, S)]);
        assert_eq!(got(90..100), [(0..4, T), (4..10, S)]);
    }

    #[test]
    fn names_follow_the_text() {
        let mut d = doc("let å = 1;\nfoo(å);\n");
        // In UTF-16 that letter is one, in the file it is two bytes.
        d.take_tokens(&[token(0, 4, 1), token(1, 4, 1), token(9, 0, 1)], false);
        d.take_hints(vec![Hint { at: Pos { line: 0, col: 5 }, text: ": i32".into() }], false);
        let names = |d: &Doc| {
            let all = d.meaning.names.list.iter();
            all.map(|n| d.buffer.text(n.at.clone())).collect::<Vec<_>>()
        };
        assert_eq!(names(&d), ["å", "å"]);
        assert_eq!(d.meaning.hints(0..11), [(6, ": i32".into())]);
        // Typing more of the first one.
        d.apply(&[Edit { at: 6..6, text: "b c".into() }]);
        d.meaning.follow(&d.buffer);
        assert_eq!(names(&d), ["åb c", "å"]);
        assert_eq!(d.meaning.hints(0..20)[0].0, 9);
        let line = d.line_text(0);
        let spans = vec![(0..line.len(), Class::Text)];
        let shown = d.meaning.paint(0, &line, spans);
        assert_eq!(&line[shown[1].0.clone()], "åb");
        // Taking it away.
        d.apply(&[Edit { at: 3..11, text: String::new() }]);
        d.meaning.follow(&d.buffer);
        assert_eq!(names(&d), ["å"]);
        assert!(d.meaning.hints(0..20).is_empty());
    }

    #[test]
    fn late_answers_count_only_for_the_same_text() {
        let mut k = Known::<u8>::default();
        assert!(k.wants(1, &(0..5)));
        k.ask(7, 1, 0..10);
        assert!(!k.wants(2, &(0..5)));
        assert!(!k.take(8, 1));
        assert!(!k.take(7, 2));
        assert!(k.wants(2, &(0..5)));
        k.ask(9, 2, 0..10);
        assert!(k.take(9, 2));
        assert!(!k.wants(2, &(0..5)));
        // Scrolled to where we know nothing.
        assert!(k.wants(2, &(8..12)));
    }
}

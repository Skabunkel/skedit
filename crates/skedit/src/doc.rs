//! An open file: its text, the cursor, and everything a keypress can do to it.

use crate::meaning::Meaning;
use skedit_core::buffer::{Buffer, char_len};
use skedit_core::findings::Edit;
use skedit_core::highlight::{By, Class, Highlighter, Spans, State, Token};
use skedit_core::lsp;
use skedit_core::meaning::Style;
use skedit_core::template::{Language, Templates};
use skedit_core::tree::{self, Outline};
use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// Lines longer than this are drawn a screenful at a time, without colours.
pub const LONG_LINE: u64 = 10_000;
/// The most text we put on the clipboard or transform in one go.
const BULK: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq)]
pub enum Reveal {
    No,
    /// Scroll just enough to show the cursor.
    Near,
    Center,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Move {
    Left,
    Right,
    WordLeft,
    WordRight,
    Home,
    End,
    Top,
    Bottom,
}

pub type Stamp = (SystemTime, u64);

pub struct Doc {
    pub path: Option<PathBuf>,
    pub name: String,
    pub buffer: Buffer,
    /// Where the selection started. Same as `cursor` when nothing is selected.
    pub anchor: u64,
    pub cursor: u64,
    /// The x position up and down try to return to.
    pub goal: Option<f32>,
    /// Scroll position in pixels. `f32` runs out of digits in large files.
    pub top: f64,
    pub left: f32,
    /// The widest line drawn so far.
    pub width: f32,
    pub reveal: Reveal,
    pub language: Option<Language>,
    highlighter: Option<Highlighter>,
    states: Vec<State>,
    /// How many of those are right. The others are from before an edit.
    good: usize,
    /// From here on they fit together. When one turns out right, all after it are.
    sound: usize,
    told: bool,
    /// The names in here, and for which revision that was.
    outline: Option<(u64, Arc<Outline>)>,
    /// Too large for colours and language servers.
    pub plain: bool,
    pub read_only: bool,
    pub stamp: Option<Stamp>,
    /// Someone else changed the file while we had unsaved edits.
    pub conflict: bool,
    /// The buffer revision the language server has.
    pub sent: Option<u64>,
    /// What the language server says the names mean.
    pub meaning: Meaning,
    /// The lines on screen.
    pub view: Range<u64>,
    last_typed: Option<(Instant, u64)>,
    /// The buffer revision and number of lines breakpoints were last matched to.
    pub seen: Option<(u64, u64)>,
}

/// Text ready to draw, with the byte offset of every character.
pub struct Decoded {
    pub text: String,
    /// One per character, plus the end.
    pub offs: Vec<u32>,
}

pub fn decode(bytes: &[u8]) -> Decoded {
    let mut out = Decoded {
        text: String::with_capacity(bytes.len()),
        offs: Vec::with_capacity(bytes.len() + 1),
    };
    let mut i = 0;
    while i < bytes.len() {
        let n = char_len(&bytes[i..]);
        let c = std::str::from_utf8(&bytes[i..i + n]).ok().and_then(|s| s.chars().next());
        out.offs.push(i as u32);
        out.text.push(match c {
            Some('\t') => '\t',
            Some(c) if c.is_control() => '·',
            Some(c) => c,
            None => '\u{fffd}',
        });
        i += n;
    }
    out.offs.push(bytes.len() as u32);
    out
}

pub fn stamp(path: &Path) -> Option<Stamp> {
    let m = fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

fn class_of(c: char) -> u8 {
    match c {
        c if c.is_whitespace() => 0,
        c if c.is_alphanumeric() || c == '_' => 1,
        _ => 2,
    }
}

const PAIRS: [(char, char); 5] = [('(', ')'), ('[', ']'), ('{', '}'), ('"', '"'), ('`', '`')];

impl Doc {
    pub fn untitled(n: usize) -> Doc {
        Doc::new(None, format!("untitled-{n}"), Buffer::from_bytes(vec![]))
    }

    /// A file that does not exist yet. Saving makes it.
    pub fn unsaved(path: &Path) -> Doc {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        Doc::new(Some(path.to_path_buf()), name, Buffer::from_bytes(vec![]))
    }

    pub fn open(path: &Path) -> io::Result<Doc> {
        let at = stamp(path);
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut doc = Doc::new(Some(path.to_path_buf()), name, Buffer::open(path)?);
        doc.stamp = at;
        // Showing a binary is harmless. Typing into one by accident is not.
        doc.read_only = doc.buffer.looks_binary();
        Ok(doc)
    }

    fn new(path: Option<PathBuf>, name: String, buffer: Buffer) -> Doc {
        Doc {
            path,
            name,
            buffer,
            anchor: 0,
            cursor: 0,
            goal: None,
            top: 0.0,
            left: 0.0,
            width: 0.0,
            reveal: Reveal::No,
            language: None,
            highlighter: None,
            states: vec![State::default()],
            good: 1,
            sound: 0,
            told: false,
            outline: None,
            plain: false,
            read_only: false,
            stamp: None,
            conflict: false,
            sent: None,
            meaning: Meaning::default(),
            view: 0..0,
            last_typed: None,
            seen: None,
        }
    }

    pub fn set_language(&mut self, l: Option<&Language>, plain_above: u64, all: &Arc<Templates>) {
        self.plain = self.buffer.loading().is_some() || self.buffer.len() > plain_above;
        self.language = l.cloned();
        let on = !self.plain && !self.read_only;
        self.highlighter = l.filter(|_| on).map(|l| Highlighter::new(&l.syntax).with(all));
        self.told = false;
        self.outline = None;
        self.meaning.forget();
        self.forget_colors();
    }

    /// Reads the file again, keeping the cursor about where it was.
    pub fn reload(&mut self) -> io::Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        let at = stamp(path);
        let (line, col) = self.line_col(self.cursor);
        self.buffer = Buffer::open(path)?;
        self.stamp = at;
        self.conflict = false;
        self.sent = None;
        self.forget_colors();
        let line = line.min(self.buffer.lines() - 1);
        let start = self.buffer.line_start(line);
        self.cursor = self.buffer.snap((start + col).min(self.buffer.line_end(line)));
        self.anchor = self.cursor;
        Ok(())
    }

    pub fn save(&mut self) -> io::Result<()> {
        let Some(path) = self.path.clone() else {
            return Err(io::Error::other("no file name yet"));
        };
        self.buffer.save(&path)?;
        self.stamp = stamp(&path);
        self.conflict = false;
        Ok(())
    }

    pub fn can_edit(&self) -> bool {
        !self.read_only && self.buffer.loading().is_none()
    }

    pub fn indent(&self) -> &str {
        self.language.as_ref().map_or("    ", |l| l.indent.as_str())
    }

    // ---- where things are

    pub fn selection(&self) -> Range<u64> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.cursor
    }

    /// Line, and bytes into it. Both from zero.
    pub fn line_col(&self, at: u64) -> (u64, u64) {
        let line = self.buffer.line_of(at);
        (line, at - self.buffer.line_start(line))
    }

    pub fn line_text(&self, line: u64) -> String {
        let r = self.buffer.line_start(line)..self.buffer.line_end(line);
        self.buffer.text(r.start..r.end.min(r.start + LONG_LINE))
    }

    pub fn selected_text(&self) -> Option<String> {
        let r = self.selection();
        (r.end - r.start <= BULK).then(|| self.buffer.text(r))
    }

    /// The selection, when it is a piece of one line. Seeds the search box.
    pub fn selected_word(&self) -> Option<String> {
        let r = self.selection();
        if r.is_empty() || r.end - r.start > 200 {
            return None;
        }
        Some(self.buffer.text(r)).filter(|t| !t.contains('\n'))
    }

    pub fn lsp_pos(&self, at: u64, utf8: bool) -> lsp::Pos {
        let (line, col) = self.line_col(at);
        let col = match utf8 {
            true => col,
            false => self.buffer.text(at - col..at).encode_utf16().count() as u64,
        };
        lsp::Pos { line: line as u32, col: col as u32 }
    }

    pub fn offset_of(&self, p: lsp::Pos, utf8: bool) -> u64 {
        let line = u64::from(p.line).min(self.buffer.lines() - 1);
        let (start, end) = (self.buffer.line_start(line), self.buffer.line_end(line));
        if utf8 {
            return (start + u64::from(p.col)).min(end);
        }
        let mut units = 0;
        let mut at = start;
        for c in self.buffer.text(start..end.min(start + LONG_LINE)).chars() {
            if units >= p.col {
                break;
            }
            units += c.len_utf16() as u32;
            at += c.len_utf8() as u64;
        }
        at
    }

    fn char_before(&self, at: u64) -> Option<char> {
        self.buffer.text(self.buffer.prev(at)..at).chars().next().filter(|_| at > 0)
    }

    fn char_after(&self, at: u64) -> Option<char> {
        self.buffer.text(at..self.buffer.next(at)).chars().next()
    }

    pub fn word_at(&self, at: u64) -> Range<u64> {
        let same =
            |c: Option<char>, k: u8| c.is_some_and(|c| class_of(c) == k && c != '\n' && c != '\r');
        let after = self.char_after(at).map(class_of);
        let before = self.char_before(at).map(class_of);
        // Between a word and something else, prefer the word.
        let k = match (before, after) {
            (Some(1), _) | (_, Some(1)) => 1,
            (_, Some(k)) => k,
            (Some(k), None) => k,
            (None, None) => return at..at,
        };
        let (mut a, mut b) = (at, at);
        while at - a < 4096 && same(self.char_before(a), k) {
            a = self.buffer.prev(a);
        }
        while b - at < 4096 && same(self.char_after(b), k) {
            b = self.buffer.next(b);
        }
        a..b
    }

    /// The identifier that ends at the cursor.
    pub fn typed_word(&self) -> Range<u64> {
        let mut a = self.cursor;
        while self.cursor - a < 256 && self.char_before(a).is_some_and(|c| class_of(c) == 1) {
            a = self.buffer.prev(a);
        }
        a..self.cursor
    }

    /// The bracket next to the cursor and its partner, if they are close.
    pub fn brackets(&self) -> Option<(u64, u64)> {
        const NEAR: u64 = 20_000;
        for at in [self.cursor, self.cursor.saturating_sub(1)] {
            let b = self.buffer.read(at..at + 1);
            let Some(&c) = b.first() else { continue };
            let Some(i) = b"()[]{}".iter().position(|x| *x == c) else { continue };
            let other = b"()[]{}"[i ^ 1];
            let mut depth = 0;
            let mut step = |x: u8| {
                depth += i32::from(x == c) - i32::from(x == other);
                depth == 0
            };
            let hit = if i % 2 == 0 {
                let text = self.buffer.read(at..at + NEAR);
                text.iter().position(|x| step(*x)).map(|j| at + j as u64)
            } else {
                let from = at.saturating_sub(NEAR);
                let text = self.buffer.read(from..at + 1);
                text.iter().rposition(|x| step(*x)).map(|j| from + j as u64)
            };
            return hit.map(|h| (at, h));
        }
        None
    }

    // ---- colours

    /// Makes sure we know what every line up to `line` starts inside of.
    pub fn prepare_colors(&mut self, line: u64) {
        let Some(h) = &self.highlighter else { return };
        let mut spans = Spans::new();
        while (self.good as u64) <= line {
            let n = self.good as u64 - 1;
            let mut state = self.states[n as usize];
            let r = self.buffer.line_start(n)..self.buffer.line_end(n);
            if r.end - r.start <= LONG_LINE {
                spans.clear();
                state = h.line(state, &decode(&self.buffer.read(r)).text, &mut spans);
            }
            match self.states.get_mut(self.good) {
                // All that follows starts like it did before the edit.
                Some(s) if *s == state && self.good >= self.sound => {
                    self.good = self.states.len();
                    continue;
                }
                Some(s) => *s = state,
                None => self.states.push(state),
            }
            self.good += 1;
        }
    }

    fn forget_colors(&mut self) {
        self.states = vec![State::default()];
        (self.good, self.sound) = (1, 0);
    }

    /// The lines `from..=to` are now `from..=new_to`.
    fn lines_changed(&mut self, from: usize, to: usize, new_to: usize) {
        if self.good == self.states.len() {
            self.sound = 0;
        }
        self.good = self.good.min(from + 1);
        if self.states.len() <= to + 1 {
            self.states.truncate(from + 1);
            return;
        }
        self.states.splice(from + 1..to + 1, (from..new_to).map(|_| State::default()));
        let moved = if self.sound > to { self.sound - to + new_to } else { 0 };
        self.sound = moved.max(new_to + 1);
    }

    /// True once, when the rules turn out to be too much for this file.
    pub fn just_gave_up(&mut self) -> bool {
        let gave_up = self.highlighter.as_ref().is_some_and(|h| h.gave_up());
        !std::mem::replace(&mut self.told, gave_up) && gave_up
    }

    fn token_at(&mut self, at: u64, before: bool) -> Option<(Token, String)> {
        let (line, col) = self.line_col(at);
        self.prepare_colors(line);
        let text = self.line_text(line);
        let (h, s) = (self.highlighter.as_ref()?, self.states.get(line as usize)?);
        let mut all = Vec::new();
        h.tokens(*s, &text, &mut all);
        let col = col as usize;
        let hit = |t: &&Token| match before {
            true => t.range.start < col && col <= t.range.end,
            false => t.range.contains(&col),
        };
        let t = all.iter().find(hit).or_else(|| all.last().filter(|_| !before))?.clone();
        let what = text[t.range.clone()].to_string();
        Some((t, what))
    }

    /// What is in front of a place.
    pub fn class_before(&mut self, at: u64) -> Option<Class> {
        self.token_at(at, true).map(|(t, _)| t.class)
    }

    /// Says which rule gave the text at a place its colour.
    pub fn why(&mut self, at: u64) -> Option<String> {
        let (t, what) = self.token_at(at, false)?;
        let l = self.language.as_ref()?;
        let file = l.syntax_file.as_deref().unwrap_or("template.star");
        let rule = |n: u16| {
            let r = &l.syntax.rules[n as usize];
            match r.line {
                0 => format!("`{}` in {file}", r.name),
                line => format!("\"{}\" at {file}:{line}", r.name),
            }
        };
        let by = match t.by {
            _ if t.foreign => "a rule of another language".into(),
            By::Rule(n) => rule(n),
            By::Region(n) => format!("being inside {}", rule(n)),
            By::Words => format!("a word list in {file}"),
            By::Identifier => "no rule, it is just a name".into(),
            By::Nothing => "no rule".into(),
        };
        let mut what = what.trim().to_string();
        if what.chars().count() > 30 {
            what = what.chars().take(30).chain(['…']).collect();
        }
        Some(format!("`{what}` is {}, by {by}", t.class.name()))
    }

    /// The names in here, when the syntax file says how to find them.
    pub fn outline(&mut self) -> Option<Arc<Outline>> {
        let h = self.highlighter.as_ref().filter(|h| !h.syntax().defines.is_empty())?;
        let now = self.buffer.revision;
        if self.outline.as_ref().is_none_or(|(r, _)| *r != now) {
            // This has to be over before the next frame.
            if self.buffer.len() > 3 << 20 {
                return None;
            }
            let text = self.buffer.text(0..self.buffer.len());
            self.outline = Some((now, Arc::new(tree::outline(h, &text))));
        }
        self.outline.as_ref().map(|(_, o)| o.clone())
    }

    /// How to draw a line. `exact` means that `text` is what is in the file, byte
    /// for byte.
    pub fn colors(&self, line: u64, text: &str, exact: bool) -> Vec<(Range<usize>, Style)> {
        let mut spans = Spans::new();
        if let (Some(h), Some(s)) = (&self.highlighter, self.states.get(line as usize)) {
            h.line(*s, text, &mut spans);
        }
        let start = if exact { self.buffer.line_start(line) } else { u64::MAX / 2 };
        self.meaning.paint(start, text, spans)
    }

    // ---- moving

    pub fn go(&mut self, to: u64, select: bool) {
        self.cursor = to.min(self.buffer.len());
        if !select {
            self.anchor = self.cursor;
        }
        self.reveal = Reveal::Near;
        self.last_typed = None;
    }

    pub fn go_to_line(&mut self, line: u64, col: u64) {
        let line = line.min(self.buffer.lines() - 1);
        let at = self.buffer.line_start(line) + col;
        self.go(self.buffer.snap(at.min(self.buffer.line_end(line))), false);
        self.goal = None;
        self.reveal = Reveal::Center;
    }

    pub fn select(&mut self, r: Range<u64>) {
        self.anchor = r.start;
        self.cursor = r.end;
        self.goal = None;
        self.reveal = Reveal::Center;
        self.last_typed = None;
    }

    pub fn step(&mut self, m: Move, select: bool) {
        self.goal = None;
        let r = self.selection();
        let to = match m {
            // Without shift, left and right first drop the selection.
            Move::Left if !select && !r.is_empty() => r.start,
            Move::Right if !select && !r.is_empty() => r.end,
            Move::Left => self.buffer.prev(self.cursor),
            Move::Right => self.buffer.next(self.cursor),
            Move::WordLeft => self.word_left(self.cursor),
            Move::WordRight => self.word_right(self.cursor),
            Move::Home => {
                // First to the text, then to the margin.
                let line = self.buffer.line_of(self.cursor);
                let start = self.buffer.line_start(line);
                let text = self.line_text(line);
                let first = start + (text.len() - text.trim_start().len()) as u64;
                if self.cursor == first { start } else { first }
            }
            Move::End => self.buffer.line_end(self.buffer.line_of(self.cursor)),
            Move::Top => 0,
            Move::Bottom => self.buffer.len(),
        };
        self.go(to, select);
    }

    fn word_left(&self, mut at: u64) -> u64 {
        while self.char_before(at).is_some_and(|c| class_of(c) == 0) {
            at = self.buffer.prev(at);
        }
        let k = self.char_before(at).map(class_of);
        let from = at;
        while k.is_some() && from - at < 4096 && self.char_before(at).map(class_of) == k {
            at = self.buffer.prev(at);
        }
        at
    }

    fn word_right(&self, mut at: u64) -> u64 {
        let k = self.char_after(at).map(class_of);
        let from = at;
        while k.is_some() && at - from < 4096 && self.char_after(at).map(class_of) == k {
            at = self.buffer.next(at);
        }
        while k != Some(0)
            && self.char_after(at).is_some_and(|c| class_of(c) == 0 && c != '\n' && c != '\r')
        {
            at = self.buffer.next(at);
        }
        at
    }

    // ---- changing

    /// Replaces `r` and leaves the selection at `after`.
    fn edit(&mut self, r: Range<u64>, text: &str, after: (u64, u64)) {
        if !self.can_edit() {
            return;
        }
        let (from, to) = (self.buffer.line_of(r.start), self.buffer.line_of(r.end));
        let before = self.buffer.lines();
        self.buffer.replace(r, text.as_bytes(), (self.anchor, self.cursor), after);
        let new_to = to + self.buffer.lines() - before;
        self.lines_changed(from as usize, to as usize, new_to as usize);
        (self.anchor, self.cursor) = after;
        self.goal = None;
        self.reveal = Reveal::Near;
    }

    fn replace_selection(&mut self, text: &str) {
        let r = self.selection();
        let end = r.start + text.len() as u64;
        self.edit(r, text, (end, end));
    }

    fn step_done(&mut self) {
        self.buffer.new_group();
        self.last_typed = None;
    }

    /// Text from the clipboard or an input method. Never auto-paired.
    pub fn insert(&mut self, text: &str) {
        self.step_done();
        let text = text.replace("\r\n", "\n");
        let text = if self.buffer.newline() == "\r\n" { text.replace('\n', "\r\n") } else { text };
        self.replace_selection(&text);
        self.step_done();
    }

    pub fn type_text(&mut self, text: &str) {
        // Words typed in one go are undone in one go.
        let running = self
            .last_typed
            .is_some_and(|(when, at)| at == self.cursor && when.elapsed() < Duration::from_secs(2));
        let word_starts = self.char_before(self.cursor).is_none_or(char::is_whitespace)
            && !text.starts_with(char::is_whitespace);
        if !running || word_starts || self.has_selection() {
            self.buffer.new_group();
        }
        let mut chars = text.chars();
        if let (Some(c), None) = (chars.next(), chars.next())
            && self.pair(c)
        {
            self.last_typed = Some((Instant::now(), self.cursor));
            return;
        }
        self.replace_selection(text);
        self.last_typed = Some((Instant::now(), self.cursor));
    }

    /// Brackets and quotes. True when it did all there was to do.
    fn pair(&mut self, c: char) -> bool {
        if self.language.is_none() || self.plain {
            return false;
        }
        let next = self.char_after(self.cursor);
        let r = self.selection();
        if let Some((_, close)) = PAIRS.iter().find(|(o, _)| *o == c) {
            if !r.is_empty() && r.end - r.start < BULK {
                // Wrap what is selected.
                let inner = self.buffer.text(r.clone());
                self.edit(r.clone(), &format!("{c}{inner}{close}"), (r.start + 1, r.end + 1));
                return true;
            }
            if c == *close && next == Some(c) {
                self.go(self.cursor + 1, false);
                return true;
            }
            let open_air = next.is_none_or(|n| n.is_whitespace() || ")]}>,;:".contains(n));
            // A quote right after a word is most likely closing one.
            let quote_in_word = c == *close
                && self.char_before(self.cursor).is_some_and(|b| class_of(b) == 1 || b == c);
            if open_air && !quote_in_word {
                let at = self.cursor + 1;
                self.edit(self.cursor..self.cursor, &format!("{c}{close}"), (at, at));
                return true;
            }
            return false;
        }
        if r.is_empty() && PAIRS.iter().any(|(_, close)| *close == c) {
            if next == Some(c) {
                self.go(self.cursor + 1, false);
                return true;
            }
            // A closing bracket on an empty line lines up with its block.
            let line = self.buffer.line_of(self.cursor);
            let start = self.buffer.line_start(line);
            let lead = self.buffer.text(start..self.cursor);
            if !lead.is_empty() && lead.trim().is_empty() && c != '"' {
                let less = lead.strip_suffix(self.indent()).unwrap_or(&lead).to_string();
                let at = start + less.len() as u64 + 1;
                self.edit(start..self.cursor, &format!("{less}{c}"), (at, at));
                return true;
            }
        }
        false
    }

    /// A new line, indented like the one above or one level deeper.
    pub fn enter(&mut self) {
        self.step_done();
        let nl = self.buffer.newline();
        let at = self.selection().start;
        let start = self.buffer.line_start(self.buffer.line_of(at));
        let before = self.buffer.text(start.max(at.saturating_sub(LONG_LINE))..at);
        let lead: String = before.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        let last = before.trim_end().chars().last();
        let next = self.char_after(self.selection().end);
        let opens = last.is_some_and(|c| "([{:".contains(c)) && self.language.is_some();
        let mut text = format!("{nl}{lead}");
        if opens {
            text.push_str(self.indent());
        }
        let cursor = at + text.len() as u64;
        // Between brackets, the closing one gets a line of its own.
        let closes = [('(', ')'), ('[', ']'), ('{', '}')]
            .iter()
            .any(|(o, c)| last == Some(*o) && next == Some(*c));
        if opens && closes {
            text.push_str(&format!("{nl}{lead}"));
        }
        self.edit(self.selection(), &text, (cursor, cursor));
        self.step_done();
    }

    pub fn backspace(&mut self, word: bool) {
        if self.has_selection() {
            self.step_done();
            self.replace_selection("");
            return;
        }
        let at = self.cursor;
        let mut r = if word { self.word_left(at)..at } else { self.buffer.prev(at)..at };
        if !word {
            let (before, after) = (self.char_before(at), self.char_after(at));
            let col = self.line_col(at).1;
            let lead = self.buffer.text(at - col.min(LONG_LINE)..at);
            let n = self.indent().len();
            if PAIRS.iter().any(|(o, c)| before == Some(*o) && after == Some(*c))
                && self.language.is_some()
            {
                r.end += 1;
            } else if n > 0 && !lead.is_empty() && lead.bytes().all(|b| b == b' ') {
                // Inside indentation, go back a whole level.
                r.start = at - ((lead.len() - 1) % n + 1) as u64;
            }
        }
        if self
            .last_typed
            .is_none_or(|(when, c)| c != at || when.elapsed() > Duration::from_secs(2))
            || word
        {
            self.buffer.new_group();
        }
        self.edit(r.clone(), "", (r.start, r.start));
        self.last_typed = Some((Instant::now(), self.cursor));
    }

    pub fn delete(&mut self, word: bool) {
        self.step_done();
        if self.has_selection() {
            self.replace_selection("");
            return;
        }
        let at = self.cursor;
        let end = if word { self.word_right(at) } else { self.buffer.next(at) };
        self.edit(at..end, "", (at, at));
    }

    /// The lines the selection touches.
    fn lines(&self) -> (u64, u64) {
        let r = self.selection();
        let (a, b) = (self.buffer.line_of(r.start), self.buffer.line_of(r.end));
        // A selection ending at the start of a line does not mean that line.
        if b > a && r.end == self.buffer.line_start(b) { (a, b - 1) } else { (a, b) }
    }

    /// Rewrites the selected lines and keeps them selected.
    fn each_line(&mut self, f: impl Fn(&str) -> String) {
        let (a, b) = self.lines();
        let r = self.buffer.line_start(a)..self.buffer.line_end(b);
        if r.end - r.start > BULK || !self.can_edit() {
            return;
        }
        let old = self.buffer.text(r.clone());
        let new = old.split('\n').map(&f).collect::<Vec<_>>().join("\n");
        if new == old {
            return;
        }
        self.step_done();
        let after = if a == b && !self.has_selection() {
            let at = (self.cursor + new.len() as u64).saturating_sub(old.len() as u64);
            let at = at.clamp(r.start, r.start + new.len() as u64);
            (at, at)
        } else {
            (r.start, r.start + new.len() as u64)
        };
        self.edit(r, &new, after);
        self.step_done();
    }

    pub fn tab(&mut self) {
        let (a, b) = self.lines();
        if self.has_selection() && a != b {
            return self.indent_lines();
        }
        self.step_done();
        let unit = self.indent().to_string();
        let col = self.line_col(self.selection().start).1 as usize;
        // Spaces up to the next stop, or one tab.
        let text = if unit.starts_with('\t') {
            unit
        } else {
            " ".repeat(unit.len() - col % unit.len().max(1))
        };
        self.replace_selection(&text);
    }

    pub fn indent_lines(&mut self) {
        let unit = self.indent().to_string();
        self.each_line(|l| if l.trim().is_empty() { l.into() } else { format!("{unit}{l}") });
    }

    pub fn dedent_lines(&mut self) {
        let unit = self.indent().to_string();
        self.each_line(|l| {
            let lead = l.len() - l.trim_start_matches(' ').len();
            let cut = if l.starts_with('\t') { 1 } else { lead.min(unit.len()) };
            l[cut..].to_string()
        });
    }

    pub fn toggle_comment(&mut self) {
        let Some(mark) = self.language.as_ref().map(|l| l.syntax.line_comment.clone()) else {
            return;
        };
        if mark.is_empty() {
            return;
        }
        let (a, b) = self.lines();
        let r = self.buffer.line_start(a)..self.buffer.line_end(b);
        if r.end - r.start > BULK {
            return;
        }
        let text = self.buffer.text(r);
        let filled = || text.split('\n').filter(|l| !l.trim().is_empty());
        let all = filled().all(|l| l.trim_start().starts_with(&mark));
        let margin = filled().map(|l| l.len() - l.trim_start().len()).min().unwrap_or(0);
        self.each_line(|l| {
            if l.trim().is_empty() {
                l.into()
            } else if all {
                let (lead, rest) = l.split_at(l.len() - l.trim_start().len());
                let rest = &rest[mark.len()..];
                format!("{lead}{}", rest.strip_prefix(' ').unwrap_or(rest))
            } else {
                format!("{}{mark} {}", &l[..margin], &l[margin..])
            }
        });
    }

    pub fn move_lines(&mut self, down: bool) {
        let (a, b) = self.lines();
        let last = self.buffer.lines() - 1;
        if (down && b >= last) || (!down && a == 0) {
            return;
        }
        let block = self.buffer.line_start(a)..self.buffer.line_end(b);
        let next = if down { b + 1 } else { a - 1 };
        let other = self.buffer.line_start(next)..self.buffer.line_end(next);
        if block.end - block.start + other.end - other.start > BULK {
            return;
        }
        self.step_done();
        let nl = self.buffer.newline();
        let (mine, theirs) = (self.buffer.text(block.clone()), self.buffer.text(other.clone()));
        let (r, text, shift) = match down {
            true => (
                block.start..other.end,
                format!("{theirs}{nl}{mine}"),
                (theirs.len() + nl.len()) as i64,
            ),
            false => (
                other.start..block.end,
                format!("{mine}{nl}{theirs}"),
                -((theirs.len() + nl.len()) as i64),
            ),
        };
        let to = |x: u64| x.saturating_add_signed(shift);
        self.edit(r, &text, (to(self.anchor), to(self.cursor)));
        self.step_done();
    }

    pub fn duplicate_lines(&mut self) {
        let (a, b) = self.lines();
        let r = self.buffer.line_start(a)..self.buffer.line_end(b);
        if r.end - r.start > BULK {
            return;
        }
        self.step_done();
        let text = format!("{}{}", self.buffer.newline(), self.buffer.text(r.clone()));
        let n = text.len() as u64;
        self.edit(r.end..r.end, &text, (self.anchor + n, self.cursor + n));
        self.step_done();
    }

    /// Selects whole lines, line break included. For cutting without a selection.
    pub fn select_line(&mut self) {
        let (a, b) = self.lines();
        self.anchor = self.buffer.line_start(a);
        self.cursor = self.buffer.line_start(b + 1);
    }

    pub fn cut(&mut self) -> Option<String> {
        if !self.can_edit() {
            return None;
        }
        self.step_done();
        if !self.has_selection() {
            self.select_line();
        }
        let text = self.selected_text()?;
        self.replace_selection("");
        self.step_done();
        Some(text)
    }

    pub fn undo(&mut self) {
        let sel = self.buffer.undo();
        self.restored(sel);
    }

    pub fn redo(&mut self) {
        let sel = self.buffer.redo();
        self.restored(sel);
    }

    fn restored(&mut self, sel: Option<(u64, u64)>) {
        if let Some((a, c)) = sel {
            // The change can start anywhere, so forget all colours past the top.
            self.forget_colors();
            (self.anchor, self.cursor) = (a, c);
            self.reveal = Reveal::Near;
        }
        self.step_done();
    }

    /// Replaces a match as one undo step, leaving it selected.
    pub fn replace_range(&mut self, r: Range<u64>, text: &str) {
        self.step_done();
        let end = r.start + text.len() as u64;
        self.edit(r, text, (end, end));
        self.step_done();
    }

    /// Makes several changes as one undo step. They are in order, and none of them
    /// overlap.
    pub fn apply(&mut self, edits: &[Edit]) {
        self.step_done();
        let mut at = self.cursor;
        for e in edits.iter().rev() {
            let (old, new) = (e.at.end - e.at.start, e.text.len() as u64);
            if e.at.end <= at {
                at = at - old + new;
            } else if e.at.start < at {
                at = e.at.start + new;
            }
            self.edit(e.at.clone(), &e.text, (at, at));
        }
        self.step_done();
    }

    /// Swaps the whole text for `new`, touching only the part that differs, so
    /// the cursor and undo history keep making sense.
    pub fn replace_all(&mut self, new: &str) {
        let old = self.buffer.read(0..self.buffer.len());
        let new = new.as_bytes();
        let front = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        let most = old.len().min(new.len()) - front;
        let back =
            old.iter().rev().zip(new.iter().rev()).take(most).take_while(|(a, b)| a == b).count();
        let (mut a, mut b) = (front, back);
        // Stay on character boundaries.
        while a > 0 && new.get(a).is_some_and(|c| c & 0xc0 == 0x80) {
            a -= 1;
        }
        while b > 0 && new[new.len() - b] & 0xc0 == 0x80 {
            b -= 1;
        }
        if a + b >= new.len() && a + b >= old.len() {
            return;
        }
        let (line, col) = self.line_col(self.cursor);
        self.step_done();
        let text = String::from_utf8_lossy(&new[a..new.len() - b]).into_owned();
        self.edit(a as u64..(old.len() - b) as u64, &text, (self.anchor, self.cursor));
        let line = line.min(self.buffer.lines() - 1);
        let at = (self.buffer.line_start(line) + col).min(self.buffer.line_end(line));
        self.cursor = self.buffer.snap(at);
        self.anchor = self.cursor;
        self.step_done();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` is the cursor, `^` the other end of the selection.
    fn doc(text: &str) -> Doc {
        let find = |c| text.find(c);
        let mut cursor = find('|').expect("a cursor") as u64;
        let mut anchor = find('^').map_or(cursor, |a| a as u64);
        if find('^').is_some() {
            if anchor < cursor { cursor -= 1 } else { anchor -= 1 }
        }
        let mut d = Doc::untitled(0);
        d.buffer = Buffer::from_bytes(text.replace(['|', '^'], "").into_bytes());
        let t = include_str!("../../../templates/proj_templates/rust/template.star");
        let t = skedit_core::template::Template::parse(t).unwrap();
        let mut l = t.languages[0].clone();
        let s = include_str!("../../../templates/proj_templates/rust/rust.syntax.star");
        l.syntax = Arc::new(skedit_core::syntax::Syntax::parse(s).unwrap().0);
        d.set_language(Some(&l), 1 << 20, &Arc::default());
        (d.anchor, d.cursor) = (anchor, cursor);
        d
    }

    fn show(d: &Doc) -> String {
        let mut s = d.buffer.text(0..d.buffer.len());
        s.insert(d.cursor as usize, '|');
        if d.has_selection() {
            let shift = usize::from(d.anchor > d.cursor);
            s.insert(d.anchor as usize + shift, '^');
        }
        s
    }

    fn after(text: &str, f: impl FnOnce(&mut Doc)) -> String {
        let mut d = doc(text);
        f(&mut d);
        show(&d)
    }

    /// After every edit, the states have to be what a fresh look would say.
    #[test]
    fn colours_survive_edits() {
        let mut d = doc("fn a() {}\n|\nlet x = 1;\n/* one\ntwo */\nfn b() {}\n\"s\"\n");
        let bits = ["\"", "/*", "*/", "\n", "x", "\n\n", "r#\"", "\"#", "//", ""];
        let mut seed = 7u64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 9) % n
        };
        for _ in 0..3000 {
            let len = d.buffer.len();
            let a = next(len + 1);
            let b = (a + next(12)).min(len);
            let text = bits[next(bits.len() as u64) as usize];
            d.edit(a..b, text, (a, a));
            // Only what is on the screen is looked at between two edits.
            let last = d.buffer.lines() - 1;
            d.prepare_colors(next(last + 1));
            if next(3) == 0 {
                d.prepare_colors(last);
                let kept = d.states.clone();
                d.forget_colors();
                d.prepare_colors(last);
                let fresh = |s: &[State]| s[..=last as usize].to_vec();
                assert_eq!(fresh(&kept), fresh(&d.states));
            }
            if len > 400 {
                d.edit(50..len, "", (0, 0));
            }
        }
    }

    #[test]
    fn enter_indents() {
        assert_eq!(after("fn a() {|}", Doc::enter), "fn a() {\n    |\n}");
        assert_eq!(after("  x;|", Doc::enter), "  x;\n  |");
        assert_eq!(after("  if x {|", Doc::enter), "  if x {\n      |");
        assert_eq!(after("a\r\n  b|", Doc::enter), "a\r\n  b\r\n  |");
    }

    #[test]
    fn brackets_come_in_pairs() {
        let t = |s: &'static str| {
            move |d: &mut Doc| s.chars().for_each(|c| d.type_text(&c.to_string()))
        };
        assert_eq!(after("|", t("f(\"a\")")), "f(\"a\")|");
        assert_eq!(after("|x", t("(")), "(|x");
        assert_eq!(after("^abc|", t("[")), "[^abc|]");
        assert_eq!(after("{\n    |", t("}")), "{\n}|");
        assert_eq!(after("don|", t("\"")), "don\"|");
        assert_eq!(after("(|)", |d| d.backspace(false)), "|");
    }

    #[test]
    fn backspace_respects_indentation() {
        assert_eq!(after("        |x", |d| d.backspace(false)), "    |x");
        assert_eq!(after("      |x", |d| d.backspace(false)), "    |x");
        assert_eq!(after("foo bar|", |d| d.backspace(true)), "foo |");
        assert_eq!(after("a🦆|", |d| d.backspace(false)), "a|");
    }

    #[test]
    fn line_operations() {
        assert_eq!(after("^a\n\nb|\nc", Doc::indent_lines), "^    a\n\n    b|\nc");
        assert_eq!(after("^    a\n  b|", Doc::dedent_lines), "^a\nb|");
        assert_eq!(after("  ^a\n    b|", Doc::toggle_comment), "^  // a\n  //   b|");
        assert_eq!(after("  // a|", Doc::toggle_comment), "  a|");
        assert_eq!(after("a\nb|\nc", |d| d.move_lines(true)), "a\nc\nb|");
        assert_eq!(after("a\nb|\nc", |d| d.move_lines(false)), "b|\na\nc");
        assert_eq!(after("a\nb|", |d| d.move_lines(true)), "a\nb|");
        assert_eq!(after("a|b\nc", Doc::duplicate_lines), "ab\na|b\nc");
        assert_eq!(after("a\nb|b\nc", |d| drop(d.cut())), "a\n|c");
    }

    #[test]
    fn words_and_home() {
        assert_eq!(after("foo_1.bar|", |d| d.step(Move::WordLeft, false)), "foo_1.|bar");
        assert_eq!(after("|foo  bar", |d| d.step(Move::WordRight, false)), "foo  |bar");
        assert_eq!(after("  ab|", |d| d.step(Move::Home, false)), "  |ab");
        assert_eq!(after("  |ab", |d| d.step(Move::Home, false)), "|  ab");
        assert_eq!(doc("a.foo|.b").word_at(5), 2..5);
        assert_eq!(doc("f(a[0]|)").brackets(), Some((6, 1)));
        assert_eq!(doc("|(a(b))").brackets(), Some((0, 5)));
    }

    #[test]
    fn typing_undoes_a_word_at_a_time() {
        let mut d = doc("|");
        "let it be".chars().for_each(|c| d.type_text(&c.to_string()));
        d.undo();
        assert_eq!(show(&d), "let it |");
        d.undo();
        assert_eq!(show(&d), "let |");
        d.redo();
        assert_eq!(show(&d), "let it |");
    }

    #[test]
    fn replacing_everything_is_a_small_edit() {
        let mut d = doc("a = 1\nb  =  2|\nc = 3\n");
        d.replace_all("a = 1\nb = 2\nc = 3\n");
        assert_eq!(show(&d), "a = 1\nb = 2|\nc = 3\n");
        d.undo();
        assert_eq!(show(&d), "a = 1\nb  =  2|\nc = 3\n");
        let mut same = doc("x|\n");
        same.replace_all("x\n");
        assert!(!same.buffer.is_dirty());
    }

    #[test]
    fn utf16_positions() {
        let d = doc("å🦆x|");
        let p = d.lsp_pos(6, false);
        assert_eq!((p.line, p.col), (0, 3));
        assert_eq!(d.offset_of(p, false), 6);
        assert_eq!(d.offset_of(lsp::Pos { line: 9, col: 99 }, true), 7);
    }
}

//! The text of an open file, of any size.
//!
//! A piece table: the original file is never modified, new text goes to an
//! append-only side buffer, and a list of pieces says what comes from where.
//! Large originals stay on disk and are read a page at a time, so memory use
//! depends on what you look at, not on what you open.
//!
//! Positions are byte offsets. Bytes that are not UTF-8 survive untouched.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const PAGE: u64 = 64 * 1024;
const CACHED_PAGES: usize = 256;
/// Files up to this size are simply read into memory.
const IN_MEMORY: u64 = 16 * 1024 * 1024;

fn newlines(b: &[u8]) -> u64 {
    // Counting in small blocks with a `u8` tally lets the compiler vectorise it.
    b.chunks(255).map(|c| u64::from(c.iter().fold(0u8, |n, &b| n + u8::from(b == b'\n')))).sum()
}

#[cfg(unix)]
fn read_at(f: &File, buf: &mut [u8], at: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(f, buf, at)
}

#[cfg(windows)]
fn read_at(f: &File, mut buf: &mut [u8], mut at: u64) -> io::Result<()> {
    while !buf.is_empty() {
        let n = std::os::windows::fs::FileExt::seek_read(f, buf, at)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf = &mut buf[n..];
        at += n as u64;
    }
    Ok(())
}

/// Newlines before each page, plus the total at the end.
type Index = Vec<u64>;

/// By page number: when it was last used, and what is in it.
type Pages = HashMap<u64, (u64, Rc<[u8]>)>;

enum Store {
    Memory(Vec<u8>),
    Disk { file: File, pages: RefCell<Pages>, clock: RefCell<u64> },
}

struct Original {
    store: Store,
    len: u64,
    index: Index,
    /// Filled by a background thread while a large file is being measured.
    pending: Option<Arc<Mutex<Progress>>>,
    failed: RefCell<Option<String>>,
}

#[derive(Default)]
struct Progress {
    index: Index,
    done: bool,
}

impl Original {
    fn page(&self, n: u64) -> Rc<[u8]> {
        let start = n * PAGE;
        let len = PAGE.min(self.len.saturating_sub(start)) as usize;
        match &self.store {
            Store::Memory(b) => b[start as usize..start as usize + len].into(),
            Store::Disk { file, pages, clock } => {
                let mut pages = pages.borrow_mut();
                let mut clock = clock.borrow_mut();
                *clock += 1;
                if let Some((used, page)) = pages.get_mut(&n) {
                    *used = *clock;
                    return page.clone();
                }
                let mut buf = vec![0; len];
                if let Err(e) = read_at(file, &mut buf, start) {
                    // The file shrank or the disk went away. Say so, carry on.
                    buf.fill(b'?');
                    *self.failed.borrow_mut() = Some(e.to_string());
                }
                if pages.len() >= CACHED_PAGES
                    && let Some(oldest) = pages.iter().min_by_key(|(_, (u, _))| *u).map(|(k, _)| *k)
                {
                    pages.remove(&oldest);
                }
                let page: Rc<[u8]> = buf.into();
                pages.insert(n, (*clock, page.clone()));
                page
            }
        }
    }

    fn read(&self, range: Range<u64>, out: &mut Vec<u8>) {
        if let Store::Memory(b) = &self.store {
            out.extend_from_slice(&b[range.start as usize..range.end as usize]);
            return;
        }
        let mut at = range.start;
        while at < range.end {
            let n = at / PAGE;
            let page = self.page(n);
            let from = (at - n * PAGE) as usize;
            let to = ((range.end - n * PAGE).min(page.len() as u64)) as usize;
            if from >= to {
                break;
            }
            out.extend_from_slice(&page[from..to]);
            at = n * PAGE + to as u64;
        }
    }

    /// Calls `f` with the bytes of `range` that lie in page `n`.
    fn in_page<T>(&self, n: u64, range: Range<u64>, f: impl FnOnce(&[u8]) -> T) -> T {
        let base = n * PAGE;
        let clip = |x: u64| (x.clamp(base, base + PAGE).min(self.len) - base) as usize;
        match &self.store {
            Store::Memory(b) => {
                f(&b[base as usize + clip(range.start)..base as usize + clip(range.end)])
            }
            Store::Disk { .. } => f(&self.page(n)[clip(range.start)..clip(range.end)]),
        }
    }

    fn newlines_before(&self, at: u64) -> u64 {
        let n = at / PAGE;
        let base = self.index[n as usize];
        if at == n * PAGE { base } else { base + self.in_page(n, n * PAGE..at, newlines) }
    }

    /// Offset of the newline with `n` newlines before it in the whole original.
    fn newline(&self, n: u64) -> Option<u64> {
        let page = self.index.partition_point(|&c| c <= n).checked_sub(1)?;
        let mut left = n - self.index[page];
        let base = page as u64 * PAGE;
        if base >= self.len {
            return None;
        }
        self.in_page(page as u64, base..base + PAGE, |b| {
            b.iter().position(|&c| {
                let hit = c == b'\n' && left == 0;
                left -= u64::from(c == b'\n' && left > 0);
                hit
            })
        })
        .map(|i| base + i as u64)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Src {
    Original,
    Added,
}

#[derive(Clone, Copy, Debug)]
struct Piece {
    src: Src,
    start: u64,
    len: u64,
    newlines: u64,
}

/// A selection: where it started, and where the cursor is.
pub type Selection = (u64, u64);

struct Edit {
    id: u64,
    group: u64,
    at: u64,
    removed: Vec<Piece>,
    inserted: Vec<Piece>,
    before: Selection,
    after: Selection,
}

pub struct Buffer {
    original: Original,
    added: Vec<u8>,
    pieces: Vec<Piece>,
    /// Offset and newline count at the start of each piece, and at the end.
    sums: Vec<(u64, u64)>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    group: u64,
    next_id: u64,
    saved_id: u64,
    /// Goes up with every change.
    pub revision: u64,
    crlf: bool,
    /// Which buffer this is. Reading a file again makes a new one.
    id: u64,
    changes: Vec<Change>,
    /// Changes so old that nobody needs them.
    forgotten: u64,
    saved_clock: u64,
}

/// What happened to the text, for whoever keeps places in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Change {
    pub at: u64,
    pub removed: u64,
    pub added: u64,
}

const MOST_CHANGES: usize = 100_000;
static NEXT: AtomicU64 = AtomicU64::new(1);

pub enum Search {
    Found(Range<u64>),
    /// Not yet. Call again from here.
    Continue(u64),
    NotFound,
}

fn total(p: &[Piece]) -> u64 {
    p.iter().map(|p| p.len).sum()
}

impl Buffer {
    pub fn from_bytes(bytes: Vec<u8>) -> Buffer {
        let mut index = vec![0];
        let mut n = 0;
        for page in bytes.chunks(PAGE as usize) {
            n += newlines(page);
            index.push(n);
        }
        let len = bytes.len() as u64;
        Buffer::new(Original {
            store: Store::Memory(bytes),
            len,
            index,
            pending: None,
            failed: RefCell::new(None),
        })
    }

    pub fn open(path: &Path) -> io::Result<Buffer> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        if len <= IN_MEMORY {
            // Not `len`-exact on purpose: files in /proc claim to be empty.
            return Ok(Buffer::from_bytes(fs::read(path)?));
        }
        Buffer::open_paged(file, len)
    }

    fn open_paged(file: File, len: u64) -> io::Result<Buffer> {
        let progress = Arc::new(Mutex::new(Progress { index: vec![0], done: false }));
        let (reader, theirs) = (file.try_clone()?, progress.clone());
        std::thread::spawn(move || {
            let mut buf = vec![0; (PAGE * 32) as usize];
            let (mut at, mut n) = (0, 0);
            while at < len {
                let want = (buf.len() as u64).min(len - at) as usize;
                if read_at(&reader, &mut buf[..want], at).is_err() {
                    // Pages that cannot be read show up as `?` later on.
                    buf[..want].fill(b'?');
                }
                let counts: Index = buf[..want]
                    .chunks(PAGE as usize)
                    .map(|page| {
                        n += newlines(page);
                        n
                    })
                    .collect();
                at += want as u64;
                let Ok(mut p) = theirs.lock() else { return };
                p.index.extend(counts);
                // Nobody is waiting for us any more.
                if Arc::strong_count(&theirs) == 1 {
                    return;
                }
            }
            if let Ok(mut p) = theirs.lock() {
                p.done = true;
            }
        });
        let store = Store::Disk { file, pages: RefCell::default(), clock: RefCell::new(0) };
        let mut b = Buffer::new(Original {
            store,
            len,
            index: vec![0],
            pending: Some(progress),
            failed: RefCell::new(None),
        });
        b.poll();
        Ok(b)
    }

    fn new(original: Original) -> Buffer {
        let mut b = Buffer {
            original,
            added: vec![],
            pieces: vec![],
            sums: vec![],
            undo: vec![],
            redo: vec![],
            group: 0,
            next_id: 1,
            saved_id: 0,
            revision: 0,
            crlf: false,
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            changes: vec![],
            forgotten: 0,
            saved_clock: 0,
        };
        b.reset_pieces();
        let head = b.read(0..b.len().min(PAGE));
        let nl = head.iter().position(|&c| c == b'\n');
        b.crlf = nl.is_some_and(|i| i > 0 && head[i - 1] == b'\r');
        b
    }

    fn reset_pieces(&mut self) {
        let o = &self.original;
        let len = o.len.min((o.index.len() as u64 - 1) * PAGE);
        let newlines = o.index[o.index.len() - 1];
        self.pieces = vec![Piece { src: Src::Original, start: 0, len, newlines }];
        self.pieces.retain(|p| p.len > 0);
        self.sum();
    }

    /// Picks up progress on a large file. True while there is more to come.
    pub fn poll(&mut self) -> bool {
        let Some(pending) = &self.original.pending else { return false };
        let done = {
            let Ok(p) = pending.lock() else { return false };
            let have = self.original.index.len();
            self.original.index.extend_from_slice(&p.index[have.min(p.index.len())..]);
            p.done
        };
        if done {
            self.original.pending = None;
        }
        self.reset_pieces();
        !done
    }

    /// How much of a large file has been measured, from 0 to 1. `None` when it
    /// is all there. Until then the buffer is read-only.
    pub fn loading(&self) -> Option<f32> {
        self.original.pending.as_ref()?;
        Some(self.len() as f32 / self.original.len.max(1) as f32)
    }

    /// Set when part of the file could not be read.
    pub fn read_error(&self) -> Option<String> {
        self.original.failed.borrow().clone()
    }

    fn sum(&mut self) {
        self.sums.clear();
        let (mut at, mut nl) = (0, 0);
        self.sums.push((0, 0));
        for p in &self.pieces {
            at += p.len;
            nl += p.newlines;
            self.sums.push((at, nl));
        }
    }

    pub fn len(&self) -> u64 {
        self.sums[self.sums.len() - 1].0
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Always at least one.
    pub fn lines(&self) -> u64 {
        self.sums[self.sums.len() - 1].1 + 1
    }

    pub fn newline(&self) -> &'static str {
        if self.crlf { "\r\n" } else { "\n" }
    }

    fn count(&self, p: &Piece) -> u64 {
        match p.src {
            Src::Added => newlines(&self.added[p.start as usize..(p.start + p.len) as usize]),
            Src::Original => {
                let o = &self.original;
                o.newlines_before(p.start + p.len) - o.newlines_before(p.start)
            }
        }
    }

    /// The piece containing `at`. At the very end, the last one.
    fn piece_at(&self, at: u64) -> usize {
        let i = self.sums.partition_point(|&(start, _)| start <= at) - 1;
        i.min(self.pieces.len().saturating_sub(1))
    }

    pub fn read(&self, range: Range<u64>) -> Vec<u8> {
        let end = range.end.min(self.len());
        let mut at = range.start;
        let mut out = Vec::with_capacity(end.saturating_sub(at) as usize);
        if at >= end {
            return out;
        }
        for i in self.piece_at(at)..self.pieces.len() {
            let (p, base) = (&self.pieces[i], self.sums[i].0);
            if base >= end {
                break;
            }
            let from = p.start + (at - base);
            let to = p.start + (end - base).min(p.len);
            match p.src {
                Src::Added => out.extend_from_slice(&self.added[from as usize..to as usize]),
                Src::Original => self.original.read(from..to, &mut out),
            }
            at = base + (to - p.start);
        }
        out
    }

    /// Text for showing or copying. Bytes that are not UTF-8 become `�`.
    pub fn text(&self, range: Range<u64>) -> String {
        String::from_utf8(self.read(range))
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    }

    /// Which line `at` is on, counting from zero.
    pub fn line_of(&self, at: u64) -> u64 {
        let at = at.min(self.len());
        if self.pieces.is_empty() {
            return 0;
        }
        let i = self.piece_at(at);
        let (p, (base, nl)) = (&self.pieces[i], self.sums[i]);
        nl + self.count(&Piece { len: at - base, ..*p })
    }

    /// Where line `n` starts. Past the end, the end of the text.
    pub fn line_start(&self, n: u64) -> u64 {
        if n == 0 {
            return 0;
        }
        // Looking for the newline that ends line `n - 1`.
        let i = self.sums.partition_point(|&(_, nl)| nl < n) - 1;
        let Some(p) = self.pieces.get(i) else { return self.len() };
        let (base, nl) = self.sums[i];
        let mut skip = n - 1 - nl;
        let hit = match p.src {
            Src::Added => {
                let b = &self.added[p.start as usize..(p.start + p.len) as usize];
                let pos = b.iter().position(|&c| {
                    let hit = c == b'\n' && skip == 0;
                    skip -= u64::from(c == b'\n' && skip > 0);
                    hit
                });
                pos.map(|i| i as u64)
            }
            Src::Original => {
                let before = self.original.newlines_before(p.start);
                self.original.newline(before + skip).map(|at| at - p.start)
            }
        };
        hit.map_or(self.len(), |i| base + i + 1)
    }

    /// Where line `n` ends, not counting its line break.
    pub fn line_end(&self, n: u64) -> u64 {
        if n + 1 >= self.lines() {
            return self.len();
        }
        let end = self.line_start(n + 1) - 1;
        let cr = end > self.line_start(n) && self.read(end - 1..end) == b"\r";
        end - u64::from(cr)
    }

    /// The start of the character before `at`. A `\r\n` counts as one.
    pub fn prev(&self, at: u64) -> u64 {
        let from = at.saturating_sub(4);
        let b = self.read(from..at);
        if b.ends_with(b"\r\n") {
            return at - 2;
        }
        // Step back over continuation bytes, if they form a whole character.
        for n in 1..=b.len() {
            let tail = &b[b.len() - n..];
            if std::str::from_utf8(tail).is_ok_and(|s| s.chars().count() == 1) {
                return at - n as u64;
            }
        }
        at.saturating_sub(1)
    }

    /// The end of the character at `at`.
    pub fn next(&self, at: u64) -> u64 {
        let b = self.read(at..at + 4);
        if b.starts_with(b"\r\n") {
            return at + 2;
        }
        at + char_len(&b) as u64
    }

    /// Moves `at` back to the start of the character it is in.
    pub fn snap(&self, at: u64) -> u64 {
        let at = at.min(self.len());
        let from = at.saturating_sub(3);
        let b = self.read(from..at + 1);
        let i = (at - from) as usize;
        if i >= b.len() || b[i] & 0xc0 != 0x80 {
            return at;
        }
        let start = (0..i).rev().find(|&j| b[j] & 0xc0 != 0x80);
        start.map_or(at, |j| from + j as u64)
    }

    /// Which text this is: a number for the buffer, and one that goes up with
    /// every change.
    pub fn clock(&self) -> (u64, u64) {
        (self.id, self.forgotten + self.changes.len() as u64)
    }

    /// What the clock was when the file was read or written.
    pub fn saved_clock(&self) -> u64 {
        self.saved_clock
    }

    /// All changes since then. None when that was too long ago.
    pub fn since(&self, clock: u64) -> Option<&[Change]> {
        self.changes.get(clock.checked_sub(self.forgotten)? as usize..)
    }

    fn splice(&mut self, at: u64, len: u64, new: &[Piece]) -> Vec<Piece> {
        if self.changes.len() >= MOST_CHANGES {
            self.changes.drain(..MOST_CHANGES / 2);
            self.forgotten += MOST_CHANGES as u64 / 2;
        }
        self.changes.push(Change { at, removed: len, added: total(new) });
        let mut out: Vec<Piece> = Vec::with_capacity(self.pieces.len() + new.len() + 1);
        let mut removed = Vec::new();
        let end = at + len;
        let mut placed = false;
        for (i, p) in self.pieces.iter().enumerate() {
            let (a, b) = (self.sums[i].0, self.sums[i + 1].0);
            let part = |from: u64, to: u64| {
                let mut q = Piece { start: p.start + (from - a), len: to - from, ..*p };
                if q.len != p.len {
                    q.newlines = self.count(&q);
                }
                q
            };
            if a < at {
                out.push(part(a, b.min(at)));
            }
            if b > at && !placed || (b == at && len == 0 && !placed) {
                out.extend_from_slice(new);
                placed = true;
            }
            if a.max(at) < b.min(end) {
                removed.push(part(a.max(at), b.min(end)));
            }
            if b > end {
                out.push(part(a.max(end), b));
            }
        }
        if !placed {
            out.extend_from_slice(new);
        }
        // Join pieces that follow on from each other, so typing stays cheap.
        self.pieces.clear();
        for p in out {
            match self.pieces.last_mut() {
                Some(q) if q.src == p.src && q.start + q.len == p.start => {
                    q.len += p.len;
                    q.newlines += p.newlines;
                }
                _ => self.pieces.push(p),
            }
        }
        self.sum();
        self.revision += 1;
        removed
    }

    /// Starts a new undo step. Edits made until the next call are undone together.
    pub fn new_group(&mut self) {
        self.group += 1;
    }

    /// Replaces `range` with `text`. The selections are what undo and redo will
    /// restore.
    pub fn replace(&mut self, range: Range<u64>, text: &[u8], before: Selection, after: Selection) {
        if self.loading().is_some() || (range.is_empty() && text.is_empty()) {
            return;
        }
        let mut inserted = Vec::new();
        if !text.is_empty() {
            let start = self.added.len() as u64;
            self.added.extend_from_slice(text);
            let newlines = newlines(text);
            inserted.push(Piece { src: Src::Added, start, len: text.len() as u64, newlines });
        }
        let removed = self.splice(range.start, range.end - range.start, &inserted);
        self.redo.clear();
        let (id, group) = (self.next_id, self.group);
        self.next_id += 1;
        self.undo.push(Edit { id, group, at: range.start, removed, inserted, before, after });
    }

    pub fn undo(&mut self) -> Option<Selection> {
        let group = self.undo.last()?.group;
        let mut sel = None;
        while let Some(e) = self.undo.pop_if(|e| e.group == group) {
            self.splice(e.at, total(&e.inserted), &e.removed);
            sel = Some(e.before);
            self.redo.push(e);
        }
        sel
    }

    pub fn redo(&mut self) -> Option<Selection> {
        let group = self.redo.last()?.group;
        let mut sel = None;
        while let Some(e) = self.redo.pop_if(|e| e.group == group) {
            self.splice(e.at, total(&e.removed), &e.inserted);
            sel = Some(e.after);
            self.undo.push(e);
        }
        sel
    }

    fn state_id(&self) -> u64 {
        self.undo.last().map_or(0, |e| e.id)
    }

    pub fn is_dirty(&self) -> bool {
        self.state_id() != self.saved_id
    }

    /// Writes the text out piece by piece and swaps it into place, so neither a
    /// crash nor a full disk can damage the file.
    pub fn save(&mut self, path: &Path) -> io::Result<()> {
        if self.loading().is_some() {
            return Err(io::Error::other("still loading"));
        }
        let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let dir = path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(dir)?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let tmp = dir.join(format!(".{name}.skedit-{}", std::process::id()));
        let write = || -> io::Result<()> {
            let mut out = File::create(&tmp)?;
            let mut at = 0;
            while at < self.len() {
                let end = (at + 1024 * 1024).min(self.len());
                out.write_all(&self.read(at..end))?;
                at = end;
            }
            if let Some(e) = self.read_error() {
                return Err(io::Error::other(format!("the original could not be read: {e}")));
            }
            if let Ok(m) = fs::metadata(&path) {
                out.set_permissions(m.permissions())?;
            }
            out.sync_all()?;
            fs::rename(&tmp, &path)
        };
        let result = write();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        } else {
            self.saved_id = self.state_id();
            self.saved_clock = self.clock().1;
        }
        result
    }

    /// Looks for `needle` from `from`, reading at most `budget` bytes.
    pub fn find(&self, needle: &str, from: u64, ignore_case: bool, budget: u64) -> Search {
        let fold = |b: &mut Vec<u8>| {
            if ignore_case {
                b.make_ascii_lowercase();
            }
        };
        let mut want = needle.as_bytes().to_vec();
        fold(&mut want);
        let Some(&first) = want.first() else { return Search::NotFound };
        let (mut at, stop) = (from, from.saturating_add(budget));
        while at < self.len() {
            if at >= stop {
                return Search::Continue(at);
            }
            let chunk = 1024 * 1024;
            let mut b = self.read(at..at + chunk + want.len() as u64 - 1);
            fold(&mut b);
            let mut i = 0;
            while let Some(j) = b[i..].iter().position(|&c| c == first) {
                i += j;
                if b[i..].starts_with(&want) {
                    let start = at + i as u64;
                    return Search::Found(start..start + want.len() as u64);
                }
                i += 1;
            }
            at += chunk;
        }
        Search::NotFound
    }

    /// The last match that ends at or before `until`.
    pub fn rfind(&self, needle: &str, until: u64, ignore_case: bool, budget: u64) -> Search {
        let chunk = 256 * 1024;
        let mut end = until;
        let stop = until.saturating_sub(budget);
        while end > 0 {
            if end <= stop {
                return Search::Continue(end);
            }
            let start = end.saturating_sub(chunk);
            let limit = (end + needle.len() as u64 - 1).min(until);
            let part = Buffer::from_bytes(self.read(start..limit));
            let (mut from, mut last) = (0, None);
            while let Search::Found(r) = part.find(needle, from, ignore_case, u64::MAX) {
                from = r.start + 1;
                last = Some(r);
            }
            if let Some(r) = last {
                return Search::Found(start + r.start..start + r.end);
            }
            end = start;
        }
        Search::NotFound
    }

    /// A guess good enough to warn someone: text has no NUL bytes.
    pub fn looks_binary(&self) -> bool {
        self.read(0..8192).contains(&0)
    }
}

/// Length of the first character in `b`. A stray byte counts as one.
pub fn char_len(b: &[u8]) -> usize {
    let n = match b.first() {
        None => return 0,
        Some(0..0x80) => return 1,
        Some(0xc2..=0xdf) => 2,
        Some(0xe0..=0xef) => 3,
        Some(0xf0..=0xf4) => 4,
        _ => return 1,
    };
    if b.len() >= n && std::str::from_utf8(&b[..n]).is_ok() { n } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compares every query against a plain `Vec<u8>`.
    fn check(b: &Buffer, model: &[u8]) {
        assert_eq!(b.read(0..b.len()), model);
        let starts: Vec<u64> = std::iter::once(0)
            .chain(
                model.iter().enumerate().filter(|(_, c)| **c == b'\n').map(|(i, _)| i as u64 + 1),
            )
            .collect();
        assert_eq!(b.lines(), starts.len() as u64);
        for (n, &s) in starts.iter().enumerate() {
            assert_eq!(b.line_start(n as u64), s, "start of line {n}");
            assert_eq!(b.line_of(s), n as u64);
        }
        assert_eq!(b.line_start(starts.len() as u64), model.len() as u64);
        assert_eq!(b.line_of(model.len() as u64), starts.len() as u64 - 1);
    }

    fn edit(b: &mut Buffer, model: &mut Vec<u8>, r: Range<usize>, text: &[u8]) {
        b.new_group();
        b.replace(r.start as u64..r.end as u64, text, (0, 0), (0, 0));
        model.splice(r, text.iter().copied());
    }

    #[test]
    fn random_edits_match_a_plain_vector() {
        let mut seed = 7u64;
        let mut rng = move |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n.max(1)
        };
        let mut model = b"one\ntwo\r\n\nthree\nlast".to_vec();
        let mut b = Buffer::from_bytes(model.clone());
        let mut history = vec![model.clone()];
        for _ in 0..400 {
            let a = rng(model.len() + 1);
            let z = (a + rng(8)).min(model.len());
            let text = [&b""[..], b"x", b"\n", b"ab\ncd\n", b"longer text"][rng(5)];
            if a == z && text.is_empty() {
                continue;
            }
            edit(&mut b, &mut model, a..z, text);
            check(&b, &model);
            history.push(model.clone());
        }
        assert!(b.is_dirty());
        for want in history.iter().rev().skip(1) {
            b.undo().unwrap();
            check(&b, want);
        }
        assert!(!b.is_dirty());
        assert!(b.undo().is_none());
        for want in &history[1..] {
            b.redo().unwrap();
            check(&b, want);
        }
    }

    #[test]
    fn typing_keeps_the_piece_list_short() {
        let mut b = Buffer::from_bytes(b"ab".to_vec());
        for i in 0..1000 {
            b.replace(1 + i..1 + i, b"x", (0, 0), (0, 0));
        }
        assert_eq!(b.pieces.len(), 3);
        assert_eq!(b.undo(), Some((0, 0)));
        assert_eq!(b.read(0..9), b"ab");
    }

    #[test]
    fn paged_files_behave_like_small_ones() {
        let path = std::env::temp_dir().join(format!("skedit-paged-{}", std::process::id()));
        let mut model = Vec::new();
        for i in 0..40_000 {
            model.extend_from_slice(format!("line {i} {}\n", "å".repeat(i % 7)).as_bytes());
            if i == 20_000 {
                // One line spanning several pages.
                model.extend(std::iter::repeat_n(b'z', PAGE as usize * 3));
            }
        }
        fs::write(&path, &model).unwrap();
        let mut b = Buffer::open_paged(File::open(&path).unwrap(), model.len() as u64).unwrap();
        while b.poll() {
            b.replace(0..1, b"", (0, 0), (0, 0));
            assert!(!b.is_dirty(), "read-only until loaded");
        }
        check(&b, &model);
        let middle = model.len() / 2;
        edit(&mut b, &mut model, middle..middle + PAGE as usize * 2, b"new\ntext\n");
        edit(&mut b, &mut model, 0..5, b"");
        check(&b, &model);
        b.save(&path).unwrap();
        assert!(!b.is_dirty());
        assert_eq!(fs::read(&path).unwrap(), model);
        // The pages we still need live in the replaced file.
        check(&b, &model);
        edit(&mut b, &mut model, 10..20, b"again");
        check(&b, &model);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn characters_and_line_ends() {
        let b = Buffer::from_bytes("aå🦆\r\nb".as_bytes().to_vec());
        let mut at = 0;
        let mut stops = vec![0];
        while at < b.len() {
            at = b.next(at);
            stops.push(at);
        }
        assert_eq!(stops, [0, 1, 3, 7, 9, 10]);
        for w in stops.windows(2).rev() {
            assert_eq!(b.prev(w[1]), w[0]);
        }
        assert_eq!(b.line_end(0), 7);
        assert_eq!(b.newline(), "\r\n");
        assert_eq!(b.snap(5), 3);
        let bad = Buffer::from_bytes(b"\xff\xfeA\x80".to_vec());
        assert_eq!((bad.next(0), bad.next(1), bad.next(2), bad.next(3)), (1, 2, 3, 4));
        assert_eq!((bad.prev(4), bad.prev(2)), (3, 1));
    }

    #[test]
    fn searching() {
        let mut text = vec![b'.'; 3 * 1024 * 1024];
        for at in [5, 1024 * 1024 - 2, 2_500_000] {
            text[at..at + 4].copy_from_slice(b"Find");
        }
        let b = Buffer::from_bytes(text);
        let all = |s| if let Search::Found(r) = s { r.start } else { u64::MAX };
        assert_eq!(all(b.find("Find", 0, false, u64::MAX)), 5);
        assert_eq!(all(b.find("find", 6, true, u64::MAX)), 1024 * 1024 - 2);
        assert_eq!(all(b.find("find", 6, false, u64::MAX)), u64::MAX);
        assert!(matches!(b.find("nope", 0, true, 1), Search::Continue(1048576)));
        assert_eq!(all(b.rfind("Find", b.len(), false, u64::MAX)), 2_500_000);
        assert_eq!(all(b.rfind("Find", 2_500_003, false, u64::MAX)), 1024 * 1024 - 2);
        assert_eq!(all(b.rfind("Find", 9, false, u64::MAX)), 5);
        assert_eq!(all(b.rfind("Find", 8, false, u64::MAX)), u64::MAX);
    }
}

//! A terminal: a program on a pseudo terminal, what is on its screen, and which
//! command printed which part of it.
//!
//! The emulator is Alacritty's, which also knows how to do this on Windows. What
//! we add is blocks. Shells say where a prompt starts, when a command starts and
//! how it ended (OSC 133), and we keep track of where on the screen that was.

use crate::debug::How;
use crate::shells;
use alacritty_terminal::event::{Event as TermEvent, EventListener, OnResize, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{self, Term, TermMode};
use alacritty_terminal::tty::{self, ChildEvent, EventedPty, EventedReadWrite};
use alacritty_terminal::vte::ansi::{Processor, Rgb};
use eframe::egui::Context;
use polling::{Event as PollEvent, Events, PollMode, Poller};
use skedit_core::workspace::Label;
use skedit_core::{dirs, lsp};
use std::collections::HashMap;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Lines kept above the screen.
pub const HISTORY: usize = 10_000;
/// How far past that it may grow before we cut it back. We do the cutting, or we
/// would not know how many lines are gone.
const SLACK: usize = 4_000;
/// The most commands remembered.
const BLOCKS: usize = 300;

enum Msg {
    Input(Vec<u8>),
    Resize(WindowSize),
    /// End the program, and say that it ended like this.
    End(Option<i32>),
}

/// A command and what it printed. Lines count from the first one ever shown.
#[derive(Clone, Debug)]
pub struct Block {
    pub id: u64,
    pub command: String,
    pub prompt: i64,
    /// Where typing starts: a line and a column.
    input: Option<(i64, usize)>,
    /// First and last line of the output.
    output: Option<i64>,
    end: Option<i64>,
    pub started: Option<Instant>,
    pub took: Option<Duration>,
    pub exit: Option<i32>,
}

impl Block {
    pub fn running(&self) -> bool {
        self.started.is_some() && self.took.is_none()
    }

    pub fn failed(&self) -> bool {
        // Ctrl+C is not a failure, someone wanted that.
        self.exit.is_some_and(|c| c != 0 && c != 130)
    }
}

#[derive(Debug, PartialEq)]
enum Mark {
    Prompt,
    Input,
    Start(Option<String>),
    End(Option<i32>),
    Dir(PathBuf),
}

/// Picks our marks out of what the shell prints. They can be cut in half between
/// two reads.
#[derive(Default)]
struct Scanner {
    held: Vec<u8>,
}

enum Piece<'a> {
    Text(&'a [u8]),
    Mark(Mark),
}

const MARKS: [&[u8]; 2] = [b"\x1b]133;", b"\x1b]7;"];

impl Scanner {
    fn feed(&mut self, new: &[u8], mut f: impl FnMut(Piece)) {
        let joined;
        let data = if self.held.is_empty() {
            new
        } else {
            self.held.extend_from_slice(new);
            joined = std::mem::take(&mut self.held);
            &joined[..]
        };
        let (mut from, mut at) = (0, 0);
        while let Some(i) = data[at..].iter().position(|b| *b == 0x1b).map(|i| at + i) {
            at = i + 1;
            let rest = &data[i..];
            let Some(open) = MARKS.iter().find(|m| rest.starts_with(m)) else {
                if MARKS.iter().any(|m| m.starts_with(rest)) {
                    // Could still become one.
                    f(Piece::Text(&data[from..i]));
                    self.held = rest.to_vec();
                    return;
                }
                continue;
            };
            let body = &rest[open.len()..];
            let Some(end) = body.iter().position(|b| *b == 0x07 || *b == 0x1b) else {
                if body.len() < 16 * 1024 {
                    f(Piece::Text(&data[from..i]));
                    self.held = rest.to_vec();
                    return;
                }
                continue;
            };
            let close = if body[end] == 0x07 { 1 } else { 2 };
            if end + close > body.len() {
                f(Piece::Text(&data[from..i]));
                self.held = rest.to_vec();
                return;
            }
            f(Piece::Text(&data[from..i]));
            let text = String::from_utf8_lossy(&body[..end]);
            if let Some(m) = mark(open.len() > 4, &text) {
                f(Piece::Mark(m));
            }
            at = i + open.len() + end + close;
            from = at;
        }
        f(Piece::Text(&data[from..]));
    }
}

fn unescape(text: &str) -> String {
    let mut out = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((c, tail)) = rest.split_first() {
        let hex = (*c == b'%').then(|| tail.get(..2)).flatten();
        let hex = hex.and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        out.push(hex.unwrap_or(*c));
        rest = if hex.is_some() { &tail[2..] } else { tail };
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn mark(prompt: bool, text: &str) -> Option<Mark> {
    if !prompt {
        // file://host/path. The host is this one, or there is no such folder.
        let path = text.strip_prefix("file://")?;
        let path = &path[path.find('/')?..];
        return lsp::path_of(&format!("file://{path}")).map(Mark::Dir);
    }
    let mut parts = text.split(';');
    Some(match parts.next()? {
        "A" => Mark::Prompt,
        "B" => Mark::Input,
        "C" => {
            let line = parts.find_map(|p| p.strip_prefix("cmdline_url="));
            Mark::Start(line.map(unescape).filter(|l| !l.trim().is_empty()))
        }
        "D" => Mark::End(parts.next().and_then(|c| c.parse().ok())),
        _ => return None,
    })
}

/// What the emulator wants from the outside world.
#[derive(Clone)]
pub struct Proxy {
    tx: Sender<Msg>,
    title: Arc<Mutex<String>>,
    size: Arc<Mutex<WindowSize>>,
    ctx: Context,
}

impl EventListener for Proxy {
    fn send_event(&self, e: TermEvent) {
        let answer = match e {
            TermEvent::PtyWrite(t) => t,
            TermEvent::ColorRequest(i, f) => f(match i {
                257 => Rgb { r: 0x13, g: 0x12, b: 0x11 },
                _ => Rgb { r: 0xf2, g: 0xed, b: 0xe6 },
            }),
            TermEvent::TextAreaSizeRequest(f) => match self.size.lock() {
                Ok(s) => f(*s),
                Err(_) => return,
            },
            TermEvent::Title(t) => {
                if let Ok(mut title) = self.title.lock() {
                    *title = t;
                }
                return;
            }
            TermEvent::ResetTitle => {
                if let Ok(mut title) = self.title.lock() {
                    title.clear();
                }
                return;
            }
            TermEvent::ClipboardStore(_, t) => return self.ctx.copy_text(t),
            _ => return,
        };
        // Whoever sends this is the thread that reads the other end.
        let _ = self.tx.send(Msg::Input(answer.into_bytes()));
    }
}

struct Size {
    cols: usize,
    lines: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// Everything that was printed, and what we know about it.
pub struct Screen {
    pub term: Term<Proxy>,
    /// Lines out of reach by now.
    gone: i64,
    pub blocks: Vec<Block>,
    next: u64,
    pub dir: Option<PathBuf>,
    /// Set once the program is gone, with its exit code if there was one.
    pub ended: Option<Option<i32>>,
    pub took: Duration,
}

impl Screen {
    fn new(size: &Size, proxy: Proxy) -> Screen {
        let config = term::Config { scrolling_history: HISTORY + SLACK, ..term::Config::default() };
        Screen {
            term: Term::new(config, size, proxy),
            gone: 0,
            blocks: vec![],
            next: 1,
            dir: None,
            ended: None,
            took: Duration::ZERO,
        }
    }

    fn history(&self) -> i64 {
        self.term.grid().history_size() as i64
    }

    /// The number of a line on the grid, and back.
    pub fn number(&self, line: Line) -> i64 {
        self.gone + self.history() + i64::from(line.0)
    }

    pub fn line(&self, number: i64) -> Line {
        Line((number - self.gone - self.history()).clamp(-self.history(), i64::from(i32::MAX))
            as i32)
    }

    fn full_screen(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    fn cursor(&self) -> (i64, usize) {
        let p = self.term.grid().cursor.point;
        (self.number(p.line), p.column.0)
    }

    fn feed(&mut self, parser: &mut Processor, scanner: &mut Scanner, data: &[u8]) {
        // Small bites, so that no more scrolls by than there is slack for.
        for data in data.chunks(SLACK) {
            scanner.feed(data, |piece| match piece {
                Piece::Text([]) => {}
                Piece::Text(t) => {
                    let before = self.history();
                    parser.advance(&mut self.term, t);
                    self.tidy(before);
                }
                Piece::Mark(m) => {
                    // The emulator may be holding on to a frame.
                    if parser.sync_bytes_count() > 0 {
                        let before = self.history();
                        parser.stop_sync(&mut self.term);
                        self.tidy(before);
                    }
                    if !self.full_screen() {
                        self.mark(m);
                    }
                }
            });
        }
    }

    /// Keeps line numbers right after `before` lines of history became more, or
    /// were cleared.
    fn tidy(&mut self, before: i64) {
        if self.full_screen() {
            return;
        }
        let now = self.history();
        if now < before {
            // What was there is gone. We cannot tell how much went by in between,
            // but it is safe to say it was no more than this.
            self.gone += before + self.term.screen_lines() as i64;
            let gone = self.gone;
            self.blocks.retain(|b| b.prompt >= gone || b.took.is_none());
        } else if now > (HISTORY + SLACK / 2) as i64 {
            let grid = self.term.grid_mut();
            grid.update_history(HISTORY);
            grid.update_history(HISTORY + SLACK);
            self.gone += now - self.history();
        }
        if self.blocks.len() > BLOCKS {
            self.blocks.drain(..self.blocks.len() - BLOCKS);
        }
    }

    fn mark(&mut self, m: Mark) {
        let (line, col) = self.cursor();
        match m {
            Mark::Dir(d) => self.dir = Some(d).filter(|d| d.is_dir()).or(self.dir.take()),
            Mark::Prompt => {
                // After output without a line break, shells first go to a new line.
                let line = line + i64::from(col > 0);
                match self.blocks.last_mut() {
                    // Drawn again, or nothing was typed.
                    Some(b) if b.started.is_none() => (b.prompt, b.input) = (line, None),
                    last => {
                        if let Some(b) = last.filter(|b| b.running()) {
                            b.took = b.started.map(|s| s.elapsed());
                            b.end = Some(line - 1);
                        }
                        self.push(line);
                    }
                }
            }
            Mark::Input => {
                if let Some(b) = self.blocks.last_mut().filter(|b| b.started.is_none()) {
                    b.input = Some((line, col));
                }
            }
            Mark::Start(command) => {
                if self.blocks.last().is_none_or(|b| b.started.is_some()) {
                    self.push(line);
                }
                let typed = self.blocks.last().and_then(|b| b.input).map(|(l, c)| {
                    let from = Point::new(self.line(l), Column(c));
                    let to = Point::new(self.line(line - 1), self.term.last_column());
                    if from.line > to.line { String::new() } else { self.between(from, to) }
                });
                let command = command.or(typed).unwrap_or_default();
                if let Some(b) = self.blocks.last_mut() {
                    b.command = command.trim().to_string();
                    b.started = Some(Instant::now());
                    b.output = Some(line);
                }
            }
            Mark::End(code) => {
                if let Some(b) = self.blocks.last_mut().filter(|b| b.running()) {
                    b.took = b.started.map(|s| s.elapsed());
                    b.exit = code;
                    b.end = Some(if col > 0 { line } else { line - 1 });
                }
            }
        }
    }

    fn push(&mut self, prompt: i64) {
        self.blocks.push(Block {
            id: self.next,
            command: String::new(),
            prompt,
            input: None,
            output: None,
            end: None,
            started: None,
            took: None,
            exit: None,
        });
        self.next += 1;
    }

    fn between(&self, from: Point, to: Point) -> String {
        self.term.bounds_to_string(from, to)
    }

    /// The last line that belongs to a block.
    pub fn last_line(&self, b: &Block) -> i64 {
        b.end.unwrap_or_else(|| self.cursor().0)
    }

    /// What a command printed, and whether the start of it is lost.
    pub fn output(&self, id: u64) -> Option<(String, bool)> {
        let b = self.blocks.iter().find(|b| b.id == id)?;
        let first = b.output?;
        let last = self.last_line(b);
        if last < first.max(self.gone) {
            return Some((String::new(), first < self.gone));
        }
        let from = Point::new(self.line(first), Column(0));
        let to = Point::new(self.line(last), self.term.last_column());
        let text = self.between(from, to);
        Some((format!("{}\n", text.trim_end()), first < self.gone))
    }

    /// Scrolls until a line is at the top.
    pub fn show(&mut self, number: i64) {
        let to = -self.line(number).0;
        let now = self.term.grid().display_offset() as i32;
        self.term.scroll_display(Scroll::Delta(to - now));
    }

    /// Drops everything above the screen.
    pub fn forget(&mut self) {
        let before = self.history();
        self.term.grid_mut().clear_history();
        self.tidy(before);
    }

    fn wrapped(&self, line: Line) -> bool {
        let grid = self.term.grid();
        grid[line][Column(grid.columns() - 1)].flags.contains(Flags::WRAPLINE)
    }

    /// Calls `f` with each line from the cursor up, and how many line breaks are
    /// between them. That is what stays the same when lines are wrapped anew.
    fn breaks(&self, mut f: impl FnMut(i64, usize)) {
        let mut line = self.term.grid().cursor.point.line;
        let (top, mut n) = (self.term.grid().topmost_line(), 0);
        f(self.number(line), n);
        while line > top {
            line -= 1i32;
            if !self.wrapped(line) {
                n += 1;
            }
            f(self.number(line), n);
        }
    }

    pub fn resize(&mut self, cols: usize, lines: usize) {
        let size = Size { cols, lines };
        if cols == self.term.columns() || self.full_screen() || self.blocks.is_empty() {
            let (before, top) = (self.history(), self.number(self.term.grid().topmost_line()));
            self.term.resize(size);
            // Taller or shorter only moves lines between screen and history.
            if self.history() != before {
                self.gone = top;
            }
            return;
        }
        let mut at: HashMap<i64, usize> = HashMap::new();
        self.breaks(|line, n| {
            at.insert(line, n);
        });
        self.term.resize(size);
        // The highest of the lines that one line is now spread over.
        let mut now: HashMap<usize, i64> = HashMap::new();
        self.breaks(|line, n| {
            now.insert(n, line);
        });
        let gone = self.gone;
        let new = |old: i64| at.get(&old).and_then(|n| now.get(n)).copied().unwrap_or(gone - 1);
        for b in &mut self.blocks {
            b.prompt = new(b.prompt);
            b.input = b.input.map(|(l, c)| (new(l), c.min(cols - 1)));
            b.output = b.output.map(new);
            // The last line of the output ends just before the next one starts.
            b.end = b.end.map(|e| {
                let next = at.get(&e).and_then(|n| n.checked_sub(1)).and_then(|n| now.get(&n));
                next.map_or(new(e), |l| l - 1)
            });
        }
    }
}

/// What to start.
#[derive(Clone, Default)]
pub struct Spec {
    /// `None` is the user's shell.
    pub program: Option<Vec<String>>,
    pub dir: Option<PathBuf>,
    pub env: Vec<(String, String)>,
}

pub struct Terminal {
    pub id: u64,
    pub spec: Spec,
    pub screen: Arc<FairMutex<Screen>>,
    tx: Sender<Msg>,
    poller: Arc<Poller>,
    title: Arc<Mutex<String>>,
    size: Arc<Mutex<WindowSize>>,
    pub pid: Option<u32>,
    /// What to call it, when it is not a shell.
    pub name: Option<String>,
    /// The target it is, when we built it.
    pub origin: Option<(How, Label)>,
    /// Its commands are listed under its tab.
    pub listed: bool,
    pub wants_focus: bool,
    pub scroll_rest: f32,
    /// Mouse button and cell last reported to the program.
    pub mouse: Option<(u8, usize, usize)>,
}

impl Terminal {
    pub fn start(
        id: u64,
        spec: Spec,
        shell: &[String],
        (cols, lines): (u16, u16),
        ctx: &Context,
    ) -> Result<Terminal, String> {
        let (program, mut env) = match &spec.program {
            Some(p) => (p.clone(), vec![]),
            None => shells::with_marks(shell),
        };
        env.extend([
            ("TERM".into(), "xterm-256color".into()),
            ("COLORTERM".into(), "truecolor".into()),
            ("TERM_PROGRAM".into(), "skedit".into()),
            ("TERM_PROGRAM_VERSION".into(), env!("CARGO_PKG_VERSION").into()),
        ]);
        env.extend(spec.env.iter().cloned());
        let (name, args) = program.split_first().ok_or("nothing to run")?;
        let dir = spec.dir.as_deref().map(dirs::plain);
        let options = tty::Options {
            shell: Some(tty::Shell::new(name.clone(), args.to_vec())),
            working_directory: dir.clone().filter(|d| d.is_dir()),
            drain_on_exit: true,
            env: env.into_iter().collect(),
            #[cfg(windows)]
            escape_args: true,
        };
        let size = WindowSize { num_lines: lines, num_cols: cols, cell_width: 8, cell_height: 16 };
        let pty = tty::new(&options, size, 0).map_err(|e| format!("{name}: {e}"))?;
        #[cfg(unix)]
        let pid = Some(pty.child().id());
        #[cfg(windows)]
        let pid = pty.child_watcher().pid().map(u32::from);
        let poller = Arc::new(Poller::new().map_err(|e| e.to_string())?);
        let (tx, rx) = channel();
        let (title, size) = (Arc::new(Mutex::new(String::new())), Arc::new(Mutex::new(size)));
        let proxy =
            Proxy { tx: tx.clone(), title: title.clone(), size: size.clone(), ctx: ctx.clone() };
        let grid = Size { cols: cols.into(), lines: lines.into() };
        let screen = Arc::new(FairMutex::new(Screen::new(&grid, proxy)));
        screen.lock().dir = dir;
        let (theirs, poll, wake) = (screen.clone(), poller.clone(), ctx.clone());
        thread::spawn(move || {
            let begin = Instant::now();
            let code = pump(pty, &theirs, &rx, &poll, &wake).unwrap_or(None);
            let mut s = theirs.lock();
            (s.ended, s.took) = (Some(code), begin.elapsed());
            drop(s);
            wake.request_repaint();
        });
        Ok(Terminal {
            id,
            spec,
            screen,
            tx,
            poller,
            title,
            size,
            pid,
            name: None,
            origin: None,
            listed: false,
            wants_focus: true,
            scroll_rest: 0.0,
            mouse: None,
        })
    }

    fn send(&self, m: Msg) {
        let _ = self.tx.send(m);
        let _ = self.poller.notify();
    }

    /// Ends what runs in here. The tab stays, and shows this exit code.
    pub fn finish(&self, code: Option<i32>) {
        self.send(Msg::End(code));
    }

    pub fn write(&self, bytes: impl Into<Vec<u8>>) {
        let bytes = bytes.into();
        if !bytes.is_empty() {
            self.send(Msg::Input(bytes));
        }
    }

    pub fn paste(&self, text: &str) {
        let bracketed = self.screen.lock().term.mode().contains(TermMode::BRACKETED_PASTE);
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        self.write(match bracketed {
            // Whatever was copied does not get to end the paste itself.
            true => format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")),
            false => text,
        });
    }

    pub fn resize(&self, cols: u16, lines: u16, cell: (f32, f32)) {
        let new = WindowSize {
            num_lines: lines,
            num_cols: cols,
            cell_width: cell.0 as u16,
            cell_height: cell.1 as u16,
        };
        let Ok(mut now) = self.size.lock() else { return };
        if (now.num_cols, now.num_lines) == (cols, lines) {
            return;
        }
        *now = new;
        drop(now);
        self.screen.lock().resize(cols.into(), lines.into());
        self.send(Msg::Resize(new));
    }

    pub fn title(&self) -> String {
        if let Some(n) = &self.name {
            return n.clone();
        }
        let s = self.screen.lock();
        if let Some(b) = s.blocks.last().filter(|b| b.running() && !b.command.is_empty()) {
            return b.command.lines().next().unwrap_or_default().to_string();
        }
        let folder = s.dir.as_ref().and_then(|d| d.file_name());
        let folder = folder.map(|f| f.to_string_lossy().into_owned());
        drop(s);
        // A shell without marks still sets a title.
        folder.or_else(|| self.title.lock().ok().map(|t| t.clone())).unwrap_or_default()
    }

    /// Something is going on in there that closing it would end.
    pub fn busy(&self) -> bool {
        let s = self.screen.lock();
        s.ended.is_none() && (self.name.is_some() || s.blocks.last().is_some_and(Block::running))
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.finish(None);
    }
}

/// Moves bytes both ways until the program is gone. Returns its exit code.
fn pump(
    mut pty: tty::Pty,
    screen: &FairMutex<Screen>,
    rx: &Receiver<Msg>,
    poller: &Arc<Poller>,
    ctx: &Context,
) -> io::Result<Option<i32>> {
    let mut parser: Processor = Processor::new();
    let mut scanner = Scanner::default();
    let mut buf = vec![0; 64 * 1024];
    let mut out: Vec<u8> = Vec::new();
    let mut interest = PollEvent::readable(0);
    // SAFETY: `deregister` runs before `pty` goes away, on every way out below.
    unsafe { pty.register(poller, interest, PollMode::Level)? };
    let mut events = Events::new();
    let code = 'main: loop {
        let hold = parser.sync_timeout().sync_timeout();
        let wait = hold.map(|t| t.saturating_duration_since(Instant::now()));
        events.clear();
        match poller.wait(&mut events, wait) {
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break None,
            Ok(_) => {}
        }
        if hold.is_some_and(|t| t <= Instant::now()) {
            let mut s = screen.lock();
            let before = s.history();
            parser.stop_sync(&mut s.term);
            s.tidy(before);
            ctx.request_repaint();
        }
        let ended = pty.next_child_event().map(|ChildEvent::Exited(s)| s.and_then(|s| s.code()));
        // Not for ever: someone may be waiting to press Ctrl+C.
        for _ in 0..if ended.is_some() { 1000 } else { 8 } {
            match pty.reader().read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    screen.lock().feed(&mut parser, &mut scanner, &buf[..n]);
                    ctx.request_repaint();
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                // Also what Linux says when the other end hangs up.
                Err(_) => break,
            }
        }
        if let Some(code) = ended {
            break code;
        }
        // After reading: what was read can be a question, and the answer is in here.
        loop {
            match rx.try_recv() {
                Ok(Msg::Input(b)) => out.extend(b),
                Ok(Msg::Resize(size)) => pty.on_resize(size),
                Ok(Msg::End(code)) => {
                    // What it said last is worth seeing.
                    while let Ok(n @ 1..) = pty.reader().read(&mut buf) {
                        screen.lock().feed(&mut parser, &mut scanner, &buf[..n]);
                    }
                    end(&mut pty);
                    break 'main code;
                }
                Err(TryRecvError::Disconnected) => {
                    end(&mut pty);
                    break 'main None;
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        while !out.is_empty() {
            match pty.writer().write(&out) {
                Ok(0) => break,
                Ok(n) => drop(out.drain(..n)),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        if interest.writable == out.is_empty() {
            interest.writable = !out.is_empty();
            if pty.reregister(poller, interest, PollMode::Level).is_err() {
                break None;
            }
        }
    };
    let _ = pty.deregister(poller);
    Ok(code)
}

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
    fn signal(signal: i32, handler: usize) -> usize;
    fn ioctl(fd: i32, request: std::ffi::c_ulong, ...) -> i32;
    fn ttyname(fd: i32) -> *const std::ffi::c_char;
}

/// Asks a program to leave, and makes it if it does not.
#[cfg(unix)]
fn end(pty: &mut tty::Pty) {
    // It leads a group, with everything it started that did not go its own way.
    let group = -(pty.child().id() as i32);
    for (signal, wait) in [(1, 30), (15, 70), (9, 100)] {
        // SAFETY: just a system call. The child was not waited for yet, so nobody
        // else has its number.
        unsafe { kill(group, signal) };
        for _ in 0..wait {
            if pty.next_child_event().is_some() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(windows)]
fn end(_: &mut tty::Pty) {
    // Closing the terminal does it.
}

/// Keeps a terminal open for a debugger to run a program in. Writes the name of
/// it to a file, and then waits to be ended.
#[cfg(unix)]
pub fn hold(file: &Path) -> ExitCode {
    let away = if cfg!(target_os = "linux") { 0x5422 } else { 0x2000_7471 };
    // SAFETY: system calls. `ttyname` gives a string that stays until the next call.
    let name = unsafe {
        let name = ttyname(0);
        if name.is_null() {
            return ExitCode::FAILURE;
        }
        // The program is to be the one that gets Ctrl+C, so it cannot be ours.
        // Letting go of it hangs up on us, this once.
        signal(1, 1);
        ioctl(0, away);
        signal(1, 0);
        std::ffi::CStr::from_ptr(name).to_string_lossy().into_owned()
    };
    if std::fs::write(file, name + "\n").is_err() {
        return ExitCode::FAILURE;
    }
    // Nobody hangs up on us any more, so we have to see for ourselves that whoever
    // started us is gone.
    let parent = std::os::unix::process::parent_id();
    while std::os::unix::process::parent_id() == parent {
        thread::sleep(Duration::from_secs(1));
    }
    ExitCode::SUCCESS
}

#[cfg(windows)]
pub fn hold(_: &Path) -> ExitCode {
    ExitCode::FAILURE
}

/// The word around a column, for following links.
pub fn word(text: &str, col: usize) -> Option<&str> {
    let split = |c: char| c.is_whitespace() || "\"'`()[]{}<>|".contains(c);
    let (at, _) = text.char_indices().nth(col).filter(|(_, c)| !split(*c))?;
    let from = text[..at].rfind(split).map_or(0, |i| i + 1);
    let to = text[at..].find(split).map_or(text.len(), |i| at + i);
    let word = text.get(from..to)?.trim_end_matches([',', '.', ';', ':']);
    (!word.is_empty()).then_some(word)
}

/// A file that some text refers to, and the place in it.
pub fn file_at(word: &str, dirs: &[&Path]) -> Option<(PathBuf, u32, u32)> {
    let mut parts = word.split(':');
    let path = parts.next().filter(|p| !p.is_empty())?;
    let mut number = || parts.next().and_then(|n| n.parse().ok()).filter(|n| *n > 0).unwrap_or(1);
    let (line, col) = (number(), number());
    let path = skedit_core::dirs::expand(path);
    dirs.iter().map(|d| d.join(&path)).find(|p| p.is_file()).map(|p| (p, line, col))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        screen: Screen,
        parser: Processor,
        scanner: Scanner,
    }

    fn fake(cols: usize, lines: usize) -> Fake {
        let (tx, _) = channel();
        let size = WindowSize { num_lines: 1, num_cols: 1, cell_width: 1, cell_height: 1 };
        let proxy = Proxy {
            tx,
            title: Default::default(),
            size: Arc::new(Mutex::new(size)),
            ctx: Context::default(),
        };
        let screen = Screen::new(&Size { cols, lines }, proxy);
        Fake { screen, parser: Processor::new(), scanner: Scanner::default() }
    }

    impl Fake {
        fn feed(&mut self, text: &str) {
            self.screen.feed(&mut self.parser, &mut self.scanner, text.as_bytes());
        }
        /// A whole command, the way a shell shows it.
        fn command(&mut self, line: &str, output: &str, code: i32) {
            self.prompt();
            self.feed(line);
            self.feed(&format!(
                "\r\n\x1b]133;C;cmdline_url={}\x07{output}",
                line.replace(' ', "%20")
            ));
            self.feed(&format!("\x1b]133;D;{code}\x07"));
        }
        fn prompt(&mut self) {
            self.feed("\x1b]133;A\x07$ \x1b]133;B\x07");
        }
        fn outputs(&self) -> Vec<(String, String)> {
            let done = self.screen.blocks.iter().filter(|b| b.started.is_some());
            done.map(|b| (b.command.clone(), self.screen.output(b.id).unwrap().0)).collect()
        }
    }

    fn pairs(of: &[(&str, &str)]) -> Vec<(String, String)> {
        of.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn marks_survive_being_cut_anywhere() {
        let dir = if cfg!(windows) { "C:/tmp" } else { "/tmp" };
        let text = format!(
            "a\x1b[1mb\x1b]133;C;cmdline_url=ls%20-l\x1b\\c\x1b]133;D;2\x07\x1b]7;file://pc/{}\x07d\x1b",
            dir.trim_start_matches('/')
        );
        let text = text.as_bytes();
        for cut in 0..text.len() {
            let mut s = Scanner::default();
            let (mut seen, mut marks) = (Vec::new(), Vec::new());
            for part in [&text[..cut], &text[cut..]] {
                s.feed(part, |p| match p {
                    Piece::Text(t) => seen.extend_from_slice(t),
                    Piece::Mark(m) => marks.push(m),
                });
            }
            assert_eq!(seen, b"a\x1b[1mbcd", "cut at {cut}");
            let start = Mark::Start(Some("ls -l".into()));
            assert_eq!(marks, [start, Mark::End(Some(2)), Mark::Dir(dir.into())]);
        }
    }

    #[test]
    fn commands_know_their_output() {
        let mut f = fake(40, 6);
        f.command("echo hi", "hi\r\n", 0);
        f.command("printf x", "x", 0);
        f.feed("\r\n");
        f.command("false", "", 1);
        f.prompt();
        let want = pairs(&[("echo hi", "hi\n"), ("printf x", "x\n"), ("false", "")]);
        assert_eq!(f.outputs(), want);
        assert!(f.screen.blocks[2].failed() && !f.screen.blocks[0].failed());
        assert_eq!(f.screen.blocks.len(), 4, "and the prompt that waits");
        // Enter on an empty prompt starts no command.
        f.feed("\r\n");
        f.prompt();
        assert_eq!(f.screen.blocks.len(), 4);
    }

    #[test]
    fn a_shell_that_does_not_say_what_it_runs() {
        let mut f = fake(12, 6);
        f.prompt();
        f.feed("make all -j 8\r\n\x1b]133;C\x07ok\r\n\x1b]133;D;0\x07");
        assert_eq!(f.outputs(), pairs(&[("make all -j 8", "ok\n")]), "read off the screen");
    }

    #[test]
    fn resizing_keeps_track() {
        let mut f = fake(40, 5);
        let long = "0123456789".repeat(7);
        f.command("one", &format!("{long}\r\nend\r\n"), 0);
        f.command("two", "a\r\nb\r\nc\r\nd\r\ne\r\nf\r\n", 0);
        f.prompt();
        let want = pairs(&[("one", &format!("{long}\nend\n")), ("two", "a\nb\nc\nd\ne\nf\n")]);
        assert_eq!(f.outputs(), want);
        for (cols, lines) in [(17, 5), (100, 5), (33, 9), (33, 3), (40, 5)] {
            f.screen.resize(cols, lines);
            assert_eq!(f.outputs(), want, "at {cols} by {lines}");
        }
        f.feed("\r\n");
        f.command("three", "x\r\n", 0);
        assert_eq!(f.outputs().last(), pairs(&[("three", "x\n")]).last());
    }

    #[test]
    fn a_lot_of_output_pushes_the_rest_out() {
        let mut f = fake(20, 10);
        f.command("first", "1\r\n", 0);
        let many: String = (0..HISTORY + 3 * SLACK).map(|i| format!("{i}\r\n")).collect();
        f.command("seq", &many, 0);
        f.command("last", "9\r\n", 0);
        assert!(f.screen.history() <= (HISTORY + SLACK) as i64);
        let (text, cut) = f.screen.output(f.screen.blocks[1].id).unwrap();
        assert!(cut);
        let last = (HISTORY + 3 * SLACK - 1).to_string();
        assert_eq!(text.lines().last(), Some(&*last));
        assert!(text.lines().count() >= HISTORY - 10);
        assert_eq!(f.outputs()[2], pairs(&[("last", "9\n")])[0]);
        assert_eq!(f.screen.output(f.screen.blocks[0].id).unwrap(), (String::new(), true));
    }

    #[test]
    fn clearing_forgets() {
        let mut f = fake(20, 5);
        for i in 0..9 {
            f.command("x", &format!("{i}\r\n"), 0);
        }
        f.prompt();
        f.feed("clear\r\n\x1b]133;C;cmdline_url=clear\x07\x1b[H\x1b[2J\x1b[3J\x1b]133;D;0\x07");
        f.command("y", "z\r\n", 0);
        let last = f.outputs().pop().unwrap();
        assert_eq!(last, ("y".to_string(), "z\n".to_string()));
        assert!(f.screen.blocks.len() <= 2, "{:?}", f.screen.blocks);
    }

    #[test]
    fn words_become_places() {
        let line = "error: at src/a.rs:12:5, see (https://x.y/z?q=1).";
        assert_eq!(word(line, 12), Some("src/a.rs:12:5"));
        assert_eq!(word(line, 35), Some("https://x.y/z?q=1"));
        assert_eq!(word(line, 6), None);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let hit = file_at("src/main.rs:12:5", &[dir]).unwrap();
        assert_eq!(hit, (dir.join("src/main.rs"), 12, 5));
        assert_eq!(file_at("src/nope.rs:1", &[dir]), None);
    }

    /// fish asks what the terminal can do and waits for the answer. Nothing else
    /// happens until it has one, so there is nothing else to send that along with.
    #[cfg(unix)]
    #[test]
    fn questions_are_answered_right_away() {
        let ask = "stty -echo -icanon min 0 time 50; printf '\\033[c'; \
                   test -n \"$(dd bs=16 count=1 2>/dev/null)\"";
        let program = ["sh", "-c", ask].map(String::from).to_vec();
        let spec = Spec { program: Some(program), dir: None, env: vec![] };
        let t = Terminal::start(1, spec, &[], (80, 24), &Context::default()).unwrap();
        let begin = Instant::now();
        while t.screen.lock().ended.is_none() && begin.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(t.screen.lock().ended, Some(Some(0)));
        assert!(begin.elapsed() < Duration::from_secs(3), "{:?}", begin.elapsed());
    }

    /// Runs two commands in a real PowerShell, after `setup`, and checks that each
    /// has its own output.
    #[cfg(windows)]
    fn powershell(setup: &str, dir: &Path) {
        let (mut program, env) = shells::with_marks(&["powershell.exe".into()]);
        let load = program.pop().unwrap();
        program.extend([format!("{setup}; {load}")]);
        program.insert(1, "-NoProfile".into());
        let spec = Spec { program: Some(program), dir: Some(dir.into()), env };
        let t = Terminal::start(1, spec, &[], (80, 24), &Context::default()).unwrap();
        for (i, line) in ["", "echo one", "echo two"].iter().enumerate() {
            if i > 0 {
                t.write(format!("{line}\r"));
            }
            let begin = Instant::now();
            let ready = |s: &Screen| s.blocks.len() == i + 1 && s.blocks[i].input.is_some();
            while !ready(&t.screen.lock()) {
                let blocks = t.screen.lock().blocks.clone();
                assert!(begin.elapsed() < Duration::from_secs(20), "{setup}: {blocks:#?}");
                thread::sleep(Duration::from_millis(10));
            }
        }
        let s = t.screen.lock();
        let seen: Vec<_> = s.blocks[..2].iter().map(|b| s.output(b.id).unwrap().0).collect();
        assert_eq!(seen, ["one\n", "two\n"], "{setup}");
        assert!(s.blocks[..2].iter().all(|b| b.exit == Some(0)), "{setup}");
        assert_eq!(s.dir.as_deref(), Some(&*dirs::plain(dir)), "{setup}");
    }

    #[cfg(windows)]
    #[test]
    fn powershell_says_when_commands_end() {
        // Starts with `\\?\`, like the folders of projects.
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).canonicalize().unwrap();
        let setups = [
            "$null",
            "Set-StrictMode -Version Latest",
            "function global:prompt { throw 'no' }",
            r"Set-Location -LiteralPath ('\\?\' + $PWD.ProviderPath)",
        ];
        thread::scope(|s| {
            for setup in setups {
                let dir = &dir;
                s.spawn(move || powershell(setup, dir));
            }
        });
    }
}

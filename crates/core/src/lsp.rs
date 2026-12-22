//! A small language server client.
//!
//! Requests go out, answers come back later as [`Event`]s. Nothing here blocks,
//! except [`Client::start`] for as long as it takes to spawn a process.

use crate::json::{Json, NULL, obj};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Pos {
    pub line: u32,
    /// In bytes or UTF-16 units, see [`Client::utf8`].
    pub col: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Hint,
}

#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub start: Pos,
    pub end: Pos,
    pub severity: Severity,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct Completion {
    pub label: String,
    pub detail: String,
    pub insert: String,
    /// The text `insert` takes the place of. `None`: the word being typed.
    pub range: Option<(Pos, Pos)>,
    pub sort: String,
}

#[derive(Clone, Debug)]
pub enum Event {
    Ready,
    /// What the server is busy with. Empty when idle.
    Status(String),
    Diagnostics(PathBuf, Vec<Diagnostic>),
    Hover {
        id: i64,
        text: String,
    },
    Definition {
        id: i64,
        path: PathBuf,
        pos: Pos,
    },
    Completions {
        id: i64,
        items: Vec<Completion>,
    },
    /// The request came back with nothing to show.
    Nothing {
        id: i64,
    },
    /// It is gone, and this is why.
    Exited(String),
}

#[derive(Clone, Copy)]
enum Ask {
    Initialize,
    Hover,
    Definition,
    Completion,
}

struct Shared {
    pending: Mutex<HashMap<i64, Ask>>,
    out: Sender<Vec<u8>>,
    utf8: Mutex<bool>,
    /// Messages held back until the server is initialised.
    held: Mutex<Option<Vec<Vec<u8>>>>,
}

pub struct Client {
    child: Child,
    shared: Arc<Shared>,
    pub events: Receiver<Event>,
    next_id: i64,
    versions: HashMap<PathBuf, i64>,
}

fn frame(msg: &Json) -> Vec<u8> {
    let body = msg.to_string();
    format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

pub fn uri(path: &Path) -> String {
    let mut out = String::from("file://");
    let text = path.to_string_lossy().replace('\\', "/");
    if !text.starts_with('/') {
        out.push('/');
    }
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) || (cfg!(windows) && b == b':') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn path_of(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let mut out = Vec::new();
    let mut b = rest.bytes();
    while let Some(c) = b.next() {
        if c == b'%' {
            let hex = [b.next()?, b.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            out.push(c);
        }
    }
    let text = String::from_utf8(out).ok()?;
    Some(if cfg!(windows) { text.trim_start_matches('/').into() } else { text.into() })
}

fn pos(j: &Json) -> Pos {
    let n = |k| j.get(k).num().unwrap_or(0.0) as u32;
    Pos { line: n("line"), col: n("character") }
}

fn pos_json(p: Pos) -> Json {
    obj([("line", (p.line as usize).into()), ("character", (p.col as usize).into())])
}

impl Client {
    /// `wake` is called whenever there is something new in `events`.
    pub fn start(
        command: &[String],
        root: &Path,
        options: Option<Json>,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<Client> {
        let (program, args) = command.split_first().ok_or(io::ErrorKind::InvalidInput)?;
        let mut child = Command::new(program)
            .args(args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut stdin = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let stdout = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;

        // Writing happens on its own thread: a busy server may stop reading, and
        // that must not freeze the editor.
        let (out, outbox) = channel::<Vec<u8>>();
        thread::spawn(move || {
            for msg in outbox {
                if stdin.write_all(&msg).and_then(|()| stdin.flush()).is_err() {
                    return;
                }
            }
        });

        // Servers log a lot. The last line is what matters when one gives up.
        let last_words = Arc::new(Mutex::new(String::new()));
        if let Some(stderr) = child.stderr.take() {
            let last = last_words.clone();
            thread::spawn(move || {
                let mut r = BufReader::new(stderr);
                let mut line = Vec::new();
                while r.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                    let text = String::from_utf8_lossy(&line).trim().to_string();
                    if let (false, Ok(mut l)) = (text.is_empty(), last.lock()) {
                        *l = text;
                    }
                    line.clear();
                }
            });
        }

        let shared = Arc::new(Shared {
            pending: Mutex::new(HashMap::from([(0, Ask::Initialize)])),
            out,
            utf8: Mutex::new(false),
            held: Mutex::new(Some(vec![])),
        });
        let (tx, events) = channel();
        let theirs = shared.clone();
        thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            let why = loop {
                match read_message(&mut r) {
                    Ok(Some(msg)) => {
                        for e in handle(&theirs, &msg) {
                            if tx.send(e).is_err() {
                                return;
                            }
                        }
                        wake();
                    }
                    Ok(None) => break "it stopped".to_string(),
                    Err(e) => break e.to_string(),
                }
            };
            // What it said may still be on its way.
            thread::sleep(Duration::from_millis(50));
            let said = last_words.lock().map(|l| l.clone()).unwrap_or_default();
            let _ = tx.send(Event::Exited(if said.is_empty() { why } else { said }));
            wake();
        });

        let folder = root.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let plain = || obj([("dynamicRegistration", false.into())]);
        let markup = || Json::Arr(vec!["plaintext".into(), "markdown".into()]);
        let params = obj([
            ("processId", (std::process::id() as usize).into()),
            ("clientInfo", obj([("name", "skedit".into())])),
            ("rootUri", uri(root).into()),
            (
                "workspaceFolders",
                vec![obj([("uri", uri(root).into()), ("name", folder.into())])].into(),
            ),
            ("initializationOptions", options.unwrap_or(NULL)),
            (
                "capabilities",
                obj([
                    (
                        "general",
                        obj([("positionEncodings", vec!["utf-8".into(), "utf-16".into()].into())]),
                    ),
                    // clangd's older name for the same thing.
                    ("offsetEncoding", vec!["utf-8".into(), "utf-16".into()].into()),
                    ("window", obj([("workDoneProgress", true.into())])),
                    (
                        "textDocument",
                        obj([
                            ("synchronization", obj([("didSave", true.into())])),
                            ("publishDiagnostics", obj([])),
                            ("hover", obj([("contentFormat", markup())])),
                            ("definition", plain()),
                            (
                                "completion",
                                obj([("completionItem", obj([("snippetSupport", false.into())]))]),
                            ),
                        ]),
                    ),
                ]),
            ),
        ]);
        let init = obj([
            ("jsonrpc", "2.0".into()),
            ("id", 0i64.into()),
            ("method", "initialize".into()),
            ("params", params),
        ]);
        let _ = shared.out.send(frame(&init));
        Ok(Client { child, shared, events, next_id: 1, versions: HashMap::new() })
    }

    /// Whether columns count bytes. Otherwise they count UTF-16 units.
    pub fn utf8(&self) -> bool {
        self.shared.utf8.lock().is_ok_and(|u| *u)
    }

    fn send(&self, msg: Json) {
        let bytes = frame(&msg);
        if let Ok(mut held) = self.shared.held.lock() {
            match &mut *held {
                Some(queue) => queue.push(bytes),
                None => drop(self.shared.out.send(bytes)),
            }
        }
    }

    fn notify(&self, method: &str, params: Json) {
        self.send(obj([("jsonrpc", "2.0".into()), ("method", method.into()), ("params", params)]));
    }

    fn ask(&mut self, method: &str, what: Ask, params: Json) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        if let Ok(mut p) = self.shared.pending.lock() {
            p.insert(id, what);
        }
        self.send(obj([
            ("jsonrpc", "2.0".into()),
            ("id", id.into()),
            ("method", method.into()),
            ("params", params),
        ]));
        id
    }

    pub fn is_open(&self, path: &Path) -> bool {
        self.versions.contains_key(path)
    }

    pub fn open(&mut self, path: &Path, language: &str, text: &str) {
        self.versions.insert(path.into(), 1);
        let doc = obj([
            ("uri", uri(path).into()),
            ("languageId", language.into()),
            ("version", 1i64.into()),
            ("text", text.into()),
        ]);
        self.notify("textDocument/didOpen", obj([("textDocument", doc)]));
    }

    pub fn change(&mut self, path: &Path, text: &str) {
        let Some(v) = self.versions.get_mut(path) else { return };
        *v += 1;
        let doc = obj([("uri", uri(path).into()), ("version", (*v).into())]);
        let changes = vec![obj([("text", text.into())])];
        let params = obj([("textDocument", doc), ("contentChanges", changes.into())]);
        self.notify("textDocument/didChange", params);
    }

    pub fn saved(&self, path: &Path) {
        if self.is_open(path) {
            let doc = obj([("uri", uri(path).into())]);
            self.notify("textDocument/didSave", obj([("textDocument", doc)]));
        }
    }

    pub fn close(&mut self, path: &Path) {
        if self.versions.remove(path).is_some() {
            let doc = obj([("uri", uri(path).into())]);
            self.notify("textDocument/didClose", obj([("textDocument", doc)]));
        }
    }

    /// Tells the server that files changed behind its back.
    pub fn files_changed(&self, paths: &[PathBuf]) {
        let one = |p: &PathBuf| {
            let kind = if p.exists() { 2i64 } else { 3 };
            obj([("uri", uri(p).into()), ("type", kind.into())])
        };
        let changes: Vec<Json> = paths.iter().map(one).collect();
        self.notify("workspace/didChangeWatchedFiles", obj([("changes", changes.into())]));
    }

    fn at(path: &Path, p: Pos) -> Json {
        obj([("textDocument", obj([("uri", uri(path).into())])), ("position", pos_json(p))])
    }

    pub fn hover(&mut self, path: &Path, p: Pos) -> i64 {
        self.ask("textDocument/hover", Ask::Hover, Self::at(path, p))
    }

    pub fn definition(&mut self, path: &Path, p: Pos) -> i64 {
        self.ask("textDocument/definition", Ask::Definition, Self::at(path, p))
    }

    pub fn complete(&mut self, path: &Path, p: Pos) -> i64 {
        self.ask("textDocument/completion", Ask::Completion, Self::at(path, p))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // It holds nothing worth saving, so there is no need for goodbyes.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_message(r: &mut impl BufRead) -> io::Result<Option<Json>> {
    let mut len = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let line = line.trim();
        if line.is_empty() {
            if len.is_some() {
                break;
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            len = v.trim().parse::<usize>().ok();
        }
    }
    let len = len.filter(|l| *l < 512 * 1024 * 1024);
    let len = len.ok_or_else(|| io::Error::other("it sent a bad header"))?;
    let mut body = vec![0; len];
    r.read_exact(&mut body)?;
    let text = String::from_utf8_lossy(&body);
    Json::parse(&text).map(Some).map_err(io::Error::other)
}

fn handle(s: &Shared, msg: &Json) -> Vec<Event> {
    let id = msg.get("id");
    let Some(method) = msg.get("method").str() else {
        let Some(id) = id.num().map(|n| n as i64) else { return vec![] };
        let ask = s.pending.lock().ok().and_then(|mut p| p.remove(&id));
        return ask.map_or(vec![], |a| answer(s, id, a, msg));
    };
    let params = msg.get("params");
    if !id.is_null() {
        // The server wants something from us. We have no settings and accept
        // everything else, which keeps servers happy.
        let result = match method {
            "workspace/configuration" => {
                Json::Arr(params.get("items").arr().iter().map(|_| NULL).collect())
            }
            _ => NULL,
        };
        let reply = obj([("jsonrpc", "2.0".into()), ("id", id.clone()), ("result", result)]);
        let _ = s.out.send(frame(&reply));
        return vec![];
    }
    match method {
        "textDocument/publishDiagnostics" => {
            let Some(path) = params.get("uri").str().and_then(path_of) else { return vec![] };
            let one = |d: &Json| Diagnostic {
                start: pos(d.path("range/start")),
                end: pos(d.path("range/end")),
                severity: match d.get("severity").num() {
                    Some(n) if n >= 3.0 => Severity::Hint,
                    Some(2.0) => Severity::Warning,
                    _ => Severity::Error,
                },
                message: d.get("message").str().unwrap_or_default().to_string(),
            };
            vec![Event::Diagnostics(
                path,
                params.get("diagnostics").arr().iter().map(one).collect(),
            )]
        }
        "$/progress" => {
            let v = params.get("value");
            if v.get("kind").str() == Some("end") {
                return vec![Event::Status(String::new())];
            }
            let parts = [v.get("title").str(), v.get("message").str()];
            let text = parts.into_iter().flatten().collect::<Vec<_>>().join(" ");
            let pct = v.get("percentage").num().map_or(String::new(), |p| format!(" {p:.0}%"));
            vec![Event::Status(format!("{text}{pct}"))]
        }
        _ => vec![],
    }
}

fn answer(s: &Shared, id: i64, ask: Ask, msg: &Json) -> Vec<Event> {
    let r = msg.get("result");
    match ask {
        Ask::Initialize => {
            if !msg.get("error").is_null() {
                let why = msg.path("error/message").str().unwrap_or("it refused to start");
                return vec![Event::Exited(why.into())];
            }
            let encoding = r.path("capabilities/positionEncoding").str();
            let encoding = encoding.or_else(|| r.get("offsetEncoding").str());
            if let Ok(mut u) = s.utf8.lock() {
                *u = encoding == Some("utf-8");
            }
            let hello = obj([
                ("jsonrpc", "2.0".into()),
                ("method", "initialized".into()),
                ("params", obj([])),
            ]);
            let _ = s.out.send(frame(&hello));
            if let Ok(mut held) = s.held.lock() {
                for m in held.take().unwrap_or_default() {
                    let _ = s.out.send(m);
                }
            }
            vec![Event::Ready]
        }
        Ask::Hover => {
            let text = hover_text(r.get("contents"));
            vec![if text.is_empty() { Event::Nothing { id } } else { Event::Hover { id, text } }]
        }
        Ask::Definition => {
            // A Location, a LocationLink, or a list of either.
            let first = r.arr().first().unwrap_or(r);
            let (target, range) = match first.get("targetUri") {
                Json::Null => (first.get("uri"), first.get("range")),
                t => (t, first.get("targetSelectionRange")),
            };
            match target.str().and_then(path_of) {
                Some(path) => vec![Event::Definition { id, path, pos: pos(range.get("start")) }],
                None => vec![Event::Nothing { id }],
            }
        }
        Ask::Completion => {
            let list = if r.arr().is_empty() { r.get("items") } else { r };
            let one = |c: &Json| {
                let label = c.get("label").str()?.trim().to_string();
                let edit = c.get("textEdit");
                let range = match (edit.get("range"), edit.get("insert")) {
                    (Json::Null, Json::Null) => None,
                    (Json::Null, r) | (r, _) => Some((pos(r.get("start")), pos(r.get("end")))),
                };
                let insert = edit.get("newText").str().or_else(|| c.get("insertText").str());
                Some(Completion {
                    insert: insert.unwrap_or(&label).to_string(),
                    detail: c.get("detail").str().unwrap_or_default().to_string(),
                    sort: c.get("sortText").str().unwrap_or(&label).to_string(),
                    range,
                    label,
                })
            };
            let mut items: Vec<Completion> = list.arr().iter().filter_map(one).collect();
            items.sort_by(|a, b| a.sort.cmp(&b.sort));
            vec![if items.is_empty() {
                Event::Nothing { id }
            } else {
                Event::Completions { id, items }
            }]
        }
    }
}

fn hover_text(j: &Json) -> String {
    let text = match j {
        Json::Str(s) => s.clone(),
        Json::Arr(a) => a.iter().map(hover_text).collect::<Vec<_>>().join("\n\n"),
        j => j.get("value").str().unwrap_or_default().to_string(),
    };
    text.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_round_trip() {
        let p = Path::new("/tmp/a b/å#1.rs");
        assert_eq!(uri(p), "file:///tmp/a%20b/%C3%A5%231.rs");
        assert_eq!(path_of(&uri(p)).as_deref(), Some(p));
        assert_eq!(path_of("untitled:x"), None);
    }

    #[test]
    fn messages_are_framed_by_length() {
        let two = [frame(&"å".into()), frame(&obj([("a", true.into())]))].concat();
        let mut r = BufReader::new(&two[..]);
        assert_eq!(read_message(&mut r).unwrap(), Some("å".into()));
        assert_eq!(read_message(&mut r).unwrap(), Some(obj([("a", true.into())])));
        assert_eq!(read_message(&mut r).unwrap(), None);
    }
}

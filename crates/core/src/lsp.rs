//! A small language server client.
//!
//! Requests go out, answers come back later as [`Event`]s. Nothing here blocks,
//! except [`Client::start`] for as long as it takes to spawn a process.

pub use crate::findings::Severity;
use crate::json::{Json, NULL, obj};
use crate::meaning::{self, Hint, KINDS, Legend, MODIFIERS, Token};
use crate::refactor::{self, Action, Edits, Symbol};
use crate::wire::{self, frame};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Pos {
    pub line: u32,
    /// In bytes or UTF-16 units, see [`Client::utf8`].
    pub col: u32,
}

#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub start: Pos,
    pub end: Pos,
    pub severity: Severity,
    pub message: String,
    pub source: String,
    pub code: String,
    pub link: String,
    /// As it came. Some servers only offer a fix when they get it back.
    pub raw: Json,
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
    /// What the names in a file mean.
    Tokens {
        id: i64,
        tokens: Vec<Token>,
    },
    Hints {
        id: i64,
        hints: Vec<Hint>,
    },
    /// Everything that uses a name.
    Uses {
        id: i64,
        places: Vec<(PathBuf, Pos)>,
    },
    Symbols {
        id: i64,
        symbols: Vec<Symbol>,
    },
    Actions {
        id: i64,
        actions: Vec<Action>,
    },
    /// An action that came without its edits, now complete.
    Resolved {
        id: i64,
        action: Action,
    },
    Renamed {
        id: i64,
        edits: Edits,
    },
    /// The server wants this done, as part of a command we asked it to run. It
    /// waits for [`Client::applied`].
    Apply {
        id: Json,
        edits: Edits,
    },
    /// Colours and hints may be different now.
    Refresh,
    /// The request came back with nothing to show, and maybe a reason.
    Nothing {
        id: i64,
        why: String,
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
    Tokens,
    Hints,
    Uses,
    Symbols,
    Actions,
    Resolve,
    Rename,
    Command,
}

/// What a server can do.
#[derive(Clone, Debug, Default)]
pub struct Can {
    /// Take changes instead of whole files.
    pub changes: bool,
    pub tokens: bool,
    pub hints: bool,
    pub uses: bool,
    pub symbols: bool,
    pub actions: bool,
    pub resolve: bool,
    pub rename: bool,
    /// The commands it runs itself.
    pub commands: Vec<String>,
    legend: Legend,
}

impl Can {
    fn read(c: &Json) -> Can {
        // `true`, or an object with details.
        let has = |k| !matches!(c.get(k), Json::Null | Json::Bool(false));
        let sync = c.get("textDocumentSync");
        let commands = c.path("executeCommandProvider/commands").arr();
        Can {
            changes: sync.num().or_else(|| sync.get("change").num()) == Some(2.0),
            tokens: !matches!(
                c.path("semanticTokensProvider/full"),
                Json::Null | Json::Bool(false)
            ),
            hints: has("inlayHintProvider"),
            uses: has("referencesProvider"),
            symbols: has("documentSymbolProvider"),
            actions: has("codeActionProvider"),
            resolve: *c.path("codeActionProvider/resolveProvider") == Json::Bool(true),
            rename: has("renameProvider"),
            commands: commands.iter().filter_map(|c| Some(c.str()?.to_string())).collect(),
            legend: Legend::read(c.path("semanticTokensProvider/legend")),
        }
    }
}

struct Shared {
    pending: Mutex<HashMap<i64, Ask>>,
    out: Sender<Vec<u8>>,
    utf8: Mutex<bool>,
    can: OnceLock<Can>,
    /// Messages held back until the server is initialised.
    held: Mutex<Option<Vec<Vec<u8>>>>,
}

pub struct Client {
    child: Child,
    shared: Arc<Shared>,
    pub events: Receiver<Event>,
    files: HashMap<PathBuf, File>,
}

/// An open file, the way the server knows it.
struct File {
    version: i64,
    text: String,
}

/// No two servers get the same, so an answer always fits one question.
static NEXT: AtomicI64 = AtomicI64::new(1);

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

pub(crate) fn pos(j: &Json) -> Pos {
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
        let (tx, events) = channel();
        // Filled in below: the server says nothing before it is asked to start.
        let shared: Arc<OnceLock<Arc<Shared>>> = Arc::default();
        let theirs = shared.clone();
        let wire = wire::start(command, root, &[], move |msg| {
            let news = match (msg, theirs.get()) {
                (Ok(msg), Some(shared)) => handle(shared, &msg),
                (Ok(_), None) => vec![],
                (Err(why), _) => vec![Event::Exited(why)],
            };
            let ok = news.into_iter().all(|e| tx.send(e).is_ok());
            wake();
            ok
        })?;
        let shared = shared.get_or_init(|| {
            Arc::new(Shared {
                pending: Mutex::new(HashMap::from([(0, Ask::Initialize)])),
                out: wire.out,
                utf8: Mutex::new(false),
                can: OnceLock::new(),
                held: Mutex::new(Some(vec![])),
            })
        });
        let shared = shared.clone();

        let folder = root.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let plain = || obj([("dynamicRegistration", false.into())]);
        let names = |all: &[&str]| Json::Arr(all.iter().map(|n| (*n).into()).collect());
        let refresh = || obj([("refreshSupport", true.into())]);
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
                        "workspace",
                        obj([
                            ("applyEdit", true.into()),
                            (
                                "workspaceEdit",
                                obj([
                                    ("documentChanges", true.into()),
                                    ("resourceOperations", names(&["create", "rename"])),
                                ]),
                            ),
                            ("semanticTokens", refresh()),
                            ("inlayHint", refresh()),
                        ]),
                    ),
                    (
                        "textDocument",
                        obj([
                            ("synchronization", obj([("didSave", true.into())])),
                            ("publishDiagnostics", obj([("codeDescriptionSupport", true.into())])),
                            ("hover", obj([("contentFormat", markup())])),
                            ("definition", plain()),
                            (
                                "completion",
                                obj([("completionItem", obj([("snippetSupport", false.into())]))]),
                            ),
                            ("references", plain()),
                            ("inlayHint", plain()),
                            ("rename", plain()),
                            (
                                "documentSymbol",
                                obj([("hierarchicalDocumentSymbolSupport", true.into())]),
                            ),
                            (
                                "semanticTokens",
                                obj([
                                    ("requests", obj([("full", true.into())])),
                                    ("tokenTypes", names(&KINDS)),
                                    ("tokenModifiers", names(&MODIFIERS)),
                                    ("formats", names(&["relative"])),
                                    ("augmentsSyntaxTokens", true.into()),
                                ]),
                            ),
                            (
                                "codeAction",
                                obj([
                                    ("isPreferredSupport", true.into()),
                                    ("disabledSupport", true.into()),
                                    ("dataSupport", true.into()),
                                    ("resolveSupport", obj([("properties", names(&["edit"]))])),
                                    (
                                        "codeActionLiteralSupport",
                                        obj([(
                                            "codeActionKind",
                                            obj([(
                                                "valueSet",
                                                names(&["quickfix", "refactor", "source"]),
                                            )]),
                                        )]),
                                    ),
                                ]),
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
        Ok(Client { child: wire.child, shared, events, files: HashMap::new() })
    }

    /// Whether columns count bytes. Otherwise they count UTF-16 units.
    pub fn utf8(&self) -> bool {
        self.shared.utf8.lock().is_ok_and(|u| *u)
    }

    /// What it can do. Nobody knows until it is ready.
    pub fn can(&self) -> Option<&Can> {
        self.shared.can.get()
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
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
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
        self.files.contains_key(path)
    }

    pub fn open(&mut self, path: &Path, language: &str, text: &str) {
        self.files.insert(path.into(), File { version: 1, text: text.into() });
        let doc = obj([
            ("uri", uri(path).into()),
            ("languageId", language.into()),
            ("version", 1i64.into()),
            ("text", text.into()),
        ]);
        self.notify("textDocument/didOpen", obj([("textDocument", doc)]));
    }

    /// Brings the server up to date, with only what is different if it can take
    /// that.
    pub fn change(&mut self, path: &Path, text: &str) {
        let (utf8, small) = (self.utf8(), self.shared.can.get().is_some_and(|c| c.changes));
        let Some(f) = self.files.get_mut(path) else { return };
        if f.text == text {
            return;
        }
        f.version += 1;
        let doc = obj([("uri", uri(path).into()), ("version", f.version.into())]);
        let change = if small {
            let (start, old, new) = refactor::difference(&f.text, text);
            let from = place(&f.text, Pos::default(), 0..start, utf8);
            let to = place(&f.text, from, start..old, utf8);
            let range = obj([("start", pos_json(from)), ("end", pos_json(to))]);
            obj([("range", range), ("text", text[start..new].into())])
        } else {
            obj([("text", text.into())])
        };
        f.text = text.into();
        let changes = vec![change];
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
        if self.files.remove(path).is_some() {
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

    pub fn tokens(&mut self, path: &Path) -> i64 {
        let doc = obj([("uri", uri(path).into())]);
        let params = obj([("textDocument", doc)]);
        self.ask("textDocument/semanticTokens/full", Ask::Tokens, params)
    }

    /// Hints for the lines from the first to the second place.
    pub fn hints(&mut self, path: &Path, from: Pos, to: Pos) -> i64 {
        self.ask("textDocument/inlayHint", Ask::Hints, Self::range(path, from, to))
    }

    fn range(path: &Path, from: Pos, to: Pos) -> Json {
        let range = obj([("start", pos_json(from)), ("end", pos_json(to))]);
        obj([("textDocument", obj([("uri", uri(path).into())])), ("range", range)])
    }

    /// Asks who uses a name, and where it is defined if `define`.
    pub fn uses(&mut self, path: &Path, p: Pos, define: bool) -> i64 {
        let params =
            Self::at(path, p).with("context", obj([("includeDeclaration", define.into())]));
        self.ask("textDocument/references", Ask::Uses, params)
    }

    pub fn symbols(&mut self, path: &Path) -> i64 {
        let params = obj([("textDocument", obj([("uri", uri(path).into())]))]);
        self.ask("textDocument/documentSymbol", Ask::Symbols, params)
    }

    /// Asks what can be done here, given what is wrong here.
    pub fn actions(&mut self, path: &Path, from: Pos, to: Pos, wrong: Vec<Json>) -> i64 {
        let context = obj([("diagnostics", wrong.into()), ("triggerKind", 1i64.into())]);
        let params = Self::range(path, from, to).with("context", context);
        self.ask("textDocument/codeAction", Ask::Actions, params)
    }

    pub fn resolve(&mut self, a: &Action) -> i64 {
        self.ask("codeAction/resolve", Ask::Resolve, a.raw.clone())
    }

    /// Runs a command of the server. What it changes comes as [`Event::Apply`].
    pub fn command(&mut self, name: &str, args: Json) -> i64 {
        let params = obj([("command", name.into()), ("arguments", args)]);
        self.ask("workspace/executeCommand", Ask::Command, params)
    }

    pub fn applied(&self, id: Json, ok: bool) {
        let result = obj([("applied", ok.into())]);
        self.send(obj([("jsonrpc", "2.0".into()), ("id", id), ("result", result)]));
    }

    pub fn rename(&mut self, path: &Path, p: Pos, name: &str) -> i64 {
        let params = Self::at(path, p).with("newName", name.into());
        self.ask("textDocument/rename", Ask::Rename, params)
    }
}

/// Where one ends up after reading `part` of a text, starting at `from`.
fn place(text: &str, from: Pos, part: std::ops::Range<usize>, utf8: bool) -> Pos {
    let part = &text[part];
    let lines = part.bytes().filter(|b| *b == b'\n').count() as u32;
    let last = &part[part.rfind('\n').map_or(0, |i| i + 1)..];
    let len = if utf8 { last.len() } else { last.encode_utf16().count() } as u32;
    Pos { line: from.line + lines, col: if lines == 0 { from.col + len } else { len } }
}

impl Drop for Client {
    fn drop(&mut self) {
        // It holds nothing worth saving, so there is no need for goodbyes.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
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
        if method == "workspace/applyEdit" {
            return vec![Event::Apply { id: id.clone(), edits: Edits::read(params.get("edit")) }];
        }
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
        if matches!(method, "workspace/semanticTokens/refresh" | "workspace/inlayHint/refresh") {
            return vec![Event::Refresh];
        }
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
                source: d.get("source").str().unwrap_or_default().to_string(),
                code: match d.get("code") {
                    Json::Num(n) => n.to_string(),
                    c => c.str().unwrap_or_default().to_string(),
                },
                link: d.path("codeDescription/href").str().unwrap_or_default().to_string(),
                raw: d.clone(),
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
    let nothing = || {
        let why = msg.path("error/message").str().unwrap_or_default();
        vec![Event::Nothing { id, why: why.lines().next().unwrap_or_default().into() }]
    };
    if !msg.get("error").is_null() && !matches!(ask, Ask::Initialize) {
        return nothing();
    }
    match ask {
        Ask::Initialize => {
            if !msg.get("error").is_null() {
                let why = msg.path("error/message").str().unwrap_or("it refused to start");
                return vec![Event::Exited(why.into())];
            }
            let _ = s.can.set(Can::read(r.get("capabilities")));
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
            if text.is_empty() { nothing() } else { vec![Event::Hover { id, text }] }
        }
        Ask::Definition => {
            // One, or a list.
            match refactor::place(r.arr().first().unwrap_or(r)) {
                Some((path, pos)) => vec![Event::Definition { id, path, pos }],
                None => nothing(),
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
            if items.is_empty() { nothing() } else { vec![Event::Completions { id, items }] }
        }
        Ask::Tokens => {
            let data = r.get("data").arr();
            let tokens = s.can.get().map(|c| c.legend.tokens(data)).unwrap_or_default();
            vec![Event::Tokens { id, tokens }]
        }
        Ask::Hints => vec![Event::Hints { id, hints: meaning::hints(r) }],
        Ask::Uses => {
            let places = r.arr().iter().filter_map(refactor::place).collect();
            vec![Event::Uses { id, places }]
        }
        Ask::Symbols => vec![Event::Symbols { id, symbols: refactor::symbols(r) }],
        Ask::Actions => vec![Event::Actions { id, actions: refactor::actions(r) }],
        Ask::Resolve => match refactor::action(r) {
            Some(action) => vec![Event::Resolved { id, action }],
            None => nothing(),
        },
        Ask::Rename => vec![Event::Renamed { id, edits: Edits::read(r) }],
        Ask::Command => vec![],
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
        let (p, there) = if cfg!(windows) {
            (r"C:\tmp\a b\å#1.rs", "file:///C:/tmp/a%20b/%C3%A5%231.rs")
        } else {
            ("/tmp/a b/å#1.rs", "file:///tmp/a%20b/%C3%A5%231.rs")
        };
        let p = Path::new(p);
        assert_eq!(uri(p), there);
        assert_eq!(path_of(&uri(p)).as_deref(), Some(p));
        assert_eq!(path_of("untitled:x"), None);
    }

    #[test]
    fn places_in_both_units() {
        let t = "ab\n😀å c\nd";
        let at = |i, utf8| place(t, Pos::default(), 0..i, utf8);
        assert_eq!(at(9, true), Pos { line: 1, col: 6 });
        assert_eq!(at(9, false), Pos { line: 1, col: 3 });
        let from = at(3, false);
        assert_eq!(place(t, from, 3..10, false), Pos { line: 1, col: 4 });
        assert_eq!(place(t, from, 3..t.len(), true), Pos { line: 2, col: 1 });
    }

    #[test]
    fn real_paths_round_trip() {
        let p = crate::dirs::real(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        assert_eq!(path_of(&uri(&p)), Some(p));
    }

    #[test]
    fn messages_are_framed_by_length() {
        let two = [frame(&"å".into()), frame(&obj([("a", true.into())]))].concat();
        let mut r = std::io::BufReader::new(&two[..]);
        assert_eq!(wire::read_message(&mut r).unwrap(), Some("å".into()));
        assert_eq!(wire::read_message(&mut r).unwrap(), Some(obj([("a", true.into())])));
        assert_eq!(wire::read_message(&mut r).unwrap(), None);
    }
}

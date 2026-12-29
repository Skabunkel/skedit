//! A debugger, by way of the Debug Adapter Protocol: `gdb -i dap`, `lldb-dap` and
//! others all speak it.
//!
//! [`Session`] holds what is known about the program being debugged. Requests go
//! out, and [`Session::poll`] works the answers in. Nothing here blocks.

use crate::dirs;
use crate::json::{Json, NULL, obj};
use crate::wire::{self, frame};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Breakpoint {
    /// From zero, like everywhere in the editor.
    pub line: u32,
    /// Only stop when this is true.
    pub condition: Option<String>,
}

pub type Breakpoints = BTreeMap<PathBuf, Vec<Breakpoint>>;

pub struct Launch {
    /// The adapter, with arguments.
    pub adapter: Vec<String>,
    pub program: String,
    pub args: Vec<String>,
    /// The program runs here. Paths in debug info are from here too.
    pub dir: PathBuf,
    pub env: Vec<(String, String)>,
    pub breakpoints: Breakpoints,
    /// Functions to stop in, `rust_panic` for one.
    pub functions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Starting,
    Running,
    /// Why, in a few words.
    Stopped(String),
    /// The exit code, if it got that far.
    Ended(Option<i32>),
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub id: i64,
    pub name: String,
    pub path: Option<PathBuf>,
    /// From zero.
    pub line: u32,
}

#[derive(Clone, Debug)]
pub struct Scope {
    pub name: String,
    pub vars: i64,
    /// Registers and globals: only worth showing to those who ask.
    pub closed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub kind: String,
    /// What to pass to [`Session::expand`]. 0: there is nothing inside.
    pub vars: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Over,
    Into,
    Out,
}

/// The adapter would like us to run something in a terminal.
#[derive(Clone, Debug)]
pub struct InTerminal {
    seq: i64,
    pub args: Vec<String>,
    pub dir: PathBuf,
    pub env: Vec<(String, String)>,
}

enum Ask {
    Initialize,
    Launch,
    Breakpoints(PathBuf, Vec<u32>),
    Configured,
    Threads,
    Stack(u64),
    Scopes(i64),
    Variables(i64),
    Evaluate(i64),
    /// Nobody waits for the answer, but complaints are passed on.
    Other,
    Goodbye,
}

pub struct Session {
    child: Child,
    out: Sender<Vec<u8>>,
    news: Receiver<Result<Json, String>>,
    pending: HashMap<i64, Ask>,
    next: i64,
    launch: Launch,
    pub state: State,
    pub threads: Vec<(i64, String)>,
    pub thread: i64,
    pub frames: Vec<Frame>,
    /// The one being looked at.
    pub frame: usize,
    pub scopes: Vec<Scope>,
    vars: HashMap<i64, Vec<Variable>>,
    asked: HashMap<i64, bool>,
    answers: HashMap<i64, Result<Variable, String>>,
    /// Where breakpoints really are. `None`: nothing to stop at there.
    placed: HashMap<(PathBuf, u32), Option<u32>>,
    ids: HashMap<i64, (PathBuf, u32)>,
    /// What the adapter said, and what the program did if it has no terminal.
    pub said: Vec<String>,
    pub in_terminal: Option<InTerminal>,
    pub pid: Option<u32>,
    /// Counts the times it stopped. Values from before are out of date.
    pub stops: u64,
    code: Option<i32>,
    leaving: Option<Instant>,
    can_terminate: bool,
}

/// Without the marks gdb leaves for other programs, and its coloured signs.
fn plain(s: &str) -> String {
    let mut out = String::new();
    let mut all = s.chars().peekable();
    while let Some(c) = all.next() {
        if all.next_if_eq(&'\u{fe0f}').is_some() {
            all.next_if_eq(&' ');
        } else if !c.is_control() || matches!(c, '\n' | '\t') {
            out.push(c);
        }
    }
    out
}

fn int(j: &Json) -> Option<i64> {
    j.num().map(|n| n as i64)
}

fn text(j: &Json) -> String {
    j.str().unwrap_or_default().to_string()
}

impl Session {
    /// `wake` is called whenever [`Session::poll`] has something to do.
    pub fn start(
        launch: Launch,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Session, std::io::Error> {
        let (tx, news) = channel();
        // The environment goes to the adapter, which hands it down. Sent along with
        // the launch it means different things to different adapters.
        let wire = wire::start(&launch.adapter, &launch.dir, &launch.env, move |m| {
            let ok = tx.send(m).is_ok();
            wake();
            ok
        })?;
        let mut s = Session {
            child: wire.child,
            out: wire.out,
            news,
            pending: HashMap::new(),
            next: 1,
            launch,
            state: State::Starting,
            threads: vec![],
            thread: 0,
            frames: vec![],
            frame: 0,
            scopes: vec![],
            vars: HashMap::new(),
            asked: HashMap::new(),
            answers: HashMap::new(),
            placed: HashMap::new(),
            ids: HashMap::new(),
            said: vec![],
            in_terminal: None,
            pid: None,
            stops: 0,
            code: None,
            leaving: None,
            can_terminate: false,
        };
        let hello = obj([
            ("clientID", "skedit".into()),
            ("clientName", "skedit".into()),
            ("adapterID", "skedit".into()),
            ("pathFormat", "path".into()),
            ("linesStartAt1", true.into()),
            ("columnsStartAt1", true.into()),
            ("supportsRunInTerminalRequest", true.into()),
            ("supportsVariableType", true.into()),
        ]);
        s.ask("initialize", Ask::Initialize, hello);
        Ok(s)
    }

    fn send(&mut self, mut fields: Vec<(String, Json)>) -> i64 {
        let seq = self.next;
        self.next += 1;
        fields.insert(0, ("seq".into(), seq.into()));
        let _ = self.out.send(frame(&Json::Obj(fields)));
        seq
    }

    fn ask(&mut self, command: &str, what: Ask, arguments: Json) -> i64 {
        let seq = self.send(vec![
            ("type".into(), "request".into()),
            ("command".into(), command.into()),
            ("arguments".into(), arguments),
        ]);
        self.pending.insert(seq, what);
        seq
    }

    pub fn ended(&self) -> bool {
        matches!(self.state, State::Ended(_))
    }

    pub fn stopped(&self) -> bool {
        matches!(self.state, State::Stopped(_))
    }

    /// The place to show: where the frame being looked at is.
    pub fn here(&self) -> Option<&Frame> {
        self.frames.get(self.frame).filter(|_| self.stopped())
    }

    /// Whether the line of a breakpoint is one the program can stop at. `None`:
    /// not known yet.
    pub fn is_placed(&self, path: &Path, line: u32) -> Option<bool> {
        self.placed.get(&(path.to_path_buf(), line)).map(Option::is_some)
    }

    // ---- what the adapter says

    /// Works in what came back. True when something changed.
    pub fn poll(&mut self) -> bool {
        let mut any = false;
        while let Ok(m) = self.news.try_recv() {
            any = true;
            match m {
                Ok(m) => self.heard(&m),
                Err(why) => {
                    if !self.ended() {
                        self.said.push(format!("The debugger stopped: {why}"));
                        self.end();
                    }
                }
            }
        }
        if self.leaving.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) && !self.ended() {
            // It was asked nicely.
            let _ = self.child.kill();
            self.end();
            any = true;
        }
        any
    }

    fn heard(&mut self, m: &Json) {
        let body = m.get("body");
        match m.get("type").str() {
            Some("event") => self.event(&text(m.get("event")), body),
            Some("request") => self.asked_us(m),
            Some("response") => {
                let Some(what) = int(m.get("request_seq")).and_then(|s| self.pending.remove(&s))
                else {
                    return;
                };
                let ok = m.get("success") == &true.into();
                // The long version has placeholders in it. Some fill them in.
                let why = || {
                    let long = body.path("error/format").str().filter(|f| !f.contains('{'));
                    long.or(m.get("message").str()).unwrap_or("it did not say why").to_string()
                };
                self.answer(what, if ok { Ok(body) } else { Err(why()) });
            }
            _ => {}
        }
    }

    fn asked_us(&mut self, m: &Json) {
        let seq = int(m.get("seq")).unwrap_or(0);
        let a = m.get("arguments");
        if m.get("command").str() != Some("runInTerminal") {
            return self.reply(seq, &text(m.get("command")), Err("not supported"));
        }
        let env = match a.get("env") {
            Json::Obj(e) => e.iter().map(|(k, v)| (k.clone(), text(v))).collect(),
            _ => vec![],
        };
        self.in_terminal = Some(InTerminal {
            seq,
            args: a.get("args").arr().iter().map(text).collect(),
            dir: a.get("cwd").str().map_or(self.launch.dir.clone(), PathBuf::from),
            env,
        });
    }

    fn reply(&mut self, to: i64, command: &str, r: Result<Json, &str>) {
        let mut m = vec![
            ("type".into(), "response".into()),
            ("request_seq".into(), to.into()),
            ("command".into(), command.into()),
            ("success".into(), r.is_ok().into()),
        ];
        m.push(match r {
            Ok(body) => ("body".into(), body),
            Err(e) => ("message".into(), e.into()),
        });
        self.send(m);
    }

    /// What became of [`Session::in_terminal`].
    pub fn started_in_terminal(&mut self, t: &InTerminal, pid: Option<u32>) {
        let body = pid.map(|p| obj([("processId", i64::from(p).into())]));
        self.reply(t.seq, "runInTerminal", body.ok_or("could not start it"));
    }

    fn event(&mut self, name: &str, b: &Json) {
        match name {
            "initialized" => self.configure(),
            "output" => {
                let out = plain(&text(b.get("output")));
                if b.get("category").str() != Some("telemetry") && !out.trim().is_empty() {
                    self.said.extend(out.trim_end().lines().map(str::to_string));
                }
            }
            "process" => {
                self.pid = int(b.get("systemProcessId")).map(|p| p as u32);
                self.go_on();
            }
            "stopped" => {
                let why = b.get("description").str().or(b.get("reason").str()).unwrap_or("stopped");
                let more = b.get("text").str().filter(|t| !t.is_empty() && *t != why);
                let why = more.map_or(why.to_string(), |t| format!("{why}: {t}"));
                self.forget();
                self.state = State::Stopped(why);
                self.stops += 1;
                self.thread = int(b.get("threadId")).unwrap_or(self.thread);
                self.ask("threads", Ask::Threads, obj([]));
                self.look_at(self.thread);
            }
            "continued" => self.go_on(),
            // What we ended ourselves has nothing to tell.
            "exited" if self.leaving.is_some() => {}
            "exited" => self.code = int(b.get("exitCode")).map(|c| c as i32),
            "terminated" => {
                self.end();
                self.ask("disconnect", Ask::Goodbye, obj([]));
            }
            "breakpoint" => self.place(None, b.get("breakpoint")),
            _ => {}
        }
    }

    fn end(&mut self) {
        self.forget();
        self.threads.clear();
        self.state = State::Ended(self.code);
    }

    fn go_on(&mut self) {
        if !self.ended() {
            self.forget();
            self.state = State::Running;
        }
    }

    /// Nothing about the last stop is true any more.
    fn forget(&mut self) {
        self.frames.clear();
        self.frame = 0;
        self.scopes.clear();
        self.vars.clear();
        self.asked.clear();
    }

    fn configure(&mut self) {
        for path in self.launch.breakpoints.keys().cloned().collect::<Vec<_>>() {
            self.send_breakpoints(&path);
        }
        if !self.launch.functions.is_empty() {
            let all = self.launch.functions.iter().map(|f| obj([("name", f.as_str().into())]));
            let all: Vec<Json> = all.collect();
            self.ask("setFunctionBreakpoints", Ask::Other, obj([("breakpoints", Json::Arr(all))]));
        }
        self.ask("configurationDone", Ask::Configured, obj([]));
    }

    fn place(&mut self, at: Option<(PathBuf, u32)>, b: &Json) {
        let id = int(b.get("id"));
        let Some(at) = at.or_else(|| self.ids.get(&id?).cloned()) else { return };
        if let Some(id) = id {
            self.ids.insert(id, at.clone());
        }
        let line = int(b.get("line")).map_or(at.1, |l| (l as u32).saturating_sub(1));
        if b.get("verified") == &true.into() {
            self.placed.insert(at, Some(line));
        } else if self.state != State::Starting {
            // Before the program is loaded, nothing is known about any of them.
            self.placed.insert(at, None);
        }
    }

    fn answer(&mut self, what: Ask, r: Result<&Json, String>) {
        let b = match (&what, r) {
            (_, Ok(b)) => b,
            (Ask::Evaluate(id), Err(e)) => {
                self.answers.insert(*id, Err(e));
                return;
            }
            (Ask::Initialize | Ask::Launch | Ask::Configured, Err(e)) => {
                self.said.push(e);
                self.stop();
                return;
            }
            (Ask::Other | Ask::Breakpoints(..), Err(e)) => return self.said.push(e),
            (_, Err(_)) => return,
        };
        match what {
            Ask::Initialize => {
                self.can_terminate = b.get("supportsTerminateRequest") == &true.into();
                let dir = self.launch.dir.display().to_string();
                let args = self.launch.args.iter().map(|a| a.as_str().into()).collect();
                // The last three are for lldb-dap and debugpy. Others ignore them.
                // Builds that are the same everywhere call the workspace `.`.
                let args = obj([
                    ("program", self.launch.program.as_str().into()),
                    ("args", Json::Arr(args)),
                    ("cwd", dir.as_str().into()),
                    ("runInTerminal", true.into()),
                    ("console", "integratedTerminal".into()),
                    (
                        "sourceMap",
                        Json::Arr(vec![Json::Arr(vec![".".into(), dir.as_str().into()])]),
                    ),
                ]);
                self.ask("launch", Ask::Launch, args);
            }
            Ask::Configured => {
                if self.state == State::Starting {
                    self.state = State::Running;
                }
            }
            Ask::Breakpoints(path, lines) => {
                for (line, b) in lines.into_iter().zip(b.get("breakpoints").arr()) {
                    self.place(Some((path.clone(), line)), b);
                }
            }
            Ask::Threads => {
                let all = b.get("threads").arr().iter();
                self.threads =
                    all.map(|t| (int(t.get("id")).unwrap_or(0), text(t.get("name")))).collect();
            }
            Ask::Stack(stop) if stop == self.stops && self.stopped() => {
                self.frames = b.get("stackFrames").arr().iter().map(|f| self.frame(f)).collect();
                // Stopped in a library: start at the first place we have a file for.
                let ours = |f: &Frame| {
                    f.path.as_ref().is_some_and(|p| p.starts_with(&self.launch.dir) && p.is_file())
                };
                let first = self.frames.iter().position(ours).unwrap_or(0);
                self.select_frame(first);
            }
            Ask::Scopes(frame) if self.here().is_some_and(|f| f.id == frame) => {
                let all = b.get("scopes").arr().iter();
                self.scopes = all
                    .map(|s| {
                        let name = text(s.get("name"));
                        let hint = s.get("presentationHint").str().unwrap_or_default();
                        let far = ["registers", "globals"].contains(&hint)
                            || name == "Registers"
                            || name.starts_with("Global")
                            || s.get("expensive") == &true.into();
                        Scope {
                            vars: int(s.get("variablesReference")).unwrap_or(0),
                            name,
                            closed: far,
                        }
                    })
                    .collect();
                for s in self.scopes.clone().iter().filter(|s| !s.closed) {
                    self.expand(s.vars);
                }
            }
            Ask::Variables(of) => {
                let all = b.get("variables").arr().iter();
                let all = all.map(|v| Variable {
                    name: text(v.get("name")),
                    value: text(v.get("value")),
                    kind: text(v.get("type")),
                    vars: int(v.get("variablesReference")).unwrap_or(0),
                });
                self.vars.insert(of, all.collect());
            }
            Ask::Evaluate(id) => {
                let v = Variable {
                    name: String::new(),
                    value: text(b.get("result")),
                    kind: text(b.get("type")),
                    vars: int(b.get("variablesReference")).unwrap_or(0),
                };
                self.answers.insert(id, Ok(v));
            }
            _ => {}
        }
    }

    fn frame(&self, f: &Json) -> Frame {
        let path = f.path("source/path").str().map(|p| {
            // `join` leaves whole paths as they are.
            let p = self.launch.dir.join(p);
            dirs::real(&p).unwrap_or(p)
        });
        Frame {
            id: int(f.get("id")).unwrap_or(0),
            name: text(f.get("name")),
            path,
            line: int(f.get("line")).map_or(0, |l| (l as u32).saturating_sub(1)),
        }
    }

    // ---- what we want from it

    fn send_breakpoints(&mut self, path: &Path) {
        let all = self.launch.breakpoints.get(path).cloned().unwrap_or_default();
        self.placed.retain(|(p, _), _| p != path);
        self.ids.retain(|_, (p, _)| p != path);
        let list = all.iter().map(|b| {
            let mut one = vec![("line".to_string(), Json::from(i64::from(b.line) + 1))];
            one.extend(b.condition.as_ref().map(|c| ("condition".into(), c.as_str().into())));
            Json::Obj(one)
        });
        let args = obj([
            ("source", obj([("path", path.to_string_lossy().into_owned().into())])),
            ("breakpoints", Json::Arr(list.collect())),
        ]);
        let lines = all.iter().map(|b| b.line).collect();
        self.ask("setBreakpoints", Ask::Breakpoints(path.to_path_buf(), lines), args);
    }

    pub fn set_breakpoints(&mut self, path: &Path, all: Vec<Breakpoint>) {
        self.launch.breakpoints.insert(path.to_path_buf(), all);
        if self.state != State::Starting && !self.ended() {
            self.send_breakpoints(path);
        }
    }

    fn on_thread(&self) -> Json {
        obj([("threadId", self.thread.into())])
    }

    pub fn go(&mut self) {
        if self.stopped() {
            let a = self.on_thread();
            self.ask("continue", Ask::Other, a);
            self.go_on();
        }
    }

    pub fn step(&mut self, s: Step) {
        if self.stopped() {
            let command = match s {
                Step::Over => "next",
                Step::Into => "stepIn",
                Step::Out => "stepOut",
            };
            let a = self.on_thread();
            self.ask(command, Ask::Other, a);
            self.go_on();
        }
    }

    pub fn pause(&mut self) {
        if self.state == State::Running {
            // Not stopped, so there may be no thread we know of. The first one will do.
            let thread = if self.thread == 0 { 1 } else { self.thread };
            self.ask("pause", Ask::Other, obj([("threadId", thread.into())]));
        }
    }

    /// Ends the program, and then the debugger.
    pub fn stop(&mut self) {
        if self.ended() || self.leaving.is_some() {
            return;
        }
        self.leaving = Some(Instant::now());
        let all = obj([("terminateDebuggee", true.into())]);
        self.ask("disconnect", Ask::Goodbye, all);
    }

    /// It was asked to stop and has not yet.
    pub fn is_leaving(&self) -> bool {
        self.leaving.is_some() && !self.ended()
    }

    pub fn look_at(&mut self, thread: i64) {
        self.thread = thread;
        let a = obj([
            ("threadId", thread.into()),
            ("startFrame", 0i64.into()),
            ("levels", 200i64.into()),
        ]);
        self.ask("stackTrace", Ask::Stack(self.stops), a);
    }

    pub fn select_frame(&mut self, i: usize) {
        let Some(id) = self.frames.get(i).map(|f| f.id) else { return };
        self.frame = i;
        self.scopes.clear();
        self.ask("scopes", Ask::Scopes(id), obj([("frameId", id.into())]));
    }

    /// Asks for what is inside of something, once.
    pub fn expand(&mut self, vars: i64) {
        if vars != 0 && self.stopped() && self.asked.insert(vars, true).is_none() {
            let a = obj([("variablesReference", vars.into())]);
            self.ask("variables", Ask::Variables(vars), a);
        }
    }

    pub fn variables(&self, vars: i64) -> Option<&[Variable]> {
        self.vars.get(&vars).map(Vec::as_slice)
    }

    /// `context` is `watch`, `hover` or `repl`. The answer will be under the id
    /// this returns.
    pub fn evaluate(&mut self, expression: &str, context: &str) -> i64 {
        let id = self.next;
        let frame = self.frames.get(self.frame).map_or(NULL, |f| f.id.into());
        let mut a = vec![
            ("expression".to_string(), Json::from(expression)),
            ("context".into(), context.into()),
        ];
        if frame != NULL {
            a.push(("frameId".into(), frame));
        }
        self.ask("evaluate", Ask::Evaluate(id), Json::Obj(a))
    }

    pub fn result(&self, id: i64) -> Option<&Result<Variable, String>> {
        self.answers.get(&id)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Debuggers take the program with them. Give this one a moment to.
        self.stop();
        for _ in 0..20 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn plain_text() {
        let s = "\u{274c}\u{fe0f} No source\n\u{1a}\té → ⚠";
        assert_eq!(super::plain(s), "No source\n\té → ⚠");
    }
}

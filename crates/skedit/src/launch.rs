//! Getting from a shell prompt to a window.
//!
//! `skedit` gives the prompt back as soon as its window is up. A window that
//! already has the right folder open takes the files instead of a new one: each
//! window listens on this machine only, and leaves a note saying where, with a
//! secret in it that only its owner can read.

use eframe::egui::Context;
use skedit_core::json::{Json, NULL, obj};
use skedit_core::{dirs, engine, ops};
use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Something to open, and where in it to go. Lines and columns start at one.
#[derive(Clone, Debug, PartialEq)]
pub struct Want {
    pub path: PathBuf,
    pub at: Option<(u64, u64)>,
}

impl Want {
    /// Understands `file`, `file:12` and `file:12:5`. A file that is really
    /// called that wins.
    pub fn parse(cwd: &Path, arg: &Path) -> Want {
        let whole = Want { path: ops::resolve(cwd, arg), at: None };
        let Some(text) = arg.to_str().filter(|_| !whole.path.exists()) else { return whole };
        let number = |t: &str| t.parse::<u64>().ok().filter(|n| *n > 0);
        // Compilers leave a colon at the end, and people copy that.
        let text = text.strip_suffix(':').unwrap_or(text);
        let Some((rest, last)) = text.rsplit_once(':') else { return whole };
        let Some(last) = number(last) else { return whole };
        let (path, at) = match rest.rsplit_once(':').and_then(|(p, l)| Some((p, number(l)?))) {
            Some((path, line)) => (path, (line, last)),
            None => (rest, (last, 1)),
        };
        if path.is_empty() {
            return whole;
        }
        Want { path: ops::resolve(cwd, path.as_ref()), at: Some(at) }
    }
}

/// The folder to show around a file: the workspace or repository it is in. A
/// file somewhere else is just that file.
pub fn folder_of(file: &Path) -> Option<PathBuf> {
    let dir = file.parent()?;
    let git = || dir.ancestors().find(|d| d.join(".git").exists()).map(Path::to_path_buf);
    engine::find_root(dir).map(|(root, _)| root).or_else(git)
}

/// Whether a window with `folder` open is the place for all of these.
fn fits(folder: &Path, files: &[Want]) -> bool {
    files.iter().all(|w| {
        let path = dirs::real(&w.path).unwrap_or_else(|_| w.path.clone());
        if path.is_dir() { path == folder } else { path.starts_with(folder) }
    })
}

// ---- windows that are open

/// What another `skedit` asked of this window.
pub struct Asked {
    pub files: Vec<Want>,
    /// Dropped when the files are closed again, which tells whoever waits.
    pub waiting: Option<TcpStream>,
}

pub struct Mailbox {
    asked: Receiver<Asked>,
    folder: Arc<Mutex<Option<PathBuf>>>,
    note: PathBuf,
}

fn notes() -> PathBuf {
    dirs::generated().join("windows")
}

fn note_of(pid: u32) -> PathBuf {
    notes().join(pid.to_string())
}

/// Only its owner may read this.
fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let mut how = fs::OpenOptions::new();
    how.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o600);
    how.open(path)?.write_all(text.as_bytes())
}

fn secret() -> String {
    // The standard library seeds these from the system's random numbers.
    (0..2).map(|_| format!("{:016x}", RandomState::new().build_hasher().finish())).collect()
}

impl Mailbox {
    pub fn open(ctx: &Context) -> io::Result<Mailbox> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let (secret, note) = (secret(), note_of(std::process::id()));
        fs::create_dir_all(notes())?;
        // Gone before it is written, so nobody keeps an older, readable one.
        let _ = fs::remove_file(&note);
        write_private(&note, &format!("{} {secret}\n", listener.local_addr()?.port()))?;
        let (tx, asked) = channel();
        let folder = Arc::new(Mutex::new(None));
        let (shared, ctx) = (folder.clone(), ctx.clone());
        thread::spawn(move || {
            for s in listener.incoming().flatten() {
                let (tx, shared, secret, ctx) =
                    (tx.clone(), shared.clone(), secret.clone(), ctx.clone());
                thread::spawn(move || {
                    if answer(s, &secret, &shared, &tx).is_ok() {
                        ctx.request_repaint();
                    }
                });
            }
        });
        Ok(Mailbox { asked, folder, note })
    }

    pub fn next(&self) -> Option<Asked> {
        self.asked.try_recv().ok()
    }

    /// Says which folder this window has open.
    pub fn set_folder(&self, folder: Option<&PathBuf>) {
        if let Ok(mut f) = self.folder.lock()
            && f.as_ref() != folder
        {
            *f = folder.cloned();
        }
    }
}

impl Drop for Mailbox {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.note);
    }
}

/// Our side of the conversation: they show the secret, we say what is open, they
/// send files if that suits them.
fn answer(
    mut s: TcpStream,
    secret: &str,
    folder: &Mutex<Option<PathBuf>>,
    tx: &Sender<Asked>,
) -> io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut r = BufReader::new(s.try_clone()?.take(4 * 1024 * 1024));
    let mut line = String::new();
    r.read_line(&mut line)?;
    if line.trim_end() != secret {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let open = folder.lock().ok().and_then(|f| f.clone());
    let open = open.and_then(|f| f.to_str().map(Json::from)).unwrap_or(NULL);
    s.write_all(format!("{open}\n").as_bytes())?;
    line.clear();
    if r.read_line(&mut line)? == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let ask = Json::parse(&line).map_err(io::Error::other)?;
    let one = |f: &Json| {
        let n = |k| f.get(k).num().map(|n| n as u64);
        Some(Want { path: f.get("path").str()?.into(), at: n("line").zip(n("col")) })
    };
    let files = ask.get("files").arr().iter().filter_map(one).collect();
    s.write_all(b"ok\n")?;
    let waiting = (ask.get("wait") == &Json::Bool(true)).then_some(s);
    tx.send(Asked { files, waiting }).map_err(io::Error::other)
}

struct Other {
    folder: PathBuf,
    stream: TcpStream,
}

/// Asks the window that left this note what it has open.
fn call(note: &Path) -> io::Result<Other> {
    let text = fs::read_to_string(note)?;
    let (port, secret) = text.trim().split_once(' ').ok_or(io::ErrorKind::InvalidData)?;
    let port: u16 = port.parse().map_err(io::Error::other)?;
    let at = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&at, Duration::from_millis(300))?;
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    stream.write_all(format!("{secret}\n").as_bytes())?;
    let mut line = String::new();
    BufReader::new(stream.try_clone()?).read_line(&mut line)?;
    let folder = Json::parse(&line).map_err(io::Error::other)?;
    let folder = folder.str().ok_or(io::ErrorKind::NotFound)?.into();
    Ok(Other { folder, stream })
}

/// Lets a window that is already open have the files. With `wait`, returns when
/// they are closed there.
fn hand_over(files: &[Want], wait: bool) -> bool {
    // A path we cannot write down is not worth a protocol of its own.
    if files.is_empty() || files.iter().any(|w| w.path.to_str().is_none()) {
        return false;
    }
    let mut best: Option<Other> = None;
    for note in fs::read_dir(notes()).into_iter().flatten().flatten().map(|e| e.path()) {
        match call(&note) {
            Ok(o) if fits(&o.folder, files) => {
                // Of two workspaces around a file, the inner one.
                let depth = |o: &Other| o.folder.components().count();
                if best.as_ref().is_none_or(|b| depth(b) < depth(&o)) {
                    best = Some(o);
                }
            }
            // Left behind by a window that did not get to clean up.
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
                let _ = fs::remove_file(note);
            }
            _ => {}
        }
    }
    let Some(Other { mut stream, .. }) = best else { return false };
    let files = files.iter().map(|w| {
        let mut f = vec![("path", Json::from(w.path.to_str().unwrap_or_default()))];
        if let Some((line, col)) = w.at {
            f.extend([("line", (line as usize).into()), ("col", (col as usize).into())]);
        }
        Json::Obj(f.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    });
    let ask = obj([("wait", wait.into()), ("files", Json::Arr(files.collect()))]);
    let mut reply = [0; 3];
    if stream.write_all(format!("{ask}\n").as_bytes()).is_err()
        || stream.read_exact(&mut reply).is_err()
    {
        return false;
    }
    if wait {
        let _ = stream.set_read_timeout(None);
        // Nothing more is ever said. The line goes dead when it is over.
        let _ = stream.read(&mut reply);
    }
    true
}

// ---- starting one

fn log_file() -> PathBuf {
    dirs::generated().join("skedit.log")
}

/// Starts the window as a program of its own, and stays only until it is up.
fn detach(args: &[PathBuf]) -> io::Result<ExitCode> {
    fs::create_dir_all(dirs::generated())?;
    let path = log_file();
    // One big log is no use to anyone.
    let old = fs::metadata(&path).is_ok_and(|m| m.len() > 1024 * 1024);
    let log = fs::OpenOptions::new().create(true).append(true).open(&path)?;
    if old {
        log.set_len(0)?;
    }
    let start = log.metadata()?.len();
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("--foreground").arg("--").args(args);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(log);
    // Ctrl+C at the prompt, or closing it, is not about us any more.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd.spawn()?;
    let (note, begin) = (note_of(child.id()), Instant::now());
    while !note.exists() && begin.elapsed() < Duration::from_secs(10) {
        if let Some(status) = child.try_wait()? {
            let mut said = String::new();
            let mut log = fs::File::open(&path)?;
            log.seek(SeekFrom::Start(start))?;
            let _ = log.read_to_string(&mut said);
            eprint!("{said}");
            return Ok(ExitCode::from(status.code().map_or(1, |c| c as u8)));
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(ExitCode::SUCCESS)
}

pub struct Options {
    pub args: Vec<PathBuf>,
    /// Do not come back before the files are closed. For `git commit`.
    pub wait: bool,
    /// A window of its own, whatever is open already.
    pub new: bool,
    /// Be the window, instead of starting it.
    pub foreground: bool,
}

/// Does everything that can be done without a window. Returns what to open when
/// this process is the one to do it.
pub fn launch(o: &Options) -> Result<Vec<Want>, ExitCode> {
    let cwd = std::env::current_dir().unwrap_or_default();
    let wants: Vec<Want> = o.args.iter().map(|a| Want::parse(&cwd, a)).collect();
    for (w, a) in wants.iter().zip(&o.args) {
        // A new file is fine. A new folder is what `ske new` is for.
        if a.to_string_lossy().ends_with(['/', '\\']) && !w.path.is_dir() {
            eprintln!("skedit: there is no folder {}", a.display());
            return Err(ExitCode::from(2));
        }
    }
    if o.foreground {
        return Ok(wants);
    }
    if !o.new && hand_over(&wants, o.wait) {
        return Err(ExitCode::SUCCESS);
    }
    // Windows already lets go of programs that are not made for a console.
    if o.wait || (cfg!(windows) && !cfg!(debug_assertions)) {
        return Ok(wants);
    }
    let args: Vec<PathBuf> = o.args.iter().map(|a| cwd.join(a)).collect();
    match detach(&args) {
        Ok(code) => Err(code),
        // Better a window that holds on to the terminal than none.
        Err(e) => {
            eprintln!("skedit: {e}");
            Ok(wants)
        }
    }
}

/// Opens a page in whatever browser people use.
pub fn browse(url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(format!("{url} is not a web page"));
    }
    let (program, first) = match () {
        // Not `start`: a shell would have ideas about the `&` in an address.
        () if cfg!(windows) => ("rundll32", Some("url.dll,FileProtocolHandler")),
        () if cfg!(target_os = "macos") => ("open", None),
        () => ("xdg-open", None),
    };
    let mut c = Command::new(program);
    c.args(first).arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = c.spawn().map_err(|e| format!("Could not open {url}: {program}: {e}"))?;
    // Someone has to hear that it is done.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_in_files_are_understood() {
        let cwd = dirs::real(&std::env::temp_dir()).unwrap();
        let p = |a: &str| {
            let w = Want::parse(&cwd, a.as_ref());
            (w.path.strip_prefix(&cwd).unwrap().to_path_buf(), w.at)
        };
        assert_eq!(p("no/a.rs"), ("no/a.rs".into(), None));
        assert_eq!(p("no/a.rs:12"), ("no/a.rs".into(), Some((12, 1))));
        assert_eq!(p("no/a.rs:12:5"), ("no/a.rs".into(), Some((12, 5))));
        assert_eq!(p("no/a.rs:12:5:"), ("no/a.rs".into(), Some((12, 5))));
        assert_eq!(p("no/a.rs:0"), ("no/a.rs:0".into(), None));
        assert_eq!(p("no/a.rs:b"), ("no/a.rs:b".into(), None));
        let whole = cwd.join("no/a.rs:12");
        assert_eq!(p(whole.to_str().unwrap()), ("no/a.rs".into(), Some((12, 1))));
        // Windows has no such names: this would write to a hidden part of another file.
        #[cfg(not(windows))]
        {
            let odd = format!("skedit-odd-{}:7", std::process::id());
            fs::write(cwd.join(&odd), "").unwrap();
            assert_eq!(p(&odd), (odd.clone().into(), None), "a file with that very name");
            fs::remove_file(cwd.join(&odd)).unwrap();
        }
    }

    #[test]
    fn a_window_takes_what_is_in_its_folder() {
        let dir = dirs::real(&std::env::temp_dir()).unwrap();
        let want = |p: PathBuf| Want { path: p, at: None };
        assert!(fits(&dir, &[want(dir.join("new/file.c"))]));
        assert!(fits(&dir, &[want(dir.clone())]));
        assert!(!fits(&dir.join("sub"), &[want(dir.join("sub/a")), want(dir.join("b"))]));
        assert!(!fits(&dir.join("sub"), &[want(dir.clone())]));
        assert!(!fits(&dir.join("su"), &[want(dir.join("sub/a"))]));
    }

    #[test]
    fn nobody_gets_in_without_the_secret() {
        let folder = Mutex::new(Some(PathBuf::from("/w")));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let at = listener.local_addr().unwrap();
        let talk = |say: &str| {
            let mut c = TcpStream::connect(at).unwrap();
            c.write_all(say.as_bytes()).unwrap();
            c.shutdown(std::net::Shutdown::Write).unwrap();
            let (tx, rx) = channel();
            let r = answer(listener.accept().unwrap().0, "s3cret", &folder, &tx);
            let mut heard = String::new();
            c.read_to_string(&mut heard).unwrap();
            (r.is_ok(), heard, rx.try_recv().ok().map(|a| a.files))
        };
        let ask = r#"{"wait":false,"files":[{"path":"/w/a","line":3,"col":4}]}"#;
        assert_eq!(talk(&format!("wrong\n{ask}\n")), (false, String::new(), None));
        let files = vec![Want { path: "/w/a".into(), at: Some((3, 4)) }];
        assert_eq!(talk(&format!("s3cret\n{ask}\n")), (true, "\"/w\"\nok\n".into(), Some(files)));
    }
}

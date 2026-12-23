//! Programs we talk to in JSON, over their stdin and stdout: language servers and
//! debug adapters. Both put a `Content-Length` in front of each message.

use crate::json::Json;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub(crate) struct Wire {
    pub child: Child,
    pub out: Sender<Vec<u8>>,
}

pub(crate) fn frame(msg: &Json) -> Vec<u8> {
    let body = msg.to_string();
    format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

/// Starts one. `heard` gets every message, and at last the reason it stopped. It
/// runs on its own thread, and returns false to hear no more.
pub(crate) fn start(
    command: &[String],
    dir: &Path,
    env: &[(String, String)],
    mut heard: impl FnMut(Result<Json, String>) -> bool + Send + 'static,
) -> io::Result<Wire> {
    let (program, args) = command.split_first().ok_or(io::ErrorKind::InvalidInput)?;
    let mut child = Command::new(program)
        .args(args)
        .current_dir(dir)
        .envs(env.iter().map(|(k, v)| (k, v)))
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

    thread::spawn(move || {
        let mut r: BufReader<ChildStdout> = BufReader::new(stdout);
        let why = loop {
            match read_message(&mut r) {
                Ok(Some(msg)) => {
                    if !heard(Ok(msg)) {
                        return;
                    }
                }
                Ok(None) => break "it stopped".to_string(),
                Err(e) => break e.to_string(),
            }
        };
        // What it said may still be on its way.
        thread::sleep(Duration::from_millis(50));
        let said = last_words.lock().map(|l| l.clone()).unwrap_or_default();
        heard(Err(if said.is_empty() { why } else { said }));
    });
    Ok(Wire { child, out })
}

pub(crate) fn read_message(r: &mut impl BufRead) -> io::Result<Option<Json>> {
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

//! Running buck2 or bazel, and making sense of what they print.

use crate::workspace::{Label, Workspace};
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Build,
    Test,
    Run,
}

impl Verb {
    pub fn name(self) -> &'static str {
        match self {
            Verb::Build => "build",
            Verb::Test => "test",
            Verb::Run => "run",
        }
    }
}

#[derive(Debug)]
pub enum Output {
    Line(String),
    /// All output has been read. Next, call [`Job::finish`].
    End,
}

pub struct Job {
    pub verb: Verb,
    /// `//...` when empty.
    pub targets: Vec<Label>,
    pub command: String,
    pub output: Receiver<Output>,
    child: Child,
}

pub fn command(ws: &Workspace, verb: Verb, targets: &[Label], extra: &[String]) -> Command {
    let mut cmd = Command::new(ws.engine.name());
    cmd.arg(verb.name()).current_dir(&ws.root);
    if targets.is_empty() {
        cmd.arg("//...");
    }
    cmd.args(targets.iter().map(Label::to_string));
    if !extra.is_empty() {
        cmd.arg("--").args(extra);
    }
    cmd
}

impl Job {
    /// Starts in the background. `wake` is called when there is new output.
    pub fn start(
        ws: &Workspace,
        verb: Verb,
        targets: Vec<Label>,
        wake: impl Fn() + Send + Clone + 'static,
    ) -> Result<Job, String> {
        let mut cmd = command(ws, verb, &targets, &[]);
        let shown: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        let program = ws.engine.name();
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => {
                    format!("{program} is not installed, or not on PATH")
                }
                _ => format!("could not start {program}: {e}"),
            })?;
        let (tx, output) = channel();
        let (out, err) = (child.stdout.take(), child.stderr.take());
        let readers = [
            out.map(|o| read_lines(o, tx.clone(), wake.clone())),
            err.map(|e| read_lines(e, tx.clone(), wake.clone())),
        ];
        thread::spawn(move || {
            for r in readers.into_iter().flatten() {
                let _ = r.join();
            }
            let _ = tx.send(Output::End);
            wake();
        });
        Ok(Job { verb, targets, command: format!("{program} {}", shown.join(" ")), output, child })
    }

    pub fn finish(mut self) -> bool {
        self.child.wait().is_ok_and(|s| s.success())
    }

    pub fn stop(&mut self) {
        let _ = self.child.kill();
    }
}

fn read_lines(
    r: impl Read + Send + 'static,
    tx: Sender<Output>,
    wake: impl Fn() + Send + 'static,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut r = BufReader::new(r);
        let mut raw = Vec::new();
        while r.read_until(b'\n', &mut raw).is_ok_and(|n| n > 0) {
            let line = plain(String::from_utf8_lossy(&raw).trim_end());
            raw.clear();
            if tx.send(Output::Line(line)).is_err() {
                return;
            }
            wake();
        }
    })
}

/// Drops terminal colours, and the timestamp buck2 puts on each line.
pub fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
        } else if chars.next_if_eq(&'[').is_some() {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        }
    }
    if let Some((stamp, rest)) = out.strip_prefix('[').and_then(|r| r.split_once(']'))
        && stamp.len() > 18
        && stamp.as_bytes()[4] == b'-'
        && stamp.contains('T')
    {
        return rest.strip_prefix(' ').unwrap_or(rest).to_string();
    }
    out
}

/// Finds `path:line:col` in compiler output. Columns and lines count from one.
pub fn location(ws: &Workspace, line: &str) -> Option<(PathBuf, u32, u32)> {
    for word in line.split_whitespace() {
        let word = word.trim_matches(|c: char| "()[]'\"`,".contains(c));
        let mut parts = word.split(':');
        let (Some(path), Some(l)) = (parts.next(), parts.next()) else { continue };
        let Ok(l) = l.parse::<u32>() else { continue };
        let col = parts.next().and_then(|c| c.parse().ok()).unwrap_or(1);
        let path = ws.root.join(path);
        if l > 0 && path.is_file() {
            return Some((path, l, col));
        }
    }
    None
}

/// The target a line says has failed.
pub fn failed_target(line: &str) -> Option<Label> {
    let rest = line.split_once("Action failed: ").or_else(|| line.split_once("✗ Fail: "))?.1;
    let raw = rest.split([' ', '(']).next()?;
    let none = Label { cell: String::new(), package: String::new(), name: String::new() };
    let mut l = Label::parse(raw, &none);
    if l.cell == "root" {
        l.cell.clear();
    }
    Some(l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_is_cleaned_up() {
        assert_eq!(
            plain("[2026-12-22T23:00:30.239+01:00] \u{1b}[38;5;10mPass 2\u{1b}[39m."),
            "Pass 2."
        );
        assert_eq!(plain("[1/2] linking"), "[1/2] linking");
        let l = failed_target("Action failed: root//libs/a:a (cxx_compile a.c)").unwrap();
        assert_eq!(l.to_string(), "//libs/a:a");
    }
}

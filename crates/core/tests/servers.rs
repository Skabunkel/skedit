//! Talks to real language servers, where they are installed.

use skedit_core::json::Json;
use skedit_core::lsp::{Client, Event, Pos};
use skedit_core::refactor::changed;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct Talk {
    client: Client,
    dir: PathBuf,
}

impl Drop for Talk {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn start(name: &str, command: &str, files: &[(&str, &str)]) -> Option<Talk> {
    let dir = std::env::temp_dir().join(format!("skedit-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (path, text) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let dir = skedit_core::dirs::real(&dir).unwrap();
    let options = Json::parse(r#"{"checkOnSave": false, "cachePriming": {"enable": false}}"#);
    let Ok(client) = Client::start(&[command.to_string()], &dir, options.ok(), || {}) else {
        eprintln!("{command} is not installed, so this tests nothing");
        let _ = fs::remove_dir_all(&dir);
        return None;
    };
    let mut t = Talk { client, dir };
    // Some have a stand-in that only says it is not there.
    if t.wait(|e| matches!(e, Event::Ready | Event::Exited(_))).is_none_or(|e| e != "ready") {
        return None;
    }
    Some(t)
}

impl Talk {
    fn next(&mut self, until: Instant) -> Option<Event> {
        self.client.events.recv_timeout(until.saturating_duration_since(Instant::now())).ok()
    }

    fn wait(&mut self, f: impl Fn(&Event) -> bool) -> Option<&'static str> {
        let until = Instant::now() + Duration::from_secs(20);
        while let Some(e) = self.next(until) {
            if f(&e) {
                return Some(if matches!(e, Event::Exited(_)) { "gone" } else { "ready" });
            }
        }
        None
    }

    /// Asks until there is an answer that will do. A server that is still reading
    /// the project does not know everything yet.
    #[track_caller]
    fn ask<T>(
        &mut self,
        ask: impl Fn(&mut Client) -> i64,
        good: impl Fn(Event, i64) -> Option<T>,
    ) -> T {
        let until = Instant::now() + Duration::from_secs(20);
        let mut last = String::new();
        while Instant::now() < until {
            let id = ask(&mut self.client);
            let soon = Instant::now() + Duration::from_millis(1500);
            while let Some(e) = self.next(soon) {
                last = format!("{e:?}");
                let ours = !matches!(&e, Event::Nothing { id: n, .. } if *n == id);
                if let Some(t) = good(e, id) {
                    return t;
                }
                if !ours {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("no good answer in time, only {last}");
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.dir.join(path)).unwrap()
    }
}

fn at(text: &str, what: &str) -> Pos {
    let i = text.find(what).unwrap_or_else(|| panic!("no {what} in {text}"));
    let line = text[..i].matches('\n').count() as u32;
    Pos { line, col: (i - text[..i].rfind('\n').map_or(0, |n| n + 1)) as u32 }
}

const LIB: &str = "\
mod other;

pub fn double(number: i32) -> i32 {
    let mut total = number + 1;
    total += number;
    total
}
";
const OTHER: &str = "pub fn four() -> i32 {\n    crate::double(2)\n}\n";

#[test]
fn rust_analyzer_renames_and_explains() {
    let files = [
        ("Cargo.toml", "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
        ("src/lib.rs", LIB),
        ("src/other.rs", OTHER),
    ];
    let Some(mut t) = start("ra", "rust-analyzer", &files) else { return };
    let lib = t.dir.join("src/lib.rs");
    let can = t.client.can().unwrap().clone();
    assert!(can.changes && can.tokens && can.hints && can.uses && can.rename && can.actions);
    assert!(t.client.utf8());

    // What it has is put together from changes, so later answers fit this text.
    t.client.open(&lib, "rust", "mod other;\n// å😀\n");
    t.client.change(&lib, &format!("// å😀 gone\n{LIB}"));
    t.client.change(&lib, LIB);

    let name = at(LIB, "double");
    let edits = t.ask(
        |c| c.rename(&lib, name, "twice"),
        |e, id| match e {
            Event::Renamed { id: n, edits } if n == id && edits.files.len() == 2 => Some(edits),
            _ => None,
        },
    );
    for (path, old) in [("src/lib.rs", LIB), ("src/other.rs", OTHER)] {
        assert_eq!(t.read(path), old);
        let new = changed(old, &edits.files[&t.dir.join(path)], true).unwrap();
        assert_eq!(new, old.replace("double", "twice"));
    }

    // Renaming a module moves its file.
    let edits = t.ask(
        |c| c.rename(&lib, at(LIB, "other"), "more"),
        |e, id| match e {
            Event::Renamed { id: n, edits } if n == id => Some(edits),
            _ => None,
        },
    );
    assert_eq!(edits.moves, [(t.dir.join("src/other.rs"), t.dir.join("src/more.rs"))]);

    let why = t.ask(
        |c| c.rename(&lib, name, "not a name"),
        |e, id| match e {
            Event::Nothing { id: n, why } if n == id => Some(why),
            _ => None,
        },
    );
    assert!(!why.is_empty());

    let uses = t.ask(
        |c| c.uses(&lib, name, true),
        |e, id| match e {
            Event::Uses { id: n, places } if n == id && places.len() > 1 => Some(places),
            _ => None,
        },
    );
    assert!(uses.contains(&(t.dir.join("src/other.rs"), Pos { line: 1, col: 11 })));

    let tokens = t.ask(
        |c| c.tokens(&lib),
        |e, id| match e {
            Event::Tokens { id: n, tokens } if n == id && !tokens.is_empty() => Some(tokens),
            _ => None,
        },
    );
    let style = |p| tokens.iter().find(|t| t.at == p).map(|t| t.style).unwrap();
    assert!(style(at(LIB, "total = ")).changes);
    assert!(!style(at(LIB, "number: i32")).changes);

    let end = Pos { line: 7, col: 0 };
    let hints = t.ask(
        |c| c.hints(&lib, Pos::default(), end),
        |e, id| match e {
            Event::Hints { id: n, hints } if n == id && !hints.is_empty() => Some(hints),
            _ => None,
        },
    );
    assert_eq!((hints[0].at, hints[0].text.as_str()), (Pos { line: 3, col: 17 }, ": i32"));

    // Most changes are worked out only once someone wants them.
    let sum = at(LIB, "number + 1");
    let actions = t.ask(
        |c| c.actions(&lib, sum, Pos { col: sum.col + 10, ..sum }, vec![]),
        |e, id| match e {
            Event::Actions { id: n, actions } if n == id && !actions.is_empty() => Some(actions),
            _ => None,
        },
    );
    let extract = actions.iter().find(|a| a.kind.starts_with("refactor.extract")).unwrap();
    assert!(can.resolve && extract.edits.is_none());
    let whole = t.ask(
        |c| c.resolve(extract),
        |e, id| match e {
            Event::Resolved { id: n, action } if n == id => Some(action),
            _ => None,
        },
    );
    let new = changed(LIB, &whole.edits.unwrap().files[&lib], true).unwrap();
    assert_ne!(new, LIB);
}

#[test]
fn clangd_renames_and_explains() {
    let c = "static int twice(int number) {\n    return number * 2;\n}\n\nint four(void) {\n    \
             return twice(2);\n}\n";
    let Some(mut t) = start("clangd", "clangd", &[("a.c", c)]) else { return };
    let path = t.dir.join("a.c");
    let utf8 = t.client.utf8();
    t.client.open(&path, "c", "int å;\r\n");
    t.client.change(&path, c);
    let edits = t.ask(
        |x| x.rename(&path, at(c, "twice"), "double_it"),
        |e, id| match e {
            Event::Renamed { id: n, edits } if n == id => Some(edits),
            _ => None,
        },
    );
    let new = changed(c, &edits.files[&path], utf8).unwrap();
    assert_eq!(new, c.replace("twice", "double_it"));
    let symbols = t.ask(
        |x| x.symbols(&path),
        |e, id| match e {
            Event::Symbols { id: n, symbols } if n == id => Some(symbols),
            _ => None,
        },
    );
    let names: Vec<_> = symbols.iter().map(|s| (s.name.as_str(), s.kind)).collect();
    assert_eq!(names, [("twice", "function"), ("four", "function")]);
    let tokens = t.ask(
        |x| x.tokens(&path),
        |e, id| match e {
            Event::Tokens { id: n, tokens } if n == id && !tokens.is_empty() => Some(tokens),
            _ => None,
        },
    );
    assert!(tokens.iter().any(|t| t.at == at(c, "twice(2)")));
}

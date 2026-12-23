//! Talks to a real debugger, if there is one here.

use skedit_core::dap::{Breakpoint, Breakpoints, Launch, Session, State, Step, Variable};
use skedit_core::template::Templates;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const PROGRAM: &str = r#"#include <stdio.h>
#include <stdlib.h>

struct pet {
    const char *name;
    int age;
};

int older(struct pet *p, int by) {
    p->age += by;
    return p->age;
}

int main(int argc, char **argv) {
    struct pet p = {"Sill", 3};
    for (int i = 0; i < 4; i++) {
        older(&p, i);
    }
    printf("%s is %d, %s\n", p.name, p.age, argc > 1 ? argv[1] : "-");
    return p.age;
}
"#;

fn until(s: &mut Session, what: &str, f: impl Fn(&Session) -> bool) {
    let start = Instant::now();
    while !f(s) {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "no {what}: {:?} {:#?}",
            s.state,
            s.said
        );
        s.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Stopped, and we know where.
fn stop(s: &mut Session, n: u64) {
    until(s, "stop", |s| s.stops == n && s.here().is_some() && !s.scopes.is_empty());
}

fn has(program: &str, arg: &str) -> bool {
    Command::new(program).arg(arg).output().is_ok_and(|o| o.status.success())
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("skedit-dap-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    dir.canonicalize().unwrap()
}

fn var(s: &Session, name: &str) -> Option<Variable> {
    let all = s.scopes.iter().filter_map(|x| s.variables(x.vars)).flatten();
    all.into_iter().find(|v| v.name == name).cloned()
}

fn value(s: &Session, name: &str) -> Option<String> {
    var(s, name).map(|v| v.value)
}

fn launch(dir: &Path, breakpoints: Breakpoints) -> Launch {
    Launch {
        adapter: ["gdb", "-nx", "-i", "dap"].map(String::from).to_vec(),
        program: dir.join("pets").display().to_string(),
        args: vec!["two words".into()],
        dir: dir.to_path_buf(),
        env: vec![],
        breakpoints,
        functions: vec![],
    }
}

#[test]
fn debugs_a_program() {
    if !cfg!(target_os = "linux") || !has("gdb", "--version") || !has("cc", "--version") {
        return eprintln!("skipped: needs gdb and cc");
    }
    let dir = folder("c");
    std::fs::write(dir.join("src/pets.c"), PROGRAM).unwrap();
    // Paths as buck2 has them: from the root, which is called `.`.
    let map = format!("-ffile-prefix-map={}=.", dir.display());
    let args = ["-g", "-O0", &map, "src/pets.c", "-o", "pets"];
    assert!(Command::new("cc").args(args).current_dir(&dir).status().unwrap().success());

    let file = dir.join("src/pets.c");
    let at = |line, c: Option<&str>| Breakpoint { line, condition: c.map(String::from) };
    // The second one is on an empty line at the end, where nothing can stop.
    let all = Breakpoints::from([(file.clone(), vec![at(9, Some("by == 2")), at(300, None)])]);
    let mut s = Session::start(launch(&dir, all), || {}).unwrap();

    stop(&mut s, 1);
    let here = s.here().unwrap().clone();
    assert_eq!((here.path.as_ref(), here.line, &*here.name), (Some(&file), 9, "older"));
    assert_eq!(s.is_placed(&file, 9), Some(true));
    assert_ne!(s.is_placed(&file, 300), Some(true));
    assert!(s.pid.is_some());
    until(&mut s, "variables", |s| value(s, "by").is_some());
    assert_eq!(value(&s, "by").as_deref(), Some("2"));

    let sum = s.evaluate("p->age + by", "watch");
    let bad = s.evaluate("nothing_like_it", "watch");
    until(&mut s, "answers", |s| s.result(sum).is_some() && s.result(bad).is_some());
    assert_eq!(s.result(sum).unwrap().as_ref().unwrap().value, "6");
    assert!(s.result(bad).unwrap().is_err());

    // One frame up, and into a struct.
    assert_eq!(s.frames.len(), 2);
    s.select_frame(1);
    until(&mut s, "locals of main", |s| value(s, "i").is_some());
    let p = var(&s, "p").unwrap().vars;
    s.expand(p);
    until(&mut s, "fields", |s| s.variables(p).is_some());
    let fields = s.variables(p).unwrap();
    assert_eq!((fields[1].name.as_str(), fields[1].value.as_str()), ("age", "4"));

    s.step(Step::Over);
    stop(&mut s, 2);
    assert_eq!(s.here().unwrap().line, 10);
    s.step(Step::Out);
    stop(&mut s, 3);
    assert_eq!(s.here().unwrap().name, "main");

    // Breakpoints can change on the way.
    s.set_breakpoints(&file, vec![at(18, None)]);
    s.go();
    assert_eq!(s.state, State::Running);
    stop(&mut s, 4);
    assert_eq!(s.here().unwrap().line, 18);
    s.go();
    until(&mut s, "end", Session::ended);
    assert_eq!(s.state, State::Ended(Some(9)));
    assert!(s.said.iter().any(|l| l == "Sill is 9, two words"), "{:#?}", s.said);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn stops_when_told_and_says_what_is_wrong() {
    if !cfg!(target_os = "linux") || !has("gdb", "--version") {
        return eprintln!("skipped: needs gdb");
    }
    let dir = folder("bad");
    let mut s = Session::start(launch(&dir, Breakpoints::new()), || {}).unwrap();
    until(&mut s, "end", Session::ended);
    assert!(s.said.iter().any(|l| l.contains("pets")), "{:#?}", s.said);

    let mut l = launch(&dir, Breakpoints::new());
    (l.program, l.args) = ("/bin/sleep".into(), vec!["60".into()]);
    let mut s = Session::start(l, || {}).unwrap();
    until(&mut s, "start", |s| s.pid.is_some() && s.state == State::Running);
    let pid = s.pid.unwrap();
    s.pause();
    until(&mut s, "pause", Session::stopped);
    s.stop();
    until(&mut s, "end", Session::ended);
    drop(s);
    assert!(!Path::new(&format!("/proc/{pid}")).exists(), "it is still there");

    let mut l = launch(&dir, Breakpoints::new());
    l.adapter = vec!["no-such-debugger".into()];
    assert!(Session::start(l, || {}).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

/// gdb starts programs with the shell of whoever uses it. What that has in its
/// settings is not for us to run, or to measure.
#[test]
fn the_shell_stays_out_of_it() {
    if !cfg!(target_os = "linux") || !has("gdb", "--version") {
        return eprintln!("skipped: needs gdb");
    }
    let dir = folder("shell");
    let shell = dir.join("shell");
    std::fs::write(&shell, "#!/bin/sh\n: > \"$0-was-used\"\nexec /bin/sh \"$@\"\n").unwrap();
    assert!(Command::new("chmod").arg("+x").arg(&shell).status().unwrap().success());
    let mut all = Templates::default();
    all.load_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/proj_templates"));
    let ours = all.all.iter().flat_map(|t| &t.languages).flat_map(|l| &l.debuggers);
    let ours: Vec<_> = ours.filter(|d| d[0].ends_with("gdb") && has(&d[0], "--version")).collect();
    assert!(!ours.is_empty());
    for d in ours {
        let mut l = launch(&dir, Breakpoints::new());
        l.adapter = d.iter().map(|a| a.replace("{{tty}}", "/dev/null")).collect();
        l.program = "/bin/sh".into();
        // It is still what the program gets to see.
        l.args = vec!["-c".into(), "test \"$SHELL\" = \"$0\"".into(), shell.display().to_string()];
        l.env = vec![("SHELL".into(), shell.display().to_string())];
        let mut s = Session::start(l, || {}).unwrap();
        until(&mut s, "end", Session::ended);
        assert_eq!(s.state, State::Ended(Some(0)), "{d:?}: {:#?}", s.said);
        assert!(!dir.join("shell-was-used").exists(), "{d:?}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

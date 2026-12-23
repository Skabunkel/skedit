//! Runs a real program with our library in it.

use skedit_core::heap::{self, Heap};
use std::io::{Read, Write};
use std::process::{Command, Stdio};

const PROGRAM: &str = r#"#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static void *kept[1000];

static void keep(int i) {
    kept[i] = malloc(10000);
}

static void *churn(void *arg) {
    for (int i = 0; i < 300000; i++) {
        char *p = malloc(16 + i % 500);
        p = realloc(p, 2000);
        memset(p, 1, 10);
        free(p);
    }
    return arg;
}

int main(void) {
    for (int i = 0; i < 1000; i++) keep(i);
    pthread_t t[4];
    for (int i = 0; i < 4; i++) pthread_create(&t[i], NULL, churn, NULL);
    for (int i = 0; i < 4; i++) pthread_join(t[i], NULL);
    if (!fork()) {
        for (int i = 0; i < 1000; i++) free(kept[i]);
        _exit(0);
    }
    puts("ready");
    fflush(stdout);
    getchar();
    for (int i = 0; i < 1000; i++) free(kept[i]);
    return 0;
}
"#;

#[test]
fn finds_what_holds_memory() {
    let cc = Command::new("cc").arg("--version").output().is_ok_and(|o| o.status.success());
    if !heap::available() || !cc {
        return eprintln!("skipped: needs glibc and cc");
    }
    let dir = std::env::temp_dir().join(format!("skedit-heap-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    std::fs::write(dir.join("leak.c"), PROGRAM).unwrap();
    let map = format!("-ffile-prefix-map={}=.", dir.display());
    let args = ["-g", "-O0", "-pthread", &map, "leak.c", "-o", "leak"];
    assert!(Command::new("cc").args(args).current_dir(&dir).status().unwrap().success());

    let mut h = Heap::prepare(&dir).unwrap();
    assert!(h.read().is_err(), "nothing has started");
    let mut child = Command::new(dir.join("leak"))
        .envs(h.env())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = [0; 6];
    child.stdout.as_mut().unwrap().read_exact(&mut said).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));

    let r = h.read().unwrap();
    let lines = heap::by_line(&r.sites, |p| p.starts_with(&dir));
    let top = &lines[0];
    assert_eq!(top.calls[0].function, "keep", "{top:#?}");
    assert_eq!((top.calls[0].path.as_ref(), top.calls[0].line), (Some(&dir.join("leak.c")), 9));
    assert_eq!(top.calls[1].function, "main");
    assert_eq!(top.live_count, 1000);
    assert!((10_000_000..10_100_000).contains(&top.live_bytes), "{}", top.live_bytes);
    assert!((10_000_000..11_000_000).contains(&r.live), "{}", r.live);
    // 1.2 million times malloc and realloc. Not all were looked at, but it adds up.
    let sum = |name: &str| {
        let all = lines.iter().filter(|s| s.calls.first().is_some_and(|c| c.function == name));
        all.fold((0, 0), |(n, live), s| (n + s.all_count, live + s.live_bytes))
    };
    let (n, live) = sum("churn");
    assert!((2_000_000..2_800_000).contains(&n), "{n}");
    assert!(live < 100_000, "{live}");
    assert!(r.count > 2_400_000);

    child.stdin.as_mut().unwrap().write_all(b"\n").unwrap();
    assert!(child.wait().unwrap().success());
    let r = h.read().unwrap();
    let lines = heap::by_line(&r.sites, |p| p.starts_with(&dir));
    let keep = lines.iter().find(|s| s.calls.first().is_some_and(|c| c.function == "keep"));
    assert_eq!(keep.unwrap().live_bytes, 0);
    let _ = std::fs::remove_dir_all(dir);
}

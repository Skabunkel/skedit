//! The syntax files skedit comes with, tried on examples.

use skedit_core::examples;
use skedit_core::highlight::{Highlighter, State};
use skedit_core::names;
use skedit_core::template::Templates;
use skedit_core::tree::Outline;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use std::{env, fs};

fn here(p: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(p)
}

fn bundled() -> Arc<Templates> {
    let mut t = Templates::default();
    t.load_dir(&here("../../templates/proj_templates"));
    t.load_dir(&here("../../templates/lang_templates"));
    assert!(t.errors.is_empty(), "{:?}", t.errors);
    let warnings: Vec<_> = t.all.iter().flat_map(|t| &t.warnings).collect();
    assert!(warnings.is_empty(), "{warnings:?}");
    Arc::new(t)
}

#[test]
fn examples_have_the_right_colours() {
    let t = bundled();
    let mut bad = Vec::new();
    for e in fs::read_dir(here("tests/colours")).unwrap().flatten() {
        let path = e.path();
        let l = t.language(&path).unwrap();
        let h = Highlighter::new(&l.syntax).with(&t);
        // Git can check these out with other line ends.
        let text = fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
        let (good, wrong) = examples::check(&h, &text);
        assert!(good + wrong.len() > 4, "{}: only {good} expectations", path.display());
        bad.extend(wrong.iter().map(|(n, e)| format!("{}:{n}: {e}", path.display())));
    }
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

fn outline(file: &str, text: &str) -> Outline {
    let t = bundled();
    names::read(text, t.language(Path::new(file)).unwrap(), &t)
}

fn defs(file: &str, text: &str) -> String {
    let o = outline(file, text);
    let mut all: Vec<_> = o.defs.iter().collect();
    all.sort_by_key(|d| d.at.start);
    let one = |d: &&skedit_core::tree::Def| {
        format!("{}{} {}", if d.public { "" } else { "-" }, d.kind, o.name(d))
    };
    all.iter().map(one).collect::<Vec<_>>().join(", ")
}

#[test]
fn names_in_bundled_languages() {
    assert_eq!(
        defs(
            "a.rs",
            "pub(crate) async fn go<T>(a: T, mut b: u8) -> u8 { let x = Foo { c: 1, d }; x }\n\
             struct P { pub x: f32, y: Vec<u8> }\nenum E { A, B(u8), C { z: u8 } }\n\
             impl P { fn len(&self) {} }\nmacro_rules! hi { () => {} }\npub const N: u8 = 1;"
        ),
        "function go, variable a, variable b, variable x, -struct P, field x, -field y, \
         -enum E, variant A, variant B, variant C, -function len, macro hi, constant N"
    );
    assert_eq!(
        defs(
            "a.c",
            "#define MAX 1\nint greet(const char *who, int n);\ntypedef struct { int a; } Foo;\n\
             struct Bar { int len; char *s; };\nenum Color { RED, BLUE = 2 };\n\
             static int go(void) {\n  int x = 1, y;\n  for (int i = 0; i < x; i++) greet(\"a\", i);\n\
             if (x) { return go(); }\n}\n"
        ),
        "macro MAX, declaration greet, variable who, variable n, type Foo, struct Bar, field len, \
         field s, enum Color, constant RED, constant BLUE, function go, variable x, variable i"
            .replace("variable who, variable n, ", "")
    );
    assert_eq!(
        defs(
            "a.cpp",
            "namespace geo {\nclass Shape : public Base {\n public:\n  Shape(int a) : size_(a) {}\n\
             int size() const { return size_; }\n  int size_;\n};\n}\n\
             int geo::Shape::area(const Shape& other) { auto k = 1; }\nusing Id = int;\n"
        ),
        "namespace geo, struct Shape, function Shape, variable a, function size, field size_, \
         function area, variable other, type Id"
    );
    assert_eq!(
        defs(
            "a.py",
            "class A:\n    def go(self, x=1):\n        self.n = x\n        for i in x: pass\nB = A()\n"
        ),
        "class A, function go, variable self, variable x, field n, variable i, variable B"
    );
    assert_eq!(
        defs("a.sh", "X=1\ngo() {\n  local y=2\n}\n"),
        "variable X, function go, variable y"
    );
    assert_eq!(
        defs("BUCK", "N = 1\ndef f(a):\n    return a\n"),
        "variable N, function f, variable a"
    );
}

/// What people copy first has to work.
#[test]
fn the_example_in_the_docs_works() {
    let docs = fs::read_to_string(here("../../docs/syntax.md")).unwrap().replace("\r\n", "\n");
    let start = docs.find("syntax(version = 1").unwrap();
    let example = &docs[start..start + docs[start..].find("```").unwrap()];
    let (s, warnings) = skedit_core::syntax::Syntax::parse(example).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let h = Highlighter::new(&Arc::new(s));
    let code = r#"
pub fn add(a: i32) void {
    const s = @min(0x1F, "{d}\n");
    //        ^^^^ macro
    //             ^^^^ number
    //                    ^^^ property
    //                       ^^ escape
}
const P = struct { x: f32 };
"#;
    let (good, wrong) = examples::check(&h, code);
    assert!(wrong.is_empty(), "{wrong:?}");
    assert_eq!(good, 4);
    let o = skedit_core::tree::outline(&h, code);
    let got: Vec<_> = o.defs.iter().map(|d| format!("{} {}", d.kind, o.name(d))).collect();
    for want in ["function add", "variable a", "variable s", "struct P", "field x"] {
        assert!(got.iter().any(|g| g == want), "{want} is not in {got:?}");
    }
}

/// Numbers that look random, the same every time.
fn next(seed: &mut u64) -> usize {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    (*seed >> 11) as usize
}

/// Every byte of every line gets one colour, whatever is thrown at it.
#[test]
fn garbage_does_not_hurt() {
    let t = bundled();
    let bits = [
        "\"", "'", "`", "```", "r#\"", "\"#", "/*", "*/", "//", "#", "{", "}", "(", ")", "[", "]",
        "$(", "${", "<<EOF", "EOF", "<!--", "-->", "f\"", "\\", "\n", "\n", " ", "\t", "é", "日本",
        "𝄞", "\u{0}", "fn ", "def ", "x", "0x1", "1.5e", "R\"a(", ")a\"", "struct ", "<", ">", ";",
        "=", ":", ",", "**", "_", "rust", "#[", "class ", "enum ", "'a'", "%d", "|",
    ];
    let mut seed = 0x2545_f491_4f6c_dd1d;
    for l in t.all.iter().flat_map(|t| &t.languages) {
        let h = Highlighter::new(&l.syntax).with(&t);
        for _ in 0..60 {
            let text: String = (0..400).map(|_| bits[next(&mut seed) % bits.len()]).collect();
            let mut state = State::default();
            for line in text.split('\n') {
                let mut spans = Vec::new();
                state = h.line(state, line, &mut spans);
                let mut at = 0;
                for (r, _) in &spans {
                    assert!(
                        r.start == at && r.end > at && line.is_char_boundary(r.end),
                        "{line:?}"
                    );
                    at = r.end;
                }
                assert_eq!(at, line.len(), "{}: {line:?}", l.name);
            }
            let o = names::read(&text, l, &t);
            for d in &o.defs {
                assert_eq!(&text[d.at.start as usize..d.at.end as usize], o.name(d));
                assert!(
                    d.whole.contains(&d.at.start)
                        && d.parent.is_none_or(|p| p < o.defs.len() as u32)
                );
            }
        }
        assert!(!h.gave_up(), "{}", l.name);
    }
}

/// `cargo test --release -p skedit-core --test syntax -- --ignored`
#[test]
#[ignore = "measures time, which only means something in a release build"]
fn colours_are_fast() {
    if cfg!(debug_assertions) {
        return;
    }
    let t = bundled();
    for file in [
        "../skedit/src/app.rs",
        "../../README.md",
        "../../templates/proj_templates/cpp/cpp.syntax.star",
    ] {
        let path = here(file);
        let text = fs::read_to_string(&path).unwrap();
        let l = t.language(&path).unwrap();
        let h = Highlighter::new(&l.syntax).with(&t);
        let mut spans = Vec::new();
        let mut pass = || {
            let mut s = State::default();
            for line in text.lines() {
                spans.clear();
                s = h.line(s, line, &mut spans);
            }
        };
        let start = Instant::now();
        pass();
        let first = start.elapsed();
        let times = 10_000_000 / text.len();
        let start = Instant::now();
        (0..times).for_each(|_| pass());
        let speed = (times * text.len()) as f64 / start.elapsed().as_secs_f64() / 1e6;
        let start = Instant::now();
        let o = names::read(&text, l, &t);
        println!(
            "{}: {} kB, first {first:?}, then {speed:.0} MB/s, {} names in {:?}",
            l.name,
            text.len() / 1000,
            o.names.len(),
            start.elapsed()
        );
        assert!(speed > 20.0, "{}: {speed:.0} MB/s", l.name);
        assert!(first.as_millis() < 20, "{}: {first:?}", l.name);
    }
}

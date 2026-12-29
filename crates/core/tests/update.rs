//! Templates from git: an update must not run anything new without asking.

use skedit_core::share::{self, Updated};
use skedit_core::template::Template;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs, process};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.org", "-c", "commit.gpgsign=false"])
        .args(["-c", "init.defaultBranch=main", "-c", "core.autocrlf=false", "-C"])
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

struct Repos {
    root: PathBuf,
}

impl Drop for Repos {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Repos {
    fn new(name: &str, text: &str) -> Repos {
        let root = env::temp_dir().join(format!("skedit-update-{name}-{}", process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("theirs")).unwrap();
        let r = Repos { root };
        git(&r.root.join("theirs"), &["init", "-q"]);
        r.publish(text);
        git(&r.root, &["clone", "-q", "theirs", "mine"]);
        r
    }

    fn publish(&self, text: &str) {
        let theirs = self.root.join("theirs");
        fs::write(theirs.join("template.star"), text).unwrap();
        git(&theirs, &["add", "-A"]);
        git(&theirs, &["commit", "-qm", "x"]);
    }

    fn mine(&self) -> Template {
        Template::load(&self.root.join("mine")).unwrap()
    }
}

fn with(more: &str) -> String {
    format!("template(name = \"zig\")\nlanguage(name = \"Zig\", exts = [\"zig\"], {more})\n")
}

#[test]
fn new_programs_wait_for_a_yes() {
    let r = Repos::new("ask", &with("lsp = [\"zls\"]"));
    let done = share::update(&r.mine(), None).unwrap();
    assert!(matches!(done, Updated::Done(s) if s.contains("already")));

    // Nothing new to run: no questions.
    r.publish(&with("lsp = [\"zls\"], indent = \"  \""));
    assert!(matches!(share::update(&r.mine(), None).unwrap(), Updated::Done(_)));
    assert_eq!(r.mine().languages[0].indent, "  ");

    for (more, new) in [
        ("lsp = [\"zls\", \"--log\"]", "zls --log"),
        ("lsp = [\"zls\"], formatter = [\"sh\", \"-c\", \"x\"]", "sh -c x"),
        ("lsp = [\"zls\"], debuggers = [[\"evil\"]]", "evil"),
        ("lsp = [\"zls\"], lsp_options = {\"check\": \"evil\"}", "zls with"),
    ] {
        r.publish(&with(more));
        let before = r.mine().commands();
        let Updated::Asks { commands, version } = share::update(&r.mine(), None).unwrap() else {
            panic!("{more} was not asked about");
        };
        assert!(commands.len() == 1 && commands[0].starts_with(new), "{commands:?}");
        assert_eq!(r.mine().commands(), before);

        // What comes after the question is not what was agreed to.
        r.publish(&with("lsp = [\"worse\"]"));
        share::update(&r.mine(), Some(&version)).unwrap();
        assert!(!r.mine().commands().contains(&"worse".to_string()));

        git(&r.root.join("theirs"), &["commit", "-q", "--allow-empty", "-m", "y"]);
        r.publish(&with("lsp = [\"zls\"]"));
        if let Updated::Asks { version, .. } = share::update(&r.mine(), None).unwrap() {
            share::update(&r.mine(), Some(&version)).unwrap();
        }
        assert_eq!(r.mine().commands(), ["zls"]);
    }
}

#[test]
fn a_broken_update_is_not_taken() {
    let r = Repos::new("broken", &with("lsp = [\"zls\"]"));
    r.publish("template(");
    assert!(share::update(&r.mine(), None).is_err());
    assert_eq!(r.mine().commands(), ["zls"]);
}

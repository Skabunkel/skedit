//! Sharing, with the real program and real git. `https://github.com/` leads to a
//! folder here, so nothing goes over the network.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, id};

struct World {
    root: PathBuf,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn zig(lsp: &str) -> String {
    format!(
        "template(name = \"zig\")\nlanguage(name = \"Zig\", exts = [\"zig\"], lsp = [\"{lsp}\"])\n"
    )
}

impl World {
    fn new(name: &str) -> World {
        let root = std::env::temp_dir().join(format!("skedit-share-{name}-{}", id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("hub")).unwrap();
        World { root }
    }

    /// Runs `ske` as someone with their own settings.
    fn ske(&self, who: &str, args: &[&str]) -> (bool, String) {
        let hub = self.root.join("hub").display().to_string().replace('\\', "/");
        let hub = format!("file:///{}/", hub.trim_start_matches('/'));
        let out = Command::new(env!("CARGO_BIN_EXE_ske"))
            .args(args)
            .current_dir(&self.root)
            .env("SKEDIT_CONFIG_DIR", self.config(who))
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", format!("url.{hub}.insteadOf"))
            .env("GIT_CONFIG_VALUE_0", "https://github.com/")
            .output()
            .unwrap();
        let text = [out.stdout, out.stderr].map(|o| String::from_utf8_lossy(&o).into_owned());
        (out.status.success(), text.concat())
    }

    fn ok(&self, who: &str, args: &[&str]) -> String {
        let (ok, said) = self.ske(who, args);
        assert!(ok, "{args:?}: {said}");
        said
    }

    fn no(&self, who: &str, args: &[&str]) -> String {
        let (ok, said) = self.ske(who, args);
        assert!(!ok, "{args:?} should fail: {said}");
        said
    }

    fn config(&self, who: &str) -> PathBuf {
        self.root.join("config").join(who)
    }

    fn publish(&self, repo: &str, files: &[(&str, &str)]) {
        let dir = self.root.join("hub").join(repo);
        for (path, text) in files {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        commit(&dir);
    }
}

fn commit(dir: &Path) {
    for args in [&["init", "-q"][..], &["add", "-A"], &["commit", "-qm", "x"]] {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.org"])
            .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
            .args(["-c", "init.defaultBranch=main", "-C"])
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
}

#[test]
fn a_language_from_someone() {
    let w = World::new("one");
    w.publish("ann/zig", &[("template.star", &zig("zls"))]);
    // Without a yes, nothing that runs programs gets in.
    let said = w.no("me", &["template", "add", "github:ann/zig"]);
    assert!(said.contains("    zls\n") && said.contains("--yes"), "{said}");
    assert!(!w.config("me").join("lang_templates/zig").exists());
    w.ok("me", &["template", "add", "github:ann/zig", "--yes"]);
    assert!(w.ok("me", &["template", "show", "zig"]).contains("zls"));
    assert!(w.no("me", &["template", "add", "github:ann/zig", "-y"]).contains("already"));
    // Nothing is left behind.
    let left = fs::read_dir(w.config("me")).unwrap().flatten();
    assert!(left.map(|e| e.file_name()).all(|n| !n.to_string_lossy().starts_with(".adding")));
    assert!(w.no("me", &["template", "add", "github:ann/none"]).contains("git failed"));
}

#[test]
fn one_folder_of_a_repository() {
    let w = World::new("folder");
    let text = |lsp: &str, more: &str| format!("{}{more}", zig(lsp));
    let file = "languages/zig/template.star";
    w.publish("ann/skedit", &[(file, &text("zls", "")), ("other/x", "x")]);
    let source = "github:ann/skedit/languages/zig";
    w.ok("me", &["template", "add", source, "--yes"]);
    let mine = w.config("me").join("lang_templates/zig");
    assert!(mine.join("template.star").is_file() && !mine.join("other").exists());
    assert!(w.ok("me", &["template", "update"]).contains("already up to date"));

    w.publish("ann/skedit", &[(file, &text("zls", "# better\n"))]);
    assert!(w.ok("me", &["template", "update"]).contains("->"));
    assert!(fs::read_to_string(mine.join("template.star")).unwrap().contains("better"));

    // More programs need a yes, for this way as well.
    w.publish("ann/skedit", &[(file, &text("evil", ""))]);
    assert!(w.no("me", &["template", "update"]).contains("    evil\n"));
    assert!(fs::read_to_string(mine.join("template.star")).unwrap().contains("zls"));

    // What someone changed is theirs.
    fs::write(mine.join("template.star"), zig("mine")).unwrap();
    assert!(w.no("me", &["template", "update", "-y"]).contains("was changed here"));
    assert!(w.no("me", &["template", "add", "github:ann/skedit/../.."]).contains("should look"));
}

#[test]
fn a_profile_goes_to_another_computer() {
    let w = World::new("profile");
    w.publish("ann/zig", &[("template.star", &zig("zls"))]);
    w.ok("home", &["template", "add", "github:ann/zig", "-y"]);
    let own = w.config("home").join("lang_templates/mine");
    fs::create_dir_all(&own).unwrap();
    let text =
        "template(name = \"mine\")\nlanguage(name = \"Mine\", exts = [\"mine\"], lsp = [\"m\"])\n";
    fs::write(own.join("template.star"), text).unwrap();

    assert!(w.no("home", &["profile"]).contains("no profile"));
    let said = w.ok("home", &["profile", "new"]);
    assert!(said.contains("  ./languages/mine\n") && said.contains("  github:ann/zig\n"), "{said}");
    assert!(!said.contains("rust") && said.contains("git push"), "{said}");
    assert!(!own.exists());
    assert!(w.ok("home", &["template", "show", "mine"]).contains("Mine"));
    assert!(w.ok("home", &["profile"]).contains("only copy"));
    assert!(w.no("home", &["profile", "rm"]).contains("--yes"));
    let profile = w.config("home").join("profile");
    let to = w.root.join("hub/me");
    fs::create_dir_all(&to).unwrap();
    fs::rename(&profile, to.join("skedit")).unwrap();
    commit(&to.join("skedit"));

    let said = w.no("work", &["profile", "use", "github:me"]);
    assert!(said.contains("    zls\n") && said.contains("    m\n"), "{said}");
    assert!(!w.config("work").join("profile").exists());
    w.ok("work", &["profile", "use", "github:me", "--yes"]);
    assert!(w.ok("work", &["template", "ls"]).contains("mine"));
    assert!(w.ok("work", &["template", "ls"]).contains("zig"));
    let said = w.ok("work", &["profile"]);
    assert!(said.contains("from github:me/skedit") && !said.contains("not here"), "{said}");
    assert!(!said.contains("not committed") && !said.contains("not pushed"), "{said}");

    // Later, with one more language in it.
    w.publish("bob/odd", &[("template.star", "template(name = \"odd\")\n")]);
    let lines =
        "profile(languages = [\"./languages/mine\", \"github:ann/zig\", \"github:bob/odd\"])\n";
    w.publish("me/skedit", &[("profile.star", lines)]);
    let said = w.ok("work", &["profile", "update"]);
    assert!(said.contains("New in your profile: github:bob/odd"), "{said}");
    assert!(w.ok("work", &["template", "ls"]).contains("odd"));
    let sneaky = text.replace("\"m\"", "\"evil\"");
    w.publish("me/skedit", &[("languages/mine/template.star", &sneaky)]);
    assert!(w.no("work", &["profile", "update"]).contains("    evil\n"));
    w.ok("work", &["profile", "rm"]);
    assert!(!w.ok("work", &["template", "ls"]).contains("mine"));
}

#[test]
fn who_decides_about_a_file() {
    let w = World::new("choice");
    let rust = "template(name = \"ferris\")\nlanguage(name = \"Ferris\", exts = [\"rs\"])\n";
    w.publish("ann/ferris", &[("template.star", rust)]);
    fs::write(w.root.join("a.rs"), "fn x() {}\n").unwrap();
    let coloured = |w: &World| w.ok("me", &["syntax", "names", "a.rs"]).contains('x');
    assert!(coloured(&w));
    // Someone else's comes before the bundled one, until told otherwise.
    w.ok("me", &["template", "add", "github:ann/ferris"]);
    assert!(!w.ske("me", &["syntax", "names", "a.rs"]).1.contains(" x"));
    assert!(w.no("me", &["template", "use", "a.rs", "c"]).contains("ferris, rust"));
    assert!(w.ok("me", &["template", "use", "a.rs", "rust"]).contains(".rs files"));
    assert!(coloured(&w));
}

#[cfg(unix)]
#[test]
fn links_lead_nowhere() {
    let w = World::new("links");
    fs::write(w.root.join("secret"), "secret").unwrap();
    let dir = w.root.join("hub/ann/zig");
    fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink(w.root.join("secret"), dir.join("stolen")).unwrap();
    w.publish("ann/zig", &[("template.star", &zig("zls"))]);
    w.ok("me", &["template", "add", "github:ann/zig", "-y"]);
    let got = fs::read_to_string(w.config("me").join("lang_templates/zig/stolen")).unwrap();
    assert!(got != "secret" && got.ends_with("/secret"), "{got}");
}

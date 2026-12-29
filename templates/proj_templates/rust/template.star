# Rust, built with buck2, Bazel (rules_rust uses the same rule names) or Cargo.

template(
    name = "rust",
    description = "Rust libraries, programs and tests",
)

language(
    name = "Rust",
    exts = ["rs"],
    syntax = "rust.syntax.star",
    indent = "    ",
    lsp = ["rust-analyzer"],
    lsp_install = "rustup component add rust-analyzer",
    # skedit writes rust-project.json from the build files, so rust-analyzer
    # works without a Cargo.toml. With Cargo, `{{project}}` is the Cargo.toml.
    lsp_project = "rust-project",
    lsp_options = {
        "linkedProjects": ["{{project}}"],
        "checkOnSave": False,
    },
    formatter = ["rustfmt", "--edition", "2024"],
    # The first one that starts is used.
    debuggers = [
        [
            "rust-gdb", "-q", "-iex", "set inferior-tty {{tty}}",
            # It starts programs with the user's shell. A plain one is faster, and
            # does nothing of its own.
            "-iex", "python import os; os.path.exists('/bin/sh') and os.environ.update(SHELL='/bin/sh')",
            # Step over what is in the standard library, not into it.
            "-iex", "skip -rfu ^(core|alloc|std)::", "-i", "dap",
        ],
        ["lldb-dap"],
        [
            "gdb", "-q", "-iex", "set inferior-tty {{tty}}",
            "-iex", "python import os; os.path.exists('/bin/sh') and os.environ.update(SHELL='/bin/sh')",
            "-i", "dap",
        ],
    ],
    stop_in = ["std::panicking::rust_panic", "rust_panic"],
)

# Runs after saving. With buck2, clippy is an output of every Rust target.
checker(
    name = "clippy",
    language = "Rust",
    engine = "buck2",
    build = "{{target}}[clippy.json]",
    format = "rustc",
    ignore = {"text": "#[allow({{code}})]", "place": "definition"},
)

checker(
    name = "clippy",
    language = "Rust",
    engine = "cargo",
    command = [
        "cargo", "clippy", "--quiet", "--all-targets", "--message-format=json",
        "--manifest-path", "{{project}}/Cargo.toml",
    ],
    format = "rustc",
    ignore = {"text": "#[allow({{code}})]", "place": "definition"},
    install = "rustup component add clippy",
)

category(
    name = "module",
    label = "Rust module",
    exts = ["rs"],
    dir = "src",
    # A Rust file does nothing until its parent says `mod name;`, so adding a
    # file adds that line as well.
    module = {
        "line": "mod {{stem}};",
        "also": ["pub mod {{stem}};", "pub(crate) mod {{stem}};", "pub(super) mod {{stem}};"],
        # Tried in order. `{{crate_root}}` is the target's own attribute.
        "parents": [
            "{{crate_root}}",
            "{{dir}}/mod.rs",
            "{{dir}}.rs",
            "{{dir}}/lib.rs",
            "{{dir}}/main.rs",
        ],
        "index": "mod.rs",
        "header": ["//!", "#!["],
        "above": ["#[", "///"],
    },
)

rule(
    call = "rust_library",
    kind = "library",
    files = {"module": "srcs"},
)

rule(
    call = "rust_binary",
    kind = "binary",
    files = {"module": "srcs"},
)

rule(
    call = "rust_test",
    kind = "test",
    files = {"module": "srcs"},
    dirs = {"module": "tests"},
)

# What skedit finds in a Cargo.toml goes by these names.
rule(call = "cargo_library", kind = "library", files = {"module": "srcs"}, engine = "cargo")

rule(call = "cargo_binary", kind = "binary", files = {"module": "srcs"}, engine = "cargo")

rule(
    call = "cargo_test",
    kind = "test",
    files = {"module": "srcs"},
    dirs = {"module": "tests"},
    engine = "cargo",
)

rule(
    call = "cargo_example",
    kind = "binary",
    files = {"module": "srcs"},
    dirs = {"module": "examples"},
    engine = "cargo",
)

rule(
    call = "cargo_bench",
    kind = "other",
    files = {"module": "srcs"},
    dirs = {"module": "benches"},
    engine = "cargo",
)

project(
    name = "binary",
    label = "Rust program",
    files = "projects/binary",
    engine = "buck2",
)

project(
    name = "binary",
    label = "Rust program",
    files = "projects/cargo-binary",
    engine = "cargo",
)

project(
    name = "library",
    label = "Rust library",
    files = "projects/cargo-library",
    engine = "cargo",
)

project(
    name = "test",
    label = "Rust test",
    files = "projects/cargo-test",
    suffix = "-test",
    engine = "cargo",
)

project(
    name = "library",
    label = "Rust library",
    files = "projects/library",
    engine = "buck2",
)

project(
    name = "test",
    label = "Rust test",
    files = "projects/test",
    suffix = "-test",
    engine = "buck2",
)

# Crates from crates.io. Cargo keeps the list, reindeer turns it into rules for
# buck2, and buck2 does the building.
packages(
    name = "crates.io",
    label = "crate",
    dir = "third-party/rust",
    manifest = "Cargo.toml",
    files = "packages",
    engine = "buck2",
    search = ["cargo", "search", "--limit", "20", "{{text}}"],
    info = ["cargo", "info", "--verbose", "--color=never", "{{package}}"],
    # Asking cargo about a crate also puts its source here.
    described_in = [
        "$CARGO_HOME/registry/src/*/{{name}}-{{version}}/Cargo.toml.orig",
        "~/.cargo/registry/src/*/{{name}}-{{version}}/Cargo.toml.orig",
    ],
    add = ["cargo", "add", "{{package}}", "--{{defaults}}-features", "--features={{features}}"],
    remove = ["cargo", "remove", "{{name}}"],
    update = ["cargo", "update"],
    metadata = ["cargo", "metadata", "--format-version=1"],
    sync = ["reindeer", "--third-party-dir", ".", "buckify"],
    # reindeer wants to be told what to do with a build script. Run it, like
    # cargo does.
    build_scripts = {"fixups/{{name}}/fixups.toml": "buildscript.run = true\n"},
    install = {
        "cargo": "https://rustup.rs",
        # Not the one on crates.io, that is something else.
        "reindeer": "cargo install --locked --git https://github.com/facebookincubator/reindeer reindeer",
    },
)

# Cargo keeps a list in every project, and builds what is on it by itself. The
# folder is not a real one, only the name that these go by.
packages(
    name = "crates.io",
    label = "crate",
    dir = "crates.io",
    manifest = "Cargo.toml",
    engine = "cargo",
    search = ["cargo", "search", "--limit", "20", "{{text}}"],
    info = ["cargo", "info", "--verbose", "--color=never", "{{package}}"],
    described_in = [
        "$CARGO_HOME/registry/src/*/{{name}}-{{version}}/Cargo.toml.orig",
        "~/.cargo/registry/src/*/{{name}}-{{version}}/Cargo.toml.orig",
    ],
    add = [
        "cargo",
        "add",
        "{{package}}",
        "--{{sort}}",
        "--{{defaults}}-features",
        "--features={{features}}",
    ],
    update = ["cargo", "update"],
    install = {"cargo": "https://rustup.rs"},
)

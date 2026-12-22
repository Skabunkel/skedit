# Rust, built with buck2 or Bazel (rules_rust uses the same rule names).

template(
    name = "rust",
    description = "Rust libraries, programs and tests",
)

language(
    name = "Rust",
    exts = ["rs"],
    indent = "    ",
    lsp = ["rust-analyzer"],
    # skedit writes rust-project.json from the build files, so rust-analyzer
    # works without a Cargo.toml.
    lsp_project = "rust-project",
    lsp_options = {
        "linkedProjects": ["{{generated}}/rust-project.json"],
        "checkOnSave": False,
    },
    formatter = ["rustfmt", "--edition", "2024"],
    line_comment = "//",
    block_comment = ["/*", "*/"],
    nested_comments = True,
    long_strings = ["\"", ["r#\"", "\"#"], ["r\"", "\""]],
    char_quote = True,
    capitalized_types = True,
    bang_macros = True,
    line_starts = {"#[": "preproc", "#![": "preproc"},
    keywords = [
        "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else",
        "enum", "extern", "fn", "for", "if", "impl", "in", "let", "loop", "match",
        "mod", "move", "mut", "pub", "ref", "return", "self", "static", "struct",
        "super", "trait", "type", "union", "unsafe", "use", "where", "while",
    ],
    types = [
        "bool", "char", "f32", "f64", "i128", "i16", "i32", "i64", "i8", "isize",
        "str", "u128", "u16", "u32", "u64", "u8", "usize",
    ],
    constants = ["false", "true"],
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

project(
    name = "binary",
    label = "Rust program",
    files = "projects/binary",
    engine = "buck2",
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

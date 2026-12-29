# Languages skedit can colour in, but does not build.

template(
    name = "common",
    description = "Starlark, Python, TOML, JSON, YAML, Markdown and shell",
)

language(
    name = "Starlark",
    exts = ["bzl", "star", "bazel"],
    syntax = "starlark.syntax.star",
    filenames = ["BUCK", "BUCK.v2", "TARGETS", "TARGETS.v2", "BUILD", "PACKAGE", "WORKSPACE"],
)

language(
    name = "Python",
    exts = ["py", "pyi"],
    syntax = "python.syntax.star",
)

language(
    name = "TOML",
    exts = ["toml"],
    filenames = ["Cargo.lock"],
    line_comment = "#",
    strings = ["\"", "'"],
    long_strings = ["\"\"\"", "'''"],
    constants = ["false", "true"],
    line_starts = {"[": "heading"},
)

language(
    name = "Config",
    exts = ["ini", "cfg", "conf"],
    filenames = [".buckconfig", ".buckconfig.local", ".gitconfig", ".editorconfig"],
    line_comment = "#",
    strings = ["\""],
    line_starts = {"[": "heading", ";": "comment"},
)

language(
    name = "JSON",
    exts = ["json", "jsonc"],
    indent = "  ",
    line_comment = "//",
    strings = ["\""],
    constants = ["false", "null", "true"],
)

language(
    name = "YAML",
    exts = ["yaml", "yml"],
    indent = "  ",
    line_comment = "#",
    strings = ["\"", "'"],
    constants = ["false", "null", "true"],
)

language(
    name = "Markdown",
    exts = ["md", "markdown"],
    syntax = "markdown.syntax.star",
    indent = "  ",
)

language(
    name = "Shell",
    exts = ["sh", "bash", "zsh", "fish"],
    syntax = "shell.syntax.star",
)

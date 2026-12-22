# Languages skedit can colour in, but does not build.

template(
    name = "common",
    description = "Starlark, Python, TOML, JSON, YAML, Markdown and shell",
)

PYTHON_KEYWORDS = [
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def",
    "del", "elif", "else", "except", "finally", "for", "from", "global", "if",
    "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise",
    "return", "try", "while", "with", "yield",
]

language(
    name = "Starlark",
    exts = ["bzl", "star", "bazel"],
    filenames = ["BUCK", "BUCK.v2", "TARGETS", "TARGETS.v2", "BUILD", "PACKAGE", "WORKSPACE"],
    line_comment = "#",
    strings = ["\"", "'"],
    long_strings = ["\"\"\""],
    keywords = ["load"] + PYTHON_KEYWORDS,
    constants = ["False", "None", "True"],
)

language(
    name = "Python",
    exts = ["py", "pyi"],
    line_comment = "#",
    strings = ["\"", "'"],
    long_strings = ["\"\"\"", "'''"],
    capitalized_types = True,
    keywords = PYTHON_KEYWORDS,
    types = ["bool", "bytes", "dict", "float", "int", "list", "set", "str", "tuple"],
    constants = ["False", "None", "True"],
    line_starts = {"@": "preproc"},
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
    indent = "  ",
    strings = ["`"],
    long_strings = ["```"],
    line_starts = {"#": "heading", ">": "comment"},
)

language(
    name = "Shell",
    exts = ["sh", "bash", "zsh", "fish"],
    line_comment = "#",
    strings = ["'"],
    long_strings = ["\""],
    keywords = [
        "case", "do", "done", "elif", "else", "esac", "export", "fi", "for",
        "function", "if", "in", "local", "return", "set", "then", "while",
    ],
)

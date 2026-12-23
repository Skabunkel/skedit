# C, built with buck2 (cxx_* rules) or Bazel (cc_* rules).

template(
    name = "c",
    description = "C libraries, programs and tests",
)

language(
    name = "C",
    exts = ["c", "h"],
    # What clang-format does unless a .clang-format file says otherwise.
    indent = "  ",
    lsp = ["clangd", "--compile-commands-dir={{generated}}", "--header-insertion=never"],
    # skedit writes compile_commands.json from the build files, so clangd finds
    # headers without a build.
    lsp_project = "compile_commands",
    lsp_flags = ["-std=c17", "-Wall"],
    formatter = ["clang-format", "--assume-filename={{file}}"],
    # The first one that starts is used.
    debuggers = [
        [
            "gdb", "-q", "-iex", "set inferior-tty {{tty}}",
            # It starts programs with the user's shell. A plain one is faster, and
            # does nothing of its own.
            "-iex", "python import os; os.path.exists('/bin/sh') and os.environ.update(SHELL='/bin/sh')",
            "-i", "dap",
        ],
        ["lldb-dap"],
    ],
    line_comment = "//",
    block_comment = ["/*", "*/"],
    strings = ["\""],
    char_quote = True,
    line_starts = {"#": "preproc"},
    keywords = [
        "alignas", "alignof", "auto", "break", "case", "const", "constexpr",
        "continue", "default", "do", "else", "enum", "extern", "for", "goto", "if",
        "inline", "register", "restrict", "return", "sizeof", "static",
        "static_assert", "struct", "switch", "thread_local", "typedef", "typeof",
        "union", "volatile", "while",
    ],
    types = [
        "bool", "char", "double", "float", "int", "int16_t", "int32_t", "int64_t",
        "int8_t", "intptr_t", "long", "ptrdiff_t", "short", "signed", "size_t",
        "ssize_t", "uint16_t", "uint32_t", "uint64_t", "uint8_t", "uintptr_t",
        "unsigned", "void", "wchar_t",
    ],
    constants = ["NULL", "false", "nullptr", "true"],
)

# The sorts of file a C project is made of.

category(
    name = "code",
    label = "C source",
    exts = ["c"],
    dir = "src",
)

category(
    name = "header",
    label = "C header",
    exts = ["h"],
    dir = "include/{{name}}",
    starter = "files/header.h",
)

# Which attribute each sort of file goes in.

rule(
    call = "cxx_library",
    kind = "library",
    files = {"code": "srcs", "header": "raw_headers"},
    engine = "buck2",
)

rule(
    call = "cxx_binary",
    kind = "binary",
    files = {"code": "srcs", "header": "raw_headers"},
    dirs = {"header": "src"},
    engine = "buck2",
)

rule(
    call = "cxx_test",
    kind = "test",
    files = {"code": "srcs", "header": "raw_headers"},
    dirs = {"code": "tests", "header": "tests"},
    engine = "buck2",
)

rule(
    call = "cc_library",
    kind = "library",
    files = {"code": "srcs", "header": "hdrs"},
    engine = "bazel",
)

rule(
    call = "cc_binary",
    kind = "binary",
    files = {"code": "srcs", "header": "srcs"},
    dirs = {"header": "src"},
    engine = "bazel",
)

rule(
    call = "cc_test",
    kind = "test",
    files = {"code": "srcs", "header": "srcs"},
    dirs = {"code": "tests", "header": "tests"},
    engine = "bazel",
)

# What "New project" offers. Each one is a folder that gets copied.

project(
    name = "binary",
    label = "C program",
    files = "projects/binary",
    engine = "buck2",
)

project(
    name = "library",
    label = "C library",
    files = "projects/library",
    engine = "buck2",
)

project(
    name = "test",
    label = "C test",
    files = "projects/test",
    suffix = "-test",
    engine = "buck2",
)

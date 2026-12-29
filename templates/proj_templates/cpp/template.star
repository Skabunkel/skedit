# C++, built with buck2 (cxx_* rules) or Bazel (cc_* rules).

template(
    name = "cpp",
    description = "C++ libraries, programs and tests",
)

language(
    name = "C++",
    exts = ["cpp", "cc", "cxx", "hpp", "hh", "hxx", "h"],
    syntax = "cpp.syntax.star",
    # What clang-format does unless a .clang-format file says otherwise.
    indent = "  ",
    lsp = ["clangd", "--compile-commands-dir={{generated}}", "--header-insertion=never"],
    # skedit writes compile_commands.json from the build files, so clangd finds
    # headers without a build.
    lsp_project = "compile_commands",
    lsp_flags = ["-std=c++20", "-Wall"],
    formatter = ["clang-format", "--assume-filename={{file}}"],
    # The first one that starts is used.
    debuggers = [
        [
            "gdb", "-q", "-iex", "set inferior-tty {{tty}}",
            # It starts programs with the user's shell. A plain one is faster, and
            # does nothing of its own.
            "-iex", "python import os; os.path.exists('/bin/sh') and os.environ.update(SHELL='/bin/sh')",
            # Step over what is in the standard library, not into it.
            "-iex", "skip -rfu ^std::", "-i", "dap",
        ],
        ["lldb-dap"],
    ],
)

# The sorts of file a C++ project is made of.

category(
    name = "code",
    label = "C++ source",
    exts = ["cpp", "cc", "cxx"],
    dir = "src",
)

category(
    name = "header",
    label = "C++ header",
    exts = ["hpp", "h", "hh", "hxx"],
    dir = "include/{{name}}",
    starter = "files/header.hpp",
)

# Which attribute each sort of file goes in.

rule(
    call = "cxx_library",
    kind = "library",
    # Whoever uses the library can include what these have.
    passes_on = ["exported_deps"],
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
    # Whoever uses the library can include what these have.
    passes_on = ["deps"],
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
    label = "C++ program",
    files = "projects/binary",
    engine = "buck2",
)

project(
    name = "library",
    label = "C++ library",
    files = "projects/library",
    engine = "buck2",
)

project(
    name = "test",
    label = "C++ test",
    files = "projects/test",
    suffix = "-test",
    engine = "buck2",
)

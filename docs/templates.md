# Templates

skedit knows nothing about C or Rust. Everything it does with a language comes
from a template: which files belong in which attribute, what a new project looks
like, which language server to start, how to colour the text.

A template is a folder with a `template.star` in it. They live in

    ~/.config/skedit/proj_templates/<name>    languages you build with buck2 or Bazel
    ~/.config/skedit/lang_templates/<name>    languages you only edit

(`%APPDATA%\skedit` on Windows, `~/Library/Application Support/skedit` on macOS,
or wherever `SKEDIT_CONFIG_DIR` points.) The ones that come with skedit are put
there the first time it runs. After that they are yours: edit them, or remove
them and get them back with `ske template restore`.

## Sharing

A template is a folder, so sharing one means putting it in a git repository with
`template.star` at the top. Give a GitHub repository the topic `skedit-language`, and
mention the file extension in its description, and people find it:

    ske template find zig
    ske template find @someone                          everything one person shares
    ske template add github:someone/zig-template
    ske template add github:someone/skedit/languages/zig    one folder of a repository
    ske template add https://example.com/zig.git@v2
    ske template add ~/my-templates/zig
    ske template update

In the editor it is Edit > Languages, or a click on the language in the status bar.
That is also where you look for one when a file has no colours. Searching uses `curl`
and needs no account; skedit asks GitHub only when you do.

Before anything from someone else is added, skedit shows the programs it would run and
waits for a yes. Those get started when you open, check or format a file. Nothing in
`template.star` itself is ever executed. When an update wants to run something the old
version did not, skedit asks first.

### Your profile

A repository called `skedit` with everything you use. On a new computer, one line gets
all of it:

    ske profile new                  makes one, and shows how to put it on GitHub
    ske profile use github:<you>
    ske profile update

`ske profile new` moves the templates you made or changed into it, and lists the ones you
got from others:

```python
profile(
    languages = [
        "./languages/mine",
        "github:someone/zig-template@v2",
    ],
)
```

It lives in `~/.config/skedit/profile` and is an ordinary git repository. Change things
there, commit and push. skedit never pushes, and never sees a password.

### When two know the same file

Yours comes before one from someone else, and that before the one that came with skedit.
Click the language in the status bar to pick another, or `ske template use a.h cpp`.

Run `ske template check <folder>` while you write one.

## A whole example

`template.star` uses Starlark syntax, but only for values. No functions, no
loops, no `load`. This is a complete template for Python with buck2:

```python
template(
    name = "python",
    description = "Python with buck2",
)

language(
    name = "Python",
    exts = ["py"],
    indent = "    ",
    lsp = ["pyright-langserver", "--stdio"],
    formatter = ["ruff", "format", "--stdin-filename", "{{file}}", "-"],
    line_comment = "#",
    strings = ["\"", "'"],
    long_strings = [["\"\"\"", "\"\"\""]],
    keywords = ["def", "class", "return", "import", "from", "if", "else"],
    constants = ["True", "False", "None"],
)

category(
    name = "code",
    label = "Python file",
    exts = ["py"],
    dir = "src",
)

rule(
    call = "python_library",
    kind = "library",
    files = {"code": "srcs"},
)

project(
    name = "library",
    label = "Python library",
    files = "projects/library",
)
```

with `projects/library/BUCK`:

```python
python_library(
    name = "{{name}}",
    srcs = ["src/{{ident}}.py"],
)
```

and a `projects/library/src/{{ident}}.py`.

## The calls

### `template`

| | |
|---|---|
| `name` | Also the name of the folder it gets installed in. |
| `description` | One line for lists. |

### `category`: a sort of file

This is what "Add new file" offers. C has two, Rust has one.

| | |
|---|---|
| `name` | What `rule` calls it. |
| `label` | What people see. |
| `exts` | Extensions, without the dot. The first one is added when you leave it out. |
| `dir` | Where new ones go, inside the project. |
| `starter` | A file in the template to start new ones from. |
| `module` | For languages where a file has to be declared by another. See below. |

### `rule`: a build function

| | |
|---|---|
| `call` | `cxx_library`. |
| `kind` | `binary`, `library`, `test` or `other`. |
| `files` | Which attribute each category goes in: `{"code": "srcs", "header": "raw_headers"}`. |
| `dirs` | Overrides a category's `dir`, so that tests go in `tests`. |
| `deps` | The attribute with dependencies. `deps` unless you say otherwise. |
| `passes_on` | Attributes with dependencies that whoever uses the target gets too: `["exported_deps"]` for `cxx_library`, `["deps"]` for `cc_library` in Bazel. Without this, a target has to list all it uses itself. |
| `deps_on` | Which kinds it can depend on. Libraries and `other` unless you say otherwise. |
| `load` | The `.bzl` file `call` comes from. A `load()` is added when it is missing. |
| `engine` | `buck2`, `bazel` or `cargo`, for rules only one of them has. |

If two templates know the same function, as C and C++ both know `cxx_library`,
the one that recognises most of a target's files gets it.

### `project`: something to start from

| | |
|---|---|
| `name` | `ske project new x -t python:library`. |
| `label` | What people see. |
| `files` | A folder in the template. It gets copied, names and contents filled in. |
| `suffix` | Added to the usual name, like `-test`. |
| `engine` | Only offer it in a `buck2`, `bazel` or `cargo` workspace. |

The folder needs a file called `BUCK`. Its rules are added to the project's build
file, whatever that is called there. For `cargo` it is a `Cargo.toml`, or none when the
files alone are enough, like a test in `tests/`.

### `language`: how to edit it

| | |
|---|---|
| `name`, `exts`, `filenames` | Which files these are. |
| `indent` | What Tab inserts. |
| `lsp` | The command that starts a language server. |
| `lsp_install` | The command that installs it. Only shown to people when the server won't start, never run. |
| `lsp_options` | Sent to it as `initializationOptions`. |
| `lsp_project` | `compile_commands` or `rust-project`. skedit writes that file from the build files, so the server understands the project without a build. |
| `lsp_flags` | Extra compiler flags for `compile_commands`. |
| `debuggers` | Commands that start a debugger that speaks the [Debug Adapter Protocol](https://microsoft.github.io/debug-adapter-protocol/) on stdin and stdout. The first one that is installed is used. `{{tty}}` is a terminal for the program. A debugger without it is asked to use `runInTerminal`. |
| `stop_in` | Functions to always stop in, such as the one every panic goes through. |
| `formatter` | A command that reads stdin and writes stdout. |
| `syntax` | A [syntax file](syntax.md) in the template. It says how the language looks and how it gives things names. The rows below are for languages that need less. |
| `line_comment`, `block_comment`, `nested_comments` | `"//"`, `["/*", "*/"]`, `True`. |
| `strings`, `long_strings`, `char_quote` | Quotes, quotes that span lines, and whether `'x'` is a character. |
| `keywords`, `types`, `constants` | Words to colour. |
| `capitalized_types`, `bang_macros` | `Foo` is a type, `foo!` is a macro. |
| `line_starts` | `{"#": "preproc"}`: colours a whole line by how it starts. |

### `packages`: what other people made

Optional. Lets people search a registry and depend on what they find, with
"Add crate…" in the editor and `ske package` outside it. skedit runs these
commands in `dir`; none of them go through a shell. A template can have one for each
engine.

| | |
|---|---|
| `name`, `label` | Where they come from and what one is called: `crates.io`, `crate`. |
| `dir` | The folder, from the root, that holds the list and the generated build file. skedit treats that build file as not made by hand and won't edit it. |
| `manifest` | The list, in that folder: `Cargo.toml`. Cargo has no command to turn a feature off, so skedit takes it out of `features = […]` in here itself and leaves the rest of the file alone. |
| `files` | A folder in the template to start `dir` with, the first time. |
| `engine` | `buck2`, `bazel` or `cargo`, if it works with only one. |
| `search` | Prints lines like `name = "1.0"  # what it is`. Gets `{{text}}`. Runs in the root. |
| `info` | Prints what `cargo info` prints: links and features. Gets what `add` gets. Runs in `dir`, or in the root before there is one. |
| `described_in` | Where the package's own `Cargo.toml` is after `info`, for the comments on its features. A list; the first file that exists is read. Can start with `~` or `$VARIABLE`, and have `*` for a folder. Gets `{{name}}` and `{{version}}`. |
| `add` | Gets `{{package}}` (`name` or `name@version`), `{{name}}`, `{{version}}`, `{{features}}`, and `{{defaults}}`, which is `default` or `no-default` when people want to change that. Also runs for a package that is on the list, to turn on more features. |
| `remove`, `update` | `remove` gets `{{name}}`. |
| `metadata` | Prints what `cargo metadata` prints. Tells skedit versions, and rust-analyzer where the source is. |
| `sync` | Writes the build file. Every package people can use needs a public target with its name. |
| `build_scripts` | Files to write for packages that have a build script, unless they exist: path to text, with `{{name}}`. |
| `install` | How to get these programs: program to command. Only shown to people, never run. |

An argument is left out when something in it was not given, so
`"--features={{features}}"` is only there when there are features. If any step
fails, all files go back to what they were.

### `checker`: what is wrong with it

Optional. A program that finds mistakes, like clippy. It runs after saving, its findings
are marked in the text and listed under Problems, and `Alt+Enter` fixes them. `ske check`
does the same without the editor.

```python
checker(
    name = "shellcheck",
    language = "Shell",
    command = ["shellcheck", "--format=gcc", "{{file}}"],
    format = "lines",
    match = "<file>:<line>:<column>: <severity>: <message> [<code>]",
    ignore = {"text": "# shellcheck disable={{code}}", "place": "above"},
)
```

| | |
|---|---|
| `name`, `language` | What it is called, and which `language` it is for, by name. |
| `exts` | Only files with these extensions. All of the language unless you say otherwise. |
| `engine` | `buck2`, `bazel` or `cargo`, if it works with only one. |
| `command` | What to run. `{{file}}`, `{{target}}` or `{{project}}` in it decides whether that is once for each file, target or project. Without any of them it is once for everything. |
| `build` | Instead of `command`, for buck2: something to build that contains the findings, like `{{target}}[clippy.json]`. |
| `format` | `rustc` for the JSON of rustc and Cargo, `sarif` for [SARIF](https://sarifweb.azurewebsites.net), which many tools can write, or `lines`. The first two can come with fixes. |
| `match` | For `lines`: how to read one. |
| `link` | A page about a finding, for programs that do not say so themselves. Gets `{{code}}`. |
| `ignore` | What to write to leave something be. Gets `{{code}}`. `place` is `definition` (before the function it is in), `above` (the line before) or `end` (of the line). |
| `install` | How to get the program. Only shown to people, never run. |

## Things that get filled in

| | |
|---|---|
| `{{name}}` | The target's name: `my-lib`. |
| `{{ident}}`, `{{IDENT}}` | The same as an identifier: `my_lib`, `MY_LIB`. |
| `{{stem}}`, `{{STEM}}` | A new file's name without extension, plain and as `UPPER_CASE`. |
| `{{file}}`, `{{dir}}` | A new file's name, and its folder inside the project. In `formatter`, `{{file}}` is the full path. |
| `{{project}}` | In `lsp`, `lsp_options` and `checker`: the project file or folder, such as Cargo's `Cargo.toml` or our `rust-project.json`. |
| `{{generated}}` | In `lsp` and `lsp_options`: the folder with `compile_commands.json` or `rust-project.json`. |
| `{{crate_root}}` | In `parents`: the target's `crate_root` attribute, or its default. |

## Files that have to be declared

In Rust it is not enough to list `src/foo.rs` in the build file. Some other file
has to say `mod foo;`. That is what `module` is for:

```python
module = {
    "line": "mod {{stem}};",
    "also": ["pub mod {{stem}};"],
    "parents": ["{{crate_root}}", "{{dir}}/mod.rs", "{{dir}}.rs"],
    "index": "mod.rs",
    "header": ["//!", "#!["],
    "above": ["#[", "///"],
},
```

`line` is added to the first of `parents` that exists, and taken out again when
the file is removed or renamed. `also` lists other spellings that count as being
there already. `index` is the file name that stands for its folder. The line goes
below everything that starts like `header`, and lines like `above` directly on
top of it leave together with it.

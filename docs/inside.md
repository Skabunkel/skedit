# How it fits together

    crates/core      everything that is not a window. No dependencies.
    crates/cli       ske
    crates/skedit    the editor, on egui
    templates        the bundled templates

The editor and `ske` do the same things because they call the same functions,
the ones in `core/src/ops.rs`. Each of those looks at the workspace and returns a
`Plan`: files to write, move and delete, plus a sentence about each. Printing the
plan is `--dry-run`, showing it is the preview in a dialog, and `apply` does it.
If applying fails halfway, what was done is undone.

**Build files** (`core/src/starlark`) are parsed without losing anything, so an
edit changes one list and leaves comments and the rest alone. skedit reads them
as text. It does not run them, which is why it is instant and works when a build
is broken, and also why it cannot see targets that a macro makes.

**Text** (`core/src/buffer.rs`) is a piece table. Files over 16 MB stay on disk
and are read a page at a time, while a thread counts lines. The editor only lays
out what is on screen, and only the visible part of very long lines. Above
`plain_above_mb` there are no colours and no language server.

**Colours** come from [syntax files](syntax.md). `core/src/syntax.rs` reads one,
`pattern.rs` turns the patterns that can match at a place into one automaton, and
`highlight.rs` goes through a line with it. What a line starts inside of is a single
number, so after an edit we stop at the first line that starts as it did before. Each
line has a limit on how much work it may cost.

**Names** (`core/src/tree.rs`) are the words that are not the language's own. Tokens
become a tree through their brackets or indentation, and `define` says which names are
new and how far they can be seen. `core/src/names.rs` does that for all sources in the
background and joins them with the build graph. The editor uses it when there is no
language server, or when that has no answer (`skedit/src/symbols.rs`).

**Links** (`core/src/links.rs`) are what a file includes or imports. A `Shelf` holds all
that can be linked to: headers by what one writes to include them, libraries by what code
calls them, both with their target. A link into a target that this one cannot reach
(`Workspace::reach`) is a finding, with the change to the build files that settles it as
a `Way`. What a rule hands on to its users is up to the template: `exported_deps` in
buck2, `deps` in Bazel, nothing in Cargo. The open file is looked at while you type, all
others when something is saved.

Saying that a dependency is not used is easy to get wrong. So we only do when every file
of a target was read by a syntax with links, when we know what code would call it, and
when no file so much as mentions that, not even in a comment.

**Language servers** (`core/src/lsp.rs`) get `compile_commands.json` or
`rust-project.json`, written by `core/src/export.rs` from the build files. They only
hear what changed in a file, if they can take that.

What they say about names (`core/src/meaning.rs`) lies on top of our own colours
(`skedit/src/meaning.rs`). It arrives late, so it moves along with the text until there
is something newer. Drawing never waits for it. Hints are part of the drawn line but not
of the text: every character on screen knows its place in the file, and those of a hint
have the place of the hint.

A rename or a refactoring is a list of edits (`core/src/refactor.rs`).
`skedit/src/refactor.rs` first works out all of them and then changes anything, and only
if no open file changed since the question. Nothing outside the workspace is touched.
Files that move go through the same code as a rename in the project view, so the build
files follow.

**Cargo** (`core/src/cargo.rs`) workspaces look the same as the others from the outside:
every program, library, test and example becomes a target. We read `Cargo.toml` ourselves
(`core/src/manifest.rs`), which takes milliseconds where `cargo metadata` takes a while
and wants the network. Crates from crates.io are one project that only exists in memory.

**Findings** (`core/src/findings.rs`) are what is wrong with the code, whoever says so.
`core/src/check.rs` runs the checkers templates name. In the editor
(`skedit/src/checks.rs`) language servers add to the same list. Every buffer remembers
what changed in it, so a finding about the saved file moves along with what is typed
since, and goes away when someone types in the middle of it.

**Sharing** (`core/src/share.rs`) is git and a search on GitHub, done by the programs
`git` and `curl`. Something from elsewhere is fetched into a folder of its own, shown,
and only moved to where it is used after a yes.

**Packages** (`core/src/packages.rs`) come from programs a template names. For Rust,
`cargo add` changes `third-party/rust/Cargo.toml`, `reindeer` turns that into a
`BUCK` file, and buck2 downloads and builds what is in there. skedit fills the gap
between those, and puts everything back when one of them fails.

**Debuggers** (`core/src/dap.rs`) speak the Debug Adapter Protocol, which looks a lot
like that of language servers; `core/src/wire.rs` is what they share. Run and debug
both start with a build that reports where the program ended up.

**Terminals** (`skedit/src/terminal.rs`) use `alacritty_terminal` to understand what
programs print. Shells mark where a command starts and ends (OSC 133). fish does
that by itself; `shells.rs` adds it to the others. A program that is debugged gets a
terminal of its own: a second `skedit --hold-terminal` keeps that open.

**CPU and memory** (`core/src/monitor.rs`) come from the operating system, twice a
second. When the debugger stops the program we look once more, and then not until it
goes on; the time in between is not in the charts. For memory per line, `core/heap/heap.c` is loaded into the program. It writes
down a sample of the allocations in a file that skedit reads along
(`core/src/heap.rs`), so the numbers are estimates: good for what is large, and vague
for what is small. `core/build.rs` compiles it, if there is a C compiler.

The editor's state lives in `App` (`skedit/src/app.rs`). Panels draw it and return
`Act`s, which run once drawing is done. Every command is one line in
`commands.rs`; menus, shortcuts and the palette are all made from that.

## Tests

    cargo test                       everything that needs only cargo
    cargo test -- --include-ignored  also builds generated projects with buck2,
                                     and with --release measures speed

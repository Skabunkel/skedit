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

**Language servers** (`core/src/lsp.rs`) get `compile_commands.json` or
`rust-project.json`, written by `core/src/export.rs` from the build files.

The editor's state lives in `App` (`skedit/src/app.rs`). Panels draw it and return
`Act`s, which run once drawing is done. Every command is one line in
`commands.rs`; menus, shortcuts and the palette are all made from that.

## Tests

    cargo test                       everything that needs only cargo
    cargo test -- --include-ignored  also builds generated projects with buck2

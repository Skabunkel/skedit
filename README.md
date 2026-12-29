# What is this?

I'll start with I'm sorry, I have vibed most of this up. Why Rust? I'm in my Rust era, okay.

For years now I have been unable to satisfactorily explain something I really wanted.
Ever since I learned about [Bazel](https://bazel.build/) then [Buck2](https://buck2.build/) I wanted to use it. But my projects will never get big enough and if they do get that big it's already too late to switch.

My best way of trying to explain my idea is Visual Studio but with Bazel, then it became Visual Studio but with Buck2, eventually Visual Studio but with Starlark; and everyone I have tried to explain this to has said use VSCode, and it's just not what I want.

Maybe there is a way to get VSCode to behave the way I want, **but I don't know how. In fact I don't know enough to build large parts of this project.** I don't have a deep enough understanding of Starlark to build this right now, but AI can help me make parts of it and maybe someone who knows enough and wants to make it can look at it and understand.

If you want something from people who know what they are doing check out [Buildozer](https://github.com/bazelbuild/buildtools/blob/main/buildozer/README.md)

## Vibed 

I have been vibing this.

It looks wonky and stuff dont work line i want them to, but the idea exists now.
and some of the stuff works... Most of it dosnt.

New workspace is very buggy, and i have no way of selecting template.
Templates are stored in a template folder... so bad, i feel like the should be a .sked

There is no file explorer, previouse project, and no project creation dialog or templates.
The list of features is like 900 points long. But the idea exists, and i can show people it and say "I like this, this, this. Not this. This is bad. Oh god dont get me started on that. This is fine. This is good.",

## Using it

```bash
make install                          # installs skedit, ske, and (on Linux) the desktop icon
```

Or install the crates directly with Cargo:

```bash
cargo install --path crates/skedit    # the editor: skedit
cargo install --path crates/cli       # the command line: ske
```

You need [Buck2](https://buck2.build/docs/getting_started/install/) to build things, or only Cargo if it is
[all Rust](#rust-without-buck2). For completion and errors, also
`clangd` for C and C++ and `rust-analyzer` for Rust. To debug: `gdb` 14 or newer, or `lldb-dap`.

```bash
ske new hello -t cpp:binary                          # a workspace with a program in apps/hello
cd hello
ske project new libs/greet -t cpp:library
ske dep add hello greet                              # hello can now use greet
ske file add libs/greet/src/wave.cpp                 # made, and added to the build file
ske run hello
skedit .                                             # the same, with a mouse
```

Crates come from crates.io and are built by buck2. This needs `cargo` and
[reindeer](https://github.com/facebookincubator/reindeer), which writes the build rules:

```bash
cargo install --locked --git https://github.com/facebookincubator/reindeer reindeer
ske package info serde                               # links, and what its features do
ske package add hello serde -F derive                # in the editor: right-click a project, "Add crate…"
ske package off serde derive                         # turn a feature off again
```

In the editor you tick the features you want, and see which others come with them. Crates you have already are under
`crates.io` in the project view: right-click one for its features, repository and documentation. Untick a feature to turn
it off. If it stays on, another crate needs it, and it says which.

In the editor, right-click things. Build files are out of sight in the project view, but "Edit build file" is right there.
`Ctrl+E` hides the sidebar, `Ctrl+Shift+P` finds every command.

`F12` goes to a definition, and from there to its uses. `Ctrl+Shift+O` lists what a file defines, `Ctrl+Shift+G` what the
whole workspace does. This works without a language server too, for any language with a [syntax file](docs/syntax.md).
Those are small, and you can write and share them.

### Dependencies that write themselves

skedit knows which target every header and crate is from. Include `greet/greet.h` or write `use greet::hello` without
depending on `//libs/greet`, and it is marked. `Alt+Enter` adds the dependency to the build file.

- A header or crate that is nowhere: `Alt+Enter` creates the file, or looks for the crate.
- A dependency that nothing uses has a faint mark in the build file, and says "not used" in the project view. `Alt+Enter`
  removes it, or keeps it with a `# keep` comment.
- `F12` on an include opens it.

This is about the build and not about types, so it works without a language server, in buck2, Bazel and Cargo.
`ske check` lists the same, and `ske check --fix` adds what is missing. It never removes a dependency by itself.

### Changing code

| | |
|---|---|
| `F2` | Rename what is at the cursor, in every file. For a Rust module, its file too |
| `Shift+F12` | List what uses it |
| `Alt+Enter` | Import a name, pull a selection out into a function, and whatever else the language server offers here |

`Ctrl+Z` undoes a rename in all files at once. After a rename across files, those without other changes are saved. Without
a language server, `F2` only does the variables in a function: nobody else can see those.

An underlined name can change, like `mut` in Rust. The small grey types come from the language server; View > Types
between the code hides them, and `inlay_hints = False` in the settings does so for good.

`skedit file.rs:12` opens a file at a line and gives your terminal back. A window that has the folder open already
takes it. For git: `git config --global core.editor "skedit --wait"`.

### Rust without buck2

Open any folder with a `Cargo.toml`. Building, running, tests, debugging, CPU and memory, crates and clippy all work, with
nothing installed but Rust and a debugger. Every program, library, test, example and benchmark is a target of its own.
Where there is a buck2 or Bazel workspace as well, that one is used if you have the program for it, and Cargo if not.

```bash
ske new hello --engine cargo
```

### Mistakes, and fixing them

clippy looks at your code when you save, through buck2 or Cargo. So do shellcheck and ruff, if you have them.

| | |
|---|---|
| `Alt+Enter` | Fix what is at the cursor, fix all of it in the file, or ignore it |
| `F8`, `Shift+F8` | Next and previous problem |
| `Ctrl+Shift+M` | List everything |

`ske check` does the same in a terminal, and `ske check --fix` does all fixes that are safe. `check_on_save` in the
settings turns it off.

### Languages from others

Click the language in the status bar, or Edit > Languages, to look for one on GitHub. Your own go in a repository called
`skedit`, and on another computer `ske profile use github:you` gets all of them. You see which programs something wants
to run before it is added. More in [Templates](docs/templates.md#sharing).

### Terminal

`Ctrl+J` shows the panel, `Ctrl+Shift+J` opens a terminal in it. Its tab lists the commands you ran; click one to go
there. Point at a command to copy it or its output. This works in fish, bash, zsh and PowerShell. `Ctrl`+click opens
`main.rs:12` in the editor. `shell` in the settings picks another shell.

### Debugging

| | |
|---|---|
| `F9`, or click left of the line numbers | Breakpoint. Right-click to give it a condition. |
| `F5` | Build and debug, or go on |
| `Ctrl+F5` | Build and run |
| `Ctrl+Shift+F5` | The same, and keep track of memory |
| `F10`, `F11`, `Shift+F11` | Step over, into, out |
| `F6`, `Shift+F5` | Pause, stop |

While the program is stopped, point at a variable to see what is in it.

The toolchains that come with buck2 build without debug info. skedit offers to change that in `toolchains/BUCK`;
workspaces it makes have it from the start.

### CPU and memory

Everything you run has a Performance tab next to it. With `Ctrl+Shift+F5` it also shows which lines asked for the
memory that is in use now. That part is for Linux only, and for programs that use the `malloc` of the system.

At a breakpoint the charts stand still with the program: they show the moment it stopped, and time goes on when you do.

- [Templates](docs/templates.md): teach it another language, share it with others
- [How it fits together](docs/inside.md)

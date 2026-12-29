# Plan: a syntax service for any language

Status, 29 December 2026: steps 0 to 4 and 6 are built, and most of step 5. How to write a
syntax file is in [syntax.md](syntax.md); sharing and checkers are in
[templates.md](templates.md). The rest is still a proposal. See
[In what order](#in-what-order).

Three things came out differently than written below. skedit does not ask GitHub on its own
when nobody knows a file: that would tell GitHub what you open. It is one click, on
"Plain text" in the status bar. And the commands are `ske template find` and
`ske template add`, next to what was there, with `ske language` as another name for them.
And a link to a package is `library:{{name}}`, because our own libraries are found the
same way. Adding the import line for a name (`add_link`) is not built.

## In short

You want three things. They are different problems, so they get different parts:

| You want | The part | Hard? |
|---|---|---|
| Anyone can describe a language and share it | **Syntax files**: one readable file per language, shared through git | Medium |
| clippy, rust-analyzer and others mark lines | **Findings**: one list that every tool writes to | Small |
| Code that is linked to its dependencies, and better suggestions | **Names and links**: an index of what is defined where, joined with the build graph | Large |

My advice in four points:

1. **Do not try to be rust-analyzer.** A small file that describes a language can
   never know types. Let real language servers do that where they exist, and put our
   own work into what they cannot do.
2. **Our own ground is the build graph.** skedit knows every target and what depends
   on what. "This header is in `//libs/greet`, which you do not depend on yet. Add
   it?" is a ReSharper moment, and it can work for any language.
3. **Syntax files stay data.** Nothing in them runs. That is what makes it safe to use
   one from a stranger on GitHub.
4. **Start with syntax files and findings.** They are useful alone, and the rest
   stands on them.

## What we have now

I looked at the code and measured, so the plan starts from facts.

**Colours** (`core/src/highlight.rs`) come from word lists and a few switches in
`language()`. It is fast: 1.1 ms for `app.rs` (1,599 lines), about 52 MB/s on 72,000
lines. But a language that does not fit the switches cannot be described: no string
interpolation, no code blocks in Markdown, no heredocs.

**After an edit** all line states below it are thrown away and worked out again up to
the last visible line. At the end of a very long file that is work on every key.

**Language servers** (`core/src/lsp.rs`) are used for five things: errors, hover, go to
definition, completion and saving. Your rust-analyzer offers about thirty. Among those
we ignore: colours by meaning (58 kinds), quick fixes, find references, rename, inlay
hints and the outline. clangd offers nearly the same.

**A finding** has a place, a severity and a message. There is no room for a rule name,
a link, a second place or a fix.

**clippy** never runs. rust-analyzer's own check is off, because our Rust projects have
no `Cargo.toml` at the root. But buck2 can already do it, for every Rust target:

    buck2 build '//apps/demo:demo[clippy.json]' --show-full-simple-output

This gives a JSON file with every finding, *including ready-made fixes*. On a one-file
program it took 0.13 s after an edit and 0.01 s when nothing changed. It also worked
when the code did not compile. Large crates will take longer. I have not measured one.

**Sharing** exists: `ske template add github:someone/zig-template`. Finding out what
someone has shared does not, and there is one hole to fix first. See
[Trust](#trust).

## How it fits together

      syntax file ──► colours ──► outline and names ──► links between files
                         │               │                      │
      build graph ───────┼───────────────┴──────────────────────┤
                         │                                      │
      language server ───┼──► colours by meaning, fixes, types ─┤
      clippy, linters ───┼──► findings and fixes ───────────────┤
                         ▼                                      ▼
                    what you see: colours, marks, suggestions, fixes

Four layers. Each one works without those below it, and is replaced where a lower one
knows better.

| Layer | Knows | Answers in | Runs |
|---|---|---|---|
| 1. Text | Words, strings, comments, brackets | The same frame | While drawing |
| 2. Names | What is defined where, what a file imports | A few ms | Own thread |
| 3. Server | Types, real meaning | 10 ms to seconds | rust-analyzer, clangd |
| 4. Tools | What clippy and linters think | On save | Own process |

**The one rule for speed:** drawing never waits. Layer 1 paints at once and the others
repaint when they have something. A server that hangs costs you its hints, not your
typing.

**Is it a server?** Inside skedit it is a library on its own thread. Sending every key
to another process and back only makes it slower. Later, `ske syntax serve` can offer
the same library over the Language Server Protocol, so Zed, Kate or VS Code can use
your syntax files too. `core/src/wire.rs` already does the framing.

## Part 1: syntax files

One file per language, next to `template.star`:

    zig/
      template.star         as today: which programs to start, what a project looks like
      zig.syntax.star       how the language looks and hangs together
      tests/colours.zig     examples that must keep working

`language()` gets one new line, `syntax = "zig.syntax.star"`. Everything that works in
`language()` today stays, so no template breaks.

### Example

```python
syntax(version = 1, name = "Zig")

# ---- Text: what it looks like

words(kind = "keyword", list = ["const", "var", "fn", "pub", "if", "else", "return"])
words(kind = "constant", list = ["true", "false", "null", "undefined"])

token(kind = "comment", match = r"//.*")
token(kind = "string", match = r"\\\\.*")
token(kind = "function", match = r"@[a-zA-Z]\w*")
token(kind = "number", match = r"0x[0-9a-fA-F_]+|\d[\d_]*(\.\d+)?")

region(
    name = "string",
    kind = "string",
    begin = r"\"",
    end = r"\"",
    ends_at_line = True,
    inside = {r"\\.": "escape", r"\{[^}]*\}": "format"},
)

brackets(pairs = [["(", ")"], ["[", "]"], ["{", "}"]])

# ---- Names: what is defined, and how far it can be seen

define(kind = "function", match = "pub? fn <name>", public_if = "pub")
define(kind = "type", match = "const <name> = (struct|enum|union)")
define(kind = "variable", match = "(const|var) <name>")

# ---- Links: what comes from elsewhere

link(match = "@import ( <string> )", to = ["{{dir}}/{{string}}"])
```

### Rules for text

- `token` is something on one line. `region` can go on over lines and contain others.
- The longest match wins. If two are equally long, the first in the file wins.
- `inside` is what can be in a region. `code = True` means "normal code", for
  `"${name + 1}"`. `language = "Rust"` means another language, for Markdown and HTML.
- A region can remember how it began. That covers Rust's raw strings, C++'s, and
  heredocs:

```python
region(name = "raw", kind = "string", begin = r"r(?<n>#*)\"", end = r"\"{{n}}")
```

**The pattern language is a small one on purpose.** It has characters, classes, groups,
`|`, `*`, `+`, `?` and `{2,4}`. It has no look-behind and no references back, apart from
`{{n}}` above. That means every pattern runs in time proportional to the line, so a bad
file from the internet cannot freeze the editor. TextMate files, which VS Code uses,
cannot promise that.

### Rules for names and links

These match **tokens**, not characters. Spaces, line breaks and comments in between do
not matter, so the patterns stay short:

| In a pattern | Matches |
|---|---|
| `fn`, `(`, `=` | Exactly that |
| `<name>` | One identifier |
| `<path>` | Identifiers with `.`, `::` or `/` between them |
| `<string>` | A string, without its quotes |
| `<any>` | Anything, up to what comes next, without leaving the brackets |
| `x?`, `(a\|b)` | Maybe, or one of these |

Something defined in a block can be seen in that block. Blocks come from `brackets`, or
from indentation with `blocks = "indent"` for Python.

`to` in a `link` is a list of places to look. The first that exists wins:

| | |
|---|---|
| `{{dir}}/x` | Next to this file |
| `{{project}}/x` | In this project |
| `{{headers}}/x` | In every include folder of this project and its dependencies |
| `package:{{path}}` | A package from `packages()`: a crate, for Rust |

`{{headers}}` is the important one. `core/src/export.rs` already works it out for
clangd. With it, `#include <greet/greet.h>` is a link, and we know *which target* it
goes to.

### Why not tree-sitter?

It is the obvious choice: good, and hundreds of languages exist. Its grammars build a
real tree, which our token patterns do not. These are the reasons to start without:

- A grammar is generated **C code**. Sharing one means running a stranger's code, or
  putting it in WebAssembly as Zed does, which needs a large runtime.
- Writing one takes JavaScript, a generator and a C compiler. "Edit a file, see the
  colours change" is the opposite of that.
- `core` has no dependencies, and that has been worth it.

The price is honest: our patterns will be wrong in odd corners, such as macros and
strange C. Where that hurts there is usually a language server that is right. Layer 1
sits behind one small interface (`line in, colours and state out`), so tree-sitter can
still be added for one language later if we want it.


note from human:
I feel like we can create token trees an any case? 
Like if we use the grammer files to determine syntax we can also look at the things that we know is not part of our vocabulary like function names etc 
and construct a graph of their relation ship to one another. 

**Answer:** yes, and it works better than I expected. This is built now, in
`core/src/tree.rs` and `core/src/names.rs`:

1. The syntax file cuts the text in tokens, and brackets or indentation make a tree of
   those.
2. Whatever looks like a name and is not in the language's vocabulary is a name someone
   made up.
3. `define` says where a name is given. Every other place is a use.
4. A use is joined to the closest definition: this block, this file, this project, then
   what the project depends on in the build graph.

`ske syntax graph <name>` prints it. The editor uses it for going to definitions, uses,
symbols and suggestions. It read 9.4 million lines in 4.6 seconds here, so it does not
even have to be saved between runs.

It does not know types. For `x.len()` it knows every `len`, not which one.

### Tools for the people who write them

This decides whether anyone does.

- **Live.** Save the syntax file, and open files change colour at once.
- **`ske syntax show file.zig`** prints each token and which rule made it. In the editor:
  "Why this colour?" in the right-click menu.
- **`ske syntax test`** checks examples. Expectations are comments under the line:

      const x = 1;
      // <- keyword
      //        ^ number

- **`ske syntax new zig --like c`** starts from something close.
- **Errors say where.** `zig.syntax.star:14: "[a-" is missing a "]"`.
- **`ske syntax import x.tmLanguage.json`** could turn a TextMate file into a first
  draft. Many languages have one. It will not be complete, so it reports what it left
  out. A nice extra, not needed to begin.

## Part 2: sharing

### Finding them, per person

Nothing to host and no accounts. GitHub does it:

- A shared language is a git repository with the topic **`skedit-language`**.
- `ske language find zig` asks GitHub for repositories with that topic.
- `ske language find --user someone` shows everything one person shares.
- In the editor: Edit > Languages, with a search box. When you open a file nobody knows,
  a quiet line offers "2 people share something for `.zig`".

GitHub allows 10 of these searches a minute without logging in. That is enough when we
search on Enter and remember answers for a day. Any other git URL works too, only
without search.

### Your own profile

A repository called `skedit` under your name, a bit like GitHub's profile README:

    github.com/<you>/skedit
      profile.star
      languages/mylang/template.star
      languages/mylang/mylang.syntax.star

```python
profile(
    languages = [
        "github:someone/zig-template@v2",
        "./languages/mylang",
    ],
)
```

`ske profile use github:<you>` on a new computer gets you everything you had. Others can
look at your profile and take one language from it. skedit never pushes for you and
never sees a password. It shows the git commands, and you run them.

### When two know the same file

Today the first one that is loaded wins, which is luck. Instead: your own choice, then
your own files, then ones you installed, then the bundled ones. The status bar shows
which one is used, and clicking it lets you pick.

### Trust

A syntax file cannot do anything: nothing in it runs, and its patterns cannot hang. But
a *template* names programs, such as a language server or a formatter, and those do run.

- Adding one shows these programs first. The editor does that already.
- **Updating does not.** `ske template update` and the Update button do a `git pull`, and
  the next file you open starts whatever the new version says. If someone's account is
  stolen, that is a way in. **This is worth fixing before anything else here**, and it
  is small: compare the programs before and after, and ask when they differ.
- Installed ones are pinned to a commit. An update shows what changed.
- A syntax file without a template asks nothing, because there is nothing to ask.

## Part 3: findings

One type for everything that marks a line, whoever says it:

| Field | Example |
|---|---|
| `file`, `range`, `revision` | Which text it was about, so old ones are recognised |
| `severity` | error, warning, hint |
| `source`, `code` | `clippy`, `len_zero` |
| `message`, `link` | The text, and the page that explains it |
| `related` | "first defined here", in another file |
| `fixes` | A title, the edits, and whether it is safe to apply without looking |
| `tags` | unused (drawn faded), deprecated (struck through) |

### Tools that are not language servers

A new call in `template.star`, because it names a program:

```python
checker(
    name = "clippy",
    language = "Rust",
    engine = "buck2",
    build = "{{target}}[clippy.json]",
    format = "rustc",
    when = "save",
)

checker(
    name = "shellcheck",
    language = "Shell",
    command = ["shellcheck", "--format=gcc", "{{file}}"],
    format = "lines",
    match = "<file>:<line>:<column>: <severity>: <message>",
    when = "save",
)
```

`format` is one of:

- `rustc`: what rustc and clippy print.
- `lines`: one finding per line, taken apart with `match`. Fits nearly every old tool.
- `sarif`: the standard for this sort of thing. One reader, many tools.
- `json`: any other JSON, with a small table that says which field is what.

Checkers wait for a pause, one run per target at a time. A new save cancels the old run.

### What you see

- A line under the text, a coloured line number and a mark in the scroll bar. These are
  there today, for language servers only.
- Hover: all findings at that place, with source, rule name and link.
- **`Alt+Enter`**: the fixes, as in ReSharper. "Fix all `len_zero` in this file" when it
  is safe. Fixes go through the same preview and undo as every other change.
- A **Problems** tab at the bottom, for the whole workspace, by file or by rule.
- "Ignore this rule" writes what the language wants, such as `#[allow(clippy::len_zero)]`.
  The checker says how.

### Two that say the same

rust-analyzer and rustc both report a wrong type. When two have the same code, or touch
the same place with nearly the same text, show one and name both. The one with a fix
wins.

### When you type on

Findings move along with the text. One on a line you change fades until the tool has
looked again. Marks that jump around are worse than no marks.

## Part 4: names, links and suggestions

### The index

A thread reads every source file in the workspace with layers 1 and 2 and keeps, per
file, what it defines and what it links to. It is saved between runs and only changed
files are read again.

### Joined with the build graph

This is what other editors do not have:

- **A link to a file in a target you do not depend on.** Mark it, and offer "Add
  `//libs/greet`". `ops::add_dep` exists already.
- **A link to nothing.** Offer to create the file, or to look for a package with that
  name.
- **A dependency nothing links to.** A faint hint: "`//libs/old` is not used here". Only
  a hint, because generated code and macros can fool us.
- **A name you typed that a dependency defines.** Suggest it and add the import line. For
  that a syntax file says what the line looks like:
  `add_link(text = "#include <{{path}}>")`.

### Suggestions

Completion mixes everyone's answers in one list, in this order:

1. What the language server says, if it answers in time. The list is shown at once and
   its answers slide in.
2. Names in this block, then this file, then this project, then dependencies.
3. Keywords, and other words in the file.

Within a group: what you used lately, and names close to what you typed (`gcfg` finds
`get_config`). Without a server you still get 2 and 3. That is a lot more than nothing,
and nothing is what most small languages have today.

### Your own hints

The step towards "ReSharper for any language". The same token patterns, with an answer:

```python
hint(
    code = "len-zero",
    match = "<path>.len ( ) == 0",
    message = "is_empty() says what you mean",
    replace = "<path>.is_empty()",
)
```

These work well for style and habits. They do not know types, so they cannot find real
mistakes, and we should say so in the docs.

## How fast it has to be

A test measures these. If one gets slower than this, the test fails.

| What | At most | Now |
|---|---|---|
| Colours after a key, any file | 1 ms | 1.1 ms for all of a 1,600-line file |
| Colouring from scratch | 20 MB/s or more | 52 MB/s |
| Names in the open file after a key | 5 ms, not while drawing | – |
| First index of 1 million lines | 5 s, in the background | – |
| Starting with a saved index | 0.3 s | – |
| Completion list appears | 30 ms, with or without a server | Waits for the server |

The numbers under "At most" are goals I chose. Only "Now" is measured.

Three things get us there:

- After an edit, stop as soon as a line begins in the same state as before. That is
  nearly always the next line.
- All patterns of a language become one table when it is loaded. Matching is then one
  lookup per character, however many rules there are.
- Send servers only what changed. Today they get the whole file each time, and files
  over 300 kB wait until you stop typing.

## In what order

Each step is useful by itself. Sizes compare them with each other: S, M, L.

| | Step | Size | Done when |
|---|---|---|---|
| 0, built | **Close the update hole.** Ask when the programs of a template change. | S | An update with a new program does not run it before you said yes |
| 1, built | **Syntax files.** Pattern engine, `token`, `region`, `words`, `brackets`, stop early after edits, live reload, `ske syntax show` and `test`. Move the bundled languages over. | L | Rust, C and Markdown look the same or better, the speed test passes, and random files cannot crash or hang it |
| 2, built | **Sharing.** Topic search, pinning, who wins, profiles, Languages in the editor. | M | A language gets from one computer to another with one command |
| 3, built | **Findings.** The type, `checker`, clippy through buck2, fixes on `Alt+Enter`, Problems tab. | M | Saving a file shows clippy's marks, and `Alt+Enter` turns `len() == 0` into `is_empty()` |
| 4, built | **More from servers.** Colours by meaning, their fixes, references, rename, outline, inlay hints, sending only changes. | M | A mutable variable looks different in Rust, and rename works across files |
| 5, mostly built | **Names.** `define`, the index, outline and go to definition without a server, better completion. | L | All of that works in a language with only a syntax file |
| 6, built | **Links.** `link`, joined with the build graph, "Add dependency", unused dependencies. | M | Including a header from a target you do not depend on offers to add it, in C, with or without clangd |
| 7 | **Your own hints**, and `ske syntax serve` for other editors. | M | A hint in a shared syntax file marks and fixes code |

You said to start with syntax files and sharing, so that is the order. Steps 1 and 3 do
not need each other. **If you want to see something soon, do 3 first**: clippy in the
editor is the most visible gain for the least work.

## What can go wrong

- **It becomes a parser.** Every language has one more odd case, and the pattern language
  grows until nobody can read it. The answer to "can it also do …" is: is there a
  language server? Then use that.
- **Nobody writes them.** Good tools (live colours, "why this colour?") matter more than
  more features. We learn this by moving our own languages over first.
- **Too many marks.** clippy, rust-analyzer and hints together can bury the code. Hints
  are faint, and each source can be switched off per workspace.
- **Wrong marks are worse than none.** Layers 1 and 2 never report an *error*. Only
  servers and tools do.
- **The format has to change.** `version = 1` is there from the first day. An older skedit
  says "this needs a newer skedit" instead of guessing.

## Questions for you

1. **A profile: is it what you meant?** I read "per user profile" as both: see what someone
   shares, and take your own setup along. If you only meant the first, step 2 gets
   smaller.
2. **Files first, or clippy first?** I would do step 0, then 3, then 1.
3. **`Alt+Enter` for fixes?** It is what ReSharper uses.
4. **Is "no tree-sitter" fine to start with?** I noticed you have it installed. If you
   already have grammars you want to use, that changes step 1.
5. **Which language should be the first new one?** The best test is one *you* miss, not one
   that suits the plan.

## Where the facts are from

Measured or tried here: the highlighter's speed, what rust-analyzer 1.100.1 and clangd
offer, and clippy through buck2. Everything about skedit is from its source.

Looked up:

- [rust-analyzer without Cargo](https://rust-analyzer.github.io/book/non_cargo_based_projects.html)
- [Language Server Protocol 3.18](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.18/specification)
- [How Zed runs tree-sitter grammars](https://zed.dev/blog/language-extensions-part-1)
- [GitHub's search limits](https://docs.github.com/en/rest/search/search)
- [SARIF](https://docs.oasis-open.org/sarif/sarif/v2.0/csprd01/sarif-v2.0-csprd01.html)
- [SCIP](https://github.com/scip-code/scip), a format for indexes that rust-analyzer can
  write. Could be useful in step 5 for the source of dependencies.
- [Stack graphs](https://docs.rs/tree-sitter-stack-graphs/latest/), GitHub's attempt at
  finding names in any language from a description. Close to our layer 2. The project is
  archived, which is a reason to keep ours small.

Not checked: how long clippy takes on large crates, and which linters can write SARIF.

# Syntax files

A syntax file tells skedit how a language looks, and how it gives things names. With
one, a language gets colours, go to definition, find uses, a list of symbols and
suggestions, also when there is no language server for it.

It is a file next to `template.star`, which points to it:

```python
language(name = "Zig", exts = ["zig"], syntax = "zig.syntax.star")
```

Like templates, syntax files are only read, never run. Their patterns cannot hang the
editor either. If a file's rules are too slow for a text, that text loses its colours.

A language that needs little can do without one: the switches in `language()`, such as
`keywords` and `strings`, still work. See [templates.md](templates.md). With `syntax`,
those switches are not used, apart from `line_comment`.

## A whole example

```python
syntax(version = 1, name = "Zig", line_comment = "//")

# What it looks like

words(kind = "keyword", list = ["const", "var", "fn", "pub", "if", "else", "return", "struct"])
words(kind = "constant", list = ["true", "false", "null", "undefined"])

token(kind = "comment", match = r"//.*")
token(kind = "string", match = r"\\\\.*")
token(kind = "macro", match = r"@[a-zA-Z]\w*")
token(kind = "number", match = r"0x[0-9a-fA-F_]+|\d[\d_]*(\.\d+)?")
token(kind = "function", match = r"[a-zA-Z_]\w*", followed_by = r" *\(")

region(
    kind = "string",
    begin = r"\"",
    end = r"\"",
    ends_at_line = True,
    inside = {r"\\.": "escape", r"\{[^}\"]*\}": "property"},
)

# What gets a name

define(kind = "function", match = "pub? fn <name>", public_if = "pub")
define(kind = "struct", match = "pub? const <name> = struct", public_if = "pub")
define(kind = "variable", match = "(const|var) <name>")
define(kind = "variable", match = "<name> :", head_of = "function")
define(kind = "field", match = "<name> :", body_of = "struct")
```

## While you write one

Save it, and open files in the same window change colour. A mistake is reported with its
line, and the colours stay as they were.

| | |
|---|---|
| `ske syntax show <file>` | Every token, and which rule made it. In the editor: "Why this colour?" |
| `ske syntax test <file or folder>...` | Checks examples. |
| `ske syntax names <file>` | What it finds in a file, as a tree, and what the file links to. |
| `ske syntax graph <name>` | Who defines a name, who uses it, and what it uses. |

An example is a normal file. What you expect goes in a comment below the line:

    const x = 1;
    // <- keyword
    //        ^ number

`<-` is about where the comment begins, `^^^` about what is above it. Languages without
a `line_comment` can use `<!-- ^^^ heading -->`.

## The calls

`syntax` comes first. The order of the others matters only between rules that match
equally much.

### `syntax`

| | |
|---|---|
| `version` | `1`. An older skedit says so when it is too old for a file. |
| `name` | What people see. |
| `line_comment` | Used to switch lines off and on. |
| `identifier` | What a name looks like. A pattern. |
| `ignore_case` | For languages where `IF` is `if`. |
| `blocks` | `"indent"` when lines further in are a block, as in Python. Otherwise `"brackets"`. |

### `words`

`kind` and `list`: the language's own words. They win from any `token` that matches the
same word, except for strings, comments, numbers and `preproc`.

### `token`: something on one line

| | |
|---|---|
| `kind` | How it looks. See below. |
| `match` | A pattern. |
| `followed_by`, `not_followed_by` | A pattern for what must come next, or must not. It does not become part of the token. |
| `name` | What `ske syntax show` calls it. The kind, unless you say otherwise. |

The longest match wins. If two are equally long, the first in the file wins.

### `region`: from here to there

| | |
|---|---|
| `kind`, `name` | As with `token`. |
| `begin`, `end` | Patterns. |
| `ends_at_line` | It cannot go past the end of the line. Then `end` can be left out. |
| `inside` | What is special in there: pattern to kind. |
| `nested` | It can contain itself, as Rust's `/* */`. |
| `contains` | Names of other regions that can be in there. |
| `code` | Everything can be in there, as in `$(…)`. Brackets have to add up before it ends. |
| `only_inside` | It only counts in regions that list it in `contains`. |
| `language` | What is in there is another language, by name or extension. |
| `next_line` | It begins on the line after, as a shell's `<<EOF`. |

The end can depend on the beginning. `(?<n>…)` remembers a piece, and `{{n}}` in `end` or
`language` is that piece:

```python
region(kind = "string", begin = r"r(?<n>#*)\"", end = r"\"{{n}}")
```

### `brackets`

`pairs = [["(", ")"], ["begin", "end"]]`. Without this call it is `()`, `[]` and `{}`.

### `define`: something gets a name

| | |
|---|---|
| `kind` | `"function"`, `"struct"`, any word you like. Three mean something, see below. |
| `match` | What it looks like, in tokens. |
| `public_if` | A word, or a list of them. Without one of these in front, other projects do not see it. |
| `body` | Whether the brackets that follow belong to it. True for everything but `variable`, `constant`, `field` and `declaration`. |
| `body_of` | Only directly in the body of these kinds: a field in a `"struct"`. |
| `head_of` | Only in the brackets between the name and the body of these: a parameter of a `"function"`. |

- A `variable` is never what comes after a dot, and in a block it is nobody else's
  business.
- What is in a `function` stays there.
- A `declaration` only says that something exists. The real definition is preferred.

These patterns are about tokens, not characters. Spaces, line breaks and comments in
between do not matter:

| | |
|---|---|
| `fn`, `(`, `=` | Exactly that. |
| `<name>` | A name that is not one of the language's own words. The first one is what gets defined. |
| `<path>` | Names with `.`, `::`, `/` or `->` between them. |
| `<type>` | A path, or one of the `words` that are types. |
| `<string>` | A string. |
| `<group>` | A pair of brackets with all that is in it. |
| `<any>` | Anything up to what comes next, without leaving the brackets. |
| `^` | The next one is the first on its line. |
| `x?`, `(a\|b)` | Maybe, or one of these. |

### `link`: something comes from elsewhere

```python
link(
    match = "@import ( <string> )",
    to = ["{{dir}}/{{string}}", "{{headers}}/{{string}}"],
    must = True,
)
```

| | |
|---|---|
| `match` | What it looks like, in the same patterns. The first `<name>`, `<path>` or `<string>` is what it links to. |
| `to` | Places to look. The first where it exists wins. |
| `must` | Whether something is wrong when it is nowhere. `"\""` means only when it is in those quotes: `"x.h"` has to be somewhere here, `<x.h>` can be the system's. |
| `known` | Names that come with the language, like `std`. |
| `unless` | Patterns. A file with one of these in it can get the name in some other way, so the link says nothing there. |

A place is a path, or one of two that are not:

| | |
|---|---|
| `{{dir}}/x`, `{{project}}/x`, `{{root}}/x` | Next to this file, in its project, in the workspace. |
| `{{headers}}/x` | Where the build files say there are headers, of this target and of all others. |
| `library:{{name}}` | A library or package, by what code calls it. |
| `label:{{string}}` | A file by its label: `//rules:defs.bzl`. |

`{{name}}`, `{{path}}` and `{{string}}` are what was found. In `{{path}}`, `.` and `::`
became `/`. `{{stem}}` is the name of this file without its extension.

What a link leads to is in a target, and this file is in one too. When the one does not
depend on the other, skedit offers to add that. A dependency is "not used" when all
files of a target are in languages with links and none of them leads there. The order
matters: of two links that begin at the same place, the first in the file counts.

## Kinds

`text`, `keyword`, `type`, `constant`, `function`, `macro`, `property`, `parameter`, `string`,
`escape`, `number`, `comment`, `punct`, `preproc`, `heading`, `strong`, `emphasis`,
`link`, `code`.

## Patterns

A small sort of regular expression. Write them as `r"…"`, so that `\` stays as it is.

| | |
|---|---|
| `abc`, `\.` | These characters. |
| `.` | Any character. |
| `[a-z_]`, `[^"]` | One of these, or anything else. |
| `\w`, `\d`, `\s` | Letters, digits and `_`. Digits. Spaces. `\W`, `\D` and `\S` are the opposite. |
| `(ab\|c)` | One or the other. |
| `*`, `+`, `?`, `{2}`, `{2,4}` | How many. |
| `^` at the very start, `$` at the very end | The start and end of the line. |

There is no looking back and no `\b`. You rarely miss them, because the longest match
wins: `in` is not found in `int`. Letters with accents and signs of other scripts count
as `\w`; a class can name them one by one, but not leave them out.

## What it cannot do

It knows names, not types. For `x.len()` it finds things called `len` and prefers those
close by, but it does not know what `x` is. A language server does, so when there is one,
skedit asks that first.

"Close by" comes from the build files: this block, this file, this project, then what the
project depends on. Two functions with one name in projects that have nothing to do with
each other are not mixed up.

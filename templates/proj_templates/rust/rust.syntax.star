# How Rust looks, and how it gives things names. See docs/syntax.md.

syntax(
    version = 1,
    name = "Rust",
    line_comment = "//",
    identifier = r"(r#)?[a-zA-Z_\w]\w*",
)

# ---- What it looks like

words(kind = "keyword", list = [
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else",
    "enum", "extern", "fn", "for", "if", "impl", "in", "let", "loop", "match",
    "mod", "move", "mut", "pub", "ref", "return", "self", "static", "struct",
    "super", "trait", "type", "union", "unsafe", "use", "where", "while",
])
words(kind = "type", list = [
    "Self", "bool", "char", "f32", "f64", "i128", "i16", "i32", "i64", "i8",
    "isize", "str", "u128", "u16", "u32", "u64", "u8", "usize",
])
words(kind = "constant", list = ["false", "true"])

token(kind = "comment", match = r"//.*")
region(kind = "comment", begin = r"/\*", end = r"\*/", nested = True)

region(
    name = "string",
    kind = "string",
    begin = r"[bc]?\"",
    end = r"\"",
    inside = {
        r"\\(u\{[0-9a-fA-F_]*\}|x[0-9a-fA-F]{2}|.)": "escape",
        r"\\$": "escape",
        r"\{\{|\}\}": "string",
        # What `format!` fills in.
        r"\{[\w.]*(:[^{}\"]*)?\}": "property",
    },
)
# `r#"…"#` ends with as many `#` as it began with.
region(
    name = "string",
    kind = "string",
    begin = r"[bc]?r(?<n>#*)\"",
    end = r"\"{{n}}",
)
token(name = "char", kind = "string", match = r"b?'(\\(u\{[^}']*\}|x..|.)|[^'\\])'")
token(name = "lifetime", kind = "constant", match = r"'\w+")

region(
    name = "attribute",
    kind = "preproc",
    begin = r"#!?\[",
    end = r"\]",
    contains = ["string", "comment"],
)

token(kind = "number", match = r"\d\w*(\.\d\w*)?([eE][+-]\d\w*)?")
token(kind = "macro", match = r"[a-zA-Z_]\w*!", not_followed_by = "=")
token(kind = "type", match = r"[A-Z]\w*", followed_by = r" *\(")
token(kind = "function", match = r"(r#)?[a-zA-Z_]\w*", followed_by = r" *(::<[^()]*>)?\(")
token(kind = "constant", match = r"[A-Z][A-Z0-9_]+")
token(kind = "type", match = r"[A-Z]\w*")

# ---- What gets a name

define(
    kind = "function",
    match = "pub? <group>? const? async? unsafe? extern? <string>? fn <name>",
    public_if = "pub",
)
define(kind = "struct", match = "pub? <group>? (struct|union) <name>", public_if = "pub")
define(kind = "enum", match = "pub? <group>? enum <name>", public_if = "pub")
define(kind = "trait", match = "pub? <group>? unsafe? trait <name>", public_if = "pub")
define(kind = "type", match = "pub? <group>? type <name>", public_if = "pub", body = False)
define(kind = "module", match = "pub? <group>? mod <name>", public_if = "pub")
define(kind = "macro", match = "macro_rules! <name>")
define(
    kind = "constant",
    match = "pub? <group>? (const|static) mut? <name> :",
    public_if = "pub",
)
define(kind = "variable", match = "let mut? <name>")
define(kind = "variable", match = "for <name> in")
define(kind = "variable", match = "mut? <name> :", head_of = "function")
define(kind = "field", match = "pub? <group>? <name> :", body_of = "struct", public_if = "pub")
define(kind = "variant", match = "<name>", body_of = "enum")
define(kind = "declaration", match = "use <path> as <name> ;")

# ---- What comes from elsewhere

STD = ["alloc", "core", "proc_macro", "std", "test"]

link(match = "use <name> ::", to = ["library:{{name}}"], must = True, known = STD)
link(match = "use <name> (;|as)", to = ["library:{{name}}"], must = True, known = STD)
link(match = "extern crate <name>", to = ["library:{{name}}"], must = True, known = STD)
# With `use x::*` in the file, this can be something from `x`.
link(match = "<name> ::", to = ["library:{{name}}"], known = STD, unless = ":: *")
link(
    match = "mod <name> ;",
    to = [
        "{{dir}}/{{stem}}/{{name}}.rs",
        "{{dir}}/{{stem}}/{{name}}/mod.rs",
        "{{dir}}/{{name}}.rs",
        "{{dir}}/{{name}}/mod.rs",
    ],
)

# How C++ looks, and how it gives things names. See docs/syntax.md.

syntax(version = 1, name = "C++", line_comment = "//")

# ---- What it looks like

words(kind = "keyword", list = [
    "alignas", "alignof", "auto", "break", "case", "catch", "class", "co_await",
    "co_return", "co_yield", "concept", "const", "const_cast", "consteval",
    "constexpr", "constinit", "continue", "decltype", "default", "delete", "do",
    "dynamic_cast", "else", "enum", "explicit", "export", "extern", "final", "for",
    "friend", "goto", "if", "import", "inline", "module", "mutable", "namespace",
    "new", "noexcept", "operator", "override", "private", "protected", "public",
    "reinterpret_cast", "requires", "return", "sizeof", "static", "static_assert",
    "static_cast", "struct", "switch", "template", "this", "thread_local", "throw",
    "try", "typedef", "typeid", "typename", "union", "using", "virtual", "volatile",
    "while",
])
words(kind = "type", list = [
    "bool", "char", "double", "float", "int", "int16_t", "int32_t", "int64_t",
    "int8_t", "intptr_t", "long", "ptrdiff_t", "short", "signed", "size_t",
    "ssize_t", "uint16_t", "uint32_t", "uint64_t", "uint8_t", "uintptr_t",
    "unsigned", "void", "wchar_t",
])
words(kind = "constant", list = [
    "NULL", "false", "nullptr", "true",
])

token(kind = "comment", match = r"//.*")
region(kind = "comment", begin = r"/\*", end = r"\*/")

region(
    name = "string",
    kind = "string",
    begin = r"(u8|[uUL])?\"",
    end = r"\"",
    ends_at_line = True,
    inside = {
        r"\\([0-7]{1,3}|x[0-9a-fA-F]+|u[0-9a-fA-F]{4}|U[0-9a-fA-F]{8}|.)": "escape",
        # `%5.2f` and its friends.
        r"%[-+ #0]*[0-9*]*(\.[0-9*]+)?(hh|h|ll|l|j|z|t|L)?[diouxXeEfFgGaAcspn]": "property",
    },
)
token(name = "char", kind = "string", match = r"(u8|[uUL])?'(\\.[^']*|[^'\\]+)'")

region(
    name = "include",
    kind = "preproc",
    begin = r"^\s*#\s*(include|import)",
    ends_at_line = True,
    inside = {r"<[^>]*>|\"[^\"]*\"": "string", r"//.*": "comment"},
    contains = ["comment"],
)
token(name = "directive", kind = "preproc", match = r"^\s*#\s*\w*")

token(kind = "number", match = r"\.?\d(\w|\.|'\w|[eEpP][+-])*")
region(
    name = "raw string",
    kind = "string",
    begin = r"(u8|[uUL])?R\"(?<d>[^()\\ ]{0,16})\(",
    end = r"\){{d}}\"",
)
token(kind = "type", match = r"[A-Z]\w*", followed_by = r" *\(")
token(kind = "type", match = r"[a-z]\w*_t")
token(kind = "function", match = r"[a-zA-Z_]\w*", followed_by = r" *\(")
token(kind = "constant", match = r"[A-Z][A-Z0-9_]+")
token(kind = "type", match = r"[A-Z]\w*")

# ---- What gets a name

define(kind = "macro", match = "#define <name>", body = False)
define(kind = "macro", match = "# define <name>", body = False)
define(kind = "namespace", match = "namespace <name> {")
define(kind = "struct", match = "(class|struct|union) <name> final? ({|:)")
define(kind = "enum", match = "enum (class|struct)? <name> ({|:)")
define(kind = "type", match = "typedef <any> <name> ;", body = False)
define(kind = "type", match = "(using|concept) <name> =", body = False)
# With a list of what to start with, a `const` behind it, or a type after an arrow.
define(kind = "function", match = "<name> <group> const? noexcept? (override|final)? {")
define(kind = "function", match = "<name> <group> noexcept? : <name> ({|()")
define(kind = "function", match = "<name> <group> const? noexcept? - > <type> {")
define(kind = "declaration", match = "<type> (*|&)? <name> <group> const? noexcept? override? ;")
define(kind = "variable", match = "^ static? constexpr? const? <type> (*|&)? <name> (=|;|,|[|{)")
define(kind = "variable", match = "^ const? auto (*|&)? <name> =")
define(kind = "variable", match = "( const? <type> (*|&)? <name> (=|:)")
define(kind = "variable", match = "( const? auto (*|&)? <name> (=|:)")
define(kind = "variable", match = "<type> <group>? const? (*|&)? (*|&)? <name> (=|[|,|))", head_of = "function")
define(kind = "variable", match = "> (*|&)? <name> (=|,|))", head_of = "function")
define(kind = "field", match = "<name> (;|=|[)", body_of = "struct")
define(kind = "constant", match = "<name>", body_of = "enum")

# ---- What comes from elsewhere

# `<x.h>` can be the system's, so only `"x.h"` has to be somewhere here.
link(
    match = "(#include|#import) <string>",
    to = ["{{dir}}/{{string}}", "{{headers}}/{{string}}"],
    must = "\"",
)

# How Python looks, and how it gives things names. See docs/syntax.md.

syntax(version = 1, name = "Python", line_comment = "#", blocks = "indent")

# ---- What it looks like

words(kind = "keyword", list = [
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def",
    "del", "elif", "else", "except", "finally", "for", "from", "global", "if",
    "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise",
    "return", "try", "while", "with", "yield",
])
words(kind = "type", list = [
    "bool", "bytes", "dict", "float", "int", "list", "set", "str", "tuple",
])
words(kind = "constant", list = ["False", "None", "True"])

token(kind = "comment", match = r"#.*")

ESCAPES = {r"\\(x[0-9a-fA-F]{2}|u[0-9a-fA-F]{4}|N\{[^}]*\}|.)": "escape"}

region(kind = "string", begin = r"[bBuU]?\"\"\"", end = r"\"\"\"", inside = ESCAPES)
region(kind = "string", begin = r"[bBuU]?'''", end = r"'''", inside = ESCAPES)
region(kind = "string", begin = r"[bBuU]?\"", end = r"\"", ends_at_line = True, inside = ESCAPES)
region(kind = "string", begin = r"[bBuU]?'", end = r"'", ends_at_line = True, inside = ESCAPES)

# In a raw string a backslash means nothing, but `\"` still does not end it.
RAW = {r"\\.": "string"}

region(kind = "string", begin = r"([rR][bB]?|[bB][rR])\"\"\"", end = r"\"\"\"", inside = RAW)
region(kind = "string", begin = r"([rR][bB]?|[bB][rR])'''", end = r"'''", inside = RAW)
region(
    kind = "string",
    begin = r"([rR][bB]?|[bB][rR])\"",
    end = r"\"",
    ends_at_line = True,
    inside = RAW,
)
region(
    kind = "string",
    begin = r"([rR][bB]?|[bB][rR])'",
    end = r"'",
    ends_at_line = True,
    inside = RAW,
)

# In `f"{name}"`, what is in the braces is code.
FORMAT = {
    r"\\(x[0-9a-fA-F]{2}|u[0-9a-fA-F]{4}|N\{[^}]*\}|.)": "escape",
    r"\{\{|\}\}": "string",
}

region(
    name = "value",
    kind = "property",
    begin = r"\{",
    end = r"(![rsa])?(:[^{}\"']*)?\}",
    code = True,
    only_inside = True,
)
region(
    kind = "string",
    begin = r"([rR]?[fF]|[fF][rR])\"\"\"",
    end = r"\"\"\"",
    inside = FORMAT,
    contains = ["value"],
)
region(
    kind = "string",
    begin = r"([rR]?[fF]|[fF][rR])'''",
    end = r"'''",
    inside = FORMAT,
    contains = ["value"],
)
region(
    kind = "string",
    begin = r"([rR]?[fF]|[fF][rR])\"",
    end = r"\"",
    ends_at_line = True,
    inside = FORMAT,
    contains = ["value"],
)
region(
    kind = "string",
    begin = r"([rR]?[fF]|[fF][rR])'",
    end = r"'",
    ends_at_line = True,
    inside = FORMAT,
    contains = ["value"],
)

token(name = "decorator", kind = "preproc", match = r"^\s*@[\w.]+")
token(kind = "number", match = r"\.?\d(\w|\.\d|[eE][+-])*\.?")
token(kind = "type", match = r"[A-Z]\w*", followed_by = r" *\(")
token(kind = "function", match = r"[a-zA-Z_]\w*", followed_by = r" *\(")
token(kind = "constant", match = r"[A-Z][A-Z0-9_]+")
token(kind = "type", match = r"[A-Z]\w*")

# ---- What gets a name

define(kind = "function", match = "async? def <name>")
define(kind = "class", match = "class <name>")
define(kind = "variable", match = "^ <name> =")
define(kind = "variable", match = "^ <name> : <any> =")
define(kind = "variable", match = "for <name> in")
define(kind = "variable", match = "(with|except) <any> as <name>")
define(kind = "field", match = "^ self . <name> =")
define(kind = "variable", match = "((|,) *? *? <name>", head_of = "function")

# ---- What comes from elsewhere

PLACES = [
    "{{dir}}/{{path}}.py",
    "{{dir}}/{{path}}/__init__.py",
    "{{root}}/{{path}}.py",
    "{{root}}/{{path}}/__init__.py",
]

link(match = "import <path>", to = PLACES)
link(match = "from <path> import", to = PLACES)
link(match = "from . <path> import", to = PLACES)

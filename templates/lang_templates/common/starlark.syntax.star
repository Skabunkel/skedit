# How BUCK, BUILD and .bzl files look, and how they give things names.
# See docs/syntax.md.

syntax(version = 1, name = "Starlark", line_comment = "#", blocks = "indent")

words(kind = "keyword", list = [
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def",
    "del", "elif", "else", "except", "finally", "for", "from", "global", "if",
    "import", "in", "is", "lambda", "load", "nonlocal", "not", "or", "pass",
    "raise", "return", "try", "while", "with", "yield",
])
words(kind = "constant", list = ["False", "None", "True"])

token(kind = "comment", match = r"#.*")

ESCAPES = {r"\\.": "escape"}

region(kind = "string", begin = r"[rb]?\"\"\"", end = r"\"\"\"", inside = ESCAPES)
region(kind = "string", begin = r"[rb]?\"", end = r"\"", ends_at_line = True, inside = ESCAPES)
region(kind = "string", begin = r"[rb]?'", end = r"'", ends_at_line = True, inside = ESCAPES)

token(kind = "number", match = r"\d\w*(\.\d+)?")
token(kind = "function", match = r"[a-zA-Z_]\w*", followed_by = r" *\(")
token(kind = "constant", match = r"[A-Z][A-Z0-9_]+")

define(kind = "function", match = "def <name>")
define(kind = "variable", match = "^ <name> =")
define(kind = "variable", match = "for <name> in")
define(kind = "variable", match = "((|,) *? *? <name>", head_of = "function")

# ---- What comes from elsewhere

link(match = "load ( <string>", to = ["label:{{string}}"])

# How shell scripts look, and how they give things names. See docs/syntax.md.

syntax(
    version = 1,
    name = "Shell",
    line_comment = "#",
    # `apt-get` is one word.
    identifier = r"[a-zA-Z_](\w|[.-]\w)*",
)

words(kind = "keyword", list = [
    "case", "do", "done", "elif", "else", "esac", "export", "fi", "for",
    "function", "if", "in", "local", "readonly", "return", "set", "then", "until",
    "while",
])

token(kind = "comment", match = r"#.*")
token(name = "variable", kind = "constant", match = r"\$(\w+|[@#?*!$-])")
token(name = "variable", kind = "constant", match = r"\$\{[^}\"$`]*\}")
token(name = "escape", kind = "text", match = r"\\.")

# `$(…)` is code again, also in a string.
region(name = "command", kind = "punct", begin = r"\$\(", end = r"\)", code = True)
region(kind = "string", begin = r"'", end = r"'")
region(
    kind = "string",
    begin = r"\"",
    end = r"\"",
    inside = {
        r"\\.": "escape",
        r"\$(\w+|[@#?*!$-])": "constant",
        r"\$\{[^}\"$`]*\}": "constant",
    },
    contains = ["command"],
)
# Everything up to a line with only that word on it.
region(
    name = "heredoc",
    kind = "string",
    begin = r"<<-?\s*['\"]?(?<tag>[A-Z_][A-Z0-9_]*|eof|end)['\"]?",
    end = r"^\s*{{tag}}$",
    next_line = True,
    inside = {r"\$(\w+|\{[^}]*\})": "constant"},
)

token(kind = "number", match = r"\d+")
token(kind = "function", match = r"[a-zA-Z_](\w|[.-]\w)*", followed_by = r" *\( *\)")

define(kind = "function", match = "<name> ( )")
define(kind = "function", match = "function <name>")
define(kind = "variable", match = "^ (export|readonly|local)? <name> =")

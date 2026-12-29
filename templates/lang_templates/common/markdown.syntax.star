# How Markdown looks. See docs/syntax.md.

syntax(version = 1, name = "Markdown", identifier = r"\w+")

token(kind = "heading", match = r"^\s{0,3}#{1,6}( .*)?$")
token(kind = "heading", match = r"^(=+|-{3,})\s*$")
token(name = "quote", kind = "comment", match = r"^\s*>.*")
token(name = "list", kind = "keyword", match = r"^\s*([-*+]|\d+[.)]) ")
region(kind = "comment", begin = r"<!--", end = r"-->")

# What is between the fences is in the language it says there.
region(
    name = "fence",
    kind = "code",
    begin = r"^\s*(?<fence>`{3,}|~{3,})\s*(?<lang>[\w+#-]*)[^`]*$",
    end = r"^\s*{{fence}}[`~]*\s*$",
    language = "{{lang}}",
)
token(kind = "code", match = r"`[^`]+`")
token(kind = "code", match = r"``([^`]|`[^`])+``")

token(kind = "strong", match = r"\*\*[^*\s]([^*]*[^*\s])?\*\*|__[^_\s]([^_]*[^_\s])?__")
token(kind = "emphasis", match = r"\*[^*\s]([^*]*[^*\s])?\*|_[^_\s]([^_]*[^_\s])?_")
token(kind = "link", match = r"!?\[[^\]]*\](\([^)]*\)|\[[^\]]*\])")
token(kind = "link", match = r"<?https?://[^\s)>\]]+>?")
token(name = "escape", kind = "text", match = r"\\.")

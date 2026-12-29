@decorated.by(1)
# <- preproc
def greet(name: str = 'x') -> None:
# <- keyword
#   ^^^^^ function
#               ^^^ type
#                             ^^^^ constant
    d = {"a": 1}; r = r"\d"; print(f"hi {name!r:>5} {{no}} {d['a']}")
#       ^ punct
#                     ^^^^^ string
#                                  ^^^^^ string
#                                       ^ property
#                                        ^^^^ text
#                                                   ^^^^^^ string
#                                                             ^^^ string
    """long
#    ^^^^ string
    still""" + B
#   ^^^^^ string

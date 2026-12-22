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
cargo install --path crates/skedit    # the editor: skedit
cargo install --path crates/cli       # the command line: ske
```

You need [Buck2](https://buck2.build/docs/getting_started/install/) to build things. For completion and errors, also
`clangd` for C and C++ and `rust-analyzer` for Rust.

```bash
ske new hello -t cpp:binary                          # a workspace with a program in apps/hello
cd hello
ske project new libs/greet -t cpp:library
ske dep add hello greet                              # hello can now use greet
ske file add libs/greet/src/wave.cpp                 # made, and added to the build file
ske run hello
skedit .                                             # the same, with a mouse
```

In the editor, right-click things. Build files are out of sight in the project view, but "Edit build file" is right there.
`Ctrl+Shift+P` finds every command.

- [Templates](docs/templates.md): teach it another language, share it with others
- [How it fits together](docs/inside.md)

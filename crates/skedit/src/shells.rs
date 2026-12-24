//! Getting shells to say where prompts and commands begin and end.
//!
//! fish does it by itself. For the others we slip in a few lines, next to
//! whatever people have in their own files, and without touching those.

use skedit_core::dirs;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const BASH: &str = r#"# Written by skedit, for shells it starts. Yours comes first.
[ -r ~/.bashrc ] && . ~/.bashrc

_skedit_print_command() {
    local LC_ALL=C text out= c i
    text=$(HISTTIMEFORMAT= builtin history 1)
    if [[ $text =~ ^\ *([0-9]+)\*?\ +(.*)$ && ${BASH_REMATCH[1]} != "$_skedit_last" ]]; then
        text=${BASH_REMATCH[2]}
        for ((i = 0; i < ${#text} && i < 4000; i++)); do
            c=${text:i:1}
            case $c in
                [a-zA-Z0-9/_.~-]) out+=$c ;;
                *) printf -v c '%%%02X' "'$c"; out+=${c/#%FFFFFFFFFFFFFF/%} ;;
            esac
        done
    fi
    printf '\e]133;C;cmdline_url=%s\a' "$out"
}
_skedit_prompt() {
    local code=$?
    [ -n "$_skedit_ran" ] && printf '\e]133;D;%s\a' "$code"
    _skedit_ran=
    [[ $(HISTTIMEFORMAT= builtin history 1) =~ ^\ *([0-9]+) ]] && _skedit_last=${BASH_REMATCH[1]}
    printf '\e]7;file://%s%s\a\e]133;A\a' "$HOSTNAME" "${PWD//%/%25}"
    return $code
}
_skedit_input() {
    [[ $PS1 == *'133;B'* ]] || PS1+='\[\e]133;B\a\]'
}
PROMPT_COMMAND="_skedit_prompt${PROMPT_COMMAND:+;$PROMPT_COMMAND};_skedit_input"
PS0='${PWD:$((_skedit_ran=1)):0}${PWD:${#PWD}}$(_skedit_print_command)'"$PS0"
"#;

const ZSH: &str = r#"# Written by skedit, for shells it starts. Yours comes first.
if [[ -n "$SKEDIT_ZDOTDIR" ]]; then
    export ZDOTDIR="$SKEDIT_ZDOTDIR"
    unset SKEDIT_ZDOTDIR
else
    unset ZDOTDIR
fi
[[ -r "${ZDOTDIR:-$HOME}/.zshenv" ]] && source "${ZDOTDIR:-$HOME}/.zshenv"

if [[ -o interactive ]]; then
    _skedit_prompt() {
        local code=$?
        [[ -n "$_skedit_ran" ]] && print -n "\e]133;D;$code\a"
        _skedit_ran=
        print -rn $'\e]7;file://'"$HOST${PWD//\%/%25}"$'\a\e]133;A\a'
        [[ "$PS1" == *'133;B'* ]] || PS1+=$'%{\e]133;B\a%}'
    }
    _skedit_command() {
        emulate -L zsh
        setopt no_multibyte
        local text="$1" out= c i
        for ((i = 1; i <= $#text && i < 4000; i++)); do
            c="$text[i]"
            case "$c" in
                [a-zA-Z0-9/_.~-]) out+="$c" ;;
                *) printf -v c '%%%02X' $((#c)); out+="$c" ;;
            esac
        done
        _skedit_ran=1
        print -rn $'\e]133;C;cmdline_url='"$out"$'\a'
    }
    autoload -Uz add-zsh-hook
    add-zsh-hook precmd _skedit_prompt
    add-zsh-hook preexec _skedit_command
fi
"#;

const POWERSHELL: &str = r#"# Written by skedit, for shells it starts. Your profile comes first.
$global:__skeditPrompt = $function:prompt
$global:__skeditRan = $false
function global:prompt {
    $ok = $?
    # What is not set yet is an error in a strict profile. When this function fails,
    # PowerShell shows `PS>` and we never hear that a command is done.
    Set-StrictMode -Off
    $code = $global:LASTEXITCODE
    $e = [char]27
    $a = [char]7
    $out = ''
    if ($global:__skeditRan) {
        $c = if ($ok) { 0 } elseif ($code) { $code } else { 1 }
        $out += "$e]133;D;$c$a"
        $global:__skeditRan = $false
    }
    if ($PWD.Provider.Name -eq 'FileSystem') {
        # Not every path can be one: `\\?\C:\` cannot.
        $uri = $PWD.ProviderPath -as [uri]
        if ($uri -and $uri.IsAbsoluteUri) { $out += "$e]7;$($uri.AbsoluteUri)$a" }
    }
    $text = try { "$(& $global:__skeditPrompt)" } catch { 'PS>' }
    $out += "$e]133;A$a$text$e]133;B$a"
    $global:LASTEXITCODE = $code
    $out
}
if (Get-Command PSConsoleHostReadLine -ErrorAction SilentlyContinue) {
    $global:__skeditRead = $function:PSConsoleHostReadLine
    function global:PSConsoleHostReadLine {
        $line = & $global:__skeditRead
        if ($line -and $line.Trim()) {
            $global:__skeditRan = $true
            $text = [uri]::EscapeDataString($line)
            [Console]::Write("$([char]27)]133;C;cmdline_url=$text$([char]7)")
        }
        $line
    }
}
"#;

fn on_path(program: &str) -> bool {
    let dirs = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&dirs).any(|d| d.join(program).is_file())
}

/// The shell people get when they did not say.
fn usual() -> Vec<String> {
    if cfg!(windows) {
        let newer = on_path("pwsh.exe");
        return vec![if newer { "pwsh.exe" } else { "powershell.exe" }.into()];
    }
    let shell = env::var("SHELL").ok().filter(|s| Path::new(s).is_file());
    let shell = shell.unwrap_or_else(|| "/bin/sh".into());
    // On a Mac, programs that are not started from a shell have next to no PATH.
    // A login shell finds it.
    let login = cfg!(target_os = "macos");
    std::iter::once(shell).chain(login.then(|| "-l".into())).collect()
}

/// A shell's name without folder and extension: `bash`.
pub fn name(program: &str) -> &str {
    let file = program.rsplit(['/', '\\']).next().unwrap_or(program);
    file.strip_suffix(".exe").unwrap_or(file)
}

fn place(file: &str, text: &str) -> Option<PathBuf> {
    let path = dirs::generated().join("shells").join(file);
    if fs::read_to_string(&path).is_ok_and(|t| t == text) {
        return Some(path);
    }
    fs::create_dir_all(path.parent()?).ok()?;
    fs::write(&path, text).ok()?;
    Some(path)
}

/// The command for a shell that says what it is doing, and the environment it
/// needs. An empty `shell` is the usual one.
pub fn with_marks(shell: &[String]) -> (Vec<String>, Vec<(String, String)>) {
    let ours = if shell.is_empty() { usual() } else { shell.to_vec() };
    let (program, args) = (ours[0].clone(), &ours[1..]);
    // With arguments of their own, people know better than we do.
    let custom = !shell.is_empty() && !args.is_empty();
    let text = |p: PathBuf| p.to_string_lossy().into_owned();
    match name(&program) {
        "bash" if !custom => match place("bashrc", BASH) {
            Some(p) => (vec![program, "--rcfile".into(), text(p)], vec![]),
            None => (ours, vec![]),
        },
        "zsh" => match place("zsh/.zshenv", ZSH) {
            Some(p) => {
                let dir = p.parent().map(Path::to_path_buf).unwrap_or_default();
                let mut env = vec![("ZDOTDIR".to_string(), text(dir))];
                env.extend(env::var("ZDOTDIR").ok().map(|d| ("SKEDIT_ZDOTDIR".to_string(), d)));
                (ours, env)
            }
            None => (ours, vec![]),
        },
        "pwsh" | "powershell" if !custom => match place("prompt.ps1", POWERSHELL) {
            Some(p) => {
                // Reading it ourselves works where running script files is not allowed.
                let path = text(p).replace('\'', "''");
                let load = format!("Invoke-Expression (Get-Content -Raw -LiteralPath '{path}')");
                let args = ["-NoLogo", "-NoExit", "-Command", &load].map(String::from);
                (std::iter::once(program).chain(args).collect(), vec![])
            }
            None => (ours, vec![]),
        },
        _ => (ours, vec![]),
    }
}

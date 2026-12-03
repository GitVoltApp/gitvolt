//! The custom editor command (the settings' "Custom" editor): its template split into words
//! (`tokenize_template`), its placeholders filled in per open, and the templates refused because a
//! shell would read a placeholder as code.

use super::{ArgStyle, DetectEnv, Opener, OpenerKind, resolve_program};
use crate::error::{GbError, GbErrorKind};
use std::path::PathBuf;

/// Splits a custom editor command template into words: whitespace-separated, with `'…'`, `"…"`
/// and backslash escapes (a permissive shell-like quoting — this is the user's own command line,
/// not a desktop entry's `%`-code `Exec` syntax). Each word keeps its `{file}`/`{line}`/`{repo}`
/// placeholders literally; `Opener::command` substitutes them per open, never through a shell.
/// On Windows a backslash is the path separator, so it's always literal there.
pub(super) fn tokenize_template(template: &str) -> Result<Vec<String>, GbError> {
    let escapes = !cfg!(windows);
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut chars = template.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' | '"' => {
                in_word = true;
                let mut closed = false;
                while let Some(d) = chars.next() {
                    if d == c {
                        closed = true;
                        break;
                    }
                    if escapes && d == '\\' && c == '"' {
                        if let Some(e) = chars.next() {
                            cur.push(e);
                        }
                    } else {
                        cur.push(d);
                    }
                }
                if !closed {
                    return Err(GbError::new(GbErrorKind::InvalidInput, "unterminated quote in the editor command"));
                }
            }
            '\\' if escapes => {
                in_word = true;
                if let Some(e) = chars.next() {
                    cur.push(e);
                }
            }
            c if c.is_whitespace() => {
                if in_word {
                    out.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        out.push(cur);
    }
    Ok(out)
}

/// Substitutes `{file}`, `{line}` and `{repo}` in `word` in one left-to-right pass:
/// each placeholder is replaced as it's found in the *original* word, and the cursor
/// moves past the inserted text without ever re-scanning it. Chained `.replace()` calls don't have
/// this property — replacing `{file}` first, then `{repo}`, would re-scan the just-inserted file
/// text and (wrongly) substitute a `{repo}` that happened to appear inside the file's own name.
pub(super) fn substitute_template_word(word: &str, file: &str, line: &str, repo: &str) -> String {
    let mut out = String::with_capacity(word.len());
    let mut rest = word;
    'outer: while !rest.is_empty() {
        for (placeholder, value) in [("{file}", file), ("{line}", line), ("{repo}", repo)] {
            if let Some(after) = rest.strip_prefix(placeholder) {
                out.push_str(value);
                rest = after;
                continue 'outer;
            }
        }
        let mut chars = rest.chars();
        out.push(chars.next().expect("rest is non-empty"));
        rest = chars.as_str();
    }
    out
}

/// Builds the custom editor opener (the settings' "Custom" editor choice) for one repository.
/// `template`'s first word is the program (resolved exactly as a detected editor's `TryExec` is:
/// an absolute, executable path, or a bare name on `env`'s `PATH`); the rest keeps its
/// placeholders for `Opener::command` to fill in per open. `repo` is baked in now because
/// `ArgStyle::Template` carries it (see its docs).
pub fn template_opener(
    id: impl Into<String>,
    name: impl Into<String>,
    template: &str,
    repo: impl Into<PathBuf>,
    env: &DetectEnv,
) -> Result<Opener, GbError> {
    let mut words = tokenize_template(template)?;
    if words.is_empty() {
        return Err(GbError::new(GbErrorKind::InvalidInput, "empty editor command"));
    }
    let program_word = words.remove(0);
    if COMMAND_LINE_PROGRAMS.contains(&program_base(&program_word).as_str())
        && words.iter().any(|w| TEMPLATE_PLACEHOLDERS.iter().any(|p| w.contains(p)))
    {
        return Err(GbError::new(
            GbErrorKind::InvalidInput,
            "cmd and Windows PowerShell read their arguments as a command, so they can't take {file}, {line} or {repo}",
        ));
    }
    if is_shell_program(&program_word) && shell_c_script_has_placeholder(&words) {
        return Err(GbError::new(
            GbErrorKind::InvalidInput,
            "a shell or interpreter's code argument can't contain {file}, {line} or {repo}: pass them as separate arguments after the code instead",
        ));
    }
    let program = resolve_program(env, &program_word)
        .ok_or_else(|| GbError::new(GbErrorKind::NotFound, format!("editor command not found: {program_word}")))?;
    Ok(Opener::new(id, name, OpenerKind::Editor, program, ArgStyle::Template { words, repo: repo.into() }))
}

/// Programs that run a code argument (`sh -c <script>`, `python -c`, `perl -e`, `node --eval`…).
/// `env` is included since `env [VAR=…] sh -c …` is a common way to invoke one indirectly; the
/// check below finds the code flag whichever of these named it.
const SHELL_PROGRAMS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "fish",
    "ksh",
    "mksh",
    "csh",
    "tcsh",
    "ash",
    "busybox",
    "env",
    "perl",
    "ruby",
    "node",
    "nodejs",
    "php",
    "lua",
    "tclsh",
    "pwsh",
    "osascript",
];

/// Windows: programs that join their remaining arguments into one command line and run it
/// (`cmd /c`, Windows PowerShell's default `-Command`), so every argument is code. Never Unix.
#[cfg(windows)]
const COMMAND_LINE_PROGRAMS: &[&str] = &["cmd", "powershell"];
#[cfg(not(windows))]
const COMMAND_LINE_PROGRAMS: &[&str] = &[];

/// `word`'s program name: its file name, and on Windows lowercased, without a runnable
/// extension (`C:\Tools\Bash.EXE` is `bash`).
fn program_base(word: &str) -> String {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    if !cfg!(windows) {
        return base.to_string();
    }
    let lower = base.to_ascii_lowercase();
    [".exe", ".com", ".cmd", ".bat"]
        .iter()
        .find_map(|e| lower.strip_suffix(e))
        .map_or_else(|| lower.clone(), str::to_string)
}

fn is_shell_program(word: &str) -> bool {
    let base = program_base(word);
    SHELL_PROGRAMS.contains(&base.as_str()) || base.starts_with("python")
}

const TEMPLATE_PLACEHOLDERS: [&str; 3] = ["{file}", "{line}", "{repo}"];

/// An option word that makes the next argument (or its own attached value) code: a short
/// cluster holding `c`/`e`/`E`/`r` (`-c`, `-lc`, `-ec`, `-e`, `-r` for php) or a long form
/// (`--command`, `--eval`, `--exec`, `--execute`, with or without `=value`).
fn is_code_flag(word: &str) -> bool {
    // Windows: PowerShell's flags are case-insensitive (`-Command`).
    let lower;
    let word = if cfg!(windows) {
        lower = word.to_ascii_lowercase();
        lower.as_str()
    } else {
        word
    };
    if let Some(long) = word.strip_prefix("--") {
        let name = long.split('=').next().unwrap_or(long);
        return matches!(name, "command" | "eval" | "exec" | "execute");
    }
    match word.strip_prefix('-') {
        Some(short) if !short.is_empty() => {
            let letters: String = short.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
            letters.chars().any(|c| matches!(c, 'c' | 'e' | 'E' | 'r'))
        }
        _ => false,
    }
}

/// The desktop entries' rule, adapted to the custom template, for a program that runs code
/// (`SHELL_PROGRAMS`): a placeholder is safe only as its own whole word that isn't code. It's
/// refused when it's embedded in a larger word (`"vim {file}"`, `-c{file}`, `--eval={file}`), or
/// when it's the word right after a code flag (`-c {file}`, `-lc {file}`, `--command {file}`),
/// since either way a crafted file name or repository path could run arbitrary commands.
/// `sh -c 'ed "$1"' sh {file}` stays allowed: the path is a positional argument, not code.
fn shell_c_script_has_placeholder(words: &[String]) -> bool {
    let has = |w: &str| TEMPLATE_PLACEHOLDERS.iter().any(|p| w.contains(p));
    let whole = |w: &str| TEMPLATE_PLACEHOLDERS.contains(&w);
    words.iter().any(|w| has(w) && !whole(w)) || words.windows(2).any(|w| is_code_flag(&w[0]) && has(&w[1]))
}

//! Whether the git GitVolt starts and gix in this process read the same configuration: git gets the login shell's
//! environment, this process has its own.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

/// `GIT_*` variables that change nothing of what git reads a file, an attribute or an object as.
const HARMLESS: [&str; 20] = [
    "GIT_ASKPASS",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DEFAULT_HASH",
    "GIT_DEFAULT_REF_FORMAT",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_EDITOR",
    "GIT_INSTALL_ROOT",
    "GIT_MERGE_AUTOEDIT",
    "GIT_NO_LAZY_FETCH",
    "GIT_OPTIONAL_LOCKS",
    "GIT_PAGER",
    "GIT_PROTOCOL",
    "GIT_SEQUENCE_EDITOR",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_SSH_VARIANT",
    "GIT_SSL_CAINFO",
    "GIT_SSL_NO_VERIFY",
    "GIT_TEMPLATE_DIR",
    "GIT_TERMINAL_PROMPT",
];
/// And those of them that come in several.
const HARMLESS_FAMILIES: [&str; 7] =
    ["GIT_AUTHOR_", "GIT_COMMITTER_", "GIT_CURL_", "GIT_HTTP_", "GIT_LFS_", "GIT_PS1_", "GIT_TRACE"];

fn same_name(a: &OsStr, b: &OsStr) -> bool {
    if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b }
}

/// `cmd` is a git as it would start; `cleared`: its environment was cleared first (`Command` can't tell).
pub(super) fn reads_alike(cmd: &Command, cleared: bool) -> bool {
    let set: Vec<(&OsStr, Option<&OsStr>)> = cmd.get_envs().collect();
    let theirs = |name: &OsStr| -> Option<OsString> {
        match set.iter().find(|(k, _)| same_name(k, name)) {
            Some((_, v)) => v.map(OsStr::to_owned),
            None if cleared => None,
            None => std::env::var_os(name),
        }
    };
    let same = |name: &str| theirs(name.as_ref()) == std::env::var_os(name);
    // What git is told by its environment: known not to matter, or known to gix too.
    let inherited: Vec<OsString> = std::env::vars_os().map(|(k, _)| k).collect();
    let names = set.iter().map(|(k, _)| *k).chain(inherited.iter().map(OsString::as_os_str));
    for name in names {
        let Some(n) = name.to_str().map(str::to_ascii_uppercase) else { continue };
        if !n.starts_with("GIT_")
            || HARMLESS.contains(&n.as_str())
            || HARMLESS_FAMILIES.iter().any(|f| n.starts_with(f))
        {
            continue;
        }
        let config = ["GIT_CONFIG_GLOBAL", "GIT_CONFIG_SYSTEM", "GIT_CONFIG_NOSYSTEM", "GIT_CONFIG_COUNT"];
        let config = config.contains(&n.as_str())
            || ["GIT_CONFIG_KEY_", "GIT_CONFIG_VALUE_"].iter().any(|family| n.starts_with(family));
        // Any other (`GIT_DIR`, `GIT_OBJECT_DIRECTORY`, `GIT_ATTR_SOURCE`, one git gets one day) counts only if git
        // gets it: what gix makes of it isn't known.
        if if config { !same(&n) } else { theirs(name).is_some() } {
            return false;
        }
    }
    let homes: &[&str] = if cfg!(windows) {
        &["HOME", "XDG_CONFIG_HOME", "USERPROFILE", "HOMEDRIVE", "HOMEPATH", "PROGRAMDATA", "TZ"]
    } else {
        &["HOME", "XDG_CONFIG_HOME", "TZ"]
    };
    homes.iter().all(|n| same(n)) && one_home() && (same("PATH") || same_git(&theirs))
}

/// Windows: without a `HOME`, git takes `%HOMEDRIVE%%HOMEPATH%` first (a network drive, at some companies), gix the
/// user's profile.
fn one_home() -> bool {
    if !cfg!(windows) || std::env::var_os("HOME").is_some() {
        return true;
    }
    let (Some(mut home), Some(path)) = (std::env::var_os("HOMEDRIVE"), std::env::var_os("HOMEPATH")) else {
        return true;
    };
    home.push(path);
    std::env::var_os("USERPROFILE").is_some_and(|p| p.eq_ignore_ascii_case(&home)) || !Path::new(&home).is_dir()
}

/// Another `PATH` finds the same git, whose installation has the system's configuration and attributes.
fn same_git(theirs: &dyn Fn(&OsStr) -> Option<OsString>) -> bool {
    let git = |path: Option<OsString>| -> Option<PathBuf> {
        let name = if cfg!(windows) { "git.exe" } else { "git" };
        let found = std::env::split_paths(&path?).map(|d| d.join(name)).find(|p| p.is_file())?;
        std::fs::canonicalize(found).ok()
    };
    let theirs = git(theirs("PATH".as_ref()));
    theirs.is_some() && theirs == git(std::env::var_os("PATH"))
}

/// The profile's own gitconfig, which gix isn't given, has nothing that changes how a file or an object is read or
/// written: its name, its keys, its remotes.
pub(super) fn says_who_only(profile: &Path) -> bool {
    let Ok(file) = gix::config::File::from_path_no_includes(profile.to_path_buf(), gix::config::Source::Cli) else {
        return false;
    };
    let matters = ["attr", "core", "diff", "extensions", "filter", "i18n", "include", "includeif", "index", "status"];
    !file.sections().any(|s| matters.iter().any(|m| s.header().name().eq_ignore_ascii_case(m.as_bytes())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_environment_reads_something_else() {
        let git = |vars: &[(&str, Option<&str>)]| {
            let mut cmd = Command::new("git");
            for (k, v) in vars {
                match v {
                    Some(v) => cmd.env(k, v),
                    None => cmd.env_remove(k),
                };
            }
            reads_alike(&cmd, false)
        };
        assert!(git(&[]));
        assert!(git(&[("GIT_AUTHOR_DATE", Some("@1 +0000")), ("GIT_TRACE2_EVENT", Some("x")), ("EDITOR", Some("x"))]));
        // Set for every test (`isolated_git_env`), the same here and there.
        assert!(git(&[("GIT_CONFIG_NOSYSTEM", Some("1"))]));
        for other in [
            ("GIT_CONFIG_NOSYSTEM", Some("0")),
            ("GIT_CONFIG_GLOBAL", None),
            ("GIT_CONFIG_COUNT", Some("1")),
            ("GIT_CONFIG_PARAMETERS", Some("'core.autocrlf'='true'")),
            ("GIT_OBJECT_DIRECTORY", Some("elsewhere")),
            ("GIT_ATTR_SOURCE", Some("HEAD")),
            ("GIT_UNKNOWN_YET", Some("1")),
            ("HOME", Some("/nonexistent")),
            ("XDG_CONFIG_HOME", Some("/nonexistent")),
            ("PATH", Some("/nonexistent")),
        ] {
            assert!(!git(&[other]), "{other:?}");
        }
        let mut cleared = Command::new("git");
        cleared.env_clear();
        assert!(!reads_alike(&cleared, true), "no HOME, no config");
    }

    #[test]
    fn a_profile_that_only_says_who_is_no_difference() {
        let dir = tempfile::tempdir().unwrap();
        let profile = |text: &str| {
            let p = dir.path().join("profile");
            std::fs::write(&p, text).unwrap();
            says_who_only(&p)
        };
        assert!(profile("[user]\n\tname = Ada\n[gpg]\n\tformat = ssh\n"));
        assert!(!profile("[user]\n\tname = Ada\n[Core]\n\tautocrlf = true\n"));
        assert!(!profile("[includeIf \"gitdir:x\"]\n\tpath = y\n"));
        assert!(!profile("[diff]\n\talgorithm = patience\n"));
        assert!(!says_who_only(&dir.path().join("none")));
    }
}

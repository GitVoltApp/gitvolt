//! Git for Windows without its launcher.
//!
//! The `git.exe` on `PATH` (`<git>\cmd\git.exe`) is a small program that sets up an environment, starts
//! `<git>\mingw64\bin\git.exe` with it and waits: one more process, about 8 ms, for every command. GitVolt starts the
//! second one itself, with the environment the launcher makes (git-for-windows, `git-wrapper.c`): `MSYSTEM`,
//! `PLINK_PROTOCOL` unless set, and Git's own programs (`sh` for the hooks, `ssh`, the credential manager, git-lfs)
//! first in `PATH`, then the user's `~\bin`. git does the rest (`HOME`, `TERM`) either way.
//!
//! Any other layout, or another program named `git` (a scoop shim, a wrapper of the user's), starts as it is found,
//! and so does the launcher when git itself won't start (`GitCli::spawn`).

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Direct {
    pub program: PathBuf,
    pub envs: Vec<(OsString, OsString)>,
}

/// The builds of Git for Windows: the folder of git's own programs, and its `MSYSTEM`.
const BUILDS: [(&str, &str); 3] = [("mingw64", "MINGW64"), ("clangarm64", "CLANGARM64"), ("mingw32", "MINGW32")];

/// What to start in place of the launcher that `cmd`, a bare `git`, would find. `env_cleared`: whether `cmd`'s
/// environment was cleared (`Command` can't tell).
pub(super) fn skip(cmd: &Command, env_cleared: bool) -> Option<Direct> {
    let var = |name: &str| -> Option<OsString> {
        match cmd.get_envs().find(|(k, _)| k.eq_ignore_ascii_case(name)) {
            Some((_, v)) => v.map(OsStr::to_owned),
            None if env_cleared => None,
            None => std::env::var_os(name),
        }
    };
    let path = var("PATH")?;
    let found = std::env::split_paths(&path).map(|d| d.join("git.exe")).find(|p| p.is_file())?;
    let (root, dir, msystem) = behind(&found)?;
    let mut dirs = vec![dir.clone(), root.join("usr").join("bin")];
    let home = var("HOME").or_else(|| {
        let mut home = var("HOMEDRIVE")?;
        home.push(var("HOMEPATH")?);
        Path::new(&home).is_dir().then_some(home)
    });
    dirs.extend(home.or_else(|| var("USERPROFILE")).map(|h| Path::new(&h).join("bin")));
    // Kept as it is, quotes and empty entries too: only prefixed.
    let mut new = std::env::join_paths(dirs).ok()?;
    new.push(";");
    new.push(&path);
    let mut envs = vec![("PATH".into(), new), ("MSYSTEM".into(), msystem.into())];
    if var("PLINK_PROTOCOL").is_none() {
        envs.push(("PLINK_PROTOCOL".into(), "ssh".into()));
    }
    Some(Direct { program: dir.join("git.exe"), envs })
}

/// Git's folder, its programs' and its `MSYSTEM`, when `found` is Git for Windows's `cmd\git.exe`.
fn behind(found: &Path) -> Option<(PathBuf, PathBuf, &'static str)> {
    let cmd = found.parent()?;
    let root = cmd.file_name()?.eq_ignore_ascii_case("cmd").then(|| cmd.parent())??;
    BUILDS.iter().find_map(|(dir, msystem)| {
        let dir = root.join(dir).join("bin");
        dir.join("git.exe").is_file().then(|| (root.to_path_buf(), dir, *msystem))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder laid out as `files` say.
    fn laid_out(files: &[&str]) -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        for f in files {
            let f = t.path().join(f);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "").unwrap();
        }
        t
    }

    #[test]
    fn only_git_for_windows_has_a_launcher_to_skip() {
        let t = laid_out(&["Git/cmd/git.exe", "Git/mingw64/bin/git.exe", "shims/git.exe", "bare/cmd/git.exe"]);
        let at = |p: &str| behind(&t.path().join(p));
        let git = t.path().join("Git");
        assert_eq!(at("Git/cmd/git.exe"), Some((git.clone(), git.join("mingw64/bin"), "MINGW64")));
        assert_eq!(at("Git/mingw64/bin/git.exe"), None, "git itself");
        assert_eq!(at("shims/git.exe"), None, "another program");
        assert_eq!(at("bare/cmd/git.exe"), None, "no git behind it");
    }

    #[cfg(windows)]
    #[test]
    fn the_first_git_in_the_childs_path_counts() {
        let t = laid_out(&["Git/cmd/git.exe", "Git/mingw64/bin/git.exe", "shims/git.exe"]);
        let (git, shims) = (t.path().join("Git"), t.path().join("shims"));
        let with = |dirs: &[&Path]| {
            let path = std::env::join_paths(dirs).unwrap();
            let mut cmd = Command::new("git");
            cmd.env("Path", &path).env("HOME", r"C:\Users\ada").env("PLINK_PROTOCOL", "raw");
            (skip(&cmd, false), path)
        };
        assert_eq!(with(&[&shims, &git.join("cmd")]).0, None);
        let (direct, path) = with(&[&git.join("cmd"), &shims]);
        let direct = direct.unwrap();
        assert_eq!(direct.program, git.join("mingw64").join("bin").join("git.exe"));
        let ours = [git.join("mingw64").join("bin"), git.join("usr").join("bin"), r"C:\Users\ada\bin".into()];
        let want = format!("{};{}", std::env::join_paths(ours).unwrap().display(), path.display());
        assert_eq!(direct.envs, [("PATH".into(), want.into()), ("MSYSTEM".into(), OsString::from("MINGW64"))]);
        let mut cleared = Command::new("git");
        cleared.env_clear();
        assert_eq!(skip(&cleared, true), None, "no PATH");
    }

    /// Started either way, git gives what it starts (a hook, an alias, a credential helper) the same environment.
    #[cfg(windows)]
    #[test]
    fn what_git_starts_sees_the_launchers_environment() {
        // The tests' own PATH starts with git itself (`testing::isolate_this_process`).
        let path = std::env::var_os("PATH").unwrap();
        let dirs = std::env::split_paths(&path).filter(|d| !d.ends_with("mingw64/bin"));
        let path = std::env::join_paths(dirs).unwrap();
        let mut launcher = Command::new("git");
        launcher.env("PATH", &path);
        let Some(direct) = skip(&launcher, false) else {
            eprintln!("skipping: this machine's git isn't Git for Windows's launcher");
            return;
        };
        let mut itself = Command::new(&direct.program);
        itself.env("PATH", &path).envs(direct.envs);
        let root = direct.program.ancestors().nth(3).unwrap().to_path_buf();
        let seen = |cmd: &mut Command| -> Vec<String> {
            let out = cmd.args(["-c", "alias.seen=!env", "seen"]).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            // The launcher spells its folder through any link in it (scoop's `current`), git's as given.
            let real = |p: &Path| crate::platform::fs::to_git_path(crate::platform::fs::canonicalize(p).unwrap());
            let (given, real) = (crate::platform::fs::to_git_path(&root), real(&root));
            let msys = |p: &str| format!("/{}{}", p[..1].to_lowercase(), &p[2..]);
            let mut vars: Vec<String> = String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter(|l| !l.starts_with("_="))
                // Written `/tmp` or in full by which of the PC's MSYS programs came first, and with which TEMP: its
                // `/tmp` is that one's, for all of them while any runs.
                .filter(|l| !["TEMP=", "TMP=", "TMPDIR="].iter().any(|v| l.starts_with(v)))
                .map(|l| {
                    l.replace(&given, "<git>")
                        .replace(&real, "<git>")
                        .replace(&msys(&given), "")
                        .replace(&msys(&real), "")
                })
                .collect();
            vars.sort();
            vars
        };
        assert_eq!(seen(&mut itself), seen(&mut launcher));
    }
}

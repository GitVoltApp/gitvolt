//! Built fixtures, cached on disk: a test copies a repo instead of running the dozens of git
//! commands that build it (about 20 ms each on Windows).
//!
//! Each test is its own process (nextest), so the cache lives in the target dir,
//! `<target>/fixture-cache/<fixture>-<key>/`, found from the running binary (the folder with
//! cargo's `CACHEDIR.TAG`). Not `CARGO_TARGET_TMPDIR`: cargo sets it only for integration tests,
//! not for the unit tests or the harness's `fixture` command. `cargo clean` clears it.
//!
//! The key hashes the `testing` module's source (embedded at build time) and which git runs, so
//! a changed fixture or git never reuses a stale entry. The object format is in the entry's name; a
//! fixture taking parameters would have to put them there too. An entry is built once, under a file lock, into a temp folder that's
//! then renamed into place: concurrent tests wait on the lock, never on a half-built entry.
//!
//! `GITVOLT_FIXTURE_CACHE=0` builds every fixture fresh (to debug one).

use super::{BASE_TIME, TestRepo};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::Ordering;

/// What a fixture's result depends on besides git: this whole module.
const SOURCES: [&str; 6] = [
    include_str!("mod.rs"),
    include_str!("quick.rs"),
    include_str!("fixtures.rs"),
    include_str!("cache.rs"),
    include_str!("state.rs"),
    include_str!("write.rs"),
];

/// Larger files are copied as is: only git's small metadata files hold absolute paths.
const REWRITE_MAX: u64 = 1 << 20;

/// Makes `r` (just initialised, untouched) a copy of fixture `name`, building the cached entry
/// with `build` first when there's none. `false` when `r` should build it itself: the cache is
/// off or unavailable, `r` isn't fresh, or `r` is the cache's own build.
pub(super) fn restore(r: &TestRepo, name: &str, build: fn(&TestRepo)) -> bool {
    if r.building || !enabled() || !fresh(r) {
        return false;
    }
    let Some(dir) = cache_dir() else { return false };
    // The two object formats' copies are separate fixtures.
    let name = if r.hash() == gix::hash::Kind::Sha256 { format!("{name}-sha256") } else { name.to_string() };
    let entry = entry(&dir, &name, r.format, build);
    let state = std::fs::read_to_string(entry.join("state")).expect("read the fixture's cached state");
    let mut lines = state.lines();
    let (Some(built_root), Some(clock), Some(counter)) = (lines.next(), lines.next(), lines.next()) else {
        panic!("bad fixture cache state in {}", entry.display())
    };
    let to = std::path::absolute(&r.root).expect("absolute fixture root");
    // A linked worktree's links get git's real path: macOS's temp dir `/var/…` is `/private/var/…`.
    let links =
        rewrites(Path::new(built_root), &crate::platform::fs::canonicalize(&to).expect("canonical fixture root"));
    let rewrites = rewrites(Path::new(built_root), &to);
    std::fs::remove_dir_all(&r.path).expect("remove the fresh repo");
    let mut work_trees = Vec::new();
    copy_tree(&entry.join("root"), &r.root, &rewrites, &links, &mut work_trees).expect("copy the cached fixture");
    // The copy's files have new inodes and ctimes, which git would see as stat-dirty: refresh
    // each index once, as a fresh build's would be. Exit 1 only says some file really differs.
    for wt in &work_trees {
        if super::quick::refresh(wt).is_some() {
            continue;
        }
        let _ = r.try_git_in(wt, &["update-index", "-q", "--unmerged", "--ignore-missing", "--refresh"]);
    }
    r.clock.store(clock.parse().expect("cached clock"), Ordering::SeqCst);
    r.counter.store(counter.parse().expect("cached counter"), Ordering::SeqCst);
    true
}

/// `git init` of `path`, from a cached one (git's templates are left out: fourteen sample hooks nothing reads). `false`:
/// git must do it.
pub(super) fn init(path: &Path, bare: bool, format: Option<&'static str>) -> bool {
    if !enabled() || std::fs::read_dir(path).is_ok_and(|mut d| d.next().is_some()) {
        return false;
    }
    let Some(dir) = cache_dir() else { return false };
    let format = format.map(OsString::from).or_else(|| std::env::var_os("GIT_DEFAULT_HASH"));
    let format = format.as_deref().and_then(|f| f.to_str()).unwrap_or("default");
    let name = format!("{}-{format}", if bare { "init-bare" } else { "init" });
    let entry = ready(&dir, &name, |root| {
        std::fs::create_dir_all(root).expect("create the init root");
        let mut git = std::process::Command::new("git");
        git.current_dir(root).envs(super::isolated_git_env()).args(["init", "-q", "-b", "main", "--template="]);
        if format != "default" {
            git.env("GIT_DEFAULT_HASH", format);
        }
        let out = git.args(bare.then_some("--bare")).arg("repo").output().expect("git init");
        assert!(out.status.success(), "git init: {}", String::from_utf8_lossy(&out.stderr));
        let git_dir = if bare { root.join("repo") } else { root.join("repo/.git") };
        for d in ["hooks", "info"] {
            std::fs::create_dir_all(git_dir.join(d)).expect("create the template's folders");
        }
        String::new()
    });
    copy_tree(&entry.join("root/repo"), path, &[], &[], &mut Vec::new()).expect("copy the cached init");
    true
}

/// git's version, asked once and kept. `None`: the cache is off or unavailable.
pub(super) fn git_version() -> Option<(u32, u32, u32)> {
    let dir = if enabled() { cache_dir()? } else { return None };
    let entry = ready(&dir, "git-version", |_| {
        let git = std::process::Command::new("git").arg("--version").output().expect("git --version");
        String::from_utf8(git.stdout).expect("git's version in UTF-8")
    });
    crate::git::parse_version(&std::fs::read_to_string(entry.join("state")).ok()?)
}

fn enabled() -> bool {
    std::env::var_os("GITVOLT_FIXTURE_CACHE").is_none_or(|v| v != "0")
}

/// Fresh from `init_at`: one git call, no commit, and nothing else in its folders.
fn fresh(r: &TestRepo) -> bool {
    let only = |dir: &Path, name: &str| {
        std::fs::read_dir(dir).is_ok_and(|d| {
            d.map(|e| e.map(|e| e.file_name())).collect::<Result<Vec<_>, _>>().is_ok_and(|n| n == [name])
        })
    };
    r.clock.load(Ordering::SeqCst) == BASE_TIME + 60
        && r.counter.load(Ordering::SeqCst) == 0
        && only(&r.root, "repo")
        && only(&r.path, ".git")
}

/// `<target>/fixture-cache`, or `None` outside a cargo target dir.
fn cache_dir() -> Option<PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let exe = std::env::current_exe().ok()?;
        let target = exe.ancestors().find(|d| d.join("CACHEDIR.TAG").is_file())?;
        let dir = target.join("fixture-cache");
        std::fs::create_dir_all(&dir).ok()?;
        crate::platform::fs::canonicalize(dir).ok()
    })
    .clone()
}

/// 16 hex digits of SHA-256 over the sources and the git program: its path, size and time, as `git --version` would cost
/// every test a process. The same in an isolated process and in one that isn't (the harness's commands): each prunes
/// the other keys' entries.
fn key() -> &'static str {
    static KEY: OnceLock<String> = OnceLock::new();
    KEY.get_or_init(|| {
        let path = super::path_to_git_itself().or_else(|| std::env::var_os("PATH")).unwrap_or_default();
        let git = std::env::split_paths(&path)
            .map(|d| d.join("git").with_extension(std::env::consts::EXE_EXTENSION))
            .find_map(|p| p.metadata().ok().filter(|m| m.is_file()).map(|m| (p, m.len(), m.modified().ok())));
        let mut h = Sha256::new();
        for s in SOURCES {
            h.update(s.as_bytes());
            h.update([0]);
        }
        h.update(format!("{git:?}"));
        h.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect()
    })
}

/// An entry is complete once its `state` file is in: a CI cache restore can bring back a folder
/// without it, which is rebuilt rather than used.
fn complete(entry: &Path) -> bool {
    entry.join("state").is_file()
}

/// The complete entry for fixture `name`, built first if missing or partial.
fn entry(dir: &Path, name: &str, format: Option<&'static str>, build: fn(&TestRepo)) -> PathBuf {
    ready(dir, name, |root| {
        let mut repo = TestRepo::init_in(root, format);
        repo.building = true;
        build(&repo);
        let (clock, counter) = (repo.clock.load(Ordering::SeqCst), repo.counter.load(Ordering::SeqCst));
        format!("{}\n{clock}\n{counter}\n", root.display())
    })
}

/// The complete entry for `name`; if missing or partial, first `build` its `root` folder, which returns its `state`.
fn ready(dir: &Path, name: &str, build: impl FnOnce(&Path) -> String) -> PathBuf {
    let entry = dir.join(format!("{name}-{}", key()));
    if complete(&entry) {
        return entry;
    }
    let lock = std::fs::File::create(dir.join(format!("{name}.lock"))).expect("create the fixture cache lock");
    lock.lock().expect("lock the fixture cache");
    if !complete(&entry) {
        if entry.exists() {
            std::fs::remove_dir_all(&entry).expect("remove a partial fixture cache entry");
        }
        let tmp = tempfile::Builder::new().prefix(".build-").tempdir_in(dir).expect("fixture build dir");
        let state = build(&tmp.path().join("root"));
        std::fs::write(tmp.path().join("state"), state).expect("write the fixture's state");
        std::fs::rename(tmp.keep(), &entry).expect("move the fixture into the cache");
        prune(dir, name, &entry);
    }
    entry
}

/// Removes `name`'s entries for other keys (an older source or git), best effort.
fn prune(dir: &Path, name: &str, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let file_name = e.file_name();
        let Some(rest) = file_name.to_str().and_then(|n| n.strip_prefix(name)).and_then(|n| n.strip_prefix('-')) else {
            continue;
        };
        if rest.len() == 16 && rest.bytes().all(|b| b.is_ascii_hexdigit()) && e.path() != keep {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// The spellings of the build's root that git may have written (remote URLs, a linked
/// worktree's `gitdir`, a clone's reflog), each paired with the copy's. On Windows git writes
/// `C:/x` in its own files and `C:\\x` in config values set from a native path.
fn rewrites(from: &Path, to: &Path) -> Vec<(Vec<u8>, Vec<u8>)> {
    let native = |p: &Path| p.to_str().expect("utf-8 fixture path").to_string();
    let (from_s, to_s) = (native(from), native(to));
    let mut pairs = vec![
        (from_s.replace('\\', "\\\\"), to_s.replace('\\', "\\\\")),
        (from_s, to_s),
        (crate::platform::fs::to_git_path(from), crate::platform::fs::to_git_path(to)),
    ];
    pairs.sort();
    pairs.dedup();
    pairs.into_iter().map(|(a, b)| (a.into_bytes(), b.into_bytes())).collect()
}

/// Copies `from` into `to` (merging into an existing folder), with `rewrites` applied to every
/// small file, `links` instead to a linked worktree's `.git` file and its `worktrees/*/gitdir`.
/// Collects the work trees (folders with a `.git`).
fn copy_tree(
    from: &Path,
    to: &Path,
    rewrites: &[(Vec<u8>, Vec<u8>)],
    links: &[(Vec<u8>, Vec<u8>)],
    work_trees: &mut Vec<PathBuf>,
) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    let in_worktrees = from.parent().and_then(Path::file_name).is_some_and(|n| n == "worktrees");
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        let meta = e.metadata()?;
        if e.file_name() == ".git" {
            work_trees.push(to.to_path_buf());
        }
        if meta.is_dir() {
            copy_tree(&src, &dst, rewrites, links, work_trees)?;
        } else if meta.len() > REWRITE_MAX {
            std::fs::copy(&src, &dst)?;
        } else {
            let link = e.file_name() == ".git" || (in_worktrees && e.file_name() == "gitdir");
            let bytes = std::fs::read(&src)?;
            let new = rewrite(&bytes, if link { links } else { rewrites }).unwrap_or(bytes);
            let mut file = std::fs::File::create(&dst)?;
            file.write_all(&new)?;
            // As old as the original, so not as young as the index about to be written.
            file.set_modified(meta.modified()?)?;
            drop(file);
            // A new file on Windows has every permission but a read-only file's (git's objects).
            if cfg!(unix) || meta.permissions().readonly() {
                std::fs::set_permissions(&dst, meta.permissions())?;
            }
        }
    }
    Ok(())
}

/// `bytes` with every `from` replaced by its `to`, or `None` when none occurs.
fn rewrite(bytes: &[u8], rewrites: &[(Vec<u8>, Vec<u8>)]) -> Option<Vec<u8>> {
    let mut out: Option<Vec<u8>> = None;
    for (from, to) in rewrites {
        let cur = out.as_deref().unwrap_or(bytes);
        let (mut next, mut rest) = (Vec::with_capacity(cur.len()), cur);
        while let Some(i) = rest.windows(from.len()).position(|w| w == from.as_slice()) {
            next.extend_from_slice(&rest[..i]);
            next.extend_from_slice(to);
            rest = &rest[i + from.len()..];
        }
        if rest.len() < cur.len() {
            next.extend_from_slice(rest);
            out = Some(next);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    /// A partial entry (a folder without its `state`, as a CI cache restore can leave) is rebuilt,
    /// not read.
    #[test]
    fn a_partial_entry_is_rebuilt() {
        let dir = tempfile::tempdir().unwrap();
        let partial = dir.path().join(format!("partial-{}", super::key()));
        std::fs::create_dir_all(partial.join("root")).unwrap();
        let e = super::entry(dir.path(), "partial", None, |r| r.write("a.txt", "a\n"));
        assert_eq!(e, partial);
        assert!(super::complete(&e), "rebuilt with its state");
        assert!(e.join("root/repo/a.txt").is_file(), "the fixture built anew");
    }

    use super::*;
    use crate::testing::fixtures;
    use crate::testing::state::RepoState;

    /// Everything a test could see of the fixture at `r`'s root, its own path spelled `<root>`:
    /// per work tree its stat-level changes (`diff-files`, before anything refreshes the index),
    /// status, config and state; every other repo's refs and config; TestRepo's clock and counter.
    fn observe(r: &TestRepo) -> Vec<String> {
        let root = r.root().display().to_string();
        let anon = |s: String| {
            s.replace(&root.replace('\\', "\\\\"), "<root>")
                .replace(&root, "<root>")
                .replace(&crate::platform::fs::to_git_path(r.root()), "<root>")
        };
        let mut seen =
            vec![format!("clock {} counter {}", r.clock.load(Ordering::SeqCst), r.counter.load(Ordering::SeqCst))];
        let worktrees = r.git(&["worktree", "list", "--porcelain"]);
        for wt in worktrees.lines().filter_map(|l| l.strip_prefix("worktree ")) {
            let wt = crate::platform::fs::from_git_path(wt);
            for args in [
                &["diff-files", "--name-status"][..],
                &["status", "--porcelain=v2", "--branch"],
                &["config", "--list", "--local"],
            ] {
                seen.push(anon(r.try_git_in(&wt, args).unwrap_or_else(|e| e)));
            }
            seen.push(anon(format!("{:?}", RepoState::capture_at(r, &wt))));
        }
        seen.push(anon(worktrees));
        let mut top: Vec<_> = std::fs::read_dir(r.root()).unwrap().map(|e| e.unwrap().path()).collect();
        top.sort();
        for dir in top {
            seen.push(anon(dir.display().to_string()));
            if dir.join(".git").exists() || dir.join("HEAD").is_file() {
                seen.push(anon(r.git_in(&dir, &["for-each-ref"])));
                seen.push(anon(r.git_in(&dir, &["config", "--list", "--local"])));
            }
        }
        seen
    }

    /// A copy from the cache is what a fresh build makes.
    fn same_as_fresh(name: &str, build: fn(&TestRepo)) {
        let copy = TestRepo::new();
        if !restore(&copy, name, build) {
            assert!(!enabled() || cache_dir().is_none(), "{name} should come from the cache");
            return;
        }
        let mut fresh = TestRepo::new();
        fresh.building = true;
        build(&fresh);
        let (copy, fresh) = (observe(&copy), observe(&fresh));
        assert_eq!(copy.len(), fresh.len(), "{name}");
        for (copy, fresh) in copy.iter().zip(&fresh) {
            assert_eq!(copy, fresh, "{name}");
        }
    }

    #[test]
    fn a_cached_basic_is_a_fresh_one_worktree_origin_and_stash_included() {
        same_as_fresh("basic", fixtures::basic);
    }

    #[test]
    fn a_cached_sync_is_a_fresh_one_clone_and_origin_hook_included() {
        same_as_fresh("sync", fixtures::sync);
    }

    #[test]
    fn a_cached_details_is_a_fresh_one_big_file_included() {
        same_as_fresh("details", fixtures::details);
    }

    #[test]
    fn a_cached_wip_conflict_is_still_mid_merge() {
        same_as_fresh("wip_conflict", fixtures::wip_conflict);
    }

    #[test]
    fn a_cached_wip_crlf_keeps_its_line_endings() {
        same_as_fresh("wip_crlf", fixtures::wip_crlf);
    }

    /// Its `.gitmodules` is each copy's own (it names the sources by path), so it's never the same as a fresh one.
    #[test]
    fn a_cached_pair_of_submodules_names_its_own_sources() {
        let [a, b] = [TestRepo::new(), TestRepo::new()];
        for r in [&a, &b] {
            fixtures::submodules(r);
            assert_eq!(r.git(&["status", "--porcelain"]), "");
            for (sub, source) in [("vendor/parser", "parser-src"), ("vendor/theme", "theme-src")] {
                let source = r.root().join(source).display().to_string();
                assert_eq!(r.git(&["config", "-f", ".gitmodules", &format!("submodule.{sub}.url")]), source);
            }
            let parser = r.path().join("vendor/parser");
            assert_eq!(r.git_in(&parser, &["log", "-1", "--format=%s"]), "Parse the header");
            assert!(!r.path().join("vendor/theme/part_0.txt").exists() && r.path().join("vendor/theme").is_dir());
        }
    }

    #[test]
    fn a_used_repo_builds_its_fixture_itself() {
        let r = TestRepo::new();
        r.git(&["config", "user.name", "Grace Hopper"]);
        assert!(!restore(&r, "basic", fixtures::basic));
    }

    #[test]
    fn rewrite_replaces_every_spelling_and_nothing_else() {
        let pairs =
            vec![(b"/old/root".to_vec(), b"/new/longer/root".to_vec()), (b"C:\\\\old".to_vec(), b"D:\\\\new".to_vec())];
        let text = b"gitdir: /old/root/repo/.git\nurl = C:\\\\old\\\\origin.git /old/root\n";
        assert_eq!(
            rewrite(text, &pairs).unwrap(),
            b"gitdir: /new/longer/root/repo/.git\nurl = D:\\\\new\\\\origin.git /new/longer/root\n"
        );
        assert_eq!(rewrite(b"nothing here", &pairs), None);
    }
}

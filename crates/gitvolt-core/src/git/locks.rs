//! Stopping a write between its steps, and the `.lock` files it leaves.
//!
//! git writes the worktree only while it holds `index.lock` (a checkout, a pick's merge, a
//! reset), and the index after it: stopped in between, the worktree is ahead of an index that
//! never got written, and an abort then refuses to overwrite the files it sees as untracked. So
//! a stop first takes `index.lock` itself ([`take_index`]), once git's current step lets go of
//! it, and git can start no other.
//!
//! On Windows a stop kills git outright (`platform::process`), where on Unix its SIGTERM handler
//! removes its locks itself, all but one it was creating at that instant (opened, not yet
//! registered for removal: a `HEAD.lock` or `CHERRY_PICK_HEAD.lock` now and then, in a long
//! pick). Once the whole process tree is gone, [`sweep`] removes what's left, so a Cancel leaves
//! the repository as a terminal's Ctrl+C should, and the op's own abort (`rebase --abort`, …)
//! can run.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// How far before the command's start a lock's mtime may be and still be its: a file's time is
/// the clock's last tick (up to ~16 ms behind), and FAT keeps it to 2 s, rounded down.
const CLOCK_SLACK: Duration = Duration::from_secs(2);

/// Removes every `*.lock` under the git dirs of the worktree at `cwd` written since `since` (the
/// command's start): its own git dir, and the common dir's shared part (refs, `packed-refs`,
/// submodules' `modules/`, `objects/info` and `objects/pack`, but not the other worktrees' dirs
/// or the loose objects). A lock written earlier isn't this command's (git creates a lock only if
/// it isn't there), so it stays. `spare_index` keeps every `index.lock` (Unix: a read refreshing
/// the index may hold one, and git's handler had removed its own, taken long before the signal).
/// Returns the ones still there: removal failed (another program holds it open), after a few
/// tries.
pub(super) fn sweep(cwd: &Path, since: SystemTime, spare_index: bool) -> Vec<PathBuf> {
    let since = since.checked_sub(CLOCK_SLACK).unwrap_or(since);
    let mut left = Vec::new();
    for lock in candidates(cwd, since) {
        if spare_index && lock.file_name().is_some_and(|n| n == "index.lock") {
            continue;
        }
        if !remove(&lock) {
            left.push(lock);
        }
    }
    left
}

/// Removes `lock`, retrying for a moment: a process the kill just ended (or an antivirus scan)
/// may still hold it open. `true` once it's gone.
fn remove(lock: &Path) -> bool {
    for attempt in 0..10 {
        match std::fs::remove_file(lock) {
            Ok(()) => return true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
            Err(e) if attempt == 9 => {
                tracing::warn!(target: "gitvolt_core::git", "removing {} after a stop: {e}", lock.display());
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    false
}

/// The worktree's `index.lock`, taken by a stop ([`take_index`]); removed when dropped.
pub(super) struct IndexHold(PathBuf);

impl Drop for IndexHold {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// What [`take_index`] found.
pub(super) enum Take {
    Held(IndexHold),
    /// Someone holds it: git, mid-step.
    Busy,
    /// No index to take (not a worktree, or it can't be written).
    None,
}

/// Takes the `index.lock` of the worktree at `cwd`, as git does (it must not exist yet).
pub(super) fn take_index(cwd: &Path) -> Take {
    let Some(dir) = git_dirs(cwd).into_iter().next() else { return Take::None };
    let lock = dir.join("index.lock");
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
        Ok(_) => Take::Held(IndexHold(lock)),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Take::Busy,
        // Windows: a lock being removed, or open without share-delete.
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Take::Busy,
        Err(_) => Take::None,
    }
}

/// The worktree's own git dir, and the common dir when that's another one (a linked worktree).
fn git_dirs(cwd: &Path) -> Vec<PathBuf> {
    let dot_git = cwd.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        let Ok(text) = std::fs::read_to_string(&dot_git) else { return Vec::new() };
        let Some(dir) = text.lines().next().and_then(|l| l.strip_prefix("gitdir:")) else { return Vec::new() };
        cwd.join(dir.trim())
    };
    let common = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(c) => git_dir.join(c.trim()),
        Err(_) => return vec![git_dir],
    };
    vec![git_dir, common]
}

/// The `*.lock` files to remove, as [`sweep`] says.
fn candidates(cwd: &Path, since: SystemTime) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack: Vec<PathBuf> = git_dirs(cwd);
    let roots = stack.clone();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let Ok(kind) = e.file_type() else { continue };
            let path = e.path();
            let name = e.file_name();
            let name = name.to_string_lossy();
            if kind.is_dir() {
                let other_worktrees = name == "worktrees" && roots.contains(&dir);
                let loose_objects = name.len() == 2
                    && name.bytes().all(|b| b.is_ascii_hexdigit())
                    && dir.file_name().is_some_and(|d| d == "objects");
                if !other_worktrees && !loose_objects {
                    stack.push(path);
                }
            } else if kind.is_file()
                && name.ends_with(".lock")
                && e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t >= since)
            {
                out.push(path);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "").unwrap();
    }

    fn age(p: &Path, by: Duration) {
        let f = std::fs::File::options().write(true).open(p).unwrap();
        f.set_modified(SystemTime::now() - by).unwrap();
    }

    /// A main worktree: its fresh locks go, wherever git keeps them; an older one, the other
    /// worktrees' and the loose objects' stay.
    #[test]
    fn removes_the_locks_written_since_the_start_and_only_those() {
        let t = tempfile::tempdir().unwrap();
        let g = t.path().join(".git");
        let ours = ["index.lock", "HEAD.lock", "refs/heads/topic.lock", "packed-refs.lock", "modules/sm/index.lock"];
        let objects_info = g.join("objects/info/commit-graph.lock");
        for p in ours {
            touch(&g.join(p));
        }
        touch(&objects_info);
        let (old, other_wt, loose) =
            (g.join("ORIG_HEAD.lock"), g.join("worktrees/wt/index.lock"), g.join("objects/ab/cd.lock"));
        for p in [&old, &other_wt, &loose] {
            touch(p);
        }
        age(&old, Duration::from_secs(60));
        touch(&g.join("HEAD"));
        let since = SystemTime::now() - Duration::from_secs(1);
        assert_eq!(sweep(t.path(), since, false), Vec::<PathBuf>::new());
        for p in ours {
            assert!(!g.join(p).exists(), "{p} is removed");
        }
        assert!(!objects_info.exists());
        assert!(old.exists() && other_wt.exists() && loose.exists());
        assert!(g.join("HEAD").exists(), "only locks");
    }

    /// Unix: every `index.lock` stays (a read may hold it); the stopped write's other locks go.
    #[test]
    fn sparing_the_index_keeps_every_index_lock() {
        let t = tempfile::tempdir().unwrap();
        let g = t.path().join(".git");
        let (index, sub_index, head) = (g.join("index.lock"), g.join("modules/sm/index.lock"), g.join("HEAD.lock"));
        for p in [&index, &sub_index, &head] {
            touch(p);
        }
        assert_eq!(sweep(t.path(), SystemTime::now() - Duration::from_secs(1), true), Vec::<PathBuf>::new());
        assert!(index.exists() && sub_index.exists());
        assert!(!head.exists());
    }

    /// A lock another program has open stays, and is reported.
    #[cfg(windows)]
    #[test]
    fn a_lock_held_open_is_left_and_reported() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = tempfile::tempdir().unwrap();
        let lock = t.path().join(".git/index.lock");
        touch(&lock);
        // FILE_SHARE_READ alone: no delete while it's open.
        let _held = std::fs::File::options().read(true).share_mode(1).open(&lock).unwrap();
        assert_eq!(sweep(t.path(), SystemTime::now() - Duration::from_secs(1), false), vec![lock.clone()]);
        assert!(lock.exists());
    }

    /// The stop's own `index.lock`: taken only when free, removed when dropped.
    #[test]
    fn the_index_is_taken_only_when_free() {
        let t = tempfile::tempdir().unwrap();
        assert!(matches!(take_index(t.path()), Take::None), "no repository");
        let lock = t.path().join(".git/index.lock");
        touch(&lock);
        assert!(matches!(take_index(t.path()), Take::Busy));
        std::fs::remove_file(&lock).unwrap();
        let Take::Held(hold) = take_index(t.path()) else { panic!("free") };
        assert!(lock.exists());
        drop(hold);
        assert!(!lock.exists());
    }

    /// A linked worktree: its own git dir and the shared refs, not the main worktree's index.
    #[test]
    fn a_linked_worktree_sweeps_its_own_dir_and_the_shared_refs() {
        let t = tempfile::tempdir().unwrap();
        let common = t.path().join("main/.git");
        let own = common.join("worktrees/wt");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("commondir"), "../..\n").unwrap();
        let wt = t.path().join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", own.display())).unwrap();
        let (own_lock, ref_lock, main_index) =
            (own.join("index.lock"), common.join("refs/heads/wt.lock"), common.join("index.lock"));
        let other = common.join("worktrees/other/index.lock");
        for p in [&own_lock, &ref_lock, &main_index, &other] {
            touch(p);
        }
        sweep(&wt, SystemTime::now() - Duration::from_secs(1), false);
        assert!(!own_lock.exists() && !ref_lock.exists());
        // The main worktree's private files sit in the common dir's root: its index.lock is as
        // much a candidate as `packed-refs.lock` (only a write of this repository's could have
        // made it since, and writes run one at a time per repository).
        assert!(!main_index.exists());
        assert!(other.exists(), "another worktree's own dir stays");
    }
}

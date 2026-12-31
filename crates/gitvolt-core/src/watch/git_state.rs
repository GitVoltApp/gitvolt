//! A snapshot of the state outside the worktrees (refs, HEADs, the stash, the config, the ignore
//! rules), for what an overflow or a missed event may have hidden (`GitState`, `moved_tips`).

use super::classify::WatchedWorktree;
use crate::events::ChangeKind;
use crate::status::{FileStat, file_stat};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

/// A snapshot of the non-worktree state an overflow may have hidden changes to: refs (loose and
/// packed, but not the stash), the stash (ref and reflog), the config, and every HEAD.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct GitState {
    refs: u64,
    stash: u64,
    config: u64,
    pub(super) heads: u64,
    state: u64,
    /// The ignore rules kept outside the worktrees: `info/exclude` and the global excludes file.
    /// They change what every worktree's status lists, with no change to a file in it.
    pub(super) ignores: u64,
    /// Per worktree root: the commit its HEAD resolves to, which its status compares the index
    /// with. A commit or reset on the checked-out branch moves it without touching HEAD.
    pub(super) tips: BTreeMap<PathBuf, Option<String>>,
}

/// What the last snapshot read of each file, by the stat it was read under: a file is read again
/// only once its stat moved (`packed-refs` can be megabytes, and `refs/` hold thousands of loose
/// refs). What a snapshot doesn't look at anymore is forgotten.
#[derive(Default)]
pub(super) struct FileDigests {
    files: HashMap<PathBuf, (FileStat, u64)>,
    /// `packed-refs`' contents, for `head_tip`.
    packed: Option<(FileStat, std::sync::Arc<str>)>,
}

/// One snapshot's reads: what the last one read (`last`), and what this one did (`next`).
struct Reads {
    last: FileDigests,
    next: FileDigests,
}

impl Reads {
    /// A digest of `path`'s contents; `None` if it can't be read.
    fn digest(&mut self, path: &Path) -> Option<u64> {
        let stat = file_stat(path)?;
        let digest = match self.last.files.get(path) {
            Some((held, digest)) if *held == stat => *digest,
            _ => {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                std::fs::read(path).ok()?.hash(&mut h);
                h.finish()
            }
        };
        self.next.files.insert(path.to_path_buf(), (stat, digest));
        Some(digest)
    }

    /// `packed-refs`' contents, read at most once per snapshot however many worktrees ask, and
    /// not at all while its stat holds.
    fn packed(&mut self, common_dir: &Path) -> Option<std::sync::Arc<str>> {
        if let Some((_, text)) = &self.next.packed {
            return Some(text.clone());
        }
        let path = common_dir.join("packed-refs");
        let stat = file_stat(&path)?;
        let text = match self.last.packed.take() {
            Some((held, text)) if held == stat => text,
            _ => std::fs::read_to_string(&path).ok()?.into(),
        };
        self.next.packed = Some((stat, text.clone()));
        Some(text)
    }
}

/// The commit `git_dir`'s HEAD resolves to, from the files alone: loose refs, then
/// `packed-refs` (`Reads::packed`). `None` for an unborn branch (or a HEAD that can't be read).
fn head_tip(git_dir: &Path, common_dir: &Path, reads: &mut Reads) -> Option<String> {
    let mut target = std::fs::read_to_string(git_dir.join("HEAD")).ok()?.trim().to_string();
    // A symbolic ref may name another one; git stops after a few hops too.
    for _ in 0..5 {
        let Some(name) = target.strip_prefix("ref:").map(|n| n.trim().to_string()) else { return Some(target) };
        target = match std::fs::read_to_string(common_dir.join(&name)) {
            Ok(loose) => loose.trim().to_string(),
            Err(_) => {
                let packed = reads.packed(common_dir)?;
                packed.lines().find_map(|l| l.strip_suffix(name.as_str())?.strip_suffix(' ').map(str::to_string))?
            }
        };
    }
    None
}

fn hash_file(h: &mut impl Hasher, path: &Path, reads: &mut Reads) {
    path.hash(h);
    reads.digest(path).hash(h);
}

fn hash_tree(h: &mut impl Hasher, dir: &Path, skip: &Path, reads: &mut Reads) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<(PathBuf, bool)> = rd
        .flatten()
        .map(|e| {
            let p = e.path();
            // A symlink is followed, as a stat of the path would.
            let dir = e.file_type().is_ok_and(|t| if t.is_symlink() { p.is_dir() } else { t.is_dir() });
            (p, dir)
        })
        .collect();
    entries.sort();
    for (p, dir) in entries {
        if p == skip {
            continue;
        }
        if dir {
            hash_tree(h, &p, skip, reads);
        } else {
            hash_file(h, &p, reads);
        }
    }
}

/// The global excludes file, as git finds it: `core.excludesFile` as configured now (a relative
/// one is each worktree's own), else `git/ignore` in the user's config folder.
fn excludes_files(common_dir: &Path, worktrees: &[WatchedWorktree]) -> BTreeSet<PathBuf> {
    let file = gix::open_opts(common_dir, crate::api::open_options())
        .ok()
        .and_then(|r| r.config_snapshot().trusted_path("core.excludesFile").ok().flatten())
        .or_else(|| gix::path::env::xdg_config("ignore", &mut gix::path::env::var));
    file.map(|f| worktrees.iter().map(|w| w.root.join(&f)).collect()).unwrap_or_default()
}

/// The snapshot now; `digests` keeps what it read, for the next one.
pub(super) fn git_state(
    common_dir: &Path,
    worktrees: &[WatchedWorktree],
    digests: &std::sync::Mutex<FileDigests>,
) -> GitState {
    let mut held = digests.lock().expect("file digests poisoned");
    let reads = &mut Reads { last: std::mem::take(&mut *held), next: FileDigests::default() };
    let digest = |reads: &mut Reads, f: &dyn Fn(&mut std::collections::hash_map::DefaultHasher, &mut Reads)| {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        f(&mut h, reads);
        h.finish()
    };
    let state = GitState {
        refs: digest(reads, &|h, r| {
            hash_tree(h, &common_dir.join("refs"), &common_dir.join("refs/stash"), r);
            hash_file(h, &common_dir.join("packed-refs"), r);
        }),
        stash: digest(reads, &|h, r| {
            hash_file(h, &common_dir.join("refs/stash"), r);
            hash_file(h, &common_dir.join("logs/refs/stash"), r);
        }),
        config: digest(reads, &|h, r| hash_file(h, &common_dir.join("config"), r)),
        heads: digest(reads, &|h, r| worktrees.iter().for_each(|w| hash_file(h, &w.git_dir.join("HEAD"), r))),
        state: digest(reads, &|h, r| {
            for w in worktrees {
                for f in [
                    "MERGE_HEAD",
                    "CHERRY_PICK_HEAD",
                    "REVERT_HEAD",
                    "REBASE_HEAD",
                    "rebase-merge/head-name",
                    "rebase-merge/msgnum",
                    "rebase-apply/next",
                ] {
                    hash_file(h, &w.git_dir.join(f), r);
                }
            }
        }),
        ignores: digest(reads, &|h, r| {
            hash_file(h, &common_dir.join("info/exclude"), r);
            excludes_files(common_dir, worktrees).iter().for_each(|f| hash_file(h, f, r));
        }),
        tips: worktrees.iter().map(|w| (w.root.clone(), head_tip(&w.git_dir, common_dir, reads))).collect(),
    };
    *held = std::mem::take(&mut reads.next);
    state
}

/// The worktrees in both snapshots whose HEAD now resolves to another commit.
pub(super) fn moved_tips(old: &GitState, new: &GitState) -> Vec<PathBuf> {
    new.tips
        .iter()
        .filter(|(root, tip)| old.tips.get(*root).is_some_and(|was| was != *tip))
        .map(|(root, _)| root.clone())
        .collect()
}

pub(super) fn changed_kinds(old: &GitState, new: &GitState) -> BTreeSet<ChangeKind> {
    [
        (old.refs != new.refs, ChangeKind::Refs),
        (old.stash != new.stash, ChangeKind::Stash),
        (old.config != new.config, ChangeKind::Config),
        (old.heads != new.heads, ChangeKind::Head),
        (old.state != new.state, ChangeKind::State),
    ]
    .into_iter()
    .filter_map(|(changed, k)| changed.then_some(k))
    .collect()
}

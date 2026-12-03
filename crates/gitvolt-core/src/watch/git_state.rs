//! A snapshot of the state outside the worktrees (refs, HEADs, the stash, the config), for what
//! an overflow or a missed event may have hidden (`GitState`, `moved_tips`).

use super::classify::WatchedWorktree;
use crate::events::ChangeKind;
use std::collections::{BTreeMap, BTreeSet};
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
    /// Per worktree root: the commit its HEAD resolves to, which its status compares the index
    /// with. A commit or reset on the checked-out branch moves it without touching HEAD.
    pub(super) tips: BTreeMap<PathBuf, Option<String>>,
}

/// The commit `git_dir`'s HEAD resolves to, from the files alone: loose refs, then
/// `packed-refs` (`packed`: read at most once per snapshot, however many worktrees ask, since a
/// fetch's ref change takes one and the file can be megabytes). `None` for an unborn branch (or a
/// HEAD that can't be read).
fn head_tip(git_dir: &Path, common_dir: &Path, packed: &std::cell::OnceCell<Option<String>>) -> Option<String> {
    let mut target = std::fs::read_to_string(git_dir.join("HEAD")).ok()?.trim().to_string();
    // A symbolic ref may name another one; git stops after a few hops too.
    for _ in 0..5 {
        let Some(name) = target.strip_prefix("ref:").map(|n| n.trim().to_string()) else { return Some(target) };
        target = match std::fs::read_to_string(common_dir.join(&name)) {
            Ok(loose) => loose.trim().to_string(),
            Err(_) => {
                let packed =
                    packed.get_or_init(|| std::fs::read_to_string(common_dir.join("packed-refs")).ok()).as_deref()?;
                packed.lines().find_map(|l| l.strip_suffix(name.as_str())?.strip_suffix(' ').map(str::to_string))?
            }
        };
    }
    None
}

fn hash_file(h: &mut impl Hasher, path: &Path) {
    path.hash(h);
    std::fs::read(path).ok().hash(h);
}

fn hash_tree(h: &mut impl Hasher, dir: &Path, skip: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p == skip {
            continue;
        }
        if p.is_dir() {
            hash_tree(h, &p, skip);
        } else {
            hash_file(h, &p);
        }
    }
}

pub(super) fn git_state(common_dir: &Path, worktrees: &[WatchedWorktree]) -> GitState {
    let digest = |f: &dyn Fn(&mut std::collections::hash_map::DefaultHasher)| {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        f(&mut h);
        h.finish()
    };
    GitState {
        refs: digest(&|h| {
            hash_tree(h, &common_dir.join("refs"), &common_dir.join("refs/stash"));
            hash_file(h, &common_dir.join("packed-refs"));
        }),
        stash: digest(&|h| {
            hash_file(h, &common_dir.join("refs/stash"));
            hash_file(h, &common_dir.join("logs/refs/stash"));
        }),
        config: digest(&|h| hash_file(h, &common_dir.join("config"))),
        heads: digest(&|h| worktrees.iter().for_each(|w| hash_file(h, &w.git_dir.join("HEAD")))),
        state: digest(&|h| {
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
                    hash_file(h, &w.git_dir.join(f));
                }
            }
        }),
        tips: {
            let packed = std::cell::OnceCell::new();
            worktrees.iter().map(|w| (w.root.clone(), head_tip(&w.git_dir, common_dir, &packed))).collect()
        },
    }
}

/// An index file's size and modification time: when neither moved, nor did its entries.
pub(super) type IndexStat = (u64, std::time::SystemTime);

pub(super) fn index_stat(file: &Path) -> Option<IndexStat> {
    let m = std::fs::metadata(file).ok()?;
    Some((m.len(), m.modified().ok()?))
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

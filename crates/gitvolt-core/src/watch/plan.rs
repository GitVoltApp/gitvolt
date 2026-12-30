//! What to watch: the plan of directories (`plan_capped`, from the tracked and the untracked
//! files), and the watches in place (`Watches`).

use super::Backend;
use super::classify::WatchedWorktree;
use crate::status::{EntryKind, FileStat, StatusEntry, file_stat};
use notify::{RecursiveMode, Watcher};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WatchPlan {
    pub recursive: BTreeSet<PathBuf>,
    pub flat: BTreeSet<PathBuf>,
    /// The worktrees (roots) some of whose directories were left out: past the budget, or an
    /// index that can't be read. Changes there may go unseen, so their status isn't cached.
    pub partial: BTreeSet<PathBuf>,
}

impl WatchPlan {
    pub(super) fn len(&self) -> usize {
        self.recursive.len() + self.flat.len()
    }

    /// Some directories were left out.
    pub fn truncated(&self) -> bool {
        !self.partial.is_empty()
    }
}

/// A worktree's tracked directories, as its index was when its file had `stat`.
pub(super) struct Tracked {
    stat: Option<FileStat>,
    dirs: Arc<BTreeSet<PathBuf>>,
    /// All of them; else the read stopped past the budget it was made for.
    complete: bool,
}

/// Each worktree's `Tracked`, by root: a replan reads only the indexes that changed.
pub(super) type TrackedDirs = HashMap<PathBuf, Tracked>;

/// Adds `rel`'s parent directories (under `root`, which is always in `dirs`) to `dirs`.
fn add_parents(dirs: &mut BTreeSet<PathBuf>, root: &Path, mut rel: PathBuf) {
    while rel.pop() && !rel.as_os_str().is_empty() {
        if !dirs.insert(root.join(&rel)) {
            break;
        }
    }
}

/// The worktree root and every directory holding a tracked file (from that worktree's index),
/// stopping once there are more than `limit` (then `false`: not all of them).
fn tracked_dirs(root: &Path, limit: usize) -> Option<(BTreeSet<PathBuf>, bool)> {
    let repo = gix::open(root).ok()?;
    let index = repo.index_or_empty().ok()?;
    let mut dirs = BTreeSet::from([root.to_path_buf()]);
    for entry in index.entries() {
        if dirs.len() > limit {
            return Some((dirs, false));
        }
        // A path that isn't one on this system (ill-formed UTF-8 on Windows) has no folder to watch.
        let Ok(path) = gix::path::from_bstr(entry.path(&index)) else { continue };
        add_parents(&mut dirs, root, path.into_owned());
    }
    Some((dirs, true))
}

/// `w`'s tracked directories (`tracked_dirs`), from `cache` while its index file's stat holds
/// and what it kept covers `limit`; `false` if they aren't all there.
fn tracked(w: &WatchedWorktree, limit: usize, cache: &mut TrackedDirs) -> Option<(Arc<BTreeSet<PathBuf>>, bool)> {
    // Taken before the read: an index written meanwhile has another stat, so it's read again.
    let stat = file_stat(&w.git_dir.join("index"));
    if let Some(t) = cache.get(&w.root)
        && t.stat == stat
        && (t.complete || t.dirs.len() > limit)
    {
        return Some((t.dirs.clone(), t.complete));
    }
    let Some((dirs, complete)) = tracked_dirs(&w.root, limit) else {
        cache.remove(&w.root);
        return None;
    };
    let dirs = Arc::new(dirs);
    cache.insert(w.root.clone(), Tracked { stat, dirs: dirs.clone(), complete });
    Some((dirs, complete))
}

/// Every directory under `root` holding an untracked (not ignored) file in a status's entries.
pub(super) fn untracked_dirs(root: &Path, entries: &[StatusEntry]) -> BTreeSet<PathBuf> {
    let mut dirs = BTreeSet::new();
    for e in entries.iter().filter(|e| e.kind == EntryKind::Untracked) {
        add_parents(&mut dirs, root, PathBuf::from(&e.path));
    }
    dirs
}

/// The watch plan of these worktrees, within this repository's part of the watch budget now.
pub fn plan(common_dir: &Path, worktrees: &[WatchedWorktree]) -> WatchPlan {
    plan_capped(common_dir, worktrees, super::budget::Lease::default().available(), &mut TrackedDirs::new())
}

/// `plan` with at most `cap` flat watches, given to the worktrees in their order (the shown one
/// first); the rest are left out (`partial`), never replaced by a recursive watch of a whole
/// worktree (which would walk its ignored trees too). `cache`: what the last plan read of each
/// worktree's index, kept up to date.
pub(super) fn plan_capped(
    common_dir: &Path,
    worktrees: &[WatchedWorktree],
    cap: usize,
    cache: &mut TrackedDirs,
) -> WatchPlan {
    let mut p = WatchPlan::default();
    p.flat.insert(common_dir.to_path_buf());
    let linked = common_dir.join("worktrees");
    if linked.is_dir() {
        p.flat.insert(linked);
    }
    // `info/exclude`: rules for every worktree's files.
    let info = common_dir.join("info");
    if info.is_dir() {
        p.flat.insert(info);
    }
    p.recursive.insert(common_dir.join("refs"));
    // The stash reflog: dropping an older stash (`stash@{1}`) rewrites only `logs/refs/stash`.
    // Flat, so `logs/refs/heads` churn isn't watched (classify ignores every other reflog).
    let reflogs = common_dir.join("logs").join("refs");
    if reflogs.is_dir() {
        p.flat.insert(reflogs);
    }
    for w in worktrees {
        if w.git_dir != common_dir {
            p.flat.insert(w.git_dir.clone());
        }
    }
    cache.retain(|root, _| worktrees.iter().any(|w| w.root == *root));
    for w in worktrees {
        let Some((dirs, complete)) = tracked(w, cap.saturating_sub(p.flat.len()), cache) else {
            p.partial.insert(w.root.clone());
            continue;
        };
        if !complete {
            p.partial.insert(w.root.clone());
        }
        for d in dirs.iter() {
            if p.flat.len() >= cap && !p.flat.contains(d) {
                p.partial.insert(w.root.clone());
                break;
            }
            p.flat.insert(d.clone());
        }
    }
    p
}

/// `plan_capped`, but of the `unplanned` worktrees (the first status of each not read yet,
/// `Loop::first_read`) only their git dirs: their folders are watched once their turn comes.
pub(super) fn plan_except(
    common_dir: &Path,
    worktrees: &[WatchedWorktree],
    unplanned: &BTreeSet<PathBuf>,
    cap: usize,
    cache: &mut TrackedDirs,
) -> WatchPlan {
    let planned: Vec<WatchedWorktree> = worktrees.iter().filter(|w| !unplanned.contains(&w.root)).cloned().collect();
    let mut p = plan_capped(common_dir, &planned, cap, cache);
    let later = worktrees.iter().filter(|w| unplanned.contains(&w.root) && w.git_dir != common_dir);
    p.flat.extend(later.map(|w| w.git_dir.clone()));
    p
}

/// The inotify watches actually in place.
pub(super) struct Watches {
    pub(super) w: Backend,
    pub(super) applied: WatchPlan,
    pub(super) max: Option<usize>,
    /// inotify's watch limit was hit: no more watches are added.
    pub(super) full: bool,
    /// Once `full`: what the last `sync` was asked to watch and couldn't.
    pub(super) limited: BTreeSet<PathBuf>,
}

impl Watches {
    /// Unwatches what `next` drops and watches what it adds (until the limit, if hit), as one
    /// batch: FSEvents (macOS) starts one stream per batch rather than one per path.
    pub(super) fn sync(&mut self, next: &WatchPlan) {
        let gone: Vec<PathBuf> = self
            .applied
            .recursive
            .difference(&next.recursive)
            .chain(self.applied.flat.difference(&next.flat))
            .cloned()
            .collect();
        let recursive: Vec<PathBuf> = next.recursive.difference(&self.applied.recursive).cloned().collect();
        let flat: Vec<PathBuf> = next.flat.difference(&self.applied.flat).cloned().collect();
        if gone.is_empty() && ((recursive.is_empty() && flat.is_empty()) || self.full) {
            self.note_limited(next);
            return;
        }
        let Self { w, applied, max, full, .. } = self;
        let mut paths = w.paths_mut();
        for p in gone {
            let _ = paths.remove(&p);
            applied.recursive.remove(&p);
            applied.flat.remove(&p);
        }
        for p in recursive {
            if add(&mut *paths, full, applied.len(), *max, &p, RecursiveMode::Recursive) {
                applied.recursive.insert(p);
            }
        }
        for p in flat {
            if add(&mut *paths, full, applied.len(), *max, &p, RecursiveMode::NonRecursive) {
                applied.flat.insert(p);
            }
        }
        if let Err(e) = paths.commit() {
            tracing::warn!("cannot update the watches: {e}");
        }
        self.note_limited(next);
    }

    fn note_limited(&mut self, next: &WatchPlan) {
        self.limited = if self.full {
            let applied = &self.applied;
            next.recursive.difference(&applied.recursive).chain(next.flat.difference(&applied.flat)).cloned().collect()
        } else {
            BTreeSet::new()
        };
    }

    /// Folders were deleted or renamed away: their watches (and their subfolders') died with
    /// them, so they're dropped here, and the next `sync` watches a folder again if it's back.
    /// Whether any was.
    pub(super) fn forget<'a>(&mut self, gone: impl IntoIterator<Item = &'a PathBuf>) -> bool {
        // A folder's subfolders sort right after it.
        let mut dead = BTreeSet::new();
        for g in gone {
            for set in [&self.applied.flat, &self.applied.recursive] {
                dead.extend(set.range::<PathBuf, _>(g..).take_while(|p| p.starts_with(g)).cloned());
            }
        }
        if dead.is_empty() {
            return false;
        }
        let mut paths = self.w.paths_mut();
        for p in dead {
            let _ = paths.remove(&p);
            self.applied.flat.remove(&p);
            self.applied.recursive.remove(&p);
        }
        if let Err(e) = paths.commit() {
            tracing::warn!("cannot update the watches: {e}");
        }
        true
    }
}

/// Watches `p` in `paths`' batch, unless the watch limit was hit (`full`, or `watched` reached
/// the test knob `max`).
fn add(
    paths: &mut dyn notify::PathsMut,
    full: &mut bool,
    watched: usize,
    max: Option<usize>,
    p: &Path,
    mode: RecursiveMode,
) -> bool {
    if *full {
        return false;
    }
    let res = match max {
        Some(max) if watched >= max => Err(notify::Error::new(notify::ErrorKind::MaxFilesWatch)),
        _ => paths.add(p, mode),
    };
    match res {
        Ok(()) => true,
        // A directory removed since it was listed (a deleted untracked folder, a checkout).
        Err(notify::Error { kind: notify::ErrorKind::PathNotFound, .. }) => {
            tracing::debug!("not watching {} (gone)", p.display());
            false
        }
        Err(notify::Error { kind: notify::ErrorKind::MaxFilesWatch, .. }) => {
            tracing::warn!(
                "the inotify watch limit is reached ({watched} watches in this repo): changes may be missed, so status is re-read on every refresh (raise fs.inotify.max_user_watches)"
            );
            *full = true;
            false
        }
        Err(e) => {
            tracing::warn!("cannot watch {}: {e}", p.display());
            false
        }
    }
}

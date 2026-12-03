//! What to watch: the plan of directories (`plan_capped`, from the tracked and the untracked
//! files), and the watches in place (`Watches`).

use super::classify::WatchedWorktree;
use super::{Backend, MAX_FLAT_DIRS};
use crate::status::{EntryKind, parse_porcelain_v2};
use notify::{RecursiveMode, Watcher};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WatchPlan {
    pub recursive: BTreeSet<PathBuf>,
    pub flat: BTreeSet<PathBuf>,
    /// Some directories were left out (past the cap, or a worktree whose index can't be read).
    pub truncated: bool,
}

impl WatchPlan {
    pub(super) fn len(&self) -> usize {
        self.recursive.len() + self.flat.len()
    }
}

/// Adds `rel`'s parent directories (under `root`, which is always in `dirs`) to `dirs`.
fn add_parents(dirs: &mut BTreeSet<PathBuf>, root: &Path, mut rel: PathBuf) {
    while rel.pop() && !rel.as_os_str().is_empty() {
        if !dirs.insert(root.join(&rel)) {
            break;
        }
    }
}

/// The worktree root and every directory holding a tracked file (from that worktree's index).
fn tracked_dirs(root: &Path) -> Option<BTreeSet<PathBuf>> {
    let repo = gix::open(root).ok()?;
    let index = repo.index_or_empty().ok()?;
    let mut dirs = BTreeSet::from([root.to_path_buf()]);
    for entry in index.entries() {
        // A path that isn't one on this system (ill-formed UTF-8 on Windows) has no folder to watch.
        let Ok(path) = gix::path::from_bstr(entry.path(&index)) else { continue };
        add_parents(&mut dirs, root, path.into_owned());
    }
    Some(dirs)
}

/// Every directory under `root` holding an untracked (not ignored) file in a status output.
pub(super) fn untracked_dirs(root: &Path, raw: &[u8]) -> BTreeSet<PathBuf> {
    let mut dirs = BTreeSet::new();
    for e in parse_porcelain_v2(raw).into_iter().filter(|e| e.kind == EntryKind::Untracked) {
        add_parents(&mut dirs, root, PathBuf::from(e.path));
    }
    dirs
}

pub fn plan(common_dir: &Path, worktrees: &[WatchedWorktree]) -> WatchPlan {
    plan_capped(common_dir, worktrees, MAX_FLAT_DIRS)
}

/// `plan` with at most `cap` flat watches; the rest are left out (`truncated`), never replaced
/// by a recursive watch of a whole worktree (which would walk its ignored trees too).
pub(super) fn plan_capped(common_dir: &Path, worktrees: &[WatchedWorktree], cap: usize) -> WatchPlan {
    let mut p = WatchPlan::default();
    p.flat.insert(common_dir.to_path_buf());
    let linked = common_dir.join("worktrees");
    if linked.is_dir() {
        p.flat.insert(linked);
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
    for w in worktrees {
        let Some(dirs) = tracked_dirs(&w.root) else {
            p.truncated = true;
            continue;
        };
        for d in dirs {
            if p.flat.len() >= cap {
                p.truncated = true;
                break;
            }
            p.flat.insert(d);
        }
    }
    p
}

/// The inotify watches actually in place.
pub(super) struct Watches {
    pub(super) w: Backend,
    pub(super) applied: WatchPlan,
    pub(super) max: Option<usize>,
    /// inotify's watch limit was hit: no more watches are added.
    pub(super) full: bool,
}

impl Watches {
    /// Unwatches what `next` drops and watches what it adds (until the limit, if hit), as one
    /// batch: FSEvents (macOS) restarts its stream once per batch rather than once per path.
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
            return;
        }
        let Self { w, applied, max, full } = self;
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
    }

    /// Folders were deleted or renamed away: their watches (and their subfolders') died with
    /// them, so they're dropped here, and the next `sync` watches a folder again if it's back.
    pub(super) fn forget<'a>(&mut self, gone: impl IntoIterator<Item = &'a PathBuf>) {
        let gone: Vec<&PathBuf> = gone.into_iter().collect();
        let dead: Vec<PathBuf> = self
            .applied
            .flat
            .iter()
            .chain(&self.applied.recursive)
            .filter(|p| gone.iter().any(|g| p.starts_with(g)))
            .cloned()
            .collect();
        if dead.is_empty() {
            return;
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

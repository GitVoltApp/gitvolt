//! What a changed path means (`classify`), and which events matter (`relevant`).

use crate::events::ChangeKind;
use notify::event::{AccessKind, AccessMode, CreateKind, EventKind, ModifyKind, RemoveKind};
use std::path::{Path, PathBuf};

/// One worktree being watched; both paths canonical.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedWorktree {
    pub root: PathBuf,
    /// Its git directory: the common dir for the main worktree, `<common>/worktrees/<name>` for a
    /// linked one.
    pub git_dir: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Classified {
    pub kind: ChangeKind,
    /// Index into the worktree list: whose HEAD, index or files changed.
    pub worktree: Option<usize>,
}

pub(super) fn is_lock(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n.to_string_lossy().ends_with(".lock"))
}

/// What a changed path means, or `None` for paths that don't matter (lock files, objects,
/// `FETCH_HEAD`, reflogs other than the stash's, anything under a worktree's `.git`).
pub fn classify(path: &Path, common_dir: &Path, worktrees: &[WatchedWorktree]) -> Option<Classified> {
    if is_lock(path) {
        return None;
    }
    let by_git_dir = |g: &Path| worktrees.iter().position(|w| w.git_dir == g);
    if let Ok(rel) = path.strip_prefix(common_dir) {
        // `/`-separated, as git names them (Windows spells the path with `\`).
        let rel = crate::platform::fs::to_git_path(rel);
        let c = |kind, worktree| Some(Classified { kind, worktree });
        return match rel.as_str() {
            "HEAD" => c(ChangeKind::Head, by_git_dir(common_dir)),
            "index" => c(ChangeKind::Index, by_git_dir(common_dir)),
            "packed-refs" => c(ChangeKind::Refs, None),
            "config" => c(ChangeKind::Config, None),
            "refs/stash" | "logs/refs/stash" => c(ChangeKind::Stash, None),
            r if r.starts_with("refs/") => c(ChangeKind::Refs, None),
            r if r.starts_with("worktrees/") => {
                let mut parts = r.splitn(3, '/').skip(1);
                let (name, file) = (parts.next()?, parts.next()?);
                let owner = by_git_dir(&common_dir.join("worktrees").join(name));
                match file {
                    "HEAD" => c(ChangeKind::Head, owner),
                    "index" => c(ChangeKind::Index, owner),
                    f if is_state_file(f) => c(ChangeKind::State, owner),
                    _ => None,
                }
            }
            r if is_state_file(r) => c(ChangeKind::State, by_git_dir(common_dir)),
            _ => None,
        };
    }
    let (i, w) = worktrees
        .iter()
        .enumerate()
        .filter(|(_, w)| path.starts_with(&w.root))
        .max_by_key(|(_, w)| w.root.as_os_str().len())?;
    let rel = path.strip_prefix(&w.root).ok()?;
    if rel.components().next().is_some_and(|c| c.as_os_str() == ".git") {
        return None;
    }
    Some(Classified { kind: ChangeKind::Worktree, worktree: Some(i) })
}

/// A file whose presence is a worktree's in-progress state.
fn is_state_file(rel: &str) -> bool {
    matches!(rel, "MERGE_HEAD" | "CHERRY_PICK_HEAD" | "REVERT_HEAD" | "REBASE_HEAD")
        || ["rebase-merge", "rebase-apply"].iter().any(|d| rel == *d || rel.starts_with(&format!("{d}/")))
}

/// Of the accesses, only a write matters (FSEvents and ReadDirectoryChangesW report no reads,
/// and the Linux backend doesn't subscribe to them). Nor does a lock file's own creation, write
/// or deletion (`classify` ignores it): a `git status` in a terminal takes and drops
/// `index.lock` on every run, and those never wake the loop.
pub(super) fn relevant(ev: &notify::Event) -> bool {
    let file_only = matches!(
        ev.kind,
        EventKind::Create(CreateKind::File)
            | EventKind::Remove(RemoveKind::File)
            | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_))
            | EventKind::Access(_)
    );
    if file_only && !ev.paths.is_empty() && ev.paths.iter().all(|p| is_lock(p)) {
        return false;
    }
    match ev.kind {
        EventKind::Access(AccessKind::Close(AccessMode::Write)) => true,
        EventKind::Access(_) => false,
        _ => true,
    }
}

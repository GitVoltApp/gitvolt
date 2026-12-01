//! Active-tab file watcher. inotify via `notify`; events are classified into change
//! kinds, debounced (150 ms, at most 1 s while events keep coming), and worktree-level changes are
//! confirmed with a status digest, so ignored-file churn and GitVolt's own reads never reach the
//! UI.
//!
//! Instead of one recursive watch per worktree, this watches every tracked
//! directory non-recursively (from the worktree's index), plus every directory holding an
//! untracked, non-ignored file (from the last status), `.git` and `.git/worktrees` (flat),
//! `.git/refs` (recursive) and each linked worktree's gitdir. Ignored trees like `node_modules`
//! or `vendor` would otherwise eat the inotify watch limit. Past `MAX_FLAT_DIRS` directories, or
//! once inotify's own limit is hit, the watch is *degraded*: it keeps reporting what it does see,
//! but its status cache is no longer trusted, so every graph build re-reads status. On macOS,
//! FSEvents is given only the plan's outermost folders and events are sorted by the plan here
//! (`covered`): its watches are all recursive, and thousands of them are slow to match.
//!
//! When the window gets the focus back, `recheck` compares the refs/HEAD snapshot (and the shown
//! worktree's index) with what the watcher last saw, in case an event was missed.
//!
//! Never triggering itself: reads (GitVolt's, git's, an editor's) only open files, which the
//! Linux backend (`inotify`) doesn't even subscribe to, so they never wake it; `git status` runs
//! with `GIT_OPTIONAL_LOCKS=0` and `git diff` with `diff.autoRefreshIndex=false`, so neither
//! rewrites the index; `worktree`/`index` are only reported when a status digest actually changed.
//! An overflow of the kernel queue arriving while (or just after) the watcher ran its own status
//! is its own doing and is dropped, and any other overflow reports only what a status digest or
//! a refs/HEAD/stash/config snapshot shows changed.

use crate::api::{Api, RepoHandle};
use crate::error::{GbError, GbErrorKind};
use crate::events::{AppEvent, ChangeKind, EventBus};
use crate::git::GitCli;
use crate::payload::BlobSource;
use crate::diff::wip_lists;
use crate::snapshot::{WipCache, WipEntry, WipLists};
use crate::status::{parse_porcelain_v2, status_raw_refreshing, EntryKind};
use crate::write::queue::RefreshPermit;
use crate::worktree::{list_worktrees, Worktree};
use notify::event::{AccessKind, AccessMode, CreateKind, EventKind, ModifyKind, RemoveKind, RenameMode};
use notify::{RecursiveMode, Watcher};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod covered;
#[cfg(target_os = "linux")]
mod inotify;
#[cfg(target_os = "linux")]
type Backend = inotify::QuietInotify;
#[cfg(target_os = "macos")]
type Backend = covered::Covered<notify::RecommendedWatcher>;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
type Backend = notify::RecommendedWatcher;

pub const DEBOUNCE: Duration = Duration::from_millis(150);
pub const MAX_WAIT: Duration = Duration::from_secs(1);
pub const MAX_FLAT_DIRS: usize = 20_000;
/// A worktree whose same files alone keep changing (a growing log, a file rewritten in a loop):
/// after two quick runs, its status is read at most this often until another path changes.
pub const STREAM_INTERVAL: Duration = Duration::from_secs(2);
/// How long the same-files back-off remembers a run: a write later than this is a fresh change.
const STREAM_WINDOW: Duration = Duration::from_secs(3);
/// A worktree the tab doesn't show (only its WIP counts are visible): its file changes are read
/// at most this often while they keep coming, and once more when they stop.
pub const INACTIVE_INTERVAL: Duration = Duration::from_secs(5);
/// Lost events call for a full rescan (every worktree's status, the refs): at most one this
/// often, the others since folded into one at its end, so a burst of them (FSEvents under heavy
/// churn) can't run them back to back.
pub const RESCAN_INTERVAL: Duration = Duration::from_secs(3);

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

fn is_lock(path: &Path) -> bool {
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
    let (i, w) = worktrees.iter().enumerate().filter(|(_, w)| path.starts_with(&w.root)).max_by_key(|(_, w)| w.root.as_os_str().len())?;
    let rel = path.strip_prefix(&w.root).ok()?;
    if rel.components().next().is_some_and(|c| c.as_os_str() == ".git") {
        return None;
    }
    Some(Classified { kind: ChangeKind::Worktree, worktree: Some(i) })
}


/// A file whose presence is a worktree's in-progress state.
fn is_state_file(rel: &str) -> bool {
    matches!(rel, "MERGE_HEAD" | "CHERRY_PICK_HEAD" | "REVERT_HEAD" | "REBASE_HEAD") || ["rebase-merge", "rebase-apply"].iter().any(|d| rel == *d || rel.starts_with(&format!("{d}/")))
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WatchPlan {
    pub recursive: BTreeSet<PathBuf>,
    pub flat: BTreeSet<PathBuf>,
    /// Some directories were left out (past the cap, or a worktree whose index can't be read).
    pub truncated: bool,
}

impl WatchPlan {
    fn len(&self) -> usize {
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
fn untracked_dirs(root: &Path, raw: &[u8]) -> BTreeSet<PathBuf> {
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
fn plan_capped(common_dir: &Path, worktrees: &[WatchedWorktree], cap: usize) -> WatchPlan {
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

/// A snapshot of the non-worktree state an overflow may have hidden changes to: refs (loose and
/// packed, but not the stash), the stash (ref and reflog), the config, and every HEAD.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct GitState {
    refs: u64,
    stash: u64,
    config: u64,
    heads: u64,
    state: u64,
    /// Per worktree root: the commit its HEAD resolves to, which its status compares the index
    /// with. A commit or reset on the checked-out branch moves it without touching HEAD.
    tips: BTreeMap<PathBuf, Option<String>>,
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
                let packed = packed.get_or_init(|| std::fs::read_to_string(common_dir.join("packed-refs")).ok()).as_deref()?;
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

fn git_state(common_dir: &Path, worktrees: &[WatchedWorktree]) -> GitState {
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
                for f in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "REBASE_HEAD", "rebase-merge/head-name", "rebase-merge/msgnum", "rebase-apply/next"] {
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
type IndexStat = (u64, std::time::SystemTime);

fn index_stat(file: &Path) -> Option<IndexStat> {
    let m = std::fs::metadata(file).ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// The worktrees in both snapshots whose HEAD now resolves to another commit.
fn moved_tips(old: &GitState, new: &GitState) -> Vec<PathBuf> {
    new.tips.iter().filter(|(root, tip)| old.tips.get(*root).is_some_and(|was| was != *tip)).map(|(root, _)| root.clone()).collect()
}

fn changed_kinds(old: &GitState, new: &GitState) -> BTreeSet<ChangeKind> {
    [(old.refs != new.refs, ChangeKind::Refs), (old.stash != new.stash, ChangeKind::Stash), (old.config != new.config, ChangeKind::Config), (old.heads != new.heads, ChangeKind::Head), (old.state != new.state, ChangeKind::State)]
        .into_iter()
        .filter_map(|(changed, k)| changed.then_some(k))
        .collect()
}

/// Test knobs (the defaults are production's).
#[derive(Debug, Clone)]
struct Tuning {
    max_flat: usize,
    /// Act as if inotify's watch limit (ENOSPC) were this many watches.
    max_watches: Option<usize>,
    /// Queue an overflow after every status read, as a huge repo's own reads would.
    overflow_after_status: bool,
    /// While set, the watcher's WIP-list computations fail.
    fail_lists: Option<Arc<AtomicBool>>,
    /// While set, the backend's events are lost (as FSEvents' were behind a busy queue).
    deaf: Option<Arc<AtomicBool>>,
    /// Each full rescan takes this much longer (a big repository's take seconds).
    slow_rescan: Option<Duration>,
}

impl Default for Tuning {
    fn default() -> Self {
        Self { max_flat: MAX_FLAT_DIRS, max_watches: None, overflow_after_status: false, fail_lists: None, deaf: None, slow_rescan: None }
    }
}

/// Computes a watched worktree's WIP file lists and keeps them: a `fileList` for a covered
/// worktree whose lists aren't kept yet (they're computed lazily: `ready` never waits for
/// numstat). From the status the watcher last read (its first pass, say), which is current
/// while it covers the worktree, else from a status read now. Stamped as that read, so it
/// never replaces newer lists.
pub(crate) async fn read_and_keep_lists(handle: &gix::ThreadSafeRepository, cli: &GitCli, wip: &WipCache, root: &Path) -> Result<WipLists, GbError> {
    let (stamp, raw) = match wip.kept_raw(root) {
        Some(kept) => kept,
        None => {
            let read = wip.read_status(cli, root, wip.now(), true).await?;
            (read.stamp, read.raw)
        }
    };
    let permit = wip.refresh_permit();
    keep_lists(handle, cli, wip, root, stamp, &raw, permit.as_ref()).await
}

/// `read_and_keep_lists` after a write, under its lock, from a status of its own: the write's
/// own reads may refresh the index (nothing else of GitVolt's writes meanwhile). The status is
/// handed back for the watcher to absorb (`WatchHold::absorb`).
pub(crate) async fn keep_lists_after_write(handle: &gix::ThreadSafeRepository, cli: &GitCli, wip: &WipCache, root: &Path, write: &crate::write::queue::WriteGuard) -> Result<(WipLists, AbsorbedRead), GbError> {
    let permit = RefreshPermit::Writer(write);
    let stamp = wip.stamp();
    let started = Instant::now();
    let index = crate::status::index_digest(root);
    let raw = Arc::new(status_raw_refreshing(cli, root, Some(&permit)).await?);
    wip.put_raw(root, stamp, raw.clone());
    let lists = keep_lists(handle, cli, wip, root, stamp, &raw, Some(&permit)).await?;
    let digest = lists.digest;
    Ok((lists, AbsorbedRead { digest, raw, index, started }))
}

/// The lists from status `raw` (read under `stamp`), kept.
async fn keep_lists(handle: &gix::ThreadSafeRepository, cli: &GitCli, wip: &WipCache, root: &Path, stamp: u64, raw: &[u8], permit: Option<&RefreshPermit<'_>>) -> Result<WipLists, GbError> {
    let entry = WipEntry::from_raw(raw);
    let (staged, unstaged) = wip_lists(handle, cli, root, parse_porcelain_v2(raw), &HashMap::new(), permit).await?;
    let lists = WipLists::new(stamp, entry.digest, staged, unstaged);
    wip.put_lists(root, lists.clone());
    Ok(lists)
}

/// The line counts of `lists`' untracked files (unstaged additions with no old side, read from
/// the worktree) not in `written`: `wip_lists` reuses them.
fn untracked_counts(lists: &WipLists, written: Option<&BTreeSet<String>>) -> HashMap<String, Option<u32>> {
    lists
        .unstaged
        .files
        .iter()
        .filter(|f| f.status == "A" && f.old == BlobSource::Absent && matches!(f.new, BlobSource::Worktree { .. }))
        .filter(|f| written.is_none_or(|w| !w.contains(&f.path)))
        .map(|f| (f.path.clone(), f.additions))
        .collect()
}

/// The inotify watches actually in place.
struct Watches {
    w: Backend,
    applied: WatchPlan,
    max: Option<usize>,
    /// inotify's watch limit was hit: no more watches are added.
    full: bool,
}

impl Watches {
    /// Unwatches what `next` drops and watches what it adds (until the limit, if hit), as one
    /// batch: FSEvents (macOS) restarts its stream once per batch rather than once per path.
    fn sync(&mut self, next: &WatchPlan) {
        let gone: Vec<PathBuf> = self.applied.recursive.difference(&next.recursive).chain(self.applied.flat.difference(&next.flat)).cloned().collect();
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
    fn forget<'a>(&mut self, gone: impl IntoIterator<Item = &'a PathBuf>) {
        let gone: Vec<&PathBuf> = gone.into_iter().collect();
        let dead: Vec<PathBuf> = self.applied.flat.iter().chain(&self.applied.recursive).filter(|p| gone.iter().any(|g| p.starts_with(g))).cloned().collect();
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
fn add(paths: &mut dyn notify::PathsMut, full: &mut bool, watched: usize, max: Option<usize>, p: &Path, mode: RecursiveMode) -> bool {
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

/// Of the accesses, only a write matters (FSEvents and ReadDirectoryChangesW report no reads,
/// and the Linux backend doesn't subscribe to them). Nor does a lock file's own creation, write
/// or deletion (`classify` ignores it): a `git status` in a terminal takes and drops
/// `index.lock` on every run, and those never wake the loop.
fn relevant(ev: &notify::Event) -> bool {
    let file_only = matches!(
        ev.kind,
        EventKind::Create(CreateKind::File) | EventKind::Remove(RemoveKind::File) | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_)) | EventKind::Access(_)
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

#[derive(Clone)]
pub struct WatchSpec {
    pub repo: u32,
    /// The repository, for the WIP file lists the watcher keeps.
    pub handle: gix::ThreadSafeRepository,
    /// Where `git worktree list` runs when the worktrees change.
    pub workdir: PathBuf,
    pub common_dir: PathBuf,
    pub worktrees: Vec<WatchedWorktree>,
    /// What the sidebar last listed of the worktrees' submodules (`ChangeKind::Submodules`).
    pub submodules: Arc<crate::submodules::Seen>,
}

#[derive(Default)]
struct Batch {
    kinds: BTreeSet<ChangeKind>,
    /// Roots of the worktrees whose status must be re-read.
    status: BTreeSet<PathBuf>,
    /// Per worktree root: the paths (relative, as status prints them) written in it. A write to
    /// a path status already lists can change its WIP lists' line counts without changing status.
    touched: HashMap<PathBuf, BTreeSet<String>>,
    /// The kernel queue overflowed: events were lost.
    overflow: bool,
    /// How, as the backend told (FSEvents says whether the kernel or the user side dropped them).
    lost: Option<String>,
    /// The window got the focus back: compare the refs/HEAD snapshot (and the shown worktree's
    /// index) with what the watcher last saw (`RepoWatcher::recheck`).
    recheck: bool,
    /// A linked worktree was added or removed (`<common>/worktrees/<name>`).
    topology: bool,
    /// Folders deleted or renamed away.
    gone: Vec<PathBuf>,
    /// Paths removed that may have been folders (Windows doesn't say which): their watches, if
    /// any, are dropped like `gone`'s, but nothing else changes.
    vanished: Vec<PathBuf>,
    /// Roots whose HEAD or index changed: read at once, never throttled.
    urgent: BTreeSet<PathBuf>,
    /// Roots whose HEAD changed.
    heads: BTreeSet<PathBuf>,
    /// Per worktree root: when its latest file change arrived.
    arrived: HashMap<PathBuf, Instant>,
    /// Per worktree root: when its latest HEAD or index change arrived.
    indexed: HashMap<PathBuf, Instant>,
}

/// A worktree's file changes waiting for their turn (`Loop::schedule`).
struct Deferred {
    due: Instant,
    touched: BTreeSet<String>,
}

/// A worktree's last status read.
struct LastRun {
    at: Instant,
    /// The paths written that it was for.
    touched: BTreeSet<String>,
    /// How many runs in a row before it were for those same paths only, within `STREAM_WINDOW`.
    streak: u32,
}

impl Batch {
    fn is_empty(&self) -> bool {
        self.kinds.is_empty() && !self.overflow && !self.recheck && !self.topology && self.gone.is_empty() && self.vanished.is_empty()
    }

    fn add(&mut self, ev: &notify::Event, at: Instant, spec: &WatchSpec) {
        if ev.need_rescan() {
            self.overflow = true;
            self.lost.get_or_insert_with(|| ev.info().unwrap_or("event queue overflow").to_string());
            return;
        }
        let linked = spec.common_dir.join("worktrees");
        for (i, p) in ev.paths.iter().enumerate() {
            let gone = match ev.kind {
                EventKind::Remove(RemoveKind::Folder) | EventKind::Modify(ModifyKind::Name(RenameMode::From)) => true,
                // Windows can't tell a removed folder from a file; inotify always says which.
                EventKind::Remove(RemoveKind::Any) => {
                    self.vanished.push(p.clone());
                    false
                }
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => i == 0,
                _ => false,
            };
            if gone {
                self.gone.push(p.clone());
            }
            // Windows reports a folder as modified when anything in it changes (its last-write
            // time), even an ignored `target/` under a watched folder; inotify doesn't. The
            // change itself, where it matters, comes as its own event.
            if cfg!(windows) && matches!(ev.kind, EventKind::Modify(ModifyKind::Any | ModifyKind::Metadata(_))) && p.is_dir() {
                continue;
            }
            if *p == linked || p.parent() == Some(linked.as_path()) {
                self.topology = true;
                continue;
            }
            if let Some(c) = classify(p, &spec.common_dir, &spec.worktrees) {
                self.kinds.insert(c.kind);
                if matches!(c.kind, ChangeKind::Worktree | ChangeKind::Index | ChangeKind::Head)
                    && let Some(i) = c.worktree
                {
                    let root = &spec.worktrees[i].root;
                    self.status.insert(root.clone());
                    let when = if c.kind == ChangeKind::Worktree { &mut self.arrived } else { &mut self.indexed };
                    when.insert(root.clone(), at);
                    if c.kind != ChangeKind::Worktree {
                        self.urgent.insert(root.clone());
                    }
                    if c.kind == ChangeKind::Head {
                        self.heads.insert(root.clone());
                    }
                    if c.kind == ChangeKind::Worktree
                        && let Ok(rel) = p.strip_prefix(root)
                    {
                        self.touched.entry(root.clone()).or_default().insert(crate::platform::fs::to_git_path(rel));
                    }
                }
            }
        }
    }
}

/// Collects `first` and every event after it until `DEBOUNCE` passes quietly, or `MAX_WAIT`
/// after `first`, each with when it arrived, leaving out those that are `own` when they arrive
/// (an overflow the watcher's own status read caused, judged then, not once the batch is
/// complete). `None` once stopped (or the watcher is gone).
async fn gather(first: (notify::Event, Instant), rx: &mut mpsc::UnboundedReceiver<notify::Event>, stop: &CancellationToken, own: impl Fn(&notify::Event) -> bool) -> Option<Vec<(notify::Event, Instant)>> {
    let mut events = vec![first];
    let started = Instant::now();
    loop {
        let deadline = (Instant::now() + DEBOUNCE).min(started + MAX_WAIT);
        tokio::select! {
            _ = stop.cancelled() => return None,
            _ = tokio::time::sleep_until(deadline) => return Some(events),
            ev = rx.recv() => {
                let ev = ev?;
                if !own(&ev) {
                    events.push((ev, Instant::now()));
                }
            }
        }
    }
}

/// What the watch loop and its `RepoWatcher` share.
struct Shared {
    serial: u64,
    wakeups: AtomicU64,
    degraded: AtomicBool,
    /// Events were lost and their rescan is held back (`RESCAN_INTERVAL`): until it runs, the
    /// status cache may miss changes.
    lost: AtomicBool,
    /// How many inotify watches are in place.
    watches: AtomicUsize,
    /// `WatchHold`s alive (writes running): events are gathered, not reported.
    holds: AtomicUsize,
    released: tokio::sync::Notify,
    /// What the last write left for the loop to take as its own baseline.
    absorbed: std::sync::Mutex<Absorbed>,
    /// The common dir and the worktrees, for `absorb_git` (set at launch, kept by `respec`).
    layout: std::sync::Mutex<(PathBuf, Vec<WatchedWorktree>)>,
}

#[derive(Default)]
struct Absorbed {
    reads: HashMap<PathBuf, AbsorbedRead>,
    git: Option<GitState>,
}

/// A write's own status of a worktree, after its last git command.
#[derive(Clone)]
pub(crate) struct AbsorbedRead {
    pub digest: u64,
    pub raw: Arc<Vec<u8>>,
    /// The index's entries just before it (`status::index_digest`).
    pub index: Option<u64>,
    /// When it started: it saw every change made before.
    pub started: Instant,
}

/// A write in progress. While one lives, the watcher reports
/// nothing. On release, what it gathered meanwhile is judged against what the write absorbed,
/// so only changes the write didn't make (and didn't report itself) reach the UI.
pub(crate) struct WatchHold {
    shared: Arc<Shared>,
}

impl WatchHold {
    /// `root`'s status after the write (the write's own status read).
    pub(crate) fn absorb(&self, root: PathBuf, read: AbsorbedRead) {
        self.shared.absorbed.lock().expect("absorbed poisoned").reads.insert(root, read);
    }

    /// The refs/HEAD/stash/config snapshot as the write left it.
    pub(crate) fn absorb_git(&self) {
        let (common, worktrees) = self.shared.layout.lock().expect("layout poisoned").clone();
        let state = git_state(&common, &worktrees);
        self.shared.absorbed.lock().expect("absorbed poisoned").git = Some(state);
    }
}

impl Drop for WatchHold {
    fn drop(&mut self) {
        if self.shared.holds.fetch_sub(1, Ordering::SeqCst) == 1 {
            // A stored permit if the loop isn't waiting yet: it never misses the release.
            self.shared.released.notify_one();
        }
    }
}

/// The live watch of one repository. Dropping it stops the watch (no event is emitted after the
/// drop returns, except one already being sent) and withdraws its status-cache coverage.
pub struct RepoWatcher {
    shared: Arc<Shared>,
    stop: CancellationToken,
    /// Becomes `true` once the first pass (a status of every worktree) is done.
    ready: watch::Receiver<bool>,
    wip: Arc<WipCache>,
    #[cfg_attr(not(test), allow(dead_code))]
    inject: mpsc::UnboundedSender<notify::Event>,
    /// `recheck` requests, each answered once the loop has handled it.
    recheck: mpsc::UnboundedSender<oneshot::Sender<()>>,
}

/// The loop's ends of a `RepoWatcher` made before its watch is set up.
struct Handles {
    shared: Arc<Shared>,
    stop: CancellationToken,
    ready: watch::Sender<bool>,
    tx: mpsc::UnboundedSender<notify::Event>,
    rx: mpsc::UnboundedReceiver<notify::Event>,
    recheck: mpsc::UnboundedReceiver<oneshot::Sender<()>>,
}

impl RepoWatcher {
    pub(crate) fn hold(&self) -> WatchHold {
        self.shared.holds.fetch_add(1, Ordering::SeqCst);
        WatchHold { shared: self.shared.clone() }
    }

    fn pending(wip: Arc<WipCache>) -> (Self, Handles) {
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let shared = Arc::new(Shared { serial: SERIAL.fetch_add(1, Ordering::Relaxed), wakeups: AtomicU64::new(0), degraded: AtomicBool::new(false), lost: AtomicBool::new(false), watches: AtomicUsize::new(0), holds: AtomicUsize::new(0), released: tokio::sync::Notify::new(), absorbed: Default::default(), layout: std::sync::Mutex::new((PathBuf::new(), Vec::new())) });
        let stop = CancellationToken::new();
        let (ready_tx, ready) = watch::channel(false);
        let (tx, rx) = mpsc::unbounded_channel();
        let (recheck, rechecks) = mpsc::unbounded_channel();
        let w = Self { shared: shared.clone(), stop: stop.clone(), ready, wip, inject: tx.clone(), recheck };
        (w, Handles { shared, stop, ready: ready_tx, tx, rx, recheck: rechecks })
    }

    /// Checks what an event may have been missed for (the window got the focus back): the
    /// refs/HEAD/stash/config snapshot against the watcher's last one, and the shown worktree's
    /// index against its last status (a stat, and its entries only if that moved). Whatever
    /// moved is handled as a change: reported, and the status of each worktree whose HEAD now
    /// resolves elsewhere (or of the shown one, its index or HEAD changed) read again. Nothing
    /// moved runs no git. What's returned resolves once it's handled; `None` before the first
    /// pass is done (which reads everything anyway).
    fn recheck(&self) -> Option<oneshot::Receiver<()>> {
        if !*self.ready.borrow() {
            return None;
        }
        let (tx, rx) = oneshot::channel();
        self.recheck.send(tx).ok()?;
        Some(rx)
    }

    /// Blocking (index reads and inotify setup): call from `spawn_blocking` inside a tokio
    /// runtime (the watch loop is `tokio::spawn`ed).
    pub fn start(spec: WatchSpec, cli: GitCli, wip: Arc<WipCache>, bus: EventBus) -> Result<Self, GbError> {
        Self::start_tuned(spec, cli, wip, bus, Tuning::default())
    }

    fn start_tuned(spec: WatchSpec, cli: GitCli, wip: Arc<WipCache>, bus: EventBus, tuning: Tuning) -> Result<Self, GbError> {
        let (w, handles) = Self::pending(wip.clone());
        launch(spec, cli, wip, bus, handles, tuning)?;
        Ok(w)
    }

    /// Waits for the first pass: after it, the WIP cache is current and every later change is
    /// reported (or the watch has ended).
    pub async fn ready(&self) {
        let _ = self.ready.clone().wait_for(|r| *r).await;
    }

    /// Some directories aren't watched (past `MAX_FLAT_DIRS`, or inotify's limit was hit).
    pub fn degraded(&self) -> bool {
        self.shared.degraded.load(Ordering::SeqCst)
    }

    /// Whether its status cache may stand in for status reads: set up, and not degraded.
    pub fn trusted(&self) -> bool {
        *self.ready.borrow() && !self.degraded() && !self.shared.lost.load(Ordering::SeqCst)
    }

    /// How many debounced batches of relevant events this watch has handled (tests use it to
    /// prove GitVolt's own reads don't even wake it).
    pub fn wakeups(&self) -> u64 {
        self.shared.wakeups.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    fn watches_len(&self) -> usize {
        self.shared.watches.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    fn inject(&self, ev: notify::Event) {
        self.inject.send(ev).unwrap();
    }
}

impl Drop for RepoWatcher {
    fn drop(&mut self) {
        self.stop.cancel();
        self.wip.uncover(self.shared.serial);
    }
}

/// The usable worktrees of a `git worktree list`, with canonical paths (blocking: opens each).
fn watched_worktrees(list: &[Worktree]) -> Vec<WatchedWorktree> {
    list.iter()
        .filter(|w| !w.bare && !w.prunable && w.path.is_dir())
        .filter_map(|w| {
            let git_dir = crate::platform::fs::canonicalize(gix::open(&w.path).ok()?.git_dir()).ok()?;
            Some(WatchedWorktree { root: crate::platform::fs::canonicalize(&w.path).ok()?, git_dir })
        })
        .collect()
}

/// Sets up inotify for `spec` and spawns the watch loop (blocking; see `RepoWatcher::start`).
fn launch(spec: WatchSpec, cli: GitCli, wip: Arc<WipCache>, bus: EventBus, h: Handles, tuning: Tuning) -> Result<(), GbError> {
    let (tx, deaf) = (h.tx.clone(), tuning.deaf.clone());
    let handler = move |res: notify::Result<notify::Event>| match res {
        Ok(_) if deaf.as_ref().is_some_and(|d| d.load(Ordering::SeqCst)) => {}
        Ok(ev) if relevant(&ev) => {
            let _ = tx.send(ev);
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("file watcher: {e}"),
    };
    let w = Backend::new(handler, notify::Config::default()).map_err(|e| GbError::new(GbErrorKind::Io, format!("file watcher: {e}")))?;
    let base = plan_capped(&spec.common_dir, &spec.worktrees, tuning.max_flat);
    let mut watches = Watches { w, applied: WatchPlan::default(), max: tuning.max_watches, full: false };
    watches.sync(&base);
    let truncated = if base.truncated { format!(", truncated at {} (changes in the rest are missed)", tuning.max_flat) } else { String::new() };
    tracing::info!(
        "watching {}: {} worktree(s), {} folders flat and {} recursive{truncated}",
        spec.workdir.display(),
        spec.worktrees.len(),
        base.flat.len(),
        base.recursive.len()
    );
    h.shared.watches.store(watches.applied.len(), Ordering::SeqCst);
    *h.shared.layout.lock().expect("layout poisoned") = (spec.common_dir.clone(), spec.worktrees.clone());
    let git = git_state(&spec.common_dir, &spec.worktrees);
    let armed = wip.now();
    let state = Loop {
        armed,
        truncated: base.truncated,
        base,
        watches,
        untracked: HashMap::new(),
        digests: HashMap::new(),
        git,
        spec,
        cli,
        wip,
        bus,
        stop: h.stop,
        shared: h.shared,
        tuning,
        inject: h.tx,
        quiet_until: Instant::now(),
        trusted: false,
        deferred: HashMap::new(),
        runs: HashMap::new(),
        indexes: HashMap::new(),
        index_stats: HashMap::new(),
        last_rescan: None,
        held_rescan: None,
    };
    tokio::spawn(state.run(h.rx, h.recheck, h.ready));
    Ok(())
}

struct Loop {
    spec: WatchSpec,
    watches: Watches,
    /// The tracked-directory plan, recomputed after HEAD, index or worktree-list changes.
    base: WatchPlan,
    /// The last `rewatch` left directories out.
    truncated: bool,
    /// Per worktree root: the directories holding untracked files, from its last status.
    untracked: HashMap<PathBuf, BTreeSet<PathBuf>>,
    /// Per worktree root: the digest of this watcher's own last status read. Changes are judged
    /// against these, never against the shared cache (which graph builds write too).
    digests: HashMap<PathBuf, u64>,
    git: GitState,
    cli: GitCli,
    wip: Arc<WipCache>,
    bus: EventBus,
    stop: CancellationToken,
    shared: Arc<Shared>,
    tuning: Tuning,
    inject: mpsc::UnboundedSender<notify::Event>,
    /// An overflow before this is the watcher's own doing (its status reads open every file).
    quiet_until: Instant,
    /// The last `update_trust` found the watch whole (not degraded).
    trusted: bool,
    /// Per worktree root: file changes held back (`schedule`).
    deferred: HashMap<PathBuf, Deferred>,
    /// Per worktree root: its last status read.
    runs: HashMap<PathBuf, LastRun>,
    /// Per worktree root: its index's entries (`status::index_digest`) just before its last
    /// status read.
    indexes: HashMap<PathBuf, u64>,
    /// Per worktree root: its index file's stat just before its last status read, for `recheck`
    /// (which reads the entries only when this moved).
    index_stats: HashMap<PathBuf, Option<IndexStat>>,
    /// When the last full rescan (lost events) ran.
    last_rescan: Option<Instant>,
    /// A rescan held back until `RESCAN_INTERVAL` after the last one: when, and what lost events.
    held_rescan: Option<(Instant, String)>,
    /// `WipCache::now` once the watches were in place: a status read stamped later sees what
    /// changed before the watch, so the first pass may share it.
    armed: u64,
}

impl Loop {
    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<notify::Event>, mut rechecks: mpsc::UnboundedReceiver<oneshot::Sender<()>>, ready: watch::Sender<bool>) {
        if self.stop.is_cancelled() {
            return;
        }
        // The first pass: watch the untracked directories, and report a worktree whose status
        // changed since the graph last read it (between that build and this watch starting).
        // Which of its files or index changed is unknown, so it reports both kinds.
        let all: BTreeSet<PathBuf> = self.roots().collect();
        let changed = self.refresh_status(&all, true, &HashMap::new(), true).await;
        let mut kinds = BTreeSet::from([ChangeKind::Worktree, ChangeKind::Index]);
        if self.submodules_changed(&all).await {
            kinds.insert(ChangeKind::Submodules);
        }
        self.emit(kinds, changed);
        self.update_trust();
        self.quiet_until = Instant::now() + DEBOUNCE;
        let _ = ready.send(true);
        loop {
            // Events, or the turn of changes held back.
            let due = self.deferred.values().map(|d| d.due).chain(self.held_rescan.as_ref().map(|(at, _)| *at)).min();
            let turn = async {
                match due {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            // Each answered once handled (dropped unanswered if there was nothing to do).
            let mut replies = Vec::new();
            let first = tokio::select! {
                _ = self.stop.cancelled() => return,
                _ = turn => None,
                Some(reply) = rechecks.recv() => {
                    replies.push(reply);
                    None
                }
                ev = rx.recv() => match ev { Some(e) => Some(e), None => return },
            };
            // Each with when it arrived.
            let mut events = Vec::new();
            if let Some(first) = first {
                if self.own_overflow(&first) {
                    continue;
                }
                let Some(gathered) = gather((first, Instant::now()), &mut rx, &self.stop, |ev| self.own_overflow(ev)).await else { return };
                events = gathered;
            }
            if !self.wait_released(&mut rx, &mut events).await {
                return;
            }
            // Before the batch is judged: a write's reads are this watcher's last ones now.
            let absorbed = self.take_absorbed();
            let mut batch = Batch::default();
            for (ev, at) in events.iter().filter(|(ev, _)| !self.own_overflow(ev)) {
                batch.add(ev, *at, &self.spec);
            }
            self.pace_rescans(&mut batch);
            let rescan = batch.overflow;
            let woke = !batch.is_empty();
            while let Ok(reply) = rechecks.try_recv() {
                replies.push(reply);
            }
            batch.recheck = !replies.is_empty();
            self.drop_refresh_writes(&mut batch);
            self.schedule(&mut batch);
            if batch.is_empty() {
                continue;
            }
            if woke {
                self.shared.wakeups.fetch_add(1, Ordering::SeqCst);
            }
            self.handle(batch, absorbed).await;
            if rescan {
                if let Some(slow) = self.tuning.slow_rescan {
                    tokio::time::sleep(slow).await;
                }
                // Spaced from its end: a rescan that takes longer than the interval can't be
                // followed by another at once.
                self.last_rescan = Some(Instant::now());
            }
            self.update_trust();
            self.quiet_until = Instant::now() + DEBOUNCE;
            for reply in replies {
                let _ = reply.send(());
            }
        }
    }

    fn roots(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.spec.worktrees.iter().map(|w| w.root.clone())
    }

    /// Watched worktrees whose directory no longer exists.
    fn vanished(&self) -> Vec<PathBuf> {
        self.roots().filter(|r| !r.is_dir()).collect()
    }

    /// At most one full rescan per `RESCAN_INTERVAL`: lost events sooner are held back, to be
    /// rescanned once at its end (a held rescan whose turn came joins `batch`).
    fn pace_rescans(&mut self, batch: &mut Batch) {
        let now = Instant::now();
        if self.held_rescan.as_ref().is_some_and(|(at, _)| *at <= now)
            && let Some((_, lost)) = self.held_rescan.take()
        {
            batch.overflow = true;
            batch.lost.get_or_insert(lost);
        }
        if !batch.overflow {
            return;
        }
        if let Some(last) = self.last_rescan
            && now < last + RESCAN_INTERVAL
        {
            tracing::debug!("holding back a rescan until {RESCAN_INTERVAL:?} after the last one");
            let lost = batch.lost.take().unwrap_or_else(|| "event queue overflow".to_string());
            batch.overflow = false;
            if self.held_rescan.is_none() {
                self.held_rescan = Some((last + RESCAN_INTERVAL, lost));
                // Changes may go unseen until it runs.
                self.update_trust();
            }
            return;
        }
        self.held_rescan = None;
    }

    fn own_overflow(&self, ev: &notify::Event) -> bool {
        // FSEvents never reports reads: what it dropped was never the watcher's doing.
        let own = !cfg!(target_os = "macos") && ev.need_rescan() && Instant::now() < self.quiet_until;
        if own {
            tracing::debug!("dropping an event-queue overflow caused by the watcher's own status read");
        }
        own
    }

    /// The worktree the tab shows (the last graph's `active`, else the one opened).
    fn active(&self) -> PathBuf {
        self.wip.active().unwrap_or_else(|| crate::platform::fs::canonicalize(&self.spec.workdir).unwrap_or_else(|_| self.spec.workdir.clone()))
    }

    /// Whether `root`'s same files alone keep changing: its last run was for the same paths as
    /// the one before it, recently, and `touched` (with what's held back) is no more than those.
    fn streaming(&self, root: &Path, touched: &BTreeSet<String>, now: Instant) -> bool {
        let Some(last) = self.runs.get(root) else { return false };
        let held = self.deferred.get(root).map(|d| &d.touched);
        last.streak >= 1 && now.duration_since(last.at) < STREAM_WINDOW && !touched.is_empty() && touched.iter().all(|p| last.touched.contains(p) || held.is_some_and(|h| h.contains(p)))
    }

    /// An index change that left its entries as this watcher's last read found them is a
    /// refresh's write (GitVolt's own reads refresh the index, as git does): it can't change
    /// what status says, so it neither calls for a status nor hurries one.
    fn drop_refresh_writes(&self, batch: &mut Batch) {
        if batch.overflow {
            return;
        }
        let indexed: Vec<PathBuf> = batch.urgent.difference(&batch.heads).cloned().collect();
        let mut kept = false;
        for root in indexed {
            if self.indexes.get(&root).is_some_and(|d| crate::status::index_digest(&root) == Some(*d)) {
                batch.urgent.remove(&root);
                batch.indexed.remove(&root);
                if !batch.touched.contains_key(&root) {
                    batch.status.remove(&root);
                }
            } else {
                kept = true;
            }
        }
        if !kept && batch.heads.is_empty() {
            batch.kinds.remove(&ChangeKind::Index);
        }
    }

    /// Holds back file changes that needn't be read yet, and brings back those whose turn came.
    /// Changes to the shown worktree are read at once, unless only the same files keep changing
    /// (a growing log): then at most every `STREAM_INTERVAL`. Another worktree's (only its WIP
    /// counts show) are read at most every `INACTIVE_INTERVAL`. A HEAD or index change, or an
    /// overflow, is read at once, with whatever was held back for that worktree.
    fn schedule(&mut self, batch: &mut Batch) {
        let now = Instant::now();
        let active = self.active();
        for root in batch.status.clone() {
            let held = self.deferred.remove(&root);
            if !(batch.overflow || batch.urgent.contains(&root)) {
                let touched = batch.touched.get(&root).cloned().unwrap_or_default();
                let interval = if root != active {
                    INACTIVE_INTERVAL
                } else if self.streaming(&root, &touched, now) {
                    STREAM_INTERVAL
                } else {
                    Duration::ZERO
                };
                let ready = self.runs.get(&root).map_or(now, |r| r.at + interval);
                if ready > now {
                    batch.status.remove(&root);
                    batch.touched.remove(&root);
                    let mut d = held.unwrap_or(Deferred { due: ready, touched: BTreeSet::new() });
                    d.due = ready;
                    d.touched.extend(touched);
                    self.deferred.insert(root, d);
                    continue;
                }
            }
            if let Some(d) = held {
                batch.touched.entry(root).or_default().extend(d.touched);
            }
        }
        let due: Vec<PathBuf> = self.deferred.iter().filter(|(_, d)| d.due <= now).map(|(r, _)| r.clone()).collect();
        for root in due {
            if let Some(d) = self.deferred.remove(&root) {
                batch.touched.entry(root.clone()).or_default().extend(d.touched);
                batch.status.insert(root);
                batch.kinds.insert(ChangeKind::Worktree);
            }
        }
        // Only held-back file changes: nothing to do now.
        if batch.status.is_empty() && batch.kinds.iter().all(|k| *k == ChangeKind::Worktree) && !batch.overflow && !batch.topology && batch.gone.is_empty() {
            batch.kinds.clear();
        }
    }

    /// Notes a status read of each of `roots` starting now, for `streaming`.
    fn note_runs(&mut self, roots: &BTreeSet<PathBuf>, touched: &HashMap<PathBuf, BTreeSet<String>>) {
        let now = Instant::now();
        for root in roots {
            let touched = touched.get(root).cloned().unwrap_or_default();
            let streak = match self.runs.get(root) {
                Some(last) if now.duration_since(last.at) < STREAM_WINDOW && !touched.is_empty() && touched.is_subset(&last.touched) => last.streak + 1,
                _ => 0,
            };
            self.runs.insert(root.clone(), LastRun { at: now, touched, streak });
        }
    }

    /// While a write holds the watch, keeps gathering (each with when it arrived). `false` once
    /// stopped.
    async fn wait_released(&self, rx: &mut mpsc::UnboundedReceiver<notify::Event>, events: &mut Vec<(notify::Event, Instant)>) -> bool {
        while self.shared.holds.load(Ordering::SeqCst) > 0 {
            tokio::select! {
                _ = self.stop.cancelled() => return false,
                _ = self.shared.released.notified() => {}
                ev = rx.recv() => match ev {
                    Some(e) if self.own_overflow(&e) => {}
                    Some(e) => events.push((e, Instant::now())),
                    None => return false,
                },
            }
        }
        true
    }

    /// A finished write's status reads become this watcher's own last reads, and its git
    /// snapshot the baseline. Returns whether the git snapshot was replaced, and the reads.
    fn take_absorbed(&mut self) -> (bool, HashMap<PathBuf, AbsorbedRead>) {
        let a = std::mem::take(&mut *self.shared.absorbed.lock().expect("absorbed poisoned"));
        for (root, read) in &a.reads {
            self.digests.insert(root.clone(), read.digest);
            match read.index {
                Some(d) => self.indexes.insert(root.clone(), d),
                None => self.indexes.remove(root),
            };
        }
        let rebased = match a.git {
            Some(g) => {
                self.git = g;
                true
            }
            None => false,
        };
        (rebased, a.reads)
    }

    /// `absorbed`: what `take_absorbed` found for it.
    async fn handle(&mut self, batch: Batch, absorbed: (bool, HashMap<PathBuf, AbsorbedRead>)) {
        let (rebased, reads) = absorbed;
        self.watches.forget(batch.gone.iter().chain(&batch.vanished));
        let mut kinds = batch.kinds;
        let mut status = batch.status;
        let mut topology = BTreeSet::new();
        // A worktree whose directory was deleted without `git worktree remove` leaves
        // `.git/worktrees/<name>` in place, so the topology watch never fires for it; its own
        // events are all that tell. Reading its status would spawn git in a missing cwd.
        // They are dropped here, whether or not the worktrees can be re-listed (the directory
        // the repo was opened from may be the one that's gone), so the warning is given once.
        let vanished = self.vanished();
        if !vanished.is_empty() {
            self.forget_worktrees(&vanished).await;
            topology.extend(vanished.iter().map(|p| p.display().to_string()));
        }
        let mut replanned = true;
        if batch.topology || batch.overflow || !vanished.is_empty() {
            let (added, removed) = self.respec().await;
            status.extend(added.iter().cloned());
            topology.extend(added.union(&removed).map(|p| p.display().to_string()));
        } else if kinds.contains(&ChangeKind::Head) || kinds.contains(&ChangeKind::Index) {
            // A checkout may add or remove tracked directories.
            self.replan().await;
        } else {
            replanned = false;
        }
        let git_kinds = [ChangeKind::Refs, ChangeKind::Head, ChangeKind::Stash, ChangeKind::Config, ChangeKind::State];
        let mut next = None;
        if batch.overflow || batch.recheck || rebased || git_kinds.iter().any(|k| kinds.contains(k)) {
            let (c, w) = (self.spec.common_dir.clone(), self.spec.worktrees.clone());
            next = tokio::task::spawn_blocking(move || git_state(&c, &w)).await.ok();
        }
        // A commit, reset or pull on a checked-out branch (with the git CLI, say) moves the commit
        // its worktree's status compares with, though neither its HEAD nor its index entries
        // need change: read it again, or the WIP row keeps what was just committed as staged.
        let moved = next.as_ref().map(|next| moved_tips(&self.git, next)).unwrap_or_default();
        status.extend(moved.iter().cloned());
        if batch.overflow {
            tracing::warn!("file events were lost ({}): re-reading the refs and every worktree's status", batch.lost.as_deref().unwrap_or("overflow"));
            status.extend(self.roots());
        }
        // What the focus check found that no event told: the shown worktree's index or HEAD
        // changed since its last status (its file changes aren't checked: that's a full status).
        let mut rechecked = None;
        if batch.recheck {
            let active = self.active();
            let head = next.as_ref().is_some_and(|n| n.heads != self.git.heads);
            if self.spec.worktrees.iter().any(|w| w.root == active) && !status.contains(&active) && (head || self.index_moved(&active).await) {
                kinds.insert(ChangeKind::Index);
                status.insert(active.clone());
                rechecked = Some(active);
            }
            // A checkout found here may add or remove tracked folders, as one an event told of.
            if !replanned && (head || rechecked.is_some() || !moved.is_empty()) {
                self.replan().await;
            }
        }
        // Gone worktrees (and any the re-listing couldn't drop) are never read.
        status.retain(|r| r.is_dir());
        // A worktree a write read after every event here arrived: that read saw what they
        // changed (its own echo, or an outside change it announced), so it stands in for the
        // watcher's. An event after it started (an outside change meanwhile) gets a read.
        if !batch.overflow {
            for (root, read) in reads {
                let last = batch.arrived.get(&root).max(batch.indexed.get(&root));
                if last.is_some_and(|at| *at < read.started) && status.remove(&root) {
                    self.untracked.insert(root.clone(), untracked_dirs(&root, &read.raw));
                }
            }
        }
        self.note_runs(&status, &batch.touched);
        let mut changed = self.refresh_status(&status, false, &batch.touched, batch.overflow).await;
        if let Some(next) = next {
            let found = changed_kinds(&self.git, &next);
            if batch.overflow || rebased || batch.recheck {
                // Lost events, a write's own changes, or a check: report only what the snapshot
                // shows changed.
                kinds.retain(|k| !git_kinds.contains(k));
                kinds.extend(found.iter().copied());
            }
            if batch.recheck && (!found.is_empty() || !moved.is_empty() || rechecked.is_some()) {
                tracing::info!(
                    "focus check: {found:?} changed with no file event; HEAD moved in {moved:?}; index re-read in {rechecked:?}"
                );
            } else if !found.is_empty() {
                tracing::debug!("git state changed: {found:?}; HEAD moved in {moved:?}");
            }
            self.git = next;
        }
        if !topology.is_empty() {
            kinds.extend([ChangeKind::Head, ChangeKind::Worktree]);
            changed.extend(topology);
        }
        if self.submodules_changed(&status).await {
            kinds.insert(ChangeKind::Submodules);
        }
        self.emit(kinds, changed);
    }

    /// Whether `root`'s index entries changed since its last status read: its file's stat, and
    /// only if that moved, its entries (a refresh's own write leaves them as they were).
    async fn index_moved(&mut self, root: &Path) -> bool {
        let Some(file) = self.spec.worktrees.iter().find(|w| w.root == root).map(|w| w.git_dir.join("index")) else { return false };
        let stat = index_stat(&file);
        if self.index_stats.get(root).is_some_and(|s| *s == stat) {
            return false;
        }
        let r = root.to_path_buf();
        let digest = tokio::task::spawn_blocking(move || crate::status::index_digest(&r)).await.ok().flatten();
        let moved = digest != self.indexes.get(root).copied();
        // Kept only when the entries match: else the status read that follows notes both (it
        // may be skipped, the index locked, and the next check must still see the change).
        if !moved {
            self.index_stats.insert(root.to_path_buf(), stat);
        }
        moved
    }

    /// The submodules of a worktree in `roots` (whose status was just read) changed since the
    /// sidebar listed them (`submodules::Seen::check`; a stat each without submodules).
    async fn submodules_changed(&self, roots: &BTreeSet<PathBuf>) -> bool {
        if roots.is_empty() {
            return false;
        }
        let (repo, workdir, seen) = (self.spec.handle.clone(), self.spec.workdir.clone(), self.spec.submodules.clone());
        let roots: Vec<PathBuf> = roots.iter().cloned().collect();
        tokio::task::spawn_blocking(move || {
            let here = crate::platform::fs::canonicalize(&workdir).unwrap_or(workdir);
            seen.check(&repo.to_thread_local(), &here, &roots)
        })
        .await
        .unwrap_or(false)
    }

    /// Re-lists the worktrees (one was added or removed) and re-plans the watches. Returns the
    /// roots added and removed.
    /// Stops watching worktrees whose directories are gone, with one warning each.
    async fn forget_worktrees(&mut self, gone: &[PathBuf]) {
        for v in gone {
            // Removing a worktree is routine (`git worktree remove`), not a problem.
            tracing::info!("the worktree directory {} was removed: no longer watching it", v.display());
            self.digests.remove(v);
            self.untracked.remove(v);
        }
        self.spec.worktrees.retain(|w| !gone.contains(&w.root));
        self.replan().await;
    }

    async fn respec(&mut self) -> (BTreeSet<PathBuf>, BTreeSet<PathBuf>) {
        // `git worktree list` runs from the directory the repo was opened from, which may be
        // the worktree that's gone: the common dir answers the same.
        let cwd = if self.spec.workdir.is_dir() { self.spec.workdir.clone() } else { self.spec.common_dir.clone() };
        let list = match list_worktrees(&cwd).await {
            Ok(list) => list,
            Err(e) => {
                tracing::warn!("couldn't re-list the worktrees: {e}");
                return Default::default();
            }
        };
        let Ok(next) = tokio::task::spawn_blocking(move || watched_worktrees(&list)).await else { return Default::default() };
        let old: BTreeSet<PathBuf> = self.roots().collect();
        let new: BTreeSet<PathBuf> = next.iter().map(|w| w.root.clone()).collect();
        let (added, removed): (BTreeSet<PathBuf>, BTreeSet<PathBuf>) = (new.difference(&old).cloned().collect(), old.difference(&new).cloned().collect());
        for r in &removed {
            self.digests.remove(r);
            self.untracked.remove(r);
        }
        self.spec.worktrees = next;
        *self.shared.layout.lock().expect("layout poisoned") = (self.spec.common_dir.clone(), self.spec.worktrees.clone());
        self.replan().await;
        (added, removed)
    }

    async fn replan(&mut self) {
        let (c, w, cap) = (self.spec.common_dir.clone(), self.spec.worktrees.clone(), self.tuning.max_flat);
        if let Ok(next) = tokio::task::spawn_blocking(move || plan_capped(&c, &w, cap)).await {
            self.base = next;
        }
    }

    /// Runs status for the worktrees `roots`, refreshing the cache and the untracked-directory
    /// watches, and their WIP file lists where they may have changed: none kept yet, the
    /// status changed, a path status lists was written (`touched`), or `relist` (an overflow).
    /// The `first` pass computes no lists (`ready` doesn't wait for numstat; the first read
    /// does, `read_and_keep_lists`). Lists are kept for the shown worktree, and for another one
    /// only while they're read (`WipCache::served`): an unread one's are dropped, not
    /// recomputed. Lists that can't be recomputed are dropped, never kept stale. Returns the canonical roots whose status or lists changed: against this watcher's
    /// own last read, or on the `first` pass, against the cache (what the graph last showed; a
    /// first read of an uncached worktree isn't a change).
    async fn refresh_status(&mut self, roots: &BTreeSet<PathBuf>, first: bool, touched: &HashMap<PathBuf, BTreeSet<String>>, relist: bool) -> BTreeSet<String> {
        // The lists read blobs (HEAD's side of a change), maybe from a pack fetched since.
        if crate::api::odb_nearly_full(&self.spec.handle)
            && let Ok(fresh) = gix::ThreadSafeRepository::open_opts(&self.spec.workdir, crate::api::open_options())
        {
            self.spec.handle = fresh;
        }
        let active = self.active();
        // Before the reads: an index written after this is a change to `recheck`.
        let stats: HashMap<PathBuf, Option<IndexStat>> = self.spec.worktrees.iter().filter(|w| roots.contains(&w.root)).map(|w| (w.root.clone(), index_stat(&w.git_dir.join("index")))).collect();
        let (cli, wip, handle, fail, active, armed) = (&self.cli, &self.wip, &self.spec.handle, &self.tuning.fail_lists, &active, self.armed);
        let reads = roots.iter().filter(|root| still_a_worktree(root) && !crate::status::checkout_pending(root) && !crate::status::index_locked(root)).map(|root| async move {
            // Only a read that file changes (or the first pass, or lost events) called for
            // refreshes the index: one an index change alone called for may be answering a
            // refresh's own write (git rewrites the index while an entry is racily clean), and
            // refreshing again would call for another.
            let refresh = first || relist || touched.contains_key(root);
            // The first pass shares a read that started once the watches were in place (a
            // graph build's); a later one needs a read that starts after the events it handles.
            let res = wip.read_status(cli, root, if first { armed } else { wip.now() }, refresh).await;
            let permit = if refresh { wip.refresh_permit() } else { None };
            // `None`: not recomputed. `Some(Err)`: recomputing failed.
            let mut lists = None;
            // Stale lists of a worktree nobody reads: dropped, not recomputed.
            let mut unread = false;
            if let Ok(crate::status::StatusRead { stamp, raw, .. }) = &res
                && !first
            {
                let digest = WipEntry::from_raw(raw).digest;
                let entries = parse_porcelain_v2(raw);
                let prev = wip.lists(root);
                let touched = touched.get(root);
                let written = touched.is_some_and(|t| entries.iter().any(|e| t.contains(&e.path) || e.orig_path.as_ref().is_some_and(|o| t.contains(o))));
                // Kept for the shown worktree (its WIP row selects at once), and for another one
                // only while its lists are read (its WIP row selected): the others get counts.
                let wanted = root == active || wip.served(root);
                let stale = relist || written || prev.as_ref().is_none_or(|p| p.digest != digest);
                if stale && !wanted {
                    unread = prev.is_some();
                } else if stale {
                    // After an overflow, which files were written is unknown: count them all.
                    let reuse = match &prev {
                        Some(p) if !relist => untracked_counts(p, touched),
                        _ => HashMap::new(),
                    };
                    let res = if fail.as_ref().is_some_and(|f| f.load(Ordering::SeqCst)) {
                        Err(GbError::other("test: WIP lists fail"))
                    } else {
                        wip_lists(handle, cli, root, entries, &reuse, permit.as_ref()).await
                    };
                    lists = Some(res.map(|(staged, unstaged)| (prev.map(|p| p.version), WipLists::new(*stamp, digest, staged, unstaged))));
                }
            }
            (root, res, lists, unread)
        });
        let mut changed = BTreeSet::new();
        for (root, res, lists, unread) in futures_util::future::join_all(reads).await {
            match res {
                Ok(crate::status::StatusRead { raw, index, before, .. }) => {
                    match index {
                        Some(d) => self.indexes.insert(root.clone(), d),
                        None => self.indexes.remove(root),
                    };
                    self.index_stats.insert(root.clone(), stats.get(root).copied().flatten());
                    let entry = WipEntry::from_raw(&raw);
                    let differs = if first { before.is_some_and(|b| b.digest != entry.digest) } else { self.digests.get(root) != Some(&entry.digest) };
                    let relisted = match lists {
                        Some(Ok((prev, next))) => {
                            let moved = prev.is_some_and(|v| v != next.version);
                            self.wip.put_lists(root, next);
                            moved
                        }
                        Some(Err(e)) => {
                            if still_a_worktree(root) {
                                tracing::warn!("WIP file lists failed for {}: {e}", root.display());
                            } else {
                                tracing::debug!("{} stopped being a worktree during its WIP file lists: {e}", root.display());
                            }
                            // Kept, they could still match the (unchanged) status: drop them.
                            let held = self.wip.lists(root).is_some();
                            self.wip.drop_lists(root);
                            held
                        }
                        None if unread => {
                            self.wip.drop_lists(root);
                            true
                        }
                        None => false,
                    };
                    if differs || (relisted && !first) {
                        changed.insert(root.display().to_string());
                    }
                    self.digests.insert(root.clone(), entry.digest);
                    self.untracked.insert(root.clone(), untracked_dirs(root, &raw));
                }
                Err(e) if still_a_worktree(root) => tracing::warn!("status failed for {}: {e}", root.display()),
                Err(e) => tracing::debug!("{} stopped being a worktree during its status: {e}", root.display()),
            }
            if self.tuning.overflow_after_status {
                let _ = self.inject.send(notify::Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan));
            }
        }
        self.rewatch();
        changed
    }

    /// Brings the watches in line with `base` plus the untracked directories (those not already
    /// under a recursive watch), up to the flat-watch cap.
    fn rewatch(&mut self) {
        let mut next = self.base.clone();
        let current: HashSet<PathBuf> = self.roots().collect();
        'dirs: for (root, dirs) in &self.untracked {
            if !current.contains(root) {
                continue;
            }
            for d in dirs {
                if next.flat.contains(d) || next.recursive.iter().any(|r| d.starts_with(r)) {
                    continue;
                }
                if next.flat.len() >= self.tuning.max_flat {
                    next.truncated = true;
                    break 'dirs;
                }
                next.flat.insert(d.clone());
            }
        }
        self.truncated = next.truncated;
        self.watches.sync(&next);
        self.shared.watches.store(self.watches.applied.len(), Ordering::SeqCst);
    }

    /// Covers the current worktrees in the status cache, or withdraws coverage while degraded
    /// (or stopped). Becoming degraded reports every worktree changed, so the UI drops the WIP
    /// lists it held: changes may now go unseen.
    fn update_trust(&mut self) {
        let degraded = self.watches.full || self.truncated;
        self.shared.degraded.store(degraded, Ordering::SeqCst);
        // A held rescan withdraws the coverage until it runs, without a report: it reports what
        // it finds.
        let lost = self.held_rescan.is_some();
        self.shared.lost.store(lost, Ordering::SeqCst);
        let whole = !degraded && !self.stop.is_cancelled();
        if whole && !lost {
            self.wip.cover(self.shared.serial, self.roots().collect());
        } else {
            self.wip.uncover(self.shared.serial);
            if self.trusted && !whole {
                self.emit(BTreeSet::from([ChangeKind::Worktree, ChangeKind::Index]), self.roots().map(|r| r.display().to_string()).collect());
            }
        }
        self.trusted = whole;
    }

    /// `repoChanged`, minus `worktree`/`index` unless some worktree's status changed. Nothing is
    /// sent once the watch has been stopped (an unwatch during a status read).
    fn emit(&self, mut kinds: BTreeSet<ChangeKind>, changed: BTreeSet<String>) {
        if changed.is_empty() {
            kinds.remove(&ChangeKind::Worktree);
            kinds.remove(&ChangeKind::Index);
        }
        if kinds.is_empty() || self.stop.is_cancelled() {
            return;
        }
        // The lists' versions, where they're current and covered (a degraded watch has none).
        let versions = changed.iter().filter_map(|w| Some((w.clone(), self.wip.fresh_lists(Path::new(w))?.version))).collect();
        self.bus.emit(AppEvent::RepoChanged { repo: self.spec.repo, kinds: kinds.into_iter().collect(), worktrees: changed.into_iter().collect(), versions });
    }
}

/// `root` still has its `.git` (a directory, or a linked worktree's file). `git worktree
/// remove` deletes it before the rest: a git command then run there finds no repository, and
/// `git diff --cached` even falls back to `--no-index`, failing with "unknown option `cached'".
/// Such a worktree is on its way out (`forget_worktrees`), not a failure.
fn still_a_worktree(root: &Path) -> bool {
    root.join(".git").exists()
}

impl Api {
    /// What to watch for `h`: its common dir and usable worktrees, canonical.
    async fn watch_spec(&self, id: u32, h: &RepoHandle) -> Result<WatchSpec, GbError> {
        let list = list_worktrees(&h.workdir).await?;
        let (repo, workdir, submodules) = (h.repo.clone(), h.workdir.clone(), self.submodules.clone());
        tokio::task::spawn_blocking(move || {
            let common_dir = crate::platform::fs::canonicalize(repo.to_thread_local().common_dir())?;
            Ok(WatchSpec { repo: id, handle: repo, workdir, common_dir, worktrees: watched_worktrees(&list), submodules })
        })
        .await
        .map_err(|e| GbError::other(format!("watcher setup failed: {e}")))?
    }

    /// Starts watching `id` (the active tab's repo); if it's already watched, waits
    /// for that watch to be ready. The watcher is registered before its setup, so an
    /// `unwatchRepo` arriving meanwhile (requests run concurrently) stops it rather than being
    /// overtaken by it. Returns once the first pass is done.
    pub(crate) async fn watch_repo(&self, id: u32) -> Result<(), GbError> {
        let h = self.handle(id)?;
        let (pending, handles) = RepoWatcher::pending(h.wip.clone());
        let (serial, stop, mut ready) = (pending.shared.serial, pending.stop.clone(), pending.ready.clone());
        let existing = {
            // Only the handle `repos` keeps: one let go (a late request's revive, nobody holding
            // it) would be watched until quit, feeding a cache its next open doesn't have
            // (`repo_holds.rs`). Under `repos`, so a let-go can't land between check and insert.
            let repos = self.repos.lock().expect("repos poisoned");
            if !repos.get(&id).is_some_and(|kept| Arc::ptr_eq(&kept.wip, &h.wip)) {
                tracing::warn!("not watching repository {id}: no tab holds it");
                return Ok(());
            }
            let mut watchers = self.watchers.lock().expect("watchers poisoned");
            match watchers.get(&id) {
                Some(w) => Some(w.ready.clone()),
                None => {
                    watchers.insert(id, pending);
                    None
                }
            }
        };
        if let Some(mut ready) = existing {
            let _ = ready.wait_for(|r| *r).await;
            return Ok(());
        }
        let setup = async {
            let spec = self.watch_spec(id, &h).await?;
            let (cli, wip, bus) = (self.cli.clone(), h.wip.clone(), self.bus.clone());
            tokio::task::spawn_blocking(move || if stop.is_cancelled() { Ok(()) } else { launch(spec, cli, wip, bus, handles, Tuning::default()) })
                .await
                .map_err(|e| GbError::other(format!("watcher setup failed: {e}")))?
        };
        if let Err(e) = setup.await {
            let mut watchers = self.watchers.lock().expect("watchers poisoned");
            if watchers.get(&id).is_some_and(|w| w.shared.serial == serial) {
                watchers.remove(&id);
            }
            return Err(e);
        }
        // Ends early (the sender is dropped) if it was unwatched meanwhile.
        let _ = ready.wait_for(|r| *r).await;
        Ok(())
    }

    /// The window got the focus back: `id`'s watcher checks for changes an event may have been
    /// missed for (`RepoWatcher::recheck`), and reports them as usual. Returns once done; a
    /// repository not watched (not the shown tab's) has nothing to check.
    pub(crate) async fn recheck_repo(&self, id: u32) {
        let done = self.watchers.lock().expect("watchers poisoned").get(&id).and_then(RepoWatcher::recheck);
        if let Some(done) = done {
            let _ = done.await;
        }
    }

    pub(crate) fn unwatch_repo(&self, id: u32) {
        let w = self.watchers.lock().expect("watchers poisoned").remove(&id);
        drop(w);
    }

    /// Waits for `id`'s watch, while one is being set up, to finish its first pass: a graph
    /// asked for meanwhile (a tab just opened or shown) reads the status cache that pass filled,
    /// rather than running a status of its own beside the watch's.
    pub(crate) async fn watch_settled(&self, id: u32) {
        let ready = self.watchers.lock().expect("watchers poisoned").get(&id).map(|w| w.ready.clone());
        if let Some(mut ready) = ready {
            // Ends early (the sender is dropped) if it's unwatched or fails meanwhile.
            let _ = ready.wait_for(|r| *r).await;
        }
    }

    /// Whether `id`'s status cache is kept fresh by a ready, non-degraded watcher. Only then may
    /// a graph build reuse it; otherwise it re-reads status.
    pub(crate) fn status_is_watched(&self, id: u32) -> bool {
        self.watchers.lock().expect("watchers poisoned").get(&id).is_some_and(RepoWatcher::trusted)
    }

    /// Ids of repos with a live watcher (normally just the active tab's), sorted.
    pub fn watched_repos(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self.watchers.lock().expect("watchers poisoned").keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    pub fn unwatch_all(&self) {
        let all = std::mem::take(&mut *self.watchers.lock().expect("watchers poisoned"));
        drop(all);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Api, Request};
    use crate::events::AppEvent;
    use crate::log::CommandLog;
    use crate::testing::{fixtures, isolated_git_env, TestRepo};
    use tokio::sync::broadcast;

    fn wt(root: &str, git_dir: &str) -> WatchedWorktree {
        WatchedWorktree { root: root.into(), git_dir: git_dir.into() }
    }

    #[test]
    fn a_merge_head_changes_the_state_digest() {
        let r = TestRepo::new();
        r.commit("c");
        let wts = [WatchedWorktree { root: r.path().to_path_buf(), git_dir: r.path().join(".git") }];
        let before = git_state(&r.path().join(".git"), &wts);
        std::fs::write(r.path().join(".git/MERGE_HEAD"), "x\n").unwrap();
        let after = git_state(&r.path().join(".git"), &wts);
        assert_eq!(changed_kinds(&before, &after), [ChangeKind::State].into_iter().collect());
    }

    /// A terminal's `git status` takes and drops `index.lock` on every run: none of it reaches
    /// the loop. Renaming a lock into place, a folder named `*.lock`, and an overflow still do.
    #[test]
    fn lock_files_alone_are_not_relevant() {
        let ev = |kind, paths: &[&str]| paths.iter().fold(notify::Event::new(kind), |e, p| e.add_path(PathBuf::from(p)));
        let lock = "/r/.git/index.lock";
        for kind in [EventKind::Create(CreateKind::File), EventKind::Access(AccessKind::Close(AccessMode::Write)), EventKind::Modify(ModifyKind::Data(notify::event::DataChange::Any)), EventKind::Remove(RemoveKind::File)] {
            assert!(!relevant(&ev(kind, &[lock])), "{kind:?}");
        }
        assert!(relevant(&ev(EventKind::Access(AccessKind::Close(AccessMode::Write)), &["/r/.git/index"])));
        assert!(relevant(&ev(EventKind::Modify(ModifyKind::Name(RenameMode::Both)), &[lock, "/r/.git/index"])));
        assert!(relevant(&ev(EventKind::Remove(RemoveKind::Folder), &["/r/build.lock"])));
        assert!(relevant(&overflow()));
    }

    #[test]
    fn classifies_git_dir_and_worktree_paths() {
        let c = Path::new("/r/.git");
        let wts = [wt("/r", "/r/.git"), wt("/w/hotfix", "/r/.git/worktrees/hotfix"), wt("/r/nested-wt", "/r/.git/worktrees/nested")];
        let k = |p: &str| classify(Path::new(p), c, &wts).map(|x| (x.kind, x.worktree));
        assert_eq!(k("/r/.git/HEAD"), Some((ChangeKind::Head, Some(0))));
        assert_eq!(k("/r/.git/index"), Some((ChangeKind::Index, Some(0))));
        assert_eq!(k("/r/.git/refs/heads/main"), Some((ChangeKind::Refs, None)));
        assert_eq!(k("/r/.git/packed-refs"), Some((ChangeKind::Refs, None)));
        assert_eq!(k("/r/.git/refs/stash"), Some((ChangeKind::Stash, None)));
        assert_eq!(k("/r/.git/logs/refs/stash"), Some((ChangeKind::Stash, None)));
        assert_eq!(k("/r/.git/config"), Some((ChangeKind::Config, None)));
        assert_eq!(k("/r/.git/MERGE_HEAD"), Some((ChangeKind::State, Some(0))));
        assert_eq!(k("/r/.git/rebase-merge"), Some((ChangeKind::State, Some(0))));
        assert_eq!(k("/r/.git/rebase-merge/msgnum"), Some((ChangeKind::State, Some(0))));
        assert_eq!(k("/r/.git/worktrees/hotfix/CHERRY_PICK_HEAD"), Some((ChangeKind::State, Some(1))));
        assert_eq!(k("/r/.git/worktrees/hotfix/rebase-apply/next"), Some((ChangeKind::State, Some(1))));
        assert_eq!(k("/r/.git/MERGE_MSG"), None, "the message alone isn't a state change");
        assert_eq!(k("/r/.git/worktrees/hotfix/HEAD"), Some((ChangeKind::Head, Some(1))));
        assert_eq!(k("/r/.git/worktrees/hotfix/index"), Some((ChangeKind::Index, Some(1))));
        assert_eq!(k("/r/.git/index.lock"), None);
        assert_eq!(k("/r/.git/refs/heads/main.lock"), None);
        assert_eq!(k("/r/.git/objects/ab/cdef"), None);
        assert_eq!(k("/r/.git/FETCH_HEAD"), None);
        assert_eq!(k("/r/.git/logs/HEAD"), None);
        assert_eq!(k("/r/src/a.php"), Some((ChangeKind::Worktree, Some(0))));
        assert_eq!(k("/w/hotfix/src/a.php"), Some((ChangeKind::Worktree, Some(1))));
        assert_eq!(k("/r/nested-wt/x"), Some((ChangeKind::Worktree, Some(2))), "longest root wins");
        assert_eq!(k("/w/hotfix/.git"), None);
        assert_eq!(k("/elsewhere/x"), None);
    }

    #[test]
    fn plans_flat_watches_on_tracked_dirs_only() {
        let r = TestRepo::new();
        r.write("src/deep/a.txt", "a\n");
        r.write("top.txt", "t\n");
        r.git(&["add", "."]);
        r.git(&["commit", "-q", "-m", "c"]);
        std::fs::create_dir_all(r.path().join("node_modules/pkg")).unwrap();
        let root = crate::platform::fs::canonicalize(r.path()).unwrap();
        let common = root.join(".git");
        let p = plan(&common, &[WatchedWorktree { root: root.clone(), git_dir: common.clone() }]);
        assert!(p.flat.contains(&root) && p.flat.contains(&root.join("src")) && p.flat.contains(&root.join("src/deep")));
        assert!(p.flat.contains(&common));
        assert!(p.recursive.contains(&common.join("refs")));
        assert!(!p.flat.iter().any(|d| d.starts_with(root.join("node_modules"))), "untracked trees aren't watched");
    }

    fn api() -> Api {
        Api::new(crate::git::GitCli::new(Arc::new(CommandLog::new(2000))).with_env(isolated_git_env()), None)
    }

    async fn call(api: &Api, v: serde_json::Value) -> serde_json::Value {
        api.dispatch(serde_json::from_value::<Request>(v).unwrap()).await.unwrap()
    }

    async fn watched(r: &TestRepo) -> (Api, u32, broadcast::Receiver<AppEvent>) {
        let api = api();
        let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"].as_u64().unwrap() as u32;
        call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
        call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}})).await;
        let rx = api.subscribe();
        (api, id, rx)
    }

    async fn next_change(rx: &mut broadcast::Receiver<AppEvent>, within: Duration) -> Option<(Vec<ChangeKind>, Vec<String>)> {
        tokio::time::timeout(within, async {
            loop {
                if let Ok(AppEvent::RepoChanged { kinds, worktrees, .. }) = rx.recv().await {
                    return (kinds, worktrees);
                }
            }
        })
        .await
        .ok()
    }

    fn wakeups(api: &Api, id: u32) -> u64 {
        api.watchers.lock().unwrap().get(&id).expect("watched").wakeups()
    }

    fn canonical(p: &Path) -> String {
        crate::platform::fs::canonicalize(p).unwrap().display().to_string()
    }

    /// An index change says `submodules` only when it changed what the sidebar listed (a
    /// gitlink unstaged in a terminal), not for an ordinary file staged.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_index_change_says_submodules_only_for_a_gitlink() {
        let r = TestRepo::new();
        fixtures::submodules(&r);
        let (api, id, mut rx) = watched(&r).await;
        call(&api, serde_json::json!({"method": "sidebar", "params": {"repo": id}})).await;
        r.write("notes.txt", "n\n");
        r.git(&["add", "notes.txt"]);
        let (kinds, _) = next_change(&mut rx, Duration::from_secs(10)).await.expect("the stage reported");
        assert!(kinds.contains(&ChangeKind::Index) && !kinds.contains(&ChangeKind::Submodules), "{kinds:?}");
        r.git(&["rm", "-q", "--cached", "vendor/parser"]);
        let (kinds, _) = next_change(&mut rx, Duration::from_secs(10)).await.expect("the unstage reported");
        assert!(kinds.contains(&ChangeKind::Submodules), "{kinds:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn worktree_edits_emit_repo_changed_with_the_worktree() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (_api, _id, mut rx) = watched(&r).await;
        r.write("brand-new.txt", "x\n");
        let (kinds, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
        assert!(kinds.contains(&ChangeKind::Worktree), "{kinds:?}");
        assert_eq!(wts, vec![canonical(r.path())]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn linked_worktree_edits_name_that_worktree() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (_api, _id, mut rx) = watched(&r).await;
        std::fs::write(r.root().join("wt-hotfix").join("added.txt"), "x\n").unwrap();
        let (_, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
        assert_eq!(wts, vec![canonical(&r.root().join("wt-hotfix"))]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ref_changes_emit_refs() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (_api, _id, mut rx) = watched(&r).await;
        r.git(&["branch", "made-outside"]);
        let (kinds, _) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
        assert!(kinds.contains(&ChangeKind::Refs), "{kinds:?}");
    }

    /// `git add` rewrites the index and changes what status reports: `index` for that worktree.
    #[tokio::test(flavor = "multi_thread")]
    async fn staging_emits_index_for_the_worktree() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (_api, _id, mut rx) = watched(&r).await;
        r.git(&["add", "file_1.txt"]);
        let (kinds, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
        assert!(kinds.contains(&ChangeKind::Index), "{kinds:?}");
        assert_eq!(wts, vec![canonical(r.path())]);
    }

    /// Switching to a new branch at the same commit moves HEAD and adds a ref, but status is the
    /// same: `head` and `refs`, and no `worktree`/`index` (nor any worktree path).
    #[tokio::test(flavor = "multi_thread")]
    async fn head_moves_without_status_changes_emit_head_only() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (_api, _id, mut rx) = watched(&r).await;
        r.git(&["switch", "-q", "-c", "same-commit"]);
        let (kinds, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
        assert!(kinds.contains(&ChangeKind::Head) && kinds.contains(&ChangeKind::Refs), "{kinds:?}");
        assert!(!kinds.contains(&ChangeKind::Worktree) && !kinds.contains(&ChangeKind::Index), "{kinds:?}");
        assert!(wts.is_empty(), "{wts:?}");
    }

    /// GitVolt's own status reads report nothing. One that refreshes the index rewrites it, but
    /// its entries are as they were: the watcher runs no status for that.
    #[tokio::test(flavor = "multi_thread")]
    async fn own_status_reads_emit_nothing() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, mut rx) = watched(&r).await;
        for _ in 0..3 {
            call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null, "rescan": true}})).await;
        }
        let m = mark(&api);
        assert!(next_change(&mut rx, Duration::from_millis(1500)).await.is_none(), "GitVolt's own reads must not trigger events");
        assert_eq!(ran_after(&api, m), Vec::<String>::new(), "GitVolt's own status reads must not make the watcher run git");
    }

    /// The WIP panel's reads (`git diff`, `check-attr`, the worktree file itself) on a
    /// stat-dirty tree: no event either, and no git process of the watcher's.
    #[tokio::test(flavor = "multi_thread")]
    async fn own_diff_reads_emit_nothing() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        // Stat-dirty but unchanged: a plain `git diff` would refresh (rewrite) the index here.
        let tracked = r.path().join("file_0.txt");
        let same = std::fs::read(&tracked).unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        std::fs::write(&tracked, &same).unwrap();
        let (api, id, mut rx) = watched(&r).await;
        let wt = canonical(r.path());
        for _ in 0..2 {
            for staged in [false, true] {
                call(&api, serde_json::json!({"method": "fileList", "params": {"repo": id, "spec": {"kind": "wip", "worktree": wt, "staged": staged}}})).await;
            }
            call(
                &api,
                serde_json::json!({"method": "diffContents", "params": {"repo": id, "path": "file_1.txt", "old": {"kind": "absent"}, "new": {"kind": "worktree", "worktree": wt}, "force": false}}),
            )
            .await;
        }
        let m = mark(&api);
        assert!(next_change(&mut rx, Duration::from_millis(1500)).await.is_none(), "GitVolt's own diff reads must not trigger events");
        assert_eq!(ran_after(&api, m), Vec::<String>::new(), "GitVolt's own diff reads must not make the watcher run git");
    }

    /// Reads from outside (an editor, a build, git reading refs and objects): every file in the
    /// worktree and the git dir opened, read and listed, over and over, and git's read-only
    /// commands run. No event, no wakeup, no status run; a write after them is still reported.
    #[tokio::test(flavor = "multi_thread")]
    async fn reading_files_wakes_nothing() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, mut rx) = watched(&r).await;
        // The watch's first status refreshes the index (a write, so a wakeup): let it land first.
        assert!(next_change(&mut rx, Duration::from_millis(1500)).await.is_none());
        let woken = wakeups(&api, id);
        let ran = last_git(&api);
        fn read_all(dir: &Path) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                match e.file_type().unwrap().is_dir() {
                    true => read_all(&e.path()),
                    false => drop(std::fs::read(e.path()).unwrap()),
                }
            }
        }
        for _ in 0..20 {
            read_all(r.path());
        }
        for args in [&["log", "--oneline"][..], &["for-each-ref"], &["rev-parse", "HEAD"], &["cat-file", "-p", "HEAD"]] {
            r.git(args);
        }
        assert!(next_change(&mut rx, Duration::from_millis(1500)).await.is_none(), "reads must not trigger events");
        assert_eq!(wakeups(&api, id), woken, "reads must not even wake the watcher");
        assert_eq!(last_git(&api), ran, "no status run");
        r.write("file_0.txt", "changed\n");
        let (kinds, _) = next_change(&mut rx, Duration::from_secs(5)).await.expect("the write reported");
        assert!(kinds.contains(&ChangeKind::Worktree), "{kinds:?}");
    }

    /// The watcher's own status run (after a real change) must not start another: one change,
    /// then silence. (Its refresh may rewrite the index, which may wake it, to no effect.)
    #[tokio::test(flavor = "multi_thread")]
    async fn the_watchers_own_status_run_does_not_start_another() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, mut rx) = watched(&r).await;
        r.write("brand-new.txt", "x\n");
        next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
        let after = wakeups(&api, id);
        assert!(after >= 1, "the event came from a batch");
        let m = mark(&api);
        assert!(next_change(&mut rx, Duration::from_millis(1500)).await.is_none());
        assert_eq!(ran_after(&api, m), Vec::<String>::new(), "no git after the watcher's own status run");
        assert!(wakeups(&api, id) <= after + 1, "at most its refresh's index write");
    }

    /// Files created later inside a new, untracked (not ignored) folder are seen: the folder is
    /// watched once a status lists it.
    #[tokio::test(flavor = "multi_thread")]
    async fn new_files_in_an_untracked_folder_are_seen() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        r.write("newdir/first.txt", "x\n");
        // The first pass (status at watch start) lists newdir/first.txt, so newdir is watched.
        let (_api, _id, mut rx) = watched(&r).await;
        r.write("newdir/second.txt", "x\n");
        let (kinds, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
        assert!(kinds.contains(&ChangeKind::Worktree), "{kinds:?}");
        assert_eq!(wts, vec![canonical(r.path())]);
    }

    /// A change between the last graph build and the watch starting is still reported.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_change_before_the_watch_started_is_reported() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let api = api();
        let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"].as_u64().unwrap() as u32;
        call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
        r.write("while-inactive.txt", "x\n");
        let mut rx = api.subscribe();
        call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}})).await;
        let (kinds, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
        assert_eq!(kinds, vec![ChangeKind::Worktree, ChangeKind::Index]);
        assert_eq!(wts, vec![canonical(r.path())]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ignored_churn_emits_nothing() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        r.write(".gitignore", "build/\n");
        r.git(&["add", ".gitignore"]);
        r.git(&["commit", "-q", "-m", "ignore build"]);
        let (_api, _id, mut rx) = watched(&r).await;
        std::fs::create_dir_all(r.path().join("build")).unwrap();
        for i in 0..20 {
            std::fs::write(r.path().join("build").join(format!("out{i}.o")), "x").unwrap();
        }
        assert!(next_change(&mut rx, Duration::from_millis(1500)).await.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn bursts_are_debounced() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (_api, _id, mut rx) = watched(&r).await;
        for i in 0..30 {
            r.write(&format!("burst-{i}.txt"), "x\n");
        }
        assert!(next_change(&mut rx, Duration::from_secs(5)).await.is_some());
        let mut extra = 0;
        while next_change(&mut rx, Duration::from_millis(600)).await.is_some() {
            extra += 1;
        }
        assert!(extra <= 1, "30 writes produced {} events", extra + 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unwatch_stops_events_and_watch_is_idempotent() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, mut rx) = watched(&r).await;
        call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}})).await;
        assert_eq!(api.watched_repos(), vec![id]);
        call(&api, serde_json::json!({"method": "unwatchRepo", "params": {"repo": id}})).await;
        assert!(api.watched_repos().is_empty());
        r.write("after-unwatch.txt", "x\n");
        assert!(next_change(&mut rx, Duration::from_millis(1000)).await.is_none());
    }

    fn main_added(g: &serde_json::Value) -> u64 {
        let rows = g["rows"].as_array().unwrap();
        rows.iter().find_map(|r| r["wip"].as_object().filter(|w| w["worktreeName"].is_null()).map(|w| w["added"].as_u64().unwrap())).unwrap()
    }

    /// The status cache is trusted only while a watcher keeps it fresh: an unwatched repo's graph
    /// always re-reads status, a watched one's reflects the change
    /// the watcher saw.
    #[tokio::test(flavor = "multi_thread")]
    async fn graph_reuses_status_only_while_watched() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let api = api();
        let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"].as_u64().unwrap() as u32;
        let graph = serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}});
        assert_eq!(main_added(&call(&api, graph.clone()).await), 0);
        r.write("unwatched.txt", "x\n");
        assert_eq!(main_added(&call(&api, graph.clone()).await), 1, "no watcher: status is re-read");
        call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}})).await;
        let mut rx = api.subscribe();
        r.write("watched.txt", "x\n");
        next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
        assert_eq!(main_added(&call(&api, graph).await), 2, "the watcher refreshed the cache");
    }

    /// What the UI shows of the main worktree's WIP: the graph's WIP row and both file lists,
    /// without the lists' cache version.
    async fn wip_view(api: &Api, id: u32, wt: &str) -> serde_json::Value {
        let graph = call(api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
        let row = graph["rows"].as_array().unwrap().iter().find_map(|r| r["wip"].as_object().filter(|w| w["worktreeName"].is_null()).cloned());
        let list = |staged: bool| call(api, serde_json::json!({"method": "fileList", "params": {"repo": id, "spec": {"kind": "wip", "worktree": wt, "staged": staged}}}));
        let (mut staged, mut unstaged) = (list(true).await, list(false).await);
        for l in [&mut staged, &mut unstaged] {
            l.as_object_mut().unwrap().remove("version");
        }
        serde_json::json!({"row": row, "staged": staged, "unstaged": unstaged})
    }

    /// Whatever a git command run outside GitVolt changes, the watched repo's WIP ends up as an
    /// unwatched one reads it fresh. Each command here changes what status says while leaving
    /// some of the watcher's triggers alone: a commit or `reset --soft` moves only the branch
    /// HEAD names (and rewrites the index with the same entries), `update-ref` only the branch.
    #[tokio::test(flavor = "multi_thread")]
    async fn git_commands_run_outside_leave_the_wip_as_a_fresh_read_has_it() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (watched_api, id, _rx) = watched(&r).await;
        let fresh_api = api();
        let fresh = call(&fresh_api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"].as_u64().unwrap() as u32;
        let wt = canonical(r.path());
        let branch = r.git(&["symbolic-ref", "HEAD"]).trim().to_string();
        let steps: [(&str, &dyn Fn()); 9] = [
            ("add", &|| {
                r.write("staged.txt", "x\n");
                r.git(&["add", "staged.txt"]);
            }),
            ("commit", &|| drop(r.git(&["commit", "-q", "-m", "from the cli"]))),
            ("reset --soft", &|| drop(r.git(&["reset", "-q", "--soft", "HEAD~1"]))),
            ("commit again", &|| drop(r.git(&["commit", "-q", "-m", "again"]))),
            ("update-ref", &|| drop(r.git(&["update-ref", &branch, "HEAD~1"]))),
            ("reset", &|| drop(r.git(&["reset", "-q"]))),
            ("commit -a", &|| drop(r.git(&["commit", "-q", "-a", "-m", "all"]))),
            ("stash -u", &|| drop(r.git(&["stash", "push", "-q", "-u"]))),
            ("stash pop", &|| drop(r.git(&["stash", "pop", "-q"]))),
        ];
        let mut before = wip_view(&fresh_api, fresh, &wt).await;
        for (name, step) in steps {
            step();
            let want = wip_view(&fresh_api, fresh, &wt).await;
            assert_ne!(want, before, "{name}: the step changes what status says");
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let got = wip_view(&watched_api, id, &wt).await;
                if got == want {
                    break;
                }
                assert!(Instant::now() < deadline, "{name}: the watched WIP is stale\n got {got}\nwant {want}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            before = want;
        }
    }

    /// Requests run concurrently: an unwatch that lands while the watch is still being set up
    /// wins, and nothing stays watched.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_unwatch_during_setup_wins() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let api = api();
        let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"].as_u64().unwrap() as u32;
        let mut rx = api.subscribe();
        tokio::join!(call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}})), async {
            tokio::task::yield_now().await;
            call(&api, serde_json::json!({"method": "unwatchRepo", "params": {"repo": id}})).await
        });
        assert!(api.watched_repos().is_empty());
        r.write("after-unwatch.txt", "x\n");
        assert!(next_change(&mut rx, Duration::from_millis(1000)).await.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unwatch_all_clears_every_watcher() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, mut rx) = watched(&r).await;
        assert_eq!(api.watched_repos(), vec![id]);
        api.unwatch_all();
        assert!(api.watched_repos().is_empty());
        r.write("after-unwatch-all.txt", "x\n");
        assert!(next_change(&mut rx, Duration::from_millis(1000)).await.is_none(), "unwatch_all stops the events too");
    }

    /// `unwatchAll` (the UI's startup reset) stops every repo's watcher, and is a no-op with none.
    #[tokio::test(flavor = "multi_thread")]
    async fn unwatch_all_request_stops_every_watcher() {
        let (a, b) = (TestRepo::new(), TestRepo::new());
        fixtures::basic(&a);
        fixtures::basic(&b);
        let (api, first, mut rx) = watched(&a).await;
        let second = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": b.path()}})).await["id"].as_u64().unwrap() as u32;
        call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": second}})).await;
        assert_eq!(api.watched_repos(), vec![first, second]);
        assert!(call(&api, serde_json::json!({"method": "unwatchAll"})).await.is_null());
        assert!(api.watched_repos().is_empty());
        a.write("after-unwatch-all.txt", "x\n");
        b.write("after-unwatch-all.txt", "x\n");
        assert!(next_change(&mut rx, Duration::from_millis(1000)).await.is_none(), "no watcher reports a change");
        assert!(call(&api, serde_json::json!({"method": "unwatchAll"})).await.is_null(), "nothing watched: still null");
    }

    /// Starts a watcher with test `tuning` for an opened, graphed repo, as `watchRepo` would.
    async fn watched_tuned(r: &TestRepo, tuning: Tuning) -> (Api, u32, broadcast::Receiver<AppEvent>) {
        watched_tuned_at(r.path(), tuning).await
    }

    /// `watched_tuned`, the repository opened from `path` (a linked worktree's, say).
    async fn watched_tuned_at(path: &Path, tuning: Tuning) -> (Api, u32, broadcast::Receiver<AppEvent>) {
        let api = api();
        let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": path}})).await["id"].as_u64().unwrap() as u32;
        call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
        let h = api.handle(id).unwrap();
        let spec = api.watch_spec(id, &h).await.unwrap();
        let (cli, wip, bus) = (api.cli.clone(), h.wip.clone(), api.bus.clone());
        let w = tokio::task::spawn_blocking(move || RepoWatcher::start_tuned(spec, cli, wip, bus, tuning)).await.unwrap().unwrap();
        w.ready().await;
        api.watchers.lock().unwrap().insert(id, w);
        let rx = api.subscribe();
        (api, id, rx)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_hold_defers_changes_until_it_is_released() {
        let r = TestRepo::new();
        r.commit("c");
        let (api, id, mut rx) = watched(&r).await;
        let hold = with_watcher(&api, id, |w| w.hold());
        r.write("new.txt", "x\n");
        assert!(next_change(&mut rx, Duration::from_millis(700)).await.is_none(), "held while the write runs");
        drop(hold);
        let (kinds, worktrees) = next_change(&mut rx, Duration::from_secs(3)).await.expect("reported once released");
        assert!(kinds.contains(&ChangeKind::Worktree), "{kinds:?}");
        assert_eq!(worktrees, vec![canonical(r.path())]);
    }

    /// The write refreshed the cache itself, so the watcher's own pass
    /// afterwards finds nothing new.
    #[tokio::test(flavor = "multi_thread")]
    async fn what_a_write_absorbed_is_never_reported() {
        let r = TestRepo::new();
        let c = r.commit("c");
        let (api, id, mut rx) = watched(&r).await;
        let h = api.handle(id).unwrap();
        let hold = with_watcher(&api, id, |w| w.hold());
        r.write("new.txt", "x\n");
        r.git(&["update-ref", "refs/heads/x", &c]);
        let root = crate::platform::fs::canonicalize(r.path()).unwrap();
        let write = api.repo_writes(&h).acquire().await;
        let (_, read) = keep_lists_after_write(&h.repo, &api.cli, &h.wip, &root, &write).await.unwrap();
        hold.absorb(root, read);
        hold.absorb_git();
        drop(hold);
        assert!(next_change(&mut rx, Duration::from_millis(900)).await.is_none(), "the write's own echo");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_outside_change_after_the_write_is_still_reported() {
        let r = TestRepo::new();
        let c = r.commit("c");
        let (api, id, mut rx) = watched(&r).await;
        let h = api.handle(id).unwrap();
        let hold = with_watcher(&api, id, |w| w.hold());
        r.write("mine.txt", "x\n");
        let root = crate::platform::fs::canonicalize(r.path()).unwrap();
        let write = api.repo_writes(&h).acquire().await;
        let (_, read) = keep_lists_after_write(&h.repo, &api.cli, &h.wip, &root, &write).await.unwrap();
        hold.absorb(root, read);
        hold.absorb_git();
        r.write("theirs.txt", "y\n");
        r.git(&["update-ref", "refs/heads/outside", &c]);
        drop(hold);
        let (kinds, _) = next_change(&mut rx, Duration::from_secs(3)).await.expect("the outside change");
        assert!(kinds.contains(&ChangeKind::Worktree) && kinds.contains(&ChangeKind::Refs), "{kinds:?}");
    }

    /// What a write changed, seen by the watcher before the write's own status started, needs
    /// no status of the watcher's: that read saw it.
    #[cfg(target_os = "linux")] // exact git-run counts in a time window (inotify's timing)
    #[tokio::test(flavor = "multi_thread")]
    async fn a_writes_own_echo_runs_no_status() {
        let r = TestRepo::new();
        r.commit("c");
        let (api, id, mut rx) = watched(&r).await;
        let h = api.handle(id).unwrap();
        let hold = with_watcher(&api, id, |w| w.hold());
        r.write("new.txt", "x\n");
        // Its event arrives while the write still runs.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let root = crate::platform::fs::canonicalize(r.path()).unwrap();
        let write = api.repo_writes(&h).acquire().await;
        let (_, read) = keep_lists_after_write(&h.repo, &api.cli, &h.wip, &root, &write).await.unwrap();
        let m = mark(&api);
        hold.absorb(root, read);
        hold.absorb_git();
        drop(write);
        drop(hold);
        assert!(next_change(&mut rx, Duration::from_millis(900)).await.is_none(), "the write's own echo");
        assert_eq!(ran_since(&api, m, "status", None), 0, "{:?}", ran_after(&api, m));
    }

    /// A commit reads status twice (its plan, then the fresh lists), and the watcher none for
    /// what it changed; creating a branch reads none and announces only refs.
    #[cfg(target_os = "linux")] // exact git-run counts in a time window (inotify's timing)
    #[tokio::test(flavor = "multi_thread")]
    async fn a_commit_reads_status_twice_and_a_new_branch_never() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        r.write("file_1.txt", "changed\n");
        let (api, id, mut rx) = watched(&r).await;
        let wt = canonical(r.path());
        call(&api, serde_json::json!({"method": "stage", "params": {"repo": id, "worktree": wt, "paths": ["file_1.txt"]}})).await;
        tokio::time::sleep(Duration::from_millis(600)).await;
        let m = mark(&api);
        call(&api, serde_json::json!({"method": "commit", "params": {"repo": id, "worktree": wt, "summary": "Saved"}})).await;
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert_eq!(ran_since(&api, m, "status", None), 2, "{:?}", ran_after(&api, m));
        while rx.try_recv().is_ok() {}
        let m = mark(&api);
        let head = r.git(&["rev-parse", "HEAD"]);
        call(&api, serde_json::json!({"method": "createBranch", "params": {"repo": id, "worktree": wt, "name": "side", "start": head, "checkout": false}})).await;
        let (kinds, worktrees) = next_change(&mut rx, Duration::from_secs(2)).await.expect("the write's announce");
        assert_eq!((kinds, worktrees), (vec![ChangeKind::Refs], vec![]), "refs only");
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(ran_since(&api, m, "status", None), 0, "{:?}", ran_after(&api, m));
        assert!(next_change(&mut rx, Duration::from_millis(300)).await.is_none(), "nothing from the watcher");
    }

    fn with_watcher<T>(api: &Api, id: u32, f: impl FnOnce(&RepoWatcher) -> T) -> T {
        f(api.watchers.lock().unwrap().get(&id).expect("watched"))
    }

    fn overflow() -> notify::Event {
        notify::Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan)
    }

    /// A kernel-queue overflow (events lost) with nothing actually changed: a rescan, and no
    /// event (refs/HEAD/stash/config are checked against a snapshot, not assumed changed).
    #[tokio::test(flavor = "multi_thread")]
    async fn an_overflow_with_nothing_changed_emits_nothing() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, mut rx) = watched(&r).await;
        tokio::time::sleep(DEBOUNCE * 2).await; // past the first pass's own-overflow window
        with_watcher(&api, id, |w| w.inject(overflow()));
        assert!(next_change(&mut rx, Duration::from_millis(1500)).await.is_none());
        assert_eq!(wakeups(&api, id), 1, "one rescan, and no loop");
    }

    /// On a huge repo the watcher's own status reads can overflow the queue; those overflows are
    /// its own doing and must not start another rescan (which would overflow again, forever),
    /// even when they arrive with its refresh's index write.
    #[tokio::test(flavor = "multi_thread")]
    async fn overflows_from_its_own_status_reads_do_not_loop() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, mut rx) = watched_tuned(&r, Tuning { overflow_after_status: true, ..Default::default() }).await;
        r.write("brand-new.txt", "x\n");
        next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
        let after = wakeups(&api, id);
        let m = mark(&api);
        assert!(next_change(&mut rx, Duration::from_millis(1500)).await.is_none());
        assert_eq!(ran_after(&api, m), Vec::<String>::new(), "the self-inflicted overflows were dropped");
        assert!(wakeups(&api, id) <= after + 1, "at most its refresh's index write");
    }

    /// Dropping an older stash (`stash@{1}`) rewrites only `logs/refs/stash`, and `refs/stash`
    /// stays put: the flat watch on `logs/refs` is what reports it.
    #[tokio::test(flavor = "multi_thread")]
    async fn dropping_an_older_stash_is_reported() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let file = r.git(&["ls-files"]).lines().next().unwrap().to_string();
        r.write(&file, "second stash\n");
        r.git(&["stash", "push", "-q"]);
        assert!(r.git(&["stash", "list"]).lines().count() >= 2);
        let (_api, _id, mut rx) = watched(&r).await;
        tokio::time::sleep(DEBOUNCE * 2).await;
        r.git(&["stash", "drop", "-q", "stash@{1}"]);
        let (kinds, _) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
        assert!(kinds.contains(&ChangeKind::Stash), "{kinds:?}");
    }

    #[test]
    fn the_git_snapshot_tells_which_kinds_changed() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let common = crate::platform::fs::canonicalize(r.path().join(".git")).unwrap();
        let wts = [WatchedWorktree { root: crate::platform::fs::canonicalize(r.path()).unwrap(), git_dir: common.clone() }];
        let snap = || git_state(&common, &wts);
        let mut before = snap();
        assert!(changed_kinds(&before, &snap()).is_empty(), "stable");
        let mut step = |f: &dyn Fn(), want: &[ChangeKind]| {
            f();
            let now = snap();
            assert_eq!(changed_kinds(&before, &now), want.iter().copied().collect::<BTreeSet<_>>());
            before = now;
        };
        step(&|| drop(r.git(&["branch", "snap-branch"])), &[ChangeKind::Refs]);
        step(&|| drop(r.git(&["config", "gitvolt.test", "1"])), &[ChangeKind::Config]);
        step(&|| drop(r.git(&["switch", "-q", "snap-branch"])), &[ChangeKind::Head]);
        step(&|| drop(r.git(&["stash", "push", "-q"])), &[ChangeKind::Stash]);
    }

    /// Only what moves the commit a worktree's HEAD resolves to counts: a commit on its branch,
    /// or a detached HEAD moved; not another branch, a remote ref, or the refs being packed.
    #[test]
    fn the_git_snapshot_tells_whose_head_moved() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let common = crate::platform::fs::canonicalize(r.path().join(".git")).unwrap();
        let root = crate::platform::fs::canonicalize(r.path()).unwrap();
        let wts = [WatchedWorktree { root: root.clone(), git_dir: common.clone() }];
        let mut before = git_state(&common, &wts);
        let head = || r.git(&["rev-parse", "HEAD"]).trim().to_string();
        assert_eq!(before.tips[&root], Some(head()), "a loose branch");
        let mut step = |f: &dyn Fn(), moved: bool| {
            f();
            let now = git_state(&common, &wts);
            assert_eq!(moved_tips(&before, &now), if moved { vec![root.clone()] } else { vec![] });
            assert_eq!(now.tips[&root], Some(head()));
            before = now;
        };
        step(&|| drop(r.git(&["branch", "elsewhere"])), false);
        step(&|| drop(r.git(&["update-ref", "refs/remotes/origin/fetched", "HEAD~1"])), false);
        step(&|| drop(r.git(&["pack-refs", "--all"])), false);
        step(&|| drop(r.git(&["commit", "-q", "--allow-empty", "-m", "on the branch"])), true);
        step(&|| drop(r.git(&["pack-refs", "--all"])), false);
        step(&|| drop(r.git(&["switch", "-q", "--detach"])), false);
        step(&|| drop(r.git(&["commit", "-q", "--allow-empty", "-m", "detached"])), true);
        r.git(&["symbolic-ref", "HEAD", "refs/heads/unborn"]);
        assert_eq!(git_state(&common, &wts).tips[&root], None, "an unborn branch");
    }

    /// inotify's watch limit (ENOSPC): no more watches, and the cache is no longer trusted, so a
    /// graph re-reads status even with the watcher running.
    #[tokio::test(flavor = "multi_thread")]
    async fn hitting_the_watch_limit_degrades_the_watch() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, _rx) = watched_tuned(&r, Tuning { max_watches: Some(3), ..Default::default() }).await;
        assert!(with_watcher(&api, id, |w| w.degraded() && w.watches_len() == 3));
        assert!(!api.status_is_watched(id));
        r.write("unseen.txt", "x\n");
        let g = call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
        assert_eq!(main_added(&g), 1, "status re-read");
    }

    /// Past the flat-watch cap: no recursive fallback over the worktree; the rest is left out and
    /// the watch is degraded.
    #[tokio::test(flavor = "multi_thread")]
    async fn past_the_flat_cap_the_watch_is_degraded_not_recursive() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let common = crate::platform::fs::canonicalize(r.path().join(".git")).unwrap();
        let root = crate::platform::fs::canonicalize(r.path()).unwrap();
        let p = plan_capped(&common, &[WatchedWorktree { root: root.clone(), git_dir: common.clone() }], 3);
        assert!(p.truncated && p.flat.len() == 3);
        assert_eq!(p.recursive, BTreeSet::from([common.join("refs")]));
        let (api, id, _rx) = watched_tuned(&r, Tuning { max_flat: 3, ..Default::default() }).await;
        assert!(with_watcher(&api, id, RepoWatcher::degraded));
        assert!(!api.status_is_watched(id));
    }

    /// `git worktree add`: the new worktree is listed, watched and reported; its edits are seen.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_linked_worktree_is_picked_up() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, mut rx) = watched(&r).await;
        let added = r.root().join("wt-added");
        r.git(&["worktree", "add", "-q", "-b", "added-branch", added.to_str().unwrap()]);
        let want = canonical(&added);
        let (kinds, wts) = loop {
            let (kinds, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
            if wts.contains(&want) {
                break (kinds, wts);
            }
        };
        assert!(kinds.contains(&ChangeKind::Head), "{kinds:?} {wts:?}");
        assert!(api.status_is_watched(id));
        std::fs::write(added.join("in-added.txt"), "x\n").unwrap();
        // An inactive worktree, read less than `INACTIVE_INTERVAL` ago (when it was added). A late
        // event of the `worktree add` itself (no worktree: Windows reports some later) may come first.
        let deadline = tokio::time::Instant::now() + INACTIVE_INTERVAL + Duration::from_secs(2);
        let wts = loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let (_, wts) = next_change(&mut rx, left).await.expect("an event");
            if !wts.is_empty() {
                break wts;
            }
        };
        assert_eq!(wts, vec![want]);
    }

    /// A tracked folder deleted and recreated is watched again (its old inotify watch died).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_recreated_folder_is_watched_again() {
        let r = TestRepo::new();
        r.write("sub/x.txt", "x\n");
        r.git(&["add", "."]);
        r.git(&["commit", "-q", "-m", "sub"]);
        let (_api, _id, mut rx) = watched(&r).await;
        let sub = r.path().join("sub");
        std::fs::remove_dir_all(&sub).unwrap();
        next_change(&mut rx, Duration::from_secs(5)).await.expect("the deletion");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("x.txt"), "x\n").unwrap();
        next_change(&mut rx, Duration::from_secs(5)).await.expect("the restore");
        std::fs::write(sub.join("later.txt"), "x\n").unwrap();
        let (_, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("a file added in the recreated folder");
        assert_eq!(wts, vec![canonical(r.path())]);
    }

    /// A linked worktree whose directory is deleted behind git's back (`rm -rf`, no `git worktree
    /// remove`, so `.git/worktrees/<name>` stays and the topology watch sees nothing): the watcher
    /// stops watching it, reports it gone once, and never spawns git in the missing directory.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_deleted_worktree_directory_is_unwatched_not_polled_with_git() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, _id, mut rx) = watched(&r).await;
        let wt = r.root().join("wt-hotfix");
        let want = canonical(&wt);
        std::fs::remove_dir_all(&wt).unwrap();
        // Runs the watcher started while the removal was still under way don't count (one that
        // began before it finished can complete after): only runs that start once it is done.
        let removed_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        let (kinds, wts) = loop {
            let (kinds, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("the worktree's removal is reported");
            if wts.contains(&want) {
                break (kinds, wts);
            }
        };
        assert!(kinds.contains(&ChangeKind::Worktree) && kinds.contains(&ChangeKind::Head), "{kinds:?} {wts:?}");
        // Edits elsewhere are still seen, and nothing ran in the missing directory.
        r.write("after.txt", "x\n");
        let (_, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("the main worktree is still watched");
        assert_eq!(wts, vec![canonical(r.path())]);
        let missing = wt.display().to_string();
        let ran: Vec<_> = api.command_log().entries().into_iter().filter(|e| e.started_ms > removed_ms && (e.cwd == missing || e.cwd == want)).collect();
        assert!(ran.is_empty(), "git ran in the deleted worktree: {ran:?}");
    }

    /// The worktree the repo was opened from is the one deleted: it's dropped from the watch
    /// directly (nothing can be re-listed from its directory), reported once, and later changes
    /// elsewhere don't name it again.
    #[tokio::test(flavor = "multi_thread")]
    async fn deleting_the_opened_worktree_is_reported_once() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let wt = r.root().join("wt-hotfix");
        let want = canonical(&wt);
        let api = api();
        let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": wt}})).await["id"].as_u64().unwrap() as u32;
        call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
        call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}})).await;
        let mut rx = api.subscribe();
        std::fs::remove_dir_all(&wt).unwrap();
        loop {
            let (_, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("the removal is reported");
            if wts.contains(&want) {
                break;
            }
        }
        for n in 0..3 {
            r.write(&format!("after-{n}.txt"), "x\n");
            let (_, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("the other worktree is still watched");
            assert!(!wts.contains(&want), "{wts:?} names the deleted worktree again");
        }
    }

    /// Staging in a linked worktree: `index` for that worktree.
    #[tokio::test(flavor = "multi_thread")]
    async fn staging_in_a_linked_worktree_names_it() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (_api, _id, mut rx) = watched(&r).await;
        let wt = r.root().join("wt-hotfix");
        r.git_in(&wt, &["add", "file_0.txt"]);
        let (kinds, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
        assert!(kinds.contains(&ChangeKind::Index), "{kinds:?}");
        assert_eq!(wts, vec![canonical(&wt)]);
    }

    /// A second `watchRepo` while the first is still setting up waits for it to be ready; until
    /// then the pending watcher doesn't count for graphs.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_watch_waits_for_the_first_to_be_ready() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let api = api();
        let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"].as_u64().unwrap() as u32;
        let watch = || call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}}));
        tokio::join!(watch(), async {
            tokio::task::yield_now().await;
            assert!(!api.status_is_watched(id), "pending: not trusted yet");
            watch().await;
            assert!(api.status_is_watched(id), "the second call returned only once the watch was ready");
        });
    }

    /// `MAX_WAIT`: events that keep coming (every 100 ms, under the debounce) are cut into a
    /// batch 1 s after the first.
    #[tokio::test(start_paused = true)]
    async fn steady_events_are_batched_at_max_wait() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let feeder = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if tx.send(notify::Event::new(EventKind::Any)).is_err() {
                    return;
                }
            }
        });
        let start = Instant::now();
        let events = gather((notify::Event::new(EventKind::Any), Instant::now()), &mut rx, &CancellationToken::new(), |_| false).await.unwrap();
        let took = start.elapsed();
        assert!(took >= MAX_WAIT && took < MAX_WAIT + Duration::from_millis(100), "{took:?}");
        assert!(events.len() >= 10, "{}", events.len());
        feeder.abort();
        // A single event: the batch closes after one quiet debounce.
        let (tx, mut rx) = mpsc::unbounded_channel::<notify::Event>();
        let start = Instant::now();
        gather((notify::Event::new(EventKind::Any), Instant::now()), &mut rx, &CancellationToken::new(), |_| false).await.unwrap();
        assert_eq!(start.elapsed(), DEBOUNCE);
        drop(tx);
    }

    async fn file_list(api: &Api, id: u32, wt: &str, staged: bool) -> serde_json::Value {
        call(api, serde_json::json!({"method": "fileList", "params": {"repo": id, "spec": {"kind": "wip", "worktree": wt, "staged": staged}}})).await
    }

    fn paths(list: &serde_json::Value) -> Vec<String> {
        list["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap().to_string()).collect()
    }

    /// The id of the last git process run (the command log's), to tell whether a call ran any.
    fn last_git(api: &Api) -> Option<u64> {
        api.cli.log().entries().last().map(|e| e.id)
    }

    /// The index's entries (path, mode, blob, stage): what no read may change (a refresh
    /// rewrites only their stat info).
    fn index_state(r: &TestRepo) -> String {
        r.git(&["ls-files", "-s"])
    }

    async fn change_naming(rx: &mut broadcast::Receiver<AppEvent>, wt: &str) -> std::collections::BTreeMap<String, String> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(AppEvent::RepoChanged { worktrees, versions, .. }) = rx.recv().await
                    && worktrees.iter().any(|w| w == wt)
                {
                    return versions;
                }
            }
        })
        .await
        .expect("a repoChanged naming the worktree")
    }

    /// Once watched, the WIP lists come from the watcher's cache (no git process, and a
    /// version the UI may hold), and are recomputed when the worktree changes: the event carries
    /// the new version, the next read has it and the new file, and the index's entries never change.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_watcher_keeps_the_wip_lists_and_refreshes_them_on_change() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let index = index_state(&r);
        let (api, id, mut rx) = watched(&r).await;
        let wt = canonical(r.path());
        // The first read (the UI's read-ahead) computes and keeps them; the next ones are served.
        file_list(&api, id, &wt, false).await;
        let before = last_git(&api);
        let unstaged = file_list(&api, id, &wt, false).await;
        let staged = file_list(&api, id, &wt, true).await;
        assert_eq!(last_git(&api), before, "served from the kept lists: no git process");
        assert_eq!(paths(&unstaged), vec!["file_1.txt"]);
        assert!(paths(&staged).is_empty());
        let v1 = unstaged["version"].as_str().expect("a version").to_string();
        assert_eq!(staged["version"], unstaged["version"], "both lists share their version");

        r.write("brand-new.txt", "a\nb\n");
        let versions = change_naming(&mut rx, &wt).await;
        let v2 = versions.get(&wt).expect("the event carries the lists' version").clone();
        assert_ne!(v1, v2);
        let before = last_git(&api);
        let unstaged = file_list(&api, id, &wt, false).await;
        assert_eq!(last_git(&api), before, "refreshed before the event: still no git process");
        assert_eq!(paths(&unstaged), vec!["brand-new.txt", "file_1.txt"]);
        assert_eq!(unstaged["version"], v2.as_str());
        assert_eq!(index_state(&r), index, "the watcher's lists never change the index's entries");
    }

    /// A repository a tab let go of, opened again under its id (`repo_holds.rs`), is watched
    /// afresh: a late `watchRepo` from the closed tab left no watcher to stand in for the new
    /// handle's, so its WIP lists are the watcher's again and its graph shows the change.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_repository_opened_again_after_it_was_let_go_is_watched_afresh() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let api = api();
        let open = serde_json::json!({"method": "openRepo", "params": {"path": r.path()}});
        let id = call(&api, open.clone()).await["id"].as_u64().unwrap() as u32;
        let graph = serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}});
        let watch = serde_json::json!({"method": "watchRepo", "params": {"repo": id}});
        call(&api, serde_json::json!({"method": "holdRepo", "params": {"holder": "t1", "repo": id}})).await;
        call(&api, graph.clone()).await;
        call(&api, watch.clone()).await;
        call(&api, serde_json::json!({"method": "releaseRepo", "params": {"holder": "t1"}})).await;
        call(&api, watch.clone()).await; // late, from the closed tab
        assert!(api.watched_repos().is_empty());

        assert_eq!(call(&api, open).await["id"].as_u64(), Some(id as u64), "the same id");
        call(&api, serde_json::json!({"method": "holdRepo", "params": {"holder": "t2", "repo": id}})).await;
        assert_eq!(main_added(&call(&api, graph.clone()).await), 0);
        call(&api, watch).await;
        assert!(api.status_is_watched(id));
        let wt = canonical(r.path());
        let mut rx = api.subscribe();
        r.write("after.txt", "x\n");
        change_naming(&mut rx, &wt).await;
        file_list(&api, id, &wt, false).await;
        let before = last_git(&api);
        let unstaged = file_list(&api, id, &wt, false).await;
        assert_eq!(last_git(&api), before, "served from the watcher's lists");
        assert!(unstaged.get("version").is_some(), "kept by this handle's watcher");
        assert_eq!(paths(&unstaged), vec!["after.txt", "file_1.txt"]);
        assert_eq!(main_added(&call(&api, graph).await), 1, "the graph shows it");
    }

    /// Writing again to a file that's already modified leaves status alone but changes its line
    /// counts: the lists are recomputed and reported.
    #[tokio::test(flavor = "multi_thread")]
    async fn rewriting_a_modified_file_refreshes_its_counts() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, mut rx) = watched(&r).await;
        let wt = canonical(r.path());
        let count = |l: &serde_json::Value| l["files"][0]["additions"].as_u64().unwrap();
        let first = file_list(&api, id, &wt, false).await;
        r.write("file_1.txt", "main change\nmore\nand more\n");
        let versions = change_naming(&mut rx, &wt).await;
        let next = file_list(&api, id, &wt, false).await;
        assert_eq!(next["version"].as_str(), versions.get(&wt).map(String::as_str));
        assert!(count(&next) > count(&first), "{first} → {next}");
    }

    /// A stat-dirty but unchanged tracked file (mtime bumped) while watched: no event, never
    /// listed, and the index's entries untouched (only their stat info is refreshed).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stat_dirty_file_is_not_listed_by_the_kept_lists() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, mut rx) = watched(&r).await;
        let index = index_state(&r);
        let wt = canonical(r.path());
        let f = std::fs::File::options().write(true).open(r.path().join("file_0.txt")).unwrap();
        f.set_modified(f.metadata().unwrap().modified().unwrap() + Duration::from_secs(120)).unwrap();
        r.write("other.txt", "x\n"); // a real change, so a refresh certainly runs
        change_naming(&mut rx, &wt).await;
        let unstaged = file_list(&api, id, &wt, false).await;
        assert_eq!(paths(&unstaged), vec!["file_1.txt", "other.txt"]);
        assert_eq!(index_state(&r), index);
    }

    /// Linked worktrees' lists are kept too.
    #[tokio::test(flavor = "multi_thread")]
    async fn linked_worktree_lists_are_kept_while_watched() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, _rx) = watched(&r).await;
        let wt = canonical(&r.root().join("wt-hotfix"));
        let first = file_list(&api, id, &wt, false).await;
        assert!(first["version"].is_string(), "a watched worktree's lists are kept from the first read");
        let before = last_git(&api);
        let list = file_list(&api, id, &wt, false).await;
        assert_eq!(last_git(&api), before);
        assert_eq!(paths(&list), vec!["file_0.txt"]);
        assert_eq!(list["version"], first["version"]);
    }

    /// An edit in a linked worktree: a new version for it, in the event and the next read.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_linked_worktree_edit_bumps_its_version() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, mut rx) = watched(&r).await;
        let dir = r.root().join("wt-hotfix");
        let wt = canonical(&dir);
        let v1 = file_list(&api, id, &wt, false).await["version"].as_str().unwrap().to_string();
        std::fs::write(dir.join("added.txt"), "x\n").unwrap();
        let versions = change_naming(&mut rx, &wt).await;
        let v2 = versions.get(&wt).expect("the linked worktree's new version").clone();
        assert_ne!(v1, v2);
        let before = last_git(&api);
        let list = file_list(&api, id, &wt, false).await;
        assert_eq!(last_git(&api), before);
        assert_eq!(list["version"], v2.as_str());
        assert_eq!(paths(&list), vec!["added.txt", "file_0.txt"]);
    }

    /// `ready` doesn't wait for any worktree's file lists (numstat on a big repo): they're
    /// computed on the first read, or by the watcher once a worktree changes.
    #[tokio::test(flavor = "multi_thread")]
    async fn ready_does_not_wait_for_the_wip_lists() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, _rx) = watched(&r).await;
        let h = api.handle(id).unwrap();
        assert!(h.wip.lists(r.path()).is_none() && h.wip.lists(&r.root().join("wt-hotfix")).is_none());
    }

    /// The lists can't be recomputed after a write to a file status already lists (so status,
    /// and the digest the old lists match, didn't change): they're dropped and the worktree is
    /// reported, never served stale.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_relist_drops_the_lists_and_reports_the_worktree() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let fail = Arc::new(AtomicBool::new(false));
        let (api, id, mut rx) = watched_tuned(&r, Tuning { fail_lists: Some(fail.clone()), ..Default::default() }).await;
        let wt = canonical(r.path());
        let first = file_list(&api, id, &wt, false).await;
        assert!(first["version"].is_string());
        fail.store(true, Ordering::SeqCst);
        r.write("file_1.txt", "main change\nmore\nand more\n");
        let versions = change_naming(&mut rx, &wt).await;
        assert!(!versions.contains_key(&wt), "no lists kept, so no version: {versions:?}");
        assert!(api.handle(id).unwrap().wip.lists(r.path()).is_none(), "the stale lists are dropped");
        let next = file_list(&api, id, &wt, false).await;
        assert!(next["files"][0]["additions"].as_u64().unwrap() > first["files"][0]["additions"].as_u64().unwrap(), "read anew: {next}");
    }

    /// Unwatched, or watched but degraded: the lists are read on request, with no version (the
    /// UI must not hold them).
    #[tokio::test(flavor = "multi_thread")]
    async fn unwatched_or_degraded_lists_are_read_on_request_without_a_version() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, _rx) = watched(&r).await;
        let wt = canonical(r.path());
        call(&api, serde_json::json!({"method": "unwatchRepo", "params": {"repo": id}})).await;
        let before = last_git(&api);
        let list = file_list(&api, id, &wt, false).await;
        assert_ne!(last_git(&api), before, "read on request");
        assert_eq!(paths(&list), vec!["file_1.txt"]);
        assert!(list.get("version").is_none());

        let (api, id, _rx) = watched_tuned(&r, Tuning { max_watches: Some(3), ..Default::default() }).await;
        let list = file_list(&api, id, &wt, false).await;
        assert_eq!(paths(&list), vec!["file_1.txt"]);
        assert!(list.get("version").is_none(), "degraded: no version");
    }

    /// A watch that becomes degraded (here: new untracked folders past the flat-watch cap)
    /// reports every worktree changed, with no versions, so the UI drops what it held.
    #[tokio::test(flavor = "multi_thread")]
    async fn becoming_degraded_reports_every_worktree() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let roots = [canonical(r.path()), canonical(&r.root().join("wt-hotfix"))];
        let cap = {
            let api = api();
            let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"].as_u64().unwrap() as u32;
            let spec = api.watch_spec(id, &api.handle(id).unwrap()).await.unwrap();
            plan(&spec.common_dir, &spec.worktrees).flat.len() + 2
        };
        let (api, id, mut rx) = watched_tuned(&r, Tuning { max_flat: cap, ..Default::default() }).await;
        assert!(api.status_is_watched(id));
        for i in 0..5 {
            r.write(&format!("new{i}/x.txt"), "x\n");
        }
        let (worktrees, versions) = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(AppEvent::RepoChanged { worktrees, versions, .. }) = rx.recv().await
                    && worktrees.len() == 2
                {
                    return (worktrees, versions);
                }
            }
        })
        .await
        .expect("every worktree reported");
        assert!(!api.status_is_watched(id));
        assert_eq!(worktrees.into_iter().collect::<BTreeSet<_>>(), roots.into_iter().collect());
        assert!(versions.is_empty());
    }

    /// A worktree being removed (`git worktree remove` deletes its `.git` first) changes while
    /// its directory is still there: it's skipped quietly, with no WARN (a `git diff --cached`
    /// run there failed with "unknown option `cached'"), and the other worktrees still refresh.
    /// On the test's own thread, so the WARNs it logs are the ones captured.
    #[tokio::test]
    async fn a_worktree_losing_its_git_file_is_skipped_without_a_warning() {
        #[derive(Clone, Default)]
        struct Buf(Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Buf {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let buf = Buf::default();
        let out = buf.clone();
        let sub = tracing_subscriber::fmt().with_writer(move || out.clone()).with_ansi(false).with_max_level(tracing::Level::WARN).finish();
        let _guard = tracing::subscriber::set_default(sub);
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (_api, _id, mut rx) = watched(&r).await;
        let hotfix = r.root().join("wt-hotfix");
        std::fs::remove_file(hotfix.join(".git")).unwrap();
        std::fs::write(hotfix.join("late.txt"), "x\n").unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        r.write("brand_new.txt", "new\n");
        change_naming(&mut rx, &canonical(r.path())).await;
        let text = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        assert!(!text.contains("WARN"), "{text}");
    }

    // --- status frequency: how many git processes a change costs ---

    /// How many git processes ran since `mark` (a command log id) by subcommand (`status`,
    /// `diff --numstat`, `diff --numstat --cached`, `worktree list`, …), in `cwd` when given.
    fn ran_since(api: &Api, mark: u64, sub: &str, cwd: Option<&Path>) -> usize {
        let name = |args: &[String]| {
            let mut i = 0;
            while i < args.len() && args[i].starts_with('-') {
                i += if args[i] == "-c" { 2 } else { 1 };
            }
            let Some(s) = args.get(i) else { return String::new() };
            let rest = &args[i + 1..];
            match s.as_str() {
                "diff" => format!("diff{}{}", if rest.iter().any(|a| a == "--numstat") { " --numstat" } else { "" }, if rest.iter().any(|a| a == "--cached") { " --cached" } else { "" }),
                "worktree" => format!("worktree {}", rest.first().map(String::as_str).unwrap_or("")),
                s => s.to_string(),
            }
        };
        let cwd = cwd.map(|c| crate::platform::fs::canonicalize(c).unwrap());
        api.cli
            .log()
            .entries()
            .iter()
            .filter(|e| e.id > mark)
            .filter(|e| name(&e.args) == sub)
            .filter(|e| cwd.as_ref().is_none_or(|c| crate::platform::fs::canonicalize(Path::new(&e.cwd)).is_ok_and(|p| p == *c)))
            .count()
    }

    fn mark(api: &Api) -> u64 {
        last_git(api).unwrap_or(0)
    }

    fn ran_after(api: &Api, mark: u64) -> Vec<String> {
        api.cli.log().entries().iter().filter(|e| e.id > mark).map(|e| e.args.join(" ")).collect()
    }

    /// What the UI asks after a `repoChanged`: the graph, and (refs, HEAD) the sidebar at once.
    #[cfg(target_os = "linux")] // helper of the Linux-only timing tests
    async fn ui_refresh(api: &Api, id: u32, side: bool) {
        let graph = call(api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}}));
        if side {
            let sidebar = call(api, serde_json::json!({"method": "sidebar", "params": {"repo": id}}));
            futures_util::future::join(graph, sidebar).await;
        } else {
            graph.await;
        }
    }

    /// One save: one status, one pair of numstats for the lists, and the graph the UI reloads
    /// then runs no git process at all.
    #[cfg(target_os = "linux")] // exact git-run counts in a time window: inotify's timing (Windows' notifications and macOS's FSEvents batch changes differently)
    #[tokio::test(flavor = "multi_thread")]
    async fn a_single_save_runs_one_status_and_the_graph_reload_none() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, mut rx) = watched(&r).await;
        let wt = canonical(r.path());
        file_list(&api, id, &wt, false).await;
        ui_refresh(&api, id, true).await;
        let m = mark(&api);
        r.write("file_1.txt", "main change\nsaved\n");
        change_naming(&mut rx, &wt).await;
        ui_refresh(&api, id, false).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(ran_since(&api, m, "status", None), 1, "{:?}", ran_after(&api, m));
        assert_eq!(ran_since(&api, m, "diff --numstat", None), 1, "{:?}", ran_after(&api, m));
        assert_eq!(ran_since(&api, m, "diff --numstat --cached", None), 0, "nothing staged: no staged diff: {:?}", ran_after(&api, m));
        assert_eq!(ran_after(&api, m).len(), 2, "nothing else: {:?}", ran_after(&api, m));
    }

    /// Opening a repository runs one `git status` per worktree: the shown tab's watch starts
    /// first, the graph waits for its first pass, and the first WIP lists come from the status
    /// that pass kept.
    #[tokio::test(flavor = "multi_thread")]
    async fn opening_a_repository_runs_one_status() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        r.write("file_1.txt", "changed\n");
        let api = api();
        let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"].as_u64().unwrap() as u32;
        let m = mark(&api);
        let watch = call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}}));
        let graph = async {
            while !api.watchers.lock().unwrap().contains_key(&id) {
                tokio::task::yield_now().await;
            }
            call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await
        };
        let (_, g) = futures_util::future::join(watch, graph).await;
        assert!(!g["rows"].as_array().unwrap().is_empty());
        let wt = canonical(r.path());
        let unstaged = file_list(&api, id, &wt, false).await;
        assert_eq!(paths(&unstaged), ["file_1.txt"]);
        let hotfix = r.root().join("wt-hotfix");
        assert_eq!((ran_since(&api, m, "status", Some(r.path())), ran_since(&api, m, "status", Some(&hotfix))), (1, 1), "{:?}", ran_after(&api, m));
    }

    /// Showing a tab again (watch, graph, WIP lists) runs one `git status` per worktree, and
    /// the lists' one numstat.
    #[tokio::test(flavor = "multi_thread")]
    async fn showing_a_tab_again_runs_one_status() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        r.write("file_1.txt", "changed\n");
        let (api, id, _rx) = watched(&r).await;
        let wt = canonical(r.path());
        file_list(&api, id, &wt, false).await;
        call(&api, serde_json::json!({"method": "unwatchRepo", "params": {"repo": id}})).await;
        let m = mark(&api);
        call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}})).await;
        call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
        let (staged, unstaged) = futures_util::future::join(file_list(&api, id, &wt, true), file_list(&api, id, &wt, false)).await;
        assert_eq!((paths(&staged), paths(&unstaged)), (vec![], vec!["file_1.txt".to_string()]));
        assert!(unstaged["version"].is_string(), "kept lists, versioned");
        let hotfix = r.root().join("wt-hotfix");
        assert_eq!((ran_since(&api, m, "status", Some(r.path())), ran_since(&api, m, "status", Some(&hotfix))), (1, 1), "{:?}", ran_after(&api, m));
        assert_eq!(ran_since(&api, m, "diff --numstat", None), 1, "{:?}", ran_after(&api, m));
    }

    /// A file dated in the future stays racily clean, so every refreshing status rewrites the
    /// index. The watcher's status for that index change alone doesn't refresh: a save costs
    /// two statuses, never a loop of them.
    #[cfg(target_os = "linux")] // exact git-run counts in a time window (inotify's timing)
    #[tokio::test(flavor = "multi_thread")]
    async fn a_refreshs_own_index_write_never_loops() {
        let r = TestRepo::new();
        r.commit("a");
        r.commit("b");
        let f = std::fs::File::options().write(true).open(r.path().join("file_0.txt")).unwrap();
        f.set_modified(std::time::SystemTime::now() + Duration::from_secs(86_400)).unwrap();
        let (api, _id, _rx) = watched(&r).await;
        tokio::time::sleep(Duration::from_millis(800)).await;
        let m = mark(&api);
        r.write("file_1.txt", "saved\n");
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let statuses = ran_since(&api, m, "status", None);
        assert!((1..=2).contains(&statuses), "{:?}", ran_after(&api, m));
    }

    /// A file appended to every 200 ms (a growing log): after two quick runs, its status is
    /// re-read at most every `STREAM_INTERVAL` while only it keeps changing, and once more when
    /// it stops, so the counts end right.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_growing_file_is_read_at_most_every_stream_interval() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, _rx) = watched(&r).await;
        let wt = canonical(r.path());
        file_list(&api, id, &wt, false).await;
        let m = mark(&api);
        let log = r.path().join("app.log");
        let mut text = String::new();
        for i in 0..30 {
            text.push_str(&format!("line {i}\n"));
            std::fs::write(&log, &text).unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        tokio::time::sleep(STREAM_INTERVAL + Duration::from_millis(800)).await;
        let runs = ran_since(&api, m, "status", None);
        assert!((2..=7).contains(&runs), "{runs} status runs in 6 s");
        let list = file_list(&api, id, &wt, false).await;
        let added = list["files"].as_array().unwrap().iter().find(|f| f["path"] == "app.log").expect("listed")["additions"].as_u64();
        assert_eq!(added, Some(30), "the last run counted every line");
    }

    /// While one file streams, a save to another file is read at once.
    #[tokio::test(flavor = "multi_thread")]
    async fn another_path_changing_ends_the_stream_back_off() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, mut rx) = watched(&r).await;
        let wt = canonical(r.path());
        file_list(&api, id, &wt, false).await;
        let log = r.path().join("app.log");
        let mut text = String::new();
        for i in 0..6 {
            text.push_str(&format!("line {i}\n"));
            std::fs::write(&log, &text).unwrap();
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        while next_change(&mut rx, Duration::from_millis(50)).await.is_some() {}
        let t0 = Instant::now();
        r.write("other.txt", "x\n");
        loop {
            change_naming(&mut rx, &wt).await;
            if paths(&file_list(&api, id, &wt, false).await).iter().any(|p| p == "other.txt") {
                break;
            }
        }
        assert!(t0.elapsed() < Duration::from_millis(1000), "{:?}", t0.elapsed());
    }

    /// A worktree the tab doesn't show (an agent editing and building in a linked worktree):
    /// its status runs at most every `INACTIVE_INTERVAL` while its events keep coming, once more
    /// when they stop, and no WIP lists (numstat) are computed for it, only its counts.
    #[cfg(target_os = "linux")] // exact git-run counts in a time window: inotify's timing (Windows' notifications and macOS's FSEvents batch changes differently)
    #[tokio::test(flavor = "multi_thread")]
    async fn a_busy_inactive_worktree_is_throttled_and_gets_counts_only() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, _rx) = watched(&r).await;
        let hotfix = r.root().join("wt-hotfix");
        let m = mark(&api);
        for i in 0..20 {
            std::fs::write(hotfix.join(format!("new_{i}.txt")), "x\n").unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        tokio::time::sleep(INACTIVE_INTERVAL + Duration::from_millis(800)).await;
        let runs = ran_since(&api, m, "status", Some(&hotfix));
        assert!((2..=3).contains(&runs), "{runs} status runs in 6 s");
        assert_eq!(ran_since(&api, m, "diff --numstat", Some(&hotfix)) + ran_since(&api, m, "diff --numstat --cached", Some(&hotfix)), 0, "no lists for it");
        let g = call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
        let added = g["rows"].as_array().unwrap().iter().find_map(|r| r["wip"].as_object().filter(|w| w["worktreeName"] == "wt-hotfix").map(|w| w["added"].as_u64().unwrap()));
        assert_eq!(added, Some(20), "the counts end right");
    }

    /// The worktree the graph lays out as the open one (`active`) is the responsive one.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_graphs_active_worktree_gets_lists_at_once() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, mut rx) = watched(&r).await;
        let hotfix = r.root().join("wt-hotfix");
        let wt = canonical(&hotfix);
        call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null, "active": wt}})).await;
        std::fs::write(hotfix.join("added.txt"), "x\n").unwrap();
        let versions = change_naming(&mut rx, &wt).await;
        assert!(versions.contains_key(&wt), "the active worktree's lists are kept: {versions:?}");
    }

    /// An inactive worktree whose lists the UI reads (its WIP row selected) keeps them current;
    /// once they go unread, they're dropped rather than recomputed.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_inactive_worktrees_lists_are_kept_only_while_read() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, mut rx) = watched(&r).await;
        let hotfix = r.root().join("wt-hotfix");
        let wt = canonical(&hotfix);
        file_list(&api, id, &wt, false).await;
        std::fs::write(hotfix.join("one.txt"), "x\n").unwrap();
        assert!(change_naming(&mut rx, &wt).await.contains_key(&wt), "read since: recomputed");
        tokio::time::sleep(INACTIVE_INTERVAL).await;
        std::fs::write(hotfix.join("two.txt"), "x\n").unwrap();
        assert!(!change_naming(&mut rx, &wt).await.contains_key(&wt), "unread since: dropped");
        assert!(api.handle(id).unwrap().wip.lists(&hotfix).is_none());
        assert_eq!(paths(&file_list(&api, id, &wt, false).await), vec!["file_0.txt", "one.txt", "two.txt"]);
    }

    /// Nothing changing, nothing runs.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_idle_watch_runs_no_git() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, _rx) = watched(&r).await;
        file_list(&api, id, &canonical(r.path()), false).await;
        let m = mark(&api);
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(mark(&api), m);
    }

    /// Ignored build output (`target/`), in the open worktree and a linked one, runs no git.
    #[tokio::test(flavor = "multi_thread")]
    async fn ignored_build_output_runs_no_git() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        std::fs::write(r.path().join(".git/info/exclude"), "target/\n").unwrap();
        let hotfix = r.root().join("wt-hotfix");
        for root in [r.path().to_path_buf(), hotfix.clone()] {
            std::fs::create_dir_all(root.join("target/debug")).unwrap();
        }
        let (api, _id, _rx) = watched(&r).await;
        let m = mark(&api);
        for i in 0..10 {
            for root in [r.path().to_path_buf(), hotfix.clone()] {
                std::fs::write(root.join(format!("target/debug/o{i}.o")), "x").unwrap();
                std::fs::write(root.join("target/.rustc_info.json"), format!("{i}")).unwrap();
                std::fs::create_dir_all(root.join(format!("target/debug/d{i}"))).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert_eq!(mark(&api), m, "{:?}", ran_after(&api, m));
    }

    /// The UI reads both lists of a WIP row at once: one computation (from the status the
    /// watch kept), so one numstat and no status.
    #[cfg(target_os = "linux")] // exact git-run counts in a time window: inotify's timing (Windows' notifications and macOS's FSEvents batch changes differently)
    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_reads_of_a_worktrees_lists_share_one_computation() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, _rx) = watched(&r).await;
        let wt = canonical(r.path());
        let m = mark(&api);
        futures_util::future::join(file_list(&api, id, &wt, false), file_list(&api, id, &wt, true)).await;
        assert_eq!(ran_since(&api, m, "status", None), 0, "the watch's first status serves: {:?}", ran_after(&api, m));
        assert_eq!(ran_since(&api, m, "diff --numstat", None), 1, "{:?}", ran_after(&api, m));
    }

    /// A fetch moves refs only: no status and no lists.
    #[cfg(target_os = "linux")] // exact git-run counts in a time window: inotify's timing (Windows' notifications and macOS's FSEvents batch changes differently)
    #[tokio::test(flavor = "multi_thread")]
    async fn a_refs_only_change_runs_no_status() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, mut rx) = watched(&r).await;
        file_list(&api, id, &canonical(r.path()), false).await;
        let m = mark(&api);
        let head = r.git(&["rev-parse", "HEAD"]);
        r.git(&["update-ref", "refs/remotes/origin/fetched", head.trim()]);
        let (kinds, _) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
        assert!(kinds.contains(&ChangeKind::Refs));
        ui_refresh(&api, id, true).await;
        assert_eq!(ran_since(&api, m, "status", None), 0, "{:?}", ran_after(&api, m));
        assert_eq!(ran_since(&api, m, "diff --numstat", None), 0, "{:?}", ran_after(&api, m));
    }

    /// A watcher whose events can be lost on demand (`Tuning::deaf`).
    async fn deaf_watch(r: &TestRepo) -> (Api, u32, broadcast::Receiver<AppEvent>, Arc<AtomicBool>) {
        let deaf = Arc::new(AtomicBool::new(false));
        let (api, id, rx) = watched_tuned(r, Tuning { deaf: Some(deaf.clone()), ..Default::default() }).await;
        (api, id, rx, deaf)
    }

    async fn recheck(api: &Api, id: u32) {
        assert!(call(api, serde_json::json!({"method": "recheckRepo", "params": {"repo": id}})).await.is_null());
    }

    /// A commit from a terminal whose ref write the watcher never heard of (FSEvents fell behind)
    /// is found when the window gets the focus back: refs reported, and the worktree whose HEAD
    /// moved re-read, so what was staged leaves its WIP row.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_missed_commit_is_found_by_the_focus_check() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        r.write("file_1.txt", "staged\n");
        r.git(&["add", "file_1.txt"]);
        let (api, id, mut rx, deaf) = deaf_watch(&r).await;
        deaf.store(true, Ordering::SeqCst);
        r.git(&["commit", "-q", "-m", "from a terminal"]);
        assert!(next_change(&mut rx, Duration::from_millis(600)).await.is_none(), "missed");
        deaf.store(false, Ordering::SeqCst);
        let m = mark(&api);
        recheck(&api, id).await;
        let (kinds, worktrees) = next_change(&mut rx, Duration::from_millis(100)).await.expect("reported by the time it returns");
        assert!(kinds.contains(&ChangeKind::Refs), "{kinds:?}");
        assert_eq!(worktrees, vec![canonical(r.path())]);
        assert_eq!(ran_since(&api, m, "status", None), 1, "{:?}", ran_after(&api, m));
        let fresh_api = self::api();
        let fresh = call(&fresh_api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"].as_u64().unwrap() as u32;
        let wt = canonical(r.path());
        assert_eq!(wip_view(&api, id, &wt).await, wip_view(&fresh_api, fresh, &wt).await);
    }

    /// Nothing moved: nothing is reported and no git runs, even with the index file rewritten
    /// (a refresh's write leaves its entries as they were). A `git add` the watcher missed is
    /// found from the index's entries, and re-reads only the shown worktree's status.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_focus_check_runs_no_git_unless_something_moved() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let (api, id, mut rx, deaf) = deaf_watch(&r).await;
        tokio::time::sleep(Duration::from_millis(600)).await; // the first pass's echoes
        let (m, woken) = (mark(&api), wakeups(&api, id));
        recheck(&api, id).await;
        deaf.store(true, Ordering::SeqCst);
        let index = r.path().join(".git/index");
        let bytes = std::fs::read(&index).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        std::fs::write(&index, &bytes).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        deaf.store(false, Ordering::SeqCst);
        recheck(&api, id).await;
        assert!(next_change(&mut rx, Duration::from_millis(300)).await.is_none());
        assert_eq!(ran_after(&api, m), Vec::<String>::new());
        assert_eq!(wakeups(&api, id), woken, "a check is no file event");

        deaf.store(true, Ordering::SeqCst);
        r.write("file_1.txt", "changed\n");
        r.git(&["add", "file_1.txt"]);
        tokio::time::sleep(Duration::from_millis(300)).await;
        deaf.store(false, Ordering::SeqCst);
        let m = mark(&api);
        recheck(&api, id).await;
        let (kinds, worktrees) = next_change(&mut rx, Duration::from_millis(100)).await.expect("the stage found");
        assert_eq!((kinds, worktrees), (vec![ChangeKind::Index], vec![canonical(r.path())]));
        assert_eq!(ran_since(&api, m, "status", None), 1, "{:?}", ran_after(&api, m));
        let m = mark(&api);
        recheck(&api, id).await;
        assert_eq!(ran_after(&api, m), Vec::<String>::new(), "checked once");
    }

    /// A checkout the watcher missed, found by the focus check, re-plans the watches: the
    /// checked-out branch's new folders are watched (on macOS, their events were dropped).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_checkout_found_by_the_focus_check_watches_its_new_folders() {
        let r = TestRepo::new();
        r.commit("c");
        let main = r.git(&["branch", "--show-current"]).trim().to_string();
        r.git(&["switch", "-q", "-c", "other"]);
        r.write("added/deep/notes.txt", "x\n");
        r.git(&["add", "added"]);
        r.git(&["commit", "-q", "-m", "a folder"]);
        r.git(&["switch", "-q", &main]);
        let (api, id, mut rx, deaf) = deaf_watch(&r).await;
        tokio::time::sleep(Duration::from_millis(600)).await; // the first pass's echoes
        let watched = with_watcher(&api, id, |w| w.watches_len());
        deaf.store(true, Ordering::SeqCst);
        r.git(&["switch", "-q", "other"]);
        tokio::time::sleep(Duration::from_millis(300)).await;
        deaf.store(false, Ordering::SeqCst);
        assert_eq!(with_watcher(&api, id, |w| w.watches_len()), watched, "missed");
        recheck(&api, id).await;
        let (kinds, _) = next_change(&mut rx, Duration::from_millis(100)).await.expect("the checkout found");
        assert!(kinds.contains(&ChangeKind::Head), "{kinds:?}");
        // Its own echoes (the status's index refresh) come and go first.
        tokio::time::sleep(Duration::from_millis(600)).await;
        while rx.try_recv().is_ok() {}
        r.write("added/deep/notes.txt", "edited\n");
        let (kinds, worktrees) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an edit in a folder the checkout added");
        assert!(kinds.contains(&ChangeKind::Worktree), "{kinds:?}");
        assert_eq!(worktrees, vec![canonical(r.path())]);
    }

    /// A missed index change whose status read was skipped (the index locked) is still found
    /// by a later check, once it can be read.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_missed_index_change_read_later_is_still_found() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let linked = r.root().join("wt-hotfix");
        let deaf = Arc::new(AtomicBool::new(false));
        let (api, id, mut rx) = watched_tuned_at(&linked, Tuning { deaf: Some(deaf.clone()), ..Default::default() }).await;
        // The tab shows the linked worktree (its index is the only one locked by `index_locked`).
        call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null, "active": canonical(&linked)}})).await;
        tokio::time::sleep(Duration::from_millis(600)).await;
        let git_dir = PathBuf::from(r.git_in(&linked, &["rev-parse", "--absolute-git-dir"]).trim());
        deaf.store(true, Ordering::SeqCst);
        std::fs::write(linked.join("hotfix-note.txt"), "x\n").unwrap();
        r.git_in(&linked, &["add", "hotfix-note.txt"]);
        std::fs::write(git_dir.join("index.lock"), "").unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let m = mark(&api);
        recheck(&api, id).await;
        assert_eq!(ran_since(&api, m, "status", None), 0, "locked: not read");
        std::fs::remove_file(git_dir.join("index.lock")).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        deaf.store(false, Ordering::SeqCst);
        while rx.try_recv().is_ok() {}
        let m = mark(&api);
        recheck(&api, id).await;
        assert_eq!(ran_since(&api, m, "status", None), 1, "{:?}", ran_after(&api, m));
        let (kinds, worktrees) = next_change(&mut rx, Duration::from_millis(100)).await.expect("the stage found");
        assert!(kinds.contains(&ChangeKind::Index), "{kinds:?}");
        assert_eq!(worktrees, vec![canonical(&linked)]);
    }

    /// Lost events in a burst run one full rescan at once and one more for all the others,
    /// `RESCAN_INTERVAL` after the first one ended (a big repository's takes seconds), never one
    /// each. Until the held one runs, the status cache isn't trusted.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_burst_of_lost_events_runs_two_rescans_spaced_from_the_end_of_the_first() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let slow = Duration::from_millis(1500);
        let (api, id, _rx) = watched_tuned(&r, Tuning { slow_rescan: Some(slow), ..Default::default() }).await;
        tokio::time::sleep(Duration::from_millis(600)).await; // the first pass's echoes
        let (m, start) = (mark(&api), Instant::now());
        // Each rescan reads both worktrees' status.
        let rescans = || ran_since(&api, m, "status", None) / 2;
        with_watcher(&api, id, |w| w.inject(overflow()));
        // The first ends after `slow` (and the own-overflow window after it).
        tokio::time::sleep_until(start + slow + Duration::from_millis(800)).await;
        assert_eq!(rescans(), 1, "{:?}", ran_after(&api, m));
        assert!(api.status_is_watched(id));
        for _ in 0..3 {
            with_watcher(&api, id, |w| w.inject(overflow()));
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        assert!(!api.status_is_watched(id), "events were lost: the cache isn't trusted meanwhile");
        // Started at once, the next would be due `RESCAN_INTERVAL` after the first started.
        tokio::time::sleep_until(start + slow + RESCAN_INTERVAL - Duration::from_millis(300)).await;
        assert_eq!(rescans(), 1, "{:?}", ran_after(&api, m));
        tokio::time::sleep_until(start + slow + RESCAN_INTERVAL + Duration::from_millis(1200)).await;
        assert_eq!(rescans(), 2, "{:?}", ran_after(&api, m));
        tokio::time::sleep(slow + RESCAN_INTERVAL).await;
        assert_eq!(rescans(), 2, "{:?}", ran_after(&api, m));
        assert!(api.status_is_watched(id));
    }

    /// A repository with no watcher (not the shown tab's) has nothing to check.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_focus_check_of_an_unwatched_repository_does_nothing() {
        let r = TestRepo::new();
        fixtures::basic(&r);
        let api = api();
        let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"].as_u64().unwrap() as u32;
        let m = mark(&api);
        recheck(&api, id).await;
        assert_eq!(ran_after(&api, m), Vec::<String>::new());
    }
}

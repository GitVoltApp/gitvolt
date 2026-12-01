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
mod tests;

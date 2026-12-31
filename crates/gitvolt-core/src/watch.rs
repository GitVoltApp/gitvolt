//! Active-tab file watcher. inotify via `notify`; events are classified into change
//! kinds, debounced (150 ms, at most 1 s while events keep coming), and worktree-level changes are
//! confirmed with a status digest, so ignored-file churn and GitVolt's own reads never reach the
//! UI.
//!
//! Instead of one recursive watch per worktree, this watches every tracked
//! directory non-recursively (from the worktree's index), plus every directory holding an
//! untracked, non-ignored file (from the last status), `.git`, `.git/worktrees` and `.git/info`
//! (flat), `.git/refs` (recursive) and each linked worktree's gitdir. Ignored trees like
//! `node_modules` or `vendor` would otherwise eat the inotify watch limit. The folders are watched
//! within a budget (`budget`: half of inotify's limit for all repositories on Linux,
//! `MAX_FLAT_DIRS` per repository elsewhere), the shown worktree's first. A worktree some of whose folders are left
//! out (past the budget, or once inotify's own limit is hit) is *partial*: the watch keeps
//! reporting what it does see there, but its status isn't cached, so every graph build re-reads
//! it; the other worktrees' stay cached. On macOS,
//! FSEvents is given only the plan's outermost folders and events are sorted by the plan here
//! (`covered`): its watches are all recursive, and thousands of them are slow to match.
//!
//! The first pass reads the shown worktree's status alone, its folders watched, and only then
//! watches and reads the others: the tab's graph waits for the shown one's alone, and takes what's
//! cached of the others until theirs land (`WipCache::use_owed`), each reported if it differs.
//!
//! When the window gets the focus back, `recheck` compares the refs/HEAD snapshot (and the shown
//! worktree's index) with what the watcher last saw, in case an event was missed. The snapshot
//! holds the ignore rules too: the global excludes file, outside the repository, isn't watched.
//!
//! Never triggering itself: reads (GitVolt's, git's, an editor's) only open files, which the
//! Linux backend (`inotify`) doesn't even subscribe to, so they never wake it; `git status` runs
//! with `GIT_OPTIONAL_LOCKS=0` and `git diff` with `diff.autoRefreshIndex=false`, so neither
//! rewrites the index; `worktree`/`index` are only reported when a status digest actually changed.
//! An overflow of the kernel queue arriving while (or just after) the watcher ran its own status
//! is its own doing and is dropped, and any other overflow reports only what a status digest or
//! a refs/HEAD/stash/config snapshot shows changed.

use crate::api::{Api, RepoHandle};
use crate::error::GbError;
use crate::events::EventBus;
use crate::git::GitCli;
use crate::snapshot::WipCache;
use crate::worktree::list_worktrees;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

mod budget;
mod classify;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod covered;
mod event_loop;
mod git_state;
#[cfg(target_os = "linux")]
mod inotify;
mod lists;
mod plan;

pub use classify::{Classified, WatchedWorktree, classify};
use event_loop::{launch, watched_worktrees};
use git_state::{FileDigests, GitState, git_state};
pub(crate) use lists::{keep_lists_after_write, read_and_keep_lists};
pub use plan::{WatchPlan, plan};

#[cfg(target_os = "linux")]
type Backend = inotify::QuietInotify;
#[cfg(target_os = "macos")]
type Backend = covered::Covered<notify::RecommendedWatcher>;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
type Backend = notify::RecommendedWatcher;

pub const DEBOUNCE: Duration = Duration::from_millis(150);
pub const MAX_WAIT: Duration = Duration::from_secs(1);
/// The folders one repository may watch where the system sets no limit of its own (not Linux).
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

/// Test knobs (the defaults are production's).
#[derive(Debug, Clone)]
struct Tuning {
    /// At most this many flat watches, besides the budget's own limit.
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
    /// `INACTIVE_INTERVAL`.
    inactive_interval: Duration,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            max_flat: usize::MAX,
            max_watches: None,
            overflow_after_status: false,
            fail_lists: None,
            deaf: None,
            slow_rescan: None,
            inactive_interval: INACTIVE_INTERVAL,
        }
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
    /// What the last `git_state` read, so the next reads only the files that changed.
    file_digests: std::sync::Mutex<FileDigests>,
    /// Files `git check-ignore` found ignored while their writes kept coming (`Loop::drop_ignored`):
    /// their events are dropped as they arrive, before they wake the loop.
    ignored: std::sync::RwLock<HashSet<PathBuf>>,
}

impl Shared {
    /// Whether every path of `ev` is a file found ignored.
    fn all_ignored(&self, ev: &notify::Event) -> bool {
        !ev.need_rescan()
            && !ev.paths.is_empty()
            && self.ignored.read().is_ok_and(|set| !set.is_empty() && ev.paths.iter().all(|p| set.contains(p)))
    }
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
    pub parsed: Arc<crate::snapshot::ParsedStatus>,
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
        let state = git_state(&common, &worktrees, &self.shared.file_digests);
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

/// How far a watch's first pass is: the shown worktree's first status, then the others'.
#[derive(Debug, Default, Clone)]
struct FirstPass {
    /// The shown worktree's folders are watched and its status read: its changes are reported.
    ready: bool,
    /// The worktrees whose first status is in.
    read: BTreeSet<PathBuf>,
    /// Every worktree's.
    settled: bool,
}

/// The live watch of one repository. Dropping it stops the watch (no event is emitted after the
/// drop returns, except one already being sent) and withdraws its status-cache coverage.
pub struct RepoWatcher {
    shared: Arc<Shared>,
    stop: CancellationToken,
    /// The first pass's progress.
    ready: watch::Receiver<FirstPass>,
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
    ready: watch::Sender<FirstPass>,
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
        let shared = Arc::new(Shared {
            serial: SERIAL.fetch_add(1, Ordering::Relaxed),
            wakeups: AtomicU64::new(0),
            degraded: AtomicBool::new(false),
            lost: AtomicBool::new(false),
            watches: AtomicUsize::new(0),
            holds: AtomicUsize::new(0),
            released: tokio::sync::Notify::new(),
            absorbed: Default::default(),
            layout: std::sync::Mutex::new((PathBuf::new(), Vec::new())),
            file_digests: Default::default(),
            ignored: Default::default(),
        });
        let stop = CancellationToken::new();
        let (ready_tx, ready) = watch::channel(FirstPass::default());
        let (tx, rx) = mpsc::unbounded_channel();
        let (recheck, rechecks) = mpsc::unbounded_channel();
        let w = Self { shared: shared.clone(), stop: stop.clone(), ready, wip, inject: tx.clone(), recheck };
        (w, Handles { shared, stop, ready: ready_tx, tx, rx, recheck: rechecks })
    }

    /// Checks what an event may have been missed for (the window got the focus back): the
    /// refs/HEAD/stash/config/ignore rules snapshot against the watcher's last one, and the shown
    /// worktree's index against its last status (a stat, and its entries only if that moved).
    /// Whatever moved is handled as a change: reported, and the status of each worktree whose HEAD
    /// now resolves elsewhere (or of the shown one, its index or HEAD changed; of every one, if the
    /// ignore rules did) read again. Nothing moved runs no git. What's returned resolves once it's
    /// handled; `None` before the shown worktree's first status is in (which reads everything
    /// anyway).
    fn recheck(&self) -> Option<oneshot::Receiver<()>> {
        if !self.ready.borrow().ready {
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

    fn start_tuned(
        spec: WatchSpec,
        cli: GitCli,
        wip: Arc<WipCache>,
        bus: EventBus,
        tuning: Tuning,
    ) -> Result<Self, GbError> {
        let (w, handles) = Self::pending(wip.clone());
        launch(spec, cli, wip, bus, handles, tuning)?;
        Ok(w)
    }

    /// Waits for the shown worktree's first status: after it, its WIP is cached and every later
    /// change there is reported (or the watch has ended). The other worktrees' come after.
    pub async fn ready(&self) {
        let _ = self.ready.clone().wait_for(|p| p.ready).await;
    }

    /// Waits for every worktree's first status (or the end of the watch).
    pub async fn settled(&self) {
        let _ = self.ready.clone().wait_for(|p| p.settled).await;
    }

    /// Some worktree's directories aren't all watched (past the budget, or inotify's limit was
    /// hit): its status isn't cached.
    pub fn degraded(&self) -> bool {
        self.shared.degraded.load(Ordering::SeqCst)
    }

    /// Whether its status cache may stand in for status reads, for the worktrees it covers
    /// (`WipCache::covered`: those whose directories are all watched): set up, and no events
    /// lost.
    pub fn trusted(&self) -> bool {
        self.ready.borrow().ready && !self.shared.lost.load(Ordering::SeqCst)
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

impl Api {
    /// What to watch for `h`: its common dir and usable worktrees, canonical.
    async fn watch_spec(&self, id: u32, h: &RepoHandle) -> Result<WatchSpec, GbError> {
        let list = list_worktrees(&h.workdir).await?;
        let (repo, workdir, submodules) = (h.repo.clone(), h.workdir.clone(), self.submodules.clone());
        tokio::task::spawn_blocking(move || {
            let common_dir = crate::platform::fs::canonicalize(repo.to_thread_local().common_dir())?;
            Ok(WatchSpec {
                repo: id,
                handle: repo,
                workdir,
                common_dir,
                worktrees: watched_worktrees(&list),
                submodules,
            })
        })
        .await
        .map_err(|e| GbError::other(format!("watcher setup failed: {e}")))?
    }

    /// Starts watching `id` (the active tab's repo); if it's already watched, waits
    /// for that watch to be ready. The watcher is registered before its setup, so an
    /// `unwatchRepo` arriving meanwhile (requests run concurrently) stops it rather than being
    /// overtaken by it. Returns once the shown worktree's first status is in; the others' follow.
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
            let _ = ready.wait_for(|p| p.ready).await;
            return Ok(());
        }
        let setup = async {
            let spec = self.watch_spec(id, &h).await?;
            let (cli, wip, bus) = (self.cli.clone(), h.wip.clone(), self.bus.clone());
            tokio::task::spawn_blocking(move || {
                if stop.is_cancelled() { Ok(()) } else { launch(spec, cli, wip, bus, handles, Tuning::default()) }
            })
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
        let _ = ready.wait_for(|p| p.ready).await;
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

    /// Waits for `id`'s watch, while one is being set up, to read `worktree`'s first status (a
    /// canonical root; the shown one's comes first): a graph asked for meanwhile (a tab just opened
    /// or shown) reads the status cache that read filled, rather than running a status of its own
    /// beside the watch's. The other worktrees' it takes as cached until theirs are in
    /// (`WipCache::use_owed`).
    pub(crate) async fn watch_settled(&self, id: u32, worktree: &Path) {
        let ready = self.watchers.lock().expect("watchers poisoned").get(&id).map(|w| w.ready.clone());
        if let Some(mut ready) = ready {
            // Ends early (the sender is dropped) if it's unwatched or fails meanwhile.
            let _ = ready.wait_for(|p| p.settled || p.read.contains(worktree)).await;
        }
    }

    /// Waits for `id`'s watch, if any, to read every worktree's first status.
    #[cfg(test)]
    pub(crate) async fn watch_all_settled(&self, id: u32) {
        let ready = self.watchers.lock().expect("watchers poisoned").get(&id).map(|w| w.ready.clone());
        if let Some(mut ready) = ready {
            let _ = ready.wait_for(|p| p.settled).await;
        }
    }

    /// Whether `id`'s status cache is kept fresh by a ready watcher, for the worktrees it covers.
    /// Only then may a graph build reuse it (for those); otherwise it re-reads status.
    pub(crate) fn status_is_watched(&self, id: u32) -> bool {
        self.watchers.lock().expect("watchers poisoned").get(&id).is_some_and(RepoWatcher::trusted)
    }

    /// Ids of repos with a live watcher (every open tab's), sorted.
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

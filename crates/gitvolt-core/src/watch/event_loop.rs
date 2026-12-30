//! The watch loop: it sets up the watches (`launch`), gathers events into debounced batches
//! (`gather`, `Batch`), takes each one (`handle`), and reads the worktrees' status again.

use super::budget::Lease;
use super::classify::{WatchedWorktree, classify, is_lock, relevant};
use super::git_state::{GitState, changed_kinds, git_state, moved_tips};
use super::lists::untracked_counts;
use super::plan::{TrackedDirs, WatchPlan, Watches, plan_except, untracked_dirs};
use super::{AbsorbedRead, Backend, DEBOUNCE, FirstPass, Handles, MAX_WAIT, Shared, Tuning, WatchSpec};
use crate::diff::wip_lists;
use crate::error::{GbError, GbErrorKind};
use crate::events::{AppEvent, ChangeKind, EventBus};
use crate::git::GitCli;
use crate::snapshot::{Owed, WipCache, WipLists};
use crate::status::{FileStat, file_stat};
use crate::worktree::{Worktree, list_worktrees};
use notify::Watcher;
use notify::event::{EventKind, ModifyKind, RemoveKind, RenameMode};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

mod ignored;
mod pacing;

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
    /// A `.gitignore`, `info/exclude` or the config changed: what's ignored may have.
    excludes: bool,
    /// `info/exclude` (or its folder) was written: whether the rules changed is the snapshot's to
    /// say (`GitState::ignores`).
    exclude_file: bool,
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
        self.kinds.is_empty()
            && !self.overflow
            && !self.recheck
            && !self.topology
            && !self.exclude_file
            && self.gone.is_empty()
            && self.vanished.is_empty()
    }

    fn add(&mut self, ev: &notify::Event, at: Instant, spec: &WatchSpec) {
        if ev.need_rescan() {
            self.overflow = true;
            self.lost.get_or_insert_with(|| ev.info().unwrap_or("event queue overflow").to_string());
            return;
        }
        let linked = spec.common_dir.join("worktrees");
        let info = spec.common_dir.join("info");
        for (i, p) in ev.paths.iter().enumerate() {
            let gone = match ev.kind {
                // A lock file renamed into place (`index.lock` → `index`, a refresh's own write
                // too) is no folder gone: its other half tells what changed. Taken for one, every
                // such write woke the loop for nothing.
                _ if is_lock(p) => false,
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
            if cfg!(windows)
                && matches!(ev.kind, EventKind::Modify(ModifyKind::Any | ModifyKind::Metadata(_)))
                && p.is_dir()
            {
                continue;
            }
            if *p == linked || p.parent() == Some(linked.as_path()) {
                self.topology = true;
                continue;
            }
            if *p == info || *p == info.join("exclude") {
                self.exclude_file = true;
            }
            if self.exclude_file || p.file_name().is_some_and(|n| n == ".gitignore") {
                self.excludes = true;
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
pub(super) async fn gather(
    first: (notify::Event, Instant),
    rx: &mut mpsc::UnboundedReceiver<notify::Event>,
    stop: &CancellationToken,
    own: impl Fn(&notify::Event) -> bool,
) -> Option<Vec<(notify::Event, Instant)>> {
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

/// The usable worktrees of a `git worktree list`, with canonical paths (blocking: opens each).
pub(super) fn watched_worktrees(list: &[Worktree]) -> Vec<WatchedWorktree> {
    list.iter()
        .filter(|w| !w.bare && !w.prunable && w.path.is_dir())
        .filter_map(|w| {
            let git_dir = crate::platform::fs::canonicalize(gix::open(&w.path).ok()?.git_dir()).ok()?;
            Some(WatchedWorktree { root: crate::platform::fs::canonicalize(&w.path).ok()?, git_dir })
        })
        .collect()
}

/// Sets up inotify for `spec` and spawns the watch loop (blocking; see `RepoWatcher::start`).
pub(super) fn launch(
    spec: WatchSpec,
    cli: GitCli,
    wip: Arc<WipCache>,
    bus: EventBus,
    h: Handles,
    tuning: Tuning,
) -> Result<(), GbError> {
    let (tx, deaf, shared) = (h.tx.clone(), tuning.deaf.clone(), h.shared.clone());
    let handler = move |res: notify::Result<notify::Event>| match res {
        Ok(_) if deaf.as_ref().is_some_and(|d| d.load(Ordering::SeqCst)) => {}
        Ok(ev) if shared.all_ignored(&ev) => {}
        Ok(ev) if relevant(&ev) => {
            let _ = tx.send(ev);
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("file watcher: {e}"),
    };
    let w = Backend::new(handler, notify::Config::default())
        .map_err(|e| GbError::new(GbErrorKind::Io, format!("file watcher: {e}")))?;
    let mut lease = Lease::default();
    let cap = tuning.max_flat.min(lease.available());
    let mut tracked = TrackedDirs::new();
    let shown = shown_worktree(&wip, &spec);
    // The shown worktree's folders first: the others' are watched as their first status is read.
    let unplanned: BTreeSet<PathBuf> = spec.worktrees.iter().map(|w| w.root.clone()).filter(|r| *r != shown).collect();
    let base = plan_except(&spec.common_dir, &shown_first(&spec.worktrees, &shown), &unplanned, cap, &mut tracked);
    let mut watches =
        Watches { w, applied: WatchPlan::default(), max: tuning.max_watches, full: false, limited: BTreeSet::new() };
    watches.sync(&base);
    lease.hold(watches.applied.len());
    let truncated = if base.truncated() {
        format!(
            ", {} of them past the budget of {cap} folders (changes there may be missed, so their status is re-read)",
            base.partial.len()
        )
    } else {
        String::new()
    };
    tracing::info!(
        "watching {}: {} worktree(s), {} folders flat and {} recursive{truncated}",
        spec.workdir.display(),
        spec.worktrees.len(),
        base.flat.len(),
        base.recursive.len()
    );
    h.shared.watches.store(watches.applied.len(), Ordering::SeqCst);
    *h.shared.layout.lock().expect("layout poisoned") = (spec.common_dir.clone(), spec.worktrees.clone());
    let git = git_state(&spec.common_dir, &spec.worktrees, &h.shared.file_digests);
    let armed = wip.now();
    let state = Loop {
        armed,
        unread: BTreeSet::new(),
        unplanned,
        partial: base.partial.clone(),
        base,
        rewatch_due: true,
        tracked,
        lease,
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
        whole: BTreeSet::new(),
        unconfirmed: HashMap::new(),
        trust_set: false,
        deferred: HashMap::new(),
        runs: HashMap::new(),
        indexes: HashMap::new(),
        index_stats: HashMap::new(),
        last_rescan: None,
        held_rescan: None,
        ignore: HashMap::new(),
    };
    tokio::spawn(state.run(h.rx, h.recheck, h.ready));
    Ok(())
}

/// The worktree the tab shows (the last graph's `active`, else the one opened).
fn shown_worktree(wip: &WipCache, spec: &WatchSpec) -> PathBuf {
    wip.active()
        .unwrap_or_else(|| crate::platform::fs::canonicalize(&spec.workdir).unwrap_or_else(|_| spec.workdir.clone()))
}

/// `worktrees`, `shown` first: what the watch budget is given to first.
fn shown_first(worktrees: &[WatchedWorktree], shown: &Path) -> Vec<WatchedWorktree> {
    let mut ordered = worktrees.to_vec();
    ordered.sort_by_key(|w| w.root != shown);
    ordered
}

struct Loop {
    spec: WatchSpec,
    watches: Watches,
    /// The tracked-directory plan, recomputed after HEAD, index or worktree-list changes.
    base: WatchPlan,
    /// What `base` was planned from: each worktree's tracked directories, by its index's stat.
    tracked: TrackedDirs,
    /// The worktrees the last `rewatch` left directories of out.
    partial: BTreeSet<PathBuf>,
    /// The worktrees whose first status isn't read yet (`first_read`): not covered until it is.
    unread: BTreeSet<PathBuf>,
    /// Those of them whose folders aren't watched yet: the shown one's are, from the start.
    unplanned: BTreeSet<PathBuf>,
    /// The plan or the untracked directories changed (or a planned folder was missing) since
    /// the last `rewatch`.
    rewatch_due: bool,
    /// This repository's part of the watch budget.
    lease: Lease,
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
    /// The worktrees the last `update_trust` found whole (none of their folders left out).
    whole: BTreeSet<PathBuf>,
    /// Worktrees whose folders all became watched after the first pass: a change in one that
    /// wasn't watched may have gone unseen, so each is covered only once a status read stamped
    /// above this (`WipCache::now` then) is in.
    unconfirmed: HashMap<PathBuf, u64>,
    /// `update_trust` ran (after the first pass, whose reads started once the watches were in).
    trust_set: bool,
    /// Per worktree root: file changes held back (`schedule`).
    deferred: HashMap<PathBuf, Deferred>,
    /// Per worktree root: its last status read.
    runs: HashMap<PathBuf, LastRun>,
    /// Per worktree root: its index's entries (`status::index_digest`) just before its last
    /// status read.
    indexes: HashMap<PathBuf, u64>,
    /// Per worktree root: its index file's stat just before its last status read, for `recheck`
    /// (which reads the entries only when this moved).
    index_stats: HashMap<PathBuf, Option<FileStat>>,
    /// When the last full rescan (lost events) ran.
    last_rescan: Option<Instant>,
    /// A rescan held back until `RESCAN_INTERVAL` after the last one: when, and what lost events.
    held_rescan: Option<(Instant, String)>,
    /// Per worktree root: files whose writes kept coming, by whether `git check-ignore` found
    /// them ignored (`drop_ignored`).
    ignore: HashMap<PathBuf, ignored::Answers>,
    /// `WipCache::now` once the watches were in place: a status read stamped later sees what
    /// changed before the watch, so the first pass may share it.
    armed: u64,
}

impl Loop {
    async fn run(
        mut self,
        mut rx: mpsc::UnboundedReceiver<notify::Event>,
        mut rechecks: mpsc::UnboundedReceiver<oneshot::Sender<()>>,
        ready: watch::Sender<FirstPass>,
    ) {
        if self.stop.is_cancelled() {
            return;
        }
        // The first pass: the shown worktree's status alone (its graph waits for it), then the
        // others' (graphs take what's cached of them meanwhile, `WipCache::use_owed`). Each
        // worktree's shown first if the tab moved to it meanwhile.
        self.unread = self.roots().collect();
        let mut next = self.first_turn();
        self.wip.owe(self.shared.serial, self.unread.difference(&next).cloned());
        loop {
            self.first_read(&next).await;
            ready.send_modify(|p| {
                p.ready = true;
                p.read.extend(next.iter().cloned());
            });
            if self.unread.is_empty() || self.stop.is_cancelled() {
                break;
            }
            next = self.first_turn();
        }
        self.quiet_until = Instant::now() + DEBOUNCE;
        ready.send_modify(|p| p.settled = true);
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
                let Some(gathered) =
                    gather((first, Instant::now()), &mut rx, &self.stop, |ev| self.own_overflow(ev)).await
                else {
                    return;
                };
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
            self.drop_refresh_writes(&mut batch).await;
            self.drop_ignored(&mut batch).await;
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

    /// The first pass's next read of the `unread` worktrees: the shown one alone, else the rest.
    fn first_turn(&self) -> BTreeSet<PathBuf> {
        let active = self.active();
        if self.unread.contains(&active) { BTreeSet::from([active]) } else { self.unread.clone() }
    }

    /// A step of the first pass: `roots`' folders watched (if they weren't yet), then their
    /// status read, the untracked folders watched, and a worktree reported whose status changed
    /// since a graph last read it, or that a graph showed otherwise meanwhile (owed). Which of its
    /// files or index changed is unknown, so it reports both kinds.
    async fn first_read(&mut self, roots: &BTreeSet<PathBuf>) {
        if roots.iter().any(|r| self.unplanned.contains(r)) {
            self.unplanned.retain(|r| !roots.contains(r));
            self.replan().await;
            self.rewatch();
            // Their reads must start once their folders are watched.
            self.armed = self.wip.now();
        }
        let mut changed = self.refresh_status(roots, true, &HashMap::new(), true).await;
        self.unread.retain(|r| !roots.contains(r));
        let mut kinds = BTreeSet::from([ChangeKind::Worktree, ChangeKind::Index]);
        if self.submodules_changed(roots).await {
            kinds.insert(ChangeKind::Submodules);
        }
        if self.trust_set {
            // Read once their folders were watched: covered at once, not read again (`unconfirmed`).
            let whole: Vec<PathBuf> = roots.iter().filter(|r| !self.partial.contains(*r)).cloned().collect();
            self.whole.extend(whole);
        }
        self.update_trust();
        for (root, owed) in self.wip.settle_owed(self.shared.serial, roots) {
            if let Owed::Shown(seen) = owed
                && self.wip.get(&root).is_some_and(|e| match seen {
                    Some(digest) => digest != e.digest,
                    None => !e.counts.is_empty() || crate::in_progress::mid_operation(&root),
                })
            {
                changed.insert(root.display().to_string());
            }
        }
        self.emit(kinds, changed);
    }

    fn roots(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.spec.worktrees.iter().map(|w| w.root.clone())
    }

    /// Watched worktrees whose directory no longer exists.
    fn vanished(&self) -> Vec<PathBuf> {
        self.roots().filter(|r| !r.is_dir()).collect()
    }

    /// The worktree the tab shows (the last graph's `active`, else the one opened).
    fn active(&self) -> PathBuf {
        shown_worktree(&self.wip, &self.spec)
    }

    /// How many folders this repository may watch now.
    fn cap(&self) -> usize {
        self.tuning.max_flat.min(self.lease.available())
    }

    /// `root`'s untracked directories are `dirs` now.
    fn set_untracked(&mut self, root: &Path, dirs: BTreeSet<PathBuf>) {
        if self.untracked.get(root) != Some(&dirs) {
            self.untracked.insert(root.to_path_buf(), dirs);
            self.rewatch_due = true;
        }
    }

    /// `absorbed`: what `take_absorbed` found for it.
    async fn handle(&mut self, batch: Batch, absorbed: (bool, HashMap<PathBuf, AbsorbedRead>)) {
        let (rebased, reads) = absorbed;
        if self.watches.forget(batch.gone.iter().chain(&batch.vanished)) {
            self.rewatch_due = true;
        }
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
        } else if kinds.contains(&ChangeKind::Head) || kinds.contains(&ChangeKind::Index) || batch.exclude_file {
            // A checkout may add or remove tracked directories, and `.git/info` may be new.
            self.replan().await;
        } else {
            replanned = false;
        }
        let git_kinds = [ChangeKind::Refs, ChangeKind::Head, ChangeKind::Stash, ChangeKind::Config, ChangeKind::State];
        let mut next = None;
        if batch.overflow
            || batch.recheck
            || batch.exclude_file
            || rebased
            || git_kinds.iter().any(|k| kinds.contains(k))
        {
            let (c, w, shared) = (self.spec.common_dir.clone(), self.spec.worktrees.clone(), self.shared.clone());
            next = tokio::task::spawn_blocking(move || git_state(&c, &w, &shared.file_digests)).await.ok();
        }
        // A commit, reset or pull on a checked-out branch (with the git CLI, say) moves the commit
        // its worktree's status compares with, though neither its HEAD nor its index entries
        // need change: read it again, or the WIP row keeps what was just committed as staged.
        let moved = next.as_ref().map(|next| moved_tips(&self.git, next)).unwrap_or_default();
        status.extend(moved.iter().cloned());
        // Other ignore rules: files of any worktree may have joined or left its status.
        let ignores = next.as_ref().is_some_and(|next| next.ignores != self.git.ignores);
        if ignores {
            status.extend(self.roots());
            kinds.insert(ChangeKind::Worktree);
            self.forget_ignored();
        }
        if batch.overflow {
            tracing::warn!(
                "file events were lost ({}): re-reading the refs and every worktree's status",
                batch.lost.as_deref().unwrap_or("overflow")
            );
            status.extend(self.roots());
            // Whatever those reads find changed is reported (`emit` drops these when nothing did).
            kinds.extend([ChangeKind::Worktree, ChangeKind::Index]);
        }
        // What the focus check found that no event told: the shown worktree's index or HEAD
        // changed since its last status (its file changes aren't checked: that's a full status).
        let mut rechecked = None;
        if batch.recheck {
            let active = self.active();
            let head = next.as_ref().is_some_and(|n| n.heads != self.git.heads);
            if self.spec.worktrees.iter().any(|w| w.root == active)
                && !status.contains(&active)
                && (head || self.index_moved(&active).await)
            {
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
        // watcher's. An event after it started (an outside change meanwhile) gets a read, and so
        // do changed ignore rules, whenever they did.
        if !batch.overflow && !ignores {
            for (root, read) in reads {
                let last = batch.arrived.get(&root).max(batch.indexed.get(&root));
                if last.is_some_and(|at| *at < read.started) && status.remove(&root) {
                    let dirs = untracked_dirs(&root, &read.parsed.entries);
                    self.set_untracked(&root, dirs);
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
            if batch.recheck && (!found.is_empty() || !moved.is_empty() || rechecked.is_some() || ignores) {
                tracing::info!(
                    "focus check: {found:?} changed with no file event; HEAD moved in {moved:?}; index re-read in {rechecked:?}; ignore rules changed: {ignores}"
                );
            } else if !found.is_empty() || ignores {
                tracing::debug!(
                    "git state changed: {found:?}; HEAD moved in {moved:?}; ignore rules changed: {ignores}"
                );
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
        let Some(file) = self.spec.worktrees.iter().find(|w| w.root == root).map(|w| w.git_dir.join("index")) else {
            return false;
        };
        let stat = file_stat(&file);
        if self.index_stats.get(root).is_some_and(|s| *s == stat) {
            return false;
        }
        let digest = self.wip.index_digests.read(root).await;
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
            self.rewatch_due = true;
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
        let Ok(next) = tokio::task::spawn_blocking(move || watched_worktrees(&list)).await else {
            return Default::default();
        };
        let old: BTreeSet<PathBuf> = self.roots().collect();
        let new: BTreeSet<PathBuf> = next.iter().map(|w| w.root.clone()).collect();
        let (added, removed): (BTreeSet<PathBuf>, BTreeSet<PathBuf>) =
            (new.difference(&old).cloned().collect(), old.difference(&new).cloned().collect());
        for r in &removed {
            self.digests.remove(r);
            self.untracked.remove(r);
            self.rewatch_due = true;
        }
        self.spec.worktrees = next;
        *self.shared.layout.lock().expect("layout poisoned") =
            (self.spec.common_dir.clone(), self.spec.worktrees.clone());
        self.replan().await;
        (added, removed)
    }

    /// Plans the watches again, reading only the indexes that changed (`TrackedDirs`).
    async fn replan(&mut self) {
        let (c, w, cap) = (self.spec.common_dir.clone(), shown_first(&self.spec.worktrees, &self.active()), self.cap());
        let unplanned = self.unplanned.clone();
        let mut tracked = std::mem::take(&mut self.tracked);
        let Ok((next, tracked)) = tokio::task::spawn_blocking(move || {
            let next = plan_except(&c, &w, &unplanned, cap, &mut tracked);
            (next, tracked)
        })
        .await
        else {
            return;
        };
        self.tracked = tracked;
        if next != self.base {
            self.base = next;
            self.rewatch_due = true;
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
    async fn refresh_status(
        &mut self,
        roots: &BTreeSet<PathBuf>,
        first: bool,
        touched: &HashMap<PathBuf, BTreeSet<String>>,
        relist: bool,
    ) -> BTreeSet<String> {
        // The lists read blobs (HEAD's side of a change), maybe from a pack fetched since.
        if crate::api::odb_nearly_full(&self.spec.handle)
            && let Ok(fresh) = gix::ThreadSafeRepository::open_opts(&self.spec.workdir, crate::api::open_options())
        {
            self.spec.handle = fresh;
        }
        let active = self.active();
        // Before the reads: an index written after this is a change to `recheck`.
        let stats: HashMap<PathBuf, Option<FileStat>> = self
            .spec
            .worktrees
            .iter()
            .filter(|w| roots.contains(&w.root))
            .map(|w| (w.root.clone(), file_stat(&w.git_dir.join("index"))))
            .collect();
        let (cli, wip, handle, fail, active, armed, partial) =
            (&self.cli, &self.wip, &self.spec.handle, &self.tuning.fail_lists, &active, self.armed, &self.partial);
        let reads = roots
            .iter()
            .filter(|root| {
                still_a_worktree(root) && !crate::status::checkout_pending(root) && !crate::status::index_locked(root)
            })
            .map(|root| async move {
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
                if let Ok(crate::status::StatusRead { stamp, parsed, .. }) = &res
                    && !first
                {
                    let digest = parsed.entry.digest;
                    let prev = wip.lists(root);
                    let touched = touched.get(root);
                    let written = touched.is_some_and(|t| {
                        parsed
                            .entries
                            .iter()
                            .any(|e| t.contains(&e.path) || e.orig_path.as_ref().is_some_and(|o| t.contains(o)))
                    });
                    // Kept for the shown worktree (its WIP row selects at once), and for another one
                    // only while its lists are read (its WIP row selected): the others get counts.
                    // None for a worktree some of whose folders aren't watched: never served.
                    let wanted = (root == active || wip.served(root)) && !partial.contains(root);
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
                            wip_lists(handle, cli, root, parsed.entries.clone(), &reuse, permit.as_ref()).await
                        };
                        lists = Some(res.map(|(staged, unstaged)| {
                            (prev.map(|p| p.version), WipLists::new(*stamp, digest, staged, unstaged))
                        }));
                    }
                }
                (root, res, lists, unread)
            });
        let mut changed = BTreeSet::new();
        for (root, res, lists, unread) in futures_util::future::join_all(reads).await {
            match res {
                Ok(crate::status::StatusRead { stamp, parsed, index, before }) => {
                    if self.unconfirmed.get(root).is_some_and(|since| stamp > *since) {
                        self.unconfirmed.remove(root);
                    }
                    match index {
                        Some(d) => self.indexes.insert(root.clone(), d),
                        None => self.indexes.remove(root),
                    };
                    self.index_stats.insert(root.clone(), stats.get(root).copied().flatten());
                    let entry = parsed.entry;
                    let differs = if first {
                        before.is_some_and(|b| b.digest != entry.digest)
                    } else {
                        self.digests.get(root) != Some(&entry.digest)
                    };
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
                                tracing::debug!(
                                    "{} stopped being a worktree during its WIP file lists: {e}",
                                    root.display()
                                );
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
                    self.set_untracked(root, untracked_dirs(root, &parsed.entries));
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
    /// under a recursive watch), within the budget, the shown worktree's first. Only when either
    /// changed since (or a planned folder was missing then: it may be back).
    fn rewatch(&mut self) {
        if !self.rewatch_due {
            return;
        }
        let mut next = self.base.clone();
        let cap = self.cap();
        let active = self.active();
        let mut roots: Vec<&PathBuf> =
            self.untracked.keys().filter(|r| self.spec.worktrees.iter().any(|w| w.root == **r)).collect();
        roots.sort_by_key(|r| (**r != active, *r));
        for root in roots {
            for d in &self.untracked[root] {
                if next.flat.contains(d) || next.recursive.iter().any(|r| d.starts_with(r)) {
                    continue;
                }
                if next.flat.len() >= cap {
                    next.partial.insert(root.clone());
                    break;
                }
                next.flat.insert(d.clone());
            }
        }
        self.watches.sync(&next);
        self.lease.hold(self.watches.applied.len());
        self.shared.watches.store(self.watches.applied.len(), Ordering::SeqCst);
        self.rewatch_due = !self.watches.full && self.watches.applied.len() < next.len();
        let mut partial = next.partial;
        // Past inotify's own limit: the worktrees of the folders it couldn't watch, or all of
        // them if it was one of the repository's own (refs, HEADs, the index).
        for p in &self.watches.limited {
            let git =
                p.starts_with(&self.spec.common_dir) || self.spec.worktrees.iter().any(|w| p.starts_with(&w.git_dir));
            let owner =
                self.spec.worktrees.iter().filter(|w| p.starts_with(&w.root)).max_by_key(|w| w.root.as_os_str().len());
            match owner {
                Some(w) if !git => {
                    partial.insert(w.root.clone());
                }
                _ => {
                    partial.extend(self.roots());
                    break;
                }
            }
        }
        self.partial = partial;
    }

    /// Covers the worktrees whose folders are all watched in the status cache (none while
    /// events were lost, or once stopped). A worktree that stops being covered is reported
    /// changed, so the UI drops the WIP lists it held: changes there may now go unseen. One that
    /// becomes whole is read again at once, and covered once that's in (`unconfirmed`).
    fn update_trust(&mut self) {
        let roots: BTreeSet<PathBuf> = self.roots().collect();
        // Those whose first status isn't read yet are left out, not partial.
        let read: BTreeSet<PathBuf> = roots.difference(&self.unread).cloned().collect();
        let whole: BTreeSet<PathBuf> =
            if self.stop.is_cancelled() { BTreeSet::new() } else { read.difference(&self.partial).cloned().collect() };
        self.shared.degraded.store(whole.len() < read.len(), Ordering::SeqCst);
        if self.trust_set {
            let now = self.wip.now();
            for root in whole.difference(&self.whole) {
                if self.unconfirmed.insert(root.clone(), now).is_none() {
                    let due = Instant::now();
                    self.deferred.entry(root.clone()).or_insert(Deferred { due, touched: BTreeSet::new() }).due = due;
                }
            }
        }
        self.trust_set = true;
        self.unconfirmed.retain(|root, _| whole.contains(root));
        // A held rescan withdraws the coverage until it runs, without a report: it reports what
        // it finds.
        let lost = self.held_rescan.is_some();
        self.shared.lost.store(lost, Ordering::SeqCst);
        if lost || self.stop.is_cancelled() {
            self.wip.uncover(self.shared.serial);
        } else {
            let covered = whole.iter().filter(|r| !self.unconfirmed.contains_key(*r)).cloned().collect();
            self.wip.cover(self.shared.serial, covered);
        }
        let dropped: BTreeSet<String> =
            self.whole.difference(&whole).filter(|r| roots.contains(*r)).map(|r| r.display().to_string()).collect();
        if !dropped.is_empty() {
            self.emit(BTreeSet::from([ChangeKind::Worktree, ChangeKind::Index]), dropped);
        }
        self.whole = whole;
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
        let versions =
            changed.iter().filter_map(|w| Some((w.clone(), self.wip.fresh_lists(Path::new(w))?.version))).collect();
        self.bus.emit(AppEvent::RepoChanged {
            repo: self.spec.repo,
            kinds: kinds.into_iter().collect(),
            worktrees: changed.into_iter().collect(),
            versions,
        });
    }
}

/// `root` still has its `.git` (a directory, or a linked worktree's file). `git worktree
/// remove` deletes it before the rest: a git command then run there finds no repository, and
/// `git diff --cached` even falls back to `--no-index`, failing with "unknown option `cached'".
/// Such a worktree is on its way out (`forget_worktrees`), not a failure.
fn still_a_worktree(root: &Path) -> bool {
    root.join(".git").exists()
}

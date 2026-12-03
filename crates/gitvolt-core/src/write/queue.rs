//! The action queue and the write lock.
//!
//! One per repository, keyed by its canonical common dir, and shared by every tab and worktree
//! of it, since refs and stashes are shared. User writes run one at a time, in click order: an
//! item is never dropped, merged with another, or overtaken by a later one. A failure stops
//! the items queued behind it (a Cancel stops nothing); they stay listed until Resume (each
//! re-resolves when it runs) or Clear. A background fetch isn't an item: it runs only when the queue is idle, and enqueuing a
//! user op cancels it. Immediate writes (stage, discards, …) skip the queue and take `lock` directly.

use crate::error::{GbError, GbErrorKind};
use crate::events::OpKind;
use crate::journal::RefMove;
use crate::write::types::{Expect, QueueItem, QueueStatePayload, QueueStop};
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio_util::sync::CancellationToken;

/// A repository's write lock and action queue.
///
/// For the pipeline built on this:
/// - under the lock, a write that holds the watcher (`RepoWatcher::hold`) calls `absorb` as late
///   as possible, after its last git command, and always refreshes after the write, whatever
///   the outcome;
/// - the journal's `recover()` runs once per process, at a repository's first open, never while
///   a write holds this lock, and never on a live owner's pending entry (another instance's
///   write in flight).
pub(crate) struct RepoWrites {
    /// Taken by every write for its local phases (a network transfer runs outside it). An
    /// `Arc`, so a write can release it mid-run and take it again (`WriteCx::unlock`).
    pub(crate) lock: Arc<tokio::sync::Mutex<()>>,
    /// Held exclusively with `lock` (`WriteGuard`), and shared by a read that refreshes the
    /// index (`RefreshPermit`): the two never overlap.
    pub(crate) refresh_gate: Arc<tokio::sync::RwLock<()>>,
    pub(crate) queue: WriteQueue,
    /// The open repo ids sharing this common dir (one per tab's worktree).
    ids: Arc<Mutex<BTreeSet<u32>>>,
    /// Writes waiting in `acquire` for `lock`.
    waiting: std::sync::atomic::AtomicUsize,
}

/// A write's hold on its repository (`RepoWrites::acquire`): the write lock, and the refresh
/// gate, so no read refreshes the index while it runs.
pub(crate) struct WriteGuard {
    _gate: tokio::sync::OwnedRwLockWriteGuard<()>,
    _lock: tokio::sync::OwnedMutexGuard<()>,
}

/// Lets a read refresh the index's stat info as the same git command does in a terminal (git's
/// optional locks). A refresh holds `index.lock` for a moment, and a write's git command that
/// finds it there fails ("Another git process seems to be running"), so a permit exists only
/// while no GitVolt write runs: a read shares the refresh gate, or the write itself reads.
pub(crate) enum RefreshPermit<'a> {
    Read(#[allow(dead_code)] tokio::sync::OwnedRwLockReadGuard<()>),
    Writer(#[allow(dead_code)] &'a WriteGuard),
}

impl RefreshPermit<'static> {
    /// A permit while no write holds `gate` (none waits for it either); `None` otherwise: the
    /// read then leaves the index alone, as with `GIT_OPTIONAL_LOCKS=0`.
    pub(crate) fn try_read(gate: &Arc<tokio::sync::RwLock<()>>) -> Option<Self> {
        gate.clone().try_read_owned().ok().map(RefreshPermit::Read)
    }
}

/// Counts a waiter out of `RepoWrites::waiting` however its wait ends.
struct Waiting<'a>(&'a std::sync::atomic::AtomicUsize);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl RepoWrites {
    /// Takes the write lock (FIFO), counted in `waiting` while it waits. The guard is owned: it
    /// lives in the write's `WriteCx`, which may drop it for a network transfer and take it
    /// again (`WriteCx::unlock`/`relock`/`network`).
    pub(crate) async fn acquire(&self) -> WriteGuard {
        self.waiting.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _counted = Waiting(&self.waiting);
        let lock = self.lock.clone().lock_owned().await;
        // A read refreshing the index right now (a status, tens of milliseconds) ends first.
        let gate = self.refresh_gate.clone().write_owned().await;
        WriteGuard { _gate: gate, _lock: lock }
    }

    /// How many writes wait for the lock (tests wait on it instead of on the clock).
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> usize {
        self.waiting.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// `emit(id, state)` announces a change to every open id.
    pub(crate) fn new(emit: impl Fn(u32, &QueueStatePayload) + Send + Sync + 'static) -> Self {
        let ids: Arc<Mutex<BTreeSet<u32>>> = Arc::default();
        let to = ids.clone();
        let queue = WriteQueue::new(Box::new(move |s| {
            for id in to.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                emit(*id, s);
            }
        }));
        Self {
            lock: Arc::new(tokio::sync::Mutex::new(())),
            refresh_gate: Arc::default(),
            queue,
            ids,
            waiting: Default::default(),
        }
    }

    pub(crate) fn add_id(&self, id: u32) {
        self.ids.lock().unwrap_or_else(|e| e.into_inner()).insert(id);
    }

    pub(crate) fn ids(&self) -> Vec<u32> {
        self.ids.lock().unwrap_or_else(|e| e.into_inner()).iter().copied().collect()
    }

    /// Nothing runs, waits, is queued or stopped, and nobody holds the lock: `this` (the map's
    /// own `Arc`) can go, and a fresh one later is the same as keeping it.
    pub(crate) fn idle(this: &Arc<Self>) -> bool {
        let s = this.queue.state();
        Arc::strong_count(this) == 1
            && Arc::strong_count(&this.lock) == 1
            && s.running.is_none()
            && s.queued.is_empty()
            && s.stopped.is_none()
    }
}

type OnChange = Box<dyn Fn(&QueueStatePayload) + Send + Sync>;

pub(crate) struct WriteQueue {
    inner: Mutex<Inner>,
    wake: tokio::sync::Notify,
    on_change: OnChange,
}

struct Item {
    id: u64,
    label: String,
    kind: OpKind,
    op: u64,
}

#[derive(Default)]
struct Inner {
    next: u64,
    queued: VecDeque<Item>,
    running: Option<Item>,
    stopped: Option<QueueStop>,
    /// Removed (×) or cleared while queued: their `turn` returns Cancelled.
    dropped: HashSet<u64>,
    background: Option<CancellationToken>,
    /// The ref moves finished items made, stamped with when they finished (for `carry`).
    moves: Vec<(u64, RefMove)>,
    finished: u64,
}

impl Inner {
    fn payload(&self) -> QueueStatePayload {
        let info = |i: &Item| QueueItem { id: i.id, label: i.label.clone(), kind: i.kind, op: i.op };
        QueueStatePayload {
            running: self.running.as_ref().map(info),
            queued: self.queued.iter().map(info).collect(),
            stopped: self.stopped.clone(),
        }
    }
}

/// A place in the queue. Dropped before its turn (the request went away), it leaves the queue.
pub(crate) struct Ticket<'q> {
    q: &'q WriteQueue,
    id: u64,
    seq: u64,
    armed: bool,
    /// The op's cancel (`cancel_on`): cancelled while waiting, the item leaves the queue.
    cancel: Option<CancellationToken>,
}

impl Ticket<'_> {
    /// Cancelling `token` before this item's turn takes it out of the queue at once: its `turn`
    /// is `Cancelled` and nothing stops (a Cancel stops the rest only once the item runs).
    pub(crate) fn cancel_on(mut self, token: CancellationToken) -> Self {
        self.cancel = Some(token);
        self
    }
}

/// The running item's turn. `finish` it; a dropped unfinished slot counts as a failure.
pub(crate) struct Slot<'q> {
    q: &'q WriteQueue,
    #[allow(dead_code)] // nothing reads it yet (the queue ops)
    pub(crate) id: u64,
    seq: u64,
    done: bool,
}

/// A background fetch's turn: only while the queue is idle.
pub(crate) struct BackgroundSlot<'q> {
    q: &'q WriteQueue,
}

impl WriteQueue {
    pub(crate) fn new(on_change: OnChange) -> Self {
        Self { inner: Mutex::default(), wake: tokio::sync::Notify::new(), on_change }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Calls `f` under the lock, then announces the new state and wakes every waiter.
    /// `on_change` runs under the lock, so announcements arrive in the order the changes were
    /// made (a later state never lands before an earlier one). It must not touch the queue.
    fn change<T>(&self, f: impl FnOnce(&mut Inner) -> T) -> T {
        let out = {
            let mut g = self.lock();
            let out = f(&mut g);
            (self.on_change)(&g.payload());
            out
        };
        self.wake.notify_waiters();
        out
    }

    pub(crate) fn enqueue(&self, label: &str, kind: OpKind, op: u64) -> Ticket<'_> {
        let (id, seq) = self.change(|g| {
            g.next += 1;
            let id = g.next;
            g.queued.push_back(Item { id, label: label.to_string(), kind, op });
            if let Some(bg) = &g.background {
                // Fetch is idempotent; the next interval retries it.
                bg.cancel();
            }
            (id, g.finished)
        });
        Ticket { q: self, id, seq, armed: true, cancel: None }
    }

    /// Waits until `ticket` is at the front, nothing runs, the queue isn't stopped and no
    /// background fetch is still stopping. `Cancelled` at once if the item is removed, cleared,
    /// or its `cancel_on` token is cancelled while it waits.
    pub(crate) async fn turn<'q>(&'q self, mut ticket: Ticket<'q>) -> Result<Slot<'q>, GbError> {
        loop {
            let notified = self.wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if ticket.cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
                // Still armed: dropping the ticket takes it out of the queue and announces it.
                return Err(GbError::new(GbErrorKind::Cancelled, "Cancelled"));
            }
            {
                let mut g = self.lock();
                if g.dropped.remove(&ticket.id) {
                    ticket.armed = false;
                    return Err(GbError::new(GbErrorKind::Cancelled, "Removed from the queue"));
                }
                let front = g.queued.front().is_some_and(|i| i.id == ticket.id);
                if front && g.running.is_none() && g.stopped.is_none() && g.background.is_none() {
                    let item = g.queued.pop_front().expect("front");
                    g.running = Some(item);
                    (self.on_change)(&g.payload());
                    drop(g);
                    ticket.armed = false;
                    return Ok(Slot { q: self, id: ticket.id, seq: ticket.seq, done: false });
                }
            }
            match ticket.cancel.clone() {
                Some(cancel) => {
                    tokio::select! {
                        () = &mut notified => {}
                        () = cancel.cancelled() => {}
                    }
                }
                None => notified.await,
            }
        }
    }

    pub(crate) fn state(&self) -> QueueStatePayload {
        self.lock().payload()
    }

    /// A queued item's ×. `false` if it isn't queued (running, done, or unknown).
    pub(crate) fn remove(&self, id: u64) -> bool {
        self.change(|g| match g.queued.iter().position(|i| i.id == id) {
            Some(at) => {
                g.queued.remove(at);
                g.dropped.insert(id);
                true
            }
            None => false,
        })
    }

    pub(crate) fn resume(&self) {
        self.change(|g| g.stopped = None);
    }

    pub(crate) fn clear(&self) {
        self.change(|g| {
            let ids: Vec<u64> = g.queued.drain(..).map(|i| i.id).collect();
            g.dropped.extend(ids);
            g.stopped = None;
        });
    }

    pub(crate) fn try_background(&self, cancel: CancellationToken) -> Option<BackgroundSlot<'_>> {
        let mut g = self.lock();
        if g.running.is_some() || !g.queued.is_empty() || g.background.is_some() {
            return None;
        }
        g.background = Some(cancel);
        Some(BackgroundSlot { q: self })
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        if self.armed {
            let id = self.id;
            self.q.change(|g| {
                g.queued.retain(|i| i.id != id);
                // Removed or cleared, then dropped without its `turn`: forget it.
                g.dropped.remove(&id);
            });
        }
    }
}

impl Slot<'_> {
    /// `expect` carried forward by the moves the items ahead of this one made since it was
    /// enqueued. An expected oid an earlier item moved from becomes the oid it moved to;
    /// anything else is an outside change, so preflight says `RefMoved`.
    pub(crate) fn carry(&self, expect: &Expect) -> Expect {
        let g = self.q.lock();
        let mut out = expect.clone();
        for (_, m) in g.moves.iter().filter(|(at, _)| *at >= self.seq) {
            if m.name == "HEAD" {
                if out.head == m.old {
                    out.head = m.new.clone();
                }
            } else if let Some(want) = out.refs.get_mut(&m.name)
                && *want == m.old
            {
                *want = m.new.clone();
            }
        }
        out
    }

    /// Done. A `failure` stops the items queued behind it; with none queued, the queue stays
    /// open (there's nothing to protect), and a Cancel never stops it: it was a choice about this
    /// one item. `moves` are what it moved, for the items behind it (`carry`); include
    /// `RefMove { name: "HEAD", … }` when HEAD's oid moved.
    pub(crate) fn finish(mut self, failure: Option<&GbError>, moves: &[RefMove]) {
        self.done = true;
        let stop = failure.filter(|e| e.kind != GbErrorKind::Cancelled).map(|e| e.message.clone());
        self.end(stop, moves);
    }

    fn end(&self, stop: Option<String>, moves: &[RefMove]) {
        self.q.change(|g| {
            let at = g.finished;
            g.finished += 1;
            g.moves.extend(moves.iter().cloned().map(|m| (at, m)));
            let item = g.running.take();
            if let (Some(message), Some(item)) = (stop, item)
                && !g.queued.is_empty()
            {
                g.stopped = Some(QueueStop { label: item.label, message });
            }
            if g.queued.is_empty() {
                // Nobody left to carry for.
                g.moves.clear();
            }
        });
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        if !self.done {
            self.end(Some("Interrupted".into()), &[]);
        }
    }
}

impl Drop for BackgroundSlot<'_> {
    fn drop(&mut self) {
        self.q.change(|g| g.background = None);
    }
}

#[cfg(test)]
mod tests;

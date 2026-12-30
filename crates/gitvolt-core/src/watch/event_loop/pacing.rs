//! Pacing: at most one full rescan per `RESCAN_INTERVAL`; file changes held back while only the
//! same files keep changing, or for a worktree the tab doesn't show (`schedule`); a refresh's own
//! index writes dropped; and what a write absorbed taken in once it's done.

use super::super::{AbsorbedRead, RESCAN_INTERVAL, STREAM_INTERVAL, STREAM_WINDOW};
use super::{Batch, Deferred, LastRun, Loop};
use crate::events::ChangeKind;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;

impl Loop {
    /// At most one full rescan per `RESCAN_INTERVAL`: lost events sooner are held back, to be
    /// rescanned once at its end (a held rescan whose turn came joins `batch`).
    pub(super) fn pace_rescans(&mut self, batch: &mut Batch) {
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

    pub(super) fn own_overflow(&self, ev: &notify::Event) -> bool {
        // FSEvents never reports reads: what it dropped was never the watcher's doing.
        let own = !cfg!(target_os = "macos") && ev.need_rescan() && Instant::now() < self.quiet_until;
        if own {
            tracing::debug!("dropping an event-queue overflow caused by the watcher's own status read");
        }
        own
    }

    /// Whether `root`'s same files alone keep changing: its last run was for the same paths as
    /// the one before it, recently, and `touched` (with what's held back) is no more than those.
    fn streaming(&self, root: &Path, touched: &BTreeSet<String>, now: Instant) -> bool {
        let Some(last) = self.runs.get(root) else { return false };
        let held = self.deferred.get(root).map(|d| &d.touched);
        last.streak >= 1
            && now.duration_since(last.at) < STREAM_WINDOW
            && !touched.is_empty()
            && touched.iter().all(|p| last.touched.contains(p) || held.is_some_and(|h| h.contains(p)))
    }

    /// An index change that left its entries as this watcher's last read found them is a
    /// refresh's write (GitVolt's own reads refresh the index, as git does): it can't change
    /// what status says, so it neither calls for a status nor hurries one. (Each index is parsed
    /// off the runtime's threads, and only once per write: the next status read finds its digest.)
    pub(super) async fn drop_refresh_writes(&self, batch: &mut Batch) {
        if batch.overflow {
            return;
        }
        let indexed: Vec<PathBuf> = batch.urgent.difference(&batch.heads).cloned().collect();
        let mut kept = false;
        for root in indexed {
            let last = self.indexes.get(&root).copied();
            if last.is_some() && self.wip.index_digests.read(&root).await == last {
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
    pub(super) fn schedule(&mut self, batch: &mut Batch) {
        let now = Instant::now();
        let active = self.active();
        for root in batch.status.clone() {
            let held = self.deferred.remove(&root);
            if !(batch.overflow || batch.urgent.contains(&root)) {
                let touched = batch.touched.get(&root).cloned().unwrap_or_default();
                let interval = if root != active {
                    self.tuning.inactive_interval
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
        if batch.status.is_empty()
            && batch.kinds.iter().all(|k| *k == ChangeKind::Worktree)
            && !batch.overflow
            && !batch.topology
            && batch.gone.is_empty()
        {
            batch.kinds.clear();
        }
    }

    /// Notes a status read of each of `roots` starting now, for `streaming`.
    pub(super) fn note_runs(&mut self, roots: &BTreeSet<PathBuf>, touched: &HashMap<PathBuf, BTreeSet<String>>) {
        let now = Instant::now();
        for root in roots {
            let touched = touched.get(root).cloned().unwrap_or_default();
            let streak = match self.runs.get(root) {
                Some(last)
                    if now.duration_since(last.at) < STREAM_WINDOW
                        && !touched.is_empty()
                        && touched.is_subset(&last.touched) =>
                {
                    last.streak + 1
                }
                _ => 0,
            };
            self.runs.insert(root.clone(), LastRun { at: now, touched, streak });
        }
    }

    /// While a write holds the watch, keeps gathering (each with when it arrived). `false` once
    /// stopped.
    pub(super) async fn wait_released(
        &self,
        rx: &mut mpsc::UnboundedReceiver<notify::Event>,
        events: &mut Vec<(notify::Event, Instant)>,
    ) -> bool {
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
    pub(super) fn take_absorbed(&mut self) -> (bool, HashMap<PathBuf, AbsorbedRead>) {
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
                // Ignore rules changed meanwhile aren't the write's: still a change to `handle`.
                let ignores = std::mem::replace(&mut self.git, g).ignores;
                self.git.ignores = ignores;
                true
            }
            None => false,
        };
        (rebased, a.reads)
    }
}

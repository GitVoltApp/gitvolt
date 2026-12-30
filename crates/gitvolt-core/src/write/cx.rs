//! What an intent's `run` works with (`WriteCx`): its git invocations, the journal entry it
//! records on, what it touched, and the lock it may let go of for a network phase.

use super::settle::Pause;
use super::{Before, WriteToken, hooks, network_invocation, refs, remote_output};
use crate::api::{Api, RepoHandle};
use crate::error::GbError;
use crate::events::{AppEvent, ChangeKind, OpKind};
use crate::git::{GitInvocation, GitOutput};
use crate::journal::snapshot::SnapshotCx;
use crate::journal::{JournalStore, RefMove, Snapshot, UndoKind};
use crate::ops::OpEntry;
use crate::write::queue::RepoWrites;
use crate::write::types::Expect;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;

/// What an intent's `run` works with.
pub(crate) struct WriteCx<'a> {
    pub api: &'a Api,
    pub h: &'a Arc<RepoHandle>,
    /// The worktree (canonical).
    pub root: &'a Path,
    /// As the user saw it, carried forward by the queue.
    #[allow(dead_code)] // first readers: the stage and discard intents
    pub expect: &'a Expect,
    pub before: &'a Before,
    pub token: WriteToken,
    pub op: &'a OpEntry,
    /// The data dir's `tmp/` (0700).
    pub tmp: PathBuf,
    pub(super) out: mpsc::UnboundedSender<String>,
    /// The intent `runs_hooks`: no timeout.
    pub(super) hooks: bool,
    pub(super) trace: Option<hooks::Trace2>,
    pub(super) kinds: BTreeSet<ChangeKind>,
    /// Refs the write moved itself, with the value its CAS required them to have before.
    pub(super) touched: BTreeMap<String, Option<String>>,
    /// The `before` snapshot step 4 took (the plan's paths). A destructive intent deletes only
    /// what it holds, never a path that appeared since.
    pub snapshot: Option<Snapshot>,
    /// The `after` snapshot (discards), kept only when the run succeeds.
    pub after: Option<Snapshot>,
    /// The run may have changed the working tree before it failed: a failed write keeps its
    /// entry (and `before` snapshot) only then, or when a ref or HEAD moved.
    pub partial: bool,
    /// Finalizing this write's entry leaves the Redo stack (an out-of-order undo
    /// independent of every redo entry).
    pub keep_redo: bool,
    /// The intent changed the journal itself (undo, redo, banners): announce it.
    pub journal_changed: bool,
    // --- the entry, the lock and holds travel with the write ---
    /// This write's journal entry, written ahead (`None`: not journaled, or not yet: step 3).
    pub(super) journal: Option<(&'a crate::journal::JournalStore, u64)>,
    /// Steps 5–8 have the worktree stashed: `unlock` (and so `network`) must not run then
    /// (immediate writes would act on the stashed worktree while it waits).
    pub(super) autostashed: bool,
    pub(super) writes: Arc<RepoWrites>,
    /// The write lock, while held (`unlock` drops it for a network transfer).
    pub(super) lock: Option<crate::write::queue::WriteGuard>,
    /// The watcher holds, while held (a transfer releases them too).
    pub(super) holds: Vec<crate::watch::WatchHold>,
    /// The run stopped on conflicts (a merge or rebase): steps 8 and 9 leave its
    /// autostash and its entry waiting.
    pub paused: Option<Pause>,
    /// A repair step (`run_repair`) was stopped: the rest are skipped.
    pub(super) repair_stopped: bool,
    /// `objects`, once opened.
    pub(super) objects: std::sync::OnceLock<gix::ThreadSafeRepository>,
}

impl WriteCx<'_> {
    /// The repository as this write opened it, for its objects only: they never change under their ids, and one git
    /// stored since is found too. HEAD, refs, the index and the config are read from a repository opened then.
    pub(crate) fn objects(&self) -> Result<gix::Repository, GbError> {
        if self.objects.get().is_none() {
            let opened = gix::open(self.root).map_err(crate::error::gix_err)?.into_sync();
            let _ = self.objects.set(opened);
        }
        self.objects
            .get()
            .map(gix::ThreadSafeRepository::to_thread_local)
            .ok_or_else(|| GbError::other("the repository didn't open"))
    }

    /// A write in this worktree: cancellable, detached, with askpass, its stderr streamed to
    /// Activity. Hook-running intents get no timeout and a trace2 file.
    pub(crate) fn git<I, S>(&self, args: I) -> GitInvocation
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        let mut inv = GitInvocation::write(&self.token, self.root, args)
            .cancel(self.op.cancel.clone())
            .detach_terminal()
            .stream_stderr(self.out.clone())
            .envs(self.api.net_env(self.op.id));
        if self.hooks {
            inv = inv.timeout(None);
        }
        if let Some(t) = &self.trace {
            inv = inv.envs(t.env());
        }
        inv
    }

    /// An autostash step's invocation (push, apply, drop): `run_stash_step` runs it.
    pub(crate) fn git_stash<I, S>(&self, args: I) -> GitInvocation
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        GitInvocation::write(&self.token, self.root, args).detach_terminal().stream_stderr(self.out.clone())
    }

    // --- the put-back after an interrupted move ---
    /// A write that puts the worktree back after a failed or cancelled step (a reverse
    /// read-tree, `checkout::put_back`). `run_repair` runs it.
    pub(crate) fn git_repair<I, S>(&self, args: I) -> GitInvocation
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        GitInvocation::write(&self.token, self.root, args).detach_terminal().stream_stderr(self.out.clone())
    }

    /// Runs a repair step as an autostash step (`run_stash_step`, "Restoring files…"): the op's
    /// Cancel doesn't stop it (a Cancel may be what brought it here), but a Cancel pressed while
    /// it runs is a Stop, and `api.autostash_timeout` is a hard limit. Once one is stopped, the
    /// write keeps its entry (`partial`) and every later repair step is skipped:
    /// a hung smudge filter never holds the queue past the user's Stop.
    pub(crate) async fn run_repair(&mut self, inv: GitInvocation) -> Result<GitOutput, GbError> {
        if self.repair_stopped {
            return Err(GbError::other("Stopped restoring files"));
        }
        let (res, stopped) = self.run_stash_step(crate::events::StashStep::RestoringFiles, "restore files", inv).await;
        if stopped {
            self.repair_stopped = true;
            self.partial = true;
            return Err(GbError::other("Stopped restoring files"));
        }
        res
    }

    /// A repair step was stopped (`run_repair`).
    pub(crate) fn repair_stopped(&self) -> bool {
        self.repair_stopped
    }

    /// Runs an autostash step. A Cancel of the op doesn't stop it (the user's changes
    /// are restored whatever the run did), but a Cancel pressed while it runs is a Stop, and
    /// `api.autostash_timeout` (15 minutes) is a hard limit: both stop git's whole process group
    /// (SIGTERM, then SIGKILL), filters included. `true`: it was stopped.
    pub(crate) async fn run_stash_step(
        &mut self,
        step: crate::events::StashStep,
        message: &str,
        inv: GitInvocation,
    ) -> (Result<GitOutput, GbError>, bool) {
        let (api, op) = (self.api, self.op);
        let limit = api.autostash_timeout;
        let stop = tokio_util::sync::CancellationToken::new();
        let pressed = op.stop_requested.notified();
        tokio::pin!(pressed);
        pressed.as_mut().enable();
        api.bus.emit(AppEvent::OpStashStep { op: op.id, step: Some(step), message: message.to_string() });
        let started = std::time::Instant::now();
        let run = api.cli.run(inv.cancel(stop.clone()).timeout(Some(limit)));
        tokio::pin!(run);
        let res = loop {
            tokio::select! {
                r = &mut run => break r,
                _ = &mut pressed, if !stop.is_cancelled() => stop.cancel(),
            }
        };
        api.bus.emit(AppEvent::OpStashStep { op: op.id, step: None, message: message.to_string() });
        let stopped = res.is_err() && (stop.is_cancelled() || started.elapsed() >= limit);
        (res, stopped)
    }

    /// Runs it; a hook that exited non-zero makes the failure `HookFailed { hook }`.
    pub(crate) async fn run_git(&mut self, inv: GitInvocation) -> Result<GitOutput, GbError> {
        let res = self.api.cli.run(inv).await;
        res.map_err(|e| match &self.trace {
            Some(t) => hooks::hook_error(e, t),
            None => e,
        })
    }

    /// A ref CAS; verify records what really moved.
    pub(crate) async fn cas(&mut self, moves: &[RefMove], message: &str) -> Result<(), GbError> {
        for m in moves {
            self.touched.entry(m.name.clone()).or_insert_with(|| m.old.clone());
        }
        refs::cas(&self.api.cli, &self.token, &self.h.repo, self.root, moves, message).await
    }

    pub(crate) fn snapshots(&self) -> SnapshotCx<'_> {
        SnapshotCx { cli: &self.api.cli, token: &self.token, root: self.root, tmp: &self.tmp }
    }

    pub(crate) fn touch(&mut self, kind: ChangeKind) {
        self.kinds.insert(kind);
    }

    /// This write's journal entry, when it's journaled ("Stage all & commit" records its
    /// `index_before` there).
    pub(crate) fn entry(&self) -> Option<(&JournalStore, u64)> {
        self.journal
    }

    // --- journal helpers and the network step ---
    /// Edits this write's (pending) journal entry; nothing when it isn't journaled.
    #[allow(dead_code)] // replace `before`, a stash oid on redo
    pub(crate) fn edit_entry(&mut self, f: impl FnOnce(&mut crate::journal::JournalEntry)) -> Result<(), GbError> {
        let Some((store, id)) = self.journal else { return Ok(()) };
        store.update(|j| match j.entry_mut(id) {
            Some(e) => f(e),
            None => tracing::warn!(target: "gitvolt_core::write", "journal entry {id} is gone: this edit is lost"),
        })
    }

    /// The run found the operation is another kind (a checkout that moved the checked-out
    /// branch instead of HEAD is a Rewind).
    #[allow(dead_code)] // first reader: checkout
    pub(crate) fn set_undo(&mut self, undo: UndoKind) -> Result<(), GbError> {
        self.edit_entry(|e| e.undo = undo)
    }

    /// `branch.<name>.*` keys the run changed: undo and redo replay them. A
    /// change already made: a write that fails after it keeps its entry (`partial`).
    #[allow(dead_code)] // first readers: the test intents
    pub(crate) fn record_config(&mut self, changes: Vec<crate::journal::ConfigChange>) -> Result<(), GbError> {
        if changes.is_empty() {
            return Ok(());
        }
        self.partial = true;
        self.touch(ChangeKind::Config);
        self.edit_entry(|e| e.config.extend(changes))
    }

    /// A stash the run created or dropped. Like `record_config`, a write
    /// that fails after it keeps its entry (`partial`).
    #[allow(dead_code)] // first reader: stashes
    pub(crate) fn record_stash(&mut self, m: crate::journal::StashMove) -> Result<(), GbError> {
        self.partial = true;
        self.touch(ChangeKind::Stash);
        self.edit_entry(|e| e.stashes.push(m))
    }

    /// What Undo's toast adds after the label.
    #[allow(dead_code)] // first readers: the test intents; Delete Both
    pub(crate) fn set_note(&mut self, note: String) -> Result<(), GbError> {
        self.edit_entry(|e| e.note = Some(note))
    }

    /// A done Barrier under this write's entry: the run made a push.
    #[allow(dead_code)] // first reader: Delete Both
    pub(crate) fn barrier_below(&mut self, label: &str, kind: OpKind) -> Result<(), GbError> {
        let Some((store, id)) = self.journal else { return Ok(()) };
        let (head, now) = (self.before.head.clone(), self.api.now());
        store.update(|j| j.barrier_before(id, label.to_string(), kind, head, now))?;
        self.journal_changed = true;
        Ok(())
    }

    // --- network phases ---
    /// A network transfer starts (push): the write lock and the watcher hold go, so stage
    /// and discards run meanwhile. Only the queue's running slot is held. `relock` before any
    /// local step; `steps` relocks after `run` regardless. Never with an autostash out or a
    /// snapshot taken: stage and discards would then run against the stashed worktree.
    pub(crate) fn unlock(&mut self) {
        debug_assert!(
            !self.autostashed && self.snapshot.is_none(),
            "a write unlocked with an autostash or snapshot active"
        );
        self.lock = None;
        self.holds.clear();
    }

    /// Takes the write lock and the watcher hold again after `unlock` (no-op when held).
    pub(crate) async fn relock(&mut self) {
        if self.lock.is_none() {
            self.lock = Some(self.writes.acquire().await);
            self.holds = self.api.watch_holds(&self.h.common_dir);
        }
    }

    /// One transfer outside the lock (a remote delete, a push): `inv` runs with the write
    /// lock and the watcher hold released, both taken again before it returns. It never runs
    /// after step 5 autostashed (immediate writes would act on the stashed worktree meanwhile):
    /// an intent that transfers doesn't autostash, or transfers before the lock (pull).
    #[allow(dead_code)] // first callers: remote delete, push
    pub(crate) async fn network(&mut self, inv: GitInvocation) -> Result<GitOutput, GbError> {
        self.unlock();
        let res = self.run_git(inv).await;
        self.relock().await;
        self.transferred(res)
    }

    /// `network`, keeping the write lock and the watcher hold: a transfer whose command writes
    /// the index too (`git submodule add` stages after its clone), which a stage or discard
    /// meanwhile would meet on `index.lock`, leaving it half done.
    pub(crate) async fn network_locked(&mut self, inv: GitInvocation) -> Result<GitOutput, GbError> {
        let res = self.run_git(inv).await;
        self.transferred(res)
    }

    fn transferred(&self, mut res: Result<GitOutput, GbError>) -> Result<GitOutput, GbError> {
        // --- network server output ---
        // The transfer's `remote:` lines: `opRemote` for Activity, and first in a failure's Details.
        remote_output::capture(self.api, self.op.id, &mut res);
        // A cancelled credential prompt is a Cancel, as for a fetch.
        res.map_err(|e| crate::netops::user_cancelled(e, self.op))
    }

    /// The remote the next transfer talks to, for its credential prompts.
    pub(crate) fn note_remote(&self, remote: &str, direction: gix::remote::Direction) {
        crate::netops::note_op_remotes(self.op, self.root, Some(&[remote.to_string()]), direction);
    }

    /// `git`, as a network command: `NO_EXT`, no timeout, lazy fetch allowed, trace2 for hooks.
    #[allow(dead_code)] // first caller: push
    pub(crate) fn net_git<I, S>(&self, args: I) -> GitInvocation
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        let inv = network_invocation(
            &self.token,
            self.api,
            self.root,
            self.op,
            self.out.clone(),
            args.into_iter().map(Into::into).collect(),
        );
        match &self.trace {
            Some(t) => inv.envs(t.env()),
            None => inv,
        }
    }

    /// `git`, with stderr sent to `tx` instead of Activity (a progress tap forwards the rest).
    pub(crate) fn git_to<I, S>(&self, args: I, tx: mpsc::UnboundedSender<String>) -> GitInvocation
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.git(args).stream_stderr(tx)
    }

    /// The op's Activity output.
    pub(crate) fn output(&self) -> mpsc::UnboundedSender<String> {
        self.out.clone()
    }

    // --- refs a git command may move ---
    /// Refs git itself may move (a rebase's stacked branches), with their values now, read
    /// under the lock when the op runs: verify (and a pause's `refs_before`) records exactly these
    /// besides HEAD's branch.
    pub(crate) fn watch_refs(&mut self, refs: impl IntoIterator<Item = (String, Option<String>)>) {
        for (name, old) in refs {
            self.touched.entry(name).or_insert(old);
        }
    }

    /// A watched ref the op didn't move after all (someone else did): verify leaves it out.
    pub(crate) fn unwatch_ref(&mut self, name: &str) {
        self.touched.remove(name);
    }
}

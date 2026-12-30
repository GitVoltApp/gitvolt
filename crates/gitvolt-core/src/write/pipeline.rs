//! The steps of `run_write`: queue and lock, preflight, the journal written ahead, snapshot and
//! autostash, run, verify, restore, the entry finalized, then the events and caches.

use super::cx::WriteCx;
use super::settle::{Completing, settle_paused};
use super::{
    Before, NetCx, Pre, Staging, WriteClass, WriteIntent, WriteToken, head_state, hooks, in_progress_name, refs,
    rewrites,
};
use crate::api::{Api, RepoHandle, blocking};
use crate::error::{GbError, GbErrorKind, gix_err};
use crate::events::{AppEvent, ChangeKind, EventBus, OpOutcome};
use crate::journal::snapshot;
use crate::journal::{EntryState, HeadState, NewEntry, PausedOp, RefMove, UndoKind};
use crate::ops::OpEntry;
use crate::write::queue::RepoWrites;
use crate::write::types::{Expect, WipListsPayload, WriteResult};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc;

fn read_all(repo: &gix::Repository, names: &BTreeSet<String>) -> Result<BTreeMap<String, Option<String>>, GbError> {
    names.iter().map(|n| Ok((n.clone(), refs::read_ref(repo, n)?))).collect()
}

/// Preflight, with gix only (no git process, so nothing can write).
async fn preflight(
    root: &Path,
    expect: &Expect,
    extra: Vec<String>,
    allowed_in_progress: bool,
) -> Result<Before, GbError> {
    let (root, expect) = (root.to_path_buf(), expect.clone());
    blocking(move || {
        let repo = gix::open(&root).map_err(gix_err)?;
        let in_progress = repo.state().and_then(in_progress_name);
        if let Some(what) = in_progress
            && !allowed_in_progress
        {
            return Err(GbError::in_progress(what));
        }
        let head = head_state(&repo)?;
        if expect.head.is_some() && head.oid != expect.head {
            return Err(GbError::ref_moved("HEAD"));
        }
        let mut names: BTreeSet<String> = expect.refs.keys().cloned().collect();
        names.extend(extra);
        if let Some(b) = &head.branch {
            names.insert(format!("refs/heads/{b}"));
        }
        let refs = read_all(&repo, &names)?;
        for (name, want) in &expect.refs {
            if refs.get(name) != Some(want) {
                return Err(GbError::ref_moved(name));
            }
        }
        Ok(Before { head, refs, in_progress })
    })
    .await
}

/// HEAD and the given refs (plus HEAD's branch) as they are now.
pub(super) async fn observe(
    root: &Path,
    mut names: BTreeSet<String>,
) -> Result<(HeadState, BTreeMap<String, Option<String>>), GbError> {
    let root = root.to_path_buf();
    blocking(move || {
        let repo = gix::open(&root).map_err(gix_err)?;
        let head = head_state(&repo)?;
        if let Some(b) = &head.branch {
            names.insert(format!("refs/heads/{b}"));
        }
        Ok((head, read_all(&repo, &names)?))
    })
    .await
}

pub(super) fn forward_output(bus: EventBus, op: u64) -> (mpsc::UnboundedSender<String>, tokio::task::JoinHandle<()>) {
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let task = tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            bus.emit(AppEvent::OpOutput { op, line: crate::redact::redact(&line) });
        }
    });
    (tx, task)
}

struct Ran<O> {
    result: Result<O, GbError>,
    moves: Vec<RefMove>,
    head_before: HeadState,
    head_after: HeadState,
    kinds: BTreeSet<ChangeKind>,
    journal_changed: bool,
    // The lock and holds come back, so an early failure keeps them until `run_write`
    // has read the lists.
    lock: Option<crate::write::queue::WriteGuard>,
    holds: Vec<crate::watch::WatchHold>,
}

impl<O> Ran<O> {
    fn failed(e: GbError, lock: Option<crate::write::queue::WriteGuard>, holds: Vec<crate::watch::WatchHold>) -> Self {
        Self {
            result: Err(e),
            moves: Vec::new(),
            head_before: HeadState::default(),
            head_after: HeadState::default(),
            kinds: BTreeSet::new(),
            journal_changed: false,
            lock,
            holds,
        }
    }
}

/// Steps 2–9, under the lock (a network transfer in `run` may release it; it's taken again
/// before verify).
#[allow(clippy::too_many_arguments)]
async fn steps<I: WriteIntent>(
    api: &Api,
    h: &Arc<RepoHandle>,
    root: &Path,
    expect: &Expect,
    intent: &I,
    op: &OpEntry,
    out: mpsc::UnboundedSender<String>,
    writes: Arc<RepoWrites>,
    lock: crate::write::queue::WriteGuard,
    holds: Vec<crate::watch::WatchHold>,
) -> Ran<I::Outcome> {
    // 2. Preflight (read-only).
    let before = match preflight(root, expect, intent.refs(), intent.allowed_in_progress()).await {
        Ok(b) => b,
        Err(e) => return Ran::failed(e, Some(lock), holds),
    };
    let tmp = match api.tmp_dir() {
        Ok(t) => t,
        Err(e) => return Ran::failed(e, Some(lock), holds),
    };
    // The journal this write records in (its entry is written ahead at step 3), declared before
    // the cx, which borrows it.
    let store = match intent.undo() {
        Some(_) => match api.journal(root) {
            Ok(s) => Some(s),
            Err(e) => return Ran::failed(e, Some(lock), holds),
        },
        None => None,
    };
    let trace = if intent.traces_hooks() { hooks::Trace2::new(&tmp).ok() } else { None };
    // The cx exists from here, so a pause that ended outside GitVolt settles
    // before this write plans or changes anything. An early failure hands the lock back.
    let mut cx = WriteCx {
        api,
        h,
        root,
        expect,
        before: &before,
        token: WriteToken::mint(),
        op,
        tmp,
        out,
        hooks: intent.runs_hooks(),
        trace,
        kinds: BTreeSet::new(),
        touched: BTreeMap::new(),
        snapshot: None,
        after: None,
        partial: false,
        keep_redo: false,
        journal_changed: false,
        journal: None,
        autostashed: false,
        writes,
        lock: Some(lock),
        holds,
        paused: None,
        repair_stopped: false,
        objects: Default::default(),
    };
    macro_rules! fail {
        ($e:expr) => {
            return Ran {
                journal_changed: cx.journal_changed,
                ..Ran::failed($e, cx.lock.take(), std::mem::take(&mut cx.holds))
            }
        };
    }
    // 2b. No merge or rebase in progress: a paused one ended outside GitVolt. It settles
    //     against what preflight saw, so this write's own moves never land on its entry and its
    //     autostash is restored before this write runs. A Stop during that restore fails it, and
    //     so does the restore itself: the worktree changed under what the user saw,
    //     so they look, then retry.
    if before.in_progress.is_none() {
        let settled = settle_paused(&mut cx, None).await;
        if let Some(e) = settled.stop {
            fail!(e);
        }
        if let Some(label) = settled.restored
            && !intent.only_settles()
        {
            fail!(GbError::stale(format!(
                "The {label} ended outside GitVolt and your changes from before it are back; check them, then try again"
            )));
        }
    }
    // The intent's own plan and run are boxed (as `steps` is): each is a different future per
    // intent, and inline they'd sit in this one.
    let plan = match Box::pin(intent.plan(&Pre { api, h, root, expect, before: &before })).await {
        Ok(p) => p,
        Err(e) => fail!(e),
    };
    // Before anything runs: the autostash plan, and the clean-restore warning.
    let stash_plan = match &plan.autostash {
        Some(spec) => {
            let planned = crate::journal::autostash::plan(api, root, &cx.tmp, spec).await;
            match planned {
                Ok(p) => p,
                Err(e) => fail!(e),
            }
        }
        None => None,
    };
    if let Some(p) = &stash_plan
        && !p.conflicts.is_empty()
        && !intent.confirm().autostash
    {
        let target = p.target.clone().unwrap_or_default();
        fail!(
            GbError::new(GbErrorKind::Conflict, format!("Your changes conflict with {target}"))
                .with_detail(crate::error::ErrorDetail::AutostashConflict { paths: p.conflicts.clone(), target })
        );
    }
    // 3. Journal, write-ahead. (Pending entries are recovered once, at the first open, never here.)
    let entry = match (&store, intent.undo()) {
        (Some(s), Some(undo)) => {
            // Stamped with this instance, so another instance's recovery leaves it alone.
            let owner = match api.owner() {
                Ok(o) => o,
                Err(e) => fail!(e),
            };
            let begun = s.update(|j| {
                let id = j.begin(
                    NewEntry { label: intent.label(), kind: intent.kind(), head_before: before.head.clone(), undo },
                    api.now(),
                );
                if let Some(e) = j.entry_mut(id) {
                    e.owner = Some(owner);
                }
                id
            });
            match begun {
                Ok(id) => Some(id),
                Err(e) => fail!(e),
            }
        }
        _ => None,
    };
    cx.journal = store.as_ref().zip(entry);
    // 4. Snapshot, for working-tree-destructive intents.
    let mut ready = Ok(());
    if let Some((paths, untracked)) = &plan.snapshot {
        match snapshot::create(&cx.snapshots(), &intent.label(), paths, untracked).await {
            Ok(snap) => {
                if let (Some(s), Some(id)) = (&store, entry) {
                    let kept = snap.clone();
                    ready = s.update(|j| {
                        if let Some(e) = j.entry_mut(id) {
                            e.before = Some(kept);
                        }
                    });
                }
                cx.snapshot = Some(snap);
            }
            Err(e) => ready = Err(e),
        }
    }
    // 5. Autostash, written ahead: a `Pending` record (no oid yet) before the push,
    //    so a stash git stores is never without one. After the push: its oid, or the record
    //    goes. A stash git stored is restored at step 8 even when the push then failed,
    //    unless a Stop interrupted the push (it stays, `Stopped`, and the op doesn't run).
    let mut stash = None;
    if ready.is_ok()
        && let Some(p) = &stash_plan
    {
        let (saved, res) = crate::journal::autostash::save(&mut cx, p, &intent.label()).await;
        cx.autostashed = saved.is_some();
        stash = saved;
        if let Err(e) = res {
            ready = Err(e);
        }
        cx.journal_changed = true;
    }
    // A stage or unstage is one staging step; its `before` is the index as a tree now.
    let ran = ready.is_ok();
    let staging_before = if ran && intent.staging() == Staging::Step {
        crate::journal::staging::capture(&cx).await.unwrap_or(None)
    } else {
        None
    };
    // 6. Run.
    let mut result = match ready {
        Ok(()) => Box::pin(intent.run(&mut cx)).await,
        Err(e) => Err(e),
    };
    // A network transfer may have unlocked: every local step from here runs locked again.
    cx.relock().await;
    // 7. Verify: the observed old → new of each ref, never the intended one.
    let mut known = before.refs.clone();
    for (name, old) in &cx.touched {
        known.entry(name.clone()).or_insert_with(|| old.clone());
    }
    //    If it can't be read, nothing is guessed: the entry is kept, flagged non-undoable,
    //    so neither a "no moves" drop nor an undo to made-up values can follow.
    let (head_after, now, unverified) = match observe(root, known.keys().cloned().collect()).await {
        Ok((head, now)) => (head, now, false),
        Err(e) => {
            tracing::warn!(target: "gitvolt_core::write", "verify failed: {e}");
            (before.head.clone(), known.clone(), true)
        }
    };
    let moves: Vec<RefMove> = now
        .iter()
        .filter_map(|(name, new)| {
            let old = known.get(name)?.clone();
            (old != *new).then(|| RefMove { name: name.clone(), old, new: new.clone() })
        })
        .collect();
    // 7b. This write started mid-operation and may have ended it (Commit, Continue,
    //     Abort): the pause settles. A Stop restoring its autostash fails the write, as
    //     at step 8.
    if before.in_progress.is_some()
        && cx.paused.is_none()
        && let Some(e) = settle_paused(&mut cx, Some(Completing { entry, moves: &moves })).await.stop
    {
        result = Err(e);
    }
    // Record the step, or clear the log for a write that moved HEAD or rewrote the index.
    if ran {
        crate::journal::staging::after_run(
            &cx,
            intent.staging(),
            &intent.label(),
            staging_before,
            result.is_ok(),
            &head_after,
        )
        .await;
    }
    // 8. Restore the autostash, whatever the run did (unless a merge or rebase stopped on
    //    conflicts, which waits for Continue, Commit or Abort).
    //    A Cancel of the op doesn't stop it; a Stop does, and fails the write.
    if let Some(st) = stash.as_ref().filter(|s| s.restore) {
        if cx.paused.is_some() {
            // It waits for Commit, Continue or Abort.
            crate::journal::autostash::keep_paused(api, root, st);
        } else {
            let applied = match Box::pin(crate::journal::autostash::restore(&mut cx, &st.oid, &st.message, true)).await
            {
                Ok(a) => a,
                Err(e) => {
                    tracing::warn!(target: "gitvolt_core::write", "autostash restore failed: {e}");
                    crate::journal::autostash::Applied::Refused { index: false, message: e.message }
                }
            };
            crate::journal::autostash::settle(api, root, st, &applied);
            if let Some(e) = crate::journal::autostash::stop_error(&applied, &st.message) {
                result = Err(e);
            }
        }
    }
    cx.autostashed = false;
    // 9. Finalize: done, or dropped when nothing changed. A failure after a partial change still
    //    records what did change; one that changed nothing (no ref or HEAD moved, and the intent
    //    didn't flag a partial change) leaves no entry, not even a `before`-only or a barrier one.
    let after_snapshot = if result.is_ok() { cx.after.take() } else { None };
    // A kept autostash isn't a reason to keep the entry: it has its own banner (`Journal::kept`).
    let unchanged_failure =
        result.is_err() && !unverified && moves.is_empty() && head_after == before.head && !cx.partial;
    let mut journal_changed = cx.journal_changed;
    let keep_redo = cx.keep_redo;
    // A save on top of a save of the same file, with nothing changed in between, merges.
    let coalesce_into = match (&store, entry, &cx.snapshot, &after_snapshot) {
        (Some(s), Some(id), Some(before_snap), Some(_)) if intent.coalesces() && cx.paused.is_none() && !unverified => {
            s.load().ok().and_then(|j| {
                let prev = j.below(id)?;
                let same = prev.label == intent.label()
                    && prev.kind == intent.kind()
                    && prev.undo == UndoKind::Restore
                    && prev.blocked.is_none()
                    && prev.head_after == head_after
                    && prev.after.as_ref().is_some_and(|a| {
                        a.paths == before_snap.paths
                            && a.untracked == before_snap.untracked
                            && a.modes == before_snap.modes
                            && snapshot::trees(root, a)
                                .ok()
                                .is_some_and(|t| snapshot::trees(root, before_snap).ok() == Some(t))
                    });
                same.then_some(prev.id)
            })
        }
        _ => None,
    };
    // What a commit, checkout or stash changed beyond its snapshots, for the Undo
    // dropdown's dependency check (read now, while the objects are at hand).
    let tree_paths = match (&store, entry) {
        (Some(s), Some(id))
            if cx.paused.is_none()
                && !unverified
                && !unchanged_failure
                && (head_after != before.head || intent.undo() == Some(UndoKind::Stash)) =>
        {
            match s.load().ok().and_then(|j| j.undo.iter().find(|e| e.id == id).cloned()) {
                Some(mut e) => {
                    e.head_after = head_after.clone();
                    crate::journal::history::tree_paths(root, &e)
                }
                None => None,
            }
        }
        _ => None,
    };
    if let (Some(s), Some(id)) = (&store, entry) {
        let finalized = match &cx.paused {
            // The entry waits, with what completion compares against (`known`: preflight's
            // refs plus the old value of every ref the write CAS-moved).
            Some(p) => {
                let paused = PausedOp {
                    kind: p.kind,
                    target: p.target.clone(),
                    refs_before: known.clone(),
                    autostash: stash.as_ref().map(|st| st.id),
                    target_oid: p.target_oid.clone(),
                    put_back: p.put_back.clone(),
                    picked: p.picked.clone(),
                    irebase: p.irebase.clone(),
                };
                s.update(|j| {
                    if let Some(e) = j.entry_mut(id) {
                        e.state = EntryState::Paused;
                        e.head_after = head_after.clone();
                        e.paused = Some(paused);
                        e.owner = None;
                    }
                    true
                })
            }
            None => s.update(|j| {
                if unchanged_failure {
                    j.drop_entry(id);
                    return false;
                }
                if let Some(e) = j.entry_mut(id) {
                    e.head_after = head_after.clone();
                    e.refs = moves.clone();
                    e.after = after_snapshot;
                    e.owner = None;
                    e.tree_paths = tree_paths;
                    if unverified {
                        e.blocked = Some(crate::journal::UNVERIFIED.to_string());
                    }
                }
                if let Some(into) = coalesce_into {
                    return j.coalesce(id, into);
                }
                j.finalize_with(id, keep_redo)
            }),
        };
        journal_changed |= finalized.unwrap_or(false);
    }
    // A rewrite of a pushed branch records its lease; any move drops a mark it ended.
    let rewrite = if result.is_ok() && cx.paused.is_none() { intent.rewrite() } else { None };
    rewrites::record(api, &h.common_dir, root, rewrite, &moves).await;
    let kinds = std::mem::take(&mut cx.kinds);
    Ran {
        result,
        moves,
        head_before: before.head.clone(),
        head_after,
        kinds,
        journal_changed,
        lock: cx.lock.take(),
        holds: std::mem::take(&mut cx.holds),
    }
}

/// The sidebar's submodules of `root` changed with this write (a gitlink staged, removed or
/// checked out, `.gitmodules`, a submodule updated): `repoChanged` says `submodules`.
async fn submodules_changed(api: &Api, h: &RepoHandle, root: &Path) -> bool {
    let (repo, workdir, seen, root) = (h.repo.clone(), h.workdir.clone(), api.submodules.clone(), root.to_path_buf());
    crate::api::blocking(move || {
        let here = crate::platform::fs::canonicalize(&workdir)?;
        Ok(seen.check(&repo.to_thread_local(), &here, &[root]))
    })
    .await
    .unwrap_or(false)
}

/// `repoChanged` with what the write touched (and the lists' version), and
/// `refsUpdated` when a ref moved, to every tab of the repository. Always sent, whatever the
/// outcome: it's the refresh after every write.
fn announce<O>(
    api: &Api,
    writes: &RepoWrites,
    root: &Path,
    ran: &Ran<O>,
    version: Option<&str>,
    submodules: bool,
    touched: bool,
) {
    let mut kinds = ran.kinds.clone();
    if touched {
        kinds.extend([ChangeKind::Worktree, ChangeKind::Index]);
    }
    if submodules {
        kinds.insert(ChangeKind::Submodules);
    }
    if !ran.moves.is_empty() {
        kinds.insert(ChangeKind::Refs);
    }
    if ran.head_before != ran.head_after {
        kinds.insert(ChangeKind::Head);
    }
    let wt = root.display().to_string();
    let versions: BTreeMap<String, String> = version.map(|v| (wt.clone(), v.to_string())).into_iter().collect();
    for id in writes.ids() {
        api.bus.emit(AppEvent::RepoChanged {
            repo: id,
            kinds: kinds.iter().copied().collect(),
            worktrees: if touched { vec![wt.clone()] } else { Vec::new() },
            versions: versions.clone(),
        });
        if !ran.moves.is_empty() {
            api.bus.emit(AppEvent::RefsUpdated { repo: id });
        }
    }
}

pub(super) async fn run_write_inner<I: WriteIntent>(
    api: &Api,
    repo: u32,
    worktree: &str,
    expect: Expect,
    intent: I,
) -> Result<WriteResult<I::Outcome>, GbError> {
    let h = api.handle(repo)?;
    let writes = api.repo_writes(&h);
    let (kind, label) = (intent.kind(), intent.label());
    let op = api.ops.begin(kind, Some(repo), true);
    // 1. Queue and lock. A queued write joins the queue before anything awaits, so the queue's
    //    order is the click order. Cancelled while it waits, it leaves at once, quietly.
    let ticket = match intent.class() {
        WriteClass::Queued => Some(writes.queue.enqueue(&label, kind, op.id).cancel_on(op.cancel.clone())),
        WriteClass::Immediate => None,
    };
    // Then the worktree and the guard, before anything writes; an error drops the ticket, which
    // takes the item out of the queue.
    let root = api.worktree_dir(&h, worktree).await?;
    api.check_write(&h.common_dir)?;
    let slot = match ticket {
        Some(t) => Some(writes.queue.turn(t).await?),
        None => None,
    };
    let expect = match &slot {
        Some(s) => s.carry(&expect),
        None => expect,
    };
    // The op starts once the queue slot is taken, before any transfer; the lock and the
    // watcher hold come after `transfer_first`.
    api.bus.emit(AppEvent::OpStarted { op: op.id, kind, repo: Some(repo), label: label.clone(), interactive: true });
    let (out, forward) = forward_output(api.bus.clone(), op.id);
    // 0. A network transfer first (pull's fetch): the queue slot only.
    let first = {
        let mut net = NetCx { api, h: &h, root: &root, op: &op, token: WriteToken::mint(), out: out.clone() };
        intent.transfer_first(&mut net).await
    };
    let lock = writes.acquire().await;
    let holds = api.watch_holds(&h.common_dir);
    let mut ran = match first {
        Ok(()) => Box::pin(steps(api, &h, &root, &expect, &intent, &op, out, writes.clone(), lock, holds)).await,
        Err(e) => {
            drop(out);
            Ran::failed(e, Some(lock), holds)
        }
    };
    // `steps` always hands both back (a network step relocks); this only guards the lists'
    // read below.
    if ran.lock.is_none() {
        ran.lock = Some(writes.acquire().await);
        ran.holds = api.watch_holds(&h.common_dir);
    }
    let _ = forward.await;
    // 10. The fresh lists, after the write's last git command; the watcher absorbs them (and
    //     the refs as the write left them), so its own pass finds nothing new. A write that
    //     can't change the worktree or index reads none: the lists the watcher keeps stand.
    let touched = intent.touches_worktree();
    let lists = match &ran.lock {
        Some(guard) if touched => {
            crate::watch::keep_lists_after_write(&h.repo, &api.cli, &h.wip, &root, guard).await.ok()
        }
        _ => None,
    };
    let (lists, read) = lists.unzip();
    let submodules = touched && submodules_changed(api, &h, &root).await;
    for hold in &ran.holds {
        if let Some(read) = &read {
            hold.absorb(root.clone(), read.clone());
        }
        hold.absorb_git();
    }
    ran.holds.clear();
    ran.lock = None;
    if let Some(slot) = slot {
        let mut carried = ran.moves.clone();
        if ran.head_before.oid != ran.head_after.oid {
            carried.push(RefMove {
                name: "HEAD".into(),
                old: ran.head_before.oid.clone(),
                new: ran.head_after.oid.clone(),
            });
        }
        // A failure stops only the items queued behind it; a Cancel stops nothing.
        slot.finish(ran.result.as_ref().err(), &carried);
    }
    let wip = lists.map(|l| WipListsPayload {
        worktree: root.display().to_string(),
        version: l.version.clone(),
        staged: (*l.staged).clone(),
        unstaged: (*l.unstaged).clone(),
    });
    announce(api, &writes, &root, &ran, wip.as_ref().map(|w| w.version.as_str()), submodules, touched);
    // A write that ran is never reported as failed because the journal couldn't be read after it
    // (the user might retry a commit): the state falls back to an empty one.
    let journal = match api.journal_state(&root) {
        Ok(state) => {
            if ran.journal_changed {
                for id in writes.ids() {
                    api.bus.emit(AppEvent::JournalChanged {
                        repo: id,
                        worktree: root.display().to_string(),
                        state: state.clone(),
                    });
                }
            }
            state
        }
        Err(e) => {
            tracing::warn!(target: "gitvolt_core::write", "journal state after {label}: {e}");
            crate::journal::Journal::empty(&root.display().to_string()).state(None)
        }
    };
    let (outcome, message) = match &ran.result {
        Ok(_) => (OpOutcome::Ok, None),
        Err(e) if e.kind == GbErrorKind::Cancelled => (OpOutcome::Cancelled, Some(e.message.clone())),
        Err(e) => (OpOutcome::Failed, Some(e.message.clone())),
    };
    api.bus.emit(AppEvent::OpFinished { op: op.id, kind, repo: Some(repo), outcome, message, command: None });
    // Untouched: the lists the watcher keeps say it.
    let conflicted = match &wip {
        Some(w) => w.unstaged.files.iter().any(|f| f.status == "U"),
        None => h.wip.lists(&root).is_some_and(|l| l.unstaged.files.iter().any(|f| f.status == "U")),
    };
    let staging = crate::journal::staging::state(api, &root, conflicted);
    Ok(WriteResult { outcome: ran.result?, journal, staging, wip })
}

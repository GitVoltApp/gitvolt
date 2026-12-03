//! The journal's stacks: an entry begun ahead of its write, settled or paused, finalized onto
//! the undo stack, moved between undo and redo, recovered after a crash, expired and capped.

use super::owner::Owner;
use super::{
    Banner, BannerKind, EntryState, HeadState, JOURNAL_VERSION, Journal, JournalEntry, JournalState, JournalTop,
    KeptReason, KeptStash, MAX_ENTRIES, NewEntry, PausedInfo, RefMove, SNAPSHOT_TTL_MS, StashPhase, UndoKind,
};
use crate::events::OpKind;

impl Journal {
    pub fn empty(worktree: &str) -> Self {
        Self {
            version: JOURNAL_VERSION,
            worktree: worktree.to_string(),
            next_id: 1,
            undo: Vec::new(),
            redo: Vec::new(),
            recovery: Vec::new(),
            kept: Vec::new(),
        }
    }

    fn fresh_entry(id: u64, e: NewEntry, now: i64) -> JournalEntry {
        JournalEntry {
            id,
            at_ms: now,
            label: e.label,
            kind: e.kind,
            state: EntryState::Pending,
            head_after: e.head_before.clone(),
            head_before: e.head_before,
            refs: Vec::new(),
            config: Vec::new(),
            before: None,
            after: None,
            stashes: Vec::new(),
            index_before: None,
            index_after: None,
            undo: e.undo,
            blocked: None,
            owner: None,
            paused: None,
            note: None,
            stopped_pick: None,
            tree_paths: None,
            removed_remote: None,
        }
    }

    /// Write-ahead: a pending entry, newest. Returns its id.
    pub fn begin(&mut self, e: NewEntry, now: i64) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        self.undo.push(Self::fresh_entry(id, e, now));
        id
    }

    // --- the pause ---
    /// The worktree's paused merge or rebase, if any. There's at most one: every other write is
    /// refused while it lasts.
    pub fn paused(&self) -> Option<&JournalEntry> {
        self.undo.iter().rev().find(|e| e.state == EntryState::Paused)
    }

    /// The paused op completed (`moves`) or was aborted (none): done, or dropped when
    /// nothing changed. `true` when kept.
    pub fn settle(&mut self, id: u64, head_after: HeadState, moves: Vec<RefMove>) -> bool {
        let Some(e) = self.undo.iter_mut().find(|e| e.id == id && e.state == EntryState::Paused) else { return false };
        e.head_after = head_after;
        e.refs = moves;
        e.paused = None;
        e.state = EntryState::Pending;
        self.finalize(id)
    }

    // --- a barrier below an entry ---
    /// A done Barrier just below the pending entry `id` ("Delete
    /// Both" pushes the remote delete, which can't be undone, under the local delete's own entry).
    /// A push is a new operation, so redo clears. `None` when `id` isn't on the undo stack.
    pub fn barrier_before(&mut self, id: u64, label: String, kind: OpKind, head: HeadState, now: i64) -> Option<u64> {
        let at = self.undo.iter().position(|e| e.id == id)?;
        let bid = self.next_id.max(1);
        self.next_id = bid + 1;
        let mut e = Self::fresh_entry(bid, NewEntry { label, kind, head_before: head, undo: UndoKind::Barrier }, now);
        e.state = EntryState::Done;
        self.undo.insert(at, e);
        self.redo.clear();
        Some(bid)
    }

    /// Records a stash a write just made (`Pending`, owned) or keeps (its reason). Its id.
    pub fn keep(&mut self, mut k: KeptStash) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        k.id = id;
        self.kept.push(k);
        id
    }

    pub fn kept_mut(&mut self, id: u64) -> Option<&mut KeptStash> {
        self.kept.iter_mut().find(|k| k.id == id)
    }

    /// The stash `oid` left the list (popped or dropped from the stash menus): its kept record,
    /// the banner, goes with it. An in-flight autostash's (Pending, Paused) stays:
    /// its op restores it, and says so if it's gone. `true` when one went.
    pub fn forget_kept_stash(&mut self, oid: &str) -> bool {
        let n = self.kept.len();
        self.kept.retain(|k| {
            k.oid.as_deref() != Some(oid)
                || matches!(k.reason, KeptReason::Pending | KeptReason::Paused | KeptReason::AbortRunning)
        });
        self.kept.len() != n
    }

    pub fn entry_mut(&mut self, id: u64) -> Option<&mut JournalEntry> {
        self.undo.iter_mut().chain(self.redo.iter_mut()).chain(self.recovery.iter_mut()).find(|e| e.id == id)
    }

    /// Done, or dropped if nothing changed. A kept entry is a new operation: redo
    /// clears and the 50-entry cap applies. `true` when kept.
    pub fn finalize(&mut self, id: u64) -> bool {
        self.finalize_with(id, false)
    }

    /// `finalize`; `keep_redo`: an out-of-order undo whose Redo stack is independent of it
    /// leaves Redo as it is.
    pub fn finalize_with(&mut self, id: u64, keep_redo: bool) -> bool {
        let Some(i) = self.undo.iter().position(|e| e.id == id) else { return false };
        if !self.undo[i].changed() {
            self.undo.remove(i);
            return false;
        }
        self.undo[i].state = EntryState::Done;
        if !keep_redo {
            self.redo.clear();
        }
        cap(&mut self.undo);
        true
    }

    // --- coalesced saves ---
    /// The done entry just below the pending entry `id`, if any: what a coalescing save merges
    /// into.
    pub fn below(&self, id: u64) -> Option<&JournalEntry> {
        let at = self.undo.iter().position(|e| e.id == id)?;
        self.undo[..at].last().filter(|e| e.state == EntryState::Done)
    }

    /// A save of the same file on top of `into`, with nothing journaled or changed in between:
    /// `into` takes the save's `after` (its `before` stays the first save's), and the save's own
    /// entry goes. One Undo then restores the file as it was before the editing session. A new
    /// operation all the same: redo clears.
    pub fn coalesce(&mut self, id: u64, into: u64) -> bool {
        let Some(i) = self.undo.iter().position(|e| e.id == id) else { return false };
        if !self.undo.iter().any(|e| e.id == into) {
            return false;
        }
        let e = self.undo.remove(i);
        // `at_ms` stays the first save's: its `before` snapshot is the oldest object the entry
        // holds, which is what expires (`gc.pruneExpire`).
        if let Some(t) = self.undo.iter_mut().find(|t| t.id == into) {
            t.after = e.after;
        }
        self.redo.clear();
        true
    }

    pub fn drop_entry(&mut self, id: u64) {
        self.undo.retain(|e| e.id != id);
        self.redo.retain(|e| e.id != id);
        self.recovery.retain(|e| e.id != id);
    }

    /// Drops `id` and every older undo entry (a missing snapshot: undo is linear). Their labels.
    pub fn drop_through(&mut self, id: u64) -> Vec<String> {
        match self.undo.iter().position(|e| e.id == id) {
            Some(i) => drain_unpaused(&mut self.undo, i + 1).into_iter().map(|e| e.label).collect(),
            None => Vec::new(),
        }
    }

    /// At load: pending entries mean GitVolt stopped mid-operation. They leave the undo stack;
    /// those holding a snapshot or an autostash wait in `recovery` for their banner.
    pub fn recover(&mut self) {
        self.recover_unless(|_| false);
    }

    /// `recover`, leaving the pending entries of an owner that's `alive` (another instance's
    /// write in flight) where they are.
    pub fn recover_unless(&mut self, alive: impl Fn(&Owner) -> bool) {
        let (crashed, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.undo)
            .into_iter()
            .partition(|e| e.state == EntryState::Pending && !e.owner.as_ref().is_some_and(&alive));
        self.undo = kept;
        // A stash op's entry records its stash ahead: it waits for `resolve_stash_moves`.
        self.recovery.extend(crashed.into_iter().filter(|e| e.holds_objects() || !e.stashes.is_empty()));
        // A stash made by a write that never restored it: its banner shows now.
        for k in &mut self.kept {
            if k.reason == KeptReason::Pending && !k.owner.as_ref().is_some_and(&alive) {
                k.reason = KeptReason::Interrupted;
                k.owner = None;
            }
            if k.reason == KeptReason::AbortRunning && !k.owner.as_ref().is_some_and(&alive) {
                k.reason = KeptReason::AbortInterrupted;
                k.owner = None;
            }
        }
        // A paused op's stash whose entry is gone (settled, then GitVolt stopped before
        // the restore): its banner shows, so it's never silently kept.
        let waiting: Vec<u64> = self
            .undo
            .iter()
            .filter(|e| e.state == EntryState::Paused)
            .filter_map(|e| e.paused.as_ref()?.autostash)
            .collect();
        for k in &mut self.kept {
            if k.reason == KeptReason::Paused && !waiting.contains(&k.id) {
                k.reason = KeptReason::Interrupted;
                k.owner = None;
            }
        }
    }

    /// Recovery of records written ahead of a push that never reported back:
    /// `stashes` is the stash list, newest first, as (oid, subject `On <branch>: <message>`).
    /// The match is the newest one, newer than `stash_before`, whose message is exactly the
    /// record's; none means git stored nothing, and the record goes.
    pub fn resolve_unrecorded(&mut self, stashes: &[(String, String)]) {
        let mut taken: Vec<String> = self.kept.iter().filter_map(|k| k.oid.clone()).collect();
        self.kept.retain_mut(|k| {
            if k.oid.is_some() || k.reason == KeptReason::Pending {
                return true;
            }
            let newer = stashes.iter().take_while(|(oid, _)| Some(oid) != k.stash_before.as_ref());
            let found = newer
                .filter(|(oid, _)| !taken.contains(oid))
                .find(|(_, subject)| subject.split_once(": ").is_some_and(|(_, m)| m == k.message));
            match found {
                Some((oid, _)) => {
                    taken.push(oid.clone());
                    k.oid = Some(oid.clone());
                    true
                }
                None => false,
            }
        });
    }

    // --- a stash op that stopped midway ---
    /// Recovered stash ops a recorded stash that's no longer listed (`listed`: the
    /// stash list, newest first, `(oid, subject)`) but whose commit `exists` gets a Recovery
    /// banner with Apply, so it's never silently left dangling. Those entries then keep only
    /// their snapshot's Restore banner, if they have one, and no longer list their stashes.
    pub fn resolve_stash_moves(&mut self, listed: &[(String, String)], exists: impl Fn(&str) -> bool) {
        let mut taken: Vec<String> = self.kept.iter().filter_map(|k| k.oid.clone()).collect();
        let mut found = Vec::new();
        for e in self.recovery.iter().filter(|e| !e.stashes.is_empty()) {
            for m in &e.stashes {
                if !listed.iter().any(|(o, _)| *o == m.oid) && !taken.contains(&m.oid) && exists(&m.oid) {
                    taken.push(m.oid.clone());
                    found.push(KeptStash {
                        id: 0,
                        oid: Some(m.oid.clone()),
                        stash_before: None,
                        message: crate::write::stash::user_message(&m.message).to_string(),
                        label: e.label.clone(),
                        target: None,
                        reason: KeptReason::Interrupted,
                        created_ms: e.at_ms,
                        owner: None,
                    });
                }
            }
        }
        self.recovery.retain(|e| e.stashes.is_empty() || e.holds_objects());
        // Resolved: the banners above are the stash's own from now on, so the next start doesn't
        // raise them again. The entry keeps its snapshot's Restore.
        for e in &mut self.recovery {
            e.stashes.clear();
        }
        for k in found {
            self.keep(k);
        }
    }

    /// An entry whose snapshot or autostash is older than 14 days goes, with every older
    /// one (undo and redo are linear). Returns the dropped labels.
    pub fn expire(&mut self, now: i64) -> Vec<String> {
        let cutoff = now - SNAPSHOT_TTL_MS;
        let stale = |e: &JournalEntry| e.holds_objects() && e.at_ms < cutoff;
        let mut gone = Vec::new();
        for stack in [&mut self.undo, &mut self.redo] {
            if let Some(i) = stack.iter().rposition(stale) {
                gone.extend(drain_unpaused(stack, i + 1).into_iter().map(|e| e.label));
            }
        }
        self.recovery.retain(|e| e.at_ms >= cutoff);
        gone
    }

    /// The newest finished entry (a running op's pending entry isn't undoable yet).
    pub fn undo_top(&self) -> Option<&JournalEntry> {
        self.undo.iter().rev().find(|e| e.state == EntryState::Done)
    }

    pub fn redo_top(&self) -> Option<&JournalEntry> {
        self.redo.last()
    }

    /// After an undo (`to_redo`) or a redo, the entry changes stacks. Each stack keeps 50.
    pub fn shift(&mut self, id: u64, to_redo: bool) {
        let (from, to) = if to_redo { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        if let Some(i) = from.iter().position(|e| e.id == id) {
            let e = from.remove(i);
            to.push(e);
        }
        for stack in [&mut self.undo, &mut self.redo] {
            cap(stack);
        }
    }

    /// `in_progress`: "rebase", "merge", … when the worktree is mid-operation.
    pub fn state(&self, in_progress: Option<&str>) -> JournalState {
        let busy = in_progress.map(|w| format!("Finish or abort the {w} first"));
        let top = self.undo_top();
        let undo_blocked = busy.clone().or_else(|| match top {
            None => Some("Nothing to undo".to_string()),
            Some(e) if e.undo == UndoKind::Barrier => Some("Push can't be undone".to_string()),
            Some(e) if e.blocked.is_some() => e.blocked.clone(),
            Some(_) => None,
        });
        let redo_blocked = busy.or_else(|| self.redo_top().is_none().then(|| "Nothing to redo".to_string()));
        let mut banners: Vec<Banner> = self
            .recovery
            .iter()
            .map(|e| Banner {
                entry: e.id,
                kind: BannerKind::Recovery,
                label: e.label.clone(),
                stash: None,
                stash_message: None,
                target: None,
                snapshot: e.before.is_some(),
                files: 0,
                can_drop: false,
                binary: false,
            })
            .collect();
        for k in &self.kept {
            let Some(oid) = &k.oid else { continue };
            let (kind, files, binary) = match k.reason {
                KeptReason::Refused => (BannerKind::AutostashRefused, 0, false),
                KeptReason::Conflicts { files, binary } => (BannerKind::AutostashConflicts, files, binary),
                KeptReason::PartialRestore | KeptReason::Stopped { phase: StashPhase::Apply } => {
                    (BannerKind::AutostashPartial, 0, false)
                }
                KeptReason::Stopped { phase: StashPhase::Push } => (BannerKind::AutostashStopped, 0, false),
                KeptReason::Interrupted => (BannerKind::Recovery, 0, false),
                KeptReason::AbortedWork => (BannerKind::AbortedWork, 0, false),
                KeptReason::AbortInterrupted => (BannerKind::AbortInterrupted, 0, false),
                KeptReason::Pending | KeptReason::Paused | KeptReason::AbortRunning => continue,
            };
            banners.push(Banner {
                entry: k.id,
                kind,
                label: k.label.clone(),
                stash: Some(oid.clone()),
                stash_message: Some(k.message.clone()),
                target: k.target.clone(),
                snapshot: false,
                files,
                can_drop: k.reason.droppable(),
                binary,
            });
        }
        let paused = self.paused().and_then(|e| {
            e.paused.as_ref().map(|p| PausedInfo {
                entry: e.id,
                kind: p.kind,
                label: e.label.clone(),
                target: p.target.clone(),
                irebase: p.irebase.is_some(),
            })
        });
        JournalState {
            undo: top.map(JournalTop::of),
            redo: self.redo_top().map(JournalTop::of),
            undo_blocked,
            redo_blocked,
            banners,
            paused,
        }
    }
}

// --- a paused entry outlives the cap, expiry and drop_through ---
/// Removes `stack[..end]`, except paused entries (their autostash waits on them), which
/// stay where they were. The removed ones, oldest first.
fn drain_unpaused(stack: &mut Vec<JournalEntry>, end: usize) -> Vec<JournalEntry> {
    let rest = stack.split_off(end);
    let (paused, gone): (Vec<_>, Vec<_>) =
        std::mem::take(stack).into_iter().partition(|e| e.state == EntryState::Paused);
    *stack = paused;
    stack.extend(rest);
    gone
}

/// The 50-entry cap: the oldest entries go, never a paused one.
fn cap(stack: &mut Vec<JournalEntry>) {
    while stack.len() > MAX_ENTRIES {
        match stack.iter().position(|e| e.state != EntryState::Paused) {
            Some(i) => drop(stack.remove(i)),
            None => break,
        }
    }
}

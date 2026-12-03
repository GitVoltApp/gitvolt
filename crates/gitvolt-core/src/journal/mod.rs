//! The undo/redo journal.
//! One journal per worktree, in GitVolt's data dir, never in `.git`:
//! `<data>/journal/<first 16 hex of sha256(canonical worktree git dir)>.json`, 0600 in a 0700
//! directory. It's written atomically (temp + rename), under an `flock` on a sibling `.lock` file,
//! so a `GITVOLT_MULTI_INSTANCE` second instance can't interleave. It records only
//! GitVolt's own operations; CAS protects them from outside changes.

pub(crate) mod autostash;
pub mod history;
mod owner;
pub(crate) mod resolve_step;
pub(crate) mod snapshot;
mod stack;
pub(crate) mod staging;
mod store;
pub(crate) mod undo;

use crate::events::OpKind;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use ts_rs::TS;

pub use owner::{Owner, OwnerLock};
pub use store::JournalStore;
pub(crate) use store::{lock_exclusive, write_private};

/// 2: kept stashes moved from the entries (`autostash`) to `Journal::kept` (v1 files migrate).
/// 3: `EntryState::Paused`, `JournalEntry.paused`, `KeptReason::Paused`; v2 files load
/// unchanged.
pub const JOURNAL_VERSION: u32 = 3;
/// The last 50 operations are kept (and at most 50 redo entries).
pub const MAX_ENTRIES: usize = 50;
/// Snapshots and autostashes expire after 14 days, as git's default `gc.pruneExpire`.
pub const SNAPSHOT_TTL_MS: i64 = 14 * 24 * 60 * 60 * 1000;

/// Milliseconds since the epoch; tests inject their own.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn system_clock() -> Clock {
    Arc::new(|| SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeadState {
    pub branch: Option<String>,
    pub oid: Option<String>,
}

/// One ref's move as observed, or as a CAS request (`write::refs::cas`: `old` is
/// what it must be now). `old: None` = didn't exist; `new: None` = deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefMove {
    pub name: String,
    pub old: Option<String>,
    pub new: Option<String>,
}

/// A `branch.<name>.*` key's values before and after.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigChange {
    pub key: String,
    pub old: Vec<String>,
    pub new: Vec<String>,
}

/// A dangling stash-shaped commit W (index I and untracked U are its parents 2 and 3) for the
/// path set `paths`, `untracked` being the ones captured in U.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub commit: String,
    pub paths: Vec<String>,
    pub untracked: Vec<String>,
    // --- permission bits ---
    /// Each regular file's permission bits when it was taken (`mode & 0o7777`), re-applied after
    /// a restore's checkout: git keeps only the exec bit, and none under `core.fileMode=false`.
    /// Empty in journals written before it.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub modes: std::collections::BTreeMap<String, u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StashMove {
    pub oid: String,
    pub message: String,
    /// `true`: the op created it; `false`: the op dropped it.
    pub created: bool,
    // --- a pop made without the index ---
    /// A pop applied without `--index` (after "Apply without restoring what was staged?"): its
    /// redo applies without it too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub without_index: bool,
    /// A push of some paths only (`stash push -- <paths>`): its redo stashes them again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<String>>,
    /// Only their staged or unstaged part (a WIP list's Stash): its redo takes that part again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<crate::write::stash::StashPart>,
    // --- an Add to the latest stash ---
    /// The stash of just the added changes (dropped once folded in, never listed after): the
    /// undo applies it, then stores the replaced stash (the entry's next move) back on top.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<String>,
}

/// Why a stash is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum KeptReason {
    /// Stashed by a running write, not restored yet: no banner while its owner runs.
    Pending,
    /// git refused to apply it; nothing changed.
    Refused,
    /// Applied with content conflicts in `files` files; the stash stays. `binary`: some are
    /// binary, where the worktree keeps only the current version (warn before Drop).
    Conflicts {
        files: u32,
        #[serde(default)]
        binary: bool,
    },
    /// The tracked changes applied, but not everything (its untracked files didn't come back):
    /// the stash still has everything, and Drop is refused.
    PartialRestore,
    /// A Stop (or the 15-minute limit) interrupted it: during the push (the op didn't run, and
    /// nothing was restored) or the apply (partly restored). Drop is refused.
    Stopped { phase: StashPhase },
    /// GitVolt stopped between the stash and its restore (found at load).
    Interrupted,
    /// The autostash of a paused merge or rebase: it waits for completion or
    /// abort, with no banner of its own (the conflict banner covers it), across restarts.
    Paused,
    /// The work done at an interactive rebase's stop (edits, commits made
    /// there), saved before its Abort reset it. The stash is the only copy: Drop is refused.
    AbortedWork,
    /// The stash an interactive rebase's Abort listed before running (no banner
    /// while its owner runs, as `Pending`).
    AbortRunning,
    /// GitVolt stopped during that Abort (`AbortRunning` found at load): the
    /// abort may not have run, and the work may still be in the worktree.
    AbortInterrupted,
}

impl KeptReason {
    /// Only after a content conflict are the stash's changes in the worktree: any other kept
    /// stash may hold the only copy of some, so Drop is refused.
    pub fn droppable(&self) -> bool {
        matches!(self, KeptReason::Conflicts { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StashPhase {
    Push,
    Apply,
}

/// A stash GitVolt made and didn't drop: the journal's own list, apart from the undo and redo
/// stacks, so no undo, redo, cap or expiry can take its banner away. Only Apply (once applied
/// cleanly) and the banner's × or Drop stash remove it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptStash {
    /// The banner's id (the journal's id space).
    pub id: u64,
    /// `None` while its push runs: the record is written ahead, and recovery finds
    /// the stash by its exact message among those newer than `stash_before`.
    pub oid: Option<String>,
    /// `refs/stash` before the push.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stash_before: Option<String>,
    pub message: String,
    /// The operation it was made for ("checkout feature/x", "undo discard a.php").
    pub label: String,
    /// What it conflicted with, for the banner.
    pub target: Option<String>,
    pub reason: KeptReason,
    pub created_ms: i64,
    /// The instance whose write made it, while `Pending`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Owner>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EntryState {
    Pending,
    Done,
    /// A merge or rebase stopped on conflicts: it waits for Commit, Continue or
    /// Abort, across restarts (it isn't a crash). Step 7b settles it.
    Paused,
}

// --- the pause ---
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PausedKind {
    Merge,
    Rebase,
    // --- GitVolt's own cherry-pick or revert, stopped ---
    CherryPick,
    Revert,
}

/// What a paused entry waits with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PausedOp {
    pub kind: PausedKind,
    /// What it integrates, as the user named it ("feature/x", "origin/main").
    pub target: String,
    /// The refs as preflight saw them (HEAD's branch, the stacked ones): completion records
    /// each one's old → new against these.
    pub refs_before: std::collections::BTreeMap<String, Option<String>>,
    /// Its autostash (`Journal::kept` id), restored at completion or abort.
    pub autostash: Option<u64>,
    // --- the target's oid ---
    /// What `target` was at pause time (a rebase's `onto`, a merge's `MERGE_HEAD`): settle
    /// judges completion against it, never against the target ref as it is then.
    /// `None` in entries paused before the target was recorded: the ref is resolved at settle time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_oid: Option<String>,
    /// Merged-in branches (full name, oid before) that git's update list couldn't be pruned of
    /// at the pause: the Continue or Skip that ends GitVolt's rebase moves them
    /// back. Only GitVolt's own rebase has a paused entry, so one started outside never does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub put_back: Vec<(String, String)>,
    // --- the picked commits ---
    /// A cherry-pick's or revert's commits (full oids): settle counts it completed only when
    /// every commit the branch gained is one of theirs, never someone else's work.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub picked: Vec<String>,
    /// An interactive rebase's session (`None` for every other pause).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub irebase: Option<IrebaseState>,
}

/// An interactive rebase's session, carried by its pause to the Continue that
/// ends it, in this process or a later one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IrebaseState {
    /// The session directory (todo, message files, scripts): removed when the rebase ends.
    pub dir: String,
    /// Branches (full name, tip before) to delete once the rebase completes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delete_after: Vec<(String, String)>,
    /// Edit rows' new messages: the row's original oid → its message file.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub edit_messages: std::collections::BTreeMap<String, String>,
    /// Commits GitVolt made at an Edit stop (its pieces, and Continue's commit there; full oids). Newly authored,
    /// unlike every replayed commit: completion counts them as the rebase's own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub made: Vec<String>,
    /// The branches the todo's `update-ref` lines move or create (full name,
    /// value at the Start; `None`: created).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub update_refs: Vec<(String, Option<String>)>,
    /// The moves a Continue made once git completed (chip deletes, `update-ref`
    /// moves), recorded as they happened: settle keeps them in either verdict.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved: Vec<RefMove>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PausedInfo {
    #[ts(type = "number")]
    pub entry: u64,
    pub kind: PausedKind,
    pub label: String,
    pub target: String,
    /// GitVolt's interactive rebase (the pause carries its session): its Abort
    /// keeps the work done at the stop.
    pub irebase: bool,
}

/// How an entry is undone. `Stash` is for stash undo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UndoKind {
    MoveRefs,
    Rewind,
    Switch,
    Restore,
    Barrier,
    /// A detached HEAD's commit: `update-ref --no-deref HEAD`.
    MoveHead,
    /// `git branch -m` back, or again (a CAS pair would drop the reflog).
    Rename,
    // --- stashes ---
    /// Stash create, drop and pop, told apart by the entry's `stashes` and `before`.
    Stash,
    // --- reset kinds ---
    /// A reset's undo, by mode.
    ResetSoft,
    ResetMixed,
    ResetHard,
}

/// Why an entry can't be undone when the write ran but its verify step couldn't read what it
/// changed: the entry stays, so the undo stack never skips past it, but no new
/// value is guessed.
pub const UNVERIFIED: &str = "Can't be undone: GitVolt couldn't read what it changed";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalEntry {
    pub id: u64,
    pub at_ms: i64,
    pub label: String,
    pub kind: OpKind,
    pub state: EntryState,
    pub head_before: HeadState,
    pub head_after: HeadState,
    #[serde(default)]
    pub refs: Vec<RefMove>,
    #[serde(default)]
    pub config: Vec<ConfigChange>,
    pub before: Option<Snapshot>,
    pub after: Option<Snapshot>,
    #[serde(default)]
    pub stashes: Vec<StashMove>,
    /// The pre-op index tree ("Stage all & commit").
    pub index_before: Option<String>,
    /// The post-op index tree, when it isn't `head_after`'s tree: a "Stage all & commit" whose
    /// commit failed and whose index couldn't be put back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_after: Option<String>,
    pub undo: UndoKind,
    /// Why it can't be undone, though it's kept (`UNVERIFIED`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
    /// The GitVolt instance running it while it's pending: recovery leaves a live owner's entry
    /// alone (another instance's write in flight). `None` (older files): any recovery takes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Owner>,
    /// Set while `state` is `Paused`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<PausedOp>,
    // --- entry note ---
    /// What Undo's toast adds after the label: "origin/feature/x stays deleted" ("Delete Both": undo restores the local branch only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    // --- a stopped "without committing" pick ---
    /// A cherry-pick or revert "without committing" that stopped on conflicts: what git calls it
    /// (`cherry-pick`, `revert`). Its Undo discards P, unmerged paths included, after a question,
    /// with no autostash; it has no `after` snapshot (an unmerged index can't be snapshotted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_pick: Option<StoppedPick>,
    // --- out-of-order undo ---
    /// The paths whose HEAD tree entry, index entry or stash the write changed (a commit's or a
    /// checkout's tree diff, the index paths "Stage all & commit" consumed, a stash's files),
    /// recorded when it finished: what the dropdown's dependency check holds it touched. `None`
    /// on an entry that moved HEAD or a stash: not recorded, so it counts as touching every path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_paths: Option<Vec<String>>,
    /// A removed remote (`removeRemote`): what its `refs` and `config` don't hold. Undo
    /// recreates its symbolic refs; redo deletes them again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_remote: Option<RemovedRemote>,
}

/// What Undo of "remove remote" needs beyond the entry's ref moves and config changes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovedRemote {
    pub name: String,
    /// Its symbolic refs (`refs/remotes/<name>/HEAD` → `refs/remotes/<name>/main`): name, target.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symrefs: Vec<(String, String)>,
}

/// A "without committing" pick that stopped on conflicts (`JournalEntry::stopped_pick`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoppedPick {
    /// What git calls it: `cherry-pick` or `revert`.
    pub op: String,
    /// The paths the commits it applied, and the one it stopped on, changed (with the paths the
    /// run changed outside P): the pick's own, discarded without a stash. The rest
    /// of P, commits that never ran, keeps the usual autostash rule.
    pub paths: Vec<String>,
}

impl JournalEntry {
    /// Anything happened: a ref or HEAD moved, files were snapshotted, a stash or config
    /// changed, or it's a barrier (a push changes nothing local).
    pub fn changed(&self) -> bool {
        self.undo == UndoKind::Barrier
            || self.blocked.is_some()
            || self.index_after.is_some()
            || !self.refs.is_empty()
            || self.head_before != self.head_after
            || self.before.is_some()
            || self.after.is_some()
            || !self.stashes.is_empty()
            || !self.config.is_empty()
    }

    /// It holds git objects that expire with `gc.pruneExpire`.
    fn holds_objects(&self) -> bool {
        self.before.is_some() || self.after.is_some()
    }
}

/// What `run_write` knows when it writes an entry ahead.
pub struct NewEntry {
    pub label: String,
    pub kind: OpKind,
    pub head_before: HeadState,
    pub undo: UndoKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Journal {
    pub version: u32,
    pub worktree: String,
    #[serde(default)]
    pub next_id: u64,
    /// Oldest first; the last `Done` one is what Undo undoes.
    #[serde(default)]
    pub undo: Vec<JournalEntry>,
    /// The last is what Redo redoes.
    #[serde(default)]
    pub redo: Vec<JournalEntry>,
    /// Entries found pending at load, until their banner is acted on.
    #[serde(default)]
    pub recovery: Vec<JournalEntry>,
    /// Stashes GitVolt made and still keeps (their banners).
    #[serde(default)]
    pub kept: Vec<KeptStash>,
}

/// The newest entry of a stack, for the toolbar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct JournalTop {
    #[ts(type = "number")]
    pub entry: u64,
    pub label: String,
    pub kind: OpKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum BannerKind {
    /// GitVolt stopped mid-operation.
    Recovery,
    /// The autostash wasn't restored: git refused.
    AutostashRefused,
    /// The autostash was applied with conflicts; the stash is kept.
    AutostashConflicts,
    /// "Partly restored; the stash still has everything" (Apply / Show, no Drop): its untracked
    /// files didn't come back, or a Stop interrupted the restore.
    AutostashPartial,
    /// A Stop interrupted saving the changes: the operation didn't run, and the changes are in
    /// the stash (Apply / Show, no Drop).
    AutostashStopped,
    /// An interactive rebase's Abort kept the work from its stop in the
    /// stash (Apply / Show, no Drop).
    AbortedWork,
    /// GitVolt stopped during that Abort: the work is still in the worktree if the
    /// abort didn't run, and in the stash either way.
    AbortInterrupted,
}

/// One banner in the tab's `banner` slot. The UI writes the copy from these fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Banner {
    #[ts(type = "number")]
    pub entry: u64,
    pub kind: BannerKind,
    /// The operation's label ("checkout feature/x").
    pub label: String,
    /// The kept stash's oid (Show selects it), if any.
    pub stash: Option<String>,
    pub stash_message: Option<String>,
    pub target: Option<String>,
    /// A recovery entry with a `before` snapshot: its button is Restore.
    pub snapshot: bool,
    /// Conflicted files (`AutostashConflicts`).
    pub files: u32,
    /// Drop stash is offered (after a content conflict only).
    pub can_drop: bool,
    /// Some conflicts are binary: before Drop, warn that only the current version is kept.
    pub binary: bool,
}

/// What Undo/Redo and the banners show; every write returns it (`WriteResult.journal`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct JournalState {
    pub undo: Option<JournalTop>,
    pub redo: Option<JournalTop>,
    /// Why Undo can't run now: "Nothing to undo", "Push can't be undone", "Finish or abort the rebase first".
    pub undo_blocked: Option<String>,
    pub redo_blocked: Option<String>,
    pub banners: Vec<Banner>,
    /// The worktree's paused merge or rebase, if any.
    pub paused: Option<PausedInfo>,
}

impl JournalTop {
    fn of(e: &JournalEntry) -> Self {
        Self { entry: e.id, label: e.label.clone(), kind: e.kind }
    }
}

#[cfg(test)]
mod tests;

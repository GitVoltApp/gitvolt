//! The undo/redo journal.
//! One journal per worktree, in GitVolt's data dir, never in `.git`:
//! `<data>/journal/<first 16 hex of sha256(canonical worktree git dir)>.json`, 0600 in a 0700
//! directory. It's written atomically (temp + rename), under an `flock` on a sibling `.lock` file,
//! so a `GITVOLT_MULTI_INSTANCE` second instance can't interleave. It records only
//! GitVolt's own operations; CAS protects them from outside changes.

pub(crate) mod autostash;
pub mod history;
pub(crate) mod resolve_step;
pub(crate) mod snapshot;
pub(crate) mod staging;
pub(crate) mod undo;

use crate::error::GbError;
use crate::events::OpKind;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use crate::platform::fs::{private_file, FileId};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use ts_rs::TS;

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

/// A GitVolt instance that writes journals: the process (pid and start time, so a reused pid
/// isn't taken for it) and the `Api` in it. It's alive while it holds the exclusive `flock` on
/// its file in `<data>/owners/` (`OwnerLock`); the kernel releases that when the process dies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Owner {
    pub pid: u32,
    /// `/proc/<pid>/stat`'s start time (clock ticks since boot); 0 where unknown.
    pub start: u64,
    /// Which `Api` of the process (tests run several, one after another).
    pub instance: u64,
}

impl Owner {
    fn file(&self, data_dir: &Path) -> PathBuf {
        data_dir.join("owners").join(format!("{}-{}-{}.lock", self.pid, self.start, self.instance))
    }

    /// Whether the instance still runs: its owner file is still locked.
    pub fn alive(&self, data_dir: &Path) -> bool {
        let Ok(file) = std::fs::OpenOptions::new().read(true).write(true).open(self.file(data_dir)) else { return false };
        matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock))
    }
}

/// This process's start time, from `/proc/self/stat` (field 22, after the parenthesised name).
fn process_start() -> u64 {
    std::fs::read_to_string("/proc/self/stat").ok().and_then(|s| s.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(19)?.parse().ok())).unwrap_or(0)
}

/// An instance's owner `flock` (`LockFileEx` on Windows), held for the `Api`'s life: the file,
/// locked, released when it closes.
pub struct OwnerLock {
    pub owner: Owner,
    _lock: std::fs::File,
}

impl OwnerLock {
    pub fn acquire(data_dir: &Path) -> Result<Self, GbError> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let owner = Owner { pid: std::process::id(), start: process_start(), instance: NEXT.fetch_add(1, Ordering::Relaxed) };
        if let Some(parent) = data_dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::paths::private_dir(data_dir)?;
        crate::paths::private_dir(&data_dir.join("owners"))?;
        // Another instance's `sweep` may unlink the file between our open and our flock (it was
        // still unlocked then): the lock would then be on a file no one can find, and this
        // instance would look dead. Locked, the path must still be our file.
        let path = owner.file(data_dir);
        loop {
            let lock = private_file(std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)).open(&path)?;
            lock.try_lock().map_err(|e| GbError::from(std::io::Error::from(e)))?;
            let (ours, there) = (FileId::of(&lock)?, FileId::of_path(&path));
            if there.is_ok_and(|t| t == ours) {
                return Ok(Self { owner, _lock: lock });
            }
        }
    }

    /// Owner files whose instance is gone (left by a crash), so they don't pile up.
    pub fn sweep(data_dir: &Path) {
        let Ok(entries) = std::fs::read_dir(data_dir.join("owners")) else { return };
        for e in entries.flatten() {
            let p = e.path();
            let Ok(file) = std::fs::OpenOptions::new().read(true).write(true).open(&p) else { continue };
            if file.try_lock().is_ok() {
                let _ = std::fs::remove_file(&p);
                drop(file);
            }
        }
    }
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
    }}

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

impl Journal {
    pub fn empty(worktree: &str) -> Self {
        Self { version: JOURNAL_VERSION, worktree: worktree.to_string(), next_id: 1, undo: Vec::new(), redo: Vec::new(), recovery: Vec::new(), kept: Vec::new() }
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
        self.kept.retain(|k| k.oid.as_deref() != Some(oid) || matches!(k.reason, KeptReason::Pending | KeptReason::Paused | KeptReason::AbortRunning));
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
        let (crashed, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.undo).into_iter().partition(|e| e.state == EntryState::Pending && !e.owner.as_ref().is_some_and(&alive));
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
        let waiting: Vec<u64> = self.undo.iter().filter(|e| e.state == EntryState::Paused).filter_map(|e| e.paused.as_ref()?.autostash).collect();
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
            let found = newer.filter(|(oid, _)| !taken.contains(oid)).find(|(_, subject)| subject.split_once(": ").is_some_and(|(_, m)| m == k.message));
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
                KeptReason::PartialRestore | KeptReason::Stopped { phase: StashPhase::Apply } => (BannerKind::AutostashPartial, 0, false),
                KeptReason::Stopped { phase: StashPhase::Push } => (BannerKind::AutostashStopped, 0, false),
                KeptReason::Interrupted => (BannerKind::Recovery, 0, false),
                KeptReason::AbortedWork => (BannerKind::AbortedWork, 0, false),
                KeptReason::AbortInterrupted => (BannerKind::AbortInterrupted, 0, false),
                KeptReason::Pending | KeptReason::Paused | KeptReason::AbortRunning => continue,
            };
            banners.push(Banner { entry: k.id, kind, label: k.label.clone(), stash: Some(oid.clone()), stash_message: Some(k.message.clone()), target: k.target.clone(), snapshot: false, files, can_drop: k.reason.droppable(), binary });
        }
        let paused = self.paused().and_then(|e| e.paused.as_ref().map(|p| PausedInfo { entry: e.id, kind: p.kind, label: e.label.clone(), target: p.target.clone(), irebase: p.irebase.is_some() }));
        JournalState { undo: top.map(JournalTop::of), redo: self.redo_top().map(JournalTop::of), undo_blocked, redo_blocked, banners, paused }
    }
}

// --- a paused entry outlives the cap, expiry and drop_through ---
/// Removes `stack[..end]`, except paused entries (their autostash waits on them), which
/// stay where they were. The removed ones, oldest first.
fn drain_unpaused(stack: &mut Vec<JournalEntry>, end: usize) -> Vec<JournalEntry> {
    let rest = stack.split_off(end);
    let (paused, gone): (Vec<_>, Vec<_>) = std::mem::take(stack).into_iter().partition(|e| e.state == EntryState::Paused);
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

/// One worktree's journal file.
pub struct JournalStore {
    dir: PathBuf,
    path: PathBuf,
    lock: PathBuf,
    worktree: String,
}

impl JournalStore {
    pub(crate) fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// `git_dir`: the worktree's canonical git dir (the common dir for the main worktree).
    pub fn new(data_dir: &Path, git_dir: &Path, worktree: &Path) -> Self {
        let name = &Self::hex(&Sha256::digest(git_dir.as_os_str().as_encoded_bytes()))[..16];
        let dir = data_dir.join("journal");
        Self { path: dir.join(format!("{name}.json")), lock: dir.join(format!("{name}.lock")), dir, worktree: worktree.display().to_string() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Journal, GbError> {
        let _lock = self.locked()?;
        self.read()
    }

    /// Runs `f` on the journal under the lock, and writes it back atomically only if `f` changed it
    /// (or the file is an older version).
    pub fn update<T>(&self, f: impl FnOnce(&mut Journal) -> T) -> Result<T, GbError> {
        let _lock = self.locked()?;
        let (mut j, older) = self.read_versioned()?;
        let before = serde_json::to_vec(&j).map_err(|e| GbError::other(format!("journal: {e}")))?;
        let out = f(&mut j);
        if older || serde_json::to_vec(&j).map_err(|e| GbError::other(format!("journal: {e}")))? != before {
            let bytes = serde_json::to_vec_pretty(&j).map_err(|e| GbError::other(format!("journal: {e}")))?;
            write_private(&self.path, &bytes)?;
        }
        Ok(out)
    }

    /// The 0700 directories, then an exclusive `flock` on `<hash>.lock`.
    fn locked(&self) -> Result<std::fs::File, GbError> {
        let data = self.dir.parent().ok_or_else(|| GbError::other("journal dir has no parent"))?;
        if let Some(parent) = data.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::paths::private_dir(data)?;
        crate::paths::private_dir(&self.dir)?;
        lock_exclusive(&self.lock)
    }

    /// Missing: empty. Corrupt or from a newer GitVolt: set aside (renamed, never overwritten),
    /// then empty. Unreadable (EACCES, EIO): an error, so nothing writes over it.
    fn read(&self) -> Result<Journal, GbError> {
        self.read_versioned().map(|(j, _)| j)
    }

    /// `read`, and whether the file is an older version (written back at the next `update`).
    fn read_versioned(&self) -> Result<(Journal, bool), GbError> {
        let bytes = match std::fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Journal::empty(&self.worktree), false)),
            Err(e) => return Err(e.into()),
        };
        let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            self.set_aside("corrupt");
            return Ok((Journal::empty(&self.worktree), false));
        };
        let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
        if version > u64::from(JOURNAL_VERSION) {
            self.set_aside(&format!("v{version}"));
            return Ok((Journal::empty(&self.worktree), false));
        }
        if version < 2 {
            migrate_v1(&mut value);
        }
        match serde_json::from_value::<Journal>(value) {
            Ok(mut j) => {
                // v2 has the same shape; it's written back as the current version.
                j.version = JOURNAL_VERSION;
                Ok((j, version < u64::from(JOURNAL_VERSION)))
            }
            Err(_) => {
                self.set_aside("corrupt");
                Ok((Journal::empty(&self.worktree), false))
            }
        }
    }

    fn set_aside(&self, tag: &str) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let dest = self.path.with_extension(format!("json.{tag}-{now}"));
        match std::fs::rename(&self.path, &dest) {
            Ok(()) => tracing::warn!("set aside unusable journal {} as {}", self.path.display(), dest.display()),
            Err(e) => tracing::warn!("could not set aside {}: {e}", self.path.display()),
        }
    }
}

/// v1 kept an autostash on its entry (`autostash: { oid, message, target, outcome, dismissed }`):
/// each one not restored or dismissed becomes a `kept` record, so its banner survives.
fn migrate_v1(v: &mut serde_json::Value) {
    use serde_json::json;
    let mut next = v.get("nextId").and_then(|n| n.as_u64()).unwrap_or(1).max(1);
    let mut kept = Vec::new();
    for stack in ["undo", "redo", "recovery"] {
        let Some(entries) = v.get_mut(stack).and_then(|s| s.as_array_mut()) else { continue };
        for e in entries {
            let (label, at) = (e.get("label").cloned().unwrap_or(json!("")), e.get("atMs").cloned().unwrap_or(json!(0)));
            let Some(a) = e.as_object_mut().and_then(|o| o.remove("autostash")).filter(|a| a.is_object()) else { continue };
            let status = a["outcome"]["status"].as_str().unwrap_or("pending");
            if a["dismissed"] == json!(true) || status == "restored" {
                continue;
            }
            let reason = match status {
                "refused" => json!({"status": "refused"}),
                "conflicts" => json!({"status": "conflicts", "files": a["outcome"]["files"], "binary": false}),
                _ => json!({"status": "interrupted"}),
            };
            kept.push(json!({"id": next, "oid": a["oid"], "message": a["message"], "label": label, "target": a["target"], "reason": reason, "createdMs": at}));
            next += 1;
        }
    }
    if let Some(o) = v.as_object_mut() {
        o.insert("kept".into(), json!(kept));
        o.insert("nextId".into(), json!(next));
        o.insert("version".into(), json!(JOURNAL_VERSION));
    }
}

/// `path` opened (created 0600) under an exclusive `flock` (`LockFileEx` on Windows), waiting
/// for it; closing the file releases it.
pub(crate) fn lock_exclusive(path: &Path) -> Result<std::fs::File, GbError> {
    let file = private_file(std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)).open(path)?;
    file.lock()?;
    Ok(file)
}

/// Temp file (0600) + fsync + rename + directory fsync.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<(), GbError> {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let dir = path.parent().ok_or_else(|| GbError::other("journal path has no parent"))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.{}.{}.tmp", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    let written = (|| -> std::io::Result<()> {
        let mut f = private_file(std::fs::OpenOptions::new().write(true).create_new(true)).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    crate::platform::fs::sync_dir(dir)?;
    Ok(())
}

#[cfg(test)]
mod tests;

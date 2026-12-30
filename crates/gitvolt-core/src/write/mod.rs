//! Writes. Every write goes through `run_write`, one sequence the core owns:
//! 1 queue and lock, 2 preflight (read-only), 3 journal write-ahead, 4 snapshot, 5 autostash,
//! 6 run, 7 verify, 8 restore, 9 journal finalize, 10 events and caches. Reads never build a
//! write invocation (`WriteToken`).

pub(crate) mod branch;
pub(crate) mod commit;
// --- conflicted files ---
pub(crate) mod conflict;
pub(crate) mod files;
pub(crate) mod gitflow;
// --- modules ---
pub(crate) mod config;
pub(crate) mod discard;
pub(crate) mod names;
pub(crate) mod objects;
// --- delete a branch ---
pub(crate) mod branch_delete;
// --- checkout ---
pub(crate) mod checkout;
pub(crate) mod hooks;
pub(crate) mod index_lock;
pub(crate) mod patch;
pub(crate) mod precheck;
pub(crate) mod queue;
pub(crate) mod refs;
pub(crate) mod remotes;
pub(crate) mod rewrites;
// --- modules ---
pub mod lfs;
pub(crate) mod progress;
pub mod remote_output;
pub(crate) mod reset;
pub(crate) mod restore;
pub(crate) mod stage;
// --- push ---
pub(crate) mod sync;
// --- tags ---
pub(crate) mod tags;
pub(crate) mod worktree;
// --- integrate ---
pub mod integrate;
pub mod irebase;
pub mod pick;
pub mod rebase;
// --- cherry-pick and revert ---
pub(crate) mod sequence;
pub(crate) mod stage_patch;
pub(crate) mod submodules;
// --- stashes ---
mod cx;
mod pipeline;
mod settle;
pub(crate) mod stash;
#[cfg(any(test, feature = "testing"))]
pub mod test_intents;
#[cfg(test)]
#[cfg_attr(test, allow(dead_code))]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;
mod token;
pub mod types;

pub(crate) use cx::WriteCx;
use pipeline::run_write_inner;
pub(crate) use settle::{Pause, SettleIntent, is_ancestor};
pub(crate) use token::WriteToken;

use crate::api::{Api, RepoHandle};
use crate::error::{GbError, gix_err};
use crate::events::OpKind;
use crate::git::GitInvocation;
use crate::journal::{HeadState, UndoKind};
use crate::ops::OpEntry;
use crate::write::types::{Expect, WriteResult};
use gix::bstr::ByteSlice;
use serde::Serialize;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc;

/// Queued writes run one at a time in click order. Immediate ones (stage, discards, …) act on
/// what's on screen: they take the lock directly, waiting at most for the running item's local
/// phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriteClass {
    Queued,
    #[cfg_attr(not(any(test, feature = "testing")), allow(dead_code))] // the app's first: stage and discards
    Immediate,
}

/// How a write touches the staging undo log; `run_write` acts on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Staging {
    /// One stage or unstage: recorded as a step, `write-tree` before and after.
    Step,
    /// Leaves the index alone (saving a file, a worktree-only discard): the log stays.
    Keep,
    /// Staging undo and redo, which move steps themselves, and a conflict resolution, which
    /// records its own step (its path's stages and file, `journal::resolve_step`).
    Own,
    /// Moves HEAD or rewrites the index (commit, checkout, reset, stash, merge, a journal undo):
    /// the log is cleared. The default, so a new intent can't leave a stale log behind.
    Clear,
}

/// What a write needs before it runs, from its read-only `plan`.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    /// Snapshot these first: `(paths, the untracked ones the op deletes)`. A directory
    /// stands for its files; the snapshot's own `paths` are what `run` acts on.
    pub snapshot: Option<(Vec<String>, Vec<String>)>,
    /// Autostash before running, decided by preflight.
    pub autostash: Option<crate::journal::autostash::AutostashSpec>,
}

/// What preflight read.
#[derive(Debug, Clone)]
pub(crate) struct Before {
    pub head: HeadState,
    /// `expect`'s refs, the intent's `refs()` and HEAD's branch, as they are now.
    pub refs: BTreeMap<String, Option<String>>,
    pub in_progress: Option<&'static str>,
}

/// An intent's view during `plan` (read-only).
#[allow(dead_code)] // `h` and `expect`: first readers: the stage and discard intents
pub(crate) struct Pre<'a> {
    pub api: &'a Api,
    pub h: &'a Arc<RepoHandle>,
    pub root: &'a Path,
    pub expect: &'a Expect,
    pub before: &'a Before,
}

// --- network phases ---
/// What a network phase works with: the queue's running slot only, never the write lock
/// or the watcher hold. git updates `refs/remotes/<r>/<b>` itself, at the end of the transfer,
/// under its own ref lock; nothing that can run meanwhile writes there.
#[allow(dead_code)] // `api`, `h`, `root`, `token`: first readers: pull
pub(crate) struct NetCx<'a> {
    pub api: &'a Api,
    pub h: &'a Arc<RepoHandle>,
    pub root: &'a Path,
    pub op: &'a OpEntry,
    pub token: WriteToken,
    out: mpsc::UnboundedSender<String>,
}

/// A network git command in `root`: never the `ext::` transport, no timeout, cancellable,
/// detached with askpass, its stderr streamed to Activity. It may lazy-fetch. A write
/// invocation, so a Cancel is SIGTERM to git's process group, then SIGKILL after the grace: git
/// removes its ref `.lock` files first.
fn network_invocation(
    token: &WriteToken,
    api: &Api,
    root: &Path,
    op: &OpEntry,
    out: mpsc::UnboundedSender<String>,
    args: Vec<OsString>,
) -> GitInvocation {
    let argv: Vec<OsString> = crate::netops::NO_EXT.iter().map(OsString::from).chain(args).collect();
    GitInvocation::network_write(token, root, argv)
        .timeout(None)
        .cancel(op.cancel.clone())
        .detach_terminal()
        .stream_stderr(out)
        .envs(api.net_env(op.id))
        .env("GIT_NO_LAZY_FETCH", "0")
}

#[allow(dead_code)] // `git`: first caller: pull
impl NetCx<'_> {
    pub(crate) fn git<I, S>(&self, args: I) -> GitInvocation
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        network_invocation(
            &self.token,
            self.api,
            self.root,
            self.op,
            self.out.clone(),
            args.into_iter().map(Into::into).collect(),
        )
    }

    pub(crate) fn output(&self) -> mpsc::UnboundedSender<String> {
        self.out.clone()
    }
}

/// One write operation (one request per operation; TypeScript only asks).
pub(crate) trait WriteIntent: Send + Sync {
    type Outcome: Serialize + Send;
    fn kind(&self) -> OpKind;
    /// The journal and Activity label (`commit "Fix x"`, `checkout feature/x`, …).
    fn label(&self) -> String;
    fn class(&self) -> WriteClass {
        WriteClass::Queued
    }
    /// How it's undone; `None` = not journaled.
    fn undo(&self) -> Option<UndoKind>;
    /// It may run hooks, sign or reach the network: no timeout, cancellable, trace2.
    fn runs_hooks(&self) -> bool {
        false
    }
    // --- hook tracing ---
    /// A hook-running intent gets a trace2 event file, so a failure names its hook. A rebase
    /// opts out (a 60-commit rebase writes ~650 KB of events): a hook that fails
    /// mid-rebase stops it (the pause shows that), and `pre-rebase` says so on stderr.
    fn traces_hooks(&self) -> bool {
        self.runs_hooks()
    }
    /// It may have changed the worktree or the index (asked after `run`, when an intent knows
    /// more). One that can't (a push, a branch or tag, a remote) gets no status read after it
    /// and announces no `worktree`/`index` change: the watcher sees any made meanwhile.
    fn touches_worktree(&self) -> bool {
        true
    }
    /// It may run during a merge or rebase (stage, discard per file, save, resolve).
    fn allowed_in_progress(&self) -> bool {
        false
    }
    /// It does nothing but settle a paused merge or rebase (`SettlePaused`). Any other
    /// write whose settle brought an autostash back fails with Stale before it acts.
    fn only_settles(&self) -> bool {
        false
    }
    /// Refs it may move besides HEAD's branch; verify compares them.
    fn refs(&self) -> Vec<String> {
        Vec::new()
    }
    /// What the user already confirmed (the clean-restore warning).
    fn confirm(&self) -> crate::write::types::Confirm {
        Default::default()
    }
    /// A network transfer before the local phases (pull's fetch): it runs after
    /// the queue slot is taken, outside the write lock and the watcher hold. A failure ends the
    /// write before preflight: nothing is journaled.
    fn transfer_first(&self, _net: &mut NetCx<'_>) -> impl Future<Output = Result<(), GbError>> + Send {
        async { Ok(()) }
    }
    /// It rewrites the branch it moves (rebase, amend): a pushed branch it rewrites may get a
    /// rewrite mark, so the next Push forces with the lease recorded now.
    fn rewrite(&self) -> Option<rewrites::RewriteKind> {
        None
    }
    /// The staging undo log's part in this write.
    #[allow(dead_code)] // read in `run_write`
    fn staging(&self) -> Staging {
        Staging::Clear
    }
    /// A done entry of the same label just below this one, whose `after` snapshot holds
    /// exactly what this one's `before` does (nothing journaled or changed in between), takes
    /// this write's `after` instead of the write getting an entry of its own (`Journal::coalesce`).
    fn coalesces(&self) -> bool {
        false
    }
    fn plan(&self, _pre: &Pre<'_>) -> impl Future<Output = Result<Plan, GbError>> + Send {
        async { Ok(Plan::default()) }
    }
    fn run(&self, cx: &mut WriteCx<'_>) -> impl Future<Output = Result<Self::Outcome, GbError>> + Send;
}

/// HEAD as the journal records it.
pub(crate) fn head_state(repo: &gix::Repository) -> Result<HeadState, GbError> {
    let head = repo.head().map_err(gix_err)?;
    let branch =
        head.referent_name().and_then(|n| n.as_bstr().to_str().ok()?.strip_prefix("refs/heads/").map(str::to_string));
    Ok(HeadState { branch, oid: head.id().map(|id| id.to_string()) })
}

/// The operations that block writes; a bisect doesn't.
pub(crate) fn in_progress_name(s: gix::state::InProgress) -> Option<&'static str> {
    use gix::state::InProgress::*;
    match s {
        ApplyMailbox | ApplyMailboxRebase => Some("am"),
        CherryPick | CherryPickSequence => Some("cherry-pick"),
        Merge => Some("merge"),
        Rebase | RebaseInteractive => Some("rebase"),
        Revert | RevertSequence => Some("revert"),
        Bisect => None,
    }
}

/// Every write. Boxed, so a caller's future (`dispatch`'s match, an undo, a stash op) holds a
/// pointer, not the whole write: inline, the futures and the debug-build frames that move them
/// add up past a 2 MB thread stack.
pub(crate) async fn run_write<I: WriteIntent>(
    api: &Api,
    repo: u32,
    worktree: &str,
    expect: Expect,
    intent: I,
) -> Result<WriteResult<I::Outcome>, GbError> {
    Box::pin(run_write_inner(api, repo, worktree, expect, intent)).await
}

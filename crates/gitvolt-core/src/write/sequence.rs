//! Cherry-pick and revert: git's own sequencer, one write each. A cherry-pick
//! applies its commits oldest first, a revert newest first; the request's `oids` come newest
//! first, as the graph lists them.
//! - Committing: one `git cherry-pick <oids…>` / `git revert --no-edit <oids…>`, an AnyTracked
//!   autostash, a Rewind undo. A stop (conflicts, a failing hook or signer, an empty pick) pauses:
//!   the commit panel's Continue, Skip and Abort (`PickControl`) settle it.
//! - Without committing: see `run_no_commit`.

use crate::api::{Api, blocking};
use crate::error::{GbError, GbErrorKind, gix_err};
use crate::events::{ChangeKind, OpKind};
use crate::in_progress::InProgress;
use crate::journal::autostash::{AutostashRule, AutostashSpec};
use crate::journal::{PausedKind, UndoKind};
use crate::write::integrate::{BranchLabel, head_branch};
use crate::write::types::{Confirm, Expect, WriteResult};
use crate::write::{Pause, Plan, Pre, WriteCx, WriteIntent, run_write};
use gix::ObjectId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SequenceKind {
    CherryPick,
    Revert,
}

impl SequenceKind {
    /// The command, as git names it.
    pub(crate) fn git(self) -> &'static str {
        match self {
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
        }
    }

    fn paused(self) -> PausedKind {
        match self {
            Self::CherryPick => PausedKind::CherryPick,
            Self::Revert => PausedKind::Revert,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "status", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum SequenceOutcome {
    /// Every commit applied: `commits` new commits, or (`committed: false`) staged changes.
    Done { commits: u32, committed: bool },
    /// Stopped at `at` (the commit being applied) with `files` conflicted, after `applied` of them
    /// went in. Committing: paused, for Continue / Skip / Abort. Without committing: nothing is in
    /// progress; the conflicted files wait in the Conflicted section.
    Stopped {
        files: u32,
        at: Option<String>,
        applied: u32,
        committed: bool,
        /// A committing stop with no conflicts: git's error (the commit failed: a
        /// hook, the signer, an empty pick). The changes wait staged, paused.
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        error: Option<String>,
    },
}

/// How labels and the pause name the commits: `a1b2c3d` for one, `3 commits` for more.
pub(crate) fn what(oids: &[String]) -> String {
    match oids {
        [one] => one.chars().take(7).collect(),
        many => format!("{} commits", many.len()),
    }
}

/// A commit this can apply: it exists, and isn't a merge ("pick a parent" is
/// out of scope).
fn pickable(repo: &gix::Repository, hex: &str) -> Result<ObjectId, GbError> {
    let short: String = hex.chars().take(7).collect();
    let id = ObjectId::from_hex(hex.as_bytes())
        .map_err(|_| GbError::new(GbErrorKind::InvalidInput, format!("not an object id: {hex}")))?;
    let commit = repo
        .find_commit(id)
        .map_err(|_| GbError::new(GbErrorKind::NotFound, format!("{short} isn't a commit in this repository")))?;
    if commit.parent_ids().count() > 1 {
        return Err(GbError::new(
            GbErrorKind::InvalidInput,
            format!("{short} is a merge commit: GitVolt doesn't cherry-pick or revert merges"),
        ));
    }
    Ok(id)
}

pub(crate) struct SequenceIntent {
    pub kind: SequenceKind,
    /// Newest first, as the graph lists them.
    pub oids: Vec<String>,
    pub no_commit: bool,
    pub confirm: Confirm,
    pub label: BranchLabel,
}

impl SequenceIntent {
    /// The order git applies them in: oldest first for a cherry-pick, newest first for a revert.
    fn applied_order(&self) -> Vec<String> {
        match self.kind {
            SequenceKind::CherryPick => self.oids.iter().rev().cloned().collect(),
            SequenceKind::Revert => self.oids.clone(),
        }
    }

    /// "Without committing": one `git <kind> --no-commit <oid>` per commit, in git's order, so
    /// a stop knows which commit stopped it and how many went in, and no sequencer state is made.
    /// After each, `--quit` forgets whatever git left in progress (`revert --no-commit` leaves
    /// REVERT_HEAD for a later `git commit`), keeping the index and the files: nothing blocks the
    /// next write or the Undo. A conflict stops it with the conflicted files in the index (the
    /// Conflicted section, the merge tool); there's nothing to Continue.
    async fn run_no_commit(&self, cx: &mut WriteCx<'_>) -> Result<SequenceOutcome, GbError> {
        // What's dirty outside P now, before any pick, is the user's.
        let before = crate::write::precheck::dirty(&cx.api.cli, cx.root).await?;
        let before_dirty: BTreeSet<String> = before.tracked.into_iter().chain(before.untracked).collect();
        let mut attempted = BTreeSet::new();
        let mut applied = 0u32;
        for oid in self.applied_order() {
            let root = cx.root.to_path_buf();
            let hex = oid.clone();
            let paths = blocking(move || commit_paths(&gix::open(&root).map_err(gix_err)?, &hex)).await?;
            let inv = cx.git([self.kind.git(), "--no-commit", oid.as_str()]);
            let res = cx.run_git(inv).await;
            for k in [ChangeKind::Worktree, ChangeKind::Index, ChangeKind::State] {
                cx.touch(k);
            }
            if let Err(e) = res {
                // Nothing here hides the error that stopped it.
                let files = crate::write::precheck::dirty(&cx.api.cli, cx.root).await.map_or(0, |d| d.conflicted);
                if files == 0 {
                    // A failure without conflicts (a file in the way) changed
                    // nothing of its own. Before anything else changed, there's no entry; after
                    // an earlier commit went in (or should the failed step have left a change),
                    // the entry is a stopped one over what the run changed: its Undo discards
                    // exactly that, never stashing the run's own changes as the user's.
                    let changed = self.widen(cx, &before_dirty).await;
                    if applied > 0 || !changed.is_empty() {
                        cx.partial = true;
                        attempted.extend(changed);
                        self.mark_stopped(cx, self.kind.git(), &attempted);
                    }
                    if let Err(q) = self.quit_in_progress(cx).await {
                        tracing::warn!(target: "gitvolt_core::write", "dropping the failed {}: {q}", self.kind.git());
                    }
                    return Err(e);
                }
                // A conflict changed the index and the files: the entry stays, whatever follows.
                cx.partial = true;
                attempted.extend(paths);
                // No `after` snapshot: an unmerged index can't be snapshotted. The
                // entry is marked first, before anything that can fail: its
                // Undo asks, then discards what the run changed, unmerged paths included; the
                // rest of P (commits never applied) is left alone (D).
                let op = self.kind.git().to_string();
                self.mark_stopped(cx, &op, &attempted);
                // All of P was clean before the run, so what's dirty now and
                // wasn't then is exactly what the run changed, a rename-followed change landing
                // on a path of a commit that never ran included.
                let changed = self.widen(cx, &before_dirty).await;
                if !changed.is_empty() {
                    attempted.extend(changed);
                    self.mark_stopped(cx, &op, &attempted);
                }
                self.quit_in_progress(cx).await?;
                return Ok(SequenceOutcome::Stopped { files, at: Some(oid), applied, committed: false, error: None });
            }
            // From the first commit in, the index and the files changed: a later failure keeps
            // the entry.
            cx.partial = true;
            attempted.extend(paths);
            self.quit_in_progress(cx).await?;
            applied += 1;
        }
        self.widen(cx, &before_dirty).await;
        let snap = cx.snapshot.clone().ok_or_else(|| GbError::other("the pick has no snapshot"))?;
        cx.after =
            Some(crate::journal::snapshot::create(&cx.snapshots(), &self.label(), &snap.paths, &snap.untracked).await?);
        Ok(SequenceOutcome::Done { commits: applied, committed: false })
    }

    /// `--quit` whatever git left in progress (REVERT_HEAD, CHERRY_PICK_HEAD), keeping the
    /// index and the files.
    async fn quit_in_progress(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        if matches!(
            crate::in_progress::read(cx.root).ok().flatten(),
            Some(InProgress::CherryPick { .. } | InProgress::Revert { .. })
        ) {
            uncancellable(cx, [self.kind.git(), "--quit"]).await?;
        }
        Ok(())
    }

    /// The entry's `StoppedPick` marker, over `paths`. Best effort: a journal
    /// failure is logged, and the caller still quits what git left in progress.
    fn mark_stopped(&self, cx: &mut WriteCx<'_>, op: &str, paths: &BTreeSet<String>) {
        let stopped = crate::journal::StoppedPick { op: op.to_string(), paths: paths.iter().cloned().collect() };
        if let Err(e) = cx.edit_entry(|e| e.stopped_pick = Some(stopped)) {
            tracing::warn!(target: "gitvolt_core::write", "marking the stopped {op}: {e}");
        }
    }

    /// P follows the commits' own paths, but git follows renames on HEAD's
    /// side (a change to x.txt lands in y.txt, which HEAD renamed it to). Every path the run
    /// changed outside P (dirty now, and not before it) joins P: in the `before` snapshot (whose
    /// trees hold HEAD's state there, which it was in: git refuses to touch a dirty path) and in
    /// the `after` one. Returns every path the run changed (dirty now and not before), P's
    /// included. Best effort: a failure is logged, and nothing is widened.
    async fn widen(&self, cx: &mut WriteCx<'_>, before_dirty: &BTreeSet<String>) -> Vec<String> {
        let now = match crate::write::precheck::dirty(&cx.api.cli, cx.root).await {
            Ok(now) => now,
            Err(e) => {
                tracing::warn!(target: "gitvolt_core::write", "reading what the {} changed: {e}", self.kind.git());
                return Vec::new();
            }
        };
        let changed: BTreeSet<String> = now
            .tracked
            .into_iter()
            .chain(now.untracked)
            .chain(now.unmerged)
            .filter(|p| !before_dirty.contains(p))
            .collect();
        let Some(snap) = cx.snapshot.as_mut() else { return changed.into_iter().collect() };
        let extra: Vec<String> = changed.iter().filter(|p| !snap.paths.contains(p)).cloned().collect();
        if !extra.is_empty() {
            snap.paths.extend(extra.iter().cloned());
            if let Err(e) = cx.edit_entry(|e| {
                if let Some(b) = e.before.as_mut() {
                    b.paths.extend(extra);
                }
            }) {
                tracing::warn!(target: "gitvolt_core::write", "widening the {}'s snapshot: {e}", self.kind.git());
            }
        }
        changed.into_iter().collect()
    }
}

/// The paths `hex` changes against its first parent (a root commit: its whole tree).
fn commit_paths(repo: &gix::Repository, hex: &str) -> Result<BTreeSet<String>, GbError> {
    let id = ObjectId::from_hex(hex.as_bytes()).map_err(gix_err)?;
    let parent = repo
        .find_commit(id)
        .map_err(gix_err)?
        .parent_ids()
        .next()
        .map(|p| p.detach())
        .unwrap_or_else(|| repo.empty_tree().id);
    crate::write::precheck::tree_diff_paths(repo, parent, id)
}

impl WriteIntent for SequenceIntent {
    type Outcome = SequenceOutcome;
    fn kind(&self) -> OpKind {
        OpKind::Commit
    }
    fn label(&self) -> String {
        self.label.get()
    }
    fn undo(&self) -> Option<UndoKind> {
        Some(if self.no_commit { UndoKind::Restore } else { UndoKind::Rewind })
    }
    /// Its commits run `prepare-commit-msg`, `commit-msg` and `post-commit`, and may sign.
    fn runs_hooks(&self) -> bool {
        true
    }
    fn confirm(&self) -> Confirm {
        self.confirm
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        let refuse = |m: &str| GbError::new(GbErrorKind::InvalidInput, m);
        let branch = pre.before.head.branch.as_deref().ok_or_else(|| {
            refuse(match self.kind {
                SequenceKind::CherryPick => "Check out a branch to cherry-pick onto it",
                SequenceKind::Revert => "Check out a branch to make the revert on",
            })
        })?;
        self.label.settle(branch);
        // An unborn branch has no commit to pick onto (git would make a root commit
        // of the pick, and Undo would have no tip to rewind to).
        if pre.before.head.oid.is_none() {
            return Err(refuse("Make a first commit first"));
        }
        if self.oids.is_empty() {
            return Err(refuse(match self.kind {
                SequenceKind::CherryPick => "Nothing to cherry-pick",
                SequenceKind::Revert => "Nothing to revert",
            }));
        }
        let repo = gix::open(pre.root).map_err(gix_err)?;
        for hex in &self.oids {
            pickable(&repo, hex)?;
        }
        // P: every path the commits change (a root commit: its whole tree).
        let mut paths = BTreeSet::new();
        for hex in &self.oids {
            paths.extend(commit_paths(&repo, hex)?);
        }
        if self.no_commit {
            // The snapshot over P is the Undo; the user's own changes there would be mixed in, so
            // they refuse.
            let dirty = crate::write::precheck::dirty(&pre.api.cli, pre.root).await?;
            if let Some(p) = dirty.tracked.iter().chain(&dirty.untracked).find(|p| paths.contains(*p)) {
                return Err(GbError::new(
                    GbErrorKind::DirtyWorktree,
                    format!("Commit or stash your changes to {p} first: the {} changes it too", self.kind.git()),
                ));
            }
            return Ok(Plan { snapshot: Some((paths.into_iter().collect(), Vec::new())), ..Plan::default() });
        }
        // P is what the picks touch, so an untracked file there is stashed too.
        Ok(Plan {
            autostash: Some(AutostashSpec {
                rule: AutostashRule::Touching(paths.into_iter().collect()),
                target: None,
                op: self.label.get(),
                target_name: Some(what(&self.oids)),
                moved: None,
            }),
            ..Plan::default()
        })
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<SequenceOutcome, GbError> {
        if self.no_commit {
            return self.run_no_commit(cx).await;
        }
        run_sequence(cx, self.kind, &self.applied_order(), &what(&self.oids)).await
    }
}

// --- the sequencer's leftover ---
/// `.git/sequencer/` (the worktree's own git dir).
pub(crate) async fn sequencer_dir(root: &std::path::Path) -> Result<std::path::PathBuf, GbError> {
    let root = root.to_path_buf();
    blocking(move || Ok(gix::open(&root).map_err(gix_err)?.git_dir().join("sequencer"))).await
}

/// A sequence that failed part-way on something other than a stop (an untracked file in the
/// way, a failed checkout, a Cancel) leaves `.git/sequencer/` with nothing in progress: GitVolt
/// can't see it, and every later cherry-pick or revert fails on it. `--quit` drops it and keeps
/// the commits that went in. True when there was one and it went.
/// Its own invocation, without the op's cancel token (after a Cancel it has fired,
/// as for the rebase's abort), and never an error of its own: a failure is logged, and the
/// caller reports the error that stopped the sequence.
pub(crate) async fn quit_leftover_sequencer(cx: &mut WriteCx<'_>, what: &str) -> bool {
    if crate::in_progress::read(cx.root).ok().flatten().is_some() {
        return false;
    }
    match sequencer_dir(cx.root).await {
        Ok(dir) if dir.exists() => {}
        Ok(_) => return false,
        Err(e) => {
            tracing::warn!(target: "gitvolt_core::write", "looking for a {what}'s leftover sequencer: {e}");
            return false;
        }
    }
    match uncancellable(cx, [what, "--quit"]).await {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(target: "gitvolt_core::write", "dropping a {what}'s leftover sequencer: {e}");
            false
        }
    }
}

/// `.git/sequencer/todo` still lists commits, as after a `git commit` in a
/// terminal that concluded one pick of a sequence: `git cherry-pick --continue` there goes on
/// with the rest, so it isn't a leftover to drop.
pub(crate) async fn sequencer_has_todo(root: &std::path::Path) -> bool {
    let Ok(dir) = sequencer_dir(root).await else { return false };
    std::fs::read_to_string(dir.join("todo")).is_ok_and(|t| {
        t.lines().any(|l| {
            let l = l.trim();
            !l.is_empty() && !l.starts_with('#')
        })
    })
}

/// A cleanup step's own invocation, without the op's cancel token (after a Cancel it has
/// fired), as the rebase's abort after a Cancel.
async fn uncancellable<const N: usize>(cx: &mut WriteCx<'_>, args: [&str; N]) -> Result<(), GbError> {
    let inv = crate::git::GitInvocation::write(&cx.token, cx.root, args).detach_terminal().stream_stderr(cx.output());
    let res = cx.api.cli.run(inv).await;
    for k in [ChangeKind::Worktree, ChangeKind::Index, ChangeKind::Head, ChangeKind::Refs, ChangeKind::State] {
        cx.touch(k);
    }
    res.map(|_| ())
}

/// One `git cherry-pick` / `git revert --no-edit` over `oids` (in the order git applies them).
/// Stopped with the operation still in progress, it pauses with `what` as the banner's target.
async fn run_sequence(
    cx: &mut WriteCx<'_>,
    kind: SequenceKind,
    oids: &[String],
    what: &str,
) -> Result<SequenceOutcome, GbError> {
    let old = cx.before.head.oid.clone().unwrap_or_default();
    // One there already isn't this run's to drop (git refuses to start over it anyway).
    let had_sequencer = sequencer_dir(cx.root).await?.exists();
    let mut args = vec![kind.git().to_string()];
    if kind == SequenceKind::Revert {
        args.push("--no-edit".into());
    }
    args.extend(oids.iter().cloned());
    let inv = cx.git(args);
    let res = cx.run_git(inv).await;
    for k in [ChangeKind::Worktree, ChangeKind::Index, ChangeKind::Head, ChangeKind::Refs, ChangeKind::State] {
        cx.touch(k);
    }
    let cancelled = |e: &GbError, cx: &WriteCx<'_>| e.kind == GbErrorKind::Cancelled || cx.op.cancel.is_cancelled();
    // A Cancel aborts the sequence it started, as a cancelled rebase does: git was
    // killed mid-pick (CHERRY_PICK_HEAD after the commit, in a hook or the signer) or between
    // picks (the sequencer alone). `--abort` puts the branch back and drops both. Its own
    // invocation: the op's cancel token has fired. Should it fail, what's left pauses or quits
    // below.
    if let Err(e) = &res
        && cancelled(e, cx)
        && !had_sequencer
        && (crate::in_progress::read(cx.root).ok().flatten().is_some()
            || sequencer_dir(cx.root).await.is_ok_and(|d| d.exists()))
    {
        match uncancellable(cx, [kind.git(), "--abort"]).await {
            Ok(()) => {
                // Killed after a commit, before git recorded it (in post-commit, say), git "won't
                // rewind": it keeps the commits and CHERRY_PICK_HEAD. `--quit` drops that; what
                // went in stays, and the entry's Undo takes it back. Should the quit fail, it's
                // still in progress: it pauses below (4).
                let dropped = if crate::in_progress::read(cx.root).ok().flatten().is_some() {
                    match uncancellable(cx, [kind.git(), "--quit"]).await {
                        Ok(()) => true,
                        Err(q) => {
                            tracing::warn!(target: "gitvolt_core::write", "dropping the cancelled {}: {q}", kind.git());
                            false
                        }
                    }
                } else {
                    true
                };
                if dropped {
                    let mut e = e.clone();
                    let n = applied(cx, &old).await;
                    if n > 0 {
                        e.message =
                            format!("{} ({n} of {} applied, the rest weren't)", e.message.trim_end(), oids.len());
                    }
                    return Err(e);
                }
            }
            Err(a) => tracing::warn!(target: "gitvolt_core::write", "aborting the cancelled {}: {a}", kind.git()),
        }
    }
    match res {
        Ok(_) => Ok(SequenceOutcome::Done { commits: applied(cx, &old).await, committed: true }),
        Err(e) => match crate::in_progress::read(cx.root).ok().flatten() {
            Some(InProgress::CherryPick { conflicted, head, .. } | InProgress::Revert { conflicted, head, .. }) => {
                cx.paused = Some(Pause {
                    kind: kind.paused(),
                    target: what.to_string(),
                    target_oid: None,
                    put_back: Vec::new(),
                    picked: oids.to_vec(),
                    irebase: None,
                });
                // A Cancel whose abort failed leaves it paused where git stopped.
                if cancelled(&e, cx) {
                    return Err(e);
                }
                // No conflicts, so the commit itself failed: its error goes with it.
                let error = Some(e.message.trim().to_string()).filter(|m| conflicted == 0 && !m.is_empty());
                Ok(SequenceOutcome::Stopped {
                    files: conflicted,
                    at: head,
                    applied: applied(cx, &old).await,
                    committed: true,
                    error,
                })
            }
            _ => {
                // Failed part-way with nothing in progress. The commits that went in
                // stay (the entry's Undo takes them back); the sequencer's leftover goes.
                // A Cancel can also land once git is past its last pick, its sequencer gone.
                let quit = !had_sequencer && quit_leftover_sequencer(cx, kind.git()).await;
                if quit || cancelled(&e, cx) {
                    let n = applied(cx, &old).await;
                    if cancelled(&e, cx) && n as usize == oids.len() {
                        return Ok(SequenceOutcome::Done { commits: n, committed: true });
                    }
                    if quit || n > 0 {
                        let mut e = e;
                        e.message =
                            format!("{} ({n} of {} applied, the rest weren't)", e.message.trim_end(), oids.len());
                        return Err(e);
                    }
                }
                Err(e)
            }
        },
    }
}

/// The commits HEAD gained since `old`. Counting never loses a pause or a
/// result; an unknown count reads 0.
async fn applied(cx: &WriteCx<'_>, old: &str) -> u32 {
    match crate::write::precheck::commits_not_in(&cx.api.cli, cx.root, "HEAD", old).await {
        Ok(n) => n,
        Err(e) => {
            tracing::warn!(target: "gitvolt_core::write", "counting the applied commits: {e}");
            0
        }
    }
}

/// `CherryPick` / `Revert`. The label names HEAD's branch as seen now, and settles
/// under the lock.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn sequence(
    api: &Api,
    repo: u32,
    worktree: &str,
    kind: SequenceKind,
    oids: Vec<String>,
    no_commit: bool,
    expect: Expect,
    confirm: Confirm,
) -> Result<WriteResult<SequenceOutcome>, GbError> {
    let root = std::path::PathBuf::from(worktree);
    let seen = blocking(move || Ok(gix::open(&root).ok().and_then(|r| head_branch(&r)))).await?;
    let w = what(&oids);
    let suffix = if no_commit { " without committing" } else { "" };
    let label = match kind {
        SequenceKind::CherryPick => BranchLabel::new(seen, move |b| format!("cherry-pick {w} onto {b}{suffix}")),
        SequenceKind::Revert => BranchLabel::new(seen, move |_| format!("revert {w}{suffix}")),
    };
    run_write(api, repo, worktree, expect, SequenceIntent { kind, oids, no_commit, confirm, label }).await
}

#[cfg(test)]
mod tests;

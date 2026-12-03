//! Autostash.
//!
//! Autostash is automatic, when an operation needs a clean tree, and only on overlap: untouched
//! files keep their mtimes, so editors and build watchers see nothing change. It's
//! `git stash push --include-untracked`, restored with `apply --index` so the staged/unstaged
//! split comes back, and never left on the stack without a banner: every stash GitVolt makes is
//! in the journal's own list (`Journal::kept`), written ahead of the push, until it's applied
//! cleanly or the user dismisses its banner.

use crate::api::Api;
use crate::error::{ErrorDetail, GbError, GbErrorKind, gix_err};
use crate::events::{AppEvent, ChangeKind, OpKind, StashStep};
use crate::git::GitInvocation;
use crate::journal::{JournalState, KeptReason, KeptStash, Snapshot, StashPhase, snapshot};
use crate::write::precheck;
use crate::write::refs::read_ref;
use crate::write::types::{Confirm, Expect};
use crate::write::{Plan, Pre, WriteCx, WriteIntent, run_write};
use gix::ObjectId;
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

/// The hard limit on one autostash step (push, apply, drop): generous, since a whole-worktree
/// `-u` stash can be slow, but a hung filter can't hold the queue forever.
pub(crate) const AUTOSTASH_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// When an autostash is taken, and which paths it covers.
#[derive(Debug, Clone)]
pub(crate) enum AutostashRule {
    /// Checkout, fast-forward, undo/redo Switch and Rewind: only when `dirty ∩ touched ≠ ∅`
    /// (git would refuse); otherwise git carries the changes.
    Overlap,
    /// Merge, rebase, pull: any tracked change, or `untracked ∩ touched`.
    #[allow(dead_code)] // its former user (cherry-pick, revert) moved to `Touching`
    AnyTracked,
    // --- a merge's prediction ---
    /// `AnyTracked` for a merge or rebase of `target` into HEAD: the worktree ends at their
    /// three-way merge, not at `target`, so `touched` and the prediction use that merge
    /// (`integrate::merge_result`). Diffing against `target` itself would flag every dirty file
    /// HEAD's side changed since the merge base.
    Merged,
    /// `Merged` for a rebase: git first checks out `target` itself, so an untracked file on a
    /// path HEAD→`target` changes is stashed too (a path the local commits deleted
    /// that the target still has), while the prediction stays on the merge.
    Rebased,
    /// A snapshot restore over P (undo/redo of a discard or reset, a recovery's Restore):
    /// `dirty ∩ P`, ignored paths of P included, and only those paths are stashed. The restore overwrites them, so the warning always asks first.
    Paths(Vec<String>),
    /// The base rule (Overlap, Merged or Rebased), where the move also sweeps a directory away:
    /// its index entries count as touched, and its ignored files go in
    /// the stash too (`--all`, naming every path the stash takes, so nothing else ignored comes
    /// along). Built by `precheck::MoveCheck::rule_over`.
    With(Box<AutostashRule>, Swept),
    /// `AnyTracked` where `touched` is given, not diffed against a target: the paths a
    /// cherry-pick's or revert's commits change. An untracked file there would stop git part-way
    /// ("would be overwritten"), so it's stashed too.
    Touching(Vec<String>),
}

/// What a move takes with a directory it replaces by a file (`precheck::MoveCheck`).
#[derive(Debug, Clone, Default)]
pub(crate) struct Swept {
    pub swept: Vec<String>,
    pub ignored: Vec<String>,
}

/// What an intent asks for (`Plan::autostash`).
#[derive(Debug, Clone)]
pub(crate) struct AutostashSpec {
    pub rule: AutostashRule,
    /// The commit (or tree) the worktree moves to (`touched` is HEAD's tree vs its tree).
    pub target: Option<ObjectId>,
    /// The message's `<op> [<target>]`: "checkout feature/x", "undo commit \"x\"".
    pub op: String,
    /// What the changes would conflict with, for the warning and the banner.
    pub target_name: Option<String>,
    /// The tree diff the intent's move check already made (HEAD → `target`, in this write, under
    /// its lock): `plan` reuses it instead of diffing again.
    pub moved: Option<precheck::Moved>,
}

#[derive(Debug, Clone)]
pub(crate) struct AutostashPlan {
    pub message: String,
    pub target: Option<String>,
    /// Paths whose restore is predicted to conflict: non-empty asks first.
    pub conflicts: Vec<String>,
    /// Stash only these (`Paths`); `None`: the whole worktree.
    pub pathspec: Option<Vec<String>>,
    /// Ignored files among them: `--all`, not `--include-untracked`.
    pub all: bool,
}

pub(crate) async fn plan(
    api: &Api,
    root: &Path,
    tmp: &Path,
    spec: &AutostashSpec,
) -> Result<Option<AutostashPlan>, GbError> {
    let dirty = precheck::dirty(&api.cli, root).await?;
    // What the move sweeps away with a directory (the caller's `precheck::MoveCheck`): index
    // entries there count as touched; ignored files there need the stash even on a clean tree.
    // `base` is the rule proper; `With` wraps it.
    let (base, swept, ignored) = match &spec.rule {
        AutostashRule::With(b, s) => ((**b).clone(), s.swept.clone(), s.ignored.clone()),
        r => (r.clone(), Vec::new(), Vec::new()),
    };
    // --- a clean worktree needs no stash, so no tree diff either ---
    if !matches!(base, AutostashRule::Paths(_))
        && dirty.tracked.is_empty()
        && dirty.untracked.is_empty()
        && ignored.is_empty()
    {
        return Ok(None);
    }
    // --- a merge's prediction runs against the merge (only now: the worktree is dirty) ---
    let target = match (&base, spec.target) {
        (AutostashRule::Merged | AutostashRule::Rebased, Some(t)) => {
            let head = gix::open(root).map_err(gix_err)?.head_id().ok().map(|h| h.detach());
            Some(match head {
                Some(h) => crate::write::integrate::merge_result(&api.cli, root, h, t).await.unwrap_or(t),
                None => t,
            })
        }
        (_, t) => t,
    };
    let mut touched: BTreeSet<String> = match (&base, target) {
        (AutostashRule::Paths(p), _) | (AutostashRule::Touching(p), _) => p.iter().cloned().collect(),
        (_, Some(target)) => {
            let repo = gix::open(root).map_err(gix_err)?;
            match repo.head_id() {
                Ok(head) => precheck::Moved::paths(spec.moved.as_ref(), &repo, head.detach(), target)?,
                Err(_) => BTreeSet::new(),
            }
        }
        (_, None) => BTreeSet::new(),
    };
    touched.extend(swept);
    // `Touching`: an untracked path where a pick puts a directory (`d` against `d/x`), or under
    // a path where it puts a file (`d/y` against `d`), stops git as surely as one at the path.
    if matches!(base, AutostashRule::Touching(_)) {
        let collide = |u: &str| {
            let u = u.trim_end_matches('/');
            touched.iter().any(|t| t.starts_with(&format!("{u}/")) || u.starts_with(&format!("{t}/")))
        };
        let more: Vec<String> =
            dirty.untracked.iter().filter(|u| !touched.contains(*u) && collide(u)).cloned().collect();
        touched.extend(more);
    }
    // --- a rebase checks out its target first ---
    let checkout_touched: BTreeSet<String> = match (&base, spec.target) {
        (AutostashRule::Rebased, Some(t)) => {
            let repo = gix::open(root).map_err(gix_err)?;
            match repo.head_id() {
                Ok(head) => precheck::Moved::paths(spec.moved.as_ref(), &repo, head.detach(), t)?,
                Err(_) => BTreeSet::new(),
            }
        }
        _ => BTreeSet::new(),
    };
    let mut overlap: Vec<String> =
        dirty.tracked.iter().chain(&dirty.untracked).filter(|p| touched.contains(*p)).cloned().collect();
    let mut all = false;
    if let AutostashRule::Paths(p) = &base {
        let ignored = precheck::ignored_among(&api.cli, root, p).await?;
        all = !ignored.is_empty();
        overlap.extend(ignored);
        overlap.sort();
        overlap.dedup();
    }
    // Ignored files the move sweeps away need the stash whatever else is dirty.
    let needed = match base {
        AutostashRule::Overlap | AutostashRule::Paths(_) | AutostashRule::With(..) => {
            !overlap.is_empty() || !ignored.is_empty()
        }
        AutostashRule::AnyTracked | AutostashRule::Merged | AutostashRule::Rebased | AutostashRule::Touching(_) => {
            !dirty.tracked.is_empty()
                || dirty.untracked.iter().any(|p| touched.contains(p) || checkout_touched.contains(p))
                || !ignored.is_empty()
        }
    };
    if !needed {
        return Ok(None);
    }
    let (conflicts, mut pathspec) = match (&base, target) {
        (AutostashRule::Paths(_), _) => (overlap.clone(), Some(overlap)),
        (_, Some(target)) => (precheck::predict_conflicts(&api.cli, root, tmp, target, &overlap).await?, None),
        (_, None) => (Vec::new(), None),
    };
    // C1: the stash's own `reset --hard` writes HEAD's file over a directory at a dirty tracked
    // path, deleting a repository in it: refused before anything runs.
    if let Some(p) = precheck::stash_push_in_the_way(&api.cli, root, &dirty.tracked, pathspec.as_deref()).await?.first()
    {
        return Err(precheck::repository_in_the_way(p, "stash"));
    }
    // Ignored files the move would delete go in the stash with `--all`, which must then
    // name its paths: every dirty one (what the whole-worktree stash took), plus them.
    if pathspec.is_none() && !ignored.is_empty() {
        let mut paths: Vec<String> = dirty.tracked.iter().chain(&dirty.untracked).cloned().collect();
        paths.extend(ignored);
        paths.sort();
        paths.dedup();
        pathspec = Some(paths);
        all = true;
    }
    Ok(Some(AutostashPlan {
        message: format!("autostash before {}", spec.op),
        target: spec.target_name.clone(),
        conflicts,
        pathspec,
        all,
    }))
}

/// `refs/stash` now: gix, else `git rev-parse`. An error means "unknown".
pub(crate) async fn stash_oid(api: &Api, root: &Path) -> Result<Option<String>, GbError> {
    let read = gix::open(root).map_err(gix_err).and_then(|r| read_ref(&r, "refs/stash"));
    match read {
        Ok(oid) => Ok(oid),
        Err(first) => {
            match api.cli.run(GitInvocation::new(root, ["rev-parse", "--verify", "-q", "refs/stash"])).await {
                Ok(out) => Ok(Some(String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())),
                // `-q`: a missing ref fails silently.
                Err(e) if e.stderr.as_deref().is_none_or(|s| s.trim().is_empty()) => Ok(None),
                Err(_) => Err(first),
            }
        }
    }
}

fn nul_list<'a>(paths: impl IntoIterator<Item = &'a String>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for p in paths {
        bytes.extend_from_slice(p.as_bytes());
        bytes.push(0);
    }
    bytes
}

/// The configured filters (`filter.<name>.*`), to name a likely culprit for a stopped push.
async fn filter_names(api: &Api, root: &Path) -> Vec<String> {
    let Ok(out) = api.cli.run(GitInvocation::new(root, ["config", "--name-only", "--get-regexp", r"^filter\."])).await
    else {
        return Vec::new();
    };
    let mut names: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.strip_prefix("filter.")?.rsplit_once('.').map(|(n, _)| n.to_string()))
        .collect();
    names.dedup();
    names
}

/// A stash step 5 made, until step 8 settles it.
#[derive(Debug, Clone)]
pub(crate) struct Stashed {
    /// Its `Journal::kept` id.
    pub id: u64,
    pub oid: String,
    pub message: String,
    pub label: String,
    pub target: Option<String>,
    /// Step 8 restores it (not after a stopped push).
    pub restore: bool,
}

fn update_kept(api: &Api, root: &Path, id: u64, f: impl FnOnce(&mut KeptStash)) {
    let res = api.journal(root).and_then(|s| {
        s.update(|j| {
            if let Some(k) = j.kept_mut(id) {
                f(k);
            }
        })
    });
    if let Err(e) = res {
        tracing::error!(target: "gitvolt_core::write", "kept stash {id} couldn't be updated: {e}");
    }
}

/// Step 5. The record is written ahead (`Pending`, no oid), then `git stash push
/// --include-untracked -m "autostash before <op>" [-- <paths>]` runs, and `refs/stash` is read
/// again whatever git said (it stores the stash before it cleans the worktree).
/// Returns the stash git stored, if any, and whether the op may run.
pub(crate) async fn save(
    cx: &mut WriteCx<'_>,
    plan: &AutostashPlan,
    label: &str,
) -> (Option<Stashed>, Result<(), GbError>) {
    if cx.op.cancel.is_cancelled() {
        return (None, Err(GbError::new(GbErrorKind::Cancelled, "Cancelled")));
    }
    let (api, root) = (cx.api, cx.root);
    let before = match stash_oid(api, root).await {
        Ok(b) => b,
        Err(e) => return (None, Err(e)),
    };
    let record = KeptStash {
        id: 0,
        oid: None,
        stash_before: before.clone(),
        message: plan.message.clone(),
        label: label.to_string(),
        target: plan.target.clone(),
        reason: KeptReason::Pending,
        created_ms: api.now(),
        owner: None,
    };
    let id = match api
        .owner()
        .and_then(|owner| api.journal(root)?.update(|j| j.keep(KeptStash { owner: Some(owner), ..record })))
    {
        Ok(id) => id,
        // Nothing is stashed without its record.
        Err(e) => return (None, Err(e)),
    };
    let mut args =
        vec!["stash", "push", if plan.all { "--all" } else { "--include-untracked" }, "-m", plan.message.as_str()];
    if plan.pathspec.is_some() {
        args.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
    }
    let mut inv = cx.git_stash(args);
    if let Some(paths) = &plan.pathspec {
        inv = inv.env("GIT_LITERAL_PATHSPECS", "1").stdin(nul_list(paths));
    }
    let (pushed, stopped) = cx.run_stash_step(StashStep::Saving, &plan.message, inv).await;
    cx.touch(ChangeKind::Stash);
    let after = match stash_oid(api, root).await {
        Ok(a) => a,
        Err(e) => {
            // Unknown whether git stored it: the op doesn't run, and the record waits for the
            // next start's recovery to find the stash by its message (or drop the record).
            update_kept(api, root, id, |k| {
                k.reason = KeptReason::Interrupted;
                k.owner = None;
            });
            return (
                None,
                Err(GbError::other(format!("Couldn't check the stash after saving your changes: {}", e.message))),
            );
        }
    };
    let Some(oid) = after.filter(|a| Some(a) != before.as_ref()) else {
        // git stored nothing (nothing to save, or it failed first): no record, no stash.
        if let Err(e) = api.journal(root).and_then(|s| s.update(|j| j.kept.retain(|k| k.id != id))) {
            tracing::warn!(target: "gitvolt_core::write", "an empty autostash record stays: {e}");
        }
        if stopped {
            let filters = filter_names(api, root).await;
            let hint = if filters.is_empty() {
                String::new()
            } else {
                format!(" A slow filter may be the cause: {}.", filters.join(", "))
            };
            return (
                None,
                Err(GbError::other(format!("Stopped saving your changes; nothing was stashed or changed.{hint}"))),
            );
        }
        return (None, pushed.map(drop));
    };
    update_kept(api, root, id, |k| k.oid = Some(oid.clone()));
    let st = Stashed {
        id,
        oid,
        message: plan.message.clone(),
        label: label.to_string(),
        target: plan.target.clone(),
        restore: !stopped,
    };
    if stopped {
        // The same filter would hang the restore: the stash stays, with its banner.
        update_kept(api, root, id, |k| {
            k.reason = KeptReason::Stopped { phase: StashPhase::Push };
            k.owner = None;
        });
        return (
            Some(st),
            Err(GbError::other(format!("Stopped saving your changes; they're in stash \"{}\"", plan.message))),
        );
    }
    (Some(st), pushed.map(drop))
}

/// `git stash drop -q stash@{n}`, `n` found by oid in `git stash list` (a read) under the lock,
/// and checked again just before the drop (the stack is shared). `true`: stopped.
pub(crate) async fn drop_by_oid(cx: &mut WriteCx<'_>, oid: &str, message: &str) -> Result<bool, GbError> {
    let list = cx.api.cli.run(GitInvocation::new(cx.root, ["stash", "list", "--format=%H"])).await?;
    let n = String::from_utf8_lossy(&list.stdout)
        .lines()
        .position(|l| l.trim() == oid)
        .ok_or_else(|| GbError::new(GbErrorKind::NotFound, "That stash is gone"))?;
    let at = format!("stash@{{{n}}}");
    let now = cx.api.cli.run(GitInvocation::new(cx.root, ["rev-parse", "--verify", "-q", at.as_str()])).await?;
    if String::from_utf8_lossy(&now.stdout).trim() != oid {
        return Err(GbError::stale("The stash list changed; nothing was dropped"));
    }
    let inv = cx.git_stash(["stash", "drop", "-q", at.as_str()]);
    let (res, stopped) = cx.run_stash_step(StashStep::Restoring, message, inv).await;
    cx.touch(ChangeKind::Stash);
    if stopped {
        return Ok(true);
    }
    res.map(|_| false)
}

/// What `git stash apply` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Applied {
    /// Applied cleanly, and dropped.
    Restored,
    /// Applied cleanly, but a Stop (or the limit) interrupted its drop: still listed.
    RestoredDropStopped,
    /// Nothing changed. `index`: git refused only the staged part ("Conflicts in index").
    Refused { index: bool, message: String },
    /// Applied, with `files` conflicted files (`binary`: some are binary).
    Conflicts { files: u32, binary: bool },
    /// The tracked changes applied, the untracked ones didn't come back.
    PartialRestore,
    /// A Stop (or the limit) interrupted the apply: partly restored.
    Stopped,
}

/// Whether the stash's changes to `paths` include a binary file (`--numstat` says `-`).
async fn binary_among(api: &Api, root: &Path, oid: &str, paths: &[String]) -> bool {
    if paths.is_empty() {
        return false;
    }
    let base = format!("{oid}^1");
    let args =
        ["diff", "--numstat", base.as_str(), oid, "--"].into_iter().map(String::from).chain(paths.iter().cloned());
    match api.cli.run(GitInvocation::new(root, args).env("GIT_LITERAL_PATHSPECS", "1")).await {
        Ok(out) => String::from_utf8_lossy(&out.stdout).lines().any(|l| l.starts_with("-\t-\t")),
        Err(_) => false,
    }
}

/// `git stash apply [--index] <oid>`. Clean: dropped. Content conflicts: the files land in
/// Conflicted, and the stash is kept. git refused: nothing changed, kept.
pub(crate) async fn restore(
    cx: &mut WriteCx<'_>,
    oid: &str,
    message: &str,
    with_index: bool,
) -> Result<Applied, GbError> {
    let mut args = vec!["stash", "apply"];
    if with_index {
        args.push("--index");
    }
    args.push(oid);
    // git prints a merge's CONFLICT lines on stdout, which a failure doesn't keep: conflicts are
    // the unmerged paths the apply added. Read from the index (as `git status` reads them), so
    // the restore runs no status of its own: the write's own read of the lists follows.
    let unmerged_before = precheck::unmerged(cx.root)?.len() as u32;
    let inv = cx.git_stash(args);
    let (res, stopped) = cx.run_stash_step(StashStep::Restoring, message, inv).await;
    for k in [ChangeKind::Worktree, ChangeKind::Index] {
        cx.touch(k);
    }
    if stopped {
        return Ok(Applied::Stopped);
    }
    let e = match res {
        Ok(_) => {
            return Ok(match drop_by_oid(cx, oid, message).await {
                Ok(false) => Applied::Restored,
                Ok(true) => Applied::RestoredDropStopped,
                // Applied: a stash that won't drop is only a leftover entry, not lost changes.
                Err(e) => {
                    tracing::warn!(target: "gitvolt_core::write", "applied the autostash {oid}, but it's still in the stash list: {e}");
                    Applied::Restored
                }
            });
        }
        Err(e) => e,
    };
    let stderr = e.stderr.clone().unwrap_or_default();
    // git restores untracked files after the tracked merge: their failure is a partial apply,
    // where the stash holds the only copy of them.
    if stderr.contains("could not restore untracked files") || stderr.contains("already exists, no checkout") {
        return Ok(Applied::PartialRestore);
    }
    let after = precheck::unmerged(cx.root).ok();
    let files = after.as_ref().map_or(unmerged_before, |u| u.len() as u32);
    if files > unmerged_before || stderr.contains("CONFLICT (") {
        let unmerged = after.unwrap_or_default();
        return Ok(Applied::Conflicts { files, binary: binary_among(cx.api, cx.root, oid, &unmerged).await });
    }
    Ok(Applied::Refused {
        index: stderr.contains("Conflicts in index") || stderr.contains("without --index"),
        message: e.message,
    })
}

/// The kept reason after an apply; `None`: restored, the record goes.
fn kept_reason(applied: &Applied) -> Option<KeptReason> {
    match applied {
        Applied::Restored | Applied::RestoredDropStopped => None,
        Applied::Refused { .. } => Some(KeptReason::Refused),
        Applied::Conflicts { files, binary } => Some(KeptReason::Conflicts { files: *files, binary: *binary }),
        Applied::PartialRestore => Some(KeptReason::PartialRestore),
        Applied::Stopped => Some(KeptReason::Stopped { phase: StashPhase::Apply }),
    }
}

/// A Stop fails the write (the queue behind it stops), even after the restore.
pub(crate) fn stop_error(applied: &Applied, message: &str) -> Option<GbError> {
    match applied {
        Applied::Stopped => Some(GbError::other(format!(
            "Stopped restoring your changes; the stash \"{message}\" still has everything"
        ))),
        Applied::RestoredDropStopped => Some(GbError::other(format!(
            "Stopped after restoring your changes; the stash \"{message}\" is still listed"
        ))),
        _ => None,
    }
}

/// Step 8: restored, it leaves the list; otherwise its banner shows, with what happened.
pub(crate) fn settle(api: &Api, root: &Path, st: &Stashed, applied: &Applied) {
    let reason = kept_reason(applied);
    let res = api.journal(root).and_then(|store| {
        store.update(|j| match reason {
            None => j.kept.retain(|k| k.id != st.id),
            Some(reason) => match j.kept_mut(st.id) {
                Some(k) => {
                    k.reason = reason;
                    k.owner = None;
                }
                // Dismissed while the write ran: a stash still kept gets its banner back.
                None => drop(j.keep(KeptStash {
                    id: 0,
                    oid: Some(st.oid.clone()),
                    stash_before: None,
                    message: st.message.clone(),
                    label: st.label.clone(),
                    target: st.target.clone(),
                    reason,
                    created_ms: api.now(),
                    owner: None,
                })),
            },
        })
    });
    if let Err(e) = res {
        tracing::error!(target: "gitvolt_core::write", "the kept stash {} ({}) couldn't be recorded: {e}", st.oid, st.message);
    }
}

// --- the pause ---
/// Step 8 for a paused op: its autostash waits for the completion or the abort.
pub(crate) fn keep_paused(api: &Api, root: &Path, st: &Stashed) {
    update_kept(api, root, st.id, |k| {
        k.reason = KeptReason::Paused;
        k.owner = None;
    });
}

/// The paused op ended: restores its autostash `k`, which the settle claimed (`Pending`, owned
/// by this instance, so another instance can't apply it too and a crash before the restore
/// raises its banner). `settle` then drops it (clean) or keeps it with its banner. Returns the
/// error a Stop makes, if any.
pub(crate) async fn restore_paused(cx: &mut WriteCx<'_>, k: KeptStash) -> Option<GbError> {
    let Some(oid) = k.oid else {
        update_kept(cx.api, cx.root, k.id, |k| {
            k.reason = KeptReason::Interrupted;
            k.owner = None;
        });
        return None;
    };
    let st = Stashed { id: k.id, oid, message: k.message, label: k.label, target: k.target, restore: true };
    let applied = match restore(cx, &st.oid, &st.message, true).await {
        Ok(a) => a,
        Err(e) => Applied::Refused { index: false, message: e.message },
    };
    settle(cx.api, cx.root, &st, &applied);
    stop_error(&applied, &st.message)
}

/// A kept record a banner may act on: not one whose write is still running, nor a
/// paused merge or rebase's (it waits for the op to end).
fn actionable(k: &KeptStash) -> Result<String, GbError> {
    match (&k.oid, k.reason) {
        (_, KeptReason::Paused) => {
            Err(GbError::new(GbErrorKind::InvalidInput, "That stash waits for the merge or rebase to finish"))
        }
        (_, KeptReason::Pending | KeptReason::AbortRunning) | (None, _) => {
            Err(GbError::new(GbErrorKind::InvalidInput, "That stash's operation is still running"))
        }
        (Some(oid), _) => Ok(oid.clone()),
    }
}

/// A banner's Apply (a kept stash), or a recovery banner's Restore (its `before` snapshot).
pub(crate) struct ApplyKept {
    pub entry: u64,
    pub label: String,
    pub without_index: bool,
    /// The clean-restore warning was confirmed (a Restore over paths changed since).
    pub confirm_autostash: bool,
    /// A recovery entry's snapshot: Restore, not Apply.
    pub recovery: Option<Snapshot>,
}

impl WriteIntent for ApplyKept {
    type Outcome = ();
    fn kind(&self) -> OpKind {
        OpKind::Stash
    }
    fn label(&self) -> String {
        format!("restore changes from {}", self.label)
    }
    fn undo(&self) -> Option<crate::journal::UndoKind> {
        None
    }
    fn confirm(&self) -> Confirm {
        Confirm { autostash: self.confirm_autostash }
    }

    /// A Restore overwrites P: what changed there since (edits after the restart) is
    /// autostashed first, with the warning.
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        let Some(snap) = &self.recovery else {
            // A kept stash's Apply: a file of the stash written over a repository (C2).
            if let Some(oid) = pre.api.journal(pre.root)?.load()?.kept_mut(self.entry).and_then(|k| k.oid.clone()) {
                crate::write::stash::refuse_stash_apply_in_the_way(pre, &oid, "apply").await?;
            }
            return Ok(Plan::default());
        };
        let mut changed = precheck::changed_since(&pre.api.cli, pre.root, snap).await?;
        // A directory now standing where a file of the snapshot goes back: a repository in it
        // refuses, its untracked files are autostashed too.
        let dirs = snapshot::dirs_in_the_way(&pre.api.cli, pre.root, snap).await?;
        if let Some(p) = dirs.repos.first() {
            return Err(precheck::repository_in_the_way(p, "restore"));
        }
        changed.extend(dirs.untracked);
        let spec = (!changed.is_empty()).then(|| AutostashSpec {
            rule: AutostashRule::Paths(changed),
            target: None,
            op: self.label(),
            target_name: Some(self.label.clone()),
            moved: None,
        });
        Ok(Plan { autostash: spec, ..Plan::default() })
    }

    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        let store = cx.api.journal(cx.root)?;
        let id = self.entry;
        cx.journal_changed = true;
        if let Some(snap) = &self.recovery {
            snapshot::restore(&cx.snapshots(), snap).await?;
            cx.touch(ChangeKind::Worktree);
            cx.touch(ChangeKind::Index);
            store.update(|j| j.recovery.retain(|e| e.id != id))?;
            return Ok(());
        }
        let kept =
            store.load()?.kept_mut(id).cloned().ok_or_else(|| GbError::stale("That notice is gone; refreshed"))?;
        let oid = actionable(&kept)?;
        let applied = restore(cx, &oid, &kept.message, !self.without_index).await?;
        if let Applied::Refused { index: true, .. } = applied
            && !self.without_index
        {
            return Err(GbError::new(GbErrorKind::Conflict, "git couldn't restore what was staged")
                .with_detail(ErrorDetail::ApplyWithoutIndex));
        }
        let reason = kept_reason(&applied);
        store.update(|j| match reason {
            None => j.kept.retain(|k| k.id != id),
            Some(r) => {
                if let Some(k) = j.kept_mut(id) {
                    k.reason = r;
                }
            }
        })?;
        if let Some(e) = stop_error(&applied, &kept.message) {
            return Err(e);
        }
        match applied {
            Applied::Refused { message, .. } => Err(GbError::new(GbErrorKind::DirtyWorktree, message)),
            _ => Ok(()),
        }
    }
}

/// A conflicts banner's Drop stash.
struct DropKept {
    entry: u64,
}

impl WriteIntent for DropKept {
    type Outcome = ();
    fn kind(&self) -> OpKind {
        OpKind::Stash
    }
    fn label(&self) -> String {
        "drop the kept stash".into()
    }
    fn undo(&self) -> Option<crate::journal::UndoKind> {
        None
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        let store = cx.api.journal(cx.root)?;
        let kept = store
            .load()?
            .kept_mut(self.entry)
            .cloned()
            .ok_or_else(|| GbError::stale("That notice is gone; refreshed"))?;
        let oid = actionable(&kept)?;
        // Only after content conflicts are its changes in the worktree: a refused, partial,
        // stopped or interrupted stash holds the only copy of some.
        if !kept.reason.droppable() {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                "Apply the stash first: it holds the only copy of some of those changes",
            ));
        }
        if drop_by_oid(cx, &oid, &kept.message).await? {
            return Err(GbError::other(format!(
                "Stopped dropping the stash \"{}\"; it may still be listed",
                kept.message
            )));
        }
        let id = self.entry;
        store.update(|j| j.kept.retain(|k| k.id != id))?;
        cx.journal_changed = true;
        Ok(())
    }
}

/// `ApplyKeptStash`: a kept stash's Apply, or a recovery entry's Restore.
pub(crate) async fn apply_kept(
    api: &Api,
    repo: u32,
    worktree: &str,
    entry: u64,
    without_index: bool,
    confirm_autostash: bool,
) -> Result<crate::write::types::WriteResult<()>, GbError> {
    let h = api.handle(repo)?;
    let root = api.worktree_dir(&h, worktree).await?;
    let mut j = api.journal(&root)?.load()?;
    let (label, recovery) = match j.kept_mut(entry) {
        Some(k) => {
            actionable(k)?;
            (k.label.clone(), None)
        }
        None => {
            let e = j
                .recovery
                .iter()
                .find(|e| e.id == entry)
                .ok_or_else(|| GbError::stale("That notice is gone; refreshed"))?;
            let snap = e
                .before
                .clone()
                .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "Nothing to restore for that notice"))?;
            (e.label.clone(), Some(snap))
        }
    };
    run_write(
        api,
        repo,
        worktree,
        Expect::default(),
        ApplyKept { entry, label, without_index, confirm_autostash, recovery },
    )
    .await
}

/// `DismissBanner`: × keeps the stash (an explicit choice); Drop stash drops it.
pub(crate) async fn dismiss(
    api: &Api,
    repo: u32,
    worktree: &str,
    entry: u64,
    drop_stash: bool,
) -> Result<JournalState, GbError> {
    if drop_stash {
        return Ok(run_write(api, repo, worktree, Expect::default(), DropKept { entry }).await?.journal);
    }
    let h = api.handle(repo)?;
    let root = api.worktree_dir(&h, worktree).await?;
    let store = api.journal(&root)?;
    if let Some(k) = store.load()?.kept_mut(entry) {
        actionable(k)?;
    }
    store.update(|j| {
        j.kept.retain(|k| k.id != entry);
        j.recovery.retain(|e| e.id != entry);
    })?;
    let state = api.journal_state(&root)?;
    for id in api.repo_writes(&h).ids() {
        api.bus.emit(AppEvent::JournalChanged { repo: id, worktree: root.display().to_string(), state: state.clone() });
    }
    Ok(state)
}

#[cfg(test)]
mod tests;

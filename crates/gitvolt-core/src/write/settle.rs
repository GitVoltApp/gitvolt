//! The pause: a merge or rebase stopped on conflicts keeps its autostash and its entry until
//! Commit, Continue or Abort; the next write settles it (`SettleIntent`), by what the repository
//! shows now.

use super::cx::WriteCx;
use super::pipeline::observe;
use super::{WriteIntent, in_progress_name, rewrites};
use crate::api::blocking;
use crate::error::{GbError, gix_err};
use crate::events::OpKind;
use crate::journal::{KeptReason, PausedKind, PausedOp, RefMove, UndoKind};
use std::collections::{BTreeMap, BTreeSet};

/// A merge or rebase stopped on conflicts, set by the intent's `run`: steps 8 and 9
/// leave its autostash and its entry waiting for Commit, Continue or Abort.
#[derive(Debug, Clone)]
pub(crate) struct Pause {
    pub kind: PausedKind,
    /// What it integrates, as the user named it.
    pub target: String,
    // --- the target's oid ---
    /// What the target was when it stopped (a rebase's `onto`, a merge's `MERGE_HEAD`): settle
    /// judges completion against it.
    pub target_oid: Option<String>,
    /// `PausedOp::put_back`.
    pub put_back: Vec<(String, String)>,
    /// `PausedOp::picked`.
    pub picked: Vec<String>,
    /// An interactive rebase's session, for `PausedOp::irebase`.
    pub irebase: Option<crate::journal::IrebaseState>,
}

/// `SettlePaused`: runs nothing itself. A paused op that ended outside GitVolt
/// settles in the step that follows preflight (2b), since this write finds nothing in progress;
/// one still in progress is left waiting.
pub(crate) struct SettleIntent;

impl WriteIntent for SettleIntent {
    fn only_settles(&self) -> bool {
        true
    }
    type Outcome = ();
    fn kind(&self) -> OpKind {
        OpKind::Resolve
    }
    fn label(&self) -> String {
        "finish a merge or rebase".into()
    }
    fn undo(&self) -> Option<UndoKind> {
        None
    }
    fn allowed_in_progress(&self) -> bool {
        true
    }
    async fn run(&self, _cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        Ok(())
    }
}

/// The write that may complete the paused op: its journal entry and the refs it moved itself.
pub(super) struct Completing<'m> {
    pub(super) entry: Option<u64>,
    pub(super) moves: &'m [RefMove],
}

/// Settles the worktree's paused merge, rebase, cherry-pick or revert if it's no longer in
/// progress, at one of two points:
/// - right after preflight, when this write found no operation in progress (it ended outside
///   GitVolt): the pause settles against that state, before this write changes anything;
/// - step 7b, after verify, when this write started mid-operation (`completing`): the Commit or
///   Continue that ends it. Its own entry is absorbed into the pause only if it
///   made the completing commit itself and holds no snapshot.
///
/// It's completed only when HEAD, on its branch, is a merge commit whose first parent is the
/// old tip (a rebase: the branch moved onto its target; a cherry-pick or revert: the branch
/// gained only the pick's own commits, see `completed`); anything else is an abort outside
/// GitVolt, and the entry goes. Its autostash is restored either way.
/// A pick that failed part-way outside GitVolt leaves `.git/sequencer/`
/// with nothing in progress; settling drops it (`--quit`, the commits stay).
pub(super) async fn settle_paused(cx: &mut WriteCx<'_>, completing: Option<Completing<'_>>) -> Settled {
    match settle_paused_inner(cx, completing).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(target: "gitvolt_core::write", "settling a paused operation: {e}");
            Settled::default()
        }
    }
}

/// What a settle did.
#[derive(Default)]
pub(super) struct Settled {
    /// The error a Stop during the autostash's restore makes: it fails the write, as at step 8.
    pub(super) stop: Option<GbError>,
    /// The paused op's label, when its autostash was restored (the worktree changed).
    pub(super) restored: Option<String>,
}

async fn settle_paused_inner(cx: &mut WriteCx<'_>, completing: Option<Completing<'_>>) -> Result<Settled, GbError> {
    let store = cx.api.journal(cx.root)?;
    let Some(entry) = store.load()?.paused().cloned() else { return Ok(Settled::default()) };
    let Some(op) = entry.paused.clone() else { return Ok(Settled::default()) };
    let root = cx.root.to_path_buf();
    let still =
        blocking(move || Ok::<_, GbError>(gix::open(&root).map_err(gix_err)?.state().and_then(in_progress_name)))
            .await?;
    if still.is_some() {
        return Ok(Settled::default());
    }
    // --- a pick's sequencer leftover ---
    let quit = match op.kind {
        PausedKind::CherryPick => Some("cherry-pick"),
        PausedKind::Revert => Some("revert"),
        _ => None,
    };
    // One whose todo still lists commits is the user's to go on with.
    if let Some(what) = quit
        && !crate::write::sequence::sequencer_has_todo(cx.root).await
    {
        crate::write::sequence::quit_leftover_sequencer(cx, what).await;
    }
    let (head_after, now) = observe(cx.root, op.refs_before.keys().cloned().collect()).await?;
    let completed = completed(cx, &entry, &op, &now, completing.is_some()).await;
    let (head_after, moves) = if completed {
        let moves: Vec<RefMove> = now
            .iter()
            .filter_map(|(name, new)| {
                let old = op.refs_before.get(name)?.clone();
                (old != *new).then(|| RefMove { name: name.clone(), old, new: new.clone() })
            })
            .collect();
        // A ref besides the branch counts only if the op moved it into the
        // new history (a stacked branch `--update-refs` moved). One that moved elsewhere during
        // the pause (a commit in another worktree) is someone else's, never this entry's.
        let branch_name = entry.head_before.branch.as_ref().map(|b| format!("refs/heads/{b}"));
        let tip = branch_name.as_ref().and_then(|b| now.get(b).cloned().flatten());
        let root = cx.root.to_path_buf();
        let moves = blocking(move || {
            let repo = gix::open(&root).map_err(gix_err)?;
            let tip = tip.and_then(|t| gix::ObjectId::from_hex(t.as_bytes()).ok());
            Ok(moves
                .into_iter()
                .filter(|m| {
                    Some(&m.name) == branch_name.as_ref()
                        || m.new
                            .as_deref()
                            .and_then(|n| gix::ObjectId::from_hex(n.as_bytes()).ok())
                            .zip(tip)
                            .is_some_and(|(n, t)| is_ancestor(&repo, n, t))
                })
                .collect::<Vec<_>>())
        })
        .await?;
        (head_after, moves)
    } else {
        (entry.head_before.clone(), Vec::new())
    };
    // The moves an interactive rebase's Continue recorded as it made them
    // (its chip deletes, the chips git's `update-ref` lines moved) are this entry's in either
    // verdict: a completion that left the branch where it was still deleted or moved them, and
    // the Undo must put them back.
    let mut moves = moves;
    for m in op.irebase.iter().flat_map(|s| s.moved.iter()) {
        if !moves.iter().any(|x| x.name == m.name) {
            moves.push(m.clone());
        }
    }
    let branch = entry.head_before.branch.as_ref().map(|b| format!("refs/heads/{b}"));
    let absorb = completing.filter(|_| completed && cx.snapshot.is_none() && cx.after.is_none()).and_then(|c| {
        let made_it = c.moves.iter().any(|m| Some(&m.name) == branch.as_ref() && m.new == head_after.oid);
        c.entry.filter(|_| made_it)
    });
    // A rebase that completed is a rewrite, whichever write ended it.
    if completed && op.kind == PausedKind::Rebase {
        rewrites::record(cx.api, &cx.h.common_dir, cx.root, Some(rewrites::RewriteKind::Rebase), &moves).await;
    }
    let owner = cx.api.owner()?;
    let (found, claimed) = store.update(|j| {
        // Only the entry this load saw, still paused (another instance may have
        // settled it meanwhile), and only a stash that still waits on it.
        if j.paused().map(|e| e.id) != Some(entry.id) {
            return (false, None);
        }
        if let Some(id) = absorb
            && j.entry_mut(id).is_some_and(|e| e.before.is_none() && e.after.is_none())
        {
            j.drop_entry(id);
        }
        j.settle(entry.id, head_after, moves);
        let claimed = op.autostash.and_then(|id| j.kept_mut(id)).filter(|k| k.reason == KeptReason::Paused).map(|k| {
            k.reason = KeptReason::Pending;
            k.owner = Some(owner);
            k.clone()
        });
        (true, claimed)
    })?;
    cx.journal_changed |= found;
    // The rebase is over (completed or aborted): its session goes.
    if found && let Some(s) = &op.irebase {
        crate::write::irebase::run::remove_session(std::path::Path::new(&s.dir));
    }
    let Some(k) = claimed else { return Ok(Settled::default()) };
    let stop = crate::journal::autostash::restore_paused(cx, k).await;
    Ok(Settled { stop, restored: Some(entry.label) })
}

/// Whether the paused op completed (rather than being aborted, perhaps followed by
/// other work, outside GitVolt). Judged on the branch's ref as it is now
/// (a completion followed by an outside checkout still counts), against the target's oid
/// recorded at pause time (a target that moved during the pause doesn't turn a completion into
/// an abort):
/// - a merge: the branch's tip is a merge commit whose parents are the old tip and the target;
/// - a rebase: the branch was rewritten onto the target. The target is an ancestor of the new
///   tip, and the old tip isn't (a merge or fast-forward of the target keeps it). Ended outside
///   GitVolt (`inside` false), a tip equal to the target is an abort and a reset; a Skip of every
///   commit in GitVolt leaves it there too, and that's a completion.
///   And every commit the new tip has beyond the target is a rewrite of one of
///   the old tip's. A rebase keeps each commit's author (email and time), even through a
///   conflict resolution, a message cleanup or a `prepare-commit-msg` hook; an abort, a reset and
///   new work makes commits of its own, so it counts as an abort. (A commit re-authored during
///   the pause also does: the entry goes and nothing is undone, never the reverse.)
async fn completed(
    cx: &WriteCx<'_>,
    entry: &crate::journal::JournalEntry,
    op: &PausedOp,
    now: &BTreeMap<String, Option<String>>,
    inside: bool,
) -> bool {
    let Some(branch) = entry.head_before.branch.clone() else { return false };
    let name = format!("refs/heads/{branch}");
    let (Some(Some(old)), Some(Some(new))) = (op.refs_before.get(&name).cloned(), now.get(&name).cloned()) else {
        return false;
    };
    if old == new {
        return false;
    }
    let root = cx.root.to_path_buf();
    let (kind, target, target_oid, picked) = (op.kind, op.target.clone(), op.target_oid.clone(), op.picked.clone());
    // Commits made at an interactive rebase's Edit stop (its pieces: Continue's commit there).
    let made = op.irebase.as_ref().map(|s| s.made.clone()).unwrap_or_default();
    blocking(move || {
        let repo = gix::open(&root).map_err(gix_err)?;
        let oid = |hex: &str| gix::ObjectId::from_hex(hex.as_bytes()).map_err(gix_err);
        let (old, new) = (oid(&old)?, oid(&new)?);
        let target_oid = target_oid.as_deref().map(oid).transpose()?;
        Ok(match kind {
            PausedKind::Merge => {
                let parents: Vec<gix::ObjectId> =
                    repo.find_commit(new).map_err(gix_err)?.parent_ids().map(|p| p.detach()).collect();
                // An entry without a target oid: any merge commit on the old tip.
                parents.len() >= 2 && parents[0] == old && target_oid.is_none_or(|t| parents[1..].contains(&t))
            }
            PausedKind::Rebase => {
                // Without one: the target ref as it is now.
                let Some(target) =
                    target_oid.or_else(|| repo.rev_parse_single(target.as_str()).ok().map(|t| t.detach()))
                else {
                    return Ok(false);
                };
                if !((inside || new != target) && is_ancestor(&repo, target, new) && !is_ancestor(&repo, old, new)) {
                    return Ok(false);
                }
                let mut theirs = authored(&repo, old, target)?;
                theirs.extend(authored_commits(&repo, &made)?);
                authored(&repo, new, target)?.is_subset(&theirs)
            }
            // --- picks ---
            // A cherry-pick or revert only adds commits on top of the old tip: completed once the
            // branch moved forward from it. An abort put it back (`old == new`, refused above).
            // And only with commits of the pick's own. An abort in a terminal and new
            // work there moves the branch forward too: that's an abort, and its Undo (a Rewind)
            // would delete that work.
            PausedKind::CherryPick => {
                is_ancestor(&repo, old, new) && authored(&repo, new, old)?.is_subset(&authored_commits(&repo, &picked)?)
            }
            // GitVolt's own Continue commits the panel's message, which the user
            // may have rewritten (the "This reverts commit" line gone): ended by it (`inside`),
            // no more new commits than the revert's own counts. Ended outside, each must say so.
            PausedKind::Revert => {
                is_ancestor(&repo, old, new)
                    && if inside {
                        at_most(&repo, new, old, picked.len())?
                    } else {
                        reverts_only(&repo, new, old, &picked)?
                    }
            }
        })
    })
    .await
    .unwrap_or(false)
}

/// Per commit: the author's email and time. Not the message: a conflicted Continue commits with
/// `--cleanup=strip` (a `#` line goes) and `prepare-commit-msg` may edit it.
type Authored = BTreeSet<(Vec<u8>, String)>;

/// The commits `tip` has beyond `base`, as what a rebase keeps of each.
fn authored(repo: &gix::Repository, tip: gix::ObjectId, base: gix::ObjectId) -> Result<Authored, GbError> {
    let mut out = BTreeSet::new();
    for info in repo.rev_walk([tip]).with_hidden([base]).all().map_err(gix_err)? {
        let c = repo.find_commit(info.map_err(gix_err)?.id).map_err(gix_err)?;
        let a = c.author().map_err(gix_err)?;
        out.insert((a.email.to_vec(), a.time.to_string()));
    }
    Ok(out)
}

// --- a pick's completion ---
/// `authored` of the commits themselves: what git keeps of each when it cherry-picks it.
fn authored_commits(repo: &gix::Repository, oids: &[String]) -> Result<Authored, GbError> {
    let mut out = BTreeSet::new();
    for hex in oids {
        let c = repo.find_commit(gix::ObjectId::from_hex(hex.as_bytes()).map_err(gix_err)?).map_err(gix_err)?;
        let a = c.author().map_err(gix_err)?;
        out.insert((a.email.to_vec(), a.time.to_string()));
    }
    Ok(out)
}

/// The commits `tip` has beyond `base` are reverts of `oids`: no more of them than `oids`, and
/// each says "This reverts commit <one of them>" (git's message, kept through `--no-edit`). The
/// oid may be abbreviated, 7 hex digits or more (`revert.reference`'s style).
pub(crate) fn reverts_only(
    repo: &gix::Repository,
    tip: gix::ObjectId,
    base: gix::ObjectId,
    oids: &[String],
) -> Result<bool, GbError> {
    let mut count = 0;
    for info in repo.rev_walk([tip]).with_hidden([base]).all().map_err(gix_err)? {
        count += 1;
        if count > oids.len() {
            return Ok(false);
        }
        let c = repo.find_commit(info.map_err(gix_err)?.id).map_err(gix_err)?;
        let message = c.message_raw().map_err(gix_err)?.to_string();
        if !reverts_one_of(&message, oids) {
            return Ok(false);
        }
    }
    Ok(true)
}
/// `tip` has no more than `n` commits beyond `base`.
fn at_most(repo: &gix::Repository, tip: gix::ObjectId, base: gix::ObjectId, n: usize) -> Result<bool, GbError> {
    let mut count = 0;
    for info in repo.rev_walk([tip]).with_hidden([base]).all().map_err(gix_err)? {
        info.map_err(gix_err)?;
        count += 1;
        if count > n {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `message` has a "This reverts commit <hex>" line whose hex, 7 digits or more, starts one of
/// `oids`.
fn reverts_one_of(message: &str, oids: &[String]) -> bool {
    message.match_indices("This reverts commit ").any(|(i, m)| {
        let hex = message[i + m.len()..]
            .chars()
            .take_while(|c| c.is_ascii_hexdigit())
            .collect::<String>()
            .to_ascii_lowercase();
        hex.len() >= 7 && oids.iter().any(|o| o.to_ascii_lowercase().starts_with(&hex))
    })
}

/// `a` is `b` or one of its ancestors (gix: no git process, nothing in the command log).
pub(crate) fn is_ancestor(repo: &gix::Repository, a: gix::ObjectId, b: gix::ObjectId) -> bool {
    a == b || repo.merge_base(a, b).ok().flatten().is_some_and(|m| m.detach() == a)
}

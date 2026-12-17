//! Reset: `git reset --soft|--mixed|--hard <oid>` after the preflight check; git
//! moves the branch (or a detached HEAD). Mixed and hard snapshot every changed tracked path
//! first; hard also snapshots every untracked or ignored file git would delete in the way of
//! the target's files (other untracked files are left alone by git and the snapshot). Hard asks
//! first when there's anything to discard, and refuses when a repository (a submodule, an
//! embedded clone) is in the way: no snapshot can carry one. Undo:
//! - soft: the branch (or HEAD) back;
//! - mixed: the two-way `git read-tree -m -i <now> <old>`, the index part of `before`, then
//!   back (P's entries staged since the reset are autostashed first, which asks);
//! - hard: Rewind (`read-tree -m -u <new> <old>`, then the CAS), then Restore `before`.
//!
//! Redo re-runs the reset behind the same check, snapshotting again.

use crate::api::blocking;
use crate::error::{ErrorDetail, GbError, GbErrorKind, gix_err};
use crate::events::{ChangeKind, OpKind};
use crate::journal::{JournalEntry, RefMove, UndoKind, snapshot};
use crate::write::{Plan, Pre, WriteCx, WriteIntent, precheck, refs};
use gix::bstr::ByteSlice;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ResetMode {
    Soft,
    Mixed,
    Hard,
}

impl ResetMode {
    fn flag(self) -> &'static str {
        match self {
            ResetMode::Soft => "--soft",
            ResetMode::Mixed => "--mixed",
            ResetMode::Hard => "--hard",
        }
    }

    fn word(self) -> &'static str {
        &self.flag()[2..]
    }

    pub(crate) fn undo_kind(self) -> UndoKind {
        match self {
            ResetMode::Soft => UndoKind::ResetSoft,
            ResetMode::Mixed => UndoKind::ResetMixed,
            ResetMode::Hard => UndoKind::ResetHard,
        }
    }

    fn of(kind: UndoKind) -> Option<Self> {
        match kind {
            UndoKind::ResetSoft => Some(ResetMode::Soft),
            UndoKind::ResetMixed => Some(ResetMode::Mixed),
            UndoKind::ResetHard => Some(ResetMode::Hard),
            _ => None,
        }
    }
}

pub(crate) struct Reset {
    pub to: String,
    pub mode: ResetMode,
    pub discard: bool,
    /// `X`: the worktree's branch, or `HEAD` when detached (read by the request before the run).
    pub x: String,
}

fn short(oid: &str) -> &str {
    &oid[..oid.len().min(7)]
}

/// What a mixed or hard reset snapshots: the changed tracked paths (staged or not) and, for
/// hard, the files outside the index that it deletes ([`overwritten`]).
async fn at_risk(
    api: &crate::api::Api,
    root: &Path,
    mode: ResetMode,
    to: &str,
) -> Result<(Vec<String>, Vec<String>), GbError> {
    let tracked = precheck::dirty(&api.cli, root).await?.tracked;
    let overwritten =
        if mode == ResetMode::Hard { overwritten(&api.cli, root, to, &tracked).await? } else { Vec::new() };
    Ok((tracked.into_iter().collect(), overwritten))
}

/// The files outside the index (untracked or ignored) that `git reset --hard <to>` deletes:
/// git writes every target file that differs from HEAD or from the worktree, and replaces
/// whatever is in its way without asking:
/// - a file at the path itself;
/// - a directory at the path: every file under it that isn't in the index;
/// - a file at one of its leading directories (the target has `e/f`, the disk a file `e`).
///
/// A path already in `tracked` isn't one of them: the tracked snapshot carries it,
/// a staged deletion included.
///
/// A repository in the way (a submodule, an embedded clone) is refused: git deletes it whole
/// and no snapshot can carry it ([`precheck::repos_at`]). The reset works from the
/// index, so the check runs over the candidates, `tree_diff(HEAD, to) ∪ tracked`, not the tree
/// diff alone: a staged gitlink at a path where HEAD and the target hold the same blob is in
/// its way too.
async fn overwritten(
    cli: &crate::git::GitCli,
    root: &Path,
    to: &str,
    tracked: &BTreeSet<String>,
) -> Result<Vec<String>, GbError> {
    let (root_buf, to, written) = (root.to_path_buf(), to.to_string(), tracked.clone());
    let (mut files, dirs) = blocking(move || {
        let root = root_buf;
        let repo = gix::open(&root).map_err(gix_err)?;
        let Ok(head) = repo.head_id() else { return Ok((BTreeSet::new(), Vec::new())) };
        let to = gix::ObjectId::from_hex(to.as_bytes()).map_err(gix_err)?;
        let target = repo.find_commit(to).map_err(gix_err)?.tree().map_err(gix_err)?;
        let index = repo.index_or_empty().map_err(gix_err)?;
        let indexed: BTreeSet<String> =
            index.entries().iter().map(|e| e.path(&index).to_str_lossy().into_owned()).collect();
        let diff = precheck::tree_diff(&repo, head.detach(), to)?;
        let gitlinks = precheck::gitlinks(&index, &diff);
        // The target's files: the diff's own, plus the dirty paths outside it that it holds as
        // a file (one lookup each).
        let mut files = diff.to_files.clone();
        files.extend(precheck::files_in(&target, written.iter().filter(|p| !diff.paths.contains(*p)))?);
        let mut candidates = diff.paths;
        candidates.extend(written);
        // The directories in the way of a target file (a gitlink only makes its directory;
        // an unpopulated gitlink's empty directory lists nothing) come from the
        // same scan; a nested repository in one is refused below, from the `ls-files` read.
        let scan = precheck::repos_at(&root, &gitlinks, files.iter().map(|p| p.as_bstr()));
        if let Some(p) = scan.repos.first() {
            return Err(precheck::repository_in_the_way(p, "reset"));
        }
        let (mut files, dirs) = (BTreeSet::new(), scan.dirs);
        for p in candidates {
            if target.lookup_entry_by_path(p.as_str()).map_err(gix_err)?.filter(|e| !e.mode().is_tree()).is_none() {
                continue;
            }
            match root.join(&p).symlink_metadata() {
                Ok(m) if m.is_dir() => {}
                Ok(_) if !indexed.contains(&p) => {
                    files.insert(p.clone());
                }
                _ => {}
            }
            // A leading directory that is a file (or a symlink) on disk: git replaces it.
            let mut q = String::new();
            for part in p.split('/').take(p.split('/').count() - 1) {
                if !q.is_empty() {
                    q.push('/');
                }
                q.push_str(part);
                match root.join(&q).symlink_metadata() {
                    Ok(m) if m.is_dir() => continue,
                    Ok(_) => {
                        if !indexed.contains(&q) {
                            files.insert(q.clone());
                        }
                        break;
                    }
                    Err(_) => break,
                }
            }
        }
        Ok((files, dirs))
    })
    .await?;
    // Every file under a directory in the way that isn't in the index, ignored ones included.
    // A nested repository there: the snapshot can't carry it, and git would delete it.
    let (repos, others) = precheck::others_under(cli, root, &dirs).await?;
    if let Some(r) = repos.first() {
        return Err(precheck::repository_in_the_way(r, "reset"));
    }
    files.extend(others);
    files.retain(|f| !tracked.contains(f));
    Ok(files.into_iter().collect())
}

/// What the mixed reset's undo would lose or be refused over: the paths of P ∪ the tree diff
/// `now..old` staged since the reset (an index entry no longer `now`'s tree entry). P's would be
/// overwritten from `before`; the diff's make the two-way read-tree refuse ("would be
/// overwritten by merge"). They're autostashed first, which asks.
pub(crate) fn staged_since(
    root: &Path,
    now: &str,
    old: &str,
    before: Option<&crate::journal::Snapshot>,
) -> Result<Vec<String>, GbError> {
    let repo = gix::open(root).map_err(gix_err)?;
    let (now, old) = (
        gix::ObjectId::from_hex(now.as_bytes()).map_err(gix_err)?,
        gix::ObjectId::from_hex(old.as_bytes()).map_err(gix_err)?,
    );
    let tree = repo.find_commit(now).map_err(gix_err)?.tree().map_err(gix_err)?;
    let index = repo.index_or_empty().map_err(gix_err)?;
    let mut paths = precheck::tree_diff_paths(&repo, now, old)?;
    if let Some(snap) = before {
        paths.extend(snap.paths.iter().filter(|p| !snap.untracked.contains(p)).cloned());
    }
    let mut out = Vec::new();
    for p in &paths {
        let staged = index.entry_by_path(p.as_bytes().as_bstr()).map(|e| (e.mode.bits(), e.id));
        let committed = tree
            .lookup_entry_by_path(p.as_str())
            .map_err(gix_err)?
            .filter(|e| !e.mode().is_tree())
            .map(|e| (u32::from(e.mode().value()), e.object_id()));
        if staged != committed {
            out.push(p.clone());
        }
    }
    Ok(out)
}

/// The snapshot `Plan` wants for these paths: P is both lists, `untracked` the overwritten ones.
fn snapshot_of(tracked: Vec<String>, overwritten: Vec<String>) -> Option<(Vec<String>, Vec<String>)> {
    let mut paths = tracked;
    paths.extend(overwritten.iter().cloned());
    (!paths.is_empty()).then_some((paths, overwritten))
}

impl WriteIntent for Reset {
    type Outcome = ();

    fn kind(&self) -> OpKind {
        OpKind::Reset
    }

    fn label(&self) -> String {
        format!("reset {} to {} ({})", self.x, short(&self.to), self.mode.word())
    }

    fn undo(&self) -> Option<UndoKind> {
        Some(self.mode.undo_kind())
    }

    /// Under the lock: a hard reset over changes asks first, from what's dirty now.
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        if self.to.len() < 40 || gix::ObjectId::from_hex(self.to.as_bytes()).is_err() {
            return Err(GbError::new(GbErrorKind::InvalidInput, format!("not an object id: {}", self.to)));
        }
        if pre.before.head.oid.is_none() {
            return Err(GbError::new(GbErrorKind::InvalidInput, format!("Nothing is committed on {} yet", self.x)));
        }
        if self.mode == ResetMode::Soft {
            return Ok(Plan::default());
        }
        let (tracked, overwritten) = at_risk(pre.api, pre.root, self.mode, &self.to).await?;
        let files = (tracked.len() + overwritten.len()) as u32;
        if self.mode == ResetMode::Hard && files > 0 && !self.discard {
            let noun = if files == 1 { "file" } else { "files" };
            let msg = format!(
                "Reset {} to {} and discard changes to {files} {noun}? You can undo this.",
                self.x,
                short(&self.to)
            );
            return Err(GbError::new(GbErrorKind::DirtyWorktree, msg).with_detail(ErrorDetail::ResetDiscards {
                branch: self.x.as_str().into(),
                to: short(&self.to).into(),
                files,
            }));
        }
        Ok(Plan { snapshot: snapshot_of(tracked, overwritten), ..Plan::default() })
    }

    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        cx.partial = self.mode != ResetMode::Soft;
        run_reset(cx, self.mode, &self.to).await
    }
}

async fn run_reset(cx: &mut WriteCx<'_>, mode: ResetMode, to: &str) -> Result<(), GbError> {
    let inv = cx.git(["reset", "-q", mode.flag(), to]);
    cx.run_git(inv).await?;
    cx.touch(ChangeKind::Head);
    cx.touch(ChangeKind::Index);
    if mode == ResetMode::Hard {
        cx.touch(ChangeKind::Worktree);
    }
    Ok(())
}

/// HEAD's oid before the reset and the oid it reset to.
fn ends(entry: &JournalEntry) -> Result<(String, String), GbError> {
    match (&entry.head_before.oid, &entry.head_after.oid) {
        (Some(a), Some(b)) => Ok((a.clone(), b.clone())),
        _ => Err(GbError::other("the reset's HEAD isn't recorded")),
    }
}

/// Moves the reset's branch by CAS (`moves`, from the moved-ref check), or a detached HEAD
/// itself from `from`, where HEAD is now.
async fn move_head(
    cx: &mut WriteCx<'_>,
    entry: &JournalEntry,
    moves: &[RefMove],
    from: &str,
    to: &str,
    message: &str,
) -> Result<(), GbError> {
    if entry.head_before.branch.is_some() {
        cx.cas(moves, message).await
    } else {
        refs::cas_detached_head(&cx.api.cli, &cx.token, cx.root, from, to, message).await?;
        cx.touch(ChangeKind::Head);
        Ok(())
    }
}

/// The reset kinds' undo and redo. `moves` are the moved-ref check's CAS requests for
/// this direction; `undo` is the direction.
///
/// Anything beyond a soft undo acts on this worktree's HEAD, index and files, so it needs the
/// reset's branch checked out here (a detached reset's HEAD is checked by `head_moved`): a
/// `git reset` elsewhere would move another branch.
pub(crate) async fn undo_reset(
    cx: &mut WriteCx<'_>,
    entry: &JournalEntry,
    moves: &[RefMove],
    undo: bool,
    message: &str,
) -> Result<(), GbError> {
    let mode = ResetMode::of(entry.undo).ok_or_else(|| GbError::other("not a reset"))?;
    let (old, new) = ends(entry)?;
    let here = cx.before.head.branch == entry.head_before.branch;
    if !here && (!undo || mode != ResetMode::Soft) {
        let b = entry.head_before.branch.as_deref().unwrap_or("HEAD");
        let verb = if undo { "undo" } else { "redo" };
        return Err(GbError::new(GbErrorKind::InvalidInput, format!("Check out {b} again to {verb} this reset")));
    }
    // Where HEAD is now: the reset's result, or the value "Undo anyway" was shown.
    let now = cx.before.head.oid.clone().unwrap_or_else(|| new.clone());
    if !undo {
        // Redo re-runs the reset behind the CAS check, with a fresh `before` for mixed
        // and hard, which the next undo restores.
        if mode != ResetMode::Soft {
            let (tracked, overwritten) = at_risk(cx.api, cx.root, mode, &new).await?;
            let snap = match snapshot_of(tracked, overwritten) {
                Some((paths, untracked)) => Some(snapshot::create(&cx.snapshots(), message, &paths, &untracked).await?),
                None => None,
            };
            // The undo intent has no entry of its own: the redone one is edited in the store.
            let id = entry.id;
            cx.api.journal(cx.root)?.update(|j| {
                if let Some(e) = j.entry_mut(id) {
                    e.before = snap;
                }
            })?;
        }
        return run_reset(cx, mode, &new).await;
    }
    match mode {
        ResetMode::Soft => move_head(cx, entry, moves, &now, &old, message).await,
        ResetMode::Mixed => {
            // The index first, so a refusal changes nothing; if a later step fails, it's read
            // back. A two-way read (as "Stage all & commit"'s undo): only entries
            // still as `now` has them change, so what was staged since stays staged, and an entry
            // changed both ways refuses. `-i`: the worktree isn't compared or touched. P's
            // entries staged since were autostashed by `plan` (they'd be overwritten next).
            if let Some(b) = &entry.before {
                snapshot::check_restore(cx.root, b)?;
            }
            let inv = cx.git(["read-tree", "-m", "-i", now.as_str(), old.as_str()]);
            cx.run_git(inv).await?;
            cx.touch(ChangeKind::Index);
            let mut res = match &entry.before {
                Some(b) => snapshot::restore_index(&cx.snapshots(), b).await,
                None => Ok(()),
            };
            if res.is_ok() {
                res = move_head(cx, entry, moves, &now, &old, message).await;
            }
            if res.is_err() {
                let back = cx.git(["read-tree", "-m", "-i", old.as_str(), now.as_str()]);
                if let Err(e) = cx.run_git(back).await {
                    tracing::warn!(target: "gitvolt_core::write", "reading the index back after a failed reset undo: {e}");
                }
            }
            res
        }
        ResetMode::Hard => {
            // Rewind, then Restore `before`. The restore's read-only checks run first;
            // if the restore still fails after the move, the move and the rewind go back.
            if let Some(b) = &entry.before {
                snapshot::check_restore(cx.root, b)?;
            }
            crate::journal::undo::refresh_index(cx).await;
            let inv = cx.git(["read-tree", "-m", "-u", now.as_str(), old.as_str()]);
            cx.run_git(inv).await?;
            cx.touch(ChangeKind::Worktree);
            cx.touch(ChangeKind::Index);
            let mut moved = false;
            let mut res = move_head(cx, entry, moves, &now, &old, message).await;
            if res.is_ok() {
                moved = true;
                if let Some(b) = &entry.before {
                    res = snapshot::restore(&cx.snapshots(), b).await;
                }
            }
            if let Err(e) = res {
                if moved {
                    let back: Vec<RefMove> = moves
                        .iter()
                        .map(|m| RefMove { name: m.name.clone(), old: m.new.clone(), new: m.old.clone() })
                        .collect();
                    if let Err(b) = move_head(cx, entry, &back, &old, &now, message).await {
                        tracing::warn!(target: "gitvolt_core::write", "moving back after a failed reset undo: {b}");
                    }
                }
                crate::journal::undo::refresh_index(cx).await;
                let back = cx.git(["read-tree", "-m", "-u", old.as_str(), now.as_str()]);
                if let Err(b) = cx.run_git(back).await {
                    tracing::warn!(target: "gitvolt_core::write", "rewinding back after a failed reset undo: {b}");
                }
                return Err(e);
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests;

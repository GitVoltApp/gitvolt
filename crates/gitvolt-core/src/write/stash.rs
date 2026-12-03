//! Stashes. Identity is the stash commit's oid, never a list position:
//! `stash@{n}` is found by oid in `git stash list` (a read) under the lock, just before each
//! command, and checked again (`rev-parse`) so a stack that shifted is never acted on blindly.
//! - Push: `git stash push --include-untracked -m <message> [-- <paths>]`; journaled (undo
//!   applies it with `--index` and drops it; redo pushes again and records the new oid). A push
//!   of some paths takes a staged rename's both sides, and keeps only their changes (`narrow`).
//!   Paths are git's bytes throughout (a name needn't be UTF-8).
//! - A WIP list's Stash takes that list's part (`StashPart`): Unstaged's is git's push of the
//!   files with unstaged changes, their staged part then checked out again (`keep_staged`);
//!   Staged's is built here (`push_staged`), git's `--staged` taking the whole index.
//! - An apply with `--index` while other files are staged runs on a temp index (`index_aside`):
//!   git's own resets the whole index first, and refuses then, losing what was staged. An index
//!   part that's staged already is a no-op, and a staged part only goes into edited files by a
//!   3-way merge (`Route`, `merged`).
//! - Add (to the latest stash, a WIP list's part): the part is pushed, then folded into
//!   stash@{0} (`fold`), each part 3-way merged with the stash's own; the combined stash is
//!   stored and checked before the two go. Journaled: undo applies the part's own stash
//!   (`StashMove.added`) and stores the old one back on top; redo adds again.
//! - Apply: `git stash apply --index <oid>` (or without `--index` once confirmed); not journaled.
//! - Pop: snapshot `before`, apply, and drop on a clean apply; journaled (undo restores
//!   `before` and stores the stash back; redo pops again). A conflicting pop keeps the stash,
//!   as git's own does.
//! - Drop: journaled (undo `git stash store -m <subject> <oid>`; redo drops again).

use crate::api::{Api, blocking};
use crate::error::{GbError, GbErrorKind, gix_err};
use crate::events::{ChangeKind, OpKind};
use crate::git::{GitCli, GitInvocation};
use crate::journal::{StashMove, UndoKind};
use crate::write::types::WriteResult;
use crate::write::{Pre, WriteCx, WriteIntent, precheck, run_write};
use serde::{Deserialize, Serialize};
use std::path::Path;
use ts_rs::TS;

mod add;
mod apply;
mod merge;
mod parts;
mod push;
mod undo;

use add::StashAdd;
use apply::StashApply;
pub(crate) use apply::StashApplyOutcome;
use push::StashPush;
pub(crate) use undo::undo_stash;

/// `On main: Fix x` → `Fix x`; `WIP on main: 1a2b3c4 x` → `1a2b3c4 x`.
pub(crate) fn user_message(subject: &str) -> &str {
    for prefix in ["On ", "WIP on "] {
        if let Some(rest) = subject.strip_prefix(prefix)
            && let Some((_, msg)) = rest.split_once(": ")
        {
            return msg;
        }
    }
    subject
}

fn gone() -> GbError {
    GbError::new(GbErrorKind::NotFound, "That stash is gone")
}

/// `(oid, reflog subject)` of every stash, newest first (a read).
pub(crate) async fn stash_list(cli: &GitCli, root: &Path) -> Result<Vec<(String, String)>, GbError> {
    let out = cli.run(GitInvocation::new(root, ["stash", "list", "--format=%H%x00%gs"])).await?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_once('\0').map(|(o, s)| (o.to_string(), s.to_string())))
        .collect())
}

/// The subject of the stash `oid` (its newest listing), or "That stash is gone".
async fn subject_of(cli: &GitCli, root: &Path, oid: &str) -> Result<String, GbError> {
    stash_list(cli, root).await?.into_iter().find(|(o, _)| o == oid).map(|(_, s)| s).ok_or_else(gone)
}

/// What `stash@{n}` is now (a read).
async fn at(cli: &GitCli, root: &Path, n: usize) -> Option<String> {
    let at = format!("stash@{{{n}}}");
    let out = cli.run(GitInvocation::new(root, ["rev-parse", "--verify", "-q", at.as_str()])).await.ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// `git stash drop stash@{n}`, once `stash@{n}` is checked to be `oid` just before. git's
/// `Dropped stash@{n} (<oid>)` is checked after: another process's stash dropped
/// in between is stored back at once, and the drop refused. `cancellable: false`: the op's
/// Cancel can't stop it midway (the multi-line push's drop/store pair).
pub(crate) async fn drop_at(cx: &mut WriteCx<'_>, n: usize, oid: &str, cancellable: bool) -> Result<(), GbError> {
    if at(&cx.api.cli, cx.root, n).await.as_deref() != Some(oid) {
        return Err(GbError::stale("The stash list changed; nothing was dropped"));
    }
    let at = format!("stash@{{{n}}}");
    let args = ["stash", "drop", at.as_str()];
    let inv = if cancellable { cx.git(args) } else { cx.git_stash(args) };
    let out = cx.run_git(inv).await?;
    cx.touch(ChangeKind::Stash);
    match dropped_oid(&String::from_utf8_lossy(&out.stdout)) {
        Some(other) if other != oid => {
            // Its reflog line is gone with it: the commit's subject is the same line (`On x: …`).
            let subject = cx
                .api
                .cli
                .run(GitInvocation::new(cx.root, ["show", "-s", "--format=%s", other.as_str()]))
                .await
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_default();
            let inv = cx.git_stash(["stash", "store", "-m", subject.as_str(), other.as_str()]);
            if let Err(e) = cx.run_git(inv).await {
                tracing::warn!(target: "gitvolt_core::write", "storing back the stash {other} dropped by mistake: {e}");
            }
            Err(GbError::stale("The stash list changed; nothing was dropped"))
        }
        _ => Ok(()),
    }
}

/// `Dropped refs/stash@{0} (1a2b…)` → `1a2b…`.
fn dropped_oid(printed: &str) -> Option<String> {
    printed
        .lines()
        .find(|l| l.starts_with("Dropped "))?
        .rsplit_once('(')?
        .1
        .split_once(')')
        .map(|(o, _)| o.trim().to_string())
}

/// `git stash drop stash@{n}`, `n` found by oid and checked again just before.
pub(crate) async fn drop_oid(cx: &mut WriteCx<'_>, oid: &str) -> Result<(), GbError> {
    let n = stash_list(&cx.api.cli, cx.root).await?.iter().position(|(o, _)| o == oid).ok_or_else(gone)?;
    drop_at(cx, n, oid, true).await
}

/// A stash the user popped or dropped: a kept record for it (an autostash's banner) would
/// now offer Apply of a stash that's gone, so it goes too. Best effort: the
/// banner is also hidden at read time while its stash isn't listed (`Api::journal_state`).
fn forget_kept(cx: &mut WriteCx<'_>, oid: &str) {
    match cx.api.journal(cx.root).and_then(|s| s.update(|j| j.forget_kept_stash(oid))) {
        Ok(gone) => cx.journal_changed |= gone,
        Err(e) => tracing::warn!(target: "gitvolt_core::write", "clearing the kept record of stash {oid}: {e}"),
    }
}

/// After a failed drop: the move recorded ahead goes when the stash is still listed (nothing
/// was dropped). `true`: it went.
async fn unrecord_if_listed(cx: &mut WriteCx<'_>, oid: &str) -> bool {
    if subject_of(&cx.api.cli, cx.root, oid).await.is_err() {
        return false;
    }
    if let Err(e) = cx.edit_entry(|e| e.stashes.retain(|m| m.oid != oid)) {
        tracing::warn!(target: "gitvolt_core::write", "unrecording the stash {oid}: {e}");
    }
    true
}

/// NUL-separated names from a read.
async fn names(cli: &GitCli, root: &Path, args: &[&str]) -> Result<Vec<String>, GbError> {
    let out = cli.run(GitInvocation::new(root, args.iter().copied())).await?;
    Ok(out
        .stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect())
}

/// A `stash push -u` (the Stash button, a file's Stash, the redo of one) is refused where
/// HEAD's file would be written over a repository (`precheck::stash_push_in_the_way`).
pub(crate) async fn refuse_stash_push_in_the_way(
    pre: &Pre<'_>,
    what: &str,
    paths: Option<&[String]>,
) -> Result<(), GbError> {
    let tracked = precheck::dirty(&pre.api.cli, pre.root).await?.tracked;
    // The check reads paths as text: a rename's other side whose name isn't UTF-8 isn't checked.
    let scope = match paths {
        Some(p) => Some(
            with_renames(&pre.api.cli, pre.root, p)
                .await?
                .into_iter()
                .filter_map(|p| String::from_utf8(p).ok())
                .collect::<Vec<_>>(),
        ),
        None => None,
    };
    match Box::pin(precheck::stash_push_in_the_way(&pre.api.cli, pre.root, &tracked, scope.as_deref())).await?.first() {
        Some(p) => Err(precheck::repository_in_the_way(p, what)),
        None => Ok(()),
    }
}

/// An apply of `oid` (apply, pop, the undo of a push, the redo of a pop, a
/// kept stash's Apply) is refused where a file of the stash would be written over a repository
/// (`precheck::stash_apply_in_the_way`).
pub(crate) async fn refuse_stash_apply_in_the_way(pre: &Pre<'_>, oid: &str, what: &str) -> Result<(), GbError> {
    match Box::pin(precheck::stash_apply_in_the_way(&pre.api.cli, pre.root, oid)).await?.first() {
        Some(p) => Err(precheck::repository_in_the_way(p, what)),
        None => Ok(()),
    }
}

/// The paths a stash's apply writes: its worktree and index changes, and its untracked files.
async fn stash_paths(cli: &GitCli, root: &Path, oid: &str) -> Result<Vec<String>, GbError> {
    let (base, index, third) = (format!("{oid}^1"), format!("{oid}^2"), format!("{oid}^3"));
    let mut paths = names(cli, root, &["diff", "--no-renames", "--name-only", "-z", &base, oid]).await?;
    paths.extend(names(cli, root, &["diff", "--no-renames", "--name-only", "-z", &base, &index]).await?);
    // `-q`: a stash without untracked files has no third parent.
    if cli.run(GitInvocation::new(root, ["rev-parse", "--verify", "-q", third.as_str()])).await.is_ok() {
        paths.extend(names(cli, root, &["ls-tree", "-r", "-z", "--name-only", &third]).await?);
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "status", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum StashPushOutcome {
    Stashed {
        oid: String,
    },
    /// git found nothing to stash: no entry, no stash; the toast says so.
    NothingToStash,
}

/// Which part of some paths' changes a WIP list's Stash takes: the list it was started from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum StashPart {
    /// Their staged changes; the unstaged edits stay in the files, unstaged.
    Staged,
    /// Their unstaged changes and untracked files; the staged changes stay staged.
    Unstaged,
}

impl StashPart {
    fn word(self) -> &'static str {
        match self {
            Self::Staged => "staged",
            Self::Unstaged => "unstaged",
        }
    }
}

/// A path as git's bytes: a name needn't be UTF-8.
type Bytes = Vec<u8>;

/// `p` is `scope`'s path or under one of its folders.
fn within(p: &[u8], scope: &[Bytes]) -> bool {
    scope
        .iter()
        .any(|s| p == s.as_slice() || p.strip_prefix(s.as_slice()).is_some_and(|rest| rest.first() == Some(&b'/')))
}

/// NUL-separated names from a read, as git's bytes.
async fn raw_names(cli: &GitCli, root: &Path, args: &[&str]) -> Result<Vec<Bytes>, GbError> {
    let out = cli.run(GitInvocation::new(root, args.iter().copied())).await?;
    Ok(out.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()).map(<[u8]>::to_vec).collect())
}

/// Paths for `--pathspec-from-file=- --pathspec-file-nul`.
fn nul_bytes(paths: &[Bytes]) -> Vec<u8> {
    paths.iter().flat_map(|p| p.iter().copied().chain([0])).collect()
}

/// A read's output, its last newline dropped.
async fn read_text(cli: &GitCli, root: &Path, args: &[&str]) -> Result<String, GbError> {
    Ok(String::from_utf8_lossy(&cli.run(GitInvocation::new(root, args.iter().copied())).await?.stdout)
        .trim()
        .to_string())
}

/// `paths` and the other side of each staged rename with a side in them: a stash of one side
/// alone would leave half the rename staged (a deletion, or a copy).
async fn with_renames(cli: &GitCli, root: &Path, paths: &[String]) -> Result<Vec<Bytes>, GbError> {
    renames_of(cli, root, paths.iter().map(|p| p.as_bytes().to_vec()).collect()).await
}

/// `with_renames` of git's bytes.
async fn renames_of(cli: &GitCli, root: &Path, asked: Vec<Bytes>) -> Result<Vec<Bytes>, GbError> {
    let mut out = asked.clone();
    // No HEAD: git refuses the stash, and there's no rename.
    if cli.run(GitInvocation::new(root, ["rev-parse", "--verify", "-q", "HEAD"])).await.is_err() {
        return Ok(out);
    }
    let mut it =
        raw_names(cli, root, &["diff-index", "--cached", "-M", "--name-status", "-z", "HEAD"]).await?.into_iter();
    while let Some(status) = it.next() {
        let Some(a) = it.next() else { break };
        if !status.starts_with(b"R") {
            continue;
        }
        let Some(b) = it.next() else { break };
        if within(&a, &asked) || within(&b, &asked) {
            for p in [a, b] {
                if !within(&p, &out) {
                    out.push(p);
                }
            }
        }
    }
    Ok(out)
}

fn no_paths() -> GbError {
    GbError::new(GbErrorKind::InvalidInput, "No files to stash")
}

pub(crate) struct StashDrop {
    pub oid: String,
    pub subject: String,
}

impl WriteIntent for StashDrop {
    type Outcome = ();
    fn kind(&self) -> OpKind {
        OpKind::Stash
    }
    fn label(&self) -> String {
        format!("drop stash \"{}\"", user_message(&self.subject))
    }
    fn undo(&self) -> Option<UndoKind> {
        Some(UndoKind::Stash)
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        // Written ahead of the drop: a crash between them leaves a banner.
        cx.record_stash(StashMove {
            oid: self.oid.clone(),
            message: self.subject.clone(),
            created: false,
            without_index: false,
            paths: None,
            part: None,
            added: None,
        })?;
        if let Err(e) = drop_oid(cx, &self.oid).await {
            if unrecord_if_listed(cx, &self.oid).await {
                // Nothing changed: no entry.
                cx.partial = false;
            }
            return Err(e);
        }
        forget_kept(cx, &self.oid);
        Ok(())
    }
}

// --- The requests ---

/// The subject of `oid` in `worktree`'s list, read before the write (its label).
async fn request_subject(api: &Api, repo: u32, worktree: &str, oid: &str) -> Result<String, GbError> {
    let h = api.handle(repo)?;
    let root = api.worktree_dir(&h, worktree).await?;
    subject_of(&api.cli, &root, oid).await
}

/// `stashPush`: an empty `message` names HEAD's branch, read first (and the paths and part, if
/// any). `into`: the part is added to that stash, the latest (`StashAdd`).
pub(crate) async fn stash_push(
    api: &Api,
    repo: u32,
    worktree: &str,
    message: String,
    paths: Option<Vec<String>>,
    part: Option<StashPart>,
    into: Option<String>,
) -> Result<WriteResult<StashPushOutcome>, GbError> {
    let h = api.handle(repo)?;
    let root = api.worktree_dir(&h, worktree).await?;
    let branch = blocking(move || crate::write::head_state(&gix::open(&root).map_err(gix_err)?)).await?.branch;
    let push = StashPush::new(message, branch.as_deref(), paths, part);
    let Some(into) = into else { return run_write(api, repo, worktree, Default::default(), push).await };
    let (Some(paths), Some(part)) = (push.paths, push.part) else {
        return Err(GbError::new(
            GbErrorKind::InvalidInput,
            "Only some files' staged or unstaged changes can be added to a stash",
        ));
    };
    let subject = request_subject(api, repo, worktree, &into).await?;
    run_write(api, repo, worktree, Default::default(), StashAdd { into, subject, message: push.message, paths, part })
        .await
}

/// `stashApply` (Apply, or Pop).
pub(crate) async fn stash_apply(
    api: &Api,
    repo: u32,
    worktree: &str,
    oid: String,
    pop: bool,
    without_index: bool,
) -> Result<WriteResult<StashApplyOutcome>, GbError> {
    let subject = request_subject(api, repo, worktree, &oid).await?;
    run_write(api, repo, worktree, Default::default(), StashApply { oid, pop, without_index, subject }).await
}

/// `stashDrop` (Delete).
pub(crate) async fn stash_drop(api: &Api, repo: u32, worktree: &str, oid: String) -> Result<WriteResult<()>, GbError> {
    let subject = request_subject(api, repo, worktree, &oid).await?;
    run_write(api, repo, worktree, Default::default(), StashDrop { oid, subject }).await
}

#[cfg(test)]
mod tests;

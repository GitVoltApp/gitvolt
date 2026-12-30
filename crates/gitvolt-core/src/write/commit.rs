//! Commit: the commit box's Commit, "Stage all & commit" and Amend, and the details
//! panel's edit of the HEAD message. `git commit -F -`: git applies `commit.cleanup`, the hooks
//! and signing; hook output streams to Activity, a failing hook is `HookFailed`.

use crate::api::{Api, blocking};
use crate::error::{GbError, GbErrorKind, gix_err};
use crate::events::{ChangeKind, OpKind};
use crate::git::{GitCli, GitInvocation};
use crate::journal::UndoKind;
use crate::status::EntryKind;
use crate::write::objects::{Made, index_tree};
use crate::write::types::{Expect, WriteResult};
use crate::write::{Plan, Pre, WriteCx, WriteIntent, WriteToken, head_state, run_write};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::OnceLock;
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CommitOutcome {
    /// The new HEAD (the graph selects it).
    pub oid: String,
}

/// The summary, plus a blank line and the description when there is one. The UI has already
/// normalised the draft; git's `whitespace` cleanup does the rest.
pub(crate) fn message(summary: &str, description: &str) -> String {
    if description.trim().is_empty() { summary.to_string() } else { format!("{summary}\n\n{description}") }
}

fn summary_of(message: &str) -> &str {
    message.lines().next().unwrap_or_default()
}

fn head_oid(root: &Path) -> Result<String, GbError> {
    Ok(gix::open(root).map_err(gix_err)?.head_id().map_err(gix_err)?.to_string())
}

/// MoveRefs on a branch; MoveHead on a detached HEAD. Decided in `plan`, which runs
/// before the journal entry is written.
fn undo_for(detached: &OnceLock<bool>) -> Option<UndoKind> {
    Some(if detached.get() == Some(&true) { UndoKind::MoveHead } else { UndoKind::MoveRefs })
}

fn note_detached(pre: &Pre<'_>, detached: &OnceLock<bool>) {
    let _ = detached.set(pre.before.head.branch.is_none() && pre.before.head.oid.is_some());
}

pub(crate) struct Commit {
    pub summary: String,
    pub description: String,
    pub amend: bool,
    pub stage_all: bool,
    detached: OnceLock<bool>,
    /// Made at an interactive rebase's Edit stop. It's part of the paused
    /// rebase there, not an entry of its own. Decided in `plan`, before the entry is written.
    paused: OnceLock<bool>,
}

async fn write_tree(cx: &mut WriteCx<'_>) -> Result<String, GbError> {
    let inv = cx.git(["write-tree"]);
    Ok(String::from_utf8_lossy(&cx.run_git(inv).await?.stdout).trim().to_string())
}

/// Sets a field of this write's journal entry.
fn record(cx: &WriteCx<'_>, set: impl FnOnce(&mut crate::journal::JournalEntry)) -> Result<(), GbError> {
    if let Some((store, id)) = cx.entry() {
        store.update(|j| {
            if let Some(e) = j.entry_mut(id) {
                set(e);
            }
        })?;
    }
    Ok(())
}

impl Commit {
    /// "Stage all & commit": the index as a tree into the entry (`index_before`),
    /// then `git add -A`. Returns the index's trees before and after.
    ///
    /// Known gap: `write-tree` leaves intent-to-add (`git add -N`) entries out, so
    /// after an undo such a path is untracked again rather than intent-to-add; its file is kept.
    async fn stage_everything(&self, cx: &mut WriteCx<'_>) -> Result<(String, String), GbError> {
        let before = write_tree(cx).await?;
        let kept = before.clone();
        record(cx, |e| e.index_before = Some(kept))?;
        // git writes the index only when `add` succeeds: a failure leaves it as it was.
        let inv = cx.git(["add", "-A"]);
        cx.run_git(inv).await?;
        Ok((before, write_tree(cx).await?))
    }

    /// The pre-commit index back after a failed "Stage all & commit". A two-way
    /// `read-tree -m -i <after> <before>` changes only what `add -A` staged, and refuses rather
    /// than overwrite an entry a hook changed since; `-i`: the worktree isn't compared or touched.
    /// If it can't, the entry is kept (`partial`, with `index_after`) so Undo can still do it.
    async fn read_back(&self, cx: &mut WriteCx<'_>, before: &str, after: &str) {
        let back = cx.git(["read-tree", "-m", "-i", after, before]);
        if let Err(e) = cx.run_git(back).await {
            tracing::warn!(target: "gitvolt_core::write", "reading the index back after a failed commit: {e}");
            let after = after.to_string();
            if record(cx, |e| e.index_after = Some(after)).is_ok() {
                cx.partial = true;
            }
        }
        cx.touch(ChangeKind::Index);
    }
}

/// "Resolve 2 conflicted files first" (the disabled reason).
/// Amend at the "about to commit" Edit stop before any piece is committed.
pub(crate) const AMEND_AT_EDIT_STOP: &str =
    "Nothing to amend yet: this commit's changes are staged. Commit them, or Continue.";

fn resolve_first(n: usize) -> GbError {
    GbError::new(
        GbErrorKind::InvalidInput,
        format!("Resolve {n} conflicted {} first", if n == 1 { "file" } else { "files" }),
    )
}

/// How many files are conflicted, and whether any is staged, as the index and HEAD say; `None`: git is to say.
async fn index_says(cli: &GitCli, root: &Path) -> Result<Option<(usize, bool)>, GbError> {
    let made = Made::open(cli, &WriteToken::mint(), root).await?;
    // Not made here, its trees would be stored.
    if !made.here() {
        return Ok(None);
    }
    let index = made.repo.index_or_empty().map_err(gix_err)?;
    let unmerged: BTreeSet<_> = index.entries().iter().filter(|e| e.stage_raw() != 0).map(|e| e.path(&index)).collect();
    if !unmerged.is_empty() {
        return Ok(Some((unmerged.len(), true)));
    }
    let head = made.repo.head_tree_id_or_empty().map_err(gix_err)?;
    let Some(tree) = index_tree(&made, &index)? else { return Ok(None) };
    let staged = tree != head && crate::write::stash::trees_differ(&made.repo, &head.to_string(), &tree.to_string())?;
    Ok(Some((0, staged)))
}

impl WriteIntent for Commit {
    type Outcome = CommitOutcome;
    fn kind(&self) -> OpKind {
        OpKind::Commit
    }
    fn label(&self) -> String {
        format!("{} \"{}\"", if self.amend { "amend" } else { "commit" }, self.summary)
    }
    fn undo(&self) -> Option<UndoKind> {
        if self.paused.get() == Some(&true) { None } else { undo_for(&self.detached) }
    }
    fn rewrite(&self) -> Option<crate::write::rewrites::RewriteKind> {
        self.amend.then_some(crate::write::rewrites::RewriteKind::Amend)
    }
    fn runs_hooks(&self) -> bool {
        true
    }
    /// In a merge, Commit makes the merge commit; at an interactive rebase's Edit stop it
    /// commits there; any other operation refuses it in `plan`.
    fn allowed_in_progress(&self) -> bool {
        true
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        // --- an Edit stop takes commits (its pieces) ---
        let (edit_stop, edit_base) = match pre.before.in_progress {
            Some("rebase") => match crate::in_progress::read(pre.root)? {
                Some(crate::in_progress::InProgress::Rebase {
                    edit_stop: Some(_), conflicted: 0, edit_base, ..
                }) => (true, edit_base),
                _ => (false, None),
            },
            _ => (false, None),
        };
        // At the "about to commit" stop, HEAD is the commit's parent: an amend
        // would fold the commit into it.
        if self.amend && edit_base.is_some() && pre.before.head.oid == edit_base {
            return Err(GbError::new(GbErrorKind::InvalidInput, AMEND_AT_EDIT_STOP));
        }
        // Only GitVolt's own interactive rebase, whose pause records the commits
        // made there; one started in a terminal is finished there.
        if edit_stop && !crate::write::irebase::split::gitvolt_owns_the_pause(pre)? {
            return Err(GbError::new(GbErrorKind::InvalidInput, crate::write::irebase::split::NOT_OURS));
        }
        let at_edit_stop = edit_stop;
        if let Some(what) = pre.before.in_progress
            && what != "merge"
            && !at_edit_stop
        {
            return Err(GbError::in_progress(what));
        }
        let _ = self.paused.set(at_edit_stop);
        if self.summary.trim().is_empty() {
            return Err(GbError::new(GbErrorKind::InvalidInput, "Write a commit summary"));
        }
        if self.amend && (self.stage_all || pre.before.head.oid.is_none()) {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                if self.stage_all { "Amend doesn't stage everything" } else { "Nothing to amend" },
            ));
        }
        let merging = pre.before.in_progress == Some("merge");
        if merging && self.amend {
            return Err(GbError::in_progress("merge"));
        }
        // What git would refuse with a generic error (its "nothing to commit" is on stdout).
        let index = if self.stage_all { None } else { index_says(&pre.api.cli, pre.root).await? };
        let (conflicted, some) = match index {
            Some(said) => said,
            None => {
                let entries = crate::status::status(&pre.api.cli, pre.root).await?;
                let staged = entries
                    .iter()
                    .any(|e| matches!(e.kind, EntryKind::Ordinary | EntryKind::Renamed) && e.index != '.');
                let changed = entries.iter().any(|e| e.kind != EntryKind::Ignored);
                let conflicted = entries.iter().filter(|e| e.kind == EntryKind::Unmerged).count();
                (conflicted, staged || self.stage_all && changed)
            }
        };
        if conflicted > 0 {
            return Err(resolve_first(conflicted));
        }
        // A merge commits even with nothing staged (its result may equal HEAD's tree).
        if !self.amend && !merging && !some {
            return Err(GbError::new(GbErrorKind::InvalidInput, "Nothing to commit"));
        }
        note_detached(pre, &self.detached);
        Ok(Plan::default())
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<CommitOutcome, GbError> {
        let trees = if self.stage_all { Some(self.stage_everything(cx).await?) } else { None };
        let mut args = vec!["commit", "-q", "-F", "-"];
        if self.amend {
            args.push("--amend");
        }
        let inv = cx.git(args).stdin(message(&self.summary, &self.description).into_bytes());
        if let Err(e) = cx.run_git(inv).await {
            // A failed "Stage all & commit" leaves nothing staged that wasn't.
            if let Some((before, after)) = &trees {
                self.read_back(cx, before, after).await;
            }
            return Err(e);
        }
        cx.touch(ChangeKind::Index);
        let oid = head_oid(cx.root)?;
        // A commit at an Edit stop is the paused rebase's own.
        // The commit exists whatever happens to the record: a failure here is a
        // warning, never a failed commit.
        if self.paused.get() == Some(&true)
            && let Err(e) = crate::write::irebase::split::record_made(cx, &oid)
        {
            tracing::warn!(target: "gitvolt_core::write", "recording {oid} on the paused rebase: {e}");
        }
        Ok(CommitOutcome { oid })
    }
}

/// `git commit --amend --only -F -` amends only the message; staged changes stay staged.
/// `--allow-empty` lets an empty commit's message be edited too. Journaled as an amend.
pub(crate) struct EditHeadMessage {
    pub message: String,
    detached: OnceLock<bool>,
}

impl WriteIntent for EditHeadMessage {
    type Outcome = CommitOutcome;
    fn kind(&self) -> OpKind {
        OpKind::Commit
    }
    fn label(&self) -> String {
        format!("amend \"{}\"", summary_of(&self.message))
    }
    fn undo(&self) -> Option<UndoKind> {
        undo_for(&self.detached)
    }
    fn rewrite(&self) -> Option<crate::write::rewrites::RewriteKind> {
        Some(crate::write::rewrites::RewriteKind::Amend)
    }
    fn runs_hooks(&self) -> bool {
        true
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        if summary_of(&self.message).trim().is_empty() {
            return Err(GbError::new(GbErrorKind::InvalidInput, "Write a commit summary"));
        }
        if pre.before.head.oid.is_none() {
            return Err(GbError::new(GbErrorKind::InvalidInput, "Nothing to amend"));
        }
        note_detached(pre, &self.detached);
        Ok(Plan::default())
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<CommitOutcome, GbError> {
        let inv = cx
            .git(["commit", "-q", "--amend", "--only", "--allow-empty", "-F", "-"])
            .stdin(self.message.clone().into_bytes());
        cx.run_git(inv).await?;
        Ok(CommitOutcome { oid: head_oid(cx.root)? })
    }
}

#[allow(clippy::too_many_arguments)] // the request's fields, as dispatch passes them
pub(crate) async fn commit(
    api: &Api,
    repo: u32,
    worktree: &str,
    summary: String,
    description: String,
    amend: bool,
    stage_all: bool,
    expect: Expect,
) -> Result<WriteResult<CommitOutcome>, GbError> {
    run_write(
        api,
        repo,
        worktree,
        expect,
        Commit { summary, description, amend, stage_all, detached: OnceLock::new(), paused: OnceLock::new() },
    )
    .await
}

pub(crate) async fn edit_head_message(
    api: &Api,
    repo: u32,
    worktree: &str,
    message: String,
    expect: Expect,
) -> Result<WriteResult<CommitOutcome>, GbError> {
    run_write(api, repo, worktree, expect, EditHeadMessage { message, detached: OnceLock::new() }).await
}

/// The pencil's note: the upstream's short name when HEAD is reachable from it (gix
/// `merge_base`), else `None`. A read.
pub(crate) async fn head_on_upstream(root: &Path) -> Result<Option<String>, GbError> {
    let root = root.to_path_buf();
    blocking(move || {
        let repo = gix::open(&root).map_err(gix_err)?;
        let Some(branch) = head_state(&repo)?.branch else { return Ok(None) };
        let Some((upstream, _, _)) = crate::shelldata::upstream_ref(&crate::shelldata::fresh_config(&repo), &branch)
        else {
            return Ok(None);
        };
        let head = repo.head_id().map_err(gix_err)?.detach();
        let Some(up) = crate::write::refs::read_ref(&repo, &upstream)? else { return Ok(None) };
        let up = gix::ObjectId::from_hex(up.as_bytes()).map_err(gix_err)?;
        let on = head == up || repo.merge_base(head, up).ok().flatten().map(|b| b.detach()) == Some(head);
        Ok(on.then(|| crate::error::short_ref(&upstream).to_string()))
    })
    .await
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CommitIdentity {
    pub name: String,
    pub email: String,
}

/// Who a commit in `root` is made as: `git var GIT_AUTHOR_IDENT`, so git's own
/// resolution (the `GIT_AUTHOR_*` environment, then `user.*` config with its usual precedence and
/// includes, then the auto-detected name and email). A read: nothing is written. `None`: git has
/// no identity it would commit with.
pub(crate) async fn identity(cli: &GitCli, root: &Path) -> Result<Option<CommitIdentity>, GbError> {
    identity_in(cli, GitInvocation::new(root, ["var", "GIT_AUTHOR_IDENT"])).await
}

/// `identity` for a prepared `var GIT_AUTHOR_IDENT` (Settings reads it outside any repository).
pub(crate) async fn identity_in(cli: &GitCli, inv: GitInvocation) -> Result<Option<CommitIdentity>, GbError> {
    match cli.run(inv).await {
        Ok(out) => Ok(parse_ident(&String::from_utf8_lossy(&out.stdout))),
        Err(e)
            if e.stderr.as_deref().is_some_and(|s| {
                ["identity unknown", "auto-detect", "empty ident", "no email was given", "no name was given"]
                    .iter()
                    .any(|m| s.contains(m))
            }) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// `Ada Lovelace <ada@example.com> 1700000000 +0000` → its name and email.
fn parse_ident(line: &str) -> Option<CommitIdentity> {
    let (name, rest) = line.trim().split_once('<')?;
    let (email, _) = rest.rsplit_once('>')?;
    Some(CommitIdentity { name: name.trim().to_string(), email: email.trim().to_string() })
}

#[cfg(test)]
mod tests;

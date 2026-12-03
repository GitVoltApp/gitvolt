//! gix `Repository::state()` for one worktree, plus what the banner and the merge tool's
//! labels need, read from that worktree's git dir. Read-only.

use crate::error::{GbError, gix_err};
pub use gitvolt_graph::InProgress;
use serde::Serialize;
use std::path::Path;

fn unmerged_paths(repo: &gix::Repository) -> u32 {
    let Ok(index) = repo.index_or_empty() else { return 0 };
    let mut paths: Vec<&gix::bstr::BStr> =
        index.entries().iter().filter(|e| e.stage_raw() != 0).map(|e| e.path(&index)).collect();
    paths.dedup();
    paths.len() as u32
}

/// `\r\n` and `\r` become `\n`.
fn normalise(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// The worktree's git dir is mid-merge, -rebase, -cherry-pick or -revert (or `am`), as `read`
/// (gix) sees it: `sequencer/` alone doesn't count, since nothing here acts on it. A few stats,
/// no repository open. Its WIP row shows even when it's clean, so the commit panel's Continue
/// and Abort are always reachable.
pub fn mid_operation(worktree: &Path) -> bool {
    let dot = worktree.join(".git");
    let git_dir = if dot.is_dir() {
        dot
    } else {
        let Ok(text) = std::fs::read_to_string(&dot) else { return false };
        let Some(dir) = text.lines().find_map(|l| l.strip_prefix("gitdir:")).map(str::trim) else { return false };
        worktree.join(dir)
    };
    ["MERGE_HEAD", "rebase-merge", "rebase-apply", "CHERRY_PICK_HEAD", "REVERT_HEAD"]
        .iter()
        .any(|n| git_dir.join(n).exists())
}

/// GitVolt's interactive rebase marks its `rebase-merge/` (the session's
/// directory in it), so the mark goes with git's own state when the rebase ends.
pub(crate) const GITVOLT_MARKER: &str = "rebase-merge/gitvolt-irebase";

/// Notes on one stop of GitVolt's interactive rebase, in git's `rebase-merge/` (so
/// they go with it). Each is `<the stop's done line>\n<text>`: a note of an earlier stop doesn't
/// match the current one. `MESSAGE_APPLIED`: the stop's new message was handled (never twice,
/// over a message the user typed since); `MESSAGE_FAILED`: it couldn't be applied, and why.
pub(crate) const MESSAGE_APPLIED: &str = "rebase-merge/gitvolt-message-applied";
pub(crate) const MESSAGE_FAILED: &str = "rebase-merge/gitvolt-message-failed";
/// With `MESSAGE_FAILED`: the commit the refused message was for (HEAD then) and the message:
/// `<oid>\n<message>`. The panel prefills it, and a Continue with a message typed there amends
/// that commit (only while HEAD is still it).
pub(crate) const REFUSED: &str = "rebase-merge/gitvolt-refused";
/// This Edit stop is (being) soft-reset, "about to commit": an `EditStaged`, as JSON. It's
/// written before the reset, so a note with HEAD still on `amend` is a reset that didn't happen.
pub(crate) const EDIT_STAGED: &str = "rebase-merge/gitvolt-edit-staged";
/// What git itself left at a stop it just made (its merge result staged, a conflicted file's
/// markers): JSON, path → content. An Abort doesn't keep what's still exactly that.
pub(crate) const STOP_CONTENT: &str = "rebase-merge/gitvolt-stop-content";

/// An `EDIT_STAGED` note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub(crate) struct EditStaged {
    /// The stop's key (`last_done`).
    pub at: String,
    /// The commit git made at the stop (`rebase-merge/amend`).
    pub amend: String,
    /// Its parent: where the soft reset put HEAD.
    pub base: String,
    /// The paths the commit adds (in `amend`, not in `base`): one left untracked is a piece of
    /// the commit the user hasn't staged (Continue waits for it).
    #[serde(default)]
    pub added: Vec<String>,
    /// The message the box starts with (the Edit row's new one, or the commit's own).
    pub message: String,
}

/// This stop's `EDIT_STAGED` note, while git's `amend` still names the commit it was made for.
pub(crate) fn edit_staged(git_dir: &Path) -> Option<EditStaged> {
    let at = last_done(git_dir)?;
    let mut s: EditStaged = serde_json::from_str(&std::fs::read_to_string(git_dir.join(EDIT_STAGED)).ok()?).ok()?;
    if s.at != at || s.base.is_empty() {
        return None;
    }
    s.message = format!("{}\n", normalise(&s.message).trim_end());
    let now = std::fs::read_to_string(git_dir.join("rebase-merge/amend")).ok()?;
    (now.trim() == s.amend).then_some(s)
}

/// Writes an `EDIT_STAGED` note.
pub(crate) fn write_edit_staged(git_dir: &Path, s: &EditStaged) -> std::io::Result<()> {
    std::fs::write(git_dir.join(EDIT_STAGED), serde_json::to_vec(s).map_err(std::io::Error::other)?)
}

/// The index holds something other than the stop's commit (`amend`'s tree): changes made
/// at the stop, or some of its own left out. Unreadable counts as changed.
fn index_differs(repo: &gix::Repository, amend: &str) -> bool {
    let read = || -> Option<bool> {
        let commit = repo.find_commit(gix::ObjectId::from_hex(amend.as_bytes()).ok()?).ok()?;
        let theirs = repo.index_from_tree(&commit.tree_id().ok()?).ok()?;
        let ours = repo.index_or_empty().ok()?;
        let key = |f: &gix::index::State, e: &gix::index::Entry| (e.path(f).to_owned(), e.id, e.mode, e.stage_raw());
        let a = theirs.entries().iter().map(|e| key(&theirs, e));
        let b = ours.entries().iter().map(|e| key(&ours, e));
        Some(!a.eq(b))
    };
    read().unwrap_or(true)
}

/// This stop's `REFUSED` note: (the commit, the refused message).
pub(crate) fn refused(git_dir: &Path) -> Option<(String, String)> {
    let at = last_done(git_dir)?;
    let text = stop_note(git_dir, REFUSED, &at)?;
    let (oid, message) = text.split_once('\n').unwrap_or((text.as_str(), ""));
    Some((oid.to_string(), format!("{}\n", normalise(message).trim_end())))
}

/// The last line of `rebase-merge/done`: the todo line git stopped at.
pub(crate) fn last_done(git_dir: &Path) -> Option<String> {
    let done = std::fs::read_to_string(git_dir.join("rebase-merge/done")).ok()?;
    done.lines().map(str::trim).rfind(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string)
}

/// The text of the note `name` when it's this stop's (`at`: `last_done`).
pub(crate) fn stop_note(git_dir: &Path, name: &str, at: &str) -> Option<String> {
    let text = std::fs::read_to_string(git_dir.join(name)).ok()?;
    let (key, rest) = text.split_once('\n').unwrap_or((text.as_str(), ""));
    (key == at).then(|| rest.trim_end().to_string())
}

/// Writes the note `name` for the stop `at`.
pub(crate) fn write_stop_note(git_dir: &Path, name: &str, at: &str, text: &str) -> std::io::Result<()> {
    std::fs::write(git_dir.join(name), format!("{at}\n{text}\n"))
}

pub fn read(root: &Path) -> Result<Option<InProgress>, GbError> {
    use gix::state::InProgress as S;
    let repo = gix::open(root).map_err(gix_err)?;
    let Some(state) = repo.state() else { return Ok(None) };
    let git_dir = repo.git_dir().to_path_buf();
    let text = |name: &str| std::fs::read_to_string(git_dir.join(name)).ok().map(|s| s.trim().to_string());
    let message = |name: &str| std::fs::read_to_string(git_dir.join(name)).map(|s| normalise(&s)).unwrap_or_default();
    let conflicted = unmerged_paths(&repo);
    Ok(Some(match state {
        S::Merge => InProgress::Merge {
            merge_head: text("MERGE_HEAD").unwrap_or_default().lines().next().unwrap_or_default().to_string(),
            message: message("MERGE_MSG"),
            conflicted,
        },
        S::Rebase | S::RebaseInteractive | S::ApplyMailboxRebase => {
            let merge = git_dir.join("rebase-merge").is_dir();
            let dir = if merge { "rebase-merge" } else { "rebase-apply" };
            let f = |n: &str| text(&format!("{dir}/{n}"));
            let num = |n: &str| f(n).and_then(|s| s.parse().ok()).unwrap_or(0);
            let (step, total) = if merge { (num("msgnum"), num("end")) } else { (num("next"), num("last")) };
            // An `edit` stop (`amend` names the commit git made): Continue keeps HEAD's message
            // (whether the user reworded it there or not), so that's the one to show.
            let edit_stop = if merge { f("amend") } else { None };
            // GitVolt's Edit stop, soft-reset: the box starts with the note's message.
            // Only once HEAD left git's commit: a note with HEAD still on it is a reset that
            // didn't happen (git's own stop).
            // HEAD is read once, before the note: the stop's reset (`stage_edit_stop`) writes the
            // note and then moves HEAD, so HEAD off git's commit here means the note is there. A
            // second read of HEAD for the message could see the reset this one didn't, and give
            // the parent's message (the box keeps a stop's first message).
            let head_commit = if edit_stop.is_some() { repo.head_commit().ok() } else { None };
            let head = head_commit.as_ref().map(|c| c.id.to_string());
            let staged = if edit_stop.is_some() && git_dir.join(GITVOLT_MARKER).is_file() {
                edit_staged(&git_dir).filter(|s| head.as_deref() != Some(s.amend.as_str()))
            } else {
                None
            };
            let edit_changed = staged.as_ref().is_some_and(|s| index_differs(&repo, &s.amend));
            let message = if let Some(s) = &staged {
                s.message.clone()
            } else if edit_stop.is_some() {
                head_commit
                    .as_ref()
                    .and_then(|c| c.message_raw().ok().map(|m| normalise(&m.to_string())))
                    .unwrap_or_default()
            } else {
                message(&format!("{dir}/{}", if merge { "message" } else { "final-commit" }))
            };
            let last = if merge { last_done(&git_dir) } else { None };
            let edit_conflict = edit_stop.is_none()
                && last.as_deref().is_some_and(|l| matches!(l.split_whitespace().next(), Some("edit" | "e")));
            let message_failed = last.as_deref().and_then(|at| stop_note(&git_dir, MESSAGE_FAILED, at));
            // The refused message prefills the box: retrying is one edit.
            let message = match message_failed.as_ref().and_then(|_| refused(&git_dir)) {
                Some((_, refused)) => refused,
                None => message,
            };
            InProgress::Rebase {
                onto: f("onto").unwrap_or_default(),
                head_name: f("head-name").unwrap_or_default(),
                step,
                total,
                stopped_at: f("stopped-sha").or_else(|| text("REBASE_HEAD")),
                edit_stop,
                edit_added: staged.as_ref().map(|s| s.added.clone()).unwrap_or_default(),
                edit_changed,
                edit_base: staged.map(|s| s.base),
                edit_conflict,
                message_failed,
                gitvolt: merge && git_dir.join(GITVOLT_MARKER).is_file(),
                conflicted,
                message,
            }
        }
        S::CherryPick | S::CherryPickSequence => {
            InProgress::CherryPick { head: text("CHERRY_PICK_HEAD"), message: message("MERGE_MSG"), conflicted }
        }
        S::Revert | S::RevertSequence => {
            InProgress::Revert { head: text("REVERT_HEAD"), message: message("MERGE_MSG"), conflicted }
        }
        S::ApplyMailbox => InProgress::Other { what: "am".into() },
        S::Bisect => return Ok(None),
    }))
}

#[cfg(test)]
mod tests;

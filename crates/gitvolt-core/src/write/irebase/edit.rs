//! GitVolt's Edit stop is "about to commit". Right after git stops on the Edit row's commit,
//! HEAD goes back to its parent (`reset --soft`), so the commit's changes are staged and its
//! message is the commit box's. The user changes them, commits in pieces (Commit, at the stop) or
//! not, and Continue commits what's staged (the original author kept), then goes on.
//!
//! Only in GitVolt's own interactive rebase (its session): a terminal's rebase keeps git's stop.
//! The reset is part of the stop (its write, never an entry of its own), so one Undo of the
//! rebase restores everything; the stop's note (`EDIT_STAGED`) says it happened, for a reload and
//! for Continue.

use crate::api::blocking;
use crate::error::{GbError, GbErrorKind, gix_err};
use crate::events::ChangeKind;
use crate::git::GitInvocation;
use crate::in_progress::{EditStaged, edit_staged, write_edit_staged};
use crate::write::WriteCx;
use std::ffi::OsString;
use std::path::Path;

/// Continue's refusal while changes are left unstaged (git's own rule at an Edit stop).
pub(crate) const COMMIT_OR_DISCARD: &str = "Commit or discard your changes first";

fn oid(hex: &str) -> Result<gix::ObjectId, GbError> {
    gix::ObjectId::from_hex(hex.trim().as_bytes()).map_err(gix_err)
}

/// git stopped right after the Edit row's commit (`made`, HEAD: nothing done there yet).
/// HEAD goes back to its parent, a `reset --soft` (the index and the worktree stay as they are),
/// and the note records the stop, with the message the box starts with: the Edit row's new one
/// (`file`), the one this stop already had (it's staged again), or the commit's own. A root or
/// merge commit keeps git's stop. A failure is logged and leaves git's own stop: nothing is lost.
pub(crate) async fn stage_edit_stop(cx: &mut WriteCx<'_>, git_dir: &Path, at: &str, made: &str, file: Option<&str>) {
    let (root, m) = (cx.root.to_path_buf(), made.to_string());
    let read = blocking(move || {
        let repo = gix::open(&root).map_err(gix_err)?;
        let c = repo.find_commit(oid(&m)?).map_err(gix_err)?;
        let parents: Vec<String> = c.parent_ids().map(|p| p.to_string()).collect();
        Ok((parents, c.message_raw().map_err(gix_err)?.to_string()))
    })
    .await;
    let (parents, own) = match read {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!(target: "gitvolt_core::write", "reading the Edit stop's commit: {e}");
            return;
        }
    };
    let [base] = parents.as_slice() else { return };
    let message = match file.map(std::fs::read_to_string) {
        Some(Ok(m)) => m,
        Some(Err(e)) => {
            tracing::warn!(target: "gitvolt_core::write", "reading the Edit row's message: {e}");
            own
        }
        None => edit_staged(git_dir).filter(|s| s.at == at).map(|s| s.message).unwrap_or(own),
    };
    // The paths it adds: one left untracked is a piece of it the user hasn't staged.
    let added = match cx
        .api
        .cli
        .run(GitInvocation::new(
            cx.root,
            ["diff-tree", "-r", "--no-renames", "--name-only", "-z", "--diff-filter=A", base.as_str(), made],
        ))
        .await
    {
        Ok(o) => paths(&o.stdout),
        Err(e) => {
            tracing::warn!(target: "gitvolt_core::write", "reading the Edit stop's commit's files: {e}");
            return;
        }
    };
    // The note first: a crash after it, before the reset, leaves HEAD on git's
    // commit, which reads as git's own stop (`edit_base` needs HEAD off it) and Continues as one.
    let note = EditStaged { at: at.to_string(), amend: made.to_string(), base: base.clone(), added, message };
    if let Err(e) = write_edit_staged(git_dir, &note) {
        tracing::warn!(target: "gitvolt_core::write", "noting the Edit stop: {e}; git's own stop stays");
        return;
    }
    let inv = cx.git(["reset", "-q", "--soft", base.as_str()]);
    let res = cx.run_git(inv).await;
    cx.touch(ChangeKind::Head);
    cx.touch(ChangeKind::Index);
    if let Err(e) = res {
        tracing::warn!(target: "gitvolt_core::write", "staging the Edit stop's commit: {e}; git's own stop stays");
        if let Err(e) = std::fs::remove_file(git_dir.join(crate::in_progress::EDIT_STAGED)) {
            tracing::warn!(target: "gitvolt_core::write", "removing the Edit stop's note: {e}");
        }
    }
}

/// `-z` git output: its paths.
fn paths(out: &[u8]) -> Vec<String> {
    out.split(|b| *b == 0).filter(|p| !p.is_empty()).map(|p| String::from_utf8_lossy(p).into_owned()).collect()
}

/// The read `args` names any path.
async fn differs(cx: &WriteCx<'_>, args: &[&str]) -> Result<bool, GbError> {
    Ok(!cx.api.cli.run(GitInvocation::new(cx.root, args.iter().copied())).await?.stdout.is_empty())
}

/// "<file> from this commit isn't staged. Stage it, or discard it, then Continue."
pub(crate) fn not_staged(file: &str) -> String {
    format!("{file} from this commit isn't staged. Stage it, or discard it, then Continue.")
}

/// A path of the stopped commit (`amend`) left untracked: in its tree, but neither in
/// the index nor in HEAD, and still on disk. Any other untracked file (`.env`, build output) is
/// the user's, and never holds Continue up.
async fn left_untracked(cx: &WriteCx<'_>, amend: &str) -> Result<Option<String>, GbError> {
    let out = cx
        .api
        .cli
        .run(GitInvocation::new(
            cx.root,
            ["diff", "--cached", "--no-renames", "--name-only", "-z", "--diff-filter=D", amend],
        ))
        .await?;
    let gone = paths(&out.stdout);
    if gone.is_empty() {
        return Ok(None);
    }
    let root = cx.root.to_path_buf();
    blocking(move || {
        let repo = gix::open(&root).map_err(gix_err)?;
        let head = repo.head_commit().map_err(gix_err)?.tree().map_err(gix_err)?;
        for p in gone {
            let on_disk = std::fs::symlink_metadata(root.join(&p)).is_ok();
            if on_disk && head.lookup_entry_by_path(p.as_str()).map_err(gix_err)?.is_none() {
                return Ok(Some(p));
            }
        }
        Ok(None)
    })
    .await
}

/// The current stop's note, if it's GitVolt's soft-reset Edit stop.
pub(crate) async fn staged_stop(cx: &WriteCx<'_>) -> Result<Option<EditStaged>, GbError> {
    let root = cx.root.to_path_buf();
    blocking(move || {
        let repo = gix::open(&root).map_err(gix_err)?;
        let git_dir = repo.git_dir();
        Ok(if git_dir.join(crate::in_progress::GITVOLT_MARKER).is_file() { edit_staged(git_dir) } else { None })
    })
    .await
}

/// What `commit_at_stop` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AtStop {
    /// Nothing changed: HEAD went back to git's own commit, which git keeps as it is.
    Restored,
    /// A commit of what was staged, the original's author kept.
    Committed,
    /// Nothing staged (all committed at the stop, or all discarded): git just goes on.
    Nothing,
}

/// Continue at a soft-reset Edit stop, before git's own `--continue`. Refused while
/// tracked changes are unstaged (git would refuse them too). Then:
/// - nothing committed at the stop (HEAD on its base), the index the commit's own tree and the
///   message its own: HEAD goes back to git's commit (`Restored`), unchanged;
/// - else, anything staged (or, HEAD on the base, a commit that was empty from the start) is
///   committed with `message` (the box's; `None`: the stop's) as the original's author and
///   author date, the committer now (`Committed`). A refusal (a hook, the signer) changes nothing;
/// - else nothing (`Nothing`): every change was committed at the stop, or discarded.
pub(crate) async fn commit_at_stop(
    cx: &mut WriteCx<'_>,
    st: &EditStaged,
    message: Option<&str>,
) -> Result<AtStop, GbError> {
    if differs(cx, &["diff", "--name-only", "-z"]).await? {
        return Err(GbError::new(GbErrorKind::InvalidInput, COMMIT_OR_DISCARD));
    }
    if let Some(file) = left_untracked(cx, &st.amend).await? {
        return Err(GbError::new(GbErrorKind::InvalidInput, not_staged(&file)));
    }
    // The index against the stop's commit (no lock, unlike `write-tree`), and against HEAD.
    let changed = differs(cx, &["diff", "--cached", "--no-renames", "--name-only", "-z", st.amend.as_str()]).await?;
    let staged = differs(cx, &["diff", "--cached", "--no-renames", "--name-only", "-z"]).await?;
    let (root, amend, base) = (cx.root.to_path_buf(), st.amend.clone(), st.base.clone());
    let (head, empty_commit, own) = blocking(move || {
        let repo = gix::open(&root).map_err(gix_err)?;
        let head = repo.head_id().map_err(gix_err)?.to_string();
        let tree = |o: &str| -> Result<gix::ObjectId, GbError> {
            repo.find_commit(oid(o)?).map_err(gix_err)?.tree_id().map(|t| t.detach()).map_err(gix_err)
        };
        let own = repo.find_commit(oid(&amend)?).map_err(gix_err)?.message_raw().map_err(gix_err)?.to_string();
        Ok((head, tree(&amend)? == tree(&base)?, own))
    })
    .await?;
    let text = format!(
        "{}\n",
        message.filter(|m| !m.trim().is_empty()).unwrap_or(&st.message).replace("\r\n", "\n").trim_end()
    );
    let on_base = head == st.base;
    if on_base && !changed && own.replace("\r\n", "\n").trim_end() == text.trim_end() {
        let inv = cx.git(["reset", "-q", "--soft", st.amend.as_str()]);
        cx.run_git(inv).await?;
        cx.touch(ChangeKind::Head);
        return Ok(AtStop::Restored);
    }
    let empty = on_base && empty_commit;
    if !staged && !empty {
        return Ok(AtStop::Nothing);
    }
    // The original's author and author date, as git's own amend at the stop keeps them.
    let line = |out: crate::git::GitOutput| String::from_utf8_lossy(&out.stdout).trim().to_string();
    let who = line(
        cx.api
            .cli
            .run(GitInvocation::new(
                cx.root,
                ["log", "-1", "--no-mailmap", "--format=%an%x00%ae%x00%ad", "--date=raw", st.amend.as_str()],
            ))
            .await?,
    );
    let mut parts = who.split('\0');
    let (name, email, date) =
        (parts.next().unwrap_or_default(), parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    let mut args = vec!["commit", "-q", "-F", "-"];
    if !staged {
        args.push("--allow-empty");
    }
    let envs: Vec<(OsString, OsString)> =
        [("GIT_AUTHOR_NAME", name), ("GIT_AUTHOR_EMAIL", email), ("GIT_AUTHOR_DATE", date)]
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect();
    let inv = cx.git(args).stdin(text.into_bytes()).envs(envs);
    let res = cx.run_git(inv).await;
    cx.touch(ChangeKind::Head);
    cx.touch(ChangeKind::Index);
    res.map_err(|e| {
        let why = e.stderr.as_deref().and_then(super::run::hook_text).unwrap_or_else(|| e.message.clone());
        GbError { message: format!("The commit wasn't made: {}", why.trim_end_matches('.')), ..e }
    })?;
    // Work done at the stop: an Abort at a later stop keeps it on a branch (it reads as a replay,
    // its author the original's). A failure here is logged: the commit exists all the same.
    let root = cx.root.to_path_buf();
    let made = blocking(move || Ok(gix::open(&root).map_err(gix_err)?.head_id().map_err(gix_err)?.to_string())).await;
    if let Err(e) = made.and_then(|oid| super::split::record_made(cx, &oid)) {
        tracing::warn!(target: "gitvolt_core::write", "recording the Edit stop's commit on the paused rebase: {e}");
    }
    Ok(AtStop::Committed)
}

/// After a Continue that put HEAD back on git's commit (`Restored`) and then didn't get past the
/// stop (a cancel, a failure before git moved on): the stop is staged again, as it was.
pub(crate) async fn restage(cx: &mut WriteCx<'_>, st: &EditStaged) {
    let root = cx.root.to_path_buf();
    let now = blocking(move || {
        let repo = gix::open(&root).map_err(gix_err)?;
        Ok((
            repo.head_id().map_err(gix_err)?.to_string(),
            crate::in_progress::last_done(repo.git_dir()),
            repo.git_dir().to_path_buf(),
        ))
    })
    .await;
    if let Ok((head, Some(at), git_dir)) = now
        && head == st.amend
        && at == st.at
    {
        stage_edit_stop(cx, &git_dir, &at, &st.amend, None).await;
    }
}

/// Tests: the Continue of these worktrees is cancelled right after `Restored`, before git runs.
#[cfg(test)]
pub(crate) mod test_hook {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static CANCEL: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    pub(crate) fn cancel_at(root: &Path) {
        CANCEL.lock().unwrap().push(crate::platform::fs::canonicalize(root).unwrap());
    }

    pub(crate) fn cancels(root: &Path) -> bool {
        let root = crate::platform::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let mut list = CANCEL.lock().unwrap();
        let hit = list.iter().position(|p| *p == root);
        hit.map(|i| list.remove(i)).is_some()
    }
}

#[cfg(test)]
mod tests;

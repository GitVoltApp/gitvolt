//! A WIP list's part of some paths' changes (`StashPart`): Unstaged's push keeps the staged
//! part staged (`keep_staged`); Staged's stash is built here (`push_staged`).

use super::merge::{Change, Clash, TempIndex, files_now, merged, move_files, write_files};
use super::objects::{
    changes, commit_like, message as message_of, pairs, parents, tree_of, write_commits, write_trees,
};
use super::seen::Seen;
use super::{Bytes, StashPart, drop_at, nul_bytes, within};
use crate::error::{GbError, GbErrorKind, gix_err};
use crate::events::ChangeKind;
use crate::journal::StashMove;
use crate::write::WriteCx;
use std::path::Path;

/// An Unstaged part: git's push took the files' staged changes too (its `-- <paths>` resets them
/// to HEAD); they're checked out again from the stash's index part (it holds them, verified),
/// staged and in the files, their permission bits kept (`bits`). A staged deletion put back in
/// the index before the push (`gone`) is deleted again instead: git's own index part, kept when
/// narrowing fails, has that file. The stash holds them as its index part, which a Pop finds
/// staged already (`Route::Rebased`): it brings back the unstaged changes only.
pub(super) async fn keep_staged(
    cx: &mut WriteCx<'_>,
    stash: &str,
    staged: &[Change],
    gone: &[Bytes],
    bits: &[(Bytes, u32)],
) -> Result<(), GbError> {
    let paths: Vec<Bytes> = staged.iter().map(|(p, _)| p.clone()).filter(|p| !gone.contains(p)).collect();
    if !paths.is_empty() {
        let index = format!("{stash}^2");
        let inv = cx
            .git_stash(["checkout", "--no-overlay", index.as_str(), "--pathspec-from-file=-", "--pathspec-file-nul"])
            .env("GIT_LITERAL_PATHSPECS", "1")
            .stdin(nul_bytes(&paths));
        cx.run_git(inv).await?;
        keep_bits(cx.root, bits);
    }
    if !gone.is_empty() {
        // git's cleanup wrote HEAD's file back: `rm` (no `-f`) deletes it only while it's HEAD's.
        let inv = cx
            .git_stash(["rm", "-q", "--ignore-unmatch", "--pathspec-from-file=-", "--pathspec-file-nul"])
            .env("GIT_LITERAL_PATHSPECS", "1")
            .stdin(nul_bytes(gone));
        cx.run_git(inv).await?;
    }
    Ok(())
}

/// Each file's permission bits, read before it's written again: git writes a file anew with the
/// default ones, and a 0600 file must stay 0600.
pub(super) fn bits_of(root: &Path, paths: &[Bytes]) -> Vec<(Bytes, u32)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        paths
            .iter()
            .filter_map(|p| {
                let m = std::fs::symlink_metadata(root.join(crate::platform::osstr::from_bytes(p))).ok()?;
                m.is_file().then(|| (p.clone(), m.permissions().mode() & 0o7777))
            })
            .collect()
    }
    #[cfg(not(unix))]
    {
        let _ = (root, paths);
        Vec::new()
    }
}

/// `bits_of`'s bits back on the files still there, but for the exec bit git wrote (a staged
/// mode change taken out or put back): best effort, each failure logged.
pub(super) fn keep_bits(root: &Path, bits: &[(Bytes, u32)]) {
    #[cfg(unix)]
    for (p, was) in bits {
        use std::os::unix::fs::PermissionsExt;
        let path = root.join(crate::platform::osstr::from_bytes(p));
        let Ok(m) = std::fs::symlink_metadata(&path) else { continue };
        if !m.is_file() {
            continue;
        }
        let now = m.permissions().mode() & 0o7777;
        let want = match (now & 0o111 != 0, was & 0o111 != 0) {
            (exec, had) if exec == had => *was,
            (true, _) => was | ((was & 0o444) >> 2),
            (false, _) => was & !0o111,
        };
        if want != now
            && let Err(e) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(want))
        {
            tracing::warn!(target: "gitvolt_core::write", "keeping the permissions of {}: {e}", path.display());
        }
    }
    #[cfg(not(unix))]
    let _ = (root, bits);
}

/// A Staged part: git's `stash push --staged -- <paths>` records the whole index and takes all
/// of it out of the files (as a patch, whose hunks may land on other lines), so it's built here,
/// of the scope only: the stash's index and worktree parts are the scope's staged changes, on
/// HEAD; each file is merged from its staged version to HEAD's, keeping its unstaged edits, and
/// unstaged. Every file is merged before anything changes: a clash refuses, nothing stashed.
/// The commits' identity and message are those of git's `stash create`, run first. `seen`: the
/// status just read; what it says of HEAD and the index is checked against what git then stashes.
pub(super) async fn push_staged(
    cx: &mut WriteCx<'_>,
    message: &str,
    scope: &[Bytes],
    seen: &Seen,
) -> Result<Option<(String, String)>, GbError> {
    #[cfg(test)]
    super::tests::meanwhile(cx.root, super::tests::When::Read);
    let head = gix::open(cx.root).map_err(gix_err)?.head_commit().ok().map(|c| c.id.to_string());
    let Some(head) = head else {
        return Err(GbError::new(GbErrorKind::InvalidInput, "You do not have the initial commit yet"));
    };
    if seen.unmerged {
        return Err(GbError::new(GbErrorKind::InvalidInput, "Resolve the conflicted files first"));
    }
    // git's stash refuses one, and there'd be no file for its content to stay in.
    if let Some(p) = seen.intended.iter().find(|p| within(p, scope)) {
        return Err(refusal(seen, p, true, false, Clash::Whole));
    }
    let both = seen.staged_in(scope);
    if both.is_empty() {
        return Ok(None);
    }
    let staged = seen.index_in(scope);
    let paths: Vec<Bytes> = staged.iter().map(|(p, _)| p.clone()).collect();
    // Each file without its staged part: merged from the staged version to HEAD's.
    let temp = TempIndex::new(cx)?;
    let files = files_now(cx, &temp, &paths).await?;
    let mut left: Vec<Change> = Vec::new();
    for (p, h, s) in &both {
        match merged(cx, files.get(p), s.as_ref(), h.as_ref()).await? {
            Ok(e) => left.push((p.clone(), e)),
            Err(clash) => return Err(refusal(seen, p, s.is_some(), h.is_some(), clash)),
        }
    }

    // The stash's tree, and the files' move (`write_files`): the whole index's staged changes on HEAD, with the
    // files as they are now, then as they're left.
    let on_index = |files: &[Change]| {
        let index = seen.staged.iter().map(|(p, _, s)| (p.clone(), s.clone()));
        index.chain(files.iter().cloned()).collect::<Vec<Change>>()
    };
    let now: Vec<Change> = paths.iter().map(|p| (p.clone(), files.get(p).cloned())).collect();
    let (from, to) = (on_index(&now), on_index(&left));
    let on = head.as_str();
    let trees = [(on, staged.iter().collect()), (on, from.iter().collect()), (on, to.iter().collect())];
    let trees = write_trees(cx, &trees).await?;
    let [tree, from, to] = trees.as_slice() else { return Err(GbError::other("the stash's trees aren't all there")) };

    // git's own stash commit, never stored: the identity and dates git chooses (its fallback
    // one too), and its message. Its base and its index part are checked to be what was read: HEAD
    // or the index may have changed meanwhile.
    #[cfg(test)]
    super::tests::meanwhile(cx.root, super::tests::When::Stash);
    let created = cx.run_git(cx.git(["stash", "create", message])).await?;
    let created = String::from_utf8_lossy(&created.stdout).trim().to_string();
    if created.is_empty() {
        // git found nothing to stash: what was staged is gone.
        return Err(GbError::stale("The staged files changed during the stash; nothing was stashed"));
    }
    let (i_commit, stash, subject) = {
        let repo = cx.objects()?;
        let index = match parents(&repo, &created)?.as_slice() {
            [h, i, ..] if *h == head => i.clone(),
            _ => return Err(GbError::stale("HEAD moved during the stash; nothing was stashed")),
        };
        // HEAD's side too: the files were merged towards the one the status read.
        let held = pairs(&repo, &head, &index)?;
        if held.into_iter().filter(|(p, _, _)| within(p, scope)).collect::<Vec<_>>() != both {
            return Err(GbError::stale("The staged files changed during the stash; nothing was stashed"));
        }
        let i = commit_like(&repo, &index, tree, &[&head])?;
        let w = commit_like(&repo, &created, tree, &[&head, &i.id])?;
        let full = message_of(&repo, &created)?;
        (i, w, full.trim().lines().next().unwrap_or_default().trim().to_string())
    };
    write_commits(cx, &[&i_commit, &stash]).await?;
    let (i_commit, stash) = (i_commit.id, stash.id);
    {
        // Read back from what git stored.
        let repo = cx.objects()?;
        if changes(&repo, &head, &i_commit)? != staged
            || tree_of(&repo, &stash)? != *tree
            || parents(&repo, &stash)? != [head.as_str(), i_commit.as_str()]
        {
            return Err(GbError::other(format!(
                "the stash {stash} doesn't hold the staged changes; nothing was stashed"
            )));
        }
    }

    let inv = cx.git_stash(["stash", "store", "-m", subject.as_str(), stash.as_str()]);
    cx.run_git(inv).await?;
    cx.touch(ChangeKind::Stash);
    // From here a failure puts back what changed and drops the stash: nothing is stashed.
    if let Err(e) = move_files(cx, &temp, &left, from, to).await {
        unstash(cx, &stash).await;
        return Err(GbError {
            message: format!(
                "The staged changes couldn't be taken out of the files ({}); nothing was stashed",
                e.message
            ),
            ..e
        });
    }
    cx.partial = true;
    cx.touch(ChangeKind::Worktree);
    if let Err(e) = unstage(cx, &paths).await {
        match write_files(cx, &temp, &now).await {
            Ok(()) => unstash(cx, &stash).await,
            // Both are in the stash: the files' unstaged edits, the index its staged changes.
            Err(put) => {
                tracing::warn!(target: "gitvolt_core::write", "putting the staged changes back in the files: {put}");
                cx.record_stash(StashMove {
                    oid: stash,
                    message: subject,
                    created: true,
                    without_index: false,
                    paths: None,
                    part: Some(StashPart::Staged),
                    added: None,
                })?;
                return Err(GbError {
                    message: format!(
                        "The staged changes are stashed and out of the files, but still staged ({}): unstage them, or Undo",
                        e.message
                    ),
                    ..e
                });
            }
        }
        return Err(GbError {
            message: format!("The staged changes couldn't be unstaged ({}); nothing was stashed", e.message),
            ..e
        });
    }
    cx.touch(ChangeKind::Index);
    Ok(Some((stash, subject)))
}

/// Why a Staged part's file refuses, as the user sees it. `staged`/`in_head`: the file is in the
/// index / in HEAD.
fn refusal(seen: &Seen, path: &[u8], staged: bool, in_head: bool, clash: Clash) -> GbError {
    let name = String::from_utf8_lossy(path);
    let why = match clash {
        Clash::Lines => format!("{name} has unstaged edits on or next to the same lines"),
        Clash::Binary => format!("{name} is a binary file with unstaged edits"),
        Clash::Link => format!("{name} is a symbolic link with an unstaged change"),
        Clash::Kind => format!("{name} has an unstaged change between a file and a symbolic link"),
        Clash::Submodule => {
            return GbError::new(
                GbErrorKind::Conflict,
                format!("Can't stash the staged changes alone: {name} is a submodule. Nothing was stashed"),
            );
        }
        Clash::Whole if !staged => format!("{name} is staged as deleted, but there's a file there again"),
        Clash::Whole if !in_head => {
            // A rename's new side, or a new file: the edits would have no file to stay in.
            let renamed = seen.renames.iter().any(|(_, to)| to == path);
            let what = if renamed { "renamed" } else { "a new file" };
            format!("{name} is {what} with unstaged edits, which would have no file to stay in")
        }
        Clash::Whole => format!("{name} is deleted, unstaged"),
    };
    GbError::new(
        GbErrorKind::Conflict,
        format!(
            "Can't stash the staged changes alone: {why}. Stash its unstaged changes first, or stage them. Nothing was stashed"
        ),
    )
}

/// `git reset -q -- <paths>`, retrying a moment on another process's `index.lock`.
async fn unstage(cx: &mut WriteCx<'_>, paths: &[Bytes]) -> Result<(), GbError> {
    for tries in 1.. {
        let inv = cx
            .git_stash(["reset", "-q", "--pathspec-from-file=-", "--pathspec-file-nul"])
            .env("GIT_LITERAL_PATHSPECS", "1")
            .stdin(nul_bytes(paths));
        match cx.run_git(inv).await {
            Ok(_) => return Ok(()),
            Err(_) if tries < 5 => tokio::time::sleep(std::time::Duration::from_millis(100 * tries)).await,
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// The stash `oid` just stored goes again (on top, checked); one that stays is only logged.
async fn unstash(cx: &mut WriteCx<'_>, oid: &str) {
    if let Err(e) = drop_at(cx, 0, oid, false).await {
        tracing::warn!(target: "gitvolt_core::write", "the stash {oid} stays listed: {e}");
    }
}

/// Stages `gone`'s deletions again, retrying a moment on another process's `index.lock`.
pub(super) async fn stage_deletions(cx: &mut WriteCx<'_>, gone: &[Bytes]) -> Result<(), GbError> {
    for tries in 1.. {
        let inv = cx
            .git_stash(["rm", "--cached", "-q", "--ignore-unmatch", "--pathspec-from-file=-", "--pathspec-file-nul"])
            .env("GIT_LITERAL_PATHSPECS", "1")
            .stdin(nul_bytes(gone));
        match cx.run_git(inv).await {
            Ok(_) => return Ok(()),
            Err(_) if tries < 5 => tokio::time::sleep(std::time::Duration::from_millis(100 * tries)).await,
            Err(e) => {
                let names: Vec<_> = gone.iter().map(|p| String::from_utf8_lossy(p)).collect();
                return Err(GbError {
                    message: format!(
                        "The deletion of {} is no longer staged; stage it again ({})",
                        names.join(", "),
                        e.message
                    ),
                    ..e
                });
            }
        }
    }
    unreachable!()
}

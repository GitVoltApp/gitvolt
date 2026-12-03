//! A WIP list's part of some paths' changes (`StashPart`): Unstaged's push keeps the staged
//! part staged (`keep_staged`); Staged's stash is built here (`push_staged`).

use super::merge::{
    Change, Clash, Pair, TempIndex, changes, commit_like, files_now, merged, pairs, tree_with, write_files,
};
use super::{Bytes, StashPart, drop_at, nul_bytes, raw_names, read_text, within};
use crate::error::{GbError, GbErrorKind};
use crate::events::ChangeKind;
use crate::git::{GitCli, GitInvocation};
use crate::journal::StashMove;
use crate::write::WriteCx;
use std::ffi::OsString;
use std::path::Path;

/// The files under `scope` with unstaged changes, and its untracked files (`stash -u`'s).
pub(super) async fn unstaged_in(cli: &GitCli, root: &Path, scope: &[Bytes]) -> Result<Vec<Bytes>, GbError> {
    let read = async |args: &[&str]| {
        let args: Vec<OsString> = args
            .iter()
            .map(OsString::from)
            .chain(scope.iter().map(|p| crate::platform::osstr::from_vec(p.clone())))
            .collect();
        let out = cli.run(GitInvocation::new(root, args).env("GIT_LITERAL_PATHSPECS", "1")).await?;
        Ok::<_, GbError>(
            out.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()).map(<[u8]>::to_vec).collect::<Vec<_>>(),
        )
    };
    // `diff`, not `diff-files`: a file whose stat alone changed isn't listed.
    let mut out = read(&["diff", "--name-only", "-z", "--no-renames", "--no-ext-diff", "--no-color", "--"]).await?;
    out.extend(read(&["ls-files", "-o", "--exclude-standard", "-z", "--"]).await?);
    out.retain(|p| within(p, scope));
    out.sort();
    out.dedup();
    Ok(out)
}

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
/// The commits' identity and message are those of git's `stash create`, run first.
pub(super) async fn push_staged(
    cx: &mut WriteCx<'_>,
    message: &str,
    scope: &[Bytes],
) -> Result<Option<(String, String)>, GbError> {
    let (cli, root) = (&cx.api.cli, cx.root);
    let Ok(head) = read_text(cli, root, &["rev-parse", "--verify", "-q", "HEAD^{commit}"]).await else {
        return Err(GbError::new(GbErrorKind::InvalidInput, "You do not have the initial commit yet"));
    };
    if !raw_names(cli, root, &["ls-files", "-u", "-z"]).await?.is_empty() {
        return Err(GbError::new(GbErrorKind::InvalidInput, "Resolve the conflicted files first"));
    }
    let both: Vec<Pair> = pairs(cli, root, &["diff-index", "--cached", "-r", "-z", "--no-renames", &head])
        .await?
        .into_iter()
        .filter(|(p, _, _)| within(p, scope))
        .collect();
    if both.is_empty() {
        return Ok(None);
    }
    let staged: Vec<Change> = both.iter().map(|(p, _, s)| (p.clone(), s.clone())).collect();
    let paths: Vec<Bytes> = staged.iter().map(|(p, _)| p.clone()).collect();
    let tree = tree_with(cx, &head, &staged.iter().collect::<Vec<_>>()).await?;
    // Each file without its staged part: merged from the staged version to HEAD's.
    let temp = TempIndex::new(cx)?;
    let files = files_now(cx, &temp, &paths).await?;
    let mut left: Vec<Change> = Vec::new();
    for (p, h, s) in &both {
        match merged(cx, files.get(p), s.as_ref(), h.as_ref()).await? {
            Ok(e) => left.push((p.clone(), e)),
            Err(clash) => return Err(refusal(cx, p, s.is_some(), h.is_some(), clash).await),
        }
    }

    // git's own stash commit, never stored: the identity and dates git chooses (its fallback
    // one too), and its message. Its index part is checked to be what was read.
    let (cli, root) = (&cx.api.cli, cx.root);
    let created = cx.run_git(cx.git(["stash", "create", message])).await?;
    let created = String::from_utf8_lossy(&created.stdout).trim().to_string();
    let parents = read_text(cli, root, &["show", "-s", "--format=%P", &created]).await?;
    let index = match parents.split(' ').collect::<Vec<_>>().as_slice() {
        [h, i, ..] if *h == head => i.to_string(),
        _ => return Err(GbError::stale("HEAD moved during the stash; nothing was stashed")),
    };
    let diff = async |to: &str| changes(cli, root, &["diff-tree", "-r", "-z", "--no-renames", &head, to]).await;
    if diff(&index).await?.into_iter().filter(|(p, _)| within(p, scope)).collect::<Vec<_>>() != staged {
        return Err(GbError::stale("The staged files changed during the stash; nothing was stashed"));
    }
    let i_commit = commit_like(cx, &index, &tree, &[&head]).await?;
    let stash = commit_like(cx, &created, &tree, &[&head, &i_commit]).await?;
    let w_parents = read_text(cli, root, &["show", "-s", "--format=%P", &stash]).await?;
    let w_tree = read_text(cli, root, &["rev-parse", &format!("{stash}^{{tree}}")]).await?;
    if diff(&i_commit).await? != staged || w_tree != tree || w_parents != format!("{head} {i_commit}") {
        return Err(GbError::other(format!("the stash {stash} doesn't hold the staged changes; nothing was stashed")));
    }
    let full = read_text(cli, root, &["show", "-s", "--format=%B", &created]).await?;
    let subject = full.lines().next().unwrap_or_default().trim().to_string();

    let inv = cx.git_stash(["stash", "store", "-m", subject.as_str(), stash.as_str()]);
    cx.run_git(inv).await?;
    cx.touch(ChangeKind::Stash);
    // From here a failure puts back what changed and drops the stash: nothing is stashed.
    if let Err(e) = write_files(cx, &temp, &left).await {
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
        let back: Vec<Change> = paths.iter().map(|p| (p.clone(), files.get(p).cloned())).collect();
        match write_files(cx, &temp, &back).await {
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
async fn refusal(cx: &WriteCx<'_>, path: &[u8], staged: bool, in_head: bool, clash: Clash) -> GbError {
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
            let listed =
                raw_names(&cx.api.cli, cx.root, &["diff-index", "--cached", "-M", "--name-status", "-z", "HEAD"])
                    .await
                    .unwrap_or_default();
            // `<status>`, `<path>`, and a rename's (or copy's) new path.
            let (mut it, mut renamed) = (listed.iter(), false);
            while let (Some(status), Some(_)) = (it.next(), it.next()) {
                if status.starts_with(b"R") || status.starts_with(b"C") {
                    renamed |= it.next().is_some_and(|to| to == path) && status.starts_with(b"R");
                }
            }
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

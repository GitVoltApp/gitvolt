//! The undo and redo of a push, a pop, a drop or an add (`UndoKind::Stash`).

use super::add::{add, undo_add};
use super::apply::{NO_AFTER, apply};
use super::push::{push, relist};
use super::{drop_oid, read_text, stash_paths, subject_of, user_message};
use crate::error::{GbError, GbErrorKind};
use crate::events::ChangeKind;
use crate::git::GitInvocation;
use crate::journal::{JournalEntry, StashMove, snapshot};
use crate::write::{WriteCx, precheck};

/// `git stash store -m <subject> <oid>`: the stash returns at the top of the list.
pub(super) async fn store(cx: &mut WriteCx<'_>, m: &StashMove) -> Result<(), GbError> {
    let inv = cx.git(["stash", "store", "-m", m.message.as_str(), m.oid.as_str()]);
    cx.run_git(inv).await?;
    cx.touch(ChangeKind::Stash);
    Ok(())
}

/// Edits the entry being undone or redone (an undo is a write of its own, without an entry).
pub(super) fn edit(cx: &mut WriteCx<'_>, id: u64, f: impl FnOnce(&mut JournalEntry)) -> Result<(), GbError> {
    cx.journal_changed = true;
    cx.api.journal(cx.root)?.update(|j| match j.entry_mut(id) {
        Some(e) => f(e),
        None => tracing::warn!(target: "gitvolt_core::write", "journal entry {id} is gone: this edit is lost"),
    })
}

/// `UndoKind::Stash`, told apart by what the entry recorded:
/// - created: undo applies it (`--index`) and drops it; redo pushes again (the new oid);
/// - dropped, no `before`: undo stores it back; redo drops it;
/// - `before` (a pop): undo restores `before`, then stores the stash back if the pop dropped
///   it; redo pops again, snapshotting first.
///
/// `without_index`: "Apply without restoring what was staged?" was confirmed: the
/// push's undo and the pop's redo ask it as Apply does. A pop made without the index redoes
/// without it.
pub(crate) async fn undo_stash(
    cx: &mut WriteCx<'_>,
    entry: &JournalEntry,
    undo: bool,
    label: &str,
    without_index: bool,
) -> Result<(), GbError> {
    let moved = entry.stashes.first().cloned();
    match (moved, &entry.before) {
        // An add: its own stash applied and the replaced one stored back; redo adds again.
        (Some(m), _) if m.created && m.added.is_some() => {
            let replaced = entry
                .stashes
                .get(1)
                .filter(|r| !r.created)
                .ok_or_else(|| GbError::other("the replaced stash isn't recorded"))?;
            let added = m.added.as_deref().unwrap_or_default();
            if undo {
                return undo_add(cx, &m, added, replaced, without_index).await;
            }
            let (Some(paths), Some(part)) = (&m.paths, m.part) else {
                return Err(GbError::other("the added files aren't recorded"));
            };
            let full = read_text(&cx.api.cli, cx.root, &["show", "-s", "--format=%B", added]).await?;
            match add(cx, &replaced.oid, &replaced.message, user_message(&full), paths, part, Some(entry.id)).await? {
                Some(_) => Ok(()),
                None => Err(GbError::new(GbErrorKind::InvalidInput, "Nothing to stash")),
            }
        }
        // The stash itself is applied (a push of some paths too: what it holds, whatever
        // changed while it was made), with `--index` around any other staged files (`apply`).
        (Some(m), _) if m.created => {
            if undo {
                subject_of(&cx.api.cli, cx.root, &m.oid).await?;
                if apply(cx, &m.oid, !without_index).await?.is_some() {
                    return Err(GbError::new(GbErrorKind::Conflict, "The stash's changes conflict; it was kept"));
                }
                drop_oid(cx, &m.oid).await
            } else {
                // The whole message (summary and description) from the old stash commit, which
                // is still there (dangling); the reflog subject is only its first line.
                let full = cx
                    .api
                    .cli
                    .run(GitInvocation::new(cx.root, ["show", "-s", "--format=%B", m.oid.as_str()]))
                    .await
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim_end().to_string())
                    .unwrap_or_else(|_| m.message.clone());
                let message = user_message(&full).to_string();
                let Some((oid, subject)) = push(cx, &message, m.paths.as_deref(), m.part).await? else {
                    return Err(GbError::new(GbErrorKind::InvalidInput, "Nothing to stash"));
                };
                // Written ahead of the relist's drop.
                let new = |subject: String| StashMove {
                    oid: oid.clone(),
                    message: subject,
                    created: true,
                    without_index: false,
                    paths: m.paths.clone(),
                    part: m.part,
                    added: None,
                };
                edit(cx, entry.id, |e| {
                    if let Some(s) = e.stashes.first_mut() {
                        *s = new(subject.clone());
                    }
                })?;
                let now = relist(cx, &oid, &subject, &message, label).await;
                if now == subject {
                    return Ok(());
                }
                edit(cx, entry.id, |e| {
                    if let Some(s) = e.stashes.first_mut() {
                        *s = new(now);
                    }
                })
            }
        }
        (moved, Some(before)) => {
            if undo {
                // The stash goes back first, beyond a Cancel: a restore that
                // then fails or is cancelled leaves the changes in the stash, never in neither.
                // Already listed (a retried undo): not stored twice.
                if let Some(m) = &moved
                    && subject_of(&cx.api.cli, cx.root, &m.oid).await.is_err()
                {
                    let inv = cx.git_stash(["stash", "store", "-m", m.message.as_str(), m.oid.as_str()]);
                    cx.run_git(inv).await?;
                    cx.touch(ChangeKind::Stash);
                }
                snapshot::restore(&cx.snapshots(), before).await?;
                cx.touch(ChangeKind::Worktree);
                cx.touch(ChangeKind::Index);
                Ok(())
            } else {
                let m = moved.ok_or_else(|| {
                    GbError::new(GbErrorKind::InvalidInput, "That pop kept its stash; nothing to redo")
                })?;
                let oid = m.oid.clone();
                let without = without_index || m.without_index;
                subject_of(&cx.api.cli, cx.root, &oid).await?;
                let paths = stash_paths(&cx.api.cli, cx.root, &oid).await?;
                let untracked = precheck::untracked_among(&cx.api.cli, cx.root, &paths).await?;
                let snap = snapshot::create(&cx.snapshots(), label, &paths, &untracked).await?;
                if apply(cx, &oid, !without).await?.is_some() {
                    edit(cx, entry.id, |e| e.before = Some(snap))?;
                    return Err(GbError::new(GbErrorKind::Conflict, "The stash's changes conflict; it was kept"));
                }
                drop_oid(cx, &oid).await?;
                let after = snapshot::create(&cx.snapshots(), label, &snap.paths, &[]).await;
                if let Err(e) = &after {
                    tracing::warn!(target: "gitvolt_core::write", "redo {label}: the after snapshot failed: {e}");
                }
                edit(cx, entry.id, |e| {
                    e.before = Some(snap);
                    e.blocked = after.is_err().then(|| NO_AFTER.to_string());
                    e.after = after.ok();
                    if let Some(s) = e.stashes.first_mut() {
                        s.without_index = without;
                    }
                })
            }
        }
        (Some(m), None) => {
            if undo {
                store(cx, &m).await
            } else {
                drop_oid(cx, &m.oid).await
            }
        }
        (None, None) => Ok(()),
    }
}

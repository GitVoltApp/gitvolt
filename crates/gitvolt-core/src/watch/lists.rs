//! The WIP file lists a watched worktree keeps, read from its status.

use super::AbsorbedRead;
use crate::diff::wip_lists;
use crate::error::GbError;
use crate::git::GitCli;
use crate::payload::BlobSource;
use crate::snapshot::{ParsedStatus, WipCache, WipLists};
use crate::status::status_raw_refreshing;
use crate::write::queue::RefreshPermit;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;
use tokio::time::Instant;

/// Computes a watched worktree's WIP file lists and keeps them: a `fileList` for a covered
/// worktree whose lists aren't kept yet (they're computed lazily: `ready` never waits for
/// numstat). From the status the watcher last read (its first pass, say), which is current
/// while it covers the worktree, else from a status read now. Stamped as that read, so it
/// never replaces newer lists.
pub(crate) async fn read_and_keep_lists(
    handle: &gix::ThreadSafeRepository,
    cli: &GitCli,
    wip: &WipCache,
    root: &Path,
) -> Result<WipLists, GbError> {
    let (stamp, parsed) = match wip.kept(root) {
        Some(kept) => kept,
        None => {
            let read = wip.read_status(cli, root, wip.now(), true).await?;
            (read.stamp, read.parsed)
        }
    };
    let permit = wip.refresh_permit();
    keep_lists(handle, cli, wip, root, stamp, &parsed, permit.as_ref()).await
}

/// `read_and_keep_lists` after a write, under its lock, from a status of its own: the write's
/// own reads may refresh the index (nothing else of GitVolt's writes meanwhile). The status is
/// handed back for the watcher to absorb (`WatchHold::absorb`).
pub(crate) async fn keep_lists_after_write(
    handle: &gix::ThreadSafeRepository,
    cli: &GitCli,
    wip: &WipCache,
    root: &Path,
    write: &crate::write::queue::WriteGuard,
) -> Result<(WipLists, AbsorbedRead), GbError> {
    let permit = RefreshPermit::Writer(write);
    let stamp = wip.stamp();
    let started = Instant::now();
    let index = wip.index_digests.read(root).await;
    let parsed = Arc::new(ParsedStatus::new(&status_raw_refreshing(cli, root, Some(&permit)).await?));
    wip.put_parsed(root, stamp, parsed.clone());
    let lists = keep_lists(handle, cli, wip, root, stamp, &parsed, Some(&permit)).await?;
    let digest = lists.digest;
    Ok((lists, AbsorbedRead { digest, parsed, index, started }))
}

/// The lists from status `parsed` (read under `stamp`), kept.
async fn keep_lists(
    handle: &gix::ThreadSafeRepository,
    cli: &GitCli,
    wip: &WipCache,
    root: &Path,
    stamp: u64,
    parsed: &ParsedStatus,
    permit: Option<&RefreshPermit<'_>>,
) -> Result<WipLists, GbError> {
    let (staged, unstaged) = wip_lists(handle, cli, root, parsed.entries.clone(), &HashMap::new(), permit).await?;
    let lists = WipLists::new(stamp, parsed.entry.digest, staged, unstaged);
    wip.put_lists(root, lists.clone());
    Ok(lists)
}

/// The line counts of `lists`' untracked files (unstaged additions with no old side, read from
/// the worktree) not in `written`: `wip_lists` reuses them.
pub(super) fn untracked_counts(lists: &WipLists, written: Option<&BTreeSet<String>>) -> HashMap<String, Option<u32>> {
    lists
        .unstaged
        .files
        .iter()
        .filter(|f| f.status == "A" && f.old == BlobSource::Absent && matches!(f.new, BlobSource::Worktree { .. }))
        .filter(|f| written.is_none_or(|w| !w.contains(&f.path)))
        .map(|f| (f.path.clone(), f.additions))
        .collect()
}

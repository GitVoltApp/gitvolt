//! The graph's walk over gix: `gitvolt_graph::walk`'s order (newest committer date first, then a
//! date-priority topological fix-up), each commit read and parsed in process.

use crate::commit::parse_commit;
use crate::error::{GbError, gix_err};
use crate::graph::{to_gix, to_oid};
use crate::message_refs::parse_message_refs;
pub use gitvolt_graph::{CommitMeta, Oid, WalkOptions, WalkResult};
use std::collections::HashMap;
use std::sync::Arc;

/// Commits already read and decoded, by id. Commits are immutable, so an entry never goes stale.
pub type CommitStore = HashMap<Oid, Arc<CommitMeta>>;

fn load(repo: &gix::Repository, id: Oid) -> Result<Option<CommitMeta>, GbError> {
    let gid = to_gix(id);
    if !repo.has_object(gid) {
        return Ok(None);
    }
    let obj = repo.find_object(gid).map_err(gix_err)?;
    if obj.kind != gix::object::Kind::Commit {
        return Ok(None);
    }
    let c = parse_commit(&obj.data)?;
    Ok(Some(CommitMeta {
        id,
        parents: c.parents.into_iter().map(to_oid).collect(),
        author_name: c.author.name,
        author_email: c.author.email,
        author_time: c.author.time,
        committer_time: c.committer.time,
        mr_refs: parse_message_refs(&c.message),
        summary: c.summary,
        body: c.body,
    }))
}

pub fn walk(repo: &gix::Repository, tips: &[Oid], opts: &WalkOptions) -> Result<WalkResult, GbError> {
    gitvolt_graph::walk(tips, opts, |id| load(repo, id))
}

/// `walk`, reading each commit from `store` before the object database; and every commit this
/// walk loaded (its window and the frontier below it), the next walk's store. A walk from tips
/// that moved a little decodes only the commits that are new to it.
pub fn walk_stored(
    repo: &gix::Repository,
    tips: &[Oid],
    opts: &WalkOptions,
    store: &CommitStore,
) -> Result<(WalkResult, CommitStore), GbError> {
    let mut loaded = CommitStore::with_capacity(store.len().max(opts.limit));
    let walked = gitvolt_graph::walk(tips, opts, |id| {
        let c = match store.get(&id) {
            Some(c) => c.clone(),
            None => match load(repo, id)? {
                Some(c) => Arc::new(c),
                None => return Ok::<_, GbError>(None),
            },
        };
        let meta = CommitMeta::clone(&c);
        loaded.insert(id, c);
        Ok(Some(meta))
    })?;
    Ok((walked, loaded))
}

/// `gitvolt_graph::walk_by_date` over this repository: the collection order find sizes windows by.
pub fn walk_by_date(
    repo: &gix::Repository,
    tips: &[Oid],
    opts: &WalkOptions,
) -> Result<(Vec<CommitMeta>, bool), GbError> {
    gitvolt_graph::walk_by_date(tips, opts, |id| load(repo, id))
}

#[cfg(test)]
mod tests;

//! Find in the graph: message and SHA over the loaded window (in memory), path
//! search through a lazily built path index (each commit's tree diffed against its first parent,
//! rename detection off), hashes outside the window (`locateCommit`), and "Search older history".
//!
//! Every `graph` request replaces the repo's `FindSnapshot` (`RepoHandle::snapshot`). A new
//! snapshot's path index is built on its first path query, reusing the previous index's entries
//! for the commits both windows hold: a refresh or a deeper window diffs only the new commits.

use crate::api::Api;
use crate::error::{GbError, GbErrorKind};
use crate::git::GitInvocation;
use crate::graph::{Oid, to_oid};
use crate::refs::read_refs;
use crate::snapshot::graph_tips;
use crate::walk::{WalkOptions, walk_by_date};
use crate::worktree::list_worktrees;
use gix::ObjectId;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use tokio::sync::OnceCell;
use ts_rs::TS;

/// How deep `locateCommit` walks for a hash outside the window.
pub const LOCATE_LIMIT: usize = 10_000;
/// The most "Search older history" lists.
const HISTORY_MAX: usize = 200;
/// The shortest query the path index answers.
pub const PATH_MIN_CHARS: usize = 2;
/// The shortest hex query matched as a SHA prefix.
const SHA_MIN_CHARS: usize = 4;
/// The path index build's object cache.
const OBJECT_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// One `graph` window's searchable state: its commits in walk order, each one's lowercased full
/// message, and the path index once a path query has asked for it.
pub struct FindSnapshot {
    pub ids: Arc<[ObjectId]>,
    pub texts: Vec<Arc<str>>,
    paths: OnceCell<Arc<PathIndex>>,
    /// The previous window's index (and its commits), reused by this one's build. Kept (cloned,
    /// not taken) while that build runs, so a refresh meanwhile seeds its own snapshot from it
    /// too; dropped once this snapshot's index is built (a successor then seeds from that).
    seed: Mutex<Option<Seed>>,
}

#[derive(Clone)]
struct Seed {
    ids: Arc<[ObjectId]>,
    index: Arc<PathIndex>,
}

impl FindSnapshot {
    /// `pairs`: each walked commit and its lowercased message (`build_graph_with_text`).
    /// `prev`: the snapshot this one replaces, whose path index (built, or still seeded) it reuses.
    pub fn new(pairs: crate::snapshot::WindowTexts, prev: Option<&FindSnapshot>) -> Self {
        let (ids, texts): (Vec<ObjectId>, Vec<Arc<str>>) = pairs.into_iter().unzip();
        let seed = prev.and_then(|p| match p.paths.get() {
            Some(index) => Some(Seed { ids: p.ids.clone(), index: index.clone() }),
            None => p.seed.lock().expect("seed poisoned").clone(),
        });
        Self { ids: ids.into(), texts, paths: OnceCell::new(), seed: Mutex::new(seed) }
    }

    /// The path index, if a path query has built it.
    pub fn path_index(&self) -> Option<&Arc<PathIndex>> {
        self.paths.get()
    }

    /// What this snapshot's index build starts from: a copy of the seed, which stays in place.
    fn build_seed(&self) -> Option<Seed> {
        self.seed.lock().expect("seed poisoned").clone()
    }
}

/// Every loaded commit's changed paths (against its first parent; a root commit: all its files),
/// lowercased and interned: each path is stored once, and commits hold indexes into `paths`.
pub struct PathIndex {
    /// Each path once: `intern` holds the same allocations.
    paths: Vec<Arc<str>>,
    intern: HashMap<Arc<str>, u32>,
    /// Aligned with the snapshot's `ids`.
    by_commit: Vec<Vec<u32>>,
    /// How many commits this build diffed (the rest came from the seed).
    diffed: usize,
    /// The last query matched and the paths it hit: a query holding it (typing on) checks only
    /// those.
    last: Mutex<Option<(String, Arc<[u32]>)>>,
}

impl PathIndex {
    /// Indexes `ids`, taking the entries of the commits `seed` already holds from it.
    fn build(repo: &gix::Repository, ids: &[ObjectId], seed: Option<&Seed>) -> Self {
        // Consecutive commits share most trees (a commit's parent tree is usually the next
        // commit's own): an object cache saves re-reading and re-inflating them.
        let mut repo = repo.clone();
        repo.object_cache_size_if_unset(OBJECT_CACHE_BYTES);
        let repo = &repo;
        let mut paths = seed.map(|s| s.index.paths.clone()).unwrap_or_default();
        let mut intern = seed.map(|s| s.index.intern.clone()).unwrap_or_default();
        let prev: HashMap<ObjectId, &Vec<u32>> =
            seed.map(|s| s.ids.iter().copied().zip(&s.index.by_commit).collect()).unwrap_or_default();
        let mut state = gix::diff::tree::State::default();
        let mut diffed = 0;
        let by_commit = ids
            .iter()
            .map(|id| {
                if let Some(entry) = prev.get(id) {
                    return (*entry).clone();
                }
                diffed += 1;
                // A fresh recorder per commit: one carries its path stack over from the last diff.
                let mut recorder = gix::diff::tree::Recorder::default();
                if let Err(e) = changed_paths(repo, *id, &mut state, &mut recorder) {
                    tracing::warn!("path index: no diff for {id}: {e}");
                }
                let mut mine: Vec<u32> = recorder
                    .records
                    .iter()
                    .filter_map(|ch| {
                        use gix::diff::tree::recorder::Change as C;
                        let (path, mode) = match ch {
                            C::Addition { path, entry_mode, .. }
                            | C::Deletion { path, entry_mode, .. }
                            | C::Modification { path, entry_mode, .. } => (path, entry_mode),
                        };
                        (!mode.is_tree()).then(|| {
                            let p = String::from_utf8_lossy(path).to_lowercase();
                            match intern.get(p.as_str()) {
                                Some(&i) => i,
                                None => {
                                    let i = paths.len() as u32;
                                    let p: Arc<str> = p.into();
                                    paths.push(p.clone());
                                    intern.insert(p, i);
                                    i
                                }
                            }
                        })
                    })
                    .collect();
                mine.sort_unstable();
                mine.dedup();
                mine
            })
            .collect();
        Self { paths, intern, by_commit, diffed, last: Mutex::default() }
    }

    /// Positions (in the snapshot's commits) whose changed paths contain `q_lower`. A path
    /// holding `q_lower` holds any part of it, so when the last query is one, only its hits are
    /// checked. Scans every path otherwise: call it off the runtime.
    pub fn matching(&self, q_lower: &str) -> Vec<usize> {
        let last = self.last.lock().expect("last poisoned").clone();
        let holds = |i: &u32| self.paths[*i as usize].contains(q_lower);
        let hits: Arc<[u32]> = match last.filter(|(q, _)| q_lower.contains(q.as_str())) {
            Some((_, before)) => before.iter().copied().filter(holds).collect(),
            None => (0..self.paths.len() as u32).filter(holds).collect(),
        };
        let mut hit = vec![false; self.paths.len()];
        for &i in hits.iter() {
            hit[i as usize] = true;
        }
        *self.last.lock().expect("last poisoned") = Some((q_lower.to_string(), hits));
        self.by_commit
            .iter()
            .enumerate()
            .filter(|(_, ps)| ps.iter().any(|&i| hit[i as usize]))
            .map(|(c, _)| c)
            .collect()
    }

    /// How many commits this index's build diffed itself.
    pub fn diffed(&self) -> usize {
        self.diffed
    }
}

/// Records `id`'s changes against its first parent (the empty tree for a root commit) into
/// `recorder`, rename detection off.
fn changed_paths(
    repo: &gix::Repository,
    id: ObjectId,
    state: &mut gix::diff::tree::State,
    recorder: &mut gix::diff::tree::Recorder,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let commit = repo.find_commit(id)?;
    let tree = repo.find_tree(commit.tree_id()?)?;
    let parent = match commit.parent_ids().next() {
        Some(p) => repo.find_tree(repo.find_commit(p.detach())?.tree_id()?)?,
        None => repo.empty_tree(),
    };
    let kind = id.kind();
    gix::diff::tree(
        gix::objs::TreeRefIter::from_bytes(&parent.data, kind),
        gix::objs::TreeRefIter::from_bytes(&tree.data, kind),
        state,
        &repo.objects,
        recorder,
    )?;
    Ok(())
}

/// Whether `oid`'s hex form starts with `q` (lowercase hex digits), without formatting it.
fn hex_prefix(oid: &ObjectId, q: &[u8]) -> bool {
    let bytes = oid.as_bytes();
    q.len() <= bytes.len() * 2
        && q.iter().enumerate().all(|(i, &c)| {
            let b = bytes[i / 2];
            let nibble = if i % 2 == 0 { b >> 4 } else { b & 0xf };
            char::from_digit(u32::from(nibble), 16) == Some(c as char)
        })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LocateResult {
    pub found: bool,
    /// The commit window that includes the commit; `null` when it's already loaded (or not found).
    pub limit: Option<u32>,
    /// The commit's full id (a short hash resolves to it), found or not (deeper than the walk, or
    /// on no ref the graph shows); `null` when ambiguous.
    pub id: Option<String>,
    /// A short hash more than one commit starts with: none is picked, and `found` is false.
    pub ambiguous: bool,
}

enum ByPrefix {
    One(ObjectId),
    Ambiguous,
    None,
}

/// The commit a short hex id names, once `rev_parse` gave up on it: of the objects the prefix
/// matches, only commits count (as `git rev-parse <hex>^{commit}` disambiguates).
fn commit_by_prefix(repo: &gix::Repository, hex: &str) -> ByPrefix {
    if hex.len() < SHA_MIN_CHARS || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return ByPrefix::None;
    }
    let Ok(prefix) = gix::hash::Prefix::from_hex(&hex.to_ascii_lowercase()) else {
        return ByPrefix::None;
    };
    let mut candidates = HashSet::new();
    if repo.objects.lookup_prefix(prefix, Some(&mut candidates)).is_err() {
        return ByPrefix::None;
    }
    let mut commits =
        candidates.into_iter().filter(|id| repo.find_header(*id).is_ok_and(|h| h.kind() == gix::object::Kind::Commit));
    match (commits.next(), commits.next()) {
        (Some(id), None) => ByPrefix::One(id),
        (Some(_), Some(_)) => ByPrefix::Ambiguous,
        _ => ByPrefix::None,
    }
}

/// A commit outside the loaded window that matches "Search older history".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HistoryHit {
    pub id: String,
    /// Committer time, seconds since the epoch.
    #[ts(type = "number")]
    pub time: i64,
    pub author: String,
    pub summary: String,
}

/// `q` as a literal inside a pathspec glob: wildmatch's special characters backslash-escaped.
fn glob_escape(q: &str) -> String {
    let mut out = String::with_capacity(q.len());
    for c in q.chars() {
        if matches!(c, '*' | '?' | '[' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

const LOG_FORMAT: &str = "--format=%H%x00%ct%x00%an%x00%s";

fn parse_log(out: &[u8]) -> Vec<HistoryHit> {
    String::from_utf8_lossy(out)
        .lines()
        .filter_map(|l| {
            let mut f = l.split('\0');
            Some(HistoryHit {
                id: f.next()?.to_string(),
                time: f.next()?.parse().ok()?,
                author: f.next()?.to_string(),
                summary: f.next().unwrap_or("").to_string(),
            })
        })
        .collect()
}

impl Api {
    /// The repo's current find snapshot (its last `graph` window).
    pub(crate) fn find_snapshot(&self, id: u32) -> Result<Arc<FindSnapshot>, GbError> {
        self.handle(id)?
            .snapshot
            .lock()
            .expect("snapshot poisoned")
            .clone()
            .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "load the graph before searching it"))
    }

    /// Commits in the window whose message contains `query` (case-insensitive), or, for a hex
    /// query of at least 4 characters, whose id starts with it. Graph (walk) order.
    pub(crate) fn find_text(&self, id: u32, query: &str) -> Result<Vec<String>, GbError> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Ok(vec![]);
        }
        let s = self.find_snapshot(id)?;
        let hex = q.len() >= SHA_MIN_CHARS && q.bytes().all(|b| b.is_ascii_hexdigit());
        Ok(s.ids
            .iter()
            .zip(&s.texts)
            .filter(|(oid, text)| text.contains(&q) || (hex && hex_prefix(oid, q.as_bytes())))
            .map(|(oid, _)| oid.to_string())
            .collect())
    }

    /// Commits in the window that touched a path containing `query` (case-insensitive); `[]` under
    /// 2 characters. The first call on a window builds its path index, on the blocking pool.
    pub(crate) async fn find_paths(&self, id: u32, query: &str) -> Result<Vec<String>, GbError> {
        let q = query.trim().to_lowercase();
        if q.chars().count() < PATH_MIN_CHARS {
            return Ok(vec![]);
        }
        let s = self.find_snapshot(id)?;
        let repo = self.handle(id)?.repo.clone();
        let index = s
            .paths
            .get_or_try_init(|| {
                let ids = s.ids.clone();
                let seed = s.build_seed();
                async move {
                    tokio::task::spawn_blocking(move || {
                        Arc::new(PathIndex::build(&repo.to_thread_local(), &ids, seed.as_ref()))
                    })
                    .await
                    .map_err(|e| GbError::other(format!("path index failed: {e}")))
                }
            })
            .await?;
        // Built: successors seed from `paths` now, so the previous index can go.
        s.seed.lock().expect("seed poisoned").take();
        let (index, ids) = (index.clone(), s.ids.clone());
        tokio::task::spawn_blocking(move || index.matching(&q).into_iter().map(|i| ids[i].to_string()).collect())
            .await
            .map_err(|e| GbError::other(format!("path search failed: {e}")))
    }

    /// Where `sha` is: `limit: null` if the window holds it, else the smallest window (at least
    /// the current one) that would, if that's within `LOCATE_LIMIT` commits; `found: false`
    /// beyond. Not a commit at all: `NotFound`.
    pub(crate) async fn locate_commit(&self, id: u32, sha: &str) -> Result<LocateResult, GbError> {
        let s = self.find_snapshot(id)?;
        let h = self.handle(id)?;
        let worktrees = list_worktrees(&h.workdir).await?;
        let sha = sha.trim().to_string();
        let repo = h.repo.clone();
        tokio::task::spawn_blocking(move || {
            let repo = repo.to_thread_local();
            let not_found = || GbError::new(GbErrorKind::NotFound, format!("No commit {sha}"));
            let target = match repo.rev_parse_single(format!("{sha}^{{commit}}").as_str()) {
                Ok(id) => id.detach(),
                Err(_) => match commit_by_prefix(&repo, &sha) {
                    ByPrefix::One(id) => id,
                    ByPrefix::Ambiguous => {
                        return Ok(LocateResult { found: false, limit: None, id: None, ambiguous: true });
                    }
                    ByPrefix::None => return Err(not_found()),
                },
            };
            let id = Some(target.to_string());
            if s.ids.contains(&target) {
                return Ok(LocateResult { found: true, limit: None, id, ambiguous: false });
            }
            let refs = read_refs(&repo)?;
            let stash_ids: HashSet<Oid> = refs.stashes.iter().map(|x| to_oid(x.id)).collect();
            let tips = graph_tips(refs, &worktrees);
            // The order the graph's walk collects commits in: a window of `i + 1` holds commit `i`.
            let (collected, _) =
                walk_by_date(&repo, &tips, &WalkOptions { limit: LOCATE_LIMIT, first_parent_only: stash_ids })?;
            let wanted = to_oid(target);
            Ok(match collected.iter().position(|c| c.id == wanted) {
                Some(i) => {
                    LocateResult { found: true, limit: Some((i + 1).max(s.ids.len()) as u32), id, ambiguous: false }
                }
                None => LocateResult { found: false, limit: None, id, ambiguous: false },
            })
        })
        .await
        .map_err(|e| GbError::other(format!("locate failed: {e}")))?
    }

    /// "Search older history": commits outside the window whose message contains
    /// `query` (fixed string, case-insensitive) or that touched a path containing it, newest first.
    pub(crate) async fn search_history(&self, id: u32, query: &str) -> Result<Vec<HistoryHit>, GbError> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(vec![]);
        }
        let h = self.handle(id)?;
        let s = self.find_snapshot(id)?;
        // The graph's own history: branches, remotes, tags, HEAD, every worktree's
        // HEAD and the stashes, never `--all` (notes, `refs/original`, other namespaces). A stash's
        // index and untracked-files commits aren't graph rows (only its first parent is followed),
        // so they're dropped from the results.
        let worktrees = list_worktrees(&h.workdir).await?;
        let repo = h.repo.clone();
        let (extra_tips, stash_parts) =
            tokio::task::spawn_blocking(move || -> Result<(Vec<String>, HashSet<ObjectId>), GbError> {
                let repo = repo.to_thread_local();
                let refs = read_refs(&repo)?;
                // HEAD by id, not by name: an unborn HEAD would make `log HEAD` fail.
                let mut tips: Vec<String> = refs
                    .head
                    .target
                    .into_iter()
                    .chain(worktrees.iter().filter_map(|w| w.head))
                    .map(|o| o.to_string())
                    .collect();
                let mut parts = HashSet::new();
                for st in &refs.stashes {
                    tips.push(st.id.to_string());
                    if let Ok(c) = repo.find_commit(st.id) {
                        parts.extend(c.parent_ids().skip(1).map(|p| p.detach()));
                    }
                }
                Ok((tips, parts))
            })
            .await
            .map_err(|e| GbError::other(format!("search failed: {e}")))??;
        // Up to the whole window can match too: ask for enough to still have HISTORY_MAX beyond it.
        let max = format!("-n{}", HISTORY_MAX + s.ids.len());
        let grep = format!("--grep={q}");
        let glob = format!(":(icase)*{}*", glob_escape(q));
        let mut common: Vec<&str> =
            vec!["log", "--no-show-signature", LOG_FORMAT, max.as_str(), "--branches", "--remotes", "--tags"];
        common.extend(extra_tips.iter().map(String::as_str));
        let by_msg = self
            .cli
            .run(GitInvocation::new(&h.workdir, common.iter().copied().chain(["-i", "-F", grep.as_str(), "--"])));
        let by_path = self.cli.run(GitInvocation::new(&h.workdir, common.iter().copied().chain(["--", glob.as_str()])));
        let (a, b) = tokio::join!(by_msg, by_path);
        let loaded: HashSet<ObjectId> = s.ids.iter().copied().collect();
        let skip = |hit: &HistoryHit| {
            ObjectId::from_hex(hit.id.as_bytes()).is_ok_and(|o| loaded.contains(&o) || stash_parts.contains(&o))
        };
        let mut seen = HashSet::new();
        let mut hits: Vec<HistoryHit> = parse_log(&a?.stdout)
            .into_iter()
            .chain(parse_log(&b?.stdout))
            .filter(|hit| !skip(hit) && seen.insert(hit.id.clone()))
            .collect();
        hits.sort_by_key(|x| std::cmp::Reverse(x.time));
        hits.truncate(HISTORY_MAX);
        Ok(hits)
    }
}

#[cfg(test)]
mod tests;

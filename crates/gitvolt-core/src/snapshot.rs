//! Builds the graph payload for one repository.

use crate::error::GbError;
use crate::git::GitCli;
use crate::graph::{to_gix, to_oid};
use crate::in_progress::InProgress;
use crate::payload::{FileListPayload, GraphPayload};
use crate::refs::{RepoRefs, read_refs};
use crate::status::{StatusEntry, WipCounts, parse_porcelain_v2, status_raw, summarize};
use crate::walk::{CommitStore, WalkOptions, WalkResult, walk_stored};
use crate::worktree::{Worktree, list_worktrees};
use gitvolt_graph::{
    GraphInput, HeadIn, Oid, PresetPreview, RefIn, RefsIn, RevealPayload, StashIn, ViewSpec, WorktreeIn,
};
use gix::ObjectId;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const DEFAULT_COMMIT_LIMIT: usize = 2000;

#[derive(Debug, Clone)]
pub struct BuildOptions {
    pub limit: usize,
    pub pinned_ref: Option<String>,
    /// No trunk at all (the pin setting `off`): `pinned_ref` is ignored and no default is picked.
    pub no_pin: bool,
    /// Reuse (and refresh) per-worktree status from here; `None` always runs status.
    pub wip_cache: Option<Arc<WipCache>>,
    /// Run status for every worktree even when cached (tab activation).
    pub rescan: bool,
    /// The worktree laid out as the open one: its HEAD, its WIP at row 0.
    /// `None`: the `workdir` the graph is built in.
    pub active: Option<PathBuf>,
    /// The handle's walk cache.
    pub walk_cache: Option<Arc<Mutex<Option<WalkCache>>>>,
    /// What the forge's cached data says about the remotes' forks (never a request): the default
    /// pin follows the root, and tells a fork (`default_pair`, `fork_of`).
    pub forks: ForkFacts,
    /// The branch preset to apply (`GraphInput::view`); `None` (All): the plain graph.
    pub view: Option<ViewSpec>,
    /// Each remote's tags as the last fetch listed them (`remote_tags.rs`): the tag chips' sources.
    pub remote_tags: std::sync::Arc<crate::remote_tags::Known>,
}

pub use gitvolt_graph::ForkFacts;

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            limit: DEFAULT_COMMIT_LIMIT,
            pinned_ref: None,
            no_pin: false,
            wip_cache: None,
            rescan: false,
            active: None,
            walk_cache: None,
            forks: ForkFacts::default(),
            view: None,
            remote_tags: Default::default(),
        }
    }
}

/// The last walk a handle made, reused while the tips, the window and the stash set are the same:
/// a switch of the active worktree re-lays out without walking.
/// Any other walk reads its commits from `store` first, so a HEAD that moved decodes only what's new.
pub struct WalkCache {
    key: (Vec<Oid>, usize, Vec<Oid>),
    walked: Arc<Walked>,
    /// Every commit the last walk loaded, decoded (`walk_stored`): replaced by each walk's own, so
    /// it holds one window and its frontier, never more.
    store: Arc<CommitStore>,
    /// How many walks went through this slot (the tests count them per handle: a global
    /// counter would see the walks of tests running in parallel).
    walks: usize,
}

/// A walk, and what find searches of it: each commit's lowercased full message (`summary + "\n" +
/// body`), aligned with `result.commits`.
pub(crate) struct Walked {
    pub result: WalkResult,
    pub texts: Vec<Arc<str>>,
}

impl std::fmt::Debug for WalkCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WalkCache")
            .field("tips", &self.key.0.len())
            .field("limit", &self.key.1)
            .field("commits", &self.walked.result.commits.len())
            .field("stored", &self.store.len())
            .finish()
    }
}

/// How many revwalks a handle's graph builds made (tests).
#[cfg(any(test, feature = "testing"))]
pub fn walks(cache: &Mutex<Option<WalkCache>>) -> usize {
    cache.lock().ok().and_then(|c| c.as_ref().map(|w| w.walks)).unwrap_or(0)
}

/// How many decoded commits a handle's walk cache holds (tests).
#[cfg(any(test, feature = "testing"))]
pub fn stored_commits(cache: &Mutex<Option<WalkCache>>) -> usize {
    cache.lock().ok().and_then(|c| c.as_ref().map(|w| w.store.len())).unwrap_or(0)
}

/// One worktree's status: counts for the WIP row, and a digest of the raw porcelain output so
/// the watcher can tell whether anything visible changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WipEntry {
    pub counts: WipCounts,
    pub digest: u64,
}

impl WipEntry {
    pub fn from_raw(raw: &[u8]) -> Self {
        ParsedStatus::new(raw).entry
    }
}

/// A status read's output, parsed once for everyone who uses it: its entries, and its counts
/// and digest.
#[derive(Debug)]
pub struct ParsedStatus {
    pub entries: Vec<StatusEntry>,
    pub entry: WipEntry,
}

impl ParsedStatus {
    pub fn new(raw: &[u8]) -> Self {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        raw.hash(&mut h);
        let entries = parse_porcelain_v2(raw);
        Self { entry: WipEntry { counts: summarize(&entries), digest: h.finish() }, entries }
    }
}

/// Last known status per worktree, keyed by canonical path. A graph build reads it (unless
/// rescanning); the active tab's watcher keeps it fresh.
///
/// Two writers (graph builds and the watcher) put into it, so every put carries the `stamp` taken
/// before its status read: a read that started earlier never replaces one that started later.
/// A `watched_only` cache (a repository handle's) offers an entry for reuse only while a watcher
/// `cover`s that worktree.
#[derive(Debug, Default)]
pub struct WipCache {
    pub(crate) seq: AtomicU64,
    inner: Mutex<WipInner>,
    /// Per worktree: held while its lists are computed on request, so two requests at once (the
    /// UI reads a WIP row's two lists together) share one computation.
    list_reads: Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
    /// The repository's refresh gate (`RepoWrites::refresh_gate`): its status reads refresh the
    /// index while no write runs (`refresh_permit`). `None`: they never do.
    pub(crate) gate: Option<Arc<tokio::sync::RwLock<()>>>,
    /// The status read running per worktree, for others to share (`read_status`).
    pub(crate) reads: crate::status::StatusReads,
    /// Each worktree's index digest, read again only once its index file changed.
    pub(crate) index_digests: crate::status::IndexDigests,
}

/// One worktree's WIP file lists, computed by the active tab's watcher from the status
/// read whose digest is `digest`, so selecting the WIP row needs no git process.
#[derive(Debug, Clone)]
pub struct WipLists {
    /// The `WipCache::stamp` taken before the status read they come from: an older computation
    /// never replaces a newer one.
    pub stamp: u64,
    /// The status digest they were computed with: they're served only while the cached status
    /// still has it.
    pub digest: u64,
    /// A digest of both lists, which `FileListPayload::version` and `repoChanged` carry.
    pub version: String,
    pub staged: Arc<FileListPayload>,
    pub unstaged: Arc<FileListPayload>,
}

impl WipLists {
    /// Stamps both lists with a version derived from their content.
    pub fn new(stamp: u64, digest: u64, mut staged: FileListPayload, mut unstaged: FileListPayload) -> Self {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for l in [&staged, &unstaged] {
            (&l.files, l.added, l.deleted).hash(&mut h);
        }
        let version = format!("{:016x}", h.finish());
        staged.version = Some(version.clone());
        unstaged.version = Some(version.clone());
        Self { stamp, digest, version, staged: Arc::new(staged), unstaged: Arc::new(unstaged) }
    }
}

#[derive(Debug, Default)]
struct WipInner {
    entries: HashMap<PathBuf, (u64, WipEntry)>,
    /// The output of the read behind each entry, by its stamp (`kept`).
    parsed: HashMap<PathBuf, (u64, Arc<ParsedStatus>)>,
    /// The watcher's WIP lists per covered worktree; dropped with the coverage.
    lists: HashMap<PathBuf, WipLists>,
    /// `None`: every entry is reusable. `Some`: only the covered worktrees', and whose watcher
    /// (by serial) covers them.
    coverage: Option<(Option<u64>, HashSet<PathBuf>)>,
    /// The worktree the last graph laid out as the open one: the watcher keeps it responsive,
    /// and the others' changes throttled, with counts only (`None`: the handle's own).
    active: Option<PathBuf>,
    /// Worktrees whose kept lists were served (a `fileList`) since they were computed.
    served: HashSet<PathBuf>,
    /// The worktrees a starting watcher (by serial) reads after the shown one (`owe`): a graph
    /// built meanwhile takes what's cached for them rather than run a status of its own.
    owed: Option<(u64, HashMap<PathBuf, Owed>)>,
}

/// An owed worktree's status, as graph builds have used it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owed {
    /// No build has used it.
    Unused,
    /// A build showed it with this cached status's digest (`None`: nothing cached, no WIP row).
    Shown(Option<u64>),
}

impl WipCache {
    /// A cache whose entries are reused only for worktrees a watcher covers.
    pub fn watched_only() -> Self {
        Self {
            inner: Mutex::new(WipInner { coverage: Some((None, HashSet::new())), ..Default::default() }),
            ..Default::default()
        }
    }

    /// Its status reads refresh the index while no write holds `gate`.
    pub fn gated(mut self, gate: Arc<tokio::sync::RwLock<()>>) -> Self {
        self.gate = Some(gate);
        self
    }

    /// The graph laid `path` out as the open worktree.
    pub fn set_active(&self, path: &Path) {
        self.lock().active = Some(Self::key(path));
    }

    /// The open worktree, if a graph named one.
    pub fn active(&self) -> Option<PathBuf> {
        self.lock().active.clone()
    }

    /// A `fileList` was answered from this worktree's kept lists (or computed them).
    pub fn mark_served(&self, path: &Path) {
        let key = Self::key(path);
        self.lock().served.insert(key);
    }

    /// Whether its kept lists were served since they were computed.
    pub fn served(&self, path: &Path) -> bool {
        let key = Self::key(path);
        self.lock().served.contains(&key)
    }

    /// Held while `path`'s lists are computed on request (see `list_reads`).
    pub async fn list_read(&self, path: &Path) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = self.list_reads.lock().expect("wip cache poisoned").entry(Self::key(path)).or_default().clone();
        lock.lock_owned().await
    }

    fn key(path: &Path) -> PathBuf {
        crate::platform::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, WipInner> {
        self.inner.lock().expect("wip cache poisoned")
    }

    /// Take one before a status read; pass it to `put` with that read's result.
    pub fn stamp(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn get(&self, path: &Path) -> Option<WipEntry> {
        let key = Self::key(path);
        self.lock().entries.get(&key).map(|(_, e)| *e)
    }

    /// `get`, if this worktree's entry may stand in for a status read (see `watched_only`).
    pub fn reusable(&self, path: &Path) -> Option<WipEntry> {
        let key = Self::key(path);
        let inner = self.lock();
        match &inner.coverage {
            Some((_, roots)) if !roots.contains(&key) => None,
            _ => inner.entries.get(&key).map(|(_, e)| *e),
        }
    }

    /// Stores `entry`, read under `stamp`, and returns what was cached before. A put whose
    /// stamp is older than the cached entry's changes nothing (and returns the entry that stays).
    pub fn put(&self, path: &Path, stamp: u64, entry: WipEntry) -> Option<WipEntry> {
        let key = Self::key(path);
        let mut inner = self.lock();
        match inner.entries.get(&key) {
            Some(&(held, current)) if held > stamp => Some(current),
            _ => inner.entries.insert(key, (stamp, entry)).map(|(_, e)| e),
        }
    }

    /// `put`, keeping the read's output too (`kept`).
    pub fn put_parsed(&self, path: &Path, stamp: u64, parsed: Arc<ParsedStatus>) -> Option<WipEntry> {
        let entry = parsed.entry;
        let key = Self::key(path);
        let mut inner = self.lock();
        match inner.entries.get(&key) {
            Some(&(held, current)) if held > stamp => Some(current),
            _ => {
                inner.parsed.insert(key.clone(), (stamp, parsed));
                inner.entries.insert(key, (stamp, entry)).map(|(_, e)| e)
            }
        }
    }

    /// The status behind a covered worktree's cached entry, and its stamp: as current as the
    /// entry (its watcher reads again on any change), so lists may be computed from it.
    pub fn kept(&self, path: &Path) -> Option<(u64, Arc<ParsedStatus>)> {
        let key = Self::key(path);
        let inner = self.lock();
        let covered = matches!(&inner.coverage, Some((Some(_), roots)) if roots.contains(&key));
        let (stamp, parsed) = inner.parsed.get(&key)?;
        let current = inner.entries.get(&key).is_some_and(|(held, _)| held == stamp);
        (covered && current).then(|| (*stamp, parsed.clone()))
    }

    /// The watcher's lists for this worktree, whatever their status digest (the watcher compares
    /// versions with them).
    pub fn lists(&self, path: &Path) -> Option<WipLists> {
        let key = Self::key(path);
        self.lock().lists.get(&key).cloned()
    }

    /// Keeps `lists` unless newer ones (by stamp) are held.
    pub fn put_lists(&self, path: &Path, lists: WipLists) {
        let key = Self::key(path);
        let mut inner = self.lock();
        if inner.lists.get(&key).is_none_or(|held| held.stamp <= lists.stamp) {
            inner.served.remove(&key);
            inner.lists.insert(key, lists);
        }
    }

    pub fn drop_lists(&self, path: &Path) {
        let key = Self::key(path);
        let mut inner = self.lock();
        inner.served.remove(&key);
        inner.lists.remove(&key);
    }

    /// Whether a watcher covers this worktree.
    pub fn covered(&self, path: &Path) -> bool {
        let key = Self::key(path);
        matches!(&self.lock().coverage, Some((Some(_), roots)) if roots.contains(&key))
    }

    /// The watcher's lists for this worktree, if they may stand in for a `fileList`: a watcher
    /// covers it, and they were computed from the status the cache holds now.
    pub fn fresh_lists(&self, path: &Path) -> Option<WipLists> {
        let key = Self::key(path);
        let inner = self.lock();
        let covered = matches!(&inner.coverage, Some((Some(_), roots)) if roots.contains(&key));
        let lists = inner.lists.get(&key)?;
        let current = inner.entries.get(&key).is_some_and(|(_, e)| e.digest == lists.digest);
        (covered && current).then(|| lists.clone())
    }

    /// The watcher `owner` keeps these (canonical) worktrees fresh.
    pub fn cover(&self, owner: u64, roots: HashSet<PathBuf>) {
        let mut inner = self.lock();
        inner.lists.retain(|k, _| roots.contains(k));
        inner.served.retain(|k| roots.contains(k));
        inner.coverage = Some((Some(owner), roots));
    }

    /// The starting watcher `owner` reads these (canonical) worktrees' first status after the
    /// shown one's: until it has (`settle_owed`), graph builds don't read them themselves.
    pub(crate) fn owe(&self, owner: u64, roots: impl IntoIterator<Item = PathBuf>) {
        let owed = roots.into_iter().map(|r| (r, Owed::Unused)).collect();
        self.lock().owed = Some((owner, owed));
    }

    /// For a graph build: if the watcher still owes `path`'s first status, what's cached of it
    /// (noted as shown), in place of a status read.
    pub(crate) fn use_owed(&self, path: &Path) -> Option<Option<WipEntry>> {
        let key = Self::key(path);
        let inner = &mut *self.lock();
        let (_, owed) = inner.owed.as_mut()?;
        let seen = owed.get_mut(&key)?;
        let entry = inner.entries.get(&key).map(|(_, e)| *e);
        *seen = Owed::Shown(entry.map(|e| e.digest));
        Some(entry)
    }

    /// `owner` has read these worktrees' first status: builds read them as usual again. Returns
    /// how builds showed them meanwhile.
    pub(crate) fn settle_owed(&self, owner: u64, roots: &BTreeSet<PathBuf>) -> HashMap<PathBuf, Owed> {
        let mut inner = self.lock();
        let Some((_, owed)) = inner.owed.as_mut().filter(|(who, _)| *who == owner) else {
            return HashMap::new();
        };
        let settled = roots.iter().filter_map(|r| Some((r.clone(), owed.remove(r)?))).collect();
        if owed.is_empty() {
            inner.owed = None;
        }
        settled
    }

    /// The watcher `owner` stopped (or can't keep up): nothing is covered, unless another
    /// watcher took over meanwhile, and its lists are dropped.
    pub fn uncover(&self, owner: u64) {
        let inner = &mut *self.lock();
        if inner.owed.as_ref().is_some_and(|(who, _)| *who == owner) {
            inner.owed = None;
        }
        if let Some((who, roots)) = &mut inner.coverage
            && *who == Some(owner)
        {
            *who = None;
            roots.clear();
            inner.lists.clear();
            inner.parsed.clear();
            inner.served.clear();
        }
    }
}

pub async fn build_graph(
    repo: gix::ThreadSafeRepository,
    workdir: PathBuf,
    cli: GitCli,
    opts: BuildOptions,
) -> Result<GraphPayload, GbError> {
    Ok(build_graph_with_text(repo, workdir, cli, opts).await?.0)
}

/// Each walked commit and its lowercased full message, in walk order (find's).
pub type WindowTexts = Vec<(ObjectId, Arc<str>)>;

/// Like `build_graph`, plus each walked commit's lowercased full message (`summary + "\n" +
/// body`), in walk order, for find.
pub async fn build_graph_with_text(
    repo: gix::ThreadSafeRepository,
    workdir: PathBuf,
    cli: GitCli,
    opts: BuildOptions,
) -> Result<(GraphPayload, WindowTexts), GbError> {
    let worktrees = listed_worktrees(&workdir, &opts).await?;
    let wip = collect_wip(&cli, &worktrees, opts.wip_cache.as_deref(), opts.rescan).await;
    tokio::task::spawn_blocking(move || assemble(&repo.to_thread_local(), &worktrees, wip, &workdir, &opts))
        .await
        .map_err(|e| GbError::other(format!("graph task failed: {e}")))?
}

/// The reveal panel for `key` under `opts.view` (`gitvolt_graph::reveal`), laid out as the last
/// graph was: on the cached walk, with the WIP counts it read (no status run).
pub async fn reveal_graph(
    repo: gix::ThreadSafeRepository,
    workdir: PathBuf,
    _cli: GitCli,
    opts: BuildOptions,
    key: &str,
    below: bool,
) -> Result<Option<RevealPayload>, GbError> {
    let key = key.to_string();
    over_cached_graph(repo, workdir, opts, move |input, walked| gitvolt_graph::reveal(input, walked, &key, below)).await
}

/// The settings page's live summary of `opts.view` (`gitvolt_graph::preview`), on the cached walk.
pub async fn preview_graph(
    repo: gix::ThreadSafeRepository,
    workdir: PathBuf,
    _cli: GitCli,
    opts: BuildOptions,
) -> Result<PresetPreview, GbError> {
    over_cached_graph(repo, workdir, opts, gitvolt_graph::preview).await
}

/// The `expanded` key that would make `sha` a row under `opts.view` (`gitvolt_graph::hidden_owner`),
/// on the cached walk.
pub async fn hidden_owner(
    repo: gix::ThreadSafeRepository,
    workdir: PathBuf,
    _cli: GitCli,
    opts: BuildOptions,
    sha: &str,
) -> Result<Option<String>, GbError> {
    let sha = sha.to_string();
    over_cached_graph(repo, workdir, opts, move |input, walked| gitvolt_graph::hidden_owner(input, walked, &sha)).await
}

/// `f` over the graph's input and walk as the last graph build had them: the walk cache, and the
/// WIP counts that build cached (a worktree it has none for has no WIP row), so no git status runs.
async fn over_cached_graph<T: Send + 'static>(
    repo: gix::ThreadSafeRepository,
    workdir: PathBuf,
    opts: BuildOptions,
    f: impl FnOnce(&GraphInput, &WalkResult) -> T + Send + 'static,
) -> Result<T, GbError> {
    let worktrees = listed_worktrees(&workdir, &opts).await?;
    let wip = cached_wip(&worktrees, opts.wip_cache.as_deref());
    tokio::task::spawn_blocking(move || {
        let (input, walked) = graph_input(&repo.to_thread_local(), &worktrees, wip, &workdir, &opts)?;
        Ok(f(&input, &walked.result))
    })
    .await
    .map_err(|e| GbError::other(format!("graph task failed: {e}")))?
}

/// `git worktree list`, with `opts.active` checked to be one of its usable worktrees (a crafted
/// request can't lay out, or read the status of, an arbitrary directory); checked against this
/// list, so no second listing.
async fn listed_worktrees(workdir: &Path, opts: &BuildOptions) -> Result<Vec<Worktree>, GbError> {
    let worktrees = list_worktrees(workdir).await?;
    if let Some(active) = &opts.active {
        let wanted = canonical(active);
        if !worktrees.iter().any(|w| !w.bare && !w.prunable && canonical(&w.path) == wanted) {
            return Err(GbError::new(
                crate::error::GbErrorKind::InvalidInput,
                format!("{} is not a worktree of this repository", active.display()),
            ));
        }
    }
    Ok(worktrees)
}

/// `collect_wip`'s rows from the cache alone: the counts the last graph build or the watcher read.
fn cached_wip(worktrees: &[Worktree], cache: Option<&WipCache>) -> Vec<(usize, WipCounts)> {
    let Some(cache) = cache else { return vec![] };
    worktrees
        .iter()
        .enumerate()
        .filter(|(_, w)| !w.bare && !w.prunable && w.path.is_dir())
        .filter_map(|(i, w)| Some((i, cache.get(&w.path)?.counts)))
        .filter(|(i, c)| !c.is_empty() || crate::in_progress::mid_operation(&worktrees[*i].path))
        .collect()
}

/// The commits the graph walks from (`gitvolt_graph::graph_tips`).
pub(crate) fn graph_tips(refs: RepoRefs, worktrees: &[Worktree]) -> Vec<Oid> {
    gitvolt_graph::graph_tips(&refs_input(refs), &worktrees_input(worktrees))
}

fn refs_input(r: RepoRefs) -> RefsIn {
    RefsIn {
        head: HeadIn {
            branch: r.head.branch,
            target: r.head.target.map(to_oid),
            detached: r.head.detached,
            unborn: r.head.unborn,
        },
        refs: r
            .refs
            .into_iter()
            .map(|x| RefIn {
                full_name: x.full_name,
                short_name: x.short_name,
                kind: x.kind,
                target: to_oid(x.target),
                upstream: x.upstream,
                upstream_mismatch: x.upstream_mismatch,
                annotation: x.annotation,
            })
            .collect(),
        remote_heads: r.remote_heads,
        remote_hosts: r.remote_hosts,
        remote_host_names: r.remote_host_names,
        stashes: r
            .stashes
            .into_iter()
            .map(|s| StashIn { index: s.index, id: to_oid(s.id), message: s.message, time: s.time })
            .collect(),
        push_remotes: r.push_remotes,
        remote_ids: r.remote_ids,
        compare_heads: r.compare_heads.into_iter().map(to_oid).collect(),
        remote_tags: HashMap::new(),
    }
}

/// The known remote tags as the graph takes them (an unparsable commit is left out).
fn remote_tags_input(known: &crate::remote_tags::Known) -> HashMap<String, HashMap<String, Oid>> {
    let oid = |hex: &String| ObjectId::from_hex(hex.as_bytes()).ok().map(to_oid);
    known
        .iter()
        .map(|(remote, tags)| (remote.clone(), tags.iter().filter_map(|(t, c)| Some((t.clone(), oid(c)?))).collect()))
        .collect()
}

fn worktrees_input(worktrees: &[Worktree]) -> Vec<WorktreeIn> {
    worktrees
        .iter()
        .map(|w| WorktreeIn {
            path: w.path.display().to_string(),
            canonical: canonical(&w.path).display().to_string(),
            head: w.head.map(to_oid),
            branch: w.branch.clone(),
            is_main: w.is_main,
            bare: w.bare,
            prunable: w.prunable,
            locked: w.locked,
        })
        .collect()
}

/// Each usable worktree's operation in progress, keyed by its path as its WIP row spells it.
fn in_progress_of(worktrees: &[Worktree]) -> BTreeMap<String, InProgress> {
    worktrees
        .iter()
        .filter(|w| !w.bare && !w.prunable)
        .filter_map(|w| Some((w.path.display().to_string(), crate::in_progress::read(&w.path).ok()??)))
        .collect()
}

/// (index into `worktrees`, counts) for every dirty, usable worktree. A worktree whose cached counts
/// are `reusable` keeps them unless `rescan`; every status that does run refreshes the cache
/// (`WipCache::read_status`: stamped before the read, so an older read never replaces a newer one).
async fn collect_wip(
    cli: &GitCli,
    worktrees: &[Worktree],
    cache: Option<&WipCache>,
    rescan: bool,
) -> Vec<(usize, WipCounts)> {
    // A read already running that started after this build was asked for serves it too.
    let since = cache.map(WipCache::now).unwrap_or(0);
    let jobs = worktrees.iter().enumerate().filter(|(_, w)| !w.bare && !w.prunable && w.path.is_dir()).map(
        |(i, w)| async move {
            // Still being checked out: no counts yet, and none cached (the watcher reads it once its index appears).
            if crate::status::checkout_pending(&w.path) {
                return None;
            }
            // Mid-command (a terminal's add or commit): keep what was last read, rather than blink the row out.
            if crate::status::index_locked(&w.path) {
                return cache.and_then(|c| c.get(&w.path)).map(|e| (i, e.counts));
            }
            if !rescan && let Some(e) = cache.and_then(|c| c.reusable(&w.path)) {
                return Some((i, e.counts));
            }
            // A worktree the starting watcher reads after the shown one: what was last read of it,
            // or no row, until that read lands (and reports itself if it shows otherwise).
            if !rescan && let Some(e) = cache.and_then(|c| c.use_owed(&w.path)) {
                return e.map(|e| (i, e.counts));
            }
            let read = match cache {
                Some(c) => c.read_status(cli, &w.path, since, true).await.map(|r| r.parsed.entry),
                None => status_raw(cli, &w.path).await.map(|raw| WipEntry::from_raw(&raw)),
            };
            match read {
                Ok(entry) => Some((i, entry.counts)),
                Err(e) => {
                    tracing::warn!("status failed for worktree {}: {e}", w.path.display());
                    None
                }
            }
        },
    );
    // A clean worktree has no WIP row, unless it's mid-operation: the row's commit panel holds the
    // operation's Continue and Abort.
    futures_util::future::join_all(jobs)
        .await
        .into_iter()
        .flatten()
        .filter(|(i, c)| !c.is_empty() || crate::in_progress::mid_operation(&worktrees[*i].path))
        .collect()
}

fn assemble(
    repo: &gix::Repository,
    worktrees: &[Worktree],
    wip: Vec<(usize, WipCounts)>,
    workdir: &Path,
    opts: &BuildOptions,
) -> Result<(GraphPayload, WindowTexts), GbError> {
    let (input, walked) = graph_input(repo, worktrees, wip, workdir, opts)?;
    // Unit tests and the harness (and so the e2e suite) verify every graph they build (the
    // `testing` feature); a violation surfaces as an ordinary error, not a panic.
    let payload = gitvolt_graph::assemble(&input, &walked.result)
        .map_err(|e| GbError::other(format!("graph continuity violated: {e}")))?;
    let texts = walked.result.commits.iter().zip(&walked.texts).map(|(c, t)| (to_gix(c.id), t.clone())).collect();
    Ok((payload, texts))
}

/// The graph pipeline's input for this repository, and the walk (through the walk cache).
fn graph_input(
    repo: &gix::Repository,
    worktrees: &[Worktree],
    wip: Vec<(usize, WipCounts)>,
    workdir: &Path,
    opts: &BuildOptions,
) -> Result<(GraphInput, Arc<Walked>), GbError> {
    let mut refs = refs_input(read_refs(repo)?);
    refs.remote_tags = remote_tags_input(&opts.remote_tags);
    let worktrees_in = worktrees_input(worktrees);
    // The tips come from the handle's own HEAD, whichever worktree is active: the active one's
    // HEAD is among the worktrees' anyway, and the same tips keep the walk cache valid across
    // a switch.
    let tips = gitvolt_graph::graph_tips(&refs, &worktrees_in);
    let stash_ids: HashSet<Oid> = refs.stashes.iter().map(|s| s.id).collect();
    let walked = cached_walk(repo, tips, &stash_ids, opts)?;
    let input = GraphInput {
        refs,
        worktrees: worktrees_in,
        wip,
        in_progress: in_progress_of(worktrees),
        workdir: canonical(workdir).display().to_string(),
        active: opts.active.as_deref().map(|a| canonical(a).display().to_string()),
        pinned_ref: opts.pinned_ref.clone(),
        no_pin: opts.no_pin,
        forks: opts.forks.clone(),
        view: opts.view.clone(),
    };
    Ok((input, walked))
}

/// The walk from `tips`, served from the handle's walk cache when the tips, the window and the
/// stash set are the ones it last walked (commits are immutable, so nothing else can differ).
/// Otherwise walked anew over the cache's decoded commits, with the find texts of the commits
/// the last walk had carried over.
fn cached_walk(
    repo: &gix::Repository,
    tips: Vec<Oid>,
    stash_ids: &HashSet<Oid>,
    opts: &BuildOptions,
) -> Result<Arc<Walked>, GbError> {
    let mut first_parent: Vec<Oid> = stash_ids.iter().copied().collect();
    first_parent.sort();
    let key = (tips, opts.limit, first_parent);
    let last = opts
        .walk_cache
        .as_ref()
        .and_then(|c| c.lock().ok()?.as_ref().map(|w| (w.key == key, w.walked.clone(), w.store.clone())));
    let (store, last) = match last {
        Some((true, walked, _)) => return Ok(walked),
        Some((false, walked, store)) => (store, Some(walked)),
        None => (Arc::default(), None),
    };
    let (result, store) =
        walk_stored(repo, &key.0, &WalkOptions { limit: opts.limit, first_parent_only: stash_ids.clone() }, &store)?;
    let texts = find_texts(&result, last.as_deref());
    let w = Arc::new(Walked { result, texts });
    if let Some(c) = &opts.walk_cache
        && let Ok(mut slot) = c.lock()
    {
        let walks = slot.as_ref().map_or(0, |s| s.walks) + 1;
        *slot = Some(WalkCache { key, walked: w.clone(), store: Arc::new(store), walks });
    }
    Ok(w)
}

/// Each walked commit's lowercased full message, taken from `last` for the commits it holds.
fn find_texts(result: &WalkResult, last: Option<&Walked>) -> Vec<Arc<str>> {
    let known: HashMap<Oid, &Arc<str>> =
        last.map(|l| l.result.commits.iter().map(|c| c.id).zip(&l.texts).collect()).unwrap_or_default();
    result
        .commits
        .iter()
        .map(|c| {
            known
                .get(&c.id)
                .map_or_else(|| format!("{}\n{}", c.summary, c.body).to_lowercase().into(), |t| Arc::clone(t))
        })
        .collect()
}

fn canonical(p: &Path) -> PathBuf {
    crate::platform::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

mod versions;
pub(crate) use versions::GraphVersions;

#[cfg(test)]
mod reload_bench;

#[cfg(test)]
mod tests;

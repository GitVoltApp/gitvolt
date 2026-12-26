//! Repository handles: opening one, its id, reopening it when its config or object store
//! moved on, its worktrees and its write queue.

use super::Api;
use crate::error::{GbError, GbErrorKind};
use crate::events::AppEvent;
use crate::payload::RepoSummary;
use crate::worktree::list_worktrees;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

pub(crate) struct RepoHandle {
    pub(crate) repo: gix::ThreadSafeRepository,
    pub(crate) workdir: PathBuf,
    /// The working directory's folder name (the fetch op's label).
    pub(crate) name: String,
    /// The canonical common dir: the write lock and queue key.
    pub(crate) common_dir: PathBuf,
    /// Each worktree's last status (the watcher keeps it fresh while the tab is active).
    pub(crate) wip: Arc<crate::snapshot::WipCache>,
    /// The last `graph` window's find state; `None` until the first graph.
    pub(crate) snapshot: Mutex<Option<Arc<crate::find::FindSnapshot>>>,
    /// The last graph walk, reused while nothing it walked from moved: every
    /// tab on the repository shares it, whichever worktree it has active.
    pub(crate) walk: Arc<Mutex<Option<crate::snapshot::WalkCache>>>,
    /// The last graph payloads by version, for the next read's delta.
    pub(crate) graphs: Arc<crate::snapshot::GraphVersions>,
    /// The repository's `user.email` (`None`: unset) and the config it was read under
    /// (`Api::me_emails`).
    pub(crate) me_email: Mutex<Option<(crate::me::ConfigStamp, Option<String>)>>,
    /// Each worktree's commit identity and the config it was read under (`Api::commit_identity`).
    pub(crate) identities: Mutex<HashMap<PathBuf, crate::me::KnownIdentity>>,
    /// What the WIP lists read without a watch keep for the next read (`diff::file_list_kept`).
    pub(crate) wip_memo: crate::diff::WipMemo,
    /// The config file as it was just before `repo` opened: gix keeps the config it read then,
    /// so `Api::handle` reopens once the file changed.
    pub(crate) config: Option<FileStamp>,
}

impl RepoHandle {
    /// The repository's hash: SHA-1 or SHA-256.
    pub(crate) fn object_hash(&self) -> gix::hash::Kind {
        self.repo.objects.object_hash()
    }

    /// A full id from the UI (`oid::parse_oid`).
    pub(crate) fn oid(&self, hex: &str) -> Result<gix::ObjectId, GbError> {
        crate::oid::parse_oid(self.object_hash(), hex)
    }
}

/// A file's modification time and length, and on Unix its inode: git writes its config through a
/// lock file renamed over it, so even an edit that keeps the length within the clock's tick shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileStamp {
    modified: std::time::SystemTime,
    len: u64,
    inode: u64,
}

/// The stamp of `common_dir`'s config file; `None` when it can't be read.
pub(crate) fn config_stamp(common_dir: &Path) -> Option<FileStamp> {
    file_stamp(&common_dir.join("config"))
}

/// The stamp of the file at `path`; `None` when it can't be read.
pub(crate) fn file_stamp(path: &Path) -> Option<FileStamp> {
    FileStamp::of(&std::fs::metadata(path).ok()?)
}

impl FileStamp {
    /// The stamp of a file's `meta`.
    pub(crate) fn of(meta: &std::fs::Metadata) -> Option<Self> {
        #[cfg(unix)]
        let inode = std::os::unix::fs::MetadataExt::ino(meta);
        #[cfg(not(unix))]
        let inode = 0;
        Some(FileStamp { modified: meta.modified().ok()?, len: meta.len(), inode })
    }

    pub(crate) fn modified(&self) -> std::time::SystemTime {
        self.modified
    }
}

/// The object store's index slots, one per pack index or multi-pack index: gix fixes their
/// number when a handle opens, and its default (1.1 times the indices then on disk, at least
/// 32) runs out in a long session, since every fetch may add a pack (git's auto maintenance
/// repacks only now and then). With the slots full, gix sees none of the newer packs: their objects
/// read as missing, and the graph drops a fetched tip, or a fetched commit's parents. So twice
/// the indices, at least 128, and a fresh handle once fewer than a quarter are free
/// (`odb_nearly_full`, checked by `Api::handle`).
pub(super) const ODB_SLOTS: gix::odb::store::init::Slots =
    gix::odb::store::init::Slots::AsNeededByDiskState { multiplier: 2.0, minimum: 128 };

/// How a repository handle opens (`ODB_SLOTS`).
pub(crate) fn open_options() -> gix::open::Options {
    gix::open::Options::default().object_store_slots(ODB_SLOTS)
}

/// `open_options`, for discovery: `defaults` are gix's for the trust it found.
pub(super) fn discover_options(defaults: gix::open::Options, _: gix::sec::Trust) -> gix::open::Options {
    defaults.object_store_slots(ODB_SLOTS)
}

/// The repository `path` is in, and the root of the worktree it's in.
pub(super) fn discover(path: &str) -> Result<(gix::ThreadSafeRepository, PathBuf), GbError> {
    let repo = gix::ThreadSafeRepository::discover_opts(path, Default::default(), discover_options)
        .map_err(|_| GbError::new(GbErrorKind::NotFound, format!("Not a git repository: {path}")))?;
    let root = repo
        .work_dir()
        .map(|p| crate::platform::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
        .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "Bare repositories are not supported"))?;
    Ok((repo, root))
}

/// Fewer than a quarter of `repo`'s object-store slots are free (`ODB_SLOTS`): time to reopen.
pub(crate) fn odb_nearly_full(repo: &gix::ThreadSafeRepository) -> bool {
    let m = repo.objects.metrics();
    let taken = m.known_reachable_indices + m.unreachable_indices;
    m.unused_slots * 4 < m.unused_slots + taken
}

impl Api {
    /// At a repository's first open in this process: a pending entry still in a worktree's
    /// journal means GitVolt stopped mid-operation. Every worktree's journal (the main
    /// one's too, whichever worktree opens first), once; not while one of this process's writes
    /// holds the repository's lock (the next open retries). A free lock doesn't mean no write is
    /// in flight: a push or pull releases it during its transfer. What protects such a
    /// write's pending entry is its owner: an entry whose owner still runs (this instance, or
    /// another one) is never recovered.
    pub(super) fn recover_journals(&self, workdir: &Path, common_dir: &Path) {
        if self.recovered.lock().expect("recovered poisoned").contains(common_dir) {
            return;
        }
        let writes = self.writes_for(common_dir);
        let Ok(_idle) = writes.lock.try_lock() else { return };
        if !self.recovered.lock().expect("recovered poisoned").insert(common_dir.to_path_buf()) {
            return;
        }
        // Git dir → worktree root, deduped.
        let mut worktrees: std::collections::BTreeMap<PathBuf, PathBuf> = std::collections::BTreeMap::new();
        let canonical = |p: &Path| crate::platform::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        // The main worktree: gix lists only the linked ones. Its git dir is the common dir.
        let main_root = gix::open(common_dir).ok().and_then(|m| m.workdir().map(Path::to_path_buf)).or_else(|| {
            common_dir
                .file_name()
                .is_some_and(|n| n == ".git")
                .then(|| common_dir.parent().map(Path::to_path_buf))
                .flatten()
        });
        if let Some(main_root) = main_root {
            worktrees.insert(canonical(common_dir), canonical(&main_root));
        }
        if let Ok(repo) = gix::open(workdir) {
            worktrees.insert(canonical(repo.git_dir()), workdir.to_path_buf());
            for wt in repo.worktrees().unwrap_or_default() {
                if let Ok(base) = wt.base() {
                    worktrees.insert(canonical(wt.git_dir()), canonical(&base));
                }
            }
        }
        let data = self.data_dir.clone();
        // The shared stash stack, newest first: records written ahead of a push that never
        // reported back find their stash by message. A stack it can't read
        // (an I/O error, or reftable, which keeps no `logs/refs/stash`) resolves nothing: an
        // empty list would drop every such record, and a stash git did store would lose its
        // banner. An absent reflog is an empty stack.
        let stashes: Option<Vec<(String, String)>> = if common_dir.join("reftable").is_dir() {
            None
        } else {
            crate::reflog::read_reflog(common_dir, "refs/stash")
                .ok()
                .map(|l| l.into_iter().map(|e| (e.new.to_string(), e.message)).collect())
        };
        // --- a recorded stash's commit, listed or not ---
        let objects = gix::open(common_dir).ok();
        let exists = |oid: &str| {
            objects
                .as_ref()
                .is_some_and(|r| crate::oid::full_oid(r.object_hash(), oid).is_some_and(|id| r.has_object(id)))
        };
        for (git_dir, root) in worktrees {
            let store = crate::journal::JournalStore::new(&data, &git_dir, &root);
            if let Err(e) = store.update(|j| {
                j.recover_unless(|o| o.alive(&data));
                if let Some(stashes) = &stashes {
                    j.resolve_unrecorded(stashes);
                    j.resolve_stash_moves(stashes, exists);
                }
            }) {
                tracing::warn!(target: "gitvolt_core::write", "journal recovery failed for {}: {e}", root.display());
            }
        }
        crate::journal::OwnerLock::sweep(&data);
    }

    /// git's version, checked against `MIN_GIT` once and cached for the process lifetime.
    pub(crate) async fn git_version(&self) -> Result<(u32, u32, u32), GbError> {
        self.version.get_or_try_init(|| self.cli.check_version()).await.copied()
    }

    /// Repository `id`'s handle; a fresh one when its object store is running out of index
    /// slots (`odb_nearly_full`), so the packs written since it opened stay visible, or when its
    /// config file changed since it opened, so a remote added, removed or renamed outside GitVolt
    /// shows in the sidebar and everywhere else remotes are listed.
    pub(crate) fn handle(&self, id: u32) -> Result<Arc<RepoHandle>, GbError> {
        let h = self.lookup(id)?;
        let full = odb_nearly_full(&h.repo);
        if !full && config_stamp(&h.common_dir) == h.config {
            return Ok(h);
        }
        match self.reopen(id, &h) {
            Ok(fresh) => {
                if full {
                    // A walk the full store made may lack commits: walk anew.
                    *fresh.walk.lock().expect("walk poisoned") = None;
                }
                Ok(fresh)
            }
            Err(e) => {
                tracing::warn!("couldn't reopen {}: {e}", h.workdir.display());
                Ok(h)
            }
        }
    }

    /// Replaces handle `id` with one reopened from its workdir: gix keeps the config snapshot
    /// from when a repository opened, so a remote added since is unknown to `remote_names()`
    /// (the sidebar, the graph's labels, the forge mapping). The caches move over. Holders of the
    /// old handle finish with it.
    pub(crate) fn reopen_repo(&self, id: u32) -> Result<(), GbError> {
        let old = self.lookup(id)?;
        self.reopen(id, &old).map(|_| ())
    }

    pub(super) fn lookup(&self, id: u32) -> Result<Arc<RepoHandle>, GbError> {
        let open = self.repos.lock().expect("repos poisoned").get(&id).cloned();
        // An id no tab holds any more opens again (`repo_holds.rs`).
        open.map(Ok)
            .or_else(|| self.revive(id))
            .unwrap_or_else(|| Err(GbError::new(GbErrorKind::InvalidInput, format!("no open repository with id {id}"))))
    }

    /// `old`, reopened: it replaces `old` unless the repository was let go meanwhile (or let go
    /// and opened again: the newer handle, with its own caches, stays).
    pub(crate) fn reopen(&self, id: u32, old: &RepoHandle) -> Result<Arc<RepoHandle>, GbError> {
        // Before the open, so a change made while it reads the config still shows next time.
        let config = config_stamp(&old.common_dir);
        let repo = gix::ThreadSafeRepository::open_opts(&old.workdir, open_options()).map_err(crate::error::gix_err)?;
        let fresh = Arc::new(RepoHandle {
            repo,
            workdir: old.workdir.clone(),
            name: old.name.clone(),
            common_dir: old.common_dir.clone(),
            wip: old.wip.clone(),
            snapshot: Mutex::new(old.snapshot.lock().expect("snapshot poisoned").clone()),
            walk: old.walk.clone(),
            graphs: old.graphs.clone(),
            me_email: Mutex::default(),
            identities: Mutex::default(),
            wip_memo: Default::default(),
            config,
        });
        let mut repos = self.repos.lock().expect("repos poisoned");
        if let Some(slot) = repos.get_mut(&id)
            && Arc::ptr_eq(&slot.wip, &old.wip)
        {
            *slot = fresh.clone();
        }
        Ok(fresh)
    }

    pub(crate) async fn open_repo(&self, path: &str) -> Result<RepoSummary, GbError> {
        self.git_version().await?;
        let (repo, opened) = discover(path)?;
        let common_dir = {
            let local = repo.to_thread_local();
            crate::platform::fs::canonicalize(local.common_dir()).unwrap_or_else(|_| local.common_dir().to_path_buf())
        };
        // As soon as the common dir is known (`RepoHandle::config`).
        let config = config_stamp(&common_dir);
        // One handle per repository: whichever worktree opens,
        // it's the handle of its common dir, and the summary names the worktree opened.
        let summary = |id: u32, h: &RepoHandle| RepoSummary {
            id,
            path: h.workdir.display().to_string(),
            name: h.name.clone(),
            worktree: opened.display().to_string(),
        };
        let open = |repos: &HashMap<u32, Arc<RepoHandle>>| {
            repos.iter().find(|(_, h)| h.common_dir == common_dir).map(|(&id, h)| (id, h.clone()))
        };
        if let Some((id, h)) = open(&self.repos.lock().expect("repos poisoned")) {
            return Ok(summary(id, &h));
        }
        // The handle lives in the main worktree; a bare main keeps the one opened. Read with git
        // itself (once per open, not per refresh): its ownership check (`safe.directory`) refuses
        // a repository owned by another user exactly as in a terminal.
        let main = crate::worktree::list_worktrees_cli(&self.cli, &opened)
            .await?
            .into_iter()
            .find(|w| w.is_main && !w.bare && w.path.is_dir())
            .map(|w| crate::platform::fs::canonicalize(&w.path).unwrap_or(w.path));
        let workdir = main.unwrap_or_else(|| opened.clone());
        let repo = if workdir == opened {
            repo
        } else {
            gix::ThreadSafeRepository::open_opts(&workdir, open_options()).map_err(crate::error::gix_err)?
        };
        let name = workdir
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_else(|| workdir.display().to_string());
        // Lock order: `repos`, then `write_locks` (nothing takes them the other way round).
        self.recover_journals(&workdir, &common_dir);
        let (id, h) = {
            let mut repos = self.repos.lock().expect("repos poisoned");
            if let Some((id, h)) = open(&repos) {
                return Ok(summary(id, &h));
            }
            // One id per repository for the session, let go or not (`repo_holds.rs`).
            let id = self.holds.id_for(&common_dir).unwrap_or_else(|| self.next_id.fetch_add(1, Ordering::Relaxed));
            let h = Arc::new(RepoHandle {
                repo,
                workdir,
                name,
                common_dir: common_dir.clone(),
                wip: Arc::new(
                    crate::snapshot::WipCache::watched_only().gated(self.writes_for(&common_dir).refresh_gate.clone()),
                ),
                snapshot: Mutex::new(None),
                walk: Arc::default(),
                graphs: Arc::default(),
                me_email: Mutex::default(),
                identities: Mutex::default(),
                wip_memo: Default::default(),
                config,
            });
            repos.insert(id, h.clone());
            // A watcher left for a reused id feeds the cache of a handle let go (none should be).
            self.unwatch_repo(id);
            self.holds.opened(id, &h);
            self.writes_for(&common_dir).add_id(id);
            (id, h)
        };
        // No Compare is open yet: the MR/PR heads an earlier session's Compare left (a crash, a
        // quit while comparing) go before the first snapshot, quietly. A failure leaves them for
        // the next open; the graph only draws a few more commits meanwhile.
        if self.check_write(&common_dir).is_ok()
            && let Err(e) = self.clear_compare_refs(&h.repo, &h.workdir).await
        {
            tracing::warn!("stale compare refs left: {}", e.message);
        }
        Ok(summary(id, &h))
    }

    /// The repository's write lock and queue, shared by every handle (worktree tab) of it.
    pub(crate) fn repo_writes(&self, h: &RepoHandle) -> Arc<crate::write::queue::RepoWrites> {
        self.writes_for(&h.common_dir)
    }

    pub(crate) fn writes_for(&self, common_dir: &Path) -> Arc<crate::write::queue::RepoWrites> {
        let mut map = self.write_locks.lock().expect("write locks poisoned");
        map.entry(common_dir.to_path_buf())
            .or_insert_with(|| {
                let bus = self.bus.clone();
                Arc::new(crate::write::queue::RepoWrites::new(move |repo, s| {
                    bus.emit(AppEvent::QueueChanged {
                        repo,
                        running: s.running.clone(),
                        queued: s.queued.clone(),
                        stopped: s.stopped.clone(),
                    });
                }))
            })
            .clone()
    }

    /// The canonical path of `worktree`, if it's one of this repository's usable worktrees. Every
    /// request that reads a worktree goes through this, so a UI bug or a crafted request can't
    /// point GitVolt at an arbitrary directory.
    pub(crate) async fn worktree_dir(&self, h: &RepoHandle, worktree: &str) -> Result<PathBuf, GbError> {
        let invalid =
            || GbError::new(GbErrorKind::InvalidInput, format!("{worktree} is not a worktree of this repository"));
        let wanted = crate::platform::fs::canonicalize(Path::new(worktree)).map_err(|_| invalid())?;
        // --- the main worktree needs no `worktree list` ---
        if crate::platform::fs::canonicalize(&h.workdir).is_ok_and(|w| w == wanted) {
            return Ok(wanted);
        }
        list_worktrees(&h.workdir)
            .await?
            .into_iter()
            .filter(|w| !w.bare && !w.prunable)
            .map(|w| crate::platform::fs::canonicalize(&w.path).unwrap_or(w.path))
            .find(|p| *p == wanted)
            .ok_or_else(invalid)
    }
}

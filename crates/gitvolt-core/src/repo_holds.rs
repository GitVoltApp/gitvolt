//! Which tabs hold which open repository, so a handle no tab holds goes (`Api::repos`).
//!
//! Without it every handle opened stays until the app quits, closed tabs included: with many
//! repositories open over a session, the core grows by a few MB per repository (its object
//! store, status, graph walk and find snapshot) and never gives it back. A tab holds the
//! repository it shows (`HoldRepo`, by the tab's id) and lets go when it closes (`ReleaseRepo`);
//! the last one to let go takes the handle, with its caches and its watcher.
//!
//! Two rules keep that safe without the UI having to count anything right:
//! - A repository keeps its id for the whole session (`id_for`): a reopen gives the same one, so
//!   whatever the UI or a running op still holds under that id stays valid.
//! - A request for an id that was let go reopens it (`revive`, from `Api::lookup`): kept while a
//!   tab holds it (a tab whose open raced another's close), else only for that request (a
//!   Compare's cleanup after its tab closed), so handles nobody holds don't pile up again. A
//!   write still running keeps the handle it took (an `Arc`) to the end.
//!
//! A watcher feeds the `WipCache` of the handle it was started for, so one runs only for a
//! handle in `Api::repos` (`watch_repo`) and goes with it. So do the repository's idle write
//! queue and its remote tags, with its last handle. Lock order: `repos`, then `holds`, then
//! `watchers`; `repos`, then `write_locks`.

use crate::api::{Api, RepoHandle, config_stamp, open_options};
use crate::error::GbError;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

/// A repository opened this session: enough to open it again under the same id.
#[derive(Clone)]
struct Known {
    workdir: PathBuf,
    name: String,
    common_dir: PathBuf,
}

#[derive(Default)]
struct Inner {
    known: HashMap<u32, Known>,
    /// Tab id → the repository it shows (one each).
    holders: HashMap<String, u32>,
}

/// Tests: runs in `revive` between its open and its insert.
#[cfg(test)]
type DuringOpen = Box<dyn FnOnce(&Api) + Send>;

/// The session's repositories and who holds them (`Api::holds`).
#[derive(Default)]
pub(crate) struct RepoHolds {
    inner: Mutex<Inner>,
    #[cfg(test)]
    during_open: Mutex<Option<DuringOpen>>,
}

impl RepoHolds {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn held(&self, id: u32) -> bool {
        self.inner().holders.values().any(|&r| r == id)
    }

    /// The id the repository at `common_dir` had earlier this session.
    pub(crate) fn id_for(&self, common_dir: &Path) -> Option<u32> {
        self.inner().known.iter().find(|(_, k)| k.common_dir == common_dir).map(|(&id, _)| id)
    }

    /// Handle `id` was just opened.
    pub(crate) fn opened(&self, id: u32, h: &RepoHandle) {
        self.inner()
            .known
            .insert(id, Known { workdir: h.workdir.clone(), name: h.name.clone(), common_dir: h.common_dir.clone() });
    }

    /// How many tabs hold `id`.
    #[cfg(test)]
    pub(crate) fn holders_of(&self, id: u32) -> usize {
        self.inner().holders.values().filter(|&&r| r == id).count()
    }
}

impl Api {
    /// Tab `holder` shows repository `repo`, and no other: a tab moved to another repository
    /// lets go of the one it showed.
    pub(crate) fn hold_repo(&self, holder: String, repo: u32) {
        let before = self.holds.inner().holders.insert(holder, repo).filter(|&r| r != repo);
        self.let_go_unless_held(before);
    }

    /// Tab `holder` closed. Nothing happens for a holder that holds nothing.
    pub(crate) fn release_repo(&self, holder: &str) {
        let before = self.holds.inner().holders.remove(holder);
        self.let_go_unless_held(before);
    }

    /// Every tab let go: the UI's startup reset, as `unwatch_all` (a reload's tabs are new, and
    /// hold theirs again as they open). Every handle goes, held before or not; ids stay.
    pub(crate) fn release_all(&self) {
        self.holds.inner().holders.clear();
        let ids: Vec<u32> = self.repos.lock().expect("repos poisoned").keys().copied().collect();
        for id in ids {
            self.let_go_unless_held(Some(id));
        }
    }

    fn let_go_unless_held(&self, id: Option<u32>) {
        let Some(id) = id else { return };
        // Checked under `repos`: a revive or a watch can't slip in between the check and the drop.
        let (h, w, writes, tags) = {
            let mut repos = self.repos.lock().expect("repos poisoned");
            if self.holds.held(id) {
                return;
            }
            let h = repos.remove(&id);
            let w = self.watchers.lock().expect("watchers poisoned").remove(&id);
            // The last handle of its repository: its idle write queue goes too. Under `repos`
            // (then `write_locks`, as `open_repo`), so a reopen can't add its id to the queue
            // this drops; only taken out here, dropped below.
            let last = h.as_ref().filter(|h| !repos.values().any(|o| o.common_dir == h.common_dir));
            let writes = last.and_then(|h| {
                let mut map = self.write_locks.lock().expect("write locks poisoned");
                map.get(&h.common_dir)
                    .is_some_and(crate::write::queue::RepoWrites::idle)
                    .then(|| map.remove(&h.common_dir))
                    .flatten()
            });
            let tags = last.map(|h| h.common_dir.clone());
            (h, w, writes, tags)
        };
        drop((w, writes));
        // Its remote tags too (their file keeps them): a reopen racing this only reads it back.
        if let Some(common_dir) = tags {
            self.remote_tags.forget(&common_dir);
        }
        // Outside the locks, and off the async worker: a big repository's caches take a moment
        // to free (when nothing else still has the handle).
        match (h, tokio::runtime::Handle::try_current()) {
            (Some(h), Ok(rt)) => drop(rt.spawn_blocking(move || drop(h))),
            (h, _) => drop(h),
        }
    }

    /// `id`, let go earlier this session, opened again (`lookup` calls it on a miss): the same
    /// workdir, fresh caches. `None` for an id this session never opened.
    pub(crate) fn revive(&self, id: u32) -> Option<Result<Arc<RepoHandle>, GbError>> {
        let k = self.holds.inner().known.get(&id).cloned()?;
        // Before the open, as `open_repo`: a config change made while it reads still shows.
        let config = config_stamp(&k.common_dir);
        let repo = match gix::ThreadSafeRepository::open_opts(&k.workdir, open_options()) {
            Ok(repo) => repo,
            Err(e) => return Some(Err(crate::error::gix_err(e))),
        };
        let gate = self.writes_for(&k.common_dir).refresh_gate.clone();
        let fresh = Arc::new(RepoHandle {
            repo,
            workdir: k.workdir,
            name: k.name,
            common_dir: k.common_dir,
            wip: Arc::new(crate::snapshot::WipCache::watched_only().gated(gate)),
            snapshot: Mutex::new(None),
            walk: Arc::default(),
            graphs: Arc::default(),
            me_email: Mutex::default(),
            identities: Mutex::default(),
            wip_memo: Default::default(),
            config,
        });
        #[cfg(test)]
        {
            let during_open = self.holds.during_open.lock().unwrap().take();
            if let Some(f) = during_open {
                f(self);
            }
        }
        // Whether a tab holds it is read only now, under `repos`: one may have let go during the
        // open (it found nothing to drop), and the handle would stay for nobody.
        let mut repos = self.repos.lock().expect("repos poisoned");
        // Another request may have revived it meanwhile: one handle, theirs.
        if let Some(h) = repos.get(&id) {
            return Some(Ok(h.clone()));
        }
        if self.holds.held(id) {
            repos.insert(id, fresh.clone());
            // Its write queue may have gone with the handle let go: the new one announces to it.
            self.writes_for(&fresh.common_dir).add_id(id);
            // A watcher left for the id feeds another handle's cache (none should be).
            self.unwatch_repo(id);
        }
        Some(Ok(fresh))
    }
}

#[cfg(test)]
mod tests;

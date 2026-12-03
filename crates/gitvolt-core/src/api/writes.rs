//! The write pipeline's side of `Api` (the journal, its owner, settling writes at exit) and
//! the handlers of the writes that do more than `run_write`.

use super::{Api, blocking};
use crate::error::{GbError, GbErrorKind};
use crate::write::checkout::CheckoutOutcome;
use crate::write::conflict::SubmoduleBehind;
use crate::write::gitflow::GitflowFinishOutcome;
use crate::write::types::WriteResult;
use crate::write::worktree::{WorktreeAdded, WorktreeRemoveOutcome};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

impl Api {
    /// `root`'s journal (its own git dir). It never recovers pending entries: that happens once
    /// per process, at the repository's first open (`recover_journals`), so a write never takes
    /// another instance's in-flight entry for a crashed one.
    pub(crate) fn journal(&self, root: &Path) -> Result<crate::journal::JournalStore, GbError> {
        let git_dir = crate::platform::fs::canonicalize(gix::open(root).map_err(crate::error::gix_err)?.git_dir())?;
        Ok(crate::journal::JournalStore::new(&self.data_dir, &git_dir, root))
    }

    /// This instance's journal owner, stamped on its pending entries (taken once, then held).
    pub(crate) fn owner(&self) -> Result<crate::journal::Owner, GbError> {
        let mut held = self.owner.lock().expect("owner poisoned");
        if held.is_none() {
            *held = Some(crate::journal::OwnerLock::acquire(&self.data_dir)?);
        }
        Ok(held.as_ref().expect("owner lock").owner.clone())
    }

    pub(super) fn running_writes(&self) -> Vec<Arc<crate::ops::OpEntry>> {
        self.ops
            .running()
            .into_iter()
            .filter(|o| !matches!(o.kind, crate::events::OpKind::Fetch | crate::events::OpKind::Clone))
            .collect()
    }

    /// Whether a write op (anything but a fetch or a clone) is registered: queued or running.
    pub fn writes_running(&self) -> bool {
        !self.running_writes().is_empty()
    }

    /// The app is quitting: waits up to `wait` for the running writes (every op but a fetch or
    /// a clone) to finish, then cancels the rest and gives them `WRITE_TERM_GRACE` to stop, so
    /// git can remove its locks.
    pub async fn settle_writes(&self, wait: Duration) {
        let writing = || self.running_writes();
        let deadline = Instant::now() + wait;
        while !writing().is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let left = writing();
        if left.is_empty() {
            return;
        }
        for op in &left {
            op.cancel.cancel();
        }
        let deadline = Instant::now() + crate::git::WRITE_TERM_GRACE + Duration::from_millis(500);
        while !writing().is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The Undo dropdown's rows. A read: the journal is loaded (a copy, the lock released)
    /// and expired in memory; the dependency check runs outside the journal's lock.
    pub(crate) fn journal_history(&self, root: &Path) -> Result<Vec<crate::journal::history::HistoryRow>, GbError> {
        let mut j = self.journal(root)?.load()?;
        let repo = gix::open(root).map_err(crate::error::gix_err)?;
        let busy = repo.state().and_then(crate::write::in_progress_name);
        j.expire(self.now());
        let blocked = j.state(busy).undo_blocked;
        Ok(j.history(busy, &blocked))
    }

    /// What Undo/Redo and the banners show; expired entries go first.
    pub(crate) fn journal_state(&self, root: &Path) -> Result<crate::journal::JournalState, GbError> {
        let store = self.journal(root)?;
        let repo = gix::open(root).map_err(crate::error::gix_err)?;
        let busy = repo.state().and_then(crate::write::in_progress_name);
        let now = self.now();
        let mut state = store.update(|j| {
            j.expire(now);
            j.state(busy)
        })?;
        // An autostash git couldn't restore (refused, conflicts, partial) stays
        // listed; once it isn't (popped or dropped from another worktree, or outside GitVolt),
        // its banner's Apply and Drop would fail, so it doesn't show. A recovery or stopped-push
        // banner is for a stash that may never have been listed: those always show. A stack it
        // can't read (reftable, an I/O error) hides nothing, as in `recover_journals`.
        use crate::journal::BannerKind;
        let common = repo.common_dir();
        let listed = (!common.join("reftable").is_dir())
            .then(|| crate::reflog::read_reflog(common, "refs/stash").ok())
            .flatten();
        if let Some(listed) = listed {
            let listed: std::collections::HashSet<String> = listed.into_iter().map(|e| e.new.to_string()).collect();
            let unrestored = |k: BannerKind| {
                matches!(
                    k,
                    BannerKind::AutostashRefused | BannerKind::AutostashConflicts | BannerKind::AutostashPartial
                )
            };
            state.banners.retain(|b| !unrestored(b.kind) || b.stash.as_ref().is_none_or(|oid| listed.contains(oid)));
        }
        Ok(state)
    }

    /// Holds on every live watcher of the repository (one per tab's worktree).
    pub(crate) fn watch_holds(&self, common_dir: &Path) -> Vec<crate::watch::WatchHold> {
        let ids: Vec<u32> = self.watchers.lock().expect("watchers poisoned").keys().copied().collect();
        let mine: Vec<u32> =
            ids.into_iter().filter(|id| self.handle(*id).is_ok_and(|h| h.common_dir == common_dir)).collect();
        let watchers = self.watchers.lock().expect("watchers poisoned");
        mine.iter().filter_map(|id| watchers.get(id)).map(|w| w.hold()).collect()
    }

    /// The harness's reset: every queue cleared, every journal gone.
    #[cfg(any(test, feature = "testing"))]
    pub fn reset_writes(&self) {
        for w in self.write_locks.lock().expect("write locks poisoned").values() {
            w.queue.clear();
            w.queue.resume();
        }
        self.recovered.lock().expect("recovered poisoned").clear();
        let _ = std::fs::remove_dir_all(self.data_dir.join("journal"));
    }

    /// Every write asks this first (`run_write`, `remove_index_lock`).
    pub(crate) fn check_write(&self, common_dir: &Path) -> Result<(), GbError> {
        match &self.write_guard {
            Some(guard) => guard(common_dir),
            None => Ok(()),
        }
    }

    pub(super) async fn add_remote(
        &self,
        repo: u32,
        worktree: String,
        name: String,
        url: String,
    ) -> Result<WriteResult<()>, GbError> {
        let done = crate::write::run_write(
            self,
            repo,
            &worktree,
            Default::default(),
            crate::write::remotes::AddRemote { name, url },
        )
        .await?;
        self.reopen_repo(repo)?;
        Ok(done)
    }

    pub(super) async fn remove_remote(
        &self,
        repo: u32,
        worktree: String,
        name: String,
    ) -> Result<WriteResult<()>, GbError> {
        let done = crate::write::run_write(
            self,
            repo,
            &worktree,
            Default::default(),
            crate::write::remotes::RemoveRemote { name },
        )
        .await;
        // The handle's config snapshot still lists it, even after a removal that failed
        // half-way. A failed reopen doesn't make the removal a failure: the handle is
        // only stale until the next one.
        if let Err(e) = self.reopen_repo(repo) {
            tracing::warn!(target: "gitvolt_core::write", "reopening the repository after removing a remote: {e}");
        }
        done
    }

    pub(super) async fn switch_remote_to_ssh(
        &self,
        repo: u32,
        worktree: String,
        remote: String,
        url: String,
    ) -> Result<WriteResult<()>, GbError> {
        let done = crate::write::run_write(
            self,
            repo,
            &worktree,
            Default::default(),
            crate::write::remotes::SwitchRemoteUrl { name: remote, ssh: Some(url) },
        )
        .await?;
        self.reopen_repo(repo)?;
        Ok(done)
    }

    pub(super) async fn switch_remote_back(
        &self,
        repo: u32,
        worktree: String,
        remote: String,
    ) -> Result<WriteResult<()>, GbError> {
        let done = crate::write::run_write(
            self,
            repo,
            &worktree,
            Default::default(),
            crate::write::remotes::SwitchRemoteUrl { name: remote, ssh: None },
        )
        .await?;
        self.reopen_repo(repo)?;
        Ok(done)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn create_branch(
        &self,
        repo: u32,
        worktree: String,
        name: String,
        start: String,
        start_ref: Option<String>,
        checkout: bool,
        expect: crate::write::types::Expect,
        confirm_autostash: Option<bool>,
    ) -> Result<WriteResult<()>, GbError> {
        let confirm = crate::write::types::Confirm { autostash: confirm_autostash.unwrap_or(false) };
        crate::write::run_write(
            self,
            repo,
            &worktree,
            expect,
            crate::write::branch::CreateBranch { name, start, start_ref, checkout, confirm },
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn resolve_file(
        &self,
        repo: u32,
        worktree: String,
        path: String,
        resolution: crate::write::conflict::Resolution,
        base: Option<String>,
        confirm_markers: Option<bool>,
        confirm_discard: Option<bool>,
    ) -> Result<WriteResult<Option<SubmoduleBehind>>, GbError> {
        crate::blob::check_relative(&path)?;
        crate::write::run_write(
            self,
            repo,
            &worktree,
            Default::default(),
            crate::write::conflict::ResolveIntent {
                path,
                resolution,
                base,
                confirm_markers: confirm_markers.unwrap_or(false),
                confirm_discard: confirm_discard.unwrap_or(false),
            },
        )
        .await
    }

    pub(super) async fn mark_resolved(
        &self,
        repo: u32,
        worktree: String,
        paths: Vec<String>,
        confirm_markers: Option<bool>,
    ) -> Result<WriteResult<()>, GbError> {
        if paths.is_empty() {
            return Err(GbError::new(GbErrorKind::InvalidInput, "no files to mark resolved"));
        }
        for p in &paths {
            crate::blob::check_relative(p)?;
        }
        crate::write::run_write(
            self,
            repo,
            &worktree,
            Default::default(),
            crate::write::conflict::MarkResolvedIntent { paths, confirm_markers: confirm_markers.unwrap_or(false) },
        )
        .await
    }

    #[cfg(any(test, feature = "testing"))]
    pub(super) async fn test_write(
        &self,
        repo: u32,
        worktree: String,
        expect: crate::write::types::Expect,
        intent: crate::write::test_intents::TestIntent,
    ) -> Result<super::AnyJson, GbError> {
        // A workspace build unifies `testing` into the app's core: without a write guard
        // (only the harness sets one) a test write is refused, whatever was compiled in.
        if self.write_guard.is_none() {
            return Err(GbError::new(GbErrorKind::InvalidInput, "test writes need a write guard (the harness)"));
        }
        crate::write::test_intents::run(self, repo, &worktree, expect, intent).await.map(super::AnyJson)
    }

    pub(super) async fn worktree_add(
        &self,
        repo: u32,
        worktree: String,
        path: String,
        branch: crate::write::worktree::WorktreeBranch,
    ) -> Result<WriteResult<WorktreeAdded>, GbError> {
        let h = self.handle(repo)?;
        let root = self.worktree_dir(&h, &worktree).await?;
        let path = std::path::PathBuf::from(path);
        let shown = crate::write::worktree::shown(&root, &path).await;
        crate::write::run_write(
            self,
            repo,
            &worktree,
            Default::default(),
            crate::write::worktree::WorktreeAdd { path, branch, shown },
        )
        .await
    }

    pub(super) async fn worktree_remove(
        &self,
        repo: u32,
        worktree: String,
        path: String,
        force: bool,
    ) -> Result<WriteResult<WorktreeRemoveOutcome>, GbError> {
        let h = self.handle(repo)?;
        let root = self.worktree_dir(&h, &worktree).await?;
        let cwd = crate::write::worktree::remove_cwd(&root).await?.display().to_string();
        let path = std::path::PathBuf::from(path);
        let shown = crate::write::worktree::shown(&root, &path).await;
        crate::write::run_write(
            self,
            repo,
            &cwd,
            Default::default(),
            crate::write::worktree::WorktreeRemove { path, force, shown },
        )
        .await
    }

    pub(super) async fn checkout(
        &self,
        repo: u32,
        worktree: String,
        target: crate::write::checkout::CheckoutTarget,
        on_diverged: Option<crate::write::checkout::OnDiverged>,
        expect: crate::write::types::Expect,
        confirm_autostash: Option<bool>,
    ) -> Result<WriteResult<CheckoutOutcome>, GbError> {
        let confirm = crate::write::types::Confirm { autostash: confirm_autostash.unwrap_or(false) };
        crate::write::run_write(
            self,
            repo,
            &worktree,
            expect,
            crate::write::checkout::Checkout::new(target, on_diverged, confirm),
        )
        .await
    }

    pub(super) async fn reset_to(
        &self,
        repo: u32,
        worktree: String,
        to: String,
        mode: crate::write::reset::ResetMode,
        expect: crate::write::types::Expect,
        discard: Option<bool>,
    ) -> Result<WriteResult<()>, GbError> {
        // `X` for the label and the question: the worktree's branch, or `HEAD`.
        let h = self.handle(repo)?;
        let root = self.worktree_dir(&h, &worktree).await?;
        let x = blocking(move || {
            let repo = gix::open(&root).map_err(crate::error::gix_err)?;
            Ok(crate::write::head_state(&repo)?.branch.unwrap_or_else(|| "HEAD".to_string()))
        })
        .await?;
        crate::write::run_write(
            self,
            repo,
            &worktree,
            expect,
            crate::write::reset::Reset { to, mode, discard: discard.unwrap_or(false), x },
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn gitflow_finish(
        &self,
        repo: u32,
        worktree: String,
        branch: String,
        tag: Option<String>,
        tag_message: Option<String>,
        keep: bool,
        expect: crate::write::types::Expect,
    ) -> Result<WriteResult<GitflowFinishOutcome>, GbError> {
        let h = self.handle(repo)?;
        let config = crate::write::gitflow::read(&h.repo.to_thread_local())
            .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "Git flow isn't set up in this repository"))?;
        crate::write::run_write(
            self,
            repo,
            &worktree,
            expect,
            crate::write::gitflow::GitflowFinish::new(branch, config, tag, tag_message, keep),
        )
        .await
    }
}

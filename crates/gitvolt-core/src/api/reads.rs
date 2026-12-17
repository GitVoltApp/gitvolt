//! The read requests' handlers: the graph, commits, file lists and diffs, the sidebar, LFS
//! and the staging tools' reads.

use super::{Api, Bytes, RepoHandle, blocking};
use crate::blob::{Side, diff_contents_renamed, safe_join, worktree_attrs};
use crate::commit::{parse_commit, parse_oid, read_commit_message};
use crate::details::{commit_details, read_commit, remotes};
use crate::diff::{DiffSpec, file_list_kept};
use crate::error::{GbError, GbErrorKind, gix_err};
use crate::hunks::HunksPayload;
use crate::lfs::LfsStatusPayload;
use crate::payload::{
    BlobSource, CommitDetailsPayload, CommitMessage, DiffContentsPayload, FileListPayload, HexDumpPayload,
    RemotePayload, SignaturePayload,
};
use crate::settings::PinSetting;
use crate::shelldata::{LastPushPayload, RepoInfoPayload, SidebarPayload};
use crate::signature::signature_status;
use crate::snapshot::{BuildOptions, build_graph_with_text};
use crate::tree::{PathKind, tree_files};
use crate::write::commit::CommitIdentity;
use crate::write::stage_patch::SelectionLines;
use crate::write::types::StagingUndoState;
use futures_util::FutureExt;
use gitvolt_graph::{GraphPayload, PresetPreview, RevealPayload};
use serde::Serialize;
use std::path::Path;
use std::sync::Arc;
use ts_rs::TS;

/// `graph`'s reply: the plain payload, or with `since` the versioned `GraphReply`, serialized
/// already (`GraphVersions::reply` keeps the payload it diffs against without copying it).
#[derive(Serialize, TS)]
#[serde(untagged)]
#[ts(export)]
pub enum GraphRead {
    Plain(Box<GraphPayload>),
    Versioned(#[ts(as = "gitvolt_graph::GraphReply")] serde_json::Value),
}

/// A versioned `graph` read's answer, typed (`GraphReply` without the JSON): a native UI's. The
/// whole payload is the one the core keeps to diff the next read against, shared.
#[derive(Debug, Clone)]
pub enum GraphAnswer {
    Full { version: u32, graph: Arc<GraphPayload> },
    Delta(Box<gitvolt_graph::GraphDelta>),
}

/// A `graph` read's JSON reply with `since` (a remote agent's), typed.
impl From<gitvolt_graph::GraphReply> for GraphAnswer {
    fn from(reply: gitvolt_graph::GraphReply) -> Self {
        match reply {
            gitvolt_graph::GraphReply::Full(f) => GraphAnswer::Full { version: f.version, graph: Arc::new(f.graph) },
            gitvolt_graph::GraphReply::Delta(d) => GraphAnswer::Delta(Box::new(d)),
        }
    }
}

/// The common ancestor of `a` and `b`, each a full hex object id or a full ref name (`refs/...`,
/// resolved and peeled to its commit; no rev-parse expressions); `None` when the repository lacks one of them (an MR's
/// commits not fetched yet) or they share no history.
pub(super) fn merge_base(repo: &gix::Repository, a: &str, b: &str) -> Result<Option<String>, GbError> {
    let (a, b) = (commit_oid(repo, a)?, commit_oid(repo, b)?);
    Ok(repo.merge_base(a, b).ok().flatten().map(|m| m.detach().to_string()))
}

/// A commit of `rangeCommits`' list.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct RangeCommit {
    pub sha: String,
    pub summary: String,
}

/// `rangeCommits`' reply: the commits, oldest first, and whether there were more than the limit (then they're
/// the newest `limit`).
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct RangeCommits {
    pub commits: Vec<RangeCommit>,
    pub truncated: bool,
}

/// The commits `tip` has that `base` hasn't (git's `base..tip`, what a forge lists for an MR), oldest first, at most
/// `limit` of them, the newest (by commit time, as `git rev-list` orders them). `base` and `tip` as `merge_base` takes
/// them; `None` when the repository lacks either (an MR's commits not fetched yet).
pub(super) fn range_commits(
    repo: &gix::Repository,
    base: &str,
    tip: &str,
    limit: u32,
) -> Result<Option<RangeCommits>, GbError> {
    let (base, tip) = (commit_oid(repo, base)?, commit_oid(repo, tip)?);
    if repo.find_commit(base).is_err() || repo.find_commit(tip).is_err() {
        return Ok(None);
    }
    let walk = repo
        .rev_walk([tip])
        .with_hidden([base])
        .sorting(gix::revision::walk::Sorting::ByCommitTime(Default::default()))
        .all()
        .map_err(gix_err)?;
    let mut commits = Vec::new();
    let mut truncated = false;
    for info in walk {
        let info = info.map_err(gix_err)?;
        if commits.len() == limit as usize {
            truncated = true;
            break;
        }
        let summary = match info.object() {
            Ok(c) => c.message().map(|m| m.summary().to_string()).unwrap_or_default(),
            Err(_) => String::new(),
        };
        commits.push(RangeCommit { sha: info.id.to_string(), summary });
    }
    commits.reverse();
    Ok(Some(RangeCommits { commits, truncated }))
}

/// A full hex object id, or a full ref name resolved and peeled to its commit (no rev-parse expressions).
fn commit_oid(repo: &gix::Repository, s: &str) -> Result<gix::ObjectId, GbError> {
    let s = s.trim();
    if s.starts_with("refs/") {
        let mut r =
            repo.find_reference(s).map_err(|_| GbError::new(GbErrorKind::NotFound, format!("{s} doesn't exist")))?;
        return r
            .peel_to_id()
            .map(|id| id.detach())
            .map_err(|_| GbError::new(GbErrorKind::NotFound, format!("{s} doesn't point at a commit")));
    }
    gix::ObjectId::from_hex(s.as_bytes())
        .map_err(|_| GbError::new(GbErrorKind::InvalidInput, format!("{s} isn't a commit id")))
}

impl Api {
    /// How the graph reads (`graph`, `graphReveal`, `branchPresetPreview`, `graphHiddenOwner`)
    /// lay `h` out: the window, the pin, the active worktree and the forks, and the view with
    /// `now` filled in. `rescan` is left off.
    pub(crate) async fn build_options(
        &self,
        h: &RepoHandle,
        limit: Option<u32>,
        pin: Option<PinSetting>,
        active: Option<String>,
        view: Option<gitvolt_graph::ViewSpec>,
    ) -> Result<BuildOptions, GbError> {
        // Checked against the build's own `git worktree list` (`build_graph_with_text`), so a
        // switch's relayout runs one git process, not two.
        let active = match active {
            Some(a) => Some(crate::platform::fs::canonicalize(Path::new(&a)).map_err(|_| {
                GbError::new(GbErrorKind::InvalidInput, format!("{a} is not a worktree of this repository"))
            })?),
            None => None,
        };
        let (pinned_ref, no_pin) = match pin {
            Some(PinSetting::Off) => (None, true),
            Some(PinSetting::Ref { name }) => (Some(name), false),
            Some(PinSetting::Auto) | None => (None, false),
        };
        // The default trunk follows the root of the remotes' forks, and the payload says whether
        // this is a fork whatever the pin: cached data only, the build never waits on a forge
        // (`forgeRepoProjects` refreshes it).
        let forks = match &self.forge {
            Some(hub) => hub.cached_forks(&self.store, &self.forge_remotes_of(h)),
            None => Default::default(),
        };
        let mut view = view.map(|v| gitvolt_graph::ViewSpec { now: self.now(), ..v });
        // The git process runs only for a view with a "commits by me" rule, and not when the
        // caller sent `me` itself.
        if let Some(v) = view.as_mut().filter(|v| {
            v.me.is_empty()
                && v.rules.iter().any(|r| {
                    matches!(&r.matcher, gitvolt_graph::Matcher::CommitsBy { author: gitvolt_graph::Author::Me })
                })
        }) {
            v.me = self.me_emails(h).await;
        }
        Ok(BuildOptions {
            limit: limit.map(|l| l as usize).unwrap_or(crate::snapshot::DEFAULT_COMMIT_LIMIT),
            pinned_ref,
            no_pin,
            wip_cache: Some(h.wip.clone()),
            rescan: false,
            active,
            walk_cache: Some(h.walk.clone()),
            forks,
            view,
            remote_tags: self.known_remote_tags(h),
        })
    }

    /// Validates a UI-supplied blob source: object ids must be full hex, and a worktree must be
    /// one of this repo's (plus its declared `working-tree-encoding` for `path`).
    pub(super) async fn resolve_side(&self, h: &RepoHandle, path: &str, src: BlobSource) -> Result<Side, GbError> {
        Ok(match src {
            BlobSource::Absent => Side::Absent,
            BlobSource::Object { oid } => Side::Object(parse_oid(&oid)?),
            BlobSource::Submodule { oid } => Side::Submodule(parse_oid(&oid)?.to_string()),
            BlobSource::AtCommit { commit } => Side::AtCommit(parse_oid(&commit)?),
            BlobSource::Worktree { worktree } => {
                let root = self.worktree_dir(h, &worktree).await?;
                // Reject escaping paths before git sees them (`check-attr` would fail with a
                // generic error); `diff_contents` joins the path again when it reads the file.
                safe_join(&root, path)?;
                let (encoding, converts, lfs) = worktree_attrs(&self.cli, &root, path).await?;
                Side::Worktree { root, encoding, converts, lfs }
            }
        })
    }

    /// The `graph` read, typed: a native UI takes it as it is, with no JSON between. `shown`: the
    /// read is for the tab on screen, whose worktree the watcher then keeps responsive; a
    /// background tab's read leaves that as it was.
    #[allow(clippy::too_many_arguments)]
    pub async fn graph_payload(
        &self,
        repo: u32,
        limit: Option<u32>,
        pin: Option<PinSetting>,
        rescan: Option<bool>,
        active: Option<String>,
        view: Option<gitvolt_graph::ViewSpec>,
        shown: bool,
    ) -> Result<GraphPayload, GbError> {
        match self.graph(repo, limit, pin, rescan, active, view, None, shown).await? {
            GraphRead::Plain(payload) => Ok(*payload),
            GraphRead::Versioned(_) => Err(GbError::other("a graph read without `since` answered versioned")),
        }
    }

    /// `graph_payload` naming the version the caller holds (`since`, 0 for none): only what changed
    /// since, when the core still keeps that version (`GraphVersions`), else the whole payload.
    #[allow(clippy::too_many_arguments)]
    pub async fn graph_since(
        &self,
        repo: u32,
        limit: Option<u32>,
        pin: Option<PinSetting>,
        active: Option<String>,
        view: Option<gitvolt_graph::ViewSpec>,
        shown: bool,
        since: u32,
    ) -> Result<GraphAnswer, GbError> {
        let (h, payload) = self.build_graph(repo, limit, pin, None, active, view, shown).await?;
        Ok(h.graphs.answer(payload, since))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn graph(
        &self,
        repo: u32,
        limit: Option<u32>,
        pin: Option<PinSetting>,
        rescan: Option<bool>,
        active: Option<String>,
        view: Option<gitvolt_graph::ViewSpec>,
        since: Option<u32>,
        shown: bool,
    ) -> Result<GraphRead, GbError> {
        let (h, payload) = self.build_graph(repo, limit, pin, rescan, active, view, shown).await?;
        match since {
            Some(since) => h
                .graphs
                .reply(payload, since)
                .map(GraphRead::Versioned)
                .map_err(|e| GbError::other(format!("serialize: {e}"))),
            None => Ok(GraphRead::Plain(Box::new(payload))),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn build_graph(
        &self,
        repo: u32,
        limit: Option<u32>,
        pin: Option<PinSetting>,
        rescan: Option<bool>,
        active: Option<String>,
        view: Option<gitvolt_graph::ViewSpec>,
        shown: bool,
    ) -> Result<(Arc<RepoHandle>, GraphPayload), GbError> {
        let h = self.handle(repo)?;
        let mut opts = self.build_options(&h, limit, pin, active, view).await?;
        let laid_out = opts.active.as_deref().unwrap_or(&h.workdir);
        // The watcher keeps the worktree shown responsive (the others throttled).
        if shown {
            h.wip.set_active(laid_out);
        }
        // A watch being set up (the tab just opened or shown again): its first status of this
        // worktree stands in for this build's.
        if !rescan.unwrap_or(false) {
            let root = crate::platform::fs::canonicalize(laid_out).unwrap_or_else(|_| laid_out.to_path_buf());
            self.watch_settled(repo, &root).await;
        }
        opts.rescan = rescan.unwrap_or(false) || !self.status_is_watched(repo);
        let (payload, texts) = build_graph_with_text(h.repo.clone(), h.workdir.clone(), self.cli.clone(), opts).await?;
        {
            // Find searches this window now; the path index carries over (find.rs).
            let mut snapshot = h.snapshot.lock().expect("snapshot poisoned");
            let next = crate::find::FindSnapshot::new(texts, snapshot.as_deref());
            *snapshot = Some(Arc::new(next));
        }
        Ok((h, payload))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn graph_reveal(
        &self,
        repo: u32,
        limit: Option<u32>,
        pin: Option<PinSetting>,
        active: Option<String>,
        view: gitvolt_graph::ViewSpec,
        key: String,
        below: bool,
    ) -> Result<Option<RevealPayload>, GbError> {
        let h = self.handle(repo)?;
        let opts = self.build_options(&h, limit, pin, active, Some(view)).await?;
        crate::snapshot::reveal_graph(h.repo.clone(), h.workdir.clone(), self.cli.clone(), opts, &key, below).await
    }

    pub(super) async fn branch_preset_preview(
        &self,
        repo: u32,
        limit: Option<u32>,
        pin: Option<PinSetting>,
        view: gitvolt_graph::ViewSpec,
    ) -> Result<PresetPreview, GbError> {
        let h = self.handle(repo)?;
        let opts = self.build_options(&h, limit, pin, None, Some(view)).await?;
        crate::snapshot::preview_graph(h.repo.clone(), h.workdir.clone(), self.cli.clone(), opts).await
    }

    pub(super) async fn graph_hidden_owner(
        &self,
        repo: u32,
        limit: Option<u32>,
        pin: Option<PinSetting>,
        active: Option<String>,
        view: gitvolt_graph::ViewSpec,
        sha: String,
    ) -> Result<Option<String>, GbError> {
        let h = self.handle(repo)?;
        let opts = self.build_options(&h, limit, pin, active, Some(view)).await?;
        crate::snapshot::hidden_owner(h.repo.clone(), h.workdir.clone(), self.cli.clone(), opts, &sha).await
    }

    pub(super) async fn commit_message(&self, repo: u32, id: String) -> Result<CommitMessage, GbError> {
        let h = self.handle(repo)?;
        blocking(move || read_commit_message(&h.repo.to_thread_local(), &id)).await
    }

    pub(super) async fn commit_details(&self, repo: u32, id: String) -> Result<CommitDetailsPayload, GbError> {
        let h = self.handle(repo)?;
        let id = parse_oid(&id)?;
        blocking(move || commit_details(&h.repo.to_thread_local(), id)).await
    }

    pub(super) fn remotes(&self, repo: u32) -> Result<Vec<RemotePayload>, GbError> {
        let h = self.handle(repo)?;
        Ok(remotes(&h.repo.to_thread_local()))
    }

    pub(super) async fn file_list(&self, repo: u32, spec: DiffSpec) -> Result<Arc<FileListPayload>, GbError> {
        let h = self.handle(repo)?;
        // The active tab's watcher keeps its worktrees' WIP lists: no git process,
        // and no worktree lookup either (only a watched worktree's lists are kept). A
        // covered worktree's first read computes and keeps them.
        if let DiffSpec::Wip { worktree, staged } = &spec
            && self.status_is_watched(repo)
            && h.wip.covered(Path::new(worktree))
        {
            let lists = match h.wip.fresh_lists(Path::new(worktree)) {
                Some(l) => l,
                None => {
                    // One computation for requests at once (a WIP row's two lists).
                    let _computing = h.wip.list_read(Path::new(worktree)).await;
                    match h.wip.fresh_lists(Path::new(worktree)) {
                        Some(l) => l,
                        None => {
                            crate::watch::read_and_keep_lists(
                                &h.repo,
                                &self.cli,
                                &h.wip,
                                &crate::platform::fs::canonicalize(Path::new(worktree))?,
                            )
                            .await?
                        }
                    }
                }
            };
            // Read: an inactive worktree's watcher keeps them current while they are.
            h.wip.mark_served(Path::new(worktree));
            return Ok(if *staged { lists.staged.clone() } else { lists.unstaged.clone() });
        }
        let wt = match &spec {
            DiffSpec::Worktree { worktree, .. } | DiffSpec::Wip { worktree, .. } => {
                Some(self.worktree_dir(&h, worktree).await?)
            }
            DiffSpec::Commit { .. } | DiffSpec::Compare { .. } => None,
        };
        Ok(Arc::new(file_list_kept(&h.repo, &self.cli, &h.workdir, &spec, wt.as_deref(), Some(&h.wip_memo)).await?))
    }

    pub(super) async fn diff_contents(
        &self,
        repo: u32,
        path: String,
        old: BlobSource,
        new: BlobSource,
        force: bool,
        old_path: Option<String>,
    ) -> Result<DiffContentsPayload, GbError> {
        let h = self.handle(repo)?;
        let old = self.resolve_side(&h, &path, old).await?;
        let new = self.resolve_side(&h, &path, new).await?;
        let (repo, p, o, n) = (h.repo.clone(), path.clone(), old.clone(), new.clone());
        let mut c =
            blocking(move || diff_contents_renamed(&repo.to_thread_local(), &p, old_path.as_deref(), &o, &n, force))
                .await?;
        // A binary shows as a capped hex dump: no large-file prompt, whatever its size.
        crate::hex::ungate_binary(&h.repo, &self.cli, &h.workdir, &path, &old, &new, &mut c).await?;
        Ok(c)
    }

    pub(super) async fn hex_dump(
        &self,
        repo: u32,
        path: String,
        old: BlobSource,
        new: BlobSource,
    ) -> Result<HexDumpPayload, GbError> {
        let h = self.handle(repo)?;
        let old = self.resolve_side(&h, &path, old).await?;
        let new = self.resolve_side(&h, &path, new).await?;
        crate::hex::hex_dump(&h.repo, &self.cli, &h.workdir, &path, old, new, crate::hex::HEX_CAP).await
    }

    pub(super) async fn tree_files(&self, repo: u32, id: String) -> Result<Vec<String>, GbError> {
        let h = self.handle(repo)?;
        let id = parse_oid(&id)?;
        blocking(move || tree_files(&h.repo.to_thread_local(), id)).await
    }

    pub(super) async fn worktree_files(&self, repo: u32, worktree: String) -> Result<Vec<String>, GbError> {
        let h = self.handle(repo)?;
        let root = self.worktree_dir(&h, &worktree).await?;
        blocking(move || crate::tree::worktree_files(&root)).await
    }

    pub(super) async fn worktree_path_kind(
        &self,
        repo: u32,
        worktree: String,
        path: String,
    ) -> Result<Option<PathKind>, GbError> {
        let h = self.handle(repo)?;
        let root = self.worktree_dir(&h, &worktree).await?;
        blocking(move || crate::tree::path_kind(&root, &path)).await
    }

    pub(super) async fn signature(&self, repo: u32, id: String) -> Result<SignaturePayload, GbError> {
        let h = self.handle(repo)?;
        let id = parse_oid(&id)?;
        let cache_key = (h.repo.git_dir().to_path_buf(), id);
        let (repo_handle, include) = (h.repo.clone(), self.cli.include_path());
        let stamp = blocking(move || {
            let repo = repo_handle.to_thread_local();
            Ok(crate::signature::config_stamp(
                repo.git_dir(),
                repo.common_dir(),
                include.as_deref(),
                crate::signature::config_files(&repo),
            ))
        })
        .await?;
        if let Some(s) = self.signatures.lock().expect("signatures poisoned").get(&cache_key, &stamp) {
            return Ok(s);
        }
        let flight = {
            let mut flights = self.signing.lock().expect("signing poisoned");
            match flights.get(&cache_key) {
                Some(f) => f.clone(),
                None => {
                    let (cli, workdir, repo, tmp) =
                        (self.cli.clone(), h.workdir.clone(), h.repo.clone(), self.tmp_dir());
                    let f = async move {
                        let signed = parse_commit(&read_commit(&repo.to_thread_local(), id)?)?.signed;
                        signature_status(&cli, &workdir, &tmp?, id, signed).await
                    }
                    .boxed()
                    .shared();
                    flights.insert(cache_key.clone(), f.clone());
                    f
                }
            }
        };
        let s = flight.clone().await;
        // Kept before the flight goes, so a request in between finds one or the other.
        if let Ok(s) = &s {
            self.signatures.lock().expect("signatures poisoned").put(cache_key.clone(), s.clone(), stamp);
        }
        let mut flights = self.signing.lock().expect("signing poisoned");
        if flights.get(&cache_key).is_some_and(|f| f.ptr_eq(&flight)) {
            flights.remove(&cache_key);
        }
        s
    }

    /// The tab shown is on `worktree` of `repo`: the watcher keeps it responsive (the others
    /// throttled), as a shown tab's graph read does, for a tab shown again with nothing to read.
    pub fn show_worktree(&self, repo: u32, worktree: &str) {
        let Ok(h) = self.handle(repo) else { return };
        let path = crate::platform::fs::canonicalize(Path::new(worktree)).unwrap_or_else(|_| h.workdir.clone());
        h.wip.set_active(&path);
    }

    pub(super) async fn repo_info(&self, repo: u32) -> Result<RepoInfoPayload, GbError> {
        let h = self.handle(repo)?;
        crate::shelldata::repo_info(&h.repo, &h.workdir).await
    }

    pub(super) async fn sidebar(&self, repo: u32) -> Result<SidebarPayload, GbError> {
        let h = self.handle(repo)?;
        let mut s = crate::shelldata::sidebar(&h.repo, &h.workdir, &self.submodules).await?;
        crate::write::rewrites::annotate(&self.data_dir, &h.common_dir, &h.repo.to_thread_local(), &mut s.locals);
        Ok(s)
    }

    pub(super) async fn last_push(&self, repo: u32, remote_ref: String) -> Result<Option<LastPushPayload>, GbError> {
        let h = self.handle(repo)?;
        blocking(move || crate::shelldata::last_push(&h.repo, &remote_ref)).await
    }

    pub(super) async fn lfs_status(&self, repo: u32, recheck: Option<bool>) -> Result<LfsStatusPayload, GbError> {
        let h = self.handle(repo)?;
        let r = h.repo.clone();
        let used = blocking(move || Ok(crate::lfs::uses_lfs(&r.to_thread_local()))).await?;
        let version = {
            let mut known = self.lfs_version.lock().await;
            match known.as_ref().filter(|_| !recheck.unwrap_or(false)) {
                Some(v) => v.clone(),
                None => {
                    let v = crate::lfs::installed(&self.cli, &h.workdir).await;
                    *known = Some(v.clone());
                    v
                }
            }
        };
        let patterns = crate::lfs::top_patterns(&h.workdir);
        // A fresh read of the config: `git lfs install` may have run since the repo opened.
        let filter = gix::open(&h.workdir).is_ok_and(|r| crate::lfs::filter_configured(&r));
        Ok(crate::lfs::LfsStatusPayload {
            used,
            version,
            install_url: crate::lfs::INSTALL_URL.into(),
            patterns,
            filter,
        })
    }

    pub(super) async fn lfs_tracked(
        &self,
        repo: u32,
        worktree: String,
        paths: Vec<String>,
    ) -> Result<Vec<String>, GbError> {
        let h = self.handle(repo)?;
        let root = self.worktree_dir(&h, &worktree).await?;
        crate::lfs::tracked(&self.cli, &root, &paths).await
    }

    pub(super) async fn staging_state(&self, repo: u32, worktree: String) -> Result<StagingUndoState, GbError> {
        let h = self.handle(repo)?;
        let root = self.worktree_dir(&h, &worktree).await?;
        crate::journal::staging::read_state(self, &root)
    }

    pub(super) async fn head_on_upstream(&self, repo: u32, worktree: String) -> Result<Option<String>, GbError> {
        let h = self.handle(repo)?;
        let root = self.worktree_dir(&h, &worktree).await?;
        crate::write::commit::head_on_upstream(&root).await
    }

    pub(super) async fn suggest_worktree_path(&self, repo: u32, branch: String) -> Result<String, GbError> {
        let h = self.handle(repo)?;
        crate::write::worktree::suggest(&h.workdir, &branch).await
    }

    pub(super) async fn commit_identity(&self, repo: u32, worktree: String) -> Result<Option<CommitIdentity>, GbError> {
        let h = self.handle(repo)?;
        let root = self.worktree_dir(&h, &worktree).await?;
        self.commit_identity_of(&h, &root).await
    }

    pub(super) async fn wip_hunks(
        &self,
        repo: u32,
        worktree: String,
        path: String,
        staged: bool,
    ) -> Result<HunksPayload, GbError> {
        let h = self.handle(repo)?;
        let root = self.worktree_dir(&h, &worktree).await?;
        crate::hunks::wip_hunks(&self.cli, &root, &path, staged).await
    }

    pub(super) async fn selection_lines(
        &self,
        repo: u32,
        worktree: String,
        path: String,
        staged: bool,
        selection: crate::write::patch::StageSelection,
    ) -> Result<SelectionLines, GbError> {
        let h = self.handle(repo)?;
        let root = self.worktree_dir(&h, &worktree).await?;
        crate::write::stage_patch::selection_lines(&self.cli, &root, &path, staged, &selection).await
    }

    pub(super) fn gitflow_finished_tag(&self, repo: u32, branch: String) -> Result<Option<String>, GbError> {
        let local = self.handle(repo)?.repo.to_thread_local();
        Ok(crate::write::gitflow::read(&local)
            .map(|c| crate::write::gitflow::finished_tag(&local, &c, &branch))
            .transpose()?
            .flatten())
    }

    pub(super) async fn blob_bytes(&self, repo: u32, path: String, side: BlobSource) -> Result<Bytes, GbError> {
        let h = self.handle(repo)?;
        let side = self.resolve_side(&h, &path, side).await?;
        let repo = h.repo.clone();
        blocking(move || crate::blob::raw_bytes(&repo.to_thread_local(), &path, &side, crate::diff::MAX_FORCED_BYTES))
            .await
            .map(Bytes)
    }
}

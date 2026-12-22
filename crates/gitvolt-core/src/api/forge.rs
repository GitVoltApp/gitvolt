//! The forge and avatar requests' handlers, and the remotes a repository's forge calls see.

use super::{Api, RepoFacts, RepoHandle, blocking};
use crate::avatar::AvatarPayload;
use crate::error::{GbError, GbErrorKind};
use crate::events::AppEvent;
use crate::forge::create::CreateContext;
use crate::forge::hub::RepoProjects;
use crate::forge::image::ForgeImage;
use crate::forge::mrs::{BranchMrs, CachedMrs, CommitPipelines, MrList};
use crate::forge::stack::{StackSync, StackView};
use crate::forge::types::{
    CreateOutcome, ForgeDiscussion, ForgeLabel, ForgeMr, ForgeMrDetail, ForgeNote, ForgeProject, ForgeProjectSettings,
    ForgeReaction, ForgeUser, ForkPage, Fresh, PartFailure, PeopleLimits, ReviewDiff, ReviewDraft, ReviewDrafts,
    ReviewOutcome, SubmitOutcome, ThreadState,
};
use crate::remotes::HostKind;
use std::sync::Arc;

/// A forge project as `Profile::remote_forge_projects` names it: `host/path`, the host in lower case.
pub fn forge_project_key(host: &str, path: &str) -> String {
    format!("{}/{}", host.to_ascii_lowercase(), path.trim_matches('/'))
}

impl Api {
    /// The repo's remotes for the forge, the chosen main remote (when it still exists) flagged,
    /// each carrying the repository's chosen forge account (used where it's on the remote's host:
    /// `hub::account_for_selected`).
    pub(crate) fn forge_remotes_of(&self, h: &RepoHandle) -> Vec<crate::payload::RemotePayload> {
        self.flag_remotes(crate::details::forge_remotes(&h.repo.to_thread_local()), &h.workdir.to_string_lossy())
    }

    /// `forge_remotes_of` for any repository the app knows by `repo`, on this machine or a remote agent's (`facts`).
    pub(crate) async fn forge_remotes(&self, repo: u32) -> Result<Vec<crate::payload::RemotePayload>, GbError> {
        let facts = self.facts(repo)?;
        self.forge_remotes_from(&*facts).await
    }

    async fn forge_remotes_from(&self, facts: &dyn RepoFacts) -> Result<Vec<crate::payload::RemotePayload>, GbError> {
        Ok(self.forge_remotes_asked(facts).await?.0)
    }

    /// The remotes for the forge, and those of a remote repository the user hasn't agreed to use their accounts for
    /// (`remote_forge_projects`): in the first list those have no host or path, so no forge request can be about
    /// them, and no answer to one goes back to the agent.
    async fn forge_remotes_asked(
        &self,
        facts: &dyn RepoFacts,
    ) -> Result<(Vec<crate::payload::RemotePayload>, Vec<crate::payload::RemotePayload>), GbError> {
        let mut list = self.flag_remotes(facts.remotes().await?, &facts.key());
        let Some(machine) = facts.machine() else { return Ok((list, Vec::new())) };
        let agreed = self.store.with_profile(|p| p.remote_forge_projects.get(&machine).cloned().unwrap_or_default());
        let mut unasked = Vec::new();
        for r in &mut list {
            let project = r.host.as_deref().zip(r.path.as_deref()).map(|(h, p)| forge_project_key(h, p));
            if !project.is_some_and(|p| agreed.contains(&p)) {
                unasked.push(r.clone());
                (r.host, r.path) = (None, None);
            }
        }
        Ok((list, unasked))
    }

    /// The profile's main remote and forge account for the repository at `key` (`Profile::repos`), on its remotes.
    fn flag_remotes(
        &self,
        mut list: Vec<crate::payload::RemotePayload>,
        key: &str,
    ) -> Vec<crate::payload::RemotePayload> {
        let (target, account) = self.store.with_profile(|p| {
            let repo = p.repos.get(key);
            (repo.and_then(|r| r.forge_target_remote.clone()), repo.and_then(|r| r.forge_account.clone()))
        });
        if let Some(c) = &target {
            for r in &mut list {
                r.main = &r.name == c;
            }
        }
        if let Some(account) = &account {
            for r in &mut list {
                r.account = Some(account.clone());
            }
        }
        list
    }

    pub(crate) fn forge_hub(&self) -> Result<&Arc<crate::forge::hub::ForgeHub>, GbError> {
        self.forge
            .as_ref()
            .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "Forge accounts aren't available here"))
    }

    /// Harness reset: forgets cached providers, statuses and projects.
    pub fn forge_reset(&self) {
        if let Some(h) = &self.forge {
            h.reset();
        }
    }

    pub(super) async fn avatar(
        &self,
        email: String,
        repo: Option<u32>,
        name: Option<String>,
    ) -> Result<Option<AvatarPayload>, GbError> {
        // --- the forges first ---
        // Only the asking tab's own forge: the email never goes to an unrelated account.
        let forge_avatars = self.store.with_settings(|s| s.forge_avatars);
        if forge_avatars
            && let (Some(hub), Some(repo)) = (&self.forge, repo)
            && let Ok(list) = self.forge_remotes(repo).await
            && let Some(found) = hub.avatar(&self.store, &list, &email).await
        {
            return Ok(Some(found));
        }
        // No Gravatar can exist for a GitHub noreply address; the steps after still run.
        let noreply = crate::avatar::is_github_noreply(&email);
        let gravatar = match &self.avatars {
            Some(p) if !noreply => p.avatar(&email).await,
            _ => Ok(None),
        };
        if let Ok(Some(found)) = gravatar {
            return Ok(Some(found));
        }
        // --- GitHub commit-author avatars: last, the repo's forge project (then by name) ---
        if forge_avatars
            && let (Some(hub), Some(repo)) = (&self.forge, repo)
            && let Ok(list) = self.forge_remotes(repo).await
            && let Some(found) = hub.author_avatar(&self.store, &list, &email, name.as_deref()).await
        {
            return Ok(Some(found));
        }
        // --- end GitHub commit-author avatars ---
        // Account-less, for an `<id>+<login>` noreply address: GitHub's picture by the id
        // alone. Both settings must be on: it asks a forge, and it loads an avatar.
        if forge_avatars
            && crate::avatar::github_noreply_id(&email).is_some()
            && let Some(p) = &self.avatars
            && let Ok(Some(found)) = p.github_noreply_avatar(&email).await
        {
            return Ok(Some(found));
        }
        gravatar
    }

    pub(super) async fn forge_avatar_image(&self, url: String) -> Result<Option<AvatarPayload>, GbError> {
        let (forge_avatars, gravatar) = self.store.with_settings(|s| (s.forge_avatars, s.gravatar));
        match &self.forge {
            Some(hub) if forge_avatars => Ok(hub.avatar_at(&self.store, &url, gravatar).await),
            _ => Ok(Option::<AvatarPayload>::None),
        }
    }

    pub(super) async fn forge_image(&self, repo: u32, url: String, user_allowed: bool) -> Result<ForgeImage, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.image(&self.store, &list, &url, user_allowed).await
    }

    pub(super) async fn forge_video(&self, repo: u32, url: String, user_allowed: bool) -> Result<ForgeImage, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.video(&self.store, &list, &url, user_allowed).await
    }

    pub(super) async fn forge_open_video(&self, repo: u32, url: String, user_allowed: bool) -> Result<(), GbError> {
        let list = self.forge_remotes(repo).await?;
        let cache = self
            .open_cache
            .clone()
            .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "videos can't be opened here"))?;
        let opener = self.url_opener.clone().ok_or_else(|| GbError::other("opening files isn't available here"))?;
        let (mime, base64) = match self.forge_hub()?.video(&self.store, &list, &url, user_allowed).await? {
            crate::forge::ForgeImage::Found { mime, base64 } => (mime, base64),
            crate::forge::ForgeImage::Missing { reason } => {
                return Err(GbError::new(GbErrorKind::NotFound, format!("Couldn't load the video: {reason}")));
            }
            _ => return Err(GbError::new(GbErrorKind::NotFound, "Couldn't load the video")),
        };
        let (key, name) = (crate::forge::image::video_key(&url), crate::forge::image::video_file_name(&url, &mime));
        let path = blocking(move || {
            use base64::Engine;
            let bytes =
                base64::engine::general_purpose::STANDARD.decode(base64).map_err(|e| GbError::other(e.to_string()))?;
            crate::open_copy::write_copy(&cache, &key, &name, &bytes)
        })
        .await?;
        opener(&path.to_string_lossy())?;
        Ok(())
    }

    pub(super) async fn detect_forge(&self, host: String) -> Result<HostKind, GbError> {
        use crate::{forge::ForgeKind, remotes::HostKind};
        let host = crate::forge::accounts::normalize_host(&host)?;
        let by_name = crate::remotes::host_kind(&host);
        if by_name != HostKind::Generic {
            return Ok(by_name);
        }
        let asked = self.forge_hub()?.connector().detect_host(&host).await?;
        Ok(match asked {
            Some(ForgeKind::Forgejo) => HostKind::Forgejo,
            Some(ForgeKind::GitLab) => HostKind::GitLab,
            Some(ForgeKind::GitHub) => HostKind::GitHub,
            None => HostKind::Generic,
        })
    }

    pub(super) fn forge_token_page(
        &self,
        host: String,
        kind: crate::forge::ForgeKind,
        classic: bool,
    ) -> Result<String, GbError> {
        let host = crate::forge::accounts::normalize_host(&host)?;
        crate::forge::accounts::check_kind_host(kind, &host)?;
        Ok(crate::forge::accounts::token_page_url_for(kind, &host, classic))
    }

    pub(super) async fn forge_repo_projects(&self, repo: u32, refresh: bool) -> Result<RepoProjects, GbError> {
        let (list, unasked) = self.forge_remotes_asked(&*self.facts(repo)?).await?;
        match &self.forge {
            Some(hub) => {
                // A fork relationship this lookup learned (or saw change) moves the default
                // trunk: the graph refreshes once.
                let before = hub.cached_forks(&self.store, &list);
                let mut projects = hub.repo_projects(&self.store, &list, refresh).await;
                if hub.cached_forks(&self.store, &list) != before {
                    self.bus.emit(AppEvent::RefsUpdated { repo });
                }
                // A remote repository's remote on a host with an account, not agreed to: the forge section asks.
                let accounts = self.store.profile_accounts().forge_accounts;
                for r in unasked {
                    let account = r
                        .host
                        .as_deref()
                        .and_then(|h| crate::forge::hub::account_for_selected(&accounts, h, r.account.as_deref()));
                    let (Some(rp), Some(account)) = (projects.remotes.iter_mut().find(|p| p.remote == r.name), account)
                    else {
                        continue;
                    };
                    (rp.host, rp.path, rp.account, rp.account_id) =
                        (r.host, r.path, Some(account.kind), Some(account.id.clone()));
                    rp.confirm = true;
                }
                if projects.target.is_none() {
                    projects.target = projects.remotes.iter().find(|r| r.confirm).map(|r| r.remote.clone());
                }
                Ok(projects)
            }
            None => Ok(crate::forge::hub::RepoProjects::without_accounts(&list)),
        }
    }

    pub(super) async fn forge_project_settings(
        &self,
        repo: u32,
        remote: String,
    ) -> Result<ForgeProjectSettings, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.project_settings(&self.store, &list, &remote).await
    }

    pub(super) async fn forge_forks(
        &self,
        repo: u32,
        remote: String,
        page: u32,
        per_page: u32,
    ) -> Result<ForkPage, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.forks_page(&self.store, &list, &remote, page, per_page).await
    }

    pub(super) async fn forge_mr_list(&self, repo: u32, filter: crate::forge::MrFilter) -> Result<MrList, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.mr_list(&self.store, &list, filter).await
    }

    pub(super) async fn forge_branch_mrs(&self, repo: u32, refs: Vec<String>) -> Result<BranchMrs, GbError> {
        let facts = self.facts(repo)?;
        let list = self.forge_remotes_from(&*facts).await?;
        // A failure costs only the tips (no merged/closed badge this poll) and the stack-base skip, never the poll.
        let tips = facts.badge_refs(refs.clone()).await.unwrap_or_else(|e| {
            tracing::warn!("forge badges: couldn't read the refs' tips: {}", e.message);
            Default::default()
        });
        self.forge_hub()?.branch_mrs(&self.store, &list, &refs, &tips).await
    }

    pub(super) async fn forge_commit_pipelines(
        &self,
        repo: u32,
        shas: Vec<String>,
        ask: crate::forge::PipelineAsk,
    ) -> Result<CommitPipelines, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.commit_pipelines(&self.store, &list, shas, ask).await
    }

    pub(super) async fn forge_cached_mrs(
        &self,
        repo: u32,
        refs: Vec<String>,
        filter: crate::forge::MrFilter,
    ) -> Result<Option<CachedMrs>, GbError> {
        let Some(hub) = self.forge.clone() else { return Ok(None::<crate::forge::mrs::CachedMrs>) };
        let facts = self.facts(repo)?;
        let list = self.forge_remotes_from(&*facts).await?;
        let tips = facts.badge_refs(refs.clone()).await.unwrap_or_default();
        Ok(hub.cached_mrs(&self.store, &list, &refs, &tips, filter))
    }

    pub(super) async fn forge_mr_detail(&self, repo: u32, number: u64) -> Result<Fresh<ForgeMrDetail>, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.mr_detail(&self.store, &list, number).await
    }

    pub(super) async fn forge_mr_card(&self, repo: u32, number: u64) -> Result<Fresh<ForgeMrDetail>, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.mr_card(&self.store, &list, number).await
    }

    pub(super) async fn forge_refresh(&self, repo: u32) -> Result<(), GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.expire_fresh(&self.store, &list).await?;
        Ok(())
    }

    pub(super) async fn forge_mr_discussions(
        &self,
        repo: u32,
        number: u64,
    ) -> Result<Fresh<Vec<ForgeDiscussion>>, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.mr_discussions(&self.store, &list, number).await
    }

    pub(super) async fn forge_project_by_path(&self, repo: u32, path: String) -> Result<ForgeProject, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.project_by_path(&self.store, &list, &path).await
    }

    pub(super) async fn forge_reply(
        &self,
        repo: u32,
        number: u64,
        discussion: Option<String>,
        body: String,
    ) -> Result<ForgeNote, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.reply(&self.store, &list, number, crate::forge::NewNote { discussion, body }).await
    }

    pub(super) async fn forge_approve(&self, repo: u32, number: u64) -> Result<(), GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.approve(&self.store, &list, number).await?;
        Ok(())
    }

    pub(super) async fn forge_request_changes(&self, repo: u32, number: u64, body: String) -> Result<(), GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.request_changes(&self.store, &list, number, body).await?;
        Ok(())
    }

    pub(super) async fn forge_review(
        &self,
        repo: u32,
        number: u64,
        review: crate::forge::ReviewSubmit,
    ) -> Result<ReviewOutcome, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.review(&self.store, &list, number, review).await
    }

    pub(super) async fn forge_people_limits(&self, repo: u32, remote: String) -> Result<PeopleLimits, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.people_limits(&self.store, &list, &remote).await
    }

    pub(super) async fn forge_set_subscribed(&self, repo: u32, number: u64, on: bool) -> Result<bool, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.set_subscribed(&self.store, &list, number, on).await
    }

    pub(super) async fn forge_react(
        &self,
        repo: u32,
        number: u64,
        note: crate::forge::NoteRef,
        name: String,
        on: bool,
    ) -> Result<Vec<ForgeReaction>, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.react(&self.store, &list, number, note, name, on).await
    }

    pub(super) async fn forge_edit_note(
        &self,
        repo: u32,
        number: u64,
        note: crate::forge::NoteRef,
        body: String,
    ) -> Result<ForgeNote, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.edit_note(&self.store, &list, number, note, body).await
    }

    pub(super) async fn forge_delete_note(
        &self,
        repo: u32,
        number: u64,
        note: crate::forge::NoteRef,
    ) -> Result<(), GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.delete_note(&self.store, &list, number, note).await?;
        Ok(())
    }

    pub(super) async fn forge_resolve(
        &self,
        repo: u32,
        number: u64,
        discussion: String,
        resolved: bool,
    ) -> Result<ThreadState, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.resolve(&self.store, &list, number, discussion, resolved).await
    }

    /// The MR's files and the lines each takes a comment on. With its diff `refs` (the drafts' read
    /// has them) and their commits here, worked out from the repository's own diff of its merge
    /// base and head, as GitLab and GitHub work theirs out: the forge's diff isn't read, unless a
    /// GitLab file is big enough that only the forge knows whether it has a diff for it. Else the
    /// forge's diff, and the lines of the files it sent none for worked out here. The merge base
    /// is GitLab's `base_sha`, GitHub's base branch's tip and the head's; the Compare that review
    /// mode lives on has already brought them in. A read: nothing is fetched.
    pub(super) async fn forge_review_diff(
        &self,
        repo: u32,
        number: u64,
        refs: Option<crate::forge::DiffRefs>,
    ) -> Result<ReviewDiff, GbError> {
        let facts = self.facts(repo)?;
        let list = self.forge_remotes_from(&*facts).await?;
        let hub = self.forge_hub()?;
        if let Some(refs) = refs
            && let Some(kind) = hub.review_lines_here(&self.store, &list).await
            && let Ok(Some(base)) = facts.merge_base(&refs.base_sha, &refs.head_sha).await
            && let Some(here) = facts.files_here(&base, &refs.head_sha).await
        {
            let unsure = kind == crate::forge::ForgeKind::GitLab
                && here.iter().any(|f| !f.file.too_large && f.bytes > crate::forge::review::GITLAB_PATCH_BYTES);
            let mut files: Vec<_> = here.into_iter().map(|f| f.file).collect();
            if unsure {
                match hub.review_diff(&self.store, &list, number).await {
                    Ok(forge) if forge.refs.head_sha == refs.head_sha => {
                        for f in
                            files.iter_mut().filter(|f| forge.files.iter().any(|g| g.path == f.path && g.too_large))
                        {
                            (f.too_large, f.lines) = (true, Vec::new());
                        }
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!("GitLab's say on its large files of !{number}: {}", e.message),
                }
            }
            return Ok(ReviewDiff { refs, files });
        }
        let mut diff = hub.review_diff(&self.store, &list, number).await?;
        if diff.files.iter().any(|f| f.unsent)
            && let Ok(Some(base)) = facts.merge_base(&diff.refs.base_sha, &diff.refs.head_sha).await
        {
            facts.work_out_unsent(&base, &diff.refs.head_sha, &mut diff.files).await;
        }
        Ok(diff)
    }

    pub(super) async fn forge_review_drafts(&self, repo: u32, number: u64) -> Result<ReviewDrafts, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.review_drafts(&self.store, &list, number).await
    }

    pub(super) async fn forge_add_draft(
        &self,
        repo: u32,
        number: u64,
        comment: crate::forge::NewReviewComment,
    ) -> Result<ReviewDraft, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.add_draft(&self.store, &list, number, comment).await
    }

    pub(super) async fn forge_edit_draft(
        &self,
        repo: u32,
        number: u64,
        id: String,
        body: String,
    ) -> Result<ReviewDraft, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.edit_draft(&self.store, &list, number, id, body).await
    }

    pub(super) async fn forge_delete_draft(&self, repo: u32, number: u64, id: String) -> Result<(), GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.delete_draft(&self.store, &list, number, id).await?;
        Ok(())
    }

    pub(super) async fn forge_submit_review(
        &self,
        repo: u32,
        number: u64,
        review: crate::forge::ReviewSubmit,
    ) -> Result<SubmitOutcome, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.submit_review(&self.store, &list, number, review).await
    }

    pub(super) async fn forge_discard_review(&self, repo: u32, number: u64) -> Result<u32, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.discard_review(&self.store, &list, number).await
    }

    pub(super) async fn forge_comment_now(
        &self,
        repo: u32,
        number: u64,
        comment: crate::forge::NewReviewComment,
    ) -> Result<ForgeDiscussion, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.comment_now(&self.store, &list, number, comment).await
    }

    pub(super) async fn forge_merge(
        &self,
        repo: u32,
        number: u64,
        options: crate::forge::MergeOptions,
    ) -> Result<ForgeMr, GbError> {
        let list = self.forge_remotes(repo).await?;
        // --- dependents first, so deleting the branch can't close them ---
        let hub = self.forge_hub()?;
        let guard = hub.before_merge(&self.store, &list, number, options.delete_source_branch).await?;
        let merged = hub.merge(&self.store, &list, number, options).await;
        match merged {
            Err(e) => Err(hub.merge_failed(&self.store, &list, &guard, e).await),
            ok => ok,
        }
    }

    pub(super) async fn forge_edit_mr(
        &self,
        repo: u32,
        number: u64,
        edit: crate::forge::MrEdit,
    ) -> Result<ForgeMr, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.edit_mr(&self.store, &list, number, edit).await
    }

    pub(super) async fn forge_set_draft(&self, repo: u32, number: u64, draft: bool) -> Result<ForgeMr, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.set_draft(&self.store, &list, number, draft).await
    }

    pub(super) async fn forge_set_auto_merge(
        &self,
        repo: u32,
        number: u64,
        options: crate::forge::MergeOptions,
    ) -> Result<ForgeMr, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.set_auto_merge(&self.store, &list, number, options).await
    }

    pub(super) async fn forge_cancel_auto_merge(&self, repo: u32, number: u64) -> Result<ForgeMr, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.cancel_auto_merge(&self.store, &list, number).await
    }

    pub(super) async fn forge_update_branch(
        &self,
        repo: u32,
        number: u64,
        how: crate::forge::BranchUpdate,
        expected_sha: Option<String>,
    ) -> Result<ForgeMr, GbError> {
        let list = self.forge_remotes(repo).await?;
        self.forge_hub()?.update_branch(&self.store, &list, number, how, expected_sha).await
    }

    pub(super) async fn forge_create_context(
        &self,
        repo: u32,
        remote: String,
        source_remote: String,
        branch: String,
        target: String,
    ) -> Result<CreateContext, GbError> {
        let hub = self.forge_hub()?;
        let facts = self.facts(repo)?;
        let list = self.forge_remotes_from(&*facts).await?;
        let ask = crate::forge::hub::CreateAsk {
            remote: &remote,
            source_remote: &source_remote,
            branch: &branch,
            target: &target,
        };
        hub.create_context(&self.store, &*facts, &list, ask).await
    }

    pub(super) async fn forge_search_users(
        &self,
        repo: u32,
        remote: String,
        query: String,
    ) -> Result<Vec<ForgeUser>, GbError> {
        let hub = self.forge_hub()?;
        let list = self.forge_remotes(repo).await?;
        hub.search_users(&self.store, &list, &remote, &query).await
    }

    pub(super) async fn forge_labels(
        &self,
        repo: u32,
        remote: String,
        query: String,
    ) -> Result<Vec<ForgeLabel>, GbError> {
        let hub = self.forge_hub()?;
        let list = self.forge_remotes(repo).await?;
        hub.labels(&self.store, &list, &remote, &query).await
    }

    pub(super) async fn forge_create_mr(
        &self,
        repo: u32,
        remote: String,
        req: crate::forge::CreateMr,
    ) -> Result<CreateOutcome, GbError> {
        let hub = self.forge_hub()?;
        let list = self.forge_remotes(repo).await?;
        hub.create_mr(&self.store, &list, &remote, &req).await
    }

    pub(super) async fn forge_complete_create(
        &self,
        repo: u32,
        remote: String,
        number: u64,
        req: crate::forge::CreateMr,
        parts: Vec<crate::forge::CreatePart>,
    ) -> Result<Vec<PartFailure>, GbError> {
        let hub = self.forge_hub()?;
        let list = self.forge_remotes(repo).await?;
        hub.complete_create(&self.store, &list, &remote, number, &req, &parts).await
    }

    pub(super) async fn forge_stack(
        &self,
        repo: u32,
        branches: Vec<String>,
        base: String,
        base_ref: String,
    ) -> Result<StackView, GbError> {
        let hub = self.forge_hub()?;
        let facts = self.facts(repo)?;
        let list = self.forge_remotes_from(&*facts).await?;
        let prefills = facts.stack_prefills(&branches, &base_ref).await;
        hub.stack_view(&self.store, &list, &branches, &base, prefills).await
    }

    pub(super) async fn forge_sync_stack(
        &self,
        repo: u32,
        branches: Vec<String>,
        base: String,
    ) -> Result<StackSync, GbError> {
        let hub = self.forge_hub()?;
        let list = self.forge_remotes(repo).await?;
        hub.sync_stack(&self.store, &list, &branches, &base).await
    }

    pub(super) async fn forge_retarget(&self, repo: u32, number: u64, target: String) -> Result<ForgeMr, GbError> {
        let hub = self.forge_hub()?;
        let list = self.forge_remotes(repo).await?;
        hub.retarget_mr(&self.store, &list, number, &target).await
    }
}

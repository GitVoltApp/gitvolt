//! Forgejo's API v1 (Gitea's, which Forgejo keeps): identity, repositories, settings, forks,
//! avatars and pull requests. Its JSON is close to GitHub's REST, so this shares `github.rs`'s
//! pure helpers where the shapes match, with Forgejo's own words where they don't: review states
//! (`APPROVED`, `REQUEST_CHANGES`, `COMMENT`, `REQUEST_REVIEW`), merge styles (`Do`), a commit's
//! statuses as its checks, a draft as a `WIP:` title. No GraphQL, no rate limit by default, and
//! no avatar lookup by email. A thread is resolved through `pulls/comments/{id}/resolve` (an API
//! newer Forgejo has, forgejo/forgejo#14873; an older one answers 404). Line comments from the diff
//! are kept here as drafts and go in with their review, as one review POST with its comments (a
//! range is its first line and `extra_lines_count` lines after it, on one side): its API starts a
//! pending review only by posting a review,
//! which leaves an entry of its own in the PR's timeline. A pending review made on the web is read
//! and sent along. By area: `client.rs` (the token's user, the repository), `users.rs` (avatars,
//! people), `pulls.rs`, `reviews.rs`, `checks.rs` (statuses), and `json.rs` (the JSON).

use crate::avatar_cache::{DiskAvatarCache, image_at};
use crate::endpoints::HostEndpoints;
use crate::github::GitHubProvider;
use crate::http::{ClientConfig, HttpClient, HttpResponse};
use crate::known_names::KnownNames;
use crate::time::unix_now;
use gitvolt_core::avatar::AvatarPayload;
use gitvolt_core::error::GbError;
use gitvolt_core::forge::*;
use gitvolt_core::redact::Secret;
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

mod checks;
mod client;
/// Forgejo's JSON → the normalized types (pure).
pub mod json;
mod pulls;
mod reviews;
mod users;

pub const FORGEJO_HEADERS: [(&str, &str); 1] = [("Accept", "application/json")];
/// Forgejo's default `MAX_RESPONSE_ITEMS`: a larger `limit` is cut to it.
pub const PER_PAGE: u32 = 50;

/// What Forgejo's default `WORK_IN_PROGRESS_PREFIXES` mark a draft with, case aside.
pub const WIP_PREFIXES: [&str; 2] = ["WIP:", "[WIP]"];

/// Where a review thread's comments sit, so a reply lands in it (Forgejo groups a pull
/// request's code comments by file and line; its API has no reply-to).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadAt {
    pub path: String,
    /// The commented line (a range's first) on the new side, else 0.
    pub new_line: u64,
    pub old_line: u64,
    /// A range's lines after the first (`extra_lines_count`; 0: one line).
    pub extra: u64,
    pub commit: Option<String>,
}

/// A line comment kept until its review is sent: this session's, by PR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalDraft {
    pub id: u64,
    pub anchor: ReviewAnchor,
    pub body: String,
    /// The head it was written against.
    pub head: String,
}

pub struct ForgejoProvider {
    host: String,
    api_base: String,
    web: String,
    http: HttpClient,
    cache: Option<Arc<DiskAvatarCache>>,
    /// Lowercase email → avatar URL, from API data (a user's public email).
    learned: Mutex<HashMap<String, String>>,
    me: Mutex<Option<ForgeUser>>,
    me_failed: Mutex<Option<std::time::Instant>>,
    checks: crate::pipelines::PipelineCache,
    names: KnownNames,
    /// (repo, PR) → a review thread's first comment id → where it is (`reply`).
    threads: Mutex<HashMap<(String, u64), HashMap<u64, ThreadAt>>>,
    /// (repo, PR) → its review drafts not sent yet (`LocalDraft`).
    drafts: Mutex<HashMap<(String, u64), Vec<LocalDraft>>>,
    next_draft: std::sync::atomic::AtomicU64,
}

fn unreadable(host: &str, what: &str) -> GbError {
    GbError::other(format!("{host} sent a {what} GitVolt couldn't read"))
}

impl ForgejoProvider {
    pub fn new(host: &str, endpoints: &HostEndpoints, token: Secret, cache: Option<Arc<DiskAvatarCache>>) -> Self {
        let api_base = endpoints.api.trim_end_matches('/').to_string();
        let http = HttpClient::new(ClientConfig {
            host: host.into(),
            api_base: api_base.clone(),
            token: Some(token),
            headers: FORGEJO_HEADERS.to_vec(),
            timeout: crate::http::REQUEST_TIMEOUT,
        });
        Self {
            host: host.into(),
            api_base,
            web: endpoints.web.trim_end_matches('/').into(),
            http,
            cache,
            learned: Mutex::default(),
            me: Mutex::new(None),
            me_failed: Mutex::new(None),
            checks: Default::default(),
            names: KnownNames::default(),
            threads: Mutex::default(),
            drafts: Mutex::default(),
            next_draft: std::sync::atomic::AtomicU64::new(1),
        }
    }

    pub fn http(&self) -> &HttpClient {
        &self.http
    }

    /// See `HttpClient::with_change_counter`.
    pub fn with_change_counter(mut self, changes: crate::http::ChangeCounter) -> Self {
        self.http = self.http.with_change_counter(changes);
        self
    }

    fn fresh<T>(value: T, r: &HttpResponse) -> Fresh<T> {
        Fresh { value, not_modified: r.not_modified, poll_interval_secs: r.poll_interval_secs, fetched_at: unix_now() }
    }

    /// The account's own avatar paths: uploads (`/avatars/…`) and by email hash (`/avatar/…`).
    fn avatar_bases(&self) -> [String; 2] {
        [format!("{}/avatars", self.web), format!("{}/avatar", self.web)]
    }

    fn learn(&self, u: &ForgeUser) {
        if let (Some(email), Some(url)) = (&u.email, &u.avatar_url) {
            let email = email.trim().to_ascii_lowercase();
            if !email.is_empty() {
                self.learned.lock().expect("learned avatars poisoned").insert(email, url.clone());
            }
        }
        self.names.learn(u);
    }
}

// The longer methods are in their area's file (`client.rs`, `users.rs`, `pulls.rs`, `reviews.rs`),
// each an inherent method of the same name that these call (`Self::` finds an inherent method
// before the trait's).
impl ForgeProvider for ForgejoProvider {
    fn kind(&self) -> ForgeKind {
        ForgeKind::Forgejo
    }

    fn host(&self) -> &str {
        &self.host
    }

    fn export_responses(&self, project: &ForgeProject) -> Vec<StoredResponse> {
        let Ok(repo) = GitHubProvider::repo_url(&project.path) else { return Vec::new() };
        let base = self.http.url(&repo);
        self.http.export(|k| k.starts_with(&format!("{base}/pulls?")) || k == base)
    }

    fn import_responses(&self, entries: Vec<StoredResponse>) {
        self.http.import(entries);
    }

    fn responses_version(&self) -> u64 {
        self.http.stored_version()
    }

    fn take_request_stats(&self) -> RequestStats {
        self.http.take_stats()
    }

    /// Forgejo has none by default; one an instance sets is read from its headers as GitLab's.
    fn rate_limit(&self) -> RateLimitState {
        self.http.rate_limit()
    }

    fn expire_fresh(&self) {
        self.http.expire_fresh();
    }

    fn current_user(&self) -> ForgeFuture<'_, ForgeUser> {
        Box::pin(self.user_json())
    }

    /// A token's scopes can't be read back: whether it writes is `Unknown`, and a write it may
    /// not make is refused (403) when it's tried.
    fn check_token(&self) -> ForgeFuture<'_, TokenCheck> {
        Box::pin(async move { Ok(TokenCheck { user: self.user_json().await?, write: WriteAccess::Unknown }) })
    }

    fn version(&self) -> ForgeFuture<'_, Option<String>> {
        Self::version(self)
    }

    fn project<'a>(&'a self, path: &'a str) -> ForgeFuture<'a, Fresh<ForgeProject>> {
        Self::project(self, path)
    }

    fn project_settings<'a>(&'a self, project: &'a ForgeProject) -> ForgeFuture<'a, ForgeProjectSettings> {
        Self::project_settings(self, project)
    }

    fn forks<'a>(&'a self, project: &'a ForgeProject) -> ForgeFuture<'a, Vec<ForgeProject>> {
        Self::forks(self, project)
    }

    fn forks_page<'a>(&'a self, project: &'a ForgeProject, page: u32, per_page: u32) -> ForgeFuture<'a, ForkPage> {
        Self::forks_page(self, project, page, per_page)
    }

    /// The host's own avatar paths (or Gravatar's), checked by `avatar_fetch_url`, never with
    /// the token: `own_origin` is the API's, and avatars aren't under it.
    fn avatar_at<'a>(&'a self, url: &'a str) -> Option<ForgeFuture<'a, Option<AvatarPayload>>> {
        let bases = self.avatar_bases();
        let url = avatar_fetch_url(url, &[bases[0].as_str(), bases[1].as_str()])?;
        Some(Box::pin(async move { image_at(&self.http, self.cache.as_deref(), &url, &self.api_base).await }))
    }

    fn avatar_for_email<'a>(&'a self, email: &'a str) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Self::avatar_for_email(self, email)
    }

    fn avatar_for_name<'a>(&'a self, email: &'a str, name: &'a str) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Self::avatar_for_name(self, email, name)
    }

    fn open_mrs<'a>(&'a self, project: &'a ForgeProject, filter: MrFilter) -> ForgeFuture<'a, Fresh<Vec<ForgeMr>>> {
        Box::pin(self.list_open(project, filter, true))
    }

    fn open_mrs_light<'a>(
        &'a self,
        project: &'a ForgeProject,
        filter: MrFilter,
    ) -> ForgeFuture<'a, Fresh<Vec<ForgeMr>>> {
        Box::pin(self.list_open(project, filter, false))
    }

    fn mr_for_branch<'a>(
        &'a self,
        project: &'a ForgeProject,
        source: &'a SourceRef,
    ) -> ForgeFuture<'a, Fresh<Option<ForgeMr>>> {
        Self::mr_for_branch(self, project, source)
    }

    fn mr_detail<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, Fresh<ForgeMrDetail>> {
        Self::mr_detail(self, project, number)
    }

    fn discussions<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
    ) -> ForgeFuture<'a, Fresh<Vec<ForgeDiscussion>>> {
        Self::discussions(self, project, number)
    }

    fn commit_pipelines<'a>(
        &'a self,
        project: &'a ForgeProject,
        shas: &'a [String],
        ask: PipelineAsk,
    ) -> ForgeFuture<'a, PipelineReport> {
        Box::pin(async move { Ok(Self::commit_pipelines(self, project, shas, ask).await) })
    }

    fn reply<'a>(&'a self, project: &'a ForgeProject, number: u64, note: &'a NewNote) -> ForgeFuture<'a, ForgeNote> {
        Self::reply(self, project, number, note)
    }

    fn react<'a>(
        &'a self,
        project: &'a ForgeProject,
        _number: u64,
        note: &'a NoteRef,
        name: &'a str,
        on: bool,
    ) -> ForgeFuture<'a, Vec<ForgeReaction>> {
        Self::react(self, project, _number, note, name, on)
    }

    fn edit_note<'a>(
        &'a self,
        project: &'a ForgeProject,
        _number: u64,
        note: &'a NoteRef,
        body: &'a str,
    ) -> ForgeFuture<'a, ForgeNote> {
        Self::edit_note(self, project, _number, note, body)
    }

    fn delete_note<'a>(&'a self, project: &'a ForgeProject, _number: u64, note: &'a NoteRef) -> ForgeFuture<'a, ()> {
        Self::delete_note(self, project, _number, note)
    }

    fn approve<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ()> {
        Self::approve(self, project, number)
    }

    fn request_changes<'a>(&'a self, project: &'a ForgeProject, number: u64, body: &'a str) -> ForgeFuture<'a, ()> {
        Self::request_changes(self, project, number, body)
    }

    fn review<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        review: &'a ReviewSubmit,
    ) -> ForgeFuture<'a, ReviewOutcome> {
        Self::review(self, project, number, review)
    }

    fn set_subscribed<'a>(&'a self, project: &'a ForgeProject, number: u64, on: bool) -> ForgeFuture<'a, bool> {
        Self::set_subscribed(self, project, number, on)
    }

    fn resolve<'a>(
        &'a self,
        project: &'a ForgeProject,
        _number: u64,
        discussion: &'a str,
        resolved: bool,
    ) -> ForgeFuture<'a, ThreadState> {
        Self::resolve(self, project, _number, discussion, resolved)
    }

    fn review_diff<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ReviewDiff> {
        Self::review_diff(self, project, number)
    }

    fn review_drafts<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ReviewDrafts> {
        Self::review_drafts(self, project, number)
    }

    fn add_draft<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        comment: &'a NewReviewComment,
    ) -> ForgeFuture<'a, ReviewDraft> {
        Self::add_draft(self, project, number, comment)
    }

    fn edit_draft<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        id: &'a str,
        body: &'a str,
    ) -> ForgeFuture<'a, ReviewDraft> {
        Self::edit_draft(self, project, number, id, body)
    }

    fn delete_draft<'a>(&'a self, project: &'a ForgeProject, number: u64, id: &'a str) -> ForgeFuture<'a, ()> {
        Self::delete_draft(self, project, number, id)
    }

    fn submit_review<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        review: &'a ReviewSubmit,
    ) -> ForgeFuture<'a, SubmitOutcome> {
        Self::submit_review(self, project, number, review)
    }

    fn discard_review<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, u32> {
        Self::discard_review(self, project, number)
    }

    fn comment_now<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        comment: &'a NewReviewComment,
    ) -> ForgeFuture<'a, ForgeDiscussion> {
        Self::comment_now(self, project, number, comment)
    }

    fn merge<'a>(&'a self, project: &'a ForgeProject, number: u64, opts: &'a MergeOptions) -> ForgeFuture<'a, ForgeMr> {
        Self::merge(self, project, number, opts)
    }

    fn set_auto_merge<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        opts: &'a MergeOptions,
    ) -> ForgeFuture<'a, ForgeMr> {
        Self::set_auto_merge(self, project, number, opts)
    }

    fn cancel_auto_merge<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ForgeMr> {
        Self::cancel_auto_merge(self, project, number)
    }

    fn update_branch<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        how: BranchUpdate,
        expected_sha: Option<&'a str>,
    ) -> ForgeFuture<'a, ForgeMr> {
        Self::update_branch(self, project, number, how, expected_sha)
    }

    fn edit<'a>(&'a self, project: &'a ForgeProject, number: u64, edit: &'a MrEdit) -> ForgeFuture<'a, ForgeMr> {
        Self::edit(self, project, number, edit)
    }

    fn set_draft<'a>(&'a self, project: &'a ForgeProject, number: u64, draft: bool) -> ForgeFuture<'a, ForgeMr> {
        Self::set_draft(self, project, number, draft)
    }

    fn create_mr<'a>(&'a self, project: &'a ForgeProject, req: &'a CreateMr) -> ForgeFuture<'a, CreateOutcome> {
        Self::create_mr(self, project, req)
    }

    fn complete_create<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        req: &'a CreateMr,
        parts: &'a [CreatePart],
    ) -> ForgeFuture<'a, Vec<PartFailure>> {
        Box::pin(async move { Ok(self.follow_up(project, number, req, parts).await) })
    }

    fn search_users<'a>(&'a self, _project: &'a ForgeProject, query: &'a str) -> ForgeFuture<'a, Vec<ForgeUser>> {
        Self::search_users(self, _project, query)
    }

    fn labels<'a>(&'a self, project: &'a ForgeProject, query: &'a str) -> ForgeFuture<'a, Vec<ForgeLabel>> {
        Self::labels(self, project, query)
    }

    fn mr_templates<'a>(&'a self, project: &'a ForgeProject, branch: &'a str) -> ForgeFuture<'a, Vec<MrTemplate>> {
        Self::mr_templates(self, project, branch)
    }

    fn retarget<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        target_branch: &'a str,
    ) -> ForgeFuture<'a, ForgeMr> {
        Self::retarget(self, project, number, target_branch)
    }
}

#[cfg(test)]
mod tests;

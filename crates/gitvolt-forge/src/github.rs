//! GitHub REST: identity, repositories, settings, forks, avatars. GitHub has no
//! avatar-by-email API: an avatar comes from a noreply email's user id, or an email → avatar URL
//! learned from API data (`learn_avatar`). Never a user search by email (30 a minute, public
//! emails only). By area: `client.rs` (the token's user, the repository, paging, GraphQL),
//! `users.rs` (avatars, people), `pulls.rs`, `reviews.rs`, `checks.rs`, and `json.rs` (the JSON).

use crate::avatar_cache::{DiskAvatarCache, image_at};
use crate::capped::Capped;
use crate::endpoints::HostEndpoints;
use crate::http::{ClientConfig, HttpClient, HttpResponse, encode_component};
use crate::known_names::KnownNames;
use crate::time::unix_now;
use gitvolt_core::avatar::AvatarPayload;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::*;
use gitvolt_core::redact::Secret;
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

mod checks;
mod client;
/// GitHub's JSON → the normalized types (pure).
pub mod json;
mod pulls;
mod reviews;
mod users;

pub use client::ME_RETRY;
pub use pulls::{auto_merge_error, enable_auto_merge, merge_body, update_error, update_refused};
pub use reviews::{SINGLE_WHILE_PENDING, THREAD_REFUSED, comment_url};
pub use users::{noreply_id, noreply_login};

pub const GITHUB_HEADERS: [(&str, &str); 2] =
    [("Accept", "application/vnd.github+json"), ("X-GitHub-Api-Version", "2022-11-28")];
/// GitHub's `full` media type: bodies and comments carry `body_html` (with signed image URLs).
pub const GITHUB_FULL: &str = "application/vnd.github.full+json";

pub struct GitHubProvider {
    host: String,
    api_base: String,
    avatars_base: String,
    http: HttpClient,
    cache: Option<Arc<DiskAvatarCache>>,
    /// Lowercase email → avatar URL, from API data.
    learned: Mutex<Capped<String, String>>,
    /// The token's user, once asked (Mine, Review requested).
    me: Mutex<Option<ForgeUser>>,
    /// When asking who the user is last failed (`me_soft`: not asked again for `ME_RETRY`).
    me_failed: Mutex<Option<std::time::Instant>>,
    /// The list's checks by head commit (`pipelines`): asked only for new or running heads.
    checks: crate::pipelines::PipelineCache,
    /// GraphQL's own budget, as the graph's last query said (`commit_pipelines`).
    graphql_rate: Mutex<RateLimitState>,
    // --- GitHub commit-author avatars ---
    /// Lowercase emails whose commit author was asked this session, answered or not.
    authors_asked: Mutex<Capped<String, ()>>,
    /// One commit-author lookup at a time.
    author_turn: tokio::sync::Mutex<()>,
    // --- end GitHub commit-author avatars ---
    // --- commit-author avatars by name ---
    /// The people the API data showed, by name (`known_names`): logins, mostly (a list's users
    /// carry no display name).
    names: KnownNames,
    // --- end commit-author avatars by name ---
    /// The bases Markdown images load from without asking (`images::github_route`).
    image_bases: Vec<String>,
    /// (repo, PR) → (its `updated_at` when asked, `viewerSubscription`): a detail poll asks
    /// GraphQL only when the PR changed.
    subscriptions: Mutex<Subscriptions>,
    // --- comment actions ---
    /// A comment's reactions URL → (its counts when read, its reactions with who and `mine`): read
    /// again only when the comment's counts change.
    reaction_lists: Mutex<ReactionLists>,
    /// (repo, PR) → its review threads as last asked (`review_threads`): their node ids (what
    /// Resolve takes) and states.
    threads: Mutex<Capped<(String, u64), KeptThreads>>,
    // --- end comment actions ---
}

/// Reactions URL → (`counts`, the reactions).
type ReactionLists = Capped<String, (Vec<(String, u32)>, Vec<ForgeReaction>)>;

/// (repo, PR) → (its `updated_at` when asked, `viewerSubscription`).
type Subscriptions = Capped<(String, u64), (String, Option<bool>)>;

/// A review thread's first comment id → (node id, resolved, by whom).
type Threads = HashMap<u64, (String, bool, Option<String>)>;

/// A PR's review threads as GraphQL answered them, and when: `threads_kept` says whether they
/// still stand.
struct KeptThreads {
    threads: Threads,
    at: std::time::Instant,
    /// The client's write generation then (`HttpClient::writes`): a write since (a resolve, a
    /// reply) asks again.
    writes: u64,
}

/// A PR's review threads are asked again after this long even while its comments are unchanged:
/// resolving a thread on GitHub changes no REST answer.
pub const THREADS_REFRESH: std::time::Duration = std::time::Duration::from_secs(300);

/// The token's user's subscription to one PR.
pub const SUBSCRIPTION_QUERY: &str = "query($owner: String!, $name: String!, $number: Int!) { repository(owner: $owner, name: $name) { pullRequest(number: $number) { viewerSubscription } } }";

impl GitHubProvider {
    pub fn new(host: &str, endpoints: &HostEndpoints, token: Secret, cache: Option<Arc<DiskAvatarCache>>) -> Self {
        let http = HttpClient::new(ClientConfig {
            host: host.into(),
            api_base: endpoints.api.trim_end_matches('/').into(),
            token: Some(token),
            headers: GITHUB_HEADERS.to_vec(),
            timeout: crate::http::REQUEST_TIMEOUT,
        });
        let avatars_base = endpoints
            .avatars
            .clone()
            .unwrap_or_else(|| "https://avatars.githubusercontent.com".into())
            .trim_end_matches('/')
            .to_string();
        let image_bases = crate::images::default_github_image_bases(&endpoints.web, &avatars_base);
        Self {
            host: host.into(),
            api_base: endpoints.api.trim_end_matches('/').into(),
            avatars_base,
            http,
            cache,
            learned: Mutex::default(),
            me: Mutex::new(None),
            me_failed: Mutex::new(None),
            checks: Default::default(),
            graphql_rate: Mutex::default(),
            authors_asked: Mutex::default(),
            author_turn: tokio::sync::Mutex::new(()),
            names: KnownNames::default(),
            image_bases,
            subscriptions: Mutex::default(),
            reaction_lists: Mutex::default(),
            threads: Mutex::default(),
        }
    }

    /// The bases Markdown images load from without asking (`images::github_route`); the harness
    /// points them at its fake.
    pub fn with_image_bases(mut self, bases: Vec<String>) -> Self {
        self.image_bases = bases.into_iter().map(|b| b.trim_end_matches('/').to_string()).collect();
        self
    }

    pub fn http(&self) -> &HttpClient {
        &self.http
    }

    /// See `HttpClient::with_change_counter`.
    pub fn with_change_counter(mut self, changes: crate::http::ChangeCounter) -> Self {
        self.http = self.http.with_change_counter(changes);
        self
    }

    /// An email → avatar URL seen in API data (a commit's author, the account's user).
    pub fn learn_avatar(&self, email: &str, url: &str) {
        let email = email.trim().to_ascii_lowercase();
        if !email.is_empty() && !url.is_empty() {
            self.learned.lock().expect("learned avatars poisoned").insert(email, url.to_string());
        }
    }

    /// `/repos/<owner>/<repo>`; anything else isn't a GitHub repository path.
    pub fn repo_url(path: &str) -> Result<String, GbError> {
        match path.split_once('/') {
            Some((o, r)) if !o.is_empty() && !r.is_empty() && !r.contains('/') => {
                Ok(format!("/repos/{}/{}", encode_component(o), encode_component(r)))
            }
            _ => Err(GbError::new(GbErrorKind::InvalidInput, format!("{path} isn't an owner/repository path"))),
        }
    }

    fn fresh<T>(value: T, r: &HttpResponse) -> Fresh<T> {
        Fresh { value, not_modified: r.not_modified, poll_interval_secs: r.poll_interval_secs, fetched_at: unix_now() }
    }
}

fn unreadable(host: &str, what: &str) -> GbError {
    GbError::other(format!("{host} sent a {what} GitVolt couldn't read"))
}

// The longer methods are in their area's file (`client.rs`, `users.rs`, `pulls.rs`, `reviews.rs`),
// each an inherent method of the same name that these call (`Self::` finds an inherent method
// before the trait's).
impl ForgeProvider for GitHubProvider {
    fn kind(&self) -> ForgeKind {
        ForgeKind::GitHub
    }

    fn host(&self) -> &str {
        &self.host
    }

    fn export_responses(&self, project: &ForgeProject) -> Vec<StoredResponse> {
        // The repository's PR lists and the repository itself.
        let Ok(repo) = Self::repo_url(&project.path) else { return Vec::new() };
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

    fn rate_limit(&self) -> RateLimitState {
        self.http.rate_limit()
    }

    fn expire_fresh(&self) {
        self.http.expire_fresh();
    }

    fn current_user(&self) -> ForgeFuture<'_, ForgeUser> {
        Self::current_user(self)
    }

    fn check_token(&self) -> ForgeFuture<'_, TokenCheck> {
        Self::check_token(self)
    }

    fn version(&self) -> ForgeFuture<'_, Option<String>> {
        Box::pin(async { Ok(None) })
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

    /// Only GitHub's avatar host (or Gravatar's), checked by `avatar_fetch_url`, never with the
    /// token: `own_origin` is the API's.
    fn avatar_at<'a>(&'a self, url: &'a str) -> Option<ForgeFuture<'a, Option<AvatarPayload>>> {
        let url = avatar_fetch_url(url, &[&self.avatars_base])?;
        Some(Box::pin(async move { image_at(&self.http, self.cache.as_deref(), &url, &self.api_base).await }))
    }

    // --- Markdown images ---
    /// GitHub's own image hosts (`image_bases`); never the token (it goes only to the API).
    fn image<'a>(&'a self, _project: &'a ForgeProject, url: &'a str) -> Option<ForgeFuture<'a, ForgeImage>> {
        let route = crate::images::github_route(url, &self.image_bases)?;
        Some(Box::pin(async move {
            let allowed = |next: &str| self.image_bases.iter().any(|b| crate::http::under(next, b));
            crate::images::fetch(&self.http, self.cache.as_deref(), &route, &self.api_base, &allowed).await
        }))
    }

    fn video<'a>(&'a self, _project: &'a ForgeProject, url: &'a str) -> Option<ForgeFuture<'a, ForgeImage>> {
        let route = crate::images::github_route(url, &self.image_bases)?;
        Some(Box::pin(async move {
            let allowed = |next: &str| self.image_bases.iter().any(|b| crate::http::under(next, b));
            crate::images::fetch_video(&self.http, &route, &self.api_base, &allowed).await
        }))
    }

    fn avatar_for_email<'a>(&'a self, email: &'a str) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Self::avatar_for_email(self, email)
    }

    fn avatar_for_email_in<'a>(
        &'a self,
        project: &'a ForgeProject,
        email: &'a str,
    ) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Self::avatar_for_email_in(self, project, email)
    }

    fn avatar_for_name<'a>(&'a self, email: &'a str, name: &'a str) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Self::avatar_for_name(self, email, name)
    }

    // --- reads ---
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

    fn open_mrs_targeting<'a>(
        &'a self,
        project: &'a ForgeProject,
        branch: &'a str,
    ) -> ForgeFuture<'a, Fresh<Vec<ForgeMr>>> {
        Self::open_mrs_targeting(self, project, branch)
    }

    fn mr_for_branch<'a>(
        &'a self,
        project: &'a ForgeProject,
        source: &'a SourceRef,
    ) -> ForgeFuture<'a, Fresh<Option<ForgeMr>>> {
        Self::mr_for_branch(self, project, source)
    }

    fn mr_detail<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, Fresh<ForgeMrDetail>> {
        Box::pin(self.detail(project, number, false))
    }

    fn mr_card<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, Fresh<ForgeMrDetail>> {
        Box::pin(self.detail(project, number, true))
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

    fn resolve<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        discussion: &'a str,
        resolved: bool,
    ) -> ForgeFuture<'a, ThreadState> {
        Self::resolve(self, project, number, discussion, resolved)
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

    fn people_limits<'a>(&'a self, _project: &'a ForgeProject) -> ForgeFuture<'a, PeopleLimits> {
        Box::pin(async { Ok(PeopleLimits::GITHUB) })
    }

    fn set_subscribed<'a>(&'a self, project: &'a ForgeProject, number: u64, on: bool) -> ForgeFuture<'a, bool> {
        Self::set_subscribed(self, project, number, on)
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
        _project: &'a ForgeProject,
        _number: u64,
        id: &'a str,
        body: &'a str,
    ) -> ForgeFuture<'a, ReviewDraft> {
        Self::edit_draft(self, _project, _number, id, body)
    }

    fn delete_draft<'a>(&'a self, _project: &'a ForgeProject, _number: u64, id: &'a str) -> ForgeFuture<'a, ()> {
        Self::delete_draft(self, _project, _number, id)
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

    fn search_users<'a>(&'a self, project: &'a ForgeProject, query: &'a str) -> ForgeFuture<'a, Vec<ForgeUser>> {
        Self::search_users(self, project, query)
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

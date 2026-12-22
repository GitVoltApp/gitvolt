//! GitLab REST v4: identity, projects, settings, forks, avatars and merge requests. By area:
//! `client.rs` (the token's user, the project, GraphQL), `users.rs` (avatars, people), `pulls.rs`,
//! `reviews.rs`, `checks.rs` (pipelines), and `json.rs` (the JSON).

use crate::avatar_cache::{DiskAvatarCache, image_at};
use crate::capped::Capped;
use crate::endpoints::HostEndpoints;
use crate::http::{ClientConfig, HttpClient, HttpResponse, encode_component, under};
use crate::known_names::KnownNames;
use crate::time::unix_now;
use gitvolt_core::avatar::AvatarPayload;
use gitvolt_core::error::GbError;
use gitvolt_core::forge::*;
use gitvolt_core::redact::Secret;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

mod checks;
mod client;
/// GitLab's JSON → the normalized types (pure).
pub mod json;
mod pulls;
mod reviews;
mod users;

pub use pulls::{auto_merge_refused, cancel_refused, merge_body, rebase_failed, rebase_refused};

/// A list GitLab answered without an ETag: its body, the project's mark then, and whether
/// every page was read.
type KeptList = (Vec<Value>, i64, bool);

/// A project's label colours (name → `#rrggbb`), the names its labels list didn't have when
/// last asked (a label of a group past the first hundred, or deleted), and when that was.
#[derive(Clone)]
struct KeptLabels {
    colors: HashMap<String, String>,
    missing: HashSet<String>,
    at: std::time::Instant,
}

/// A project's labels are asked again after this long (a colour changed), whatever its MRs name.
pub const LABELS_REFRESH: std::time::Duration = std::time::Duration::from_secs(1800);

/// An MR's notes' awards (note id → reactions), when GraphQL answered, and the REST client's
/// write generation then: `fill_awards` says whether they still stand.
struct KeptAwards {
    found: HashMap<String, Vec<ForgeReaction>>,
    at: std::time::Instant,
    writes: u64,
}

/// An MR's awards are asked again after this long even while its discussions are unchanged: an
/// award changes no discussion's REST answer.
pub const AWARDS_REFRESH: std::time::Duration = std::time::Duration::from_secs(300);

pub struct GitLabProvider {
    host: String,
    web: String,
    http: HttpClient,
    /// `/api/graphql` (outside the REST base, so a client of its own) and its URL.
    gql: HttpClient,
    gql_url: String,
    avatars: Option<Arc<DiskAvatarCache>>,
    /// The token's user, once asked (Mine, Review requested).
    me: Mutex<Option<ForgeUser>>,
    /// Project id → path: an MR names its source project by id only.
    paths: Mutex<HashMap<u64, String>>,
    /// Project id → its labels' colours, from `/projects/:id/labels` (`fill_label_colors`).
    label_colors: Mutex<Capped<u64, KeptLabels>>,
    /// (project, MR) → its notes' award emoji as GraphQL last answered (`fill_awards`).
    awards: Mutex<Capped<(u64, u64), KeptAwards>>,
    /// The list's pipelines by head commit (`pipelines`): asked only for new or running heads.
    pipelines: crate::pipelines::PipelineCache,
    /// Each project's recent pipelines as last read, for the list and the graph: fresh, they answer both.
    recent: tokio::sync::Mutex<HashMap<u64, checks::Recent>>,
    /// This GitLab's GraphQL can't answer the graph's older commits.
    no_pipelines_query: std::sync::atomic::AtomicBool,
    /// A GitLab that answers lists without an ETag (no 304s): each list's last body by path,
    /// with the project's newest `updated_at` known when it was read; per project, that newest
    /// `updated_at`. A poll first asks whether any MR changed since the body's (`changed_since`:
    /// one small request) and answers from the body when none did.
    /// Path → (body, mark, every page read): the list's first page answers from any body, the
    /// badges' every-page list only from one that had them all.
    unconditional: Mutex<HashMap<String, KeptList>>,
    /// (project, mark) → when a probe said nothing changed since: the poll's other list asks no
    /// second probe (`HttpClient::still_fresh`).
    unchanged: Mutex<HashMap<(u64, i64), (u64, u64)>>,
    marks: Mutex<HashMap<u64, i64>>,
    // --- commit-author avatars by name ---
    /// Lowercase email → avatar URL, found for a commit author by name (`avatar_for_name`).
    learned: Mutex<Capped<String, String>>,
    /// The people the API data showed, by name (`known_names`).
    names: KnownNames,
    /// Normalized names searched for this session (`/users?search=`), answered or not.
    names_asked: Mutex<Capped<String, ()>>,
    /// One name search at a time.
    name_turn: tokio::sync::Mutex<()>,
    // --- end commit-author avatars by name ---
}

impl GitLabProvider {
    pub fn new(host: &str, endpoints: &HostEndpoints, token: Secret, avatars: Option<Arc<DiskAvatarCache>>) -> Self {
        let api = endpoints.api.trim_end_matches('/');
        let gql_url = format!("{}/graphql", api.strip_suffix("/v4").unwrap_or(api));
        let gql = HttpClient::new(ClientConfig {
            host: host.into(),
            api_base: gql_url.clone(),
            token: Some(token.clone()),
            headers: Vec::new(),
            timeout: crate::http::REQUEST_TIMEOUT,
        });
        let http = HttpClient::new(ClientConfig {
            host: host.into(),
            api_base: api.into(),
            token: Some(token),
            headers: Vec::new(),
            timeout: crate::http::REQUEST_TIMEOUT,
        });
        Self {
            host: host.into(),
            web: endpoints.web.trim_end_matches('/').into(),
            http,
            gql,
            gql_url,
            avatars,
            me: Mutex::new(None),
            paths: Mutex::default(),
            label_colors: Mutex::default(),
            awards: Mutex::default(),
            pipelines: Default::default(),
            recent: Default::default(),
            no_pipelines_query: Default::default(),
            unconditional: Mutex::default(),
            unchanged: Mutex::default(),
            marks: Mutex::default(),
            learned: Mutex::default(),
            names: KnownNames::default(),
            names_asked: Mutex::default(),
            name_turn: tokio::sync::Mutex::new(()),
        } // Me, paths
    }

    /// The account's client, for the forge requests.
    pub fn http(&self) -> &HttpClient {
        &self.http
    }

    /// See `HttpClient::with_change_counter`.
    pub fn with_change_counter(mut self, changes: crate::http::ChangeCounter) -> Self {
        self.http = self.http.with_change_counter(changes);
        self
    }

    /// `/projects/<id or url-encoded path>`.
    pub fn project_url(path_or_id: &str) -> String {
        format!("/projects/{}", encode_component(path_or_id))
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
impl ForgeProvider for GitLabProvider {
    fn kind(&self) -> ForgeKind {
        ForgeKind::GitLab
    }

    fn host(&self) -> &str {
        &self.host
    }

    fn export_responses(&self, project: &ForgeProject) -> Vec<StoredResponse> {
        // The project's lists (MRs, pipelines) and the project itself, by id or path.
        let base = self.http.url(&format!("/projects/{}", project.id));
        let by_path = self.http.url(&Self::project_url(&project.path));
        self.http.export(|k| {
            k.starts_with(&format!("{base}/merge_requests?"))
                || k.starts_with(&format!("{base}/pipelines?"))
                || k == base
                || k == by_path
        })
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

    /// Only the account's own uploads (`<web>/uploads/…`; with the token, as `avatar_for_email` fetches
    /// them, for an instance that keeps them private) or Gravatar's (without it), checked by
    /// `avatar_fetch_url`.
    fn avatar_at<'a>(&'a self, url: &'a str) -> Option<ForgeFuture<'a, Option<AvatarPayload>>> {
        let url = avatar_fetch_url(url, &[&format!("{}/uploads", self.web)])?;
        Some(Box::pin(async move { image_at(&self.http, self.avatars.as_deref(), &url, &self.web).await }))
    }

    // --- Markdown images ---
    /// The account's own host: an upload through the API, anything else as it is; the token goes
    /// with both (the web host is the API host), never elsewhere.
    fn image<'a>(&'a self, project: &'a ForgeProject, url: &'a str) -> Option<ForgeFuture<'a, ForgeImage>> {
        let route = crate::images::gitlab_route(url, &self.web, project, |p| self.http.url(p))?;
        Some(Box::pin(async move {
            let allowed = |next: &str| under(next, &self.web);
            crate::images::fetch(&self.http, self.avatars.as_deref(), &route, &self.web, &allowed).await
        }))
    }

    fn video<'a>(&'a self, project: &'a ForgeProject, url: &'a str) -> Option<ForgeFuture<'a, ForgeImage>> {
        let route = crate::images::gitlab_route(url, &self.web, project, |p| self.http.url(p))?;
        Some(Box::pin(async move {
            let allowed = |next: &str| under(next, &self.web);
            crate::images::fetch_video(&self.http, &route, &self.web, &allowed).await
        }))
    }

    fn avatar_for_email<'a>(&'a self, email: &'a str) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Self::avatar_for_email(self, email)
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

    fn approve<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ()> {
        Self::approve(self, project, number)
    }

    /// GitLab's REST API has no review state: the comment, then the user's approval
    /// withdrawn. Not approved (a 404) is fine.
    fn request_changes<'a>(&'a self, project: &'a ForgeProject, number: u64, body: &'a str) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            self.request_changes_steps(project, number, body, false, &mut SubmitOutcome::default()).await
        })
    }

    fn review<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        review: &'a ReviewSubmit,
    ) -> ForgeFuture<'a, ReviewOutcome> {
        Self::review(self, project, number, review)
    }

    fn people_limits<'a>(&'a self, project: &'a ForgeProject) -> ForgeFuture<'a, PeopleLimits> {
        Self::people_limits(self, project)
    }

    fn set_subscribed<'a>(&'a self, project: &'a ForgeProject, number: u64, on: bool) -> ForgeFuture<'a, bool> {
        Self::set_subscribed(self, project, number, on)
    }

    fn react<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        note: &'a NoteRef,
        name: &'a str,
        on: bool,
    ) -> ForgeFuture<'a, Vec<ForgeReaction>> {
        Self::react(self, project, number, note, name, on)
    }

    fn edit_note<'a>(
        &'a self,
        project: &'a ForgeProject,
        number: u64,
        note: &'a NoteRef,
        body: &'a str,
    ) -> ForgeFuture<'a, ForgeNote> {
        Self::edit_note(self, project, number, note, body)
    }

    fn delete_note<'a>(&'a self, project: &'a ForgeProject, number: u64, note: &'a NoteRef) -> ForgeFuture<'a, ()> {
        Self::delete_note(self, project, number, note)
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

    fn create_mr<'a>(&'a self, project: &'a ForgeProject, req: &'a CreateMr) -> ForgeFuture<'a, CreateOutcome> {
        Self::create_mr(self, project, req)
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

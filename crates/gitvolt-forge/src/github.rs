//! GitHub REST: identity, repositories, settings, forks, avatars. GitHub has no
//! avatar-by-email API: an avatar comes from a noreply email's user id, or an email → avatar URL
//! learned from API data (`learn_avatar`). Never a user search by email (30 a minute, public
//! emails only). The pull request methods are in their marked blocks.

use crate::avatar_cache::{image_at, payload_of, DiskAvatarCache, Lookup};
use crate::capped::Capped;
use crate::known_names::{KnownNames, NameMatch};
use crate::endpoints::HostEndpoints;
use crate::http::{encode_component, ClientConfig, HttpClient, HttpResponse, Method};
use crate::time::unix_now;
use gitvolt_core::avatar::AvatarPayload;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::*;
use gitvolt_core::redact::Secret;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub const GITHUB_HEADERS: [(&str, &str); 2] = [("Accept", "application/vnd.github+json"), ("X-GitHub-Api-Version", "2022-11-28")];
/// GitHub's `full` media type: bodies and comments carry `body_html` (with signed image URLs).
pub const GITHUB_FULL: &str = "application/vnd.github.full+json";
pub const FORKS_PER_PAGE: u32 = 100;
pub const FORK_PAGES: usize = 3;
// --- GitHub commit-author avatars ---
/// No commit-author lookup while fewer API requests than this are left this hour: avatars are
/// the least of what the account's budget is for.
pub const AUTHOR_LOOKUP_FLOOR: u32 = 500;
// --- end GitHub commit-author avatars ---

/// The user id in a `<id>+<login>@users.noreply.github.com` email.
pub fn noreply_id(email: &str) -> Option<u64> {
    gitvolt_core::avatar::github_noreply_id(email)
}

/// The login in an older `<login>@users.noreply.github.com` email (no id): a GitHub login, 1–39
/// letters, digits or single inner hyphens.
pub fn noreply_login(email: &str) -> Option<&str> {
    let email = email.trim();
    let at = email.len().checked_sub("@users.noreply.github.com".len())?;
    let (local, domain) = (email.get(..at)?, email.get(at..)?);
    let ok = domain.eq_ignore_ascii_case("@users.noreply.github.com")
        && (1..=39).contains(&local.len())
        && local.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !local.starts_with('-')
        && !local.ends_with('-')
        && !local.contains("--");
    ok.then_some(local)
}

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

/// The names and counts of `reactions`: what a comment's summary says.
fn counts(reactions: &[ForgeReaction]) -> Vec<(String, u32)> {
    reactions.iter().map(|r| (r.name.clone(), r.count)).collect()
}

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
        let http = HttpClient::new(ClientConfig { host: host.into(), api_base: endpoints.api.trim_end_matches('/').into(), token: Some(token), headers: GITHUB_HEADERS.to_vec(), timeout: crate::http::REQUEST_TIMEOUT });
        let avatars_base = endpoints.avatars.clone().unwrap_or_else(|| "https://avatars.githubusercontent.com".into()).trim_end_matches('/').to_string();
        let image_bases = crate::images::default_github_image_bases(&endpoints.web, &avatars_base);
        Self { host: host.into(), api_base: endpoints.api.trim_end_matches('/').into(), avatars_base, http, cache, learned: Mutex::default(), me: Mutex::new(None), me_failed: Mutex::new(None), checks: Default::default(), authors_asked: Mutex::default(), author_turn: tokio::sync::Mutex::new(()), names: KnownNames::default(), image_bases, subscriptions: Mutex::default(), reaction_lists: Mutex::default(), threads: Mutex::default() }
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
            Some((o, r)) if !o.is_empty() && !r.is_empty() && !r.contains('/') => Ok(format!("/repos/{}/{}", encode_component(o), encode_component(r))),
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

/// GitHub's JSON → the normalized types (pure).
pub mod json {
    use crate::time::parse_rfc3339;
    use gitvolt_core::forge::*;
    use serde_json::Value;
    use std::collections::HashSet;

    pub(crate) fn text(v: &Value) -> Option<String> {
        v.as_str().filter(|s| !s.is_empty()).map(str::to_string)
    }

    /// `viewerSubscription`: SUBSCRIBED is on; UNSUBSCRIBED and IGNORED are off.
    pub fn subscribed(v: &Value) -> Option<bool> {
        match v.as_str()? {
            "SUBSCRIBED" => Some(true),
            "UNSUBSCRIBED" | "IGNORED" => Some(false),
            _ => None,
        }
    }

    /// A review's POST body: the event, and the message unless empty (an approval needs none).
    pub fn review_body(review: &ReviewSubmit) -> Value {
        let mut b = serde_json::json!({ "event": event_word(review.event) });
        if !review.body.trim().is_empty() {
            b["body"] = review.body.clone().into();
        }
        b
    }

    pub fn event_word(e: ReviewEvent) -> &'static str {
        match e {
            ReviewEvent::Comment => "COMMENT",
            ReviewEvent::Approve => "APPROVE",
            ReviewEvent::RequestChanges => "REQUEST_CHANGES",
        }
    }

    pub fn user(v: &Value) -> Option<ForgeUser> {
        let login = v["login"].as_str()?.to_string();
        let id = v["id"].as_u64()?;
        // The no-reply addresses GitHub puts on web-made commits, in both of its spellings.
        let mut emails: Vec<String> = text(&v["email"]).into_iter().collect();
        emails.push(format!("{id}+{login}@users.noreply.github.com"));
        emails.push(format!("{login}@users.noreply.github.com"));
        Some(ForgeUser { id, name: text(&v["name"]).unwrap_or_else(|| login.clone()), avatar_url: text(&v["avatar_url"]), web_url: v["html_url"].as_str().unwrap_or_default().to_string(), email: text(&v["email"]), emails, username: login })
    }

    pub fn project(host: &str, v: &Value) -> Option<ForgeProject> {
        let path = v["full_name"].as_str()?.to_string();
        Some(ForgeProject {
            kind: ForgeKind::GitHub,
            id: v["id"].as_u64()?,
            host: host.to_string(),
            name: v["name"].as_str().unwrap_or_default().to_string(),
            owner: v["owner"]["login"].as_str().unwrap_or_default().to_string(),
            web_url: v["html_url"].as_str().unwrap_or_default().to_string(),
            default_branch: text(&v["default_branch"]),
            clone_https: v["clone_url"].as_str().unwrap_or_default().to_string(),
            clone_ssh: v["ssh_url"].as_str().unwrap_or_default().to_string(),
            fork_of: text(&v["parent"]["full_name"]),
            updated_at: v["pushed_at"].as_str().or(v["updated_at"].as_str()).and_then(parse_rfc3339),
            archived: v["archived"].as_bool().unwrap_or(false),
            owner_avatar_url: text(&v["owner"]["avatar_url"]),
            path,
        })
    }

    /// The allowed merge methods; a field the token can't see takes GitHub's default (allowed).
    pub fn settings(v: &Value) -> ForgeProjectSettings {
        let allow = |k: &str| v[k].as_bool().unwrap_or(true);
        let mut merge_methods = Vec::new();
        if allow("allow_merge_commit") {
            merge_methods.push(MergeMethod::Merge);
        }
        if allow("allow_squash_merge") {
            merge_methods.push(MergeMethod::Squash);
        }
        if allow("allow_rebase_merge") {
            merge_methods.push(MergeMethod::Rebase);
        }
        let squash = if !allow("allow_squash_merge") {
            SquashOption::Never
        } else if merge_methods == [MergeMethod::Squash] {
            SquashOption::Always
        } else {
            SquashOption::DefaultOff
        };
        ForgeProjectSettings { merge_methods, squash, delete_source_branch: v["delete_branch_on_merge"].as_bool().unwrap_or(false) }
    }

    /// A classic token's `X-OAuth-Scopes`: `repo` (or `public_repo`) writes. A fine-grained token
    /// sends none: its permissions can't be read, so `Unknown`.
    pub fn token_write(scopes: Option<&str>) -> WriteAccess {
        match scopes {
            None => WriteAccess::Unknown,
            Some(s) if s.split(',').map(str::trim).any(|x| x == "repo" || x == "public_repo") => WriteAccess::Yes,
            Some(_) => WriteAccess::No { missing: "repo".into() },
        }
    }
    // --- pull requests ---
    /// A branch's badge: its open (or draft) PR, else its most recently updated one.
    pub fn pick_for_branch(mrs: Vec<ForgeMr>) -> Option<ForgeMr> {
        match mrs.iter().position(|m| matches!(m.state, MrState::Open | MrState::Draft)) {
            Some(i) => mrs.into_iter().nth(i),
            None => mrs.into_iter().max_by_key(|m| m.updated_at),
        }
    }

    pub fn users(v: &Value) -> Vec<ForgeUser> {
        v.as_array().into_iter().flatten().filter_map(user).collect()
    }

    /// The logins of `ids` among the PR's pending review requests, or the ids that aren't
    /// requested (they reviewed: a submitted review stays, so there's nothing to withdraw).
    pub fn requested_logins(pr: &Value, ids: &[u64]) -> Result<Vec<String>, Vec<u64>> {
        let requested = users(&pr["requested_reviewers"]);
        let login = |id: &u64| requested.iter().find(|u| u.id == *id).map(|u| u.username.clone());
        let missing: Vec<u64> = ids.iter().filter(|id| login(id).is_none()).copied().collect();
        if missing.is_empty() { Ok(ids.iter().filter_map(login).collect()) } else { Err(missing) }
    }

    /// Of `logins`, those an add-assignees answer doesn't have (GitHub drops, silently, whoever
    /// can't be assigned).
    pub fn not_assigned(answer: &Value, logins: &[String]) -> Vec<String> {
        let have: Vec<String> = answer["assignees"].as_array().into_iter().flatten().filter_map(|u| u["login"].as_str().map(str::to_lowercase)).collect();
        logins.iter().filter(|l| !have.contains(&l.to_lowercase())).cloned().collect()
    }

    /// One PR from a list or a GET. A list has no `mergeable` (`conflicts: None`).
    pub fn pr(v: &Value) -> Option<ForgeMr> {
        let draft = v["draft"].as_bool().unwrap_or(false);
        let merged = v["merged"].as_bool().unwrap_or(false) || v["merged_at"].is_string();
        let state = match v["state"].as_str()? {
            "open" if draft => MrState::Draft,
            "open" => MrState::Open,
            _ if merged => MrState::Merged,
            _ => MrState::Closed,
        };
        let requested = users(&v["requested_reviewers"]);
        Some(ForgeMr {
            number: v["number"].as_u64()?,
            title: v["title"].as_str()?.to_string(),
            state,
            author: user(&v["user"])?,
            // A deleted fork's head repository is null.
            source_project: v["head"]["repo"]["full_name"].as_str().unwrap_or_default().to_string(),
            source_branch: v["head"]["ref"].as_str()?.to_string(),
            target_project: v["base"]["repo"]["full_name"].as_str().unwrap_or_default().to_string(),
            target_branch: v["base"]["ref"].as_str()?.to_string(),
            head_sha: text(&v["head"]["sha"]),
            web_url: v["html_url"].as_str().unwrap_or_default().to_string(),
            pipeline: None,
            review: ReviewSummary {
                decision: if requested.is_empty() { ReviewDecision::None } else { ReviewDecision::ReviewRequired },
                approvals: 0,
                approvals_required: None,
                reviews: requested.into_iter().map(|u| ForgeReview { user: u, state: ReviewState::Pending, submitted_at: None, requested: false }).collect(),
            },
            conflicts: v["mergeable"].as_bool().map(|m| !m),
            labels: labels_of(&v["labels"]).0,
            label_colors: labels_of(&v["labels"]).1,
            updated_at: v["updated_at"].as_str().and_then(parse_rfc3339).unwrap_or(0),
            stacked: v["body"].as_str().is_some_and(gitvolt_core::forge::stack::carries_stack_table),
            auto_merge: auto_merge(&v["auto_merge"]),
        })
    }

    /// REST's `auto_merge` (null when not set): who enabled it and the method.
    pub fn auto_merge(v: &Value) -> Option<AutoMerge> {
        if !v.is_object() {
            return None;
        }
        let method = match v["merge_method"].as_str() {
            Some("merge") => Some(MergeMethod::Merge),
            Some("squash") => Some(MergeMethod::Squash),
            Some("rebase") => Some(MergeMethod::Rebase),
            _ => None,
        };
        Some(AutoMerge { enabled_by: user(&v["enabled_by"]), method })
    }

    fn rank(s: PipelineStatus) -> u8 {
        match s {
            PipelineStatus::Failed => 6,
            PipelineStatus::Running => 5,
            PipelineStatus::Pending => 4,
            PipelineStatus::Manual => 3,
            PipelineStatus::Canceled => 2,
            PipelineStatus::Success => 1,
            PipelineStatus::Skipped => 0,
        }
    }

    /// GraphQL's `statusCheckRollup.contexts` (check runs and statuses) as one pipeline, the
    /// worst of them, as `checks` reads REST's. `None`: it has neither.
    pub fn rollup(contexts: &Value, web_url: &str) -> Option<ForgePipeline> {
        let mut all: Vec<PipelineStatus> = Vec::new();
        for c in contexts.as_array().into_iter().flatten() {
            all.push(match (c["__typename"].as_str(), c["status"].as_str(), c["conclusion"].as_str(), c["state"].as_str()) {
                (Some("StatusContext"), _, _, Some("SUCCESS")) => PipelineStatus::Success,
                (Some("StatusContext"), _, _, Some("PENDING" | "EXPECTED")) => PipelineStatus::Pending,
                (Some("StatusContext"), _, _, _) => PipelineStatus::Failed,
                (_, Some("IN_PROGRESS"), _, _) => PipelineStatus::Running,
                (_, Some("COMPLETED"), Some("SUCCESS" | "NEUTRAL"), _) => PipelineStatus::Success,
                (_, Some("COMPLETED"), Some("SKIPPED"), _) => PipelineStatus::Skipped,
                (_, Some("COMPLETED"), Some("CANCELLED"), _) => PipelineStatus::Canceled,
                (_, Some("COMPLETED"), Some("ACTION_REQUIRED"), _) => PipelineStatus::Manual,
                (_, Some("COMPLETED"), _, _) => PipelineStatus::Failed,
                _ => PipelineStatus::Pending,
            });
        }
        all.into_iter().max_by_key(|s| rank(*s)).map(|status| ForgePipeline { status, web_url: Some(web_url.to_string()) })
    }

    /// A commit's check runs (`/check-runs`) and statuses (`/status`) as one pipeline: the
    /// worst of them. `None`: it has neither.
    pub fn checks(runs: &Value, statuses: &Value, web_url: &str) -> Option<ForgePipeline> {
        let mut all: Vec<PipelineStatus> = Vec::new();
        for r in runs["check_runs"].as_array().into_iter().flatten() {
            all.push(match (r["status"].as_str(), r["conclusion"].as_str()) {
                (Some("in_progress"), _) => PipelineStatus::Running,
                (Some("completed"), Some("success" | "neutral")) => PipelineStatus::Success,
                (Some("completed"), Some("skipped")) => PipelineStatus::Skipped,
                (Some("completed"), Some("cancelled")) => PipelineStatus::Canceled,
                (Some("completed"), Some("action_required")) => PipelineStatus::Manual,
                (Some("completed"), _) => PipelineStatus::Failed,
                _ => PipelineStatus::Pending,
            });
        }
        for s in statuses["statuses"].as_array().into_iter().flatten() {
            all.push(match s["state"].as_str() {
                Some("success") => PipelineStatus::Success,
                Some("pending") => PipelineStatus::Pending,
                _ => PipelineStatus::Failed,
            });
        }
        all.into_iter().max_by_key(|s| rank(*s)).map(|status| ForgePipeline { status, web_url: Some(web_url.to_string()) })
    }

    /// The latest decisive review per user (a comment doesn't undo an approval; a dismissal
    /// does); requested reviewers are pending.
    pub fn review(reviews: &[Value], requested: &Value) -> ReviewSummary {
        let mut latest: Vec<ForgeReview> = Vec::new();
        for r in reviews {
            let Some(u) = user(&r["user"]) else { continue };
            let at = r["submitted_at"].as_str().and_then(parse_rfc3339);
            let state = match r["state"].as_str() {
                Some("APPROVED") => Some(ReviewState::Approved),
                Some("CHANGES_REQUESTED") => Some(ReviewState::ChangesRequested),
                Some("COMMENTED") => None,
                Some("DISMISSED") => {
                    latest.retain(|x| x.user.id != u.id);
                    continue;
                }
                _ => continue,
            };
            match (latest.iter_mut().find(|x| x.user.id == u.id), state) {
                (Some(x), Some(s)) => {
                    x.state = s;
                    x.submitted_at = at;
                }
                (None, Some(s)) => latest.push(ForgeReview { user: u, state: s, submitted_at: at, requested: false }),
                (None, None) => latest.push(ForgeReview { user: u, state: ReviewState::Commented, submitted_at: at, requested: false }),
                (Some(_), None) => {}
            }
        }
        for u in users(requested) {
            match latest.iter_mut().find(|x| x.user.id == u.id) {
                Some(x) => x.state = ReviewState::Pending,
                None => latest.push(ForgeReview { user: u, state: ReviewState::Pending, submitted_at: None, requested: false }),
            }
        }
        let approvals = latest.iter().filter(|x| x.state == ReviewState::Approved).count() as u32;
        let decision = if latest.iter().any(|x| x.state == ReviewState::ChangesRequested) {
            ReviewDecision::ChangesRequested
        } else if approvals > 0 {
            ReviewDecision::Approved
        } else if latest.iter().any(|x| x.state == ReviewState::Pending) {
            ReviewDecision::ReviewRequired
        } else {
            ReviewDecision::None
        };
        ReviewSummary { decision, approvals, approvals_required: None, reviews: latest }
    }

    /// Why GitHub won't merge it (`mergeable` is computed lazily: `null` while checking).
    pub fn merge_status(v: &Value) -> MergeStatus {
        let blocked = |r: &str| MergeStatus::Blocked { reason: r.to_string() };
        if v["merged"].as_bool() == Some(true) {
            return blocked("It's merged already");
        }
        if v["state"].as_str() == Some("closed") {
            return blocked("It's closed");
        }
        if v["draft"].as_bool() == Some(true) {
            return blocked("Mark it ready first: it's a draft");
        }
        match (v["mergeable"].as_bool(), v["mergeable_state"].as_str()) {
            (None, _) | (_, Some("unknown")) => MergeStatus::Checking,
            (Some(false), _) | (_, Some("dirty")) => blocked("It has conflicts: rebase or merge the base branch first"),
            (_, Some("blocked")) => blocked("Branch protection blocks it: required reviews or checks"),
            (_, Some("behind")) => blocked("The base branch moved ahead: update the branch first"),
            (_, Some("draft")) => blocked("Mark it ready first: it's a draft"),
            _ => MergeStatus::Mergeable,
        }
    }

    // --- branch update ---
    /// Update branch (with a merge commit, or a rebase), offered while it's open and without
    /// conflicts (`dirty`: GitHub would refuse), with whether GitHub says it's behind its base
    /// (`mergeable_state: behind`, which GitHub sets only when the base's protection requires
    /// branches to be up to date: the view also tells from the commits). A fork's head only when
    /// the token's user (`me`) may push to it: its author, or anyone when it allows edits from
    /// maintainers (`maintainer_can_modify`). The base repository's own branch, or `me` unknown:
    /// offered, and GitHub's 403 says why not.
    pub fn update_offer(v: &Value, me: Option<u64>) -> Option<BranchUpdateOffer> {
        if v["state"].as_str() != Some("open") || v["merged"].as_bool() == Some(true) || v["mergeable_state"].as_str() == Some("dirty") {
            return None;
        }
        let forge_behind = v["mergeable_state"].as_str() == Some("behind");
        let fork = v["head"]["repo"]["full_name"] != v["base"]["repo"]["full_name"];
        let may_push = !fork || v["maintainer_can_modify"].as_bool() == Some(true) || me.is_none_or(|me| v["user"]["id"].as_u64() == Some(me));
        may_push.then(|| BranchUpdateOffer { behind: None, forge_behind, kinds: vec![BranchUpdate::Merge, BranchUpdate::Rebase], in_progress: false })
    }
    // --- end branch update ---

    /// A conversation or review comment.
    pub fn comment_note(v: &Value) -> Option<ForgeNote> {
        Some(ForgeNote {
            id: v["id"].as_u64()?.to_string(),
            author: user(&v["user"])?,
            body: v["body"].as_str().unwrap_or_default().to_string(),
            created_at: v["created_at"].as_str().and_then(parse_rfc3339).unwrap_or(0),
            system: false,
            position: None,
            body_html: text(&v["body_html"]),
            reactions: reaction_summary(&v["reactions"]),
            web_url: text(&v["html_url"]),
        })
    }

    // --- comment actions ---
    /// A comment's `reactions` summary (counts only: no "mine", no who), in GitHub's order.
    pub fn reaction_summary(v: &Value) -> Vec<ForgeReaction> {
        GITHUB_REACTIONS.iter().filter_map(|n| v[*n].as_u64().filter(|c| *c > 0).map(|c| ForgeReaction { name: (*n).to_string(), count: c as u32, mine: false, users: Vec::new() })).collect()
    }

    /// One page of `REVIEW_THREADS_QUERY`: each thread's (first comment id, node id, resolved,
    /// by whom), and the next page's cursor. `None`: GitHub didn't answer it.
    #[allow(clippy::type_complexity)]
    pub fn review_threads(answer: &Value) -> Option<(Vec<(u64, String, bool, Option<String>)>, Option<String>)> {
        let threads = &answer["data"]["repository"]["pullRequest"]["reviewThreads"];
        let out = threads["nodes"]
            .as_array()?
            .iter()
            .filter_map(|t| Some((t["comments"]["nodes"][0]["databaseId"].as_u64()?, text(&t["id"])?, t["isResolved"].as_bool() == Some(true), text(&t["resolvedBy"]["login"]))))
            .collect();
        let next = (threads["pageInfo"]["hasNextPage"].as_bool() == Some(true)).then(|| text(&threads["pageInfo"]["endCursor"])).flatten();
        Some((out, next))
    }

    /// A comment's reactions (`/reactions`: `content` and `user`), grouped.
    pub fn reaction_list(list: &[Value], me: Option<u64>) -> Vec<ForgeReaction> {
        group_reactions(list.iter().filter_map(|r| Some((r["content"].as_str()?, r["user"]["id"].as_u64()?, r["user"]["login"].as_str().unwrap_or_default()))), me, true)
    }
    // --- end comment actions ---

    /// A review comment's `diff_hunk` ends at the commented line: its last three lines.
    pub fn hunk_tail(hunk: &str) -> Option<String> {
        let lines: Vec<&str> = hunk.lines().filter(|l| !l.starts_with("@@")).collect();
        (!lines.is_empty()).then(|| lines[lines.len().saturating_sub(3)..].join("\n"))
    }

    fn review_position(v: &Value) -> Option<DiffPosition> {
        let path = text(&v["path"])?;
        let num = |k: &str| v[k].as_u64().map(|n| n as u32);
        // (new, old) by its side: `LEFT` is the old one.
        let sided = |side: &str, n: Option<u32>| if v[side].as_str() == Some("LEFT") { (None, n) } else { (n, None) };
        let (line, old_line) = sided("side", num("line").or(num("original_line")));
        // A multi-line comment's first line (`start_side`: GitHub sends it with `start_line`).
        let start = sided("start_side", num("start_line").or(num("original_start_line")));
        let (start_line, start_old_line) = Some(start).filter(|s| *s != (line, old_line)).unwrap_or_default();
        let hunk = v["diff_hunk"].as_str();
        // The hunk is the original commit's, and ends at the comment's last line: a range's lines
        // are found by the original numbers.
        let range = start_line.or(start_old_line).is_some();
        let snippet = if range { hunk.and_then(|h| crate::gitlab::json::range_snippet(h, sided("side", num("original_line")), sided("start_side", num("original_start_line")))) } else { None };
        Some(DiffPosition {
            path,
            old_path: None,
            line,
            old_line,
            snippet: snippet.or_else(|| hunk.and_then(hunk_tail)),
            start_line,
            start_old_line,
            head_sha: None,
            // GitHub couldn't carry it to the head: `line` is null, its lines are the original's.
            // A comment on the whole file (`subject_type: "file"`) has neither, and isn't outdated.
            outdated: num("line").is_none() && num("original_line").is_some(),
        })
    }

    /// The conversation (`issue-<id>`), review summaries with text (`review-<id>`) and review
    /// threads by their first comment (`thread-<id>`), oldest first.
    pub fn discussions(comments: &[Value], review_comments: &[Value], reviews: &[Value]) -> Vec<ForgeDiscussion> {
        let one = |id: String, n: ForgeNote| ForgeDiscussion { id, notes: vec![n], resolvable: false, resolved: false, resolved_by: None, resolved_at: None };
        let mut out: Vec<ForgeDiscussion> = comments.iter().filter_map(|c| comment_note(c).map(|n| one(format!("issue-{}", n.id), n))).collect();
        for r in reviews {
            let body = r["body"].as_str().unwrap_or_default();
            if body.trim().is_empty() || r["state"].as_str() == Some("PENDING") {
                continue;
            }
            let (Some(id), Some(author)) = (r["id"].as_u64(), user(&r["user"])) else { continue };
            let created_at = r["submitted_at"].as_str().and_then(parse_rfc3339).unwrap_or(0);
            out.push(one(format!("review-{id}"), ForgeNote { id: format!("review-{id}"), author, body: body.to_string(), created_at, system: false, position: None, body_html: text(&r["body_html"]), reactions: Vec::new(), web_url: text(&r["html_url"]) }));
        }
        // A pending review's comments (the user's own, if GitHub lists them) aren't threads yet.
        let pending: HashSet<u64> = reviews.iter().filter(|r| r["state"].as_str() == Some("PENDING")).filter_map(|r| r["id"].as_u64()).collect();
        let mut threads: Vec<(u64, ForgeDiscussion)> = Vec::new();
        for c in review_comments {
            if c["pull_request_review_id"].as_u64().is_some_and(|r| pending.contains(&r)) {
                continue;
            }
            let (Some(id), Some(mut note)) = (c["id"].as_u64(), comment_note(c)) else { continue };
            let root = c["in_reply_to_id"].as_u64().unwrap_or(id);
            match threads.iter_mut().find(|(r, _)| *r == root) {
                Some((_, d)) => d.notes.push(note),
                None => {
                    note.position = review_position(c);
                    threads.push((root, one(format!("thread-{root}"), note)));
                }
            }
        }
        out.extend(threads.into_iter().map(|(_, d)| d));
        out.sort_by_key(|d| d.notes.first().map_or(0, |n| n.created_at));
        out
    }
    /// A label; GitHub's colour has no `#`.
    pub fn label(v: &Value) -> Option<ForgeLabel> {
        let color = text(&v["color"]).map(|c| if c.starts_with('#') { c } else { format!("#{c}") });
        Some(ForgeLabel { name: v["name"].as_str()?.to_string(), color, description: text(&v["description"]) })
    }

    /// The POST /pulls body. A branch from a fork is `owner:branch`. GitHub takes no
    /// squash or delete-branch at create (those are merge-time).
    pub fn create_body(target: &str, req: &CreateMr) -> Value {
        let owner = req.source.project.split('/').next().unwrap_or("");
        let head = if req.source.project == target || owner.is_empty() { req.source.branch.clone() } else { format!("{owner}:{}", req.source.branch) };
        serde_json::json!({ "title": req.title.trim(), "head": head, "base": req.target_branch, "body": req.description, "draft": req.draft })
    }

    /// The pull request GitHub answered a create with.
    pub fn created_pull(v: &Value) -> Option<ForgeMr> {
        let state = if v["merged"].as_bool() == Some(true) || v["merged_at"].is_string() {
            MrState::Merged
        } else if v["state"] == "closed" {
            MrState::Closed
        } else if v["draft"].as_bool() == Some(true) {
            MrState::Draft
        } else {
            MrState::Open
        };
        Some(ForgeMr {
            number: v["number"].as_u64()?,
            title: v["title"].as_str()?.to_string(),
            state,
            author: user(&v["user"])?,
            source_project: v["head"]["repo"]["full_name"].as_str().unwrap_or_default().to_string(),
            source_branch: v["head"]["ref"].as_str()?.to_string(),
            target_project: v["base"]["repo"]["full_name"].as_str()?.to_string(),
            target_branch: v["base"]["ref"].as_str()?.to_string(),
            head_sha: text(&v["head"]["sha"]),
            web_url: v["html_url"].as_str()?.to_string(),
            pipeline: None,
            review: ReviewSummary { decision: ReviewDecision::None, approvals: 0, approvals_required: None, reviews: Vec::new() },
            conflicts: v["mergeable"].as_bool().map(|m| !m),
            labels: labels_of(&v["labels"]).0,
            label_colors: labels_of(&v["labels"]).1,
            updated_at: v["updated_at"].as_str().and_then(parse_rfc3339).unwrap_or(0),
            stacked: v["body"].as_str().is_some_and(gitvolt_core::forge::stack::carries_stack_table),
            auto_merge: None,
        })
    }

    /// A `/contents` file's bytes (base64, with GitHub's line breaks).
    pub fn decode_content(v: &Value) -> Vec<u8> {
        try_decode_content(v).unwrap_or_default()
    }

    /// The same, but None when `content` is absent (`encoding: "none"` over 1 MB) or isn't base64.
    pub fn try_decode_content(v: &Value) -> Option<Vec<u8>> {
        use base64::Engine;
        let raw: String = v["content"].as_str()?.chars().filter(|c| !c.is_whitespace()).collect();
        base64::engine::general_purpose::STANDARD.decode(raw).ok()
    }

    /// The people search, done here: a case-insensitive part of the login or name.
    pub fn matches(u: &ForgeUser, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        q.is_empty() || u.username.to_lowercase().contains(&q) || u.name.to_lowercase().contains(&q)
    }

    // --- review comments ---
    use gitvolt_core::forge::review::commentable_lines;

    /// A PR's base and head (`start_sha` is the base: GitHub has no other). `base.sha` is the
    /// base branch's tip, not the merge base `/pulls/{n}/files` diffs from; GitHub's comments
    /// name only the head (`commit_id`), so nothing sends the base back.
    pub fn diff_refs(pr: &Value) -> Option<DiffRefs> {
        let base = text(&pr["base"]["sha"])?;
        Some(DiffRefs { start_sha: base.clone(), base_sha: base, head_sha: text(&pr["head"]["sha"])? })
    }

    /// `/pulls/{n}/files`, each with its commentable lines; a changed file without a `patch`
    /// (a large one) takes no comment here.
    pub fn review_files(files: &[Value]) -> Vec<ReviewFile> {
        files
            .iter()
            .filter_map(|f| {
                let path = text(&f["filename"])?;
                let patch = f["patch"].as_str();
                let too_large = patch.is_none() && f["changes"].as_u64().unwrap_or(0) > 0;
                Some(ReviewFile { old_path: text(&f["previous_filename"]).unwrap_or_else(|| path.clone()), lines: patch.map(commentable_lines).unwrap_or_default(), too_large, path })
            })
            .collect()
    }

    /// LEFT for the old side (removed lines), RIGHT for the new one (added and unchanged).
    fn side_word(s: DiffSide) -> &'static str {
        match s {
            DiffSide::Old => "LEFT",
            DiffSide::New => "RIGHT",
        }
    }

    /// REST `POST /pulls/{n}/comments`'s body: on the head the comment was written against.
    pub fn comment_body(c: &NewReviewComment) -> Value {
        let a = &c.anchor;
        let mut b = serde_json::json!({ "body": c.body, "commit_id": c.refs.head_sha, "path": a.path, "line": a.end.number(), "side": side_word(a.end.side()) });
        if let Some(s) = &a.start {
            b["start_line"] = s.number().into();
            b["start_side"] = side_word(s.side()).into();
        }
        b
    }

    /// `ADD_THREAD_MUTATION`'s variables, in the pending review `review` (its node id).
    pub fn thread_variables(c: &NewReviewComment, review: &str) -> Value {
        let a = &c.anchor;
        serde_json::json!({ "review": review, "path": a.path, "body": c.body, "line": a.end.number(), "side": side_word(a.end.side()), "startLine": a.start.map(|s| s.number()), "startSide": a.start.map(|s| side_word(s.side())) })
    }

    /// The user's pending review among `/pulls/{n}/reviews` (GitHub lists only the user's own):
    /// its id and node id.
    pub fn pending_review(reviews: &[Value], me: u64) -> Option<(u64, String)> {
        let r = reviews.iter().find(|r| r["state"].as_str() == Some("PENDING") && r["user"]["id"].as_u64() == Some(me))?;
        Some((r["id"].as_u64()?, text(&r["node_id"])?))
    }

    /// A pending review comment (`/reviews/{id}/comments`), by its node id (GraphQL's edits take it).
    pub fn draft(v: &Value) -> Option<ReviewDraft> {
        Some(ReviewDraft { id: text(&v["node_id"])?, body: v["body"].as_str().unwrap_or_default().to_string(), position: review_position(v), reply_to: v["in_reply_to_id"].as_u64().map(|r| format!("thread-{r}")) })
    }

    /// `addPullRequestReviewThread`'s new thread, as its first comment's draft.
    pub fn thread_draft(t: &Value) -> Option<ReviewDraft> {
        let c = &t["comments"]["nodes"][0];
        let num = |k: &str| t[k].as_u64().map(|n| n as u32);
        let sided = |side: &str, n: Option<u32>| if t[side].as_str() == Some("LEFT") { (None, n) } else { (n, None) };
        let (line, old_line) = sided("diffSide", num("line"));
        let (start_line, start_old_line) = if num("startLine").is_some() { sided("startDiffSide", num("startLine")) } else { (None, None) };
        let position = DiffPosition { path: text(&t["path"])?, old_path: None, line, old_line, snippet: None, start_line, start_old_line, head_sha: None, outdated: t["isOutdated"].as_bool() == Some(true) };
        Some(ReviewDraft { id: text(&c["id"])?, body: c["body"].as_str().unwrap_or_default().to_string(), position: Some(position), reply_to: None })
    }
    // --- end review comments ---
}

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
        Box::pin(async move {
            let r = self.http.get("/user").await?;
            let user = json::user(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "user"))?;
            if let (Some(email), Some(url)) = (&user.email, &user.avatar_url) {
                self.learn_avatar(email, url);
            }
            self.names.learn(&user);
            Ok(user)
        })
    }

    fn check_token(&self) -> ForgeFuture<'_, TokenCheck> {
        Box::pin(async move {
            let r = self.http.get("/user").await?;
            let user = json::user(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "user"))?;
            if let (Some(email), Some(url)) = (&user.email, &user.avatar_url) {
                self.learn_avatar(email, url);
            }
            self.names.learn(&user);
            Ok(TokenCheck { user, write: json::token_write(r.oauth_scopes.as_deref()) })
        })
    }

    fn version(&self) -> ForgeFuture<'_, Option<String>> {
        Box::pin(async { Ok(None) })
    }

    fn project<'a>(&'a self, path: &'a str) -> ForgeFuture<'a, Fresh<ForgeProject>> {
        Box::pin(async move {
            let r = self.http.get(&Self::repo_url(path)?).await?;
            let p = json::project(&self.host, &r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "repository"))?;
            Ok(Self::fresh(p, &r))
        })
    }

    fn project_settings<'a>(&'a self, project: &'a ForgeProject) -> ForgeFuture<'a, ForgeProjectSettings> {
        Box::pin(async move {
            let r = self.http.get(&Self::repo_url(&project.path)?).await?;
            Ok(json::settings(&r.json(&self.host)?))
        })
    }

    fn forks<'a>(&'a self, project: &'a ForgeProject) -> ForgeFuture<'a, Vec<ForgeProject>> {
        Box::pin(async move {
            let path = format!("{}/forks?per_page={FORKS_PER_PAGE}&sort=newest", Self::repo_url(&project.path)?);
            Ok(self.http.get_pages(&path, FORK_PAGES).await?.iter().filter_map(|v| json::project(&self.host, v)).collect())
        })
    }

    // --- forks paging ---
    fn forks_page<'a>(&'a self, project: &'a ForgeProject, page: u32, per_page: u32) -> ForgeFuture<'a, ForkPage> {
        Box::pin(async move {
            let path = format!("{}/forks?sort=newest&per_page={per_page}&page={page}", Self::repo_url(&project.path)?);
            let r = self.http.get(&path).await?;
            let items: Vec<Value> = r.json(&self.host)?;
            Ok(ForkPage { forks: items.iter().filter_map(|v| json::project(&self.host, v)).collect(), next: r.next_page.is_some().then(|| page + 1) })
        })
    }
    // --- end forks paging ---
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
        Box::pin(async move {
            let email = email.trim();
            // The avatar host also serves a picture by login (a redirect to its `/u/<id>`).
            let url = match (noreply_id(email), noreply_login(email)) {
                (Some(id), _) => Some(format!("{}/u/{id}?s=80", self.avatars_base)),
                (None, Some(login)) => Some(format!("{}/{login}?s=80", self.avatars_base)),
                (None, None) => self.learned.lock().expect("learned avatars poisoned").get(&email.to_ascii_lowercase()).cloned(),
            };
            let Some(url) = url else { return Ok(None) };
            if let Some(cache) = &self.cache {
                match cache.lookup(email) {
                    Lookup::Found(p) => return Ok(Some(p)),
                    Lookup::Missing => return Ok(None),
                    Lookup::Unknown => {}
                }
            }
            // `own_origin` is the API's: the avatar host is another origin, so no token goes there.
            let found = self.http.get_image(&url, &self.api_base).await?;
            Ok(match (found, &self.cache) {
                (Some((ct, bytes)), Some(cache)) => cache.store_found(email, &ct, &bytes),
                (Some((ct, bytes)), None) => payload_of(&ct, &bytes),
                (None, Some(cache)) => {
                    cache.store_missing(email);
                    None
                }
                (None, None) => None,
            })
        })
    }

    // --- GitHub commit-author avatars ---
    /// `GET /repos/{o}/{r}/commits?author=<email>&per_page=1`: GitHub's `author` filter matches
    /// the commit author's email, and the first commit's `author` is the account GitHub linked it
    /// to. Its `avatar_url` is fetched without the token and kept under the email (disk cache,
    /// `learned`); no linked account is "none" for a day. Each email is asked once a session, one
    /// at a time, and never while under `AUTHOR_LOOKUP_FLOOR` requests are left. Never the search
    /// API. The email is never logged.
    fn avatar_for_email_in<'a>(&'a self, project: &'a ForgeProject, email: &'a str) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Box::pin(async move {
            let email = email.trim().to_ascii_lowercase();
            if email.is_empty() || noreply_id(&email).is_some() || noreply_login(&email).is_some() {
                return Ok(None);
            }
            let miss_key = format!("author:{email}");
            if let Some(cache) = &self.cache {
                if let Lookup::Found(p) = cache.lookup(&email) {
                    return Ok(Some(p));
                }
                if let Lookup::Missing = cache.lookup(&miss_key) {
                    return Ok(None);
                }
            }
            let low = |s: &Self| s.http.rate_limit().remaining.is_some_and(|n| n < AUTHOR_LOOKUP_FLOOR);
            if low(self) || self.authors_asked.lock().expect("authors poisoned").contains_key(&email) {
                return Ok(None);
            }
            let _turn = self.author_turn.lock().await;
            // Checked again in turn: the request before this one may have spent the budget, or asked for this email.
            if low(self) || !self.authors_asked.lock().expect("authors poisoned").insert_new(email.clone(), ()) {
                return Ok(None);
            }
            let path = format!("{}/commits?author={}&per_page=1", Self::repo_url(&project.path)?, encode_component(&email));
            let items: Vec<Value> = self.http.get_uncached(&path).await?.json(&self.host)?;
            let linked = items.first().and_then(|c| c["author"]["avatar_url"].as_str()).and_then(|u| avatar_fetch_url(u, &[&self.avatars_base]).filter(|u| !is_gravatar_url(u)));
            let Some(url) = linked else {
                if let Some(cache) = &self.cache {
                    cache.store_missing(&miss_key);
                }
                return Ok(None);
            };
            self.learn_avatar(&email, &url);
            // `own_origin` is the API's: the avatar host is another origin, so no token goes there.
            let found = self.http.get_image(&url, &self.api_base).await?;
            Ok(match (found, &self.cache) {
                (Some((ct, bytes)), Some(cache)) => cache.store_found(&email, &ct, &bytes),
                (Some((ct, bytes)), None) => payload_of(&ct, &bytes),
                (None, Some(cache)) => {
                    cache.store_missing(&miss_key);
                    None
                }
                (None, None) => None,
            })
        })
    }
    // --- end GitHub commit-author avatars ---

    // --- commit-author avatars by name ---
    /// Only `known_names` (free): GitHub's user search is its own tight budget, and the commits
    /// lookup above already asks GitHub who an email is. The one person seen whose login (or
    /// name) is exactly `name`: their picture from the avatar host, without the token, kept under
    /// `email` (disk cache, `learned`).
    fn avatar_for_name<'a>(&'a self, email: &'a str, name: &'a str) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Box::pin(async move {
            let email = email.trim().to_ascii_lowercase();
            if email.is_empty() || noreply_id(&email).is_some() || noreply_login(&email).is_some() {
                return Ok(None);
            }
            if let Some(cache) = &self.cache
                && let Lookup::Found(p) = cache.lookup(&email)
            {
                return Ok(Some(p));
            }
            let NameMatch::One(Some(url)) = self.names.find(name) else { return Ok(None) };
            let Some(url) = avatar_fetch_url(&url, &[&self.avatars_base]).filter(|u| !is_gravatar_url(u)) else { return Ok(None) };
            self.learn_avatar(&email, &url);
            // `own_origin` is the API's: the avatar host is another origin, so no token goes there.
            Ok(match (self.http.get_image(&url, &self.api_base).await?, &self.cache) {
                (Some((ct, bytes)), Some(cache)) => cache.store_found(&email, &ct, &bytes),
                (Some((ct, bytes)), None) => payload_of(&ct, &bytes),
                (None, _) => None,
            })
        })
    }
    // --- end commit-author avatars by name ---

        // --- reads ---
    fn open_mrs<'a>(&'a self, project: &'a ForgeProject, filter: MrFilter) -> ForgeFuture<'a, Fresh<Vec<ForgeMr>>> {
        Box::pin(self.list_open(project, filter, true))
    }

    fn open_mrs_light<'a>(&'a self, project: &'a ForgeProject, filter: MrFilter) -> ForgeFuture<'a, Fresh<Vec<ForgeMr>>> {
        Box::pin(self.list_open(project, filter, false))
    }

    fn open_mrs_targeting<'a>(&'a self, project: &'a ForgeProject, branch: &'a str) -> ForgeFuture<'a, Fresh<Vec<ForgeMr>>> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let r = self.http.get(&format!("{repo}/pulls?state=open&base={}&per_page=100", encode_component(branch))).await?;
            let list: Vec<Value> = r.json(&self.host)?;
            Ok(Self::fresh(list.iter().filter_map(json::pr).collect(), &r))
        })
    }

    fn mr_for_branch<'a>(&'a self, project: &'a ForgeProject, source: &'a SourceRef) -> ForgeFuture<'a, Fresh<Option<ForgeMr>>> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let owner = source.project.split('/').next().unwrap_or_default();
            let head = encode_component(&format!("{owner}:{}", source.branch));
            let r = self.http.get(&format!("{repo}/pulls?head={head}&state=all&sort=updated&direction=desc&per_page=10")).await?;
            let list: Vec<Value> = r.json(&self.host)?;
            let mrs: Vec<ForgeMr> = list.iter().filter_map(json::pr).filter(|m| m.source_project == source.project).collect();
            Ok(Self::fresh(json::pick_for_branch(mrs), &r))
        })
    }

    fn mr_detail<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, Fresh<ForgeMrDetail>> {
        Box::pin(self.detail(project, number, false))
    }

    fn mr_card<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, Fresh<ForgeMrDetail>> {
        Box::pin(self.detail(project, number, true))
    }

    fn discussions<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, Fresh<Vec<ForgeDiscussion>>> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let (comments, a) = self.pages_fresh(&format!("{repo}/issues/{number}/comments?per_page=100"), COMMENT_PAGES, Some(GITHUB_FULL)).await?;
            let (review_comments, b) = self.pages_fresh(&format!("{repo}/pulls/{number}/comments?per_page=100"), COMMENT_PAGES, Some(GITHUB_FULL)).await?;
            let (reviews, c) = self.pages_fresh(&format!("{repo}/pulls/{number}/reviews?per_page=100"), COMMENT_PAGES, Some(GITHUB_FULL)).await?;
            let mut ds = json::discussions(&comments, &review_comments, &reviews);
            self.fill_reactions(&repo, &mut ds).await;
            self.fill_threads(project, number, &mut ds, a && b && c).await;
            self.names.learn_discussions(&ds);
            Ok(Fresh::new(ds, unix_now()))
        })
    }
    // --- writes ---
    /// A review thread (`thread-<root>`) gets a reply in it; anything else goes to the conversation.
    fn reply<'a>(&'a self, project: &'a ForgeProject, number: u64, note: &'a NewNote) -> ForgeFuture<'a, ForgeNote> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let path = match note.discussion.as_deref().and_then(|d| d.strip_prefix("thread-")) {
                Some(root) => format!("{repo}/pulls/{number}/comments/{}/replies", encode_component(root)),
                None => format!("{repo}/issues/{number}/comments"),
            };
            let r = self.http.send_json(Method::Post, &path, &json!({ "body": note.body })).await?;
            json::comment_note(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "comment"))
        })
    }

    // --- comment actions ---
    /// The comment's reactions, read first (removing one takes its id); then the one asked for
    /// added or removed, unless it's so already.
    fn react<'a>(&'a self, project: &'a ForgeProject, _number: u64, note: &'a NoteRef, name: &'a str, on: bool) -> ForgeFuture<'a, Vec<ForgeReaction>> {
        Box::pin(async move {
            if !GITHUB_REACTIONS.contains(&name) {
                return Err(GbError::new(GbErrorKind::InvalidInput, format!("GitHub has no :{name}: reaction")));
            }
            let url = format!("{}/reactions", comment_url(&Self::repo_url(&project.path)?, note)?);
            let me = self.me().await?;
            let mut list = self.http.get_pages(&format!("{url}?per_page=100"), REACTION_PAGES).await?;
            let mine = list.iter().position(|r| r["content"].as_str() == Some(name) && r["user"]["id"].as_u64() == Some(me.id));
            match (on, mine) {
                (true, None) => {
                    let r = self.http.send_json(Method::Post, &url, &json!({ "content": name })).await?;
                    list.push(r.json(&self.host)?);
                }
                (false, Some(i)) => {
                    let id = list[i]["id"].as_u64().ok_or_else(|| unreadable(&self.host, "reaction"))?;
                    self.http.delete(&format!("{url}/{id}")).await?;
                    list.remove(i);
                }
                _ => {}
            }
            let after = json::reaction_list(&list, Some(me.id));
            self.reaction_lists.lock().expect("reactions poisoned").insert(url, (counts(&after), after.clone()));
            Ok(after)
        })
    }

    fn edit_note<'a>(&'a self, project: &'a ForgeProject, _number: u64, note: &'a NoteRef, body: &'a str) -> ForgeFuture<'a, ForgeNote> {
        Box::pin(async move {
            let r = self.http.send_json(Method::Patch, &comment_url(&Self::repo_url(&project.path)?, note)?, &json!({ "body": body })).await?;
            json::comment_note(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "comment"))
        })
    }

    fn delete_note<'a>(&'a self, project: &'a ForgeProject, _number: u64, note: &'a NoteRef) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            self.http.delete(&comment_url(&Self::repo_url(&project.path)?, note)?).await?;
            Ok(())
        })
    }

    /// A review thread (`thread-<first comment id>`) by its node id, from the last read (or read now).
    fn resolve<'a>(&'a self, project: &'a ForgeProject, number: u64, discussion: &'a str, resolved: bool) -> ForgeFuture<'a, ThreadState> {
        Box::pin(async move {
            let root = discussion.strip_prefix("thread-").and_then(|r| r.parse::<u64>().ok()).ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "Only a review thread can be resolved"))?;
            let key = (project.path.clone(), number);
            let known = |s: &Self| s.threads.lock().expect("threads poisoned").get(&key).and_then(|k| k.threads.get(&root)).map(|(id, _, _)| id.clone());
            let id = match known(self) {
                Some(id) => id,
                None => {
                    self.review_threads(project, number).await;
                    known(self).ok_or_else(|| GbError::new(GbErrorKind::NotFound, format!("GitHub has no such review thread on #{number}")))?
                }
            };
            let (query, field) = if resolved { (RESOLVE_THREAD_MUTATION, "resolveReviewThread") } else { (UNRESOLVE_THREAD_MUTATION, "unresolveReviewThread") };
            let v: Value = self.http.send_json(Method::Post, "/graphql", &json!({ "query": query, "variables": { "id": id } })).await?.json(&self.host)?;
            if let Some(m) = v["errors"][0]["message"].as_str() {
                return Err(GbError::other(format!("GitHub: {m}")));
            }
            let t = &v["data"][field]["thread"];
            let now = t["isResolved"].as_bool().ok_or_else(|| unreadable(&self.host, "review thread"))?;
            Ok(ThreadState { resolved: now, resolved_by: json::text(&t["resolvedBy"]["login"]).filter(|_| now) })
        })
    }
    // --- end comment actions ---

    fn approve<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            self.http.send_json(Method::Post, &format!("{repo}/pulls/{number}/reviews"), &json!({ "event": "APPROVE" })).await?;
            Ok(())
        })
    }

    fn request_changes<'a>(&'a self, project: &'a ForgeProject, number: u64, body: &'a str) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            self.http.send_json(Method::Post, &format!("{repo}/pulls/{number}/reviews"), &json!({ "event": "REQUEST_CHANGES", "body": body })).await?;
            Ok(())
        })
    }

    /// One review: `POST /pulls/{n}/reviews` with the event and its message.
    fn review<'a>(&'a self, project: &'a ForgeProject, number: u64, review: &'a ReviewSubmit) -> ForgeFuture<'a, ReviewOutcome> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            self.http.send_json(Method::Post, &format!("{repo}/pulls/{number}/reviews"), &json::review_body(review)).await?;
            Ok(ReviewOutcome::default())
        })
    }

    fn people_limits<'a>(&'a self, _project: &'a ForgeProject) -> ForgeFuture<'a, PeopleLimits> {
        Box::pin(async { Ok(PeopleLimits::GITHUB) })
    }

    /// GraphQL's `updateSubscription` on the PR's node.
    fn set_subscribed<'a>(&'a self, project: &'a ForgeProject, number: u64, on: bool) -> ForgeFuture<'a, bool> {
        Box::pin(async move {
            let v = self.pull_json(project, number).await?;
            let id = v["node_id"].as_str().ok_or_else(|| unreadable(&self.host, "pull request"))?;
            let state = if on { "SUBSCRIBED" } else { "UNSUBSCRIBED" };
            let query = "mutation($id: ID!, $state: SubscriptionState!) { updateSubscription(input: {subscribableId: $id, state: $state}) { subscribable { viewerSubscription } } }";
            let r = self.http.send_json(Method::Post, "/graphql", &json!({ "query": query, "variables": { "id": id, "state": state } })).await?;
            let a: Value = r.json(&self.host)?;
            if let Some(message) = a["errors"][0]["message"].as_str() {
                return Err(GbError::new(GbErrorKind::InvalidInput, format!("GitHub: {message}")));
            }
            let now = json::subscribed(&a["data"]["updateSubscription"]["subscribable"]["viewerSubscription"]).unwrap_or(on);
            let stamp = v["updated_at"].as_str().unwrap_or_default().to_string();
            self.subscriptions.lock().expect("subscriptions poisoned").insert((project.path.clone(), number), (stamp, Some(now)));
            Ok(now)
        })
    }

    // --- review comments ---
    fn review_diff<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ReviewDiff> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let refs = json::diff_refs(&self.pull_json(project, number).await?).ok_or_else(|| unreadable(&self.host, "pull request"))?;
            let files = self.http.get_pages(&format!("{repo}/pulls/{number}/files?per_page=100"), REVIEW_FILE_PAGES).await?;
            Ok(ReviewDiff { refs, files: json::review_files(&files) })
        })
    }

    /// The pending review's comments by REST (GraphQL's review comments have no side).
    fn review_drafts<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ReviewDrafts> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let pending = self.pending_review(project, number).await?;
            let drafts = match &pending {
                Some((id, _)) => self.http.get_pages(&format!("{repo}/pulls/{number}/reviews/{id}/comments?per_page=100"), COMMENT_PAGES).await?.iter().filter_map(json::draft).collect(),
                None => Vec::new(),
            };
            let refs = json::diff_refs(&self.pull_json(project, number).await?);
            Ok(ReviewDrafts { refs, drafts, pending_review: pending.map(|(_, node)| node), can_draft: true })
        })
    }

    /// Into the pending review, which a first draft starts on the head it was written against.
    /// A review this call started and whose thread GitHub then refused is taken back: an empty
    /// pending review would stop Comment now.
    fn add_draft<'a>(&'a self, project: &'a ForgeProject, number: u64, comment: &'a NewReviewComment) -> ForgeFuture<'a, ReviewDraft> {
        Box::pin(async move {
            let (review, started) = match self.pending_review(project, number).await? {
                Some((_, node)) => (node, false),
                None => match self.start_review(project, number, &comment.refs.head_sha).await {
                    Ok(node) => (node, true),
                    // Two quick first drafts: the other one started it meanwhile. Into that one.
                    Err(e) if e.message.contains("pending review") => match self.pending_review(project, number).await? {
                        Some((_, node)) => (node, false),
                        None => return Err(e),
                    },
                    Err(e) => return Err(e),
                },
            };
            let thread = self.graphql_data(&json!({ "query": ADD_THREAD_MUTATION, "variables": json::thread_variables(comment, &review) }), "addPullRequestReviewThread").await.and_then(|v| match json::thread_draft(&v["thread"]) {
                Some(d) => Ok(d),
                None if v["thread"].is_null() => Err(GbError::new(GbErrorKind::InvalidInput, THREAD_REFUSED)),
                None => Err(unreadable(&self.host, "review thread")),
            });
            if thread.is_err() && started {
                let taken = self.graphql_data(&json!({ "query": DISCARD_REVIEW_MUTATION, "variables": { "review": review } }), "deletePullRequestReview").await;
                if let Err(e) = taken {
                    tracing::warn!("couldn't take back the empty pending review on {}: {}", self.host, e.message);
                }
            }
            thread
        })
    }

    fn edit_draft<'a>(&'a self, _project: &'a ForgeProject, _number: u64, id: &'a str, body: &'a str) -> ForgeFuture<'a, ReviewDraft> {
        Box::pin(async move {
            let v = self.graphql_data(&json!({ "query": EDIT_DRAFT_MUTATION, "variables": { "id": id, "body": body } }), "updatePullRequestReviewComment").await?;
            let c = &v["pullRequestReviewComment"];
            Ok(ReviewDraft { id: json::text(&c["id"]).unwrap_or_else(|| id.to_string()), body: c["body"].as_str().unwrap_or(body).to_string(), position: None, reply_to: None })
        })
    }

    fn delete_draft<'a>(&'a self, _project: &'a ForgeProject, _number: u64, id: &'a str) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            self.graphql_data(&json!({ "query": DELETE_DRAFT_MUTATION, "variables": { "id": id } }), "deletePullRequestReviewComment").await?;
            Ok(())
        })
    }

    /// The pending review with the event and its summary; without one, the composer's review.
    fn submit_review<'a>(&'a self, project: &'a ForgeProject, number: u64, review: &'a ReviewSubmit) -> ForgeFuture<'a, SubmitOutcome> {
        Box::pin(async move {
            let Some((_, node)) = self.pending_review(project, number).await? else {
                self.review(project, number, review).await?;
                return Ok(SubmitOutcome { body_posted: !review.body.trim().is_empty(), event_sent: true, ..SubmitOutcome::default() });
            };
            let body = (!review.body.trim().is_empty()).then(|| review.body.clone());
            self.graphql_data(&json!({ "query": SUBMIT_REVIEW_MUTATION, "variables": { "review": node, "event": json::event_word(review.event), "body": body } }), "submitPullRequestReview").await?;
            Ok(SubmitOutcome { body_posted: body.is_some(), event_sent: true, ..SubmitOutcome::default() })
        })
    }

    fn discard_review<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, u32> {
        Box::pin(async move {
            let Some((id, node)) = self.pending_review(project, number).await? else { return Ok(0) };
            let repo = Self::repo_url(&project.path)?;
            let count = self.http.get_pages(&format!("{repo}/pulls/{number}/reviews/{id}/comments?per_page=100"), COMMENT_PAGES).await?.len() as u32;
            self.graphql_data(&json!({ "query": DISCARD_REVIEW_MUTATION, "variables": { "review": node } }), "deletePullRequestReview").await?;
            Ok(count)
        })
    }

    fn comment_now<'a>(&'a self, project: &'a ForgeProject, number: u64, comment: &'a NewReviewComment) -> ForgeFuture<'a, ForgeDiscussion> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let r = self.http.send_json(Method::Post, &format!("{repo}/pulls/{number}/comments"), &json::comment_body(comment)).await.map_err(single_comment_refused)?;
            let v: Value = r.json(&self.host)?;
            json::discussions(&[], std::slice::from_ref(&v), &[]).into_iter().next().ok_or_else(|| unreadable(&self.host, "review comment"))
        })
    }
    // --- end review comments ---

    /// The method is chosen among the repository's; deleting the branch is the repository's own
    /// setting, so `delete_source_branch` and `squash` are ignored.
    fn merge<'a>(&'a self, project: &'a ForgeProject, number: u64, opts: &'a MergeOptions) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let body = merge_body(opts)?;
            let repo = Self::repo_url(&project.path)?;
            self.http.send_json(Method::Put, &format!("{repo}/pulls/{number}/merge"), &Value::Object(body)).await.map_err(|e| merge_refused(number, e))?;
            self.pull(project, number).await
        })
    }

    // --- auto-merge ---
    /// GraphQL's `enablePullRequestAutoMerge` (REST has none), with the method and message;
    /// `squash` and `delete_source_branch` are the method's and the repository's, as for a merge.
    fn set_auto_merge<'a>(&'a self, project: &'a ForgeProject, number: u64, opts: &'a MergeOptions) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let v = self.pull_json(project, number).await?;
            let id = v["node_id"].as_str().ok_or_else(|| unreadable(&self.host, "pull request"))?;
            self.mutate(&enable_auto_merge(id, opts)?, |m| auto_merge_error(number, m)).await?;
            self.pull(project, number).await
        })
    }

    fn cancel_auto_merge<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let v = self.pull_json(project, number).await?;
            let id = v["node_id"].as_str().ok_or_else(|| unreadable(&self.host, "pull request"))?;
            let query = "mutation($id: ID!) { disablePullRequestAutoMerge(input: {pullRequestId: $id}) { pullRequest { number } } }";
            self.mutate(&json!({ "query": query, "variables": { "id": id } }), |m| GbError::new(GbErrorKind::InvalidInput, format!("GitHub: {m}"))).await?;
            self.pull(project, number).await
        })
    }
    // --- end auto-merge ---

    // --- branch update ---
    /// GitHub's Update branch, both ways its merge box offers: a merge of the base into the head
    /// (REST `PUT /repos/{owner}/{repo}/pulls/{n}/update-branch` with `expected_head_sha`:
    /// https://docs.github.com/en/rest/pulls/pulls#update-a-pull-request-branch; 202 Accepted,
    /// 403, 422 when the head moved), or a rebase (GraphQL's `updatePullRequestBranch` with
    /// `updateMethod: REBASE`: https://docs.github.com/en/graphql/reference/mutations#updatepullrequestbranch).
    /// GitHub updates it in the background: the PR is asked again until its head moves.
    fn update_branch<'a>(&'a self, project: &'a ForgeProject, number: u64, how: BranchUpdate, expected_sha: Option<&'a str>) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            // The PR as it is: its node id (the mutation's), and the head to see move.
            let mut pr = if how == BranchUpdate::Merge && expected_sha.is_some() { Value::Null } else { self.pull_json(project, number).await? };
            let from = expected_sha.map(str::to_string).or_else(|| json::text(&pr["head"]["sha"]));
            match how {
                BranchUpdate::Merge => {
                    let body = from.as_ref().map_or_else(|| json!({}), |sha| json!({ "expected_head_sha": sha }));
                    self.http.send_json(Method::Put, &format!("{repo}/pulls/{number}/update-branch"), &body).await.map_err(|e| update_refused(number, e))?;
                }
                BranchUpdate::Rebase => {
                    let id = pr["node_id"].as_str().ok_or_else(|| unreadable(&self.host, "pull request"))?;
                    self.mutate(&json!({ "query": UPDATE_BRANCH_MUTATION, "variables": { "id": id, "sha": from, "method": "REBASE" } }), |m| update_error(number, m)).await?;
                }
                BranchUpdate::RebaseSkipCi => return Err(GbError::new(GbErrorKind::InvalidInput, "GitHub can't rebase without running the checks")),
            }
            for ms in crate::time::BRANCH_UPDATE_POLLS_MS {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                // Each look asks GitHub: not an answer the client kept a moment ago.
                self.http.expire_fresh();
                pr = self.pull_json(project, number).await?;
                if json::text(&pr["head"]["sha"]) != from {
                    break;
                }
            }
            json::pr(&pr).ok_or_else(|| unreadable(&self.host, "pull request"))
        })
    }
    // --- end branch update ---

    fn edit<'a>(&'a self, project: &'a ForgeProject, number: u64, edit: &'a MrEdit) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            if let Some(change) = edit.reviewers.as_ref().filter(|c| !c.is_empty()) {
                self.change_reviewers(project, number, change).await?;
            }
            if let Some(change) = edit.assignees.as_ref().filter(|c| !c.is_empty()) {
                self.change_assignees(project, number, change).await?;
            }
            if let Some(labels) = &edit.labels {
                self.http.send_json(Method::Put, &format!("{repo}/issues/{number}/labels"), &json!({ "labels": labels })).await?;
            }
            let mut body = serde_json::Map::new();
            if let Some(t) = &edit.title {
                body.insert("title".into(), t.trim().into());
            }
            if let Some(d) = &edit.description {
                body.insert("body".into(), d.clone().into());
            }
            if !body.is_empty() {
                self.http.send_json(Method::Patch, &format!("{repo}/pulls/{number}"), &Value::Object(body)).await?;
            }
            self.pull(project, number).await
        })
    }

    /// REST can't change it: GraphQL's two mutations.
    fn set_draft<'a>(&'a self, project: &'a ForgeProject, number: u64, draft: bool) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let v = self.pull_json(project, number).await?;
            let id = v["node_id"].as_str().ok_or_else(|| unreadable(&self.host, "pull request"))?.to_string();
            let mutation = if draft { "convertPullRequestToDraft" } else { "markPullRequestReadyForReview" };
            let query = format!("mutation($id: ID!) {{ {mutation}(input: {{pullRequestId: $id}}) {{ pullRequest {{ isDraft }} }} }}");
            let r = self.http.send_json(Method::Post, "/graphql", &json!({ "query": query, "variables": { "id": id } })).await?;
            if let Some(message) = r.json::<Value>(&self.host)?["errors"][0]["message"].as_str() {
                return Err(GbError::new(GbErrorKind::InvalidInput, format!("GitHub: {message}")));
            }
            self.pull(project, number).await
        })
    }
    // --- create (POST /pulls, then the follow-up calls), people, labels, templates ---
    fn create_mr<'a>(&'a self, project: &'a ForgeProject, req: &'a CreateMr) -> ForgeFuture<'a, CreateOutcome> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let r = self.http.send_json(Method::Post, &format!("{repo}/pulls"), &json::create_body(&project.path, req)).await?;
            let mut mr = json::created_pull(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "pull request"))?;
            let failed = self.follow_up(project, mr.number, req, &[CreatePart::Reviewers, CreatePart::Assignees, CreatePart::Labels]).await;
            if !failed.iter().any(|f| f.part == CreatePart::Labels) {
                mr.labels = req.labels.clone();
            }
            Ok(CreateOutcome { mr, failed })
        })
    }

    fn complete_create<'a>(&'a self, project: &'a ForgeProject, number: u64, req: &'a CreateMr, parts: &'a [CreatePart]) -> ForgeFuture<'a, Vec<PartFailure>> {
        Box::pin(async move { Ok(self.follow_up(project, number, req, parts).await) })
    }

    fn search_users<'a>(&'a self, project: &'a ForgeProject, query: &'a str) -> ForgeFuture<'a, Vec<ForgeUser>> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let all = self.http.get_pages(&format!("{repo}/assignees?per_page=100"), PEOPLE_PAGES).await?;
            let users: Vec<ForgeUser> = all.iter().filter_map(json::user).filter(|u| json::matches(u, query)).take(PEOPLE_SHOWN).collect();
            self.names.learn_all(&users);
            Ok(users)
        })
    }

    fn labels<'a>(&'a self, project: &'a ForgeProject, query: &'a str) -> ForgeFuture<'a, Vec<ForgeLabel>> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let q = query.trim().to_lowercase();
            let all = self.http.get_pages(&format!("{repo}/labels?per_page=100"), LABEL_PAGES).await?;
            Ok(all.iter().filter_map(json::label).filter(|l| l.name.to_lowercase().contains(&q)).collect())
        })
    }

    fn mr_templates<'a>(&'a self, project: &'a ForgeProject, branch: &'a str) -> ForgeFuture<'a, Vec<MrTemplate>> {
        Box::pin(async move {
            use gitvolt_core::forge::create::{clip_template, is_template_path, sort_templates, template_name, GITHUB_DIR, GITHUB_TEMPLATE_DIR, MAX_TEMPLATES};
            let repo = Self::repo_url(&project.path)?;
            let at = encode_component(branch);
            let top: Vec<Value> = match self.http.get(&format!("{repo}/contents/{GITHUB_DIR}?ref={at}")).await {
                Ok(r) => r.json(&self.host)?,
                // No `.github` on that branch: no templates (a final answer). A 403 is an error, so
                // the hub falls back to the local copy (a private repo the token can't read).
                Err(e) if e.kind == GbErrorKind::NotFound => return Ok(Vec::new()),
                Err(e) => return Err(e),
            };
            let mut paths: Vec<String> = Vec::new();
            for e in &top {
                let (Some(kind), Some(path)) = (e["type"].as_str(), e["path"].as_str()) else { continue };
                if kind == "file" && is_template_path(ForgeKind::GitHub, path) {
                    paths.push(path.to_string());
                } else if kind == "dir" && e["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(GITHUB_TEMPLATE_DIR)) {
                    let inner: Vec<Value> = match self.http.get(&format!("{repo}/contents/{}?ref={at}", enc_path(path))).await {
                        Ok(r) => r.json(&self.host)?,
                        Err(e) if skippable(&e) => continue,
                        Err(e) => return Err(e),
                    };
                    paths.extend(inner.iter().filter(|x| x["type"] == "file").filter_map(|x| x["path"].as_str()).filter(|p| is_template_path(ForgeKind::GitHub, p)).map(str::to_string));
                }
            }
            paths.truncate(MAX_TEMPLATES);
            let mut out = Vec::with_capacity(paths.len());
            for path in paths {
                let v: Value = match self.http.get(&format!("{repo}/contents/{}?ref={at}", enc_path(&path))).await {
                    Ok(r) => r.json(&self.host)?,
                    Err(e) if skippable(&e) => continue,
                    Err(e) => return Err(e),
                };
                let Some(bytes) = json::try_decode_content(&v) else { continue };
                out.push(MrTemplate { name: template_name(&path), body: clip_template(&bytes), path });
            }
            Ok(sort_templates(out))
        })
    }
    // --- stacks ---
    /// Points the PR at `target_branch`: `PATCH …/pulls/:n` with `base`.
    fn retarget<'a>(&'a self, project: &'a ForgeProject, number: u64, target_branch: &'a str) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let path = format!("{}/pulls/{number}", Self::repo_url(&project.path)?);
            let r = self.http.send_json(Method::Patch, &path, &serde_json::json!({ "base": target_branch })).await?;
            json::pr(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "pull request"))
        })
    }
}

// --- pull requests (reads) ---
pub const PR_PER_PAGE: u32 = 100;
/// How long a failed ask of who the user is stands before it's asked again (`me_soft`).
pub const ME_RETRY: std::time::Duration = std::time::Duration::from_secs(600);
/// The badges' open list reads at most this many pages.
pub const OPEN_PAGES: usize = 5;
/// Without GraphQL, the open PRs whose checks are read per list (two requests each).
pub const PIPELINE_LOOKUPS: usize = 20;
/// The open PRs' head checks (`refresh_checks`): one query for up to 100 PRs.
pub const ROLLUP_QUERY: &str = "query($owner: String!, $name: String!) { repository(owner: $owner, name: $name) { pullRequests(states: OPEN, first: 100, orderBy: {field: UPDATED_AT, direction: DESC}) { nodes { number commits(last: 1) { nodes { commit { oid statusCheckRollup { contexts(first: 100) { nodes { __typename ... on CheckRun { status conclusion } ... on StatusContext { state } } } } } } } } } } }";
pub const COMMENT_PAGES: usize = 5;
// --- comment actions ---
/// Comments whose reactions (who, and whether the user's among them) one discussions read asks
/// for, at most; the others keep their counts until a later read.
pub const REACTION_LOOKUPS: usize = 20;
pub const REACTION_PAGES: usize = 3;
/// A PR's review threads: their node ids (to resolve), whether and by whom they're resolved, and
/// their first comment's id (the `thread-<id>` discussions are named after it).
pub const REVIEW_THREADS_QUERY: &str = "query($owner: String!, $name: String!, $number: Int!, $after: String) { repository(owner: $owner, name: $name) { pullRequest(number: $number) { reviewThreads(first: 100, after: $after) { pageInfo { hasNextPage endCursor } nodes { id isResolved resolvedBy { login } comments(first: 1) { nodes { databaseId } } } } } } }";
pub const RESOLVE_THREAD_MUTATION: &str = "mutation($id: ID!) { resolveReviewThread(input: {threadId: $id}) { thread { isResolved resolvedBy { login } } } }";
pub const UNRESOLVE_THREAD_MUTATION: &str = "mutation($id: ID!) { unresolveReviewThread(input: {threadId: $id}) { thread { isResolved resolvedBy { login } } } }";
pub const THREAD_PAGES: usize = 3;

// --- review comments ---
/// A review's diff reads at most this many pages of 100 files (GitHub lists 3000 at most).
pub const REVIEW_FILE_PAGES: usize = 30;
pub const ADD_REVIEW_MUTATION: &str = "mutation($pr: ID!, $commit: GitObjectID) { addPullRequestReview(input: {pullRequestId: $pr, commitOID: $commit}) { pullRequestReview { id } } }";
pub const ADD_THREAD_MUTATION: &str = "mutation($review: ID!, $path: String!, $body: String!, $line: Int!, $side: DiffSide!, $startLine: Int, $startSide: DiffSide) { addPullRequestReviewThread(input: {pullRequestReviewId: $review, path: $path, body: $body, line: $line, side: $side, startLine: $startLine, startSide: $startSide}) { thread { id path line startLine diffSide startDiffSide isOutdated comments(first: 1) { nodes { id body } } } } }";
pub const EDIT_DRAFT_MUTATION: &str = "mutation($id: ID!, $body: String!) { updatePullRequestReviewComment(input: {pullRequestReviewCommentId: $id, body: $body}) { pullRequestReviewComment { id body } } }";
pub const DELETE_DRAFT_MUTATION: &str = "mutation($id: ID!) { deletePullRequestReviewComment(input: {id: $id}) { clientMutationId } }";
pub const SUBMIT_REVIEW_MUTATION: &str = "mutation($review: ID!, $event: PullRequestReviewEvent!, $body: String) { submitPullRequestReview(input: {pullRequestReviewId: $review, event: $event, body: $body}) { pullRequestReview { id state } } }";
pub const DISCARD_REVIEW_MUTATION: &str = "mutation($review: ID!) { deletePullRequestReview(input: {pullRequestReviewId: $review}) { clientMutationId } }";
/// GitHub answered a new thread with none (`thread: null`) and no reason.
pub const THREAD_REFUSED: &str = "GitHub won't take a comment on that line";
pub const SINGLE_WHILE_PENDING: &str = "GitHub won't post a single comment while your review is pending: add it to the review, or submit the review first";

/// GitHub refuses a single comment while the user's review is pending: said plainly.
pub(crate) fn single_comment_refused(e: GbError) -> GbError {
    if e.kind == GbErrorKind::InvalidInput && e.message.contains("pending review") {
        return GbError::new(GbErrorKind::InvalidInput, SINGLE_WHILE_PENDING);
    }
    e
}
// --- end review comments ---

/// A conversation comment's (`issue-…`) or review comment's (`thread-…`) URL; a review's summary
/// (`review-…`) is neither.
pub fn comment_url(repo: &str, note: &NoteRef) -> Result<String, GbError> {
    let kind = if note.discussion.starts_with("issue-") {
        "issues"
    } else if note.discussion.starts_with("thread-") {
        "pulls"
    } else {
        return Err(GbError::new(GbErrorKind::InvalidInput, "A review's summary can't be changed here: open it on GitHub"));
    };
    if note.note.is_empty() || !note.note.bytes().all(|b| b.is_ascii_digit()) {
        return Err(GbError::new(GbErrorKind::InvalidInput, "GitHub has no such comment"));
    }
    Ok(format!("{repo}/{kind}/comments/{}", note.note))
}
// --- end comment actions ---

impl GitHubProvider {
    /// The token's user, asked once.
    async fn me(&self) -> Result<ForgeUser, GbError> {
        let cached = self.me.lock().expect("me poisoned").clone();
        if let Some(u) = cached {
            return Ok(u);
        }
        let u = self.current_user().await?;
        *self.me.lock().expect("me poisoned") = Some(u.clone());
        Ok(u)
    }

    /// The token's user's id, for what does without it (a fork's update offer): `None` when it
    /// can't be asked, and a failed ask (a token that can't read `/user`) isn't repeated on every
    /// poll, only after `ME_RETRY`.
    async fn me_soft(&self) -> Option<u64> {
        if self.me_failed.lock().expect("me poisoned").is_some_and(|t| t.elapsed() < ME_RETRY) {
            return None;
        }
        match self.me().await {
            Ok(u) => Some(u.id),
            Err(_) => {
                *self.me_failed.lock().expect("me poisoned") = Some(std::time::Instant::now());
                None
            }
        }
    }

    // --- comment actions ---
    /// Who reacted and whether the user did, for the comments with reactions (their summaries
    /// say only how many): kept per comment and asked again only when its counts change, at most
    /// REACTION_LOOKUPS a read. The user is asked once, and only when some comment has any.
    async fn fill_reactions(&self, repo: &str, ds: &mut [ForgeDiscussion]) {
        let mut asked = 0;
        let mut me: Option<Option<u64>> = None;
        for d in ds.iter_mut() {
            for n in d.notes.iter_mut().filter(|n| !n.reactions.is_empty()) {
                let Ok(url) = comment_url(repo, &NoteRef { discussion: d.id.clone(), note: n.id.clone() }).map(|u| format!("{u}/reactions")) else { continue };
                let now = counts(&n.reactions);
                let kept = self.reaction_lists.lock().expect("reactions poisoned").get(&url).filter(|(c, _)| *c == now).map(|(_, l)| l.clone());
                if let Some(l) = kept {
                    n.reactions = l;
                    continue;
                }
                if asked == REACTION_LOOKUPS {
                    continue;
                }
                asked += 1;
                if me.is_none() {
                    me = Some(self.me().await.ok().map(|u| u.id));
                }
                let Ok(list) = self.http.get_pages(&format!("{url}?per_page=100"), REACTION_PAGES).await else { continue };
                let l = json::reaction_list(&list, me.flatten());
                self.reaction_lists.lock().expect("reactions poisoned").insert(url, (counts(&l), l.clone()));
                n.reactions = l;
            }
        }
    }

    /// The PR's review threads, one GraphQL query (a page per 100 threads): each thread's first
    /// comment id → (node id, resolved, by whom). The node ids are kept for Resolve. `None`:
    /// GitHub didn't answer.
    async fn review_threads(&self, project: &ForgeProject, number: u64) -> Option<Threads> {
        let (owner, name) = project.path.split_once('/')?;
        let writes = self.http.writes();
        let mut out = HashMap::new();
        let mut after: Option<String> = None;
        for _ in 0..THREAD_PAGES {
            let body = json!({ "query": REVIEW_THREADS_QUERY, "variables": { "owner": owner, "name": name, "number": number, "after": after } });
            let v: Value = self.http.send_json(Method::Post, "/graphql", &body).await.ok()?.json(&self.host).ok()?;
            let (page, next) = json::review_threads(&v)?;
            out.extend(page.into_iter().map(|(root, id, resolved, by)| (root, (id, resolved, by))));
            match next {
                Some(c) => after = Some(c),
                None => break,
            }
        }
        self.threads.lock().expect("threads poisoned").insert((project.path.clone(), number), KeptThreads { threads: out.clone(), at: std::time::Instant::now(), writes });
        Some(out)
    }

    /// The PR's review threads as last asked, while they still stand: its comments and reviews
    /// all came back unchanged (`rest_same`), no write since, and asked less than
    /// `THREADS_REFRESH` ago (what REST can't see: a thread resolved on GitHub).
    fn threads_kept(&self, project: &ForgeProject, number: u64, rest_same: bool) -> Option<Threads> {
        let kept = self.threads.lock().expect("threads poisoned");
        let k = kept.get(&(project.path.clone(), number))?;
        (rest_same && k.writes == self.http.writes() && k.at.elapsed() < THREADS_REFRESH).then(|| k.threads.clone())
    }

    /// Marks the review threads resolvable, resolved and by whom (`review_threads`, or what's kept
    /// while it stands: `threads_kept`), when the PR has any.
    async fn fill_threads(&self, project: &ForgeProject, number: u64, ds: &mut [ForgeDiscussion], rest_same: bool) {
        if !ds.iter().any(|d| d.id.starts_with("thread-")) {
            return;
        }
        let threads = match self.threads_kept(project, number, rest_same) {
            Some(t) => t,
            None => match self.review_threads(project, number).await {
                Some(t) => t,
                None => return,
            },
        };
        for d in ds.iter_mut() {
            let Some((_, resolved, by)) = d.id.strip_prefix("thread-").and_then(|r| r.parse::<u64>().ok()).and_then(|r| threads.get(&r)) else { continue };
            d.resolvable = true;
            d.resolved = *resolved;
            d.resolved_by = by.clone().filter(|_| *resolved);
        }
    }
    // --- end comment actions ---

    /// A PR's detail; `card` (a hover card): its checks from the list's when kept, and its
    /// subscription only as kept (no GraphQL).
    async fn detail(&self, project: &ForgeProject, number: u64, card: bool) -> Result<Fresh<ForgeMrDetail>, GbError> {
        let repo = Self::repo_url(&project.path)?;
        let r = self.http.get_as(&format!("{repo}/pulls/{number}"), GITHUB_FULL).await?;
        let v: Value = r.json(&self.host)?;
        // The `full` reviews, as the discussion and the review session read them: one copy, one ETag.
        let (reviews, reviews_same) = self.pages_fresh(&format!("{repo}/pulls/{number}/reviews?per_page=100"), COMMENT_PAGES, Some(GITHUB_FULL)).await?;
        let mut mr = json::pr(&v).ok_or_else(|| unreadable(&self.host, "pull request"))?;
        let mut checks_same = true;
        match mr.head_sha.clone() {
            Some(sha) if card && self.checks.has(&sha) => mr.pipeline = self.checks.get(&sha),
            Some(sha) => (mr.pipeline, checks_same) = self.checks_soft(project, &sha).await?,
            None => {}
        }
        mr.review = json::review(&reviews, &v["requested_reviewers"]);
        let reviewers = mr.review.reviews.iter().map(|x| x.user.clone()).collect();
        // --- branch update: a fork's head is pushed to by its author (who the user is: asked once) ---
        let fork = v["head"]["repo"]["full_name"] != v["base"]["repo"]["full_name"];
        let me = if fork { self.me_soft().await } else { None };
        // An open PR's is its test merge (`refs/pull/<n>/merge`), never on the base.
        let merged_sha = if mr.state == MrState::Merged { json::text(&v["merge_commit_sha"]) } else { None };
        let detail = ForgeMrDetail {
            description: v["body"].as_str().unwrap_or_default().to_string(),
            reviewers,
            assignees: json::users(&v["assignees"]),
            merge_status: json::merge_status(&v),
            squash: None,
            delete_source_branch: None,
            base_sha: json::text(&v["base"]["sha"]),
            subscribed: if card { self.kept_subscription(project, number) } else { self.subscription(project, number, v["updated_at"].as_str().unwrap_or_default()).await },
            mr,
            body_html: json::text(&v["body_html"]),
            update: json::update_offer(&v, me),
            merged_sha,
        };
        self.names.learn_detail(&detail);
        // Not modified only when the PR, its reviews and its checks all were (a 304 each).
        let mut fresh = Self::fresh(detail, &r);
        fresh.not_modified &= reviews_same && checks_same;
        Ok(fresh)
    }

    /// The open PRs for `filter`, newest activity first; `with_checks`: the first PIPELINE_LOOKUPS
    /// with their checks (the list), else none (the badges).
    async fn list_open(&self, project: &ForgeProject, filter: MrFilter, with_checks: bool) -> Result<Fresh<Vec<ForgeMr>>, GbError> {
        let repo = Self::repo_url(&project.path)?;
        let r = self.http.get(&format!("{repo}/pulls?state=open&sort=updated&direction=desc&per_page={PR_PER_PAGE}")).await?;
        let mut list: Vec<Value> = r.json(&self.host)?;
        // The badges (no checks) read every page, so a PR past the first hundred still badges.
        if !with_checks {
            let mut next = r.next_page.clone();
            for _ in 1..OPEN_PAGES {
                let Some(p) = next.take() else { break };
                let more = self.http.get(&p).await?;
                list.extend(more.json::<Vec<Value>>(&self.host)?);
                next = more.next_page.clone();
            }
        }
        let me = match filter {
            MrFilter::All => None,
            _ => Some(self.me().await?.username),
        };
        let keep = |v: &Value| match (filter, me.as_deref()) {
            (MrFilter::Mine, Some(me)) => v["user"]["login"].as_str() == Some(me),
            (MrFilter::ReviewRequested, Some(me)) => v["requested_reviewers"].as_array().is_some_and(|a| a.iter().any(|u| u["login"].as_str() == Some(me))),
            _ => true,
        };
        let mut mrs: Vec<ForgeMr> = list.iter().filter(|v| keep(v)).filter_map(json::pr).collect();
        if with_checks {
            self.refresh_checks(project, &mrs).await;
            for m in &mut mrs {
                m.pipeline = m.head_sha.as_deref().and_then(|sha| self.checks.get(sha));
            }
        }
        self.names.learn_mrs(&mrs);
        Ok(Self::fresh(mrs, &r))
    }

    /// Every page of a list (`HttpClient::get_pages`, or `get_pages_as` with `accept`), and
    /// whether each page was a 304.
    async fn pages_fresh(&self, path: &str, max_pages: usize, accept: Option<&'static str>) -> Result<(Vec<Value>, bool), GbError> {
        let (mut out, mut same) = (Vec::new(), true);
        let mut next = Some(path.to_string());
        for _ in 0..max_pages {
            let Some(p) = next.take() else { break };
            let r = match accept {
                Some(a) => self.http.get_as(&p, a).await?,
                None => self.http.get(&p).await?,
            };
            same &= r.not_modified;
            out.extend(r.json::<Vec<Value>>(&self.host)?);
            next = r.next_page;
        }
        Ok((out, same))
    }

    /// The listed PRs' checks, kept by head (`PipelineCache`): asked only when a head is new,
    /// still running, without checks and due again (backing off), or settled and its PR changed.
    /// One GraphQL query answers every open PR's; without it
    /// (an error that isn't a limit), REST's two requests per head, for the first PIPELINE_LOOKUPS.
    /// Best effort: a failure keeps what's kept (only those pipelines wait), never the list.
    async fn refresh_checks(&self, project: &ForgeProject, mrs: &[ForgeMr]) {
        let now = unix_now();
        let heads: Vec<(&str, i64)> = mrs.iter().filter_map(|m| Some((m.head_sha.as_deref()?, m.updated_at))).collect();
        if heads.is_empty() || !self.checks.needs(heads.iter().copied(), now) {
            return;
        }
        match self.rollups(project).await {
            Ok(found) => {
                for (sha, stamp) in &heads {
                    self.checks.put(sha, found.get(&sha.to_ascii_lowercase()).cloned().flatten(), *stamp, now);
                }
            }
            Err(e) if matches!(e.kind, GbErrorKind::RateLimited | GbErrorKind::AuthFailed | GbErrorKind::Network) && !is_forbidden(&e) => {
                tracing::debug!("checks from {}: {}", self.host, e.message);
            }
            Err(e) => {
                tracing::debug!("checks from {} by GraphQL: {}; asking REST", self.host, e.message);
                for (sha, stamp) in heads.into_iter().filter(|h| self.checks.needs([*h], now)).take(PIPELINE_LOOKUPS) {
                    match self.checks_soft(project, sha).await {
                        Ok((p, _)) => self.checks.put(sha, p, stamp, now),
                        Err(e) if e.kind == GbErrorKind::RateLimited => break,
                        Err(e) => tracing::debug!("checks of {sha}: {}", e.message),
                    }
                }
            }
        }
    }

    /// Every open PR's checks in one GraphQL query: head commit → its pipeline (`None`: none).
    async fn rollups(&self, project: &ForgeProject) -> Result<HashMap<String, Option<ForgePipeline>>, GbError> {
        let (owner, name) = project.path.split_once('/').ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, format!("{} isn't an owner/repository path", project.path)))?;
        let r = self.http.send_json(Method::Post, "/graphql", &json!({ "query": ROLLUP_QUERY, "variables": { "owner": owner, "name": name } })).await?;
        let v: Value = r.json(&self.host)?;
        let Some(nodes) = v["data"]["repository"]["pullRequests"]["nodes"].as_array() else {
            let said = v["errors"][0]["message"].as_str().unwrap_or("no data");
            return Err(GbError::other(format!("{}: {said}", self.host)));
        };
        let mut out = HashMap::new();
        for pr in nodes {
            for c in pr["commits"]["nodes"].as_array().into_iter().flatten() {
                let Some(sha) = c["commit"]["oid"].as_str() else { continue };
                let web = format!("{}/commit/{sha}", project.web_url);
                out.insert(sha.to_ascii_lowercase(), json::rollup(&c["commit"]["statusCheckRollup"]["contexts"]["nodes"], &web));
            }
        }
        Ok(out)
    }

    /// `checks`, but a token that can't read them (a 403 without a rate limit, or a 404) just has
    /// no pipeline; rate limits, a rejected token (401) and network errors still fail.
    async fn checks_soft(&self, project: &ForgeProject, sha: &str) -> Result<(Option<ForgePipeline>, bool), GbError> {
        match self.checks(project, sha).await {
            Err(e) if e.kind == GbErrorKind::NotFound || crate::http::is_forbidden(&e) => Ok((None, false)),
            r => r,
        }
    }

    /// A commit's checks and statuses as one pipeline, and whether both answered 304.
    async fn checks(&self, project: &ForgeProject, sha: &str) -> Result<(Option<ForgePipeline>, bool), GbError> {
        let repo = Self::repo_url(&project.path)?;
        let runs = self.http.get(&format!("{repo}/commits/{sha}/check-runs?per_page=100")).await?;
        let statuses = self.http.get(&format!("{repo}/commits/{sha}/status")).await?;
        let same = runs.not_modified && statuses.not_modified;
        Ok((json::checks(&runs.json(&self.host)?, &statuses.json(&self.host)?, &format!("{}/commit/{sha}", project.web_url)), same))
    }
}

// --- pull requests (writes) ---
/// GitHub's refusals of a merge, said plainly: the head moved (409), or it can't merge now (405).
pub fn merge_refused(number: u64, e: GbError) -> GbError {
    if e.message.contains("Head branch was modified") {
        return GbError::new(GbErrorKind::InvalidInput, format!("#{number} changed since it was loaded: refresh and try again"));
    }
    if e.message.contains("HTTP 405") {
        return GbError::new(GbErrorKind::InvalidInput, format!("GitHub can't merge #{number} now: refresh to see why"));
    }
    e
}

/// GitHub's name for a merge method; `Err` for the ones it doesn't have.
fn method_word(m: MergeMethod) -> Result<&'static str, GbError> {
    match m {
        MergeMethod::Merge => Ok("merge"),
        MergeMethod::Squash => Ok("squash"),
        MergeMethod::Rebase => Ok("rebase"),
        MergeMethod::SemiLinear => Err(GbError::new(GbErrorKind::InvalidInput, "GitHub can't merge with semi-linear merges")),
        MergeMethod::FastForward => Err(GbError::new(GbErrorKind::InvalidInput, "GitHub can't merge with fast-forward merges")),
    }
}

// --- auto-merge ---
/// The merge PUT's body: the method and the expected head (the message is GitHub's own).
pub fn merge_body(opts: &MergeOptions) -> Result<serde_json::Map<String, Value>, GbError> {
    let mut body = serde_json::Map::new();
    body.insert("merge_method".into(), method_word(opts.method.unwrap_or(MergeMethod::Merge))?.into());
    if let Some(sha) = &opts.expected_sha {
        body.insert("sha".into(), sha.clone().into());
    }
    Ok(body)
}

/// GraphQL's `enablePullRequestAutoMerge` for the PR's node `id` (REST has none).
pub fn enable_auto_merge(id: &str, opts: &MergeOptions) -> Result<Value, GbError> {
    let method = method_word(opts.method.unwrap_or(MergeMethod::Merge))?.to_ascii_uppercase();
    let query = "mutation($id: ID!, $method: PullRequestMergeMethod!, $sha: GitObjectID) { enablePullRequestAutoMerge(input: {pullRequestId: $id, mergeMethod: $method, expectedHeadOid: $sha}) { pullRequest { number } } }";
    Ok(json!({ "query": query, "variables": { "id": id, "method": method, "sha": opts.expected_sha } }))
}

/// GitHub's GraphQL refusal of an auto-merge, said plainly.
pub fn auto_merge_error(number: u64, message: &str) -> GbError {
    let plain = if message.contains("Auto merge is not allowed") || message.contains("not allowed for this repository") {
        "Auto-merge isn't enabled for this repository".to_string()
    } else if message.contains("Head branch was modified") {
        format!("#{number} changed since it was loaded: refresh and try again")
    } else if message.contains("clean status") {
        format!("#{number} can merge now: use Merge")
    } else {
        format!("GitHub: {message}")
    };
    GbError::new(GbErrorKind::InvalidInput, plain)
}
// --- end auto-merge ---

// --- branch update ---
/// Updates the head with its base (`updateMethod`: `MERGE` or `REBASE`), while it's `sha`.
pub const UPDATE_BRANCH_MUTATION: &str = "mutation($id: ID!, $sha: GitObjectID, $method: PullRequestBranchUpdateMethod) { updatePullRequestBranch(input: {pullRequestId: $id, expectedHeadOid: $sha, updateMethod: $method}) { pullRequest { number } } }";

/// GitHub's REST refusals of an update, said plainly: the head moved (422), or the user can't
/// push to it (403: about the branch, not the token, so the account stays fine).
pub fn update_refused(number: u64, e: GbError) -> GbError {
    if e.message.contains("expected head sha") {
        return GbError::new(GbErrorKind::InvalidInput, format!("#{number} changed since it was loaded: refresh and try again"));
    }
    if crate::http::is_forbidden(&e) {
        let said = e.message.split_once(crate::http::REFUSED).map_or("", |(_, s)| s);
        return GbError::new(GbErrorKind::InvalidInput, format!("GitHub can't update #{number}'s branch: {}", if said.is_empty() { "you can't push to it" } else { said }));
    }
    e
}

/// GitHub's GraphQL refusal of an update, said plainly.
pub fn update_error(number: u64, message: &str) -> GbError {
    let lower = message.to_ascii_lowercase();
    if lower.contains("head branch was modified") || lower.contains("expected head") {
        return GbError::new(GbErrorKind::InvalidInput, format!("#{number} changed since it was loaded: refresh and try again"));
    }
    GbError::new(GbErrorKind::InvalidInput, format!("GitHub couldn't update #{number}'s branch: {message}"))
}
// --- end branch update ---

impl GitHubProvider {
    // --- auto-merge ---
    /// A GraphQL mutation; its first error, said plainly by `refused`.
    async fn mutate(&self, body: &Value, refused: impl Fn(&str) -> GbError) -> Result<(), GbError> {
        let r = self.http.send_json(Method::Post, "/graphql", body).await?;
        match r.json::<Value>(&self.host)?["errors"][0]["message"].as_str() {
            Some(message) => Err(refused(message)),
            None => Ok(()),
        }
    }
    // --- end auto-merge ---

    // --- notifications ---
    /// The token's user's subscription to PR `number` (GraphQL's `viewerSubscription`), asked
    /// again only once the PR's `stamp` (its `updated_at`) moved. Best effort: `None` if GitHub
    /// didn't say.
    async fn subscription(&self, project: &ForgeProject, number: u64, stamp: &str) -> Option<bool> {
        let key = (project.path.clone(), number);
        if let Some((s, v)) = self.subscriptions.lock().expect("subscriptions poisoned").get(&key)
            && s == stamp
        {
            return *v;
        }
        let (owner, name) = project.path.split_once('/')?;
        let body = json!({ "query": SUBSCRIPTION_QUERY, "variables": { "owner": owner, "name": name, "number": number } });
        let v: Value = self.http.send_json(Method::Post, "/graphql", &body).await.ok()?.json(&self.host).ok()?;
        let on = json::subscribed(&v["data"]["repository"]["pullRequest"]["viewerSubscription"]);
        self.subscriptions.lock().expect("subscriptions poisoned").insert(key, (stamp.to_string(), on));
        on
    }

    /// The subscription as last asked, however old: a hover card asks no GraphQL.
    fn kept_subscription(&self, project: &ForgeProject, number: u64) -> Option<bool> {
        self.subscriptions.lock().expect("subscriptions poisoned").get(&(project.path.clone(), number)).and_then(|(_, v)| *v)
    }

    /// The `full` PR, as the detail reads it: one copy, one ETag (a review session's refresh in
    /// the same poll answers from it).
    async fn pull_json(&self, project: &ForgeProject, number: u64) -> Result<Value, GbError> {
        self.http.get_as(&format!("{}/pulls/{number}", Self::repo_url(&project.path)?), GITHUB_FULL).await?.json(&self.host)
    }

    /// The PR as it is now (after a write).
    async fn pull(&self, project: &ForgeProject, number: u64) -> Result<ForgeMr, GbError> {
        json::pr(&self.pull_json(project, number).await?).ok_or_else(|| unreadable(&self.host, "pull request"))
    }
}

// --- review comments ---
impl GitHubProvider {
    /// The user's pending review on PR `number`: its id and node id.
    async fn pending_review(&self, project: &ForgeProject, number: u64) -> Result<Option<(u64, String)>, GbError> {
        let repo = Self::repo_url(&project.path)?;
        let me = self.me().await?;
        let reviews = self.http.get_pages_as(&format!("{repo}/pulls/{number}/reviews?per_page=100"), COMMENT_PAGES, GITHUB_FULL).await?;
        Ok(json::pending_review(&reviews, me.id))
    }

    /// A new pending review on PR `number`, on `head`: its node id.
    async fn start_review(&self, project: &ForgeProject, number: u64, head: &str) -> Result<String, GbError> {
        let pr = self.pull_json(project, number).await?;
        let id = json::text(&pr["node_id"]).ok_or_else(|| unreadable(&self.host, "pull request"))?;
        let v = self.graphql_data(&json!({ "query": ADD_REVIEW_MUTATION, "variables": { "pr": id, "commit": head } }), "addPullRequestReview").await?;
        json::text(&v["pullRequestReview"]["id"]).ok_or_else(|| unreadable(&self.host, "review"))
    }

    /// A GraphQL request's `data.<field>`; its first error, in GitHub's words, as a refusal.
    async fn graphql_data(&self, body: &Value, field: &str) -> Result<Value, GbError> {
        let v: Value = self.http.send_json(Method::Post, "/graphql", body).await?.json(&self.host)?;
        if let Some(m) = v["errors"][0]["message"].as_str() {
            return Err(GbError::new(GbErrorKind::InvalidInput, format!("GitHub: {m}")));
        }
        Ok(v["data"][field].clone())
    }
}
// --- end review comments ---

// --- the create's follow-up calls ---
pub const PEOPLE_PAGES: usize = 3;
pub const PEOPLE_SHOWN: usize = 20;
pub const LABEL_PAGES: usize = 3;

impl GitHubProvider {
    /// The requested parts in order: reviewers, assignees, labels. A failed one is
    /// recorded and doesn't stop the next; an empty one is skipped.
    async fn follow_up(&self, project: &ForgeProject, number: u64, req: &CreateMr, parts: &[CreatePart]) -> Vec<PartFailure> {
        let mut failed = Vec::new();
        for part in [CreatePart::Reviewers, CreatePart::Assignees, CreatePart::Labels] {
            if !parts.contains(&part) {
                continue;
            }
            if let Err(e) = self.add_part(project, number, req, part).await {
                failed.push(PartFailure { part, message: part_message(&self.host, &e) });
            }
        }
        failed
    }

    async fn add_part(&self, project: &ForgeProject, number: u64, req: &CreateMr, part: CreatePart) -> Result<(), GbError> {
        let repo = Self::repo_url(&project.path)?;
        let (path, body) = match part {
            CreatePart::Reviewers if !req.reviewers.is_empty() => (format!("{repo}/pulls/{number}/requested_reviewers"), json!({ "reviewers": self.logins(&req.reviewers).await? })),
            CreatePart::Assignees if !req.assignees.is_empty() => (format!("{repo}/issues/{number}/assignees"), json!({ "assignees": self.logins(&req.assignees).await? })),
            CreatePart::Labels if !req.labels.is_empty() => (format!("{repo}/issues/{number}/labels"), json!({ "labels": req.labels })),
            _ => return Ok(()),
        };
        let r = self.http.send_json(Method::Post, &path, &body).await?;
        if part == CreatePart::Assignees {
            let wanted: Vec<String> = body["assignees"].as_array().into_iter().flatten().filter_map(|l| l.as_str().map(str::to_string)).collect();
            let missing = json::not_assigned(&r.json(&self.host)?, &wanted);
            if !missing.is_empty() {
                return Err(GbError::new(GbErrorKind::InvalidInput, format!("couldn't assign: {}", missing.join(", "))));
            }
        }
        Ok(())
    }

    /// Withdraws review requests, then asks the added people. GitHub can't take back a review
    /// already submitted (removing someone only withdraws a pending request; their review stays
    /// on the PR), so removing a reviewer who reviewed is refused, saying so, before any write.
    async fn change_reviewers(&self, project: &ForgeProject, number: u64, change: &PeopleEdit) -> Result<(), GbError> {
        let path = format!("{}/pulls/{number}/requested_reviewers", Self::repo_url(&project.path)?);
        if !change.remove.is_empty() {
            // The PR as it is now, not as a GET moments ago saw it.
            self.http.expire_fresh();
            let logins = match json::requested_logins(&self.pull_json(project, number).await?, &change.remove) {
                Ok(logins) => logins,
                Err(reviewed) => {
                    let who = self.logins(&reviewed).await?.join(", ");
                    return Err(GbError::new(GbErrorKind::InvalidInput, format!("{who} already reviewed: GitHub keeps a submitted review, so they stay a reviewer")));
                }
            };
            self.http.send_json(Method::Delete, &path, &json!({ "reviewers": logins })).await?;
        }
        if !change.add.is_empty() {
            self.http.send_json(Method::Post, &path, &json!({ "reviewers": self.logins(&change.add).await? })).await?;
        }
        Ok(())
    }

    async fn change_assignees(&self, project: &ForgeProject, number: u64, change: &PeopleEdit) -> Result<(), GbError> {
        let path = format!("{}/issues/{number}/assignees", Self::repo_url(&project.path)?);
        if !change.remove.is_empty() {
            self.http.send_json(Method::Delete, &path, &json!({ "assignees": self.logins(&change.remove).await? })).await?;
        }
        if !change.add.is_empty() {
            let logins = self.logins(&change.add).await?;
            let r = self.http.send_json(Method::Post, &path, &json!({ "assignees": logins })).await?;
            let missing = json::not_assigned(&r.json(&self.host)?, &logins);
            if !missing.is_empty() {
                return Err(GbError::new(GbErrorKind::InvalidInput, format!("GitHub didn't assign {}: they can't be assigned in {}", missing.join(", "), project.path)));
            }
        }
        Ok(())
    }

    /// GitHub's reviewers and assignees are logins; `CreateMr` carries ids.
    /// `GET /user/{id}` is ETag-cached: a repeat is a 304.
    async fn logins(&self, ids: &[u64]) -> Result<Vec<String>, GbError> {
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let r = self.http.get(&format!("/user/{id}")).await.map_err(|e| match e.kind {
                GbErrorKind::NotFound => GbError::new(GbErrorKind::InvalidInput, format!("{} has no user {id}", self.host)),
                _ => e,
            })?;
            out.push(json::user(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "user"))?.username);
        }
        Ok(out)
    }
}

/// A template entry GitHub won't show us is skipped; network, rate-limit and 401 errors still fail.
fn skippable(e: &GbError) -> bool {
    e.kind == GbErrorKind::NotFound || crate::http::is_forbidden(e)
}

/// The reason alone, for the toast: "github.com: Validation Failed: …" → "Validation Failed: …".
fn part_message(host: &str, e: &GbError) -> String {
    e.message.strip_prefix(&format!("{host}: ")).unwrap_or(&e.message).to_string()
}

/// A repository path for `/contents/…`: each segment encoded, the `/` kept.
fn enc_path(path: &str) -> String {
    path.split('/').map(encode_component).collect::<Vec<_>>().join("/")
}

#[cfg(test)]
mod tests;

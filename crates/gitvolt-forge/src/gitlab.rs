//! GitLab REST v4: identity, projects, settings, forks, avatars. The
//! merge request methods are in this impl, in their marked blocks.

use crate::avatar_cache::{image_at, payload_of, DiskAvatarCache, Lookup};
use crate::capped::Capped;
use crate::endpoints::HostEndpoints;
use crate::http::{encode_component, under, ClientConfig, HttpClient, HttpResponse, Method};
use crate::known_names::{normalize, KnownNames, NameMatch};
use crate::time::{parse_rfc3339, unix_now};
use gitvolt_core::avatar::AvatarPayload;
use gitvolt_core::error::{ErrorDetail, GbError, GbErrorKind};
use gitvolt_core::forge::*;
use gitvolt_core::redact::Secret;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

pub const FORKS_PER_PAGE: u32 = 100;
pub const FORK_PAGES: usize = 3;

pub const USERS_PER_PAGE: u32 = 20;
pub const LABELS_PER_PAGE: u32 = 50;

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
        let gql = HttpClient::new(ClientConfig { host: host.into(), api_base: gql_url.clone(), token: Some(token.clone()), headers: Vec::new(), timeout: crate::http::REQUEST_TIMEOUT });
        let http = HttpClient::new(ClientConfig { host: host.into(), api_base: api.into(), token: Some(token), headers: Vec::new(), timeout: crate::http::REQUEST_TIMEOUT });
        Self { host: host.into(), web: endpoints.web.trim_end_matches('/').into(), http, gql, gql_url, avatars, me: Mutex::new(None), paths: Mutex::default(), label_colors: Mutex::default(), awards: Mutex::default(), pipelines: Default::default(), unconditional: Mutex::default(), unchanged: Mutex::default(), marks: Mutex::default(), learned: Mutex::default(), names: KnownNames::default(), names_asked: Mutex::default(), name_turn: tokio::sync::Mutex::new(()) } // Me, paths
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

/// GitLab's JSON → the normalized types (pure).
pub mod json {
    use crate::time::parse_rfc3339;
    use gitvolt_core::forge::*;
    use serde_json::Value;

    fn text(v: &Value) -> Option<String> {
        v.as_str().filter(|s| !s.is_empty()).map(str::to_string)
    }

    pub fn user(v: &Value) -> Option<ForgeUser> {
        let username = v["username"].as_str()?.to_string();
        let mut emails: Vec<String> = Vec::new();
        for k in ["email", "public_email", "commit_email"] {
            if let Some(e) = text(&v[k]).filter(|e| !emails.contains(e)) {
                emails.push(e);
            }
        }
        Some(ForgeUser {
            emails,
            id: v["id"].as_u64()?,
            name: text(&v["name"]).unwrap_or_else(|| username.clone()),
            avatar_url: text(&v["avatar_url"]),
            web_url: v["web_url"].as_str().unwrap_or_default().to_string(),
            email: text(&v["public_email"]).or_else(|| text(&v["email"])),
            username,
        })
    }

    pub fn project(host: &str, v: &Value) -> Option<ForgeProject> {
        let path = v["path_with_namespace"].as_str()?.to_string();
        Some(ForgeProject {
            kind: ForgeKind::GitLab,
            id: v["id"].as_u64()?,
            host: host.to_string(),
            name: v["name"].as_str().unwrap_or_default().to_string(),
            owner: text(&v["namespace"]["full_path"]).unwrap_or_else(|| path.rsplit_once('/').map(|(o, _)| o.to_string()).unwrap_or_default()),
            web_url: v["web_url"].as_str().unwrap_or_default().to_string(),
            default_branch: text(&v["default_branch"]),
            clone_https: v["http_url_to_repo"].as_str().unwrap_or_default().to_string(),
            clone_ssh: v["ssh_url_to_repo"].as_str().unwrap_or_default().to_string(),
            fork_of: text(&v["forked_from_project"]["path_with_namespace"]),
            updated_at: v["last_activity_at"].as_str().and_then(parse_rfc3339),
            archived: v["archived"].as_bool().unwrap_or(false),
            owner_avatar_url: text(&v["namespace"]["avatar_url"]),
            path,
        })
    }

    pub fn settings(v: &Value) -> ForgeProjectSettings {
        let method = match v["merge_method"].as_str() {
            Some("rebase_merge") => MergeMethod::SemiLinear,
            Some("ff") => MergeMethod::FastForward,
            _ => MergeMethod::Merge,
        };
        let squash = match v["squash_option"].as_str() {
            Some("never") => SquashOption::Never,
            Some("always") => SquashOption::Always,
            Some("default_on") => SquashOption::DefaultOn,
            _ => SquashOption::DefaultOff,
        };
        ForgeProjectSettings { merge_methods: vec![method], squash, delete_source_branch: v["remove_source_branch_after_merge"].as_bool().unwrap_or(false) }
    }

    /// What `/personal_access_tokens/self` says about writing: the `api` scope.
    pub fn token_write(v: &Value) -> WriteAccess {
        let has_api = v["scopes"].as_array().is_some_and(|a| a.iter().any(|s| s.as_str() == Some("api")));
        if has_api { WriteAccess::Yes } else { WriteAccess::No { missing: "api".into() } }
    }
    // --- merge requests ---
    use std::collections::HashMap;

    /// The prefixes GitLab reads as "draft" (and the older "WIP"), any case.
    const DRAFT_PREFIXES: [&str; 6] = ["draft:", "[draft]", "(draft)", "draft -", "wip:", "[wip]"];

    /// The title without its draft prefix: the state says Draft.
    pub fn strip_draft(title: &str) -> &str {
        let t = title.trim_start();
        let lower = t.to_ascii_lowercase();
        for p in DRAFT_PREFIXES {
            if lower.starts_with(p) {
                return t[p.len()..].trim_start();
            }
        }
        t
    }

    pub fn mr_state(state: &str, draft: bool) -> Option<MrState> {
        Some(match state {
            "opened" if draft => MrState::Draft,
            "opened" => MrState::Open,
            "merged" => MrState::Merged,
            "locked" => MrState::Merging,
            "closed" => MrState::Closed,
            _ => return None,
        })
    }

    pub fn pipeline_status(s: &str) -> Option<PipelineStatus> {
        Some(match s {
            "created" | "waiting_for_resource" | "preparing" | "pending" | "scheduled" | "waiting_for_callback" => PipelineStatus::Pending,
            "running" => PipelineStatus::Running,
            "success" => PipelineStatus::Success,
            "failed" => PipelineStatus::Failed,
            "canceled" | "canceling" => PipelineStatus::Canceled,
            "skipped" => PipelineStatus::Skipped,
            "manual" => PipelineStatus::Manual,
            _ => return None,
        })
    }

    pub fn pipeline(v: &Value) -> Option<ForgePipeline> {
        Some(ForgePipeline { status: pipeline_status(v["status"].as_str()?)?, web_url: text(&v["web_url"]) })
    }

    /// `/pipelines` (newest first) → each commit's newest pipeline.
    pub fn pipelines_by_sha(v: &Value) -> HashMap<String, ForgePipeline> {
        let mut out = HashMap::new();
        for p in v.as_array().into_iter().flatten() {
            if let (Some(sha), Some(pl)) = (p["sha"].as_str(), pipeline(p)) {
                out.entry(sha.to_string()).or_insert(pl);
            }
        }
        out
    }

    pub fn users(v: &Value) -> Vec<ForgeUser> {
        v.as_array().into_iter().flatten().filter_map(user).collect()
    }

    fn ids(v: &Value) -> Vec<u64> {
        v.as_array().into_iter().flatten().filter_map(|u| u["id"].as_u64()).collect()
    }

    /// An edit's people as the PUT's `reviewer_ids` / `assignee_ids`: GitLab takes the whole
    /// lists, so each change is applied to the MR's `current` ones. An unchanged one isn't sent.
    pub fn people_body(current: &Value, edit: &MrEdit) -> serde_json::Map<String, Value> {
        let mut body = serde_json::Map::new();
        for (key, field, change) in [("reviewer_ids", "reviewers", &edit.reviewers), ("assignee_ids", "assignees", &edit.assignees)] {
            if let Some(c) = change.as_ref().filter(|c| !c.is_empty()) {
                body.insert(key.into(), c.apply(&ids(&current[field])).into());
            }
        }
        body
    }

    /// Of `wanted`, the ids the MR's `field` (`reviewers`, `assignees`) doesn't have after the
    /// PUT: GitLab drops, silently, whoever it can't add.
    pub fn not_added(answer: &Value, field: &str, wanted: &[u64]) -> Vec<u64> {
        let have = ids(&answer[field]);
        wanted.iter().filter(|id| !have.contains(id)).copied().collect()
    }

    /// One MR from a list or a GET. `target`: the project's path; `source`: its source project's.
    pub fn mr(v: &Value, target: &str, source: &str) -> Option<ForgeMr> {
        let draft = v["draft"].as_bool().or(v["work_in_progress"].as_bool()).unwrap_or(false);
        let raw = v["title"].as_str()?;
        Some(ForgeMr {
            number: v["iid"].as_u64()?,
            title: if draft { strip_draft(raw) } else { raw }.to_string(),
            state: mr_state(v["state"].as_str()?, draft)?,
            author: user(&v["author"])?,
            source_project: source.to_string(),
            source_branch: v["source_branch"].as_str()?.to_string(),
            target_project: target.to_string(),
            target_branch: v["target_branch"].as_str()?.to_string(),
            head_sha: text(&v["sha"]),
            web_url: v["web_url"].as_str().unwrap_or_default().to_string(),
            pipeline: pipeline(&v["head_pipeline"]),
            review: ReviewSummary { decision: ReviewDecision::None, approvals: 0, approvals_required: None, reviews: Vec::new() },
            conflicts: v["has_conflicts"].as_bool(),
            labels: labels_of(&v["labels"]).0,
            label_colors: labels_of(&v["labels"]).1,
            updated_at: v["updated_at"].as_str().and_then(parse_rfc3339).unwrap_or(0),
            stacked: v["description"].as_str().is_some_and(gitvolt_core::forge::stack::carries_stack_table),
            auto_merge: auto_merge(v),
        })
    }

    /// Set to merge when the pipeline succeeds: `merge_when_pipeline_succeeds` (or
    /// `auto_merge_enabled`), by `merge_user`. Only while open: a merged MR keeps the flag.
    pub fn auto_merge(v: &Value) -> Option<AutoMerge> {
        let set = v["merge_when_pipeline_succeeds"].as_bool() == Some(true) || v["auto_merge_enabled"].as_bool() == Some(true);
        (set && v["state"].as_str() == Some("opened")).then(|| AutoMerge { enabled_by: user(&v["merge_user"]), method: None })
    }

    /// Every `detailed_merge_status` GitLab documents, each with its own reason in `merge_status`.
    /// Anything else (a status newer than this list) shows as GitLab words it.
    pub const DETAILED_MERGE_STATUSES: &[&str] = &[
        "mergeable", "checking", "unchecked", "preparing", "approvals_syncing", "ci_must_pass", "ci_still_running",
        "discussions_not_resolved", "draft_status", "not_approved", "requested_changes", "conflict", "need_rebase",
        "blocked_status", "merge_request_blocked", "not_open", "broken_status", "external_status_checks",
        "status_checks_must_pass", "jira_association_missing", "merge_time", "security_policy_violations",
        "policies_denied", "locked_paths", "locked_lfs_files", "title_regex", "commits_status",
    ];

    /// Why GitLab won't merge it (`detailed_merge_status`, GitLab ≥ 15.6; `merge_status` before).
    pub fn merge_status(v: &Value) -> MergeStatus {
        let blocked = |r: &str| MergeStatus::Blocked { reason: r.to_string() };
        match v["state"].as_str() {
            Some("merged") => return blocked("It's merged already"),
            Some("locked") => return blocked("It's being merged"),
            Some("closed") => return blocked("It's closed"),
            _ => {}
        }
        match v["detailed_merge_status"].as_str() {
            Some("mergeable") => MergeStatus::Mergeable,
            Some("checking" | "unchecked" | "preparing" | "approvals_syncing") => MergeStatus::Checking,
            Some("ci_must_pass") => blocked("The pipeline must succeed first"),
            Some("ci_still_running") => blocked("The pipeline is still running"),
            Some("discussions_not_resolved") => blocked("Resolve all threads first"),
            Some("draft_status") => blocked("Mark it ready first: it's a draft"),
            Some("not_approved") => blocked("It needs approval first"),
            Some("requested_changes") => blocked("A reviewer requested changes"),
            Some("conflict") => blocked("It has conflicts: rebase or merge the target branch first"),
            Some("need_rebase") => blocked("Rebase the source branch first"),
            Some("blocked_status" | "merge_request_blocked") => blocked("Another merge request blocks it"),
            Some("not_open") => blocked("It isn't open"),
            Some("broken_status") => blocked("The source branch can't be merged as it is"),
            Some("external_status_checks" | "status_checks_must_pass") => blocked("External status checks must pass first"),
            Some("jira_association_missing") => blocked("Its title or description needs a Jira issue key"),
            Some("merge_time") => blocked("It can't merge before its scheduled time"),
            Some("security_policy_violations" | "policies_denied") => blocked("Security policies block it"),
            Some("locked_paths" | "locked_lfs_files") => blocked("Locked files block it"),
            Some("title_regex") => blocked("Its title doesn't match the project's rule"),
            Some("commits_status") => blocked("Its commits don't meet the project's rules"),
            Some(other) => blocked(&format!("GitLab says: {}", other.replace('_', " "))),
            None => match v["merge_status"].as_str() {
                Some("can_be_merged") => MergeStatus::Mergeable,
                Some("cannot_be_merged" | "cannot_be_merged_recheck") => blocked("It has conflicts: rebase or merge the target branch first"),
                _ => MergeStatus::Checking,
            },
        }
    }

    /// The approvals (`/approvals`, any tier) and the review decision.
    pub fn review(v: &Value, approvals: Option<&Value>) -> ReviewSummary {
        let reviews: Vec<ForgeReview> = approvals
            .map(|a| a["approved_by"].as_array().into_iter().flatten().filter_map(|x| user(&x["user"])).map(|u| ForgeReview { user: u, state: ReviewState::Approved, submitted_at: None, requested: false }).collect())
            .unwrap_or_default();
        let required = approvals.and_then(|a| a["approvals_required"].as_u64()).filter(|n| *n > 0).map(|n| n as u32);
        let count = reviews.len() as u32;
        let decision = if v["detailed_merge_status"].as_str() == Some("requested_changes") {
            ReviewDecision::ChangesRequested
        } else if required.map_or(count > 0, |r| count >= r) {
            ReviewDecision::Approved
        } else if required.is_some() || v["reviewers"].as_array().is_some_and(|r| !r.is_empty()) {
            ReviewDecision::ReviewRequired
        } else {
            ReviewDecision::None
        };
        ReviewSummary { decision, approvals: count, approvals_required: required, reviews }
    }

    pub fn detail(v: &Value, target: &str, source: &str, approvals: Option<&Value>) -> Option<ForgeMrDetail> {
        let mut m = mr(v, target, source)?;
        m.review = review(v, approvals);
        Some(ForgeMrDetail {
            mr: m,
            description: v["description"].as_str().unwrap_or_default().to_string(),
            reviewers: users(&v["reviewers"]),
            assignees: users(&v["assignees"]),
            merge_status: merge_status(v),
            squash: v["squash"].as_bool(),
            delete_source_branch: v["force_remove_source_branch"].as_bool(),
            base_sha: text(&v["diff_refs"]["base_sha"]),
            subscribed: v["subscribed"].as_bool(),
            body_html: None,
            update: None,
            merged_sha: if v["state"].as_str() == Some("merged") { text(&v["merge_commit_sha"]).or_else(|| text(&v["squash_commit_sha"])) } else { None },
        })
    }

    // --- branch update ---
    /// Rebase, offered while it's open, with whether GitLab says the source branch is behind the
    /// target (`diverged_commits_count`, asked with `include_diverged_commits_count`; or
    /// `need_rebase`) and whether it rebases it now (`rebase_in_progress`): the view also tells
    /// from the commits. A fork's branch only when the token's user (`me`) may push to it: its
    /// author, or anyone when it allows collaboration. The MR's own project, or `me` unknown:
    /// offered, and GitLab's 403 says why not.
    pub fn update_offer(v: &Value, me: Option<u64>) -> Option<BranchUpdateOffer> {
        if v["state"].as_str() != Some("opened") {
            return None;
        }
        let behind = v["diverged_commits_count"].as_u64().filter(|n| *n > 0).map(|n| n as u32);
        let in_progress = v["rebase_in_progress"].as_bool() == Some(true);
        let forge_behind = behind.is_some() || v["detailed_merge_status"].as_str() == Some("need_rebase");
        let fork = v["source_project_id"].as_u64() != v["target_project_id"].as_u64();
        let may_push = !fork || v["allow_collaboration"].as_bool() == Some(true) || me.is_none_or(|me| v["author"]["id"].as_u64() == Some(me));
        may_push.then(|| BranchUpdateOffer { behind, forge_behind, kinds: vec![BranchUpdate::Rebase, BranchUpdate::RebaseSkipCi], in_progress })
    }
    // --- end branch update ---

    /// The project's people limits from GraphQL's `allowsMultipleReviewers` /
    /// `allowsMultipleAssignees` (on any of its MRs): false is one. No MR, or a server without
    /// the fields (an error), says nothing: no limit.
    pub fn people_limits(answer: &Value) -> PeopleLimits {
        let m = &answer["data"]["project"]["mergeRequests"]["nodes"][0];
        let one = |k: &str| (m[k].as_bool() == Some(false)).then_some(1);
        PeopleLimits { max_reviewers: one("allowsMultipleReviewers"), max_assignees: one("allowsMultipleAssignees") }
    }

    /// GitLab Free keeps only the first id of a list (`sent`): with more than one sent and one
    /// kept, the one kept (`field`'s user).
    pub fn kept_only(answer: &Value, field: &str, sent: usize) -> Option<ForgeUser> {
        let list = answer[field].as_array()?;
        if sent > 1 && list.len() == 1 { user(&list[0]) } else { None }
    }

    /// A GraphQL mutation `name` went in: no top-level errors, and none of its own.
    pub fn mutation_ok(answer: &Value, name: &str) -> bool {
        answer["errors"].as_array().is_none_or(|e| e.is_empty()) && answer["data"][name].is_object() && answer["data"][name]["errors"].as_array().is_none_or(|e| e.is_empty())
    }

    fn position(v: &Value) -> Option<DiffPosition> {
        let path = text(&v["new_path"]).or_else(|| text(&v["old_path"]))?;
        let old_path = text(&v["old_path"]).filter(|p| *p != path);
        let num = |v: &Value| v.as_u64().map(|n| n as u32);
        let (line, old_line) = (num(&v["new_line"]), num(&v["old_line"]));
        // A multi-line note's `line_range` (it ends at `new_line` / `old_line`); one that starts
        // where it ends is a single line.
        let start = &v["line_range"]["start"];
        let (start_line, start_old_line) = Some((num(&start["new_line"]), num(&start["old_line"]))).filter(|s| *s != (line, old_line)).unwrap_or_default();
        Some(DiffPosition { path, old_path, line, old_line, snippet: None, start_line, start_old_line, head_sha: text(&v["head_sha"]), outdated: false })
    }

    pub fn note(v: &Value) -> Option<ForgeNote> {
        Some(ForgeNote {
            id: v["id"].as_u64().map(|n| n.to_string()).or_else(|| text(&v["id"]))?,
            author: user(&v["author"])?,
            body: v["body"].as_str().unwrap_or_default().to_string(),
            created_at: v["created_at"].as_str().and_then(parse_rfc3339).unwrap_or(0),
            system: v["system"].as_bool().unwrap_or(false),
            position: position(&v["position"]),
            body_html: None,
            reactions: Vec::new(),
            web_url: None,
        })
    }

    // --- comment actions ---
    /// The number at the end of a GraphQL global id (`gid://gitlab/Note/101`).
    pub fn gid_number(v: &Value) -> Option<u64> {
        v.as_str()?.rsplit('/').next()?.parse().ok()
    }

    /// A note's award emoji (REST `award_emoji`: `name` and `user`), grouped.
    pub fn awards(list: &[Value], me: Option<u64>) -> Vec<ForgeReaction> {
        fn who(a: &Value) -> &str {
            a["user"]["name"].as_str().filter(|n| !n.is_empty()).or(a["user"]["username"].as_str()).unwrap_or_default()
        }
        group_reactions(list.iter().filter_map(|a| Some((a["name"].as_str()?, a["user"]["id"].as_u64().or_else(|| gid_number(&a["user"]["id"]))?, who(a)))), me, false)
    }

    /// One page of `NOTE_AWARDS_QUERY`: each note's (by id) award emoji, and the next page's
    /// cursor. `None`: GitLab couldn't answer it (an older one without `Note.awardEmoji`).
    #[allow(clippy::type_complexity)]
    pub fn note_awards(answer: &Value, me: Option<u64>) -> Option<(Vec<(String, Vec<ForgeReaction>)>, Option<String>)> {
        if answer["errors"].as_array().is_some_and(|e| !e.is_empty()) {
            return None;
        }
        let notes = &answer["data"]["project"]["mergeRequest"]["notes"];
        let mut out = Vec::new();
        for n in notes["nodes"].as_array()? {
            let Some(id) = gid_number(&n["id"]) else { continue };
            let list = n["awardEmoji"]["nodes"].as_array().map(Vec::as_slice).unwrap_or_default();
            if !list.is_empty() {
                out.push((id.to_string(), awards(list, me)));
            }
        }
        let next = (notes["pageInfo"]["hasNextPage"].as_bool() == Some(true)).then(|| notes["pageInfo"]["endCursor"].as_str().map(str::to_string)).flatten();
        Some((out, next))
    }
    // --- end comment actions ---

    pub fn discussion(v: &Value) -> Option<ForgeDiscussion> {
        let raw = v["notes"].as_array()?;
        let first = raw.first()?;
        let notes: Vec<ForgeNote> = raw.iter().filter_map(note).collect();
        let resolved = first["resolved"].as_bool().unwrap_or(false);
        // Each of a resolved discussion's notes names who resolved it.
        let resolved_by = raw.iter().find_map(|n| n["resolved_by"]["name"].as_str().filter(|s| !s.is_empty()).or(n["resolved_by"]["username"].as_str())).filter(|_| resolved).map(str::to_string);
        (!notes.is_empty()).then(|| ForgeDiscussion {
            id: v["id"].as_str().unwrap_or_default().to_string(),
            notes,
            resolvable: first["resolvable"].as_bool().unwrap_or(false),
            resolved,
            resolved_by,
            resolved_at: raw.iter().find_map(|n| n["resolved_at"].as_str().and_then(parse_rfc3339)).filter(|_| resolved),
        })
    }

    /// Up to three lines of a unified diff ending at the commented one (`new_line` on the new
    /// side, else `old_line` on the old), each with its `+`, `-` or space.
    pub fn snippet(diff: &str, new_line: Option<u32>, old_line: Option<u32>) -> Option<String> {
        range_snippet(diff, (new_line, old_line), (None, None))
    }

    /// As `snippet`, for a multi-line note's (new, old) `end` and `start` lines: from the start
    /// (when it's in the end's hunk) or three lines back, whichever is earlier. GitHub's ranges too.
    pub fn range_snippet(diff: &str, end: (Option<u32>, Option<u32>), start: (Option<u32>, Option<u32>)) -> Option<String> {
        // Asked for by its new line, else (no new line asked for) by its old one.
        let is = |kind: Option<char>, old: u32, new: u32, (new_line, old_line): (Option<u32>, Option<u32>)| match kind {
            Some('+') => new_line == Some(new),
            Some('-') => new_line.is_none() && old_line == Some(old),
            _ => new_line == Some(new) || (new_line.is_none() && old_line == Some(old)),
        };
        let (mut old, mut new) = (0u32, 0u32);
        let mut hunk: Vec<&str> = Vec::new();
        let mut first: Option<usize> = None;
        for line in diff.lines() {
            if let Some(h) = line.strip_prefix("@@ ") {
                let start = |p: Option<&str>, sign: char| p.and_then(|s| s.strip_prefix(sign)).and_then(|s| s.split(',').next()).and_then(|s| s.parse::<u32>().ok());
                let mut parts = h.split_whitespace();
                old = start(parts.next(), '-').unwrap_or(0);
                new = start(parts.next(), '+').unwrap_or(0);
                hunk.clear();
                first = None;
                continue;
            }
            if line.starts_with('\\') {
                continue;
            }
            let kind = line.chars().next();
            hunk.push(line);
            let i = hunk.len() - 1;
            if first.is_none() && is(kind, old, new, start) {
                first = Some(i);
            }
            let hit = is(kind, old, new, end);
            match kind {
                Some('+') => new += 1,
                Some('-') => old += 1,
                _ => {
                    old += 1;
                    new += 1;
                }
            }
            if hit {
                let from = i.saturating_sub(2);
                return Some(hunk[first.map_or(from, |f| f.min(from))..].join("\n"));
            }
        }
        None
    }

    /// Each diff note's snippet, from the MR's diffs (`/diffs`: `new_path`, `old_path`, `diff`).
    pub fn fill_snippets(discussions: &mut [ForgeDiscussion], diffs: &[Value]) {
        for n in discussions.iter_mut().flat_map(|d| d.notes.iter_mut()) {
            let Some(pos) = n.position.as_mut() else { continue };
            if pos.snippet.is_some() {
                continue;
            }
            let diff = diffs.iter().find(|d| d["new_path"].as_str() == Some(pos.path.as_str()) || d["old_path"].as_str() == Some(pos.path.as_str())).and_then(|d| d["diff"].as_str());
            pos.snippet = diff.and_then(|d| range_snippet(d, (pos.line, pos.old_line), (pos.start_line, pos.start_old_line)));
        }
    }

    /// A branch's badge: its open (or draft) MR, else its most recently updated one.
    pub fn pick_for_branch(mrs: Vec<ForgeMr>) -> Option<ForgeMr> {
        match mrs.iter().position(|m| matches!(m.state, MrState::Open | MrState::Draft)) {
            Some(i) => mrs.into_iter().nth(i),
            None => mrs.into_iter().max_by_key(|m| m.updated_at),
        }
    }
    pub fn label(v: &Value) -> Option<ForgeLabel> {
        Some(ForgeLabel { name: v["name"].as_str()?.to_string(), color: text(&v["color"]), description: text(&v["description"]) })
    }

    /// GitLab's draft is the title prefix, which every version honours.
    pub fn draft_title(title: &str, draft: bool) -> String {
        let t = title.trim();
        let lower = t.to_lowercase();
        let marked = ["draft:", "[draft]", "(draft)"].iter().any(|p| lower.starts_with(p));
        if draft && !marked { format!("Draft: {t}") } else { t.to_string() }
    }

    /// The POST body. A fork's MR is created in the fork (`source_id`) and names the target.
    pub fn create_body(req: &CreateMr, source_id: u64, target_id: u64) -> Value {
        let mut b = serde_json::json!({
            "source_branch": req.source.branch, "target_branch": req.target_branch, "title": draft_title(&req.title, req.draft),
            "description": req.description, "assignee_ids": req.assignees, "reviewer_ids": req.reviewers, "labels": req.labels,
        });
        if source_id != target_id {
            b["target_project_id"] = serde_json::json!(target_id);
        }
        if let Some(s) = req.squash {
            b["squash"] = serde_json::json!(s);
        }
        if let Some(d) = req.delete_source_branch {
            b["remove_source_branch"] = serde_json::json!(d);
        }
        b
    }

    /// The MR GitLab answered a create with, under the paths it was made with (the answer has ids).
    pub fn created_mr(v: &Value, source_project: &str, target_project: &str) -> Option<ForgeMr> {
        let draft = v["draft"].as_bool().or(v["work_in_progress"].as_bool()).unwrap_or(false);
        let state = match v["state"].as_str()? {
            "merged" => MrState::Merged,
            "locked" => MrState::Merging,
            "closed" => MrState::Closed,
            _ if draft => MrState::Draft,
            _ => MrState::Open,
        };
        Some(ForgeMr {
            number: v["iid"].as_u64()?,
            title: v["title"].as_str()?.to_string(),
            state,
            author: user(&v["author"])?,
            source_project: source_project.to_string(),
            source_branch: v["source_branch"].as_str()?.to_string(),
            target_project: target_project.to_string(),
            target_branch: v["target_branch"].as_str()?.to_string(),
            head_sha: text(&v["sha"]),
            web_url: v["web_url"].as_str()?.to_string(),
            pipeline: None,
            review: ReviewSummary { decision: ReviewDecision::None, approvals: 0, approvals_required: None, reviews: Vec::new() },
            conflicts: v["has_conflicts"].as_bool(),
            labels: labels_of(&v["labels"]).0,
            label_colors: labels_of(&v["labels"]).1,
            updated_at: v["updated_at"].as_str().and_then(parse_rfc3339).unwrap_or(0),
            stacked: v["description"].as_str().is_some_and(gitvolt_core::forge::stack::carries_stack_table),
            auto_merge: None,
        })
    }
    // --- review comments ---
    use gitvolt_core::forge::review::{commentable_lines, line_code};

    /// A single MR's `diff_refs`; `None` until GitLab has worked the diff out.
    pub fn diff_refs(v: &Value) -> Option<DiffRefs> {
        let r = &v["diff_refs"];
        Some(DiffRefs { base_sha: text(&r["base_sha"])?, start_sha: text(&r["start_sha"])?, head_sha: text(&r["head_sha"])? })
    }

    /// The MR's `/diffs`, each file with its commentable lines. `too_large` / `collapsed`
    /// (GitLab 18.4+): no diff came, so no line takes a comment here.
    pub fn review_files(diffs: &[Value]) -> Vec<ReviewFile> {
        diffs
            .iter()
            .filter_map(|d| {
                let path = text(&d["new_path"]).or_else(|| text(&d["old_path"]))?;
                let too_large = d["too_large"].as_bool() == Some(true) || d["collapsed"].as_bool() == Some(true);
                let lines = if too_large { Vec::new() } else { commentable_lines(d["diff"].as_str().unwrap_or_default()) };
                Some(ReviewFile { old_path: text(&d["old_path"]).unwrap_or_else(|| path.clone()), lines, too_large, path })
            })
            .collect()
    }

    /// `old_line` / `new_line` for the sides a line is on (an added line has no old one).
    fn put_lines(o: &mut serde_json::Map<String, Value>, l: &ReviewLine) {
        let (old, new) = l.position_lines();
        if let Some(n) = old {
            o.insert("old_line".into(), n.into());
        }
        if let Some(n) = new {
            o.insert("new_line".into(), n.into());
        }
    }

    /// One end of a `line_range`: its line code, `type` ("new" for an added line, otherwise
    /// "old", as the discussions API asks) and its lines.
    fn range_end(path: &str, l: &ReviewLine) -> Value {
        let mut o = serde_json::Map::new();
        o.insert("line_code".into(), line_code(path, l).into());
        o.insert("type".into(), (if l.kind == LineKind::Added { "new" } else { "old" }).into());
        put_lines(&mut o, l);
        Value::Object(o)
    }

    /// A comment's `position` (draft notes and diff threads take the same): the three diff refs,
    /// both paths, the last line's sides, and for a range its `line_range`.
    pub fn position_json(c: &NewReviewComment) -> Value {
        let a = &c.anchor;
        let mut o = serde_json::Map::new();
        for (k, v) in [("position_type", "text"), ("base_sha", c.refs.base_sha.as_str()), ("start_sha", c.refs.start_sha.as_str()), ("head_sha", c.refs.head_sha.as_str()), ("old_path", a.old_path.as_str()), ("new_path", a.path.as_str())] {
            o.insert(k.into(), v.into());
        }
        put_lines(&mut o, &a.end);
        if let Some(s) = &a.start {
            o.insert("line_range".into(), serde_json::json!({ "start": range_end(&a.path, s), "end": range_end(&a.path, &a.end) }));
        }
        Value::Object(o)
    }

    /// A draft note (`/draft_notes`); one without a usable `position` is on no line.
    pub fn draft(v: &Value) -> Option<ReviewDraft> {
        Some(ReviewDraft { id: v["id"].as_u64()?.to_string(), body: v["note"].as_str().unwrap_or_default().to_string(), position: position(&v["position"]), reply_to: text(&v["discussion_id"]) })
    }
    // --- end review comments ---
}

// --- merge requests (reads) ---
pub const MR_PER_PAGE: u32 = 100;
/// The badges' open list reads at most this many pages.
pub const OPEN_PAGES: usize = 5;
pub const DISCUSSION_PAGES: usize = 5;
pub const DIFF_PAGES: usize = 3;

// --- review comments ---
/// A review's diff reads at most this many pages of 100 files; its drafts this many of 100.
pub const REVIEW_DIFF_PAGES: usize = 10;
pub const DRAFT_PAGES: usize = 5;

/// GitLab answers a comment it won't take with a 400 naming the note's fields. One about the
/// position (`position`, `line_code`, a line) is said as a refusal of the line; any other in
/// neutral words. Both in GitLab's words, made plain where they're a validation hash.
fn line_refused(e: GbError) -> GbError {
    if e.kind == GbErrorKind::Other && e.message.contains("HTTP 400") {
        let said = e.message.split_once(": ").map_or("", |(_, m)| m);
        let lower = said.to_lowercase();
        let about_line = ["position", "line_code", "line code", "line"].iter().any(|w| lower.contains(w));
        let said = plain_validation(said).unwrap_or_else(|| said.to_string());
        let sep = if said.is_empty() { "" } else { ": " };
        let what = if about_line { "GitLab won't take a comment on that line" } else { "GitLab refused the comment" };
        return GbError::new(GbErrorKind::InvalidInput, format!("{what}{sep}{said}"));
    }
    e
}

/// GitLab's validation errors as Ruby prints them (`Note {:line_code=>["can't be blank"],
/// :position=>["is incomplete"]}`, or Ruby 3.4's `{line_code: [...]}`) in plain words: "line
/// code can't be blank; position is incomplete". `None` when `said` isn't one.
fn plain_validation(said: &str) -> Option<String> {
    let inner = said.get(said.find('{')? + 1..said.rfind('}')?)?;
    let mut rest = inner.trim();
    let mut parts = Vec::new();
    while !rest.is_empty() {
        // A key: `:name=>`, `name:`, or `"name"=>` / `"name":`.
        let r = rest.trim_start_matches(':').trim_start_matches('"');
        let end = r.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))?;
        let (key, after) = r.split_at(end);
        let after = after.trim_start_matches('"').trim_start();
        let after = after.strip_prefix("=>").or_else(|| after.strip_prefix(':'))?.trim_start();
        // Its messages: `["a", "b"]`.
        let mut list = after.strip_prefix('[')?;
        let mut said = Vec::new();
        loop {
            list = list.trim_start().trim_start_matches(',').trim_start();
            if let Some(r) = list.strip_prefix(']') {
                list = r;
                break;
            }
            let body = list.strip_prefix('"')?;
            let close = body.find('"')?;
            said.push(&body[..close]);
            list = &body[close + 1..];
        }
        if key.is_empty() || said.is_empty() {
            return None;
        }
        parts.push(format!("{} {}", key.replace('_', " "), said.join(", ")));
        rest = list.trim_start().trim_start_matches(',').trim_start();
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}
// --- end review comments ---

impl GitLabProvider {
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

    /// A project's path by id (cached).
    async fn project_path(&self, project: &ForgeProject, id: u64) -> Result<String, GbError> {
        if id == project.id {
            return Ok(project.path.clone());
        }
        let cached = self.paths.lock().expect("paths poisoned").get(&id).cloned();
        if let Some(p) = cached {
            return Ok(p);
        }
        // A project the token can't see (a private fork: 404 or 403) is cached too, so each id is
        // asked once; a network error or a rate limit isn't, and fails the call as before.
        let looked_up = match self.http.get(&Self::project_url(&id.to_string())).await {
            Ok(r) => r.json::<Value>(&self.host).ok().and_then(|v| v["path_with_namespace"].as_str().map(str::to_string)),
            Err(e) if e.kind == GbErrorKind::NotFound || crate::http::is_forbidden(&e) => None,
            Err(e) => return Err(e),
        };
        let path = looked_up.unwrap_or_else(|| format!("project {id}"));
        self.paths.lock().expect("paths poisoned").insert(id, path.clone());
        Ok(path)
    }

    /// An MR's source project path; one the token can't see (a private fork) is named by id.
    async fn source_of(&self, project: &ForgeProject, v: &Value) -> String {
        match v["source_project_id"].as_u64() {
            Some(id) => self.project_path(project, id).await.unwrap_or_else(|_| format!("project {id}")),
            None => project.path.clone(),
        }
    }

    /// The project's recent pipelines by commit; `None` when they couldn't be read (a project
    /// without CI answers an empty list).
    async fn fetch_pipelines(&self, project: &ForgeProject) -> Option<HashMap<String, ForgePipeline>> {
        match self.http.get(&format!("/projects/{}/pipelines?per_page=100&order_by=updated_at&sort=desc", project.id)).await {
            Ok(r) => r.json::<Value>(&self.host).ok().map(|v| json::pipelines_by_sha(&v)),
            Err(e) => {
                tracing::debug!("pipelines from {}: {}", self.host, e.message);
                None
            }
        }
    }

    /// The listed MRs' heads' pipelines, kept by commit (`PipelineCache`): the project's recent
    /// pipelines are asked only when a head is new, still running, without one and due again
    /// (backing off), or finished and its MR changed. Best effort: a failure keeps what's kept.
    async fn refresh_pipelines(&self, project: &ForgeProject, list: &[Value]) {
        let now = unix_now();
        let heads: Vec<(&str, i64)> = list.iter().filter_map(|v| Some((v["sha"].as_str()?, v["updated_at"].as_str().and_then(parse_rfc3339).unwrap_or_default()))).collect();
        if heads.is_empty() || !self.pipelines.needs(heads.iter().copied(), now) {
            return;
        }
        if let Some(found) = self.fetch_pipelines(project).await {
            for (sha, stamp) in heads {
                self.pipelines.put(sha, found.get(sha).cloned(), stamp, now);
            }
        }
    }

    /// The open MRs for `filter`, newest activity first; `with_pipelines`: with their heads'
    /// pipelines (the list), else without (the badges).
    async fn list_open(&self, project: &ForgeProject, filter: MrFilter, with_pipelines: bool) -> Result<Fresh<Vec<ForgeMr>>, GbError> {
        let mut path = format!("/projects/{}/merge_requests?state=opened&order_by=updated_at&sort=desc&per_page={MR_PER_PAGE}&with_labels_details=true", project.id);
        match filter {
            MrFilter::All => {}
            MrFilter::Mine => path.push_str("&scope=created_by_me"),
            MrFilter::ReviewRequested => path.push_str(&format!("&reviewer_id={}", self.me().await?.id)),
        }
        // The badges (no pipelines) read every page, so an MR past the first hundred still badges.
        let (list, fresh) = self.open_list(project, &path, if with_pipelines { 1 } else { OPEN_PAGES }).await?;
        let mut pipelines = HashMap::new();
        if with_pipelines {
            self.refresh_pipelines(project, &list).await;
            for sha in list.iter().filter_map(|v| v["sha"].as_str()) {
                if let Some(p) = self.pipelines.get(sha) {
                    pipelines.insert(sha.to_string(), p);
                }
            }
        }
        let mrs = self.mrs_of(project, &list, &pipelines).await;
        Ok(fresh.map(|()| mrs))
    }

    /// The MRs at `path`, following up to `pages` pages. Conditional when GitLab sends ETags;
    /// when it doesn't, the kept body answers unless `changed_since` says an MR changed.
    async fn open_list(&self, project: &ForgeProject, path: &str, pages: usize) -> Result<(Vec<Value>, Fresh<()>), GbError> {
        let kept = self.unconditional.lock().expect("lists poisoned").get(path).cloned().filter(|(_, _, all)| *all || pages == 1);
        if let Some((mut body, mark, _)) = kept
            && !self.changed_since(project, mark).await?
        {
            body.truncate(pages.saturating_mul(MR_PER_PAGE as usize));
            return Ok((body, Fresh { value: (), not_modified: true, poll_interval_secs: None, fetched_at: unix_now() }));
        }
        let r = self.http.get(path).await?;
        let mut list: Vec<Value> = r.json(&self.host)?;
        let mut next = r.next_page.clone();
        for _ in 1..pages {
            let Some(p) = next.take() else { break };
            let more = self.http.get(&p).await?;
            list.extend(more.json::<Vec<Value>>(&self.host)?);
            next = more.next_page.clone();
        }
        let all = next.is_none();
        self.note_mark(project.id, &list);
        let mark = self.marks.lock().expect("marks poisoned").get(&project.id).copied();
        let mut lists = self.unconditional.lock().expect("lists poisoned");
        match mark.filter(|_| !r.etag) {
            Some(m) => {
                lists.insert(path.to_string(), (list.clone(), m, all));
                // Just read: as good as a probe that found nothing since (the poll's other list).
                self.unchanged.lock().expect("probes poisoned").insert((project.id, m), self.http.fresh_mark());
            }
            None => {
                lists.remove(path);
            }
        }
        Ok((list, Self::fresh((), &r)))
    }

    /// Keeps the newest `updated_at` among `list` as the project's mark.
    fn note_mark(&self, project: u64, list: &[Value]) {
        let newest = list.iter().filter_map(|v| v["updated_at"].as_str().and_then(parse_rfc3339)).max();
        if let Some(n) = newest {
            let mut marks = self.marks.lock().expect("marks poisoned");
            let m = marks.entry(project).or_insert(n);
            *m = (*m).max(n);
        }
    }

    /// Whether any of the project's MRs (any state, any filter) changed after `mark`: one MR at
    /// most, so the answer is small. A merged, closed, edited or new MR moves its `updated_at`.
    async fn changed_since(&self, project: &ForgeProject, mark: i64) -> Result<bool, GbError> {
        let seen = self.unchanged.lock().expect("probes poisoned").get(&(project.id, mark)).copied();
        if seen.is_some_and(|m| self.http.still_fresh(m)) {
            return Ok(false);
        }
        // `updated_after` includes its own second.
        let after = crate::time::format_rfc3339(mark + 1);
        let r = self.http.get(&format!("/projects/{}/merge_requests?state=all&order_by=updated_at&sort=desc&per_page=1&updated_after={}", project.id, encode_component(&after))).await?;
        let found: Vec<Value> = r.json(&self.host)?;
        self.note_mark(project.id, &found);
        let mut unchanged = self.unchanged.lock().expect("probes poisoned");
        unchanged.retain(|(p, _), m| *p != project.id || self.http.still_fresh(*m));
        if found.is_empty() {
            unchanged.insert((project.id, mark), self.http.fresh_mark());
        }
        Ok(!found.is_empty())
    }

    async fn mrs_of(&self, project: &ForgeProject, list: &[Value], pipelines: &HashMap<String, ForgePipeline>) -> Vec<ForgeMr> {
        let mut out = Vec::with_capacity(list.len());
        for v in list {
            let source = self.source_of(project, v).await;
            if let Some(mut m) = json::mr(v, &project.path, &source) {
                if m.pipeline.is_none() {
                    m.pipeline = m.head_sha.as_ref().and_then(|s| pipelines.get(s).cloned());
                }
                out.push(m);
            }
        }
        self.names.learn_mrs(&out);
        out
    }

    /// Colours for `mr`'s labels that came without one (a single MR's GET): from the project's
    /// labels (its groups' included), kept per project and asked again (an ETag-revalidated GET)
    /// only when the MR names a label that was neither there nor missing at the last ask, or
    /// after `LABELS_REFRESH`. `ask` false (a hover card): only what's kept. Best effort: a
    /// failure leaves plain chips.
    async fn fill_label_colors(&self, project: &ForgeProject, mr: &mut ForgeMr, ask: bool) {
        let wanted: Vec<String> = mr.labels.iter().filter(|l| !mr.label_colors.contains_key(*l)).cloned().collect();
        if wanted.is_empty() {
            return;
        }
        let kept = self.label_colors.lock().expect("label colours poisoned").get(&project.id).cloned();
        let known = |k: &KeptLabels| k.at.elapsed() < LABELS_REFRESH && wanted.iter().all(|l| k.colors.contains_key(l) || k.missing.contains(l));
        let colors = match kept {
            Some(k) if !ask || known(&k) => k.colors,
            None if !ask => return,
            kept => match self.http.get(&format!("/projects/{}/labels?per_page=100", project.id)).await.and_then(|r| r.json::<Vec<Value>>(&self.host)) {
                Ok(list) => {
                    let colors: HashMap<String, String> = list.iter().filter_map(json::label).filter_map(|l| Some((l.name, label_color(l.color.as_deref()?)?))).collect();
                    let missing = wanted.iter().filter(|l| !colors.contains_key(*l)).cloned().collect();
                    self.label_colors.lock().expect("label colours poisoned").insert(project.id, KeptLabels { colors: colors.clone(), missing, at: std::time::Instant::now() });
                    colors
                }
                Err(e) => {
                    tracing::debug!("label colours from {}: {}", self.host, e.message);
                    kept.map(|k| k.colors).unwrap_or_default()
                }
            },
        };
        for l in wanted {
            if let Some(c) = colors.get(&l) {
                mr.label_colors.insert(l, c.clone());
            }
        }
    }

    /// An MR's detail; `card` (a hover card): label colours only as kept.
    async fn detail(&self, project: &ForgeProject, number: u64, card: bool) -> Result<Fresh<ForgeMrDetail>, GbError> {
        let url = Self::mr_url(project, number);
        let r = self.http.get(&Self::detail_url(project, number)).await?;
        let v: Value = r.json(&self.host)?;
        let source = self.source_of(project, &v).await;
        // Every tier has `/approvals`; a 404 (an old GitLab) is "no approvals".
        let (approvals, approvals_same) = match self.http.get(&format!("{url}/approvals")).await {
            Ok(a) => (Some(a.json::<Value>(&self.host)?), a.not_modified),
            Err(e) if e.kind == GbErrorKind::NotFound => (None, false),
            Err(e) => return Err(e),
        };
        let mut d = json::detail(&v, &project.path, &source, approvals.as_ref()).ok_or_else(|| unreadable(&self.host, "merge request"))?;
        // --- branch update: a fork's branch is pushed to by its author (asked only then) ---
        let fork = v["source_project_id"].as_u64() != v["target_project_id"].as_u64();
        let me = if fork { self.me().await.ok().map(|u| u.id) } else { None };
        d.update = json::update_offer(&v, me);
        // A single MR's GET has label names only (`with_labels_details` is for the lists).
        self.fill_label_colors(project, &mut d.mr, !card).await;
        self.names.learn_detail(&d);
        // Not modified only when the MR and its approvals both were (a 304 each).
        let mut fresh = Self::fresh(d, &r);
        fresh.not_modified &= approvals_same;
        Ok(fresh)
    }

    fn mr_url(project: &ForgeProject, number: u64) -> String {
        format!("/projects/{}/merge_requests/{number}", project.id)
    }

    // --- branch update: how far behind its target, and whether GitLab is rebasing it ---
    /// The MR as the detail reads it, and the review session too (one copy, one ETag: the
    /// session's refresh in the same poll answers from it).
    fn detail_url(project: &ForgeProject, number: u64) -> String {
        format!("{}?include_diverged_commits_count=true&include_rebase_in_progress=true", Self::mr_url(project, number))
    }

    /// `…/draft_notes/<id>`; an id that isn't a number is never asked.
    fn draft_url(project: &ForgeProject, number: u64, id: &str) -> Result<String, GbError> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(GbError::new(GbErrorKind::InvalidInput, "GitLab has no such draft"));
        }
        Ok(format!("{}/draft_notes/{id}", Self::mr_url(project, number)))
    }
}

// --- commit-author avatars by name ---
/// A name search asks for this many users: an exact match ranks among the first.
pub const NAME_SEARCH_PER_PAGE: u32 = 5;
/// No name search while fewer API requests than this are left: avatars are the least of what the
/// account's budget is for.
pub const NAME_SEARCH_FLOOR: u32 = 100;

impl GitLabProvider {
    /// `/users?search=<name>` once a session per name (`avatar_for_name`), its users learned; who
    /// among them is exactly `key` (normalized). A search answered with no single match is "none"
    /// on disk for the misses' TTL; one that couldn't be asked (rate floor, already asked) is
    /// `Unknown`.
    async fn search_name(&self, key: &str) -> Result<NameMatch, GbError> {
        let miss_key = format!("name-search:{key}");
        if let Some(cache) = &self.avatars
            && let Lookup::Missing = cache.lookup(&miss_key)
        {
            return Ok(NameMatch::Unknown);
        }
        let low = |s: &Self| s.http.rate_limit().remaining.is_some_and(|n| n < NAME_SEARCH_FLOOR);
        if low(self) || self.names_asked.lock().expect("names poisoned").contains_key(&key.to_string()) {
            return Ok(self.names.find(key));
        }
        let _turn = self.name_turn.lock().await;
        // Checked again in turn: the search before this one may have spent the budget, or asked this name.
        if low(self) || !self.names_asked.lock().expect("names poisoned").insert_new(key.to_string(), ()) {
            return Ok(self.names.find(key));
        }
        let path = format!("/users?search={}&per_page={NAME_SEARCH_PER_PAGE}", encode_component(key));
        let found: Vec<ForgeUser> = self.http.get_uncached(&path).await?.json::<Vec<Value>>(&self.host)?.iter().filter_map(json::user).collect();
        let exact: HashMap<u64, Option<String>> = found.iter().filter(|u| normalize(&u.name) == key || normalize(&u.username) == key).map(|u| (u.id, u.avatar_url.clone())).collect();
        self.names.learn_all(&found);
        if exact.len() == 1 {
            return Ok(NameMatch::One(exact.into_values().next().flatten()));
        }
        if let Some(cache) = &self.avatars {
            cache.store_missing(&miss_key);
        }
        Ok(if exact.is_empty() { NameMatch::Unknown } else { NameMatch::Many })
    }
}
// --- end commit-author avatars by name ---

// --- merge requests (writes) ---
/// GitLab's refusals of a merge, said plainly: another head sha (409), or it can't merge now
/// (405/406: not open, not approved, a draft, conflicts…).
pub fn merge_refused(number: u64, e: GbError) -> GbError {
    if e.message.contains("SHA does not match") {
        return GbError::new(GbErrorKind::InvalidInput, format!("!{number} changed since it was loaded: refresh and try again"));
    }
    if e.message.contains("HTTP 405") || e.message.contains("HTTP 406") {
        return GbError::new(GbErrorKind::InvalidInput, format!("GitLab can't merge !{number} now: refresh to see why"));
    }
    e
}

// --- auto-merge ---
/// The merge PUT's body: the options (the messages are GitLab's own) and, for `auto`, both
/// auto-merge flags: `auto_merge` (GitLab 17.11+) and `merge_when_pipeline_succeeds` (before;
/// deprecated since, still read). Each version ignores the one it doesn't know.
pub fn merge_body(opts: &MergeOptions, auto: bool) -> serde_json::Map<String, Value> {
    let mut body = serde_json::Map::new();
    if let Some(s) = opts.squash {
        body.insert("squash".into(), s.into());
    }
    if let Some(d) = opts.delete_source_branch {
        body.insert("should_remove_source_branch".into(), d.into());
    }
    if let Some(sha) = &opts.expected_sha {
        body.insert("sha".into(), sha.clone().into());
    }
    if auto {
        body.insert("auto_merge".into(), true.into());
        body.insert("merge_when_pipeline_succeeds".into(), true.into());
    }
    body
}

/// GitLab's refusals of an auto-merge, said plainly (as `merge_refused`'s).
pub fn auto_merge_refused(number: u64, e: GbError) -> GbError {
    if e.message.contains("HTTP 405") || e.message.contains("HTTP 406") {
        return GbError::new(GbErrorKind::InvalidInput, format!("GitLab can't set !{number} to auto-merge now: refresh to see why"));
    }
    merge_refused(number, e)
}

/// A cancel of an auto-merge that isn't set (any more: it merged, or someone cancelled it).
pub fn cancel_refused(number: u64, e: GbError) -> GbError {
    if e.message.contains("HTTP 405") || e.message.contains("HTTP 406") {
        return GbError::new(GbErrorKind::InvalidInput, format!("!{number} isn't set to auto-merge any more: refresh"));
    }
    e
}
// --- end auto-merge ---

// --- branch update ---
/// GitLab's refusals of a rebase (its docs, below), said plainly and never as a token problem:
/// a 403 is about the branch, not the token, so the account stays fine.
pub fn rebase_refused(number: u64, e: GbError) -> GbError {
    if crate::http::is_forbidden(&e) {
        let said = e.message.split_once(crate::http::REFUSED).map_or("", |(_, s)| s);
        let said = said.trim_start_matches("403 Forbidden").trim_start_matches([' ', '-']);
        let said = if said.is_empty() { "the token's user can't push to its source branch" } else { said };
        return GbError::new(GbErrorKind::InvalidInput, format!("GitLab can't rebase !{number}: {said}"));
    }
    if e.message.contains("HTTP 409") || (e.kind == GbErrorKind::InvalidInput && e.message.contains("enqueue")) {
        return GbError::new(GbErrorKind::InvalidInput, format!("GitLab couldn't start rebasing !{number}: try again in a moment"));
    }
    e
}

/// The rebase failed: GitLab's `merge_error`, once it's no longer in progress, while the head is
/// still the one it started from (`expected_sha`, when known: an older `merge_error` stays set
/// after a later rebase or push moved the head).
pub fn rebase_failed(number: u64, v: &Value, expected_sha: Option<&str>) -> Option<GbError> {
    if v["rebase_in_progress"].as_bool() == Some(true) {
        return None;
    }
    let said = v["merge_error"].as_str().map(str::trim).filter(|m| !m.is_empty())?;
    if expected_sha.is_some_and(|sha| v["sha"].as_str() != Some(sha)) {
        return None;
    }
    let said: String = gitvolt_core::redact::redact(said).chars().take(200).collect();
    Some(GbError::new(GbErrorKind::InvalidInput, format!("GitLab couldn't rebase !{number}: {said}")))
}
// --- end branch update ---

impl GitLabProvider {
    /// An MR JSON the forge answered a write with, normalized.
    async fn mr_from(&self, project: &ForgeProject, v: &Value) -> Result<ForgeMr, GbError> {
        let source = self.source_of(project, v).await;
        json::mr(v, &project.path, &source).ok_or_else(|| unreadable(&self.host, "merge request"))
    }

    async fn current(&self, project: &ForgeProject, number: u64) -> Result<Value, GbError> {
        self.http.get(&Self::mr_url(project, number)).await?.json(&self.host)
    }

    /// One GraphQL request (`/api/graphql`); the answer, `errors` and all.
    async fn graphql(&self, query: &str, variables: Value) -> Result<Value, GbError> {
        self.gql.send_json(Method::Post, &self.gql_url, &json!({ "query": query, "variables": variables })).await?.json(&self.host)
    }

    /// GitLab's request changes, step by step (its REST API has no review state): the
    /// summary note when there is one, then the user's approval withdrawn (not approved, a 404,
    /// is fine), then with `set_state` the reviewer state set to requested changes (GraphQL's
    /// `mergeRequestRequestChanges`; a server without it, or one that refuses it, leaves it at
    /// that: `fallback`). `out` says which parts went in, so after a refused step a retry sends
    /// only what's left. The composer's review, the pending review's submit and the plain
    /// request changes all go through here.
    async fn request_changes_steps(&self, project: &ForgeProject, number: u64, body: &str, set_state: bool, out: &mut SubmitOutcome) -> Result<(), GbError> {
        let url = Self::mr_url(project, number);
        if !body.trim().is_empty() {
            self.http.send_json(Method::Post, &format!("{url}/notes"), &json!({ "body": body })).await?;
            out.body_posted = true;
        }
        match self.http.send_json(Method::Post, &format!("{url}/unapprove"), &json!({})).await {
            Ok(_) => {}
            Err(e) if e.kind == GbErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        out.event_sent = true;
        if set_state {
            let set = self.graphql(REQUEST_CHANGES_MUTATION, json!({ "path": project.path, "iid": number.to_string() })).await;
            out.fallback = !set.is_ok_and(|v| json::mutation_ok(&v, "mergeRequestRequestChanges"));
        }
        Ok(())
    }

    // --- comment actions ---
    /// Each note's award emoji, from `NOTE_AWARDS_QUERY` (one request per 100 notes, not one per
    /// note), best effort: a GitLab that can't answer it leaves them without. What it answered
    /// last stands while the discussions all came back unchanged (`rest_same`), nothing was
    /// written since, and for `AWARDS_REFRESH` at most.
    async fn fill_awards(&self, project: &ForgeProject, number: u64, ds: &mut [ForgeDiscussion], rest_same: bool) {
        if !ds.iter().any(|d| d.notes.iter().any(|n| !n.system)) {
            return;
        }
        let kept = {
            let kept = self.awards.lock().expect("awards poisoned");
            kept.get(&(project.id, number)).filter(|k| rest_same && k.writes == self.http.writes() && k.at.elapsed() < AWARDS_REFRESH).map(|k| k.found.clone())
        };
        let mut found = match kept {
            Some(f) => f,
            None => match self.ask_awards(project, number).await {
                Some(f) => f,
                None => return,
            },
        };
        for n in ds.iter_mut().flat_map(|d| d.notes.iter_mut()) {
            if let Some(r) = found.remove(&n.id) {
                n.reactions = r;
            }
        }
    }

    /// `NOTE_AWARDS_QUERY`'s pages: note id → its awards, kept (`awards`). `None`: GitLab didn't answer.
    async fn ask_awards(&self, project: &ForgeProject, number: u64) -> Option<HashMap<String, Vec<ForgeReaction>>> {
        let writes = self.http.writes();
        let me = self.me().await.ok().map(|u| u.id);
        let mut found: HashMap<String, Vec<ForgeReaction>> = HashMap::new();
        let mut after: Option<String> = None;
        for _ in 0..AWARD_PAGES {
            let v = self.graphql(NOTE_AWARDS_QUERY, json!({ "path": project.path, "iid": number.to_string(), "after": after })).await.ok()?;
            let (page, next) = json::note_awards(&v, me)?;
            found.extend(page);
            match next {
                Some(c) => after = Some(c),
                None => break,
            }
        }
        self.awards.lock().expect("awards poisoned").insert((project.id, number), KeptAwards { found: found.clone(), at: std::time::Instant::now(), writes });
        Some(found)
    }

    /// `…/merge_requests/<iid>/notes/<id>`: a note of any discussion.
    fn note_url(project: &ForgeProject, number: u64, note: &NoteRef) -> Result<String, GbError> {
        if note.note.is_empty() || !note.note.bytes().all(|b| b.is_ascii_digit()) {
            return Err(GbError::new(GbErrorKind::InvalidInput, "GitLab has no such comment"));
        }
        Ok(format!("{}/notes/{}", Self::mr_url(project, number), note.note))
    }
    // --- end comment actions ---
}

// --- comment actions ---
/// Every note's award emoji, a page of notes at a time (`Note.awardEmoji`: GitLab 16.0 and later).
pub const NOTE_AWARDS_QUERY: &str = "query($path: ID!, $iid: String!, $after: String) { project(fullPath: $path) { mergeRequest(iid: $iid) { notes(first: 100, after: $after) { pageInfo { hasNextPage endCursor } nodes { id awardEmoji { nodes { name user { id username name } } } } } } } }";
pub const AWARD_PAGES: usize = 3;
// --- end comment actions ---

/// The project's people limits, from any one of its MRs (the flags are the namespace's tier's).
pub const PEOPLE_LIMITS_QUERY: &str = "query($path: ID!) { project(fullPath: $path) { mergeRequests(first: 1) { nodes { allowsMultipleReviewers allowsMultipleAssignees } } } }";
/// Sets the token's user's reviewer state to requested changes (GitLab 17.x; older servers
/// don't know the mutation).
pub const REQUEST_CHANGES_MUTATION: &str = "mutation($path: ID!, $iid: String!) { mergeRequestRequestChanges(input: {projectPath: $path, iid: $iid}) { errors } }";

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
        self.http.export(|k| k.starts_with(&format!("{base}/merge_requests?")) || k.starts_with(&format!("{base}/pipelines?")) || k == base || k == by_path)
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
            self.names.learn(&user);
            Ok(user)
        })
    }

    fn check_token(&self) -> ForgeFuture<'_, TokenCheck> {
        Box::pin(async move {
            let user = self.current_user().await?;
            // GitLab ≥ 15.5 describes the token itself. An older one (404), or a token that isn't
            // a personal one (401), can't say: accepted, and a write says so later.
            let write = match self.http.get("/personal_access_tokens/self").await {
                Ok(r) => json::token_write(&r.json(&self.host)?),
                Err(e) if matches!(e.kind, GbErrorKind::NotFound | GbErrorKind::AuthFailed) => WriteAccess::Unknown,
                Err(e) => return Err(e),
            };
            Ok(TokenCheck { user, write })
        })
    }

    fn version(&self) -> ForgeFuture<'_, Option<String>> {
        Box::pin(async move {
            let r = self.http.get("/version").await?;
            Ok(r.json::<Value>(&self.host)?["version"].as_str().map(str::to_string))
        })
    }

    fn project<'a>(&'a self, path: &'a str) -> ForgeFuture<'a, Fresh<ForgeProject>> {
        Box::pin(async move {
            let r = self.http.get(&Self::project_url(path)).await?;
            let p = json::project(&self.host, &r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "project"))?;
            Ok(Self::fresh(p, &r))
        })
    }

    fn project_settings<'a>(&'a self, project: &'a ForgeProject) -> ForgeFuture<'a, ForgeProjectSettings> {
        Box::pin(async move {
            let r = self.http.get(&Self::project_url(&project.id.to_string())).await?;
            Ok(json::settings(&r.json(&self.host)?))
        })
    }

    fn forks<'a>(&'a self, project: &'a ForgeProject) -> ForgeFuture<'a, Vec<ForgeProject>> {
        Box::pin(async move {
            let path = format!("/projects/{}/forks?per_page={FORKS_PER_PAGE}&order_by=last_activity_at&sort=desc", project.id);
            Ok(self.http.get_pages(&path, FORK_PAGES).await?.iter().filter_map(|v| json::project(&self.host, v)).collect())
        })
    }

    // --- forks paging ---
    fn forks_page<'a>(&'a self, project: &'a ForgeProject, page: u32, per_page: u32) -> ForgeFuture<'a, ForkPage> {
        Box::pin(async move {
            let path = format!("/projects/{}/forks?order_by=last_activity_at&sort=desc&per_page={per_page}&page={page}", project.id);
            let r = self.http.get(&path).await?;
            let items: Vec<Value> = r.json(&self.host)?;
            Ok(ForkPage { forks: items.iter().filter_map(|v| json::project(&self.host, v)).collect(), next: r.next_page.is_some().then(|| page + 1) })
        })
    }
    // --- end forks paging ---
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
        Box::pin(async move {
            let email = email.trim();
            if email.is_empty() {
                return Ok(None);
            }
            if let Some(cache) = &self.avatars {
                match cache.lookup(email) {
                    Lookup::Found(p) => return Ok(Some(p)),
                    Lookup::Missing => return Ok(None),
                    Lookup::Unknown => {}
                }
            }
            // A commit author found by name (`avatar_for_name`) whose picture wasn't kept on disk.
            let learned = self.learned.lock().expect("learned avatars poisoned").get(&email.to_lowercase()).cloned();
            let url = match learned {
                Some(u) => Some(u),
                None => {
                    let r = self.http.get_uncached(&format!("/avatar?email={}&size=80", encode_component(email))).await?;
                    r.json::<Value>(&self.host)?["avatar_url"].as_str().map(str::to_string)
                }
            };
            // Only an image the forge itself hosts. A Gravatar URL falls through to GitVolt's own
            // Gravatar lookup, which follows the user's Gravatar setting.
            let found = match url.filter(|u| under(u, &self.web)) {
                Some(u) => self.http.get_image(&u, &self.web).await?,
                None => None,
            };
            Ok(match (found, &self.avatars) {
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

    // --- commit-author avatars by name ---
    /// `known_names` first (free); a name nobody seen has is searched once a session
    /// (`/users?search=<name>`, which matches names and usernames: never an email, which only an
    /// admin may search by), one search at a time and none while under `NAME_SEARCH_FLOOR`
    /// requests are left. Only the one user whose name or username is exactly `name` counts, and
    /// only a picture of the account's own uploads. Found: kept under `email` (disk, `learned`), so
    /// `avatar_for_email` answers it next time; a search with no single match is "none" for the
    /// misses' TTL. Neither the email nor the name is logged.
    fn avatar_for_name<'a>(&'a self, email: &'a str, name: &'a str) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Box::pin(async move {
            let email = email.trim().to_lowercase();
            let key = normalize(name);
            if email.is_empty() || key.is_empty() {
                return Ok(None);
            }
            if let Some(cache) = &self.avatars
                && let Lookup::Found(p) = cache.lookup(&email)
            {
                return Ok(Some(p));
            }
            let url = match self.names.find(&key) {
                NameMatch::One(url) => url,
                NameMatch::Many => return Ok(None),
                NameMatch::Unknown => match self.search_name(&key).await? {
                    NameMatch::One(url) => url,
                    _ => None,
                },
            };
            let uploads = format!("{}/uploads", self.web);
            let Some(url) = url.and_then(|u| avatar_fetch_url(&u, &[&uploads])).filter(|u| !is_gravatar_url(u)) else { return Ok(None) };
            self.learned.lock().expect("learned avatars poisoned").insert(email.clone(), url.clone());
            Ok(match (self.http.get_image(&url, &self.web).await?, &self.avatars) {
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
            let path = format!("/projects/{}/merge_requests?state=opened&target_branch={}&per_page=100&with_labels_details=true", project.id, encode_component(branch));
            let r = self.http.get(&path).await?;
            let list: Vec<Value> = r.json(&self.host)?;
            Ok(Self::fresh(self.mrs_of(project, &list, &HashMap::new()).await, &r))
        })
    }

    fn mr_for_branch<'a>(&'a self, project: &'a ForgeProject, source: &'a SourceRef) -> ForgeFuture<'a, Fresh<Option<ForgeMr>>> {
        Box::pin(async move {
            let path = format!("/projects/{}/merge_requests?source_branch={}&state=all&order_by=updated_at&sort=desc&per_page=20&with_labels_details=true", project.id, encode_component(&source.branch));
            let r = self.http.get(&path).await?;
            let list: Vec<Value> = r.json(&self.host)?;
            let mrs: Vec<ForgeMr> = self.mrs_of(project, &list, &HashMap::new()).await.into_iter().filter(|m| m.source_project == source.project).collect();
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
            let url = Self::mr_url(project, number);
            // Every page, and whether each was a 304 (what `fill_awards` keeps by).
            let (mut raw, mut same) = (Vec::new(), true);
            let mut next = Some(format!("{url}/discussions?per_page=100"));
            for _ in 0..DISCUSSION_PAGES {
                let Some(p) = next.take() else { break };
                let r = self.http.get(&p).await?;
                same &= r.not_modified;
                raw.extend(r.json::<Vec<Value>>(&self.host)?);
                next = r.next_page;
            }
            let mut ds: Vec<ForgeDiscussion> = raw.iter().filter_map(json::discussion).collect();
            if ds.iter().any(|d| d.notes.iter().any(|n| n.position.is_some())) {
                // The snippets come from the MR's own diffs: best effort (no `/diffs` before GitLab 15.7).
                let diffs = self.http.get_pages(&format!("{url}/diffs?per_page=100"), DIFF_PAGES).await.unwrap_or_default();
                json::fill_snippets(&mut ds, &diffs);
            }
            self.fill_awards(project, number, &mut ds, same).await;
            self.names.learn_discussions(&ds);
            Ok(Fresh::new(ds, unix_now()))
        })
    }
    // --- writes ---
    fn reply<'a>(&'a self, project: &'a ForgeProject, number: u64, note: &'a NewNote) -> ForgeFuture<'a, ForgeNote> {
        Box::pin(async move {
            let url = Self::mr_url(project, number);
            let path = match &note.discussion {
                Some(d) => format!("{url}/discussions/{}/notes", encode_component(d)),
                None => format!("{url}/notes"),
            };
            let r = self.http.send_json(Method::Post, &path, &json!({ "body": note.body })).await?;
            json::note(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "note"))
        })
    }

    fn approve<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            self.http.send_json(Method::Post, &format!("{}/approve", Self::mr_url(project, number)), &json!({})).await?;
            Ok(())
        })
    }

    /// GitLab's REST API has no review state: the comment, then the user's approval
    /// withdrawn. Not approved (a 404) is fine.
    fn request_changes<'a>(&'a self, project: &'a ForgeProject, number: u64, body: &'a str) -> ForgeFuture<'a, ()> {
        Box::pin(async move { self.request_changes_steps(project, number, body, false, &mut SubmitOutcome::default()).await })
    }

    /// Request changes is `request_changes` (the comment, the approval withdrawn), then the
    /// reviewer state set to requested changes (GraphQL's `mergeRequestRequestChanges`); a
    /// server without it (or one that refuses it) leaves it at that: the outcome says so.
    /// Comment and Approve are the default's.
    fn review<'a>(&'a self, project: &'a ForgeProject, number: u64, review: &'a ReviewSubmit) -> ForgeFuture<'a, ReviewOutcome> {
        Box::pin(async move {
            if review.event != ReviewEvent::RequestChanges {
                return review_by_parts(self, project, number, review).await;
            }
            let mut out = SubmitOutcome::default();
            self.request_changes_steps(project, number, &review.body, true, &mut out).await?;
            Ok(ReviewOutcome { fallback: out.fallback })
        })
    }

    fn people_limits<'a>(&'a self, project: &'a ForgeProject) -> ForgeFuture<'a, PeopleLimits> {
        Box::pin(async move {
            let v = self.graphql(PEOPLE_LIMITS_QUERY, json!({ "path": project.path })).await?;
            Ok(json::people_limits(&v))
        })
    }

    fn set_subscribed<'a>(&'a self, project: &'a ForgeProject, number: u64, on: bool) -> ForgeFuture<'a, bool> {
        Box::pin(async move {
            let url = format!("{}/{}", Self::mr_url(project, number), if on { "subscribe" } else { "unsubscribe" });
            // Already so: GitLab answers 304.
            match self.http.send_json(Method::Post, &url, &json!({})).await {
                Ok(r) => Ok(r.json::<Value>(&self.host)?["subscribed"].as_bool().unwrap_or(on)),
                Err(e) if e.message.contains("HTTP 304") => Ok(on),
                Err(e) => Err(e),
            }
        })
    }

    // --- comment actions ---
    /// The note's award emoji, read first (GitLab refuses a second of the same, and removing
    /// one takes its id); then the one asked for added or removed, unless it's so already.
    fn react<'a>(&'a self, project: &'a ForgeProject, number: u64, note: &'a NoteRef, name: &'a str, on: bool) -> ForgeFuture<'a, Vec<ForgeReaction>> {
        Box::pin(async move {
            let url = format!("{}/award_emoji", Self::note_url(project, number, note)?);
            let me = self.me().await?;
            let mut list = self.http.get_pages(&format!("{url}?per_page=100"), AWARD_PAGES).await?;
            let mine = list.iter().position(|a| a["name"].as_str() == Some(name) && a["user"]["id"].as_u64() == Some(me.id));
            match (on, mine) {
                (true, None) => {
                    let r = self.http.send_json(Method::Post, &url, &json!({ "name": name })).await?;
                    list.push(r.json(&self.host)?);
                }
                (false, Some(i)) => {
                    let id = list[i]["id"].as_u64().ok_or_else(|| unreadable(&self.host, "reaction"))?;
                    self.http.delete(&format!("{url}/{id}")).await?;
                    list.remove(i);
                }
                _ => {}
            }
            Ok(json::awards(&list, Some(me.id)))
        })
    }

    fn edit_note<'a>(&'a self, project: &'a ForgeProject, number: u64, note: &'a NoteRef, body: &'a str) -> ForgeFuture<'a, ForgeNote> {
        Box::pin(async move {
            let r = self.http.send_json(Method::Put, &Self::note_url(project, number, note)?, &json!({ "body": body })).await?;
            json::note(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "note"))
        })
    }

    fn delete_note<'a>(&'a self, project: &'a ForgeProject, number: u64, note: &'a NoteRef) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            self.http.delete(&Self::note_url(project, number, note)?).await?;
            Ok(())
        })
    }

    fn resolve<'a>(&'a self, project: &'a ForgeProject, number: u64, discussion: &'a str, resolved: bool) -> ForgeFuture<'a, ThreadState> {
        Box::pin(async move {
            let url = format!("{}/discussions/{}?resolved={resolved}", Self::mr_url(project, number), encode_component(discussion));
            let r = self.http.send_json(Method::Put, &url, &json!({})).await?;
            let d = json::discussion(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "discussion"))?;
            Ok(ThreadState { resolved: d.resolved, resolved_by: d.resolved_by })
        })
    }
    // --- end comment actions ---

    /// The method is the project's (GitLab merges with it); `opts.method` is ignored.
    fn merge<'a>(&'a self, project: &'a ForgeProject, number: u64, opts: &'a MergeOptions) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let body = merge_body(opts, false);
            let r = self.http.send_json(Method::Put, &format!("{}/merge", Self::mr_url(project, number)), &Value::Object(body)).await.map_err(|e| merge_refused(number, e))?;
            self.mr_from(project, &r.json(&self.host)?).await
        })
    }

    // --- auto-merge ---
    /// The merge PUT with the auto-merge flags: GitLab merges at once when the pipeline has
    /// passed already (the answer is then merged).
    fn set_auto_merge<'a>(&'a self, project: &'a ForgeProject, number: u64, opts: &'a MergeOptions) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let body = merge_body(opts, true);
            let r = self.http.send_json(Method::Put, &format!("{}/merge", Self::mr_url(project, number)), &Value::Object(body)).await.map_err(|e| auto_merge_refused(number, e))?;
            self.mr_from(project, &r.json(&self.host)?).await
        })
    }

    /// `cancel_merge_when_pipeline_succeeds`: still the endpoint's name for GitLab's auto-merge.
    fn cancel_auto_merge<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let url = format!("{}/cancel_merge_when_pipeline_succeeds", Self::mr_url(project, number));
            let r = self.http.send_json(Method::Post, &url, &json!({})).await.map_err(|e| cancel_refused(number, e))?;
            self.mr_from(project, &r.json(&self.host)?).await
        })
    }
    // --- end auto-merge ---

    // --- branch update ---
    /// GitLab's rebase of the source branch onto the target
    /// (https://docs.gitlab.com/api/merge_requests/#rebase-a-merge-request): `PUT …/rebase` answers
    /// 202 once queued, 403 when the user can't push to the source branch (or it's protected from
    /// force pushes, or gone), 409 when GitLab couldn't queue it. `skip_ci` (GitLab 12.6 and
    /// later; an older one ignores it) skips the rebased head's pipeline. It's asynchronous: the
    /// MR, asked `include_rebase_in_progress`, says `rebase_in_progress` until it's done, then
    /// `merge_error` if it failed. GitLab's rebase takes no expected head: `expected_sha` only
    /// tells an old `merge_error` from this rebase's.
    fn update_branch<'a>(&'a self, project: &'a ForgeProject, number: u64, how: BranchUpdate, expected_sha: Option<&'a str>) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let skip_ci = match how {
                BranchUpdate::Rebase => false,
                BranchUpdate::RebaseSkipCi => true,
                BranchUpdate::Merge => return Err(GbError::new(GbErrorKind::InvalidInput, "GitLab updates a source branch by rebasing it")),
            };
            let url = Self::mr_url(project, number);
            let body = if skip_ci { json!({ "skip_ci": true }) } else { json!({}) };
            self.http.send_json(Method::Put, &format!("{url}/rebase"), &body).await.map_err(|e| rebase_refused(number, e))?;
            let mut v = Value::Null;
            for ms in crate::time::BRANCH_UPDATE_POLLS_MS {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                // Each look asks GitLab: not an answer the client kept a moment ago.
                self.http.expire_fresh();
                v = self.http.get(&format!("{url}?include_rebase_in_progress=true")).await?.json(&self.host)?;
                if v["rebase_in_progress"].as_bool() != Some(true) {
                    break;
                }
            }
            if let Some(e) = rebase_failed(number, &v, expected_sha) {
                return Err(e);
            }
            self.mr_from(project, &v).await
        })
    }
    // --- end branch update ---

    /// A draft keeps its prefix: a new title for it is sent as `Draft: <title>`.
    fn edit<'a>(&'a self, project: &'a ForgeProject, number: u64, edit: &'a MrEdit) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let people = [&edit.reviewers, &edit.assignees].iter().any(|c| c.as_ref().is_some_and(|c| !c.is_empty()));
            if people {
                // The whole lists are sent: from the MR as it is now, not as a GET moments ago saw it.
                self.http.expire_fresh();
            }
            let current = self.current(project, number).await?;
            let draft = current["draft"].as_bool().or(current["work_in_progress"].as_bool()).unwrap_or(false);
            let mut body = json::people_body(&current, edit);
            if let Some(t) = &edit.title {
                let t = json::strip_draft(t.trim());
                body.insert("title".into(), if draft { format!("Draft: {t}") } else { t.to_string() }.into());
            }
            if let Some(d) = &edit.description {
                body.insert("description".into(), d.clone().into());
            }
            if let Some(l) = &edit.labels {
                body.insert("labels".into(), l.join(",").into());
            }
            let sent = |key: &str| body.get(key).and_then(Value::as_array).map_or(0, Vec::len);
            let sent = [sent("reviewer_ids"), sent("assignee_ids")];
            let r = self.http.send_json(Method::Put, &Self::mr_url(project, number), &Value::Object(body)).await?;
            let v: Value = r.json(&self.host)?;
            for ((field, role, change), sent) in [("reviewers", "a reviewer", &edit.reviewers), ("assignees", "an assignee", &edit.assignees)].into_iter().zip(sent) {
                let dropped = json::not_added(&v, field, change.as_ref().map_or(&[][..], |c| &c.add));
                // --- the post-write check: GitLab Free kept only the first. A
                // non-member is dropped the same way: one who is a member was dropped by the limit. ---
                if !dropped.is_empty()
                    && let Some(kept) = json::kept_only(&v, field, sent)
                    && self.http.get(&format!("/projects/{}/members/all/{}", project.id, dropped[0])).await.is_ok()
                {
                    let noun = if field == "reviewers" { "reviewer" } else { "assignee" };
                    return Err(GbError::new(GbErrorKind::InvalidInput, format!("GitLab kept only {}: this project allows one {noun}", kept.name)).with_detail(ErrorDetail::PeopleLimit { role: field.into() }));
                }
                if !dropped.is_empty() {
                    let who = dropped.iter().map(|id| format!("user {id}")).collect::<Vec<_>>().join(", ");
                    return Err(GbError::new(GbErrorKind::InvalidInput, format!("GitLab didn't add {who} as {role}: are they a member of {}?", project.path)));
                }
            }
            self.mr_from(project, &v).await
        })
    }

    /// GitLab's draft is its title's prefix.
    fn set_draft<'a>(&'a self, project: &'a ForgeProject, number: u64, draft: bool) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let current = self.current(project, number).await?;
            let title = json::strip_draft(current["title"].as_str().unwrap_or_default()).to_string();
            let title = if draft { format!("Draft: {title}") } else { title };
            let r = self.http.send_json(Method::Put, &Self::mr_url(project, number), &json!({ "title": title })).await?;
            self.mr_from(project, &r.json(&self.host)?).await
        })
    }
    // --- review comments ---
    fn review_diff<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ReviewDiff> {
        Box::pin(async move {
            let url = Self::mr_url(project, number);
            let mr: Value = self.http.get(&url).await?.json(&self.host)?;
            let refs = json::diff_refs(&mr).ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, format!("GitLab hasn't worked out !{number}'s diff yet: try again in a moment")))?;
            let diffs = self.http.get_pages(&format!("{url}/diffs?per_page=100"), REVIEW_DIFF_PAGES).await?;
            Ok(ReviewDiff { refs, files: json::review_files(&diffs) })
        })
    }

    /// A 404 on the drafts (the MR itself was found) is a GitLab without the list: no drafts, and
    /// none to add, rather than an error that fails the session's poll.
    fn review_drafts<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ReviewDrafts> {
        Box::pin(async move {
            let url = Self::mr_url(project, number);
            let mr: Value = self.http.get(&Self::detail_url(project, number)).await?.json(&self.host)?;
            let refs = json::diff_refs(&mr);
            let list = match self.http.get_pages(&format!("{url}/draft_notes?per_page=100"), DRAFT_PAGES).await {
                Ok(list) => list,
                Err(e) if e.kind == GbErrorKind::NotFound => return Ok(ReviewDrafts { refs, drafts: Vec::new(), pending_review: None, can_draft: false }),
                Err(e) => return Err(e),
            };
            Ok(ReviewDrafts { refs, drafts: list.iter().filter_map(json::draft).collect(), pending_review: None, can_draft: true })
        })
    }

    /// A draft note with the comment's position. A GitLab that drops the position (before 16.3)
    /// keeps a general draft instead: that one is deleted again and the write refused.
    fn add_draft<'a>(&'a self, project: &'a ForgeProject, number: u64, comment: &'a NewReviewComment) -> ForgeFuture<'a, ReviewDraft> {
        Box::pin(async move {
            let url = format!("{}/draft_notes", Self::mr_url(project, number));
            let r = self.http.send_json(Method::Post, &url, &json!({ "note": comment.body, "position": json::position_json(comment) })).await.map_err(line_refused)?;
            let d = json::draft(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "draft note"))?;
            if d.position.is_none() {
                if let Err(e) = self.http.delete(&format!("{url}/{}", d.id)).await {
                    tracing::warn!("couldn't take back draft {} on {}, kept without its line: {}", d.id, self.host, e.message);
                }
                return Err(GbError::new(GbErrorKind::InvalidInput, gitvolt_core::forge::review::OLD_GITLAB_DRAFTS));
            }
            Ok(d)
        })
    }

    /// No position in the answer, as GitHub's: the caller keeps its own (an edit doesn't move it).
    fn edit_draft<'a>(&'a self, project: &'a ForgeProject, number: u64, id: &'a str, body: &'a str) -> ForgeFuture<'a, ReviewDraft> {
        Box::pin(async move {
            let r = self.http.send_json(Method::Put, &Self::draft_url(project, number, id)?, &json!({ "note": body })).await?;
            let d = json::draft(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "draft note"))?;
            Ok(ReviewDraft { position: None, ..d })
        })
    }

    fn delete_draft<'a>(&'a self, project: &'a ForgeProject, number: u64, id: &'a str) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            self.http.delete(&Self::draft_url(project, number, id)?).await?;
            Ok(())
        })
    }

    /// `bulk_publish`, then the event as the composer sends it (`review`): approve, request
    /// changes, the summary. Once the drafts are in, a refused event is said in the outcome, not
    /// as a failure (the drafts can't be sent twice).
    fn submit_review<'a>(&'a self, project: &'a ForgeProject, number: u64, review: &'a ReviewSubmit) -> ForgeFuture<'a, SubmitOutcome> {
        Box::pin(async move {
            self.http.send_json(Method::Post, &format!("{}/draft_notes/bulk_publish", Self::mr_url(project, number)), &json!({})).await?;
            let mut out = SubmitOutcome::default();
            let has_body = !review.body.trim().is_empty();
            if review.event == ReviewEvent::Comment && !has_body {
                return Ok(out);
            }
            // The event's parts one by one, so the outcome says which went in (a retry sends
            // only what is left).
            let note = NewNote { discussion: None, body: review.body.clone() };
            let r: Result<(), GbError> = async {
                match review.event {
                    ReviewEvent::Comment => {
                        self.reply(project, number, &note).await?;
                        out.body_posted = true;
                        out.event_sent = true;
                    }
                    ReviewEvent::Approve => {
                        self.approve(project, number).await?;
                        out.event_sent = true;
                        if has_body {
                            self.reply(project, number, &note).await?;
                            out.body_posted = true;
                        }
                    }
                    ReviewEvent::RequestChanges => self.request_changes_steps(project, number, &review.body, true, &mut out).await?,
                }
                Ok(())
            }
            .await;
            if let Err(e) = r {
                out.event_error = Some(e.message);
            }
            Ok(out)
        })
    }

    fn discard_review<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, u32> {
        Box::pin(async move {
            let url = format!("{}/draft_notes", Self::mr_url(project, number));
            let ids: Vec<u64> = self.http.get_pages(&format!("{url}?per_page=100"), DRAFT_PAGES).await?.iter().filter_map(|d| d["id"].as_u64()).collect();
            for (done, id) in ids.iter().enumerate() {
                if let Err(e) = self.http.delete(&format!("{url}/{id}")).await {
                    return Err(GbError::new(e.kind, format!("Deleted {done} of {} pending comments: {}", ids.len(), e.message)));
                }
            }
            Ok(ids.len() as u32)
        })
    }

    fn comment_now<'a>(&'a self, project: &'a ForgeProject, number: u64, comment: &'a NewReviewComment) -> ForgeFuture<'a, ForgeDiscussion> {
        Box::pin(async move {
            let url = format!("{}/discussions", Self::mr_url(project, number));
            let r = self.http.send_json(Method::Post, &url, &json!({ "body": comment.body, "position": json::position_json(comment) })).await.map_err(line_refused)?;
            json::discussion(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "discussion"))
        })
    }
    // --- end review comments ---
    // --- create, people, labels, templates ---
    fn create_mr<'a>(&'a self, project: &'a ForgeProject, req: &'a CreateMr) -> ForgeFuture<'a, CreateOutcome> {
        Box::pin(async move {
            // GitLab creates in the source project; a fork's MR names its target.
            let source_id = if req.source.project == project.path { project.id } else { self.project(&req.source.project).await?.value.id };
            let body = json::create_body(req, source_id, project.id);
            let r = self.http.send_json(Method::Post, &format!("/projects/{source_id}/merge_requests"), &body).await?;
            let mr = json::created_mr(&r.json(&self.host)?, &req.source.project, &project.path).ok_or_else(|| unreadable(&self.host, "merge request"))?;
            Ok(CreateOutcome { mr, failed: Vec::new() })
        })
    }

    fn search_users<'a>(&'a self, project: &'a ForgeProject, query: &'a str) -> ForgeFuture<'a, Vec<ForgeUser>> {
        Box::pin(async move {
            let path = format!("/projects/{}/members/all?query={}&per_page={USERS_PER_PAGE}", project.id, encode_component(query.trim()));
            let r = self.http.get(&path).await?;
            let users: Vec<ForgeUser> = r.json::<Vec<Value>>(&self.host)?.iter().filter_map(json::user).collect();
            self.names.learn_all(&users);
            Ok(users)
        })
    }

    fn labels<'a>(&'a self, project: &'a ForgeProject, query: &'a str) -> ForgeFuture<'a, Vec<ForgeLabel>> {
        Box::pin(async move {
            let path = format!("/projects/{}/labels?search={}&per_page={LABELS_PER_PAGE}", project.id, encode_component(query.trim()));
            let r = self.http.get(&path).await?;
            Ok(r.json::<Vec<Value>>(&self.host)?.iter().filter_map(json::label).collect())
        })
    }

    fn mr_templates<'a>(&'a self, project: &'a ForgeProject, branch: &'a str) -> ForgeFuture<'a, Vec<MrTemplate>> {
        Box::pin(async move {
            use gitvolt_core::forge::create::{clip_template, is_template_path, sort_templates, template_name, GITLAB_TEMPLATE_DIR, MAX_TEMPLATES};
            let at = encode_component(branch);
            let tree = format!("/projects/{}/repository/tree?path={}&ref={at}&per_page=100", project.id, encode_component(GITLAB_TEMPLATE_DIR));
            let entries: Vec<Value> = match self.http.get(&tree).await {
                Ok(r) => r.json(&self.host)?,
                // No such directory on that branch: no templates (a final answer).
                Err(e) if e.kind == GbErrorKind::NotFound => return Ok(Vec::new()),
                Err(e) => return Err(e),
            };
            let paths: Vec<String> = entries
                .iter()
                .filter(|e| e["type"] == "blob")
                .filter_map(|e| e["path"].as_str())
                .filter(|p| is_template_path(ForgeKind::GitLab, p))
                .take(MAX_TEMPLATES)
                .map(str::to_string)
                .collect();
            let mut out = Vec::with_capacity(paths.len());
            for path in paths {
                // One file the token can't read (or that went away) is skipped, not the whole list.
                let r = match self.http.get(&format!("/projects/{}/repository/files/{}/raw?ref={at}", project.id, encode_component(&path))).await {
                    Ok(r) => r,
                    Err(e) if e.kind == GbErrorKind::NotFound || crate::http::is_forbidden(&e) => continue,
                    Err(e) => return Err(e),
                };
                out.push(MrTemplate { name: template_name(&path), body: clip_template(&r.body), path });
            }
            Ok(sort_templates(out))
        })
    }
    // --- stacks ---
    /// Points the MR at `target_branch`: `PUT …/merge_requests/:iid`.
    fn retarget<'a>(&'a self, project: &'a ForgeProject, number: u64, target_branch: &'a str) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let r = self.http.send_json(Method::Put, &Self::mr_url(project, number), &serde_json::json!({ "target_branch": target_branch })).await?;
            self.mr_from(project, &r.json(&self.host)?).await
        })
    }
}

#[cfg(test)]
mod tests;

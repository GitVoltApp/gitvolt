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
//! and sent along.

use crate::avatar_cache::{image_at, payload_of, DiskAvatarCache, Lookup};
use crate::endpoints::HostEndpoints;
use crate::github::GitHubProvider;
use crate::http::{encode_component, ClientConfig, HttpClient, HttpResponse, Method};
use crate::known_names::{KnownNames, NameMatch};
use crate::time::unix_now;
use gitvolt_core::avatar::AvatarPayload;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::*;
use gitvolt_core::redact::Secret;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub const FORGEJO_HEADERS: [(&str, &str); 1] = [("Accept", "application/json")];
/// Forgejo's default `MAX_RESPONSE_ITEMS`: a larger `limit` is cut to it.
pub const PER_PAGE: u32 = 50;
pub const OPEN_PAGES: usize = 5;
pub const FORK_PAGES: usize = 3;
pub const COMMENT_PAGES: usize = 5;
pub const LABEL_PAGES: usize = 3;
pub const TIMELINE_PAGES: usize = 3;
/// The open PRs whose statuses one list read asks for (one request each).
pub const PIPELINE_LOOKUPS: usize = 20;
/// Comments whose reactions one discussions read asks for (the comments carry no summary).
pub const REACTION_LOOKUPS: usize = 10;
pub const PEOPLE_SHOWN: usize = 20;
/// How long a failed ask of who the user is stands before it's asked again (`me_soft`).
pub const ME_RETRY: std::time::Duration = std::time::Duration::from_secs(600);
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

/// Forgejo's JSON → the normalized types (pure).
pub mod json {
    use super::{ThreadAt, WIP_PREFIXES};
    use crate::github::json::text;
    use crate::time::parse_rfc3339;
    use gitvolt_core::error::{GbError, GbErrorKind};
    use gitvolt_core::forge::*;
    use serde_json::Value;
    use std::collections::HashMap;

    pub fn text_of(v: &Value) -> Option<String> {
        text(v)
    }

    pub fn user(v: &Value) -> Option<ForgeUser> {
        let login = text(&v["login"]).or_else(|| text(&v["username"]))?;
        // A deleted user is Forgejo's "Ghost", id -1.
        let id = v["id"].as_u64().or_else(|| v["id"].as_i64().map(|_| 0))?;
        let email = text(&v["email"]);
        Some(ForgeUser { id, name: text(&v["full_name"]).unwrap_or_else(|| login.clone()), avatar_url: text(&v["avatar_url"]), web_url: v["html_url"].as_str().unwrap_or_default().to_string(), emails: email.iter().cloned().collect(), email, username: login })
    }

    pub fn users(v: &Value) -> Vec<ForgeUser> {
        v.as_array().into_iter().flatten().filter_map(user).collect()
    }

    pub fn project(host: &str, v: &Value) -> Option<ForgeProject> {
        Some(ForgeProject {
            kind: ForgeKind::Forgejo,
            id: v["id"].as_u64()?,
            host: host.to_string(),
            path: v["full_name"].as_str()?.to_string(),
            name: v["name"].as_str().unwrap_or_default().to_string(),
            owner: v["owner"]["login"].as_str().unwrap_or_default().to_string(),
            web_url: v["html_url"].as_str().unwrap_or_default().to_string(),
            // An empty repository names a default branch it doesn't have yet.
            default_branch: text(&v["default_branch"]).filter(|_| v["empty"].as_bool() != Some(true)),
            clone_https: v["clone_url"].as_str().unwrap_or_default().to_string(),
            clone_ssh: v["ssh_url"].as_str().unwrap_or_default().to_string(),
            fork_of: text(&v["parent"]["full_name"]).filter(|_| v["fork"].as_bool() != Some(false)),
            updated_at: v["updated_at"].as_str().and_then(parse_rfc3339),
            archived: v["archived"].as_bool().unwrap_or(false),
            owner_avatar_url: text(&v["owner"]["avatar_url"]),
        })
    }

    /// Forgejo's merge style (`Do`, `default_merge_style`) for a method.
    pub fn style_word(m: MergeMethod) -> &'static str {
        match m {
            MergeMethod::Merge => "merge",
            MergeMethod::Rebase => "rebase",
            // Rebase, then a merge commit: the semi-linear history GitLab's method names.
            MergeMethod::SemiLinear => "rebase-merge",
            MergeMethod::Squash => "squash",
            MergeMethod::FastForward => "fast-forward-only",
        }
    }

    /// The allowed merge styles, the repository's default first; a field the answer lacks takes
    /// Forgejo's default (all but fast-forward-only allowed).
    pub fn settings(v: &Value) -> ForgeProjectSettings {
        let allow = |k: &str, default: bool| v[k].as_bool().unwrap_or(default);
        let mut merge_methods: Vec<MergeMethod> = [
            ("allow_merge_commits", true, MergeMethod::Merge),
            ("allow_rebase", true, MergeMethod::Rebase),
            ("allow_rebase_explicit", true, MergeMethod::SemiLinear),
            ("allow_squash_merge", true, MergeMethod::Squash),
            ("allow_fast_forward_only_merge", false, MergeMethod::FastForward),
        ]
        .into_iter()
        .filter(|(k, d, _)| allow(k, *d))
        .map(|(_, _, m)| m)
        .collect();
        if let Some(i) = v["default_merge_style"].as_str().and_then(|d| merge_methods.iter().position(|m| style_word(*m) == d)) {
            let m = merge_methods.remove(i);
            merge_methods.insert(0, m);
        }
        let squash = if !merge_methods.contains(&MergeMethod::Squash) {
            SquashOption::Never
        } else if merge_methods == [MergeMethod::Squash] {
            SquashOption::Always
        } else {
            SquashOption::DefaultOff
        };
        ForgeProjectSettings { merge_methods, squash, delete_source_branch: v["default_delete_branch_after_merge"].as_bool().unwrap_or(false) }
    }

    /// A title Forgejo takes as a draft's (its default work-in-progress prefixes).
    pub fn wip_title(title: &str) -> bool {
        let t = title.trim_start();
        WIP_PREFIXES.iter().any(|p| t.get(..p.len()).is_some_and(|s| s.eq_ignore_ascii_case(p)))
    }

    /// `title` as a draft's (`WIP: …`) or a ready one's (every WIP prefix taken off).
    pub fn drafted(title: &str, draft: bool) -> String {
        let mut t = title.trim();
        while let Some(p) = WIP_PREFIXES.iter().find(|p| t.get(..p.len()).is_some_and(|s| s.eq_ignore_ascii_case(p))) {
            t = t[p.len()..].trim_start();
        }
        if draft { format!("WIP: {t}") } else { t.to_string() }
    }

    pub fn pr(v: &Value) -> Option<ForgeMr> {
        let title = v["title"].as_str()?.to_string();
        let merged = v["merged"].as_bool().unwrap_or(false) || v["merged_at"].is_string();
        let draft = v["draft"].as_bool() == Some(true) || wip_title(&title);
        let state = match v["state"].as_str()? {
            "open" if draft => MrState::Draft,
            "open" => MrState::Open,
            _ if merged => MrState::Merged,
            _ => MrState::Closed,
        };
        let (labels, label_colors) = labels_of(&v["labels"]);
        Some(ForgeMr {
            number: v["number"].as_u64()?,
            title,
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
            // `requested_reviewers` lists approvers too: only the reviews say who is still asked
            // (`review`), so a PR alone claims none.
            review: ReviewSummary { decision: ReviewDecision::None, approvals: 0, approvals_required: None, reviews: Vec::new() },
            // `mergeable` is false for a draft too, and while Forgejo checks: only an open,
            // ready one's says something about conflicts.
            conflicts: if state == MrState::Open { v["mergeable"].as_bool().map(|m| !m) } else { None },
            labels,
            label_colors,
            updated_at: v["updated_at"].as_str().and_then(parse_rfc3339).unwrap_or(0),
            stacked: v["body"].as_str().is_some_and(gitvolt_core::forge::stack::carries_stack_table),
            auto_merge: None,
        })
    }

    /// A commit's combined status (`/commits/{sha}/status`) as its pipeline: Forgejo's state is
    /// already the worst of its statuses. `None`: it has none.
    pub fn status(v: &Value, web_url: &str) -> Option<ForgePipeline> {
        if v["statuses"].as_array().is_none_or(|a| a.is_empty()) {
            return None;
        }
        let status = match v["state"].as_str() {
            Some("success") => PipelineStatus::Success,
            // Finished, with warnings: not a failure.
            Some("warning") => PipelineStatus::Success,
            Some("pending") => PipelineStatus::Pending,
            Some("skipped") => PipelineStatus::Skipped,
            _ => PipelineStatus::Failed,
        };
        Some(ForgePipeline { status, web_url: Some(web_url.to_string()) })
    }

    /// Each user's review as Forgejo counts it: of their reviews that aren't dismissed, the latest
    /// approval, change request or review request decides. (Making an approval or a change
    /// request dismisses their older ones and deletes their requests, and `requested_reviewers`
    /// lists everyone that leaves one of the three, approvers too.) A request is open until an
    /// approval or a change request: a comment after it shows, with the request still open
    /// (`requested`). Someone in `requested_reviewers` without one of the three here is asked,
    /// after any comment of theirs.
    pub fn review(reviews: &[Value], requested: &Value) -> ReviewSummary {
        let mut latest: Vec<ForgeReview> = Vec::new();
        for r in reviews {
            let Some(u) = user(&r["user"]) else { continue };
            if r["dismissed"].as_bool() == Some(true) {
                continue;
            }
            let at = r["submitted_at"].as_str().and_then(parse_rfc3339);
            let state = match r["state"].as_str() {
                Some("APPROVED") => ReviewState::Approved,
                Some("REQUEST_CHANGES") => ReviewState::ChangesRequested,
                Some("REQUEST_REVIEW") => ReviewState::Pending,
                Some("COMMENT") => ReviewState::Commented,
                _ => continue,
            };
            match latest.iter_mut().find(|x| x.user.id == u.id) {
                None => latest.push(ForgeReview { user: u, state, submitted_at: at, requested: false }),
                // A comment answers nothing: it shows over a request, and doesn't undo a decision.
                Some(x) if state == ReviewState::Commented => {
                    if matches!(x.state, ReviewState::Pending | ReviewState::Commented) {
                        x.requested |= x.state == ReviewState::Pending;
                        x.state = state;
                        x.submitted_at = at;
                    }
                }
                Some(x) => *x = ForgeReview { user: u, state, submitted_at: at, requested: false },
            }
        }
        for u in users(requested) {
            match latest.iter_mut().find(|x| x.user.id == u.id) {
                None => latest.push(ForgeReview { user: u, state: ReviewState::Pending, submitted_at: None, requested: false }),
                Some(x) if x.state == ReviewState::Commented && !x.requested => {
                    x.state = ReviewState::Pending;
                    x.submitted_at = None;
                }
                Some(_) => {}
            }
        }
        let approvals = latest.iter().filter(|x| x.state == ReviewState::Approved).count() as u32;
        let decision = if latest.iter().any(|x| x.state == ReviewState::ChangesRequested) {
            ReviewDecision::ChangesRequested
        } else if approvals > 0 {
            ReviewDecision::Approved
        } else if latest.iter().any(|x| x.state == ReviewState::Pending || x.requested) {
            ReviewDecision::ReviewRequired
        } else {
            ReviewDecision::None
        };
        ReviewSummary { decision, approvals, approvals_required: None, reviews: latest }
    }

    /// Why Forgejo won't merge it. Its `mergeable` is false with conflicts and while it checks
    /// them, which its API doesn't tell apart.
    pub fn merge_status(v: &Value) -> MergeStatus {
        let blocked = |r: &str| MergeStatus::Blocked { reason: r.to_string() };
        if v["merged"].as_bool() == Some(true) {
            return blocked("It's merged already");
        }
        if v["state"].as_str() == Some("closed") {
            return blocked("It's closed");
        }
        if v["draft"].as_bool() == Some(true) || v["title"].as_str().is_some_and(wip_title) {
            return blocked("Mark it ready first: it's a draft");
        }
        match v["mergeable"].as_bool() {
            Some(false) => blocked("It has conflicts, or Forgejo is still checking: rebase or merge the base branch, or refresh"),
            _ => MergeStatus::Mergeable,
        }
    }

    /// Update branch (a merge of the base, or a rebase), offered while it's open. A fork's head
    /// only when the token's user (`me`) may push to it: its author, or anyone when it allows
    /// maintainers' edits (`allow_maintainer_edit`); `me` unknown: offered, and Forgejo says why not.
    pub fn update_offer(v: &Value, me: Option<u64>) -> Option<BranchUpdateOffer> {
        if v["state"].as_str() != Some("open") || v["merged"].as_bool() == Some(true) {
            return None;
        }
        let fork = v["head"]["repo"]["full_name"] != v["base"]["repo"]["full_name"];
        let may_push = !fork || v["allow_maintainer_edit"].as_bool() == Some(true) || me.is_none_or(|me| v["user"]["id"].as_u64() == Some(me));
        may_push.then(|| BranchUpdateOffer { behind: None, forge_behind: false, kinds: vec![BranchUpdate::Merge, BranchUpdate::Rebase], in_progress: false })
    }

    /// A conversation or code comment.
    pub fn comment_note(v: &Value) -> Option<ForgeNote> {
        Some(ForgeNote {
            id: v["id"].as_u64()?.to_string(),
            author: user(&v["user"])?,
            body: v["body"].as_str().unwrap_or_default().to_string(),
            created_at: v["created_at"].as_str().and_then(parse_rfc3339).unwrap_or(0),
            system: false,
            position: None,
            body_html: None,
            reactions: Vec::new(),
            web_url: text(&v["html_url"]),
        })
    }

    /// A code comment's line: `position` on the new side, or `original_position` on the old one
    /// (Forgejo sets one of them).
    fn thread_at(c: &Value) -> Option<ThreadAt> {
        Some(ThreadAt { path: text(&c["path"])?, new_line: c["position"].as_u64().unwrap_or(0), old_line: c["original_position"].as_u64().unwrap_or(0), extra: c["extra_lines_count"].as_u64().unwrap_or(0), commit: text(&c["commit_id"]) })
    }

    /// Where a code comment is: a range ends `extra` lines after its first, which is its start.
    fn position(at: &ThreadAt, hunk: Option<&str>) -> DiffPosition {
        let line = |n: u64| (n > 0).then_some(n as u32);
        let last = |n: u64| line(n).map(|n| n + at.extra as u32);
        let start = |n: u64| if at.extra > 0 { line(n) } else { None };
        DiffPosition {
            path: at.path.clone(),
            old_path: None,
            line: last(at.new_line),
            old_line: last(at.old_line),
            snippet: hunk.and_then(crate::github::json::hunk_tail),
            start_line: start(at.new_line),
            start_old_line: start(at.old_line),
            head_sha: None,
            outdated: false,
        }
    }

    /// The conversation (`issue-<id>`), review summaries with text (`review-<id>`), and code
    /// comments as threads by file and line (`thread-<first comment id>`), oldest first; and where
    /// each thread is. A thread's resolution is its first comment's `resolver` (`resolve` changes
    /// it).
    pub fn discussions(comments: &[Value], reviews: &[Value], code_comments: &[Value]) -> (Vec<ForgeDiscussion>, HashMap<u64, ThreadAt>) {
        let one = |id: String, n: ForgeNote| ForgeDiscussion { id, notes: vec![n], resolvable: false, resolved: false, resolved_by: None, resolved_at: None };
        let mut out: Vec<ForgeDiscussion> = comments.iter().filter_map(|c| comment_note(c).map(|n| one(format!("issue-{}", n.id), n))).collect();
        for r in reviews {
            let body = r["body"].as_str().unwrap_or_default();
            if body.trim().is_empty() || matches!(r["state"].as_str(), Some("PENDING" | "REQUEST_REVIEW")) {
                continue;
            }
            let (Some(id), Some(author)) = (r["id"].as_u64(), user(&r["user"])) else { continue };
            let created_at = r["submitted_at"].as_str().and_then(parse_rfc3339).unwrap_or(0);
            out.push(one(format!("review-{id}"), ForgeNote { id: format!("review-{id}"), author, body: body.to_string(), created_at, system: false, position: None, body_html: None, reactions: Vec::new(), web_url: text(&r["html_url"]) }));
        }
        let mut sorted: Vec<&Value> = code_comments.iter().collect();
        sorted.sort_by_key(|c| (c["created_at"].as_str().and_then(parse_rfc3339).unwrap_or(0), c["id"].as_u64().unwrap_or(0)));
        let mut threads: Vec<(u64, ThreadAt, ForgeDiscussion)> = Vec::new();
        for c in sorted {
            let (Some(id), Some(mut note), Some(at)) = (c["id"].as_u64(), comment_note(c), thread_at(c)) else { continue };
            let same = |t: &ThreadAt| t.path == at.path && t.new_line == at.new_line && t.old_line == at.old_line;
            match threads.iter_mut().find(|(_, t, _)| same(t)) {
                Some((_, _, d)) => d.notes.push(note),
                None => {
                    note.position = Some(position(&at, c["diff_hunk"].as_str()));
                    let mut d = one(format!("thread-{id}"), note);
                    d.resolvable = true;
                    d.resolved_by = text(&c["resolver"]["login"]);
                    d.resolved = d.resolved_by.is_some() || c["resolver"].is_object();
                    threads.push((id, at, d));
                }
            }
        }
        let mut at = HashMap::new();
        for (root, t, d) in threads {
            at.insert(root, t);
            out.push(d);
        }
        out.sort_by_key(|d| d.notes.first().map_or(0, |n| n.created_at));
        (out, at)
    }

    /// Who reacted with what (`/reactions`: `content` and `user`), grouped, in GitHub's order
    /// (Forgejo's default reactions are the same eight).
    pub fn reaction_list(list: &[Value], me: Option<u64>) -> Vec<ForgeReaction> {
        group_reactions(list.iter().filter_map(|r| Some((r["content"].as_str()?, r["user"]["id"].as_u64()?, r["user"]["login"].as_str().unwrap_or_default()))), me, true)
    }

    pub fn label(v: &Value) -> Option<ForgeLabel> {
        Some(ForgeLabel { name: v["name"].as_str()?.to_string(), color: v["color"].as_str().and_then(label_color), description: text(&v["description"]) })
    }

    /// A review's event word.
    pub fn event_word(e: ReviewEvent) -> &'static str {
        match e {
            ReviewEvent::Comment => "COMMENT",
            ReviewEvent::Approve => "APPROVED",
            ReviewEvent::RequestChanges => "REQUEST_CHANGES",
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

    /// A one-comment review that lands in the thread at `at` (Forgejo threads code comments by
    /// file and line).
    pub fn thread_reply_body(at: &ThreadAt, body: &str) -> Value {
        let mut b = serde_json::json!({ "event": "COMMENT", "body": "", "comments": [{ "path": at.path, "body": body, "new_position": at.new_line, "old_position": at.old_line }] });
        if let Some(c) = &at.commit {
            b["commit_id"] = c.clone().into();
        }
        b
    }

    // --- review comments ---
    /// The commits a PR's diff is between: the merge base Forgejo diffs from (the base branch's
    /// tip when it doesn't say) and the head.
    pub fn diff_refs(pr: &Value) -> Option<DiffRefs> {
        let base = text(&pr["merge_base"]).or_else(|| text(&pr["base"]["sha"]))?;
        Some(DiffRefs { start_sha: base.clone(), base_sha: base, head_sha: text(&pr["head"]["sha"])? })
    }

    /// A path as git prints it in a diff: quoted when it holds a `"`, a `\`, a control or a
    /// non-ASCII byte (`"caf\303\251.txt"`: C escapes, each UTF-8 byte in octal), else bare.
    /// With how many bytes of `p` it took (all of a bare one).
    fn git_path(p: &str) -> Option<(String, usize)> {
        use gix::bstr::ByteSlice;
        let (path, n) = gix::quote::ansi_c::undo(p.as_bytes().as_bstr()).ok()?;
        Some((path.to_str_lossy().into_owned(), n))
    }

    /// A `diff --git a/x b/y` header's two paths. Git quotes each half on its own (`git_path`);
    /// an unquoted pair, whose paths may hold spaces, is split where both halves name the same
    /// file, else at ` b/`.
    fn header_paths(rest: &str) -> (String, String) {
        let side = |p: String, prefix: &str| p.strip_prefix(prefix).map_or_else(|| p.clone(), str::to_string);
        let quoted = || -> Option<(String, String)> {
            let (a, b) = if rest.starts_with('"') {
                let (a, n) = git_path(rest)?;
                (a, git_path(rest[n..].strip_prefix(' ')?)?.0)
            } else {
                // A bare old path holds no `"`, so the quoted new one starts at the first ` "b/`.
                let (a, _) = rest.split_once(" \"b/")?;
                (a.to_string(), git_path(&rest[a.len() + 1..])?.0)
            };
            Some((side(a, "a/"), side(b, "b/")))
        };
        // A bare path holds no `"`.
        if rest.contains('"')
            && let Some(paths) = quoted()
        {
            return paths;
        }
        let n = rest.len().saturating_sub(1) / 2;
        if rest.len() % 2 == 1
            && rest.is_char_boundary(n)
            && rest.as_bytes()[n] == b' '
            && let (Some(a), Some(b)) = (rest[..n].strip_prefix("a/"), rest[n + 1..].strip_prefix("b/"))
            && a == b
        {
            return (a.to_string(), a.to_string());
        }
        match rest.split_once(" b/") {
            Some((a, b)) => (side(a.to_string(), "a/"), b.to_string()),
            None => (rest.to_string(), rest.to_string()),
        }
    }

    /// `/pulls/{n}.diff`, file by file, each with its commentable lines (from its first `@@`). A
    /// rename's paths are its `rename from` / `rename to`; a binary file has no line to comment.
    pub fn review_files(diff: &str) -> Vec<ReviewFile> {
        struct File { path: String, old_path: String, hunks: String, in_hunks: bool }
        let done = |f: File| ReviewFile { lines: gitvolt_core::forge::review::commentable_lines(&f.hunks), path: f.path, old_path: f.old_path, too_large: false };
        let mut out = Vec::new();
        let mut cur: Option<File> = None;
        for line in diff.split_inclusive('\n') {
            let bare = line.trim_end_matches(['\n', '\r']);
            if let Some(rest) = bare.strip_prefix("diff --git ") {
                out.extend(cur.take().map(done));
                let (old_path, path) = header_paths(rest);
                cur = Some(File { path, old_path, hunks: String::new(), in_hunks: false });
                continue;
            }
            let Some(f) = cur.as_mut() else { continue };
            if f.in_hunks || bare.starts_with("@@") {
                f.in_hunks = true;
                f.hunks.push_str(line);
            } else if let Some((p, _)) = bare.strip_prefix("rename from ").and_then(git_path) {
                f.old_path = p;
            } else if let Some((p, _)) = bare.strip_prefix("rename to ").and_then(git_path) {
                f.path = p;
            }
        }
        out.extend(cur.map(done));
        out
    }

    /// A thread's state from its first comment (what `resolve` / `unresolve` answer).
    pub fn thread_state(root: &Value) -> ThreadState {
        let resolved_by = text(&root["resolver"]["login"]);
        ThreadState { resolved: resolved_by.is_some() || root["resolver"].is_object(), resolved_by }
    }

    /// A pending review's code comment as a draft.
    pub fn draft(c: &Value) -> Option<ReviewDraft> {
        let at = thread_at(c)?;
        Some(ReviewDraft { id: c["id"].as_u64()?.to_string(), body: c["body"].as_str().unwrap_or_default().to_string(), position: Some(position(&at, c["diff_hunk"].as_str())), reply_to: None })
    }

    /// The first line and how many follow it (`extra_lines_count`), on the anchor's last line's
    /// side: a removed line's is the old one, any other's the new one. A range starting on the
    /// other side starts at that line's number on this side.
    pub fn line_span(anchor: &ReviewAnchor) -> (DiffSide, u32, u32) {
        let side = anchor.end.side();
        let on = |l: &ReviewLine| match side {
            DiffSide::Old => l.old_line,
            DiffSide::New => l.new_line,
        };
        let last = on(&anchor.end);
        let first = anchor.start.as_ref().map_or(last, |s| on(s).min(last));
        (side, first, last - first)
    }

    /// A code comment for a review POST: its first line by its side's number, and the lines after
    /// it (`extra_lines_count`, sent only for a range).
    pub fn line_comment(anchor: &ReviewAnchor, body: &str) -> Value {
        let (side, first, extra) = line_span(anchor);
        let (old, new) = match side {
            DiffSide::Old => (first, 0),
            DiffSide::New => (0, first),
        };
        let mut c = serde_json::json!({ "path": anchor.path, "body": body, "new_position": new, "old_position": old });
        if extra > 0 {
            c["extra_lines_count"] = extra.into();
        }
        c
    }

    /// A draft kept here (`LocalDraft`), as the drafts list shows it: `local-<n>`, on its line.
    pub fn local_draft(d: &super::LocalDraft) -> ReviewDraft {
        let a = &d.anchor;
        let (side, first, extra) = line_span(a);
        let at = |n: u32| (Some(n + extra), (extra > 0).then_some(n));
        let ((line, start_line), (old_line, start_old_line)) = match side {
            DiffSide::Old => ((None, None), at(first)),
            DiffSide::New => (at(first), (None, None)),
        };
        let position = DiffPosition { path: a.path.clone(), old_path: (a.old_path != a.path).then(|| a.old_path.clone()), line, old_line, snippet: None, start_line, start_old_line, head_sha: Some(d.head.clone()), outdated: false };
        ReviewDraft { id: format!("local-{}", d.id), body: d.body.clone(), position: Some(position), reply_to: None }
    }

    /// A review POST with its message (`review_body`) and code comments, on `commit`.
    pub fn review_with(review: &ReviewSubmit, commit: Option<&str>, comments: Vec<Value>) -> Value {
        let mut b = review_body(review);
        b["comments"] = comments.into();
        if let Some(c) = commit {
            b["commit_id"] = c.into();
        }
        b
    }
    // --- end review comments ---

    /// The merge POST's body: the style, the expected head, the branch deletion when asked
    /// (else the repository's default), and `auto` for "when the checks succeed".
    pub fn merge_body(opts: &MergeOptions, auto: bool) -> Value {
        let method = opts.method.unwrap_or(if opts.squash == Some(true) { MergeMethod::Squash } else { MergeMethod::Merge });
        let mut b = serde_json::json!({ "Do": style_word(method) });
        if let Some(sha) = &opts.expected_sha {
            b["head_commit_id"] = sha.clone().into();
        }
        if let Some(d) = opts.delete_source_branch {
            b["delete_branch_after_merge"] = d.into();
        }
        if auto {
            b["merge_when_checks_succeed"] = true.into();
        }
        b
    }

    /// The POST /pulls body. A branch from a fork is `owner:branch`; a draft is a `WIP:` title.
    pub fn create_body(target: &str, req: &CreateMr) -> Value {
        let owner = req.source.project.split('/').next().unwrap_or("");
        let head = if req.source.project == target || owner.is_empty() { req.source.branch.clone() } else { format!("{owner}:{}", req.source.branch) };
        serde_json::json!({ "title": drafted(&req.title, req.draft), "head": head, "base": req.target_branch, "body": req.description })
    }

    /// The auto-merge the issue timeline says is scheduled now: its last schedule, unless a
    /// cancel came after it.
    pub fn auto_merge(timeline: &[Value]) -> Option<AutoMerge> {
        merge_schedule(timeline).flatten()
    }

    /// The newest schedule or cancel among `events`: `Some(None)` cancelled, `None` neither there.
    pub fn merge_schedule(events: &[Value]) -> Option<Option<AutoMerge>> {
        let last = events.iter().rev().find(|e| matches!(e["type"].as_str(), Some("pull_scheduled_merge" | "pull_cancel_scheduled_merge")))?;
        Some((last["type"] == "pull_scheduled_merge").then(|| AutoMerge { enabled_by: user(&last["user"]), method: None }))
    }

    /// A page URL's `page` number.
    pub fn page_number(url: &str) -> Option<u64> {
        url.split(['?', '&']).find_map(|kv| kv.strip_prefix("page=")).and_then(|n| n.parse().ok())
    }

    /// The ids of label `names` among the repository's `labels`.
    pub fn label_ids(labels: &[Value], names: &[String], path: &str) -> Result<Vec<u64>, GbError> {
        names
            .iter()
            .map(|n| labels.iter().find(|l| l["name"].as_str() == Some(n.as_str())).and_then(|l| l["id"].as_u64()).ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, format!("{path} has no label {n}"))))
            .collect()
    }
}

impl ForgejoProvider {
    pub fn new(host: &str, endpoints: &HostEndpoints, token: Secret, cache: Option<Arc<DiskAvatarCache>>) -> Self {
        let api_base = endpoints.api.trim_end_matches('/').to_string();
        let http = HttpClient::new(ClientConfig { host: host.into(), api_base: api_base.clone(), token: Some(token), headers: FORGEJO_HEADERS.to_vec(), timeout: crate::http::REQUEST_TIMEOUT });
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

    async fn user_json(&self) -> Result<ForgeUser, GbError> {
        let r = self.http.get("/user").await?;
        let user = json::user(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "user"))?;
        self.learn(&user);
        Ok(user)
    }

    /// The token's user, asked once.
    async fn me(&self) -> Result<ForgeUser, GbError> {
        let cached = self.me.lock().expect("me poisoned").clone();
        if let Some(u) = cached {
            return Ok(u);
        }
        let u = self.user_json().await?;
        *self.me.lock().expect("me poisoned") = Some(u.clone());
        Ok(u)
    }

    /// The token's user's id, or `None` when it can't be asked; a failed ask isn't repeated
    /// before `ME_RETRY`.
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

    async fn pull_json(&self, project: &ForgeProject, number: u64) -> Result<Value, GbError> {
        self.http.get(&format!("{}/pulls/{number}", GitHubProvider::repo_url(&project.path)?)).await?.json(&self.host)
    }

    /// The PR as it is now (after a write), with its scheduled auto-merge.
    async fn pull(&self, project: &ForgeProject, number: u64) -> Result<ForgeMr, GbError> {
        self.http.expire_fresh();
        let mut mr = json::pr(&self.pull_json(project, number).await?).ok_or_else(|| unreadable(&self.host, "pull request"))?;
        mr.auto_merge = self.auto_merge(project, &mr).await;
        Ok(mr)
    }

    /// An open PR's scheduled auto-merge, from its timeline (the PR itself doesn't say). Best effort.
    async fn auto_merge(&self, project: &ForgeProject, mr: &ForgeMr) -> Option<AutoMerge> {
        if !matches!(mr.state, MrState::Open | MrState::Draft) {
            return None;
        }
        let repo = GitHubProvider::repo_url(&project.path).ok()?;
        let page = |p: u64| format!("{repo}/issues/{}/timeline?limit={PER_PAGE}&page={p}", mr.number);
        let first = self.http.get(&page(1)).await.ok()?;
        let last = first.last_page.as_deref().and_then(json::page_number).unwrap_or(1);
        // The newest schedule or cancel decides: from the last page back, `TIMELINE_PAGES` at most.
        for p in (2..=last).rev().take(TIMELINE_PAGES) {
            let events: Vec<Value> = self.http.get(&page(p)).await.ok()?.json(&self.host).ok()?;
            if let Some(state) = json::merge_schedule(&events) {
                return state;
            }
        }
        json::merge_schedule(&first.json::<Vec<Value>>(&self.host).ok()?).flatten()
    }

    /// A commit's statuses as one pipeline; a token that can't read them has none.
    async fn status_soft(&self, project: &ForgeProject, sha: &str) -> Result<(Option<ForgePipeline>, bool), GbError> {
        let repo = GitHubProvider::repo_url(&project.path)?;
        match self.http.get(&format!("{repo}/commits/{}/status", encode_component(sha))).await {
            Ok(r) => Ok((json::status(&r.json(&self.host)?, &format!("{}/commit/{sha}", project.web_url)), r.not_modified)),
            Err(e) if e.kind == GbErrorKind::NotFound || crate::http::is_forbidden(&e) => Ok((None, false)),
            Err(e) => Err(e),
        }
    }

    /// The open PRs for `filter`, newest activity first; `with_checks`: the first page, with the
    /// first PIPELINE_LOOKUPS PRs' statuses (the list), else every page without (the badges).
    async fn list_open(&self, project: &ForgeProject, filter: MrFilter, with_checks: bool) -> Result<Fresh<Vec<ForgeMr>>, GbError> {
        let repo = GitHubProvider::repo_url(&project.path)?;
        let r = self.http.get(&format!("{repo}/pulls?state=open&sort=recentupdate&limit={PER_PAGE}")).await?;
        let mut list: Vec<Value> = r.json(&self.host)?;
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
        let listed = |v: &Value, me: &str| v["requested_reviewers"].as_array().is_some_and(|a| a.iter().any(|u| u["login"].as_str() == Some(me)));
        let keep = |v: &Value| match (filter, me.as_deref()) {
            (MrFilter::Mine, Some(me)) => v["user"]["login"].as_str() == Some(me),
            (MrFilter::ReviewRequested, Some(me)) => listed(v, me),
            _ => true,
        };
        let mut mrs: Vec<ForgeMr> = Vec::new();
        for v in list.iter().filter(|v| keep(v)) {
            let Some(mut mr) = json::pr(v) else { continue };
            // Forgejo lists an approver as requested too: the reviews of each PR that lists me say
            // whether I'm still asked (usually a handful).
            if let (MrFilter::ReviewRequested, Some(me)) = (filter, me.as_deref()) {
                match self.http.get_pages(&format!("{repo}/pulls/{}/reviews?limit={PER_PAGE}", mr.number), COMMENT_PAGES).await {
                    Ok(reviews) => {
                        mr.review = json::review(&reviews, &v["requested_reviewers"]);
                        if !mr.review.reviews.iter().any(|x| x.user.username == me && (x.state == ReviewState::Pending || x.requested)) {
                            continue;
                        }
                    }
                    Err(e) if e.kind == GbErrorKind::RateLimited => return Err(e),
                    Err(e) => tracing::debug!("reviews of #{}: {}", mr.number, e.message),
                }
            }
            mrs.push(mr);
        }
        if with_checks {
            let now = unix_now();
            let heads: Vec<(String, i64)> = mrs.iter().filter_map(|m| Some((m.head_sha.clone()?, m.updated_at))).filter(|(s, at)| self.checks.needs([(s.as_str(), *at)], now)).take(PIPELINE_LOOKUPS).collect();
            for (sha, stamp) in heads {
                match self.status_soft(project, &sha).await {
                    Ok((p, _)) => self.checks.put(&sha, p, stamp, now),
                    Err(e) if e.kind == GbErrorKind::RateLimited => break,
                    Err(e) => tracing::debug!("statuses of {sha}: {}", e.message),
                }
            }
            for m in &mut mrs {
                m.pipeline = m.head_sha.as_deref().and_then(|sha| self.checks.get(sha));
            }
        }
        self.names.learn_mrs(&mrs);
        Ok(Self::fresh(mrs, &r))
    }

    /// Who reacted to the comments (their JSON says nothing of it): the first REACTION_LOOKUPS.
    async fn fill_reactions(&self, repo: &str, ds: &mut [ForgeDiscussion]) {
        if !ds.iter().any(|d| !d.id.starts_with("review-")) {
            return;
        }
        let me = self.me().await.ok().map(|u| u.id);
        let mut asked = 0;
        for d in ds.iter_mut().filter(|d| !d.id.starts_with("review-")) {
            for n in d.notes.iter_mut() {
                if asked == REACTION_LOOKUPS {
                    return;
                }
                asked += 1;
                let Ok(list) = self.http.get_pages(&format!("{repo}/issues/comments/{}/reactions", n.id), 1).await else { continue };
                n.reactions = json::reaction_list(&list, me);
            }
        }
    }

    /// Every comment of the PR's submitted reviews that has any.
    async fn code_comments(&self, repo: &str, number: u64, reviews: &[Value]) -> Result<Vec<Value>, GbError> {
        let mut out = Vec::new();
        for r in reviews.iter().filter(|r| r["comments_count"].as_u64().unwrap_or(0) > 0 && r["state"].as_str() != Some("PENDING")) {
            let Some(id) = r["id"].as_u64() else { continue };
            out.extend(self.http.get_pages(&format!("{repo}/pulls/{number}/reviews/{id}/comments"), 1).await?);
        }
        Ok(out)
    }

    /// Forgejo's reviewers and assignees are logins; GitVolt's are ids (`/users/search?uid=`).
    async fn logins(&self, ids: &[u64]) -> Result<Vec<String>, GbError> {
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let v: Value = self.http.get(&format!("/users/search?uid={id}")).await?.json(&self.host)?;
            let u = v["data"].as_array().and_then(|a| a.iter().find_map(json::user)).ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, format!("{} has no user {id}", self.host)))?;
            out.push(u.username);
        }
        Ok(out)
    }

    async fn label_ids(&self, project: &ForgeProject, names: &[String]) -> Result<Vec<u64>, GbError> {
        let repo = GitHubProvider::repo_url(&project.path)?;
        let all = self.http.get_pages(&format!("{repo}/labels?limit={PER_PAGE}"), LABEL_PAGES).await?;
        json::label_ids(&all, names, &project.path)
    }

    /// The assignees after `change`, as the whole list Forgejo's edit takes.
    async fn change_assignees(&self, project: &ForgeProject, number: u64, change: &PeopleEdit) -> Result<(), GbError> {
        self.http.expire_fresh();
        let pr = self.pull_json(project, number).await?;
        let current = json::users(&pr["assignees"]);
        let ids = change.apply(&current.iter().map(|u| u.id).collect::<Vec<_>>());
        let mut logins = Vec::with_capacity(ids.len());
        for id in ids {
            match current.iter().find(|u| u.id == id) {
                Some(u) => logins.push(u.username.clone()),
                None => logins.extend(self.logins(&[id]).await?),
            }
        }
        let path = format!("{}/pulls/{number}", GitHubProvider::repo_url(&project.path)?);
        self.http.send_json(Method::Patch, &path, &json!({ "assignees": logins })).await?;
        Ok(())
    }

    async fn change_reviewers(&self, project: &ForgeProject, number: u64, change: &PeopleEdit) -> Result<(), GbError> {
        let path = format!("{}/pulls/{number}/requested_reviewers", GitHubProvider::repo_url(&project.path)?);
        if !change.remove.is_empty() {
            self.http.send_json(Method::Delete, &path, &json!({ "reviewers": self.logins(&change.remove).await? })).await?;
        }
        if !change.add.is_empty() {
            self.http.send_json(Method::Post, &path, &json!({ "reviewers": self.logins(&change.add).await? })).await?;
        }
        Ok(())
    }

    /// The create's follow-up calls in order: reviewers, assignees, labels. A failed one is
    /// recorded and doesn't stop the next; an empty one is skipped.
    async fn follow_up(&self, project: &ForgeProject, number: u64, req: &CreateMr, parts: &[CreatePart]) -> Vec<PartFailure> {
        let mut failed = Vec::new();
        for part in [CreatePart::Reviewers, CreatePart::Assignees, CreatePart::Labels] {
            if !parts.contains(&part) {
                continue;
            }
            let done = match part {
                CreatePart::Reviewers if !req.reviewers.is_empty() => self.change_reviewers(project, number, &PeopleEdit { add: req.reviewers.clone(), remove: vec![] }).await,
                CreatePart::Assignees if !req.assignees.is_empty() => self.change_assignees(project, number, &PeopleEdit { add: req.assignees.clone(), remove: vec![] }).await,
                CreatePart::Labels if !req.labels.is_empty() => self.set_labels(project, number, &req.labels, Method::Post).await,
                _ => Ok(()),
            };
            if let Err(e) = done {
                failed.push(PartFailure { part, message: e.message.strip_prefix(&format!("{}: ", self.host)).unwrap_or(&e.message).to_string() });
            }
        }
        failed
    }

    /// Adds (`Post`) or replaces (`Put`) the PR's labels, by name.
    async fn set_labels(&self, project: &ForgeProject, number: u64, names: &[String], how: Method) -> Result<(), GbError> {
        let ids = self.label_ids(project, names).await?;
        let path = format!("{}/issues/{number}/labels", GitHubProvider::repo_url(&project.path)?);
        self.http.send_json(how, &path, &json!({ "labels": ids })).await?;
        Ok(())
    }

    /// `opts` with its branch deletion decided: as asked, else the repository's default
    /// (`default_delete_branch_after_merge`), which Forgejo's merge API doesn't apply by itself.
    async fn deleting_as_set(&self, project: &ForgeProject, opts: &MergeOptions) -> Result<MergeOptions, GbError> {
        let delete = match opts.delete_source_branch {
            Some(d) => d,
            None => self.project_settings(project).await?.delete_source_branch,
        };
        Ok(MergeOptions { delete_source_branch: Some(delete), ..opts.clone() })
    }

    // --- review comments ---
    /// The user's pending review on the PR (Forgejo lists only its author's): its id and the
    /// commit it's on.
    async fn pending_review(&self, repo: &str, number: u64) -> Result<Option<(u64, Option<String>)>, GbError> {
        let me = self.me_soft().await;
        let reviews = self.http.get_pages(&format!("{repo}/pulls/{number}/reviews?limit={PER_PAGE}"), COMMENT_PAGES).await?;
        Ok(reviews
            .iter()
            .find(|r| r["state"].as_str() == Some("PENDING") && me.is_none_or(|m| r["user"]["id"].as_u64() == Some(m)))
            .and_then(|r| Some((r["id"].as_u64()?, crate::github::json::text(&r["commit_id"])))))
    }

    async fn review_comments(&self, repo: &str, number: u64, review: u64) -> Result<Vec<Value>, GbError> {
        self.http.get_pages(&format!("{repo}/pulls/{number}/reviews/{review}/comments"), COMMENT_PAGES).await
    }

    /// A published code comment would take the user's pending review with it (Forgejo files every
    /// code comment of the user's under that review): refused while there's one.
    async fn refuse_beside_pending(&self, repo: &str, number: u64) -> Result<(), GbError> {
        match self.pending_review(repo, number).await? {
            Some(_) => Err(GbError::new(GbErrorKind::InvalidInput, format!("On Forgejo this would publish your pending review on #{number} with it: add it to the review, or submit or discard the review first"))),
            None => Ok(()),
        }
    }
    // --- end review comments ---

    /// Where review thread `root` is, from the last discussions read (or read now).
    async fn thread(&self, project: &ForgeProject, number: u64, root: u64) -> Result<ThreadAt, GbError> {
        let key = (project.path.clone(), number);
        let known = |s: &Self| s.threads.lock().expect("threads poisoned").get(&key).and_then(|m| m.get(&root)).cloned();
        if let Some(at) = known(self) {
            return Ok(at);
        }
        self.discussions(project, number).await?;
        known(self).ok_or_else(|| GbError::new(GbErrorKind::NotFound, format!("Forgejo has no such review thread on #{number}")))
    }
}

/// A conversation comment's (`issue-…`) or code comment's (`thread-…`) URL: both are issue
/// comments to Forgejo. A review's summary (`review-…`) is neither.
pub fn comment_url(repo: &str, note: &NoteRef) -> Result<String, GbError> {
    if !note.discussion.starts_with("issue-") && !note.discussion.starts_with("thread-") {
        return Err(GbError::new(GbErrorKind::InvalidInput, "A review's summary can't be changed here: open it on Forgejo"));
    }
    if note.note.is_empty() || !note.note.bytes().all(|b| b.is_ascii_digit()) {
        return Err(GbError::new(GbErrorKind::InvalidInput, "Forgejo has no such comment"));
    }
    Ok(format!("{repo}/issues/comments/{}", note.note))
}

/// Forgejo's refusals of a merge, said plainly: the head moved, or it can't merge now (405).
pub fn merge_refused(number: u64, e: GbError) -> GbError {
    let lower = e.message.to_ascii_lowercase();
    if lower.contains("out of date") || lower.contains("does not match") || lower.contains("head commit") {
        return GbError::new(GbErrorKind::InvalidInput, format!("#{number} changed since it was loaded: refresh and try again"));
    }
    if e.message.contains("HTTP 405") {
        return GbError::new(GbErrorKind::InvalidInput, format!("Forgejo can't merge #{number} now: refresh to see why"));
    }
    e
}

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

    /// `11.0.1+gitea-1.22.0`.
    fn version(&self) -> ForgeFuture<'_, Option<String>> {
        Box::pin(async move {
            let r = self.http.get("/version").await?;
            Ok(json::text_of(&r.json::<Value>(&self.host)?["version"]))
        })
    }

    fn project<'a>(&'a self, path: &'a str) -> ForgeFuture<'a, Fresh<ForgeProject>> {
        Box::pin(async move {
            let r = self.http.get(&GitHubProvider::repo_url(path)?).await?;
            let p = json::project(&self.host, &r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "repository"))?;
            Ok(Self::fresh(p, &r))
        })
    }

    fn project_settings<'a>(&'a self, project: &'a ForgeProject) -> ForgeFuture<'a, ForgeProjectSettings> {
        Box::pin(async move {
            let r = self.http.get(&GitHubProvider::repo_url(&project.path)?).await?;
            Ok(json::settings(&r.json(&self.host)?))
        })
    }

    fn forks<'a>(&'a self, project: &'a ForgeProject) -> ForgeFuture<'a, Vec<ForgeProject>> {
        Box::pin(async move {
            let path = format!("{}/forks?limit={PER_PAGE}", GitHubProvider::repo_url(&project.path)?);
            let mut forks: Vec<ForgeProject> = self.http.get_pages(&path, FORK_PAGES).await?.iter().filter_map(|v| json::project(&self.host, v)).collect();
            forks.sort_by_key(|f| std::cmp::Reverse(f.updated_at));
            Ok(forks)
        })
    }

    fn forks_page<'a>(&'a self, project: &'a ForgeProject, page: u32, per_page: u32) -> ForgeFuture<'a, ForkPage> {
        Box::pin(async move {
            let path = format!("{}/forks?page={page}&limit={per_page}", GitHubProvider::repo_url(&project.path)?);
            let r = self.http.get(&path).await?;
            let items: Vec<Value> = r.json(&self.host)?;
            Ok(ForkPage { forks: items.iter().filter_map(|v| json::project(&self.host, v)).collect(), next: r.next_page.is_some().then(|| page + 1) })
        })
    }

    /// The host's own avatar paths (or Gravatar's), checked by `avatar_fetch_url`, never with
    /// the token: `own_origin` is the API's, and avatars aren't under it.
    fn avatar_at<'a>(&'a self, url: &'a str) -> Option<ForgeFuture<'a, Option<AvatarPayload>>> {
        let bases = self.avatar_bases();
        let url = avatar_fetch_url(url, &[bases[0].as_str(), bases[1].as_str()])?;
        Some(Box::pin(async move { image_at(&self.http, self.cache.as_deref(), &url, &self.api_base).await }))
    }

    /// Forgejo can't look a picture up by email: only an email → avatar seen in API data (a
    /// user's public email), on the host's own avatar paths, fetched without the token.
    fn avatar_for_email<'a>(&'a self, email: &'a str) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Box::pin(async move {
            let email = email.trim().to_ascii_lowercase();
            let bases = self.avatar_bases();
            let learned = self.learned.lock().expect("learned avatars poisoned").get(&email).cloned();
            let Some(url) = learned.and_then(|u| avatar_fetch_url(&u, &[bases[0].as_str(), bases[1].as_str()])).filter(|u| !is_gravatar_url(u)) else { return Ok(None) };
            if let Some(cache) = &self.cache {
                match cache.lookup(&email) {
                    Lookup::Found(p) => return Ok(Some(p)),
                    Lookup::Missing => return Ok(None),
                    Lookup::Unknown => {}
                }
            }
            Ok(match (self.http.get_image(&url, &self.api_base).await?, &self.cache) {
                (Some((ct, bytes)), Some(cache)) => cache.store_found(&email, &ct, &bytes),
                (Some((ct, bytes)), None) => payload_of(&ct, &bytes),
                (None, Some(cache)) => {
                    cache.store_missing(&email);
                    None
                }
                (None, None) => None,
            })
        })
    }

    /// Only `known_names` (free): the one person seen with exactly that name or login.
    fn avatar_for_name<'a>(&'a self, email: &'a str, name: &'a str) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Box::pin(async move {
            let email = email.trim().to_ascii_lowercase();
            if email.is_empty() {
                return Ok(None);
            }
            if let Some(cache) = &self.cache
                && let Lookup::Found(p) = cache.lookup(&email)
            {
                return Ok(Some(p));
            }
            let NameMatch::One(Some(url)) = self.names.find(name) else { return Ok(None) };
            let bases = self.avatar_bases();
            let Some(url) = avatar_fetch_url(&url, &[bases[0].as_str(), bases[1].as_str()]).filter(|u| !is_gravatar_url(u)) else { return Ok(None) };
            self.learned.lock().expect("learned avatars poisoned").insert(email.clone(), url.clone());
            Ok(match (self.http.get_image(&url, &self.api_base).await?, &self.cache) {
                (Some((ct, bytes)), Some(cache)) => cache.store_found(&email, &ct, &bytes),
                (Some((ct, bytes)), None) => payload_of(&ct, &bytes),
                (None, _) => None,
            })
        })
    }

    fn open_mrs<'a>(&'a self, project: &'a ForgeProject, filter: MrFilter) -> ForgeFuture<'a, Fresh<Vec<ForgeMr>>> {
        Box::pin(self.list_open(project, filter, true))
    }

    fn open_mrs_light<'a>(&'a self, project: &'a ForgeProject, filter: MrFilter) -> ForgeFuture<'a, Fresh<Vec<ForgeMr>>> {
        Box::pin(self.list_open(project, filter, false))
    }

    /// Forgejo's list has no head filter: its open PR from the open list, else its most recently
    /// updated closed one.
    fn mr_for_branch<'a>(&'a self, project: &'a ForgeProject, source: &'a SourceRef) -> ForgeFuture<'a, Fresh<Option<ForgeMr>>> {
        Box::pin(async move {
            let ours = |m: &ForgeMr| m.source_branch == source.branch && m.source_project == source.project;
            let open = self.list_open(project, MrFilter::All, false).await?;
            if let Some(m) = open.value.iter().find(|m| ours(m)).cloned() {
                return Ok(open.map(|_| Some(m)));
            }
            let repo = GitHubProvider::repo_url(&project.path)?;
            let r = self.http.get(&format!("{repo}/pulls?state=closed&sort=recentupdate&limit={PER_PAGE}")).await?;
            let list: Vec<Value> = r.json(&self.host)?;
            Ok(Self::fresh(crate::github::json::pick_for_branch(list.iter().filter_map(json::pr).filter(|m| ours(m)).collect()), &r))
        })
    }

    fn mr_detail<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, Fresh<ForgeMrDetail>> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let r = self.http.get(&format!("{repo}/pulls/{number}")).await?;
            let v: Value = r.json(&self.host)?;
            let reviews = self.http.get_pages(&format!("{repo}/pulls/{number}/reviews?limit={PER_PAGE}"), COMMENT_PAGES).await?;
            let mut mr = json::pr(&v).ok_or_else(|| unreadable(&self.host, "pull request"))?;
            if let Some(sha) = mr.head_sha.clone() {
                mr.pipeline = self.status_soft(project, &sha).await?.0;
            }
            mr.review = json::review(&reviews, &v["requested_reviewers"]);
            mr.auto_merge = self.auto_merge(project, &mr).await;
            let fork = v["head"]["repo"]["full_name"] != v["base"]["repo"]["full_name"];
            let me = if fork { self.me_soft().await } else { None };
            let subscribed = match self.http.get(&format!("{repo}/issues/{number}/subscriptions/check")).await {
                Ok(s) => s.json::<Value>(&self.host).ok().and_then(|w| w["subscribed"].as_bool()),
                Err(_) => None,
            };
            let merged_sha = if mr.state == MrState::Merged { json::text_of(&v["merge_commit_sha"]) } else { None };
            let detail = ForgeMrDetail {
                description: v["body"].as_str().unwrap_or_default().to_string(),
                reviewers: mr.review.reviews.iter().map(|x| x.user.clone()).collect(),
                assignees: json::users(&v["assignees"]),
                merge_status: json::merge_status(&v),
                squash: None,
                delete_source_branch: None,
                // Forgejo says the merge base the diff is from.
                base_sha: json::text_of(&v["merge_base"]).or_else(|| json::text_of(&v["base"]["sha"])),
                subscribed,
                body_html: None,
                update: json::update_offer(&v, me),
                merged_sha,
                mr,
            };
            self.names.learn_detail(&detail);
            Ok(Fresh::new(detail, unix_now()))
        })
    }

    fn discussions<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, Fresh<Vec<ForgeDiscussion>>> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let comments = self.http.get_pages(&format!("{repo}/issues/{number}/comments?limit={PER_PAGE}"), COMMENT_PAGES).await?;
            let reviews = self.http.get_pages(&format!("{repo}/pulls/{number}/reviews?limit={PER_PAGE}"), COMMENT_PAGES).await?;
            let code = self.code_comments(&repo, number, &reviews).await?;
            let (mut ds, at) = json::discussions(&comments, &reviews, &code);
            self.threads.lock().expect("threads poisoned").insert((project.path.clone(), number), at);
            self.fill_reactions(&repo, &mut ds).await;
            self.names.learn_discussions(&ds);
            Ok(Fresh::new(ds, unix_now()))
        })
    }

    /// A review thread (`thread-<root>`) gets a one-comment review on its line, which Forgejo
    /// shows in that thread; anything else goes to the conversation.
    fn reply<'a>(&'a self, project: &'a ForgeProject, number: u64, note: &'a NewNote) -> ForgeFuture<'a, ForgeNote> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let Some(root) = note.discussion.as_deref().and_then(|d| d.strip_prefix("thread-")).and_then(|r| r.parse::<u64>().ok()) else {
                let r = self.http.send_json(Method::Post, &format!("{repo}/issues/{number}/comments"), &json!({ "body": note.body })).await?;
                return json::comment_note(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "comment"));
            };
            let at = self.thread(project, number, root).await?;
            self.refuse_beside_pending(&repo, number).await?;
            let r = self.http.send_json(Method::Post, &format!("{repo}/pulls/{number}/reviews"), &json::thread_reply_body(&at, &note.body)).await?;
            let id = r.json::<Value>(&self.host)?["id"].as_u64().ok_or_else(|| unreadable(&self.host, "review"))?;
            let comments = self.http.get_pages(&format!("{repo}/pulls/{number}/reviews/{id}/comments"), 1).await?;
            comments.first().and_then(json::comment_note).ok_or_else(|| unreadable(&self.host, "review comment"))
        })
    }

    /// The comment's reactions, read first; then the one asked for added or removed, unless it's
    /// so already.
    fn react<'a>(&'a self, project: &'a ForgeProject, _number: u64, note: &'a NoteRef, name: &'a str, on: bool) -> ForgeFuture<'a, Vec<ForgeReaction>> {
        Box::pin(async move {
            let url = format!("{}/reactions", comment_url(&GitHubProvider::repo_url(&project.path)?, note)?);
            let me = self.me().await?;
            let mut list = self.http.get_pages(&url, 1).await?;
            let mine = list.iter().position(|r| r["content"].as_str() == Some(name) && r["user"]["id"].as_u64() == Some(me.id));
            match (on, mine) {
                (true, None) => {
                    let r = self.http.send_json(Method::Post, &url, &json!({ "content": name })).await?;
                    list.push(r.json(&self.host)?);
                }
                (false, Some(i)) => {
                    self.http.send_json(Method::Delete, &url, &json!({ "content": name })).await?;
                    list.remove(i);
                }
                _ => {}
            }
            Ok(json::reaction_list(&list, Some(me.id)))
        })
    }

    fn edit_note<'a>(&'a self, project: &'a ForgeProject, _number: u64, note: &'a NoteRef, body: &'a str) -> ForgeFuture<'a, ForgeNote> {
        Box::pin(async move {
            let r = self.http.send_json(Method::Patch, &comment_url(&GitHubProvider::repo_url(&project.path)?, note)?, &json!({ "body": body })).await?;
            json::comment_note(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "comment"))
        })
    }

    /// A conversation comment only: Forgejo's API answers a code comment's delete without deleting it.
    fn delete_note<'a>(&'a self, project: &'a ForgeProject, _number: u64, note: &'a NoteRef) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            if !note.discussion.starts_with("issue-") {
                return Err(GbError::new(GbErrorKind::InvalidInput, "Forgejo's API can't delete a review comment: delete it on Forgejo"));
            }
            self.http.delete(&comment_url(&GitHubProvider::repo_url(&project.path)?, note)?).await?;
            Ok(())
        })
    }

    fn approve<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            self.review(project, number, &ReviewSubmit { event: ReviewEvent::Approve, body: String::new() }).await?;
            Ok(())
        })
    }

    fn request_changes<'a>(&'a self, project: &'a ForgeProject, number: u64, body: &'a str) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            self.review(project, number, &ReviewSubmit { event: ReviewEvent::RequestChanges, body: body.to_string() }).await?;
            Ok(())
        })
    }

    /// One review: `POST /pulls/{n}/reviews` with the event and its message.
    fn review<'a>(&'a self, project: &'a ForgeProject, number: u64, review: &'a ReviewSubmit) -> ForgeFuture<'a, ReviewOutcome> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            self.http.send_json(Method::Post, &format!("{repo}/pulls/{number}/reviews"), &json::review_body(review)).await?;
            Ok(ReviewOutcome::default())
        })
    }

    /// `PUT` / `DELETE /issues/{n}/subscriptions/{login}`.
    fn set_subscribed<'a>(&'a self, project: &'a ForgeProject, number: u64, on: bool) -> ForgeFuture<'a, bool> {
        Box::pin(async move {
            let me = self.me().await?;
            let path = format!("{}/issues/{number}/subscriptions/{}", GitHubProvider::repo_url(&project.path)?, encode_component(&me.username));
            if on {
                self.http.send_json(Method::Put, &path, &json!({})).await?;
            } else {
                self.http.delete(&path).await?;
            }
            Ok(on)
        })
    }

    /// `pulls/comments/{root}/resolve` (or `unresolve`) on the thread's first comment. A Forgejo
    /// without that API answers 404, as for a comment that's gone: both are said.
    fn resolve<'a>(&'a self, project: &'a ForgeProject, _number: u64, discussion: &'a str, resolved: bool) -> ForgeFuture<'a, ThreadState> {
        Box::pin(async move {
            let root = discussion.strip_prefix("thread-").and_then(|r| r.parse::<u64>().ok()).ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "Only a review thread can be resolved"))?;
            let repo = GitHubProvider::repo_url(&project.path)?;
            let verb = if resolved { "resolve" } else { "unresolve" };
            let r = self.http.send_json(Method::Post, &format!("{repo}/pulls/comments/{root}/{verb}"), &json!({})).await.map_err(|e| {
                if e.kind == GbErrorKind::NotFound {
                    GbError::new(GbErrorKind::NotFound, format!("{} didn't {verb} the thread: its comment is gone, or this Forgejo is older than its API for it", self.host))
                } else {
                    e
                }
            })?;
            Ok(json::thread_state(&r.json(&self.host)?))
        })
    }

    // --- review comments ---
    fn review_diff<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ReviewDiff> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let refs = json::diff_refs(&self.pull_json(project, number).await?).ok_or_else(|| unreadable(&self.host, "pull request"))?;
            let r = self.http.get(&format!("{repo}/pulls/{number}.diff")).await?;
            Ok(ReviewDiff { refs, files: json::review_files(&String::from_utf8_lossy(&r.body)) })
        })
    }

    fn review_drafts<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ReviewDrafts> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let pending = self.pending_review(&repo, number).await?;
            let mut drafts: Vec<ReviewDraft> = match pending {
                Some((id, _)) => self.review_comments(&repo, number, id).await?.iter().filter_map(json::draft).collect(),
                None => Vec::new(),
            };
            let local: Vec<ReviewDraft> = self.drafts.lock().expect("drafts poisoned").get(&(project.path.clone(), number)).map(|l| l.iter().map(json::local_draft).collect()).unwrap_or_default();
            let pending_review = pending.map(|(id, _)| id.to_string()).or_else(|| (!local.is_empty()).then(|| "local".to_string()));
            drafts.extend(local);
            let refs = json::diff_refs(&self.pull_json(project, number).await?);
            Ok(ReviewDrafts { refs, drafts, pending_review, can_draft: true })
        })
    }

    /// Kept here until its review goes (`LocalDraft`): no request.
    fn add_draft<'a>(&'a self, project: &'a ForgeProject, number: u64, comment: &'a NewReviewComment) -> ForgeFuture<'a, ReviewDraft> {
        Box::pin(async move {
            let id = self.next_draft.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let d = LocalDraft { id, anchor: comment.anchor.clone(), body: comment.body.clone(), head: comment.refs.head_sha.clone() };
            let view = json::local_draft(&d);
            self.drafts.lock().expect("drafts poisoned").entry((project.path.clone(), number)).or_default().push(d);
            Ok(view)
        })
    }

    /// A draft kept here changes here; one of a pending review made on the web is its comment.
    fn edit_draft<'a>(&'a self, project: &'a ForgeProject, number: u64, id: &'a str, body: &'a str) -> ForgeFuture<'a, ReviewDraft> {
        Box::pin(async move {
            if let Some(n) = id.strip_prefix("local-").and_then(|n| n.parse::<u64>().ok()) {
                let mut drafts = self.drafts.lock().expect("drafts poisoned");
                let d = drafts.get_mut(&(project.path.clone(), number)).and_then(|l| l.iter_mut().find(|d| d.id == n)).ok_or_else(|| GbError::new(GbErrorKind::NotFound, "That draft is gone"))?;
                d.body = body.to_string();
                return Ok(json::local_draft(d));
            }
            let repo = GitHubProvider::repo_url(&project.path)?;
            let r = self.http.send_json(Method::Patch, &format!("{repo}/issues/comments/{}", encode_component(id)), &json!({ "body": body })).await?;
            let v: Value = r.json(&self.host)?;
            Ok(ReviewDraft { id: id.to_string(), body: v["body"].as_str().unwrap_or(body).to_string(), position: None, reply_to: None })
        })
    }

    /// A draft kept here just goes. One of a pending review made on the web is deleted on the
    /// forge (`DELETE …/reviews/{id}/comments/{comment}`), the review and its other comments kept;
    /// a Forgejo without that API (404 or 405) is said, nothing changed.
    fn delete_draft<'a>(&'a self, project: &'a ForgeProject, number: u64, id: &'a str) -> ForgeFuture<'a, ()> {
        Box::pin(async move {
            if let Some(n) = id.strip_prefix("local-").and_then(|n| n.parse::<u64>().ok()) {
                if let Some(l) = self.drafts.lock().expect("drafts poisoned").get_mut(&(project.path.clone(), number)) {
                    l.retain(|d| d.id != n);
                }
                return Ok(());
            }
            let repo = GitHubProvider::repo_url(&project.path)?;
            let Some((review, _)) = self.pending_review(&repo, number).await? else { return Ok(()) };
            self.http.delete(&format!("{repo}/pulls/{number}/reviews/{review}/comments/{}", encode_component(id))).await.map_err(|e| {
                if e.kind == GbErrorKind::NotFound || e.message.contains("HTTP 405") {
                    GbError::new(GbErrorKind::NotFound, format!("{} didn't delete the comment: it's gone, or this Forgejo can't delete one comment of a pending review. Discard the review, or delete the comment on the web", self.host))
                } else {
                    e
                }
            })?;
            Ok(())
        })
    }

    /// The review with the event, the message and the drafts written against the PR's head, as
    /// one POST (Forgejo files a pending review made on the web under it too); without such
    /// drafts, that pending review is submitted, or else the composer's review goes. Drafts
    /// written against an older head follow, one comment review per head on its commit: Forgejo
    /// places a review's comments on its one `commit_id`, and their lines are that commit's.
    /// Whatever wasn't sent stays.
    fn submit_review<'a>(&'a self, project: &'a ForgeProject, number: u64, review: &'a ReviewSubmit) -> ForgeFuture<'a, SubmitOutcome> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let posted = !review.body.trim().is_empty();
            let key = (project.path.clone(), number);
            let local = self.drafts.lock().expect("drafts poisoned").remove(&key).unwrap_or_default();
            let keep = |left: Vec<LocalDraft>| {
                if !left.is_empty() {
                    self.drafts.lock().expect("drafts poisoned").entry(key.clone()).or_default().splice(0..0, left);
                }
            };
            let head = if local.is_empty() {
                None
            } else {
                match self.pull_json(project, number).await {
                    Ok(v) => crate::github::json::text(&v["head"]["sha"]),
                    Err(e) => {
                        keep(local);
                        return Err(e);
                    }
                }
            };
            let (current, older): (Vec<LocalDraft>, Vec<LocalDraft>) = local.into_iter().partition(|d| head.as_deref() == Some(d.head.as_str()));
            let comments = |ds: &[LocalDraft]| ds.iter().map(|d| json::line_comment(&d.anchor, &d.body)).collect::<Vec<_>>();
            let sent = if !current.is_empty() {
                self.http.send_json(Method::Post, &format!("{repo}/pulls/{number}/reviews"), &json::review_with(review, head.as_deref(), comments(&current))).await.map(|_| ())
            } else {
                match self.pending_review(&repo, number).await {
                    Ok(Some((id, _))) => self.http.send_json(Method::Post, &format!("{repo}/pulls/{number}/reviews/{id}"), &json::review_body(review)).await.map(|_| ()),
                    // Only drafts on older heads, and nothing to say: they're the review.
                    Ok(None) if review.event == ReviewEvent::Comment && !posted && !older.is_empty() => Ok(()),
                    Ok(None) => self.review(project, number, review).await.map(|_| ()),
                    Err(e) => Err(e),
                }
            };
            if let Err(e) = sent {
                keep(current.into_iter().chain(older).collect());
                return Err(e);
            }
            let mut heads: Vec<String> = Vec::new();
            for d in &older {
                if !heads.contains(&d.head) {
                    heads.push(d.head.clone());
                }
            }
            let mut left = older;
            for h in heads {
                let (these, rest): (Vec<LocalDraft>, Vec<LocalDraft>) = left.into_iter().partition(|d| d.head == h);
                let note = ReviewSubmit { event: ReviewEvent::Comment, body: String::new() };
                if let Err(e) = self.http.send_json(Method::Post, &format!("{repo}/pulls/{number}/reviews"), &json::review_with(&note, Some(&h), comments(&these))).await {
                    let n = these.len() + rest.len();
                    keep(these.into_iter().chain(rest).collect());
                    return Err(GbError::new(e.kind, format!("Your review went in, but {n} comment{} written against an older commit didn't, and stay pending: {}", if n == 1 { "" } else { "s" }, e.message)));
                }
                left = rest;
            }
            Ok(SubmitOutcome { body_posted: posted, event_sent: true, ..SubmitOutcome::default() })
        })
    }

    fn discard_review<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, u32> {
        Box::pin(async move {
            let local = self.drafts.lock().expect("drafts poisoned").remove(&(project.path.clone(), number)).map_or(0, |l| l.len() as u32);
            let repo = GitHubProvider::repo_url(&project.path)?;
            let Some((id, _)) = self.pending_review(&repo, number).await? else { return Ok(local) };
            let count = self.review_comments(&repo, number, id).await?.len() as u32;
            self.http.delete(&format!("{repo}/pulls/{number}/reviews/{id}")).await?;
            Ok(local + count)
        })
    }

    /// A one-comment review, published at once: its thread.
    fn comment_now<'a>(&'a self, project: &'a ForgeProject, number: u64, comment: &'a NewReviewComment) -> ForgeFuture<'a, ForgeDiscussion> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            self.refuse_beside_pending(&repo, number).await?;
            let body = json::review_with(&ReviewSubmit { event: ReviewEvent::Comment, body: String::new() }, Some(&comment.refs.head_sha), vec![json::line_comment(&comment.anchor, &comment.body)]);
            let r = self.http.send_json(Method::Post, &format!("{repo}/pulls/{number}/reviews"), &body).await?;
            let id = r.json::<Value>(&self.host)?["id"].as_u64().ok_or_else(|| unreadable(&self.host, "review"))?;
            let comments = self.review_comments(&repo, number, id).await?;
            let (ds, at) = json::discussions(&[], &[], &comments);
            self.threads.lock().expect("threads poisoned").entry((project.path.clone(), number)).or_default().extend(at);
            ds.into_iter().next().ok_or_else(|| unreadable(&self.host, "review comment"))
        })
    }
    // --- end review comments ---

    /// Branch deletion as asked, else as the repository's "delete the branch after merging" says:
    /// Forgejo's API applies that setting only when the merge asks for it (it's the web form's
    /// default), so it's sent explicitly.
    fn merge<'a>(&'a self, project: &'a ForgeProject, number: u64, opts: &'a MergeOptions) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let opts = self.deleting_as_set(project, opts).await?;
            self.http.send_json(Method::Post, &format!("{repo}/pulls/{number}/merge"), &json::merge_body(&opts, false)).await.map_err(|e| merge_refused(number, e))?;
            self.pull(project, number).await
        })
    }

    /// The merge with `merge_when_checks_succeed`: Forgejo merges at once when they have.
    fn set_auto_merge<'a>(&'a self, project: &'a ForgeProject, number: u64, opts: &'a MergeOptions) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let opts = self.deleting_as_set(project, opts).await?;
            self.http.send_json(Method::Post, &format!("{repo}/pulls/{number}/merge"), &json::merge_body(&opts, true)).await.map_err(|e| merge_refused(number, e))?;
            self.pull(project, number).await
        })
    }

    fn cancel_auto_merge<'a>(&'a self, project: &'a ForgeProject, number: u64) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            self.http.delete(&format!("{}/pulls/{number}/merge", GitHubProvider::repo_url(&project.path)?)).await?;
            self.pull(project, number).await
        })
    }

    /// `POST /pulls/{n}/update?style=merge|rebase`, which Forgejo does before it answers. It
    /// takes no expected head: the head is checked just before.
    fn update_branch<'a>(&'a self, project: &'a ForgeProject, number: u64, how: BranchUpdate, expected_sha: Option<&'a str>) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let style = match how {
                BranchUpdate::Merge => "merge",
                BranchUpdate::Rebase => "rebase",
                BranchUpdate::RebaseSkipCi => return Err(GbError::new(GbErrorKind::InvalidInput, "Forgejo can't rebase without running the checks")),
            };
            if let Some(sha) = expected_sha {
                self.http.expire_fresh();
                let now = self.pull_json(project, number).await?;
                if !now["head"]["sha"].as_str().is_some_and(|h| h.eq_ignore_ascii_case(sha)) {
                    return Err(GbError::new(GbErrorKind::InvalidInput, format!("#{number} changed since it was loaded: refresh and try again")));
                }
            }
            let path = format!("{}/pulls/{number}/update?style={style}", GitHubProvider::repo_url(&project.path)?);
            self.http.send_json(Method::Post, &path, &json!({})).await?;
            self.pull(project, number).await
        })
    }

    fn edit<'a>(&'a self, project: &'a ForgeProject, number: u64, edit: &'a MrEdit) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            if let Some(change) = edit.reviewers.as_ref().filter(|c| !c.is_empty()) {
                self.change_reviewers(project, number, change).await?;
            }
            if let Some(change) = edit.assignees.as_ref().filter(|c| !c.is_empty()) {
                self.change_assignees(project, number, change).await?;
            }
            if let Some(labels) = &edit.labels {
                self.set_labels(project, number, labels, Method::Put).await?;
            }
            let mut body = serde_json::Map::new();
            if let Some(t) = &edit.title {
                body.insert("title".into(), t.trim().into());
            }
            if let Some(d) = &edit.description {
                body.insert("body".into(), d.clone().into());
            }
            if !body.is_empty() {
                self.http.send_json(Method::Patch, &format!("{}/pulls/{number}", GitHubProvider::repo_url(&project.path)?), &Value::Object(body)).await?;
            }
            self.pull(project, number).await
        })
    }

    /// A draft is a `WIP:` title to Forgejo: the title gets it, or loses it.
    fn set_draft<'a>(&'a self, project: &'a ForgeProject, number: u64, draft: bool) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            self.http.expire_fresh();
            let v = self.pull_json(project, number).await?;
            let title = v["title"].as_str().ok_or_else(|| unreadable(&self.host, "pull request"))?;
            let next = json::drafted(title, draft);
            if next != title {
                self.http.send_json(Method::Patch, &format!("{}/pulls/{number}", GitHubProvider::repo_url(&project.path)?), &json!({ "title": next })).await?;
            }
            self.pull(project, number).await
        })
    }

    fn create_mr<'a>(&'a self, project: &'a ForgeProject, req: &'a CreateMr) -> ForgeFuture<'a, CreateOutcome> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let r = self.http.send_json(Method::Post, &format!("{repo}/pulls"), &json::create_body(&project.path, req)).await?;
            let mut mr = json::pr(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "pull request"))?;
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

    fn search_users<'a>(&'a self, _project: &'a ForgeProject, query: &'a str) -> ForgeFuture<'a, Vec<ForgeUser>> {
        Box::pin(async move {
            let v: Value = self.http.get(&format!("/users/search?q={}&limit={PEOPLE_SHOWN}", encode_component(query.trim()))).await?.json(&self.host)?;
            let users: Vec<ForgeUser> = json::users(&v["data"]).into_iter().take(PEOPLE_SHOWN).collect();
            self.names.learn_all(&users);
            Ok(users)
        })
    }

    fn labels<'a>(&'a self, project: &'a ForgeProject, query: &'a str) -> ForgeFuture<'a, Vec<ForgeLabel>> {
        Box::pin(async move {
            let repo = GitHubProvider::repo_url(&project.path)?;
            let q = query.trim().to_lowercase();
            let all = self.http.get_pages(&format!("{repo}/labels?limit={PER_PAGE}"), LABEL_PAGES).await?;
            Ok(all.iter().filter_map(json::label).filter(|l| l.name.to_lowercase().contains(&q)).collect())
        })
    }

    /// The first of Forgejo's template candidates the branch has (`FORGEJO_TEMPLATES`): the
    /// root's listing, then those of the candidate directories it has.
    fn mr_templates<'a>(&'a self, project: &'a ForgeProject, branch: &'a str) -> ForgeFuture<'a, Vec<MrTemplate>> {
        Box::pin(async move {
            use gitvolt_core::forge::create::{clip_template, template_name, FORGEJO_TEMPLATES};
            let repo = &GitHubProvider::repo_url(&project.path)?;
            let at = &encode_component(branch);
            let list = |dir: String| async move {
                let path = if dir.is_empty() { format!("{repo}/contents?ref={at}") } else { format!("{repo}/contents/{}?ref={at}", encode_component(&dir)) };
                match self.http.get(&path).await {
                    Ok(r) => r.json::<Vec<Value>>(&self.host),
                    Err(e) if e.kind == GbErrorKind::NotFound => Ok(Vec::new()),
                    Err(e) => Err(e),
                }
            };
            let root = list(String::new()).await?;
            let mut found: Vec<String> = root.iter().filter(|e| e["type"] == "file").filter_map(|e| e["path"].as_str().map(str::to_string)).collect();
            for dir in [".forgejo", ".gitea", ".github"] {
                if root.iter().any(|e| e["type"] == "dir" && e["name"] == dir) {
                    found.extend(list(dir.to_string()).await?.iter().filter(|e| e["type"] == "file").filter_map(|e| e["path"].as_str().map(str::to_string)));
                }
            }
            let Some(path) = FORGEJO_TEMPLATES.iter().find(|c| found.iter().any(|f| f == *c)) else { return Ok(Vec::new()) };
            let v: Value = self.http.get(&format!("{repo}/contents/{}?ref={at}", path.split('/').map(encode_component).collect::<Vec<_>>().join("/"))).await?.json(&self.host)?;
            let Some(bytes) = crate::github::json::try_decode_content(&v) else { return Ok(Vec::new()) };
            Ok(vec![MrTemplate { name: template_name(path), body: clip_template(&bytes), path: path.to_string() }])
        })
    }

    /// Points the PR at `target_branch`: `PATCH …/pulls/{n}` with `base`.
    fn retarget<'a>(&'a self, project: &'a ForgeProject, number: u64, target_branch: &'a str) -> ForgeFuture<'a, ForgeMr> {
        Box::pin(async move {
            let path = format!("{}/pulls/{number}", GitHubProvider::repo_url(&project.path)?);
            let r = self.http.send_json(Method::Patch, &path, &json!({ "base": target_branch })).await?;
            json::pr(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "pull request"))
        })
    }
}

#[cfg(test)]
mod tests;

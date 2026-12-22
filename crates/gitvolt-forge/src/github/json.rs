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
    Some(ForgeUser {
        id,
        name: text(&v["name"]).unwrap_or_else(|| login.clone()),
        avatar_url: text(&v["avatar_url"]),
        web_url: v["html_url"].as_str().unwrap_or_default().to_string(),
        email: text(&v["email"]),
        emails,
        username: login,
    })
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
    ForgeProjectSettings {
        merge_methods,
        squash,
        delete_source_branch: v["delete_branch_on_merge"].as_bool().unwrap_or(false),
    }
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
    let have: Vec<String> = answer["assignees"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|u| u["login"].as_str().map(str::to_lowercase))
        .collect();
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
            reviews: requested
                .into_iter()
                .map(|u| ForgeReview { user: u, state: ReviewState::Pending, submitted_at: None, requested: false })
                .collect(),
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

/// These checks as one pipeline, the worst of them, and how many passed.
fn worst_of(all: Vec<PipelineStatus>, web_url: &str) -> Option<CommitPipeline> {
    let count = |s: PipelineStatus| all.iter().filter(|x| **x == s).count() as u32;
    let (passed, skipped) = (count(PipelineStatus::Success), count(PipelineStatus::Skipped));
    let total = all.len() as u32 - skipped;
    let status = all.into_iter().max_by_key(|s| rank(*s))?;
    Some(CommitPipeline {
        checks: (total > 0).then_some(CheckCount { passed, total }),
        ..ForgePipeline { status, web_url: Some(web_url.to_string()) }.into()
    })
}

/// GraphQL's `statusCheckRollup.contexts` (check runs and statuses) as one pipeline, the
/// worst of them, as `checks` reads REST's. `None`: it has neither.
pub fn rollup(contexts: &Value, web_url: &str) -> Option<CommitPipeline> {
    let mut all: Vec<PipelineStatus> = Vec::new();
    for c in contexts.as_array().into_iter().flatten() {
        all.push(
            match (c["__typename"].as_str(), c["status"].as_str(), c["conclusion"].as_str(), c["state"].as_str()) {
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
            },
        );
    }
    worst_of(all, web_url)
}

/// A commit's check runs (`/check-runs`) and statuses (`/status`) as one pipeline: the
/// worst of them. `None`: it has neither.
pub fn checks(runs: &Value, statuses: &Value, web_url: &str) -> Option<CommitPipeline> {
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
    worst_of(all, web_url)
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
            (None, None) => {
                latest.push(ForgeReview { user: u, state: ReviewState::Commented, submitted_at: at, requested: false })
            }
            (Some(_), None) => {}
        }
    }
    for u in users(requested) {
        match latest.iter_mut().find(|x| x.user.id == u.id) {
            Some(x) => x.state = ReviewState::Pending,
            None => {
                latest.push(ForgeReview { user: u, state: ReviewState::Pending, submitted_at: None, requested: false })
            }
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
    if v["state"].as_str() != Some("open")
        || v["merged"].as_bool() == Some(true)
        || v["mergeable_state"].as_str() == Some("dirty")
    {
        return None;
    }
    let forge_behind = v["mergeable_state"].as_str() == Some("behind");
    let fork = v["head"]["repo"]["full_name"] != v["base"]["repo"]["full_name"];
    let may_push = !fork
        || v["maintainer_can_modify"].as_bool() == Some(true)
        || me.is_none_or(|me| v["user"]["id"].as_u64() == Some(me));
    may_push.then(|| BranchUpdateOffer {
        behind: None,
        forge_behind,
        kinds: vec![BranchUpdate::Merge, BranchUpdate::Rebase],
        in_progress: false,
    })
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
    GITHUB_REACTIONS
        .iter()
        .filter_map(|n| {
            v[*n].as_u64().filter(|c| *c > 0).map(|c| ForgeReaction {
                name: (*n).to_string(),
                count: c as u32,
                mine: false,
                users: Vec::new(),
            })
        })
        .collect()
}

/// One page of `REVIEW_THREADS_QUERY`: each thread's (first comment id, node id, resolved,
/// by whom), and the next page's cursor. `None`: GitHub didn't answer it.
#[allow(clippy::type_complexity)]
pub fn review_threads(answer: &Value) -> Option<(Vec<(u64, String, bool, Option<String>)>, Option<String>)> {
    let threads = &answer["data"]["repository"]["pullRequest"]["reviewThreads"];
    let out = threads["nodes"]
        .as_array()?
        .iter()
        .filter_map(|t| {
            Some((
                t["comments"]["nodes"][0]["databaseId"].as_u64()?,
                text(&t["id"])?,
                t["isResolved"].as_bool() == Some(true),
                text(&t["resolvedBy"]["login"]),
            ))
        })
        .collect();
    let next = (threads["pageInfo"]["hasNextPage"].as_bool() == Some(true))
        .then(|| text(&threads["pageInfo"]["endCursor"]))
        .flatten();
    Some((out, next))
}

/// A comment's reactions (`/reactions`: `content` and `user`), grouped.
pub fn reaction_list(list: &[Value], me: Option<u64>) -> Vec<ForgeReaction> {
    group_reactions(
        list.iter().filter_map(|r| {
            Some((r["content"].as_str()?, r["user"]["id"].as_u64()?, r["user"]["login"].as_str().unwrap_or_default()))
        }),
        me,
        true,
    )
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
    let snippet = if range {
        hunk.and_then(|h| {
            crate::gitlab::json::range_snippet(
                h,
                sided("side", num("original_line")),
                sided("start_side", num("original_start_line")),
            )
        })
    } else {
        None
    };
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
    let one = |id: String, n: ForgeNote| ForgeDiscussion {
        id,
        notes: vec![n],
        resolvable: false,
        resolved: false,
        resolved_by: None,
        resolved_at: None,
    };
    let mut out: Vec<ForgeDiscussion> =
        comments.iter().filter_map(|c| comment_note(c).map(|n| one(format!("issue-{}", n.id), n))).collect();
    for r in reviews {
        let body = r["body"].as_str().unwrap_or_default();
        if body.trim().is_empty() || r["state"].as_str() == Some("PENDING") {
            continue;
        }
        let (Some(id), Some(author)) = (r["id"].as_u64(), user(&r["user"])) else { continue };
        let created_at = r["submitted_at"].as_str().and_then(parse_rfc3339).unwrap_or(0);
        out.push(one(
            format!("review-{id}"),
            ForgeNote {
                id: format!("review-{id}"),
                author,
                body: body.to_string(),
                created_at,
                system: false,
                position: None,
                body_html: text(&r["body_html"]),
                reactions: Vec::new(),
                web_url: text(&r["html_url"]),
            },
        ));
    }
    // A pending review's comments (the user's own, if GitHub lists them) aren't threads yet.
    let pending: HashSet<u64> =
        reviews.iter().filter(|r| r["state"].as_str() == Some("PENDING")).filter_map(|r| r["id"].as_u64()).collect();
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
    let head = if req.source.project == target || owner.is_empty() {
        req.source.branch.clone()
    } else {
        format!("{owner}:{}", req.source.branch)
    };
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
        review: ReviewSummary {
            decision: ReviewDecision::None,
            approvals: 0,
            approvals_required: None,
            reviews: Vec::new(),
        },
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

/// `/pulls/{n}/files`, each with its commentable lines. A changed file without a `patch` (a large
/// one) is `unsent`: GitHub still takes comments on the diff it works out for it (its "Load diff"),
/// so the core works its lines out from the repository.
pub fn review_files(files: &[Value]) -> Vec<ReviewFile> {
    files
        .iter()
        .filter_map(|f| {
            let path = text(&f["filename"])?;
            let patch = f["patch"].as_str();
            Some(ReviewFile {
                old_path: text(&f["previous_filename"]).unwrap_or_else(|| path.clone()),
                lines: patch.map(commentable_lines).unwrap_or_default(),
                too_large: false,
                unsent: patch.is_none() && f["changes"].as_u64().unwrap_or(0) > 0,
                path,
            })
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
    Some(ReviewDraft {
        id: text(&v["node_id"])?,
        body: v["body"].as_str().unwrap_or_default().to_string(),
        position: review_position(v),
        reply_to: v["in_reply_to_id"].as_u64().map(|r| format!("thread-{r}")),
    })
}

/// `addPullRequestReviewThread`'s new thread, as its first comment's draft.
pub fn thread_draft(t: &Value) -> Option<ReviewDraft> {
    let c = &t["comments"]["nodes"][0];
    let num = |k: &str| t[k].as_u64().map(|n| n as u32);
    let sided = |side: &str, n: Option<u32>| if t[side].as_str() == Some("LEFT") { (None, n) } else { (n, None) };
    let (line, old_line) = sided("diffSide", num("line"));
    let (start_line, start_old_line) =
        if num("startLine").is_some() { sided("startDiffSide", num("startLine")) } else { (None, None) };
    let position = DiffPosition {
        path: text(&t["path"])?,
        old_path: None,
        line,
        old_line,
        snippet: None,
        start_line,
        start_old_line,
        head_sha: None,
        outdated: t["isOutdated"].as_bool() == Some(true),
    };
    Some(ReviewDraft {
        id: text(&c["id"])?,
        body: c["body"].as_str().unwrap_or_default().to_string(),
        position: Some(position),
        reply_to: None,
    })
}
// --- end review comments ---

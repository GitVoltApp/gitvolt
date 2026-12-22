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
        owner: text(&v["namespace"]["full_path"])
            .unwrap_or_else(|| path.rsplit_once('/').map(|(o, _)| o.to_string()).unwrap_or_default()),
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
    ForgeProjectSettings {
        merge_methods: vec![method],
        squash,
        delete_source_branch: v["remove_source_branch_after_merge"].as_bool().unwrap_or(false),
    }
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
        "created" | "waiting_for_resource" | "preparing" | "pending" | "scheduled" | "waiting_for_callback" => {
            PipelineStatus::Pending
        }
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

/// What starts a pipeline that says nothing of its commit's CI: a scan or a policy run beside it, a Web IDE terminal,
/// a child of another one. GitLab leaves these out of a commit's status too (`Ci::Pipeline.ci_sources`).
const DANGLING: [&str; 6] = [
    "parent_pipeline",
    "webide",
    "ondemand_dast_scan",
    "ondemand_dast_validation",
    "security_orchestration_policy",
    "container_registry_push",
];

/// `/pipelines` → each commit's pipeline: with several (its branch's, its MR's, a tag's), the last one made, as the
/// commit's own page has it. An older one that changed since (a retry, a manual job) doesn't take its place.
pub fn pipelines_by_sha(v: &Value) -> HashMap<String, CommitPipeline> {
    let mut out: HashMap<String, (u64, CommitPipeline)> = HashMap::new();
    for p in v.as_array().into_iter().flatten() {
        let source = p["source"].as_str();
        if source.is_some_and(|s| DANGLING.contains(&s)) {
            continue;
        }
        let (Some(sha), Some(pl)) = (p["sha"].as_str(), pipeline(p)) else { continue };
        let id = p["id"].as_u64().unwrap_or(0);
        if out.get(sha).is_some_and(|(had, _)| *had >= id) {
            continue;
        }
        let pl = CommitPipeline {
            name: text(&p["name"]),
            source: source.map(|s| s.trim_end_matches("_event").replace('_', " ")),
            at: p["updated_at"].as_str().and_then(parse_rfc3339),
            ..pl.into()
        };
        out.insert(sha.to_string(), (id, pl));
    }
    out.into_iter().map(|(sha, (_, p))| (sha, p)).collect()
}

/// One of `checks::older_query`'s answers, a commit's last pipeline: `None`, it has none.
pub fn older_pipeline(v: &Value, project_url: &str) -> Option<CommitPipeline> {
    let p = &v["nodes"][0];
    let status = pipeline_status(&p["status"].as_str()?.to_ascii_lowercase())?;
    // `gid://gitlab/Ci::Pipeline/123`.
    let id: Option<u64> = p["id"].as_str().and_then(|g| g.rsplit('/').next()).and_then(|n| n.parse().ok());
    let web_url = id.map(|id| format!("{project_url}/-/pipelines/{id}"));
    Some(CommitPipeline {
        at: p["updatedAt"].as_str().and_then(parse_rfc3339),
        ..ForgePipeline { status, web_url }.into()
    })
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
    for (key, field, change) in
        [("reviewer_ids", "reviewers", &edit.reviewers), ("assignee_ids", "assignees", &edit.assignees)]
    {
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
        review: ReviewSummary {
            decision: ReviewDecision::None,
            approvals: 0,
            approvals_required: None,
            reviews: Vec::new(),
        },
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
    let set =
        v["merge_when_pipeline_succeeds"].as_bool() == Some(true) || v["auto_merge_enabled"].as_bool() == Some(true);
    (set && v["state"].as_str() == Some("opened"))
        .then(|| AutoMerge { enabled_by: user(&v["merge_user"]), method: None })
}

/// Every `detailed_merge_status` GitLab documents, each with its own reason in `merge_status`.
/// Anything else (a status newer than this list) shows as GitLab words it.
pub const DETAILED_MERGE_STATUSES: &[&str] = &[
    "mergeable",
    "checking",
    "unchecked",
    "preparing",
    "approvals_syncing",
    "ci_must_pass",
    "ci_still_running",
    "discussions_not_resolved",
    "draft_status",
    "not_approved",
    "requested_changes",
    "conflict",
    "need_rebase",
    "blocked_status",
    "merge_request_blocked",
    "not_open",
    "broken_status",
    "external_status_checks",
    "status_checks_must_pass",
    "jira_association_missing",
    "merge_time",
    "security_policy_violations",
    "policies_denied",
    "locked_paths",
    "locked_lfs_files",
    "title_regex",
    "commits_status",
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
            Some("cannot_be_merged" | "cannot_be_merged_recheck") => {
                blocked("It has conflicts: rebase or merge the target branch first")
            }
            _ => MergeStatus::Checking,
        },
    }
}

/// The approvals (`/approvals`, any tier) and the review decision.
pub fn review(v: &Value, approvals: Option<&Value>) -> ReviewSummary {
    let reviews: Vec<ForgeReview> = approvals
        .map(|a| {
            a["approved_by"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| user(&x["user"]))
                .map(|u| ForgeReview { user: u, state: ReviewState::Approved, submitted_at: None, requested: false })
                .collect()
        })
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
        merged_sha: if v["state"].as_str() == Some("merged") {
            text(&v["merge_commit_sha"]).or_else(|| text(&v["squash_commit_sha"]))
        } else {
            None
        },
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
    let may_push = !fork
        || v["allow_collaboration"].as_bool() == Some(true)
        || me.is_none_or(|me| v["author"]["id"].as_u64() == Some(me));
    may_push.then(|| BranchUpdateOffer {
        behind,
        forge_behind,
        kinds: vec![BranchUpdate::Rebase, BranchUpdate::RebaseSkipCi],
        in_progress,
    })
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
    answer["errors"].as_array().is_none_or(|e| e.is_empty())
        && answer["data"][name].is_object()
        && answer["data"][name]["errors"].as_array().is_none_or(|e| e.is_empty())
}

fn position(v: &Value) -> Option<DiffPosition> {
    let path = text(&v["new_path"]).or_else(|| text(&v["old_path"]))?;
    let old_path = text(&v["old_path"]).filter(|p| *p != path);
    let num = |v: &Value| v.as_u64().map(|n| n as u32);
    let (line, old_line) = (num(&v["new_line"]), num(&v["old_line"]));
    // A multi-line note's `line_range` (it ends at `new_line` / `old_line`); one that starts
    // where it ends is a single line.
    let start = &v["line_range"]["start"];
    let (start_line, start_old_line) =
        Some((num(&start["new_line"]), num(&start["old_line"]))).filter(|s| *s != (line, old_line)).unwrap_or_default();
    Some(DiffPosition {
        path,
        old_path,
        line,
        old_line,
        snippet: None,
        start_line,
        start_old_line,
        head_sha: text(&v["head_sha"]),
        outdated: false,
    })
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
    group_reactions(
        list.iter().filter_map(|a| {
            Some((a["name"].as_str()?, a["user"]["id"].as_u64().or_else(|| gid_number(&a["user"]["id"]))?, who(a)))
        }),
        me,
        false,
    )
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
    let next = (notes["pageInfo"]["hasNextPage"].as_bool() == Some(true))
        .then(|| notes["pageInfo"]["endCursor"].as_str().map(str::to_string))
        .flatten();
    Some((out, next))
}
// --- end comment actions ---

pub fn discussion(v: &Value) -> Option<ForgeDiscussion> {
    let raw = v["notes"].as_array()?;
    let first = raw.first()?;
    let notes: Vec<ForgeNote> = raw.iter().filter_map(note).collect();
    let resolved = first["resolved"].as_bool().unwrap_or(false);
    // Each of a resolved discussion's notes names who resolved it.
    let resolved_by = raw
        .iter()
        .find_map(|n| {
            n["resolved_by"]["name"].as_str().filter(|s| !s.is_empty()).or(n["resolved_by"]["username"].as_str())
        })
        .filter(|_| resolved)
        .map(str::to_string);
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
            let start = |p: Option<&str>, sign: char| {
                p.and_then(|s| s.strip_prefix(sign))
                    .and_then(|s| s.split(',').next())
                    .and_then(|s| s.parse::<u32>().ok())
            };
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
        let diff = diffs
            .iter()
            .find(|d| {
                d["new_path"].as_str() == Some(pos.path.as_str()) || d["old_path"].as_str() == Some(pos.path.as_str())
            })
            .and_then(|d| d["diff"].as_str());
        pos.snippet =
            diff.and_then(|d| range_snippet(d, (pos.line, pos.old_line), (pos.start_line, pos.start_old_line)));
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
    Some(ForgeLabel {
        name: v["name"].as_str()?.to_string(),
        color: text(&v["color"]),
        description: text(&v["description"]),
    })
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
        review: ReviewSummary {
            decision: ReviewDecision::None,
            approvals: 0,
            approvals_required: None,
            reviews: Vec::new(),
        },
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
    Some(DiffRefs {
        base_sha: text(&r["base_sha"])?,
        start_sha: text(&r["start_sha"])?,
        head_sha: text(&r["head_sha"])?,
    })
}

/// The MR's `/diffs`, each file with its commentable lines. Neither `too_large` nor `collapsed`
/// (GitLab 18.4+) comes with a diff: a `too_large` one "cannot be retrieved", so no line takes a
/// comment; a `collapsed` one "can be fetched on request" (the web UI's Expand) and takes them, so
/// it's `unsent` and the core works its lines out from the repository
/// (https://docs.gitlab.com/api/merge_requests/#list-merge-request-diffs).
pub fn review_files(diffs: &[Value]) -> Vec<ReviewFile> {
    diffs
        .iter()
        .filter_map(|d| {
            let path = text(&d["new_path"]).or_else(|| text(&d["old_path"]))?;
            let too_large = d["too_large"].as_bool() == Some(true);
            let unsent = !too_large && d["collapsed"].as_bool() == Some(true);
            let lines = if too_large || unsent {
                Vec::new()
            } else {
                commentable_lines(d["diff"].as_str().unwrap_or_default())
            };
            Some(ReviewFile {
                old_path: text(&d["old_path"]).unwrap_or_else(|| path.clone()),
                lines,
                too_large,
                unsent,
                path,
            })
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
    for (k, v) in [
        ("position_type", "text"),
        ("base_sha", c.refs.base_sha.as_str()),
        ("start_sha", c.refs.start_sha.as_str()),
        ("head_sha", c.refs.head_sha.as_str()),
        ("old_path", a.old_path.as_str()),
        ("new_path", a.path.as_str()),
    ] {
        o.insert(k.into(), v.into());
    }
    put_lines(&mut o, &a.end);
    if let Some(s) = &a.start {
        o.insert(
            "line_range".into(),
            serde_json::json!({ "start": range_end(&a.path, s), "end": range_end(&a.path, &a.end) }),
        );
    }
    Value::Object(o)
}

/// A draft note (`/draft_notes`); one without a usable `position` is on no line.
pub fn draft(v: &Value) -> Option<ReviewDraft> {
    Some(ReviewDraft {
        id: v["id"].as_u64()?.to_string(),
        body: v["note"].as_str().unwrap_or_default().to_string(),
        position: position(&v["position"]),
        reply_to: text(&v["discussion_id"]),
    })
}
// --- end review comments ---

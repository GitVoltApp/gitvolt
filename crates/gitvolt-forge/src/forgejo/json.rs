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
    Some(ForgeUser {
        id,
        name: text(&v["full_name"]).unwrap_or_else(|| login.clone()),
        avatar_url: text(&v["avatar_url"]),
        web_url: v["html_url"].as_str().unwrap_or_default().to_string(),
        emails: email.iter().cloned().collect(),
        email,
        username: login,
    })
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
    if let Some(i) =
        v["default_merge_style"].as_str().and_then(|d| merge_methods.iter().position(|m| style_word(*m) == d))
    {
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
    ForgeProjectSettings {
        merge_methods,
        squash,
        delete_source_branch: v["default_delete_branch_after_merge"].as_bool().unwrap_or(false),
    }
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
        review: ReviewSummary {
            decision: ReviewDecision::None,
            approvals: 0,
            approvals_required: None,
            reviews: Vec::new(),
        },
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
pub fn status(v: &Value, web_url: &str) -> Option<CommitPipeline> {
    let all = v["statuses"].as_array().filter(|a| !a.is_empty())?;
    let count = |states: &[&str]| {
        all.iter().filter(|s| s["status"].as_str().is_some_and(|x| states.contains(&x))).count() as u32
    };
    let total = all.len() as u32 - count(&["skipped"]);
    let status = match v["state"].as_str() {
        Some("success") => PipelineStatus::Success,
        // Finished, with warnings: not a failure.
        Some("warning") => PipelineStatus::Success,
        Some("pending") => PipelineStatus::Pending,
        Some("skipped") => PipelineStatus::Skipped,
        _ => PipelineStatus::Failed,
    };
    Some(CommitPipeline {
        checks: (total > 0).then(|| CheckCount { passed: count(&["success", "warning"]), total }),
        ..ForgePipeline { status, web_url: Some(web_url.to_string()) }.into()
    })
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
            None => {
                latest.push(ForgeReview { user: u, state: ReviewState::Pending, submitted_at: None, requested: false })
            }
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
        Some(false) => {
            blocked("It has conflicts, or Forgejo is still checking: rebase or merge the base branch, or refresh")
        }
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
    let may_push = !fork
        || v["allow_maintainer_edit"].as_bool() == Some(true)
        || me.is_none_or(|me| v["user"]["id"].as_u64() == Some(me));
    may_push.then(|| BranchUpdateOffer {
        behind: None,
        forge_behind: false,
        kinds: vec![BranchUpdate::Merge, BranchUpdate::Rebase],
        in_progress: false,
    })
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
    Some(ThreadAt {
        path: text(&c["path"])?,
        new_line: c["position"].as_u64().unwrap_or(0),
        old_line: c["original_position"].as_u64().unwrap_or(0),
        extra: c["extra_lines_count"].as_u64().unwrap_or(0),
        commit: text(&c["commit_id"]),
    })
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
pub fn discussions(
    comments: &[Value],
    reviews: &[Value],
    code_comments: &[Value],
) -> (Vec<ForgeDiscussion>, HashMap<u64, ThreadAt>) {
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
        if body.trim().is_empty() || matches!(r["state"].as_str(), Some("PENDING" | "REQUEST_REVIEW")) {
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
                body_html: None,
                reactions: Vec::new(),
                web_url: text(&r["html_url"]),
            },
        ));
    }
    let mut sorted: Vec<&Value> = code_comments.iter().collect();
    sorted.sort_by_key(|c| {
        (c["created_at"].as_str().and_then(parse_rfc3339).unwrap_or(0), c["id"].as_u64().unwrap_or(0))
    });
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
    group_reactions(
        list.iter().filter_map(|r| {
            Some((r["content"].as_str()?, r["user"]["id"].as_u64()?, r["user"]["login"].as_str().unwrap_or_default()))
        }),
        me,
        true,
    )
}

pub fn label(v: &Value) -> Option<ForgeLabel> {
    Some(ForgeLabel {
        name: v["name"].as_str()?.to_string(),
        color: v["color"].as_str().and_then(label_color),
        description: text(&v["description"]),
    })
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
    struct File {
        path: String,
        old_path: String,
        hunks: String,
        in_hunks: bool,
    }
    let done = |f: File| ReviewFile {
        lines: gitvolt_core::forge::review::commentable_lines(&f.hunks),
        path: f.path,
        old_path: f.old_path,
        too_large: false,
        unsent: false,
    };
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
    Some(ReviewDraft {
        id: c["id"].as_u64()?.to_string(),
        body: c["body"].as_str().unwrap_or_default().to_string(),
        position: Some(position(&at, c["diff_hunk"].as_str())),
        reply_to: None,
    })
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
    let position = DiffPosition {
        path: a.path.clone(),
        old_path: (a.old_path != a.path).then(|| a.old_path.clone()),
        line,
        old_line,
        snippet: None,
        start_line,
        start_old_line,
        head_sha: Some(d.head.clone()),
        outdated: false,
    };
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
    let method =
        opts.method.unwrap_or(if opts.squash == Some(true) { MergeMethod::Squash } else { MergeMethod::Merge });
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
    let head = if req.source.project == target || owner.is_empty() {
        req.source.branch.clone()
    } else {
        format!("{owner}:{}", req.source.branch)
    };
    serde_json::json!({ "title": drafted(&req.title, req.draft), "head": head, "base": req.target_branch, "body": req.description })
}

/// The auto-merge the issue timeline says is scheduled now: its last schedule, unless a
/// cancel came after it.
pub fn auto_merge(timeline: &[Value]) -> Option<AutoMerge> {
    merge_schedule(timeline).flatten()
}

/// The newest schedule or cancel among `events`: `Some(None)` cancelled, `None` neither there.
pub fn merge_schedule(events: &[Value]) -> Option<Option<AutoMerge>> {
    let last = events
        .iter()
        .rev()
        .find(|e| matches!(e["type"].as_str(), Some("pull_scheduled_merge" | "pull_cancel_scheduled_merge")))?;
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
        .map(|n| {
            labels
                .iter()
                .find(|l| l["name"].as_str() == Some(n.as_str()))
                .and_then(|l| l["id"].as_u64())
                .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, format!("{path} has no label {n}")))
        })
        .collect()
}

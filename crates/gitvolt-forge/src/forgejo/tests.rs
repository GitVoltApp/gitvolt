use super::{ForgejoProvider, LocalDraft, ThreadAt, json};
use crate::test_server::{Canned, TestServer};
use gitvolt_core::forge::*;
use serde_json::Value;
use std::sync::{Arc, Mutex};

const T0: &str = "2026-10-01T08:00:00Z";
const T1: &str = "2026-10-02T08:00:00Z";
const T2: &str = "2026-10-03T08:00:00Z";
const WEB: &str = "https://forgejo.example.org";

fn user(id: u64, login: &str) -> Value {
    json!({"id": id, "login": login, "full_name": "", "avatar_url": format!("{WEB}/avatars/{login}"), "html_url": format!("{WEB}/{login}")})
}

fn repo_json() -> Value {
    json!({"id": 9, "name": "widget", "full_name": "ada/widget", "owner": user(1, "ada"), "html_url": format!("{WEB}/ada/widget"), "default_branch": "main",
        "clone_url": format!("{WEB}/ada/widget.git"), "ssh_url": "git@forgejo.example.org:ada/widget.git", "fork": false, "parent": null, "archived": false, "updated_at": T1,
        "allow_merge_commits": true, "allow_rebase": true, "allow_rebase_explicit": false, "allow_squash_merge": true, "allow_fast_forward_only_merge": true,
        "default_merge_style": "squash", "default_delete_branch_after_merge": true})
}

fn pr_json(number: u64) -> Value {
    let (title, head, sha, author) = match number {
        4 => ("WIP: Spin faster", "spin", "def456", user(2, "grace")),
        5 => ("WIP: New thing", "feature", "abc999", user(1, "ada")),
        2 => ("Old work", "old", "aaa111", user(1, "ada")),
        _ => ("Add the widget", "feature", "abc123", user(1, "ada")),
    };
    json!({"id": 100 + number, "number": number, "title": title, "body": "It spins.", "state": if number == 2 { "closed" } else { "open" }, "merged": false, "merged_at": null,
        "user": author, "labels": [{"id": 7, "name": "bug", "color": "ee0701"}], "assignees": [user(1, "ada")], "requested_reviewers": [user(3, "joan")],
        "head": {"ref": head, "sha": sha, "repo": {"full_name": "ada/widget"}}, "base": {"ref": "main", "sha": "base111", "repo": {"full_name": "ada/widget"}},
        "merge_base": "base000", "mergeable": true, "html_url": format!("{WEB}/ada/widget/pulls/{number}"), "updated_at": T1})
}

fn code(id: u64, login_id: u64, path: &str, new_line: u64, old_line: u64, at: &str, resolver: Value) -> Value {
    let login = if login_id == 1 { "ada" } else { "grace" };
    json!({"id": id, "body": format!("c{id}"), "user": user(login_id, login), "resolver": resolver, "path": path, "position": new_line, "original_position": old_line,
        "commit_id": "abc123", "diff_hunk": "@@ -1 +1,2 @@\n a\n+b", "created_at": at, "html_url": format!("{WEB}/ada/widget/pulls/3#issuecomment-{id}")})
}

/// A PR diff with a change, a rename, a new file and a binary one.
const DIFF: &str = "diff --git a/src/lib.rs b/src/lib.rs\nindex 1..2 100644\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n keep\n-old\n+new\ndiff --git a/docs/a b.md b/docs/c d.md\nsimilarity index 90%\nrename from docs/a b.md\nrename to docs/c d.md\n--- a/docs/a b.md\n+++ b/docs/c d.md\n@@ -3 +3 @@\n-x\n+y\ndiff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+hello\ndiff --git a/logo.png b/logo.png\nBinary files a/logo.png and b/logo.png differ\n";

/// Forgejo as far as these tests ask, for the repository `ada/widget`; `pending`: the user
/// (ada) has a pending review (13) on #3.
fn answer(line: &str, base: &str, pending: bool) -> Canned {
    let (method, path) = line.split_once(' ').unwrap_or_default();
    let path = path.trim_end().trim_end_matches(" http/1.1");
    let path = path.strip_prefix("/api/v1").unwrap_or(path);
    let r = "/repos/ada/widget";
    let j = |v: Value| Canned::json(200, &v.to_string());
    let pull = |p: &str| p.strip_prefix(&format!("{r}/pulls/")).and_then(|n| n.parse::<u64>().ok());
    match (method, path) {
        ("get", "/user") => j(user(1, "ada")),
        ("get", "/version") => j(json!({"version": "11.0.1+gitea-1.22.0"})),
        ("get", p) if p == r => j(repo_json()),
        ("get", p) if p == format!("{r}/pulls?state=open&sort=recentupdate&limit=50") => j(json!([pr_json(3)])).header("Link", &format!("<{base}{r}/pulls?state=open&sort=recentupdate&limit=50&page=2>; rel=\"next\"")),
        ("get", p) if p == format!("{r}/pulls?state=open&sort=recentupdate&limit=50&page=2") => j(json!([pr_json(4)])),
        ("get", p) if p == format!("{r}/pulls?state=closed&sort=recentupdate&limit=50") => j(json!([pr_json(2)])),
        ("get", p) if p == format!("{r}/commits/abc123/status") => j(json!({"state": "pending", "statuses": [{"status": "pending", "context": "ci"}]})),
        ("get", p) if p.starts_with(&format!("{r}/commits/")) => j(json!({"state": "", "statuses": []})),
        ("post", p) if p == format!("{r}/pulls/comments/21/resolve") => j(json!({"id": 21, "resolver": user(1, "ada")})),
        ("post", p) if p == format!("{r}/pulls/comments/21/unresolve") => j(json!({"id": 21, "resolver": null})),
        ("post", p) if p == format!("{r}/pulls/comments/99/resolve") => Canned::json(404, r#"{"message": "Not Found"}"#),
        ("get", p) if p == format!("{r}/pulls/3.diff") => Canned { status: 200, headers: vec![("Content-Type".into(), "text/plain".into())], body: DIFF.as_bytes().to_vec() },
        ("get", p) if pull(p).is_some() => j(pr_json(pull(p).unwrap())),
        ("patch", p) if pull(p).is_some() => j(pr_json(pull(p).unwrap())),
        ("get", p) if p == format!("{r}/pulls/3/reviews?limit=50") => {
            let mut list = vec![
                json!({"id": 11, "user": user(2, "grace"), "state": "REQUEST_CHANGES", "body": "Needs tests", "comments_count": 2, "submitted_at": T1, "html_url": format!("{WEB}/ada/widget/pulls/3#r11")}),
                json!({"id": 12, "user": user(1, "ada"), "state": "COMMENT", "body": "", "comments_count": 1, "submitted_at": T2}),
            ];
            list.extend(pending.then(|| json!({"id": 13, "user": user(1, "ada"), "state": "PENDING", "body": "", "comments_count": 2, "commit_id": "abc100"})));
            j(Value::Array(list))
        }
        ("get", p) if p == format!("{r}/pulls/3/reviews/13/comments") => j(json!([code(41, 1, "src/lib.rs", 2, 0, T2, Value::Null), code(42, 1, "README.md", 0, 3, T2, Value::Null)])),
        ("get", p) if p == format!("{r}/pulls/3/reviews/11/comments") => j(json!([code(21, 2, "src/lib.rs", 12, 0, T1, Value::Null), code(22, 2, "README.md", 0, 3, T1, user(1, "ada"))])),
        ("get", p) if p == format!("{r}/pulls/3/reviews/12/comments") => j(json!([code(23, 1, "src/lib.rs", 12, 0, T2, Value::Null)])),
        ("get", p) if p == format!("{r}/pulls/3/reviews/14/comments") => j(json!([code(24, 1, "src/lib.rs", 12, 0, T2, Value::Null)])),
        ("post", p) if p == format!("{r}/pulls/3/reviews") => j(json!({"id": 14})),
        ("get", p) if p == format!("{r}/issues/3/comments?limit=50") => j(json!([{"id": 31, "user": user(1, "ada"), "body": "Looks fine", "created_at": T0, "html_url": format!("{WEB}/ada/widget/pulls/3#issuecomment-31")}])),
        ("get", p) if p == format!("{r}/issues/comments/31/reactions") => j(json!([{"content": "+1", "user": user(1, "ada")}, {"content": "heart", "user": user(2, "grace")}])),
        ("get", p) if p.starts_with(&format!("{r}/issues/comments/")) && p.ends_with("/reactions") => j(json!([])),
        ("post", p) if p.ends_with("/reactions") => j(json!({"content": "rocket", "user": user(1, "ada")})),
        ("patch", p) if p == format!("{r}/issues/comments/31") => j(json!({"id": 31, "user": user(1, "ada"), "body": "Edited", "created_at": T0})),
        ("post", p) if p == format!("{r}/issues/3/comments") => j(json!({"id": 32, "user": user(1, "ada"), "body": "Hi", "created_at": T2})),
        // #3's timeline has three pages: an old schedule and its cancel first, the newest
        // schedule on the last.
        ("get", p) if p == format!("{r}/issues/3/timeline?limit=50&page=1") => j(json!([{"type": "pull_scheduled_merge", "user": user(1, "ada")}, {"type": "pull_cancel_scheduled_merge", "user": user(1, "ada")}]))
            .header("Link", &format!("<{base}{r}/issues/3/timeline?limit=50&page=2>; rel=\"next\", <{base}{r}/issues/3/timeline?limit=50&page=3>; rel=\"last\"")),
        ("get", p) if p == format!("{r}/issues/3/timeline?limit=50&page=2") => j(json!([{"type": "comment", "user": user(1, "ada")}])),
        ("get", p) if p == format!("{r}/issues/3/timeline?limit=50&page=3") => j(json!([{"type": "comment", "user": user(1, "ada")}, {"type": "pull_scheduled_merge", "user": user(2, "grace")}])),
        ("get", p) if p.ends_with("/timeline?limit=50&page=1") => j(json!([])),
        ("delete", p) if p == format!("{r}/pulls/3/reviews/13/comments/99") => Canned::json(405, r#"{"message": "Method Not Allowed"}"#),
        ("get", p) if p == format!("{r}/issues/3/subscriptions/check") => j(json!({"subscribed": true})),
        ("get", p) if p == format!("{r}/labels?limit=50") => j(json!([{"id": 7, "name": "bug", "color": "ee0701"}, {"id": 8, "name": "docs", "color": "#0075CA", "description": "Words"}])),
        ("get", "/users/search?uid=2") => j(json!({"ok": true, "data": [user(2, "grace")]})),
        ("get", "/users/search?uid=3") => j(json!({"ok": true, "data": [user(3, "joan")]})),
        ("get", "/users/search?q=gr&limit=20") => j(json!({"ok": true, "data": [user(2, "grace")]})),
        ("post", p) if p == format!("{r}/pulls") => Canned::json(201, &pr_json(5).to_string()),
        ("get", p) if p == format!("{r}/contents?ref=main") => j(json!([{"name": ".forgejo", "path": ".forgejo", "type": "dir"}, {"name": "README.md", "path": "README.md", "type": "file"}])),
        ("get", p) if p == format!("{r}/contents/.forgejo?ref=main") => j(json!([{"name": "pull_request_template.md", "path": ".forgejo/pull_request_template.md", "type": "file"}])),
        ("get", p) if p == format!("{r}/contents/.forgejo/pull_request_template.md?ref=main") => j(json!({"content": "IyMgV2h5DQo=", "encoding": "base64"})),
        ("get", p) if p == format!("{r}/forks?page=1&limit=2") => j(json!([repo_json()])).header("Link", &format!("<{base}{r}/forks?page=2&limit=2>; rel=\"next\"")),
        ("get", p) if p.starts_with("/avatars/") => Canned::json(404, "{}"),
        ("post" | "put" | "delete", _) => Canned::json(200, ""),
        _ => Canned::json(404, r#"{"message": "Not Found"}"#),
    }
}

fn served() -> (TestServer, ForgejoProvider, ForgeProject) {
    served_with(true)
}

fn served_with(pending: bool) -> (TestServer, ForgejoProvider, ForgeProject) {
    let base = Arc::new(Mutex::new(String::new()));
    let b = base.clone();
    let s =
        TestServer::start(move |_, head| answer(head.lines().next().unwrap_or_default(), &b.lock().unwrap(), pending));
    *base.lock().unwrap() = format!("{}/api/v1", s.base);
    let ep = crate::endpoints::HostEndpoints { api: format!("{}/api/v1", s.base), web: s.base.clone(), avatars: None };
    let p = ForgejoProvider::new(
        "forgejo.example.org",
        &ep,
        gitvolt_core::redact::Secret::new("FAKE-forgejo-test-token"),
        None,
    );
    let project = json::project("forgejo.example.org", &repo_json()).unwrap();
    (s, p, project)
}

/// Each request's method and path below the API (`/api/v1`).
fn lines(s: &TestServer) -> Vec<String> {
    s.heads
        .lock()
        .unwrap()
        .iter()
        .map(|h| {
            h.lines().next().unwrap_or_default().trim_end().trim_end_matches(" http/1.1").replacen(" /api/v1/", " /", 1)
        })
        .collect()
}

/// The writes sent (not GETs), each with its body.
fn writes(s: &TestServer) -> Vec<(String, String)> {
    let bodies = s.bodies.lock().unwrap().clone();
    lines(s).into_iter().zip(bodies).filter(|(l, _)| !l.starts_with("get ")).collect()
}

fn body(b: &str) -> Value {
    serde_json::from_str(b).unwrap_or(Value::Null)
}

#[test]
fn normalizes_a_user_and_a_repository_with_its_parent() {
    let u = json::user(&json!({"id": 2, "login": "grace", "full_name": "Grace", "email": "grace@example.com", "avatar_url": format!("{WEB}/avatars/g")})).unwrap();
    assert_eq!(
        (u.name.as_str(), u.emails.clone(), u.avatar_url.as_deref()),
        ("Grace", vec!["grace@example.com".to_string()], Some("https://forgejo.example.org/avatars/g"))
    );
    assert_eq!(json::user(&json!({"id": -1, "login": "Ghost"})).unwrap().id, 0, "a deleted user");
    let mut fork = repo_json();
    fork["fork"] = true.into();
    fork["parent"] = json!({"full_name": "upstream/widget"});
    let p = json::project("forgejo.example.org", &fork).unwrap();
    assert_eq!(
        (p.kind, p.path.as_str(), p.owner.as_str(), p.fork_of.as_deref(), p.default_branch.as_deref()),
        (ForgeKind::Forgejo, "ada/widget", "ada", Some("upstream/widget"), Some("main"))
    );
    assert_eq!(
        (p.clone_ssh.as_str(), p.owner_avatar_url.as_deref(), p.updated_at),
        (
            "git@forgejo.example.org:ada/widget.git",
            Some("https://forgejo.example.org/avatars/ada"),
            Some(1_790_928_000)
        )
    );
    let mut empty = repo_json();
    empty["empty"] = true.into();
    assert_eq!(json::project("forgejo.example.org", &empty).unwrap().default_branch, None);
}

#[test]
fn settings_list_the_allowed_styles_with_the_default_first() {
    let s = json::settings(&repo_json());
    assert_eq!(
        s,
        ForgeProjectSettings {
            merge_methods: vec![MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase, MergeMethod::FastForward],
            squash: SquashOption::DefaultOff,
            delete_source_branch: true
        }
    );
    let only = json::settings(
        &json!({"allow_merge_commits": false, "allow_rebase": false, "allow_rebase_explicit": false, "allow_squash_merge": true}),
    );
    assert_eq!((only.merge_methods, only.squash), (vec![MergeMethod::Squash], SquashOption::Always));
    assert_eq!(
        json::settings(&json!({})).merge_methods,
        [MergeMethod::Merge, MergeMethod::Rebase, MergeMethod::SemiLinear, MergeMethod::Squash],
        "Forgejo's defaults"
    );
}

#[test]
fn a_wip_title_is_a_draft_and_drafting_adds_or_takes_the_prefix() {
    let m = json::pr(&pr_json(3)).unwrap();
    assert_eq!(
        (m.number, m.state, m.source_branch.as_str(), m.target_project.as_str(), m.conflicts),
        (3, MrState::Open, "feature", "ada/widget", Some(false))
    );
    assert_eq!(
        (m.labels.clone(), m.label_colors.get("bug").map(String::as_str)),
        (vec!["bug".to_string()], Some("#ee0701"))
    );
    assert_eq!(
        (m.review.decision, m.review.reviews.len()),
        (ReviewDecision::None, 0),
        "requested_reviewers says nothing of who is still asked"
    );
    let d = json::pr(&pr_json(4)).unwrap();
    assert_eq!((d.state, d.conflicts), (MrState::Draft, None));
    let mut flagged = pr_json(3);
    flagged["draft"] = true.into();
    assert_eq!(json::pr(&flagged).unwrap().state, MrState::Draft, "a newer Forgejo's `draft`");
    assert_eq!(json::pr(&pr_json(2)).unwrap().state, MrState::Closed);
    assert!(json::wip_title("[wip] x") && json::wip_title("  WIP: x") && !json::wip_title("Wipe it"));
    assert_eq!(json::drafted("Add it", true), "WIP: Add it");
    assert_eq!(json::drafted("[WIP] wip: Add it", false), "Add it");
    assert_eq!(json::drafted("WIP: Add it", true), "WIP: Add it");
}

#[test]
fn a_commits_combined_status_is_its_pipeline() {
    let p =
        |state: &str| json::status(&json!({"state": state, "statuses": [{"status": state}]}), "u").map(|p| p.status);
    assert_eq!(p("success"), Some(PipelineStatus::Success));
    assert_eq!(p("pending"), Some(PipelineStatus::Pending));
    assert_eq!(p("failure"), Some(PipelineStatus::Failed));
    assert_eq!(p("error"), Some(PipelineStatus::Failed));
    assert_eq!(p("warning"), Some(PipelineStatus::Success));
    assert_eq!(json::status(&json!({"state": "", "statuses": []}), "u"), None);
    assert_eq!(json::status(&json!({"state": "success", "statuses": null}), "u"), None);
}

#[test]
fn the_latest_decisive_review_per_user_decides() {
    let r = |id: u64, login: &str, state: &str| json!({"user": user(id, login), "state": state, "submitted_at": T1});
    let s = json::review(
        &[
            r(2, "grace", "REQUEST_CHANGES"),
            r(2, "grace", "COMMENT"),
            r(2, "grace", "APPROVED"),
            r(1, "ada", "COMMENT"),
        ],
        &json!([user(3, "joan")]),
    );
    assert_eq!((s.decision, s.approvals), (ReviewDecision::Approved, 1));
    assert_eq!(
        s.reviews.iter().map(|x| (x.user.username.as_str(), x.state)).collect::<Vec<_>>(),
        [("grace", ReviewState::Approved), ("ada", ReviewState::Commented), ("joan", ReviewState::Pending)]
    );
    let gone = |id: u64, login: &str, state: &str| {
        let mut v = r(id, login, state);
        v["dismissed"] = true.into();
        v
    };
    assert_eq!(json::review(&[gone(2, "grace", "APPROVED")], &Value::Null).decision, ReviewDecision::None);
    assert_eq!(
        json::review(&[r(2, "grace", "APPROVED"), r(2, "grace", "REQUEST_REVIEW")], &Value::Null).decision,
        ReviewDecision::ReviewRequired,
        "asked again"
    );
    assert_eq!(
        json::review(&[r(2, "grace", "REQUEST_CHANGES"), r(1, "ada", "PENDING")], &json!([])).decision,
        ReviewDecision::ChangesRequested
    );

    let states = |s: ReviewSummary| (s.decision, s.reviews.iter().map(|x| (x.state, x.requested)).collect::<Vec<_>>());
    let joan = json!([user(3, "joan")]);
    // A comment after the request shows; the request stays open.
    assert_eq!(
        states(json::review(&[r(3, "joan", "REQUEST_REVIEW"), r(3, "joan", "COMMENT")], &joan)),
        (ReviewDecision::ReviewRequired, vec![(ReviewState::Commented, true)])
    );
    assert_eq!(
        states(json::review(
            &[r(3, "joan", "APPROVED"), r(3, "joan", "REQUEST_REVIEW"), r(3, "joan", "COMMENT")],
            &joan
        )),
        (ReviewDecision::ReviewRequired, vec![(ReviewState::Commented, true)])
    );
    assert_eq!(
        states(json::review(&[r(3, "joan", "COMMENT"), r(3, "joan", "REQUEST_REVIEW")], &joan)),
        (ReviewDecision::ReviewRequired, vec![(ReviewState::Pending, false)])
    );
    // An approval answers it; Forgejo still lists joan.
    assert_eq!(
        states(json::review(
            &[r(3, "joan", "REQUEST_REVIEW"), r(3, "joan", "COMMENT"), r(3, "joan", "APPROVED")],
            &joan
        )),
        (ReviewDecision::Approved, vec![(ReviewState::Approved, false)])
    );
    assert_eq!(
        states(json::review(
            &[gone(3, "joan", "REQUEST_CHANGES"), r(9, "bot", "PENDING"), r(3, "joan", "APPROVED")],
            &joan
        )),
        (ReviewDecision::Approved, vec![(ReviewState::Approved, false)])
    );
    // Listed with no request here: asked after anything joan did, a dismissed approval or a comment.
    assert_eq!(
        states(json::review(&[gone(3, "joan", "APPROVED")], &joan)),
        (ReviewDecision::ReviewRequired, vec![(ReviewState::Pending, false)])
    );
    assert_eq!(
        states(json::review(&[r(3, "joan", "COMMENT"), gone(3, "joan", "APPROVED")], &joan)),
        (ReviewDecision::ReviewRequired, vec![(ReviewState::Pending, false)])
    );
    // Not listed: a dismissed approval leaves the comment before it.
    let s = json::review(&[r(3, "joan", "COMMENT"), gone(3, "joan", "APPROVED")], &Value::Null);
    assert_eq!(
        (s.decision, s.reviews[0].state, s.reviews[0].submitted_at.is_some()),
        (ReviewDecision::None, ReviewState::Commented, true)
    );
}

#[test]
fn mergeability_and_the_update_offer_say_why_not() {
    let with = |extra: Value| {
        let mut v = pr_json(3);
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        v
    };
    assert_eq!(json::merge_status(&pr_json(3)), MergeStatus::Mergeable);
    assert_eq!(
        json::merge_status(&pr_json(4)),
        MergeStatus::Blocked { reason: "Mark it ready first: it's a draft".into() }
    );
    assert!(
        matches!(json::merge_status(&with(json!({"mergeable": false}))), MergeStatus::Blocked { reason } if reason.starts_with("It has conflicts"))
    );
    assert_eq!(
        json::merge_status(&with(json!({"state": "closed", "merged": true}))),
        MergeStatus::Blocked { reason: "It's merged already".into() }
    );
    assert_eq!(json::update_offer(&pr_json(3), None).unwrap().kinds, [BranchUpdate::Merge, BranchUpdate::Rebase]);
    let fork = with(json!({"head": {"ref": "feature", "sha": "abc123", "repo": {"full_name": "grace/widget"}}}));
    assert!(json::update_offer(&fork, Some(2)).is_none(), "someone else's fork");
    assert!(json::update_offer(&fork, Some(1)).is_some(), "the author's own");
    let mut open = fork.clone();
    open["allow_maintainer_edit"] = true.into();
    assert!(json::update_offer(&open, Some(2)).is_some());
    assert!(json::update_offer(&pr_json(2), None).is_none(), "closed");
}

#[test]
fn code_comments_thread_by_file_and_line_with_the_conversation_and_review_summaries() {
    let comments = [json!({"id": 31, "user": user(1, "ada"), "body": "Looks fine", "created_at": T0})];
    let reviews = [
        json!({"id": 11, "user": user(2, "grace"), "state": "REQUEST_CHANGES", "body": "Needs tests", "submitted_at": T1}),
        json!({"id": 13, "user": user(1, "ada"), "state": "PENDING", "body": "Draft"}),
    ];
    let code = [
        code(23, 1, "src/lib.rs", 12, 0, T2, Value::Null),
        code(21, 2, "src/lib.rs", 12, 0, T1, Value::Null),
        code(22, 2, "README.md", 0, 3, T1, user(1, "ada")),
    ];
    let (ds, at) = json::discussions(&comments, &reviews, &code);
    assert_eq!(
        ds.iter().map(|d| (d.id.as_str(), d.notes.len())).collect::<Vec<_>>(),
        [("issue-31", 1), ("review-11", 1), ("thread-21", 2), ("thread-22", 1)]
    );
    let p = ds[2].notes[0].position.clone().unwrap();
    assert_eq!(
        (p.path.as_str(), p.line, p.old_line, p.snippet.as_deref()),
        ("src/lib.rs", Some(12), None, Some(" a\n+b"))
    );
    assert_eq!(ds[3].notes[0].position.as_ref().map(|p| (p.line, p.old_line)), Some((None, Some(3))));
    assert_eq!(
        (ds[2].resolved, ds[3].resolved, ds[3].resolved_by.as_deref(), ds[3].resolvable),
        (false, true, Some("ada"), true)
    );
    assert_eq!(
        at[&21],
        ThreadAt { path: "src/lib.rs".into(), new_line: 12, old_line: 0, extra: 0, commit: Some("abc123".into()) }
    );
    assert_eq!(ds[0].notes[0].web_url, None);
}

#[test]
fn bodies_carry_forgejos_words() {
    let opts = MergeOptions {
        method: Some(MergeMethod::SemiLinear),
        expected_sha: Some("abc".into()),
        delete_source_branch: Some(false),
        squash: None,
    };
    assert_eq!(
        json::merge_body(&opts, false),
        json!({"Do": "rebase-merge", "head_commit_id": "abc", "delete_branch_after_merge": false})
    );
    assert_eq!(
        json::merge_body(&MergeOptions { squash: Some(true), ..Default::default() }, true),
        json!({"Do": "squash", "merge_when_checks_succeed": true})
    );
    assert_eq!(
        json::merge_body(&MergeOptions { method: Some(MergeMethod::FastForward), ..Default::default() }, false),
        json!({"Do": "fast-forward-only"})
    );
    assert_eq!(
        json::review_body(&ReviewSubmit { event: ReviewEvent::Approve, body: " ".into() }),
        json!({"event": "APPROVED"})
    );
    let req = |source: &str| CreateMr {
        source: SourceRef { project: source.into(), branch: "feature".into() },
        target_branch: "main".into(),
        title: " Add it ".into(),
        description: "Why.".into(),
        draft: false,
        reviewers: vec![],
        assignees: vec![],
        labels: vec![],
        squash: None,
        delete_source_branch: None,
    };
    assert_eq!(
        json::create_body("ada/widget", &req("ada/widget")),
        json!({"title": "Add it", "head": "feature", "base": "main", "body": "Why."})
    );
    assert_eq!(
        json::create_body("ada/widget", &CreateMr { draft: true, ..req("grace/widget") })["head"],
        "grace:feature"
    );
    assert_eq!(
        json::create_body("ada/widget", &CreateMr { draft: true, ..req("grace/widget") })["title"],
        "WIP: Add it"
    );
}

#[test]
fn the_timeline_says_whether_an_auto_merge_is_scheduled() {
    let e = |t: &str| json!({"type": t, "user": user(2, "grace")});
    assert_eq!(
        json::auto_merge(&[e("pull_scheduled_merge"), e("comment")]).and_then(|a| a.enabled_by).map(|u| u.username),
        Some("grace".into())
    );
    assert_eq!(json::auto_merge(&[e("pull_scheduled_merge"), e("pull_cancel_scheduled_merge")]), None);
    assert_eq!(json::auto_merge(&[e("comment")]), None);
}

#[tokio::test]
async fn identity_version_and_the_repository() {
    let (s, p, project) = served();
    let check = p.check_token().await.unwrap();
    assert_eq!((check.user.username.as_str(), check.write), ("ada", WriteAccess::Unknown));
    assert_eq!(p.version().await.unwrap().as_deref(), Some("11.0.1+gitea-1.22.0"));
    assert_eq!(p.project("ada/widget").await.unwrap().value, project);
    assert_eq!(p.project_settings(&project).await.unwrap().merge_methods[0], MergeMethod::Squash);
    assert!(p.project("ada").await.is_err(), "not an owner/repository path");
    assert_eq!(p.rate_limit(), RateLimitState::default(), "no limit said");
    assert!(s.heads.lock().unwrap()[0].contains("authorization: bearer "), "the token as a bearer");
    assert_eq!(lines(&s), ["get /user", "get /version", "get /repos/ada/widget", "get /repos/ada/widget"]);
}

#[tokio::test]
async fn the_open_list_follows_its_pages_and_reads_statuses() {
    let (s, p, project) = served();
    let all = p.open_mrs_light(&project, MrFilter::All).await.unwrap().value;
    assert_eq!(all.iter().map(|m| (m.number, m.state)).collect::<Vec<_>>(), [(3, MrState::Open), (4, MrState::Draft)]);
    let listed = p.open_mrs(&project, MrFilter::All).await.unwrap().value;
    assert_eq!(
        listed.iter().map(|m| (m.number, m.pipeline.clone())).collect::<Vec<_>>(),
        [(
            3,
            Some(ForgePipeline {
                status: PipelineStatus::Pending,
                web_url: Some(format!("{WEB}/ada/widget/commit/abc123"))
            })
        )]
    );
    assert_eq!(
        p.open_mrs_light(&project, MrFilter::Mine).await.unwrap().value.iter().map(|m| m.number).collect::<Vec<_>>(),
        [3]
    );
    assert!(
        p.open_mrs_light(&project, MrFilter::ReviewRequested).await.unwrap().value.is_empty(),
        "joan is asked, not ada"
    );
    assert!(
        lines(&s).contains(&"get /repos/ada/widget/pulls?state=open&sort=recentupdate&limit=50&page=2".to_string())
    );
    assert!(lines(&s).contains(&"get /repos/ada/widget/commits/abc123/status".to_string()));
}

#[tokio::test]
async fn a_branchs_pr_is_its_open_one_else_its_latest_closed_one() {
    let (_s, p, project) = served();
    let at = |b: &str| SourceRef { project: "ada/widget".into(), branch: b.into() };
    assert_eq!(p.mr_for_branch(&project, &at("feature")).await.unwrap().value.map(|m| m.number), Some(3));
    assert_eq!(
        p.mr_for_branch(&project, &at("old")).await.unwrap().value.map(|m| (m.number, m.state)),
        Some((2, MrState::Closed))
    );
    assert_eq!(p.mr_for_branch(&project, &at("nothing")).await.unwrap().value, None);
}

#[tokio::test]
async fn the_detail_has_its_reviews_checks_auto_merge_and_subscription() {
    let (_s, p, project) = served();
    let d = p.mr_detail(&project, 3).await.unwrap().value;
    assert_eq!(d.mr.review.decision, ReviewDecision::ChangesRequested);
    assert_eq!(d.reviewers.iter().map(|u| u.username.as_str()).collect::<Vec<_>>(), ["grace", "ada", "joan"]);
    assert_eq!(d.mr.pipeline.map(|p| p.status), Some(PipelineStatus::Pending));
    assert_eq!(d.mr.auto_merge.and_then(|a| a.enabled_by).map(|u| u.username), Some("grace".into()));
    assert_eq!(
        (d.subscribed, d.base_sha.as_deref(), d.merge_status, d.description.as_str()),
        (Some(true), Some("base000"), MergeStatus::Mergeable, "It spins.")
    );
    assert_eq!((d.assignees.len(), d.update.map(|u| u.kinds.len()), d.merged_sha), (1, Some(2), None));
}

#[tokio::test]
async fn discussions_and_replies_in_the_conversation_and_in_a_thread() {
    let (s, p, project) = served_with(false);
    let ds = p.discussions(&project, 3).await.unwrap().value;
    assert_eq!(
        ds.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
        ["issue-31", "review-11", "thread-21", "thread-22"]
    );
    assert_eq!(
        ds[0].notes[0].reactions.iter().map(|r| (r.name.as_str(), r.mine)).collect::<Vec<_>>(),
        [("+1", true), ("heart", false)]
    );
    let n = p.reply(&project, 3, &NewNote { discussion: Some("thread-21".into()), body: "Done".into() }).await.unwrap();
    assert_eq!(n.id, "24");
    let n = p.reply(&project, 3, &NewNote { discussion: None, body: "Hi".into() }).await.unwrap();
    assert_eq!(n.id, "32");
    assert_eq!(
        writes(&s).into_iter().map(|(l, b)| (l, body(&b))).collect::<Vec<_>>(),
        [
            (
                "post /repos/ada/widget/pulls/3/reviews".to_string(),
                json!({"event": "COMMENT", "body": "", "commit_id": "abc123", "comments": [{"path": "src/lib.rs", "body": "Done", "new_position": 12, "old_position": 0}]})
            ),
            ("post /repos/ada/widget/issues/3/comments".to_string(), json!({"body": "Hi"})),
        ]
    );
}

#[tokio::test]
async fn reviews_merges_and_auto_merge_send_forgejos_words() {
    let (s, p, project) = served();
    p.approve(&project, 3).await.unwrap();
    p.request_changes(&project, 3, "Fix it").await.unwrap();
    p.review(&project, 3, &ReviewSubmit { event: ReviewEvent::Comment, body: "Note".into() }).await.unwrap();
    p.merge(
        &project,
        3,
        &MergeOptions {
            method: Some(MergeMethod::Squash),
            expected_sha: Some("abc123".into()),
            delete_source_branch: Some(true),
            squash: None,
        },
    )
    .await
    .unwrap();
    let auto = p.set_auto_merge(&project, 3, &MergeOptions::default()).await.unwrap();
    assert!(auto.auto_merge.is_some(), "the timeline says so");
    p.cancel_auto_merge(&project, 3).await.unwrap();
    let r = "/repos/ada/widget/pulls/3";
    assert_eq!(
        writes(&s).into_iter().map(|(l, b)| (l, body(&b))).collect::<Vec<_>>(),
        [
            (format!("post {r}/reviews"), json!({"event": "APPROVED"})),
            (format!("post {r}/reviews"), json!({"event": "REQUEST_CHANGES", "body": "Fix it"})),
            (format!("post {r}/reviews"), json!({"event": "COMMENT", "body": "Note"})),
            (
                format!("post {r}/merge"),
                json!({"Do": "squash", "head_commit_id": "abc123", "delete_branch_after_merge": true})
            ),
            (
                format!("post {r}/merge"),
                json!({"Do": "merge", "delete_branch_after_merge": true, "merge_when_checks_succeed": true})
            ),
            (format!("delete {r}/merge"), Value::Null),
        ]
    );
}

#[tokio::test]
async fn an_edit_sets_labels_by_id_people_by_login_and_a_draft_by_its_title() {
    let (s, p, project) = served();
    let edit = MrEdit {
        title: Some(" New title ".into()),
        description: None,
        labels: Some(vec!["docs".into()]),
        reviewers: Some(PeopleEdit { add: vec![2], remove: vec![3] }),
        assignees: Some(PeopleEdit { add: vec![2], remove: vec![] }),
    };
    p.edit(&project, 3, &edit).await.unwrap();
    p.set_draft(&project, 3, true).await.unwrap();
    p.set_draft(&project, 3, false).await.unwrap();
    assert!(
        p.edit(&project, 3, &MrEdit { labels: Some(vec!["nope".into()]), ..Default::default() })
            .await
            .unwrap_err()
            .message
            .contains("has no label nope")
    );
    let r = "/repos/ada/widget";
    assert_eq!(
        writes(&s).into_iter().map(|(l, b)| (l, body(&b))).collect::<Vec<_>>(),
        [
            (format!("delete {r}/pulls/3/requested_reviewers"), json!({"reviewers": ["joan"]})),
            (format!("post {r}/pulls/3/requested_reviewers"), json!({"reviewers": ["grace"]})),
            (format!("patch {r}/pulls/3"), json!({"assignees": ["ada", "grace"]})),
            (format!("put {r}/issues/3/labels"), json!({"labels": [8]})),
            (format!("patch {r}/pulls/3"), json!({"title": "New title"})),
            (format!("patch {r}/pulls/3"), json!({"title": "WIP: Add the widget"})),
        ],
        "not a draft already: nothing to take off"
    );
}

#[tokio::test]
async fn a_branch_update_checks_the_head_first() {
    let (s, p, project) = served();
    p.update_branch(&project, 3, BranchUpdate::Rebase, Some("abc123")).await.unwrap();
    assert_eq!(
        p.update_branch(&project, 3, BranchUpdate::Merge, Some("0ld")).await.unwrap_err().message,
        "#3 changed since it was loaded: refresh and try again"
    );
    assert!(p.update_branch(&project, 3, BranchUpdate::RebaseSkipCi, None).await.is_err());
    assert_eq!(
        writes(&s).into_iter().map(|(l, _)| l).collect::<Vec<_>>(),
        ["post /repos/ada/widget/pulls/3/update?style=rebase"]
    );
}

#[tokio::test]
async fn a_create_then_adds_reviewers_assignees_and_labels() {
    let (s, p, project) = served();
    let req = CreateMr {
        source: SourceRef { project: "ada/widget".into(), branch: "feature".into() },
        target_branch: "main".into(),
        title: "New thing".into(),
        description: "It spins.".into(),
        draft: true,
        reviewers: vec![2],
        assignees: vec![2],
        labels: vec!["bug".into()],
        squash: None,
        delete_source_branch: None,
    };
    let out = p.create_mr(&project, &req).await.unwrap();
    assert_eq!((out.mr.number, out.mr.state, out.failed), (5, MrState::Draft, vec![]));
    let r = "/repos/ada/widget";
    assert_eq!(
        writes(&s).into_iter().map(|(l, b)| (l, body(&b))).collect::<Vec<_>>(),
        [
            (
                format!("post {r}/pulls"),
                json!({"title": "WIP: New thing", "head": "feature", "base": "main", "body": "It spins."})
            ),
            (format!("post {r}/pulls/5/requested_reviewers"), json!({"reviewers": ["grace"]})),
            (format!("patch {r}/pulls/5"), json!({"assignees": ["ada", "grace"]})),
            (format!("post {r}/issues/5/labels"), json!({"labels": [7]})),
        ]
    );
    let failed = p
        .complete_create(&project, 5, &CreateMr { labels: vec!["nope".into()], ..req }, &[CreatePart::Labels])
        .await
        .unwrap();
    assert_eq!(failed, [PartFailure { part: CreatePart::Labels, message: "ada/widget has no label nope".into() }]);
}

#[tokio::test]
async fn labels_people_reactions_comments_retarget_and_subscriptions() {
    let (s, p, project) = served();
    assert_eq!(
        p.labels(&project, "D").await.unwrap(),
        [ForgeLabel { name: "docs".into(), color: Some("#0075ca".into()), description: Some("Words".into()) }]
    );
    assert_eq!(
        p.search_users(&project, " gr ").await.unwrap().iter().map(|u| u.username.as_str()).collect::<Vec<_>>(),
        ["grace"]
    );
    let note = NoteRef { discussion: "issue-31".into(), note: "31".into() };
    let after = p.react(&project, 3, &note, "rocket", true).await.unwrap();
    assert_eq!(
        after.iter().map(|r| (r.name.as_str(), r.mine)).collect::<Vec<_>>(),
        [("+1", true), ("heart", false), ("rocket", true)]
    );
    let after = p.react(&project, 3, &note, "+1", false).await.unwrap();
    assert_eq!(after.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["heart"]);
    p.react(&project, 3, &note, "heart", false).await.unwrap();
    assert_eq!(p.edit_note(&project, 3, &note, "Edited").await.unwrap().body, "Edited");
    p.delete_note(&project, 3, &note).await.unwrap();
    assert!(p.delete_note(&project, 3, &NoteRef { discussion: "thread-21".into(), note: "21".into() }).await.is_err());
    assert!(
        p.edit_note(&project, 3, &NoteRef { discussion: "review-11".into(), note: "review-11".into() }, "x")
            .await
            .is_err()
    );
    assert_eq!(p.retarget(&project, 3, "dev").await.unwrap().number, 3);
    assert!(!p.set_subscribed(&project, 3, false).await.unwrap());
    let c = "/repos/ada/widget/issues/comments/31";
    assert_eq!(
        writes(&s).into_iter().map(|(l, b)| (l, body(&b))).collect::<Vec<_>>(),
        [
            (format!("post {c}/reactions"), json!({"content": "rocket"})),
            (format!("delete {c}/reactions"), json!({"content": "+1"})),
            (format!("patch {c}"), json!({"body": "Edited"})),
            (format!("delete {c}"), Value::Null),
            ("patch /repos/ada/widget/pulls/3".to_string(), json!({"base": "dev"})),
            ("delete /repos/ada/widget/issues/3/subscriptions/ada".to_string(), Value::Null),
        ],
        "someone else's heart: nothing to remove"
    );
}

#[tokio::test]
async fn the_template_is_the_first_candidate_the_branch_has_and_forks_page() {
    let (_s, p, project) = served();
    let t = p.mr_templates(&project, "main").await.unwrap();
    assert_eq!(
        t,
        [MrTemplate {
            name: "Default".into(),
            path: ".forgejo/pull_request_template.md".into(),
            body: "## Why\n".into()
        }]
    );
    let page = p.forks_page(&project, 1, 2).await.unwrap();
    assert_eq!((page.forks.len(), page.next), (1, Some(2)));
}

#[tokio::test]
async fn avatars_come_only_from_the_hosts_own_paths_without_the_token() {
    let (s, p, _project) = served();
    assert!(p.avatar_at("https://avatars.example.com/avatars/x.png").is_none());
    assert!(p.avatar_at(&format!("{}/api/v1/user", s.base)).is_none());
    assert_eq!(p.avatar_at(&format!("{}/avatars/abc", s.base)).unwrap().await.unwrap(), None);
    assert_eq!(p.avatar_for_email("nobody@example.com").await.unwrap(), None, "no lookup by email");
    let heads = s.heads.lock().unwrap().clone();
    assert_eq!(heads.len(), 1);
    assert!(heads[0].starts_with("get /avatars/abc ") && !heads[0].contains("authorization"), "{}", heads[0]);
}

#[test]
fn the_pr_diff_splits_by_file_with_renames_and_its_commentable_lines() {
    let files = json::review_files(DIFF);
    let got: Vec<(&str, &str, usize)> =
        files.iter().map(|f| (f.path.as_str(), f.old_path.as_str(), f.lines.len())).collect();
    assert_eq!(
        got,
        [
            ("src/lib.rs", "src/lib.rs", 3),
            ("docs/c d.md", "docs/a b.md", 2),
            ("new.txt", "new.txt", 1),
            ("logo.png", "logo.png", 0)
        ]
    );
    assert_eq!(
        files[0].lines.iter().map(|l| (l.kind, l.old_line, l.new_line)).collect::<Vec<_>>(),
        [(LineKind::Context, 1, 1), (LineKind::Removed, 2, 2), (LineKind::Added, 3, 2)]
    );
    assert!(files.iter().all(|f| !f.too_large));
    assert_eq!(json::review_files(""), []);
}

/// Git quotes a path with a non-ASCII byte (octal escapes of its UTF-8) or a `"`, each half
/// of a header on its own; spaces stay bare.
#[test]
fn the_pr_diff_reads_quoted_and_spaced_paths() {
    let paths = |diff: &str| json::review_files(diff).into_iter().map(|f| (f.path, f.old_path)).collect::<Vec<_>>();
    let one = |p: &str| vec![(p.to_string(), p.to_string())];
    assert_eq!(paths("diff --git a/src/lib.rs b/src/lib.rs\n"), one("src/lib.rs"));
    assert_eq!(paths("diff --git a/my file.txt b/my file.txt\n"), one("my file.txt"));
    assert_eq!(paths("diff --git a/a b/c.txt b/a b/c.txt\n"), one("a b/c.txt"), "a ` b/` inside the path");
    assert_eq!(paths("diff --git \"a/caf\\303\\251.txt\" \"b/caf\\303\\251.txt\"\n"), one("café.txt"));
    assert_eq!(
        paths("diff --git \"a/say \\\"hi\\\"\\tnow.txt\" \"b/say \\\"hi\\\"\\tnow.txt\"\n"),
        one("say \"hi\"\tnow.txt")
    );
    // Renames: the header's halves, then `rename from` / `rename to`, quoted alike.
    let rename = "diff --git a/old name.txt \"b/na\\303\\257ve.txt\"\nsimilarity index 90%\nrename from old name.txt\nrename to \"na\\303\\257ve.txt\"\n";
    assert_eq!(paths(rename), [("naïve.txt".to_string(), "old name.txt".to_string())]);
    assert_eq!(
        paths("diff --git \"a/na\\303\\257ve.txt\" b/plain.txt\n"),
        [("plain.txt".to_string(), "naïve.txt".to_string())]
    );
    assert_eq!(paths("diff --git a/x.txt b/y.txt\n"), [("y.txt".to_string(), "x.txt".to_string())]);
}

#[test]
fn a_line_comment_names_a_removed_line_by_its_old_number_and_any_other_by_its_new_one() {
    let anchor = |kind, old_line, new_line| ReviewAnchor {
        path: "src/lib.rs".into(),
        old_path: "src/lib.rs".into(),
        start: None,
        end: ReviewLine { kind, old_line, new_line },
    };
    assert_eq!(
        json::line_comment(&anchor(LineKind::Removed, 2, 2), "x"),
        json!({"path": "src/lib.rs", "body": "x", "new_position": 0, "old_position": 2})
    );
    assert_eq!(json::line_comment(&anchor(LineKind::Added, 3, 2), "x")["new_position"], 2);
    assert_eq!(json::line_comment(&anchor(LineKind::Context, 1, 1), "x")["old_position"], 0);
}

fn new_comment(body: &str) -> NewReviewComment {
    NewReviewComment {
        anchor: ReviewAnchor {
            path: "src/lib.rs".into(),
            old_path: "src/lib.rs".into(),
            start: None,
            end: ReviewLine { kind: LineKind::Added, old_line: 3, new_line: 2 },
        },
        body: body.into(),
        refs: DiffRefs { base_sha: "base000".into(), start_sha: "base000".into(), head_sha: "abc123".into() },
    }
}

#[tokio::test]
async fn the_review_diff_and_the_pending_reviews_drafts() {
    let (s, p, project) = served();
    let d = p.review_diff(&project, 3).await.unwrap();
    assert_eq!((d.refs.start_sha.as_str(), d.refs.head_sha.as_str()), ("base000", "abc123"), "from the merge base");
    assert_eq!(d.files.len(), 4);
    let r = p.review_drafts(&project, 3).await.unwrap();
    assert_eq!((r.pending_review.as_deref(), r.can_draft), (Some("13"), true));
    assert_eq!(
        r.drafts
            .iter()
            .map(|d| (d.id.as_str(), d.position.as_ref().map(|p| (p.path.as_str(), p.line, p.old_line))))
            .collect::<Vec<_>>(),
        [("41", Some(("src/lib.rs", Some(2), None))), ("42", Some(("README.md", None, Some(3)))),]
    );
    assert!(lines(&s).contains(&"get /repos/ada/widget/pulls/3.diff".to_string()));
    let (_, p, project) = served_with(false);
    let r = p.review_drafts(&project, 3).await.unwrap();
    assert_eq!((r.pending_review, r.drafts.len()), (None, 0));
}

/// Drafts are kept here and go in with their review as one POST: no pending review is
/// posted for them (Forgejo's would leave a timeline entry of its own).
#[tokio::test]
async fn drafts_stay_here_and_go_in_with_their_review_as_one() {
    let (s, p, project) = served_with(false);
    let d = p.add_draft(&project, 3, &new_comment("Rename this")).await.unwrap();
    assert_eq!(
        (d.id.as_str(), d.position.as_ref().map(|p| (p.path.as_str(), p.line, p.head_sha.as_deref()))),
        ("local-1", Some(("src/lib.rs", Some(2), Some("abc123"))))
    );
    let mut second = new_comment("Old line");
    second.anchor.end = ReviewLine { kind: LineKind::Removed, old_line: 5, new_line: 4 };
    p.add_draft(&project, 3, &second).await.unwrap();
    p.add_draft(&project, 3, &new_comment("Gone soon")).await.unwrap();
    assert_eq!(p.edit_draft(&project, 3, "local-1", "Rename it").await.unwrap().body, "Rename it");
    p.delete_draft(&project, 3, "local-3").await.unwrap();
    assert!(writes(&s).is_empty(), "nothing posted before the review");
    let r = p.review_drafts(&project, 3).await.unwrap();
    assert_eq!(
        (r.pending_review.as_deref(), r.drafts.iter().map(|d| d.id.as_str()).collect::<Vec<_>>()),
        (Some("local"), vec!["local-1", "local-2"])
    );

    p.submit_review(&project, 3, &ReviewSubmit { event: ReviewEvent::RequestChanges, body: "See the notes".into() })
        .await
        .unwrap();
    assert_eq!(
        writes(&s).into_iter().map(|(l, b)| (l, body(&b))).collect::<Vec<_>>(),
        [(
            "post /repos/ada/widget/pulls/3/reviews".to_string(),
            json!({"event": "REQUEST_CHANGES", "body": "See the notes", "commit_id": "abc123", "comments": [
                {"path": "src/lib.rs", "body": "Rename it", "new_position": 2, "old_position": 0},
                {"path": "src/lib.rs", "body": "Old line", "new_position": 0, "old_position": 5},
            ]})
        ),]
    );
    assert_eq!(p.review_drafts(&project, 3).await.unwrap().drafts, [], "sent");
    p.add_draft(&project, 3, &new_comment("x")).await.unwrap();
    assert_eq!(p.discard_review(&project, 3).await.unwrap(), 1);
    assert_eq!(p.review_drafts(&project, 3).await.unwrap().pending_review, None);
}

/// A pending review made on the web: submitted as it is, or sent along with the drafts here.
#[tokio::test]
async fn a_pending_review_from_the_web_is_submitted_or_goes_along() {
    let (s, p, project) = served();
    p.submit_review(&project, 3, &ReviewSubmit { event: ReviewEvent::Comment, body: String::new() }).await.unwrap();
    p.add_draft(&project, 3, &new_comment("Also")).await.unwrap();
    p.submit_review(&project, 3, &ReviewSubmit { event: ReviewEvent::Approve, body: String::new() }).await.unwrap();
    assert_eq!(p.discard_review(&project, 3).await.unwrap(), 2, "its comments");
    assert_eq!(
        writes(&s).into_iter().map(|(l, b)| (l, body(&b))).collect::<Vec<_>>(),
        [
            ("post /repos/ada/widget/pulls/3/reviews/13".to_string(), json!({"event": "COMMENT"})),
            (
                "post /repos/ada/widget/pulls/3/reviews".to_string(),
                json!({"event": "APPROVED", "commit_id": "abc123", "comments": [{"path": "src/lib.rs", "body": "Also", "new_position": 2, "old_position": 0}]})
            ),
            ("delete /repos/ada/widget/pulls/3/reviews/13".to_string(), Value::Null),
        ]
    );
}

/// A draft of a pending review made on the web is deleted on the forge, alone: the review
/// and its other comments stay there, their ids too (nothing is kept here instead).
#[tokio::test]
async fn deleting_a_web_draft_deletes_that_comment_alone() {
    let (s, p, project) = served();
    p.delete_draft(&project, 3, "41").await.unwrap();
    assert_eq!(
        writes(&s).into_iter().map(|(l, _)| l).collect::<Vec<_>>(),
        ["delete /repos/ada/widget/pulls/3/reviews/13/comments/41"]
    );
    assert!(p.drafts.lock().unwrap().is_empty(), "nothing moved here");
    // A Forgejo without that API: said, and nothing else is done.
    let e = p.delete_draft(&project, 3, "99").await.unwrap_err();
    assert!(e.message.contains("can't delete one comment of a pending review"), "{}", e.message);
    assert_eq!(writes(&s).len(), 2);
}

/// Drafts written against an older head go in on their own commit, after the review: Forgejo
/// places a review's comments on its one `commit_id`.
#[tokio::test]
async fn drafts_on_an_older_head_go_in_on_their_commit_after_the_review() {
    let (s, p, project) = served_with(false);
    let mut old = new_comment("Before the push");
    old.refs.head_sha = "old000".into();
    p.add_draft(&project, 3, &old).await.unwrap();
    p.add_draft(&project, 3, &new_comment("On the head")).await.unwrap();
    p.submit_review(&project, 3, &ReviewSubmit { event: ReviewEvent::Approve, body: String::new() }).await.unwrap();
    let sent: Vec<(String, Value, Value)> = writes(&s)
        .into_iter()
        .map(|(l, b)| {
            let v = body(&b);
            (l, v["event"].clone(), v["commit_id"].clone())
        })
        .collect();
    assert_eq!(
        sent,
        [
            ("post /repos/ada/widget/pulls/3/reviews".to_string(), json!("APPROVED"), json!("abc123")),
            ("post /repos/ada/widget/pulls/3/reviews".to_string(), json!("COMMENT"), json!("old000")),
        ]
    );
    assert!(p.review_drafts(&project, 3).await.unwrap().drafts.is_empty());

    // Only older drafts and nothing to say: they're the review, one per head.
    let (s, p, project) = served_with(false);
    p.add_draft(&project, 3, &old).await.unwrap();
    p.submit_review(&project, 3, &ReviewSubmit { event: ReviewEvent::Comment, body: String::new() }).await.unwrap();
    assert_eq!(
        writes(&s).into_iter().map(|(_, b)| body(&b)["commit_id"].clone()).collect::<Vec<_>>(),
        [json!("old000")]
    );
}

/// The newest schedule or cancel decides, read from the timeline's last page back.
#[tokio::test]
async fn auto_merge_is_read_from_the_newest_timeline_events() {
    let (s, p, project) = served();
    let d = p.mr_detail(&project, 3).await.unwrap().value;
    assert_eq!(
        d.mr.auto_merge.as_ref().and_then(|a| a.enabled_by.as_ref()).map(|u| u.username.as_str()),
        Some("grace")
    );
    let pages: Vec<String> = lines(&s).into_iter().filter(|l| l.contains("/timeline")).collect();
    assert_eq!(
        pages,
        [
            "get /repos/ada/widget/issues/3/timeline?limit=50&page=1",
            "get /repos/ada/widget/issues/3/timeline?limit=50&page=3"
        ],
        "the middle page isn't needed"
    );
    assert_eq!(json::page_number("https://h/api/v1/x?limit=50&page=12"), Some(12));
    assert_eq!(json::merge_schedule(&[json!({"type": "comment"})]), None);
    assert_eq!(
        json::merge_schedule(&[
            json!({"type": "pull_scheduled_merge", "user": user(1, "ada")}),
            json!({"type": "pull_cancel_scheduled_merge"})
        ]),
        Some(None)
    );
}

/// A published code comment would publish the pending review with it: Comment now and a thread
/// reply wait for it to be submitted or discarded.
#[tokio::test]
async fn comment_now_publishes_one_comment_unless_a_review_is_pending() {
    let (s, p, project) = served();
    let e = p.comment_now(&project, 3, &new_comment("Now")).await.unwrap_err();
    assert!(e.message.contains("pending review on #3"), "{}", e.message);
    let e =
        p.reply(&project, 3, &NewNote { discussion: Some("thread-21".into()), body: "Done".into() }).await.unwrap_err();
    assert!(e.message.contains("pending review on #3"), "{}", e.message);
    assert!(writes(&s).is_empty());

    let (s, p, project) = served_with(false);
    let d = p.comment_now(&project, 3, &new_comment("Now")).await.unwrap();
    assert_eq!(
        (d.id.as_str(), d.notes[0].position.as_ref().map(|p| (p.path.as_str(), p.line))),
        ("thread-24", Some(("src/lib.rs", Some(12))))
    );
    assert_eq!(
        writes(&s).into_iter().map(|(l, b)| (l, body(&b)["event"].clone())).collect::<Vec<_>>(),
        [("post /repos/ada/widget/pulls/3/reviews".to_string(), json!("COMMENT"))]
    );
}

#[tokio::test]
async fn a_thread_is_resolved_and_unresolved_through_its_first_comment() {
    let (s, p, project) = served();
    let ds = p.discussions(&project, 3).await.unwrap().value;
    assert!(ds.iter().filter(|d| d.id.starts_with("thread-")).all(|d| d.resolvable), "threads are resolvable");
    assert!(!ds.iter().find(|d| d.id == "issue-31").unwrap().resolvable);
    assert_eq!(
        p.resolve(&project, 3, "thread-21", true).await.unwrap(),
        ThreadState { resolved: true, resolved_by: Some("ada".into()) }
    );
    assert_eq!(
        p.resolve(&project, 3, "thread-21", false).await.unwrap(),
        ThreadState { resolved: false, resolved_by: None }
    );
    assert_eq!(
        writes(&s).into_iter().map(|(l, _)| l).collect::<Vec<_>>(),
        ["post /repos/ada/widget/pulls/comments/21/resolve", "post /repos/ada/widget/pulls/comments/21/unresolve"]
    );
    // A Forgejo without the API (or a comment that's gone) answers 404: said.
    let e = p.resolve(&project, 3, "thread-99", true).await.unwrap_err();
    assert!(e.message.contains("older than its API"), "{}", e.message);
    assert_eq!(
        p.resolve(&project, 3, "issue-31", true).await.unwrap_err().kind,
        gitvolt_core::error::GbErrorKind::InvalidInput
    );
}

/// Forgejo's merge API deletes the branch only when asked: the repository's default
/// (`default_delete_branch_after_merge`, true here) is sent, unless the merge chose.
#[tokio::test]
async fn a_merge_deletes_the_branch_as_the_repository_says_unless_told() {
    let (s, p, project) = served();
    p.merge(&project, 3, &MergeOptions::default()).await.unwrap();
    p.merge(&project, 3, &MergeOptions { delete_source_branch: Some(false), ..Default::default() }).await.unwrap();
    let sent: Vec<Value> = writes(&s).into_iter().map(|(_, b)| body(&b)["delete_branch_after_merge"].clone()).collect();
    assert_eq!(sent, [json!(true), json!(false)]);
}

/// A range is its first line and the lines after it (`extra_lines_count`), on its last
/// line's side, both ways: sent, and read back as a position whose start is the first line.
#[test]
fn a_range_is_its_first_line_and_the_lines_after_it() {
    let anchor = |start: Option<ReviewLine>, end: ReviewLine| ReviewAnchor {
        path: "src/lib.rs".into(),
        old_path: "src/lib.rs".into(),
        start,
        end,
    };
    let add = |o, n| ReviewLine { kind: LineKind::Added, old_line: o, new_line: n };
    let del = |o, n| ReviewLine { kind: LineKind::Removed, old_line: o, new_line: n };
    let sent = |a: &ReviewAnchor| {
        let c = json::line_comment(a, "x");
        (c["new_position"].clone(), c["old_position"].clone(), c["extra_lines_count"].clone())
    };
    assert_eq!(sent(&anchor(Some(add(3, 4)), add(3, 7))), (json!(4), json!(0), json!(3)));
    assert_eq!(sent(&anchor(Some(del(5, 9)), del(8, 9))), (json!(0), json!(5), json!(3)));
    // From a removed line down to an added one: the new side, from the new line where the
    // removed one sat (the parser numbers it so).
    assert_eq!(sent(&anchor(Some(del(2, 2)), add(3, 3))), (json!(2), json!(0), json!(1)));
    assert_eq!(sent(&anchor(None, add(3, 7))), (json!(7), json!(0), Value::Null), "one line sends none");

    let c = json!({"id": 50, "user": user(1, "ada"), "body": "b", "path": "src/lib.rs", "position": 4, "original_position": 0, "extra_lines_count": 3, "created_at": T0});
    let d = json::draft(&c).unwrap();
    let p = d.position.unwrap();
    assert_eq!((p.start_line, p.line, p.start_old_line, p.old_line), (Some(4), Some(7), None, None));
    let local = json::local_draft(&LocalDraft {
        id: 1,
        anchor: anchor(Some(add(3, 4)), add(3, 7)),
        body: "x".into(),
        head: "abc123".into(),
    })
    .position
    .unwrap();
    assert_eq!((local.start_line, local.line), (Some(4), Some(7)));
}

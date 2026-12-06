use super::{json, noreply_id, noreply_login};
use gitvolt_core::forge::*;

#[test]
fn the_user_carries_its_emails() {
    let u = json::user(&json!({"id": 42, "login": "octo", "email": "octo@example.com"})).unwrap();
    assert_eq!(u.emails, ["octo@example.com", "42+octo@users.noreply.github.com", "octo@users.noreply.github.com"]);
    let u = json::user(&json!({"id": 42, "login": "octo", "email": null})).unwrap();
    assert_eq!(u.emails, ["42+octo@users.noreply.github.com", "octo@users.noreply.github.com"]);
}

#[test]
fn normalizes_a_user_and_a_repo_with_its_parent() {
    let u = json::user(&json!({"id": 583231, "login": "octocat", "name": null, "avatar_url": "https://a/u/583231", "html_url": "https://github.com/octocat", "email": null})).unwrap();
    assert_eq!((u.name.as_str(), u.email), ("octocat", None));
    let r = json::project("github.com", &json!({
        "id": 502, "name": "widget", "full_name": "octocat/widget", "owner": {"login": "octocat", "type": "User", "avatar_url": "https://avatars.githubusercontent.com/u/583231?v=4"}, "html_url": "https://github.com/octocat/widget",
        "default_branch": "main", "clone_url": "https://github.com/octocat/widget.git", "ssh_url": "git@github.com:octocat/widget.git",
        "parent": {"full_name": "octo-org/widget"}, "pushed_at": "2026-10-04T12:00:00Z", "updated_at": "2020-01-01T00:00:00Z", "archived": false
    })).unwrap();
    assert_eq!(
        (r.kind, r.owner.as_str(), r.fork_of.as_deref(), r.updated_at),
        (ForgeKind::GitHub, "octocat", Some("octo-org/widget"), Some(1_791_115_200))
    );
    assert_eq!(r.owner_avatar_url.as_deref(), Some("https://avatars.githubusercontent.com/u/583231?v=4"), "a user's");
    let org = json::project("github.com", &json!({"id": 1, "full_name": "octo-org/widget", "owner": {"login": "octo-org", "type": "Organization", "avatar_url": "https://avatars.githubusercontent.com/u/9?v=4"}})).unwrap();
    assert_eq!(
        org.owner_avatar_url.as_deref(),
        Some("https://avatars.githubusercontent.com/u/9?v=4"),
        "an organization's too"
    );
}

#[test]
fn settings_come_from_the_allowed_merge_methods() {
    let only_squash = json!({"allow_merge_commit": false, "allow_squash_merge": true, "allow_rebase_merge": false, "delete_branch_on_merge": true});
    assert_eq!(
        json::settings(&only_squash),
        ForgeProjectSettings {
            merge_methods: vec![MergeMethod::Squash],
            squash: SquashOption::Always,
            delete_source_branch: true
        }
    );
    let no_squash = json!({"allow_merge_commit": true, "allow_squash_merge": false, "allow_rebase_merge": true});
    assert_eq!(
        json::settings(&no_squash),
        ForgeProjectSettings {
            merge_methods: vec![MergeMethod::Merge, MergeMethod::Rebase],
            squash: SquashOption::Never,
            delete_source_branch: false
        }
    );
    assert_eq!(
        json::settings(&json!({})).squash,
        SquashOption::DefaultOff,
        "not shown to this token: GitHub's defaults"
    );
}

#[test]
fn classic_scopes_say_whether_it_writes_and_fine_grained_tokens_cant_say() {
    assert_eq!(json::token_write(Some("repo, read:user")), WriteAccess::Yes);
    assert_eq!(json::token_write(Some("repo, read:org")), WriteAccess::Yes);
    assert_eq!(json::token_write(Some("read:org")), WriteAccess::No { missing: "repo".into() });
    assert_eq!(json::token_write(Some("public_repo")), WriteAccess::Yes);
    assert_eq!(json::token_write(Some("read:user")), WriteAccess::No { missing: "repo".into() });
    assert_eq!(json::token_write(None), WriteAccess::Unknown);
}

#[test]
fn noreply_emails_carry_the_user_id() {
    assert_eq!(noreply_id("583231+octocat@users.noreply.github.com"), Some(583231));
    assert_eq!(noreply_login("oldstyle@users.noreply.github.com"), Some("oldstyle"));
    assert_eq!(noreply_login("Some-User@Users.NoReply.GitHub.com"), Some("Some-User"));
    for not in [
        "583231+octocat@users.noreply.github.com",
        "noreply@github.com",
        "a--b@users.noreply.github.com",
        "-a@users.noreply.github.com",
        "a.b@users.noreply.github.com",
        "@users.noreply.github.com",
        "oldstyle@example.com",
    ] {
        assert_eq!(noreply_login(not), None, "{not}");
    }
    assert_eq!(noreply_id(" 583231+Octocat@Users.NoReply.GitHub.com "), Some(583231));
    assert_eq!(noreply_id("octocat@users.noreply.github.com"), None, "the old login-only form has no id");
    assert_eq!(noreply_id("ada@example.com"), None);
}
use serde_json::Value;

fn user_json(id: u64, login: &str) -> Value {
    json!({"id": id, "login": login})
}

#[test]
fn notes_and_review_bodies_keep_githubs_body_html() {
    let html = "<p><img src=\"https://private-user-images.githubusercontent.com/1/2-u.png?jwt=a\"></p>";
    let c = json!({"id": 41, "user": user_json(2, "monalisa"), "body": "![x](https://github.com/user-attachments/assets/u)", "body_html": html, "created_at": "2026-10-03T07:00:00Z"});
    assert_eq!(json::comment_note(&c).unwrap().body_html.as_deref(), Some(html));
    let r = json!({"id": 31, "user": user_json(3, "hubot"), "state": "COMMENTED", "body": "b", "body_html": "<p>b</p>", "submitted_at": "2026-10-03T08:00:00Z"});
    assert_eq!(json::discussions(&[], &[], &[r])[0].notes[0].body_html.as_deref(), Some("<p>b</p>"));
    assert_eq!(
        json::comment_note(&json!({"id": 1, "user": user_json(2, "monalisa"), "body": "x"})).unwrap().body_html,
        None,
        "the plain media type has none"
    );
}

#[test]
fn normalizes_a_pull_request_and_its_states() {
    let v = json!({
        "number": 3, "title": "Dev work", "state": "open", "draft": false, "user": user_json(2, "monalisa"),
        "head": {"ref": "dev", "sha": "abc", "repo": {"full_name": "octo-org/widget"}}, "base": {"ref": "main", "repo": {"full_name": "octo-org/widget"}},
        "html_url": "https://github.com/octo-org/widget/pull/3", "labels": [{"name": "backend"}], "requested_reviewers": [user_json(1, "octocat")], "updated_at": "2026-10-04T12:00:00Z"
    });
    let m = json::pr(&v).unwrap();
    assert_eq!(
        (m.number, m.state, m.source_branch.as_str(), m.labels.clone(), m.conflicts),
        (3, MrState::Open, "dev", vec!["backend".to_string()], None)
    );
    assert_eq!((m.review.decision, m.review.reviews[0].state), (ReviewDecision::ReviewRequired, ReviewState::Pending));
    let mut draft = v.clone();
    draft["draft"] = true.into();
    assert_eq!(json::pr(&draft).unwrap().state, MrState::Draft);
    let mut merged = v.clone();
    merged["state"] = "closed".into();
    merged["merged_at"] = "2026-10-04T12:00:00Z".into();
    assert_eq!(json::pr(&merged).unwrap().state, MrState::Merged);
    merged["merged_at"] = Value::Null;
    assert_eq!(json::pr(&merged).unwrap().state, MrState::Closed);
    let mut gone_fork = v;
    gone_fork["head"]["repo"] = Value::Null;
    assert_eq!(json::pr(&gone_fork).unwrap().source_project, "", "a deleted fork");
}

#[test]
fn a_pull_request_whose_body_has_gitvolts_stack_table_is_stacked() {
    let v = |body: Value| {
        json!({
            "number": 3, "title": "Dev work", "state": "open", "user": user_json(2, "monalisa"), "body": body,
            "head": {"ref": "dev", "sha": "abc", "repo": {"full_name": "octo-org/widget"}}, "base": {"ref": "main", "repo": {"full_name": "octo-org/widget"}},
        })
    };
    assert!(
        json::pr(&v("Intro\n\n<!-- gitvolt-stack:start -->\n| table |\n<!-- gitvolt-stack:end -->".into()))
            .unwrap()
            .stacked
    );
    assert!(!json::pr(&v("Plain text".into())).unwrap().stacked);
    assert!(!json::pr(&v(Value::Null)).unwrap().stacked, "a PR with no body");
    let mut created = v("<!-- gitvolt-stack:start -->\nT\n<!-- gitvolt-stack:end -->".into());
    created["html_url"] = "https://github.com/octo-org/widget/pull/3".into();
    assert!(json::created_pull(&created).unwrap().stacked);
}

#[test]
fn checks_and_statuses_make_one_pipeline_the_worst_of_them() {
    let runs = |list: Value| json!({"check_runs": list});
    let statuses = |list: Value| json!({"statuses": list});
    let p = |r: Value, s: Value| json::checks(&runs(r), &statuses(s), "u").map(|p| p.status);
    assert_eq!(p(json!([{"status": "completed", "conclusion": "success"}]), json!([])), Some(PipelineStatus::Success));
    assert_eq!(
        p(
            json!([{"status": "completed", "conclusion": "success"}, {"status": "in_progress"}]),
            json!([{"state": "pending"}])
        ),
        Some(PipelineStatus::Running)
    );
    assert_eq!(p(json!([{"status": "in_progress"}]), json!([{"state": "error"}])), Some(PipelineStatus::Failed));
    assert_eq!(p(json!([{"status": "queued"}]), json!([])), Some(PipelineStatus::Pending));
    assert_eq!(p(json!([{"status": "completed", "conclusion": "skipped"}]), json!([])), Some(PipelineStatus::Skipped));
    assert_eq!(p(json!([]), json!([])), None);
}

#[test]
fn the_latest_decisive_review_per_user_decides() {
    let r = |id: u64, login: &str, state: &str| json!({"user": user_json(id, login), "state": state, "submitted_at": "2026-10-04T12:00:00Z"});
    let s = json::review(
        &[r(3, "hubot", "CHANGES_REQUESTED"), r(3, "hubot", "COMMENTED"), r(3, "hubot", "APPROVED")],
        &json!([user_json(1, "octocat")]),
    );
    assert_eq!((s.decision, s.approvals), (ReviewDecision::Approved, 1));
    assert_eq!(
        s.reviews.iter().map(|x| (x.user.username.as_str(), x.state)).collect::<Vec<_>>(),
        [("hubot", ReviewState::Approved), ("octocat", ReviewState::Pending)]
    );
    let s = json::review(&[r(3, "hubot", "APPROVED"), r(4, "mona", "CHANGES_REQUESTED")], &json!([]));
    assert_eq!(s.decision, ReviewDecision::ChangesRequested);
    let s = json::review(&[r(3, "hubot", "APPROVED"), r(3, "hubot", "DISMISSED")], &json!([]));
    assert_eq!((s.decision, s.approvals), (ReviewDecision::None, 0));
}

#[test]
fn mergeability_says_why_not() {
    let m = |extra: Value| {
        let mut v = json!({"state": "open", "draft": false, "merged": false});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        json::merge_status(&v)
    };
    assert_eq!(m(json!({"mergeable": true, "mergeable_state": "clean"})), MergeStatus::Mergeable);
    assert_eq!(
        m(json!({"mergeable": true, "mergeable_state": "unstable"})),
        MergeStatus::Mergeable,
        "only optional checks fail"
    );
    assert_eq!(m(json!({"mergeable": null})), MergeStatus::Checking);
    assert_eq!(
        m(json!({"mergeable": false, "mergeable_state": "dirty"})),
        MergeStatus::Blocked { reason: "It has conflicts: rebase or merge the base branch first".into() }
    );
    assert_eq!(
        m(json!({"mergeable": true, "mergeable_state": "blocked"})),
        MergeStatus::Blocked { reason: "Branch protection blocks it: required reviews or checks".into() }
    );
    assert_eq!(m(json!({"draft": true})), MergeStatus::Blocked { reason: "Mark it ready first: it's a draft".into() });
    assert_eq!(m(json!({"merged": true})), MergeStatus::Blocked { reason: "It's merged already".into() });
}

#[test]
fn a_hunks_tail_is_its_last_three_lines() {
    assert_eq!(json::hunk_tail("@@ -1,3 +1,4 @@\n a\n b\n+c\n+d").as_deref(), Some(" b\n+c\n+d"));
    assert_eq!(json::hunk_tail("@@ -1 +1,2 @@\n Readme\n+Second line").as_deref(), Some(" Readme\n+Second line"));
    assert_eq!(json::hunk_tail("@@ -1 +1 @@"), None);
}

#[test]
fn a_multi_line_review_comment_has_its_range_and_its_lines() {
    let hunk = "@@ -1,6 +1,7 @@\n one\n-two\n+zwei\n+drei\n three\n four\n five";
    let pos = |extra: Value| {
        let mut c = json!({"id": 51, "user": {"id": 2, "login": "hubot"}, "body": "b", "path": "a.txt", "line": 6, "original_line": 6, "side": "RIGHT", "diff_hunk": hunk, "start_line": null, "original_start_line": null, "start_side": null});
        c.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        json::discussions(&[], &[c], &[]).remove(0).notes.remove(0).position.unwrap()
    };
    let p = pos(json!({}));
    assert_eq!(
        (p.line, p.start_line, p.start_old_line, p.snippet.as_deref()),
        (Some(6), None, None, Some(" three\n four\n five"))
    );
    let p = pos(json!({"start_line": 2, "original_start_line": 2, "start_side": "RIGHT"}));
    assert_eq!((p.line, p.start_line, p.start_old_line), (Some(6), Some(2), None));
    assert_eq!(p.snippet.as_deref(), Some("+zwei\n+drei\n three\n four\n five"));
    // From an old line to a new one; outdated (no `start_line` / `line`): the original ones.
    let p = pos(json!({"line": null, "start_line": null, "original_start_line": 2, "start_side": "LEFT"}));
    assert_eq!((p.line, p.start_line, p.start_old_line), (Some(6), None, Some(2)));
    assert_eq!(p.snippet.as_deref(), Some("-two\n+zwei\n+drei\n three\n four\n five"));
    // Old lines both.
    let p = pos(
        json!({"line": 4, "original_line": 4, "side": "LEFT", "start_line": 1, "original_start_line": 1, "start_side": "LEFT", "diff_hunk": "@@ -1,4 +1,1 @@\n one\n-two\n-three\n-four"}),
    );
    assert_eq!((p.line, p.old_line, p.start_line, p.start_old_line), (None, Some(4), None, Some(1)));
    assert_eq!(p.snippet.as_deref(), Some(" one\n-two\n-three\n-four"));
}
fn create_req(source: &str) -> CreateMr {
    CreateMr {
        source: SourceRef { project: source.into(), branch: "feature".into() },
        target_branch: "main".into(),
        title: " Add the widget ".into(),
        description: "It spins.".into(),
        draft: true,
        reviewers: vec![],
        assignees: vec![],
        labels: vec![],
        squash: Some(true),
        delete_source_branch: Some(true),
    }
}

#[test]
fn the_create_body_heads_a_fork_with_its_owner_and_drops_gitlab_only_fields() {
    assert_eq!(
        json::create_body("octo-org/widget", &create_req("octo-org/widget")),
        json!({"title": "Add the widget", "head": "feature", "base": "main", "body": "It spins.", "draft": true})
    );
    assert_eq!(json::create_body("octo-org/widget", &create_req("octocat/widget"))["head"], "octocat:feature");
}

#[test]
fn a_created_pull_normalizes_from_its_head_and_base() {
    let mut v = json!({
        "number": 1, "title": "Add the widget", "state": "open", "draft": false, "user": {"id": 583231, "login": "octocat"},
        "head": {"ref": "feature", "sha": "abc", "repo": {"full_name": "octocat/widget"}}, "base": {"ref": "main", "repo": {"full_name": "octo-org/widget"}},
        "html_url": "https://github.com/octo-org/widget/pull/1", "labels": [{"name": "bug"}], "mergeable": null, "updated_at": "2026-10-04T12:00:00Z"
    });
    let mr = json::created_pull(&v).unwrap();
    assert_eq!(
        (mr.number, mr.state, mr.source_project.as_str(), mr.target_project.as_str(), mr.conflicts),
        (1, MrState::Open, "octocat/widget", "octo-org/widget", None)
    );
    assert_eq!(
        (mr.source_branch.as_str(), mr.target_branch.as_str(), mr.labels.clone()),
        ("feature", "main", vec!["bug".to_string()])
    );
    v["draft"] = json!(true);
    assert_eq!(json::created_pull(&v).unwrap().state, MrState::Draft);
}

#[test]
fn contents_decode_across_githubs_line_breaks_labels_get_a_hash_and_people_match_loosely() {
    assert_eq!(json::decode_content(&json!({"content": "SGVs\nbG8=\n", "encoding": "base64"})), b"Hello");
    assert_eq!(
        json::label(&json!({"name": "bug", "color": "d73a4a", "description": null})).unwrap().color.as_deref(),
        Some("#d73a4a")
    );
    let u = ForgeUser {
        id: 2,
        username: "hubot".into(),
        name: "Hubot".into(),
        avatar_url: None,
        web_url: String::new(),
        email: None,
        emails: vec![],
    };
    assert!(json::matches(&u, "HUB") && json::matches(&u, " ") && !json::matches(&u, "octo"));
}
#[test]
fn a_file_without_content_does_not_decode() {
    assert!(json::try_decode_content(&json!({"encoding": "none"})).is_none());
    assert!(json::try_decode_content(&json!({"content": "!!!"})).is_none());
    assert_eq!(json::try_decode_content(&json!({"content": "SGk=", "encoding": "base64"})), Some(b"Hi".to_vec()));
}

#[test]
fn only_a_pending_review_request_can_be_withdrawn() {
    let pr = json!({"requested_reviewers": [{"id": 1, "login": "octocat"}, {"id": 3, "login": "hubot"}]});
    assert_eq!(json::requested_logins(&pr, &[3]), Ok(vec!["hubot".to_string()]));
    // 2 reviewed (no longer requested): GitHub keeps the review, nothing to withdraw.
    assert_eq!(json::requested_logins(&pr, &[1, 2]), Err(vec![2]));
    assert_eq!(json::requested_logins(&json!({}), &[1]), Err(vec![1]));
}

#[test]
fn the_assignees_github_dropped_are_named() {
    let answer = json!({"assignees": [{"id": 3, "login": "Hubot"}]});
    assert_eq!(json::not_assigned(&answer, &["hubot".into(), "stranger".into()]), ["stranger"]);
    assert!(json::not_assigned(&answer, &["HUBOT".into()]).is_empty(), "logins are case-insensitive");
}

// --- auto-merge ---
#[test]
fn a_prs_auto_merge_says_who_enabled_it_and_the_method() {
    let pr = |auto: serde_json::Value| {
        json::pr(&json!({"number": 3, "title": "t", "state": "open", "user": {"id": 2, "login": "monalisa"}, "head": {"ref": "dev"}, "base": {"ref": "main"}, "auto_merge": auto})).unwrap().auto_merge
    };
    let set = pr(json!({"enabled_by": {"id": 3, "login": "hubot"}, "merge_method": "squash", "commit_title": "t", "commit_message": "m"})).unwrap();
    assert_eq!((set.enabled_by.map(|u| u.username), set.method), (Some("hubot".into()), Some(MergeMethod::Squash)));
    assert_eq!(pr(serde_json::Value::Null), None);
}

#[test]
fn a_review_body_names_the_event_and_carries_a_message_only_when_there_is_one() {
    let r = |event, body: &str| json::review_body(&ReviewSubmit { event, body: body.into() });
    assert_eq!(r(ReviewEvent::Comment, "Note"), json!({"event": "COMMENT", "body": "Note"}));
    assert_eq!(r(ReviewEvent::Approve, " "), json!({"event": "APPROVE"}));
    assert_eq!(r(ReviewEvent::RequestChanges, "Fix it"), json!({"event": "REQUEST_CHANGES", "body": "Fix it"}));
}

#[test]
fn the_viewer_subscription_is_on_only_when_subscribed() {
    assert_eq!(json::subscribed(&json!("SUBSCRIBED")), Some(true));
    assert_eq!(json::subscribed(&json!("IGNORED")), Some(false));
    assert_eq!(json::subscribed(&json!("UNSUBSCRIBED")), Some(false));
    assert_eq!(json::subscribed(&serde_json::Value::Null), None);
}

#[test]
fn the_merge_body_leaves_the_message_to_github() {
    let opts =
        MergeOptions { method: Some(MergeMethod::Squash), expected_sha: Some("abc".into()), ..Default::default() };
    assert_eq!(
        serde_json::Value::Object(super::merge_body(&opts).unwrap()),
        json!({"merge_method": "squash", "sha": "abc"})
    );
}

#[test]
fn the_enable_mutation_carries_the_method_and_head() {
    let opts =
        MergeOptions { method: Some(MergeMethod::Rebase), expected_sha: Some("abc".into()), ..Default::default() };
    let m = super::enable_auto_merge("PR_3", &opts).unwrap();
    assert!(m["query"].as_str().unwrap().contains("enablePullRequestAutoMerge"));
    assert_eq!(m["variables"], json!({"id": "PR_3", "method": "REBASE", "sha": "abc"}));
    assert!(
        super::enable_auto_merge(
            "PR_3",
            &MergeOptions { method: Some(MergeMethod::FastForward), ..Default::default() }
        )
        .is_err()
    );
}

#[test]
fn auto_merge_refusals_are_said_plainly() {
    assert_eq!(
        super::auto_merge_error(3, "Pull request Auto merge is not allowed for this repository").message,
        "Auto-merge isn't enabled for this repository"
    );
    assert_eq!(super::auto_merge_error(3, "Pull request is in clean status").message, "#3 can merge now: use Merge");
    assert_eq!(
        super::auto_merge_error(3, "Head branch was modified. Review and try the merge again.").message,
        "#3 changed since it was loaded: refresh and try again"
    );
    assert_eq!(super::auto_merge_error(3, "Something else").message, "GitHub: Something else");
}
// --- end auto-merge ---

// --- comment actions ---
#[test]
fn a_comments_summary_counts_its_reactions_and_carries_its_link() {
    let n = json::comment_note(&json!({"id": 41, "user": user_json(2, "monalisa"), "body": "b", "created_at": "2026-10-03T07:00:00Z",
        "html_url": "https://github.com/octo-org/widget/pull/3#issuecomment-41",
        "reactions": {"url": "x", "total_count": 3, "+1": 2, "-1": 0, "laugh": 0, "hooray": 0, "confused": 0, "heart": 1, "rocket": 0, "eyes": 0}})).unwrap();
    assert_eq!(n.web_url.as_deref(), Some("https://github.com/octo-org/widget/pull/3#issuecomment-41"));
    assert_eq!(
        n.reactions.iter().map(|r| (r.name.as_str(), r.count, r.mine)).collect::<Vec<_>>(),
        [("+1", 2, false), ("heart", 1, false)]
    );
    let list = json::reaction_list(
        &[
            json!({"id": 1, "content": "heart", "user": {"id": 2, "login": "monalisa"}}),
            json!({"id": 2, "content": "+1", "user": {"id": 1, "login": "octocat"}}),
        ],
        Some(1),
    );
    assert_eq!(
        list.iter().map(|r| (r.name.as_str(), r.mine, r.users.clone())).collect::<Vec<_>>(),
        [("+1", true, vec!["octocat".to_string()]), ("heart", false, vec!["monalisa".to_string()])]
    );
}

#[test]
fn a_comments_url_comes_from_its_discussion_and_a_reviews_summary_has_none() {
    let at = |d: &str, n: &str| super::comment_url("/repos/o/r", &NoteRef { discussion: d.into(), note: n.into() });
    assert_eq!(at("issue-41", "41").unwrap(), "/repos/o/r/issues/comments/41");
    assert_eq!(at("thread-51", "52").unwrap(), "/repos/o/r/pulls/comments/52");
    assert!(at("review-31", "review-31").is_err());
    assert!(at("issue-41", "41/../x").is_err());
}

fn served() -> (crate::test_server::TestServer, super::GitHubProvider, ForgeProject) {
    use crate::test_server::{Canned, TestServer};
    let s = TestServer::start(|_, head| {
        let line = head.lines().next().unwrap_or_default().to_string();
        let c = "/repos/octo-org/widget/issues/comments/41";
        if line.starts_with("get /user ") {
            Canned::json(200, r#"{"id": 1, "login": "octocat"}"#)
        } else if line.starts_with(&format!("get {c}/reactions?per_page=100 ")) {
            Canned::json(
                200,
                r#"[{"id": 7, "content": "+1", "user": {"id": 1, "login": "octocat"}}, {"id": 8, "content": "+1", "user": {"id": 2, "login": "monalisa"}}]"#,
            )
        } else if line.starts_with(&format!("post {c}/reactions ")) {
            Canned::json(201, r#"{"id": 9, "content": "rocket", "user": {"id": 1, "login": "octocat"}}"#)
        } else if line.starts_with(&format!("patch {c} ")) {
            Canned::json(
                200,
                r#"{"id": 41, "user": {"id": 1, "login": "octocat"}, "body": "Edited", "created_at": "2026-10-03T07:00:00Z"}"#,
            )
        } else if line.starts_with("delete ") {
            Canned { status: 204, headers: vec![], body: vec![] }
        } else {
            Canned::json(404, r#"{"message": "Not Found"}"#)
        }
    });
    let ep = crate::endpoints::HostEndpoints { api: s.base.clone(), web: s.base.clone(), avatars: None };
    let p =
        super::GitHubProvider::new("github.com", &ep, gitvolt_core::redact::Secret::new("ghp_FAKE-test-token"), None);
    let project = ForgeProject {
        kind: ForgeKind::GitHub,
        id: 1,
        host: "github.com".into(),
        path: "octo-org/widget".into(),
        name: "widget".into(),
        owner: "octo-org".into(),
        web_url: String::new(),
        default_branch: None,
        clone_https: String::new(),
        clone_ssh: String::new(),
        fork_of: None,
        updated_at: None,
        archived: false,
        owner_avatar_url: None,
    };
    (s, p, project)
}

fn lines(s: &crate::test_server::TestServer) -> Vec<String> {
    s.heads
        .lock()
        .unwrap()
        .iter()
        .map(|h| h.lines().next().unwrap_or_default().trim_end_matches(" http/1.1").to_string())
        .collect()
}

#[tokio::test]
async fn reacting_adds_or_removes_only_what_isnt_so_and_only_githubs_eight() {
    let (s, p, project) = served();
    let note = NoteRef { discussion: "issue-41".into(), note: "41".into() };
    let after = p.react(&project, 3, &note, "rocket", true).await.unwrap();
    assert_eq!(
        after.iter().map(|r| (r.name.as_str(), r.count, r.mine)).collect::<Vec<_>>(),
        [("+1", 2, true), ("rocket", 1, true)]
    );
    let after = p.react(&project, 3, &note, "+1", false).await.unwrap();
    assert_eq!(after.iter().map(|r| (r.name.as_str(), r.count, r.mine)).collect::<Vec<_>>(), [("+1", 1, false)]);
    p.react(&project, 3, &note, "+1", true).await.unwrap();
    assert_eq!(
        p.react(&project, 3, &note, "thumbsup", true).await.unwrap_err().message,
        "GitHub has no :thumbsup: reaction"
    );
    let c = "/repos/octo-org/widget/issues/comments/41/reactions";
    assert_eq!(
        lines(&s),
        [
            "get /user".to_string(),
            format!("get {c}?per_page=100"),
            format!("post {c}"),
            format!("get {c}?per_page=100"),
            format!("delete {c}/7"),
            format!("get {c}?per_page=100"),
        ],
        "already mine: nothing sent"
    );
}

#[tokio::test]
async fn a_failed_ask_of_who_the_user_is_isnt_repeated_on_every_poll() {
    use crate::test_server::{Canned, TestServer};
    let s = TestServer::start(|_, _| {
        Canned::json(403, r#"{"message": "Resource not accessible by personal access token"}"#)
    });
    let ep = crate::endpoints::HostEndpoints { api: s.base.clone(), web: s.base.clone(), avatars: None };
    let p =
        super::GitHubProvider::new("github.com", &ep, gitvolt_core::redact::Secret::new("ghp_FAKE-test-token"), None);
    assert_eq!(p.me_soft().await, None);
    assert_eq!(p.me_soft().await, None);
    assert_eq!(lines(&s), ["get /user"], "asked once");
    *p.me_failed.lock().unwrap() = Some(std::time::Instant::now() - super::ME_RETRY);
    assert_eq!(p.me_soft().await, None);
    assert_eq!(lines(&s).len(), 2, "asked again after ME_RETRY");
}

#[tokio::test]
async fn a_comment_is_edited_with_patch_and_deleted_on_its_own_url() {
    let (s, p, project) = served();
    let note = NoteRef { discussion: "issue-41".into(), note: "41".into() };
    assert_eq!(p.edit_note(&project, 3, &note, "Edited").await.unwrap().body, "Edited");
    p.delete_note(&project, 3, &NoteRef { discussion: "thread-51".into(), note: "52".into() }).await.unwrap();
    assert!(
        p.delete_note(&project, 3, &NoteRef { discussion: "review-31".into(), note: "review-31".into() })
            .await
            .is_err()
    );
    assert_eq!(
        lines(&s),
        ["patch /repos/octo-org/widget/issues/comments/41", "delete /repos/octo-org/widget/pulls/comments/52"]
    );
}

#[tokio::test]
async fn review_threads_come_from_one_query_and_resolve_by_their_node_id() {
    use crate::test_server::{Canned, TestServer};
    let s = TestServer::start(|_, head| {
        let line = head.lines().next().unwrap_or_default().to_string();
        if line.contains("/pulls/3/comments") {
            Canned::json(
                200,
                r#"[{"id": 51, "user": {"id": 3, "login": "hubot"}, "body": "Why?", "created_at": "2026-10-03T08:01:00Z", "path": "README.md", "line": 2, "side": "RIGHT", "diff_hunk": "@@ -1 +1,2 @@\n+x"}]"#,
            )
        } else if line.starts_with("post /graphql ") {
            Canned::json(
                200,
                r#"{"data": {"repository": {"pullRequest": {"reviewThreads": {"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": [{"id": "PRRT_51", "isResolved": true, "resolvedBy": {"login": "monalisa"}, "comments": {"nodes": [{"databaseId": 51}]}}]}}}, "unresolveReviewThread": {"thread": {"isResolved": false, "resolvedBy": null}}}}"#,
            )
        } else {
            Canned::json(200, "[]")
        }
    });
    let ep = crate::endpoints::HostEndpoints { api: s.base.clone(), web: s.base.clone(), avatars: None };
    let p =
        super::GitHubProvider::new("github.com", &ep, gitvolt_core::redact::Secret::new("ghp_FAKE-test-token"), None);
    let (_other, _, project) = served();
    let ds = p.discussions(&project, 3).await.unwrap().value;
    assert_eq!(
        (ds[0].id.as_str(), ds[0].resolvable, ds[0].resolved, ds[0].resolved_by.as_deref()),
        ("thread-51", true, true, Some("monalisa"))
    );
    assert_eq!(
        p.resolve(&project, 3, "thread-51", false).await.unwrap(),
        ThreadState { resolved: false, resolved_by: None }
    );
    let graphql: Vec<String> =
        s.heads.lock().unwrap().iter().filter(|h| h.starts_with("post /graphql")).cloned().collect();
    assert_eq!(graphql.len(), 2, "the threads once, then the mutation with the node id kept from it");
    assert!(p.resolve(&project, 3, "issue-41", true).await.is_err());
}

/// While the comments and reviews come back unchanged, the threads' states are what GraphQL
/// said last; a write (here a resolve) asks again.
#[tokio::test]
async fn review_threads_are_asked_again_only_once_something_changed() {
    use crate::test_server::{Canned, TestServer};
    let s = TestServer::start(|_, head| {
        let line = head.lines().next().unwrap_or_default().to_string();
        if line.starts_with("post /graphql ") {
            Canned::json(
                200,
                r#"{"data": {"repository": {"pullRequest": {"reviewThreads": {"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": [{"id": "PRRT_51", "isResolved": false, "resolvedBy": null, "comments": {"nodes": [{"databaseId": 51}]}}]}}}, "resolveReviewThread": {"thread": {"isResolved": true, "resolvedBy": {"login": "octocat"}}}}}"#,
            )
        } else if head.contains("if-none-match") {
            Canned::json(304, "")
        } else if line.contains("/pulls/3/comments") {
            Canned::json(200, r#"[{"id": 51, "user": {"id": 3, "login": "hubot"}, "body": "Why?", "created_at": "2026-10-03T08:01:00Z", "path": "README.md", "line": 2, "side": "RIGHT", "diff_hunk": "@@ -1 +1,2 @@\n+x"}]"#).header("ETag", "\"c1\"")
        } else {
            Canned::json(200, "[]").header("ETag", "\"e1\"")
        }
    });
    let ep = crate::endpoints::HostEndpoints { api: s.base.clone(), web: s.base.clone(), avatars: None };
    let p =
        super::GitHubProvider::new("github.com", &ep, gitvolt_core::redact::Secret::new("ghp_FAKE-test-token"), None);
    let (_other, _, project) = served();
    let graphql = || s.heads.lock().unwrap().iter().filter(|h| h.starts_with("post /graphql")).count();
    p.discussions(&project, 3).await.unwrap();
    let again = p.discussions(&project, 3).await.unwrap().value;
    assert!(again[0].resolvable && !again[0].resolved, "the kept states");
    assert_eq!(graphql(), 1, "the comments unchanged: no second query");
    p.resolve(&project, 3, "thread-51", true).await.unwrap();
    p.discussions(&project, 3).await.unwrap();
    assert_eq!(graphql(), 3, "the resolve, then the threads asked again after it");
}

#[tokio::test]
async fn who_reacted_is_asked_only_for_comments_whose_counts_changed() {
    use crate::test_server::{Canned, TestServer};
    let counts = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(1));
    let c2 = counts.clone();
    let s = TestServer::start(move |_, head| {
        let line = head.lines().next().unwrap_or_default().to_string();
        let n = c2.load(std::sync::atomic::Ordering::SeqCst);
        if line.starts_with("get /user ") {
            Canned::json(200, r#"{"id": 1, "login": "octocat"}"#)
        } else if line.contains("/issues/3/comments") {
            Canned::json(
                200,
                &format!(
                    r#"[{{"id": 41, "user": {{"id": 2, "login": "monalisa"}}, "body": "b", "created_at": "2026-10-03T07:00:00Z", "reactions": {{"+1": {n}}}}}, {{"id": 42, "user": {{"id": 2, "login": "monalisa"}}, "body": "c", "created_at": "2026-10-03T07:01:00Z", "reactions": {{"+1": 0}}}}]"#
                ),
            )
        } else if line.contains("/issues/comments/41/reactions") {
            let items: Vec<String> = (0..n)
                .map(|i| format!(r#"{{"id": {i}, "content": "+1", "user": {{"id": {}, "login": "u{i}"}}}}"#, i + 1))
                .collect();
            Canned::json(200, &format!("[{}]", items.join(",")))
        } else {
            Canned::json(200, "[]")
        }
    });
    let ep = crate::endpoints::HostEndpoints { api: s.base.clone(), web: s.base.clone(), avatars: None };
    let p =
        super::GitHubProvider::new("github.com", &ep, gitvolt_core::redact::Secret::new("ghp_FAKE-test-token"), None);
    let (_other, _, project) = served();
    let ds = p.discussions(&project, 3).await.unwrap().value;
    assert_eq!(
        (ds[0].notes[0].reactions[0].mine, ds[0].notes[0].reactions[0].users.clone()),
        (true, vec!["u0".to_string()])
    );
    assert!(ds[1].notes[0].reactions.is_empty());
    let asked = |s: &TestServer| s.heads.lock().unwrap().iter().filter(|h| h.contains("/reactions")).count();
    assert_eq!(asked(&s), 1);
    p.discussions(&project, 3).await.unwrap();
    assert_eq!(asked(&s), 1, "the same counts: who reacted is kept");
    counts.store(2, std::sync::atomic::Ordering::SeqCst);
    let ds = p.discussions(&project, 3).await.unwrap().value;
    assert_eq!((asked(&s), ds[0].notes[0].reactions[0].count), (2, 2));
    assert_eq!(s.heads.lock().unwrap().iter().filter(|h| h.starts_with("get /user ")).count(), 1, "the user once");
}
// --- end comment actions ---

// --- review comments ---
fn rl(kind: LineKind, old: u32, new: u32) -> ReviewLine {
    ReviewLine { kind, old_line: old, new_line: new }
}

fn review_comment(start: Option<ReviewLine>, end: ReviewLine) -> NewReviewComment {
    let refs = DiffRefs { base_sha: "b".into(), start_sha: "b".into(), head_sha: "h".into() };
    NewReviewComment {
        anchor: ReviewAnchor { path: "README.md".into(), old_path: "README.md".into(), start, end },
        body: "Both?".into(),
        refs,
    }
}

#[test]
fn a_comment_names_its_lines_sides_left_for_removed_right_for_the_rest() {
    let range = review_comment(Some(rl(LineKind::Context, 1, 1)), rl(LineKind::Added, 2, 2));
    assert_eq!(
        json::thread_variables(&range, "PRR_9"),
        json!({"review": "PRR_9", "path": "README.md", "body": "Both?", "line": 2, "side": "RIGHT", "startLine": 1, "startSide": "RIGHT"})
    );
    let removed = review_comment(None, rl(LineKind::Removed, 3, 2));
    assert_eq!(json::thread_variables(&removed, "PRR_9")["side"], "LEFT");
    assert_eq!(
        json::comment_body(&removed),
        json!({"body": "Both?", "commit_id": "h", "path": "README.md", "line": 3, "side": "LEFT"})
    );
    assert_eq!(json::comment_body(&range)["start_line"], 1);
}

#[test]
fn the_pending_review_and_its_comments_read_from_rest_and_graphql() {
    let me = json!({"id": 1, "login": "octocat"});
    let reviews = [
        json!({"id": 8, "node_id": "PRR_8", "state": "COMMENTED", "user": me}),
        json!({"id": 9, "node_id": "PRR_9", "state": "PENDING", "user": me}),
    ];
    assert_eq!(json::pending_review(&reviews, 1), Some((9, "PRR_9".to_string())));
    assert_eq!(json::pending_review(&reviews, 2), None);
    let d = json::draft(&json!({"id": 7, "node_id": "PRRC_7", "body": "Why?", "path": "README.md", "line": 2, "side": "RIGHT", "diff_hunk": "@@ -1 +1,2 @@\n Readme\n+Second line", "user": me})).unwrap();
    assert_eq!(
        (d.id.as_str(), d.position.as_ref().unwrap().line, d.position.as_ref().unwrap().outdated),
        ("PRRC_7", Some(2), false)
    );
    let t = json::thread_draft(&json!({"id": "PRRT_7", "path": "README.md", "line": 3, "startLine": 1, "diffSide": "LEFT", "startDiffSide": "LEFT", "isOutdated": false, "comments": {"nodes": [{"id": "PRRC_7", "body": "Gone?"}]}})).unwrap();
    let pos = t.position.unwrap();
    assert_eq!((t.id.as_str(), pos.line, pos.old_line, pos.start_old_line), ("PRRC_7", None, Some(3), Some(1)));
    let files = json::review_files(&[
        json!({"filename": "a.md", "patch": "@@ -1 +1,2 @@\n a\n+b", "changes": 1}),
        json!({"filename": "big.json", "previous_filename": "old.json", "changes": 9000}),
        json!({"filename": "logo.png", "changes": 0}),
    ]);
    assert_eq!((files[0].lines.len(), files[0].unsent), (2, false));
    // No patch: GitHub still takes comments on it, so the core works its lines out.
    assert_eq!(
        (files[1].lines.len(), files[1].unsent, files[1].too_large, files[1].old_path.as_str()),
        (0, true, false, "old.json")
    );
    assert_eq!((files[2].unsent, files[2].too_large), (false, false), "a binary file: nothing to work out");
}

#[test]
fn a_pending_comment_is_no_thread_and_an_outdated_one_says_so() {
    let u = json!({"id": 2, "login": "hubot"});
    let reviews = [json!({"id": 9, "state": "PENDING", "user": u, "body": ""})];
    let comments = [
        json!({"id": 7, "pull_request_review_id": 9, "user": u, "body": "Draft", "created_at": "2026-10-03T08:00:00Z", "path": "README.md", "line": 2, "side": "RIGHT"}),
        json!({"id": 8, "pull_request_review_id": 10, "user": u, "body": "Old", "created_at": "2026-10-03T08:01:00Z", "path": "README.md", "line": null, "original_line": 2, "side": "RIGHT"}),
    ];
    let ds = json::discussions(&[], &comments, &reviews);
    assert_eq!(ds.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["thread-8"]);
    let pos = ds[0].notes[0].position.as_ref().unwrap();
    assert_eq!((pos.line, pos.outdated), (Some(2), true));
    let on_the_file = json!({"id": 9, "user": u, "body": "Whole file", "created_at": "2026-10-03T08:02:00Z", "path": "README.md", "subject_type": "file", "line": null, "original_line": null, "side": "RIGHT"});
    let pos = json::discussions(&[], &[on_the_file], &[]).remove(0).notes.remove(0).position.unwrap();
    assert_eq!((pos.line, pos.old_line, pos.outdated), (None, None, false), "a file's comment has no line to lose");
}

#[test]
fn a_single_comment_refused_for_a_pending_review_is_said_plainly() {
    use gitvolt_core::error::{GbError, GbErrorKind};
    let e = GbError::new(
        GbErrorKind::InvalidInput,
        "github.com: Validation Failed: user_id can only have one pending review per pull request",
    );
    assert_eq!(super::reviews::single_comment_refused(e).message, super::SINGLE_WHILE_PENDING);
    // As github.com sends it: the reason a plain string in `errors`.
    let e = crate::http::status_error(
        "github.com",
        422,
        br#"{"message":"Unprocessable Entity","errors":["User can only have one pending review per pull request"]}"#,
    );
    assert_eq!(super::reviews::single_comment_refused(e).message, super::SINGLE_WHILE_PENDING);
    let other = GbError::new(GbErrorKind::InvalidInput, "github.com: Validation Failed: line must be part of the diff");
    assert!(super::reviews::single_comment_refused(other).message.contains("part of the diff"));
}

#[tokio::test]
async fn a_first_draft_starts_the_pending_review_on_the_head_then_adds_its_thread() {
    use crate::test_server::{Canned, TestServer};
    let s = TestServer::start(|_, head| {
        let line = head.lines().next().unwrap_or_default().to_string();
        let pull = "/repos/octo-org/widget/pulls/3";
        if line.starts_with("get /user ") {
            Canned::json(200, r#"{"id": 1, "login": "octocat"}"#)
        } else if line.starts_with(&format!("get {pull}/reviews?per_page=100 ")) {
            Canned::json(200, "[]")
        } else if line.starts_with(&format!("get {pull} ")) {
            Canned::json(200, r#"{"number": 3, "node_id": "PR_3", "head": {"sha": "h"}, "base": {"sha": "b"}}"#)
        } else if line.starts_with("post /graphql ") {
            Canned::json(
                200,
                r#"{"data": {"addPullRequestReview": {"pullRequestReview": {"id": "PRR_9"}}, "addPullRequestReviewThread": {"thread": {"id": "PRRT_7", "path": "README.md", "line": 2, "startLine": 1, "diffSide": "RIGHT", "startDiffSide": "RIGHT", "isOutdated": false, "comments": {"nodes": [{"id": "PRRC_7", "body": "Both?"}]}}}}}"#,
            )
        } else {
            Canned::json(404, r#"{"message": "Not Found"}"#)
        }
    });
    let ep = crate::endpoints::HostEndpoints { api: s.base.clone(), web: s.base.clone(), avatars: None };
    let p =
        super::GitHubProvider::new("github.com", &ep, gitvolt_core::redact::Secret::new("ghp_FAKE-test-token"), None);
    let (_other, _, project) = served();
    let d = p
        .add_draft(&project, 3, &review_comment(Some(rl(LineKind::Context, 1, 1)), rl(LineKind::Added, 2, 2)))
        .await
        .unwrap();
    assert_eq!((d.id.as_str(), d.position.unwrap().start_line), ("PRRC_7", Some(1)));
    let bodies: Vec<Value> = s
        .bodies
        .lock()
        .unwrap()
        .iter()
        .filter(|b| b.contains("mutation"))
        .map(|b| serde_json::from_str(b).unwrap())
        .collect();
    assert_eq!(
        (bodies[0]["variables"]["pr"].clone(), bodies[0]["variables"]["commit"].clone()),
        (json!("PR_3"), json!("h"))
    );
    assert_eq!(
        (bodies[1]["variables"]["review"].clone(), bodies[1]["variables"]["startLine"].clone()),
        (json!("PRR_9"), json!(1))
    );
}

#[tokio::test]
async fn a_first_draft_that_lost_the_race_to_start_the_review_goes_into_the_other_ones() {
    use crate::test_server::{Canned, TestServer};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (reads, posts) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (r2, p2) = (reads.clone(), posts.clone());
    let s = TestServer::start(move |_, head| {
        let line = head.lines().next().unwrap_or_default().to_string();
        let pull = "/repos/octo-org/widget/pulls/3";
        if line.starts_with("get /user ") {
            Canned::json(200, r#"{"id": 1, "login": "octocat"}"#)
        } else if line.starts_with(&format!("get {pull}/reviews?per_page=100 ")) {
            // None pending at first; the other draft's review by the time it's read again.
            if r2.fetch_add(1, Ordering::SeqCst) == 0 {
                Canned::json(200, "[]")
            } else {
                Canned::json(
                    200,
                    r#"[{"id": 5, "node_id": "PRR_5", "state": "PENDING", "user": {"id": 1, "login": "octocat"}}]"#,
                )
            }
        } else if line.starts_with(&format!("get {pull} ")) {
            Canned::json(200, r#"{"number": 3, "node_id": "PR_3", "head": {"sha": "h"}, "base": {"sha": "b"}}"#)
        } else if line.starts_with("post /graphql ") {
            if p2.fetch_add(1, Ordering::SeqCst) == 0 {
                Canned::json(
                    200,
                    r#"{"data": {"addPullRequestReview": null}, "errors": [{"message": "User can only have one pending review per pull request"}]}"#,
                )
            } else {
                Canned::json(
                    200,
                    r#"{"data": {"addPullRequestReviewThread": {"thread": {"id": "PRRT_7", "path": "README.md", "line": 2, "diffSide": "RIGHT", "isOutdated": false, "comments": {"nodes": [{"id": "PRRC_7", "body": "Both?"}]}}}}}"#,
                )
            }
        } else {
            Canned::json(404, r#"{"message": "Not Found"}"#)
        }
    });
    let ep = crate::endpoints::HostEndpoints { api: s.base.clone(), web: s.base.clone(), avatars: None };
    let p =
        super::GitHubProvider::new("github.com", &ep, gitvolt_core::redact::Secret::new("ghp_FAKE-test-token"), None);
    let (_other, _, project) = served();
    let d = p.add_draft(&project, 3, &review_comment(None, rl(LineKind::Added, 2, 2))).await.unwrap();
    assert_eq!(d.id, "PRRC_7");
    let bodies: Vec<Value> = s
        .bodies
        .lock()
        .unwrap()
        .iter()
        .filter(|b| b.contains("mutation"))
        .map(|b| serde_json::from_str(b).unwrap())
        .collect();
    assert_eq!(bodies.len(), 2, "no second review started, none deleted: {bodies:?}");
    assert_eq!(bodies[1]["variables"]["review"], "PRR_5");
    assert_eq!(reads.load(Ordering::SeqCst), 2, "the pending review read again once");
}

#[tokio::test]
async fn a_review_started_for_a_refused_thread_is_taken_back() {
    use crate::test_server::{Canned, TestServer};
    let s = TestServer::start(|_, head| {
        let line = head.lines().next().unwrap_or_default().to_string();
        let pull = "/repos/octo-org/widget/pulls/3";
        if line.starts_with("get /user ") {
            Canned::json(200, r#"{"id": 1, "login": "octocat"}"#)
        } else if line.starts_with(&format!("get {pull}/reviews?per_page=100 ")) {
            Canned::json(200, "[]")
        } else if line.starts_with(&format!("get {pull} ")) {
            Canned::json(200, r#"{"number": 3, "node_id": "PR_3", "head": {"sha": "h"}, "base": {"sha": "b"}}"#)
        } else if line.starts_with("post /graphql ") {
            // No thread and no reason (GitHub does this for a line it won't take).
            Canned::json(
                200,
                r#"{"data": {"addPullRequestReview": {"pullRequestReview": {"id": "PRR_9"}}, "addPullRequestReviewThread": {"thread": null}, "deletePullRequestReview": {"clientMutationId": null}}}"#,
            )
        } else {
            Canned::json(404, r#"{"message": "Not Found"}"#)
        }
    });
    let ep = crate::endpoints::HostEndpoints { api: s.base.clone(), web: s.base.clone(), avatars: None };
    let p =
        super::GitHubProvider::new("github.com", &ep, gitvolt_core::redact::Secret::new("ghp_FAKE-test-token"), None);
    let (_other, _, project) = served();
    let e = p.add_draft(&project, 3, &review_comment(None, rl(LineKind::Added, 9, 9))).await.unwrap_err();
    assert_eq!(e.message, super::THREAD_REFUSED);
    let bodies: Vec<Value> = s
        .bodies
        .lock()
        .unwrap()
        .iter()
        .filter(|b| b.contains("mutation"))
        .map(|b| serde_json::from_str(b).unwrap())
        .collect();
    assert_eq!(bodies.len(), 3, "{bodies:?}");
    assert!(
        bodies[2]["query"].as_str().unwrap().contains("deletePullRequestReview(")
            && bodies[2]["variables"]["review"] == "PRR_9",
        "{bodies:?}"
    );
}
// --- end review comments ---

// --- branch update ---
fn pr_json(extra: Value) -> Value {
    let mut v = json!({"number": 3, "node_id": "PR_3", "title": "Dev", "state": "open", "merged": false, "draft": false, "user": {"id": 2, "login": "monalisa"},
        "head": {"ref": "dev", "sha": "a".repeat(40), "repo": {"full_name": "octo-org/widget"}}, "base": {"ref": "main", "repo": {"full_name": "octo-org/widget"}},
        "html_url": "", "mergeable": true, "mergeable_state": "behind"});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

#[test]
fn update_branch_is_offered_while_open_and_pushable_with_githubs_behind() {
    let both = Some(BranchUpdateOffer {
        behind: None,
        forge_behind: true,
        kinds: vec![BranchUpdate::Merge, BranchUpdate::Rebase],
        in_progress: false,
    });
    assert_eq!(json::update_offer(&pr_json(json!({})), None), both);
    // GitHub says behind only when the base requires up-to-date branches: offered either way.
    assert_eq!(
        json::update_offer(&pr_json(json!({"mergeable_state": "clean"})), None).map(|o| o.forge_behind),
        Some(false)
    );
    assert_eq!(json::update_offer(&pr_json(json!({"state": "closed"})), None), None);
    assert_eq!(
        json::update_offer(&pr_json(json!({"mergeable_state": "dirty"})), None),
        None,
        "conflicts: GitHub would refuse"
    );
    let fork = |extra: Value| {
        let mut v = pr_json(extra);
        v["head"]["repo"]["full_name"] = json!("monalisa/widget");
        v
    };
    assert_eq!(json::update_offer(&fork(json!({})), Some(1)), None, "someone else's fork");
    assert_eq!(json::update_offer(&fork(json!({})), Some(2)), both, "the author's own fork");
    assert_eq!(json::update_offer(&fork(json!({"maintainer_can_modify": true})), Some(1)), both);
}

#[test]
fn update_refusals_are_said_plainly() {
    let moved = crate::http::status_error(
        "github.com",
        422,
        br#"{"message": "expected head sha didn't match current head ref."}"#,
    );
    assert_eq!(super::update_refused(3, moved).message, "#3 changed since it was loaded: refresh and try again");
    let e = super::update_refused(
        3,
        crate::http::status_error("github.com", 403, br#"{"message": "Resource not accessible by integration"}"#),
    );
    assert_eq!(
        (e.kind, e.message.as_str()),
        (
            gitvolt_core::error::GbErrorKind::InvalidInput,
            "GitHub can't update #3's branch: Resource not accessible by integration"
        )
    );
    assert_eq!(
        super::update_error(3, "Head branch was modified. Review and try the merge again.").message,
        "#3 changed since it was loaded: refresh and try again"
    );
    assert_eq!(
        super::update_error(3, "merge conflict between base and head").message,
        "GitHub couldn't update #3's branch: merge conflict between base and head"
    );
}

/// A GitHub whose PR 3 updates: `answer` for the update itself; each GET of the PR after it
/// answers the moved head.
fn served_update(
    answer: impl Fn(&str) -> Option<crate::test_server::Canned> + Send + Sync + 'static,
) -> (crate::test_server::TestServer, super::GitHubProvider, ForgeProject) {
    use crate::test_server::{Canned, TestServer};
    use std::sync::atomic::{AtomicBool, Ordering};
    let updated = AtomicBool::new(false);
    let s = TestServer::start(move |_, head| {
        let line = head.lines().next().unwrap_or_default().to_string();
        if line.starts_with("get /repos/octo-org/widget/pulls/3 ") {
            let sha = if updated.load(Ordering::SeqCst) { "b" } else { "a" };
            return Canned::json(200, &pr_json(json!({})).to_string().replace(&"a".repeat(40), &sha.repeat(40)));
        }
        match answer(&line) {
            Some(c) => {
                updated.store(c.status < 300, Ordering::SeqCst);
                c
            }
            None => Canned::json(404, r#"{"message": "Not Found"}"#),
        }
    });
    let ep = crate::endpoints::HostEndpoints { api: s.base.clone(), web: s.base.clone(), avatars: None };
    let p =
        super::GitHubProvider::new("github.com", &ep, gitvolt_core::redact::Secret::new("ghp_FAKE-test-token"), None);
    let (_other, _, project) = served();
    (s, p, project)
}

#[tokio::test]
async fn update_branch_merges_with_rest_or_rebases_with_graphql_then_waits_for_the_head_to_move() {
    use crate::test_server::Canned;
    let (s, p, project) = served_update(|line| {
        line.starts_with("put /repos/octo-org/widget/pulls/3/update-branch ").then(|| {
            Canned::json(202, r#"{"message": "Updating pull request branch.", "url": "https://github.example/x"}"#)
        })
    });
    let mr = p.update_branch(&project, 3, BranchUpdate::Merge, Some(&"a".repeat(40))).await.unwrap();
    assert_eq!(mr.head_sha, Some("b".repeat(40)));
    assert_eq!(lines(&s), ["put /repos/octo-org/widget/pulls/3/update-branch", "get /repos/octo-org/widget/pulls/3"]);
    assert_eq!(
        serde_json::from_str::<Value>(&s.bodies.lock().unwrap()[0]).unwrap(),
        json!({"expected_head_sha": "a".repeat(40)})
    );

    let (s, p, project) = served_update(|line| {
        line.starts_with("post /graphql ")
            .then(|| Canned::json(200, r#"{"data": {"updatePullRequestBranch": {"pullRequest": {"number": 3}}}}"#))
    });
    let mr = p.update_branch(&project, 3, BranchUpdate::Rebase, None).await.unwrap();
    assert_eq!(mr.head_sha, Some("b".repeat(40)));
    assert_eq!(
        lines(&s),
        ["get /repos/octo-org/widget/pulls/3", "post /graphql", "get /repos/octo-org/widget/pulls/3"]
    );
    let sent: Value = serde_json::from_str(&s.bodies.lock().unwrap()[1]).unwrap();
    assert!(sent["query"].as_str().unwrap().contains("updatePullRequestBranch("), "{sent}");
    assert_eq!(sent["variables"], json!({"id": "PR_3", "sha": "a".repeat(40), "method": "REBASE"}));
    // GitHub has no rebase without checks.
    assert_eq!(
        p.update_branch(&project, 3, BranchUpdate::RebaseSkipCi, None).await.unwrap_err().kind,
        gitvolt_core::error::GbErrorKind::InvalidInput
    );
}

#[tokio::test]
async fn a_refused_update_says_why_and_waits_for_nothing() {
    use crate::test_server::Canned;
    let (s, p, project) = served_update(|line| {
        line.starts_with("put ")
            .then(|| Canned::json(422, r#"{"message": "expected head sha didn't match current head ref."}"#))
    });
    let e = p.update_branch(&project, 3, BranchUpdate::Merge, Some("c")).await.unwrap_err();
    assert_eq!(e.message, "#3 changed since it was loaded: refresh and try again");
    assert!(!e.message.contains("ghp_"), "never the token");
    assert_eq!(lines(&s).len(), 1);
}
// --- end branch update ---

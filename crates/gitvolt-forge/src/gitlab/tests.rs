use super::json;
use gitvolt_core::forge::*;

#[test]
fn the_user_carries_its_emails() {
    let u = json::user(&json!({"id": 7, "username": "ada", "email": "ada@example.com", "public_email": "pub@example.com", "commit_email": "ada@example.com"})).unwrap();
    assert_eq!(u.emails, ["ada@example.com", "pub@example.com"]);
    let u = json::user(&json!({"id": 7, "username": "ada", "public_email": "", "commit_email": null})).unwrap();
    assert!(u.emails.is_empty());
}

#[test]
fn normalizes_a_user_preferring_the_public_email() {
    let u = json::user(&json!({"id": 7, "username": "ada", "name": "", "avatar_url": "https://g/a.png", "web_url": "https://g/ada", "public_email": "", "email": "ada@corp.example"})).unwrap();
    assert_eq!(
        u,
        ForgeUser {
            id: 7,
            username: "ada".into(),
            name: "ada".into(),
            avatar_url: Some("https://g/a.png".into()),
            web_url: "https://g/ada".into(),
            email: Some("ada@corp.example".into()),
            emails: vec!["ada@corp.example".into()]
        }
    );
    assert!(json::user(&json!({"id": 7})).is_none());
}

#[test]
fn normalizes_a_fork_and_its_settings() {
    let v = json!({
        "id": 77, "name": "project", "path_with_namespace": "alice/project", "namespace": {"full_path": "alice", "kind": "user", "avatar_url": "https://g/uploads/-/system/user/avatar/7/a.png"},
        "web_url": "https://g/alice/project", "default_branch": "main", "http_url_to_repo": "https://g/alice/project.git",
        "ssh_url_to_repo": "git@g:alice/project.git", "forked_from_project": {"path_with_namespace": "group/project"},
        "last_activity_at": "2026-10-04T12:00:00.000Z", "archived": false,
        "merge_method": "rebase_merge", "squash_option": "always", "remove_source_branch_after_merge": true
    });
    let p = json::project("g", &v).unwrap();
    assert_eq!(
        (p.kind, p.id, p.owner.as_str(), p.fork_of.as_deref(), p.updated_at),
        (ForgeKind::GitLab, 77, "alice", Some("group/project"), Some(1_791_115_200))
    );
    assert_eq!(p.owner_avatar_url.as_deref(), Some("https://g/uploads/-/system/user/avatar/7/a.png"));
    let group = json::project("g", &json!({"id": 1, "path_with_namespace": "group/project", "namespace": {"full_path": "group", "kind": "group", "avatar_url": "https://g/uploads/g.png"}})).unwrap();
    assert_eq!(group.owner_avatar_url.as_deref(), Some("https://g/uploads/g.png"), "a group's too");
    assert_eq!(
        json::settings(&v),
        ForgeProjectSettings {
            merge_methods: vec![MergeMethod::SemiLinear],
            squash: SquashOption::Always,
            delete_source_branch: true
        }
    );
    assert_eq!(
        json::settings(&json!({})),
        ForgeProjectSettings {
            merge_methods: vec![MergeMethod::Merge],
            squash: SquashOption::DefaultOff,
            delete_source_branch: false
        }
    );
}

#[test]
fn the_api_scope_is_what_writes() {
    assert_eq!(json::token_write(&json!({"scopes": ["api", "read_user"]})), WriteAccess::Yes);
    assert_eq!(json::token_write(&json!({"scopes": ["read_api"]})), WriteAccess::No { missing: "api".into() });
}

#[test]
fn strips_the_draft_prefix_and_maps_states() {
    assert_eq!(json::strip_draft("Draft: Explore"), "Explore");
    assert_eq!(json::strip_draft("[Draft] Explore"), "Explore");
    assert_eq!(json::strip_draft("WIP: Explore"), "Explore");
    assert_eq!(json::strip_draft("Drafting the plan"), "Drafting the plan");
    assert_eq!(json::mr_state("opened", true), Some(MrState::Draft));
    assert_eq!(json::mr_state("locked", false), Some(MrState::Merging), "GitLab locks it while merging");
    assert_eq!(
        json::merge_status(&json!({"state": "locked"})),
        MergeStatus::Blocked { reason: "It's being merged".into() }
    );
    assert_eq!(json::mr_state("weird", false), None);
    let v = json!({"iid": 5, "title": "Draft: Explore", "draft": true, "state": "opened", "author": {"id": 7, "username": "ada", "name": "Ada"}, "source_branch": "x", "target_branch": "main", "sha": "abc", "labels": ["a"], "updated_at": "2026-10-04T12:00:00Z", "has_conflicts": true});
    let m = json::mr(&v, "group/project", "group/project").unwrap();
    assert_eq!(
        (m.title.as_str(), m.state, m.conflicts, m.updated_at, m.labels.clone()),
        ("Explore", MrState::Draft, Some(true), 1_791_115_200, vec!["a".to_string()])
    );
}

#[test]
fn an_mr_whose_description_has_gitvolts_stack_table_is_stacked() {
    let v = |d: serde_json::Value| json!({"iid": 5, "title": "t", "state": "opened", "author": {"id": 7, "username": "ada"}, "source_branch": "x", "target_branch": "main", "web_url": "u", "description": d});
    assert!(
        json::mr(
            &v("Intro\n\n<!-- gitvolt-stack:start -->\n| table |\n<!-- gitvolt-stack:end -->".into()),
            "group/project",
            "group/project"
        )
        .unwrap()
        .stacked
    );
    assert!(!json::mr(&v("Plain text".into()), "group/project", "group/project").unwrap().stacked);
    assert!(
        !json::mr(&v(serde_json::Value::Null), "group/project", "group/project").unwrap().stacked,
        "an MR with no description"
    );
    assert!(
        json::created_mr(
            &v("<!-- gitvolt-stack:start -->\nT\n<!-- gitvolt-stack:end -->".into()),
            "group/project",
            "group/project"
        )
        .unwrap()
        .stacked
    );
}

#[test]
fn pipelines_merge_statuses_and_approvals() {
    assert_eq!(json::pipeline_status("waiting_for_resource"), Some(PipelineStatus::Pending));
    assert_eq!(json::pipeline_status("canceling"), Some(PipelineStatus::Canceled));
    let by = json::pipelines_by_sha(
        &json!([{"sha": "a", "status": "failed"}, {"sha": "a", "status": "success"}, {"sha": "b", "status": "manual", "web_url": "u"}]),
    );
    assert_eq!(by["a"].status, PipelineStatus::Failed, "the newest of a commit's pipelines");
    assert_eq!(by["b"].web_url.as_deref(), Some("u"));
    let status = |s: &str| json::merge_status(&json!({"state": "opened", "detailed_merge_status": s}));
    assert_eq!(status("mergeable"), MergeStatus::Mergeable);
    assert_eq!(status("checking"), MergeStatus::Checking);
    assert_eq!(status("ci_must_pass"), MergeStatus::Blocked { reason: "The pipeline must succeed first".into() });
    assert_eq!(status("something_new"), MergeStatus::Blocked { reason: "GitLab says: something new".into() });
    // Every documented status has its own reason: none falls through to GitLab's own words
    // (which read "Merge is blocked: GitLab says: can be merged" for a legacy value).
    for s in json::DETAILED_MERGE_STATUSES {
        assert!(!matches!(status(s), MergeStatus::Blocked { reason } if reason.starts_with("GitLab says")), "{s}");
    }
    assert_eq!(
        json::merge_status(&json!({"state": "merged"})),
        MergeStatus::Blocked { reason: "It's merged already".into() }
    );
    assert_eq!(
        json::merge_status(&json!({"state": "opened", "merge_status": "cannot_be_merged"})),
        MergeStatus::Blocked { reason: "It has conflicts: rebase or merge the target branch first".into() }
    );
    let grace = json!({"user": {"id": 8, "username": "grace", "name": "Grace"}});
    let r = json::review(
        &json!({"detailed_merge_status": "not_approved"}),
        Some(&json!({"approved_by": [grace.clone()], "approvals_required": 2})),
    );
    assert_eq!((r.decision, r.approvals, r.approvals_required), (ReviewDecision::ReviewRequired, 1, Some(2)));
    assert_eq!(
        json::review(&json!({}), Some(&json!({"approved_by": [grace], "approvals_required": 0}))).decision,
        ReviewDecision::Approved
    );
    assert_eq!(
        json::review(&json!({"detailed_merge_status": "requested_changes"}), None).decision,
        ReviewDecision::ChangesRequested
    );
}

#[test]
fn a_snippet_ends_at_the_commented_line() {
    let diff = "@@ -1,4 +1,5 @@\n one\n-two\n+zwei\n+drei\n three\n";
    assert_eq!(json::snippet(diff, Some(3), None).as_deref(), Some("-two\n+zwei\n+drei"));
    assert_eq!(json::snippet(diff, None, Some(2)).as_deref(), Some(" one\n-two"));
    assert_eq!(json::snippet(diff, Some(4), None).as_deref(), Some("+zwei\n+drei\n three"));
    assert_eq!(json::snippet(diff, Some(40), None), None);
    assert_eq!(json::snippet("@@ -10,2 +12,2 @@\n a\n+b\n", Some(13), None).as_deref(), Some(" a\n+b"));
}

#[test]
fn a_ranges_snippet_is_its_lines_and_at_least_three() {
    let diff = "@@ -1,6 +1,7 @@\n one\n-two\n+zwei\n+drei\n three\n four\n five\n six\n";
    // New 1 (context) to new 6: every line between them, the removed one included.
    assert_eq!(
        json::range_snippet(diff, (Some(6), None), (Some(1), Some(1))).as_deref(),
        Some(" one\n-two\n+zwei\n+drei\n three\n four\n five")
    );
    // Old 2 (removed) to new 3 (added): the sides differ.
    assert_eq!(json::range_snippet(diff, (Some(3), None), (None, Some(2))).as_deref(), Some("-two\n+zwei\n+drei"));
    // A two-line range still shows three lines.
    assert_eq!(
        json::range_snippet(diff, (Some(5), Some(4)), (Some(4), Some(3))).as_deref(),
        Some("+drei\n three\n four")
    );
    // A start not in the end's hunk: the end's three lines.
    assert_eq!(json::range_snippet(diff, (Some(6), None), (Some(40), None)).as_deref(), Some(" three\n four\n five"));
}

#[test]
fn a_multi_line_notes_position_has_its_range() {
    let end = json!({"line_code": "abc_5_6", "type": null, "old_line": 5, "new_line": 6});
    let pos = |range: serde_json::Value| {
        json::note(&json!({"id": 1, "author": {"id": 8, "username": "grace"}, "body": "b", "position": {"new_path": "a.txt", "old_path": "a.txt", "new_line": 6, "old_line": 5, "line_range": range}})).unwrap().position.unwrap()
    };
    let p = pos(json!({"start": {"line_code": "abc_1_1", "type": null, "old_line": 1, "new_line": 1}, "end": end}));
    assert_eq!((p.line, p.old_line, p.start_line, p.start_old_line), (Some(6), Some(5), Some(1), Some(1)));
    let p = pos(json!({"start": {"line_code": "abc_2_2", "type": "old", "old_line": 2, "new_line": null}, "end": end}));
    assert_eq!((p.start_line, p.start_old_line), (None, Some(2)));
    // One line (a range that starts where it ends), or none: no start.
    let p = pos(json!({"start": end, "end": end}));
    assert_eq!((p.start_line, p.start_old_line), (None, None));
    let p = pos(serde_json::Value::Null);
    assert_eq!((p.line, p.start_line, p.start_old_line), (Some(6), None, None));
}

#[test]
fn a_branchs_mr_is_its_open_one_else_the_newest() {
    let v = |iid: u64, state: &str, at: &str| {
        json::mr(&json!({"iid": iid, "title": "t", "state": state, "author": {"id": 1, "username": "a"}, "source_branch": "x", "target_branch": "main", "updated_at": at}), "p", "p").unwrap()
    };
    let picked =
        json::pick_for_branch(vec![v(1, "merged", "2026-10-04T00:00:00Z"), v(2, "opened", "2026-01-01T00:00:00Z")])
            .unwrap();
    assert_eq!(picked.number, 2);
    assert_eq!(
        json::pick_for_branch(vec![v(1, "merged", "2026-10-04T00:00:00Z"), v(3, "closed", "2026-10-05T00:00:00Z")])
            .unwrap()
            .number,
        3
    );
    assert!(json::pick_for_branch(vec![]).is_none());
}
#[test]
fn a_draft_is_a_title_prefix_never_doubled() {
    assert_eq!(json::draft_title("Add login", true), "Draft: Add login");
    assert_eq!(json::draft_title(" [Draft] Add login ", true), "[Draft] Add login");
    assert_eq!(json::draft_title("Draft: x", false), "Draft: x");
    assert_eq!(json::draft_title("Add login ", false), "Add login");
}

#[test]
fn the_create_body_names_the_target_only_for_a_fork_and_squash_only_when_set() {
    let req = CreateMr {
        source: SourceRef { project: "alice/project".into(), branch: "feature".into() },
        target_branch: "main".into(),
        title: "Add login".into(),
        description: "Why.".into(),
        draft: false,
        reviewers: vec![8],
        assignees: vec![7],
        labels: vec!["bug".into(), "ui".into()],
        squash: None,
        delete_source_branch: Some(true),
    };
    assert_eq!(
        json::create_body(&req, 77, 42),
        json!({"source_branch": "feature", "target_branch": "main", "title": "Add login", "description": "Why.", "assignee_ids": [7], "reviewer_ids": [8], "labels": ["bug", "ui"], "target_project_id": 42, "remove_source_branch": true})
    );
    assert!(json::create_body(&req, 42, 42).get("target_project_id").is_none());
    assert_eq!(json::create_body(&CreateMr { squash: Some(false), ..req }, 42, 42)["squash"], false);
}

#[test]
fn a_created_mr_normalizes_with_the_paths_it_was_made_with() {
    let v = json!({
        "iid": 3, "title": "Draft: Add login", "state": "opened", "draft": true, "author": {"id": 7, "username": "ada", "name": "Ada"},
        "source_branch": "feature", "target_branch": "main", "sha": "abc", "web_url": "https://g/group/project/-/merge_requests/3",
        "labels": ["bug"], "has_conflicts": false, "updated_at": "2026-10-04T12:00:00Z"
    });
    let mr = json::created_mr(&v, "alice/project", "group/project").unwrap();
    assert_eq!(
        (mr.number, mr.state, mr.source_project.as_str(), mr.target_project.as_str()),
        (3, MrState::Draft, "alice/project", "group/project")
    );
    assert_eq!(
        (mr.labels, mr.conflicts, mr.updated_at, mr.head_sha.as_deref()),
        (vec!["bug".to_string()], Some(false), 1_791_115_200, Some("abc"))
    );
    assert_eq!(mr.review.decision, ReviewDecision::None);
    assert_eq!(
        json::label(&json!({"name": "bug", "color": "#d9534f", "description": ""})),
        Some(ForgeLabel { name: "bug".into(), color: Some("#d9534f".into()), description: None })
    );
}

#[test]
fn a_people_change_is_sent_as_the_whole_lists() {
    let current = json!({"reviewers": [{"id": 7, "username": "ada"}], "assignees": [{"id": 8, "username": "grace"}]});
    let edit = MrEdit { reviewers: Some(PeopleEdit { add: vec![8], remove: vec![7] }), ..Default::default() };
    assert_eq!(
        serde_json::Value::Object(json::people_body(&current, &edit)),
        json!({"reviewer_ids": [8]}),
        "assignees untouched: not sent"
    );
    let edit = MrEdit {
        assignees: Some(PeopleEdit { add: vec![], remove: vec![8] }),
        reviewers: Some(PeopleEdit::default()),
        ..Default::default()
    };
    assert_eq!(
        serde_json::Value::Object(json::people_body(&current, &edit)),
        json!({"assignee_ids": []}),
        "the last one removed: an empty list"
    );
}

#[test]
fn the_people_gitlab_dropped_are_found() {
    let answer = json!({"reviewers": [{"id": 8, "username": "grace"}]});
    assert_eq!(json::not_added(&answer, "reviewers", &[8, 99]), [99]);
    assert!(json::not_added(&answer, "assignees", &[]).is_empty());
}

// --- auto-merge ---
#[test]
fn an_open_mr_set_to_auto_merge_says_by_whom() {
    let v = |state: &str, extra: serde_json::Value| {
        let mut v = json!({"iid": 5, "title": "t", "state": state, "author": {"id": 7, "username": "ada"}, "source_branch": "x", "target_branch": "main", "web_url": "u"});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        json::mr(&v, "group/project", "group/project").unwrap().auto_merge
    };
    let by = v("opened", json!({"merge_when_pipeline_succeeds": true, "merge_user": {"id": 8, "username": "grace", "name": "Grace Hopper"}})).unwrap();
    assert_eq!(
        (by.enabled_by.map(|u| u.name), by.method),
        (Some("Grace Hopper".into()), None),
        "GitLab merges with the project's method"
    );
    assert!(
        v("opened", json!({"auto_merge_enabled": true})).is_some_and(|a| a.enabled_by.is_none()),
        "the newer field, no merge_user"
    );
    assert_eq!(v("opened", json!({"merge_when_pipeline_succeeds": false})), None);
    assert_eq!(
        v("merged", json!({"merge_when_pipeline_succeeds": true})),
        None,
        "a merged MR keeps the flag: not shown"
    );
}

#[test]
fn the_merge_body_carries_the_options_and_both_auto_merge_flags() {
    let opts = MergeOptions {
        squash: Some(true),
        delete_source_branch: Some(false),
        expected_sha: Some("abc".into()),
        ..Default::default()
    };
    let now = super::merge_body(&opts, false);
    assert_eq!(
        serde_json::Value::Object(now.clone()),
        json!({"squash": true, "should_remove_source_branch": false, "sha": "abc"}),
        "no message: GitLab's own"
    );
    let auto = super::merge_body(&opts, true);
    // `auto_merge` (GitLab 17.11+) and `merge_when_pipeline_succeeds` (before; deprecated, still read): each ignores the other.
    assert_eq!(
        (auto["auto_merge"].as_bool(), auto["merge_when_pipeline_succeeds"].as_bool()),
        (Some(true), Some(true))
    );
    assert!(super::merge_body(&MergeOptions::default(), false).is_empty());
}

#[test]
fn the_people_flags_read_as_limits() {
    let flags = |r: bool, a: bool| json!({"data": {"project": {"mergeRequests": {"nodes": [{"allowsMultipleReviewers": r, "allowsMultipleAssignees": a}]}}}});
    assert_eq!(
        json::people_limits(&flags(false, false)),
        PeopleLimits { max_reviewers: Some(1), max_assignees: Some(1) }
    );
    assert_eq!(json::people_limits(&flags(true, false)), PeopleLimits { max_reviewers: None, max_assignees: Some(1) });
    assert_eq!(
        json::people_limits(&json!({"data": {"project": {"mergeRequests": {"nodes": []}}}})),
        PeopleLimits::default(),
        "no MR: nothing known"
    );
    assert_eq!(
        json::people_limits(
            &json!({"errors": [{"message": "Field 'allowsMultipleReviewers' doesn't exist on type 'MergeRequest'"}]})
        ),
        PeopleLimits::default(),
        "an older GitLab"
    );
}

#[test]
fn kept_only_one_of_several_names_who() {
    let one = json!({"reviewers": [{"id": 7, "username": "ada", "name": "Ada Lovelace"}]});
    assert_eq!(json::kept_only(&one, "reviewers", 2).map(|u| u.name), Some("Ada Lovelace".into()));
    assert_eq!(json::kept_only(&one, "reviewers", 1), None, "one sent, one kept: no limit at work");
    assert_eq!(json::kept_only(&json!({"reviewers": []}), "reviewers", 2), None);
}

#[test]
fn a_mutation_went_in_without_errors() {
    assert!(json::mutation_ok(
        &json!({"data": {"mergeRequestRequestChanges": {"errors": []}}}),
        "mergeRequestRequestChanges"
    ));
    assert!(!json::mutation_ok(
        &json!({"data": {"mergeRequestRequestChanges": {"errors": ["Not a reviewer"]}}}),
        "mergeRequestRequestChanges"
    ));
    assert!(!json::mutation_ok(
        &json!({"errors": [{"message": "Field 'mergeRequestRequestChanges' doesn't exist on type 'Mutation'"}]}),
        "mergeRequestRequestChanges"
    ));
}

#[test]
fn the_detail_reads_the_base_and_the_subscription() {
    let v = json!({"iid": 12, "title": "t", "state": "opened", "author": {"id": 1, "username": "ada", "name": "Ada"}, "source_branch": "dev", "target_branch": "main", "diff_refs": {"base_sha": "abc", "head_sha": "def", "start_sha": "abc"}, "subscribed": true});
    let d = json::detail(&v, "group/project", "group/project", None).unwrap();
    assert_eq!((d.base_sha.as_deref(), d.subscribed), (Some("abc"), Some(true)));
}

#[test]
fn a_merged_mr_landed_as_its_merge_commit_else_its_squash_commit() {
    let v = |state: &str, merge: serde_json::Value, squash: serde_json::Value| json!({"iid": 12, "title": "t", "state": state, "author": {"id": 1, "username": "ada", "name": "Ada"}, "source_branch": "dev", "target_branch": "main", "merge_commit_sha": merge, "squash_commit_sha": squash});
    let landed = |v: serde_json::Value| json::detail(&v, "group/project", "group/project", None).unwrap().merged_sha;
    assert_eq!(
        landed(v("merged", json!("m1"), json!("s1"))).as_deref(),
        Some("m1"),
        "a squash with a merge commit: the merge commit"
    );
    assert_eq!(landed(v("merged", json!(null), json!("s1"))).as_deref(), Some("s1"), "squashed and fast-forwarded");
    assert_eq!(landed(v("merged", json!(null), json!(null))), None, "fast-forwarded: the head is on the target");
    assert_eq!(landed(v("opened", json!("m1"), json!(null))), None);
}

#[test]
fn auto_merge_refusals_are_said_plainly() {
    let e = |m: &str| gitvolt_core::error::GbError::new(gitvolt_core::error::GbErrorKind::InvalidInput, m);
    let set = super::auto_merge_refused(12, e("HTTP 405: 405 Method Not Allowed"));
    assert_eq!(set.message, "GitLab can't set !12 to auto-merge now: refresh to see why");
    assert_eq!(
        super::auto_merge_refused(12, e("HTTP 409: SHA does not match HEAD of source branch: abc")).message,
        "!12 changed since it was loaded: refresh and try again"
    );
    assert_eq!(
        super::cancel_refused(12, e("HTTP 406: 406 Not Acceptable")).message,
        "!12 isn't set to auto-merge any more: refresh"
    );
    assert_eq!(super::cancel_refused(12, e("network down")).message, "network down");
}
// --- end auto-merge ---

// --- comment actions ---
#[test]
fn note_awards_come_by_note_with_mine_and_who() {
    let answer = json!({"data": {"project": {"mergeRequest": {"notes": {
        "pageInfo": {"hasNextPage": true, "endCursor": "c1"},
        "nodes": [
            {"id": "gid://gitlab/Note/101", "awardEmoji": {"nodes": [
                {"name": "thumbsup", "user": {"id": "gid://gitlab/User/7", "username": "ada", "name": "Ada"}},
                {"name": "thumbsup", "user": {"id": "gid://gitlab/User/8", "username": "grace", "name": ""}},
                {"name": "tada", "user": {"id": "gid://gitlab/User/8", "username": "grace", "name": ""}}
            ]}},
            {"id": "gid://gitlab/Note/102", "awardEmoji": {"nodes": []}}
        ]
    }}}}});
    let (notes, next) = json::note_awards(&answer, Some(7)).unwrap();
    assert_eq!(next.as_deref(), Some("c1"));
    assert_eq!(notes.len(), 1, "a note without any is left out");
    assert_eq!(notes[0].0, "101");
    assert_eq!(
        notes[0].1,
        [
            ForgeReaction { name: "thumbsup".into(), count: 2, mine: true, users: vec!["Ada".into(), "grace".into()] },
            ForgeReaction { name: "tada".into(), count: 1, mine: false, users: vec!["grace".into()] },
        ]
    );
    assert!(
        json::note_awards(
            &json!({"errors": [{"message": "Field 'awardEmoji' doesn't exist on type 'Note'"}]}),
            Some(7)
        )
        .is_none(),
        "an older GitLab"
    );
}

fn served() -> (crate::test_server::TestServer, super::GitLabProvider, ForgeProject) {
    use crate::test_server::{Canned, TestServer};
    let s = TestServer::start(|_, head| {
        let line = head.lines().next().unwrap_or_default().to_string();
        let notes = "/api/v4/projects/1/merge_requests/12/notes/101";
        if line.starts_with("get /api/v4/user ") {
            Canned::json(200, r#"{"id": 7, "username": "ada", "name": "Ada"}"#)
        } else if line.starts_with(&format!("get {notes}/award_emoji?per_page=100 ")) {
            Canned::json(
                200,
                r#"[{"id": 5, "name": "thumbsup", "user": {"id": 7, "username": "ada", "name": "Ada"}}, {"id": 6, "name": "thumbsup", "user": {"id": 8, "username": "grace", "name": "Grace"}}]"#,
            )
        } else if line.starts_with(&format!("post {notes}/award_emoji ")) {
            Canned::json(201, r#"{"id": 9, "name": "tada", "user": {"id": 7, "username": "ada", "name": "Ada"}}"#)
        } else if line.starts_with(&format!("put {notes} ")) {
            Canned::json(
                200,
                r#"{"id": 101, "body": "Edited", "author": {"id": 7, "username": "ada", "name": "Ada"}, "created_at": "2026-10-04T09:00:00Z", "system": false}"#,
            )
        } else if line.starts_with("delete ") {
            Canned { status: 204, headers: vec![], body: vec![] }
        } else if line.starts_with("put /api/v4/projects/1/merge_requests/12/discussions/d2?resolved=true ") {
            Canned::json(
                200,
                r#"{"id": "d2", "notes": [{"id": 102, "body": "b", "author": {"id": 8, "username": "grace", "name": "Grace"}, "created_at": "2026-10-04T09:00:00Z", "system": false, "resolvable": true, "resolved": true, "resolved_by": {"id": 7, "username": "ada", "name": "Ada"}}]}"#,
            )
        } else {
            Canned::json(404, r#"{"message": "404 Not found"}"#)
        }
    });
    let ep = crate::endpoints::HostEndpoints { api: format!("{}/api/v4", s.base), web: s.base.clone(), avatars: None };
    let p = super::GitLabProvider::new(
        "gitlab.example.com",
        &ep,
        gitvolt_core::redact::Secret::new("glpat-FAKE-test-token"),
        None,
    );
    let project = ForgeProject {
        kind: ForgeKind::GitLab,
        id: 1,
        host: "gitlab.example.com".into(),
        path: "group/project".into(),
        name: "project".into(),
        owner: "group".into(),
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
async fn reacting_reads_the_awards_then_adds_or_removes_only_what_isnt_so() {
    let (s, p, project) = served();
    let note = NoteRef { discussion: "d1".into(), note: "101".into() };
    let after = p.react(&project, 12, &note, "tada", true).await.unwrap();
    assert_eq!(
        after.iter().map(|r| (r.name.as_str(), r.count, r.mine)).collect::<Vec<_>>(),
        [("thumbsup", 2, true), ("tada", 1, true)]
    );
    let after = p.react(&project, 12, &note, "thumbsup", false).await.unwrap();
    assert_eq!(after.iter().map(|r| (r.name.as_str(), r.count, r.mine)).collect::<Vec<_>>(), [("thumbsup", 1, false)]);
    p.react(&project, 12, &note, "thumbsup", true).await.unwrap();
    let notes = "/api/v4/projects/1/merge_requests/12/notes/101";
    assert_eq!(
        lines(&s),
        [
            "get /api/v4/user".to_string(),
            format!("get {notes}/award_emoji?per_page=100"),
            format!("post {notes}/award_emoji"),
            format!("get {notes}/award_emoji?per_page=100"),
            format!("delete {notes}/award_emoji/5"),
            format!("get {notes}/award_emoji?per_page=100"),
        ],
        "already mine: nothing sent"
    );
}

#[tokio::test]
async fn a_note_is_edited_with_put_and_deleted_and_a_strange_id_never_asked() {
    let (s, p, project) = served();
    let note = NoteRef { discussion: "d1".into(), note: "101".into() };
    assert_eq!(p.edit_note(&project, 12, &note, "Edited").await.unwrap().body, "Edited");
    p.delete_note(&project, 12, &note).await.unwrap();
    let bad = NoteRef { discussion: "d1".into(), note: "101/../../x".into() };
    assert_eq!(
        p.delete_note(&project, 12, &bad).await.unwrap_err().kind,
        gitvolt_core::error::GbErrorKind::InvalidInput
    );
    assert_eq!(
        lines(&s),
        ["put /api/v4/projects/1/merge_requests/12/notes/101", "delete /api/v4/projects/1/merge_requests/12/notes/101"]
    );
}

#[tokio::test]
async fn a_discussion_is_resolved_with_put_and_says_by_whom() {
    let (s, p, project) = served();
    assert_eq!(
        p.resolve(&project, 12, "d2", true).await.unwrap(),
        ThreadState { resolved: true, resolved_by: Some("Ada".into()) }
    );
    assert_eq!(lines(&s), ["put /api/v4/projects/1/merge_requests/12/discussions/d2?resolved=true"]);
    let open = json::discussion(&json!({"id": "d3", "notes": [{"id": 1, "body": "b", "author": {"id": 8, "username": "grace", "name": "Grace"}, "resolvable": true, "resolved": false, "resolved_by": null}]})).unwrap();
    assert_eq!((open.resolvable, open.resolved, open.resolved_by, open.resolved_at), (true, false, None, None));
    let done = json::discussion(&json!({"id": "d4", "notes": [{"id": 2, "body": "b", "author": {"id": 8, "username": "grace", "name": "Grace"}, "resolvable": true, "resolved": true, "resolved_by": {"id": 7, "username": "ada", "name": "Ada"}, "resolved_at": "2026-10-04T12:00:00Z"}]})).unwrap();
    assert_eq!((done.resolved_by.as_deref(), done.resolved_at), (Some("Ada"), Some(1_791_115_200)));
}
// --- end comment actions ---

#[test]
fn a_threads_own_system_note_stays_in_the_thread_in_order() {
    // GitLab's "changed this line in version 2 of the diff" sits in the diff thread it's about.
    let who = json!({"id": 8, "username": "grace", "name": "Grace"});
    let d = json::discussion(&json!({"id": "d2", "individual_note": false, "notes": [
        {"id": 1, "body": "Why?", "author": who, "created_at": "2026-10-04T09:00:00Z", "system": false, "resolvable": true, "resolved": false},
        {"id": 2, "body": "changed this line in [version 2 of the diff](/g/p/-/merge_requests/12/diffs?diff_id=2)", "author": who, "created_at": "2026-10-04T19:00:00Z", "system": true, "resolvable": false},
        {"id": 3, "body": "Fixed.", "author": who, "created_at": "2026-10-04T19:05:00Z", "system": false, "resolvable": true, "resolved": false},
    ]})).unwrap();
    assert_eq!(
        d.notes.iter().map(|n| (n.id.as_str(), n.system)).collect::<Vec<_>>(),
        [("1", false), ("2", true), ("3", false)]
    );
    assert!(d.resolvable && !d.resolved);
}

// --- review comments ---
fn rl(kind: LineKind, old: u32, new: u32) -> ReviewLine {
    ReviewLine { kind, old_line: old, new_line: new }
}

fn review_comment(start: Option<ReviewLine>, end: ReviewLine) -> NewReviewComment {
    let refs = DiffRefs { base_sha: "b".into(), start_sha: "s".into(), head_sha: "h".into() };
    NewReviewComment {
        anchor: ReviewAnchor { path: "README.md".into(), old_path: "README.md".into(), start, end },
        body: "Both?".into(),
        refs,
    }
}

#[test]
fn a_refused_comment_blames_the_line_only_when_gitlab_does_in_plain_words() {
    let refused = |body: &str| {
        super::reviews::line_refused(crate::http::status_error("gitlab.example.com", 400, body.as_bytes())).message
    };
    assert_eq!(
        refused(
            r#"{"message": "400 Bad request - Note {:line_code=>[\"can't be blank\", \"must be a valid line code\"], :position=>[\"is incomplete\"]}"}"#
        ),
        "GitLab won't take a comment on that line: line code can't be blank, must be a valid line code; position is incomplete"
    );
    assert_eq!(
        refused(r#"{"message": "400 Bad request - Note {line_code: [\"can't be blank\"]}"}"#),
        "GitLab won't take a comment on that line: line code can't be blank",
        "Ruby 3.4's hash"
    );
    assert_eq!(
        refused(r#"{"error": "position is invalid"}"#),
        "GitLab won't take a comment on that line: position is invalid"
    );
    assert_eq!(
        refused(r#"{"message": "400 Bad request - Note {:note=>[\"is too long (maximum is 1000000 characters)\"]}"}"#),
        "GitLab refused the comment: note is too long (maximum is 1000000 characters)"
    );
    assert_eq!(
        refused(r#"{"message": "400 Bad request - something odd"}"#),
        "GitLab refused the comment: 400 Bad request - something odd"
    );
    assert_eq!(refused(""), "GitLab refused the comment");
    let forbidden = crate::http::status_error("gitlab.example.com", 403, br#"{"message": "403 Forbidden"}"#);
    assert_eq!(super::reviews::line_refused(forbidden.clone()).message, forbidden.message, "not a 400: as it came");
}

#[test]
fn a_position_names_each_lines_sides_and_a_range_with_its_line_codes() {
    let range = review_comment(Some(rl(LineKind::Context, 1, 1)), rl(LineKind::Added, 2, 2));
    assert_eq!(
        json::position_json(&range),
        json!({
            "position_type": "text", "base_sha": "b", "start_sha": "s", "head_sha": "h", "old_path": "README.md", "new_path": "README.md", "new_line": 2,
            "line_range": {
                "start": {"line_code": "8ec9a00bfd09b3190ac6b22251dbb1aa95a0579d_1_1", "type": "old", "old_line": 1, "new_line": 1},
                "end": {"line_code": "8ec9a00bfd09b3190ac6b22251dbb1aa95a0579d_2_2", "type": "new", "new_line": 2},
            },
        })
    );
    let removed = json::position_json(&review_comment(None, rl(LineKind::Removed, 3, 2)));
    assert_eq!(
        (removed["old_line"].clone(), removed.get("new_line"), removed.get("line_range")),
        (json!(3), None, None)
    );
    let unchanged = json::position_json(&review_comment(None, rl(LineKind::Context, 4, 5)));
    assert_eq!(
        (unchanged["old_line"].clone(), unchanged["new_line"].clone()),
        (json!(4), json!(5)),
        "an unchanged line names both"
    );
}

#[test]
fn the_diff_refs_files_and_drafts_read_from_gitlabs_answers() {
    assert_eq!(
        json::diff_refs(&json!({"diff_refs": {"base_sha": "b", "start_sha": "s", "head_sha": "h"}})),
        Some(DiffRefs { base_sha: "b".into(), start_sha: "s".into(), head_sha: "h".into() })
    );
    assert_eq!(json::diff_refs(&json!({"diff_refs": null})), None);
    let files = json::review_files(&[
        json!({"old_path": "old.md", "new_path": "README.md", "diff": "@@ -1 +1,2 @@\n Readme\n+Second line\n"}),
        json!({"old_path": "big.bin", "new_path": "big.bin", "diff": "", "too_large": true, "collapsed": true}),
        json!({"old_path": "big.rs", "new_path": "big.rs", "diff": "", "too_large": false, "collapsed": true}),
    ]);
    assert_eq!(
        (files[0].path.as_str(), files[0].old_path.as_str(), files[0].lines.len(), files[0].too_large),
        ("README.md", "old.md", 2, false)
    );
    assert_eq!((files[1].lines.len(), files[1].too_large, files[1].unsent), (0, true, false));
    // Collapsed: "can be fetched on request", and commented on: the core works its lines out.
    assert_eq!((files[2].lines.len(), files[2].too_large, files[2].unsent), (0, false, true));
    let d = json::draft(&json!({"id": 5, "note": "Both?", "discussion_id": null, "position": {"new_path": "README.md", "old_path": "README.md", "new_line": 2, "old_line": null, "head_sha": "h", "line_range": null}})).unwrap();
    assert_eq!(
        (
            d.id.as_str(),
            d.body.as_str(),
            d.position.as_ref().unwrap().line,
            d.position.as_ref().unwrap().head_sha.as_deref()
        ),
        ("5", "Both?", Some(2), Some("h"))
    );
    assert_eq!(json::draft(&json!({"id": 6, "note": "General", "position": null})).unwrap().position, None);
    let none = json!({"id": 7, "note": "General", "position": {"position_type": "text", "base_sha": null, "start_sha": null, "head_sha": null, "old_path": null, "new_path": null, "old_line": null, "new_line": null, "line_range": null}});
    assert_eq!(json::draft(&none).unwrap().position, None, "GitLab's all-null position is no position");
}

fn served_review(
    answer: impl Fn(&str) -> crate::test_server::Canned + Send + Sync + 'static,
) -> (crate::test_server::TestServer, super::GitLabProvider, ForgeProject) {
    let s = crate::test_server::TestServer::start(move |_, head| answer(head.lines().next().unwrap_or_default()));
    let ep = crate::endpoints::HostEndpoints { api: format!("{}/api/v4", s.base), web: s.base.clone(), avatars: None };
    let p = super::GitLabProvider::new(
        "gitlab.example.com",
        &ep,
        gitvolt_core::redact::Secret::new("glpat-FAKE-test-token"),
        None,
    );
    let (_other, _, project) = served();
    (s, p, project)
}

#[tokio::test]
async fn a_draft_goes_in_with_its_position_and_one_an_older_gitlab_drops_is_taken_back() {
    use crate::test_server::Canned;
    let (s, p, project) = served_review(|line| {
        if line.starts_with("post /api/v4/projects/1/merge_requests/12/draft_notes ") {
            Canned::json(201, r#"{"id": 5, "note": "Both?", "position": null}"#)
        } else if line.starts_with("delete ") {
            Canned { status: 204, headers: vec![], body: vec![] }
        } else {
            Canned::json(404, r#"{"message": "404 Not found"}"#)
        }
    });
    let c = review_comment(Some(rl(LineKind::Context, 1, 1)), rl(LineKind::Added, 2, 2));
    assert_eq!(
        p.add_draft(&project, 12, &c).await.unwrap_err().message,
        gitvolt_core::forge::review::OLD_GITLAB_DRAFTS
    );
    assert_eq!(
        lines(&s),
        [
            "post /api/v4/projects/1/merge_requests/12/draft_notes",
            "delete /api/v4/projects/1/merge_requests/12/draft_notes/5"
        ]
    );
    let sent: serde_json::Value = serde_json::from_str(&s.bodies.lock().unwrap()[0]).unwrap();
    assert_eq!(
        (sent["note"].clone(), sent["position"]["line_range"]["start"]["type"].clone()),
        (json!("Both?"), json!("old"))
    );
}

#[tokio::test]
async fn submitting_publishes_the_drafts_then_says_when_the_approve_was_refused() {
    use crate::test_server::Canned;
    let (s, p, project) = served_review(|line| {
        if line.starts_with("post /api/v4/projects/1/merge_requests/12/draft_notes/bulk_publish ") {
            Canned { status: 204, headers: vec![], body: vec![] }
        } else if line.starts_with("post /api/v4/projects/1/merge_requests/12/approve ") {
            Canned::json(403, r#"{"message": "403 Forbidden"}"#)
        } else {
            Canned::json(404, r#"{"message": "404 Not found"}"#)
        }
    });
    let out = p
        .submit_review(&project, 12, &ReviewSubmit { event: ReviewEvent::Approve, body: String::new() })
        .await
        .unwrap();
    assert!(out.event_error.as_deref().is_some_and(|e| e.contains("403 Forbidden")), "{out:?}");
    assert_eq!(
        lines(&s),
        [
            "post /api/v4/projects/1/merge_requests/12/draft_notes/bulk_publish",
            "post /api/v4/projects/1/merge_requests/12/approve"
        ]
    );
    // Comment with no summary: the drafts alone.
    p.submit_review(&project, 12, &ReviewSubmit { event: ReviewEvent::Comment, body: String::new() }).await.unwrap();
    assert_eq!(lines(&s).len(), 3);
    // Request changes and a Comment with a summary: the drafts first, then the event.
    let before = lines(&s).len();
    p.submit_review(&project, 12, &ReviewSubmit { event: ReviewEvent::RequestChanges, body: "Please fix".into() })
        .await
        .unwrap();
    p.submit_review(&project, 12, &ReviewSubmit { event: ReviewEvent::Comment, body: "Summary".into() }).await.unwrap();
    let all = lines(&s);
    let bulk = "post /api/v4/projects/1/merge_requests/12/draft_notes/bulk_publish";
    assert_eq!(all[before], bulk);
    assert!(all[before + 1].starts_with("post /api/v4/projects/1/merge_requests/12/"), "{all:?}");
    assert_eq!(all[before + 2], bulk);
    assert!(
        all[before + 3].starts_with("post /api/v4/projects/1/merge_requests/12/") && all.len() == before + 4,
        "{all:?}"
    );
}

#[tokio::test]
async fn the_outcome_says_whether_the_summary_went_in_when_the_event_part_failed() {
    use crate::test_server::Canned;
    let ok = || Canned { status: 204, headers: vec![], body: vec![] };
    let base = "post /api/v4/projects/1/merge_requests/12/";
    // Approve went in, the summary note was refused: the note is still owed.
    let (_s, p, project) = served_review(move |line| {
        if line.starts_with(&format!("{base}draft_notes/bulk_publish ")) || line.starts_with(&format!("{base}approve "))
        {
            ok()
        } else {
            Canned::json(403, r#"{"message": "403 Forbidden"}"#)
        }
    });
    let out = p
        .submit_review(&project, 12, &ReviewSubmit { event: ReviewEvent::Approve, body: "LGTM".into() })
        .await
        .unwrap();
    assert!(out.event_error.is_some() && !out.body_posted && out.event_sent, "{out:?}");
    // The note went in, the unapprove was refused: the event is still owed.
    let (_s, p, project) = served_review(move |line| {
        if line.starts_with(&format!("{base}draft_notes/bulk_publish ")) {
            ok()
        } else if line.starts_with(&format!("{base}notes ")) {
            Canned::json(201, r#"{"id": 9, "body": "Fix", "author": {"id": 3, "username": "ada", "name": "Ada"}}"#)
        } else {
            Canned::json(403, r#"{"message": "403 Forbidden"}"#)
        }
    });
    let out = p
        .submit_review(&project, 12, &ReviewSubmit { event: ReviewEvent::RequestChanges, body: "Fix".into() })
        .await
        .unwrap();
    assert!(out.event_error.is_some() && out.body_posted && !out.event_sent, "{out:?}");
}

#[tokio::test]
async fn request_changes_takes_the_same_steps_from_the_composer_and_the_pending_review() {
    use crate::test_server::Canned;
    let answer = |line: &str| {
        if line.contains("/unapprove ") {
            Canned::json(404, r#"{"message": "404 Not Found"}"#)
        } else if line.starts_with("post /api/graphql ") {
            Canned::json(200, r#"{"data": {"mergeRequestRequestChanges": {"errors": []}}}"#)
        } else {
            Canned::json(201, r#"{"id": 9, "body": "Fix", "author": {"id": 3, "username": "ada", "name": "Ada"}}"#)
        }
    };
    let review = ReviewSubmit { event: ReviewEvent::RequestChanges, body: "Fix".into() };
    let (s, p, project) = served_review(answer);
    assert!(!p.review(&project, 12, &review).await.unwrap().fallback);
    let composer = lines(&s);
    let (s, p, project) = served_review(answer);
    let out = p.submit_review(&project, 12, &review).await.unwrap();
    assert_eq!((out.body_posted, out.event_sent, out.fallback, out.event_error), (true, true, false, None));
    let submitted = lines(&s);
    assert_eq!(submitted[0], "post /api/v4/projects/1/merge_requests/12/draft_notes/bulk_publish");
    assert_eq!(submitted[1..], composer[..], "the drafts, then the composer's steps");
    assert_eq!(composer.len(), 3, "the note, the approval withdrawn, the state: {composer:?}");
}

#[tokio::test]
async fn a_gitlab_without_the_drafts_list_has_none_and_takes_none() {
    use crate::test_server::Canned;
    let mr = r#"{"iid": 12, "diff_refs": {"base_sha": "b", "start_sha": "s", "head_sha": "h"}}"#;
    let (_s, p, project) = served_review(move |line| {
        if line.starts_with("get /api/v4/projects/1/merge_requests/12?") {
            Canned::json(200, mr)
        } else {
            Canned::json(404, r#"{"message": "404 Not Found"}"#)
        }
    });
    let d = p.review_drafts(&project, 12).await.unwrap();
    assert_eq!((d.drafts.len(), d.can_draft, d.refs.map(|r| r.head_sha)), (0, false, Some("h".to_string())));
    // The MR itself not found is still an error.
    let (_s, p, project) = served_review(|_| Canned::json(404, r#"{"message": "404 Not Found"}"#));
    assert_eq!(p.review_drafts(&project, 12).await.unwrap_err().kind, gitvolt_core::error::GbErrorKind::NotFound);
}

#[tokio::test]
async fn discarding_deletes_each_draft_and_says_how_far_it_got() {
    use crate::test_server::Canned;
    let (_s, p, project) = served_review(|line| {
        if line.starts_with("get /api/v4/projects/1/merge_requests/12/draft_notes?per_page=100 ") {
            Canned::json(200, r#"[{"id": 5, "note": "a"}, {"id": 6, "note": "b"}]"#)
        } else if line.starts_with("delete /api/v4/projects/1/merge_requests/12/draft_notes/5 ") {
            Canned { status: 204, headers: vec![], body: vec![] }
        } else {
            Canned::json(403, r#"{"message": "403 Forbidden"}"#)
        }
    });
    let e = p.discard_review(&project, 12).await.unwrap_err();
    assert!(e.message.starts_with("Deleted 1 of 2 pending comments: "), "{}", e.message);
    assert_eq!(
        p.delete_draft(&project, 12, "5/../x").await.unwrap_err().kind,
        gitvolt_core::error::GbErrorKind::InvalidInput
    );
}
// --- end review comments ---

// --- branch update ---
fn mr_json(extra: serde_json::Value) -> serde_json::Value {
    let mut v = json!({"iid": 12, "title": "Dev work", "state": "opened", "author": {"id": 8, "username": "grace", "name": "Grace"}, "source_branch": "dev", "target_branch": "main", "sha": "a".repeat(40), "source_project_id": 1, "target_project_id": 1, "web_url": ""});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

#[test]
fn a_rebase_is_offered_while_open_and_pushable_with_gitlabs_behind() {
    let rebase = vec![BranchUpdate::Rebase, BranchUpdate::RebaseSkipCi];
    let offer = |extra, me| json::update_offer(&mr_json(extra), me);
    assert_eq!(
        offer(json!({"diverged_commits_count": 3}), None),
        Some(BranchUpdateOffer { behind: Some(3), forge_behind: true, kinds: rebase.clone(), in_progress: false })
    );
    // A fast-forward project says so without a count (an older GitLab has none).
    assert_eq!(
        offer(json!({"detailed_merge_status": "need_rebase"}), None).map(|o| (o.behind, o.forge_behind)),
        Some((None, true))
    );
    // Behind in a fast-forward (or semi-linear) project: blocked until rebased, and rebase offered.
    let ff = mr_json(
        json!({"detailed_merge_status": "need_rebase", "merge_status": "can_be_merged", "diverged_commits_count": 1}),
    );
    assert_eq!(json::merge_status(&ff), MergeStatus::Blocked { reason: "Rebase the source branch first".into() });
    assert_eq!(json::update_offer(&ff, None).map(|o| (o.behind, o.forge_behind)), Some((Some(1), true)));
    // Behind with merge commits: it merges as it is, and rebase is still offered.
    let merge = mr_json(
        json!({"detailed_merge_status": "mergeable", "merge_status": "can_be_merged", "diverged_commits_count": 1}),
    );
    assert_eq!(json::merge_status(&merge), MergeStatus::Mergeable);
    assert_eq!(json::update_offer(&merge, None).map(|o| o.behind), Some(Some(1)));
    assert_eq!(
        offer(json!({"diverged_commits_count": 3, "rebase_in_progress": true}), None).map(|o| o.in_progress),
        Some(true)
    );
    // Up to date as GitLab says: still offered (the view tells from the commits too).
    assert_eq!(
        offer(json!({"diverged_commits_count": 0}), None),
        Some(BranchUpdateOffer { behind: None, forge_behind: false, kinds: rebase.clone(), in_progress: false })
    );
    assert_eq!(offer(json!({"diverged_commits_count": 3, "state": "merged"}), None), None);
    // A fork's branch: its author pushes to it, others only when it allows collaboration.
    let fork = |extra: serde_json::Value| {
        let mut e = json!({"diverged_commits_count": 2, "source_project_id": 5});
        e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        e
    };
    assert_eq!(offer(fork(json!({})), Some(7)), None);
    assert!(offer(fork(json!({})), Some(8)).is_some(), "the author's own fork");
    assert!(offer(fork(json!({"allow_collaboration": true})), Some(7)).is_some());
    assert!(offer(fork(json!({})), None).is_some(), "who the user is isn't known: GitLab's 403 says");
}

#[test]
fn rebase_refusals_and_failures_are_said_plainly() {
    use gitvolt_core::error::{GbError, GbErrorKind};
    let forbidden = crate::http::status_error(
        "gitlab.example.com",
        403,
        br#"{"message": "403 Forbidden - Cannot push to source branch"}"#,
    );
    let e = super::rebase_refused(12, forbidden);
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::InvalidInput, "GitLab can't rebase !12: Cannot push to source branch")
    );
    let e = super::rebase_refused(12, crate::http::status_error("gitlab.example.com", 409, br#"{"message": "Failed to enqueue the rebase operation, possibly due to a long-lived transaction. Try again later."}"#));
    assert_eq!(e.message, "GitLab couldn't start rebasing !12: try again in a moment");
    let other = GbError::other("boom");
    assert_eq!(super::rebase_refused(12, other.clone()).message, other.message);
    let head = "a".repeat(40);
    let failed = mr_json(json!({"rebase_in_progress": false, "merge_error": "Rebase failed. Please rebase locally"}));
    assert_eq!(
        super::rebase_failed(12, &failed, Some(&head)).unwrap().message,
        "GitLab couldn't rebase !12: Rebase failed. Please rebase locally"
    );
    assert!(super::rebase_failed(12, &failed, Some("b")).is_none(), "the head moved: an older merge error");
    assert!(
        super::rebase_failed(12, &mr_json(json!({"rebase_in_progress": true, "merge_error": "x"})), None).is_none()
    );
    assert!(super::rebase_failed(12, &mr_json(json!({"merge_error": null})), None).is_none());
}

/// A GitLab whose MR 12 rebases: the PUT's answer `put`, then `rebasing` reads in progress,
/// then the MR `done`.
fn served_rebase(
    put: (u16, &'static str),
    rebasing: usize,
    done: serde_json::Value,
) -> (crate::test_server::TestServer, super::GitLabProvider, ForgeProject) {
    use crate::test_server::Canned;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let reads = AtomicUsize::new(0);
    let (busy, done) = (mr_json(json!({"rebase_in_progress": true})).to_string(), done.to_string());
    served_review(move |line| {
        if line.starts_with("put /api/v4/projects/1/merge_requests/12/rebase ") {
            Canned::json(put.0, put.1)
        } else if line.starts_with("get /api/v4/projects/1/merge_requests/12?include_rebase_in_progress=true ") {
            Canned::json(200, if reads.fetch_add(1, Ordering::SeqCst) < rebasing { &busy } else { &done })
        } else {
            Canned::json(404, r#"{"message": "404 Not found"}"#)
        }
    })
}

#[tokio::test]
async fn a_rebase_is_queued_then_asked_after_until_gitlab_is_done() {
    let moved = mr_json(json!({"sha": "b".repeat(40), "rebase_in_progress": false, "merge_error": null}));
    let (s, p, project) = served_rebase((202, r#"{"rebase_in_progress": true}"#), 1, moved);
    let mr = p.update_branch(&project, 12, BranchUpdate::RebaseSkipCi, Some(&"a".repeat(40))).await.unwrap();
    assert_eq!(mr.head_sha, Some("b".repeat(40)));
    let get = "get /api/v4/projects/1/merge_requests/12?include_rebase_in_progress=true";
    assert_eq!(lines(&s), ["put /api/v4/projects/1/merge_requests/12/rebase", get, get]);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&s.bodies.lock().unwrap()[0]).unwrap(),
        json!({"skip_ci": true})
    );
    // A plain rebase runs the pipeline: no skip_ci.
    let (s, p, project) = served_rebase((202, "{}"), 0, mr_json(json!({"sha": "b".repeat(40)})));
    p.update_branch(&project, 12, BranchUpdate::Rebase, None).await.unwrap();
    assert_eq!(serde_json::from_str::<serde_json::Value>(&s.bodies.lock().unwrap()[0]).unwrap(), json!({}));
}

#[tokio::test]
async fn a_failed_or_refused_rebase_says_gitlabs_reason() {
    let failed =
        mr_json(json!({"rebase_in_progress": false, "merge_error": "Rebase failed: conflicts. Please rebase locally"}));
    let (_s, p, project) = served_rebase((202, "{}"), 0, failed);
    let e = p.update_branch(&project, 12, BranchUpdate::Rebase, Some(&"a".repeat(40))).await.unwrap_err();
    assert_eq!(e.message, "GitLab couldn't rebase !12: Rebase failed: conflicts. Please rebase locally");
    let (s, p, project) = served_rebase(
        (403, r#"{"message": "403 Forbidden - Source branch is protected from force push"}"#),
        0,
        json!({}),
    );
    let e = p.update_branch(&project, 12, BranchUpdate::Rebase, None).await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (
            gitvolt_core::error::GbErrorKind::InvalidInput,
            "GitLab can't rebase !12: Source branch is protected from force push"
        )
    );
    assert!(!e.message.contains("glpat"), "never the token");
    assert_eq!(lines(&s).len(), 1, "refused: nothing to wait for");
    // GitLab has no merge update.
    assert_eq!(
        p.update_branch(&project, 12, BranchUpdate::Merge, None).await.unwrap_err().kind,
        gitvolt_core::error::GbErrorKind::InvalidInput
    );
}
// --- end branch update ---

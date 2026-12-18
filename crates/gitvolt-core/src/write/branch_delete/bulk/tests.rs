use crate::testing::TestRepo;
use crate::testing::state::RepoState;
use crate::testing::write::{WriteEnv, identity, open, send, wt};
use serde_json::{Value, json};

/// main (checked out), feature/x (pushed, its upstream), old/a (merged into main), old/b (2 commits not in main),
/// wip/c (another worktree's), master (a default branch), y (pushed).
fn repo() -> TestRepo {
    let r = TestRepo::new();
    identity(&r);
    r.commit("one");
    r.add_origin();
    r.push("main");
    r.switch_new("feature/x");
    r.commit("x1");
    r.push("feature/x");
    r.switch("main");
    r.git(&["branch", "old/a"]);
    r.switch_new("old/b");
    r.commit("b1");
    r.commit("b2");
    r.switch("main");
    r.git(&["branch", "wip/c"]);
    r.add_worktree("c", "wip/c");
    r.git(&["branch", "master"]);
    r.git(&["branch", "y"]);
    r.push("y");
    r
}

fn oid(r: &TestRepo, rev: &str) -> String {
    r.git(&["rev-parse", rev])
}

fn has(r: &TestRepo, name: &str) -> bool {
    r.try_git(&["rev-parse", "--verify", "-q", name]).is_ok()
}

fn origin_has(r: &TestRepo, branch: &str) -> bool {
    r.try_git_in(&r.root().join("origin.git"), &["rev-parse", "--verify", "-q", &format!("refs/heads/{branch}")])
        .is_ok()
}

async fn state(api: &crate::api::Api, id: u32, r: &TestRepo) -> Value {
    send(api, json!({"method": "journalState", "params": {"repo": id, "worktree": wt(r)}})).await.unwrap()
}

async fn undo_top(api: &crate::api::Api, id: u32, r: &TestRepo) -> Value {
    let s = state(api, id, r).await;
    send(api, json!({"method": "undo", "params": {"repo": id, "worktree": wt(r), "entry": s["undo"]["entry"]}}))
        .await
        .unwrap()
}

fn sorted(config: &str) -> Vec<String> {
    let mut lines: Vec<String> = config.lines().map(String::from).collect();
    lines.sort();
    lines
}

fn locals(r: &TestRepo, names: &[&str]) -> Value {
    json!(names.iter().map(|b| json!({"branch": b, "oid": oid(r, &format!("refs/heads/{b}"))})).collect::<Vec<_>>())
}

fn remotes(r: &TestRepo, names: &[&str]) -> Value {
    json!(
        names
            .iter()
            .map(|b| json!({"remote": "origin", "branch": b, "lease": oid(r, &format!("refs/remotes/origin/{b}"))}))
            .collect::<Vec<_>>()
    )
}

fn delete(id: u32, r: &TestRepo, l: &[&str], rm: &[&str], unmerged: bool) -> Value {
    json!({"method": "deleteBranches", "params": {"repo": id, "worktree": wt(r), "locals": locals(r, l), "remotes": remotes(r, rm), "unmerged": unmerged}})
}

/// Each result as `[remote/]branch status [message]`.
fn shown(out: &Value) -> Vec<String> {
    out["outcome"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            let name = match x["remote"].as_str() {
                Some(r) => format!("{r}/{}", x["branch"].as_str().unwrap()),
                None => x["branch"].as_str().unwrap().to_string(),
            };
            match x["message"].as_str() {
                Some(m) => format!("{name} {} {m}", x["status"].as_str().unwrap()),
                None => format!("{name} {}", x["status"].as_str().unwrap()),
            }
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_plan_says_what_each_branch_would_do() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let plan = send(&env.api, json!({"method": "branchDeletePlan", "params": {"repo": id, "worktree": wt(&r),
        "locals": ["main", "feature/x", "old/a", "old/b", "wip/c", "master", "gone/x"],
        "remotes": [{"remote": "origin", "branch": "y"}, {"remote": "origin", "branch": "main"}, {"remote": "origin", "branch": "nope"}]}}))
    .await
    .unwrap();
    let skipped = |why: &str| json!({"status": "skipped", "why": why});
    let checks: Vec<(String, Value)> = plan["locals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| (l["branch"].as_str().unwrap().to_string(), l["check"].clone()))
        .collect();
    assert_eq!(
        checks,
        vec![
            ("main".into(), skipped("checked out")),
            ("feature/x".into(), json!({"status": "ok"})),
            ("old/a".into(), json!({"status": "ok"})),
            ("old/b".into(), json!({"status": "unmerged", "into": "main", "commits": 2})),
            ("wip/c".into(), skipped("checked out in ../wt-c")),
            ("master".into(), skipped("default branch")),
            ("gone/x".into(), skipped("not found")),
        ]
    );
    assert_eq!(plan["locals"][1]["oid"], oid(&r, "feature/x"));
    assert!(plan["locals"][6]["oid"].is_null());
    let remote_checks: Vec<Value> = plan["remotes"].as_array().unwrap().iter().map(|x| x["check"].clone()).collect();
    assert_eq!(remote_checks, vec![json!({"status": "ok"}), skipped("default branch"), skipped("not found")]);
    assert_eq!(plan["remotes"][0]["lease"], oid(&r, "refs/remotes/origin/y"));
}

/// The branch whose upstream goes too is checked against HEAD, as a single Both.
#[tokio::test(flavor = "multi_thread")]
async fn a_branch_whose_upstream_goes_too_is_checked_against_head() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let plan = send(
        &env.api,
        json!({"method": "branchDeletePlan", "params": {"repo": id, "worktree": wt(&r),
        "locals": ["feature/x"], "remotes": [{"remote": "origin", "branch": "feature/x"}]}}),
    )
    .await
    .unwrap();
    assert_eq!(plan["locals"][0]["check"], json!({"status": "unmerged", "into": "main", "commits": 1}));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bulk_delete_reports_each_branch_and_one_undo_restores_them_all() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let out =
        send(&env.api, delete(id, &r, &["feature/x", "old/a", "old/b", "main", "wip/c"], &[], false)).await.unwrap();
    assert_eq!(
        shown(&out),
        vec![
            "feature/x deleted",
            "old/a deleted",
            "old/b skipped not merged: 2 commits not in main",
            "main skipped checked out",
            "wip/c skipped checked out in ../wt-c",
        ]
    );
    assert!(!has(&r, "refs/heads/feature/x") && !has(&r, "refs/heads/old/a"));
    assert!(has(&r, "refs/heads/old/b") && has(&r, "refs/heads/main") && has(&r, "refs/heads/wip/c"));
    assert!(r.try_git(&["config", "branch.feature/x.merge"]).is_err(), "its config section went");
    let s = state(&env.api, id, &r).await;
    assert_eq!(s["undo"]["label"], "delete 5 branches");
    undo_top(&env.api, id, &r).await;
    let undone = RepoState::capture(&r);
    assert_eq!((undone.refs, sorted(&undone.branch_config)), (before.refs, sorted(&before.branch_config)));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_unmerged_box_deletes_the_unmerged_ones_too() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let out = send(&env.api, delete(id, &r, &["old/a", "old/b"], &[], true)).await.unwrap();
    assert_eq!(shown(&out), vec!["old/a deleted", "old/b deleted"]);
    assert!(!has(&r, "refs/heads/old/b"));
}

/// The dialog showed one tip; someone moved the branch since: that one fails, the rest go.
#[tokio::test(flavor = "multi_thread")]
async fn a_branch_moved_since_the_dialog_fails_alone() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let req = delete(id, &r, &["old/a", "y"], &[], true);
    r.git(&["update-ref", "refs/heads/y", "refs/heads/feature/x"]);
    let out = send(&env.api, req).await.unwrap();
    assert_eq!(shown(&out), vec!["old/a deleted", "y failed y changed outside GitVolt"]);
    assert!(has(&r, "refs/heads/y"));
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_branches_go_in_one_push_and_stay_deleted_on_undo() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let out = send(&env.api, delete(id, &r, &["old/a"], &["feature/x", "y", "main"], false)).await.unwrap();
    assert_eq!(
        shown(&out),
        vec!["origin/main skipped default branch", "origin/feature/x deleted", "origin/y deleted", "old/a deleted"]
    );
    assert!(!origin_has(&r, "feature/x") && !origin_has(&r, "y") && origin_has(&r, "main"));
    assert!(!has(&r, "refs/remotes/origin/feature/x"), "git drops the tracking ref");
    assert!(has(&r, "refs/heads/feature/x") && has(&r, "refs/heads/y"), "the local branches stay");
    let out = undo_top(&env.api, id, &r).await;
    assert_eq!(
        out["outcome"],
        json!({"status": "done", "label": "delete 1 branch and 3 remote branches", "note": "2 remote branches stay deleted"})
    );
    assert!(has(&r, "refs/heads/old/a"));
    assert!(!origin_has(&r, "feature/x"));
    let s = state(&env.api, id, &r).await;
    assert_eq!(
        (s["undo"]["label"].as_str(), s["undoBlocked"].as_str()),
        (Some("delete 2 remote branches"), Some("Push can't be undone"))
    );
}

/// The server refuses one: it fails with the server's reason, the others go.
#[tokio::test(flavor = "multi_thread")]
async fn a_remote_branch_the_server_refuses_fails_alone() {
    let env = WriteEnv::new();
    let r = repo();
    r.origin_hook(
        "update",
        "#!/bin/sh\nif [ \"$1\" = refs/heads/feature/x ]; then echo 'feature/x is protected' >&2; exit 1; fi\nexit 0\n",
    );
    let id = open(&env.api, &r).await;
    let out = send(&env.api, delete(id, &r, &[], &["feature/x", "y"], false)).await.unwrap();
    assert_eq!(shown(&out), vec!["origin/feature/x failed hook declined", "origin/y deleted"]);
    assert!(origin_has(&r, "feature/x") && !origin_has(&r, "y"));
    assert_eq!(state(&env.api, id, &r).await["undoBlocked"], "Push can't be undone");
}

#[test]
fn a_push_reason_is_read_from_its_branchs_line() {
    let stderr = "remote: nope\nTo /tmp/origin.git\n ! [remote rejected] feature/x (hook declined)\n - [deleted]         y\n ! [rejected]        feature/xy (stale info)\nerror: failed to push some refs\n";
    assert_eq!(super::push_reason(stderr, "feature/x").as_deref(), Some("hook declined"));
    assert_eq!(
        super::push_reason(stderr, "feature/xy").as_deref(),
        Some("it changed on the server. Fetch, then try again.")
    );
    assert_eq!(super::push_reason(stderr, "y"), None);
}

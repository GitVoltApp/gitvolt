use crate::error::GbErrorKind;
use crate::testing::TestRepo;
use crate::testing::state::RepoState;
use crate::testing::write::{WriteEnv, identity, open, send, wt};
use serde_json::json;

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
    r
}

/// Undo writes the keys back in key order, not the file's: the same keys and values.
fn sorted(config: &str) -> Vec<String> {
    let mut lines: Vec<String> = config.lines().map(String::from).collect();
    lines.sort();
    lines
}

fn oid(r: &TestRepo, rev: &str) -> String {
    r.git(&["rev-parse", rev])
}

fn origin_has(r: &TestRepo, branch: &str) -> bool {
    r.try_git_in(&r.root().join("origin.git"), &["rev-parse", "--verify", "-q", &format!("refs/heads/{branch}")])
        .is_ok()
}

async fn state(api: &crate::api::Api, id: u32, r: &TestRepo) -> serde_json::Value {
    send(api, json!({"method": "journalState", "params": {"repo": id, "worktree": wt(r)}})).await.unwrap()
}

async fn undo_top(api: &crate::api::Api, id: u32, r: &TestRepo) -> serde_json::Value {
    let s = state(api, id, r).await;
    send(api, json!({"method": "undo", "params": {"repo": id, "worktree": wt(r), "entry": s["undo"]["entry"]}}))
        .await
        .unwrap()
}

fn delete(id: u32, r: &TestRepo, local: bool, remote: Option<(&str, &str)>, force: bool) -> serde_json::Value {
    let tip = oid(r, "feature/x");
    let remote = remote.map(|(name, branch)| json!({"remote": name, "branch": branch, "lease": oid(r, &format!("refs/remotes/{name}/{branch}"))}));
    let expect = if local { json!({"refs": {"refs/heads/feature/x": tip}}) } else { json!({}) };
    json!({"method": "deleteBranch", "params": {"repo": id, "worktree": wt(r), "branch": "feature/x", "local": local, "remote": remote, "force": force, "expect": expect}})
}

#[tokio::test(flavor = "multi_thread")]
async fn a_merged_local_delete_removes_ref_and_config_and_round_trips() {
    let env = WriteEnv::new();
    let r = repo();
    r.git(&["branch", "--set-upstream-to=origin/feature/x", "feature/x"]);
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let out = send(&env.api, delete(id, &r, true, None, false)).await.unwrap();
    assert_eq!(out["outcome"], json!({"status": "deleted"}));
    assert!(r.try_git(&["rev-parse", "--verify", "-q", "refs/heads/feature/x"]).is_err());
    assert!(r.try_git(&["config", "branch.feature/x.merge"]).is_err());
    undo_top(&env.api, id, &r).await;
    let undone = RepoState::capture(&r);
    assert_eq!((undone.refs, sorted(&undone.branch_config)), (before.refs, sorted(&before.branch_config)));
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_dotted_branch_restores_its_config_on_undo() {
    let env = WriteEnv::new();
    let r = repo();
    r.git(&["branch", "--track", "release.1/ü-x", "origin/feature/x"]);
    let id = open(&env.api, &r).await;
    let before = sorted(&RepoState::capture(&r).branch_config);
    let tip = oid(&r, "release.1/ü-x");
    send(&env.api, json!({"method": "deleteBranch", "params": {"repo": id, "worktree": wt(&r), "branch": "release.1/ü-x", "local": true, "remote": null, "force": false, "expect": {"refs": {"refs/heads/release.1/ü-x": tip}}}})).await.unwrap();
    assert!(!RepoState::capture(&r).branch_config.contains("release.1/ü-x"));
    undo_top(&env.api, id, &r).await;
    assert_eq!(sorted(&RepoState::capture(&r).branch_config), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unmerged_local_delete_asks_then_forces() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch("feature/x");
    r.commit("x2");
    r.commit("x3");
    r.switch("main");
    r.git(&["branch", "--set-upstream-to=origin/feature/x", "feature/x"]);
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let out = send(&env.api, delete(id, &r, true, None, false)).await.unwrap();
    assert_eq!(
        out["outcome"],
        json!({"status": "unmerged", "branch": "feature/x", "into": "origin/feature/x", "commits": 2})
    );
    assert_eq!(RepoState::capture(&r), before, "asked first: nothing changed");
    assert!(state(&env.api, id, &r).await["undo"].is_null());
    send(&env.api, delete(id, &r, true, None, true)).await.unwrap();
    assert!(r.try_git(&["rev-parse", "--verify", "-q", "refs/heads/feature/x"]).is_err());
}

/// gix's CAS would delete a checked-out branch; the intent refuses.
#[tokio::test(flavor = "multi_thread")]
async fn a_branch_checked_out_anywhere_is_never_deleted() {
    let env = WriteEnv::new();
    let r = repo();
    r.add_worktree("x", "feature/x");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let e = send(&env.api, delete(id, &r, true, None, true)).await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::InvalidInput);
    assert_eq!(e.message, "feature/x is checked out in ../wt-x.");
    let main = oid(&r, "main");
    let e = send(&env.api, json!({"method": "deleteBranch", "params": {"repo": id, "worktree": wt(&r), "branch": "main", "local": true, "remote": null, "force": true, "expect": {"refs": {"refs/heads/main": main}}}})).await.unwrap_err();
    assert_eq!(e.message, "main is checked out");
    assert_eq!(RepoState::capture(&r), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_delete_is_a_barrier() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    send(&env.api, delete(id, &r, false, Some(("origin", "feature/x")), false)).await.unwrap();
    assert!(!origin_has(&r, "feature/x"));
    assert!(
        r.try_git(&["rev-parse", "--verify", "-q", "refs/remotes/origin/feature/x"]).is_err(),
        "git drops the tracking ref"
    );
    assert!(r.try_git(&["rev-parse", "--verify", "-q", "refs/heads/feature/x"]).is_ok(), "the local branch stays");
    let s = state(&env.api, id, &r).await;
    assert_eq!(s["undo"]["label"], "delete origin/feature/x");
    assert_eq!(s["undoBlocked"], "Push can't be undone");
}

#[tokio::test(flavor = "multi_thread")]
async fn both_deletes_the_remote_first_and_undo_restores_only_the_local_branch() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let tip = oid(&r, "feature/x");
    // Both checks against HEAD, and x1 isn't in main: asked first, nothing runs.
    let out = send(&env.api, delete(id, &r, true, Some(("origin", "feature/x")), false)).await.unwrap();
    assert_eq!(out["outcome"], json!({"status": "unmerged", "branch": "feature/x", "into": "main", "commits": 1}));
    assert!(origin_has(&r, "feature/x"));
    send(&env.api, delete(id, &r, true, Some(("origin", "feature/x")), true)).await.unwrap();
    assert!(!origin_has(&r, "feature/x"));
    assert!(r.try_git(&["rev-parse", "--verify", "-q", "refs/heads/feature/x"]).is_err());
    let out = undo_top(&env.api, id, &r).await;
    assert_eq!(
        out["outcome"],
        json!({"status": "done", "label": "delete branch feature/x and origin/feature/x", "note": "origin/feature/x stays deleted"})
    );
    assert_eq!(oid(&r, "feature/x"), tip);
    assert!(!origin_has(&r, "feature/x"));
    let s = state(&env.api, id, &r).await;
    assert_eq!(
        (s["undo"]["label"].as_str(), s["undoBlocked"].as_str()),
        (Some("delete origin/feature/x"), Some("Push can't be undone"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_moved_remote_branch_fails_the_lease_and_nothing_changes() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let req = delete(id, &r, true, Some(("origin", "feature/x")), false);
    // Someone pushed since the UI showed it: the tracking ref moves on a fetch.
    let theirs = tempfile::tempdir().unwrap();
    let other = theirs.path().join("other");
    r.git_in(theirs.path(), &["clone", "-q", r.root().join("origin.git").to_str().unwrap(), "other"]);
    r.git_in(&other, &["switch", "-q", "feature/x"]);
    r.git_in(&other, &["commit", "-q", "--allow-empty", "-m", "theirs"]);
    r.git_in(&other, &["push", "-q", "origin", "feature/x"]);
    r.git(&["fetch", "-q", "origin"]);
    let before = RepoState::capture(&r);
    let e = send(&env.api, req).await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::RefMoved);
    assert_eq!(RepoState::capture(&r), before);
    assert!(origin_has(&r, "feature/x"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_named_with_a_slash_deletes_the_right_branch() {
    let env = WriteEnv::new();
    let r = repo();
    let up = r.root().join("up.git");
    r.git_in(r.root(), &["init", "-q", "--bare", up.to_str().unwrap()]);
    r.git(&["remote", "add", "up/stream", up.to_str().unwrap()]);
    r.git(&["push", "-q", "up/stream", "feature/x", "main"]);
    r.git(&["fetch", "-q", "up/stream"]);
    let id = open(&env.api, &r).await;
    send(&env.api, delete(id, &r, false, Some(("up/stream", "feature/x")), false)).await.unwrap();
    assert!(r.try_git_in(&up, &["rev-parse", "--verify", "-q", "refs/heads/feature/x"]).is_err());
    assert!(r.try_git_in(&up, &["rev-parse", "--verify", "-q", "refs/heads/main"]).is_ok());
    assert!(origin_has(&r, "feature/x"), "origin's is untouched");
}

/// A `pre-push` hook moves the local branch
/// while the push runs, so its CAS fails after the remote is gone.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_failure_after_the_remote_delete_says_what_happened() {
    let env = WriteEnv::new();
    let r = repo();
    r.hook("pre-push", "#!/bin/sh\ngit update-ref refs/heads/feature/x refs/heads/main\nexit 0\n");
    let id = open(&env.api, &r).await;
    let e = send(&env.api, delete(id, &r, true, Some(("origin", "feature/x")), true)).await.unwrap_err();
    assert!(e.message.starts_with("Deleted origin/feature/x; deleting the local branch failed: "), "{}", e.message);
    assert!(!origin_has(&r, "feature/x"), "the remote part did happen");
    assert_eq!(oid(&r, "feature/x"), oid(&r, "main"), "the local branch is where the hook left it");
}

/// The remote moved but the tracking ref is stale: git rejects the lease.
#[tokio::test(flavor = "multi_thread")]
async fn a_stale_tracking_ref_fails_the_lease_and_says_to_fetch() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let req = delete(id, &r, false, Some(("origin", "feature/x")), false);
    let theirs = tempfile::tempdir().unwrap();
    let other = theirs.path().join("other");
    r.git_in(theirs.path(), &["clone", "-q", r.root().join("origin.git").to_str().unwrap(), "other"]);
    r.git_in(&other, &["switch", "-q", "feature/x"]);
    r.git_in(&other, &["commit", "-q", "--allow-empty", "-m", "theirs"]);
    r.git_in(&other, &["push", "-q", "origin", "feature/x"]);
    let e = send(&env.api, req).await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::RefMoved);
    assert_eq!(e.message, "origin/feature/x changed on the server. Fetch, then try again.");
    assert!(origin_has(&r, "feature/x"));
}

/// A rejecting hook's `remote:` lines reach Activity and lead the Details.
#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_remote_delete_shows_the_servers_lines() {
    let env = WriteEnv::new();
    let r = repo();
    r.origin_hook("pre-receive", "#!/bin/sh\necho 'branch feature/x is protected' >&2\nexit 1\n");
    let id = open(&env.api, &r).await;
    let mut events = env.api.bus.subscribe();
    let e = send(&env.api, delete(id, &r, true, Some(("origin", "feature/x")), true)).await.unwrap_err();
    assert!(
        e.stderr.as_deref().unwrap_or_default().starts_with("remote: branch feature/x is protected"),
        "{:?}",
        e.stderr
    );
    assert!(origin_has(&r, "feature/x"));
    assert!(r.try_git(&["rev-parse", "--verify", "-q", "refs/heads/feature/x"]).is_ok(), "the local branch stays");
    let mut seen = false;
    while let Ok(ev) = events.try_recv() {
        if let crate::events::AppEvent::OpRemote { lines, .. } = ev {
            seen |= lines.iter().any(|l| l.text.contains("branch feature/x is protected"));
        }
    }
    assert!(seen, "an opRemote event carried the line");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_detached_worktree_names_the_commit_not_head() {
    let env = WriteEnv::new();
    let r = repo();
    r.try_git(&["branch", "--unset-upstream", "feature/x"]).ok();
    r.git(&["switch", "-q", "--detach", "main"]);
    let id = open(&env.api, &r).await;
    let out = send(&env.api, delete(id, &r, true, None, false)).await.unwrap();
    assert_eq!(out["outcome"]["into"], json!(oid(&r, "main")[..7]));
}

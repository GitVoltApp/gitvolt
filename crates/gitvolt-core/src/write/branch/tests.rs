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
    r.switch_new("feature/login");
    r.commit("login");
    r.push("feature/login");
    r.switch("main");
    r
}

fn oid(r: &TestRepo, rev: &str) -> String {
    r.git(&["rev-parse", rev])
}

async fn undo_top(api: &crate::api::Api, id: u32, r: &TestRepo) -> serde_json::Value {
    let state = send(api, json!({"method": "journalState", "params": {"repo": id, "worktree": wt(r)}})).await.unwrap();
    send(api, json!({"method": "undo", "params": {"repo": id, "worktree": wt(r), "entry": state["undo"]["entry"]}}))
        .await
        .unwrap()
}

async fn redo_top(api: &crate::api::Api, id: u32, r: &TestRepo) -> serde_json::Value {
    let state = send(api, json!({"method": "journalState", "params": {"repo": id, "worktree": wt(r)}})).await.unwrap();
    send(api, json!({"method": "redo", "params": {"repo": id, "worktree": wt(r), "entry": state["redo"]["entry"]}}))
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn create_from_a_remote_branch_tracks_it_and_round_trips() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let start = oid(&r, "origin/feature/login");
    send(&env.api, json!({"method": "createBranch", "params": {"repo": id, "worktree": wt(&r), "name": "release.1/ü-x", "start": start, "startRef": "refs/remotes/origin/feature/login", "checkout": false, "expect": {"refs": {"refs/heads/release.1/ü-x": null}}}})).await.unwrap();
    assert_eq!(oid(&r, "release.1/ü-x"), start);
    assert_eq!(
        r.git(&["config", "branch.release.1/ü-x.merge"]),
        "refs/heads/feature/login",
        "autoSetupMerge (unset = true) tracks a remote start"
    );
    assert!(
        r.git(&["reflog", "show", "--format=%gs", "release.1/ü-x"])
            .contains("branch: Created from origin/feature/login")
    );
    let after = RepoState::capture(&r);
    undo_top(&env.api, id, &r).await;
    assert_eq!(RepoState::capture(&r), before, "undo deletes the branch and its config");
    redo_top(&env.api, id, &r).await;
    let redone = RepoState::capture(&r);
    // Git's own order: remote before merge.
    assert_eq!((redone.refs, redone.branch_config), (after.refs, after.branch_config));
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_setup_merge_decides_the_upstream() {
    for (setting, from_remote, from_local) in
        [(None, true, false), (Some("always"), true, true), (Some("false"), false, false)]
    {
        let env = WriteEnv::new();
        let r = repo();
        if let Some(s) = setting {
            r.git(&["config", "branch.autoSetupMerge", s]);
        }
        let id = open(&env.api, &r).await;
        let create = |name: &str, start_ref: &str| json!({"method": "createBranch", "params": {"repo": id, "worktree": wt(&r), "name": name, "start": oid(&r, "main"), "startRef": start_ref, "checkout": false}});
        send(&env.api, create("r", "refs/remotes/origin/main")).await.unwrap();
        send(&env.api, create("l", "refs/heads/main")).await.unwrap();
        assert_eq!(r.try_git(&["config", "branch.r.merge"]).is_ok(), from_remote, "{setting:?} remote");
        assert_eq!(r.try_git(&["config", "branch.l.merge"]).is_ok(), from_local, "{setting:?} local");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn create_and_check_out_switches_and_undo_switches_back() {
    let env = WriteEnv::new();
    let r = repo();
    r.write("file_0.txt", "dirty, carried\n");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    send(&env.api, json!({"method": "createBranch", "params": {"repo": id, "worktree": wt(&r), "name": "topic", "start": oid(&r, "HEAD"), "checkout": true}})).await.unwrap();
    assert_eq!(r.git(&["symbolic-ref", "HEAD"]), "refs/heads/topic");
    assert_eq!(std::fs::read_to_string(r.path().join("file_0.txt")).unwrap(), "dirty, carried\n");
    let after = RepoState::capture(&r);
    undo_top(&env.api, id, &r).await;
    assert_eq!(RepoState::capture(&r), before);
    redo_top(&env.api, id, &r).await;
    assert_eq!(RepoState::capture(&r), after);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invalid_or_taken_name_changes_nothing() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let e = send(&env.api, json!({"method": "createBranch", "params": {"repo": id, "worktree": wt(&r), "name": "a..b", "start": oid(&r, "HEAD"), "checkout": false}})).await.unwrap_err();
    assert_eq!(e.kind, crate::error::GbErrorKind::InvalidInput);
    let e = send(&env.api, json!({"method": "createBranch", "params": {"repo": id, "worktree": wt(&r), "name": "feature/login", "start": oid(&r, "HEAD"), "checkout": false}})).await.unwrap_err();
    assert_eq!(e.message, "A branch named feature/login already exists");
    assert_eq!(RepoState::capture(&r), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn rename_keeps_the_reflog_and_config_and_round_trips() {
    let env = WriteEnv::new();
    let r = repo();
    r.git(&["branch", "--set-upstream-to=origin/feature/login", "feature/login"]);
    let id = open(&env.api, &r).await;
    let tip = oid(&r, "feature/login");
    let before = RepoState::capture(&r);
    let old_log = r.git(&["reflog", "show", "--format=%H %gs", "feature/login"]);
    send(&env.api, json!({"method": "renameBranch", "params": {"repo": id, "worktree": wt(&r), "from": "feature/login", "to": "feature/signin", "expect": {"refs": {"refs/heads/feature/login": tip, "refs/heads/feature/signin": null}}}})).await.unwrap();
    let new_log = r.git(&["reflog", "show", "--format=%H %gs", "feature/signin"]);
    assert!(new_log.ends_with(&old_log), "the old entries are kept:\n{new_log}");
    assert_eq!(r.git(&["config", "branch.feature/signin.merge"]), "refs/heads/feature/login");
    let after = RepoState::capture(&r);
    undo_top(&env.api, id, &r).await;
    let undone = RepoState::capture(&r);
    assert_eq!((undone.refs, undone.branch_config), (before.refs.clone(), before.branch_config.clone()));
    redo_top(&env.api, id, &r).await;
    assert_eq!(RepoState::capture(&r).refs, after.refs);
}

#[tokio::test(flavor = "multi_thread")]
async fn renaming_onto_an_existing_branch_changes_nothing() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let e = send(&env.api, json!({"method": "renameBranch", "params": {"repo": id, "worktree": wt(&r), "from": "feature/login", "to": "main"}})).await.unwrap_err();
    assert_eq!(e.kind, crate::error::GbErrorKind::InvalidInput);
    assert_eq!(RepoState::capture(&r), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn set_upstream_existing_new_and_none() {
    let env = WriteEnv::new();
    let r = repo();
    r.git(&["branch", "topic"]);
    let id = open(&env.api, &r).await;
    let set = |up: serde_json::Value| json!({"method": "setUpstream", "params": {"repo": id, "worktree": wt(&r), "branch": "topic", "upstream": up}});
    send(&env.api, set(json!({"remote": "origin", "branch": "feature/login"}))).await.unwrap();
    assert_eq!(r.git(&["rev-parse", "--abbrev-ref", "topic@{upstream}"]), "origin/feature/login");
    send(&env.api, set(json!({"remote": "origin", "branch": "topic-new"}))).await.unwrap();
    assert_eq!(
        (r.git(&["config", "branch.topic.remote"]), r.git(&["config", "branch.topic.merge"])),
        ("origin".into(), "refs/heads/topic-new".into()),
        "a branch the next push creates"
    );
    send(&env.api, set(json!(null))).await.unwrap();
    assert!(r.try_git(&["config", "branch.topic.merge"]).is_err());
    send(&env.api, set(json!(null))).await.unwrap(); // already none: not an error
    let state =
        send(&env.api, json!({"method": "journalState", "params": {"repo": id, "worktree": wt(&r)}})).await.unwrap();
    assert!(state["undo"].is_null(), "set upstream isn't journaled");
}

#[tokio::test(flavor = "multi_thread")]
async fn set_upstream_refuses_what_it_cannot_name() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let set = |branch: &str, up: serde_json::Value| json!({"method": "setUpstream", "params": {"repo": id, "worktree": wt(&r), "branch": branch, "upstream": up}});
    for (branch, up) in [
        ("-D", json!(null)),
        ("main", json!({"remote": "-x", "branch": "a"})),
        ("main", json!({"remote": "origin", "branch": "--bad"})),
        ("main", json!({"remote": "origin", "branch": "a..b"})),
    ] {
        let e = send(&env.api, set(branch, up.clone())).await.unwrap_err();
        assert!(
            matches!(e.kind, crate::error::GbErrorKind::InvalidInput | crate::error::GbErrorKind::NotFound),
            "{branch} {up}: {e:?}"
        );
    }
    let e = send(&env.api, set("nope", json!(null))).await.unwrap_err();
    assert_eq!(e.message, "No branch nope");
    let e = send(&env.api, set("main", json!({"remote": "nowhere", "branch": "main"}))).await.unwrap_err();
    assert_eq!(e.message, "No remote nowhere");
    assert_eq!(RepoState::capture(&r), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn create_refuses_a_start_that_is_not_a_commit() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let e = send(&env.api, json!({"method": "createBranch", "params": {"repo": id, "worktree": wt(&r), "name": "x", "start": "1234567890123456789012345678901234567890", "checkout": false}})).await.unwrap_err();
    assert_eq!(e.kind, crate::error::GbErrorKind::InvalidInput);
    assert_eq!(RepoState::capture(&r), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reused_name_refuses_undo_and_redo() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    send(&env.api, json!({"method": "renameBranch", "params": {"repo": id, "worktree": wt(&r), "from": "feature/login", "to": "feature/signin"}})).await.unwrap();
    // The old name is taken again: undo refuses (no "Undo anyway").
    r.git(&["branch", "feature/login", "main"]);
    let state =
        send(&env.api, json!({"method": "journalState", "params": {"repo": id, "worktree": wt(&r)}})).await.unwrap();
    let e = send(
        &env.api,
        json!({"method": "undo", "params": {"repo": id, "worktree": wt(&r), "entry": state["undo"]["entry"]}}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, crate::error::GbErrorKind::Stale, "{e:?}");
    assert_eq!(r.git(&["rev-parse", "feature/login"]), oid(&r, "main"));
    // The new name moved elsewhere: undo refuses too.
    r.git(&["branch", "-D", "feature/login"]);
    r.git(&["branch", "-f", "feature/signin", "main"]);
    let e = send(
        &env.api,
        json!({"method": "undo", "params": {"repo": id, "worktree": wt(&r), "entry": state["undo"]["entry"]}}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, crate::error::GbErrorKind::Stale, "{e:?}");
    assert_eq!(r.git(&["rev-parse", "feature/signin"]), oid(&r, "main"));
}

#[tokio::test(flavor = "multi_thread")]
async fn renaming_the_checked_out_branch_keeps_head_on_it() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    send(
        &env.api,
        json!({"method": "renameBranch", "params": {"repo": id, "worktree": wt(&r), "from": "main", "to": "trunk"}}),
    )
    .await
    .unwrap();
    assert_eq!(r.git(&["symbolic-ref", "HEAD"]), "refs/heads/trunk");
    undo_top(&env.api, id, &r).await;
    assert_eq!(r.git(&["symbolic-ref", "HEAD"]), "refs/heads/main");
}

#[tokio::test(flavor = "multi_thread")]
async fn renaming_a_branch_checked_out_in_another_worktree_moves_its_head() {
    let env = WriteEnv::new();
    let r = repo();
    let other = r.path().join("..").join(format!("{}-other", r.path().file_name().unwrap().to_string_lossy()));
    r.git(&["worktree", "add", other.to_str().unwrap(), "feature/login"]);
    let id = open(&env.api, &r).await;
    send(&env.api, json!({"method": "renameBranch", "params": {"repo": id, "worktree": wt(&r), "from": "feature/login", "to": "feature/signin"}})).await.unwrap();
    let head = r.try_git_in(&other, &["symbolic-ref", "HEAD"]).unwrap();
    assert_eq!(head, "refs/heads/feature/signin");
    let _ = std::fs::remove_dir_all(&other);
}

#[tokio::test(flavor = "multi_thread")]
async fn rename_keeps_push_remote() {
    let env = WriteEnv::new();
    let r = repo();
    r.git(&["config", "branch.feature/login.pushRemote", "origin"]);
    let id = open(&env.api, &r).await;
    send(&env.api, json!({"method": "renameBranch", "params": {"repo": id, "worktree": wt(&r), "from": "feature/login", "to": "feature/signin"}})).await.unwrap();
    assert_eq!(r.git(&["config", "branch.feature/signin.pushRemote"]), "origin");
    assert!(r.try_git(&["config", "branch.feature/login.pushRemote"]).is_err());
}

/// A repository to clone from, with one commit.
fn upstream() -> TestRepo {
    let s = TestRepo::new();
    identity(&s);
    s.write("s.txt", "s\n");
    s.git(&["add", "."]);
    s.git(&["commit", "-q", "-m", "s"]);
    s
}

/// `git clone` of `from` at `at`, with a local-only branch (what the user would lose).
fn embed(r: &TestRepo, from: &TestRepo, at: &str) {
    r.git(&["clone", "-q", &from.path().display().to_string(), at]);
    let sm = r.path().join(at);
    for args in [
        &["config", "user.name", "Ada Lovelace"][..],
        &["config", "user.email", "ada@example.com"],
        &["switch", "-q", "-c", "feat"],
    ] {
        r.git_in(&sm, args);
    }
    std::fs::write(sm.join("local.txt"), "local\n").unwrap();
    r.git_in(&sm, &["add", "local.txt"]);
    r.git_in(&sm, &["commit", "-q", "-m", "local-only"]);
    r.git_in(&sm, &["switch", "-q", "main"]);
}

fn create_checked_out(id: u32, r: &TestRepo, name: &str, start: &str) -> serde_json::Value {
    json!({"method": "createBranch", "params": {"repo": id, "worktree": wt(r), "name": name, "start": start, "checkout": true, "expect": {"refs": {format!("refs/heads/{name}"): null}}}})
}

/// On `b`, whose gitlink `sm` is a clean populated clone, creating `c` from `a` (the
/// file `sm`) and checking it out would delete the clone whole: refused, nothing changed.
#[tokio::test(flavor = "multi_thread")]
async fn create_with_checkout_never_deletes_a_clean_submodule_where_the_start_has_a_file() {
    let sub = upstream();
    let r = TestRepo::new();
    identity(&r);
    r.write("x", "x\n");
    r.git(&["add", "x"]);
    r.git(&["commit", "-q", "-m", "one"]);
    r.switch_new("a");
    r.write("sm", "file\n");
    r.git(&["add", "sm"]);
    r.git(&["commit", "-q", "-m", "file"]);
    r.git(&["switch", "-q", "-c", "b", "main"]);
    embed(&r, &sub, "sm");
    r.git(&["add", "sm"]);
    r.git(&["commit", "-q", "-m", "gitlink"]);
    assert_eq!(r.git(&["status", "--porcelain"]), "", "clean");
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    let shown = RepoState::capture(&r);
    let e = send(&env.api, create_checked_out(id, &r, "c", &oid(&r, "a"))).await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (crate::error::GbErrorKind::InvalidInput, "sm is a repository in the way of the checkout: move it first")
    );
    assert_eq!(RepoState::capture(&r), shown);
    assert!(r.path().join("sm/.git").is_dir());
    assert!(r.try_git(&["rev-parse", "--verify", "refs/heads/c"]).is_err(), "no branch was made");
}

/// An ignored clone at `lib/inner`, where the start commit has the file `lib`: git
/// would delete it without a word (ignored files are expendable to it): refused.
#[tokio::test(flavor = "multi_thread")]
async fn create_with_checkout_never_deletes_an_ignored_clone_under_a_folder_the_start_replaces() {
    let sub = upstream();
    let r = TestRepo::new();
    identity(&r);
    r.write("x", "x\n");
    r.git(&["add", "x"]);
    r.git(&["commit", "-q", "-m", "one"]);
    r.switch_new("a");
    r.write("lib", "file\n");
    r.git(&["add", "lib"]);
    r.git(&["commit", "-q", "-m", "file"]);
    r.switch("main");
    std::fs::write(r.path().join(".git/info/exclude"), "lib/\n").unwrap();
    embed(&r, &sub, "lib/inner");
    assert_eq!(r.git(&["status", "--porcelain"]), "", "the clone is ignored");
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    let shown = RepoState::capture(&r);
    let e = send(&env.api, create_checked_out(id, &r, "c", &oid(&r, "a"))).await.unwrap_err();
    assert_eq!(e.message, "lib/inner is a repository in the way of the checkout: move it first");
    assert_eq!(RepoState::capture(&r), shown);
    assert!(r.path().join("lib/inner/.git").is_dir());
}

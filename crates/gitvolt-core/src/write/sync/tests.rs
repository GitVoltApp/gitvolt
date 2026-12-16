use super::*;
use crate::api::{Api, Request};
use crate::error::GbErrorKind;
use crate::git::GitCli;
use crate::log::CommandLog;
use crate::testing::{TestRepo, fixtures, isolated_git_env};
use std::path::Path;
use std::sync::Arc;

fn api() -> (Api, tempfile::TempDir) {
    let data = tempfile::tempdir().unwrap();
    (
        Api::new(GitCli::new(Arc::new(CommandLog::new(1000))).with_env(isolated_git_env()), None)
            .with_data_dir(data.path().to_path_buf()),
        data,
    )
}

async fn open(api: &Api, path: &Path) -> u32 {
    api.dispatch(Request::OpenRepo { path: path.display().to_string() }).await.unwrap()["id"].as_u64().unwrap() as u32
}

fn wt(p: &Path) -> String {
    crate::platform::fs::canonicalize(p).unwrap().display().to_string()
}

fn push(id: u32, r: &TestRepo, branch: &str) -> Request {
    Request::Push {
        repo: id,
        worktree: wt(r.path()),
        branch: branch.into(),
        target: None,
        set_upstream: None,
        lease: None,
        expect: Default::default(),
    }
}

/// The push reaches its upstream; the server's lines are counted; it's a
/// barrier ("Push can't be undone").
#[tokio::test]
async fn a_push_reaches_its_upstream_with_server_output_and_is_a_barrier() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("dev");
    r.commit("more dev");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let res = api.dispatch(push(id, &r, "dev")).await.unwrap();
    assert_eq!(r.git(&["rev-parse", "origin/dev"]), r.git(&["rev-parse", "dev"]));
    assert_eq!((res["outcome"]["remote"].as_str(), res["outcome"]["dst"].as_str()), (Some("origin"), Some("dev")));
    assert_eq!(
        res["outcome"]["server"],
        serde_json::json!({"lines": 2, "warning": "integration: rebase onto dev failed: conflict in a.txt"})
    );
    assert_eq!(res["journal"]["undoBlocked"], "Push can't be undone");
}

/// The worktree writes' `submodule.recurse=false` pin stays off the push, so
/// the user's `push.recurseSubmodules=check` still refuses a push whose submodule commit
/// isn't on any of the submodule's remotes, as plain `git push` does.
#[tokio::test]
async fn a_push_honours_push_recurse_submodules_check() {
    let sub = TestRepo::new();
    sub.commit("s1");
    let r = TestRepo::new();
    r.commit("one");
    r.add_origin();
    r.push("main");
    r.git(&["-c", "protocol.file.allow=always", "submodule", "add", "-q", &sub.path().display().to_string(), "sm"]);
    r.git(&["commit", "-q", "-m", "add sm"]);
    let sm = r.path().join("sm");
    std::fs::write(sm.join("s.txt"), "unpushed\n").unwrap();
    r.git_in(&sm, &["add", "s.txt"]);
    r.git_in(&sm, &["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "commit", "-q", "-m", "unpushed"]);
    r.git(&["add", "sm"]);
    r.git(&["commit", "-q", "-m", "bump sm"]);
    r.git(&["config", "push.recurseSubmodules", "check"]);
    let pushed = r.git(&["rev-parse", "origin/main"]);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let err = api.dispatch(push(id, &r, "main")).await.unwrap_err();
    assert!(format!("{} {:?}", err.message, err.stderr).contains("submodule"), "{err:?}");
    let origin = r.root().join("origin.git");
    assert_eq!(r.git_in(&origin, &["rev-parse", "main"]), pushed, "nothing reached the remote");
    // The check was the only obstacle: without it, the same push goes through.
    r.git(&["config", "--unset", "push.recurseSubmodules"]);
    api.dispatch(push(id, &r, "main")).await.unwrap();
    assert_eq!(r.git_in(&origin, &["rev-parse", "main"]), r.git(&["rev-parse", "main"]));
}

#[tokio::test]
async fn set_upstream_pushes_and_tracks() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let req = Request::Push {
        repo: id,
        worktree: wt(r.path()),
        branch: "feature/new".into(),
        target: Some(PushTarget { remote: "origin".into(), branch: "feature/new".into() }),
        set_upstream: Some(true),
        lease: None,
        expect: Default::default(),
    };
    api.dispatch(req).await.unwrap();
    assert_eq!(r.git(&["rev-parse", "--abbrev-ref", "feature/new@{upstream}"]), "origin/feature/new");
}

#[tokio::test]
async fn no_upstream_and_no_target_is_refused_before_anything_runs() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let err = api.dispatch(push(id, &r, "feature/new")).await.unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str()),
        (GbErrorKind::InvalidInput, "feature/new has no upstream; set one from Push ▾")
    );
}

/// Triangular: `remote.pushDefault` names the remote; the branch keeps its name.
#[test]
fn the_target_follows_push_remote_settings() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    let repo = gix::open(r.path()).unwrap();
    assert_eq!(push_target(&repo, "dev"), Some(PushTarget { remote: "origin".into(), branch: "dev".into() }));
    assert_eq!(push_target(&repo, "feature/new"), None);
    r.git(&["config", "branch.dev.merge", "refs/heads/develop"]);
    assert_eq!(
        push_target(&gix::open(r.path()).unwrap(), "dev"),
        Some(PushTarget { remote: "origin".into(), branch: "develop".into() })
    );
    r.git(&["config", "remote.pushDefault", "fork"]);
    assert_eq!(
        push_target(&gix::open(r.path()).unwrap(), "dev"),
        Some(PushTarget { remote: "fork".into(), branch: "dev".into() })
    );
    r.git(&["config", "branch.dev.pushRemote", "mine"]);
    assert_eq!(
        push_target(&gix::open(r.path()).unwrap(), "dev"),
        Some(PushTarget { remote: "mine".into(), branch: "dev".into() })
    );
}

/// Ref safety: behind → NonFastForward; a force with the lease shown works; one
/// whose lease went stale (someone pushed since) says the remote has commits nobody fetched (not
/// the force question again), and the remote is untouched.
#[tokio::test]
async fn force_with_lease_uses_the_oid_shown() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.git(&["fetch", "-q", "origin"]);
    r.commit("local only");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let rejected = api.dispatch(push(id, &r, "main")).await.unwrap_err();
    assert_eq!(
        (rejected.kind, rejected.message.as_str()),
        (GbErrorKind::NonFastForward, "origin/main has commits main doesn't have")
    );
    let shown = r.git(&["rev-parse", "origin/main"]);
    r.push_from_clone("main", "late.txt", "late\n", "Pushed meanwhile");
    let force = |oid: &str| Request::Push {
        repo: id,
        worktree: wt(r.path()),
        branch: "main".into(),
        target: None,
        set_upstream: None,
        lease: Some(Lease { oid: Some(oid.into()) }),
        expect: Default::default(),
    };
    let stale = api.dispatch(force(&shown)).await.unwrap_err();
    assert_eq!(
        (stale.kind, stale.message.as_str(), stale.detail),
        (
            GbErrorKind::NonFastForward,
            "origin/main has commits you haven't fetched",
            Some(crate::error::ErrorDetail::Unfetched)
        ),
        "the lease is stale"
    );
    let origin = r.root().join("origin.git");
    assert_ne!(r.git_in(&origin, &["rev-parse", "main"]), r.git(&["rev-parse", "main"]));
    r.git(&["fetch", "-q", "origin"]);
    api.dispatch(force(&r.git(&["rev-parse", "origin/main"]))).await.unwrap();
    assert_eq!(r.git_in(&origin, &["rev-parse", "main"]), r.git(&["rev-parse", "main"]));
}

/// A server-side rejection: its `remote:` lines lead the error's Details.
#[tokio::test]
async fn a_server_rejection_puts_the_remote_lines_first() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("dev");
    r.commit("more");
    r.origin_hook("pre-receive", "#!/bin/sh\necho 'Branch dev is protected'\nexit 1\n");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let err = api.dispatch(push(id, &r, "dev")).await.unwrap_err();
    assert!(err.stderr.as_deref().unwrap_or("").starts_with("remote: Branch dev is protected"), "{:?}", err.stderr);
}

#[tokio::test]
async fn a_rejecting_pre_push_is_hook_failed() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("dev");
    r.commit("more");
    r.hook("pre-push", "#!/bin/sh\necho 'no pushes on Friday' >&2\nexit 1\n");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let err = api.dispatch(push(id, &r, "dev")).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::HookFailed);
}

/// With a real push: a discard runs while the push waits in its `pre-push` hook.
#[tokio::test]
async fn a_discard_runs_during_a_push() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("dev");
    r.commit("more");
    let go = r.root().join("go");
    r.hook(
        "pre-push",
        &format!("#!/bin/sh\nwhile [ ! -f '{}' ]; do sleep 0.05; done\n", crate::platform::fs::to_git_path(&go)),
    );
    r.write("file_0.txt", "dirty\n");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let (pushed, ()) = tokio::join!(api.dispatch(push(id, &r, "dev")), async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let discard = crate::write::test_intents::TestIntent::Discard { paths: vec!["file_0.txt".into()] };
        crate::write::test_intents::run(&api, id, &wt(r.path()), Default::default(), discard).await.unwrap();
        std::fs::write(&go, "").unwrap();
    });
    pushed.unwrap();
    assert_eq!(r.git(&["rev-parse", "origin/dev"]), r.git(&["rev-parse", "dev"]));
}

// --- rewrite marks ---
/// `dev` (pushed, tracking origin/dev) rebased in GitVolt onto a new local `main` commit.
async fn rebased_dev() -> (TestRepo, Api, tempfile::TempDir, u32, String) {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.commit("Main moves on");
    r.switch("dev");
    let pushed = r.git(&["rev-parse", "origin/dev"]);
    let (api, data) = api();
    let id = open(&api, r.path()).await;
    let req = Request::Integrate {
        repo: id,
        worktree: wt(r.path()),
        kind: crate::write::integrate::IntegrateKind::Rebase,
        target: "main".into(),
        update_refs: None,
        expect: Default::default(),
        ff_only: None,
        confirm: Default::default(),
    };
    api.dispatch(req).await.unwrap();
    assert_ne!(r.git(&["rev-parse", "dev"]), pushed, "dev was rewritten");
    (r, api, data, id, pushed)
}

fn origin(r: &TestRepo, branch: &str) -> String {
    r.git_in(&r.root().join("origin.git"), &["rev-parse", branch])
}

/// The sidebar's `rewritten` for `branch`.
async fn rewritten(api: &Api, id: u32, branch: &str) -> serde_json::Value {
    let s = api.dispatch(Request::Sidebar { repo: id }).await.unwrap();
    let b = s["locals"].as_array().unwrap().iter().find(|b| b["name"] == branch).unwrap()["rewritten"].clone();
    if !b.is_null() {
        assert_eq!(b["remote"], "origin");
    }
    b["kind"].clone()
}

#[tokio::test]
async fn a_rebased_pushed_branch_force_pushes_with_its_lease_without_asking() {
    let (r, api, _data, id, _) = rebased_dev().await;
    assert_eq!(rewritten(&api, id, "dev").await, "rebase");
    let res = api.dispatch(push(id, &r, "dev")).await.unwrap();
    assert_eq!(res["outcome"]["forced"], "rebase");
    assert_eq!(origin(&r, "dev"), r.git(&["rev-parse", "dev"]));
    assert_eq!(rewritten(&api, id, "dev").await, serde_json::Value::Null, "the push spent the mark");
}

#[tokio::test]
async fn the_lease_fails_when_someone_pushed_since_the_rebase() {
    let (r, api, _data, id, _) = rebased_dev().await;
    r.push_from_clone("dev", "theirs.txt", "theirs\n", "Pushed meanwhile");
    let theirs = origin(&r, "dev");
    let err = api.dispatch(push(id, &r, "dev")).await.unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str()),
        (GbErrorKind::NonFastForward, "origin/dev has commits you haven't fetched"),
        "not the force question: its lease would be refused the same way"
    );
    assert_eq!(err.detail, Some(crate::error::ErrorDetail::Unfetched));
    assert_eq!(origin(&r, "dev"), theirs, "the remote is untouched");
}

/// A plain push the remote is ahead of beyond the last fetch (git's "fetch first"): the same
/// explanation; once fetched, today's rejected push, whose Force push leases what was fetched.
#[tokio::test]
async fn a_push_behind_an_unfetched_remote_says_so_and_a_fetch_makes_it_the_force_question() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("dev");
    r.commit("Mine");
    r.push_from_clone("dev", "theirs.txt", "theirs\n", "Pushed meanwhile");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let err = api.dispatch(push(id, &r, "dev")).await.unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str(), err.detail),
        (
            GbErrorKind::NonFastForward,
            "origin/dev has commits you haven't fetched",
            Some(crate::error::ErrorDetail::Unfetched)
        )
    );
    r.git(&["fetch", "-q", "origin"]);
    let err = api.dispatch(push(id, &r, "dev")).await.unwrap_err();
    assert_eq!((err.message.as_str(), err.detail), ("origin/dev has commits dev doesn't have", None));
}

/// A server that refuses forced pushes (`receive.denyNonFastForwards`): the force, explicit or
/// a rewrite mark's, fails as itself; never NonFastForward, whose popover would ask to force again.
#[tokio::test]
async fn a_force_the_server_refuses_isnt_the_force_question_again() {
    let (r, api, _data, id, pushed) = rebased_dev().await;
    r.git_in(&r.root().join("origin.git"), &["config", "receive.denyNonFastForwards", "true"]);
    let err = api.dispatch(push(id, &r, "dev")).await.unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str()),
        (GbErrorKind::Other, "origin refused the force push to dev"),
        "the mark's"
    );
    let mut force = push(id, &r, "dev");
    if let Request::Push { lease, .. } = &mut force {
        *lease = Some(Lease { oid: Some(pushed.clone()) });
    }
    let err = api.dispatch(force).await.unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str()),
        (GbErrorKind::Other, "origin refused the force push to dev"),
        "explicit"
    );
    assert_eq!(origin(&r, "dev"), pushed, "the remote is untouched");
}

/// The lease is the oid recorded at the rebase, not the one a later fetch left.
#[tokio::test]
async fn a_fetch_after_the_rebase_doesnt_widen_the_lease() {
    let (r, api, _data, id, pushed) = rebased_dev().await;
    r.push_from_clone("dev", "theirs.txt", "theirs\n", "Pushed meanwhile");
    r.git(&["fetch", "-q", "origin"]);
    let theirs = r.git(&["rev-parse", "origin/dev"]);
    assert_ne!(theirs, pushed);
    let err = api.dispatch(push(id, &r, "dev")).await.unwrap_err();
    assert_eq!(
        (err.kind, err.detail),
        (GbErrorKind::NonFastForward, None),
        "fetched: the force question, leased on it"
    );
    assert_eq!(origin(&r, "dev"), theirs, "the remote is untouched");
    let line = api
        .cli
        .log()
        .entries()
        .into_iter()
        .rev()
        .find(|e| e.args.iter().any(|a| a.contains("force-with-lease")))
        .expect("a lease push ran");
    assert!(line.args.iter().any(|a| a == &format!("--force-with-lease=refs/heads/dev:{pushed}")), "{:?}", line.args);
}

#[tokio::test]
async fn an_amended_pushed_commit_force_pushes_with_its_lease() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("dev");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let amend = Request::Commit {
        repo: id,
        worktree: wt(r.path()),
        summary: "Dev work, reworded".into(),
        description: String::new(),
        amend: true,
        stage_all: false,
        expect: Default::default(),
    };
    api.dispatch(amend).await.unwrap();
    assert_eq!(rewritten(&api, id, "dev").await, "amend");
    let res = api.dispatch(push(id, &r, "dev")).await.unwrap();
    assert_eq!(res["outcome"]["forced"], "amend");
    assert_eq!(origin(&r, "dev"), r.git(&["rev-parse", "dev"]));
}

/// A reset never forces silently, so the confirmation shows what it loses.
#[tokio::test]
async fn a_reset_of_a_pushed_branch_records_no_mark() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("dev");
    let pushed = r.git(&["rev-parse", "dev"]);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let reset = Request::Reset {
        repo: id,
        worktree: wt(r.path()),
        to: r.git(&["rev-parse", "dev~1"]),
        mode: crate::write::reset::ResetMode::Soft,
        expect: Default::default(),
        discard: None,
    };
    api.dispatch(reset).await.unwrap();
    assert_eq!(rewritten(&api, id, "dev").await, serde_json::Value::Null);
    assert_eq!(
        api.dispatch(push(id, &r, "dev")).await.unwrap_err().kind,
        GbErrorKind::NonFastForward,
        "today's rejected push"
    );
    assert_eq!(origin(&r, "dev"), pushed);
}

/// A rebase that replaces a colleague's commit asks as today.
#[tokio::test]
async fn a_rebase_over_a_colleagues_commit_records_no_mark() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch_new("shared");
    r.commit_as("Colleague's work", "Grace Hopper", "grace@example.com");
    r.commit("My work");
    r.push("shared");
    r.switch("main");
    r.commit("Main moves on");
    r.switch("shared");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let req = Request::Integrate {
        repo: id,
        worktree: wt(r.path()),
        kind: crate::write::integrate::IntegrateKind::Rebase,
        target: "main".into(),
        update_refs: None,
        expect: Default::default(),
        ff_only: None,
        confirm: Default::default(),
    };
    api.dispatch(req).await.unwrap();
    assert_eq!(rewritten(&api, id, "shared").await, serde_json::Value::Null);
    assert_eq!(api.dispatch(push(id, &r, "shared")).await.unwrap_err().kind, GbErrorKind::NonFastForward);
}

/// The remote's default branch never force-pushes silently, own commits
/// or not; with no `refs/remotes/<r>/HEAD`, main, master and trunk count as default.
#[tokio::test]
async fn a_rebase_of_the_default_branch_records_no_mark() {
    let r = TestRepo::new();
    r.commit("one");
    r.add_origin();
    r.push("main");
    r.git(&["remote", "set-head", "origin", "main"]);
    r.switch_new("side");
    r.commit("side");
    r.switch("main");
    r.commit("two");
    r.push("main");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let req = Request::Integrate {
        repo: id,
        worktree: wt(r.path()),
        kind: crate::write::integrate::IntegrateKind::Rebase,
        target: "side".into(),
        update_refs: None,
        expect: Default::default(),
        ff_only: None,
        confirm: Default::default(),
    };
    api.dispatch(req).await.unwrap();
    assert_eq!(rewritten(&api, id, "main").await, serde_json::Value::Null);
    let repo = gix::open(r.path()).unwrap();
    assert!(crate::write::rewrites::is_default_branch(&repo, "origin", "main"));
    assert!(!crate::write::rewrites::is_default_branch(&repo, "origin", "trunk"), "the remote's HEAD decides");
    r.git(&["remote", "set-head", "origin", "-d"]);
    let repo = gix::open(r.path()).unwrap();
    assert!(
        crate::write::rewrites::is_default_branch(&repo, "origin", "trunk")
            && !crate::write::rewrites::is_default_branch(&repo, "origin", "side")
    );
}

/// After a fetch moved the remote-tracking ref off the lease, the
/// sidebar doesn't promise a force (the push would be refused).
#[tokio::test]
async fn the_sidebar_drops_the_promise_when_the_tracking_ref_left_the_lease() {
    let (r, api, _data, id, _) = rebased_dev().await;
    r.push_from_clone("dev", "theirs.txt", "theirs\n", "Pushed meanwhile");
    r.git(&["fetch", "-q", "origin"]);
    assert_eq!(rewritten(&api, id, "dev").await, serde_json::Value::Null);
}

/// A mark the sidebar sees dead is dropped, so it can't come back.
#[tokio::test]
async fn a_dead_mark_doesnt_come_back() {
    let (r, api, data, id, _) = rebased_dev().await;
    let tip = r.git(&["rev-parse", "dev"]);
    r.git(&["reset", "-q", "--hard", "main"]);
    assert_eq!(rewritten(&api, id, "dev").await, serde_json::Value::Null);
    r.git(&["reset", "-q", "--hard", &tip]);
    assert_eq!(rewritten(&api, id, "dev").await, serde_json::Value::Null);
    assert!(crate::write::rewrites::RewriteStore::new(data.path(), &r.path().join(".git")).peek().is_empty());
}

/// Committing more after a rebase is normal: the mark still applies.
#[tokio::test]
async fn more_commits_after_the_rebase_keep_the_mark() {
    let (r, api, _data, id, _) = rebased_dev().await;
    r.commit("More after the rebase");
    assert_eq!(rewritten(&api, id, "dev").await, "rebase");
    let res = api.dispatch(push(id, &r, "dev")).await.unwrap();
    assert_eq!(res["outcome"]["forced"], "rebase");
    assert_eq!(origin(&r, "dev"), r.git(&["rev-parse", "dev"]));
}

/// A reset outside GitVolt to somewhere else ends the mark: Push asks again.
#[tokio::test]
async fn an_outside_reset_elsewhere_drops_the_mark() {
    let (r, api, _data, id, pushed) = rebased_dev().await;
    r.git(&["reset", "-q", "--hard", "main"]);
    assert_eq!(rewritten(&api, id, "dev").await, serde_json::Value::Null);
    assert_eq!(api.dispatch(push(id, &r, "dev")).await.unwrap_err().kind, GbErrorKind::NonFastForward);
    assert_eq!(origin(&r, "dev"), pushed, "nothing was forced");
}

#[tokio::test]
async fn undoing_the_rebase_drops_the_mark() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.commit("Main moves on");
    r.switch("dev");
    let (api, data) = api();
    let id = open(&api, r.path()).await;
    let req = Request::Integrate {
        repo: id,
        worktree: wt(r.path()),
        kind: crate::write::integrate::IntegrateKind::Rebase,
        target: "main".into(),
        update_refs: None,
        expect: Default::default(),
        ff_only: None,
        confirm: Default::default(),
    };
    let res = api.dispatch(req).await.unwrap();
    let entry = res["journal"]["undo"]["entry"].as_u64().unwrap();
    api.dispatch(Request::Undo {
        repo: id,
        worktree: wt(r.path()),
        entry,
        confirm: None,
        confirm_autostash: None,
        without_index: None,
        confirm_discard: None,
    })
    .await
    .unwrap();
    assert_eq!(r.git(&["rev-parse", "dev"]), r.git(&["rev-parse", "origin/dev"]));
    let store = crate::write::rewrites::RewriteStore::new(data.path(), &r.path().join(".git"));
    assert!(store.peek().is_empty(), "the undo dropped it, not just hid it");
    // Redo rewrites dev again, as the rebase did: the mark comes back, and Push doesn't ask.
    api.dispatch(Request::Redo {
        repo: id,
        worktree: wt(r.path()),
        entry,
        confirm_autostash: None,
        without_index: None,
    })
    .await
    .unwrap();
    assert_eq!(rewritten(&api, id, "dev").await, "rebase");
    let res = api.dispatch(push(id, &r, "dev")).await.unwrap();
    assert_eq!(res["outcome"]["forced"], "rebase");
    assert_eq!(origin(&r, "dev"), r.git(&["rev-parse", "dev"]));
}

/// A pull that rebases onto an upstream other than the push target (a fork's `pushRemote`)
/// rewrites what the target has: Push forces with the lease, without asking.
#[tokio::test]
async fn a_rebase_pull_onto_another_upstream_marks_the_push_target() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("dev");
    r.git(&["branch", "-q", "--set-upstream-to=origin/main"]);
    r.git(&["config", "branch.dev.pushRemote", "origin"]);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let res = api.dispatch(pull(id, &r, None, PullMode::Rebase)).await.unwrap();
    assert_eq!(res["outcome"]["result"]["status"], "rebased", "{res}");
    assert_eq!(rewritten(&api, id, "dev").await, "rebase");
    let res = api.dispatch(push(id, &r, "dev")).await.unwrap();
    assert_eq!(res["outcome"]["forced"], "rebase");
    assert_eq!(origin(&r, "dev"), r.git(&["rev-parse", "dev"]));
}

/// A rebase over commits on the remote the branch never had records nothing: those are never
/// leased away.
#[tokio::test]
async fn no_mark_when_the_remote_had_commits_the_branch_didnt() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.git(&["fetch", "-q", "origin"]);
    r.commit("Main moves on");
    r.switch("diverged");
    let before = r.git(&["rev-parse", "diverged"]);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let req = Request::Integrate {
        repo: id,
        worktree: wt(r.path()),
        kind: crate::write::integrate::IntegrateKind::Rebase,
        target: "main".into(),
        update_refs: None,
        expect: Default::default(),
        ff_only: None,
        confirm: Default::default(),
    };
    api.dispatch(req).await.unwrap();
    assert_ne!(r.git(&["rev-parse", "diverged"]), before, "it was rebased");
    assert_eq!(rewritten(&api, id, "diverged").await, serde_json::Value::Null);
}

// --- pull ---
fn pull(id: u32, r: &TestRepo, branch: Option<&str>, mode: PullMode) -> Request {
    Request::Pull {
        repo: id,
        worktree: wt(r.path()),
        branch: branch.map(str::to_string),
        mode,
        expect: Default::default(),
        confirm: Default::default(),
    }
}

/// Fast-forward; undo rewinds main and keeps the fetched origin/main.
#[tokio::test]
async fn a_fast_forward_pull_and_its_undo() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    let before = r.git(&["rev-parse", "main"]);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let res = api.dispatch(pull(id, &r, None, PullMode::FfOnly)).await.unwrap();
    assert_eq!(res["outcome"]["result"], serde_json::json!({"status": "fastForward", "commits": 1}));
    assert_eq!(res["outcome"]["upstream"], "origin/main");
    assert_eq!(r.git(&["rev-parse", "main"]), r.git(&["rev-parse", "origin/main"]));
    assert_eq!(res["journal"]["undo"]["label"], "pull main");
    let entry = res["journal"]["undo"]["entry"].as_u64().unwrap();
    api.dispatch(Request::Undo {
        repo: id,
        worktree: wt(r.path()),
        entry,
        confirm: None,
        confirm_autostash: None,
        without_index: None,
        confirm_discard: None,
    })
    .await
    .unwrap();
    assert_eq!(r.git(&["rev-parse", "main"]), before);
    assert_ne!(r.git(&["rev-parse", "origin/main"]), before, "the fetched remote branch stays");
}

/// Diverged: FfOnly asks (nothing changes locally); FfOrMerge merges;
/// Rebase rebases (`--fork-point`).
#[tokio::test]
async fn a_diverged_pull_by_mode() {
    for mode in [PullMode::FfOnly, PullMode::FfOrMerge, PullMode::Rebase] {
        let r = TestRepo::new();
        fixtures::sync(&r);
        r.switch("diverged");
        let tip = r.git(&["rev-parse", "diverged"]);
        let (api, data) = api();
        let id = open(&api, r.path()).await;
        let res = api.dispatch(pull(id, &r, None, mode)).await.unwrap();
        match mode {
            PullMode::FfOnly => {
                assert_eq!(
                    res["outcome"]["result"],
                    serde_json::json!({"status": "diverged", "ahead": 1, "behind": 1, "conflicts": 0})
                );
                assert_eq!(r.git(&["rev-parse", "diverged"]), tip);
                let git_dir = crate::platform::fs::canonicalize(r.path().join(".git")).unwrap();
                assert!(
                    crate::journal::JournalStore::new(
                        data.path(),
                        &git_dir,
                        &crate::platform::fs::canonicalize(r.path()).unwrap()
                    )
                    .load()
                    .unwrap()
                    .undo
                    .is_empty()
                );
            }
            PullMode::FfOrMerge => {
                assert_eq!(res["outcome"]["result"]["status"], "merged");
                assert_eq!(r.git(&["rev-list", "--count", "--merges", "-1", "diverged"]), "1");
            }
            PullMode::Rebase => {
                assert_eq!(res["outcome"]["result"]["status"], "rebased");
                assert_eq!(r.git(&["rev-list", "--count", "--merges", "origin/diverged..diverged"]), "0");
                assert_eq!(r.git(&["rev-list", "--count", "origin/diverged..diverged"]), "1");
            }
        }
    }
}

#[tokio::test]
async fn up_to_date_and_ahead_change_nothing() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("dev");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    assert_eq!(
        api.dispatch(pull(id, &r, None, PullMode::FfOnly)).await.unwrap()["outcome"]["result"],
        serde_json::json!({"status": "upToDate", "ahead": 0})
    );
    r.commit("ahead");
    assert_eq!(
        api.dispatch(pull(id, &r, None, PullMode::FfOnly)).await.unwrap()["outcome"]["result"],
        serde_json::json!({"status": "upToDate", "ahead": 1})
    );
}

/// The Sync row on a branch that isn't checked out: ff-only, as a CAS.
#[tokio::test]
async fn pulling_a_branch_that_isnt_checked_out() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("dev");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let res = api.dispatch(pull(id, &r, Some("main"), PullMode::FfOnly)).await.unwrap();
    assert_eq!(res["outcome"]["result"]["status"], "fastForward");
    assert_eq!(r.git(&["rev-parse", "main"]), r.git(&["rev-parse", "origin/main"]));
    assert_eq!(r.git(&["branch", "--show-current"]), "dev");
    let err = api.dispatch(pull(id, &r, Some("diverged"), PullMode::Rebase)).await.unwrap_err();
    assert_eq!((err.kind, err.message.as_str()), (GbErrorKind::InvalidInput, "Check out diverged first"));
}

/// A pull that autostashes keeps the staged/unstaged split byte for byte.
#[tokio::test]
async fn an_autostashed_pull_keeps_the_staged_split() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("diverged");
    r.write("a.txt", "staged whole\n");
    r.git(&["add", "a.txt"]);
    r.write("local.txt", "staged\n");
    r.git(&["add", "local.txt"]);
    r.write("local.txt", "staged\nthen more, unstaged\n");
    r.write("c.txt", "untracked\n");
    let (cached, plain) = (r.git(&["diff", "--cached"]), r.git(&["diff"]));
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    api.dispatch(pull(id, &r, None, PullMode::FfOrMerge)).await.unwrap();
    assert_eq!((r.git(&["diff", "--cached"]), r.git(&["diff"])), (cached, plain));
    assert_eq!(std::fs::read_to_string(r.path().join("c.txt")).unwrap(), "untracked\n");
}

/// A conflicted pull stops and waits, its banner naming the upstream as shown.
#[tokio::test]
async fn a_conflicted_pull_pauses_on_the_upstream() {
    for (mode, kind) in [(PullMode::FfOrMerge, "merge"), (PullMode::Rebase, "rebase")] {
        let r = TestRepo::new();
        fixtures::sync(&r);
        r.switch("diverged");
        r.write("remote-side.txt", "local\n");
        r.git(&["add", "remote-side.txt"]);
        r.git(&["commit", "-q", "-m", "Clash"]);
        let (api, data) = api();
        let id = open(&api, r.path()).await;
        let res = api.dispatch(pull(id, &r, None, mode)).await.unwrap();
        assert_eq!(res["outcome"]["result"], serde_json::json!({"status": "stopped", "kind": kind, "files": 1}));
        let git_dir = crate::platform::fs::canonicalize(r.path().join(".git")).unwrap();
        let journal = crate::journal::JournalStore::new(
            data.path(),
            &git_dir,
            &crate::platform::fs::canonicalize(r.path()).unwrap(),
        )
        .load()
        .unwrap();
        let paused = journal.paused().and_then(|e| e.paused.clone()).expect("paused");
        assert_eq!(paused.target, "origin/diverged");
    }
}

/// A pull that moves no local branch still announces the refs its fetch moved.
#[tokio::test]
async fn a_pull_announces_the_fetched_refs_even_when_nothing_local_moves() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("diverged");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let mut rx = api.subscribe();
    let res = api.dispatch(pull(id, &r, None, PullMode::FfOnly)).await.unwrap();
    assert_eq!(res["outcome"]["result"]["status"], "diverged");
    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(events.contains(&crate::events::AppEvent::RefsUpdated { repo: id }), "{events:?}");
    assert!(
        events.iter().any(|e| matches!(e, crate::events::AppEvent::OpProgress { percent: Some(_), .. })),
        "the fetch's progress: {events:?}"
    );
}

fn dirty_split(r: &TestRepo) -> (String, String) {
    r.write("a.txt", "staged whole\n");
    r.git(&["add", "a.txt"]);
    r.write("local.txt", "staged\n");
    r.git(&["add", "local.txt"]);
    r.write("local.txt", "staged\nthen more, unstaged\n");
    (r.git(&["diff", "--cached"]), r.git(&["diff"]))
}

/// A rebase-mode pull over a dirty worktree rebases, then restores the split.
#[tokio::test]
async fn a_rebase_pull_over_a_dirty_worktree_keeps_the_split() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("diverged");
    let split = dirty_split(&r);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let res = api.dispatch(pull(id, &r, None, PullMode::Rebase)).await.unwrap();
    assert_eq!(res["outcome"]["result"]["status"], "rebased");
    assert_eq!((r.git(&["diff", "--cached"]), r.git(&["diff"])), split);
}

/// A pull's autostash waits through the pause, then comes back with the split.
#[tokio::test]
async fn a_paused_pulls_autostash_comes_back_with_the_split() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("diverged");
    r.write("remote-side.txt", "local\n");
    r.git(&["add", "remote-side.txt"]);
    r.git(&["commit", "-q", "-m", "Clash"]);
    let split = dirty_split(&r);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let res = api.dispatch(pull(id, &r, None, PullMode::FfOrMerge)).await.unwrap();
    assert_eq!(res["outcome"]["result"]["status"], "stopped");
    assert!(!r.path().join("a.txt").exists(), "stashed while paused");
    api.dispatch(Request::MergeAbort { repo: id, worktree: wt(r.path()) }).await.unwrap();
    assert_eq!((r.git(&["diff", "--cached"]), r.git(&["diff"])), split);
}

/// Undo of a branch that isn't checked out (MoveRefs) puts it back.
#[tokio::test]
async fn undo_of_a_pull_of_a_branch_that_isnt_checked_out() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("dev");
    let before = r.git(&["rev-parse", "main"]);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let res = api.dispatch(pull(id, &r, Some("main"), PullMode::FfOnly)).await.unwrap();
    assert_eq!(res["journal"]["undo"]["label"], "pull main");
    let entry = res["journal"]["undo"]["entry"].as_u64().unwrap();
    api.dispatch(Request::Undo {
        repo: id,
        worktree: wt(r.path()),
        entry,
        confirm: None,
        confirm_autostash: None,
        without_index: None,
        confirm_discard: None,
    })
    .await
    .unwrap();
    assert_eq!(r.git(&["rev-parse", "main"]), before);
    assert_eq!(r.git(&["branch", "--show-current"]), "dev");
}

/// A paused merge refuses a pull before its fetch.
#[tokio::test]
async fn a_pull_during_a_merge_is_refused_before_the_fetch() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("diverged");
    r.write("remote-side.txt", "local\n");
    r.git(&["add", "remote-side.txt"]);
    r.git(&["commit", "-q", "-m", "Clash"]);
    r.git(&["fetch", "-q", "origin"]);
    assert!(r.try_git(&["merge", "origin/diverged"]).is_err());
    let fetched = r.git(&["rev-parse", "origin/main"]);
    r.push_from_clone("main", "later.txt", "later\n", "Later");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    assert_eq!(api.dispatch(pull(id, &r, None, PullMode::FfOrMerge)).await.unwrap_err().kind, GbErrorKind::InProgress);
    assert_eq!(r.git(&["rev-parse", "origin/main"]), fetched, "no fetch ran");
}

#[tokio::test]
async fn no_upstream_is_refused() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("feature/new");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let err = api.dispatch(pull(id, &r, None, PullMode::FfOnly)).await.unwrap_err();
    assert_eq!(err.message, "feature/new has no upstream; set one from Push ▾");
}

/// "Push tags with branches" (`--follow-tags`), on by default: an annotated tag
/// on the pushed commits goes along, and stays behind when it's off.
#[tokio::test]
async fn follow_tags_sends_the_branchs_annotated_tags_unless_turned_off() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch("dev");
    r.commit("more dev");
    r.tag("v-dev", "HEAD");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let origin = r.root().join("origin.git");
    api.dispatch(push(id, &r, "dev")).await.unwrap();
    assert_eq!(
        r.git_in(&origin, &["rev-parse", "refs/tags/v-dev"]),
        r.git(&["rev-parse", "refs/tags/v-dev"]),
        "on by default"
    );
    let mut s = api.store().state().settings;
    s.push_follow_tags = false;
    api.store().save_settings(s);
    r.commit("again");
    r.tag("v-dev-2", "HEAD");
    api.dispatch(push(id, &r, "dev")).await.unwrap();
    assert!(
        r.try_git_in(&origin, &["rev-parse", "--verify", "-q", "refs/tags/v-dev-2"]).is_err(),
        "off: the branch alone"
    );
}

// --- repeated rewrites, and a branch pushed without tracking ---
/// `main` moves on (`msg`), then `branch` is rebased onto it in GitVolt.
async fn rebase_again(api: &Api, id: u32, r: &TestRepo, branch: &str, msg: &str) {
    r.switch("main");
    r.commit(msg);
    r.switch(branch);
    let req = Request::Integrate {
        repo: id,
        worktree: wt(r.path()),
        kind: crate::write::integrate::IntegrateKind::Rebase,
        target: "main".into(),
        update_refs: None,
        expect: Default::default(),
        ff_only: None,
        confirm: Default::default(),
    };
    api.dispatch(req).await.unwrap();
}

/// The sidebar's push target for `branch`.
async fn push_target_shown(api: &Api, id: u32, branch: &str) -> serde_json::Value {
    let s = api.dispatch(Request::Sidebar { repo: id }).await.unwrap();
    s["locals"].as_array().unwrap().iter().find(|b| b["name"] == branch).unwrap()["pushTarget"].clone()
}

fn lease_args(api: &Api) -> Vec<String> {
    api.cli.log().entries().into_iter().flat_map(|e| e.args).filter(|a| a.starts_with("--force-with-lease")).collect()
}

/// The report: rebased twice (and amended) with no push between, the branch keeps its
/// upstream, and Push forces with the lease from before the first rewrite, without asking.
#[tokio::test]
async fn the_upstream_survives_repeated_rewrites_and_push_forces_with_the_first_lease() {
    let (r, api, _data, id, pushed) = rebased_dev().await;
    let upstream = || (r.git(&["config", "branch.dev.remote"]), r.git(&["config", "branch.dev.merge"]));
    let want = ("origin".to_string(), "refs/heads/dev".to_string());
    assert_eq!(upstream(), want);
    api.dispatch(Request::Fetch { repo: id, background: false, remote: None, mr_head: None }).await.unwrap();
    rebase_again(&api, id, &r, "dev", "Main moves on again").await;
    assert_eq!(upstream(), want, "the second rebase");
    let amend = Request::Commit {
        repo: id,
        worktree: wt(r.path()),
        summary: "Dev work, reworded".into(),
        description: String::new(),
        amend: true,
        stage_all: false,
        expect: Default::default(),
    };
    api.dispatch(amend).await.unwrap();
    assert_eq!(upstream(), want, "the amend");
    assert_eq!(push_target_shown(&api, id, "dev").await, "origin/dev");
    assert_eq!(rewritten(&api, id, "dev").await, "amend");
    let res = api.dispatch(push(id, &r, "dev")).await.unwrap();
    assert_eq!(res["outcome"]["forced"], "amend");
    assert_eq!(origin(&r, "dev"), r.git(&["rev-parse", "dev"]));
    assert_eq!(lease_args(&api), [format!("--force-with-lease=refs/heads/dev:{pushed}")]);
    assert_eq!(upstream(), want);
}

/// Rebased in GitVolt, pushed from a terminal, then rebased again in GitVolt: the second rebase leases what the
/// terminal's push left, not the first rebase's remote state, so Push forces without the stale lease refusing it.
#[tokio::test]
async fn a_rewrite_after_a_push_from_outside_leases_what_that_push_left() {
    let (r, api, _data, id, _) = rebased_dev().await;
    r.git(&["push", "-q", "-f", "origin", "dev"]);
    let pushed = r.git(&["rev-parse", "origin/dev"]);
    rebase_again(&api, id, &r, "dev", "Main moves on again").await;
    assert_eq!(rewritten(&api, id, "dev").await, "rebase", "the sidebar promises the force");
    let res = api.dispatch(push(id, &r, "dev")).await.unwrap();
    assert_eq!(res["outcome"]["forced"], "rebase");
    assert_eq!(origin(&r, "dev"), r.git(&["rev-parse", "dev"]));
    assert_eq!(lease_args(&api), [format!("--force-with-lease=refs/heads/dev:{pushed}")]);
}

/// A push from outside spends the mark: the sidebar stops promising a force, and the mark is gone.
#[tokio::test]
async fn a_push_from_outside_spends_the_mark() {
    let (r, api, data, id, _) = rebased_dev().await;
    r.git(&["push", "-q", "-f", "origin", "dev"]);
    assert_eq!(rewritten(&api, id, "dev").await, serde_json::Value::Null);
    assert!(crate::write::rewrites::RewriteStore::new(data.path(), &r.path().join(".git")).peek().is_empty());
}

/// The branch in the report had been pushed without `-u` (from a terminal): no upstream, but
/// origin has it by name, and the graph shows the two as one chip. Push goes there and tracks
/// it (never the "Push to" panel), and rebased twice since, it forces with the lease from
/// before the first rebase.
#[tokio::test]
async fn a_branch_pushed_without_tracking_pushes_to_its_namesake_and_tracks_it() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch_new("topic");
    r.commit("Topic work");
    r.git(&["push", "-q", "origin", "topic"]);
    assert!(r.try_git(&["config", "branch.topic.merge"]).is_err());
    let pushed = r.git(&["rev-parse", "topic"]);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    assert_eq!(push_target_shown(&api, id, "topic").await, "origin/topic");
    rebase_again(&api, id, &r, "topic", "Main moves on").await;
    rebase_again(&api, id, &r, "topic", "Main moves on again").await;
    assert_eq!(rewritten(&api, id, "topic").await, "rebase");
    let res = api.dispatch(push(id, &r, "topic")).await.unwrap();
    assert_eq!(res["outcome"]["forced"], "rebase");
    assert_eq!(origin(&r, "topic"), r.git(&["rev-parse", "topic"]));
    assert_eq!(lease_args(&api), [format!("--force-with-lease=refs/heads/topic:{pushed}")]);
    assert_eq!(r.git(&["rev-parse", "--abbrev-ref", "topic@{upstream}"]), "origin/topic", "it tracks it now");
}

/// Not provable: the remote has commits the branch never had. Fetched before the rebase, no
/// lease is recorded and Push is today's rejected push; pushed after it (not fetched), the
/// recorded lease is refused. Either way the remote keeps its commits and nothing is forced.
#[tokio::test]
async fn commits_on_the_namesake_the_branch_never_had_are_never_forced_away() {
    for fetched in [true, false] {
        let r = TestRepo::new();
        fixtures::sync(&r);
        r.switch_new("topic");
        r.commit("Topic work");
        r.git(&["push", "-q", "origin", "topic"]);
        let (api, _data) = api();
        let id = open(&api, r.path()).await;
        if fetched {
            r.push_from_clone("topic", "theirs.txt", "theirs\n", "Pushed meanwhile");
            r.git(&["fetch", "-q", "origin"]);
        }
        rebase_again(&api, id, &r, "topic", "Main moves on").await;
        rebase_again(&api, id, &r, "topic", "Main moves on again").await;
        if !fetched {
            r.push_from_clone("topic", "theirs.txt", "theirs\n", "Pushed meanwhile");
        }
        let theirs = origin(&r, "topic");
        let mine = r.git(&["rev-parse", "topic"]);
        let err = api.dispatch(push(id, &r, "topic")).await.unwrap_err();
        let said = if fetched {
            "origin/topic has commits topic doesn't have"
        } else {
            "origin/topic has commits you haven't fetched"
        };
        assert_eq!((err.kind, err.message.as_str()), (GbErrorKind::NonFastForward, said), "fetched: {fetched}");
        assert_eq!(origin(&r, "topic"), theirs, "the remote keeps its commits");
        assert_eq!(r.git(&["rev-parse", "topic"]), mine, "the branch is untouched");
        assert_eq!(lease_args(&api).len(), usize::from(!fetched), "a lease only when one was recorded");
    }
}

#[test]
fn a_namesake_is_the_push_target_only_without_an_upstream_and_with_one_obvious_remote() {
    let r = TestRepo::new();
    fixtures::sync(&r);
    r.switch_new("topic");
    r.commit("Topic work");
    let target = |r: &TestRepo| resolve_push_target(&gix::open(r.path()).unwrap(), "topic");
    let on = |remote: &str| (PushTarget { remote: remote.into(), branch: "topic".into() }, true);
    assert_eq!(target(&r), None, "no remote has it");
    r.git(&["remote", "add", "fork", "../fork.git"]);
    r.git(&["update-ref", "refs/remotes/fork/topic", "topic"]);
    assert_eq!(target(&r), Some(on("fork")), "the only remote that has it");
    r.git(&["remote", "add", "team", "../team.git"]);
    r.git(&["update-ref", "refs/remotes/team/topic", "topic"]);
    assert_eq!(target(&r), None, "two remotes: a real choice");
    r.git(&["update-ref", "refs/remotes/origin/topic", "topic"]);
    assert_eq!(target(&r), Some(on("origin")), "origin first");
    r.git(&["config", "branch.topic.remote", "."]);
    r.git(&["config", "branch.topic.merge", "refs/heads/main"]);
    assert_eq!(target(&r), None, "a local upstream stays one");
    r.git(&["config", "branch.topic.remote", "team"]);
    assert_eq!(
        target(&r),
        Some((PushTarget { remote: "team".into(), branch: "main".into() }, false)),
        "the upstream wins"
    );
}

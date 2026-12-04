use crate::error::GbErrorKind;
use crate::testing::TestRepo;
use crate::testing::state::RepoState;
use crate::testing::write::{WriteEnv, identity, open, send, wt};
use serde_json::json;

/// Nine numbered lines, with the first, fifth and ninth given.
fn lines(prefix: &str, first: &str, fifth: &str, last: &str) -> String {
    (1..=9)
        .map(|i| match i {
            1 => format!("{first}\n"),
            5 => format!("{fifth}\n"),
            9 => format!("{last}\n"),
            _ => format!("{prefix}{i}\n"),
        })
        .collect()
}

/// main and origin/main; feature/x (pushed) changes line 9 of a.txt and b.txt.
fn repo() -> TestRepo {
    let r = TestRepo::new();
    identity(&r);
    r.write("a.txt", &lines("a", "a1", "a5", "a9"));
    r.write("b.txt", &lines("b", "b1", "b5", "b9"));
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.add_origin();
    r.push("main");
    r.switch_new("feature/x");
    r.write("a.txt", &lines("a", "a1", "a5", "a9 x"));
    r.write("b.txt", &lines("b", "b1", "b5", "b9 x"));
    r.git(&["commit", "-q", "-am", "x"]);
    r.push("feature/x");
    r.switch("main");
    r
}

/// The staged and unstaged diffs without blob ids or context: what the split is.
fn split(r: &TestRepo) -> (String, String) {
    let strip = |d: String| d.lines().filter(|l| !l.starts_with("index ")).collect::<Vec<_>>().join("\n");
    (strip(r.git(&["diff", "--cached", "-U0"])), strip(r.git(&["diff", "-U0"])))
}

fn oid(r: &TestRepo, rev: &str) -> String {
    r.git(&["rev-parse", rev])
}

fn checkout(id: u32, r: &TestRepo, target: serde_json::Value) -> serde_json::Value {
    json!({"method": "checkout", "params": {"repo": id, "worktree": wt(r), "target": target}})
}

async fn undo_redo(api: &crate::api::Api, id: u32, r: &TestRepo, before: &RepoState, after: &RepoState) {
    let s = send(api, json!({"method": "journalState", "params": {"repo": id, "worktree": wt(r)}})).await.unwrap();
    send(api, json!({"method": "undo", "params": {"repo": id, "worktree": wt(r), "entry": s["undo"]["entry"]}}))
        .await
        .unwrap();
    assert_eq!(&RepoState::capture(r), before, "undo");
    let s = send(api, json!({"method": "journalState", "params": {"repo": id, "worktree": wt(r)}})).await.unwrap();
    send(api, json!({"method": "redo", "params": {"repo": id, "worktree": wt(r), "entry": s["redo"]["entry"]}}))
        .await
        .unwrap();
    assert_eq!(&RepoState::capture(r), after, "redo");
}

/// The Reset answer to a Diverged outcome, as the UI sends it: pinned to the oids shown.
fn reset_resend(id: u32, r: &TestRepo, out: &serde_json::Value) -> serde_json::Value {
    let o = &out["outcome"];
    let (local, remote) = (o["local"].as_str().unwrap(), o["remote"].as_str().unwrap());
    let (r_name, b_name) = remote.split_once('/').unwrap();
    let expect = json!({"refs": {format!("refs/heads/{local}"): o["localOid"], format!("refs/remotes/{remote}"): o["remoteOid"]}});
    json!({"method": "checkout", "params": {"repo": id, "worktree": wt(r), "target": {"kind": "remote", "remote": r_name, "branch": b_name}, "onDiverged": "reset", "expect": expect}})
}

/// Advances origin's `branch` by one commit from a second clone, then fetches.
fn advance_remote(r: &TestRepo, branch: &str) {
    r.push_from_clone(branch, "theirs.txt", &format!("theirs on {branch}\n"), &format!("theirs on {branch}"));
    r.git(&["fetch", "-q", "origin"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_checkout_round_trips() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let out = send(&env.api, checkout(id, &r, json!({"kind": "branch", "name": "feature/x"}))).await.unwrap();
    assert_eq!(out["outcome"], json!({"status": "done", "branch": "feature/x"}));
    assert_eq!(r.git(&["symbolic-ref", "HEAD"]), "refs/heads/feature/x");
    let after = RepoState::capture(&r);
    undo_redo(&env.api, id, &r, &before, &after).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn checking_out_the_branch_already_here_is_a_no_op() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    send(&env.api, checkout(id, &r, json!({"kind": "branch", "name": "main"}))).await.unwrap();
    let s =
        send(&env.api, json!({"method": "journalState", "params": {"repo": id, "worktree": wt(&r)}})).await.unwrap();
    assert!(s["undo"].is_null(), "no entry");
}

/// A fully staged, b partly staged (line 1 staged, line 5 not), c untracked. The
/// checkout overlaps a and b (feature/x changes their line 9), so they're autostashed, and the
/// `--index` restore brings the same split back.
#[tokio::test(flavor = "multi_thread")]
async fn the_autostash_keeps_the_staged_split() {
    let env = WriteEnv::new();
    let r = repo();
    r.write("a.txt", &lines("a", "a1 mine", "a5", "a9"));
    r.git(&["add", "a.txt"]);
    r.write("b.txt", &lines("b", "b1 staged", "b5", "b9"));
    r.git(&["add", "b.txt"]);
    r.write("b.txt", &lines("b", "b1 staged", "b5 unstaged", "b9"));
    r.write("c.txt", "untracked\n");
    let before = split(&r);
    let id = open(&env.api, &r).await;
    send(&env.api, checkout(id, &r, json!({"kind": "branch", "name": "feature/x"}))).await.unwrap();
    assert_eq!(r.git(&["symbolic-ref", "HEAD"]), "refs/heads/feature/x");
    let s =
        send(&env.api, json!({"method": "journalState", "params": {"repo": id, "worktree": wt(&r)}})).await.unwrap();
    assert!(s["banners"].as_array().unwrap().is_empty(), "restored cleanly: {s}");
    assert_eq!(split(&r), before, "the same staged and unstaged changes");
    assert!(r.path().join("c.txt").exists());
    assert!(r.git(&["stash", "list"]).is_empty(), "the autostash was dropped");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_branch_without_a_local_one_creates_a_tracking_branch() {
    let env = WriteEnv::new();
    let r = repo();
    r.git(&["branch", "-D", "feature/x"]);
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    send(&env.api, checkout(id, &r, json!({"kind": "remote", "remote": "origin", "branch": "feature/x"})))
        .await
        .unwrap();
    assert_eq!(r.git(&["rev-parse", "--abbrev-ref", "feature/x@{upstream}"]), "origin/feature/x");
    let after = RepoState::capture(&r);
    undo_redo(&env.api, id, &r, &before, &after).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_branch_with_a_local_name_tracks_that_name_and_leaves_the_same_name_branch() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let same = oid(&r, "feature/x");
    send(
        &env.api,
        checkout(
            id,
            &r,
            json!({"kind": "remote", "remote": "origin", "branch": "feature/x", "local": "origin-feature/x"}),
        ),
    )
    .await
    .unwrap();
    assert_eq!(r.git(&["symbolic-ref", "HEAD"]), "refs/heads/origin-feature/x");
    assert_eq!(r.git(&["rev-parse", "--abbrev-ref", "origin-feature/x@{upstream}"]), "origin/feature/x");
    assert_eq!(oid(&r, "feature/x"), same, "the same-name branch is untouched");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_branch_equal_or_ahead_locally_just_switches() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let local = oid(&r, "feature/x");
    send(&env.api, checkout(id, &r, json!({"kind": "remote", "remote": "origin", "branch": "feature/x"})))
        .await
        .unwrap();
    assert_eq!((r.git(&["symbolic-ref", "HEAD"]), oid(&r, "HEAD")), ("refs/heads/feature/x".into(), local));
    r.commit("ahead");
    r.switch("main");
    let ahead = oid(&r, "feature/x");
    send(&env.api, checkout(id, &r, json!({"kind": "remote", "remote": "origin", "branch": "feature/x"})))
        .await
        .unwrap();
    assert_eq!(oid(&r, "HEAD"), ahead, "a local branch ahead of the remote isn't moved");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_behind_branch_not_checked_out_fast_forwards_then_switches() {
    let env = WriteEnv::new();
    let r = repo();
    advance_remote(&r, "feature/x");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    send(&env.api, checkout(id, &r, json!({"kind": "remote", "remote": "origin", "branch": "feature/x"})))
        .await
        .unwrap();
    assert_eq!(oid(&r, "feature/x"), oid(&r, "origin/feature/x"));
    assert_eq!(r.git(&["symbolic-ref", "HEAD"]), "refs/heads/feature/x");
    let after = RepoState::capture(&r);
    undo_redo(&env.api, id, &r, &before, &after).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_behind_branch_checked_out_here_merges_ff_only_and_rewinds_on_undo() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch("feature/x");
    advance_remote(&r, "feature/x");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    send(&env.api, checkout(id, &r, json!({"kind": "remote", "remote": "origin", "branch": "feature/x"})))
        .await
        .unwrap();
    assert_eq!(oid(&r, "HEAD"), oid(&r, "origin/feature/x"));
    let after = RepoState::capture(&r);
    undo_redo(&env.api, id, &r, &before, &after).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn diverged_asks_then_resets_and_undo_brings_the_local_commits_back() {
    for here in [false, true] {
        let env = WriteEnv::new();
        let r = repo();
        if here {
            r.switch("feature/x");
        }
        advance_remote(&r, "feature/x");
        r.git(&["switch", "-q", "feature/x"]);
        r.commit("mine 1");
        r.commit("mine 2");
        if !here {
            r.git(&["switch", "-q", "main"]);
        }
        let id = open(&env.api, &r).await;
        let before = RepoState::capture(&r);
        let target = json!({"kind": "remote", "remote": "origin", "branch": "feature/x"});
        let out = send(&env.api, checkout(id, &r, target)).await.unwrap();
        let (local, remote) = (oid(&r, "feature/x"), oid(&r, "origin/feature/x"));
        assert_eq!(
            out["outcome"],
            json!({"status": "diverged", "local": "feature/x", "remote": "origin/feature/x", "ahead": 2, "behind": 1, "localOid": local, "remoteOid": remote})
        );
        assert_eq!(RepoState::capture(&r), before, "nothing changed until Reset");
        send(&env.api, reset_resend(id, &r, &out)).await.unwrap();
        assert_eq!(oid(&r, "feature/x"), oid(&r, "origin/feature/x"), "here={here}");
        assert_eq!(r.git(&["symbolic-ref", "HEAD"]), "refs/heads/feature/x");
        let after = RepoState::capture(&r);
        undo_redo(&env.api, id, &r, &before, &after).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_branch_checked_out_in_another_worktree_is_refused_with_where() {
    let env = WriteEnv::new();
    let r = repo();
    r.add_worktree("x", "feature/x");
    advance_remote(&r, "feature/x");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    for target in [
        json!({"kind": "branch", "name": "feature/x"}),
        json!({"kind": "remote", "remote": "origin", "branch": "feature/x"}),
    ] {
        let e = send(&env.api, checkout(id, &r, target)).await.unwrap_err();
        assert_eq!(e.kind, GbErrorKind::InvalidInput);
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["detail"], json!({"kind": "checkedOutElsewhere", "branch": "feature/x", "worktree": "../wt-x"}));
    }
    assert_eq!(RepoState::capture(&r), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_named_with_a_slash_checks_out() {
    let env = WriteEnv::new();
    let r = repo();
    let up = r.root().join("up.git");
    r.git_in(r.root(), &["init", "-q", "--bare", up.to_str().unwrap()]);
    r.git(&["remote", "add", "up/stream", up.to_str().unwrap()]);
    r.git(&["push", "-q", "up/stream", "feature/x:refs/heads/topic"]);
    r.git(&["fetch", "-q", "up/stream"]);
    let id = open(&env.api, &r).await;
    send(&env.api, checkout(id, &r, json!({"kind": "remote", "remote": "up/stream", "branch": "topic"})))
        .await
        .unwrap();
    assert_eq!(r.git(&["rev-parse", "--abbrev-ref", "topic@{upstream}"]), "up/stream/topic");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_detached_checkout_round_trips_and_a_merge_in_progress_refuses() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let base = oid(&r, "main");
    send(&env.api, checkout(id, &r, json!({"kind": "detached", "oid": oid(&r, "feature/x")}))).await.unwrap();
    assert!(r.try_git(&["symbolic-ref", "-q", "HEAD"]).is_err());
    let after = RepoState::capture(&r);
    undo_redo(&env.api, id, &r, &before, &after).await;
    // A merge in progress (MERGE_HEAD present): preflight refuses before anything runs.
    std::fs::write(r.path().join(".git/MERGE_HEAD"), format!("{base}\n")).unwrap();
    let e = send(&env.api, checkout(id, &r, json!({"kind": "branch", "name": "feature/x"}))).await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::InProgress);
}

/// Changes that would conflict with the target ask first, with nothing changed (the
/// staged and unstaged split included), and nothing is left in the stash list.
#[tokio::test(flavor = "multi_thread")]
async fn a_conflicting_autostash_asks_first_and_changes_nothing() {
    let env = WriteEnv::new();
    let r = repo();
    r.write("a.txt", &lines("a", "a1", "a5", "a9 mine"));
    r.git(&["add", "a.txt"]);
    r.write("b.txt", &lines("b", "b1", "b5", "b9 mine"));
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let e = send(&env.api, checkout(id, &r, json!({"kind": "branch", "name": "feature/x"}))).await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::Conflict, "{e:?}");
    assert_eq!(RepoState::capture(&r), before);
    assert!(r.git(&["stash", "list"]).is_empty());
}

/// A diverged branch checked out in another worktree is refused before Reset is offered.
#[tokio::test(flavor = "multi_thread")]
async fn a_diverged_branch_elsewhere_is_refused_before_asking() {
    let env = WriteEnv::new();
    let r = repo();
    advance_remote(&r, "feature/x");
    r.git(&["switch", "-q", "feature/x"]);
    r.commit("mine");
    r.git(&["switch", "-q", "main"]);
    r.add_worktree("x", "feature/x");
    let id = open(&env.api, &r).await;
    let e = send(&env.api, checkout(id, &r, json!({"kind": "remote", "remote": "origin", "branch": "feature/x"})))
        .await
        .unwrap_err();
    assert_eq!(e.kind, GbErrorKind::InvalidInput);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_short_detached_oid_resolves_and_an_unknown_one_is_not_found() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let x = oid(&r, "feature/x");
    let out = send(&env.api, checkout(id, &r, json!({"kind": "detached", "oid": &x[..7]}))).await.unwrap();
    assert_eq!(out["outcome"], json!({"status": "done", "branch": null}));
    assert_eq!(oid(&r, "HEAD"), x);
    let e = send(
        &env.api,
        checkout(id, &r, json!({"kind": "detached", "oid": "0000000000000000000000000000000000000001"})),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, GbErrorKind::NotFound);
}

async fn journal_state(env: &WriteEnv, id: u32, r: &TestRepo) -> serde_json::Value {
    send(&env.api, json!({"method": "journalState", "params": {"repo": id, "worktree": wt(r)}})).await.unwrap()
}

/// main → feature/x, in the order git writes them: `a.txt` changes, `b.sh` only becomes
/// executable, the folder `d/` (with `d/b.txt`) becomes a file `d`, six `*.slow` files change
/// through a smudge filter, and `new/added.txt` is added. The filter takes a second per file
/// while `<root>/slow` exists, and thirty while `<root>/hang` does. The user's changes: `a.txt`
/// (the target touches it: autostashed) and `mine.txt` (it doesn't).
#[cfg(unix)] // helper of Unix-only tests
fn slow_repo() -> TestRepo {
    let r = TestRepo::new();
    identity(&r);
    r.write(".gitattributes", "*.slow filter=slow\n");
    r.write("a.txt", &lines("a", "a1", "a5", "a9"));
    r.write("b.sh", "echo b\n");
    r.write("d/b.txt", "in d\n");
    r.write("mine.txt", "mine\n");
    for i in 0..6 {
        r.write(&format!("f{i}.slow"), &format!("main {i}\n"));
    }
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.switch_new("feature/x");
    r.write("a.txt", &lines("a", "a1", "a5", "a9 x"));
    r.git(&["update-index", "--chmod=+x", "b.sh"]);
    r.git(&["rm", "-q", "-r", "d"]);
    r.write("d", "d is a file\n");
    for i in 0..6 {
        r.write(&format!("f{i}.slow"), &format!("x {i}\n"));
    }
    r.write("new/added.txt", "added\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "x"]);
    r.switch("main");
    // The filter is gated by a FIFO: while `<root>/gate` exists, each run blocks reading one
    // line from it, so the test knows the exact moment git is in a filter (its open of the
    // FIFO for writing returns), and a filter left without a writer is the hang. No sleeps.
    let gate = r.root().join("gate");
    assert!(std::process::Command::new("mkfifo").arg(&gate).status().unwrap().success());
    r.git(&[
        "config",
        "filter.slow.smudge",
        &format!("sh -c 'if [ -p {g} ]; then read _ < {g}; fi; cat'", g = crate::platform::fs::to_git_path(&gate)),
    ]);
    r.write("a.txt", &lines("a", "a1 mine", "a5", "a9"));
    r.write("mine.txt", "mine, edited\n");
    r
}

/// The next event, skipping what a busy bus dropped (`Lagged`).
#[cfg(unix)] // helper of Unix-only tests
async fn next_event(rx: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>) -> crate::events::AppEvent {
    loop {
        match rx.recv().await {
            Ok(ev) => return ev,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(e) => panic!("the event bus closed: {e}"),
        }
    }
}

/// Once `op` announces it's putting the files back.
#[cfg(unix)] // helper of Unix-only tests
async fn restoring(rx: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>, op: u64) {
    use crate::events::{AppEvent, StashStep};
    loop {
        if let AppEvent::OpStashStep { op: o, step: Some(StashStep::RestoringFiles), .. } = next_event(rx).await
            && o == op
        {
            return;
        }
    }
}

/// The checkout's op, once it started.
#[cfg(unix)] // helper of Unix-only tests
async fn checkout_op(rx: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>) -> u64 {
    loop {
        if let crate::events::AppEvent::OpStarted { op, kind: crate::events::OpKind::Checkout, .. } =
            next_event(rx).await
        {
            return op;
        }
    }
}

/// Blocks until a filter is reading the gate: git is in the middle of the switch (`d` was
/// replaced before the first `*.slow` file). Returns the gate's writer: dropping it releases
/// that filter (`read` gets EOF and `cat` runs).
#[cfg(unix)] // helper of Unix-only tests
async fn mid_switch(r: &TestRepo) -> std::fs::File {
    let gate = r.root().join("gate");
    tokio::task::spawn_blocking(move || std::fs::OpenOptions::new().write(true).open(gate)).await.unwrap().unwrap()
}

/// A Cancel while `git switch` rewrites the files leaves the tree as the user left
/// it: the files git had switched go back to HEAD's (the mode-only `b.sh` too, and `d/b.txt`
/// under the file `d` that replaced its folder), then the autostash (the change
/// the target touches) comes back, and the change it doesn't touch was never moved. No entry.
#[cfg(unix)] // a FIFO (mkfifo) gates the filter
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_mid_checkout_puts_the_tree_back() {
    let env = WriteEnv::new();
    let r = slow_repo();
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let mut rx = env.api.subscribe();
    let (res, ()) = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        tokio::join!(send(&env.api, checkout(id, &r, json!({"kind": "branch", "name": "feature/x"}))), async {
            let op = checkout_op(&mut rx).await;
            let writer = mid_switch(&r).await;
            assert!(r.path().join("d").is_file(), "git replaced the folder d by the file before the cancel");
            env.api.ops().cancel(op);
            // The stop waits for git's step to end, then stops it in the blocked filter. Once the
            // put-back starts, every filter runs through (the blocked one is released).
            restoring(&mut rx, op).await;
            std::fs::remove_file(r.root().join("gate")).unwrap();
            drop(writer);
        })
    })
    .await
    .expect("the cancelled checkout and its put-back end");
    assert_eq!(res.unwrap_err().kind, GbErrorKind::Cancelled);
    assert_eq!(r.git(&["symbolic-ref", "HEAD"]), "refs/heads/main");
    assert_eq!(std::fs::read_to_string(r.path().join("d/b.txt")).unwrap(), "in d\n");
    assert_eq!(
        crate::platform::fs::mode(&std::fs::metadata(r.path().join("b.sh")).unwrap()) & 0o111,
        0,
        "b.sh's mode went back"
    );
    assert_eq!(r.git(&["status", "--porcelain", "--", "b.sh", "d"]), "", "no mode or D/F leftovers");
    assert_eq!(RepoState::capture(&r), before, "the tree the user left, their changes included");
    assert!(journal_state(&env, id, &r).await["undo"].is_null(), "nothing changed: no entry");
}

/// Create branch + Check out cancelled mid-switch puts the tree back the same
/// way: HEAD stays on main and the files, the user's changes included, are as they were.
#[cfg(unix)] // a FIFO (mkfifo) gates the filter
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_mid_create_and_checkout_puts_the_tree_back() {
    let env = WriteEnv::new();
    let r = slow_repo();
    let id = open(&env.api, &r).await;
    let start = r.git(&["rev-parse", "feature/x"]);
    let before = RepoState::capture(&r);
    let mut rx = env.api.subscribe();
    let create = json!({"method": "createBranch", "params": {"repo": id, "worktree": wt(&r), "name": "topic", "start": start, "checkout": true}});
    let (res, ()) = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        tokio::join!(send(&env.api, create), async {
            let op = loop {
                if let crate::events::AppEvent::OpStarted { op, kind: crate::events::OpKind::Branch, .. } =
                    next_event(&mut rx).await
                {
                    break op;
                }
            };
            let writer = mid_switch(&r).await;
            env.api.ops().cancel(op);
            restoring(&mut rx, op).await;
            std::fs::remove_file(r.root().join("gate")).unwrap();
            drop(writer);
        })
    })
    .await
    .expect("the cancelled create and its put-back end");
    assert_eq!(res.unwrap_err().kind, GbErrorKind::Cancelled);
    assert_eq!(r.git(&["symbolic-ref", "HEAD"]), "refs/heads/main");
    let after = RepoState::capture(&r);
    assert_eq!(
        (&after.head, &after.index, &after.files, &after.modes, &after.untracked, &after.stashes),
        (&before.head, &before.index, &before.files, &before.modes, &before.untracked, &before.stashes),
        "the tree the user left, their changes included"
    );
}

/// A smudge filter that hangs while the files go back doesn't hold the write:
/// a Stop ends the repair ("Restoring files…" is announced), the error says so, and the entry
/// is kept, blocked with the reason.
#[cfg(unix)] // a FIFO (mkfifo) gates the filter
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_a_hung_put_back() {
    use crate::events::{AppEvent, StashStep};
    let env = WriteEnv::new();
    let r = slow_repo();
    let id = open(&env.api, &r).await;
    let mut rx = env.api.subscribe();
    let mut steps = env.api.subscribe();
    let (res, ()) = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        tokio::join!(send(&env.api, checkout(id, &r, json!({"kind": "branch", "name": "feature/x"}))), async {
            let op = checkout_op(&mut rx).await;
            let writer = mid_switch(&r).await;
            env.api.ops().cancel(op);
            // The switch's blocked filter is released; the gate stays, so the repair's
            // checkout-index hangs in its first filter (no writer): Stop it once it's announced
            // (`run_stash_step` listens before it announces, so one press is enough).
            drop(writer);
            loop {
                match next_event(&mut rx).await {
                    AppEvent::OpStashStep { op: o, step: Some(StashStep::RestoringFiles), .. } if o == op => break,
                    _ => continue,
                }
            }
            assert!(env.api.ops().cancel(op), "the op is still running");
        })
    })
    .await
    .expect("the Stop ends the hung put-back");
    let _ = std::fs::remove_file(r.root().join("gate"));
    let e = res.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::Other, "{e:?}");
    assert!(e.message.contains("was stopped"), "{}", e.message);
    let mut announced = false;
    loop {
        match steps.try_recv() {
            Ok(ev) => announced |= matches!(ev, AppEvent::OpStashStep { step: Some(StashStep::RestoringFiles), .. }),
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(_) => break,
        }
    }
    assert!(announced, "the repair was announced as a step");
    let s = journal_state(&env, id, &r).await;
    assert!(!s["undo"].is_null(), "the entry is kept: {s}");
    assert!(s["undoBlocked"].as_str().is_some_and(|b| b.contains("was stopped")), "{s}");
}

/// The switch after a fast-forward or a Reset of a branch not checked out fails
/// (it can't take the index lock): the ref goes back, and nothing is left changed.
#[tokio::test(flavor = "multi_thread")]
async fn a_switch_that_fails_after_the_ref_moved_puts_the_ref_back() {
    for diverged in [false, true] {
        let env = WriteEnv::new();
        let r = repo();
        advance_remote(&r, "feature/x");
        if diverged {
            r.git(&["switch", "-q", "feature/x"]);
            r.commit("mine");
            r.git(&["switch", "-q", "main"]);
        }
        let id = open(&env.api, &r).await;
        let target = json!({"kind": "remote", "remote": "origin", "branch": "feature/x"});
        let req = if diverged {
            let out = send(&env.api, checkout(id, &r, target)).await.unwrap();
            reset_resend(id, &r, &out)
        } else {
            checkout(id, &r, target)
        };
        let before = RepoState::capture(&r);
        let lock = r.path().join(".git/index.lock");
        std::fs::write(&lock, "").unwrap();
        let res = send(&env.api, req).await;
        std::fs::remove_file(&lock).unwrap();
        assert!(res.is_err(), "diverged={diverged}");
        assert_eq!(RepoState::capture(&r), before, "diverged={diverged}");
        assert!(journal_state(&env, id, &r).await["undo"].is_null(), "diverged={diverged}");
    }
}

/// Reset-here's ref update fails after its read-tree (the ref is locked): the
/// reverse read-tree puts the worktree back.
#[tokio::test(flavor = "multi_thread")]
async fn a_reset_here_whose_ref_update_fails_reads_the_tree_back() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch("feature/x");
    advance_remote(&r, "feature/x");
    r.commit("mine");
    let id = open(&env.api, &r).await;
    let out = send(&env.api, checkout(id, &r, json!({"kind": "remote", "remote": "origin", "branch": "feature/x"})))
        .await
        .unwrap();
    assert_eq!(out["outcome"]["status"], "diverged");
    let before = RepoState::capture(&r);
    let lock = r.path().join(".git/refs/heads/feature/x.lock");
    std::fs::write(&lock, "").unwrap();
    let res = send(&env.api, reset_resend(id, &r, &out)).await;
    std::fs::remove_file(&lock).unwrap();
    assert!(res.is_err());
    assert_eq!(RepoState::capture(&r), before);
    assert!(journal_state(&env, id, &r).await["undo"].is_null());
}

/// Reset answers the question shown. Without the oids it's refused; after a commit
/// since the dialog it's RefMoved, and nothing changes.
#[tokio::test(flavor = "multi_thread")]
async fn a_reset_is_pinned_to_the_diverged_oids_shown() {
    let env = WriteEnv::new();
    let r = repo();
    advance_remote(&r, "feature/x");
    r.git(&["switch", "-q", "feature/x"]);
    r.commit("mine 1");
    r.git(&["switch", "-q", "main"]);
    let id = open(&env.api, &r).await;
    let target = json!({"kind": "remote", "remote": "origin", "branch": "feature/x"});
    let out = send(&env.api, checkout(id, &r, target.clone())).await.unwrap();
    let bare = json!({"method": "checkout", "params": {"repo": id, "worktree": wt(&r), "target": target, "onDiverged": "reset"}});
    assert_eq!(send(&env.api, bare).await.unwrap_err().kind, GbErrorKind::InvalidInput);
    r.git(&["switch", "-q", "feature/x"]);
    r.commit("mine 2, after the dialog");
    r.git(&["switch", "-q", "main"]);
    let before = RepoState::capture(&r);
    assert_eq!(send(&env.api, reset_resend(id, &r, &out)).await.unwrap_err().kind, GbErrorKind::RefMoved);
    assert_eq!(RepoState::capture(&r), before);
}

/// A detached target is hex only (a ref name or non-ASCII text is refused, never
/// a panic), and the entry is labelled with the resolved commit.
#[tokio::test(flavor = "multi_thread")]
async fn a_detached_target_is_hex_and_labelled_by_the_resolved_commit() {
    assert_eq!(super::short("ééééééééé"), "ééééééé");
    assert_eq!(super::short("abc"), "abc");
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    for bad in ["ééééééééé", "main", ""] {
        let e = send(&env.api, checkout(id, &r, json!({"kind": "detached", "oid": bad}))).await.unwrap_err();
        assert_eq!(e.kind, GbErrorKind::InvalidInput, "{bad}");
    }
    let x = oid(&r, "feature/x");
    send(&env.api, checkout(id, &r, json!({"kind": "detached", "oid": x[..12].to_uppercase()}))).await.unwrap();
    assert_eq!(journal_state(&env, id, &r).await["undo"]["label"], format!("checkout {}", &x[..7]));
}

/// `merge --ff-only` never autostashes on its own (`merge.autoStash`): a change it
/// doesn't touch isn't rewritten (its mtime stays), and the reflog reads as the FF case's.
#[tokio::test(flavor = "multi_thread")]
async fn the_ff_only_merge_never_autostashes_and_logs_the_remote_name() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch("feature/x");
    advance_remote(&r, "feature/x");
    r.git(&["config", "merge.autoStash", "true"]);
    r.write("a.txt", &lines("a", "a1 mine", "a5", "a9 x"));
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
    std::fs::File::options().write(true).open(r.path().join("a.txt")).unwrap().set_modified(old).unwrap();
    let id = open(&env.api, &r).await;
    send(&env.api, checkout(id, &r, json!({"kind": "remote", "remote": "origin", "branch": "feature/x"})))
        .await
        .unwrap();
    assert_eq!(oid(&r, "HEAD"), oid(&r, "origin/feature/x"));
    assert_eq!(
        std::fs::metadata(r.path().join("a.txt")).unwrap().modified().unwrap(),
        old,
        "a.txt was never stashed and rewritten"
    );
    assert_eq!(
        r.git(&["reflog", "-1", "--format=%gs", "refs/heads/feature/x"]),
        "merge origin/feature/x: Fast-forward"
    );
}

// --- Repo safety: submodules and folders ---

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

/// On `b`, whose gitlink `sm` is a clean populated clone, switching to `a` (the file
/// `sm`) would delete the clone whole, with no autostash to see it: refused, nothing changed.
#[tokio::test(flavor = "multi_thread")]
async fn a_switch_never_deletes_a_clean_submodule_where_the_target_has_a_file() {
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
    let e = send(&env.api, checkout(id, &r, json!({"kind": "branch", "name": "a"}))).await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::InvalidInput, "sm is a repository in the way of the checkout: move it first")
    );
    assert_eq!(RepoState::capture(&r), shown);
    assert!(r.path().join("sm/.git").is_dir());
    assert_eq!(
        r.git_in(&r.path().join("sm"), &["rev-parse", "--verify", "feat"]).len(),
        40,
        "the local-only branch is still there"
    );
}

/// `merge --ff-only` to origin/main, which turned the gitlink `lib/sm` into the file
/// `lib`, over the populated clone: refused the same way.
#[tokio::test(flavor = "multi_thread")]
async fn an_ff_only_merge_never_deletes_a_submodule_under_a_replaced_directory() {
    let sub = upstream();
    let r = TestRepo::new();
    identity(&r);
    r.write("x", "x\n");
    embed(&r, &sub, "lib/sm");
    r.git(&["add", "x", "lib/sm"]);
    r.git(&["commit", "-q", "-m", "one"]);
    r.add_origin();
    r.push("main");
    // Upstream replaces lib/sm by the file lib (made here on a side branch, pushed as main).
    r.switch_new("up");
    r.git(&["rm", "-q", "--cached", "lib/sm"]);
    let aside = r.root().join("sm-aside");
    std::fs::rename(r.path().join("lib/sm"), &aside).unwrap();
    std::fs::remove_dir(r.path().join("lib")).unwrap();
    r.write("lib", "f\n");
    r.git(&["add", "lib"]);
    r.git(&["commit", "-q", "-m", "file"]);
    r.git(&["push", "-q", "origin", "up:main"]);
    r.git(&["fetch", "-q", "origin"]);
    r.git(&["switch", "-q", "main"]);
    let _ = std::fs::remove_dir(r.path().join("lib/sm")); // the gitlink's empty directory
    std::fs::rename(&aside, r.path().join("lib/sm")).unwrap();
    assert_eq!(r.git(&["status", "--porcelain"]), "", "clean");
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    let shown = RepoState::capture(&r);
    let e = send(&env.api, checkout(id, &r, json!({"kind": "remote", "remote": "origin", "branch": "main"})))
        .await
        .unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::InvalidInput, "lib/sm is a repository in the way of the checkout: move it first")
    );
    assert_eq!(RepoState::capture(&r), shown);
    assert!(r.path().join("lib/sm/.git").is_dir());
}

// --- Repo safety: more cases ---

/// The checkout's whole-worktree autostash (an edit overlapping the target, no
/// conflict, so no question) would `stash push -u`, whose `reset --hard` writes HEAD's file
/// `sm` over the clone staged there: refused before anything runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_checkouts_autostash_never_deletes_a_staged_clone() {
    let sub = upstream();
    let r = TestRepo::new();
    identity(&r);
    r.write("a.txt", &lines("a", "a1", "a5", "a9"));
    r.write("sm", "f\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.switch_new("other");
    r.write("a.txt", &lines("a", "a1", "a5", "a9 other"));
    r.git(&["commit", "-q", "-am", "other"]);
    r.switch("main");
    r.git(&["rm", "-q", "--cached", "sm"]);
    std::fs::remove_file(r.path().join("sm")).unwrap();
    embed(&r, &sub, "sm");
    r.git(&["add", "sm"]);
    r.write("a.txt", &lines("a", "a1 mine", "a5", "a9"));
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    let shown = RepoState::capture(&r);
    let e = send(&env.api, checkout(id, &r, json!({"kind": "branch", "name": "other"}))).await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::InvalidInput, "sm is a repository in the way of the stash: move it first")
    );
    assert_eq!(RepoState::capture(&r), shown);
    assert!(r.path().join("sm/.git").is_dir());
    assert_eq!(r.git(&["stash", "list"]), "");
}

/// main: the folder `vendor/` (with `vendor/x`); `a`: the file `vendor`.
fn folder_to_file_repo() -> TestRepo {
    let r = TestRepo::new();
    identity(&r);
    r.write("vendor", "v\n");
    r.write("x", "x\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "one"]);
    r.git(&["branch", "a"]);
    r.git(&["rm", "-q", "vendor"]);
    r.write("vendor/x", "vx\n");
    r.git(&["add", "vendor"]);
    r.git(&["commit", "-q", "-m", "two"]);
    r
}

/// git drops a clean staged-new file under a folder the target replaces by a file,
/// with no refusal (its path isn't in the tree diff). It counts as touched: the clean-restore
/// warning asks (it can't come back under the file), then the autostash takes it, and it
/// survives in the kept stash.
#[tokio::test(flavor = "multi_thread")]
async fn a_checkout_carries_a_staged_new_file_under_a_folder_the_target_replaces() {
    let r = folder_to_file_repo();
    r.write("vendor/new.txt", "staged\n");
    r.git(&["add", "vendor/new.txt"]);
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    let shown = RepoState::capture(&r);
    let e = send(&env.api, checkout(id, &r, json!({"kind": "branch", "name": "a"}))).await.unwrap_err();
    assert_eq!(serde_json::to_value(&e).unwrap()["detail"]["paths"], json!(["vendor/new.txt"]), "{e:?}");
    assert_eq!(RepoState::capture(&r), shown, "asking changes nothing");
    send(&env.api, json!({"method": "checkout", "params": {"repo": id, "worktree": wt(&r), "target": {"kind": "branch", "name": "a"}, "confirmAutostash": true}})).await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("vendor")).unwrap(), "v\n");
    assert_eq!(r.git(&["stash", "list"]).lines().count(), 1, "kept: git can't put the file back under the file vendor");
    assert_eq!(r.git(&["show", "stash@{0}^2:vendor/new.txt"]), "staged");
}

/// `git switch` deletes the ignored files under a folder the target replaces by a
/// file. They go in the autostash (`--all`, naming its paths), where they survive.
#[tokio::test(flavor = "multi_thread")]
async fn a_checkout_stashes_the_ignored_files_under_a_folder_the_target_replaces() {
    let r = folder_to_file_repo();
    std::fs::write(r.path().join(".git/info/exclude"), "vendor/build/\n").unwrap();
    r.write("vendor/build/out", "precious build cache\n");
    assert_eq!(r.git(&["status", "--porcelain"]), "", "clean: nothing else to stash");
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    send(&env.api, checkout(id, &r, json!({"kind": "branch", "name": "a"}))).await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("vendor")).unwrap(), "v\n");
    let s = journal_state(&env, id, &r).await;
    assert_eq!(r.git(&["stash", "list"]).lines().count(), 1, "{s}");
    assert_eq!(r.git(&["show", "stash@{0}^3:vendor/build/out"]), "precious build cache");
}

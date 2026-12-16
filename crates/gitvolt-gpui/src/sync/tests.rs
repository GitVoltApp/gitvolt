use super::labels::{force_arm, force_text, moved_text, push_label, touched_text};
use super::*;
use crate::write::call;
use crate::write::testing::{Fixture, git};
use gitvolt_core::error::GbErrorKind;
use serde_json::json;
use std::prelude::v1::test;

fn branch(name: &str) -> LocalBranch {
    LocalBranch {
        name: name.into(),
        full_name: format!("refs/heads/{name}"),
        target: "abc".into(),
        ..Default::default()
    }
}

#[test]
fn the_sync_button_says_what_it_does() {
    assert_eq!(sync_view(SyncMode::FetchAll, None, None).label, "Fetch");
    assert_eq!(sync_view(SyncMode::FfOnly, None, None).tooltip, "HEAD is detached");
    let b = branch("main");
    assert_eq!(
        sync_view(SyncMode::Rebase, Some(&b), Some("main")).tooltip,
        "main has no upstream; set one from Push ▾"
    );
    let up = LocalBranch { upstream: Some("refs/remotes/origin/main".into()), ..b };
    let v = sync_view(SyncMode::Rebase, Some(&up), Some("main"));
    assert_eq!(
        (v.label.as_str(), v.tooltip.as_str(), v.disabled),
        ("Pull", "Pull origin/main into main (rebase)", false)
    );
}

#[test]
fn push_says_where_and_force_what_it_replaces() {
    assert_eq!(push_view(None, None, "origin"), ("HEAD is detached".to_string(), true));
    let b = branch("new");
    assert_eq!(push_view(Some(&b), Some("new"), "origin").0, "Push new to origin and track it");
    let t = LocalBranch {
        push_target: Some("origin/x".into()),
        push_behind: Some(2),
        rewritten: Some(("rebase".into(), "origin".into())),
        ..branch("x")
    };
    assert_eq!(push_label(&t), "Push (force with lease: rebased, replaces 2 commits on origin)");
    assert_eq!(force_arm("origin/x", Some(1)), "Click again to force push: replaces 1 commit");
    assert_eq!(force_arm("origin/x", None), "Click again to force push to origin/x");
    assert!(force_text(&t).starts_with("It replaces 2 commits on origin/x"));
    // Up to date with its upstream: the menu hides Push.
    let done = LocalBranch {
        upstream: Some("refs/remotes/origin/x".into()),
        push_target: Some("origin/x".into()),
        ..branch("x")
    };
    assert!(nothing_to_push(&done));
    assert!(!nothing_to_push(&LocalBranch { ahead: 1, ..done }));
}

#[test]
fn a_moved_branch_says_what_undoing_does() {
    let refs = vec![
        json!({ "name": "refs/heads/main", "expected": "1111111aaa", "actual": "2222222bbb", "target": "3333333ccc", "dropped": 2 }),
    ];
    assert_eq!(
        moved_text("commit \"x\"", &refs),
        "main moved since commit \"x\" (it's at 2222222, not 1111111). Undoing moves it to 3333333 and drops the 2 commits made since."
    );
    assert_eq!(touched_text(&["a".into(), "b".into(), "c".into(), "d".into(), "e".into()]), "a, b, c and 2 more");
}

#[tokio::test]
async fn undo_and_redo_of_a_commit_and_the_history_lists_it() {
    let f = Fixture::new().await;
    f.write("a.txt", "changed\n");
    let head = f.git(&["rev-parse", "HEAD"]);
    let (repo, wt) = (f.repo, f.worktree.clone());
    let r = f.ok(call("commit", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "summary": "Work", "description": "", "amend": false, "stageAll": true, "expect": { "head": head, "refs": {} } }))).await;
    let entry = r["journal"]["undo"]["entry"].as_u64().unwrap();
    assert!(r["journal"]["undo"]["label"].as_str().unwrap().contains("Work"));
    let hist = f.ok(call("journalHistory", json!({ "repo": crate::app::core_repo(repo), "worktree": wt }))).await;
    assert_eq!(hist[0]["entry"].as_u64(), Some(entry));
    let u = f.ok(call("undo", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "entry": entry, "confirm": null, "confirmAutostash": false, "withoutIndex": false, "confirmDiscard": false }))).await;
    assert_eq!(u["outcome"]["status"], "done");
    assert_eq!(f.git(&["rev-parse", "HEAD"]), head);
    let top = u["journal"]["redo"]["entry"].as_u64().unwrap();
    f.ok(call("redo", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "entry": top, "confirmAutostash": false, "withoutIndex": false }))).await;
    assert_ne!(f.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(f.git(&["log", "-1", "--format=%s"]), "Work");
}

#[tokio::test]
async fn a_commit_made_outside_makes_undo_ask_and_the_answer_goes_through() {
    let f = Fixture::new().await;
    f.write("a.txt", "changed\n");
    let head = f.git(&["rev-parse", "HEAD"]);
    let (repo, wt) = (f.repo, f.worktree.clone());
    let r = f.ok(call("commit", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "summary": "Work", "description": "", "amend": false, "stageAll": true, "expect": { "head": head, "refs": {} } }))).await;
    let entry = r["journal"]["undo"]["entry"].as_u64().unwrap();
    f.write("b.txt", "outside\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "Outside"]);
    let body = |confirm: Value| {
        call(
            "undo",
            json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "entry": entry, "confirm": confirm, "confirmAutostash": false, "withoutIndex": false, "confirmDiscard": false }),
        )
    };
    let asked = f.ok(body(Value::Null)).await;
    assert_eq!(asked["outcome"]["status"], "moved");
    let refs = asked["outcome"]["refs"].as_array().unwrap().clone();
    assert!(moved_text("x", &refs).contains("drops the 1 commit made since"), "{refs:?}");
    let confirm: serde_json::Map<String, Value> =
        refs.iter().map(|r| (r["name"].as_str().unwrap().to_string(), r["actual"].clone())).collect();
    f.ok(body(Value::Object(confirm))).await;
    assert_eq!(f.git(&["rev-parse", "HEAD"]), head);
}

#[tokio::test]
async fn fetch_pull_and_push_against_a_bare_remote() {
    let f = Fixture::new().await;
    let bare = f.bare_origin();
    let (repo, wt) = (f.repo, f.worktree.clone());
    // Another clone moves the remote.
    let other = f.root.join("other");
    git(&f.root, &["clone", "-q", bare.to_str().unwrap(), other.to_str().unwrap()]);
    git(&other, &["config", "user.name", "Bob Example"]);
    git(&other, &["config", "user.email", "bob@example.com"]);
    std::fs::write(other.join("c.txt"), "c\n").unwrap();
    git(&other, &["add", "."]);
    git(&other, &["commit", "-qm", "From elsewhere"]);
    git(&other, &["push", "-q"]);
    let fetched = f.ok(call("fetch", json!({ "repo": crate::app::core_repo(repo), "background": false }))).await;
    assert_eq!(fetched["status"], "done");
    assert_eq!(f.git(&["rev-list", "--count", "HEAD..origin/main"]), "1");
    let pulled = f.ok(call("pull", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "mode": "ffOnly", "confirm": { "autostash": false } }))).await;
    assert_eq!(pulled["outcome"]["result"]["status"], "fastForward");
    assert_eq!(f.git(&["log", "-1", "--format=%s"]), "From elsewhere");
    // A push goes up; a new branch with a target tracks it.
    f.write("a.txt", "mine\n");
    f.git(&["commit", "-qam", "Mine"]);
    let oid = f.git(&["rev-parse", "HEAD"]);
    let pushed = f.ok(call("push", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "branch": "main", "expect": { "head": null, "refs": { "refs/heads/main": oid } } }))).await;
    assert_eq!(pushed["outcome"]["dst"], "main");
    assert_eq!(git(&bare, &["rev-parse", "main"]), oid);
    f.git(&["checkout", "-q", "-b", "feature/new"]);
    let oid = f.git(&["rev-parse", "HEAD"]);
    f.ok(call("push", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "branch": "feature/new", "target": { "remote": "origin", "branch": "feature/new" }, "setUpstream": true, "expect": { "head": null, "refs": { "refs/heads/feature/new": oid } } }))).await;
    assert_eq!(f.git(&["rev-parse", "--abbrev-ref", "@{u}"]), "origin/feature/new");
}

/// The rejected push's Force push arms in place (its one confirmation), named without an ellipsis;
/// an unfetched remote offers Fetch and Pull instead, never the force question again.
#[test]
fn a_rejection_asks_to_force_once_and_an_unfetched_remote_offers_fetch() {
    let ids = |r: &crate::ui::popover::ChoiceRequest| r.choices.iter().map(|c| c.label.to_string()).collect::<Vec<_>>();
    let r = super::push::rejection_request("dev", Some("origin/dev"), Some(2), false);
    assert_eq!(r.title.as_ref(), "origin/dev has 2 commits dev doesn't have");
    assert_eq!(ids(&r), ["Pull", "Force push", "Details"]);
    assert!(r.choices[1].danger);
    assert_eq!(r.choices[1].arm.as_deref(), Some("Click again to force push: replaces 2 commits"));
    let r = super::push::rejection_request("dev", Some("origin/dev"), Some(2), true);
    assert_eq!(r.title.as_ref(), "origin/dev has commits you haven't fetched");
    assert_eq!(ids(&r), ["Pull", "Fetch", "Details"]);
    assert!(r.choices.iter().all(|c| !c.danger && c.arm.is_none()));
}

#[tokio::test]
async fn a_rejected_push_is_non_fast_forward_and_force_with_the_lease_replaces() {
    let f = Fixture::new().await;
    let bare = f.bare_origin();
    let (repo, wt) = (f.repo, f.worktree.clone());
    f.git(&["commit", "-q", "--amend", "-m", "Rewritten"]);
    let oid = f.git(&["rev-parse", "HEAD"]);
    let tracking = f.git(&["rev-parse", "origin/main"]);
    let body = |lease: Value| {
        call(
            "push",
            json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "branch": "main", "lease": lease, "expect": { "head": null, "refs": { "refs/heads/main": oid } } }),
        )
    };
    let e = f.send(body(Value::Null)).await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::NonFastForward);
    // A stale lease refuses it too, as the remote having commits nobody fetched: not the force question.
    let stale = f.send(body(json!({ "oid": "0000000000000000000000000000000000000001" }))).await.unwrap_err();
    assert_eq!(
        (stale.kind, stale.detail),
        (GbErrorKind::NonFastForward, Some(gitvolt_core::error::ErrorDetail::Unfetched))
    );
    f.ok(body(json!({ "oid": tracking }))).await;
    assert_eq!(git(&bare, &["rev-parse", "main"]), oid);
}

#[tokio::test]
async fn stash_push_pop_apply_and_drop() {
    let f = Fixture::new().await;
    let (repo, wt) = (f.repo, f.worktree.clone());
    f.write("a.txt", "changed\n");
    let r = f
        .ok(call("stashPush", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "message": "My draft" })))
        .await;
    assert_eq!(r["outcome"]["status"], "stashed");
    assert_eq!(f.git(&["status", "--porcelain"]), "");
    assert!(f.git(&["stash", "list"]).contains("My draft"));
    let oid = f.git(&["rev-parse", "stash@{0}"]);
    let r = f.ok(call("stashApply", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "oid": oid, "pop": false, "withoutIndex": false }))).await;
    assert_eq!(r["outcome"]["status"], "applied");
    assert_eq!(f.read("a.txt"), "changed\n");
    assert!(f.git(&["stash", "list"]).contains("My draft"), "Apply keeps it");
    f.git(&["checkout", "-q", "--", "a.txt"]);
    f.ok(call(
        "stashApply",
        json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "oid": oid, "pop": true, "withoutIndex": false }),
    ))
    .await;
    assert_eq!(f.git(&["stash", "list"]), "", "Pop deletes it");
    let again =
        f.ok(call("stashPush", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "message": "" }))).await;
    let oid = f.git(&["rev-parse", "stash@{0}"]);
    assert_eq!(again["outcome"]["status"], "stashed");
    f.ok(call("stashDrop", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "oid": oid }))).await;
    assert_eq!(f.git(&["stash", "list"]), "");
    let nothing =
        f.ok(call("stashPush", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "message": "" }))).await;
    assert_eq!(nothing["outcome"]["status"], "nothingToStash");
}

#[tokio::test]
async fn a_files_part_stashes_alone_and_another_joins_the_latest_stash() {
    let f = Fixture::new().await;
    let (repo, wt) = (f.repo, f.worktree.clone());
    f.write("a.txt", "a's edit\n");
    f.write("c.txt", "c's\n");
    f.git(&["add", "c.txt"]);
    let push = |paths: &[&str], part: &str, into: Option<String>| {
        let mut p =
            json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "message": "", "paths": paths, "part": part });
        if let Some(oid) = into {
            p["into"] = json!(oid);
        }
        call("stashPush", p)
    };
    let r = f.ok(push(&["a.txt"], "unstaged", None)).await;
    assert_eq!(r["outcome"]["status"], "stashed");
    assert_eq!(f.git(&["status", "--porcelain"]), "A  c.txt", "c stays staged");
    let first = f.git(&["rev-parse", "stash@{0}"]);
    f.ok(push(&["c.txt"], "staged", Some(first))).await;
    assert_eq!(f.git(&["status", "--porcelain"]), "");
    assert_eq!(f.git(&["stash", "list"]).lines().count(), 1, "one stash, built up");
    assert_eq!(f.git(&["stash", "show", "--name-only", "--include-untracked", "stash@{0}"]), "a.txt\nc.txt");
}

/// A diverged branch (rebased since its push) as the sidebar reads it, and its remote.
fn diverged_sidebar() -> Value {
    json!({
        "locals": [{ "name": "feature/x", "fullName": "refs/heads/feature/x", "target": "abc", "upstream": "refs/remotes/origin/feature/x", "ahead": 2, "behind": 2, "pushTarget": "origin/feature/x", "pushBehind": 2 }],
        "remotes": [{ "name": "origin", "branches": [{ "name": "feature/x", "fullName": "refs/remotes/origin/feature/x", "target": "def" }] }],
    })
}

fn rejected() -> gitvolt_core::error::GbError {
    gitvolt_core::error::GbError {
        kind: GbErrorKind::NonFastForward,
        message: "origin/feature/x has commits feature/x doesn't have".into(),
        command_id: Some(7),
        stderr: None,
        detail: None,
    }
}

/// The toolbar's Push rejected: it asks, and its Force push (armed, then clicked) sends the lease the sidebar shows.
#[gpui::test]
fn a_rejected_push_asks_and_its_force_push_sends_the_lease(cx: &mut gpui::TestAppContext) {
    let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
    window
        .update(&mut vcx, |v, _, cx| {
            v.tabs[0].sidebar = std::rc::Rc::new(diverged_sidebar());
            let b = v.tabs[0].local_branch("feature/x").unwrap();
            let ctx = crate::write::WriteCtx { repo: 1, worktree: "/w".into() };
            v.push_branch(ctx, b, crate::ui::arm::Origin::control("tb-push"), cx);
            assert!(v.sent.borrow().last().unwrap()["params"]["lease"].is_null(), "a plain push first");
            v.answer_write(Err(rejected()), cx);
        })
        .unwrap();
    vcx.run_until_parked();
    assert!(vcx.update(|_, cx| crate::ui::popover::is_open(cx)), "the rejection asks");
    for _ in 0..2 {
        vcx.update(|_, cx| crate::ui::popover::age_for_test(cx));
        let at = vcx.update(|_, cx| crate::ui::Ui::get(cx).anchor("popover:force")).expect("Force push");
        vcx.simulate_click(at.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
    }
    let sent = window.read_with(&vcx, |v, _| v.sent.borrow().clone()).unwrap();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[1]["params"]["lease"], json!({ "oid": "def" }));
}

use super::*;
use crate::ui::arm::Tone;
use crate::write::call;
use crate::write::testing::{Fixture, git};
use serde_json::{Value, json};
use std::prelude::v1::test;

#[test]
fn names_are_checked_as_git_does() {
    assert_eq!(branch_name_error("feature/x"), None);
    assert_eq!(branch_name_error("").as_deref(), Some("Enter a branch name"));
    assert_eq!(branch_name_error("a b").as_deref(), Some("A branch name can't contain spaces or ~ ^ : ? * [ \\"));
    assert_eq!(branch_name_error("a..b").as_deref(), Some("A branch name can't contain .."));
    assert_eq!(
        branch_name_error("x/.y").as_deref(),
        Some("No part of a branch name can start with . or end with .lock")
    );
    assert_eq!(tag_name_error("-x").as_deref(), Some("A tag name can't start with -"));
}

#[test]
fn a_new_upstream_is_split_at_its_remote_or_takes_the_default_one() {
    let names = |remotes: &[&str], default: &str| super::branches::UpstreamNames {
        remotes: remotes.iter().map(|r| r.to_string()).collect(),
        default: default.into(),
        listed: vec!["origin/main".into()],
    };
    let n = names(&["origin", "team", "team/fork"], "origin");
    let up = |r: &str, b: &str| Ok((r.to_string(), b.to_string()));
    assert_eq!(n.new_upstream("origin/new-name"), up("origin", "new-name"));
    assert_eq!(n.new_upstream(" lamps "), up("origin", "lamps"));
    assert_eq!(n.new_upstream("feature/lamps"), up("origin", "feature/lamps"), "feature is no remote");
    assert_eq!(n.new_upstream("team/fork/x"), up("team/fork", "x"), "the longest remote it starts with");
    assert_eq!(n.new_upstream("team/x"), up("team", "x"));
    let why = |v: &str| n.new_upstream(v).unwrap_err();
    assert_eq!(why("  "), "Type its name above");
    assert_eq!(why("team/"), "Type the branch's name after team/");
    assert_eq!(why("origin/main"), "origin/main is in the list");
    assert_eq!(why("main"), "origin/main is in the list");
    assert_eq!(why("origin/a..b"), "A branch name can't contain ..");
    assert_eq!(names(&[], "origin").new_upstream("x").unwrap_err(), "This repository has no remote to push to");
}

#[tokio::test]
async fn create_checkout_rename_and_delete_a_branch() {
    let f = Fixture::new().await;
    let (repo, wt) = (f.repo, f.worktree.clone());
    let head = f.git(&["rev-parse", "HEAD"]);
    f.ok(call("createBranch", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "name": "feature/x", "start": head, "startRef": "refs/heads/main", "checkout": true, "expect": { "head": null, "refs": { "refs/heads/feature/x": null } }, "confirmAutostash": false }))).await;
    assert_eq!(f.git(&["branch", "--show-current"]), "feature/x");
    f.ok(call("checkout", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "target": { "kind": "branch", "name": "main" }, "onDiverged": null, "expect": { "head": head, "refs": { "refs/heads/main": head } }, "confirmAutostash": false }))).await;
    assert_eq!(f.git(&["branch", "--show-current"]), "main");
    f.ok(call("checkout", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "target": { "kind": "detached", "oid": head }, "onDiverged": null, "expect": { "head": head, "refs": {} }, "confirmAutostash": false }))).await;
    assert_eq!(f.git(&["branch", "--show-current"]), "");
    f.ok(call("checkout", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "target": { "kind": "branch", "name": "main" }, "onDiverged": null, "expect": { "head": head, "refs": {} }, "confirmAutostash": false }))).await;
    f.ok(call("renameBranch", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "from": "feature/x", "to": "feature/y", "expect": { "head": null, "refs": { "refs/heads/feature/x": head, "refs/heads/feature/y": null } } }))).await;
    assert!(f.git(&["branch"]).contains("feature/y"));
    // Unmerged: the core says so first, and force takes it, and undo brings it back.
    f.git(&["checkout", "-q", "feature/y"]);
    f.write("n.txt", "n\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "Unmerged"]);
    f.git(&["checkout", "-q", "main"]);
    let tip = f.git(&["rev-parse", "feature/y"]);
    let del = |force: bool| {
        call(
            "deleteBranch",
            json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "branch": "feature/y", "local": true, "remote": null, "force": force, "expect": { "head": null, "refs": { "refs/heads/feature/y": tip } } }),
        )
    };
    let asked = f.ok(del(false)).await;
    assert_eq!(asked["outcome"]["status"], "unmerged");
    assert!(f.git(&["branch"]).contains("feature/y"), "nothing ran");
    let r = f.ok(del(true)).await;
    assert!(!f.git(&["branch"]).contains("feature/y"));
    let entry = r["journal"]["undo"]["entry"].as_u64().unwrap();
    f.ok(call("undo", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "entry": entry, "confirm": null, "confirmAutostash": false, "withoutIndex": false, "confirmDiscard": false }))).await;
    assert!(f.git(&["branch"]).contains("feature/y"));
}

#[tokio::test]
async fn checking_out_over_conflicting_changes_asks_about_the_autostash() {
    let f = Fixture::new().await;
    let (repo, wt) = (f.repo, f.worktree.clone());
    f.git(&["checkout", "-q", "-b", "other"]);
    f.write("a.txt", "other's\n");
    f.git(&["commit", "-qam", "Other"]);
    f.git(&["checkout", "-q", "main"]);
    f.write("a.txt", "mine\n");
    let (head, tip) = (f.git(&["rev-parse", "HEAD"]), f.git(&["rev-parse", "other"]));
    let body = |confirm: bool| {
        call(
            "checkout",
            json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "target": { "kind": "branch", "name": "other" }, "onDiverged": null, "expect": { "head": head, "refs": { "refs/heads/other": tip } }, "confirmAutostash": confirm }),
        )
    };
    let e = f.send(body(false)).await.unwrap_err();
    let q = crate::write::question(&e, Default::default()).expect("the clean-restore question");
    assert_eq!(q.flag, crate::write::Flag::Autostash);
    f.ok(body(true)).await;
    assert_eq!(f.git(&["branch", "--show-current"]), "other");
    assert!(!f.git(&["stash", "list"]).is_empty(), "the changes are in a stash");
}

#[tokio::test]
async fn reset_soft_mixed_and_hard_with_its_question() {
    let f = Fixture::new().await;
    let (repo, wt) = (f.repo, f.worktree.clone());
    let (top, base) = (f.git(&["rev-parse", "HEAD"]), f.git(&["rev-parse", "HEAD~1"]));
    let body = |to: &str, mode: &str, head: &str, discard: bool| {
        call(
            "reset",
            json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "to": to, "mode": mode, "expect": { "head": head, "refs": {} }, "discard": discard }),
        )
    };
    f.ok(body(&base, "soft", &top, false)).await;
    assert!(f.git(&["status", "--porcelain"]).starts_with('M'), "soft keeps it staged");
    f.ok(body(&top, "mixed", &base, false)).await;
    assert_eq!(f.git(&["rev-parse", "HEAD"]), top);
    f.write("a.txt", "dirty\n");
    let e = f.send(body(&base, "hard", &top, false)).await.unwrap_err();
    let q = crate::write::question(&e, Default::default()).expect("the reset question");
    assert_eq!(q.req.tone, Tone::Danger);
    assert!(q.req.arm.contains("discard changes"), "{}", q.req.arm);
    f.ok(body(&base, "hard", &top, true)).await;
    assert_eq!(f.git(&["rev-parse", "HEAD"]), base);
    assert_eq!(f.git(&["status", "--porcelain"]), "");
}

#[tokio::test]
async fn merge_rebase_fast_forward_and_the_preview() {
    let f = Fixture::new().await;
    let (repo, wt) = (f.repo, f.worktree.clone());
    f.git(&["checkout", "-q", "-b", "side"]);
    f.write("s.txt", "s\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "Side"]);
    f.git(&["checkout", "-q", "main"]);
    // Behind: Fast-forward main to side.
    let p = f
        .ok(call(
            "integratePreview",
            json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "kind": "merge", "target": "side" }),
        ))
        .await;
    assert_eq!(p["conflicts"].as_array().map(Vec::len), Some(0));
    let body = |kind: &str, target: &str, ff: bool| {
        let mut params = json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "kind": kind, "target": target, "confirm": { "autostash": false } });
        if ff {
            params["ffOnly"] = json!(true);
        }
        call("integrate", params)
    };
    let r = f.ok(body("merge", "side", true)).await;
    assert_eq!(r["outcome"]["status"], "done");
    assert_eq!(f.git(&["log", "-1", "--format=%s"]), "Side");
    // Merge makes a merge commit once they've diverged.
    f.git(&["checkout", "-q", "-b", "two", "HEAD~1"]);
    f.write("t.txt", "t\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "Two"]);
    f.git(&["checkout", "-q", "main"]);
    f.ok(body("merge", "two", false)).await;
    assert_eq!(f.git(&["log", "-1", "--format=%p"]).split(' ').count(), 2);
    // Rebase replays.
    f.git(&["checkout", "-q", "-b", "three", "HEAD~2"]);
    f.write("u.txt", "u\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "Three"]);
    f.ok(body("rebase", "main", false)).await;
    assert_eq!(f.git(&["log", "-1", "--format=%s"]), "Three");
    assert_eq!(f.git(&["merge-base", "--is-ancestor", "main", "HEAD"]), "");
    // Fast-forward another branch in place.
    f.git(&["checkout", "-q", "main"]);
    f.git(&["branch", "behind", "HEAD~1"]);
    let main = f.git(&["rev-parse", "HEAD"]);
    f.ok(call("fastForward", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "branch": "behind", "to": "main", "expect": { "head": null, "refs": {} } }))).await;
    assert_eq!(f.git(&["rev-parse", "behind"]), main);
}

#[tokio::test]
async fn a_merge_that_conflicts_stops_and_abort_puts_it_back() {
    let f = Fixture::new().await;
    let (repo, wt) = (f.repo, f.worktree.clone());
    f.git(&["checkout", "-q", "-b", "side"]);
    f.write("a.txt", "side\n");
    f.git(&["commit", "-qam", "Side"]);
    f.git(&["checkout", "-q", "main"]);
    f.write("a.txt", "main\n");
    f.git(&["commit", "-qam", "Main"]);
    let head = f.git(&["rev-parse", "HEAD"]);
    let p = f
        .ok(call(
            "integratePreview",
            json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "kind": "merge", "target": "side" }),
        ))
        .await;
    assert_eq!(p["conflicts"].as_array().map(Vec::len), Some(1));
    let r = f.ok(call("integrate", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "kind": "merge", "target": "side", "confirm": { "autostash": false } }))).await;
    assert_eq!(r["outcome"]["status"], "stopped");
    assert!(f.git(&["status", "--porcelain"]).contains("UU a.txt"));
    f.ok(call("mergeAbort", json!({ "repo": crate::app::core_repo(repo), "worktree": wt }))).await;
    assert_eq!(f.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(f.git(&["status", "--porcelain"]), "");
}

#[tokio::test]
async fn cherry_pick_revert_and_no_commit() {
    let f = Fixture::new().await;
    let (repo, wt) = (f.repo, f.worktree.clone());
    f.git(&["checkout", "-q", "-b", "side", "HEAD~1"]);
    f.write("s.txt", "s\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "Side"]);
    let pick = f.git(&["rev-parse", "HEAD"]);
    f.git(&["checkout", "-q", "main"]);
    let head = f.git(&["rev-parse", "HEAD"]);
    let body = |method: &str, oid: &str, no_commit: bool, head: &str| {
        call(
            method,
            json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "oids": [oid], "noCommit": no_commit, "expect": { "head": head, "refs": {} }, "confirm": { "autostash": false } }),
        )
    };
    let r = f.ok(body("cherryPick", &pick, false, &head)).await;
    assert_eq!(r["outcome"]["status"], "done");
    assert_eq!(f.git(&["log", "-1", "--format=%s"]), "Side");
    let head = f.git(&["rev-parse", "HEAD"]);
    f.ok(body("revert", &head, false, &head)).await;
    assert!(f.git(&["log", "-1", "--format=%s"]).starts_with("Revert"));
    let head = f.git(&["rev-parse", "HEAD"]);
    let r = f.ok(body("cherryPick", &pick, true, &head)).await;
    assert_eq!(r["outcome"]["committed"], false);
    assert_eq!(f.git(&["rev-parse", "HEAD"]), head, "without committing");
    assert!(f.git(&["status", "--porcelain"]).contains("A  s.txt"));
}

#[tokio::test]
async fn tags_create_annotated_delete_and_push() {
    let f = Fixture::new().await;
    let bare = f.bare_origin();
    let (repo, wt) = (f.repo, f.worktree.clone());
    let head = f.git(&["rev-parse", "HEAD"]);
    let make = |name: &str, message: Value| {
        call(
            "createTag",
            json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "name": name, "target": head, "message": message }),
        )
    };
    f.ok(make("v1", Value::Null)).await;
    f.ok(make("v2", json!("A message"))).await;
    assert_eq!(f.git(&["cat-file", "-t", "v1"]), "commit");
    assert_eq!(f.git(&["cat-file", "-t", "v2"]), "tag");
    f.ok(call(
        "pushTags",
        json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "remote": "origin", "tag": "v1" }),
    ))
    .await;
    assert!(git(&bare, &["tag"]).contains("v1"));
    f.ok(call(
        "pushTags",
        json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "remote": "origin", "tag": null }),
    ))
    .await;
    assert!(git(&bare, &["tag"]).contains("v2"));
    f.ok(call(
        "deleteTag",
        json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "name": "v1", "local": true, "remote": "origin" }),
    ))
    .await;
    assert!(!f.git(&["tag"]).contains("v1"));
    assert!(!git(&bare, &["tag"]).contains("v1"));
}

#[tokio::test]
async fn set_upstream_and_a_remote_delete_with_its_lease() {
    let f = Fixture::new().await;
    let bare = f.bare_origin();
    let (repo, wt) = (f.repo, f.worktree.clone());
    f.git(&["branch", "x"]);
    f.git(&["push", "-q", "origin", "x"]);
    f.ok(call("setUpstream", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "branch": "x", "upstream": { "remote": "origin", "branch": "x" } }))).await;
    assert_eq!(f.git(&["rev-parse", "--abbrev-ref", "x@{u}"]), "origin/x");
    f.ok(call(
        "setUpstream",
        json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "branch": "x", "upstream": null }),
    ))
    .await;
    assert!(!f.git(&["config", "--list"]).contains("branch.x.merge"));
    let tracking = f.git(&["rev-parse", "origin/x"]);
    f.ok(call("deleteBranch", json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "branch": "x", "local": false, "remote": { "remote": "origin", "branch": "x", "lease": tracking }, "force": false, "expect": { "head": null, "refs": {} } }))).await;
    assert!(!git(&bare, &["branch"]).contains('x'));
}

#[tokio::test]
async fn a_file_restores_from_a_commit_and_asks_over_its_own_changes() {
    let f = Fixture::new().await;
    let (repo, wt) = (f.repo, f.worktree.clone());
    let old = f.git(&["rev-parse", "HEAD~1"]);
    f.write("b.txt", "dirty\n");
    let body = |confirm: bool| {
        call(
            "restoreFile",
            json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "sha": old, "path": "b.txt", "confirm": confirm }),
        )
    };
    let e = f.send(body(false)).await.unwrap_err();
    assert!(crate::write::question(&e, Default::default()).is_some_and(|q| q.flag == crate::write::Flag::Discard));
    f.ok(body(true)).await;
    assert_eq!(f.read("b.txt"), "b\n");
}

/// Main at `h`, feature/x at `x` one commit ahead of it: x's chip's Integrate rows, with HEAD on main.
fn integrate_labels(cx: &mut gpui::TestAppContext, head_in_y: bool) -> Vec<String> {
    use crate::model::GraphView;
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 0);
    window
        .update(&mut cx, |_, _, cx| {
            let mut x = crate::app::tests::row(1);
            let mut h = crate::app::tests::row(2);
            (x.id, h.id) = ("x".into(), "h".into());
            if head_in_y {
                x.parents = vec!["h".into()];
            }
            h.parents = Vec::new();
            let by_sha = [("x".to_string(), 0), ("h".to_string(), 1)].into_iter().collect();
            let g = GraphView {
                reword: Default::default(),
                rows: vec![x, h],
                max_lanes: 1,
                head_row: Some(1),
                head_branch: "main".into(),
                truncated: false,
                by_sha,
                head_sha: Some("h".into()),
                worktrees: Vec::new(),
                in_progress: Default::default(),
                membership: Vec::new(),
                pinned_refs: Vec::new(),
                open_worktree: None,
                view: None,
                fork: None,
            };
            let chip = crate::model::Chip {
                name: "feature/x".into(),
                head: false,
                local: true,
                remote: false,
                tag: false,
                remotes: Vec::new(),
                worktree: None,
                mismatch: None,
                ..Default::default()
            };
            let env = IntegrateEnv { head_branch: Some("main".into()), head_sha: Some("h".into()), busy: None };
            let ctx = crate::write::WriteCtx { repo: 1, worktree: "/w".into() };
            let rows = integrate_rows("x", &chip, false, &g, &env, &cx.weak_entity(), &ctx);
            crate::ui::menu::labels(&rows)
        })
        .unwrap()
}

#[gpui::test]
fn a_branch_main_could_fast_forward_to_offers_fast_forward_and_a_merge_commit(cx: &mut gpui::TestAppContext) {
    assert_eq!(
        integrate_labels(cx, true),
        ["Fast-forward main to feature/x", "Merge feature/x into main", "Rebase main onto feature/x"]
    );
}

#[gpui::test]
fn a_diverged_branch_offers_one_plain_merge(cx: &mut gpui::TestAppContext) {
    // Not in main's history and main not in its: the rows can't fast-forward either way.
    assert_eq!(integrate_labels(cx, false), ["Merge feature/x into main", "Rebase main onto feature/x"]);
}

#[tokio::test]
async fn merge_commit_keeps_both_parents_where_a_fast_forward_would_do() {
    let f = Fixture::new().await;
    let (repo, wt) = (f.repo, f.worktree.clone());
    let base = f.git(&["rev-parse", "HEAD"]);
    f.git(&["checkout", "-q", "-b", "side"]);
    f.write("s.txt", "s\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "Side"]);
    let side = f.git(&["rev-parse", "HEAD"]);
    f.git(&["checkout", "-q", "main"]);
    let body = call(
        "integrate",
        json!({ "repo": crate::app::core_repo(repo), "worktree": wt, "kind": "mergeCommit", "target": "side", "confirm": { "autostash": false } }),
    );
    let r = f.ok(body.clone()).await;
    assert_eq!(r["outcome"]["fastForward"], false);
    assert_eq!(f.git(&["log", "-1", "--format=%P"]), format!("{base} {side}"));
    assert_eq!(f.ok(body).await["outcome"]["status"], "upToDate");
}

#[gpui::test]
fn a_double_click_on_another_worktrees_chip_makes_that_worktree_the_tabs(cx: &mut gpui::TestAppContext) {
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 2);
    // Tabs of the same repository already showing those worktrees: the switch goes there, with nothing to reload.
    window
        .update(&mut cx, |v, _, cx| {
            for (n, path) in [(1, "/work/ferry-hotfix"), (2, "/work/lights")] {
                let mut tab = crate::app::Tab::new(1 | (n << 20), path.into(), cx);
                tab.worktree = path.to_string();
                v.tabs.push(tab);
            }
        })
        .unwrap();
    let shown =
        |cx: &mut gpui::VisualTestContext| window.read_with(cx, |v, _| v.tabs[v.active].worktree.clone()).unwrap();
    let detached = crate::model::Chip {
        name: "ferry-hotfix".into(),
        checked_out: Some("/work/ferry-hotfix".into()),
        ..Default::default()
    };
    window.update(&mut cx, |v, _, cx| v.checkout_chip("c0", &detached, cx)).unwrap();
    assert_eq!(shown(&mut cx), "/work/ferry-hotfix");
    let elsewhere = crate::model::Chip {
        name: "feature/lights".into(),
        local: true,
        worktree: Some("/work/lights".into()),
        ..Default::default()
    };
    window.update(&mut cx, |v, _, cx| v.checkout_chip("c0", &elsewhere, cx)).unwrap();
    assert_eq!(shown(&mut cx), "/work/lights", "switched to, not checked out here");
}

/// A remote branch whose local branch another worktree has checked out is checked out there, against that worktree's
/// HEAD, and that worktree becomes the tab's (`intoItsWorktree`).
#[gpui::test]
fn a_remote_branch_checks_out_in_the_worktree_its_local_branch_is_in(cx: &mut gpui::TestAppContext) {
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
    let sent = window
        .update(&mut cx, |v, _, cx| {
            let wt = |path: &str, branch: &str, head: &str, is_main| gitvolt_graph::GraphWorktree {
                path: path.into(),
                branch: Some(branch.into()),
                head: Some(head.into()),
                is_main,
                locked: false,
                in_progress: None,
            };
            v.tabs[0].worktree = "/work/ferry".into();
            let g = std::rc::Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
            g.worktrees = vec![
                wt("/work/ferry", "refs/heads/main", "a1", true),
                wt("/work/ferry-lights", "refs/heads/feature/lights", "b2", false),
            ];
            // A tab of it already shows that worktree: the switch goes there, with nothing to reload.
            let mut twin = crate::app::Tab::new(1 | (1 << 20), "ferry-lights".into(), cx);
            twin.worktree = "/work/ferry-lights".into();
            v.tabs.push(twin);
            v.checkout_remote("origin", "feature/lights", "c3", cx);
            assert_eq!(v.tabs[v.active].worktree, "/work/ferry-lights");
            v.sent.borrow().last().cloned().unwrap()
        })
        .unwrap();
    assert_eq!(sent["params"]["worktree"], "/work/ferry-lights", "{sent}");
    assert_eq!(
        sent["params"]["expect"],
        json!({ "head": "b2", "refs": { "refs/remotes/origin/feature/lights": "c3" } })
    );
}

#[test]
fn ancestry_is_exact_on_a_paged_graph_once_both_commits_are_loaded() {
    use crate::model::GraphView;
    // y and x both on m, the history below m not loaded.
    let mut rows = vec![crate::app::tests::row(1), crate::app::tests::row(2), crate::app::tests::row(3)];
    for (r, (id, parents)) in rows.iter_mut().zip([("y", vec!["m"]), ("x", vec!["m"]), ("m", vec!["older"])]) {
        r.id = id.into();
        r.parents = parents.into_iter().map(String::from).collect();
    }
    let by_sha = [("y".to_string(), 0), ("x".to_string(), 1), ("m".to_string(), 2)].into_iter().collect();
    let g = GraphView {
        reword: Default::default(),
        rows,
        max_lanes: 1,
        head_row: Some(0),
        head_branch: "main".into(),
        truncated: true,
        by_sha,
        head_sha: Some("y".into()),
        worktrees: Vec::new(),
        in_progress: Default::default(),
        membership: Vec::new(),
        pinned_refs: Vec::new(),
        open_worktree: None,
        view: None,
        fork: None,
    };
    assert_eq!(is_ancestor(&g, "m", "y"), Some(true));
    assert_eq!(is_ancestor(&g, "x", "y"), Some(false), "a sibling, though the graph goes on below");
    assert_eq!(is_ancestor(&g, "y", "m"), Some(false), "a child is never a parent's ancestor");
    assert_eq!(is_ancestor(&g, "older", "y"), None, "not loaded: unknown");
}

#[test]
fn a_remote_checkout_lands_on_its_local_branch_unless_that_is_only_behind() {
    use super::checkout::remote_checkout_sha;
    let remote = "refs/remotes/origin/feature/lights";
    let local = |upstream: &str, ahead, behind| {
        let mut l = crate::sync::LocalBranch::default();
        (l.name, l.target, l.upstream, l.ahead, l.behind) =
            ("feature/lights".into(), "l1".into(), Some(upstream.into()), ahead, behind);
        l
    };
    let at = |l: Option<crate::sync::LocalBranch>| remote_checkout_sha(l.as_ref(), remote, Some("r1".into()));
    assert_eq!(at(None).as_deref(), Some("r1"), "a new local branch at the remote's tip");
    assert_eq!(at(Some(local(remote, 0, 2))).as_deref(), Some("r1"), "only behind: fast-forwarded");
    assert_eq!(at(Some(local(remote, 1, 0))).as_deref(), Some("l1"), "ahead: it stays");
    assert_eq!(at(Some(local(remote, 1, 2))).as_deref(), Some("l1"), "diverged: Diverged's question, HEAD stays");
    assert_eq!(at(Some(local("refs/remotes/fork/feature/lights", 0, 2))).as_deref(), Some("l1"), "another upstream");
}

#[gpui::test]
fn a_checkout_running_in_one_worktree_moves_only_that_worktrees_head(cx: &mut gpui::TestAppContext) {
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
    window
        .update(&mut cx, |v, _, _| {
            let tab = &mut v.tabs[0];
            tab.worktree = "/work/ferry".into();
            tab.head_moves.push((
                1,
                "/work/ferry-lights".into(),
                Some(Some("feature/lights".into())),
                Some("b2".into()),
            ));
            assert_eq!(tab.head_sha(), None, "another worktree's");
            assert_ne!(tab.head_branch().as_deref(), Some("feature/lights"));
            tab.head_moves.push((2, "/work/ferry".into(), Some(Some("main".into())), Some("a1".into())));
            assert_eq!((tab.head_branch().as_deref(), tab.head_sha().as_deref()), (Some("main"), Some("a1")));
        })
        .unwrap();
}

#[test]
fn a_pick_or_reverts_error_loses_gits_prefix_in_any_case_and_its_full_stops() {
    use super::integrate::bare_error;
    assert_eq!(bare_error("error: gpg failed to sign the data."), "gpg failed to sign the data");
    assert_eq!(bare_error("Error: hook declined..."), "hook declined");
    assert_eq!(bare_error("FATAL: no"), "no");
    assert_eq!(bare_error("error: error: twice"), "error: twice", "once, as the web's");
    assert_eq!(bare_error("hook declined"), "hook declined");
}

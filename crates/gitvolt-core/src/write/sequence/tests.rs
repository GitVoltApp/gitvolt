use crate::error::GbErrorKind;
use crate::testing::TestRepo;
use crate::write::test_support::{api, call, journal_step, open, repo, wt};
use serde_json::{Value, json};

/// main: `one`; `feature` adds f1, f2, f3 in three commits. HEAD: main. Oids oldest first.
fn three_on_feature() -> (TestRepo, Vec<String>) {
    let r = repo();
    r.switch_new("feature");
    let oids = ["f1", "f2", "f3"]
        .iter()
        .map(|n| {
            r.write(&format!("{n}.txt"), &format!("{n}\n"));
            r.git(&["add", &format!("{n}.txt")]);
            r.git(&["commit", "-q", "-m", &format!("Add {n}")]);
            r.git(&["rev-parse", "HEAD"])
        })
        .collect();
    r.switch("main");
    (r, oids)
}

/// main and feature both change c.txt from "base"; feature first adds n.txt (clean to pick).
/// HEAD: main. Returns (repo, "Add n", "Fix x").
pub(super) fn two_sides() -> (TestRepo, String, String) {
    let r = repo();
    r.write("c.txt", "base\n");
    r.git(&["add", "c.txt"]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.switch_new("feature");
    r.write("n.txt", "n\n");
    r.git(&["add", "n.txt"]);
    r.git(&["commit", "-q", "-m", "Add n"]);
    let add_n = r.git(&["rev-parse", "HEAD"]);
    r.write("c.txt", "feature\n");
    r.git(&["commit", "-q", "-am", "Fix x"]);
    let fix = r.git(&["rev-parse", "HEAD"]);
    r.switch("main");
    r.write("c.txt", "main\n");
    r.git(&["commit", "-q", "-am", "main"]);
    (r, add_n, fix)
}

fn newest_first(oids: &[String]) -> Vec<String> {
    oids.iter().rev().cloned().collect()
}

fn req(id: u32, r: &TestRepo, oids: &[String], no_commit: bool) -> Value {
    json!({"repo": id, "worktree": wt(r.path()), "oids": oids, "noCommit": no_commit})
}

async fn state(api: &crate::api::Api, id: u32, r: &TestRepo) -> Value {
    call(api, "journalState", json!({"repo": id, "worktree": wt(r.path())})).await.unwrap()
}

#[tokio::test]
async fn cherry_picks_apply_oldest_first_and_undo_rewinds() {
    let data = tempfile::tempdir().unwrap();
    let (r, oids) = three_on_feature();
    let before = r.git(&["rev-parse", "main"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(&api, "cherryPick", req(id, &r, &newest_first(&oids), false)).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "done", "commits": 3, "committed": true}));
    assert_eq!(r.git(&["log", "--format=%s", "-3"]), "Add f3\nAdd f2\nAdd f1");
    assert_eq!(res["journal"]["undo"]["label"], "cherry-pick 3 commits onto main");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["rev-parse", "main"]), before);
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

#[tokio::test]
async fn reverts_apply_newest_first() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    for n in ["r1", "r2"] {
        r.write(&format!("{n}.txt"), "x\n");
        r.git(&["add", &format!("{n}.txt")]);
        r.git(&["commit", "-q", "-m", &format!("Add {n}")]);
    }
    let (r2, r1) = (r.git(&["rev-parse", "HEAD"]), r.git(&["rev-parse", "HEAD~1"]));
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(&api, "revert", req(id, &r, &[r2.clone(), r1.clone()], false)).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "done", "commits": 2, "committed": true}));
    assert_eq!(r.git(&["log", "--format=%s", "-2"]), "Revert \"Add r1\"\nRevert \"Add r2\"");
    assert!(!r.path().join("r1.txt").exists() && !r.path().join("r2.txt").exists());
    assert_eq!(res["journal"]["undo"]["label"], "revert 2 commits");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["rev-parse", "HEAD"]), r2);
}

#[tokio::test]
async fn merges_detached_heads_empty_requests_and_operations_in_progress_are_refused() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.switch_new("m");
    r.switch_new("side");
    r.commit("s");
    r.switch("m");
    r.commit("m1");
    let merge = r.merge("side", "Merge side");
    r.switch("main");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let e = call(&api, "cherryPick", req(id, &r, std::slice::from_ref(&merge), false)).await.unwrap_err();
    assert_eq!(
        (e.kind, e.message),
        (
            GbErrorKind::InvalidInput,
            format!("{} is a merge commit: GitVolt doesn't cherry-pick or revert merges", &merge[..7])
        )
    );
    let e = call(&api, "revert", req(id, &r, &[], false)).await.unwrap_err();
    assert_eq!(e.message, "Nothing to revert");
    r.git(&["switch", "-q", "--detach", "main"]);
    let e = call(&api, "cherryPick", req(id, &r, std::slice::from_ref(&merge), false)).await.unwrap_err();
    assert_eq!(e.message, "Check out a branch to cherry-pick onto it");
    r.switch("main");
    let (s, _, fix) = two_sides();
    assert!(s.try_git(&["cherry-pick", &fix]).is_err(), "a conflict started outside GitVolt");
    let sid = open(&api, &s).await;
    let e = call(&api, "cherryPick", req(sid, &s, &[fix], false)).await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::InProgress);
}

/// The autostash waits through the pause; Continue lands the pick and gives
/// the changes back; Undo takes the pick back and leaves them alone.
#[tokio::test]
async fn a_paused_pick_keeps_the_autostash_until_continue() {
    let data = tempfile::tempdir().unwrap();
    let (r, _, fix) = two_sides();
    let before = r.git(&["rev-parse", "main"]);
    r.write("a.txt", "dirty\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(&api, "cherryPick", req(id, &r, std::slice::from_ref(&fix), false)).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "stopped", "files": 1, "at": fix, "applied": 0, "committed": true}));
    assert_eq!(
        (res["journal"]["paused"]["kind"].as_str(), res["journal"]["paused"]["target"].as_str()),
        (Some("cherryPick"), Some(&fix[..7]))
    );
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "a\n", "stashed while paused");
    r.write("c.txt", "resolved\n");
    r.git(&["add", "c.txt"]);
    let res =
        call(&api, "pickControl", json!({"repo": id, "worktree": wt(r.path()), "action": "continue"})).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "done"}));
    assert!(res["journal"]["paused"].is_null());
    assert_eq!(res["journal"]["undo"]["label"], format!("cherry-pick {} onto main", &fix[..7]));
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "dirty\n", "given back at the end");
    assert_eq!(r.git(&["log", "-1", "--format=%s"]), "Fix x");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["rev-parse", "main"]), before);
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "dirty\n");
}

#[tokio::test]
async fn a_pick_aborted_in_a_terminal_settles_and_restores_the_autostash() {
    let data = tempfile::tempdir().unwrap();
    let (r, _, fix) = two_sides();
    r.write("a.txt", "dirty\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    call(&api, "cherryPick", req(id, &r, std::slice::from_ref(&fix), false)).await.unwrap();
    r.git(&["cherry-pick", "--abort"]);
    let res = call(&api, "settlePaused", json!({"repo": id, "worktree": wt(r.path())})).await.unwrap();
    assert!(res["journal"]["paused"].is_null());
    assert!(res["journal"]["undo"].is_null(), "an abort leaves nothing to undo");
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "dirty\n");
}

/// A revert's conflict pauses as a revert; the commit panel's Abort ends it.
#[tokio::test]
async fn a_revert_conflict_pauses_and_abort_drops_the_entry() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    for v in ["1", "2", "3"] {
        r.write("c.txt", &format!("{v}\n"));
        r.git(&["add", "c.txt"]);
        r.git(&["commit", "-q", "-m", &format!("c{v}")]);
    }
    let head = r.git(&["rev-parse", "HEAD"]);
    let two = r.git(&["rev-parse", "HEAD~1"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(&api, "revert", req(id, &r, std::slice::from_ref(&two), false)).await.unwrap();
    assert_eq!(res["outcome"]["status"], "stopped");
    assert_eq!(res["journal"]["paused"]["kind"], "revert");
    let res =
        call(&api, "pickControl", json!({"repo": id, "worktree": wt(r.path()), "action": "abort"})).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "aborted"}));
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
    let s = state(&api, id, &r).await;
    assert!(s["paused"].is_null() && s["undo"].is_null());
}

/// "Without committing": the changes staged, HEAD where it was, one Undo.
#[tokio::test]
async fn without_committing_stages_the_changes_and_undo_restores() {
    let data = tempfile::tempdir().unwrap();
    let (r, oids) = three_on_feature();
    let head = r.git(&["rev-parse", "HEAD"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(&api, "cherryPick", req(id, &r, &newest_first(&oids), true)).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "done", "commits": 3, "committed": false}));
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "f1.txt\nf2.txt\nf3.txt");
    assert!(crate::in_progress::read(r.path()).unwrap().is_none());
    assert_eq!(res["journal"]["undo"]["label"], "cherry-pick 3 commits onto main without committing");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    journal_step(&api, id, r.path(), "redo").await.unwrap();
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "f1.txt\nf2.txt\nf3.txt");
}

/// Right after a no-commit pick that added a file (staged), Discard all removes
/// it at the first try, index and file both.
#[tokio::test]
async fn discard_all_right_after_a_no_commit_pick_removes_the_added_file() {
    let data = tempfile::tempdir().unwrap();
    let (r, oids) = three_on_feature();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(&api, "cherryPick", req(id, &r, &oids[..1], true)).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "done", "commits": 1, "committed": false}));
    assert_eq!(r.git(&["status", "--porcelain"]), "A  f1.txt");
    call(&api, "discard", json!({"repo": id, "worktree": wt(r.path()), "scope": {"kind": "all"}})).await.unwrap();
    assert_eq!(r.git(&["status", "--porcelain", "--untracked-files=all"]), "");
    assert!(!r.path().join("f1.txt").exists());
}

/// A normal pick commits at once; one whose commit fails (here the signer) stops
/// paused, its changes staged, and says why (the toast names the commit error).
#[tokio::test]
async fn a_pick_whose_commit_fails_stops_with_the_error() {
    let data = tempfile::tempdir().unwrap();
    let (r, oids) = three_on_feature();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(&api, "cherryPick", req(id, &r, &oids[..1], false)).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "done", "commits": 1, "committed": true}));
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    r.git(&["config", "commit.gpgsign", "true"]);
    r.git(&["config", "gpg.program", "false"]);
    let res = call(&api, "cherryPick", req(id, &r, &oids[1..2], false)).await.unwrap();
    let o = &res["outcome"];
    assert_eq!((&o["status"], &o["files"], &o["committed"]), (&json!("stopped"), &json!(0), &json!(true)), "{o}");
    assert!(o["error"].as_str().is_some_and(|m| m.contains("gpg") || m.contains("sign")), "{o}");
    assert_eq!(r.git(&["status", "--porcelain"]), "A  f2.txt");
    assert!(matches!(
        crate::in_progress::read(r.path()).unwrap(),
        Some(crate::in_progress::InProgress::CherryPick { .. })
    ));
}

/// `revert --no-commit` leaves REVERT_HEAD for a later `git commit`;
/// GitVolt's leaves nothing in progress, so the next write (Undo here) isn't refused.
#[tokio::test]
async fn a_revert_without_committing_leaves_nothing_in_progress() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("r1.txt", "r1\n");
    r.git(&["add", "r1.txt"]);
    r.git(&["commit", "-q", "-m", "Add r1"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(&api, "revert", req(id, &r, std::slice::from_ref(&head), true)).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "done", "commits": 1, "committed": false}));
    assert_eq!(r.git(&["status", "--porcelain"]), "D  r1.txt");
    assert!(crate::in_progress::read(r.path()).unwrap().is_none());
    assert!(!r.path().join(".git/REVERT_HEAD").exists());
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
}

#[tokio::test]
async fn without_committing_refuses_over_your_own_changes_to_the_same_files() {
    let data = tempfile::tempdir().unwrap();
    let (r, oids) = three_on_feature();
    r.write("f2.txt", "mine\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let e = call(&api, "cherryPick", req(id, &r, &newest_first(&oids), true)).await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::DirtyWorktree, "Commit or stash your changes to f2.txt first: the cherry-pick changes it too")
    );
    assert_eq!(r.git(&["status", "--porcelain"]), "?? f2.txt");
    assert_eq!(std::fs::read_to_string(r.path().join("f2.txt")).unwrap(), "mine\n");
}

/// A conflict stops it: what applied stays staged, the conflicted file waits in the index,
/// nothing is in progress (no Continue), and Undo puts it all back: after its question, with
/// no autostash, the unmerged path included.
#[tokio::test]
async fn a_conflict_without_committing_stops_and_undo_restores() {
    let data = tempfile::tempdir().unwrap();
    let (r, add_n, fix) = two_sides();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(&api, "cherryPick", req(id, &r, &[fix.clone(), add_n], true)).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "stopped", "files": 1, "at": fix, "applied": 1, "committed": false}));
    assert_eq!(r.git(&["diff", "--name-only", "--diff-filter=U"]), "c.txt");
    assert!(r.git(&["diff", "--cached", "--name-only"]).contains("n.txt"));
    assert!(crate::in_progress::read(r.path()).unwrap().is_none());
    // The question first: nothing changes.
    let e = journal_step(&api, id, r.path(), "undo").await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (
            GbErrorKind::Conflict,
            "Undo the stopped cherry-pick? Its changes are discarded, including anything you resolved since."
        )
    );
    assert_eq!(
        e.detail,
        Some(crate::error::ErrorDetail::UndoStoppedPick {
            op: "cherry-pick".into(),
            arm: "Click again to undo: discards the stopped cherry-pick's changes".into()
        })
    );
    assert_eq!(r.git(&["diff", "--name-only", "--diff-filter=U"]), "c.txt", "asked before anything is written");
    // Confirmed: P goes back as it was, the unmerged path included, and nothing is stashed.
    let entry = state(&api, id, &r).await["undo"]["entry"].clone();
    call(&api, "undo", json!({"repo": id, "worktree": wt(r.path()), "entry": entry, "confirmDiscard": true}))
        .await
        .unwrap();
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    assert_eq!(std::fs::read_to_string(r.path().join("c.txt")).unwrap(), "main\n");
    assert_eq!(r.git(&["stash", "list"]), "", "no autostash");
    let s = state(&api, id, &r).await;
    assert!(s["redo"].is_null() && s["undo"].is_null(), "no dead Redo: {s}");
}

/// Only a stopped pick's entry restores over unmerged paths: any other Restore entry (a
/// discard here) still refuses, `confirmDiscard` or not, and leaves the conflict as it is.
#[tokio::test]
async fn a_normal_entry_still_refuses_unmerged_paths() {
    let data = tempfile::tempdir().unwrap();
    let (r, _, _) = two_sides();
    r.write("c.txt", "dirty\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    call(
        &api,
        "discard",
        json!({"repo": id, "worktree": wt(r.path()), "scope": {"kind": "paths", "paths": ["c.txt"]}}),
    )
    .await
    .unwrap();
    // c.txt unmerged, with nothing in progress.
    assert!(r.try_git(&["merge", "feature"]).is_err());
    r.git(&["merge", "--quit"]);
    assert_eq!(r.git(&["diff", "--name-only", "--diff-filter=U"]), "c.txt");
    let entry = state(&api, id, &r).await["undo"]["entry"].clone();
    let e = call(
        &api,
        "undo",
        json!({"repo": id, "worktree": wt(r.path()), "entry": entry, "confirmDiscard": true, "confirmAutostash": true}),
    )
    .await
    .unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::InProgress, "c.txt has merge conflicts: resolve conflicts first")
    );
    assert_eq!(r.git(&["diff", "--name-only", "--diff-filter=U"]), "c.txt", "the conflict is left alone");
    assert_eq!(state(&api, id, &r).await["undo"]["entry"], entry, "still on the undo stack");
}

/// `two_sides`, plus "Add m" (m.txt) on top of feature. Returns (repo, "Fix x", "Add m").
fn conflict_then_clean() -> (TestRepo, String, String) {
    let (r, _, fix) = two_sides();
    r.switch("feature");
    r.write("m.txt", "m\n");
    r.git(&["add", "m.txt"]);
    r.git(&["commit", "-q", "-m", "Add m"]);
    let add_m = r.git(&["rev-parse", "HEAD"]);
    r.switch("main");
    (r, fix, add_m)
}

fn sequencer(r: &TestRepo) -> bool {
    r.path().join(".git/sequencer").exists()
}

fn continue_pick(id: u32, r: &TestRepo) -> Value {
    json!({"repo": id, "worktree": wt(r.path()), "action": "continue"})
}

/// Finding 1: a pick aborted in a terminal, then other work committed there, is an abort:
/// the entry goes, so its Undo can't take that work away.
#[tokio::test]
async fn work_committed_after_a_terminal_abort_is_never_taken_for_the_pick() {
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    // A cherry-pick.
    let (r, _, fix) = two_sides();
    let id = open(&api, &r).await;
    call(&api, "cherryPick", req(id, &r, std::slice::from_ref(&fix), false)).await.unwrap();
    r.git(&["cherry-pick", "--abort"]);
    r.commit("my own work");
    let res = call(&api, "settlePaused", json!({"repo": id, "worktree": wt(r.path())})).await.unwrap();
    assert!(res["journal"]["paused"].is_null());
    assert!(res["journal"]["undo"].is_null(), "not the pick's commit: {}", res["journal"]);
    // A revert.
    let v = repo();
    for n in ["1", "2", "3"] {
        v.write("c.txt", &format!("{n}\n"));
        v.git(&["add", "c.txt"]);
        v.git(&["commit", "-q", "-m", &format!("c{n}")]);
    }
    let two = v.git(&["rev-parse", "HEAD~1"]);
    let vid = open(&api, &v).await;
    let res = call(&api, "revert", req(vid, &v, std::slice::from_ref(&two), false)).await.unwrap();
    assert_eq!(res["journal"]["paused"]["kind"], "revert");
    v.git(&["revert", "--abort"]);
    v.commit("my own work");
    let res = call(&api, "settlePaused", json!({"repo": vid, "worktree": wt(v.path())})).await.unwrap();
    assert!(res["journal"]["paused"].is_null() && res["journal"]["undo"].is_null());
}

/// An untracked file on a path a later pick adds is stashed, so git doesn't stop
/// part-way on it.
#[tokio::test]
async fn an_untracked_file_where_a_pick_adds_one_is_stashed_first() {
    let data = tempfile::tempdir().unwrap();
    let (r, oids) = three_on_feature();
    r.write("f2.txt", "mine\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(
        &api,
        "cherryPick",
        json!({"repo": id, "worktree": wt(r.path()), "oids": newest_first(&oids[..2]), "confirm": {"autostash": true}}),
    )
    .await
    .unwrap();
    assert_eq!(res["outcome"], json!({"status": "done", "commits": 2, "committed": true}));
    assert!(!sequencer(&r));
    assert!(
        r.git(&["stash", "list", "--format=%gs"]).contains("autostash before cherry-pick 2 commits onto main"),
        "the file is kept in the stash"
    );
}

/// A pick that fails part-way with nothing in progress (here a post-commit hook
/// puts an untracked file where the second pick adds one) keeps what went in, drops git's
/// sequencer, and says so; the next pick isn't blocked.
#[tokio::test]
async fn a_failure_part_way_drops_the_sequencer_and_keeps_what_went_in() {
    let data = tempfile::tempdir().unwrap();
    let (r, oids) = three_on_feature();
    let before = r.git(&["rev-parse", "main"]);
    let hook = r.path().join(".git/hooks/post-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\n[ -e f2.txt ] || echo hook > f2.txt\n").unwrap();
    crate::platform::fs::set_mode(&hook, 0o755).unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let e = call(&api, "cherryPick", req(id, &r, &newest_first(&oids[..2]), false)).await.unwrap_err();
    assert!(e.message.ends_with("(1 of 2 applied, the rest weren't)"), "{e:?}");
    assert!(!sequencer(&r));
    assert_eq!(r.git(&["log", "-1", "--format=%s"]), "Add f1");
    let s = state(&api, id, &r).await;
    assert_eq!(s["undo"]["label"], "cherry-pick 2 commits onto main", "what went in can be undone");
    std::fs::remove_file(&hook).unwrap();
    std::fs::remove_file(r.path().join("f2.txt")).unwrap();
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["rev-parse", "main"]), before);
    let res = call(&api, "cherryPick", req(id, &r, std::slice::from_ref(&oids[2]), false)).await.unwrap();
    assert_eq!(res["outcome"]["status"], "done", "nothing left blocks the next pick");
}

/// Finding 2, PickControl: a Continue whose next pick fails with nothing in progress drops
/// the sequencer too; the pause then settles with what went in.
#[tokio::test]
async fn a_continue_that_fails_part_way_drops_the_sequencer() {
    let data = tempfile::tempdir().unwrap();
    let (r, fix, add_m) = conflict_then_clean();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(&api, "cherryPick", req(id, &r, &[add_m, fix], false)).await.unwrap();
    assert_eq!(res["outcome"]["status"], "stopped");
    r.write("c.txt", "resolved\n");
    r.git(&["add", "c.txt"]);
    r.write("m.txt", "mine\n");
    let e = call(&api, "pickControl", continue_pick(id, &r)).await.unwrap_err();
    assert!(e.message.ends_with("(the rest of the cherry-pick wasn't applied)"), "{e:?}");
    assert!(!sequencer(&r));
    assert_eq!(r.git(&["log", "-1", "--format=%s"]), "Fix x");
    let res = call(&api, "settlePaused", json!({"repo": id, "worktree": wt(r.path())})).await.unwrap();
    assert!(res["journal"]["paused"].is_null());
    assert_eq!(res["journal"]["undo"]["label"], "cherry-pick 2 commits onto main");
}

/// Finding 4.
#[tokio::test]
async fn an_unborn_branch_is_refused() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let one = r.git(&["rev-parse", "HEAD"]);
    r.git(&["switch", "-q", "--orphan", "fresh"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let e = call(&api, "cherryPick", req(id, &r, &[one], false)).await.unwrap_err();
    assert_eq!((e.kind, e.message.as_str()), (GbErrorKind::InvalidInput, "Make a first commit first"));
}

/// Finding 6: a stop after some commits went in counts them.
#[tokio::test]
async fn a_stop_after_some_commits_counts_them() {
    let data = tempfile::tempdir().unwrap();
    let (r, add_n, fix) = two_sides();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(&api, "cherryPick", req(id, &r, &[fix.clone(), add_n], false)).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "stopped", "files": 1, "at": fix, "applied": 1, "committed": true}));
    assert_eq!(r.git(&["log", "-1", "--format=%s"]), "Add n");
    assert_eq!(res["journal"]["paused"]["target"], "2 commits");
}

/// Finding 6: a Continue that stops on the next commit stays paused; the last one completes
/// it, and Undo takes both picks back.
#[tokio::test]
async fn a_continue_that_stops_again_stays_paused() {
    let data = tempfile::tempdir().unwrap();
    let (r, _, fix) = two_sides();
    let before = r.git(&["rev-parse", "main"]);
    r.switch("feature");
    r.write("c.txt", "feature 2\n");
    r.git(&["commit", "-q", "-am", "Fix y"]);
    let fix_y = r.git(&["rev-parse", "HEAD"]);
    r.switch("main");
    let api = api(data.path());
    let id = open(&api, &r).await;
    call(&api, "cherryPick", req(id, &r, &[fix_y, fix], false)).await.unwrap();
    r.write("c.txt", "resolved\n");
    r.git(&["add", "c.txt"]);
    let res = call(&api, "pickControl", continue_pick(id, &r)).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "stopped", "files": 1}));
    assert_eq!(res["journal"]["paused"]["kind"], "cherryPick");
    r.write("c.txt", "resolved 2\n");
    r.git(&["add", "c.txt"]);
    let res = call(&api, "pickControl", continue_pick(id, &r)).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "done"}));
    assert!(res["journal"]["paused"].is_null());
    assert_eq!(res["journal"]["undo"]["label"], "cherry-pick 2 commits onto main");
    assert_eq!(r.git(&["log", "--format=%s", "-2"]), "Fix y\nFix x");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["rev-parse", "main"]), before);
}

/// Finding 6: Skip drops the stopped commit and applies the rest; that completes the pick.
#[tokio::test]
async fn skip_drops_the_stopped_commit_and_applies_the_rest() {
    let data = tempfile::tempdir().unwrap();
    let (r, fix, add_m) = conflict_then_clean();
    let before = r.git(&["rev-parse", "main"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    call(&api, "cherryPick", req(id, &r, &[add_m, fix], false)).await.unwrap();
    let res = call(&api, "pickControl", json!({"repo": id, "worktree": wt(r.path()), "action": "skip"})).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "done"}));
    assert!(res["journal"]["paused"].is_null());
    assert_eq!(r.git(&["log", "--format=%s", "-2"]), "Add m\nmain");
    assert_eq!(res["journal"]["undo"]["label"], "cherry-pick 2 commits onto main");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["rev-parse", "main"]), before);
}

/// Finding A: a Cancel mid-sequence (here while a post-commit hook sleeps) still drops git's
/// sequencer: the quit doesn't run under the fired token.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_sequence_leaves_no_sequencer() {
    use crate::events::AppEvent;
    let data = tempfile::tempdir().unwrap();
    let (r, oids) = three_on_feature();
    let before = r.git(&["rev-parse", "main"]);
    r.hook("post-commit", "#!/bin/sh\nsleep 3\n");
    let api = std::sync::Arc::new(api(data.path()));
    let id = open(&api, &r).await;
    let mut rx = api.subscribe();
    let (a2, params) = (api.clone(), req(id, &r, &newest_first(&oids[..2]), false));
    let run = tokio::spawn(async move { call(&a2, "cherryPick", params).await });
    let op = loop {
        if let Ok(AppEvent::OpStarted { op, .. }) = rx.recv().await {
            break op;
        }
    };
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    call(&api, "cancelOp", json!({"op": op})).await.unwrap();
    let e = run.await.unwrap().unwrap_err();
    assert_eq!(e.kind, GbErrorKind::Cancelled, "{e:?}");
    assert!(!sequencer(&r), "no sequencer left behind");
    assert!(crate::in_progress::read(r.path()).unwrap().is_none(), "aborted, not paused");
    let s = state(&api, id, &r).await;
    assert!(s["paused"].is_null());
    // Killed in post-commit, git keeps the commit it made ("won't rewind"): the entry's Undo
    // takes it back. Killed before, the abort put the branch back and nothing is recorded.
    if r.git(&["rev-parse", "main"]) != before {
        assert!(e.message.ends_with("(1 of 2 applied, the rest weren't)"), "{e:?}");
        assert_eq!(s["undo"]["label"], "cherry-pick 2 commits onto main");
        journal_step(&api, id, r.path(), "undo").await.unwrap();
        assert_eq!(r.git(&["rev-parse", "main"]), before);
    } else {
        assert!(s["undo"].is_null());
    }
    assert!(
        call(&api, "cherryPick", req(id, &r, std::slice::from_ref(&oids[2]), false)).await.is_ok(),
        "nothing blocks the next pick"
    );
}

/// A Cancel at any moment of a long cherry-pick leaves no `.lock`, nothing in progress and no
/// stray file: the branch is back, or keeps the picks git had made, and says so (`git::locks`).
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_at_any_moment_of_a_cherry_pick_leaves_no_lock_and_nothing_half_done() {
    use crate::events::AppEvent;
    let mut wrong = Vec::new();
    for delay in [0, 60, 200, 400, 700] {
        let data = tempfile::tempdir().unwrap();
        let r = TestRepo::new();
        crate::testing::fixtures::rebase60(&r);
        let oids: Vec<String> = r.git(&["rev-list", "main..topic"]).lines().map(String::from).collect();
        r.switch("main");
        r.write("dirty.txt", "dirty\n");
        let before = r.git(&["rev-parse", "main"]);
        let api = std::sync::Arc::new(api(data.path()));
        let id = open(&api, &r).await;
        let mut rx = api.subscribe();
        let (a2, params) = (api.clone(), req(id, &r, &oids, false));
        let run = tokio::spawn(async move { call(&a2, "cherryPick", params).await });
        let op = loop {
            if let Ok(AppEvent::OpStarted { op, .. }) = rx.recv().await {
                break op;
            }
        };
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        let _ = call(&api, "cancelOp", json!({"op": op})).await;
        let res = run.await.unwrap();
        let locks = crate::write::test_support::locks_in(&r.path().join(".git"));
        let state = crate::in_progress::read(r.path()).ok().flatten();
        let moved = r.git(&["rev-parse", "main"]) != before;
        let ended = match &res {
            Ok(_) => moved,
            Err(e) => e.kind == GbErrorKind::Cancelled && (!moved || e.message.contains(" applied, the rest weren't)")),
        };
        let status = r.git(&["status", "--porcelain"]);
        if !ended || status != "?? dirty.txt" || !locks.is_empty() || state.is_some() || sequencer(&r) {
            let res = res.map(|_| "done").map_err(|e| (e.kind, e.message));
            wrong.push(format!(
                "{delay} ms: {res:?}, in progress {state:?}, locks {locks:?}, moved {moved}, {status:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Finding B: a revert's message may name the commit abbreviated (`revert.reference`).
#[test]
fn a_revert_naming_its_commit_abbreviated_counts() {
    let r = repo();
    r.write("x.txt", "x\n");
    r.git(&["add", "x.txt"]);
    r.git(&["commit", "-q", "-m", "Add x"]);
    let x = r.git(&["rev-parse", "HEAD"]);
    let base = x.clone();
    r.git(&["rm", "-q", "x.txt"]);
    r.git(&[
        "commit",
        "-q",
        "-m",
        &format!("Revert \"Add x\"\n\nThis reverts commit {} (Add x, 2026-10-03).", &x[..9]),
    ]);
    let tip = r.git(&["rev-parse", "HEAD"]);
    let repo = gix::open(r.path()).unwrap();
    let id = |h: &str| gix::ObjectId::from_hex(h.as_bytes()).unwrap();
    assert!(crate::write::settle::reverts_only(&repo, id(&tip), id(&base), std::slice::from_ref(&x)).unwrap());
    let other = r.git(&["rev-parse", "HEAD~2"]);
    assert!(
        !crate::write::settle::reverts_only(&repo, id(&tip), id(&base), &[other]).unwrap(),
        "another commit's revert doesn't count"
    );
    r.git(&["commit", "-q", "--allow-empty", "-m", &format!("This reverts commit {}", &x[..6])]);
    let short = r.git(&["rev-parse", "HEAD"]);
    assert!(
        !crate::write::settle::reverts_only(&repo, id(&short), id(&tip), std::slice::from_ref(&x)).unwrap(),
        "6 digits are too few"
    );
}

/// Finding C: an untracked file where a pick puts a directory is stashed too.
#[tokio::test]
async fn an_untracked_file_where_a_pick_puts_a_directory_is_stashed() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.switch_new("feature");
    r.write("d/x.txt", "x\n");
    r.git(&["add", "d/x.txt"]);
    r.git(&["commit", "-q", "-m", "Add d/x"]);
    let add = r.git(&["rev-parse", "HEAD"]);
    r.switch("main");
    r.write("d", "mine\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(
        &api,
        "cherryPick",
        json!({"repo": id, "worktree": wt(r.path()), "oids": [add], "confirm": {"autostash": true}}),
    )
    .await
    .unwrap();
    assert_eq!(res["outcome"], json!({"status": "done", "commits": 1, "committed": true}));
    assert!(!sequencer(&r));
    assert!(
        r.git(&["stash", "list", "--format=%gs"]).contains("autostash before cherry-pick"),
        "the file is kept in the stash"
    );
}

/// A commit already in HEAD's history, whose revert came after it, picks again: it's back.
#[tokio::test]
async fn a_reverted_commit_in_heads_history_cherry_picks_again() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("x.txt", "x\n");
    r.git(&["add", "x.txt"]);
    r.git(&["commit", "-q", "-m", "Add x"]);
    let add = r.git(&["rev-parse", "HEAD"]);
    r.git(&["revert", "--no-edit", &add]);
    assert!(!r.path().join("x.txt").exists());
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(&api, "cherryPick", req(id, &r, std::slice::from_ref(&add), false)).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "done", "commits": 1, "committed": true}));
    assert_eq!(std::fs::read_to_string(r.path().join("x.txt")).unwrap(), "x\n");
    assert_eq!(r.git(&["log", "-1", "--format=%s"]), "Add x");
}

/// Finding D: a stop on commit 2 of 3; the user then edits a file only commit 3 changes.
/// The Undo discards what the attempted commits did, but that edit is the user's: it asks,
/// and the edit survives.
#[tokio::test]
async fn a_stopped_pick_undo_keeps_edits_to_paths_of_commits_that_never_ran() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("c.txt", "base\n");
    r.write("z.txt", "z\n");
    r.git(&["add", "c.txt", "z.txt"]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.switch_new("feature");
    r.write("n.txt", "n\n");
    r.git(&["add", "n.txt"]);
    r.git(&["commit", "-q", "-m", "Add n"]);
    let one = r.git(&["rev-parse", "HEAD"]);
    r.write("c.txt", "feature\n");
    r.git(&["commit", "-q", "-am", "Fix x"]);
    let two = r.git(&["rev-parse", "HEAD"]);
    r.write("z.txt", "z feature\n");
    r.write("w.txt", "w\n");
    r.git(&["add", "z.txt", "w.txt"]);
    r.git(&["commit", "-q", "-m", "Change z, add w"]);
    let three = r.git(&["rev-parse", "HEAD"]);
    r.switch("main");
    r.write("c.txt", "main\n");
    r.git(&["commit", "-q", "-am", "main"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(&api, "cherryPick", req(id, &r, &[three, two.clone(), one], true)).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "stopped", "files": 1, "at": two, "applied": 1, "committed": false}));
    r.write("z.txt", "mine\n");
    r.write("w.txt", "new\n");
    let entry = state(&api, id, &r).await["undo"]["entry"].clone();
    call(&api, "undo", json!({"repo": id, "worktree": wt(r.path()), "entry": entry, "confirmDiscard": true}))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("c.txt")).unwrap(), "main\n");
    assert!(!r.path().join("n.txt").exists());
    assert_eq!(r.git(&["diff", "--name-only", "--diff-filter=U"]), "");
    assert_eq!(std::fs::read_to_string(r.path().join("z.txt")).unwrap(), "mine\n", "the edit survives, in place");
    assert_eq!(
        std::fs::read_to_string(r.path().join("w.txt")).unwrap(),
        "new\n",
        "a new file where a commit that never ran adds one stays"
    );
    assert_eq!(r.git(&["status", "--porcelain"]), " M z.txt\n?? w.txt");
    assert_eq!(r.git(&["stash", "list"]), "", "nothing needed a stash");
}

/// Finding E: git follows a rename on HEAD's side (x.txt → y.txt); the Undo covers y.txt,
/// and the Redo brings the change back there.
#[tokio::test]
async fn without_committing_covers_a_rename_followed_path() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let body: String = (1..=8).map(|i| format!("line {i}\n")).collect();
    r.write("x.txt", &body);
    r.git(&["add", "x.txt"]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.switch_new("feature");
    r.write("x.txt", &body.replace("line 1\n", "line one\n"));
    r.git(&["commit", "-q", "-am", "Edit x"]);
    let edit = r.git(&["rev-parse", "HEAD"]);
    r.switch("main");
    r.git(&["mv", "x.txt", "y.txt"]);
    r.git(&["commit", "-q", "-m", "Rename x to y"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(&api, "cherryPick", req(id, &r, std::slice::from_ref(&edit), true)).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "done", "commits": 1, "committed": false}));
    assert!(
        std::fs::read_to_string(r.path().join("y.txt")).unwrap().starts_with("line one\n"),
        "git followed the rename"
    );
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["status", "--porcelain"]), "", "y.txt restored too");
    assert_eq!(std::fs::read_to_string(r.path().join("y.txt")).unwrap(), body);
    journal_step(&api, id, r.path(), "redo").await.unwrap();
    assert!(std::fs::read_to_string(r.path().join("y.txt")).unwrap().starts_with("line one\n"));
}

/// A rename-followed change of an applied commit that lands on a path of a
/// commit that never ran (y.txt: HEAD renamed x.txt there, and a later commit adds it) is
/// the run's own: the stopped Undo restores it.
#[tokio::test]
async fn a_stopped_undo_covers_a_rename_followed_change_on_a_later_commits_path() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let body: String = (1..=8).map(|i| format!("line {i}\n")).collect();
    r.write("x.txt", &body);
    r.write("c.txt", "base\n");
    r.git(&["add", "x.txt", "c.txt"]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.switch_new("feature");
    r.write("x.txt", &body.replace("line 1\n", "line one\n"));
    r.git(&["commit", "-q", "-am", "Edit x"]);
    let edit = r.git(&["rev-parse", "HEAD"]);
    r.write("c.txt", "feature\n");
    r.git(&["commit", "-q", "-am", "Fix x"]);
    let fix = r.git(&["rev-parse", "HEAD"]);
    r.write("y.txt", "other\n");
    r.git(&["add", "y.txt"]);
    r.git(&["commit", "-q", "-m", "Add y"]);
    let add_y = r.git(&["rev-parse", "HEAD"]);
    r.switch("main");
    r.git(&["mv", "x.txt", "y.txt"]);
    r.write("c.txt", "main\n");
    r.git(&["add", "c.txt"]);
    r.git(&["commit", "-q", "-m", "Rename x to y"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(&api, "cherryPick", req(id, &r, &[add_y, fix.clone(), edit], true)).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "stopped", "files": 1, "at": fix, "applied": 1, "committed": false}));
    assert!(
        std::fs::read_to_string(r.path().join("y.txt")).unwrap().starts_with("line one\n"),
        "git followed the rename"
    );
    let entry = state(&api, id, &r).await["undo"]["entry"].clone();
    call(&api, "undo", json!({"repo": id, "worktree": wt(r.path()), "entry": entry, "confirmDiscard": true}))
        .await
        .unwrap();
    assert_eq!(r.git(&["status", "--porcelain"]), "", "y.txt restored too");
    assert_eq!(std::fs::read_to_string(r.path().join("y.txt")).unwrap(), body);
}

/// Final fix 1: a revert's message rewritten at Continue (its "This reverts commit" line
/// gone) still completes it: one Undo takes both reverts back.
#[tokio::test]
async fn a_revert_continued_with_a_rewritten_message_keeps_its_undo() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("s.txt", "s\n");
    r.git(&["add", "s.txt"]);
    r.git(&["commit", "-q", "-m", "Add s"]);
    let add_s = r.git(&["rev-parse", "HEAD"]);
    r.write("c.txt", "2\n");
    r.git(&["add", "c.txt"]);
    r.git(&["commit", "-q", "-m", "c2"]);
    let c2 = r.git(&["rev-parse", "HEAD"]);
    r.write("c.txt", "3\n");
    r.git(&["commit", "-q", "-am", "c3"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    // Newest first: c2's revert conflicts with c3, then Add s's goes in cleanly.
    let res = call(&api, "revert", req(id, &r, &[c2, add_s], false)).await.unwrap();
    assert_eq!(res["outcome"]["status"], "stopped");
    r.write("c.txt", "resolved\n");
    r.git(&["add", "c.txt"]);
    let params =
        json!({"repo": id, "worktree": wt(r.path()), "action": "continue", "message": "Put c back\n\nRewritten."});
    let res = call(&api, "pickControl", params).await.unwrap();
    assert_eq!(res["outcome"], json!({"status": "done"}));
    assert_eq!(r.git(&["log", "--format=%s", "-2"]), "Revert \"Add s\"\nPut c back");
    assert!(res["journal"]["paused"].is_null());
    assert_eq!(res["journal"]["undo"]["label"], "revert 2 commits");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

/// Final fix 2: main renamed x.txt to y.txt, and y.txt has your edit; feature adds n.txt,
/// then edits x.txt (git follows the rename onto y.txt, and refuses: your edit is in the
/// way). Returns (repo, "Add n", "Edit x").
fn in_the_way_after_a_rename() -> (TestRepo, String, String) {
    let r = repo();
    let body: String = (1..=8).map(|i| format!("line {i}\n")).collect();
    r.write("x.txt", &body);
    r.git(&["add", "x.txt"]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.switch_new("feature");
    r.write("n.txt", "n\n");
    r.git(&["add", "n.txt"]);
    r.git(&["commit", "-q", "-m", "Add n"]);
    let add_n = r.git(&["rev-parse", "HEAD"]);
    r.write("x.txt", &body.replace("line 1\n", "line one\n"));
    r.git(&["commit", "-q", "-am", "Edit x"]);
    let edit = r.git(&["rev-parse", "HEAD"]);
    r.switch("main");
    r.git(&["mv", "x.txt", "y.txt"]);
    r.git(&["commit", "-q", "-m", "Rename x to y"]);
    r.write("y.txt", &body.replace("line 8\n", "mine\n"));
    (r, add_n, edit)
}

/// Final fix 2 (A): the first commit fails without conflicts, before anything changed: no
/// entry, so no Undo that does nothing.
#[tokio::test]
async fn without_committing_a_first_failure_leaves_no_entry() {
    let data = tempfile::tempdir().unwrap();
    let (r, _, edit) = in_the_way_after_a_rename();
    let api = api(data.path());
    let id = open(&api, &r).await;
    assert!(call(&api, "cherryPick", req(id, &r, std::slice::from_ref(&edit), true)).await.is_err());
    assert_eq!(r.git(&["status", "--porcelain"]), " M y.txt", "your edit stays, and nothing else changed");
    assert!(state(&api, id, &r).await["undo"].is_null());
}

/// Final fix 2 (B): the second commit fails without conflicts after the first went in. The
/// Undo is a stopped one: it asks, discards the first commit's changes (never stashing them
/// as yours), and leaves your edit alone.
#[tokio::test]
async fn without_committing_a_later_failure_undoes_only_what_went_in() {
    let data = tempfile::tempdir().unwrap();
    let (r, add_n, edit) = in_the_way_after_a_rename();
    let mine = std::fs::read_to_string(r.path().join("y.txt")).unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    assert!(call(&api, "cherryPick", req(id, &r, &[edit, add_n], true)).await.is_err());
    assert_eq!(r.git(&["status", "--porcelain"]), "A  n.txt\n M y.txt");
    let e = journal_step(&api, id, r.path(), "undo").await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::Conflict, "the stopped pick's question: {}", e.message);
    let entry = state(&api, id, &r).await["undo"]["entry"].clone();
    call(&api, "undo", json!({"repo": id, "worktree": wt(r.path()), "entry": entry, "confirmDiscard": true}))
        .await
        .unwrap();
    assert_eq!(r.git(&["status", "--porcelain"]), " M y.txt");
    assert_eq!(std::fs::read_to_string(r.path().join("y.txt")).unwrap(), mine);
    assert_eq!(r.git(&["stash", "list"]), "", "nothing was stashed");
}

/// Final fix 5: the stopped pick committed in a terminal mid-sequence leaves the sequencer
/// with the rest to do; a GitVolt write meanwhile leaves it, and `--continue` there goes on.
#[tokio::test]
async fn a_sequence_the_user_goes_on_with_in_a_terminal_keeps_its_sequencer() {
    let data = tempfile::tempdir().unwrap();
    let (r, fix, add_m) = conflict_then_clean();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = call(&api, "cherryPick", req(id, &r, &[add_m, fix], false)).await.unwrap();
    assert_eq!(res["outcome"]["status"], "stopped");
    r.write("c.txt", "resolved\n");
    r.git(&["add", "c.txt"]);
    r.git(&["commit", "-q", "--no-edit"]);
    assert!(crate::in_progress::read(r.path()).unwrap().is_none());
    assert!(sequencer(&r));
    call(&api, "settlePaused", json!({"repo": id, "worktree": wt(r.path())})).await.unwrap();
    assert!(sequencer(&r), "the rest is still to do");
    r.git(&["cherry-pick", "--continue"]);
    assert_eq!(r.git(&["log", "--format=%s", "-2"]), "Add m\nFix x");
    assert!(!sequencer(&r));
}

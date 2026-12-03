use crate::testing::{TestRepo, fixtures};
use crate::write::irebase::run::tests::{control, picks, plan, set, start, stay, subjects, tips};
use crate::write::test_support::{api, call, journal_step, open, wt};
use serde_json::json;

async fn stop_at_b2(api: &crate::api::Api, id: u32, r: &TestRepo) {
    let p = plan(api, id, r).await;
    let mut rows = picks(&p);
    set(&p, &mut rows, "B2", "edit", None);
    assert_eq!(start(api, id, r, &p, rows, stay(&p)).await.unwrap()["outcome"]["status"], "stopped");
}

/// The stop's changes, staged there, all unstaged (what a Split leaves).
fn unstage_all(r: &TestRepo) {
    r.git(&["reset", "-q"]);
}

async fn commit(api: &crate::api::Api, id: u32, r: &TestRepo, summary: &str) -> serde_json::Value {
    call(api, "commit", json!({ "repo": id, "worktree": wt(r.path()), "summary": summary, "expect": {} }))
        .await
        .unwrap()
}

/// B2's changes staged at the stop, unstaged, committed again
/// in two pieces, Continue; feature/b follows the last piece, and one Undo restores the
/// original history.
#[tokio::test]
async fn split_then_commit_pieces_then_continue() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    stop_at_b2(&api, id, &r).await;
    assert_eq!(r.git(&["log", "-1", "--format=%s"]), "S1 Side work", "HEAD on B2's parent (S1, the merge flattened)");
    assert_eq!(r.git(&["status", "--porcelain"]), "A  lexer.txt\nA  lexer_test.txt");
    unstage_all(&r);
    r.git(&["add", "lexer.txt"]);
    let res = commit(&api, id, &r, "Lexer").await;
    assert_ne!(
        res["journal"]["undo"]["label"], "commit \"Lexer\"",
        "a commit at the stop is part of the paused rebase"
    );
    r.git(&["add", "lexer_test.txt"]);
    commit(&api, id, &r, "Lexer tests").await;
    assert_eq!(control(&api, id, &r, "continue").await["outcome"]["status"], "done");
    let s = subjects(&r, "main..feature/c");
    assert_eq!(&s[2..4], ["Lexer tests", "Lexer"], "{s:?}");
    assert!(!s.iter().any(|x| x.starts_with("B2")));
    assert_eq!(r.git(&["log", "-1", "--format=%s", "feature/b"]), "Lexer tests");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(tips(&r), before);
}

async fn abort(api: &crate::api::Api, id: u32, r: &TestRepo) -> Result<serde_json::Value, crate::error::GbError> {
    call(api, "rebaseControl", json!({ "repo": id, "worktree": wt(r.path()), "action": "abort" })).await
}

fn branch_at(r: &TestRepo, name: &str) -> Option<String> {
    r.try_git(&["rev-parse", "--verify", "-q", &format!("refs/heads/{name}")]).ok()
}

/// The stop's changes unstaged, then Abort with nothing new:
/// nothing is kept.
#[tokio::test]
async fn unstaged_then_abort_restores_the_commit() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    stop_at_b2(&api, id, &r).await;
    unstage_all(&r);
    let res = abort(&api, id, &r).await.unwrap();
    assert_eq!(res["outcome"]["status"], "aborted");
    assert!(res["outcome"]["stash"].is_null() && res["outcome"]["branch"].is_null(), "{res}");
    assert_eq!(tips(&r), before);
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

/// C1's change to a tracked file, unstaged at its stop, is in the
/// worktree, exactly the stopped commit's content: no stash, no branch.
#[tokio::test]
async fn a_tracked_change_unstaged_then_abort_keeps_nothing() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = picks(&p);
    set(&p, &mut rows, "C1", "edit", None);
    assert_eq!(start(&api, id, &r, &p, rows, stay(&p)).await.unwrap()["outcome"]["status"], "stopped");
    unstage_all(&r);
    assert!(r.git(&["status", "--porcelain"]).contains("notes.txt"));
    let res = abort(&api, id, &r).await.unwrap();
    assert!(res["outcome"]["stash"].is_null() && res["outcome"]["branch"].is_null(), "{res}");
    assert_eq!(r.git(&["stash", "list"]), "");
    assert_eq!(tips(&r), before);
}

/// An abort git refuses (an edited, untracked piece) resets
/// nothing, so what was kept for it goes again: the stash entry and the work branch.
#[tokio::test]
async fn abort_never_removes_an_edited_piece() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    stop_at_b2(&api, id, &r).await;
    unstage_all(&r);
    r.git(&["add", "lexer.txt"]);
    commit(&api, id, &r, "Lexer").await;
    r.write("lexer.txt", "lexer, edited at the stop\n");
    r.write("lexer_test.txt", "my edit\n");
    let e = abort(&api, id, &r).await.unwrap_err();
    assert!(e.stderr.as_deref().unwrap_or_default().contains("lexer_test.txt"), "{e:?}");
    assert_eq!(std::fs::read_to_string(r.path().join("lexer_test.txt")).unwrap(), "my edit\n");
    assert_eq!(std::fs::read_to_string(r.path().join("lexer.txt")).unwrap(), "lexer, edited at the stop\n");
    assert!(crate::in_progress::read(r.path()).unwrap().is_some(), "still paused");
    assert_eq!(r.git(&["stash", "list"]), "", "the stash entry went again");
    assert_eq!(branch_at(&r, "feature/c-rebase-work"), None, "and the work branch");
    let state = call(&api, "journalState", json!({ "repo": id, "worktree": wt(r.path()) })).await.unwrap();
    assert_eq!(state["banners"], json!([]), "{state}");
}

/// The stop's changes unstaged, one piece committed (B2's content,
/// but a message of its own: new work), edited again, Abort. The piece is on
/// `feature/c-rebase-work`, the edit in a kept stash; the branches are restored. Applying
/// the stash brings the edit back and leaves the work branch alone.
#[tokio::test]
async fn abort_keeps_commits_on_a_branch_and_edits_in_a_stash() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    stop_at_b2(&api, id, &r).await;
    unstage_all(&r);
    r.git(&["add", "lexer.txt"]);
    let piece = commit(&api, id, &r, "Lexer").await["outcome"]["oid"].as_str().unwrap().to_string();
    r.write("lexer.txt", "lexer, edited at the stop\n");
    let res = abort(&api, id, &r).await.unwrap();
    assert_eq!(res["outcome"]["status"], "aborted");
    assert_eq!(res["outcome"]["branch"], "feature/c-rebase-work");
    assert_eq!(branch_at(&r, "feature/c-rebase-work").as_deref(), Some(piece.as_str()));
    let stash = res["outcome"]["stash"].as_str().expect("a stash").to_string();
    assert_eq!(tips(&r), before);
    assert_eq!(
        r.git(&["stash", "list", "--format=%H %gs"]),
        format!("{stash} GitVolt: work from the aborted rebase of feature/c")
    );
    assert_eq!(r.git(&["show", &format!("{stash}:lexer.txt")]), "lexer, edited at the stop");
    let banners = &res["journal"]["banners"];
    assert_eq!(banners[0]["kind"], "abortedWork", "{banners}");
    assert_eq!(banners[0]["stash"], stash.as_str());
    call(&api, "applyKeptStash", json!({ "repo": id, "worktree": wt(r.path()), "entry": banners[0]["entry"] }))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("lexer.txt")).unwrap(), "lexer, edited at the stop\n");
    assert_eq!(branch_at(&r, "feature/c-rebase-work").as_deref(), Some(piece.as_str()), "Apply leaves the branch");
}

/// A commit made at an earlier Edit stop, then a conflict stop, then
/// Abort: the commit is on the work branch. The conflicted file, as git left it, isn't
/// work: no stash, and nothing counted as discarded.
#[tokio::test]
async fn a_conflict_stop_abort_keeps_the_earlier_stops_commit_on_a_branch() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = crate::write::irebase::run::tests::order(&p, &["C2", "B2", "S1", "B1", "A3", "A2", "C1", "A1"]);
    set(&p, &mut rows, "A1", "edit", None);
    assert_eq!(start(&api, id, &r, &p, rows, stay(&p)).await.unwrap()["outcome"]["status"], "stopped");
    r.write("extra.txt", "extra\n");
    r.git(&["add", "extra.txt"]);
    let made = commit(&api, id, &r, "Extra at the stop").await["outcome"]["oid"].as_str().unwrap().to_string();
    assert_eq!(control(&api, id, &r, "continue").await["outcome"]["status"], "stopped", "C1 conflicts");
    let res = abort(&api, id, &r).await.unwrap();
    assert_eq!(res["outcome"]["branch"], "feature/c-rebase-work", "{res}");
    assert!(r.try_git(&["merge-base", "--is-ancestor", &made, "feature/c-rebase-work"]).is_ok());
    assert!(res["outcome"]["stash"].is_null(), "{res}");
    assert!(res["outcome"]["discarded"].is_null(), "{res}");
    assert_eq!(tips(&r), before);
}

/// An amend made in a terminal at the Edit stop keeps author and time, so
/// it reads as a replay; HEAD off the stop's commit keeps it on the work branch all the same.
#[tokio::test]
async fn a_terminal_amend_at_the_stop_is_kept_on_the_work_branch() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    stop_at_b2(&api, id, &r).await;
    r.write("lexer.txt", "lexer, amended\n");
    r.git(&["commit", "-q", "-a", "--amend", "-m", "x"]);
    let amended = r.git(&["rev-parse", "HEAD"]);
    let res = abort(&api, id, &r).await.unwrap();
    assert_eq!(res["outcome"]["branch"], "feature/c-rebase-work", "{res}");
    assert_eq!(branch_at(&r, "feature/c-rebase-work").as_deref(), Some(amended.as_str()));
    assert_eq!(tips(&r), before);
}

/// An abort that fails after git reset the worktree (here `HEAD.lock` is
/// held, so git can't move HEAD back) keeps the stash and the work branch, and the error
/// says where they are.
#[tokio::test]
async fn an_abort_that_fails_part_way_keeps_the_work() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    stop_at_b2(&api, id, &r).await;
    unstage_all(&r);
    r.git(&["add", "lexer.txt"]);
    let piece = commit(&api, id, &r, "Lexer").await["outcome"]["oid"].as_str().unwrap().to_string();
    r.write("lexer.txt", "lexer, edited at the stop\n");
    let lock = r.path().join(".git/HEAD.lock");
    std::fs::write(&lock, "").unwrap();
    let e = abort(&api, id, &r).await.unwrap_err();
    std::fs::remove_file(&lock).unwrap();
    let detail = serde_json::to_value(&e.detail).unwrap();
    assert_eq!(detail["kind"], "abortKeptWork", "{e:?}");
    assert_eq!(detail["branch"], "feature/c-rebase-work");
    assert!(e.message.contains("its commits are on feature/c-rebase-work"), "{}", e.message);
    assert_eq!(branch_at(&r, "feature/c-rebase-work").as_deref(), Some(piece.as_str()));
    let stash = detail["stash"].as_str().expect("the stash stays").to_string();
    assert!(r.git(&["stash", "list", "--format=%H"]).contains(&stash));
    assert_eq!(r.git(&["show", &format!("{stash}:lexer.txt")]), "lexer, edited at the stop");
}

/// A ref below the work branch's name (`…-rebase-work/x`) takes the
/// next suffix rather than refusing the Abort; the kept stash's banner names the branch.
#[tokio::test]
async fn a_taken_work_branch_name_takes_the_next_suffix() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    r.git(&["branch", "feature/c-rebase-work/x", "main"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    stop_at_b2(&api, id, &r).await;
    unstage_all(&r);
    r.git(&["add", "lexer.txt"]);
    commit(&api, id, &r, "Lexer").await;
    r.write("lexer.txt", "lexer, edited at the stop\n");
    let res = abort(&api, id, &r).await.unwrap();
    assert_eq!(res["outcome"]["branch"], "feature/c-rebase-work-2", "{res}");
    assert_eq!(res["journal"]["banners"][0]["target"], "feature/c-rebase-work-2");
}

/// An Edit stop of a rebase started in a terminal takes no commit from
/// GitVolt.
#[tokio::test]
async fn a_terminal_rebases_edit_stop_is_finished_there() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    r.commit("base");
    r.commit("second");
    r.git(&["-c", "sequence.editor=sed -i.orig 1s/^pick/edit/", "rebase", "-q", "-i", "HEAD~1"]);
    r.write("extra.txt", "x\n");
    r.git(&["add", "extra.txt"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let e = call(&api, "commit", json!({ "repo": id, "worktree": wt(r.path()), "summary": "x", "expect": {} }))
        .await
        .unwrap_err();
    assert_eq!(e.message, "Finish this rebase where you started it.");
}

/// The stop's commit, staged there, changed and staged again, then Abort: the
/// change is kept in a stash; nothing was committed, so no branch.
#[tokio::test]
async fn a_staged_change_at_the_stop_is_kept_by_abort() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    stop_at_b2(&api, id, &r).await;
    r.write("lexer.txt", "lexer, changed at the stop\n");
    r.git(&["add", "lexer.txt"]);
    let res = abort(&api, id, &r).await.unwrap();
    assert!(res["outcome"]["branch"].is_null(), "{res}");
    let stash = res["outcome"]["stash"].as_str().expect("a stash").to_string();
    assert_eq!(r.git(&["show", &format!("{stash}:lexer.txt")]), "lexer, changed at the stop");
    assert_eq!(tips(&r), before);
}

/// A conflict stop still refuses a commit: only an Edit stop takes one.
#[tokio::test]
async fn a_commit_is_refused_at_a_conflict_stop() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let rows = crate::write::irebase::run::tests::order(&p, &["C2", "B2", "S1", "B1", "A3", "A2", "C1", "A1"]);
    assert_eq!(start(&api, id, &r, &p, rows, stay(&p)).await.unwrap()["outcome"]["status"], "stopped");
    r.write("notes.txt", "resolved\n");
    r.git(&["add", "notes.txt"]);
    let e = call(&api, "commit", json!({ "repo": id, "worktree": wt(r.path()), "summary": "x", "expect": {} }))
        .await
        .unwrap_err();
    assert!(e.message.contains("rebase"), "{}", e.message);
}

// --- Abort keeps only what's worth keeping ---
async fn fresh() -> (tempfile::TempDir, TestRepo, crate::api::Api, u32) {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    (data, r, api, id)
}

/// C1 conflicts on A2's notes.txt (the order puts it first).
async fn conflict_stop(api: &crate::api::Api, id: u32, r: &TestRepo) {
    let p = plan(api, id, r).await;
    let rows = crate::write::irebase::run::tests::order(&p, &["C2", "B2", "S1", "B1", "A3", "A2", "C1", "A1"]);
    assert_eq!(start(api, id, r, &p, rows, stay(&p)).await.unwrap()["outcome"]["status"], "stopped");
    assert_eq!(r.git(&["status", "--porcelain"]), "UU notes.txt");
}

/// The abort kept nothing: no stash, no branch, no banner, no count; the branches as they were.
fn kept_nothing(r: &TestRepo, res: &serde_json::Value, before: &[String], case: &str) {
    assert_eq!(res["outcome"]["status"], "aborted", "{case}: {res}");
    let o = &res["outcome"];
    assert!(o["stash"].is_null() && o["branch"].is_null() && o["discarded"].is_null(), "{case}: {res}");
    assert_eq!(res["journal"]["banners"], json!([]), "{case}: {res}");
    assert_eq!(r.git(&["stash", "list"]), "", "{case}");
    assert!(!r.git(&["branch", "--list", "*rebase-work*"]).contains("rebase-work"), "{case}");
    assert_eq!(tips(r), before, "{case}");
}

/// The kept stash's content of `path`, in its worktree tree.
fn stashed(r: &TestRepo, res: &serde_json::Value, path: &str) -> String {
    let stash = res["outcome"]["stash"].as_str().unwrap_or_else(|| panic!("a stash: {res}"));
    r.git(&["show", &format!("{stash}:{path}")])
}

/// A fresh Edit stop, nothing done there.
#[tokio::test]
async fn abort_at_an_untouched_edit_stop_keeps_nothing() {
    let (_d, r, api, id) = fresh().await;
    let before = tips(&r);
    stop_at_b2(&api, id, &r).await;
    let res = abort(&api, id, &r).await.unwrap();
    kept_nothing(&r, &res, &before, "fresh stop");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

/// Pieces that commit the stop's own changes again (one, both,
/// one with the rest staged) under messages of their own are the user's: they're on the work
/// branch. What's left of the commit isn't stashed.
#[tokio::test]
async fn pieces_with_their_own_messages_are_kept_on_the_work_branch() {
    for case in ["one piece, the rest unstaged", "both pieces", "one piece, the rest staged"] {
        let (_d, r, api, id) = fresh().await;
        let before = tips(&r);
        stop_at_b2(&api, id, &r).await;
        if case == "one piece, the rest staged" {
            r.git(&["reset", "-q", "--", "lexer_test.txt"]);
            commit(&api, id, &r, "Lexer").await;
            r.git(&["add", "lexer_test.txt"]);
        } else {
            unstage_all(&r);
            r.git(&["add", "lexer.txt"]);
            commit(&api, id, &r, "Lexer").await;
            if case == "both pieces" {
                r.git(&["add", "lexer_test.txt"]);
                commit(&api, id, &r, "Lexer tests").await;
            }
        }
        let head = r.git(&["rev-parse", "HEAD"]);
        let res = abort(&api, id, &r).await.unwrap();
        assert_eq!(res["outcome"]["branch"], "feature/c-rebase-work", "{case}: {res}");
        assert_eq!(branch_at(&r, "feature/c-rebase-work"), Some(head), "{case}");
        assert!(res["outcome"]["stash"].is_null(), "{case}: {res}");
        assert_eq!(r.git(&["stash", "list"]), "", "{case}");
        assert_eq!(tips(&r), before, "{case}");
        assert_eq!(r.git(&["status", "--porcelain"]), "", "{case}");
    }
}

/// The stopped commit's content committed again with its own
/// message (whole, or a piece of it) is an original pick redone: nothing is kept.
#[tokio::test]
async fn the_stopped_commit_recommitted_with_its_message_is_not_kept() {
    for piece in [false, true] {
        let (_d, r, api, id) = fresh().await;
        let before = tips(&r);
        stop_at_b2(&api, id, &r).await;
        if piece {
            r.git(&["reset", "-q", "--", "lexer_test.txt"]);
        }
        commit(&api, id, &r, "B2 Refine lexer").await;
        assert_eq!(r.git(&["log", "-1", "--format=%B"]), "B2 Refine lexer");
        let res = abort(&api, id, &r).await.unwrap();
        kept_nothing(&r, &res, &before, if piece { "a piece" } else { "the whole commit" });
        assert_eq!(r.git(&["status", "--porcelain"]), "");
    }
}

/// A conflict stop with nothing resolved: git's own markers aren't work, so no
/// stash and no "discarded" count (here, and at a conflict a Continue reached).
#[tokio::test]
async fn abort_at_an_unresolved_conflict_keeps_nothing() {
    let (_d, r, api, id) = fresh().await;
    let before = tips(&r);
    conflict_stop(&api, id, &r).await;
    let res = abort(&api, id, &r).await.unwrap();
    kept_nothing(&r, &res, &before, "at the start");
    let (_d, r, api, id) = fresh().await;
    let p = plan(&api, id, &r).await;
    let mut rows = crate::write::irebase::run::tests::order(&p, &["C2", "B2", "S1", "B1", "A3", "A2", "C1", "A1"]);
    set(&p, &mut rows, "A1", "edit", None);
    assert_eq!(start(&api, id, &r, &p, rows, stay(&p)).await.unwrap()["outcome"]["status"], "stopped");
    assert_eq!(control(&api, id, &r, "continue").await["outcome"]["status"], "stopped", "C1 conflicts");
    let res = abort(&api, id, &r).await.unwrap();
    kept_nothing(&r, &res, &before, "after a Continue");
}

/// A conflict resolved with the stopped commit's own side is in that commit:
/// not kept. One resolved by hand is, staged or not.
#[tokio::test]
async fn only_a_resolution_of_the_users_own_is_kept() {
    let (_d, r, api, id) = fresh().await;
    let before = tips(&r);
    conflict_stop(&api, id, &r).await;
    r.git(&["checkout", "--theirs", "notes.txt"]);
    r.git(&["add", "notes.txt"]);
    let res = abort(&api, id, &r).await.unwrap();
    kept_nothing(&r, &res, &before, "theirs");
    for staged in [true, false] {
        let (_d, r, api, id) = fresh().await;
        conflict_stop(&api, id, &r).await;
        r.write("notes.txt", "resolved by hand\n");
        if staged {
            r.git(&["add", "notes.txt"]);
        }
        let res = abort(&api, id, &r).await.unwrap();
        assert!(res["outcome"]["branch"].is_null() && res["outcome"]["discarded"].is_null(), "{res}");
        assert_eq!(stashed(&r, &res, "notes.txt"), "resolved by hand", "staged: {staged}");
        assert_eq!(res["journal"]["banners"][0]["kind"], "abortedWork");
        assert_eq!(tips(&r), before);
    }
}

/// A resolution left after a Continue git refused (the file still conflicted) isn't
/// taken for git's own content: that stop's note is the one git made.
#[tokio::test]
async fn a_resolution_after_a_refused_continue_is_kept() {
    let (_d, r, api, id) = fresh().await;
    conflict_stop(&api, id, &r).await;
    r.write("notes.txt", "one\n<<<<<<< half done\n");
    let _ = call(&api, "rebaseControl", json!({ "repo": id, "worktree": wt(r.path()), "action": "continue" })).await;
    assert!(crate::in_progress::read(r.path()).unwrap().is_some(), "still paused");
    let res = abort(&api, id, &r).await.unwrap();
    assert_eq!(stashed(&r, &res, "notes.txt"), "one\n<<<<<<< half done");
}

/// An untouched autostash is only restored, at an Edit stop and a conflict stop;
/// content at the stop that's the autostash's own isn't kept twice.
#[tokio::test]
async fn an_untouched_autostash_is_only_restored() {
    for conflict in [false, true] {
        let (_d, r, api, id) = fresh().await;
        let before = tips(&r);
        r.write("lexer.txt", "dirty before the rebase\n");
        if conflict {
            conflict_stop(&api, id, &r).await;
        } else {
            stop_at_b2(&api, id, &r).await;
            r.write("lexer.txt", "dirty before the rebase\n");
        }
        let res = abort(&api, id, &r).await.unwrap();
        kept_nothing(&r, &res, &before, if conflict { "conflict stop" } else { "edit stop" });
        assert_eq!(std::fs::read_to_string(r.path().join("lexer.txt")).unwrap(), "dirty before the rebase\n");
    }
}
/// A conflict resolved by hand at an earlier stop is in a replay; the
/// later stop's resolution (ours) isn't work. HEAD goes on the work branch all the same.
#[tokio::test]
async fn an_earlier_stops_hand_resolution_is_kept_on_the_work_branch() {
    let (_d, r, api, id) = fresh().await;
    let before = tips(&r);
    conflict_stop(&api, id, &r).await;
    r.write("notes.txt", "one, resolved by hand\n");
    r.git(&["add", "notes.txt"]);
    assert_eq!(control(&api, id, &r, "continue").await["outcome"]["status"], "stopped", "A2 conflicts too");
    assert!(r.git(&["status", "--porcelain"]).contains("notes.txt"), "{}", r.git(&["status", "--porcelain"]));
    r.git(&["checkout", "--ours", "notes.txt"]);
    r.git(&["add", "notes.txt"]);
    let res = abort(&api, id, &r).await.unwrap();
    assert_eq!(res["outcome"]["branch"], "feature/c-rebase-work", "{res}");
    assert_eq!(r.git(&["show", "feature/c-rebase-work:notes.txt"]), "one, resolved by hand");
    assert!(res["outcome"]["stash"].is_null(), "ours is HEAD's: {res}");
    assert_eq!(tips(&r), before);
}

/// Replays git merged cleanly with `onto`'s own change to the same file are
/// git's: nothing is kept.
#[tokio::test]
async fn a_clean_merge_with_ontos_changes_is_not_kept() {
    let (_d, r, api, id) = fresh().await;
    r.switch("main");
    r.write("notes.txt", "zero\none\n");
    r.git(&["commit", "-q", "-am", "Main edits notes"]);
    r.switch("feature/c");
    let before = tips(&r);
    stop_at_b2(&api, id, &r).await;
    let res = abort(&api, id, &r).await.unwrap();
    kept_nothing(&r, &res, &before, "a clean merge");
}

/// A changed path that isn't UTF-8 keeps everything.
#[cfg(all(unix, not(target_os = "macos")))] // non-UTF-8 file names: not on Windows, and APFS refuses them (EILSEQ)
#[tokio::test]
async fn a_non_utf8_path_keeps_everything() {
    use std::os::unix::ffi::OsStrExt;
    let (_d, r, api, id) = fresh().await;
    stop_at_b2(&api, id, &r).await;
    std::fs::write(r.path().join(std::ffi::OsStr::from_bytes(b"caf\xe9.txt")), "x\n").unwrap();
    r.git(&["add", "-A"]);
    let res = abort(&api, id, &r).await.unwrap();
    let stash = res["outcome"]["stash"].as_str().unwrap_or_else(|| panic!("a stash: {res}")).to_string();
    let files = r.git(&["ls-tree", "-r", "--name-only", &stash]);
    assert!(files.contains("caf") && files.contains("lexer.txt"), "the whole worktree: {files}");
    assert_eq!(res["outcome"]["branch"], "feature/c-rebase-work", "{res}");
}

/// With `core.fileMode=false`, an executable file whose bit the filesystem
/// lost reads with the index's mode, as `git stash` reads it: nothing new.
#[tokio::test]
async fn file_mode_false_doesnt_flip_a_mode_into_work() {
    let (_d, r, api, id) = fresh().await;
    r.write("script.sh", "#!/bin/sh\n");
    crate::platform::fs::set_mode(r.path().join("script.sh"), 0o755).unwrap();
    r.git(&["add", "script.sh"]);
    r.git(&["commit", "-q", "-m", "C3 Add script"]);
    assert_eq!(r.git(&["status", "--porcelain"]), "", "clean: no autostash");
    let before = tips(&r);
    let p = plan(&api, id, &r).await;
    let mut rows = picks(&p);
    set(&p, &mut rows, "C3", "edit", None);
    assert_eq!(start(&api, id, &r, &p, rows, stay(&p)).await.unwrap()["outcome"]["status"], "stopped");
    assert_eq!(r.git(&["status", "--porcelain"]), "A  script.sh");
    r.git(&["config", "core.fileMode", "false"]);
    crate::platform::fs::set_mode(r.path().join("script.sh"), 0o644).unwrap();
    let res = abort(&api, id, &r).await.unwrap();
    kept_nothing(&r, &res, &before, "fileMode false");
}

/// A file where HEAD has a directory goes into the stash (`--replace`), and
/// the Abort runs.
#[tokio::test]
async fn a_directory_replaced_by_a_file_is_kept() {
    let (_d, r, api, id) = fresh().await;
    r.switch("main");
    r.write("d/x", "in a directory\n");
    r.git(&["add", "d/x"]);
    r.git(&["commit", "-q", "-m", "Main adds d/x"]);
    r.switch("feature/c");
    stop_at_b2(&api, id, &r).await;
    r.git(&["rm", "-q", "-r", "d"]);
    r.write("d", "now a file\n");
    r.git(&["add", "d"]);
    let res = abort(&api, id, &r).await.unwrap();
    assert_eq!(stashed(&r, &res, "d"), "now a file");
}

/// A stop with nothing to note clears an earlier stop's note.
#[tokio::test]
async fn a_stop_with_nothing_to_note_clears_the_last_note() {
    let (_d, r, api, id) = fresh().await;
    let p = plan(&api, id, &r).await;
    let mut rows = crate::write::irebase::run::tests::order(&p, &["C2", "B2", "S1", "B1", "A3", "A2", "C1", "A1"]);
    set(&p, &mut rows, "B1", "edit", None);
    assert_eq!(start(&api, id, &r, &p, rows, stay(&p)).await.unwrap()["outcome"]["status"], "stopped");
    let note = r.path().join(".git").join(crate::in_progress::STOP_CONTENT);
    assert!(note.is_file(), "C1's conflict is noted");
    r.write("notes.txt", "one\ntwo\n");
    r.git(&["add", "notes.txt"]);
    let mut out = control(&api, id, &r, "continue").await;
    while r.git(&["status", "--porcelain"]).contains("UU") {
        r.write("notes.txt", "one\ntwo\n");
        r.git(&["add", "notes.txt"]);
        out = control(&api, id, &r, "continue").await;
    }
    assert_eq!(out["outcome"]["status"], "stopped", "B1's Edit stop");
    assert!(!note.exists(), "B1's stop is git's commit, nothing to note");
}

use super::super::run::tests::{picks, plan, set, start, stay, tips};
use crate::error::GbErrorKind;
use crate::in_progress::InProgress;
use crate::testing::{TestRepo, fixtures};
use crate::write::test_support::{api, call, journal_step, open, wt};
use serde_json::{Value, json};

/// main moved on; `topic` has T1 (two new files, Grace's, an old date) and T2 above it.
fn topic(r: &TestRepo) {
    r.commit("Base");
    r.switch_new("topic");
    r.write("a.txt", "a\n");
    r.write("b.txt", "b\n");
    r.git(&["add", "a.txt", "b.txt"]);
    r.git(&[
        "commit",
        "-q",
        "--author=Grace Hopper <grace@example.com>",
        "--date=1600000000 +0200",
        "-m",
        "T1 Two files\n\nWith a body.",
    ]);
    r.commit("T2 After");
    r.switch("main");
    r.write("main.txt", "main\n");
    r.git(&["add", "main.txt"]);
    r.git(&["commit", "-q", "-m", "Main moves"]);
    r.switch("topic");
}

/// Starts the topic's rebase onto main, T1 an Edit row (with its new message, if any): stopped.
async fn edit_t1(api: &crate::api::Api, id: u32, r: &TestRepo, message: Option<&str>) {
    let p = call(api, "rebasePlan", json!({ "repo": id, "worktree": wt(r.path()), "branch": "topic", "base": "main" }))
        .await
        .unwrap();
    let mut rows = picks(&p);
    set(&p, &mut rows, "T1", "edit", message);
    let res = call(api, "interactiveRebase", json!({ "repo": id, "worktree": wt(r.path()), "branch": "topic", "base": "main", "expect": p["expect"], "rows": rows, "chips": stay(&p) })).await.unwrap();
    assert_eq!(res["outcome"]["status"], "stopped", "{res}");
}

async fn cont(
    api: &crate::api::Api,
    id: u32,
    r: &TestRepo,
    message: Option<&str>,
) -> Result<Value, crate::error::GbError> {
    let mut params = json!({ "repo": id, "worktree": wt(r.path()), "action": "continue" });
    if let Some(m) = message {
        params["message"] = json!(m);
    }
    call(api, "rebaseControl", params).await
}

async fn commit(api: &crate::api::Api, id: u32, r: &TestRepo, summary: &str) -> Value {
    call(api, "commit", json!({ "repo": id, "worktree": wt(r.path()), "summary": summary, "expect": {} }))
        .await
        .unwrap()
}

/// (edit_stop, edit_base, message) of GitVolt's stop.
fn stop(r: &TestRepo) -> (Option<String>, Option<String>, String) {
    match crate::in_progress::read(r.path()).unwrap() {
        Some(InProgress::Rebase { edit_stop, edit_base, message, gitvolt: true, conflicted: 0, .. }) => {
            (edit_stop, edit_base, message)
        }
        other => panic!("{other:?}"),
    }
}

fn staged(r: &TestRepo) -> String {
    r.git(&["diff", "--cached", "--name-only"])
}

/// Who wrote it and when, its message and its change: all of a picked commit but its
/// committer (and its parent).
fn written(r: &TestRepo, rev: &str) -> String {
    r.git(&["show", "--format=%an <%ae> %ad%n%B", "--date=raw", rev])
}

/// The stop is "about to commit": HEAD on the commit's parent, its changes staged,
/// nothing else; the stop's state names both. A plain Continue keeps the commit git made:
/// identical but for its committer.
#[tokio::test]
async fn the_stop_is_a_soft_reset_and_a_plain_continue_keeps_the_commit() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    topic(&r);
    let t1 = written(&r, "topic~1");
    let api = api(data.path());
    let id = open(&api, &r).await;
    edit_t1(&api, id, &r, None).await;
    let head = r.git(&["rev-parse", "HEAD"]);
    assert_eq!(head, r.git(&["rev-parse", "main"]), "HEAD on the commit's parent");
    assert_eq!(staged(&r), "a.txt\nb.txt");
    assert_eq!(r.git(&["diff", "--name-only"]), "", "nothing unstaged");
    let (made, base, message) = stop(&r);
    assert_eq!(base.as_deref(), Some(head.as_str()));
    let made = made.expect("git's amend commit");
    assert_eq!(r.git(&["rev-parse", &format!("{made}^")]), head);
    assert_eq!(message, "T1 Two files\n\nWith a body.\n");
    let res = cont(&api, id, &r, None).await.unwrap();
    assert_eq!(res["outcome"]["status"], "done", "{res}");
    assert_eq!(r.git(&["rev-parse", "topic~1"]), made, "git's own commit");
    assert_eq!(written(&r, "topic~1"), t1);
    assert_eq!(r.git(&["log", "-1", "--format=%cn", "topic~1"]), "Ada Lovelace");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

/// A change staged and a new message: Continue commits them as the original's author
/// (its date too), the committer now; one commit, as the plan had.
#[tokio::test]
async fn continue_commits_the_staged_change_as_the_original_author() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    topic(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    edit_t1(&api, id, &r, None).await;
    r.write("a.txt", "a, changed\n");
    r.git(&["add", "a.txt"]);
    let res = cont(&api, id, &r, Some("T1 Two files, changed\n\nWhy.")).await.unwrap();
    assert_eq!(res["outcome"]["status"], "done", "{res}");
    assert_eq!(r.git(&["log", "-1", "--format=%B", "topic~1"]), "T1 Two files, changed\n\nWhy.");
    assert_eq!(
        r.git(&["log", "-1", "--format=%an <%ae> %ad", "--date=raw", "topic~1"]),
        "Grace Hopper <grace@example.com> 1600000000 +0200"
    );
    assert_eq!(r.git(&["log", "-1", "--format=%cn", "topic~1"]), "Ada Lovelace");
    assert_eq!(r.git(&["show", "topic~1:a.txt"]), "a, changed");
    assert_eq!(r.git(&["rev-list", "--count", "main..topic"]), "2");
}

/// An Edit row's new message is the box's at the stop (git's commit isn't amended
/// there); Continue without one commits with it.
#[tokio::test]
async fn the_rows_new_message_is_the_boxs_and_continue_commits_with_it() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    topic(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    edit_t1(&api, id, &r, Some("T1 Reworded\n\nAt the stop.")).await;
    let (made, _, message) = stop(&r);
    assert_eq!(message, "T1 Reworded\n\nAt the stop.\n");
    assert_eq!(r.git(&["log", "-1", "--format=%s", &made.unwrap()]), "T1 Two files", "git's commit untouched");
    assert_eq!(cont(&api, id, &r, None).await.unwrap()["outcome"]["status"], "done");
    assert_eq!(r.git(&["log", "-1", "--format=%B", "topic~1"]), "T1 Reworded\n\nAt the stop.");
    assert_eq!(r.git(&["log", "-1", "--format=%an %ad", "--date=raw", "topic~1"]), "Grace Hopper 1600000000 +0200");
}

/// Split in pieces: one file unstaged, Commit (the rebase stays stopped), the
/// rest staged again, and Continue with its message. One Undo restores the branch.
#[tokio::test]
async fn split_in_pieces_then_continue_and_one_undo() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    topic(&r);
    let before = r.git(&["rev-parse", "topic"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    edit_t1(&api, id, &r, None).await;
    r.git(&["reset", "-q", "b.txt"]);
    let res = commit(&api, id, &r, "Piece A").await;
    assert_ne!(res["journal"]["undo"]["label"], "commit \"Piece A\"", "part of the paused rebase: {res}");
    assert!(crate::in_progress::read(r.path()).unwrap().is_some(), "still stopped");
    r.git(&["add", "b.txt"]);
    assert_eq!(cont(&api, id, &r, Some("T1 Piece B")).await.unwrap()["outcome"]["status"], "done");
    assert_eq!(r.git(&["log", "--format=%s", "main..topic"]), "T2 After\nT1 Piece B\nPiece A");
    assert_eq!(
        r.git(&["log", "-1", "--format=%an", "topic~1"]),
        "Grace Hopper",
        "Continue's commit: the original's author"
    );
    assert_eq!(r.git(&["log", "-1", "--format=%an", "topic~2"]), "Ada Lovelace", "the piece: the user's own");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["rev-parse", "topic"]), before, "one Undo");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

/// Every change committed in pieces: Continue just goes on.
#[tokio::test]
async fn all_committed_in_pieces_continue_just_goes_on() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    topic(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    edit_t1(&api, id, &r, None).await;
    r.git(&["reset", "-q", "b.txt"]);
    commit(&api, id, &r, "Piece A").await;
    r.git(&["add", "b.txt"]);
    commit(&api, id, &r, "Piece B").await;
    assert_eq!(cont(&api, id, &r, None).await.unwrap()["outcome"]["status"], "done");
    assert_eq!(r.git(&["log", "--format=%s", "main..topic"]), "T2 After\nPiece B\nPiece A");
}

/// Changes left unstaged refuse Continue (git would too), and nothing changes. Skip,
/// which would reset the stop's changes away, isn't offered there.
#[tokio::test]
async fn unstaged_changes_refuse_continue_and_skip_is_refused() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    topic(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    edit_t1(&api, id, &r, None).await;
    let head = r.git(&["rev-parse", "HEAD"]);
    r.write("a.txt", "a, unstaged\n");
    let e = cont(&api, id, &r, None).await.unwrap_err();
    assert_eq!((e.kind, e.message.as_str()), (GbErrorKind::InvalidInput, super::COMMIT_OR_DISCARD));
    let e = call(&api, "rebaseControl", json!({ "repo": id, "worktree": wt(r.path()), "action": "skip" }))
        .await
        .unwrap_err();
    assert_eq!(e.kind, GbErrorKind::InvalidInput);
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "a, unstaged\n");
    assert_eq!(staged(&r), "a.txt\nb.txt");
    assert_eq!((r.git(&["rev-parse", "HEAD"]), stop(&r).1), (head.clone(), Some(head)), "the same stop");
}

/// A reload (a fresh Api on the same data) at the stop reads the same stop, the row's
/// message in the box; Continue there finishes.
#[tokio::test]
async fn a_reload_at_the_stop_reads_the_same_stop() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    topic(&r);
    {
        let api = api(data.path());
        let id = open(&api, &r).await;
        edit_t1(&api, id, &r, Some("T1 Reworded")).await;
    }
    let api = api(data.path());
    let id = open(&api, &r).await;
    let (_, base, message) = stop(&r);
    assert_eq!((base, message.as_str()), (Some(r.git(&["rev-parse", "HEAD"])), "T1 Reworded\n"));
    assert_eq!(cont(&api, id, &r, None).await.unwrap()["outcome"]["status"], "done");
    assert_eq!(r.git(&["log", "-1", "--format=%s", "topic~1"]), "T1 Reworded");
}

/// A rebase started in a terminal keeps git's own Edit stop: HEAD on the commit, no
/// note; GitVolt's Continue goes on with it as it is.
#[tokio::test]
async fn a_terminal_rebases_edit_stop_is_gits_own() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    topic(&r);
    r.git(&["-c", "sequence.editor=sed -i.orig 1s/^pick/edit/", "rebase", "-q", "-i", "main"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let head = r.git(&["rev-parse", "HEAD"]);
    match crate::in_progress::read(r.path()).unwrap() {
        Some(InProgress::Rebase { edit_stop, edit_base, gitvolt, .. }) => {
            assert_eq!((edit_stop, edit_base, gitvolt), (Some(head.clone()), None, false))
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(staged(&r), "");
    assert_eq!(cont(&api, id, &r, None).await.unwrap()["outcome"]["status"], "done");
    assert_eq!(r.git(&["rev-parse", "topic~1"]), head);
}

/// An empty commit set to Edit: nothing to stage, and Continue keeps it (with a typed
/// message, an empty commit of that message, the author kept).
#[tokio::test]
async fn an_empty_commit_set_to_edit_is_kept() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    r.commit("Base");
    r.switch_new("topic");
    r.git(&["commit", "-q", "--allow-empty", "--author=Grace Hopper <grace@example.com>", "-m", "T1 Empty"]);
    r.commit("T2 After");
    r.switch("main");
    r.commit("Main moves");
    r.switch("topic");
    let api = api(data.path());
    let id = open(&api, &r).await;
    for typed in [None, Some("T1 Empty, typed")] {
        edit_t1(&api, id, &r, None).await;
        assert_eq!(staged(&r), "");
        assert_eq!(cont(&api, id, &r, typed).await.unwrap()["outcome"]["status"], "done");
        assert_eq!(
            r.git(&["log", "-1", "--format=%s %an", "topic~1"]),
            format!("{} Grace Hopper", typed.unwrap_or("T1 Empty"))
        );
    }
}

const REFUSE_BAD: &str = "#!/bin/sh\nif grep -q BAD \"$1\"; then echo 'Rejected: no BAD messages.' >&2; exit 1; fi\n";

/// An amend refused at the stop: the stop amends nothing, so the
/// row's new message is the box's. A commit-msg hook refusing it at Continue changes
/// nothing, and says why; Continue with the old message keeps the commit; one Undo.
#[tokio::test]
async fn a_hook_refusing_continues_commit_changes_nothing() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    r.hook("commit-msg", REFUSE_BAD);
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = picks(&p);
    set(&p, &mut rows, "B2", "edit", Some("B2 BAD"));
    let res = start(&api, id, &r, &p, rows, stay(&p)).await.unwrap();
    assert!(res["outcome"].get("warning").is_none(), "{res}");
    assert_eq!(stop(&r).2, "B2 BAD\n");
    let head = r.git(&["rev-parse", "HEAD"]);
    let e = cont(&api, id, &r, None).await.unwrap_err();
    assert!(
        e.message.starts_with("The commit wasn't made: ") && e.message.contains("Rejected: no BAD messages"),
        "{}",
        e.message
    );
    assert_eq!(
        (r.git(&["rev-parse", "HEAD"]), staged(&r)),
        (head, "lexer.txt\nlexer_test.txt".to_string()),
        "as it was"
    );
    assert_eq!(cont(&api, id, &r, Some("B2 Refine lexer")).await.unwrap()["outcome"]["status"], "done");
    assert_eq!(r.git(&["log", "-1", "--format=%s", "feature/b"]), "B2 Refine lexer");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(tips(&r), before);
}

/// (edit_added, edit_changed) of GitVolt's stop.
fn added_changed(r: &TestRepo) -> (Vec<String>, bool) {
    match crate::in_progress::read(r.path()).unwrap() {
        Some(InProgress::Rebase { edit_added, edit_changed, .. }) => (edit_added, edit_changed),
        other => panic!("{other:?}"),
    }
}

/// 1, 6: the note is written before the reset. One with HEAD still on git's commit (a crash
/// between the two) reads as git's own stop, and Continue goes on with git's commit as it is.
#[tokio::test]
async fn a_note_without_its_reset_is_gits_own_stop() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    topic(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    edit_t1(&api, id, &r, None).await;
    let made = stop(&r).0.unwrap();
    r.git(&["reset", "-q", "--soft", &made]);
    assert!(r.path().join(".git").join(crate::in_progress::EDIT_STAGED).is_file());
    assert_eq!(stop(&r).1, None, "no edit_base while HEAD is git's commit");
    assert_eq!(cont(&api, id, &r, None).await.unwrap()["outcome"]["status"], "done");
    assert_eq!(r.git(&["rev-parse", "topic~1"]), made);
}

/// Amend at the stop before any piece is committed would fold the commit into its parent:
/// refused, in plain words. Once a piece is committed, it amends that piece.
#[tokio::test]
async fn amend_waits_for_a_piece() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    topic(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    edit_t1(&api, id, &r, None).await;
    let amend = |summary: &'static str| {
        call(
            &api,
            "commit",
            json!({ "repo": id, "worktree": wt(r.path()), "summary": summary, "amend": true, "expect": {} }),
        )
    };
    let e = amend("Folded").await.unwrap_err();
    assert_eq!((e.kind, e.message.as_str()), (GbErrorKind::InvalidInput, crate::write::commit::AMEND_AT_EDIT_STOP));
    assert_eq!(r.git(&["log", "-1", "--format=%s"]), "Main moves", "nothing amended");
    r.git(&["reset", "-q", "b.txt"]);
    commit(&api, id, &r, "Piece A").await;
    amend("Piece A, amended").await.unwrap();
    assert_eq!(r.git(&["log", "-2", "--format=%s"]), "Piece A, amended\nMain moves");
}

/// A file of the commit left untracked holds Continue up, by name; an untracked file of
/// the user's own (`.env`) never does.
#[tokio::test]
async fn only_the_commits_own_untracked_files_hold_continue_up() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    topic(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    edit_t1(&api, id, &r, None).await;
    assert_eq!(added_changed(&r), (vec!["a.txt".to_string(), "b.txt".to_string()], false));
    r.write(".env", "SECRET=1\n");
    r.git(&["reset", "-q", "b.txt"]);
    assert!(added_changed(&r).1, "the index isn't the commit any more");
    let e = cont(&api, id, &r, None).await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::InvalidInput, "b.txt from this commit isn't staged. Stage it, or discard it, then Continue.")
    );
    r.git(&["add", "b.txt"]);
    assert_eq!(cont(&api, id, &r, None).await.unwrap()["outcome"]["status"], "done");
    assert_eq!(std::fs::read_to_string(r.path().join(".env")).unwrap(), "SECRET=1\n", "the user's file stays");
    assert_eq!(r.git(&["show", "--name-only", "--format=", "topic~1"]), "a.txt\nb.txt");
}

/// A Continue cancelled after HEAD went back to git's commit, before git moved on (the
/// test hook stands for the cancel): the stop is staged again, and a Continue then finishes.
#[tokio::test]
async fn a_cancel_after_the_restore_stages_the_stop_again() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    topic(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    edit_t1(&api, id, &r, None).await;
    let (made, base, _) = stop(&r);
    super::test_hook::cancel_at(r.path());
    assert_eq!(cont(&api, id, &r, None).await.unwrap_err().kind, GbErrorKind::Cancelled);
    assert_eq!(Some(r.git(&["rev-parse", "HEAD"])), base, "back on the commit's parent");
    assert_eq!(stop(&r), (made.clone(), base, "T1 Two files\n\nWith a body.\n".to_string()));
    assert_eq!(staged(&r), "a.txt\nb.txt");
    assert_eq!(cont(&api, id, &r, None).await.unwrap()["outcome"]["status"], "done");
    assert_eq!(r.git(&["rev-parse", "topic~1"]), made.unwrap());
}

/// A staged edit whose worktree file was put back is in the index alone: the stop's state
/// says it changed, and Abort keeps it, in the stash's index part.
#[tokio::test]
async fn abort_keeps_a_staged_edit_whose_file_was_put_back() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    topic(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    edit_t1(&api, id, &r, None).await;
    r.write("a.txt", "a, staged only\n");
    r.git(&["add", "a.txt"]);
    r.write("a.txt", "a\n");
    assert!(added_changed(&r).1);
    let res =
        call(&api, "rebaseControl", json!({ "repo": id, "worktree": wt(r.path()), "action": "abort" })).await.unwrap();
    let stash = res["outcome"]["stash"].as_str().unwrap_or_else(|| panic!("a stash: {res}")).to_string();
    assert_eq!(r.git(&["show", &format!("{stash}^2:a.txt")]), "a, staged only");
}

use crate::error::GbErrorKind;
use crate::testing::{TestRepo, fixtures};
use crate::write::test_support::{api, call, journal_step, open, wt};
use serde_json::{Value, json};

pub(crate) async fn plan(api: &crate::api::Api, id: u32, r: &TestRepo) -> Value {
    call(api, "rebasePlan", json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/c", "base": "main" }))
        .await
        .unwrap()
}

/// The plan's oid for the row whose summary starts with `prefix` ("A3").
pub(crate) fn oid(p: &Value, prefix: &str) -> String {
    p["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["summary"].as_str().unwrap().starts_with(prefix))
        .unwrap_or_else(|| panic!("{prefix}"))["oid"]
        .as_str()
        .unwrap()
        .to_string()
}

/// The plan's rows, newest first, every one Pick.
pub(crate) fn picks(p: &Value) -> Vec<Value> {
    p["rows"].as_array().unwrap().iter().map(|r| json!({ "oid": r["oid"], "action": "pick" })).collect()
}

/// Rows in this order (summary prefixes, newest first), every one Pick.
pub(crate) fn order(p: &Value, prefixes: &[&str]) -> Vec<Value> {
    prefixes.iter().map(|x| json!({ "oid": oid(p, x), "action": "pick" })).collect()
}

pub(crate) fn set(p: &Value, rows: &mut [Value], prefix: &str, action: &str, message: Option<&str>) {
    let o = oid(p, prefix);
    let r = rows.iter_mut().find(|r| r["oid"] == o.as_str()).unwrap();
    r["action"] = json!(action);
    if let Some(m) = message {
        r["message"] = json!(m);
    }
}

/// Every chip where the plan has it.
pub(crate) fn stay(p: &Value) -> Vec<Value> {
    p["chips"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| json!({ "branch": c["branch"], "at": { "kind": "row", "oid": c["at"] } }))
        .collect()
}

pub(crate) fn chip(chips: &mut Vec<Value>, branch: &str, at: Value) {
    chips.retain(|c| c["branch"] != branch);
    chips.push(json!({ "branch": branch, "at": at }));
}

pub(crate) async fn start(
    api: &crate::api::Api,
    id: u32,
    r: &TestRepo,
    p: &Value,
    rows: Vec<Value>,
    chips: Vec<Value>,
) -> Result<Value, crate::error::GbError> {
    call(api, "interactiveRebase", json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/c", "base": "main", "expect": p["expect"], "rows": rows, "chips": chips })).await
}

pub(crate) fn subjects(r: &TestRepo, range: &str) -> Vec<String> {
    r.git(&["log", "--format=%s", range]).lines().map(str::to_string).collect()
}

pub(crate) fn tips(r: &TestRepo) -> Vec<String> {
    ["feature/a", "feature/b", "feature/c"].iter().map(|b| r.git(&["rev-parse", b])).collect()
}

pub(crate) fn sessions_left(data: &std::path::Path) -> usize {
    std::fs::read_dir(data.join("irebase")).map(|d| d.count()).unwrap_or(0)
}

/// A reorder, a squash and a chip that follows its row into the squash group, in
/// one rebase; merges flattened; one Undo puts all three branches back.
#[tokio::test]
async fn reorder_squash_and_a_moved_chip_in_one_rebase_and_one_undo() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = order(&p, &["C1", "C2", "B2", "S1", "B1", "A3", "A2", "A1"]);
    set(&p, &mut rows, "A3", "squash", None);
    let res = start(&api, id, &r, &p, rows, stay(&p)).await.unwrap();
    assert_eq!(res["outcome"]["status"], "done");
    assert_eq!(
        subjects(&r, "main..feature/c"),
        [
            "C1 Edit notes again",
            "C2 Polish",
            "B2 Refine lexer",
            "S1 Side work",
            "B1 Add lexer",
            "A2 Edit notes",
            "A1 Add parser"
        ]
    );
    assert_eq!(
        r.git(&["log", "-1", "--format=%B", "feature/a"]),
        "A2 Edit notes\n\nA3 Add tests",
        "the merged default; feature/a followed A3 into A2's group"
    );
    assert_eq!(r.git(&["log", "-1", "--format=%s", "feature/b"]), "B2 Refine lexer");
    assert_eq!(r.git(&["rev-list", "--merges", "main..feature/c"]), "", "flattened");
    assert_eq!(res["journal"]["undo"]["label"], "interactive rebase feature/c onto main");
    assert_eq!(sessions_left(data.path()), 0, "the session directory is gone");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(tips(&r), before, "one Undo restores every branch");
    assert_eq!(r.git(&["branch", "--show-current"]), "feature/c");
}

/// A message with shell characters, and a data directory with a space; a new
/// chip and a deleted one, both undone by the same Undo.
#[tokio::test]
async fn reword_with_quotes_and_a_new_and_a_deleted_chip() {
    let data = tempfile::Builder::new().prefix("gitvolt data ").tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let msg = "B1 'quoted' $(touch pwned) `touch pwned2`\n\nBody line";
    let mut rows = picks(&p);
    set(&p, &mut rows, "B1", "reword", Some(msg));
    let mut chips = stay(&p);
    chip(&mut chips, "feature/a", json!({ "kind": "delete" }));
    chip(&mut chips, "feature/new", json!({ "kind": "new", "oid": oid(&p, "B1") }));
    let res = start(&api, id, &r, &p, rows, chips).await.unwrap();
    assert_eq!(res["outcome"]["status"], "done");
    assert_eq!(r.git(&["log", "-1", "--format=%B", "feature/new"]), msg);
    assert!(!r.path().join("pwned").exists() && !r.path().join("pwned2").exists(), "the message never ran");
    assert!(r.try_git(&["rev-parse", "--verify", "refs/heads/feature/a"]).is_err(), "feature/a deleted");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(tips(&r), before);
    assert!(
        r.try_git(&["rev-parse", "--verify", "refs/heads/feature/new"]).is_err(),
        "the new branch goes with the Undo"
    );
}

/// Drop and Fixup; a dirty file is autostashed and restored.
#[tokio::test]
async fn drop_and_fixup_keep_the_targets_message_and_the_users_changes() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    r.write("lexer.txt", "dirty\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = picks(&p);
    set(&p, &mut rows, "C2", "drop", None);
    set(&p, &mut rows, "A3", "fixup", None);
    start(&api, id, &r, &p, rows, stay(&p)).await.unwrap();
    let s = subjects(&r, "main..feature/c");
    assert_eq!(s.first().map(String::as_str), Some("C1 Edit notes again"));
    assert!(!s.iter().any(|x| x.starts_with("C2") || x.starts_with("A3")), "{s:?}");
    assert_eq!(r.git(&["log", "-1", "--format=%B", "feature/a"]), "A2 Edit notes");
    assert_eq!(std::fs::read_to_string(r.path().join("lexer.txt")).unwrap(), "dirty\n");
}

/// The user's rebase settings don't change the plan.
#[tokio::test]
async fn the_users_rebase_config_doesnt_change_the_plan() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    for (k, v) in [
        ("rebase.missingCommitsCheck", "error"),
        ("core.commentChar", ";"),
        ("rebase.autoSquash", "true"),
        ("rebase.updateRefs", "true"),
        ("rebase.abbreviateCommands", "true"),
    ] {
        r.git(&["config", k, v]);
    }
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = picks(&p);
    set(&p, &mut rows, "C2", "drop", None);
    let mut chips = stay(&p);
    chip(&mut chips, "feature/a", json!({ "kind": "row", "oid": oid(&p, "A2") }));
    let res = start(&api, id, &r, &p, rows, chips).await.unwrap();
    assert_eq!(res["outcome"]["status"], "done");
    assert_eq!(r.git(&["log", "-1", "--format=%s", "feature/c"]), "C1 Edit notes again");
    assert_eq!(r.git(&["log", "-1", "--format=%s", "feature/a"]), "A2 Edit notes", "moved down one row, as planned");
    assert_eq!(r.git(&["log", "-1", "--format=%s", "feature/b"]), "B2 Refine lexer");
}

/// A commit added in a terminal since the plan refuses the Start; nothing drops it.
#[tokio::test]
async fn a_moved_branch_refuses_with_ref_moved() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let added = r.commit("Terminal work");
    let e = start(&api, id, &r, &p, picks(&p), stay(&p)).await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::RefMoved);
    assert_eq!(r.git(&["rev-parse", "feature/c"]), added);
}

#[tokio::test]
async fn rows_that_dont_match_the_range_are_refused() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = picks(&p);
    rows.pop(); // A1 left out: git would drop it
    let e = start(&api, id, &r, &p, rows, stay(&p)).await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::InvalidInput);
    assert!(e.message.contains("doesn't match"), "{}", e.message);
    assert_eq!(tips(&r), before);
}

/// Refusals: a chip checked out in another worktree can't move; on its own tip it stays.
#[tokio::test]
async fn a_chip_checked_out_elsewhere_stays_where_it_is() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    r.add_worktree("wt-a", "feature/a");
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut chips = stay(&p);
    chip(&mut chips, "feature/a", json!({ "kind": "row", "oid": oid(&p, "A2") }));
    let e = start(&api, id, &r, &p, picks(&p), chips).await.unwrap_err();
    assert!(e.message.starts_with("feature/a can't move: checked out in"), "{}", e.message);
    let mut rows = picks(&p);
    set(&p, &mut rows, "C2", "drop", None);
    start(&api, id, &r, &p, rows, stay(&p)).await.unwrap();
    assert_eq!(tips(&r)[0], before[0], "feature/a stayed");
    assert_ne!(tips(&r)[2], before[2]);
}

/// The chips are checked before the todo is built: a branch outside the range can't be moved
/// or deleted through it, and a range chip left out of the request refuses the Start.
#[tokio::test]
async fn chips_outside_the_range_or_left_out_are_refused() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let main = r.git(&["rev-parse", "main"]);
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    for at in [json!({ "kind": "row", "oid": oid(&p, "A1") }), json!({ "kind": "delete" })] {
        let mut chips = stay(&p);
        chip(&mut chips, "main", at);
        let e = start(&api, id, &r, &p, picks(&p), chips).await.unwrap_err();
        assert_eq!(e.kind, GbErrorKind::InvalidInput);
        assert_eq!(e.message, "main isn't one of feature/c's branches: reload the plan");
    }
    let chips: Vec<Value> = stay(&p).into_iter().filter(|c| c["branch"] != "feature/a").collect();
    let e = start(&api, id, &r, &p, picks(&p), chips).await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::InvalidInput);
    assert!(e.message.contains("(feature/a is missing)"), "{}", e.message);
    assert_eq!((tips(&r), r.git(&["rev-parse", "main"])), (before, main));
    assert_eq!(sessions_left(data.path()), 0);
}

/// The request's `expect` must vouch for every ref the plan was made against: one left out
/// (here the base's) refuses the Start rather than going unchecked.
#[tokio::test]
async fn an_expect_without_the_base_ref_is_refused() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let mut p = plan(&api, id, &r).await;
    p["expect"].as_object_mut().unwrap().remove("refs/heads/main");
    let e = start(&api, id, &r, &p, picks(&p), stay(&p)).await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::InvalidInput);
    assert_eq!(e.message, "The plan doesn't say where main was: reload it");
    assert_eq!(tips(&r), before);
}

/// An annotated tag as the base. `expect` holds the tag ref's own
/// value (the tag object), which preflight's `read_ref` reads unpeeled, so the ref check
/// passes and the rows replay onto the commit it peels to.
#[tokio::test]
async fn an_annotated_tag_base_passes_the_ref_check() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    r.git(&["tag", "-a", "v1.0", "-m", "Release 1.0", "main"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = call(
        &api,
        "rebasePlan",
        json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/c", "base": "v1.0" }),
    )
    .await
    .unwrap();
    assert_ne!(p["expect"]["refs/tags/v1.0"], r.git(&["rev-parse", "main"]).as_str(), "the tag object, not the commit");
    let mut rows = picks(&p);
    set(&p, &mut rows, "C2", "drop", None);
    let res = call(&api, "interactiveRebase", json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/c", "base": "v1.0", "expect": p["expect"], "rows": rows, "chips": stay(&p) })).await.unwrap();
    assert_eq!(res["outcome"]["status"], "done");
    assert_eq!(
        r.git(&["merge-base", "feature/c", "main"]),
        r.git(&["rev-parse", "main"]),
        "onto the commit v1.0 peels to"
    );
    assert_eq!(r.git(&["log", "-1", "--format=%s", "feature/c"]), "C1 Edit notes again");
    assert_eq!(res["journal"]["undo"]["label"], "interactive rebase feature/c onto v1.0");
}

/// A full base ref (the UI sends `refs/heads/main`) reads short in the label and the
/// pause banner. C1 replayed before A2 conflicts on notes.txt.
#[tokio::test]
async fn a_full_base_ref_reads_short_in_the_pause_banner() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = call(
        &api,
        "rebasePlan",
        json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/c", "base": "refs/heads/main" }),
    )
    .await
    .unwrap();
    let rows = order(&p, &["C2", "B2", "S1", "B1", "A3", "A2", "C1", "A1"]);
    let res = call(&api, "interactiveRebase", json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/c", "base": "refs/heads/main", "expect": p["expect"], "rows": rows, "chips": stay(&p) })).await.unwrap();
    assert_eq!(res["outcome"]["status"], "stopped", "{res}");
    assert_eq!(res["journal"]["paused"]["target"], "main");
    assert_eq!(res["journal"]["paused"]["label"], "interactive rebase feature/c onto main");
}

pub(crate) async fn control(api: &crate::api::Api, id: u32, r: &TestRepo, action: &str) -> Value {
    call(api, "rebaseControl", json!({ "repo": id, "worktree": wt(r.path()), "action": action })).await.unwrap()
}

fn in_progress(r: &TestRepo) -> crate::in_progress::InProgress {
    crate::in_progress::read(r.path()).unwrap().expect("a rebase in progress")
}

/// `branch.<b>` upstream config, as a pushed branch has it.
fn upstream(r: &TestRepo, b: &str) {
    r.git(&["config", &format!("branch.{b}.remote"), "origin"]);
    r.git(&["config", &format!("branch.{b}.merge"), &format!("refs/heads/{b}")]);
}

fn remote_of(r: &TestRepo, b: &str) -> Option<String> {
    r.try_git(&["config", &format!("branch.{b}.remote")]).ok()
}

/// Edit: the stop is "about to commit" (HEAD on the commit's parent, its changes
/// staged) with the row's new message in the box; Continue commits it with that
/// message and finishes, and one Undo undoes it all.
#[tokio::test]
async fn an_edit_row_stops_with_its_new_message_and_continue_finishes() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = picks(&p);
    set(&p, &mut rows, "B2", "edit", Some("B2 Refine the lexer\n\nReworded for the stop"));
    let res = start(&api, id, &r, &p, rows, stay(&p)).await.unwrap();
    assert_eq!(res["outcome"]["status"], "stopped");
    assert_eq!(res["journal"]["paused"]["kind"], "rebase");
    let head = r.git(&["rev-parse", "HEAD"]);
    assert_eq!(r.git(&["log", "-1", "--format=%s"]), "S1 Side work", "HEAD on B2's parent (S1, the merge flattened)");
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "lexer.txt\nlexer_test.txt", "B2's changes staged");
    match in_progress(&r) {
        crate::in_progress::InProgress::Rebase { edit_stop, edit_base, message, conflicted, gitvolt, .. } => {
            assert!(gitvolt, "GitVolt's own interactive rebase");
            let made = edit_stop.expect("git's amend file names the commit it made");
            assert_eq!(r.git(&["log", "-1", "--format=%s", &made]), "B2 Refine lexer", "not amended at the stop");
            assert_eq!(edit_base.as_deref(), Some(head.as_str()));
            assert_eq!(message.trim_end(), "B2 Refine the lexer\n\nReworded for the stop");
            assert_eq!(conflicted, 0);
        }
        other => panic!("{other:?}"),
    }
    let res = control(&api, id, &r, "continue").await;
    assert_eq!(res["outcome"]["status"], "done");
    assert_eq!(r.git(&["log", "-1", "--format=%s", "feature/b"]), "B2 Refine the lexer", "feature/b followed its row");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(tips(&r), before);
    assert_eq!(sessions_left(data.path()), 0);
}

/// Paused at an Edit stop with a chip delete and a new chip pending, GitVolt
/// restarts (a fresh Api on the same data dir). Continue there completes the rebase and runs
/// the delete, and one Undo restores all of it, the deleted chip's upstream config included.
#[tokio::test]
async fn a_paused_irebase_completes_after_a_restart_and_undoes_in_one_step() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    upstream(&r, "feature/a");
    let before = tips(&r);
    {
        // The first process: Start, then it stops at B1.
        let api = api(data.path());
        let id = open(&api, &r).await;
        let p = plan(&api, id, &r).await;
        let mut rows = picks(&p);
        set(&p, &mut rows, "B1", "edit", None);
        let mut chips = stay(&p);
        chip(&mut chips, "feature/a", json!({ "kind": "delete" }));
        chip(&mut chips, "feature/new", json!({ "kind": "new", "oid": oid(&p, "C1") }));
        assert_eq!(start(&api, id, &r, &p, rows, chips).await.unwrap()["outcome"]["status"], "stopped");
    }
    assert!(r.try_git(&["rev-parse", "--verify", "refs/heads/feature/a"]).is_ok(), "nothing is deleted at a pause");
    assert_eq!(remote_of(&r, "feature/a").as_deref(), Some("origin"));
    assert_eq!(sessions_left(data.path()), 1, "the session waits with the pause");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = control(&api, id, &r, "continue").await;
    assert_eq!(res["outcome"]["status"], "done");
    assert!(r.try_git(&["rev-parse", "--verify", "refs/heads/feature/a"]).is_err(), "deleted once it completed");
    assert_eq!(remote_of(&r, "feature/a"), None, "its config went with it");
    assert_eq!(r.git(&["log", "-1", "--format=%s", "feature/new"]), "C1 Edit notes again");
    assert_eq!(sessions_left(data.path()), 0);
    assert_eq!(res["journal"]["undo"]["label"], "interactive rebase feature/c onto main");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(tips(&r), before, "one Undo: the rebase and the delete");
    assert_eq!(remote_of(&r, "feature/a").as_deref(), Some("origin"), "and the deleted chip's upstream");
    assert!(r.try_git(&["rev-parse", "--verify", "refs/heads/feature/new"]).is_err());
}

/// C1 is reworded and moved below A2, where it conflicts. A Skip there must
/// not reword A1, the commit HEAD is left on.
#[tokio::test]
async fn a_skipped_reword_leaves_the_previous_message() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = order(&p, &["C2", "B2", "S1", "B1", "A3", "A2", "C1", "A1"]);
    set(&p, &mut rows, "C1", "reword", Some("C1, reworded"));
    let res = start(&api, id, &r, &p, rows, stay(&p)).await.unwrap();
    assert_eq!(res["outcome"]["status"], "stopped", "C1 conflicts onto A1");
    let res = control(&api, id, &r, "skip").await;
    assert_eq!(res["outcome"]["status"], "done");
    let all = r.git(&["log", "--format=%s", "main..feature/c"]);
    assert!(all.contains("A1 Add parser"), "{all}");
    assert!(!all.contains("C1, reworded"), "{all}");
}

/// Abort restores everything, and deletes nothing.
#[tokio::test]
async fn abort_restores_everything_and_deletes_nothing() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = picks(&p);
    set(&p, &mut rows, "B2", "edit", None);
    let mut chips = stay(&p);
    chip(&mut chips, "feature/a", json!({ "kind": "delete" }));
    start(&api, id, &r, &p, rows, chips).await.unwrap();
    let res = control(&api, id, &r, "abort").await;
    assert_eq!(res["outcome"]["status"], "aborted");
    assert!(res["outcome"]["stash"].is_null(), "no work at the stop, no stash: {res}");
    assert_eq!(tips(&r), before);
    assert!(crate::in_progress::read(r.path()).unwrap().is_none());
    assert_eq!(sessions_left(data.path()), 0, "the session goes with the abort");
}

/// Continue, Skip and Abort run with the Start's pins, under
/// the user's `core.commentChar=;` here. Git strips the todo's `# dropped` lines once the
/// sequence editor returns, so a Continue past a dropped row finishes; and at a conflict stop
/// git's message carries `# Conflicts:` lines, which a Continue under `;` would keep.
#[tokio::test]
async fn continue_runs_with_the_pins_under_the_users_comment_char() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    r.git(&["config", "core.commentChar", ";"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    // An Edit stop before a dropped row.
    let p = plan(&api, id, &r).await;
    let mut rows = picks(&p);
    set(&p, &mut rows, "B2", "edit", None);
    set(&p, &mut rows, "C2", "drop", None);
    assert_eq!(start(&api, id, &r, &p, rows, stay(&p)).await.unwrap()["outcome"]["status"], "stopped");
    let res = control(&api, id, &r, "continue").await;
    assert_eq!(res["outcome"]["status"], "done", "{res}");
    let s = subjects(&r, "main..feature/c");
    assert_eq!(s[0], "C1 Edit notes again");
    assert!(!s.iter().any(|x| x.starts_with("C2")), "{s:?}");
    // A conflict stop: C1 moved below A2.
    let p = plan(&api, id, &r).await;
    let rows = order(&p, &["B2", "S1", "B1", "A3", "A2", "C1", "A1"]);
    assert_eq!(start(&api, id, &r, &p, rows, stay(&p)).await.unwrap()["outcome"]["status"], "stopped");
    r.write("notes.txt", "one\ntwo, revised\nthree\n");
    r.git(&["add", "notes.txt"]);
    let res = control(&api, id, &r, "continue").await;
    assert_ne!(res["outcome"]["status"], "aborted", "{res}");
    let msg = r.git(&["log", "--format=%B", "--grep=^C1", "-1", "HEAD"]);
    assert_eq!(msg.trim_end(), "C1 Edit notes again", "no conflict comments kept");
}

/// A plan whose only change is a chip delete: git has nothing to replay (UpToDate), and the
/// delete still runs, journaled with its config, so Undo restores the branch and its upstream.
#[tokio::test]
async fn a_chip_only_delete_runs_when_git_has_nothing_to_replay() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::stack(&r);
    upstream(&r, "feature/a");
    let a = r.git(&["rev-parse", "feature/a"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = call(
        &api,
        "rebasePlan",
        json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/c", "base": "main~1" }),
    )
    .await
    .unwrap();
    let mut chips = stay(&p);
    chip(&mut chips, "feature/a", json!({ "kind": "delete" }));
    let res = call(&api, "interactiveRebase", json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/c", "base": "main~1", "expect": p["expect"], "rows": picks(&p), "chips": chips })).await.unwrap();
    assert_eq!(res["outcome"]["status"], "upToDate", "{res}");
    assert!(r.try_git(&["rev-parse", "--verify", "refs/heads/feature/a"]).is_err());
    assert_eq!(remote_of(&r, "feature/a"), None);
    assert_eq!(sessions_left(data.path()), 0);
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["rev-parse", "feature/a"]), a);
    assert_eq!(remote_of(&r, "feature/a").as_deref(), Some("origin"), "Undo restores the upstream too");
}

/// The stack fixture's plan from `main~1` (Base): every row already on its base, so git
/// fast-forwards each pick and the branch's tip stays where it was.
async fn base_plan(api: &crate::api::Api, id: u32, r: &TestRepo) -> Value {
    call(api, "rebasePlan", json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/c", "base": "main~1" }))
        .await
        .unwrap()
}

async fn base_start(
    api: &crate::api::Api,
    id: u32,
    r: &TestRepo,
    p: &Value,
    rows: Vec<Value>,
    chips: Vec<Value>,
) -> Value {
    call(api, "interactiveRebase", json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/c", "base": "main~1", "expect": p["expect"], "rows": rows, "chips": chips })).await.unwrap()
}

/// An Edit row and a Continue that changes nothing leave the branch's tip where it was,
/// so settle's verdict is "not completed". The chip delete and the chip the todo created
/// were still made, and the Undo restores both (the deleted branch's upstream too).
#[tokio::test]
async fn chip_moves_survive_a_completion_that_left_the_tip_unchanged() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::stack(&r);
    upstream(&r, "feature/a");
    let (a, c) = (r.git(&["rev-parse", "feature/a"]), r.git(&["rev-parse", "feature/c"]));
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = base_plan(&api, id, &r).await;
    let mut rows = picks(&p);
    set(&p, &mut rows, "Work on feature/c", "edit", None);
    let mut chips = stay(&p);
    chip(&mut chips, "feature/a", json!({ "kind": "delete" }));
    chip(&mut chips, "feature/new", json!({ "kind": "new", "oid": oid(&p, "Work on feature/b") }));
    assert_eq!(base_start(&api, id, &r, &p, rows, chips).await["outcome"]["status"], "stopped");
    let res = control(&api, id, &r, "continue").await;
    assert_eq!(res["outcome"]["status"], "done", "{res}");
    assert_eq!(r.git(&["rev-parse", "feature/c"]), c, "the tip didn't move");
    assert!(r.try_git(&["rev-parse", "--verify", "refs/heads/feature/a"]).is_err());
    assert!(r.try_git(&["rev-parse", "--verify", "refs/heads/feature/new"]).is_ok());
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["rev-parse", "feature/a"]), a, "the deleted chip is back");
    assert_eq!(remote_of(&r, "feature/a").as_deref(), Some("origin"));
    assert!(r.try_git(&["rev-parse", "--verify", "refs/heads/feature/new"]).is_err(), "the created chip is gone");
}

/// A delete-marked chip that moved during the pause can't be deleted: the rebase still
/// succeeds, the outcome's warning names it, and it stays where the user put it.
#[tokio::test]
async fn a_chip_that_moved_during_the_pause_is_kept_with_a_warning() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = picks(&p);
    set(&p, &mut rows, "B2", "edit", None);
    let mut chips = stay(&p);
    chip(&mut chips, "feature/a", json!({ "kind": "delete" }));
    assert_eq!(start(&api, id, &r, &p, rows, chips).await.unwrap()["outcome"]["status"], "stopped");
    let elsewhere = r.git(&["rev-parse", "feature/a~1"]); // the old A2: not in the rebased history
    r.git(&["branch", "-f", "feature/a", &elsewhere]);
    let res = control(&api, id, &r, "continue").await;
    assert_eq!(res["outcome"]["status"], "done", "{res}");
    assert_eq!(res["outcome"]["warning"], "feature/a wasn't deleted: it changed during the rebase");
    assert_eq!(r.git(&["rev-parse", "feature/a"]), elsewhere);
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["rev-parse", "feature/a"]), elsewhere, "the user's move isn't the rebase's to undo");
}

/// A delete-marked chip the user deleted during the pause is skipped, with no warning,
/// and the Undo doesn't bring back what the rebase didn't delete.
#[tokio::test]
async fn a_chip_the_user_deleted_during_the_pause_is_skipped() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = picks(&p);
    set(&p, &mut rows, "B2", "edit", None);
    let mut chips = stay(&p);
    chip(&mut chips, "feature/a", json!({ "kind": "delete" }));
    assert_eq!(start(&api, id, &r, &p, rows, chips).await.unwrap()["outcome"]["status"], "stopped");
    r.git(&["branch", "-D", "feature/a"]);
    let res = control(&api, id, &r, "continue").await;
    assert_eq!(res["outcome"]["status"], "done", "{res}");
    assert!(res["outcome"]["warning"].is_null(), "{res}");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert!(r.try_git(&["rev-parse", "--verify", "refs/heads/feature/a"]).is_err(), "the user's delete stays");
}

// --- ChipAt::Stay (the Rebase stack) ---
/// A stack member already cherry-picked into the base (upstream by patch-id, not by
/// ancestry) sent as Stay: it stays on its old commit, the others move, and the Undo leaves
/// it alone too.
#[tokio::test]
async fn a_stay_chip_is_never_moved() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::stack(&r);
    r.switch("main");
    r.git(&["cherry-pick", "feature/a"]);
    r.switch("feature/c");
    let before: Vec<String> =
        ["feature/a", "feature/b", "feature/c"].iter().map(|b| r.git(&["rev-parse", b])).collect();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    assert_eq!(
        p["rows"].as_array().unwrap().iter().find(|x| x["summary"] == "Work on feature/a").unwrap()["upstream"],
        true
    );
    let mut chips = stay(&p);
    chip(&mut chips, "feature/a", json!({ "kind": "stay" }));
    let res = start(&api, id, &r, &p, picks(&p), chips).await.unwrap();
    assert_eq!(res["outcome"]["status"], "done", "{res}");
    assert_eq!(r.git(&["rev-parse", "feature/a"]), before[0], "feature/a stays");
    assert_ne!(r.git(&["rev-parse", "feature/b"]), before[1]);
    assert_ne!(r.git(&["rev-parse", "feature/c"]), before[2]);
    assert!(r.try_git(&["merge-base", "--is-ancestor", "main", "feature/b"]).is_ok(), "feature/b moved onto main");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    let after: Vec<String> = ["feature/a", "feature/b", "feature/c"].iter().map(|b| r.git(&["rev-parse", b])).collect();
    assert_eq!(after, before);
}

/// A branch in the range that isn't a stack member (a local main ahead of origin/main) sent
/// as Stay stays, while its commit below the rebased branch is reworded.
#[tokio::test]
async fn a_non_member_branch_sent_as_stay_stays() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    r.commit("Base");
    r.add_origin();
    r.push("main");
    r.commit("Local main work");
    r.switch_new("feature/x");
    r.commit("X work");
    let main = r.git(&["rev-parse", "main"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = call(
        &api,
        "rebasePlan",
        json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/x", "base": "origin/main" }),
    )
    .await
    .unwrap();
    assert!(p["chips"].as_array().unwrap().iter().any(|c| c["branch"] == "main"), "{p}");
    let mut rows = picks(&p);
    set(&p, &mut rows, "Local main work", "reword", Some("Local main work, reworded"));
    let mut chips = stay(&p);
    chip(&mut chips, "main", json!({ "kind": "stay" }));
    let res = call(&api, "interactiveRebase", json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/x", "base": "origin/main", "expect": p["expect"], "rows": rows, "chips": chips })).await.unwrap();
    assert_eq!(res["outcome"]["status"], "done", "{res}");
    assert_eq!(r.git(&["rev-parse", "main"]), main, "main stays");
    assert_eq!(r.git(&["log", "-1", "--format=%s", "feature/x~1"]), "Local main work, reworded");
}

/// A non-member checked out in another worktree is a locked chip; sent as Stay,
/// it passes (no "can't move") and stays.
#[tokio::test]
async fn a_locked_non_member_sent_as_stay_stays() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    r.commit("Base");
    r.add_origin();
    r.push("main");
    r.commit("Local main work");
    r.switch_new("feature/x");
    r.commit("X work");
    r.add_worktree("wt-main", "main");
    let main = r.git(&["rev-parse", "main"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = call(
        &api,
        "rebasePlan",
        json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/x", "base": "origin/main" }),
    )
    .await
    .unwrap();
    let locked = p["chips"].as_array().unwrap().iter().find(|c| c["branch"] == "main").cloned().unwrap_or_default();
    assert!(locked["locked"].as_str().is_some_and(|w| w.starts_with("checked out in")), "{p}");
    let mut rows = picks(&p);
    set(&p, &mut rows, "Local main work", "reword", Some("Local main work, reworded"));
    let mut chips = stay(&p);
    chip(&mut chips, "main", json!({ "kind": "stay" }));
    let res = call(&api, "interactiveRebase", json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/x", "base": "origin/main", "expect": p["expect"], "rows": rows, "chips": chips })).await.unwrap();
    assert_eq!(res["outcome"]["status"], "done", "{res}");
    assert_eq!(r.git(&["rev-parse", "main"]), main, "main stays");
}

// --- Rebase stack, composed from RebasePlan and InteractiveRebase ---
/// The plan Rebase stack sends. Its source is `stackPlan` (ui/src/stacks/rebase.ts), and
/// ui/src/stacks/rebase.test.ts is the real guard: these pin that composition over the core.
/// Rows Pick, `upstream` rows Drop; every plan chip sent: a lower member whose tip row, or a
/// row below it, is still replayed at its row, any other chip (a non-member included)
/// `stay`; `expect` as the plan gives it (the base ref's from the unpeeled
/// `Range::base_ref_target`, never from `base`).
async fn stack_rebase(api: &crate::api::Api, id: u32, r: &TestRepo) {
    let lower = ["feature/a", "feature/b"];
    let p =
        call(api, "rebasePlan", json!({"repo": id, "worktree": wt(r.path()), "branch": "feature/c", "base": "main"}))
            .await
            .unwrap();
    let rows = p["rows"].as_array().unwrap();
    let send: Vec<Value> = rows
        .iter()
        .map(|x| json!({"oid": x["oid"], "action": if x["upstream"] == true { "drop" } else { "pick" }}))
        .collect();
    let chips: Vec<Value> = p["chips"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let at = rows.iter().position(|x| x["oid"] == c["at"]).unwrap();
            let member = lower.iter().any(|&m| c["branch"] == m);
            if member && rows[at..].iter().any(|x| x["upstream"] == false) {
                json!({"branch": c["branch"], "at": {"kind": "row", "oid": c["at"]}})
            } else {
                json!({"branch": c["branch"], "at": {"kind": "stay"}})
            }
        })
        .collect();
    call(api, "interactiveRebase", json!({"repo": id, "worktree": wt(r.path()), "branch": "feature/c", "base": "main", "expect": p["expect"], "rows": send, "chips": chips})).await.unwrap();
}

/// Over an update-ref todo, "Rebase stack" is one InteractiveRebase of the
/// top. All three land on main in order; one Undo puts all three back.
#[tokio::test]
async fn rebase_stack_moves_every_member_and_one_undo_restores_them() {
    let r = TestRepo::new();
    fixtures::stack(&r);
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let names = ["feature/a", "feature/b", "feature/c"];
    let tip = |b: &str| r.git(&["rev-parse", b]);
    let before: Vec<String> = names.iter().map(|&b| tip(b)).collect();
    stack_rebase(&api, id, &r).await;
    assert_eq!(tip("feature/a^"), tip("main"), "the bottom sits on main");
    assert_eq!(tip("feature/b^"), tip("feature/a"));
    assert_eq!(tip("feature/c^"), tip("feature/b"));
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    let after: Vec<String> = names.iter().map(|&b| tip(b)).collect();
    assert_eq!(after, before, "one undo restores every member");
}

/// Feature/a's commit was picked into main (a rebase merge upstream). Its
/// row is dropped, as git's own todo would leave it out; feature/a's chip is sent as `stay`.
#[tokio::test]
async fn a_stack_member_already_in_the_base_stays_put() {
    let r = TestRepo::new();
    fixtures::stack(&r);
    r.switch("main");
    r.git(&["cherry-pick", "feature/a"]);
    r.switch("feature/c");
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let tip = |b: &str| r.git(&["rev-parse", b]);
    let a = tip("feature/a");
    stack_rebase(&api, id, &r).await;
    assert_eq!(tip("feature/a"), a, "feature/a stays where it is");
    assert_eq!(tip("feature/b^"), tip("main"));
    assert_eq!(tip("feature/c^"), tip("feature/b"));
}

async fn control_with(api: &crate::api::Api, id: u32, r: &TestRepo, action: &str, message: &str) -> Value {
    call(api, "rebaseControl", json!({ "repo": id, "worktree": wt(r.path()), "action": action, "message": message }))
        .await
        .unwrap()
}

fn rebase_state(r: &TestRepo) -> (bool, Option<String>, u32, String) {
    match in_progress(r) {
        crate::in_progress::InProgress::Rebase { edit_conflict, message_failed, conflicted, message, .. } => {
            (edit_conflict, message_failed, conflicted, message)
        }
        other => panic!("{other:?}"),
    }
}

/// An Edit row with a new message whose pick conflicts (C1 moved onto A1). Git won't stop
/// for the Edit again, so the conflict stop is the Edit's: the new message is the one Continue
/// commits with (and the panel's prefill), and a message typed there since isn't overwritten.
#[tokio::test]
async fn an_edit_row_that_conflicts_keeps_its_new_message() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = order(&p, &["C2", "B2", "S1", "B1", "A3", "A2", "C1", "A1"]);
    set(&p, &mut rows, "C1", "edit", Some("C1, edited at its conflict\n\nWhy."));
    let res = start(&api, id, &r, &p, rows, stay(&p)).await.unwrap();
    assert_eq!(res["outcome"]["status"], "stopped", "{res}");
    let (edit_conflict, failed, conflicted, message) = rebase_state(&r);
    assert!(edit_conflict && conflicted > 0 && failed.is_none());
    assert_eq!(message.trim_end(), "C1, edited at its conflict\n\nWhy.", "the panel prefills the new message");
    // A Continue with the conflict unresolved: the message typed there stays.
    let _ = call(
        &api,
        "rebaseControl",
        json!({ "repo": id, "worktree": wt(r.path()), "action": "continue", "message": "C1, typed at the stop" }),
    )
    .await;
    assert_eq!(rebase_state(&r).3.trim_end(), "C1, typed at the stop", "never overwritten by the row's message");
    r.write("notes.txt", "one\ntwo, revised\nthree\n");
    r.git(&["add", "notes.txt"]);
    let res = control_with(&api, id, &r, "continue", "C1, edited at its conflict\n\nWhy.").await;
    assert_ne!(res["outcome"]["status"], "aborted", "{res}");
    assert_eq!(
        r.git(&["log", "--format=%B", "--grep=^C1", "-1", "HEAD"]).trim_end(),
        "C1, edited at its conflict\n\nWhy."
    );
}

/// The message as the stop has it: resolve and Continue without touching the box.
#[tokio::test]
async fn an_edit_rows_conflict_resolved_and_continued_commits_the_new_message() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = order(&p, &["C2", "B2", "S1", "B1", "A3", "A2", "C1", "A1"]);
    set(&p, &mut rows, "C1", "edit", Some("C1, edited at its conflict"));
    assert_eq!(start(&api, id, &r, &p, rows, stay(&p)).await.unwrap()["outcome"]["status"], "stopped");
    r.write("notes.txt", "one\ntwo, revised\nthree\n");
    r.git(&["add", "notes.txt"]);
    let res = control(&api, id, &r, "continue").await;
    assert_ne!(res["outcome"]["status"], "aborted", "{res}");
    assert_eq!(r.git(&["log", "--format=%B", "--grep=^C1", "-1", "HEAD"]).trim_end(), "C1, edited at its conflict");
}

/// At an Edit stop, a staged fix and an edited message: Continue keeps both.
#[tokio::test]
async fn a_staged_fix_and_an_edited_message_at_an_edit_stop_both_reach_the_commit() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = picks(&p);
    set(&p, &mut rows, "B2", "edit", None);
    assert_eq!(start(&api, id, &r, &p, rows, stay(&p)).await.unwrap()["outcome"]["status"], "stopped");
    r.write("fix.txt", "the fix\n");
    r.git(&["add", "fix.txt"]);
    let res = control_with(&api, id, &r, "continue", "B2 Refine lexer, fixed\n\nWith the fix.").await;
    assert_eq!(res["outcome"]["status"], "done", "{res}");
    assert_eq!(r.git(&["log", "-1", "--format=%B", "feature/b"]), "B2 Refine lexer, fixed\n\nWith the fix.");
    assert_eq!(r.git(&["show", "feature/b:fix.txt"]), "the fix");
    assert_eq!(
        r.git(&["rev-list", "--count", "main..feature/c"]),
        p["rows"].as_array().unwrap().len().to_string(),
        "amended, not a commit of its own"
    );
}

const REFUSE_BAD: &str = "#!/bin/sh\nif grep -q BAD \"$1\"; then echo 'Rejected: no BAD messages.' >&2; exit 1; fi\n";

/// A Reword row's script stopped by a commit-msg hook: the stop's warning and note say the
/// new message wasn't applied, and why; Continue goes on with the old one.
#[tokio::test]
async fn a_reword_refused_by_a_hook_says_why() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    r.hook("commit-msg", REFUSE_BAD);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = picks(&p);
    set(&p, &mut rows, "C2", "reword", Some("C2 BAD"));
    let res = start(&api, id, &r, &p, rows, stay(&p)).await.unwrap();
    assert_eq!(res["outcome"]["status"], "stopped", "{res}");
    assert_eq!(
        res["outcome"]["warning"],
        "The new message wasn't applied: Rejected: no BAD messages. Type it again to retry, or Continue to keep the old one."
    );
    let (_, failed, conflicted, _) = rebase_state(&r);
    assert_eq!((failed.as_deref(), conflicted), (Some("Rejected: no BAD messages."), 0));
    let res = control(&api, id, &r, "continue").await;
    assert_eq!(res["outcome"]["status"], "done", "{res}");
    assert_eq!(r.git(&["log", "-1", "--format=%s", "feature/c"]), "C2 Polish");
}

/// At a Reword row's refused stop the box prefills the refused message,
/// and one the user types there and sends with Continue reaches the commit.
#[tokio::test]
async fn a_message_typed_at_a_refused_reword_stop_reaches_the_commit() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    r.hook("commit-msg", REFUSE_BAD);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = picks(&p);
    set(&p, &mut rows, "B2", "reword", Some("B2 BAD lexer"));
    assert_eq!(start(&api, id, &r, &p, rows, stay(&p)).await.unwrap()["outcome"]["status"], "stopped");
    assert_eq!(rebase_state(&r).3, "B2 BAD lexer\n", "the box prefills the refused message");
    let res = control_with(&api, id, &r, "continue", "B2 Refine the lexer\n\nRetried.").await;
    assert_eq!(res["outcome"]["status"], "done", "{res}");
    assert_eq!(r.git(&["log", "-1", "--format=%B", "feature/b"]), "B2 Refine the lexer\n\nRetried.");
    assert_eq!(
        r.git(&["rev-list", "--count", "main..feature/c"]),
        p["rows"].as_array().unwrap().len().to_string(),
        "amended, not a commit of its own"
    );
}

/// A refused reword's stop with a reason already noted.
async fn refused_stop(api: &crate::api::Api, id: u32, r: &TestRepo) {
    r.hook("commit-msg", REFUSE_BAD);
    let p = plan(api, id, r).await;
    let mut rows = picks(&p);
    set(&p, &mut rows, "B2", "reword", Some("B2 BAD lexer"));
    assert_eq!(start(api, id, r, &p, rows, stay(&p)).await.unwrap()["outcome"]["status"], "stopped");
}

/// At a refused reword's stop (a failed `exec`, no failed pick),
/// a typed message amends the reworded commit, and no later pick is taken for a failed one
/// (no stray Edit stop): the rebase finishes.
#[tokio::test]
async fn a_typed_message_at_a_refused_reword_stop_amends_that_commit_and_finishes() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    refused_stop(&api, id, &r).await;
    let res = control_with(&api, id, &r, "continue", "B2 Typed lexer").await;
    assert_eq!(res["outcome"]["status"], "done", "{res}");
    assert_eq!(r.git(&["log", "-1", "--format=%s", "feature/b"]), "B2 Typed lexer");
    assert_eq!(subjects(&r, "feature/b..feature/c"), ["C2 Polish", "C1 Edit notes again"], "the rest as it was");
}

/// At a refused reword's stop the typed message amends the message alone; staged
/// changes stay staged (git then pauses for them: no refusal is reported for that).
#[tokio::test]
async fn a_retried_reword_message_leaves_staged_changes_staged() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    refused_stop(&api, id, &r).await;
    let head_tree = r.git(&["rev-parse", "HEAD^{tree}"]);
    r.write("fix.txt", "the fix\n");
    r.git(&["add", "fix.txt"]);
    let res = control_with(&api, id, &r, "continue", "B2 Retried").await;
    assert_eq!(res["outcome"]["status"], "stopped", "{res}");
    // Git's own reason for the pause, never the refusal's.
    let why = res["outcome"]["warning"].as_str().unwrap_or_default();
    assert!(
        why.starts_with("The rebase stopped: ") && why.contains("staged changes") && !why.contains("wasn't applied"),
        "not a refusal: {res}"
    );
    assert_eq!(r.git(&["log", "-1", "--format=%s", "HEAD"]), "B2 Retried");
    assert_eq!(r.git(&["rev-parse", "HEAD^{tree}"]), head_tree, "the message alone");
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "fix.txt", "still staged");
    assert_eq!(rebase_state(&r).1, None, "the refusal is gone with the retry");
}

/// A later Continue failing at the refused stop (unstaged changes) isn't reported
/// as the hook's refusal: the noted reason stays, and the warning is git's.
#[tokio::test]
async fn a_later_failure_at_a_refused_stop_isnt_a_refusal() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    refused_stop(&api, id, &r).await;
    r.write("lexer.txt", "unstaged\n");
    let res = control(&api, id, &r, "continue").await;
    assert_eq!(res["outcome"]["status"], "stopped", "{res}");
    // Git's own reason for the pause, never the refusal's.
    let why = res["outcome"]["warning"].as_str().unwrap_or_default();
    assert_eq!(
        why, "The rebase stopped: it can't go on with unstaged changes. Stage or discard them, then Continue",
        "{res}"
    );
    assert_eq!(rebase_state(&r).1.as_deref(), Some("Rejected: no BAD messages."));
}

//! The interactive rebase through the harness's Api, with the system git: the requests the
//! commit menu's "Drop commit" sends.
use gitvolt_core::testing::TestRepo;
use gitvolt_core::testing::state::RepoState;
use gitvolt_core::testing::write::{WriteEnv, identity, open, send, wt};
use serde_json::json;

/// The journal's newest entry undone.
async fn undo(env: &WriteEnv, id: u32, r: &TestRepo) {
    let state =
        send(&env.api, json!({ "method": "journalState", "params": { "repo": id, "worktree": wt(r) } })).await.unwrap();
    let entry = state["undo"]["entry"].as_u64().unwrap_or_else(|| panic!("nothing to undo: {state}"));
    send(&env.api, json!({ "method": "undo", "params": { "repo": id, "worktree": wt(r), "entry": entry } }))
        .await
        .unwrap();
}

/// "Drop commit" on the branch's head: the plan from its parent, its one row dropped. The branch
/// and a chip on that commit end at the parent, the user's changes come back through the
/// autostash, and one Undo restores all of it.
#[tokio::test(flavor = "multi_thread")]
async fn dropping_the_head_commit_ends_the_branch_at_its_parent() {
    let r = TestRepo::new();
    identity(&r);
    r.write("notes.txt", "one\n");
    r.git(&["add", "notes.txt"]);
    r.git(&["commit", "-q", "-m", "Base"]);
    r.switch_new("feature/lexer");
    let parent = r.commit("L1 Add lexer");
    r.write("notes.txt", "one\ntwo\n");
    r.git(&["commit", "-q", "-am", "L2 Edit notes"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    r.git(&["branch", "feature/lexer-copy"]);
    // Uncommitted: a staged new file and an unstaged edit, neither touching the dropped commit.
    r.write("staged.txt", "staged\n");
    r.git(&["add", "staged.txt"]);
    r.write("file_0.txt", "edited\n");
    let before = RepoState::capture(&r);

    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    let p = send(
        &env.api,
        json!({ "method": "rebasePlan", "params": { "repo": id, "worktree": wt(&r), "branch": "feature/lexer", "base": parent } }),
    )
    .await
    .unwrap();
    assert_eq!(p["rows"].as_array().unwrap().len(), 1);
    assert_eq!((&p["chips"][0]["branch"], &p["chips"][0]["at"]), (&json!("feature/lexer-copy"), &json!(head)));
    // As the editor sends it: the chip on the dropped row lands on the base, where it shows.
    let res = send(
        &env.api,
        json!({ "method": "interactiveRebase", "params": {
            "repo": id, "worktree": wt(&r), "branch": "feature/lexer", "base": parent, "expect": p["expect"],
            "rows": [{ "oid": head, "action": "drop" }],
            "chips": [{ "branch": "feature/lexer-copy", "at": { "kind": "row", "oid": parent } }],
        } }),
    )
    .await
    .unwrap();
    assert_eq!(res["outcome"]["status"], "done", "{res}");
    assert_eq!(r.git(&["rev-parse", "feature/lexer", "feature/lexer-copy"]), format!("{parent}\n{parent}"));
    assert_eq!(r.git(&["branch", "--show-current"]), "feature/lexer");
    assert!(!r.path().join(r.git(&["rev-parse", "--git-path", "rebase-merge"])).exists(), "no rebase left in progress");
    assert_eq!(std::fs::read_to_string(r.path().join("notes.txt")).unwrap(), "one\n");
    assert_eq!(std::fs::read_to_string(r.path().join("file_0.txt")).unwrap(), "edited\n");
    let names = |args: &[&str]| r.git(&[&["diff", "--name-only"], args].concat());
    assert_eq!((names(&["--cached"]), names(&[])), ("staged.txt".into(), "file_0.txt".into()), "staged stays staged");
    assert_eq!(r.git(&["stash", "list"]), "", "the autostash was applied and dropped");

    undo(&env, id, &r).await;
    assert_eq!(RepoState::capture(&r), before, "one Undo restores the commit, the chip and the changes");
}

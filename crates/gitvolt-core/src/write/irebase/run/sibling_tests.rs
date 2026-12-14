//! A sibling (another branch at the rebased branch's own tip) isn't a stack: dropping or
//! rewording commits of `feature/c` leaves `feature/c-twin` on the old commits, while the branches
//! stacked below the tip still move along, whatever `rebase.updateRefs` says. With git's real
//! rebase, as the editor's Drop row and "Edit message" send them.
use crate::testing::{TestRepo, fixtures};
use crate::write::test_support::{api, call, journal_step, open, wt};
use serde_json::{Value, json};

const BRANCHES: [&str; 4] = ["feature/a", "feature/b", "feature/c", "feature/c-twin"];

/// The stack fixture (main → feature/a → feature/b → feature/c, feature/c checked out) with
/// `feature/c-twin` at feature/c's tip; `update_refs`: the repo's `rebase.updateRefs`.
fn twins(update_refs: Option<bool>) -> TestRepo {
    let r = TestRepo::new();
    fixtures::stack(&r);
    r.git(&["branch", "feature/c-twin"]);
    if let Some(on) = update_refs {
        r.git(&["config", "rebase.updateRefs", if on { "true" } else { "false" }]);
    }
    r
}

fn tips(r: &TestRepo) -> Vec<String> {
    BRANCHES.iter().map(|b| r.git(&["rev-parse", b])).collect()
}

async fn plan(api: &crate::api::Api, id: u32, r: &TestRepo, base: &str) -> Value {
    call(api, "rebasePlan", json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/c", "base": base }))
        .await
        .unwrap()
}

fn chips_of(p: &Value) -> Vec<&str> {
    p["chips"].as_array().unwrap().iter().map(|c| c["branch"].as_str().unwrap()).collect()
}

/// The Drop row's request: `drop`'s commits dropped, every chip where the plan has it.
async fn drop_commits(
    api: &crate::api::Api,
    id: u32,
    r: &TestRepo,
    base: &str,
    drop: &[&str],
) -> Result<Value, crate::error::GbError> {
    let p = plan(api, id, r, base).await;
    let drop: Vec<String> = drop.iter().map(|rev| r.git(&["rev-parse", rev])).collect();
    let rows: Vec<Value> = p["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            let action = if drop.iter().any(|d| x["oid"] == d.as_str()) { "drop" } else { "pick" };
            json!({ "oid": x["oid"], "action": action })
        })
        .collect();
    let chips: Vec<Value> = p["chips"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| json!({ "branch": c["branch"], "at": { "kind": "row", "oid": c["at"] } }))
        .collect();
    call(api, "interactiveRebase", json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/c", "base": base, "expect": p["expect"], "rows": rows, "chips": chips })).await
}

/// Dropping the tip: feature/c ends at its parent, the sibling keeps the dropped commit, and the
/// branches below don't move. One Undo puts feature/c back.
#[tokio::test]
async fn dropping_the_tip_leaves_a_sibling_on_it() {
    for config in [None, Some(true), Some(false)] {
        let data = tempfile::tempdir().unwrap();
        let r = twins(config);
        let before = tips(&r);
        let api = api(data.path());
        let id = open(&api, &r).await;
        let p = plan(&api, id, &r, "feature/b").await;
        assert!(chips_of(&p).is_empty(), "{config:?}: a sibling isn't a chip: {p}");
        assert!(p["expect"].get("refs/heads/feature/c-twin").is_none());
        let res = drop_commits(&api, id, &r, "feature/b", &["feature/c"]).await.unwrap();
        assert_eq!(res["outcome"]["status"], "done", "{config:?}: {res}");
        assert_eq!(tips(&r), [&before[0], &before[1], &before[1], &before[3]].map(String::clone), "{config:?}");
        journal_step(&api, id, r.path(), "undo").await.unwrap();
        assert_eq!(tips(&r), before, "{config:?}");
    }
}

/// Dropping an older commit: the stacked branches below the tip move along, the sibling stays.
#[tokio::test]
async fn dropping_an_older_commit_moves_the_stack_but_not_a_sibling() {
    for config in [None, Some(true)] {
        let data = tempfile::tempdir().unwrap();
        let r = twins(config);
        let before = tips(&r);
        let base = r.git(&["rev-parse", "feature/a~1"]);
        let api = api(data.path());
        let id = open(&api, &r).await;
        assert_eq!(chips_of(&plan(&api, id, &r, &base).await), ["feature/a", "feature/b"], "{config:?}");
        let res = drop_commits(&api, id, &r, &base, &["feature/a"]).await.unwrap();
        assert_eq!(res["outcome"]["status"], "done", "{config:?}: {res}");
        assert_eq!(r.git(&["rev-parse", "feature/a"]), base, "{config:?}: its commit dropped, it ends at the base");
        assert_eq!(r.git(&["rev-parse", "feature/b~1"]), base, "{config:?}: feature/b moved along");
        assert_eq!(r.git(&["rev-parse", "feature/c~1"]), r.git(&["rev-parse", "feature/b"]), "{config:?}");
        assert_eq!(r.git(&["rev-parse", "feature/c-twin"]), before[3], "{config:?}: the sibling stays");
        journal_step(&api, id, r.path(), "undo").await.unwrap();
        assert_eq!(tips(&r), before, "{config:?}");
    }
}

/// "Edit message" on an older commit: the same rule.
#[tokio::test]
async fn rewording_an_older_commit_leaves_a_sibling_on_the_old_tip() {
    for config in [None, Some(true)] {
        let data = tempfile::tempdir().unwrap();
        let r = twins(config);
        let before = tips(&r);
        let api = api(data.path());
        let id = open(&api, &r).await;
        let oid = r.git(&["rev-parse", "feature/b"]);
        let res = call(&api, "rewordCommit", json!({ "repo": id, "worktree": wt(r.path()), "oid": oid, "message": "Work on feature/b, reworded", "expect": { "head": before[2], "refs": {} } })).await.unwrap();
        assert_eq!(res["outcome"]["status"], "done", "{config:?}: {res}");
        assert_eq!(r.git(&["log", "-1", "--format=%s", "feature/b"]), "Work on feature/b, reworded", "{config:?}");
        assert_eq!(r.git(&["rev-parse", "feature/c~1"]), r.git(&["rev-parse", "feature/b"]), "{config:?}");
        assert_eq!(r.git(&["rev-parse", "feature/a"]), before[0], "{config:?}");
        assert_eq!(r.git(&["rev-parse", "feature/c-twin"]), before[3], "{config:?}: the sibling stays");
    }
}

/// A sibling checked out in another worktree: git couldn't move it anyway, and it doesn't block
/// the drop.
#[tokio::test]
async fn a_sibling_checked_out_elsewhere_stays_and_doesnt_block_the_drop() {
    let data = tempfile::tempdir().unwrap();
    let r = twins(Some(true));
    r.add_worktree("twin", "feature/c-twin");
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = drop_commits(&api, id, &r, "feature/b", &["feature/c"]).await.unwrap();
    assert_eq!(res["outcome"]["status"], "done", "{res}");
    assert_eq!(tips(&r), [&before[0], &before[1], &before[1], &before[3]].map(String::clone));
}

/// Only HEAD's branch is edited: with its sibling checked out instead, the drop is refused and
/// nothing moves.
#[tokio::test]
async fn a_branch_that_isnt_checked_out_isnt_edited() {
    let data = tempfile::tempdir().unwrap();
    let r = twins(None);
    r.switch("feature/c-twin");
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let e = drop_commits(&api, id, &r, "feature/b", &["feature/c"]).await.unwrap_err();
    assert!(e.message.contains("Check out feature/c"), "{}", e.message);
    assert_eq!(tips(&r), before);
}

//! The stacked-branches checkbox of a history edit (`updateRefs`): main ─ A1 (`lower`) ─ B1
//! (`upper`, checked out). Editing `upper` below `lower`'s tip moves `lower` along unless the
//! request says `false`, which leaves it where it is. With git's real rebase, as the editor's
//! Drop row, Squash and "Edit message" send them.
use crate::testing::TestRepo;
use crate::write::test_support::{api, call, journal_step, open, wt};
use serde_json::{Value, json};

/// main ─ A1 (lower) ─ B1 (upper, checked out).
fn stack() -> TestRepo {
    let r = TestRepo::new();
    r.commit("Base");
    r.switch_new("lower");
    r.commit("A1 Lower work");
    r.switch_new("upper");
    r.commit("B1 Upper work");
    r
}

fn tips(r: &TestRepo) -> [String; 2] {
    [r.git(&["rev-parse", "lower"]), r.git(&["rev-parse", "upper"])]
}

fn subjects(r: &TestRepo, range: &str) -> Vec<String> {
    r.git(&["log", "--format=%s", range]).lines().map(str::to_string).collect()
}

/// `actions` (rev → action) on the plan from main, every chip where the plan has it; `update_refs`
/// as the checkbox sends it.
async fn edit(
    api: &crate::api::Api,
    id: u32,
    r: &TestRepo,
    actions: &[(&str, &str)],
    update_refs: Option<bool>,
) -> Value {
    let p = call(api, "rebasePlan", json!({ "repo": id, "worktree": wt(r.path()), "branch": "upper", "base": "main" }))
        .await
        .unwrap();
    assert_eq!(p["updateRefsDefault"], true);
    let chips: Vec<Value> = p["chips"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| json!({ "branch": c["branch"], "at": { "kind": "row", "oid": c["at"] } }))
        .collect();
    assert_eq!(chips.len(), 1, "lower is the one stacked branch: {p}");
    let wanted: Vec<(String, &str)> = actions.iter().map(|(rev, a)| (r.git(&["rev-parse", rev]), *a)).collect();
    let rows: Vec<Value> = p["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            let action = wanted.iter().find(|(o, _)| x["oid"] == o.as_str()).map_or("pick", |(_, a)| a);
            json!({ "oid": x["oid"], "action": action })
        })
        .collect();
    let mut params = json!({ "repo": id, "worktree": wt(r.path()), "branch": "upper", "base": "main", "expect": p["expect"], "rows": rows, "chips": chips });
    if let Some(u) = update_refs {
        params["updateRefs"] = json!(u);
    }
    let res = call(api, "interactiveRebase", params).await.unwrap();
    assert_eq!(res["outcome"]["status"], "done", "{update_refs:?}: {res}");
    res
}

/// Dropping A1 from upper: `false` keeps lower on A1, upper loses it; `true` and absent move
/// lower along (to main, its one commit dropped). Undo restores both.
#[tokio::test]
async fn dropping_a_commit_below_a_stacked_branch_moves_it_only_when_asked() {
    for update_refs in [Some(false), Some(true), None] {
        let data = tempfile::tempdir().unwrap();
        let r = stack();
        let before = tips(&r);
        let api = api(data.path());
        let id = open(&api, &r).await;
        edit(&api, id, &r, &[("lower", "drop")], update_refs).await;
        assert_eq!(subjects(&r, "main..upper"), ["B1 Upper work"], "{update_refs:?}");
        if update_refs == Some(false) {
            assert_eq!(r.git(&["rev-parse", "lower"]), before[0], "lower keeps A1");
        } else {
            assert_eq!(
                r.git(&["rev-parse", "lower"]),
                r.git(&["rev-parse", "main"]),
                "{update_refs:?}: lower moved along"
            );
        }
        journal_step(&api, id, r.path(), "undo").await.unwrap();
        assert_eq!(tips(&r), before, "{update_refs:?}");
    }
}

/// Squashing B1 into A1: the same rule.
#[tokio::test]
async fn squashing_into_a_stacked_branchs_commit_moves_it_only_when_asked() {
    for update_refs in [Some(false), Some(true), None] {
        let data = tempfile::tempdir().unwrap();
        let r = stack();
        let before = tips(&r);
        let api = api(data.path());
        let id = open(&api, &r).await;
        edit(&api, id, &r, &[("upper", "squash")], update_refs).await;
        assert_eq!(subjects(&r, "main..upper"), ["A1 Lower work"], "{update_refs:?}: one commit");
        if update_refs == Some(false) {
            assert_eq!(r.git(&["rev-parse", "lower"]), before[0], "lower keeps A1");
        } else {
            assert_eq!(
                r.git(&["rev-parse", "lower"]),
                r.git(&["rev-parse", "upper"]),
                "{update_refs:?}: lower moved along"
            );
        }
        journal_step(&api, id, r.path(), "undo").await.unwrap();
        assert_eq!(tips(&r), before, "{update_refs:?}");
    }
}

/// "Edit message" on A1: `false` leaves lower on the old A1; `true` and absent move it to the
/// reworded one.
#[tokio::test]
async fn rewording_a_stacked_branchs_commit_moves_it_only_when_asked() {
    for update_refs in [Some(false), Some(true), None] {
        let data = tempfile::tempdir().unwrap();
        let r = stack();
        let before = tips(&r);
        let api = api(data.path());
        let id = open(&api, &r).await;
        let mut params = json!({ "repo": id, "worktree": wt(r.path()), "oid": before[0], "message": "A1 Lower work, reworded", "expect": { "head": before[1], "refs": {} } });
        if let Some(u) = update_refs {
            params["updateRefs"] = json!(u);
        }
        let res = call(&api, "rewordCommit", params).await.unwrap();
        assert_eq!(res["outcome"]["status"], "done", "{update_refs:?}: {res}");
        assert_eq!(subjects(&r, "main..upper"), ["B1 Upper work", "A1 Lower work, reworded"], "{update_refs:?}");
        if update_refs == Some(false) {
            assert_eq!(r.git(&["rev-parse", "lower"]), before[0], "lower keeps the old A1");
        } else {
            assert_eq!(
                r.git(&["rev-parse", "lower"]),
                r.git(&["rev-parse", "upper~1"]),
                "{update_refs:?}: lower moved along"
            );
        }
        journal_step(&api, id, r.path(), "undo").await.unwrap();
        assert_eq!(tips(&r), before, "{update_refs:?}");
    }
}

/// A stacked branch checked out elsewhere refuses a reword that would move it; left where it is,
/// it doesn't.
#[tokio::test]
async fn a_locked_stacked_branch_blocks_a_reword_only_when_it_would_move() {
    let data = tempfile::tempdir().unwrap();
    let r = stack();
    r.add_worktree("lower-wt", "lower");
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let params = |u: Option<bool>| {
        let mut p = json!({ "repo": id, "worktree": wt(r.path()), "oid": before[0], "message": "A1 reworded", "expect": { "head": before[1], "refs": {} } });
        if let Some(u) = u {
            p["updateRefs"] = json!(u);
        }
        p
    };
    let e = call(&api, "rewordCommit", params(None)).await.unwrap_err();
    assert!(e.message.contains("lower can't move with the reword"), "{}", e.message);
    let res = call(&api, "rewordCommit", params(Some(false))).await.unwrap();
    assert_eq!(res["outcome"]["status"], "done", "{res}");
    assert_eq!(r.git(&["rev-parse", "lower"]), before[0]);
}

/// The editor's chips with the checkbox off: a deleted chip is still deleted (the user's own
/// edit), the existing branches it would move stay.
#[tokio::test]
async fn the_checkbox_off_keeps_a_deleted_chip_deleted() {
    let data = tempfile::tempdir().unwrap();
    let r = stack();
    let before = tips(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p =
        call(&api, "rebasePlan", json!({ "repo": id, "worktree": wt(r.path()), "branch": "upper", "base": "main" }))
            .await
            .unwrap();
    let rows: Vec<Value> =
        p["rows"].as_array().unwrap().iter().map(|x| json!({ "oid": x["oid"], "action": "pick" })).collect();
    let chips = json!([{ "branch": "lower", "at": { "kind": "delete" } }]);
    let res = call(&api, "interactiveRebase", json!({ "repo": id, "worktree": wt(r.path()), "branch": "upper", "base": "main", "expect": p["expect"], "rows": rows, "chips": chips, "updateRefs": false })).await.unwrap();
    assert_eq!(res["outcome"]["status"], "upToDate", "every row a pick: {res}");
    assert!(r.try_git(&["rev-parse", "--verify", "refs/heads/lower"]).is_err(), "deleted");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(tips(&r), before);
}

/// The checkbox's default follows `rebase.updateRefs`, as Rebase's does.
#[tokio::test]
async fn the_plan_carries_the_checkbox_default() {
    let data = tempfile::tempdir().unwrap();
    let r = stack();
    r.git(&["config", "rebase.updateRefs", "false"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p =
        call(&api, "rebasePlan", json!({ "repo": id, "worktree": wt(r.path()), "branch": "upper", "base": "main" }))
            .await
            .unwrap();
    assert_eq!(p["updateRefsDefault"], false);
}

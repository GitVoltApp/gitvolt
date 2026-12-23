use super::*;
use crate::testing::{TestRepo, fixtures};
use crate::write::irebase::plan::RebasePlanPayload;
use crate::write::test_support::{api, call, open, wt};
use serde_json::{Value, json};

async fn plan(api: &Api, id: u32, r: &TestRepo) -> RebasePlanPayload {
    let v =
        call(api, "rebasePlan", json!({ "repo": id, "worktree": wt(r.path()), "branch": "feature/c", "base": "main" }))
            .await
            .unwrap();
    serde_json::from_value(v).unwrap()
}

/// The row whose summary starts with `name` ("C1").
fn oid(p: &RebasePlanPayload, name: &str) -> String {
    p.rows.iter().find(|x| x.summary.split(' ').next() == Some(name)).unwrap_or_else(|| panic!("{name}")).oid.clone()
}

/// Picks in this order (newest first, as the request sends them).
fn order(p: &RebasePlanPayload, names: &[&str]) -> Vec<Value> {
    names.iter().map(|n| json!({ "oid": oid(p, n), "action": "pick" })).collect()
}

/// The plan's rows as they are, all picks.
fn picks(p: &RebasePlanPayload) -> Vec<Value> {
    p.rows.iter().map(|x| json!({ "oid": x.oid, "action": "pick" })).collect()
}

fn set(p: &RebasePlanPayload, rows: &mut [Value], name: &str, action: &str) {
    let o = oid(p, name);
    let row = rows.iter_mut().find(|r| r["oid"] == o.as_str()).unwrap_or_else(|| panic!("{name}"));
    row["action"] = json!(action);
}

async fn predict_rows(api: &Api, id: u32, r: &TestRepo, rows: &[Value]) -> Prediction {
    let v = call(api, "predictRebase", json!({ "repo": id, "worktree": wt(r.path()), "base": "main", "rows": rows }))
        .await
        .unwrap();
    serde_json::from_value(v).unwrap()
}

/// The scratch dirs left under `<data>/tmp`.
fn scratch_dirs(data: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(data.join("tmp"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(PREFIX))
        .collect();
    v.sort();
    v
}

fn conflicting(p: &Prediction) -> Vec<(String, Vec<String>)> {
    p.rows.iter().filter(|r| !r.conflicts.is_empty()).map(|r| (r.oid.clone(), r.conflicts.clone())).collect()
}

/// GitVolt's own Start (`interactiveRebase`) with these rows: the run the prediction stands for.
async fn real_rebase(api: &Api, id: u32, r: &TestRepo, rows: Vec<Value>) {
    use crate::write::irebase::run::tests::{plan, start, stay};
    let p = plan(api, id, r).await;
    let res = start(api, id, r, &p, rows, stay(&p)).await.unwrap();
    assert_eq!(res["outcome"]["status"], "stopped", "the rebase stops on a conflict: {res}");
}

/// Prediction against a real run. C1 below A2 conflicts in notes.txt; the real rebase
/// stops at the same commit, on the same file.
#[tokio::test]
async fn prediction_matches_a_real_run() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let rows = order(&p, &["C2", "B2", "S1", "B1", "A3", "A2", "C1", "A1"]);
    let objects = r.git(&["count-objects"]);
    let pred = predict_rows(&api, id, &r, &rows).await;
    assert_eq!(pred.off, None);
    assert_eq!(pred.rows.len(), 8);
    let c1 = oid(&p, "C1");
    assert_eq!(conflicting(&pred), [(c1.clone(), vec!["notes.txt".to_string()])]);
    assert_eq!(r.git(&["count-objects"]), objects, "the repository's object store is untouched");
    assert_eq!(scratch_dirs(data.path()), Vec::<String>::new(), "the scratch dir is removed");
    real_rebase(&api, id, &r, rows).await;
    assert_eq!(r.git(&["diff", "--name-only", "--diff-filter=U"]), "notes.txt");
    let stopped = r.git(&["rev-parse", "REBASE_HEAD"]);
    assert_eq!(stopped, c1, "the predicted row is where the real rebase stops");
}

#[tokio::test]
async fn a_clean_plan_predicts_no_conflicts_and_drops_are_skipped() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let p = plan(&api, id, &r).await;
    let mut rows = order(&p, &["C1", "C2", "B2", "S1", "B1", "A3", "A2", "A1"]);
    set(&p, &mut rows, "A3", "squash");
    set(&p, &mut rows, "S1", "drop");
    let pred = predict_rows(&api, id, &r, &rows).await;
    assert!(conflicting(&pred).is_empty(), "{pred:?}");
    assert_eq!(pred.rows.len(), 7, "the dropped row isn't predicted");
    assert_eq!(pred.rows[0].oid, oid(&p, "A1"), "replay order, oldest first");
    // Dropping A2 makes C1 conflict: A2 added the line C1 rewrites.
    let mut rows = picks(&p);
    set(&p, &mut rows, "A2", "drop");
    let pred = predict_rows(&api, id, &r, &rows).await;
    assert_eq!(conflicting(&pred).len(), 1);
    assert_eq!(conflicting(&pred)[0].0, oid(&p, "C1"));
}

/// Rows already on the base: each one's parent is the simulated tip, so it fast-forwards.
#[tokio::test]
async fn rows_already_on_the_base_fast_forward() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let rows = vec![
        json!({ "oid": r.git(&["rev-parse", "feature/a"]), "action": "pick" }),
        json!({ "oid": r.git(&["rev-parse", "feature/a~1"]), "action": "pick" }),
    ];
    let v = call(
        &api,
        "predictRebase",
        json!({ "repo": id, "worktree": wt(r.path()), "base": "feature/a~2", "rows": rows }),
    )
    .await
    .unwrap();
    let pred: Prediction = serde_json::from_value(v).unwrap();
    assert_eq!(pred.off, None);
    assert_eq!(pred.rows.len(), 2);
    assert!(conflicting(&pred).is_empty());
    let log = api.cli.log().entries();
    assert!(!format!("{log:?}").contains("merge-tree"), "no process runs for a fast-forward");
}

#[tokio::test]
async fn a_git_failure_turns_prediction_off() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let rows = vec![json!({ "oid": r.made_up_oid('1'), "action": "pick" })];
    let pred = predict_rows(&api, id, &r, &rows).await;
    assert_eq!(pred.off.as_deref(), Some("Couldn't predict conflicts"));
    assert!(pred.rows.is_empty());
    assert_eq!(scratch_dirs(data.path()), Vec::<String>::new(), "the scratch dir is removed on a failure too");
}

/// A root commit has no merge base to replay it with: no prediction, rather than a clean row
/// the simulation never applied.
#[tokio::test]
async fn a_root_commit_row_turns_prediction_off() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let root = r.git(&["rev-list", "--max-parents=0", "main"]);
    let rows = vec![json!({ "oid": root, "action": "pick" })];
    let pred = predict_rows(&api, id, &r, &rows).await;
    assert_eq!(pred.off.as_deref(), Some("Couldn't predict conflicts"));
    assert!(pred.rows.is_empty());
}

/// A scratch dir left by a crash is removed by the next prediction; a recent one (another
/// prediction, still running) stays.
#[tokio::test]
async fn the_next_prediction_sweeps_stale_scratch_dirs() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let tmp = api.tmp_dir().unwrap();
    std::fs::create_dir_all(tmp.join("predict-stale/objects")).unwrap();
    std::fs::create_dir_all(tmp.join("predict-fresh/objects")).unwrap();
    let old = std::time::SystemTime::now() - STALE - std::time::Duration::from_secs(60);
    crate::platform::fs::set_modified(tmp.join("predict-stale"), old).unwrap();
    let p = plan(&api, id, &r).await;
    let pred = predict_rows(&api, id, &r, &picks(&p)).await;
    assert_eq!(pred.off, None);
    assert_eq!(scratch_dirs(data.path()), ["predict-fresh"]);
}

#[tokio::test]
async fn over_300_rows_prediction_is_off() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    fixtures::irebase(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let rows: Vec<Value> = (0..301).map(|_| json!({ "oid": r.made_up_oid('0'), "action": "pick" })).collect();
    let pred = predict_rows(&api, id, &r, &rows).await;
    assert_eq!(pred.off.as_deref(), Some("Prediction is off for ranges over 300 commits"));
    assert!(pred.rows.is_empty());
}

#[test]
fn a_newer_prediction_supersedes_an_older_one() {
    let a = begin("t:/r");
    assert!(current("t:/r", a));
    let b = begin("t:/r");
    assert!(!current("t:/r", a) && current("t:/r", b));
    assert!(current("t:/other", begin("t:/other")), "per worktree");
}

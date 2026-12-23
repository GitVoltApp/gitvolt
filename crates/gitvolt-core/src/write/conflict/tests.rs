use super::*;
use crate::api::{Api, Request};
use crate::git::GitCli;
use crate::log::CommandLog;
use crate::testing::{TestRepo, fixtures, isolated_git_env};
use std::sync::Arc;

async fn setup(rebase: bool) -> (TestRepo, Api, u32, tempfile::TempDir) {
    let r = TestRepo::new();
    fixtures::conflicts(&r);
    let data = tempfile::tempdir().unwrap();
    let api = Api::new(GitCli::new(Arc::new(CommandLog::new(100))).with_env(isolated_git_env()), None)
        .with_data_dir(data.path().to_path_buf());
    let id = api.dispatch(Request::OpenRepo { path: r.path().display().to_string() }).await.unwrap()["id"]
        .as_u64()
        .unwrap() as u32;
    if rebase {
        r.switch("feature/x");
        assert!(r.try_git(&["rebase", "main"]).is_err());
    } else {
        let wt = crate::platform::fs::canonicalize(r.path()).unwrap().display().to_string();
        crate::write::test_intents::run(
            &api,
            id,
            &wt,
            Default::default(),
            crate::write::test_intents::TestIntent::MergeStop { target: "feature/x".into() },
        )
        .await
        .unwrap();
    }
    (r, api, id, data)
}

async fn file(api: &Api, id: u32, r: &TestRepo, path: &str) -> serde_json::Value {
    api.dispatch(Request::ConflictFile {
        repo: id,
        worktree: crate::platform::fs::canonicalize(r.path()).unwrap().display().to_string(),
        path: path.into(),
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_text_conflict_has_segments_full_panes_and_mapped_regions() {
    let (r, api, id, _data) = setup(false).await;
    let f = file(&api, id, &r, "a.txt").await;
    assert_eq!(f["kind"], "bothModified");
    assert_eq!(f["text"], true);
    let segs = f["segments"].as_array().unwrap();
    let conflicts: Vec<&serde_json::Value> = segs.iter().filter(|s| s["kind"] == "conflict").collect();
    assert_eq!(conflicts.len(), 2);
    assert_eq!(conflicts[0]["current"], serde_json::json!(["current three\n"]));
    assert_eq!(conflicts[0]["incoming"], serde_json::json!(["incoming three\n"]));
    assert_eq!(conflicts[0]["base"], serde_json::json!(["line 3\n"]));
    assert_eq!(segs[0], serde_json::json!({"kind": "common", "text": "line 0\nline 1\nline 2\n"}));
    let stage2 = r.git(&["show", ":2:a.txt"]) + "\n";
    assert_eq!(f["current"]["text"].as_str().unwrap(), stage2, "the pane is the full stage-2 file");
    assert_eq!(
        f["current"]["regions"],
        serde_json::json!([{"id": 0, "start": 4, "lines": 1}, {"id": 1, "start": 16, "lines": 1}])
    );
    assert_eq!(
        f["incoming"]["regions"],
        serde_json::json!([{"id": 0, "start": 4, "lines": 1}, {"id": 1, "start": 16, "lines": 1}])
    );
    assert_eq!(f["labels"], serde_json::json!({"current": "main", "incoming": "feature/x"}));
    assert_eq!((f["encoding"].as_str(), f["eol"].as_str()), (Some("UTF-8"), Some("lf")));
    assert!(f["base"].is_string());
}

#[tokio::test]
async fn binary_and_one_sided_conflicts_get_no_panes() {
    let (r, api, id, _data) = setup(false).await;
    let bin = file(&api, id, &r, "logo.bin").await;
    assert_eq!((bin["kind"].as_str(), bin["text"].as_bool()), (Some("bothModified"), Some(false)));
    let gone = file(&api, id, &r, "gone.txt").await;
    assert_eq!((gone["kind"].as_str(), gone["text"].as_bool()), (Some("deletedByUs"), Some(false)));
    assert!(file(&api, id, &r, "clean.txt").await.is_null(), "not conflicted");
}

/// In a rebase, Current is what it's rebased onto and Incoming the commit being
/// replayed. Started outside GitVolt, the onto side has no name: its short oid.
#[tokio::test]
async fn rebase_labels_are_named_for_the_user() {
    let (r, api, id, _data) = setup(true).await;
    let f = file(&api, id, &r, "a.txt").await;
    let replayed = &r.git(&["rev-parse", "feature/x"])[..7];
    let onto = &r.git(&["rev-parse", "main"])[..7];
    assert_eq!(f["labels"], serde_json::json!({"current": onto, "incoming": format!("{replayed} Feature edits")}));
}

/// A stopped cherry-pick's Current is HEAD's branch and Incoming the commit being
/// picked; a revert's Incoming is that commit's parent side, as git's markers say it.
#[tokio::test]
async fn pick_and_revert_labels_are_named_for_the_user() {
    let (r, api, id, _data) = setup(true).await;
    r.git(&["rebase", "--abort"]);
    r.switch("main");
    assert!(r.try_git(&["cherry-pick", "feature/x"]).is_err());
    let picked = &r.git(&["rev-parse", "feature/x"])[..7];
    let f = file(&api, id, &r, "a.txt").await;
    assert_eq!(f["labels"], serde_json::json!({"current": "main", "incoming": format!("{picked} Feature edits")}));
    r.git(&["cherry-pick", "--abort"]);
    // Revert "Main edits" under a branch that changed the same lines since.
    r.write("a.txt", "rewritten\n");
    r.git(&["commit", "-q", "-am", "Rewrite"]);
    assert!(r.try_git(&["revert", "--no-edit", "main~1"]).is_err());
    let reverted = &r.git(&["rev-parse", "main~1"])[..7];
    let f = file(&api, id, &r, "a.txt").await;
    assert_eq!(
        f["labels"],
        serde_json::json!({"current": "main", "incoming": format!("parent of {reverted} Main edits")})
    );
}

#[test]
fn markers_parse_into_segments_with_the_nonce() {
    let text = "a\n<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<<< n1c\nx\n|||||||||||||||||||||||||||||||||||||||||||||||| n1b\nb\n================================================\ny\nz\n>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>> n1i\nc";
    let segs = parse_markers(text, "n1", MARKER);
    assert_eq!(
        segs,
        vec![
            Segment::Common { text: "a\n".into() },
            Segment::Conflict {
                id: 0,
                base: vec!["b\n".into()],
                current: vec!["x\n".into()],
                incoming: vec!["y\n".into(), "z\n".into()]
            },
            Segment::Common { text: "c".into() },
        ]
    );
}

/// CRLF and a missing final newline survive in the region data,
/// and the pane regions still map (the lines are verbatim in the side's text).
#[tokio::test]
async fn crlf_and_a_missing_final_newline_stay_in_the_region_lines() {
    let r = TestRepo::new();
    r.write_bytes("w.txt", b"top\r\nmid\r\nend\r\nlast base");
    r.git(&["add", "w.txt"]);
    r.git(&["commit", "-q", "-m", "Base"]);
    r.switch_new("other");
    r.write_bytes("w.txt", b"top\r\nTHEIRS\r\nend\r\nlast theirs");
    r.git(&["commit", "-q", "-am", "Other"]);
    r.switch("main");
    r.write_bytes("w.txt", b"top\r\nOURS\r\nend\r\nlast ours");
    r.git(&["commit", "-q", "-am", "Main"]);
    let data = tempfile::tempdir().unwrap();
    let api = Api::new(GitCli::new(Arc::new(CommandLog::new(100))).with_env(isolated_git_env()), None)
        .with_data_dir(data.path().to_path_buf());
    let id = api.dispatch(Request::OpenRepo { path: r.path().display().to_string() }).await.unwrap()["id"]
        .as_u64()
        .unwrap() as u32;
    assert!(r.try_git(&["merge", "other"]).is_err());
    let f = file(&api, id, &r, "w.txt").await;
    let conflicts: Vec<&serde_json::Value> =
        f["segments"].as_array().unwrap().iter().filter(|s| s["kind"] == "conflict").collect();
    assert_eq!(conflicts.len(), 2);
    assert_eq!(conflicts[0]["current"], serde_json::json!(["OURS\r\n"]));
    assert_eq!(conflicts[0]["incoming"], serde_json::json!(["THEIRS\r\n"]));
    assert_eq!(conflicts[1]["current"], serde_json::json!(["last ours"]), "no newline at EOF");
    assert_eq!(conflicts[1]["incoming"], serde_json::json!(["last theirs"]));
    assert_eq!(
        f["current"]["regions"],
        serde_json::json!([{"id": 0, "start": 2, "lines": 1}, {"id": 1, "start": 4, "lines": 1}])
    );
    assert_eq!(f["eol"], "crlf");
}

/// A plain `git merge other` that stops on `w.txt` (base, main's and other's bytes).
async fn merged(
    base: &[u8],
    ours: &[u8],
    theirs: &[u8],
    config: &[(&str, &str)],
) -> (TestRepo, Api, u32, tempfile::TempDir) {
    let r = TestRepo::new();
    for (k, v) in config {
        r.git(&["config", k, v]);
    }
    r.write_bytes("w.txt", base);
    r.git(&["add", "w.txt"]);
    r.git(&["commit", "-q", "-m", "Base"]);
    r.switch_new("other");
    r.write_bytes("w.txt", theirs);
    r.git(&["commit", "-q", "-am", "Other"]);
    r.switch("main");
    r.write_bytes("w.txt", ours);
    r.git(&["commit", "-q", "-am", "Main"]);
    let (api, id, data) = open(&r).await;
    assert!(r.try_git(&["merge", "other"]).is_err());
    (r, api, id, data)
}

async fn open(r: &TestRepo) -> (Api, u32, tempfile::TempDir) {
    let data = tempfile::tempdir().unwrap();
    let api = Api::new(GitCli::new(Arc::new(CommandLog::new(100))).with_env(isolated_git_env()), None)
        .with_data_dir(data.path().to_path_buf());
    let id = api.dispatch(Request::OpenRepo { path: r.path().display().to_string() }).await.unwrap()["id"]
        .as_u64()
        .unwrap() as u32;
    (api, id, data)
}

fn regions(f: &serde_json::Value, side: &str) -> Vec<(u64, u64, u64)> {
    f[side]["regions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| (g["id"].as_u64().unwrap(), g["start"].as_u64().unwrap(), g["lines"].as_u64().unwrap()))
        .collect()
}

fn conflicts_of(f: &serde_json::Value) -> Vec<serde_json::Value> {
    f["segments"].as_array().unwrap().iter().filter(|s| s["kind"] == "conflict").cloned().collect()
}

#[tokio::test]
async fn a_submodule_conflict_is_non_text_not_an_error() {
    let r = TestRepo::new();
    r.commit("Base");
    let (a, b, c) = (r.made_up_oid('1'), r.made_up_oid('2'), r.made_up_oid('3'));
    let info = format!("160000 {a} 1\tsub\n160000 {b} 2\tsub\n160000 {c} 3\tsub\n");
    let mut child = std::process::Command::new("git")
        .current_dir(r.path())
        .args(["update-index", "--index-info"])
        .envs(isolated_git_env())
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), info.as_bytes()).unwrap();
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    let (api, id, _d) = open(&r).await;
    let f = file(&api, id, &r, "sub").await;
    assert_eq!((f["kind"].as_str(), f["text"].as_bool()), (Some("bothModified"), Some(false)));
}

#[tokio::test]
async fn a_content_line_of_equals_cannot_end_a_side_early() {
    let eq = "=".repeat(MARKER);
    let ours = format!("a\nours 1\n{eq}\nours 2\nz\n");
    let (r, api, id, _d) = merged(b"a\nmid\nz\n", ours.as_bytes(), b"a\ntheirs\nz\n", &[]).await;
    let f = file(&api, id, &r, "w.txt").await;
    let c = conflicts_of(&f);
    assert_eq!(c.len(), 1);
    assert_eq!(c[0]["current"], serde_json::json!(["ours 1\n", format!("{eq}\n"), "ours 2\n"]));
    assert_eq!(c[0]["incoming"], serde_json::json!(["theirs\n"]));
}

#[tokio::test]
async fn a_trailing_cr_on_a_last_line_without_newline_is_kept() {
    let (r, api, id, _d) = merged(b"a\nold", b"a\nours\r", b"a\ntheirs", &[]).await;
    let f = file(&api, id, &r, "w.txt").await;
    let c = conflicts_of(&f);
    assert_eq!(c[0]["current"], serde_json::json!(["ours\r"]));
    assert_eq!(c[0]["incoming"], serde_json::json!(["theirs"]));
}

#[tokio::test]
async fn a_binary_base_with_text_sides_is_non_text() {
    let (r, api, id, _d) = merged(b"bin\0ary\n", b"ours\n", b"theirs\n", &[]).await;
    let f = file(&api, id, &r, "w.txt").await;
    assert_eq!(f["text"], false);
}

/// Many identical lines around and inside the regions: each pane region must hold exactly the
/// region's own lines.
#[tokio::test]
async fn duplicate_heavy_files_anchor_regions_on_the_right_lines() {
    let rows = |edits: &[(usize, &str)]| -> String {
        (0..60)
            .map(|i| edits.iter().find(|(j, _)| *j == i).map(|(_, t)| *t).unwrap_or("dup").to_string() + "\n")
            .collect()
    };
    let base = rows(&[(10, "mid"), (30, "mid"), (50, "mid")]);
    let ours = rows(&[(10, "dup"), (11, "o1b"), (30, "o2"), (50, "o3"), (3, "ours only")]);
    let theirs = rows(&[(10, "t1"), (30, "t2"), (31, "dup"), (50, "t3"), (40, "theirs only")]);
    let (r, api, id, _d) = merged(base.as_bytes(), ours.as_bytes(), theirs.as_bytes(), &[]).await;
    let f = file(&api, id, &r, "w.txt").await;
    let c = conflicts_of(&f);
    assert!(c.len() >= 3);
    for side in ["current", "incoming"] {
        let text = f[side]["text"].as_str().unwrap().to_string();
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        for (id, start, n) in regions(&f, side) {
            let want: Vec<&str> =
                c[id as usize][side].as_array().unwrap().iter().map(|l| l.as_str().unwrap()).collect();
            assert_eq!(
                &lines[start as usize - 1..(start + n) as usize - 1],
                want.as_slice(),
                "{side} region {id} at {start}"
            );
        }
    }
}

#[tokio::test]
async fn zdiff3_config_does_not_change_the_markers() {
    let (r, api, id, _d) =
        merged(b"a\nbase\nz\n", b"a\nours\nz\n", b"a\ntheirs\nz\n", &[("merge.conflictStyle", "zdiff3")]).await;
    let f = file(&api, id, &r, "w.txt").await;
    let c = conflicts_of(&f);
    assert_eq!(
        (c[0]["base"].clone(), c[0]["current"].clone()),
        (serde_json::json!(["base\n"]), serde_json::json!(["ours\n"]))
    );
}

#[tokio::test]
async fn marker_like_content_stays_content() {
    let ours = "a\n<<<<<<< HEAD\nours\n>>>>>>> x\nz\n";
    let theirs = "a\n=======\ntheirs\n|||||||\nz\n";
    let (r, api, id, _d) = merged(b"a\nbase\nz\n", ours.as_bytes(), theirs.as_bytes(), &[]).await;
    let f = file(&api, id, &r, "w.txt").await;
    let c = conflicts_of(&f);
    assert_eq!(c.len(), 1);
    assert_eq!(c[0]["current"], serde_json::json!(["<<<<<<< HEAD\n", "ours\n", ">>>>>>> x\n"]));
    assert_eq!(c[0]["incoming"], serde_json::json!(["=======\n", "theirs\n", "|||||||\n"]));
}

#[tokio::test]
async fn add_add_text_has_an_empty_base_and_no_trailing_common() {
    let r = TestRepo::new();
    r.commit("Base");
    r.switch_new("other");
    r.write("n.txt", "theirs\n");
    r.git(&["add", "n.txt"]);
    r.git(&["commit", "-q", "-m", "Other"]);
    r.switch("main");
    r.write("n.txt", "ours\n");
    r.git(&["add", "n.txt"]);
    r.git(&["commit", "-q", "-m", "Main"]);
    let (api, id, _d) = open(&r).await;
    assert!(r.try_git(&["merge", "other"]).is_err());
    let f = file(&api, id, &r, "n.txt").await;
    assert_eq!((f["kind"].as_str(), f["text"].as_bool()), (Some("bothAdded"), Some(true)));
    let c = conflicts_of(&f);
    assert_eq!(
        (c[0]["base"].clone(), c[0]["current"].clone(), c[0]["incoming"].clone()),
        (serde_json::json!([]), serde_json::json!(["ours\n"]), serde_json::json!(["theirs\n"]))
    );
    assert_eq!(f["segments"].as_array().unwrap().len(), 1, "a conflict alone");
    assert_eq!(regions(&f, "current"), vec![(0, 1, 1)]);
}

#[tokio::test]
async fn delete_modify_is_one_sided() {
    let r = TestRepo::new();
    r.write("d.txt", "x\n");
    r.git(&["add", "d.txt"]);
    r.git(&["commit", "-q", "-m", "Base"]);
    r.switch_new("other");
    r.write("d.txt", "y\n");
    r.git(&["commit", "-q", "-am", "Modify"]);
    r.switch("main");
    r.git(&["rm", "-q", "d.txt"]);
    r.git(&["commit", "-q", "-m", "Delete"]);
    let (api, id, _d) = open(&r).await;
    assert!(r.try_git(&["merge", "other"]).is_err());
    let f = file(&api, id, &r, "d.txt").await;
    assert_eq!((f["kind"].as_str(), f["text"].as_bool()), (Some("deletedByUs"), Some(false)));
    assert!(f["current"].is_null());
}

#[tokio::test]
async fn a_larger_file_keeps_every_region_in_place() {
    let rows = |tag: &str| -> String {
        (0..3000).map(|i| if i % 100 == 50 { format!("{tag} {i}\n") } else { format!("line {i}\n") }).collect()
    };
    let (r, api, id, _d) =
        merged(rows("base").as_bytes(), rows("ours").as_bytes(), rows("theirs").as_bytes(), &[]).await;
    let f = file(&api, id, &r, "w.txt").await;
    let got = regions(&f, "current");
    assert_eq!(got.len(), 30);
    assert_eq!(got[7], (7, 751, 1));
    assert_eq!(regions(&f, "incoming")[29], (29, 2951, 1));
}

async fn resolve_in(
    api: &Api,
    id: u32,
    wt: &std::path::Path,
    path: &str,
    resolution: Resolution,
    confirm_markers: bool,
    confirm_discard: bool,
) -> Result<serde_json::Value, GbError> {
    let worktree = crate::platform::fs::canonicalize(wt).unwrap().display().to_string();
    let f =
        api.dispatch(Request::ConflictFile { repo: id, worktree: worktree.clone(), path: path.into() }).await.unwrap();
    let base = f["base"].as_str().map(str::to_string);
    api.dispatch(Request::ResolveFile {
        repo: id,
        worktree,
        path: path.into(),
        resolution,
        base,
        confirm_markers: Some(confirm_markers),
        confirm_discard: Some(confirm_discard),
    })
    .await
}

async fn resolve(
    api: &Api,
    id: u32,
    r: &TestRepo,
    path: &str,
    resolution: Resolution,
    confirm_markers: bool,
) -> Result<serde_json::Value, GbError> {
    resolve_in(api, id, r.path(), path, resolution, confirm_markers, false).await
}

fn unmerged(r: &TestRepo) -> Vec<String> {
    r.git(&["diff", "--name-only", "--diff-filter=U"]).lines().map(str::to_string).collect()
}

/// Each resolution leaves Conflicted; then the merge's Commit makes one Undo step.
#[tokio::test]
async fn every_resolution_then_commit_completes_the_merge() {
    let (r, api, id, _data) = setup(false).await;
    resolve(&api, id, &r, "a.txt", Resolution::Text { text: "resolved\n".into() }, false).await.unwrap();
    resolve(&api, id, &r, "logo.bin", Resolution::Incoming, false).await.unwrap();
    resolve(&api, id, &r, "gone.txt", Resolution::Delete, false).await.unwrap();
    assert!(unmerged(&r).is_empty());
    assert_eq!(std::fs::read(r.path().join("a.txt")).unwrap(), b"resolved\n");
    assert_eq!(std::fs::read(r.path().join("logo.bin")).unwrap(), vec![0, 7, 7, 7, 0, 9]);
    assert!(!r.path().join("gone.txt").exists());
    let res = api
        .dispatch(Request::Commit {
            repo: id,
            worktree: crate::platform::fs::canonicalize(r.path()).unwrap().display().to_string(),
            summary: "Merge feature/x".into(),
            description: String::new(),
            amend: false,
            stage_all: false,
            expect: Default::default(),
        })
        .await
        .unwrap();
    assert_eq!(res["journal"]["undo"]["label"], "merge feature/x into main", "the commit is absorbed into the merge");
    assert_eq!(r.git(&["rev-list", "--count", "--merges", "-1", "HEAD"]), "1");
}

/// Taking the side that deleted the file deletes it.
#[tokio::test]
async fn taking_the_deleted_side_removes_the_file() {
    let (r, api, id, _data) = setup(false).await;
    resolve(&api, id, &r, "gone.txt", Resolution::Current, false).await.unwrap();
    assert!(!r.path().join("gone.txt").exists());
    assert!(!unmerged(&r).contains(&"gone.txt".to_string()));
}

#[tokio::test]
async fn taking_the_side_that_kept_the_file_restores_and_stages_it() {
    let (r, api, id, _data) = setup(false).await;
    resolve(&api, id, &r, "gone.txt", Resolution::Incoming, false).await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("gone.txt")).unwrap(), "modified on feature/x\n");
    assert!(!unmerged(&r).contains(&"gone.txt".to_string()));
    assert_eq!(r.git(&["diff", "--cached", "--name-only", "--", "gone.txt"]), "gone.txt");
}

/// A second Take (a double send, a stale row) is Stale; it never removes the file.
#[tokio::test]
async fn a_resolved_path_is_not_resolved_again() {
    let (r, api, id, _data) = setup(false).await;
    resolve(&api, id, &r, "a.txt", Resolution::Current, false).await.unwrap();
    for resolution in [Resolution::Current, Resolution::Incoming, Resolution::Delete, Resolution::AsIs] {
        let err = resolve(&api, id, &r, "a.txt", resolution.clone(), false).await.unwrap_err();
        assert_eq!(err.kind, GbErrorKind::Stale, "{resolution:?}");
    }
    assert!(r.path().join("a.txt").exists());
    assert_eq!(r.git(&["status", "--porcelain", "--", "a.txt"]), "");
}

#[tokio::test]
async fn mark_resolved_asks_while_markers_remain() {
    let (r, api, id, _data) = setup(false).await;
    let err = resolve(&api, id, &r, "a.txt", Resolution::AsIs, false).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Conflict);
    assert!(matches!(err.detail, Some(crate::error::ErrorDetail::MarkersRemain { .. })));
    assert!(unmerged(&r).contains(&"a.txt".to_string()));
    resolve(&api, id, &r, "a.txt", Resolution::AsIs, true).await.unwrap();
    assert!(!unmerged(&r).contains(&"a.txt".to_string()));
}

/// The path's `conflict-marker-size` is the one checked.
#[tokio::test]
async fn mark_resolved_knows_a_configured_marker_size() {
    let r = TestRepo::new();
    fixtures::conflicts(&r);
    std::fs::write(r.path().join(".git/info/attributes"), "a.txt conflict-marker-size=5\n").unwrap();
    let (api, id, _data) = open(&r).await;
    assert!(r.try_git(&["merge", "--no-edit", "feature/x"]).is_err());
    assert!(std::fs::read_to_string(r.path().join("a.txt")).unwrap().lines().any(|l| l.starts_with("<<<<< ")));
    let err = resolve(&api, id, &r, "a.txt", Resolution::AsIs, false).await.unwrap_err();
    assert!(matches!(err.detail, Some(crate::error::ErrorDetail::MarkersRemain { .. })), "{err:?}");
}

/// A CRLF worktree file (`core.autocrlf=true`) is written back with CRLF.
#[tokio::test]
async fn a_text_resolution_keeps_the_files_crlf() {
    let r = TestRepo::new();
    r.git(&["config", "core.autocrlf", "true"]);
    fixtures::conflicts(&r);
    let (api, id, _data) = open(&r).await;
    let _ = r.try_git(&["merge", "--no-edit", "feature/x"]);
    assert_eq!(file(&api, id, &r, "a.txt").await["eol"], "crlf");
    resolve(&api, id, &r, "a.txt", Resolution::Text { text: "one\ntwo\n".into() }, false).await.unwrap();
    assert_eq!(std::fs::read(r.path().join("a.txt")).unwrap(), b"one\r\ntwo\r\n");
}

/// Outside a CRLF file the lines go out as sent, each with its own
/// terminator, a last line without a newline included.
#[tokio::test]
async fn a_text_resolution_writes_the_lines_as_sent() {
    let (r, api, id, _data) = setup(false).await;
    resolve(&api, id, &r, "a.txt", Resolution::Text { text: "one\r\ntwo\nend".into() }, false).await.unwrap();
    assert_eq!(std::fs::read(r.path().join("a.txt")).unwrap(), b"one\r\ntwo\nend");
}

#[tokio::test]
async fn a_stale_base_is_refused() {
    let (r, api, id, _data) = setup(false).await;
    let req = Request::ResolveFile {
        repo: id,
        worktree: crate::platform::fs::canonicalize(r.path()).unwrap().display().to_string(),
        path: "a.txt".into(),
        resolution: Resolution::Text { text: "x\n".into() },
        base: Some("0".repeat(40)),
        confirm_markers: None,
        confirm_discard: None,
    };
    assert_eq!(api.dispatch(req).await.unwrap_err().kind, GbErrorKind::Stale);
    assert!(unmerged(&r).contains(&"a.txt".to_string()), "nothing written");
}

/// A binary or read-only file on disk isn't written as text.
#[tokio::test]
async fn a_text_resolution_refuses_a_binary_or_read_only_file() {
    let (r, api, id, _data) = setup(false).await;
    r.write_bytes("a.txt", b"bin\0ary\n");
    let err = resolve(&api, id, &r, "a.txt", Resolution::Text { text: "x\n".into() }, false).await.unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str()),
        (GbErrorKind::InvalidInput, "a.txt is binary: resolve it in your editor")
    );
    r.write("a.txt", "text\n");
    crate::platform::fs::set_mode(r.path().join("a.txt"), 0o444).unwrap();
    let err = resolve(&api, id, &r, "a.txt", Resolution::Text { text: "x\n".into() }, false).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InvalidInput);
    assert_eq!(std::fs::read(r.path().join("a.txt")).unwrap(), b"text\n");
}

/// A checkout or a removal never deletes a repository standing at the path.
#[tokio::test]
async fn a_repository_in_the_way_is_never_removed() {
    let (r, api, id, _data) = setup(false).await;
    std::fs::remove_file(r.path().join("gone.txt")).unwrap();
    std::fs::create_dir_all(r.path().join("gone.txt/.git")).unwrap();
    std::fs::write(r.path().join("gone.txt/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
    for resolution in [Resolution::Current, Resolution::Incoming, Resolution::Delete] {
        let err = resolve(&api, id, &r, "gone.txt", resolution.clone(), false).await.unwrap_err();
        assert_eq!(err.kind, GbErrorKind::InvalidInput, "{resolution:?}");
        assert!(r.path().join("gone.txt/.git/HEAD").exists(), "{resolution:?}");
    }
}

/// The path is literal. `[id].tsx` is one file, never the glob matching `i.tsx`
/// and `d.tsx`.
#[tokio::test]
async fn a_glob_like_path_touches_only_itself() {
    let r = TestRepo::new();
    for (p, t) in [("[id].tsx", "base\n"), ("i.tsx", "committed\n"), ("d.tsx", "committed\n")] {
        r.write(p, t);
    }
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "Base"]);
    r.switch_new("x");
    r.write("[id].tsx", "theirs\n");
    r.git(&["commit", "-q", "-am", "X"]);
    r.switch("main");
    r.write("[id].tsx", "ours\n");
    r.git(&["commit", "-q", "-am", "Ours"]);
    let (api, id, _data) = open(&r).await;
    assert!(r.try_git(&["merge", "x"]).is_err());
    r.write("i.tsx", "my unsaved work\n");
    r.write("d.tsx", "more work\n");
    let clean = |r: &TestRepo| {
        assert_eq!(std::fs::read_to_string(r.path().join("i.tsx")).unwrap(), "my unsaved work\n");
        assert_eq!(std::fs::read_to_string(r.path().join("d.tsx")).unwrap(), "more work\n");
        assert_eq!(r.git(&["diff", "--cached", "--name-only", "--", "i.tsx", "d.tsx"]), "", "nothing else staged");
    };
    resolve(&api, id, &r, "[id].tsx", Resolution::Current, false).await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("[id].tsx")).unwrap(), "ours\n");
    clean(&r);
    // Delete and Mark resolved on a fresh conflict of the same file.
    r.git(&["merge", "--abort"]);
    r.write("i.tsx", "my unsaved work\n");
    r.write("d.tsx", "more work\n");
    assert!(r.try_git(&["merge", "x"]).is_err());
    resolve(&api, id, &r, "[id].tsx", Resolution::Delete, false).await.unwrap();
    assert!(!r.path().join("[id].tsx").exists());
    clean(&r);
    r.git(&["merge", "--abort"]);
    r.write("i.tsx", "my unsaved work\n");
    r.write("d.tsx", "more work\n");
    assert!(r.try_git(&["merge", "x"]).is_err());
    resolve(&api, id, &r, "[id].tsx", Resolution::AsIs, true).await.unwrap();
    clean(&r);
}

/// Taking a side over the user's own edits asks first.
#[tokio::test]
async fn taking_a_side_over_hand_edits_asks_first() {
    let (r, api, id, _data) = setup(false).await;
    r.write("a.txt", "resolved by hand\n");
    let err = resolve(&api, id, &r, "a.txt", Resolution::Current, false).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Conflict);
    assert!(matches!(err.detail, Some(crate::error::ErrorDetail::DiscardEdits { .. })), "{err:?}");
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "resolved by hand\n");
    resolve_in(&api, id, r.path(), "a.txt", Resolution::Current, false, true).await.unwrap();
    assert!(std::fs::read_to_string(r.path().join("a.txt")).unwrap().contains("current three"));
    // A file changed since the caller read it, markers or not.
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap().display().to_string();
    let req = Request::ResolveFile {
        repo: id,
        worktree: wt,
        path: "logo.bin".into(),
        resolution: Resolution::Incoming,
        base: Some("0".repeat(40)),
        confirm_markers: None,
        confirm_discard: None,
    };
    let err = api.dispatch(req).await.unwrap_err();
    assert!(matches!(err.detail, Some(crate::error::ErrorDetail::DiscardEdits { .. })), "{err:?}");
}

/// One hunk merged by hand, the other still marked up, is an
/// edit; Take and Delete ask.
#[tokio::test]
async fn a_partly_edited_file_with_markers_left_asks() {
    let (r, api, id, _data) = setup(false).await;
    let text = std::fs::read_to_string(r.path().join("a.txt")).unwrap();
    let (open, close) = (text.find("<<<<<<<").unwrap(), text.find(">>>>>>>").unwrap());
    let end = close + text[close..].find('\n').unwrap() + 1;
    let edited = format!("{}MY CAREFUL MERGE OF A\n{}", &text[..open], &text[end..]);
    assert!(has_markers(&edited, 7), "the second hunk is still marked up");
    r.write("a.txt", &edited);
    for resolution in [Resolution::Current, Resolution::Incoming, Resolution::Delete] {
        let err = resolve(&api, id, &r, "a.txt", resolution.clone(), false).await.unwrap_err();
        assert!(matches!(err.detail, Some(crate::error::ErrorDetail::DiscardEdits { .. })), "{resolution:?}: {err:?}");
    }
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), edited);
}

/// git's own conflicted file is recognised exactly, so an untouched one never asks: a rebase's
/// labels, `autocrlf`, the zdiff3 style, add/add, a one-sided conflict.
#[tokio::test]
async fn an_untouched_conflicted_file_never_asks() {
    let (r, api, id, _d) = setup(true).await;
    resolve(&api, id, &r, "a.txt", Resolution::Incoming, false).await.unwrap();
    resolve(&api, id, &r, "gone.txt", Resolution::Delete, false).await.unwrap();
    let r = TestRepo::new();
    r.git(&["config", "core.autocrlf", "true"]);
    fixtures::conflicts(&r);
    let (api, id, _d) = open(&r).await;
    assert!(r.try_git(&["merge", "--no-edit", "feature/x"]).is_err());
    resolve(&api, id, &r, "a.txt", Resolution::Current, false).await.unwrap();
    let (r, api, id, _d) =
        merged(b"a\nbase\nz\n", b"a\nours\nz\n", b"a\ntheirs\nz\n", &[("merge.conflictStyle", "zdiff3")]).await;
    assert!(std::fs::read_to_string(r.path().join("w.txt")).unwrap().contains("|||||||"));
    resolve(&api, id, &r, "w.txt", Resolution::Incoming, false).await.unwrap();
    let (r, api, id, _d) =
        merged(b"a\nbase\nz\n", b"a\nours\nz\n", b"a\ntheirs\nz\n", &[("merge.conflictStyle", "diff3")]).await;
    resolve(&api, id, &r, "w.txt", Resolution::Delete, false).await.unwrap();
    let r = TestRepo::new();
    r.commit("Base");
    r.switch_new("other");
    r.write("n.txt", "theirs\n");
    r.git(&["add", "n.txt"]);
    r.git(&["commit", "-q", "-m", "Other"]);
    r.switch("main");
    r.write("n.txt", "ours\n");
    r.git(&["add", "n.txt"]);
    r.git(&["commit", "-q", "-m", "Main"]);
    let (api, id, _d) = open(&r).await;
    assert!(r.try_git(&["merge", "other"]).is_err());
    resolve(&api, id, &r, "n.txt", Resolution::Incoming, false).await.unwrap();
}

/// The index-only conflict of a submodule: stages 1-3 of `sub` (commits that needn't exist).
fn gitlink_conflict(r: &TestRepo) -> [String; 3] {
    r.commit("Base");
    let (a, b, c) = (r.made_up_oid('1'), r.made_up_oid('2'), r.made_up_oid('3'));
    let info = format!("160000 {a} 1\tsub\n160000 {b} 2\tsub\n160000 {c} 3\tsub\n");
    let mut child = std::process::Command::new("git")
        .current_dir(r.path())
        .args(["update-index", "--index-info"])
        .envs(isolated_git_env())
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), info.as_bytes()).unwrap();
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    [a, b, c]
}

/// A submodule conflict stages the chosen side's commit, initialized or not, and
/// its checked-out folder is the thing resolved, not a repository in the way.
#[tokio::test]
async fn taking_a_side_of_a_submodule_conflict_stages_its_commit() {
    let r = TestRepo::new();
    let [_, ours, theirs] = gitlink_conflict(&r);
    let (api, id, _d) = open(&r).await;
    // Uninitialized: no folder at all.
    resolve(&api, id, &r, "sub", Resolution::Incoming, false).await.unwrap();
    assert_eq!(r.git(&["ls-files", "-s", "--", "sub"]), format!("160000 {theirs} 0\tsub"));
    // Checked out: a `.git` inside, left as it is.
    let r = TestRepo::new();
    let [_, ours2, _] = gitlink_conflict(&r);
    assert_eq!(ours, ours2);
    std::fs::create_dir_all(r.path().join("sub/.git")).unwrap();
    std::fs::write(r.path().join("sub/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let (api, id, _d) = open(&r).await;
    resolve(&api, id, &r, "sub", Resolution::Current, false).await.unwrap();
    assert_eq!(r.git(&["ls-files", "-s", "--", "sub"]), format!("160000 {ours} 0\tsub"));
    assert!(r.path().join("sub/.git/HEAD").exists());
}

/// A checked-out submodule at another commit is reported, and left where it is.
#[tokio::test]
async fn taking_a_submodule_side_reports_a_checkout_elsewhere() {
    let r = TestRepo::new();
    let [_, _, theirs] = gitlink_conflict(&r);
    let sub = TestRepo::new();
    let head = sub.commit("Sub");
    std::fs::rename(sub.path(), r.path().join("sub")).unwrap();
    let (api, id, _d) = open(&r).await;
    let res = resolve(&api, id, &r, "sub", Resolution::Incoming, false).await.unwrap();
    assert_eq!(res["outcome"], serde_json::json!({"path": "sub", "head": head, "taken": theirs}));
    assert_eq!(r.try_git_in(&r.path().join("sub"), &["rev-parse", "HEAD"]).unwrap(), head, "never moved");
    // Not checked out: nothing to report.
    let r = TestRepo::new();
    gitlink_conflict(&r);
    let (api, id, _d) = open(&r).await;
    assert!(resolve(&api, id, &r, "sub", Resolution::Current, false).await.unwrap()["outcome"].is_null());
}

#[tokio::test]
async fn deleting_a_submodule_conflict_leaves_its_files() {
    let r = TestRepo::new();
    gitlink_conflict(&r);
    std::fs::create_dir_all(r.path().join("sub/.git")).unwrap();
    std::fs::write(r.path().join("sub/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let (api, id, _d) = open(&r).await;
    resolve(&api, id, &r, "sub", Resolution::Delete, false).await.unwrap();
    assert_eq!(r.git(&["ls-files", "-s", "--", "sub"]), "");
    assert!(r.path().join("sub/.git/HEAD").exists());
}

/// A linked worktree's conflict is resolved in its own index and files.
#[tokio::test]
async fn a_linked_worktrees_conflict_is_resolved_there() {
    let r = TestRepo::new();
    fixtures::conflicts(&r);
    let dir = tempfile::tempdir().unwrap();
    let wt = dir.path().join("linked");
    r.git(&["worktree", "add", "-q", "-b", "linked", wt.to_str().unwrap(), "main"]);
    let (api, id, _data) = open(&r).await;
    assert!(r.try_git_in(&wt, &["merge", "feature/x"]).is_err());
    resolve_in(&api, id, &wt, "a.txt", Resolution::Incoming, false, false).await.unwrap();
    assert!(std::fs::read_to_string(wt.join("a.txt")).unwrap().contains("incoming three"));
    let left = r.try_git_in(&wt, &["diff", "--name-only", "--diff-filter=U"]).unwrap();
    assert!(!left.lines().any(|l| l == "a.txt"), "{left}");
    assert!(unmerged(&r).is_empty(), "the main worktree isn't merging");
    assert!(!std::fs::read_to_string(r.path().join("a.txt")).unwrap().contains("incoming"));
}

/// Rename/rename (1 to 2) leaves three paths; taking current keeps its name.
#[tokio::test]
async fn rename_rename_resolves_path_by_path() {
    let r = TestRepo::new();
    r.write("r.txt", "shared content\nline two\nline three\n");
    r.git(&["add", "r.txt"]);
    r.git(&["commit", "-q", "-m", "Base"]);
    r.switch_new("x");
    r.git(&["mv", "r.txt", "b1.txt"]);
    r.git(&["commit", "-q", "-m", "Rename to b1"]);
    r.switch("main");
    r.git(&["mv", "r.txt", "a1.txt"]);
    r.git(&["commit", "-q", "-m", "Rename to a1"]);
    let (api, id, _data) = open(&r).await;
    assert!(r.try_git(&["merge", "x"]).is_err());
    let mut paths = unmerged(&r);
    paths.sort();
    assert_eq!(paths, ["a1.txt", "b1.txt", "r.txt"]);
    for p in ["a1.txt", "b1.txt", "r.txt"] {
        resolve(&api, id, &r, p, Resolution::Current, false).await.unwrap();
    }
    assert!(unmerged(&r).is_empty());
    assert!(r.path().join("a1.txt").exists());
    assert!(!r.path().join("b1.txt").exists());
    assert!(!r.path().join("r.txt").exists());
}

#[test]
fn markers_need_all_three_kinds_at_the_size() {
    assert!(has_markers("a\n<<<<<<< HEAD\nx\n=======\ny\n>>>>>>> b\n", 7));
    assert!(has_markers("<<<<<<< HEAD\r\nx\r\n=======\r\ny\r\n>>>>>>> b\r\n", 7));
    assert!(!has_markers("a\n=======\nb\n", 7));
    assert!(!has_markers("<<<<<<< x\n== not a marker\n>>>>>>> y\n", 7));
    assert!(has_markers("<<<<< x\n=====\n>>>>> y\n", 5));
    assert!(!has_markers("<<<<< x\n=====\n>>>>> y\n", 7));
    assert!(!has_markers("<<<<<<<< x\n========\n>>>>>>>> y\n", 7), "longer runs aren't size-7 markers");
}

#[test]
fn resolutions_serialize_tagged_and_camel_case() {
    assert_eq!(serde_json::to_value(Resolution::AsIs).unwrap(), serde_json::json!({"kind": "asIs"}));
    assert_eq!(
        serde_json::from_value::<Resolution>(serde_json::json!({"kind": "text", "text": "x"})).unwrap(),
        Resolution::Text { text: "x".into() }
    );
}

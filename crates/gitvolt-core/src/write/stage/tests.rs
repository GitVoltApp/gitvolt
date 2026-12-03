use crate::api::Api;
use crate::error::{GbError, GbErrorKind};
use crate::testing::TestRepo;
use crate::write::test_support::{api, call, halves, open, repo, wt};
use serde_json::{Value, json};

async fn stage(api: &Api, id: u32, r: &TestRepo, paths: &[&str]) -> Result<Value, GbError> {
    call(api, "stage", json!({ "repo": id, "worktree": wt(r.path()), "paths": paths })).await
}

async fn unstage(api: &Api, id: u32, r: &TestRepo, paths: &[&str], old: &[&str]) -> Result<Value, GbError> {
    call(api, "unstage", json!({ "repo": id, "worktree": wt(r.path()), "paths": paths, "oldPaths": old })).await
}

fn cached_names(r: &TestRepo) -> String {
    r.git(&["diff", "--cached", "--name-status"])
}

#[tokio::test]
async fn stage_and_unstage_move_whole_files() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("b.txt", "b\n");
    r.git(&["add", "b.txt"]);
    r.git(&["commit", "-q", "-m", "two"]);
    r.write("a.txt", "a2\n");
    r.write("new.txt", "n\n");
    std::fs::remove_file(r.path().join("b.txt")).unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = stage(&api, id, &r, &["a.txt", "new.txt", "b.txt"]).await.unwrap();
    assert_eq!(cached_names(&r), "M\ta.txt\nD\tb.txt\nA\tnew.txt");
    // The answer carries the fresh lists and no journal entry.
    let staged: Vec<&str> =
        res["wip"]["staged"]["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert_eq!(staged, ["a.txt", "b.txt", "new.txt"]);
    assert!(res["journal"]["undo"].is_null(), "{res}");
    unstage(&api, id, &r, &["a.txt", "new.txt", "b.txt"], &[]).await.unwrap();
    assert_eq!(cached_names(&r), "");
    assert_eq!(r.git(&["status", "--porcelain"]), " M a.txt\n D b.txt\n?? new.txt");
}

#[tokio::test]
async fn unstaging_a_rename_takes_both_paths() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.git(&["mv", "a.txt", "renamed.txt"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    unstage(&api, id, &r, &["renamed.txt"], &["a.txt"]).await.unwrap();
    assert_eq!(cached_names(&r), "", "both sides of the rename left the index");
}

/// An image format change (shot.png → shot.webp) is one renamed row in either list (diff.rs):
/// its two halves stage together, and unstage together with the old path.
#[tokio::test]
async fn an_image_format_change_stages_and_unstages_as_one_row() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write_bytes("img/shot.png", b"\x89PNG\r\n\x1a\n\0png-bytes");
    r.git(&["add", "img/shot.png"]);
    r.git(&["commit", "-q", "-m", "png"]);
    std::fs::remove_file(r.path().join("img/shot.png")).unwrap();
    r.write_bytes("img/shot.webp", b"RIFF\0\0\0\0WEBP\0webp-bytes");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let rows = |list: &Value| {
        list["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                format!(
                    "{} {} {}",
                    f["status"].as_str().unwrap(),
                    f["oldPath"].as_str().unwrap_or("-"),
                    f["path"].as_str().unwrap()
                )
            })
            .collect::<Vec<_>>()
    };
    let res = stage(&api, id, &r, &["img/shot.webp", "img/shot.png"]).await.unwrap();
    assert_eq!(cached_names(&r), "D\timg/shot.png\nA\timg/shot.webp", "git stages a delete and an add");
    assert_eq!(rows(&res["wip"]["staged"]), ["R img/shot.png img/shot.webp"]);
    assert!(rows(&res["wip"]["unstaged"]).is_empty());
    let res = unstage(&api, id, &r, &["img/shot.webp"], &["img/shot.png"]).await.unwrap();
    assert_eq!(cached_names(&r), "");
    assert_eq!(rows(&res["wip"]["unstaged"]), ["R img/shot.png img/shot.webp"]);
}

#[tokio::test]
async fn stage_all_and_unstage_all() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("a.txt", "a2\n");
    r.write("dir/n.txt", "n\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    call(&api, "stageAll", json!({ "repo": id, "worktree": wt(r.path()) })).await.unwrap();
    assert_eq!(cached_names(&r), "M\ta.txt\nA\tdir/n.txt");
    call(&api, "unstageAll", json!({ "repo": id, "worktree": wt(r.path()) })).await.unwrap();
    assert_eq!(cached_names(&r), "");
}

/// An unborn HEAD unstages with `rm --cached` (with `-f`), never touching the file.
#[tokio::test]
async fn unborn_unstage_removes_from_the_index_only() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    r.write("a.txt", "a\n");
    r.git(&["add", "a.txt"]);
    r.write("a.txt", "a edited since\n");
    r.write("b.txt", "b\n");
    r.git(&["add", "b.txt"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    unstage(&api, id, &r, &["a.txt"], &[]).await.unwrap();
    assert_eq!(r.git(&["ls-files"]), "b.txt");
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "a edited since\n");
    call(&api, "unstageAll", json!({ "repo": id, "worktree": wt(r.path()) })).await.unwrap();
    assert_eq!(r.git(&["ls-files"]), "");
    // An empty index: Unstage all is a no-op, not git's "did not match".
    call(&api, "unstageAll", json!({ "repo": id, "worktree": wt(r.path()) })).await.unwrap();
}

#[tokio::test]
async fn staging_a_path_that_no_longer_exists_is_stale() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let err = stage(&api, id, &r, &["vanished.txt"]).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Stale, "{err:?}");
    assert_eq!(err.message, "vanished.txt changed since it was shown");
    assert_eq!(halves(&r), (String::new(), String::new()));
}

/// Pathspecs are literal, so a glob never widens.
#[cfg(unix)] // file names Windows forbids (*, ?, :, newlines)
#[tokio::test]
async fn awkward_paths_stage_and_unstage_literally() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let names = ["sp ace.txt", "-dash.txt", "*.txt", "[a].txt", "é.txt"];
    for n in names {
        r.write(n, "x\n");
    }
    r.write("b.txt", "matched by a glob\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    stage(&api, id, &r, &["*.txt"]).await.unwrap();
    assert_eq!(r.git(&["diff", "--cached", "--name-only", "-z"]), "*.txt\0", "only the file named *.txt");
    stage(&api, id, &r, &names).await.unwrap();
    let staged = r.git(&["-c", "core.quotepath=false", "diff", "--cached", "--name-only"]);
    for n in names {
        assert!(staged.lines().any(|l| l == n), "{n} in {staged}");
    }
    assert!(!staged.lines().any(|l| l == "b.txt"));
    unstage(&api, id, &r, &names, &[]).await.unwrap();
    assert_eq!(cached_names(&r), "");
}

/// Staging runs while a merge is stopped on conflicts.
#[tokio::test]
async fn stage_runs_during_a_merge() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    crate::testing::fixtures::wip_conflict(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    stage(&api, id, &r, &["side.txt"]).await.unwrap();
    assert_eq!(r.git(&["diff", "--cached", "--name-only", "--", "side.txt"]), "side.txt");
}

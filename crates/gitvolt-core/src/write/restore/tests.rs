use crate::api::Api;
use crate::error::{ErrorDetail, GbError, GbErrorKind};
use crate::testing::TestRepo;
use crate::testing::state::RepoState;
use crate::write::test_support::{api, call, journal_step, open, repo, wt};
use serde_json::{Value, json};

async fn restore(api: &Api, id: u32, r: &TestRepo, sha: &str, path: &str, confirm: bool) -> Result<Value, GbError> {
    call(
        api,
        "restoreFile",
        json!({ "repo": id, "worktree": wt(r.path()), "sha": sha, "path": path, "confirm": confirm }),
    )
    .await
}
fn read(r: &TestRepo, p: &str) -> String {
    std::fs::read_to_string(r.path().join(p)).unwrap()
}
/// `repo()` (a.txt "a\n", commit "one") plus "two" (a.txt "a two\n"): the sha of "one".
fn two_versions() -> (TestRepo, String) {
    let r = repo();
    let one = r.git(&["rev-parse", "HEAD"]);
    r.write("a.txt", "a two\n");
    r.git(&["commit", "-qam", "two"]);
    (r, one)
}

#[tokio::test]
async fn restoring_an_older_version_round_trips_and_leaves_the_index() {
    let data = tempfile::tempdir().unwrap();
    let (r, one) = two_versions();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let before = RepoState::capture(&r);
    let res = restore(&api, id, &r, &one, "a.txt", false).await.unwrap();
    assert_eq!(res["journal"]["undo"]["label"], format!("restore a.txt from {}", &one[..7]));
    assert_eq!(read(&r, "a.txt"), "a\n");
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "", "the index is untouched");
    assert_eq!(r.git(&["status", "--porcelain"]), " M a.txt", "unstaged");
    let after = RepoState::capture(&r);
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(RepoState::capture(&r), before);
    journal_step(&api, id, r.path(), "redo").await.unwrap();
    assert_eq!(RepoState::capture(&r), after);
}

/// "Click again to replace your changes to <path>".
#[tokio::test]
async fn restoring_over_local_changes_asks_then_undo_brings_them_back() {
    let data = tempfile::tempdir().unwrap();
    let (r, one) = two_versions();
    r.write("a.txt", "my edit\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let err = restore(&api, id, &r, &one, "a.txt", false).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::DirtyWorktree);
    assert!(matches!(&err.detail, Some(ErrorDetail::RestoreOverChanges { path }) if &**path == "a.txt"), "{err:?}");
    assert_eq!(read(&r, "a.txt"), "my edit\n", "nothing written before the answer");
    let dirty = RepoState::capture(&r);
    restore(&api, id, &r, &one, "a.txt", true).await.unwrap();
    assert_eq!(read(&r, "a.txt"), "a\n");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(RepoState::capture(&r), dirty, "the edit is back, byte for byte");
    journal_step(&api, id, r.path(), "redo").await.unwrap();
    assert_eq!(read(&r, "a.txt"), "a\n");
}

/// A staged-only change isn't asked about, and stays staged.
#[tokio::test]
async fn a_staged_only_change_is_not_asked_about_and_stays_staged() {
    let data = tempfile::tempdir().unwrap();
    let (r, one) = two_versions();
    r.write("a.txt", "staged\n");
    r.git(&["add", "a.txt"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    restore(&api, id, &r, &one, "a.txt", false).await.unwrap();
    assert_eq!(r.git(&["show", ":a.txt"]), "staged");
    assert_eq!(read(&r, "a.txt"), "a\n");
}

/// A file absent at that commit offers "Delete <path>".
#[tokio::test]
async fn a_path_the_commit_lacks_is_deleted_and_undo_restores_it() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let one = r.git(&["rev-parse", "HEAD"]);
    r.write("b.txt", "b\n");
    r.git(&["add", "b.txt"]);
    r.git(&["commit", "-qm", "add b"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = restore(&api, id, &r, &one, "b.txt", false).await.unwrap();
    assert_eq!(res["journal"]["undo"]["label"], format!("delete b.txt (as in {})", &one[..7]));
    assert!(!r.path().join("b.txt").exists());
    assert_eq!(r.git(&["status", "--porcelain"]), " D b.txt");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(read(&r, "b.txt"), "b\n");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

#[tokio::test]
async fn an_untracked_file_where_the_commit_has_none_asks_then_is_deleted() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let one = r.git(&["rev-parse", "HEAD"]);
    r.write("n.txt", "new\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    assert_eq!(restore(&api, id, &r, &one, "n.txt", false).await.unwrap_err().kind, GbErrorKind::DirtyWorktree);
    restore(&api, id, &r, &one, "n.txt", true).await.unwrap();
    assert!(!r.path().join("n.txt").exists());
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(read(&r, "n.txt"), "new\n");
}

#[tokio::test]
async fn a_file_gone_since_comes_back_and_undo_removes_it_again() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("b.txt", "b\n");
    r.git(&["add", "b.txt"]);
    r.git(&["commit", "-qm", "add b"]);
    let with_b = r.git(&["rev-parse", "HEAD"]);
    r.git(&["rm", "-q", "b.txt"]);
    r.git(&["commit", "-qm", "drop b"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    restore(&api, id, &r, &with_b, "b.txt", false).await.unwrap();
    assert_eq!(read(&r, "b.txt"), "b\n");
    assert_eq!(r.git(&["status", "--porcelain"]), "?? b.txt");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert!(!r.path().join("b.txt").exists());
    journal_step(&api, id, r.path(), "redo").await.unwrap();
    assert_eq!(read(&r, "b.txt"), "b\n");
}

#[tokio::test]
async fn nothing_to_delete_a_directory_and_a_bad_sha_are_refused() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("d/x.txt", "x\n");
    r.git(&["add", "d/x.txt"]);
    r.git(&["commit", "-qm", "d"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    assert_eq!(restore(&api, id, &r, &head, "nope.txt", false).await.unwrap_err().kind, GbErrorKind::InvalidInput);
    assert_eq!(restore(&api, id, &r, &head, "d", false).await.unwrap_err().kind, GbErrorKind::InvalidInput);
    assert_eq!(restore(&api, id, &r, "HEAD", "a.txt", false).await.unwrap_err().kind, GbErrorKind::InvalidInput);
    assert_eq!(restore(&api, id, &r, &head, "../a.txt", false).await.unwrap_err().kind, GbErrorKind::InvalidInput);
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

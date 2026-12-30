use crate::api::Api;
use crate::error::GbErrorKind;
use crate::testing::TestRepo;
use crate::testing::state::RepoState;
use crate::write::test_support::{api, call, journal_step, open, repo, wt};
use serde_json::{Value, json};
use std::collections::BTreeMap;

async fn discard(api: &Api, id: u32, r: &TestRepo, scope: Value) -> Result<Value, crate::error::GbError> {
    call(api, "discard", json!({ "repo": id, "worktree": wt(r.path()), "scope": scope })).await
}

/// Every worktree file's full mode: 120000 for a symlink, else 100000 | its permission bits
/// (`RepoState` holds the bytes, not the modes).
fn modes(r: &TestRepo) -> BTreeMap<String, u32> {
    fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut BTreeMap<String, u32>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.file_name().is_some_and(|n| n == ".git") {
                continue;
            }
            let m = std::fs::symlink_metadata(&p).unwrap();
            if m.is_dir() {
                walk(root, &p, out);
            } else {
                let mode = if m.file_type().is_symlink() {
                    0o120000
                } else {
                    0o100000 | (crate::platform::fs::mode(&m) & 0o7777)
                };
                out.insert(p.strip_prefix(root).unwrap().display().to_string(), mode);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(r.path(), r.path(), &mut out);
    out
}

fn state(r: &TestRepo) -> (RepoState, BTreeMap<String, u32>) {
    (RepoState::capture(r), modes(r))
}

/// After undo everything equals its value before; after redo, after. Modes too.
async fn round_trip(api: &Api, id: u32, r: &TestRepo, scope: Value, label: &str) {
    let before = state(r);
    let res = discard(api, id, r, scope).await.unwrap();
    assert_eq!(res["journal"]["undo"]["label"], label);
    let after = state(r);
    assert_ne!(before, after);
    journal_step(api, id, r.path(), "undo").await.unwrap();
    assert_eq!(state(r), before, "undo restores the state before");
    journal_step(api, id, r.path(), "redo").await.unwrap();
    assert_eq!(state(r), after, "redo restores the state after");
}

fn dirty() -> TestRepo {
    let r = repo();
    r.write("b.txt", "b\n");
    r.git(&["add", "b.txt"]);
    r.git(&["commit", "-q", "-m", "b"]);
    r.write("a.txt", "a staged\n");
    r.git(&["add", "a.txt"]);
    r.write("a.txt", "a staged then edited\n");
    r.write("b.txt", "b edited\n");
    r.write("new.txt", "untracked\n");
    r.write("dir/n1.txt", "u1\n");
    r.write("dir/n2.txt", "u2\n");
    r.write("added.txt", "staged new\n");
    r.git(&["add", "added.txt"]);
    r
}

fn chmod(r: &TestRepo, path: &str, mode: u32) {
    crate::platform::fs::set_mode(r.path().join(path), mode).unwrap();
}

#[tokio::test]
async fn discarding_files_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = dirty();
    let api = api(data.path());
    let id = open(&api, &r).await;
    round_trip(&api, id, &r, json!({ "kind": "paths", "paths": ["b.txt", "new.txt"] }), "discard 2 files").await;
    round_trip(&api, id, &r, json!({ "kind": "paths", "paths": ["a.txt"] }), "discard a.txt").await;
    // The staged half stays: only the worktree change of a.txt went.
    assert_eq!(r.git(&["show", ":a.txt"]), "a staged");
}

/// A folder row's directory is expanded to its files before the snapshot.
#[tokio::test]
async fn a_directory_is_discarded_as_its_files() {
    let data = tempfile::tempdir().unwrap();
    let r = dirty();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = discard(&api, id, &r, json!({ "kind": "paths", "paths": ["dir"] })).await.unwrap();
    assert_eq!(res["journal"]["undo"]["label"], "discard 2 files");
    assert!(!r.path().join("dir/n1.txt").exists() && !r.path().join("dir/n2.txt").exists());
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("dir/n2.txt")).unwrap(), "u2\n");
}

/// An image format change's row (shot.png → shot.webp, diff.rs) discards both halves: the
/// old file comes back, the new one goes, and the journal undoes and redoes it.
#[tokio::test]
async fn discarding_an_image_format_change_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write_bytes("img/shot.png", b"\x89PNG\r\n\x1a\n\0png-bytes");
    r.git(&["add", "img/shot.png"]);
    r.git(&["commit", "-q", "-m", "png"]);
    std::fs::remove_file(r.path().join("img/shot.png")).unwrap();
    r.write_bytes("img/shot.webp", b"RIFF\0\0\0\0WEBP\0webp-bytes");
    let api = api(data.path());
    let id = open(&api, &r).await;
    round_trip(&api, id, &r, json!({ "kind": "paths", "paths": ["img/shot.webp", "img/shot.png"] }), "discard 2 files")
        .await;
    assert_eq!(r.git(&["status", "--porcelain"]), "", "after the redo: the old image is back and the new one gone");
}

#[tokio::test]
async fn discarding_unstaged_round_trips_and_keeps_the_staged_half() {
    let data = tempfile::tempdir().unwrap();
    let r = dirty();
    let api = api(data.path());
    let id = open(&api, &r).await;
    round_trip(&api, id, &r, json!({ "kind": "unstaged" }), "discard unstaged changes").await;
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    journal_step(&api, id, r.path(), "redo").await.unwrap();
    assert_eq!(r.git(&["status", "--porcelain"]), "M  a.txt\nA  added.txt");
}

#[tokio::test]
async fn discarding_all_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = dirty();
    let api = api(data.path());
    let id = open(&api, &r).await;
    round_trip(&api, id, &r, json!({ "kind": "all" }), "discard all changes").await;
    assert_eq!(r.git(&["status", "--porcelain"]), "", "after redo: clean");
}

/// Discard all with the files the user confirmed. A changed file outside them
/// refuses it, nothing touched; the same request sent again once it ran discards nothing.
#[tokio::test]
async fn discard_all_never_takes_more_than_was_confirmed() {
    let data = tempfile::tempdir().unwrap();
    let r = dirty();
    r.git(&["mv", "b.txt", "moved.txt"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let shown = ["a.txt", "added.txt", "moved.txt", "b.txt", "new.txt", "dir/n1.txt", "dir/n2.txt"];
    let scope = json!({ "kind": "all", "confirmed": shown });
    // A file that changed after the confirm.
    r.write("late.txt", "typed after the confirm\n");
    let before = state(&r);
    let err = discard(&api, id, &r, scope.clone()).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Stale, "{err:?}");
    assert!(err.message.contains("late.txt"), "{}", err.message);
    assert_eq!(state(&r), before, "nothing was touched");
    std::fs::remove_file(r.path().join("late.txt")).unwrap();
    discard(&api, id, &r, scope.clone()).await.unwrap();
    assert_eq!(r.git(&["status", "--porcelain", "--untracked-files=all"]), "");
    // Sent again (a second click while the first ran), now over a new change: refused.
    r.write("late.txt", "new\n");
    assert_eq!(discard(&api, id, &r, scope).await.unwrap_err().kind, GbErrorKind::Stale);
    assert!(r.path().join("late.txt").exists());
}

#[tokio::test]
async fn discarding_all_in_an_unborn_repo_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    r.write("s.txt", "staged\n");
    r.git(&["add", "s.txt"]);
    r.write("u.txt", "untracked\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    round_trip(&api, id, &r, json!({ "kind": "all" }), "discard all changes").await;
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

#[tokio::test]
async fn discard_all_is_refused_during_a_merge() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    crate::testing::fixtures::wip_conflict(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let err = discard(&api, id, &r, json!({ "kind": "all" })).await.unwrap_err();
    assert_eq!(err.kind, crate::error::GbErrorKind::InProgress);
    // A per-file discard is allowed in the conflict state.
    discard(&api, id, &r, json!({ "kind": "paths", "paths": ["side.txt"] })).await.unwrap();
}

fn base(r: &TestRepo, path: &str) -> Value {
    serde_json::to_value(crate::hunks::base_of(r.path(), path).unwrap()).unwrap()
}

fn thirty(changed: &[usize]) -> String {
    (1..=30).map(|i| if changed.contains(&i) { format!("L{i} changed\n") } else { format!("L{i}\n") }).collect()
}

#[tokio::test]
async fn discarding_a_hunk_and_lines_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("f.txt", &thirty(&[]));
    r.git(&["add", "f.txt"]);
    r.git(&["commit", "-q", "-m", "f"]);
    r.write("f.txt", &thirty(&[3, 20]));
    let api = api(data.path());
    let id = open(&api, &r).await;
    let scope = json!({ "kind": "patch", "path": "f.txt", "selection": { "kind": "hunks", "hunks": [0] }, "base": base(&r, "f.txt") });
    round_trip(&api, id, &r, scope, "discard a hunk in f.txt").await;
    assert_eq!(std::fs::read_to_string(r.path().join("f.txt")).unwrap(), thirty(&[20]));
    let scope = json!({ "kind": "patch", "path": "f.txt", "selection": { "kind": "lines", "old": [{ "start": 20, "end": 20 }], "new": [] }, "base": base(&r, "f.txt") });
    round_trip(&api, id, &r, scope, "discard 1 line in f.txt").await;
}

#[tokio::test]
async fn discarding_lines_of_an_untracked_file_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("n.txt", "one\ntwo\nthree\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let scope = json!({ "kind": "patch", "path": "n.txt", "selection": { "kind": "lines", "old": [], "new": [{ "start": 2, "end": 2 }] }, "base": base(&r, "n.txt") });
    round_trip(&api, id, &r, scope, "discard 1 line in n.txt").await;
    assert_eq!(std::fs::read_to_string(r.path().join("n.txt")).unwrap(), "one\nthree\n");
}

#[tokio::test]
async fn crlf_discard_lines_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.git(&["config", "core.autocrlf", "true"]);
    r.write("w.txt", "a\r\nb\r\nc\r\n");
    r.git(&["add", "w.txt"]);
    r.git(&["commit", "-q", "-m", "w"]);
    r.write("w.txt", "a\r\nB\r\nc\r\nd\r\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let scope = json!({ "kind": "patch", "path": "w.txt", "selection": { "kind": "lines", "old": [{ "start": 2, "end": 2 }], "new": [{ "start": 2, "end": 2 }] }, "base": base(&r, "w.txt") });
    round_trip(&api, id, &r, scope, "discard 2 lines in w.txt").await;
    assert_eq!(std::fs::read(r.path().join("w.txt")).unwrap(), b"a\r\nb\r\nc\r\nd\r\n", "CRLF kept by the smudge");
}

/// Discard-lines through a clean/smudge filter.
#[tokio::test]
async fn a_filtered_file_discards_lines_through_its_filter() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.git(&["config", "filter.up.clean", "tr a-z A-Z"]);
    r.git(&["config", "filter.up.smudge", "tr A-Z a-z"]);
    r.write(".gitattributes", "*.up filter=up\n");
    r.write("x.up", "one\ntwo\n");
    r.git(&["add", ".gitattributes", "x.up"]);
    r.git(&["commit", "-q", "-m", "x"]);
    r.write("x.up", "one\ntwo\nthree\nfour\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let scope = json!({ "kind": "patch", "path": "x.up", "selection": { "kind": "lines", "old": [], "new": [{ "start": 4, "end": 4 }] }, "base": base(&r, "x.up") });
    round_trip(&api, id, &r, scope, "discard 1 line in x.up").await;
    assert_eq!(
        std::fs::read_to_string(r.path().join("x.up")).unwrap(),
        "one\ntwo\nthree\n",
        "smudged back to lower case"
    );
}

#[tokio::test]
async fn a_stale_patch_discard_changes_nothing() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("a.txt", "a\nmore\n");
    let shown = base(&r, "a.txt");
    r.write("a.txt", "a\nmore\nand more\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let before = RepoState::capture(&r);
    let err = discard(
        &api,
        id,
        &r,
        json!({ "kind": "patch", "path": "a.txt", "selection": { "kind": "hunks", "hunks": [0] }, "base": shown }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind, crate::error::GbErrorKind::Stale);
    assert_eq!(RepoState::capture(&r), before);
    let j = call(&api, "journalState", json!({ "repo": id, "worktree": wt(r.path()) })).await.unwrap();
    assert!(j["undo"].is_null(), "an unchanged failure leaves no entry: {j}");
}

#[cfg(unix)] // file names Windows forbids (*, ?, :, newlines)
#[tokio::test]
async fn awkward_paths_discard_literally() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    for n in ["sp ace.txt", "-dash.txt", "*.txt", "é.txt"] {
        r.write(n, "x\n");
    }
    r.write("keep.txt", "a glob must not reach me\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    discard(&api, id, &r, json!({ "kind": "paths", "paths": ["*.txt", "sp ace.txt", "-dash.txt", "é.txt"] }))
        .await
        .unwrap();
    assert!(r.path().join("keep.txt").exists());
    assert!(!r.path().join("*.txt").exists() && !r.path().join("-dash.txt").exists());
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert!(r.path().join("é.txt").exists() && r.path().join("*.txt").exists());
}

/// Hunk and line staging round-trip through staging undo.
#[tokio::test]
async fn hunk_and_line_staging_round_trip_through_staging_undo() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("f.txt", &thirty(&[]));
    r.git(&["add", "f.txt"]);
    r.git(&["commit", "-q", "-m", "f"]);
    r.write("f.txt", &thirty(&[3, 20]));
    let api = api(data.path());
    let id = open(&api, &r).await;
    for selection in [
        json!({ "kind": "hunks", "hunks": [1] }),
        json!({ "kind": "lines", "old": [{ "start": 3, "end": 3 }], "new": [] }),
    ] {
        let before = RepoState::capture(&r);
        call(&api, "stagePatch", json!({ "repo": id, "worktree": wt(r.path()), "path": "f.txt", "staged": false, "selection": selection, "base": base(&r, "f.txt") })).await.unwrap();
        let after = RepoState::capture(&r);
        call(&api, "stagingUndo", json!({ "repo": id, "worktree": wt(r.path()) })).await.unwrap();
        assert_eq!(RepoState::capture(&r), before);
        call(&api, "stagingRedo", json!({ "repo": id, "worktree": wt(r.path()) })).await.unwrap();
        assert_eq!(RepoState::capture(&r), after);
        call(&api, "stagingUndo", json!({ "repo": id, "worktree": wt(r.path()) })).await.unwrap();
    }
}

// --- Collisions, modes and what a snapshot can't carry ---

/// A folder now stands where a tracked file was deleted: restoring the file removes the
/// folder, ignored files and all. Every one is counted, snapshotted and comes back.
#[tokio::test]
async fn a_folder_where_a_deleted_file_comes_back_is_snapshotted() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("d", "tracked d\n");
    r.git(&["add", "d"]);
    r.git(&["commit", "-q", "-m", "d"]);
    std::fs::remove_file(r.path().join("d")).unwrap();
    r.write("d/u.txt", "untracked inside\n");
    r.write("d/deep/i.log", "ignored inside\n");
    std::fs::write(r.path().join(".git/info/exclude"), "*.log\n").unwrap();
    chmod(&r, "d/u.txt", 0o755);
    let api = api(data.path());
    let id = open(&api, &r).await;
    round_trip(&api, id, &r, json!({ "kind": "paths", "paths": ["d"] }), "discard 3 files").await;
    assert_eq!(std::fs::read_to_string(r.path().join("d")).unwrap(), "tracked d\n");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("d/deep/i.log")).unwrap(), "ignored inside\n");
}

/// A file stands where a deleted file's folder must be: git unlinks it. It's counted and
/// snapshotted, and the index (a/b, deleted in the worktree) comes back as it was.
#[tokio::test]
async fn a_file_where_a_folder_must_be_is_snapshotted() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("a/b.txt", "tracked a/b\n");
    r.git(&["add", "a/b.txt"]);
    r.git(&["commit", "-q", "-m", "a/b"]);
    std::fs::remove_dir_all(r.path().join("a")).unwrap();
    r.write("a", "an ignored file in the way\n");
    std::fs::write(r.path().join(".git/info/exclude"), "/a\n").unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    round_trip(&api, id, &r, json!({ "kind": "paths", "paths": ["a/b.txt"] }), "discard 2 files").await;
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("a")).unwrap(), "an ignored file in the way\n");
    assert_eq!(r.git(&["status", "--porcelain"]), " D a/b.txt");
}

/// Discard all over a staged deletion with a folder in its place: the folder's files are
/// snapshotted, and Undo brings the deletion back staged (the path stays in the snapshot).
#[tokio::test]
async fn discard_all_over_a_staged_deletion_with_a_folder_in_its_place_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("x", "tracked x\n");
    r.git(&["add", "x"]);
    r.git(&["commit", "-q", "-m", "x"]);
    r.git(&["rm", "-q", "x"]);
    r.write("x/inner.txt", "untracked inside\n");
    r.write("x/more.txt", "more\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let before = r.git(&["status", "--porcelain"]);
    round_trip(&api, id, &r, json!({ "kind": "all" }), "discard all changes").await;
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["status", "--porcelain"]), before, "the deletion is staged again");
}

/// Discard all over a staged rename with a new file at its source: HEAD's file overwrites
/// it, and Undo brings back both the rename and the new file's bytes.
#[tokio::test]
async fn discard_all_over_a_rename_with_a_new_file_at_its_source_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("old.txt", "renamed content\nline two\nline three\n");
    r.git(&["add", "old.txt"]);
    r.git(&["commit", "-q", "-m", "old"]);
    r.git(&["mv", "old.txt", "new.txt"]);
    r.write("old.txt", "a different file at the source\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let before = r.git(&["status", "--porcelain"]);
    round_trip(&api, id, &r, json!({ "kind": "all" }), "discard all changes").await;
    assert_eq!(std::fs::read_to_string(r.path().join("old.txt")).unwrap(), "renamed content\nline two\nline three\n");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["status", "--porcelain"]), before);
}

/// An ignored file at a HEAD path the index doesn't have (a staged deletion): Discard all
/// writes HEAD's file over it, and Undo brings back its bytes and the staged deletion.
#[tokio::test]
async fn discard_all_over_an_ignored_file_at_a_staged_deletion_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("gone.log", "tracked\n");
    r.git(&["add", "gone.log"]);
    r.git(&["commit", "-q", "-m", "log"]);
    r.git(&["rm", "-q", "gone.log"]);
    r.write("gone.log", "ignored now\n");
    std::fs::write(r.path().join(".git/info/exclude"), "*.log\n").unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let before = r.git(&["status", "--porcelain"]);
    round_trip(&api, id, &r, json!({ "kind": "all" }), "discard all changes").await;
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("gone.log")).unwrap(), "ignored now\n");
    assert_eq!(r.git(&["status", "--porcelain"]), before);
}

/// A separate repository is never deleted: named, it's refused; under Discard unstaged, left.
#[tokio::test]
async fn a_separate_repository_is_never_deleted() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let sub = TestRepo::new();
    sub.commit("inside");
    let nested = r.path().join("sub");
    std::fs::rename(sub.path(), &nested).unwrap();
    r.write("loose.txt", "untracked\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let err = discard(&api, id, &r, json!({ "kind": "paths", "paths": ["sub"] })).await.unwrap_err();
    assert_eq!(err.kind, crate::error::GbErrorKind::InvalidInput, "{}", err.message);
    discard(&api, id, &r, json!({ "kind": "unstaged" })).await.unwrap();
    assert!(nested.join(".git").exists() && !r.path().join("loose.txt").exists());
    std::fs::rename(&nested, sub.path()).unwrap();
}

/// Modes: an executable untracked file, an unstaged chmod and a 0600 file all come back.
#[cfg(unix)] // permission bits (Windows has none; git keeps the executable bit in the index)
#[tokio::test]
async fn modes_round_trip() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("tool.sh", "#!/bin/sh\n");
    chmod(&r, "tool.sh", 0o755);
    chmod(&r, "a.txt", 0o755);
    r.write("secret.txt", "private\n");
    chmod(&r, "secret.txt", 0o600);
    let api = api(data.path());
    let id = open(&api, &r).await;
    round_trip(
        &api,
        id,
        &r,
        json!({ "kind": "paths", "paths": ["tool.sh", "a.txt", "secret.txt"] }),
        "discard 3 files",
    )
    .await;
    assert_eq!(modes(&r)["a.txt"] & 0o111, 0, "the chmod is discarded");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(
        (modes(&r)["secret.txt"], modes(&r)["tool.sh"], modes(&r)["a.txt"]),
        (0o100600, 0o100755, 0o100755),
        "full modes come back"
    );
}

/// With `core.fileMode=false` git keeps no exec bit, but the snapshot's own record does.
#[cfg(unix)] // permission bits (Windows has none; git keeps the executable bit in the index)
#[tokio::test]
async fn modes_round_trip_without_core_filemode() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.git(&["config", "core.fileMode", "false"]);
    r.write("tool.sh", "#!/bin/sh\n");
    chmod(&r, "tool.sh", 0o755);
    r.write("a.txt", "edited\n");
    chmod(&r, "a.txt", 0o600);
    let api = api(data.path());
    let id = open(&api, &r).await;
    round_trip(&api, id, &r, json!({ "kind": "paths", "paths": ["tool.sh", "a.txt"] }), "discard 2 files").await;
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!((modes(&r)["tool.sh"], modes(&r)["a.txt"]), (0o100755, 0o100600));
}

/// A hunk discard keeps the file's permissions exactly, even with `core.fileMode=false`.
#[cfg(unix)] // permission bits (Windows has none; git keeps the executable bit in the index)
#[tokio::test]
async fn a_hunk_discard_keeps_the_files_permissions() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.git(&["config", "core.fileMode", "false"]);
    r.write("f.txt", &thirty(&[]));
    r.git(&["add", "f.txt"]);
    r.git(&["commit", "-q", "-m", "f"]);
    r.write("f.txt", &thirty(&[3, 20]));
    chmod(&r, "f.txt", 0o750);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let scope = json!({ "kind": "patch", "path": "f.txt", "selection": { "kind": "hunks", "hunks": [1] }, "base": base(&r, "f.txt") });
    round_trip(&api, id, &r, scope, "discard a hunk in f.txt").await;
    assert_eq!(std::fs::read_to_string(r.path().join("f.txt")).unwrap(), thirty(&[3]));
    assert_eq!(modes(&r)["f.txt"], 0o100750, "exactly the file's permissions");
}

/// With `core.fileMode` on, an executable file's hunk discard round-trips with its mode.
#[cfg(unix)] // permission bits (Windows has none; git keeps the executable bit in the index)
#[tokio::test]
async fn an_executable_files_hunk_discard_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("f.sh", &thirty(&[]));
    chmod(&r, "f.sh", 0o755);
    r.git(&["add", "f.sh"]);
    r.git(&["commit", "-q", "-m", "f"]);
    r.write("f.sh", &thirty(&[3, 20]));
    let api = api(data.path());
    let id = open(&api, &r).await;
    let scope = json!({ "kind": "patch", "path": "f.sh", "selection": { "kind": "hunks", "hunks": [0] }, "base": base(&r, "f.sh") });
    round_trip(&api, id, &r, scope, "discard a hunk in f.sh").await;
    assert_eq!(modes(&r)["f.sh"] & 0o100, 0o100);
}

/// Discard all in an unborn repository deletes a staged file even when it's ignored.
#[tokio::test]
async fn discard_all_unborn_deletes_an_ignored_staged_file() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    r.write("build.log", "forced in\n");
    r.git(&["add", "-f", "build.log"]);
    std::fs::write(r.path().join(".git/info/exclude"), "*.log\n").unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    round_trip(&api, id, &r, json!({ "kind": "all" }), "discard all changes").await;
    assert!(!r.path().join("build.log").exists());
}

/// A path that's gone (or only staged) since the list was drawn is Stale; nothing is kept.
#[tokio::test]
async fn a_path_gone_since_it_was_shown_is_stale() {
    let data = tempfile::tempdir().unwrap();
    let r = dirty();
    let api = api(data.path());
    let id = open(&api, &r).await;
    for p in ["nope.txt", "added.txt"] {
        let err = discard(&api, id, &r, json!({ "kind": "paths", "paths": [p] })).await.unwrap_err();
        assert_eq!(err.kind, crate::error::GbErrorKind::Stale, "{p}");
    }
    let j = call(&api, "journalState", json!({ "repo": id, "worktree": wt(r.path()) })).await.unwrap();
    assert!(j["undo"].is_null(), "{j}");
}

/// An intent-to-add file (`add -N`): a snapshot can't carry the mark (it degrades to an
/// untracked file), so every discard that would touch one is refused; nothing changes.
#[tokio::test]
async fn an_intent_to_add_file_is_refused() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("n.txt", "content\nmore\n");
    r.git(&["add", "-N", "n.txt"]);
    r.write("a.txt", "edited\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let before = RepoState::capture(&r);
    let patch = json!({ "kind": "patch", "path": "n.txt", "selection": { "kind": "hunks", "hunks": [0] }, "base": base(&r, "n.txt") });
    for scope in
        [json!({ "kind": "paths", "paths": ["n.txt"] }), patch, json!({ "kind": "unstaged" }), json!({ "kind": "all" })]
    {
        let err = discard(&api, id, &r, scope.clone()).await.unwrap_err();
        assert_eq!(err.kind, crate::error::GbErrorKind::InvalidInput, "{scope}: {}", err.message);
        assert!(err.message.contains("n.txt"), "{}", err.message);
    }
    assert_eq!(RepoState::capture(&r), before);
    // A discard that doesn't touch it runs.
    discard(&api, id, &r, json!({ "kind": "paths", "paths": ["a.txt"] })).await.unwrap();
}

/// A tracked file inside an ignored folder discards and comes back like any other.
#[tokio::test]
async fn a_tracked_file_in_an_ignored_folder_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("build/t.txt", "t\n");
    r.git(&["add", "build/t.txt"]);
    r.git(&["commit", "-q", "-m", "t"]);
    std::fs::write(r.path().join(".git/info/exclude"), "/build\n").unwrap();
    r.write("build/t.txt", "changed\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    round_trip(&api, id, &r, json!({ "kind": "paths", "paths": ["build/t.txt"] }), "discard build/t.txt").await;
}

// --- Refusals, submodules and undo guards ---

/// A repository with one commit of `file` at `dir`, made with plain git.
fn make_repo(dir: &std::path::Path, file: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let g = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .envs(crate::testing::isolated_git_env())
            .args(["-c", "user.name=x", "-c", "user.email=x@x", "-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    g(&["init", "-q", "-b", "main"]);
    std::fs::write(dir.join(file), "inner content\n").unwrap();
    g(&["add", "."]);
    g(&["commit", "-q", "-m", "inner"]);
}

/// A repository standing where a tracked file was deleted (` T d`), with a
/// `.git` folder or a `.git` file, is never wiped: every scope refuses, nothing changes.
#[tokio::test]
async fn a_repository_where_a_deleted_file_was_is_refused() {
    for gitfile in [false, true] {
        for scope in
            [json!({ "kind": "paths", "paths": ["d"] }), json!({ "kind": "unstaged" }), json!({ "kind": "all" })]
        {
            let data = tempfile::tempdir().unwrap();
            let r = repo();
            r.write("d", "tracked d\n");
            r.git(&["add", "d"]);
            r.git(&["commit", "-q", "-m", "d"]);
            std::fs::remove_file(r.path().join("d")).unwrap();
            let ext = tempfile::tempdir().unwrap();
            if gitfile {
                make_repo(&ext.path().join("x"), "e.txt");
                std::fs::create_dir_all(r.path().join("d")).unwrap();
                std::fs::write(r.path().join("d/.git"), format!("gitdir: {}\n", ext.path().join("x/.git").display()))
                    .unwrap();
                std::fs::write(r.path().join("d/e.txt"), "uncommitted work in d\n").unwrap();
            } else {
                make_repo(&r.path().join("d"), "e.txt");
                std::fs::write(r.path().join("d/wip.txt"), "uncommitted work in d\n").unwrap();
            }
            let api = api(data.path());
            let id = open(&api, &r).await;
            let before = RepoState::capture(&r);
            let err = discard(&api, id, &r, scope.clone()).await.unwrap_err();
            assert_eq!(
                (err.kind, err.message.as_str()),
                (crate::error::GbErrorKind::InvalidInput, "d is a repository in the way: move it first"),
                "gitfile={gitfile} {scope}"
            );
            assert!(r.path().join("d/.git").exists() && r.path().join("d/e.txt").exists(), "gitfile={gitfile} {scope}");
            assert_eq!(RepoState::capture(&r), before, "gitfile={gitfile} {scope}");
        }
    }
}

/// A dirty submodule beside an ordinary edit. Discard unstaged and all
/// run (no false "garbage-collected"), never touch inside the submodule, and round-trip.
#[tokio::test]
async fn a_dirty_submodule_beside_an_edit_discards_and_round_trips() {
    for scope in ["unstaged", "all"] {
        let data = tempfile::tempdir().unwrap();
        let r = repo();
        make_repo(&r.path().join("emb"), "e.txt");
        r.git(&["add", "emb"]);
        r.git(&["commit", "-q", "-m", "emb"]);
        std::fs::write(r.path().join("emb/e.txt"), "dirty inside\n").unwrap();
        r.write("a.txt", "edited\n");
        let api = api(data.path());
        let id = open(&api, &r).await;
        let label = if scope == "all" { "discard all changes" } else { "discard unstaged changes" };
        round_trip(&api, id, &r, json!({ "kind": scope }), label).await;
        assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "a\n", "{scope}");
        assert_eq!(
            std::fs::read_to_string(r.path().join("emb/e.txt")).unwrap(),
            "dirty inside\n",
            "{scope}: never inside"
        );
    }
    // Named alone, the submodule's row says why nothing can be discarded there.
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    make_repo(&r.path().join("emb"), "e.txt");
    r.git(&["add", "emb"]);
    r.git(&["commit", "-q", "-m", "emb"]);
    std::fs::write(r.path().join("emb/e.txt"), "dirty inside\n").unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let err = discard(&api, id, &r, json!({ "kind": "paths", "paths": ["emb"] })).await.unwrap_err();
    assert_eq!(err.message, "emb is a submodule: discard its changes inside it");
}

/// Discard all over a staged submodule deletion, its folder kept: the gitlink
/// comes back in the index, the folder is never touched.
#[tokio::test]
async fn discard_all_over_a_staged_submodule_deletion_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    make_repo(&r.path().join("emb"), "e.txt");
    r.git(&["add", "emb"]);
    r.git(&["commit", "-q", "-m", "emb"]);
    r.git(&["rm", "-q", "--cached", "emb"]);
    std::fs::write(r.path().join("emb/new.txt"), "new inside\n").unwrap();
    r.write("a.txt", "edited\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    round_trip(&api, id, &r, json!({ "kind": "all" }), "discard all changes").await;
    assert!(r.path().join("emb/.git").exists() && r.path().join("emb/new.txt").exists());
    assert_eq!(r.git(&["ls-files", "-s", "emb"]).split(' ').next(), Some("160000"), "the gitlink is back");
}

/// A tracked folder replaced by a symlink is refused in words; the
/// folder it points at is untouched.
#[cfg(unix)] // symlinks (Windows: privileges, and core.symlinks=false there)
#[tokio::test]
async fn a_folder_replaced_by_a_symlink_is_refused() {
    for unborn in [false, true] {
        for scope in [json!({ "kind": "paths", "paths": ["s/f.txt"] }), json!({ "kind": "all" })] {
            if unborn && scope["kind"] == "paths" {
                continue;
            }
            let data = tempfile::tempdir().unwrap();
            let r = if unborn { TestRepo::new() } else { repo() };
            r.write("s/f.txt", "tracked f\n");
            r.git(&["add", "s/f.txt"]);
            if !unborn {
                r.git(&["commit", "-q", "-m", "s"]);
            }
            std::fs::remove_dir_all(r.path().join("s")).unwrap();
            let ext = tempfile::tempdir().unwrap();
            std::fs::write(ext.path().join("f.txt"), "OUTSIDE\n").unwrap();
            std::os::unix::fs::symlink(ext.path(), r.path().join("s")).unwrap();
            let api = api(data.path());
            let id = open(&api, &r).await;
            let err = discard(&api, id, &r, scope.clone()).await.unwrap_err();
            assert_eq!(
                err.message, "s is a symbolic link where a folder of s/f.txt was: move it first",
                "unborn={unborn} {scope}"
            );
            assert_eq!(std::fs::read_to_string(ext.path().join("f.txt")).unwrap(), "OUTSIDE\n");
        }
    }
}

/// HEAD moved outside since the discard. Undo asks (HEAD's moved-ref prompt)
/// and changes nothing; "Undo anyway" with HEAD as shown restores the snapshot.
#[tokio::test]
async fn undo_after_head_moved_asks_then_undo_anyway_restores() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("a.txt", "a edited\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    discard(&api, id, &r, json!({ "kind": "all" })).await.unwrap();
    r.write("b.txt", "committed outside\n");
    r.git(&["add", "b.txt"]);
    r.git(&["commit", "-q", "-m", "outside"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    let before = RepoState::capture(&r);
    let asked = journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(asked["outcome"]["status"], "moved", "{asked}");
    assert_eq!(
        (asked["outcome"]["refs"][0]["name"].as_str(), asked["outcome"]["refs"][0]["actual"].as_str()),
        (Some("HEAD"), Some(head.as_str()))
    );
    // HEAD stays where it is; the prompt never says the undo moves it.
    assert_eq!(
        (asked["outcome"]["refs"][0]["target"].as_str(), asked["outcome"]["refs"][0]["stays"].as_bool()),
        (Some(head.as_str()), Some(true))
    );
    assert_eq!(RepoState::capture(&r), before, "asking changes nothing");
    let state = call(&api, "journalState", json!({ "repo": id, "worktree": wt(r.path()) })).await.unwrap();
    let entry = state["undo"]["entry"].as_u64().unwrap();
    let shown = asked["outcome"]["refs"][0]["actual"].clone();
    call(&api, "undo", json!({ "repo": id, "worktree": wt(r.path()), "entry": entry, "confirm": { "HEAD": shown } }))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "a edited\n", "undone anyway");
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head, "HEAD itself never moves");
}

/// A branch switch at the same commit is shown by branch (never "it's at X,
/// not X"), and "Undo anyway" with the branch as shown restores over it, HEAD unmoved.
#[tokio::test]
async fn undo_after_a_branch_switch_asks_by_branch() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("a.txt", "a edited\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    discard(&api, id, &r, json!({ "kind": "all" })).await.unwrap();
    r.git(&["switch", "-q", "-c", "feature"]);
    let asked = journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(asked["outcome"]["status"], "moved", "{asked}");
    let m = &asked["outcome"]["refs"][0];
    assert_eq!(
        (m["expected"].as_str(), m["actual"].as_str(), m["target"].as_str(), m["stays"].as_bool()),
        (Some("refs/heads/main"), Some("refs/heads/feature"), Some("refs/heads/feature"), Some(true))
    );
    let entry =
        call(&api, "journalState", json!({ "repo": id, "worktree": wt(r.path()) })).await.unwrap()["undo"]["entry"]
            .clone();
    let done = call(
        &api,
        "undo",
        json!({ "repo": id, "worktree": wt(r.path()), "entry": entry, "confirm": { "HEAD": m["actual"] } }),
    )
    .await
    .unwrap();
    assert_eq!(done["outcome"]["status"], "done", "{done}");
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "a edited\n");
    assert_eq!(r.git(&["rev-parse", "--symbolic-full-name", "HEAD"]), "refs/heads/feature", "HEAD stays");
}

/// The label is counted under the lock, from what `plan` found.
#[tokio::test]
async fn the_label_counts_what_plan_found() {
    use crate::write::WriteIntent;
    let data = tempfile::tempdir().unwrap();
    let r = dirty();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let h = api.handle(id).unwrap();
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    let d = super::Discard {
        scope: super::DiscardScope::Paths { paths: vec!["dir".into()] },
        label: std::sync::Mutex::new("discard dir".into()),
        targets: std::sync::Mutex::new(None),
    };
    let before = crate::write::Before { head: Default::default(), refs: Default::default(), in_progress: None };
    let pre = crate::write::Pre { api: &api, h: &h, root: &root, expect: &Default::default(), before: &before };
    d.plan(&pre).await.unwrap();
    assert_eq!(d.label(), "discard 2 files");
}

/// 1.5.0 report (a one-file discard took seconds in a large repository): its git commands
/// read only that file's status, and no snapshot builds a temp index of the whole tree. The
/// one full status left is the fresh lists the answer carries.
#[tokio::test]
async fn a_file_discard_costs_what_the_file_does() {
    let data = tempfile::tempdir().unwrap();
    let r = dirty();
    // The lists after it end in a diff of git's, with counts only git gives (`diff::counts`).
    r.git(&["config", "diff.algorithm", "patience"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let skip = api.cli.log().entries().len();
    round_trip(&api, id, &r, json!({ "kind": "paths", "paths": ["b.txt"] }), "discard b.txt").await;
    let entries = api.cli.log().entries();
    let ran: Vec<String> = entries[skip..].iter().map(|e| e.args.join(" ")).collect();
    let discard = &ran[..ran.iter().position(|a| a.contains("diff ")).expect("the lists after it")];
    assert!(discard.iter().all(|a| !a.contains("read-tree") && !a.contains("write-tree")), "{discard:#?}");
    let statuses: Vec<&String> = discard.iter().filter(|a| a.starts_with("status")).collect();
    assert_eq!(statuses.iter().filter(|a| !a.contains(" -- ")).count(), 1, "{statuses:#?}");
}

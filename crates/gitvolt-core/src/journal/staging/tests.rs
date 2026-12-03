use super::*;
use crate::api::Api;
use crate::testing::TestRepo;
use crate::testing::state::RepoState;
use crate::write::test_intents::{self, TestIntent};
use crate::write::test_support::{api, call, open, repo, wt};
use crate::write::types::Expect;
use serde_json::{Value, json};

fn step(label: &str, n: usize) -> StagingStep {
    StagingStep {
        label: label.into(),
        head: None,
        change: Change::Tree { before: format!("b{n}"), after: format!("a{n}"), ita_before: vec![], ita_after: vec![] },
    }
}

#[test]
fn the_log_keeps_the_last_100_steps_and_a_new_step_clears_redo() {
    let mut log = StagingLog::default();
    for n in 0..=STAGING_CAP {
        log.record(step("stage a.txt", n));
    }
    assert_eq!(log.undo.len(), STAGING_CAP);
    assert_eq!(log.undo[0], step("stage a.txt", 1), "the oldest went first");
    log.shift(true);
    assert_eq!(log.state(None).redo.as_deref(), Some("stage a.txt"));
    log.record(step("unstage a.txt", 200));
    assert!(log.redo.is_empty());
    assert_eq!(
        log.state(Some(CONFLICTED_OFF)),
        crate::write::types::StagingUndoState { undo: None, redo: None, off: Some(CONFLICTED_OFF.into()) }
    );
}

/// A worktree only looked at keeps no log, and past the cap the least recently used goes.
#[test]
fn only_worktrees_with_history_keep_a_log_and_at_most_the_cap() {
    let logs = StagingLogs::default();
    let root = |n: usize| PathBuf::from(format!("/wt/{n}"));
    logs.with(&root(0), |l| l.state(None));
    assert_eq!(logs.len(), 0, "nothing to undo: no log");
    for n in 0..=STAGING_LOGS_CAP {
        logs.with(&root(n), |l| l.record(step("stage a.txt", n)));
        if n == 5 {
            // Worktree 0 used again: it's not the least recent any more.
            logs.with(&root(0), |l| l.undo.len());
        }
    }
    assert_eq!(logs.len(), STAGING_LOGS_CAP);
    assert_eq!(logs.with(&root(0), |l| l.undo.len()), 1, "used recently: kept");
    assert_eq!(logs.with(&root(1), |l| l.undo.len()), 0, "the least recently used went");
    // Emptied (its undo cleared): gone.
    logs.with(&root(2), StagingLog::clear);
    assert_eq!(logs.len(), STAGING_LOGS_CAP - 1);
}

async fn req(api: &Api, method: &str, id: u32, r: &TestRepo) -> Result<Value, crate::error::GbError> {
    call(api, method, json!({ "repo": id, "worktree": wt(r.path()), "paths": ["a.txt"] })).await
}

async fn staging(api: &Api, method: &str, id: u32, r: &TestRepo) -> Result<Value, crate::error::GbError> {
    call(api, method, json!({ "repo": id, "worktree": wt(r.path()) })).await
}

/// The index tree equals `before` after undo and `after` after redo; worktree bytes untouched.
#[tokio::test]
async fn a_file_stage_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("a.txt", "a2\n");
    r.write("b.txt", "untracked\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let before = RepoState::capture(&r);
    let res = req(&api, "stage", id, &r).await.unwrap();
    assert_eq!(res["staging"]["undo"], "stage a.txt");
    let after = RepoState::capture(&r);
    let res = staging(&api, "stagingUndo", id, &r).await.unwrap();
    assert_eq!(RepoState::capture(&r), before);
    assert_eq!(res["staging"]["redo"], "stage a.txt");
    assert!(res["journal"]["undo"].is_null(), "not in the main journal");
    staging(&api, "stagingRedo", id, &r).await.unwrap();
    assert_eq!(RepoState::capture(&r), after);
}

#[tokio::test]
async fn stage_all_and_unstage_all_round_trip() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("a.txt", "a2\n");
    r.write("dir/n.txt", "n\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let s0 = RepoState::capture(&r);
    staging(&api, "stageAll", id, &r).await.unwrap();
    let s1 = RepoState::capture(&r);
    let res = staging(&api, "unstageAll", id, &r).await.unwrap();
    assert_eq!(res["staging"]["undo"], "unstage all");
    staging(&api, "stagingUndo", id, &r).await.unwrap();
    assert_eq!(RepoState::capture(&r), s1);
    let res = staging(&api, "stagingUndo", id, &r).await.unwrap();
    assert_eq!(RepoState::capture(&r), s0);
    assert_eq!(res["staging"]["redo"], "stage all");
}

/// Intent-to-add entries aren't in trees; the step puts them back.
#[tokio::test]
async fn intent_to_add_paths_come_back() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("a.txt", "a2\n");
    r.write("n.txt", "intent\n");
    r.git(&["add", "-N", "n.txt"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    req(&api, "stage", id, &r).await.unwrap();
    staging(&api, "stagingUndo", id, &r).await.unwrap();
    let status = r.git(&["status", "--porcelain"]);
    assert!(status.lines().any(|l| l == " A n.txt"), "{status}");
    assert!(status.lines().any(|l| l == " M a.txt"), "{status}");
}

#[tokio::test]
async fn conflicted_entries_turn_staging_undo_off() {
    let data = tempfile::tempdir().unwrap();
    let r = TestRepo::new();
    crate::testing::fixtures::wip_conflict(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res =
        call(&api, "stage", json!({ "repo": id, "worktree": wt(r.path()), "paths": ["side.txt"] })).await.unwrap();
    assert_eq!(res["staging"]["off"], CONFLICTED_OFF);
    assert!(res["staging"]["undo"].is_null());
    assert!(staging(&api, "stagingUndo", id, &r).await.is_err());
    let state = staging(&api, "stagingState", id, &r).await.unwrap();
    assert_eq!(state["off"], CONFLICTED_OFF);
}

#[tokio::test]
async fn an_outside_git_add_is_detected_and_clears_the_log() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("a.txt", "a2\n");
    r.write("b.txt", "b\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    req(&api, "stage", id, &r).await.unwrap();
    r.git(&["add", "b.txt"]);
    let err = staging(&api, "stagingUndo", id, &r).await.unwrap_err();
    assert_eq!(err.kind, crate::error::GbErrorKind::Stale);
    assert_eq!(err.message, OUTSIDE);
    assert!(staging(&api, "stagingState", id, &r).await.unwrap()["undo"].is_null());
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "a.txt\nb.txt", "nothing was read back");
}

/// A commit in a terminal leaves the index tree as it was, but HEAD moved.
#[tokio::test]
async fn an_outside_commit_clears_the_staging_log() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("a.txt", "a2\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    req(&api, "stage", id, &r).await.unwrap();
    r.git(&["commit", "-q", "-m", "outside"]);
    let err = staging(&api, "stagingUndo", id, &r).await.unwrap_err();
    assert_eq!(err.message, OUTSIDE);
    assert_eq!(r.git(&["diff", "--cached"]), "", "the index wasn't touched");
}

/// Commit and checkout clear the log (any write whose `staging()` is `Clear`).
#[tokio::test]
async fn a_commit_and_a_checkout_clear_the_log() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.git(&["branch", "side"]);
    r.write("a.txt", "a2\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    req(&api, "stage", id, &r).await.unwrap();
    let res = test_intents::run(
        &api,
        id,
        &wt(r.path()),
        Expect::default(),
        TestIntent::Commit { message: "c".into(), allow_empty: false },
    )
    .await
    .unwrap();
    assert!(res["staging"]["undo"].is_null(), "{res}");
    r.write("a.txt", "a3\n");
    req(&api, "stage", id, &r).await.unwrap();
    r.git(&["commit", "-q", "-m", "c2"]);
    let res = test_intents::run(
        &api,
        id,
        &wt(r.path()),
        Expect::default(),
        TestIntent::Switch { branch: "side".into(), confirm: Default::default(), create: false },
    )
    .await
    .unwrap();
    assert!(res["staging"]["undo"].is_null(), "{res}");
}

// --- resolutions are staging steps ---

/// `fixtures::conflicts` merged into main, stopped on a.txt (text), logo.bin (binary) and
/// gone.txt (deleted on main, modified on feature/x).
async fn merging() -> (TestRepo, Api, u32, tempfile::TempDir) {
    let r = TestRepo::new();
    crate::testing::fixtures::conflicts(&r);
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    test_intents::run(&api, id, &wt(r.path()), Expect::default(), TestIntent::MergeStop { target: "feature/x".into() })
        .await
        .unwrap();
    (r, api, id, data)
}

async fn resolve(
    api: &Api,
    id: u32,
    r: &TestRepo,
    path: &str,
    resolution: Value,
) -> Result<Value, crate::error::GbError> {
    call(api, "resolveFile", json!({ "repo": id, "worktree": wt(r.path()), "path": path, "resolution": resolution }))
        .await
}

/// The path's index entries (`ls-files -s`, every stage), and its file's bytes and mode.
fn path_state(r: &TestRepo, path: &str) -> (String, Option<(Vec<u8>, u32)>) {
    let file = r.path().join(path);
    let disk = std::fs::symlink_metadata(&file)
        .ok()
        .map(|m| (std::fs::read(&file).unwrap(), crate::platform::fs::mode(&m) & 0o7777));
    (r.git(&["ls-files", "-s", "--", path]), disk)
}

fn unmerged(r: &TestRepo) -> String {
    r.git(&["diff", "--name-only", "--diff-filter=U"])
}

/// Take incoming, then Undo: stages 1/2/3, the marker file and its exec bit come back byte
/// for byte; Redo puts the resolution back as it was.
#[tokio::test]
async fn take_incoming_then_undo_restores_the_conflict_byte_exact() {
    let (r, api, id, _data) = merging().await;
    crate::platform::fs::set_mode(r.path().join("a.txt"), 0o755).unwrap();
    let conflicted = path_state(&r, "a.txt");
    assert_eq!(conflicted.0.lines().count(), 3, "{}", conflicted.0);
    assert!(String::from_utf8_lossy(&conflicted.1.as_ref().unwrap().0).contains("<<<<<<<"));
    let res = resolve(&api, id, &r, "a.txt", json!({ "kind": "incoming" })).await.unwrap();
    assert_eq!(res["staging"]["undo"], "resolve a.txt with incoming", "{res}");
    assert!(res["staging"]["off"].is_null(), "other files are still conflicted, but this one can be undone");
    assert!(res["journal"]["undo"].is_null(), "not in the main journal");
    let resolved = path_state(&r, "a.txt");
    assert!(resolved.0.starts_with("100644 ") && resolved.0.contains(" 0\t"), "{}", resolved.0);
    let res = staging(&api, "stagingUndo", id, &r).await.unwrap();
    assert_eq!(path_state(&r, "a.txt"), conflicted);
    assert!(unmerged(&r).lines().any(|l| l == "a.txt"), "back in Conflicted");
    assert_eq!(res["staging"]["redo"], "resolve a.txt with incoming");
    assert!(res["staging"]["off"].is_null());
    staging(&api, "stagingRedo", id, &r).await.unwrap();
    assert_eq!(path_state(&r, "a.txt"), resolved);
}

/// The merge tool's save (Text), then Undo: the marker file comes back over the saved text.
#[tokio::test]
async fn a_merge_tool_save_is_undone() {
    let (r, api, id, _data) = merging().await;
    let conflicted = path_state(&r, "a.txt");
    let base = call(&api, "conflictFile", json!({ "repo": id, "worktree": wt(r.path()), "path": "a.txt" }))
        .await
        .unwrap()["base"]
        .clone();
    let res = call(&api, "resolveFile", json!({ "repo": id, "worktree": wt(r.path()), "path": "a.txt", "resolution": { "kind": "text", "text": "merged\n" }, "base": base })).await.unwrap();
    assert_eq!(res["staging"]["undo"], "resolve a.txt");
    staging(&api, "stagingUndo", id, &r).await.unwrap();
    assert_eq!(path_state(&r, "a.txt"), conflicted);
}

/// Mark resolved after a hand edit: Undo brings the stages back and keeps the hand edit.
#[tokio::test]
async fn mark_resolved_after_a_hand_edit_then_undo() {
    let (r, api, id, _data) = merging().await;
    r.write("a.txt", "fixed by hand\n");
    let edited = path_state(&r, "a.txt");
    let res = resolve(&api, id, &r, "a.txt", json!({ "kind": "asIs" })).await.unwrap();
    assert_eq!(res["staging"]["undo"], "mark a.txt resolved");
    staging(&api, "stagingUndo", id, &r).await.unwrap();
    assert_eq!(path_state(&r, "a.txt"), edited);
    assert!(unmerged(&r).lines().any(|l| l == "a.txt"));
}

/// A folder's Mark resolved (`markResolved`): one question names every file with markers
/// left, and nothing is staged until it's answered; then one undo step takes them all back
/// (and one redo puts them back). A path no longer conflicted is left alone.
#[tokio::test]
async fn mark_resolved_on_several_files_asks_once_then_is_one_undo_step() {
    let (r, api, id, _data) = merging().await;
    let paths = json!(["a.txt", "gone.txt", "logo.bin", "clean.txt"]);
    let before: Vec<_> = ["a.txt", "gone.txt", "logo.bin"].iter().map(|p| path_state(&r, p)).collect();
    let err =
        call(&api, "markResolved", json!({ "repo": id, "worktree": wt(r.path()), "paths": paths })).await.unwrap_err();
    assert_eq!(err.kind, crate::error::GbErrorKind::Conflict);
    assert_eq!(err.message, "a.txt still has conflict markers");
    assert_eq!(serde_json::to_value(&err.detail).unwrap(), json!({ "kind": "markersRemainIn", "paths": ["a.txt"] }));
    assert_eq!(unmerged(&r), "a.txt\ngone.txt\nlogo.bin", "nothing staged");
    let res = call(
        &api,
        "markResolved",
        json!({ "repo": id, "worktree": wt(r.path()), "paths": paths, "confirmMarkers": true }),
    )
    .await
    .unwrap();
    assert_eq!(unmerged(&r), "");
    assert!(
        String::from_utf8_lossy(&path_state(&r, "a.txt").1.unwrap().0).contains("<<<<<<<"),
        "as it was, markers and all"
    );
    assert_eq!(res["staging"]["undo"], "mark 3 files resolved");
    let after: Vec<_> = ["a.txt", "gone.txt", "logo.bin"].iter().map(|p| path_state(&r, p)).collect();
    let res = staging(&api, "stagingUndo", id, &r).await.unwrap();
    assert_eq!(unmerged(&r), "a.txt\ngone.txt\nlogo.bin");
    assert_eq!(["a.txt", "gone.txt", "logo.bin"].iter().map(|p| path_state(&r, p)).collect::<Vec<_>>(), before);
    assert!(res["staging"]["undo"].is_null(), "{res}");
    assert_eq!(res["staging"]["redo"], "mark 3 files resolved");
    staging(&api, "stagingRedo", id, &r).await.unwrap();
    assert_eq!(["a.txt", "gone.txt", "logo.bin"].iter().map(|p| path_state(&r, p)).collect::<Vec<_>>(), after);
    staging(&api, "stagingUndo", id, &r).await.unwrap();
    // Without markers, no question.
    call(&api, "markResolved", json!({ "repo": id, "worktree": wt(r.path()), "paths": ["gone.txt", "logo.bin"] }))
        .await
        .unwrap();
    assert_eq!(unmerged(&r), "a.txt");
    let err =
        call(&api, "markResolved", json!({ "repo": id, "worktree": wt(r.path()), "paths": ["gone.txt", "logo.bin"] }))
            .await
            .unwrap_err();
    assert_eq!(err.kind, crate::error::GbErrorKind::Stale);
}

/// A folder's files: the step names their folder; one changed since refuses the whole undo,
/// touching none of them.
#[tokio::test]
async fn a_folders_resolve_is_named_by_it_and_undone_whole_or_not_at_all() {
    let r = TestRepo::new();
    r.commit("Base");
    r.switch_new("feature/x");
    for f in ["one", "two"] {
        r.write(&format!("gen/{f}.ts"), &format!("{f} incoming\n"));
    }
    r.git(&["add", "gen"]);
    r.git(&["commit", "-q", "-m", "Generated, incoming"]);
    r.switch("main");
    for f in ["one", "two"] {
        r.write(&format!("gen/{f}.ts"), &format!("{f} current\n"));
    }
    r.git(&["add", "gen"]);
    r.git(&["commit", "-q", "-m", "Generated, current"]);
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    test_intents::run(&api, id, &wt(r.path()), Expect::default(), TestIntent::MergeStop { target: "feature/x".into() })
        .await
        .unwrap();
    for f in ["one", "two"] {
        r.write(&format!("gen/{f}.ts"), &format!("{f} regenerated\n"));
    }
    let res = call(
        &api,
        "markResolved",
        json!({ "repo": id, "worktree": wt(r.path()), "paths": ["gen/one.ts", "gen/two.ts"] }),
    )
    .await
    .unwrap();
    assert_eq!(res["staging"]["undo"], "mark gen/ resolved (2 files)");
    r.write("gen/two.ts", "edited after\n");
    let one = path_state(&r, "gen/one.ts");
    let err = staging(&api, "stagingUndo", id, &r).await.unwrap_err();
    assert_eq!(err.message, "gen/two.ts changed since it was resolved; staging history was cleared.");
    assert_eq!(path_state(&r, "gen/one.ts"), one, "nothing was touched");
    assert_eq!(unmerged(&r), "");
}

/// A delete/modify conflict resolved by deleting the file, then Undo: the file and its
/// stages 1 and 3 are back.
#[tokio::test]
async fn a_delete_resolution_is_undone() {
    let (r, api, id, _data) = merging().await;
    let conflicted = path_state(&r, "gone.txt");
    assert!(conflicted.1.is_some());
    let res = resolve(&api, id, &r, "gone.txt", json!({ "kind": "delete" })).await.unwrap();
    assert_eq!(res["staging"]["undo"], "resolve gone.txt by deleting it");
    assert_eq!(path_state(&r, "gone.txt"), (String::new(), None));
    staging(&api, "stagingUndo", id, &r).await.unwrap();
    assert_eq!(path_state(&r, "gone.txt"), conflicted);
    staging(&api, "stagingRedo", id, &r).await.unwrap();
    assert_eq!(path_state(&r, "gone.txt"), (String::new(), None));
}

/// The file changed after the resolution: Undo refuses, touches nothing and clears the log.
#[tokio::test]
async fn undo_is_refused_when_the_file_changed_since() {
    let (r, api, id, _data) = merging().await;
    resolve(&api, id, &r, "a.txt", json!({ "kind": "incoming" })).await.unwrap();
    r.write("a.txt", "edited after\n");
    let edited = path_state(&r, "a.txt");
    let err = staging(&api, "stagingUndo", id, &r).await.unwrap_err();
    assert_eq!(err.kind, crate::error::GbErrorKind::Stale);
    assert_eq!(err.message, "a.txt changed since it was resolved; staging history was cleared.");
    assert_eq!(path_state(&r, "a.txt"), edited, "nothing was touched");
    assert!(staging(&api, "stagingState", id, &r).await.unwrap()["undo"].is_null());
}

/// Staging it again counts as a change too (the index side of the check).
#[tokio::test]
async fn undo_is_refused_when_the_resolved_file_was_restaged() {
    let (r, api, id, _data) = merging().await;
    resolve(&api, id, &r, "a.txt", json!({ "kind": "incoming" })).await.unwrap();
    r.write("a.txt", "edited after\n");
    req(&api, "stage", id, &r).await.unwrap();
    r.write("a.txt", "a\n");
    let err = staging(&api, "stagingUndo", id, &r).await.unwrap_err();
    assert_eq!(err.kind, crate::error::GbErrorKind::Stale);
}

/// The merge ended outside GitVolt (`git merge --abort` in a terminal): HEAD didn't move,
/// but the stop is gone, so Undo refuses.
#[tokio::test]
async fn undo_is_refused_once_the_merge_ended() {
    let (r, api, id, _data) = merging().await;
    resolve(&api, id, &r, "a.txt", json!({ "kind": "incoming" })).await.unwrap();
    r.git(&["merge", "--abort"]);
    let err = staging(&api, "stagingUndo", id, &r).await.unwrap_err();
    assert_eq!(err.message, RESOLVE_ENDED);
    assert_eq!(r.git(&["status", "--porcelain"]), "", "nothing was touched");
}

/// The file can't be written (a read-only folder): the undo fails before the index
/// is touched, both stay as they were, and the step stays for a retry.
#[cfg(unix)] // permission bits (a read-only folder, an unreadable file)
#[tokio::test]
async fn a_failed_file_write_leaves_the_index_and_the_file_as_they_were() {
    let (r, api, id, _data) = merging().await;
    let conflicted = path_state(&r, "a.txt");
    resolve(&api, id, &r, "a.txt", json!({ "kind": "incoming" })).await.unwrap();
    let resolved = path_state(&r, "a.txt");
    crate::platform::fs::set_mode(r.path(), 0o555).unwrap();
    let res = staging(&api, "stagingUndo", id, &r).await;
    crate::platform::fs::set_mode(r.path(), 0o755).unwrap();
    assert!(res.is_err(), "{res:?}");
    assert_eq!(path_state(&r, "a.txt"), resolved, "index and file untouched");
    staging(&api, "stagingUndo", id, &r).await.unwrap();
    assert_eq!(path_state(&r, "a.txt"), conflicted);
}

/// The kept copy was pruned (`git gc --prune=now`): refused up front, nothing touched.
#[tokio::test]
async fn a_pruned_copy_fails_before_anything_is_touched() {
    let (r, api, id, _data) = merging().await;
    resolve(&api, id, &r, "a.txt", json!({ "kind": "incoming" })).await.unwrap();
    let resolved = path_state(&r, "a.txt");
    r.git(&["gc", "-q", "--prune=now"]);
    let err = staging(&api, "stagingUndo", id, &r).await.unwrap_err();
    assert!(err.message.contains("is gone"), "{}", err.message);
    assert_eq!(path_state(&r, "a.txt"), resolved);
}

/// A file that can't be kept (unreadable) is still resolved, just not undoable.
#[cfg(unix)] // permission bits (a read-only folder, an unreadable file)
#[tokio::test]
async fn a_resolution_goes_ahead_when_its_file_cant_be_kept() {
    let (r, api, id, _data) = merging().await;
    crate::platform::fs::set_mode(r.path().join("gone.txt"), 0o000).unwrap();
    let res = call(&api, "resolveFile", json!({ "repo": id, "worktree": wt(r.path()), "path": "gone.txt", "resolution": { "kind": "delete" }, "confirmDiscard": true })).await.unwrap();
    assert!(res["staging"]["undo"].is_null(), "{res}");
    assert!(!unmerged(&r).lines().any(|l| l == "gone.txt"));
    assert!(!r.path().join("gone.txt").exists());
}

/// A symlink conflict: the link comes back (made under a temp name, renamed over).
#[cfg(unix)] // symlinks (Windows: privileges, and core.symlinks=false there)
#[tokio::test]
async fn a_symlink_resolution_is_undone() {
    let r = TestRepo::new();
    let link = |target: &str| {
        let p = r.path().join("link");
        let _ = std::fs::remove_file(&p);
        std::os::unix::fs::symlink(target, &p).unwrap();
    };
    link("a");
    r.git(&["add", "link"]);
    r.git(&["commit", "-q", "-m", "Base"]);
    r.switch_new("other");
    link("b");
    r.git(&["commit", "-q", "-am", "Other"]);
    r.switch("main");
    link("c");
    r.git(&["commit", "-q", "-am", "Main"]);
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    test_intents::run(&api, id, &wt(r.path()), Expect::default(), TestIntent::MergeStop { target: "other".into() })
        .await
        .unwrap();
    let state = || (r.git(&["ls-files", "-s", "--", "link"]), std::fs::read_link(r.path().join("link")).ok());
    let conflicted = state();
    assert_eq!(conflicted.0.lines().count(), 3, "{}", conflicted.0);
    resolve(&api, id, &r, "link", json!({ "kind": "incoming" })).await.unwrap();
    assert_eq!(state().1.as_deref(), Some(std::path::Path::new("b")));
    staging(&api, "stagingUndo", id, &r).await.unwrap();
    assert_eq!(state(), conflicted);
    let leftovers: Vec<_> = std::fs::read_dir(r.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with(".gitvolt-undo-"))
        .collect();
    assert!(leftovers.is_empty());
}

/// A folder on the way became a symlink: what's beyond it isn't the path, so the
/// redo (a removal) is refused and the file over there stays.
#[cfg(unix)] // symlinks (Windows: privileges, and core.symlinks=false there)
#[tokio::test]
async fn a_symlinked_folder_on_the_way_is_never_followed() {
    let r = TestRepo::new();
    r.write("d/x.txt", "base\n");
    r.git(&["add", "d/x.txt"]);
    r.git(&["commit", "-q", "-m", "Base"]);
    r.switch_new("other");
    r.write("d/x.txt", "theirs\n");
    r.git(&["commit", "-q", "-am", "Other"]);
    r.switch("main");
    r.write("d/x.txt", "ours\n");
    r.git(&["commit", "-q", "-am", "Main"]);
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    test_intents::run(&api, id, &wt(r.path()), Expect::default(), TestIntent::MergeStop { target: "other".into() })
        .await
        .unwrap();
    resolve(&api, id, &r, "d/x.txt", json!({ "kind": "delete" })).await.unwrap();
    staging(&api, "stagingUndo", id, &r).await.unwrap();
    let bytes = std::fs::read(r.path().join("d/x.txt")).unwrap();
    std::fs::rename(r.path().join("d"), r.path().join("e")).unwrap();
    std::os::unix::fs::symlink("e", r.path().join("d")).unwrap();
    let err = staging(&api, "stagingRedo", id, &r).await.unwrap_err();
    assert_eq!(err.kind, crate::error::GbErrorKind::Stale);
    assert_eq!(std::fs::read(r.path().join("e/x.txt")).unwrap(), bytes, "the file beyond the link stays");
}

/// Stage steps from before the conflict don't survive it; resolutions survive a stage of
/// another file meanwhile (they check their own path).
#[tokio::test]
async fn resolutions_outlive_unrecorded_stages_while_conflicted() {
    let (r, api, id, _data) = merging().await;
    let conflicted = path_state(&r, "a.txt");
    resolve(&api, id, &r, "a.txt", json!({ "kind": "current" })).await.unwrap();
    r.write("clean.txt", "edited\n");
    let res =
        call(&api, "stage", json!({ "repo": id, "worktree": wt(r.path()), "paths": ["clean.txt"] })).await.unwrap();
    assert_eq!(res["staging"]["undo"], "resolve a.txt with current", "{res}");
    staging(&api, "stagingUndo", id, &r).await.unwrap();
    assert_eq!(path_state(&r, "a.txt"), conflicted);
}

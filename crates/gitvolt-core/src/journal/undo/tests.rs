use super::*;
use crate::api::Request;
use crate::git::GitCli;
use crate::log::CommandLog;
use crate::testing::state::RepoState;
use crate::testing::{TestRepo, isolated_git_env};
use crate::write::test_intents::{self, TestIntent};
use crate::write::types::Confirm;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

fn api(data: &Path) -> Api {
    Api::new(GitCli::new(Arc::new(CommandLog::new(500))).with_env(isolated_git_env()), None)
        .with_data_dir(data.to_path_buf())
}

fn repo() -> TestRepo {
    let r = TestRepo::new();
    r.git(&["config", "user.name", "Ada Lovelace"]);
    r.git(&["config", "user.email", "ada@example.com"]);
    r.commit("one");
    r.commit("two");
    r
}

/// d.txt (8 lines); `other` changes its last line.
fn d_lines(last: Option<&str>) -> String {
    let mut s: String = (1..8).map(|i| format!("line {i}\n")).collect();
    s.push_str(&format!("{}\n", last.unwrap_or("line 8")));
    s
}

fn side_repo() -> TestRepo {
    let r = repo();
    r.write("d.txt", &d_lines(None));
    r.git(&["add", "d.txt"]);
    r.git(&["commit", "-q", "-m", "d"]);
    r.switch_new("other");
    r.write("d.txt", &d_lines(Some("other")));
    r.git(&["commit", "-q", "-am", "other edits d"]);
    r.switch("main");
    r
}

async fn open(api: &Api, r: &TestRepo) -> u32 {
    api.dispatch(Request::OpenRepo { path: r.path().display().to_string() }).await.unwrap()["id"].as_u64().unwrap()
        as u32
}

fn wt(r: &TestRepo) -> String {
    crate::platform::fs::canonicalize(r.path()).unwrap().display().to_string()
}

fn expect_ref(name: &str, oid: Option<&str>) -> Expect {
    Expect { head: None, refs: [(name.to_string(), oid.map(str::to_string))].into() }
}

/// Runs a journaled test intent; its entry id.
async fn op(api: &Api, id: u32, r: &TestRepo, expect: Expect, intent: TestIntent) -> u64 {
    let res = test_intents::run(api, id, &wt(r), expect, intent).await.unwrap();
    res["journal"]["undo"]["entry"].as_u64().expect("journaled")
}

async fn undo(
    api: &Api,
    id: u32,
    r: &TestRepo,
    entry: u64,
    confirm: Option<BTreeMap<String, Option<String>>>,
) -> Result<serde_json::Value, GbError> {
    api.dispatch(Request::Undo {
        repo: id,
        worktree: wt(r),
        entry,
        confirm,
        confirm_autostash: None,
        without_index: None,
        confirm_discard: None,
    })
    .await
}

async fn redo(api: &Api, id: u32, r: &TestRepo, entry: u64) -> Result<serde_json::Value, GbError> {
    api.dispatch(Request::Redo { repo: id, worktree: wt(r), entry, confirm_autostash: None, without_index: None }).await
}

async fn journal(api: &Api, id: u32, r: &TestRepo) -> serde_json::Value {
    api.dispatch(Request::JournalState { repo: id, worktree: wt(r) }).await.unwrap()
}

fn done(v: &serde_json::Value) -> bool {
    v["outcome"]["status"] == "done"
}

/// After undo, everything equals its value before the op; after redo, after it.
async fn round_trip(api: &Api, id: u32, r: &TestRepo, expect: Expect, intent: TestIntent) {
    let before = RepoState::capture(r);
    let entry = op(api, id, r, expect, intent).await;
    let after = RepoState::capture(r);
    assert_ne!(before, after, "the op changed something");
    assert!(done(&undo(api, id, r, entry, None).await.unwrap()));
    assert_eq!(RepoState::capture(r), before, "undo gives back the state before");
    assert!(done(&redo(api, id, r, entry).await.unwrap()));
    assert_eq!(RepoState::capture(r), after, "redo gives back the state after");
}

#[tokio::test]
async fn ref_creates_moves_and_deletes_round_trip() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let (c1, c2) = (r.git(&["rev-parse", "HEAD~1"]), r.git(&["rev-parse", "HEAD"]));
    round_trip(
        &api,
        id,
        &r,
        expect_ref("refs/heads/x", None),
        TestIntent::MoveRef { name: "refs/heads/x".into(), to: Some(c1.clone()) },
    )
    .await;
    round_trip(
        &api,
        id,
        &r,
        expect_ref("refs/heads/x", Some(&c1)),
        TestIntent::MoveRef { name: "refs/heads/x".into(), to: Some(c2.clone()) },
    )
    .await;
    round_trip(
        &api,
        id,
        &r,
        expect_ref("refs/heads/x", Some(&c2)),
        TestIntent::MoveRef { name: "refs/heads/x".into(), to: None },
    )
    .await;
}

/// Commit: the changes come back staged; redo replays the ref move, so no hook runs again.
#[tokio::test]
async fn a_commit_round_trips_and_redo_runs_no_hook() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("a.txt", "new\n");
    r.git(&["add", "a.txt"]);
    let count = r.root().join("post-commit-count");
    r.hook("post-commit", &format!("#!/bin/sh\necho x >> {}\n", crate::platform::fs::to_git_path(&count)));
    let api = api(data.path());
    let id = open(&api, &r).await;
    round_trip(&api, id, &r, Expect::default(), TestIntent::Commit { message: "Add a".into(), allow_empty: false })
        .await;
    assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 1);
}

#[tokio::test]
async fn a_discard_round_trips_through_both_snapshots() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("file_0.txt", "staged\n");
    r.git(&["add", "file_0.txt"]);
    r.write("file_0.txt", "staged then more\n");
    r.write("new.txt", "untracked\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    round_trip(
        &api,
        id,
        &r,
        Expect::default(),
        TestIntent::Discard { paths: vec!["file_0.txt".into(), "new.txt".into()] },
    )
    .await;
}

/// Rewind carries local changes that don't overlap (`read-tree -m -u`).
#[tokio::test]
async fn a_fast_forward_rewinds_and_keeps_unrelated_local_changes() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.switch_new("ahead");
    r.commit("three");
    r.switch("main");
    r.write("file_0.txt", "local change\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    round_trip(&api, id, &r, Expect::default(), TestIntent::FastForward { target: "ahead".into() }).await;
    assert_eq!(std::fs::read_to_string(r.path().join("file_0.txt")).unwrap(), "local change\n");
}

/// A file the fast-forward changed, saved since with the same bytes (only its
/// stat changed), doesn't block the undo, nor the redo after it.
#[tokio::test]
async fn a_stat_only_change_doesnt_block_a_rewind() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.switch_new("ahead");
    r.write("file_0.txt", "changed on ahead\n");
    r.git(&["commit", "-q", "-am", "change file_0"]);
    r.switch("main");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let entry = op(&api, id, &r, Expect::default(), TestIntent::FastForward { target: "ahead".into() }).await;
    let touch = || {
        let f = std::fs::File::options().write(true).open(r.path().join("file_0.txt")).unwrap();
        f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(86_400)).unwrap();
    };
    touch();
    assert!(done(&undo(&api, id, &r, entry, None).await.unwrap()), "a touch isn't a change");
    assert_eq!(r.git(&["rev-parse", "main"]), r.git(&["rev-parse", "ahead~1"]), "rewound");
    assert!(r.git(&["stash", "list"]).is_empty(), "nothing to stash");
    touch();
    assert!(done(&redo(&api, id, &r, entry).await.unwrap()));
    assert_eq!(std::fs::read_to_string(r.path().join("file_0.txt")).unwrap(), "changed on ahead\n");
}

/// An undo whose Rewind overlaps local changes autostashes them; one predicted to
/// conflict asks first, then keeps the stash with a banner.
#[tokio::test]
async fn a_rewind_over_overlapping_changes_autostashes_them() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.switch_new("ahead");
    r.commit("three"); // adds file_2.txt
    r.switch("main");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let entry = op(&api, id, &r, Expect::default(), TestIntent::FastForward { target: "ahead".into() }).await;
    r.write("file_2.txt", "edited after the fast-forward\n");
    let err = undo(&api, id, &r, entry, None).await.unwrap_err();
    assert_eq!(
        err.detail,
        Some(crate::error::ErrorDetail::AutostashConflict { paths: vec!["file_2.txt".into()], target: "main".into() }),
        "the undo deletes a file you changed: ask"
    );
    let res = api
        .dispatch(Request::Undo {
            repo: id,
            worktree: wt(&r),
            entry,
            confirm: None,
            confirm_autostash: Some(true),
            without_index: None,
            confirm_discard: None,
        })
        .await
        .unwrap();
    assert!(done(&res));
    assert_eq!(r.git(&["rev-parse", "main"]), r.git(&["rev-parse", "ahead~1"]), "rewound");
    assert!(r.git(&["stash", "list", "--format=%gs"]).contains("autostash before undo fast-forward to ahead"));
    assert_eq!(res["journal"]["banners"][0]["kind"], "autostashConflicts");
}

/// Restore: a file of P changed since the discard is autostashed, after the warning,
/// and only that path: an unrelated change keeps its bytes and mtime. git won't
/// apply the stash over the restored file, so it's kept, with its banner.
#[tokio::test]
async fn undoing_a_discard_autostashes_what_changed_since() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("file_0.txt", "dirty\n");
    r.write("file_1.txt", "unrelated\n");
    r.write("untracked.txt", "unrelated too\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let entry = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_0.txt".into()] }).await;
    r.write("file_0.txt", "edited after the discard\n");
    let mtime = |f: &str| std::fs::metadata(r.path().join(f)).unwrap().modified().unwrap();
    let (m1, m2) = (mtime("file_1.txt"), mtime("untracked.txt"));
    let err = undo(&api, id, &r, entry, None).await.unwrap_err();
    assert_eq!(
        err.detail,
        Some(crate::error::ErrorDetail::AutostashConflict {
            paths: vec!["file_0.txt".into()],
            target: "undo discard file_0.txt".into()
        })
    );
    let res = api
        .dispatch(Request::Undo {
            repo: id,
            worktree: wt(&r),
            entry,
            confirm: None,
            confirm_autostash: Some(true),
            without_index: None,
            confirm_discard: None,
        })
        .await
        .unwrap();
    assert!(done(&res));
    assert_eq!(r.git(&["stash", "list", "--format=%gs"]), "On main: autostash before undo discard file_0.txt");
    assert_eq!(
        r.git(&["stash", "show", "--include-untracked", "--name-only", "stash@{0}"]),
        "file_0.txt",
        "only the path the restore overwrites"
    );
    assert_eq!(res["journal"]["banners"][0]["kind"], "autostashRefused");
    assert_eq!(std::fs::read_to_string(r.path().join("file_0.txt")).unwrap(), "dirty\n", "the snapshot is back");
    assert_eq!((mtime("file_1.txt"), mtime("untracked.txt")), (m1, m2), "unrelated files untouched");
}

/// A discarded directory is snapshotted file by file, so a file edited inside
/// it after the discard is autostashed (and kept) by the undo, never overwritten.
#[tokio::test]
async fn undoing_a_directory_discard_stashes_a_file_edited_inside_it() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("dir/a.txt", "untracked a\n");
    r.write("dir/sub/b.txt", "untracked b\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let entry = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["dir".into()] }).await;
    assert!(!r.path().join("dir/a.txt").exists(), "discarded");
    r.write("dir/a.txt", "edited after the discard\n");
    let err = undo(&api, id, &r, entry, None).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Conflict, "the restore overwrites a file you changed: ask");
    let res = api
        .dispatch(Request::Undo {
            repo: id,
            worktree: wt(&r),
            entry,
            confirm: None,
            confirm_autostash: Some(true),
            without_index: None,
            confirm_discard: None,
        })
        .await
        .unwrap();
    assert!(done(&res));
    assert_eq!(
        r.git(&["stash", "show", "--include-untracked", "--name-only", "stash@{0}"]),
        "dir/a.txt",
        "only the edited file"
    );
    assert_eq!(r.git(&["show", "stash@{0}^3:dir/a.txt"]), "edited after the discard", "the edit is kept in the stash");
    assert_eq!(
        res["journal"]["banners"][0]["kind"], "autostashPartial",
        "git won't apply the stash over the restored file: it's kept, with its banner"
    );
    assert_eq!(std::fs::read_to_string(r.path().join("dir/a.txt")).unwrap(), "untracked a\n", "the snapshot is back");
    assert_eq!(std::fs::read_to_string(r.path().join("dir/sub/b.txt")).unwrap(), "untracked b\n");
}

/// A mode change made since counts as a change.
#[cfg(unix)] // permission bits (Windows has none; git keeps the executable bit in the index)
#[tokio::test]
async fn a_mode_change_since_a_discard_asks_first() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("file_0.txt", "dirty\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let entry = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_0.txt".into()] }).await;
    crate::platform::fs::set_mode(r.path().join("file_0.txt"), 0o755).unwrap();
    let err = undo(&api, id, &r, entry, None).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Conflict);
}

/// With `eol=crlf`, the worktree's CRLF bytes are what the snapshot holds once
/// cleaned: redo redoes the discard, with no autostash.
#[tokio::test]
async fn a_crlf_discard_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write(".gitattributes", "*.txt text eol=crlf\n");
    r.git(&["add", ".gitattributes"]);
    r.git(&["commit", "-q", "-m", "crlf"]);
    r.git(&["rm", "-q", "--cached", "-r", "."]);
    r.git(&["reset", "-q", "--hard"]);
    r.write("file_0.txt", "dirty\r\nlines\r\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    round_trip(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_0.txt".into()] }).await;
    assert_eq!(r.git(&["stash", "list"]), "");
}

/// An undo's own autostash is kept beside an older kept stash; both banners show.
#[tokio::test]
async fn an_undo_autostash_beside_another_kept_stash_keeps_both_banners() {
    let data = tempfile::tempdir().unwrap();
    let r = side_repo();
    r.write("d.txt", &d_lines(Some("mine")));
    r.git(&["add", "d.txt"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = test_intents::run(
        &api,
        id,
        &wt(&r),
        Expect::default(),
        TestIntent::Switch { branch: "other".into(), confirm: Confirm { autostash: true }, create: false },
    )
    .await
    .unwrap();
    assert_eq!(res["journal"]["banners"][0]["kind"], "autostashRefused");
    let entry = res["journal"]["undo"]["entry"].as_u64().unwrap();
    r.write("d.txt", &d_lines(Some("again")));
    let res = api
        .dispatch(Request::Undo {
            repo: id,
            worktree: wt(&r),
            entry,
            confirm: None,
            confirm_autostash: Some(true),
            without_index: None,
            confirm_discard: None,
        })
        .await
        .unwrap();
    assert!(done(&res));
    let kinds: Vec<&str> =
        res["journal"]["banners"].as_array().unwrap().iter().map(|b| b["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["autostashRefused", "autostashConflicts"]);
    assert_eq!(r.git(&["stash", "list", "--format=%gs"]).lines().count(), 2);
}

/// Undoing the op shifts it to redo, and a new op clears redo: the banner stays.
#[tokio::test]
async fn a_kept_banner_survives_an_undo_and_a_new_op() {
    let data = tempfile::tempdir().unwrap();
    let r = side_repo();
    let c1 = r.git(&["rev-parse", "HEAD~1"]);
    r.write("d.txt", &d_lines(Some("mine")));
    r.git(&["add", "d.txt"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = test_intents::run(
        &api,
        id,
        &wt(&r),
        Expect::default(),
        TestIntent::Switch { branch: "other".into(), confirm: Confirm { autostash: true }, create: false },
    )
    .await
    .unwrap();
    let entry = res["journal"]["undo"]["entry"].as_u64().unwrap();
    assert!(done(&undo(&api, id, &r, entry, None).await.unwrap()));
    op(
        &api,
        id,
        &r,
        expect_ref("refs/heads/n", None),
        TestIntent::MoveRef { name: "refs/heads/n".into(), to: Some(c1) },
    )
    .await;
    let state = journal(&api, id, &r).await;
    assert!(state["redo"].is_null());
    assert_eq!(state["banners"][0]["kind"], "autostashRefused");
}

/// A Switch undo whose overlap restores cleanly.
#[tokio::test]
async fn a_switch_undo_autostashes_on_overlap() {
    let data = tempfile::tempdir().unwrap();
    let r = side_repo();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let entry = op(
        &api,
        id,
        &r,
        Expect::default(),
        TestIntent::Switch { branch: "other".into(), confirm: Default::default(), create: false },
    )
    .await;
    let mut edited = d_lines(Some("other"));
    edited.replace_range(..5, "mine\n");
    r.write("d.txt", &edited);
    assert!(done(&undo(&api, id, &r, entry, None).await.unwrap()));
    assert_eq!(r.git(&["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    assert_eq!(std::fs::read_to_string(r.path().join("d.txt")).unwrap(), {
        let mut want = d_lines(None);
        want.replace_range(..5, "mine\n");
        want
    });
    assert_eq!(r.git(&["stash", "list"]), "");
}

/// HEAD switched outside GitVolt since: undoing the checkout asks first.
#[tokio::test]
async fn a_switch_undo_after_an_outside_switch_asks() {
    let data = tempfile::tempdir().unwrap();
    let r = side_repo();
    r.git(&["branch", "third"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let entry = op(
        &api,
        id,
        &r,
        Expect::default(),
        TestIntent::Switch { branch: "other".into(), confirm: Default::default(), create: false },
    )
    .await;
    r.switch("third");
    let asked = undo(&api, id, &r, entry, None).await.unwrap();
    assert_eq!(asked["outcome"]["status"], "moved");
    assert_eq!(
        (asked["outcome"]["refs"][0]["name"].as_str(), asked["outcome"]["refs"][0]["actual"].as_str()),
        (Some("HEAD"), Some("refs/heads/third"))
    );
    assert_eq!(r.git(&["rev-parse", "--abbrev-ref", "HEAD"]), "third");
    let shown: BTreeMap<String, Option<String>> = [("HEAD".to_string(), Some("refs/heads/third".to_string()))].into();
    assert!(done(&undo(&api, id, &r, entry, Some(shown)).await.unwrap()));
    assert_eq!(r.git(&["rev-parse", "--abbrev-ref", "HEAD"]), "main");
}

/// An ignored file the Restore would overwrite (the discard deleted it; it was
/// made again and ignored since) is stashed first, after the warning.
#[tokio::test]
async fn an_ignored_file_a_restore_overwrites_is_stashed_first() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("new.txt", "untracked, discarded\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let entry = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["new.txt".into()] }).await;
    r.write("new.txt", "made again, then ignored\n");
    std::fs::write(r.path().join(".git/info/exclude"), "new.txt\n").unwrap();
    let err = undo(&api, id, &r, entry, None).await.unwrap_err();
    assert_eq!(
        err.detail,
        Some(crate::error::ErrorDetail::AutostashConflict {
            paths: vec!["new.txt".into()],
            target: "undo discard new.txt".into()
        })
    );
    let res = api
        .dispatch(Request::Undo {
            repo: id,
            worktree: wt(&r),
            entry,
            confirm: None,
            confirm_autostash: Some(true),
            without_index: None,
            confirm_discard: None,
        })
        .await
        .unwrap();
    assert!(done(&res));
    assert_eq!(
        std::fs::read_to_string(r.path().join("new.txt")).unwrap(),
        "untracked, discarded\n",
        "the snapshot is back"
    );
    assert_eq!(r.git(&["show", "stash@{0}^3:new.txt"]), "made again, then ignored", "the ignored file is in the stash");
}

/// An undo of an entry that expired while it waited stashes nothing.
#[tokio::test]
async fn an_expired_undo_stashes_nothing() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("file_0.txt", "dirty\n");
    let now = Arc::new(AtomicI64::new(1_000));
    let clock = now.clone();
    let api = api(data.path()).with_clock(Arc::new(move || clock.load(Ordering::SeqCst)));
    let id = open(&api, &r).await;
    let entry = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_0.txt".into()] }).await;
    r.write("file_0.txt", "edited since\n");
    now.store(1_000 + crate::journal::SNAPSHOT_TTL_MS + 1, Ordering::SeqCst);
    let res = api
        .dispatch(Request::Undo {
            repo: id,
            worktree: wt(&r),
            entry,
            confirm: None,
            confirm_autostash: Some(true),
            without_index: None,
            confirm_discard: None,
        })
        .await;
    assert_eq!(res.unwrap_err().kind, GbErrorKind::Stale);
    assert_eq!(r.git(&["stash", "list"]), "");
    assert_eq!(std::fs::read_to_string(r.path().join("file_0.txt")).unwrap(), "edited since\n");
}

#[tokio::test]
async fn a_switch_round_trips() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.switch_new("side");
    r.commit("on side");
    r.switch("main");
    r.write("file_0.txt", "local, untouched by the switch\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    round_trip(
        &api,
        id,
        &r,
        Expect::default(),
        TestIntent::Switch { branch: "side".into(), confirm: Default::default(), create: false },
    )
    .await;
}

/// A branch that moved since asks first; "Undo anyway" uses the value it showed.
#[tokio::test]
async fn an_outside_move_asks_then_undo_anyway_uses_the_value_shown() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let (c1, c2) = (r.git(&["rev-parse", "HEAD~1"]), r.git(&["rev-parse", "HEAD"]));
    let api = api(data.path());
    let id = open(&api, &r).await;
    let entry = op(
        &api,
        id,
        &r,
        expect_ref("refs/heads/x", None),
        TestIntent::MoveRef { name: "refs/heads/x".into(), to: Some(c1.clone()) },
    )
    .await;
    r.git(&["update-ref", "refs/heads/x", &c2]);
    let before = RepoState::capture(&r);
    let asked = undo(&api, id, &r, entry, None).await.unwrap();
    assert_eq!(asked["outcome"]["status"], "moved");
    let m = &asked["outcome"]["refs"][0];
    assert_eq!(
        (m["name"].as_str(), m["expected"].as_str(), m["actual"].as_str(), m["target"].clone(), m["dropped"].as_u64()),
        (Some("refs/heads/x"), Some(c1.as_str()), Some(c2.as_str()), serde_json::Value::Null, Some(1))
    );
    assert_eq!(RepoState::capture(&r), before, "asking changes nothing");
    // The prompt showed c2; something moved it again meanwhile: RefMoved.
    r.git(&["update-ref", "refs/heads/x", &c1]);
    r.git(&["update-ref", "refs/heads/x", &c2]);
    let shown: BTreeMap<String, Option<String>> = [("refs/heads/x".to_string(), Some(c1.clone()))].into();
    assert_eq!(undo(&api, id, &r, entry, Some(shown)).await.unwrap_err().kind, GbErrorKind::RefMoved);
    let shown: BTreeMap<String, Option<String>> = [("refs/heads/x".to_string(), Some(c2.clone()))].into();
    assert!(done(&undo(&api, id, &r, entry, Some(shown)).await.unwrap()));
    assert_eq!(r.try_git(&["rev-parse", "--verify", "-q", "refs/heads/x"]).ok(), None, "undone: the create is deleted");
}

#[tokio::test]
async fn a_push_barrier_blocks_undo_but_newer_entries_are_undoable() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let c1 = r.git(&["rev-parse", "HEAD~1"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let barrier =
        op(&api, id, &r, Expect::default(), TestIntent::Barrier { label: "push main to origin/main".into() }).await;
    assert_eq!(journal(&api, id, &r).await["undoBlocked"], "Push can't be undone");
    let err = undo(&api, id, &r, barrier, None).await.unwrap_err();
    assert_eq!((err.kind, err.message.as_str()), (GbErrorKind::InvalidInput, "Push can't be undone"));
    let newer = op(
        &api,
        id,
        &r,
        expect_ref("refs/heads/y", None),
        TestIntent::MoveRef { name: "refs/heads/y".into(), to: Some(c1) },
    )
    .await;
    assert!(done(&undo(&api, id, &r, newer, None).await.unwrap()));
    assert_eq!(
        journal(&api, id, &r).await["undoBlocked"],
        "Push can't be undone",
        "nothing older than the push can be undone"
    );
}

#[tokio::test]
async fn undo_is_refused_mid_rebase() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let c1 = r.git(&["rev-parse", "HEAD~1"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let entry = op(
        &api,
        id,
        &r,
        expect_ref("refs/heads/side", None),
        TestIntent::MoveRef { name: "refs/heads/side".into(), to: Some(c1) },
    )
    .await;
    r.write("c.txt", "base\n");
    r.git(&["add", "c.txt"]);
    r.git(&["commit", "-q", "-m", "c base"]);
    r.switch_new("other");
    r.write("c.txt", "other\n");
    r.git(&["commit", "-q", "-am", "other"]);
    r.switch("main");
    r.write("c.txt", "mine\n");
    r.git(&["commit", "-q", "-am", "mine"]);
    assert!(r.try_git(&["rebase", "other"]).is_err(), "the rebase stops on a conflict");
    let err = undo(&api, id, &r, entry, None).await.unwrap_err();
    assert_eq!((err.kind, err.message.as_str()), (GbErrorKind::InProgress, "A rebase is in progress"));
    assert_eq!(journal(&api, id, &r).await["undoBlocked"], "Finish or abort the rebase first");
}

#[tokio::test]
async fn a_snapshot_git_garbage_collected_says_so_and_drops_older_entries_too() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let c1 = r.git(&["rev-parse", "HEAD~1"]);
    r.write("file_0.txt", "dirty\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    op(
        &api,
        id,
        &r,
        expect_ref("refs/heads/z", None),
        TestIntent::MoveRef { name: "refs/heads/z".into(), to: Some(c1) },
    )
    .await;
    let discard = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_0.txt".into()] }).await;
    r.git(&["gc", "-q", "--prune=now"]);
    let err = undo(&api, id, &r, discard, None).await.unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str()),
        (GbErrorKind::NotFound, "Undo information for discard file_0.txt is missing: git has garbage-collected it.")
    );
    assert_eq!(
        journal(&api, id, &r).await["undoBlocked"],
        "Nothing to undo",
        "the entry and every older one are dropped"
    );
}

#[tokio::test]
async fn a_new_operation_clears_redo() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let (c1, c2) = (r.git(&["rev-parse", "HEAD~1"]), r.git(&["rev-parse", "HEAD"]));
    let api = api(data.path());
    let id = open(&api, &r).await;
    let entry = op(
        &api,
        id,
        &r,
        expect_ref("refs/heads/a", None),
        TestIntent::MoveRef { name: "refs/heads/a".into(), to: Some(c1) },
    )
    .await;
    undo(&api, id, &r, entry, None).await.unwrap();
    assert!(journal(&api, id, &r).await["redo"].is_object());
    op(
        &api,
        id,
        &r,
        expect_ref("refs/heads/b", None),
        TestIntent::MoveRef { name: "refs/heads/b".into(), to: Some(c2) },
    )
    .await;
    assert!(journal(&api, id, &r).await["redo"].is_null());
}

/// Expiry is checked at load and before every undo (an injected clock).
#[tokio::test]
async fn an_expired_snapshot_entry_is_gone() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("file_0.txt", "dirty\n");
    let now = Arc::new(AtomicI64::new(1_000));
    let clock = now.clone();
    let api = api(data.path()).with_clock(Arc::new(move || clock.load(Ordering::SeqCst)));
    let id = open(&api, &r).await;
    let entry = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_0.txt".into()] }).await;
    now.store(1_000 + crate::journal::SNAPSHOT_TTL_MS + 1, Ordering::SeqCst);
    assert_eq!(journal(&api, id, &r).await["undoBlocked"], "Nothing to undo");
    assert_eq!(undo(&api, id, &r, entry, None).await.unwrap_err().kind, GbErrorKind::Stale);
}

#[tokio::test]
async fn the_journal_survives_an_api_restart() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let c1 = r.git(&["rev-parse", "HEAD~1"]);
    let first = api(data.path());
    let id = open(&first, &r).await;
    let entry = op(
        &first,
        id,
        &r,
        expect_ref("refs/heads/k", None),
        TestIntent::MoveRef { name: "refs/heads/k".into(), to: Some(c1) },
    )
    .await;
    drop(first);
    let second = api(data.path());
    let id = open(&second, &r).await;
    assert_eq!(journal(&second, id, &r).await["undo"]["entry"].as_u64(), Some(entry));
    assert!(done(&undo(&second, id, &r, entry, None).await.unwrap()));
}

// --- config replay, the Switch redo order, the note ---
#[tokio::test(flavor = "multi_thread")]
async fn undo_and_redo_replay_branch_config() {
    let env = crate::testing::write::WriteEnv::new();
    let r = repo();
    r.git(&["config", "branch.main.remote", "origin"]);
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let entry = op(
        &env.api,
        id,
        &r,
        Expect::default(),
        TestIntent::BranchConfig { branch: "main".into(), key: "remote".into(), value: Some("up".into()), note: None },
    )
    .await;
    let after = RepoState::capture(&r);
    assert_ne!(before.branch_config, after.branch_config);
    undo(&env.api, id, &r, entry, None).await.unwrap();
    assert_eq!(RepoState::capture(&r), before);
    redo(&env.api, id, &r, entry).await.unwrap();
    assert_eq!(RepoState::capture(&r), after);
}

#[tokio::test(flavor = "multi_thread")]
async fn redo_of_a_switch_that_created_a_branch_creates_it_before_switching() {
    let env = crate::testing::write::WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let entry = op(
        &env.api,
        id,
        &r,
        Expect::default(),
        TestIntent::Switch { branch: "made".into(), confirm: Confirm::default(), create: true },
    )
    .await;
    let after = RepoState::capture(&r);
    assert!(after.head.starts_with("refs/heads/made "));
    undo(&env.api, id, &r, entry, None).await.unwrap();
    assert_eq!(RepoState::capture(&r), before, "switched back, then the created branch deleted");
    redo(&env.api, id, &r, entry).await.unwrap();
    assert_eq!(RepoState::capture(&r), after, "created first, then switched to");
}

/// A redo whose switch then fails puts the branch it created back (deletes it),
/// so nothing is left half-redone.
#[tokio::test(flavor = "multi_thread")]
async fn a_redo_whose_switch_fails_deletes_the_branch_it_created() {
    let env = crate::testing::write::WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let entry = op(
        &env.api,
        id,
        &r,
        Expect::default(),
        TestIntent::Switch { branch: "made".into(), confirm: Confirm::default(), create: true },
    )
    .await;
    undo(&env.api, id, &r, entry, None).await.unwrap();
    let before = RepoState::capture(&r);
    let lock = r.path().join(".git/index.lock");
    std::fs::write(&lock, "").unwrap();
    let res = redo(&env.api, id, &r, entry).await;
    std::fs::remove_file(&lock).unwrap();
    assert!(res.is_err(), "{res:?}");
    assert_eq!(
        r.try_git(&["rev-parse", "--verify", "-q", "refs/heads/made"]).ok(),
        None,
        "the created branch is gone again"
    );
    assert_eq!(RepoState::capture(&r), before);
    assert!(done(&redo(&env.api, id, &r, entry).await.unwrap()), "still redoable");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_entry_note_reaches_the_undo_outcome() {
    let env = crate::testing::write::WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let note = Some("origin/x stays deleted".to_string());
    let entry = op(
        &env.api,
        id,
        &r,
        Expect::default(),
        TestIntent::BranchConfig { branch: "main".into(), key: "remote".into(), value: Some("x".into()), note },
    )
    .await;
    let out = undo(&env.api, id, &r, entry, None).await.unwrap();
    assert_eq!(
        out["outcome"],
        serde_json::json!({"status": "done", "label": "set branch.main.remote", "note": "origin/x stays deleted"})
    );
}

#[tokio::test]
async fn an_undo_of_an_entry_that_isnt_on_top_is_stale() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let err = undo(&api, id, &r, 42, None).await.unwrap_err();
    assert_eq!((err.kind, err.message.as_str()), (GbErrorKind::Stale, "The undo history changed; refreshed"));
}

/// A repository standing at a discarded path refuses the undo in words
/// (not as an autostash conflict), before anything runs.
#[tokio::test]
async fn undoing_a_discard_over_a_repository_at_the_path_is_refused_in_words() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("file_0.txt", "dirty\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let entry = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_0.txt".into()] }).await;
    std::fs::remove_file(r.path().join("file_0.txt")).unwrap();
    std::fs::create_dir(r.path().join("file_0.txt")).unwrap();
    r.git_in(&r.path().join("file_0.txt"), &["init", "-q"]);
    let shown = RepoState::capture(&r);
    let err = undo(&api, id, &r, entry, None).await.unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str()),
        (GbErrorKind::InvalidInput, "file_0.txt is a repository in the way of the undo: move it first")
    );
    assert_eq!(RepoState::capture(&r), shown);
    assert!(r.path().join("file_0.txt/.git").is_dir());
}

async fn undo_confirmed(api: &Api, id: u32, r: &TestRepo, entry: u64) -> serde_json::Value {
    api.dispatch(Request::Undo {
        repo: id,
        worktree: wt(r),
        entry,
        confirm: None,
        confirm_autostash: Some(true),
        without_index: None,
        confirm_discard: None,
    })
    .await
    .unwrap()
}

/// A discarded folder's undo writes `notes/a.txt` back, and `checkout-index
/// -f` would unlink the untracked file `notes` made since: it asks, then stashes it.
#[tokio::test]
async fn undoing_a_folder_discard_asks_about_a_file_now_standing_at_its_path() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("notes/a.txt", "discarded a\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let entry = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["notes".into()] }).await;
    let _ = std::fs::remove_dir(r.path().join("notes")); // the emptied folder, if git left it
    r.write("notes", "my new notes, never committed\n");
    let shown = RepoState::capture(&r);
    let err = undo(&api, id, &r, entry, None).await.unwrap_err();
    assert_eq!(
        err.detail,
        Some(crate::error::ErrorDetail::AutostashConflict {
            paths: vec!["notes".into()],
            target: "undo discard notes".into()
        })
    );
    assert_eq!(RepoState::capture(&r), shown, "asking changes nothing");
    assert!(done(&undo_confirmed(&api, id, &r, entry).await));
    assert_eq!(std::fs::read_to_string(r.path().join("notes/a.txt")).unwrap(), "discarded a\n");
    assert_eq!(r.git(&["show", "stash@{0}^3:notes"]), "my new notes, never committed", "the file is in the stash");
}

/// The file `notes` goes back where a folder now holds a staged file with
/// an unstaged edit (`AM`). The restore would remove the folder and leave `AD` behind: it
/// asks, then stashes the entry, both halves.
#[tokio::test]
async fn undoing_a_discard_asks_about_index_entries_under_a_folder_in_its_way() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("notes", "discarded notes\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let entry = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["notes".into()] }).await;
    r.write("notes/a.txt", "staged\n");
    r.git(&["add", "notes/a.txt"]);
    r.write("notes/a.txt", "staged\nunstaged edit\n");
    assert_eq!(r.git(&["status", "--porcelain"]), "AM notes/a.txt");
    let shown = RepoState::capture(&r);
    let err = undo(&api, id, &r, entry, None).await.unwrap_err();
    assert_eq!(
        err.detail,
        Some(crate::error::ErrorDetail::AutostashConflict {
            paths: vec!["notes/a.txt".into()],
            target: "undo discard notes".into()
        })
    );
    assert_eq!(RepoState::capture(&r), shown, "asking changes nothing");
    assert!(done(&undo_confirmed(&api, id, &r, entry).await));
    assert_eq!(std::fs::read_to_string(r.path().join("notes")).unwrap(), "discarded notes\n");
    assert_eq!(r.git(&["status", "--porcelain"]), "?? notes", "no AD left behind");
    assert_eq!(r.git(&["show", "stash@{0}^2:notes/a.txt"]), "staged", "the staged half");
    assert_eq!(r.git(&["show", "stash@{0}:notes/a.txt"]), "staged\nunstaged edit", "the unstaged half");
}

// --- out-of-order undo ---
async fn undo_entry(api: &Api, id: u32, r: &TestRepo, entry: u64) -> Result<serde_json::Value, GbError> {
    api.dispatch(Request::UndoEntry { repo: id, worktree: wt(r), entry, confirm_autostash: None }).await
}

async fn save(api: &Api, id: u32, r: &TestRepo, path: &str, text: &str) -> u64 {
    let base = crate::blob::worktree_id(r.hash(), &std::fs::read(r.path().join(path)).unwrap());
    let res = api
        .dispatch(Request::WriteWorktreeFile { repo: id, worktree: wt(r), path: path.into(), text: text.into(), base })
        .await
        .unwrap();
    res["journal"]["undo"]["entry"].as_u64().unwrap()
}

fn read(r: &TestRepo, path: &str) -> String {
    std::fs::read_to_string(r.path().join(path)).unwrap()
}

/// The dropdown's rows (`journalHistory`).
async fn history(api: &Api, id: u32, r: &TestRepo) -> serde_json::Value {
    api.dispatch(Request::JournalHistory { repo: id, worktree: wt(r) }).await.unwrap()
}

/// Y.3: discard A, edit B, undo the discard from the dropdown: A is back, B's edit stays,
/// and Undo then undoes B's save. The out-of-order undo is an entry of its own, in the
/// discard's place: undoing it discards A again.
#[tokio::test]
async fn undoing_an_older_discard_keeps_a_later_edit_and_undo_order() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("file_0.txt", "dirty A\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let discard = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_0.txt".into()] }).await;
    let b_before = read(&r, "file_1.txt");
    let saved = save(&api, id, &r, "file_1.txt", "edited B\n").await;
    let s = history(&api, id, &r).await;
    let rows = s.as_array().unwrap();
    assert_eq!(rows.len(), 2, "{s}");
    assert_eq!((rows[0]["entry"].as_u64(), rows[1]["entry"].as_u64()), (Some(saved), Some(discard)));
    assert!(rows[1]["blocked"].is_null(), "independent: {s}");
    assert_eq!(rows[1]["touched"], serde_json::json!(["file_0.txt"]));
    let res = undo_entry(&api, id, &r, discard).await.unwrap();
    assert_eq!(res["outcome"], serde_json::json!({"status": "done", "label": "discard file_0.txt"}));
    assert_eq!(read(&r, "file_0.txt"), "dirty A\n", "A is back");
    assert_eq!(read(&r, "file_1.txt"), "edited B\n", "B's edit is intact");
    assert_eq!(res["journal"]["undo"]["entry"].as_u64(), Some(saved), "Undo is B's save");
    assert!(res["journal"]["redo"].is_null(), "no Redo for it");
    let rows = history(&api, id, &r).await.as_array().unwrap().clone();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["label"], "undo discard file_0.txt", "its undo took the discard's place");
    assert!(done(&undo(&api, id, &r, saved, None).await.unwrap()));
    assert_eq!(read(&r, "file_1.txt"), b_before, "Undo undid B's save");
    assert_eq!(read(&r, "file_0.txt"), "dirty A\n");
    let s = journal(&api, id, &r).await;
    let back = s["undo"]["entry"].as_u64().unwrap();
    assert_eq!(s["undo"]["label"], "undo discard file_0.txt");
    assert!(done(&undo(&api, id, &r, back, None).await.unwrap()));
    assert_eq!(r.git(&["status", "--porcelain"]), "", "undoing the undo discards A again");
}

/// A later action on the same path: refused before anything is written, with the reason.
#[tokio::test]
async fn a_dependent_entry_is_refused_and_nothing_changes() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("file_0.txt", "first\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let first = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_0.txt".into()] }).await;
    r.write("file_0.txt", "second\n");
    op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_0.txt".into()] }).await;
    assert_eq!(history(&api, id, &r).await[1]["blocked"], "A later action changed file_0.txt");
    let (state, file) = (
        RepoState::capture(&r),
        std::fs::read(api.journal(&crate::platform::fs::canonicalize(r.path()).unwrap()).unwrap().path()).unwrap(),
    );
    let err = undo_entry(&api, id, &r, first).await.unwrap_err();
    assert_eq!((err.kind, err.message.as_str()), (GbErrorKind::InvalidInput, "A later action changed file_0.txt"));
    assert_eq!(RepoState::capture(&r), state, "nothing changed");
    assert_eq!(
        std::fs::read(api.journal(&crate::platform::fs::canonicalize(r.path()).unwrap()).unwrap().path()).unwrap(),
        file,
        "the journal is untouched"
    );
}

/// The CAS at run time: a path the entry restores changed since (outside GitVolt), though
/// the journal still calls it independent: refused, nothing changed, nothing stashed.
#[tokio::test]
async fn a_cas_mismatch_at_run_time_refuses_with_nothing_changed() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("file_0.txt", "dirty A\n");
    r.write("file_1.txt", "dirty B\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let a = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_0.txt".into()] }).await;
    op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_1.txt".into()] }).await;
    r.write("file_0.txt", "edited outside\n");
    let s = history(&api, id, &r).await;
    assert!(s[1]["blocked"].is_null(), "the journal can't see it: {s}");
    let jpath = api.journal(&crate::platform::fs::canonicalize(r.path()).unwrap()).unwrap().path().to_path_buf();
    let (state, file) = (RepoState::capture(&r), std::fs::read(&jpath).unwrap());
    let err = undo_entry(&api, id, &r, a).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Stale);
    assert_eq!(err.message, "file_0.txt changed since discard file_0.txt; it can't be undone out of order");
    assert_eq!(RepoState::capture(&r), state, "nothing changed");
    assert_eq!(std::fs::read(&jpath).unwrap(), file, "no entry was written");
    // Staged since, the file as the discard left it (the index side of the CAS): refused too.
    r.write("file_0.txt", "staged\n");
    r.git(&["add", "file_0.txt"]);
    r.git(&["restore", "--source=HEAD", "--worktree", "--", "file_0.txt"]);
    let state = RepoState::capture(&r);
    let err = undo_entry(&api, id, &r, a).await.unwrap_err();
    assert_eq!(err.message, "file_0.txt changed since discard file_0.txt; it can't be undone out of order");
    assert_eq!(RepoState::capture(&r), state, "nothing changed");
    r.git(&["reset", "-q"]);
    assert!(done(&undo_entry(&api, id, &r, a).await.unwrap()), "back as the discard left it: allowed");
    assert_eq!(read(&r, "file_0.txt"), "dirty A\n");
}

/// A ref move out of order: a branch created earlier is deleted past a later discard, as an
/// entry of its own; a branch moved since refuses.
#[tokio::test]
async fn a_created_branch_undoes_out_of_order_and_refuses_once_moved() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("file_0.txt", "dirty\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let (c1, c2) = (r.git(&["rev-parse", "HEAD~1"]), r.git(&["rev-parse", "HEAD"]));
    let x = op(
        &api,
        id,
        &r,
        expect_ref("refs/heads/x", None),
        TestIntent::MoveRef { name: "refs/heads/x".into(), to: Some(c1.clone()) },
    )
    .await;
    let y = op(
        &api,
        id,
        &r,
        expect_ref("refs/heads/y", None),
        TestIntent::MoveRef { name: "refs/heads/y".into(), to: Some(c1.clone()) },
    )
    .await;
    op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_0.txt".into()] }).await;
    r.git(&["update-ref", "refs/heads/y", &c2]);
    let state = RepoState::capture(&r);
    let err = undo_entry(&api, id, &r, y).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Stale);
    assert!(
        err.message.starts_with("y changed since ") && err.message.ends_with("; it can't be undone out of order"),
        "{}",
        err.message
    );
    assert_eq!(RepoState::capture(&r), state);
    assert!(done(&undo_entry(&api, id, &r, x).await.unwrap()));
    assert!(r.try_git(&["rev-parse", "--verify", "-q", "refs/heads/x"]).is_err(), "x is gone");
    assert_eq!(r.git(&["status", "--porcelain"]), "", "the discard stays");
    let s = history(&api, id, &r).await;
    let n =
        s.as_array().unwrap().iter().find(|row| row["label"].as_str().is_some_and(|l| l.starts_with("undo "))).unwrap()
            ["entry"]
            .as_u64()
            .unwrap();
    assert!(done(&undo_entry(&api, id, &r, n).await.unwrap()), "its undo is undoable in turn");
    assert_eq!(r.git(&["rev-parse", "refs/heads/x"]), c1);
}

/// A commit touches only the paths it changed: a discard of another file stays undoable past
/// it (over the moved HEAD), and the commit is left as it is; a commit of the discarded file
/// makes the discard dependent.
#[tokio::test]
async fn a_commit_of_other_files_leaves_an_earlier_discard_undoable() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("file_0.txt", "dirty A\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let discard = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_0.txt".into()] }).await;
    r.write("file_1.txt", "B committed\n");
    r.git(&["add", "file_1.txt"]);
    op(&api, id, &r, Expect::default(), TestIntent::Commit { message: "Commit B".into(), allow_empty: false }).await;
    let tip = r.git(&["rev-parse", "HEAD"]);
    let s = history(&api, id, &r).await;
    assert_eq!(s[0]["touched"], serde_json::json!(["file_1.txt", "main"]), "{s}");
    assert!(s[1]["blocked"].is_null(), "{s}");
    assert!(done(&undo_entry(&api, id, &r, discard).await.unwrap()));
    assert_eq!(read(&r, "file_0.txt"), "dirty A\n", "A is back");
    assert_eq!(r.git(&["rev-parse", "HEAD"]), tip, "B's commit is intact");
    assert_eq!(r.git(&["show", "HEAD:file_1.txt"]), "B committed");
    assert_eq!(r.git(&["status", "--porcelain"]), " M file_0.txt");
}

#[tokio::test]
async fn a_commit_of_the_discarded_file_makes_the_discard_dependent() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("file_0.txt", "dirty A\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let discard = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_0.txt".into()] }).await;
    r.write("file_0.txt", "A again\n");
    r.git(&["add", "file_0.txt"]);
    op(&api, id, &r, Expect::default(), TestIntent::Commit { message: "Commit A".into(), allow_empty: false }).await;
    let state = RepoState::capture(&r);
    let err = undo_entry(&api, id, &r, discard).await.unwrap_err();
    assert_eq!((err.kind, err.message.as_str()), (GbErrorKind::InvalidInput, "A later action changed file_0.txt"));
    assert_eq!(RepoState::capture(&r), state, "nothing changed");
}

/// An outside commit of the discarded file (no entry of its own): the HEAD check, path by
/// path, refuses.
#[tokio::test]
async fn an_outside_commit_of_the_file_refuses_at_run_time() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("file_0.txt", "dirty A\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let discard = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_0.txt".into()] }).await;
    op(
        &api,
        id,
        &r,
        expect_ref("refs/heads/y", None),
        TestIntent::MoveRef { name: "refs/heads/y".into(), to: Some(r.git(&["rev-parse", "HEAD"])) },
    )
    .await;
    // HEAD's file_0.txt changes; its index entry and file stay as the discard left them.
    r.write("file_0.txt", "committed outside\n");
    r.git(&["commit", "-q", "-am", "outside"]);
    r.git(&["reset", "-q", "HEAD~1", "--", "file_0.txt"]);
    r.git(&["checkout", "--", "file_0.txt"]);
    let state = RepoState::capture(&r);
    let err = undo_entry(&api, id, &r, discard).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Stale);
    assert!(err.message.contains("file_0.txt"), "{}", err.message);
    assert_eq!(RepoState::capture(&r), state, "nothing changed");
}

/// The new entry snapshots P itself, before and after the restore: its objects are
/// its own, so a 13-day-old target gives an entry that lives its full 14 days.
#[tokio::test]
async fn the_undos_entry_has_its_own_snapshots_and_a_full_term() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("file_0.txt", "dirty A\n");
    let now = Arc::new(AtomicI64::new(1_000));
    let clock = now.clone();
    let api = api(data.path()).with_clock(Arc::new(move || clock.load(Ordering::SeqCst)));
    let id = open(&api, &r).await;
    let discard = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_0.txt".into()] }).await;
    let store = api.journal(&crate::platform::fs::canonicalize(r.path()).unwrap()).unwrap();
    let original = store.load().unwrap().undo[0].clone();
    let day = 24 * 60 * 60 * 1000;
    let undone_at = 1_000 + 13 * day;
    now.store(undone_at, Ordering::SeqCst);
    let y = op(
        &api,
        id,
        &r,
        expect_ref("refs/heads/y", None),
        TestIntent::MoveRef { name: "refs/heads/y".into(), to: Some(r.git(&["rev-parse", "HEAD"])) },
    )
    .await;
    assert!(done(&undo_entry(&api, id, &r, discard).await.unwrap()));
    let n = store.load().unwrap().undo[0].clone();
    assert_eq!(n.at_ms, undone_at);
    let (nb, na) = (n.before.clone().unwrap(), n.after.clone().unwrap());
    assert_ne!(Some(&nb.commit), original.after.as_ref().map(|s| &s.commit), "its own before");
    assert_ne!(Some(&na.commit), original.before.as_ref().map(|s| &s.commit), "its own after");
    assert_eq!(r.git(&["show", &format!("{}:file_0.txt", na.commit)]), "dirty A", "after: A as restored");
    // Past the target's term: it stays, and stays undoable.
    now.store(1_000 + crate::journal::SNAPSHOT_TTL_MS + 1, Ordering::SeqCst);
    let rows: Vec<u64> =
        history(&api, id, &r).await.as_array().unwrap().iter().map(|r| r["entry"].as_u64().unwrap()).collect();
    assert_eq!(rows, vec![y, n.id], "its full term");
    // Past its own: gone.
    now.store(undone_at + crate::journal::SNAPSHOT_TTL_MS + 1, Ordering::SeqCst);
    let rows: Vec<u64> =
        history(&api, id, &r).await.as_array().unwrap().iter().map(|r| r["entry"].as_u64().unwrap()).collect();
    assert_eq!(rows, vec![y]);
}

/// The restore fails between its worktree step and its index step (a smudge filter
/// takes the index lock): the worktree changed, so the new entry stays, undoable, with its
/// `before`; the undone entry is still there.
#[tokio::test]
async fn a_restore_failing_midway_keeps_the_new_entry() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write(".gitattributes", "t.lock filter=locker\n");
    r.write("t.lock", "base\n");
    r.git(&["add", ".gitattributes", "t.lock"]);
    r.git(&["commit", "-q", "-m", "lock filter"]);
    r.write("t.lock", "dirty\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let discard = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["t.lock".into()] }).await;
    op(
        &api,
        id,
        &r,
        expect_ref("refs/heads/y", None),
        TestIntent::MoveRef { name: "refs/heads/y".into(), to: Some(r.git(&["rev-parse", "HEAD"])) },
    )
    .await;
    let lock = r.path().join(".git/index.lock");
    r.git(&[
        "config",
        "filter.locker.smudge",
        &format!("sh -c 'touch {}; cat'", crate::platform::fs::to_git_path(&lock)),
    ]);
    r.git(&["config", "filter.locker.clean", "cat"]);
    assert!(undo_entry(&api, id, &r, discard).await.is_err(), "update-index meets the lock");
    assert!(lock.exists());
    std::fs::remove_file(&lock).unwrap();
    assert_eq!(read(&r, "t.lock"), "dirty\n", "the worktree step ran");
    let j = api.journal(&crate::platform::fs::canonicalize(r.path()).unwrap()).unwrap().load().unwrap();
    let n = j.undo.iter().find(|e| e.label == "undo discard t.lock").expect("the new entry stays");
    assert_eq!(n.state, crate::journal::EntryState::Done);
    assert!(n.before.is_some(), "its before: P as it was");
    assert!(j.undo.iter().any(|e| e.id == discard), "the undone entry stays too");
    assert_eq!(j.undo_top().map(|e| e.id), Some(n.id), "Undo puts P back");
}

/// A Stop while the autostash is restored, after the restore ran: the write fails,
/// and the new entry (in the undone one's place) stays.
#[cfg(unix)] // the filter reads its parent's command line (/proc, or ps on macOS)
#[tokio::test]
async fn a_stop_restoring_the_autostash_keeps_the_new_entry() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write(".gitattributes", "notes filter=toucher\n*.slow filter=slow\n");
    r.write("t.slow", "slow\n");
    r.git(&["add", ".gitattributes", "t.slow"]);
    r.git(&["commit", "-q", "-m", "filters"]);
    r.write("notes", "my notes\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let discard = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["notes".into()] }).await;
    op(
        &api,
        id,
        &r,
        expect_ref("refs/heads/y", None),
        TestIntent::MoveRef { name: "refs/heads/y".into(), to: Some(r.git(&["rev-parse", "HEAD"])) },
    )
    .await;
    r.write("notes/a.txt", "in the way\n");
    // The restore of `notes` makes t.slow stat-dirty; the stash apply's index refresh then
    // cleans it, and its clean filter hangs when `git stash apply` runs it, until the Stop.
    let t_slow = r.path().join("t.slow");
    r.git(&[
        "config",
        "filter.toucher.smudge",
        &format!("touch -t 200101010000 {}; cat", crate::platform::fs::to_git_path(&t_slow)),
    ]);
    r.git(&["config", "filter.toucher.clean", "cat"]);
    r.git(&["config", "filter.slow.clean", "if [ -r /proc/$PPID/cmdline ]; then c=$(tr '\\0' ' ' < /proc/$PPID/cmdline); else c=$(ps -o command= -p $PPID); fi; case \"$c\" in *\"stash apply\"*) sleep 30;; esac; cat"]);
    r.git(&["config", "filter.slow.smudge", "cat"]);
    let mut rx = api.subscribe();
    let stop = async {
        loop {
            let Ok(ev) = tokio::time::timeout(std::time::Duration::from_secs(20), rx.recv()).await else { return };
            if let Ok(crate::events::AppEvent::OpStashStep {
                op,
                step: Some(crate::events::StashStep::Restoring),
                ..
            }) = ev
            {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                api.dispatch(Request::CancelOp { op }).await.unwrap();
                return;
            }
        }
    };
    let started = std::time::Instant::now();
    let run =
        api.dispatch(Request::UndoEntry { repo: id, worktree: wt(&r), entry: discard, confirm_autostash: Some(true) });
    let (res, ()) = tokio::join!(run, stop);
    assert!(started.elapsed() < std::time::Duration::from_secs(20), "stopped: {res:?}");
    let err = res.unwrap_err();
    assert!(err.message.starts_with("Stopped restoring your changes"), "{}", err.message);
    assert_eq!(read(&r, "notes"), "my notes\n", "the restore ran");
    let j = api.journal(&crate::platform::fs::canonicalize(r.path()).unwrap()).unwrap().load().unwrap();
    assert!(
        j.undo.iter().any(|e| e.label == "undo discard notes" && e.before.is_some()),
        "the new entry stays: {:?}",
        j.undo.iter().map(|e| &e.label).collect::<Vec<_>>()
    );
    assert!(!j.undo.iter().any(|e| e.id == discard), "in the undone entry's place");
    assert!(
        r.git(&["stash", "list", "--format=%gs"]).contains("autostash before undo discard notes"),
        "the stash is kept"
    );
}

/// A change to P between the plan's check and the restore (an editor's autosave)
/// is refused just before the restore, with nothing changed.
#[tokio::test]
async fn a_change_after_the_plan_is_refused_before_the_restore() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write(".gitattributes", "b.flt filter=autosave\n");
    r.write("b.flt", "b\n");
    r.git(&["add", ".gitattributes", "b.flt"]);
    r.git(&["commit", "-q", "-m", "autosave filter"]);
    r.write("a.txt", "dirty a\n");
    r.git(&["add", "a.txt"]);
    r.git(&["commit", "-q", "-m", "a"]);
    r.write("a.txt", "dirty a, edited\n");
    r.write("b.flt", "dirty b\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let discard =
        op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["a.txt".into(), "b.flt".into()] }).await;
    op(
        &api,
        id,
        &r,
        expect_ref("refs/heads/y", None),
        TestIntent::MoveRef { name: "refs/heads/y".into(), to: Some(r.git(&["rev-parse", "HEAD"])) },
    )
    .await;
    // Hashing b.flt (after a.txt, in P's order) "autosaves" a.txt: the plan's check has read
    // a.txt by then; the check before the restore hasn't.
    let a = r.path().join("a.txt");
    r.git(&[
        "config",
        "filter.autosave.clean",
        &format!("sh -c 'printf autosaved > {}; cat'", crate::platform::fs::to_git_path(&a)),
    ]);
    r.git(&["config", "filter.autosave.smudge", "cat"]);
    let jfile = api.journal(&crate::platform::fs::canonicalize(r.path()).unwrap()).unwrap();
    let err = undo_entry(&api, id, &r, discard).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Stale);
    assert_eq!(err.message, "a.txt changed since discard 2 files; it can't be undone out of order");
    assert_eq!(read(&r, "a.txt"), "autosaved", "the autosave stands");
    assert_eq!(read(&r, "b.flt"), "b\n", "nothing restored");
    let j = jfile.load().unwrap();
    assert!(
        j.undo.iter().any(|e| e.id == discard) && !j.undo.iter().any(|e| e.label.starts_with("undo ")),
        "no new entry"
    );
    assert_eq!(r.git(&["stash", "list"]), "");
}

/// A, B, C, Undo C, then A from the dropdown: C's Redo stays (independent).
#[tokio::test]
async fn an_out_of_order_undo_keeps_an_independent_redo() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    for f in ["file_0.txt", "file_1.txt", "new.txt"] {
        r.write(f, &format!("dirty {f}\n"));
    }
    let api = api(data.path());
    let id = open(&api, &r).await;
    let a = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_0.txt".into()] }).await;
    op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["file_1.txt".into()] }).await;
    let c = op(&api, id, &r, Expect::default(), TestIntent::Discard { paths: vec!["new.txt".into()] }).await;
    assert!(done(&undo(&api, id, &r, c, None).await.unwrap()));
    let res = undo_entry(&api, id, &r, a).await.unwrap();
    assert_eq!(res["journal"]["redo"]["entry"].as_u64(), Some(c), "C's Redo stays: {res}");
    assert!(done(&redo(&api, id, &r, c).await.unwrap()));
    assert!(!r.path().join("new.txt").exists(), "C redone");
    assert_eq!(read(&r, "file_0.txt"), "dirty file_0.txt\n");
}

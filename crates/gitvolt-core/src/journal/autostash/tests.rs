use super::*;
use crate::api::Request;
use crate::git::GitCli;
use crate::log::CommandLog;
use crate::testing::{TestRepo, isolated_git_env};
use crate::write::test_intents::{self, TestIntent};
use crate::write::types::{Confirm, Expect};
use std::path::Path;
use std::sync::Arc;

fn api(data: &Path) -> Api {
    Api::new(GitCli::new(Arc::new(CommandLog::new(500))).with_env(isolated_git_env()), None)
        .with_data_dir(data.to_path_buf())
}

fn lines(n: usize, edits: &[(usize, &str)]) -> String {
    (1..=n)
        .map(|i| {
            edits
                .iter()
                .find(|(at, _)| *at == i)
                .map(|(_, s)| format!("{s}\n"))
                .unwrap_or_else(|| format!("line {i}\n"))
        })
        .collect()
}

/// main: a, b (12 lines), d (20 lines). other: d's line 20 changed, and a.txt's first line.
fn repo() -> TestRepo {
    let r = TestRepo::new();
    r.git(&["config", "user.name", "Ada Lovelace"]);
    r.git(&["config", "user.email", "ada@example.com"]);
    r.write("a.txt", "a\n");
    r.write("b.txt", &lines(12, &[]));
    r.write("d.txt", &lines(20, &[]));
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.switch_new("other");
    r.write("d.txt", &lines(20, &[(20, "other")]));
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

async fn switch(api: &Api, id: u32, r: &TestRepo, branch: &str, autostash: bool) -> Result<serde_json::Value, GbError> {
    test_intents::run(
        api,
        id,
        &wt(r),
        Expect::default(),
        TestIntent::Switch { branch: branch.into(), confirm: Confirm { autostash }, create: false },
    )
    .await
}

fn stashes(r: &TestRepo) -> String {
    r.git(&["stash", "list", "--format=%gs"])
}

/// A fully staged, b partly staged (line 1 staged, line 12 not), c untracked, d dirty
/// where the target changed it too (the overlap). After the autostashed checkout, the
/// staged/unstaged split is byte-identical.
#[tokio::test]
async fn the_staged_split_survives_an_autostashed_checkout() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("a.txt", "a staged\n");
    r.git(&["add", "a.txt"]);
    r.write("b.txt", &lines(12, &[(1, "b staged")]));
    r.git(&["add", "b.txt"]);
    r.write("b.txt", &lines(12, &[(1, "b staged"), (12, "b unstaged")]));
    r.write("c.txt", "untracked\n");
    r.write("d.txt", &lines(20, &[(1, "mine")]));
    let split =
        |r: &TestRepo| (r.git(&["diff", "--cached", "--", "a.txt", "b.txt"]), r.git(&["diff", "--", "a.txt", "b.txt"]));
    let before = split(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = switch(&api, id, &r, "other", false).await.unwrap();
    assert_eq!(r.git(&["rev-parse", "--abbrev-ref", "HEAD"]), "other");
    assert_eq!(split(&r), before, "the staged/unstaged split comes back (--index)");
    assert_eq!(std::fs::read_to_string(r.path().join("c.txt")).unwrap(), "untracked\n");
    assert_eq!(
        std::fs::read_to_string(r.path().join("d.txt")).unwrap(),
        lines(20, &[(1, "mine"), (20, "other")]),
        "merged onto the target"
    );
    assert_eq!(stashes(&r), "", "a clean restore drops the stash");
    assert!(res["journal"]["banners"].as_array().unwrap().is_empty());
}

/// The plan takes the move check's diff when it's HEAD → its target (one diff per write), and
/// diffs itself otherwise.
#[tokio::test]
async fn the_plan_reuses_the_move_checks_diff_of_the_same_two_trees() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("b.txt", &lines(12, &[(3, "mine")]));
    let api = api(data.path());
    let oid = |rev: &str| gix::ObjectId::from_hex(r.git(&["rev-parse", rev]).as_bytes()).unwrap();
    let (head, other) = (oid("HEAD"), oid("other"));
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    // A made-up diff that says b.txt changes: only a reused one makes the overlap.
    let plan = |from: gix::ObjectId| {
        let moved = Some(precheck::Moved { from, to: other, paths: ["b.txt".to_string()].into() });
        let spec = AutostashSpec {
            rule: AutostashRule::Overlap,
            target: Some(other),
            op: "checkout other".into(),
            target_name: Some("other".into()),
            moved,
        };
        let (api, root, tmp) = (&api, root.clone(), data.path().to_path_buf());
        async move { plan(api, &root, &tmp, &spec).await.unwrap().is_some() }
    };
    assert!(plan(head).await, "HEAD → other: reused");
    assert!(!plan(other).await, "another diff: diffed again, and b.txt isn't touched");
}

/// An autostashed rebase restores the staged/unstaged split and the untracked file exactly,
/// with no `git status` of the restore's own: the plan's and the lists' after the write.
#[tokio::test]
async fn an_autostashed_rebase_restores_everything_with_two_status_reads() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("e.txt", "local commit\n");
    r.git(&["add", "e.txt"]);
    r.git(&["commit", "-q", "-m", "local"]);
    r.write("a.txt", "a staged\n");
    r.git(&["add", "a.txt"]);
    r.write("b.txt", &lines(12, &[(1, "b staged")]));
    r.git(&["add", "b.txt"]);
    r.write("b.txt", &lines(12, &[(1, "b staged"), (12, "b unstaged")]));
    r.write("c.txt", "untracked\n");
    let split = |r: &TestRepo| (r.git(&["diff", "--cached"]), r.git(&["diff"]));
    let before = split(&r);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let from = api.command_log().next_id();
    let go = Request::Integrate {
        repo: id,
        worktree: wt(&r),
        kind: crate::write::integrate::IntegrateKind::Rebase,
        target: "other".into(),
        update_refs: None,
        ff_only: None,
        expect: Expect::default(),
        confirm: Confirm { autostash: true },
    };
    let res = api.dispatch(go).await.unwrap();
    assert_eq!(res["outcome"]["status"], "done");
    assert_eq!(r.git(&["log", "-1", "--format=%s", "HEAD~"]), "other edits d", "rebased");
    assert_eq!(split(&r), before, "the staged/unstaged split comes back (--index)");
    assert_eq!(std::fs::read_to_string(r.path().join("c.txt")).unwrap(), "untracked\n");
    assert_eq!(stashes(&r), "", "a clean restore drops the stash");
    assert!(res["journal"]["banners"].as_array().unwrap().is_empty());
    let ran: Vec<String> =
        api.command_log().entries().iter().filter(|e| e.id > from).map(|e| e.args.join(" ")).collect();
    assert!(ran.iter().any(|c| c.contains("stash apply --index")), "{ran:?}");
    assert_eq!(ran.iter().filter(|c| c.starts_with("status")).count(), 2, "{ran:?}");
}

/// The same rebase, where the restore conflicts: the conflict is still found and reported
/// (from the index), and the stash is kept with its banner.
#[tokio::test]
async fn an_autostashed_rebase_whose_restore_conflicts_reports_it() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("e.txt", "local commit\n");
    r.git(&["add", "e.txt"]);
    r.git(&["commit", "-q", "-m", "local"]);
    r.write("d.txt", &lines(20, &[(20, "mine")]));
    let api = api(data.path());
    let id = open(&api, &r).await;
    let go = Request::Integrate {
        repo: id,
        worktree: wt(&r),
        kind: crate::write::integrate::IntegrateKind::Rebase,
        target: "other".into(),
        update_refs: None,
        ff_only: None,
        expect: Expect::default(),
        confirm: Confirm { autostash: true },
    };
    let res = api.dispatch(go).await.unwrap();
    assert_eq!(res["outcome"]["status"], "done");
    assert_eq!(stashes(&r), "On main: autostash before rebase onto other", "kept");
    let banner = &res["journal"]["banners"][0];
    assert_eq!((banner["kind"].as_str(), banner["files"].as_u64()), (Some("autostashConflicts"), Some(1)));
    assert_eq!(r.git(&["diff", "--name-only", "--diff-filter=U"]), "d.txt");
}

/// No overlap, no autostash: an untouched file keeps its mtime.
#[tokio::test]
async fn no_overlap_means_no_autostash() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("b.txt", &lines(12, &[(3, "mine")]));
    let mtime = std::fs::metadata(r.path().join("b.txt")).unwrap().modified().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    switch(&api, id, &r, "other", false).await.unwrap();
    assert_eq!(std::fs::metadata(r.path().join("b.txt")).unwrap().modified().unwrap(), mtime);
    let ran: Vec<String> = api.command_log().entries().iter().map(|c| c.args.join(" ")).collect();
    assert!(!ran.iter().any(|c| c.starts_with("stash")), "{ran:?}");
}

/// A restore that would conflict asks first, before anything runs.
#[tokio::test]
async fn a_predicted_conflict_asks_first_and_changes_nothing() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("d.txt", &lines(20, &[(20, "mine")]));
    let api = api(data.path());
    let id = open(&api, &r).await;
    let err = switch(&api, id, &r, "other", false).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Conflict);
    assert_eq!(
        err.detail,
        Some(crate::error::ErrorDetail::AutostashConflict { paths: vec!["d.txt".into()], target: "other".into() })
    );
    assert_eq!(r.git(&["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    assert_eq!(stashes(&r), "");
}

/// Confirmed, the restore conflicts; the stash is kept, recorded, and the banner shows.
#[tokio::test]
async fn a_conflicting_restore_keeps_the_stash_and_shows_the_banner() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("d.txt", &lines(20, &[(20, "mine")]));
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = switch(&api, id, &r, "other", true).await.unwrap();
    assert_eq!(stashes(&r), "On main: autostash before checkout other", "kept, with git's subject");
    let banner = &res["journal"]["banners"][0];
    assert_eq!(banner["kind"], "autostashConflicts");
    assert_eq!(banner["files"], 1);
    assert_eq!(banner["stashMessage"], "autostash before checkout other");
    assert_eq!(banner["target"], "other");
}

/// "Conflicts in index" refuses the restore: nothing changed, the stash is kept. Once the
/// conflict is gone, Apply restores it and drops the stash.
#[tokio::test]
async fn a_refused_restore_is_applied_later_from_the_banner() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("d.txt", &lines(20, &[(20, "mine")]));
    r.git(&["add", "d.txt"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = switch(&api, id, &r, "other", true).await.unwrap();
    let banner = res["journal"]["banners"][0].clone();
    assert_eq!(banner["kind"], "autostashRefused");
    let entry = banner["entry"].as_u64().unwrap();
    // Back where the stash came from (outside GitVolt), the stash applies cleanly.
    r.git(&["switch", "-q", "main"]);
    let applied = api
        .dispatch(Request::ApplyKeptStash {
            repo: id,
            worktree: wt(&r),
            entry,
            without_index: Some(false),
            confirm_autostash: None,
        })
        .await
        .unwrap();
    assert!(applied["journal"]["banners"].as_array().unwrap().is_empty());
    assert_eq!(stashes(&r), "", "a clean apply drops it");
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "d.txt", "with what was staged");
}

#[tokio::test]
async fn apply_asks_before_dropping_what_was_staged() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("d.txt", &lines(20, &[(20, "mine")]));
    r.git(&["add", "d.txt"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = switch(&api, id, &r, "other", true).await.unwrap();
    let entry = res["journal"]["banners"][0]["entry"].as_u64().unwrap();
    let err = api
        .dispatch(Request::ApplyKeptStash {
            repo: id,
            worktree: wt(&r),
            entry,
            without_index: Some(false),
            confirm_autostash: None,
        })
        .await
        .unwrap_err();
    assert_eq!(err.detail, Some(crate::error::ErrorDetail::ApplyWithoutIndex), "git refused the index again: ask");
    let res = api
        .dispatch(Request::ApplyKeptStash {
            repo: id,
            worktree: wt(&r),
            entry,
            without_index: Some(true),
            confirm_autostash: None,
        })
        .await
        .unwrap();
    assert_eq!(
        res["journal"]["banners"][0]["kind"], "autostashConflicts",
        "applied without the index, with conflicts: the stash stays"
    );
}

#[tokio::test]
async fn dismiss_keeps_the_stash_and_drop_stash_drops_it() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("d.txt", &lines(20, &[(20, "mine")]));
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = switch(&api, id, &r, "other", true).await.unwrap();
    let entry = res["journal"]["banners"][0]["entry"].as_u64().unwrap();
    let state = api
        .dispatch(Request::DismissBanner { repo: id, worktree: wt(&r), entry, drop_stash: Some(false) })
        .await
        .unwrap();
    assert!(state["banners"].as_array().unwrap().is_empty());
    assert_eq!(stashes(&r), "On main: autostash before checkout other", "× is explicit: the stash stays");
    // Another conflicted autostash; its Drop stash drops it.
    r.git(&["reset", "-q", "--hard"]);
    r.git(&["stash", "drop", "-q"]);
    r.switch("main");
    r.write("d.txt", &lines(20, &[(20, "mine")]));
    let res = switch(&api, id, &r, "other", true).await.unwrap();
    assert_eq!(res["journal"]["banners"][0]["kind"], "autostashConflicts");
    let entry = res["journal"]["banners"][0]["entry"].as_u64().unwrap();
    let state = api
        .dispatch(Request::DismissBanner { repo: id, worktree: wt(&r), entry, drop_stash: Some(true) })
        .await
        .unwrap();
    assert!(state["banners"].as_array().unwrap().is_empty());
    assert_eq!(stashes(&r), "");
}

/// A refused stash was never applied; dropping it would lose the only copy.
#[tokio::test]
async fn drop_stash_is_refused_for_a_stash_that_was_never_applied() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("d.txt", &lines(20, &[(20, "mine")]));
    r.git(&["add", "d.txt"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = switch(&api, id, &r, "other", true).await.unwrap();
    assert_eq!(res["journal"]["banners"][0]["kind"], "autostashRefused");
    let entry = res["journal"]["banners"][0]["entry"].as_u64().unwrap();
    let err = api
        .dispatch(Request::DismissBanner { repo: id, worktree: wt(&r), entry, drop_stash: Some(true) })
        .await
        .unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InvalidInput);
    assert_eq!(stashes(&r), "On main: autostash before checkout other");
}

/// GitVolt stopped mid-discard; after the restart the file is edited; Restore
/// asks first, autostashes the edit (only that path), then puts the snapshot back.
#[tokio::test]
async fn a_recovery_restore_keeps_edits_made_after_the_restart() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("a.txt", "before the crash\n");
    r.write("b.txt", &lines(12, &[(1, "unrelated")]));
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res =
        test_intents::run(&api, id, &wt(&r), Expect::default(), TestIntent::Discard { paths: vec!["a.txt".into()] })
            .await
            .unwrap();
    let entry = res["journal"]["undo"]["entry"].as_u64().unwrap();
    // As if GitVolt had stopped mid-operation: the entry waits in recovery.
    api.journal(&crate::platform::fs::canonicalize(r.path()).unwrap())
        .unwrap()
        .update(|j| {
            let e = j.undo.pop().unwrap();
            j.recovery.push(e);
        })
        .unwrap();
    r.write("a.txt", "edited after the restart\n");
    let unrelated = std::fs::metadata(r.path().join("b.txt")).unwrap().modified().unwrap();
    let apply = |confirm| Request::ApplyKeptStash {
        repo: id,
        worktree: wt(&r),
        entry,
        without_index: None,
        confirm_autostash: confirm,
    };
    let err = api.dispatch(apply(None)).await.unwrap_err();
    assert_eq!(
        err.detail,
        Some(crate::error::ErrorDetail::AutostashConflict {
            paths: vec!["a.txt".into()],
            target: "discard a.txt".into()
        }),
        "ask first"
    );
    assert_eq!(
        std::fs::read_to_string(r.path().join("a.txt")).unwrap(),
        "edited after the restart\n",
        "asking changes nothing"
    );
    let res = api.dispatch(apply(Some(true))).await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "before the crash\n", "the snapshot is back");
    assert_eq!(r.git(&["show", "stash@{0}:a.txt"]), "edited after the restart", "the edit is kept");
    assert_eq!(r.git(&["stash", "show", "--name-only", "stash@{0}"]), "a.txt", "only the restored path");
    assert_eq!(std::fs::metadata(r.path().join("b.txt")).unwrap().modified().unwrap(), unrelated);
    let banners = res["journal"]["banners"].as_array().unwrap();
    assert_eq!(banners.len(), 1, "{banners:?}");
    assert_eq!(banners[0]["kind"], "autostashRefused");
}

/// Git stored the stash, then failed cleaning the worktree. The stash is
/// recorded, restored where it can be, and kept with a banner; the failed write leaves no
/// journal entry (m10).
#[cfg(unix)] // a read-only folder (Windows ignores the read-only bit on folders)
#[tokio::test]
async fn a_push_that_fails_after_git_stored_the_stash_is_kept() {
    if crate::platform::fs::is_root() {
        return;
    }
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("d.txt", &lines(20, &[(1, "mine")]));
    r.write("ro/u.txt", "untracked in a read-only dir\n");
    let ro = r.path().join("ro");
    crate::platform::fs::set_mode(&ro, 0o555).unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = switch(&api, id, &r, "other", false).await;
    crate::platform::fs::set_mode(&ro, 0o755).unwrap();
    assert!(res.is_err(), "{res:?}");
    assert_eq!(stashes(&r), "On main: autostash before checkout other", "git stored it");
    let state = api.dispatch(Request::JournalState { repo: id, worktree: wt(&r) }).await.unwrap();
    assert_eq!(state["banners"].as_array().unwrap().len(), 1, "{state}");
    assert!(state["undo"].is_null(), "the checkout that never happened isn't undoable");
    assert_eq!(std::fs::read_to_string(r.path().join("d.txt")).unwrap(), lines(20, &[(1, "mine")]));
}

/// A Cancel stops the checkout (its slow hook), never the restore.
#[tokio::test]
async fn a_cancel_during_the_op_still_restores_the_autostash() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.hook("post-checkout", "#!/bin/sh\nsleep 5\n");
    r.write("d.txt", &lines(20, &[(1, "mine")]));
    let api = api(data.path());
    let id = open(&api, &r).await;
    let mut rx = api.subscribe();
    // Event-driven: once the save step ends the checkout runs (its hook sleeps 5 s), so a
    // Cancel then is the op's, never the save's (a Cancel during a stash step is a Stop).
    let cancel = async {
        loop {
            if let Ok(crate::events::AppEvent::OpStashStep { op, step: None, .. }) = rx.recv().await {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                api.dispatch(Request::CancelOp { op }).await.unwrap();
                return;
            }
        }
    };
    let (res, ()) = tokio::join!(switch(&api, id, &r, "other", false), cancel);
    assert_eq!(res.unwrap_err().kind, GbErrorKind::Cancelled);
    assert_eq!(stashes(&r), "", "restored and dropped");
    assert!(std::fs::read_to_string(r.path().join("d.txt")).unwrap().starts_with("mine\n"), "the change is back");
    let state = api.dispatch(Request::JournalState { repo: id, worktree: wt(&r) }).await.unwrap();
    assert!(state["banners"].as_array().unwrap().is_empty());
}

/// The user's own stash on the stack is never the one dropped.
#[tokio::test]
async fn an_unrelated_stash_is_never_dropped() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write("a.txt", "the user's stash\n");
    r.git(&["stash", "push", "-q", "-m", "mine"]);
    r.write("d.txt", &lines(20, &[(1, "mine")]));
    let api = api(data.path());
    let id = open(&api, &r).await;
    switch(&api, id, &r, "other", false).await.unwrap();
    assert_eq!(stashes(&r), "On main: mine");
}

fn banners(v: &serde_json::Value) -> Vec<serde_json::Value> {
    v["banners"].as_array().cloned().unwrap_or_default()
}

async fn state(api: &Api, id: u32, r: &TestRepo) -> serde_json::Value {
    api.dispatch(Request::JournalState { repo: id, worktree: wt(r) }).await.unwrap()
}

/// On real git: the target adds a file that's untracked here. The tracked change
/// comes back, the untracked file can't: "partly restored", and Drop is refused.
#[tokio::test]
async fn a_partial_restore_keeps_the_stash_and_refuses_drop() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.switch_new("adds");
    r.write("u.txt", "tracked on adds\n");
    r.git(&["add", "u.txt"]);
    r.git(&["commit", "-q", "-m", "adds u"]);
    r.switch("main");
    r.write("u.txt", "untracked here\n");
    r.write("d.txt", &lines(20, &[(1, "mine")]));
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = switch(&api, id, &r, "adds", true).await.unwrap();
    let b = &res["journal"]["banners"][0];
    assert_eq!((b["kind"].as_str(), b["canDrop"].as_bool()), (Some("autostashPartial"), Some(false)), "{b}");
    assert!(
        std::fs::read_to_string(r.path().join("d.txt")).unwrap().starts_with("mine\n"),
        "the tracked change came back"
    );
    let entry = b["entry"].as_u64().unwrap();
    let err = api
        .dispatch(Request::DismissBanner { repo: id, worktree: wt(&r), entry, drop_stash: Some(true) })
        .await
        .unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InvalidInput);
    assert_eq!(r.git(&["show", "stash@{0}^3:u.txt"]), "untracked here", "the stash still has the only copy");
}

/// A binary conflict keeps only the current version in the worktree; the banner
/// says so, for the warning before Drop.
#[tokio::test]
async fn a_binary_conflict_is_flagged() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.write_bytes("b.bin", b"\0base\0");
    r.git(&["add", "b.bin"]);
    r.git(&["commit", "-q", "-m", "bin"]);
    r.switch_new("bin2");
    r.write_bytes("b.bin", b"\0theirs\0");
    r.git(&["commit", "-q", "-am", "bin2"]);
    r.switch("main");
    r.write_bytes("b.bin", b"\0mine\0");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let res = switch(&api, id, &r, "bin2", true).await.unwrap();
    let b = &res["journal"]["banners"][0];
    assert_eq!(
        (b["kind"].as_str(), b["binary"].as_bool(), b["canDrop"].as_bool()),
        (Some("autostashConflicts"), Some(true), Some(true)),
        "{b}"
    );
}

/// GitVolt died right after git stored the stash, before it heard back. The
/// record written ahead finds the stash by its message at the next start; one whose push
/// stored nothing goes.
#[tokio::test]
async fn a_crash_right_after_the_push_raises_the_banner_at_the_next_start() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let dead = crate::journal::Owner { pid: 1, start: 0, instance: u64::MAX };
    let record = |message: &str| KeptStash {
        id: 0,
        oid: None,
        stash_before: None,
        message: message.into(),
        label: "checkout other".into(),
        target: Some("other".into()),
        reason: KeptReason::Pending,
        created_ms: 1,
        owner: Some(dead.clone()),
    };
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    let (found, gone) = {
        let first = api(data.path());
        let store = first.journal(&root).unwrap();
        store
            .update(|j| {
                (j.keep(record("autostash before checkout other")), j.keep(record("autostash before checkout nothing")))
            })
            .unwrap()
    };
    r.write("d.txt", &lines(20, &[(1, "mine")]));
    r.git(&["stash", "push", "-q", "--include-untracked", "-m", "autostash before checkout other"]);
    let oid = r.git(&["rev-parse", "refs/stash"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let b = banners(&state(&api, id, &r).await);
    assert_eq!(b.len(), 1, "{b:?}");
    assert_eq!(
        (b[0]["kind"].as_str(), b[0]["entry"].as_u64(), b[0]["stash"].as_str()),
        (Some("recovery"), Some(found), Some(oid.as_str()))
    );
    assert!(api.journal(&root).unwrap().load().unwrap().kept_mut(gone).is_none());
    // Its Apply brings the changes back.
    api.dispatch(Request::ApplyKeptStash {
        repo: id,
        worktree: wt(&r),
        entry: found,
        without_index: None,
        confirm_autostash: None,
    })
    .await
    .unwrap();
    assert!(std::fs::read_to_string(r.path().join("d.txt")).unwrap().starts_with("mine\n"));
    assert_eq!(stashes(&r), "");
}

/// The `slow` filter: its smudge sleeps (only once `marker` exists, if given).
fn slow_filter(r: &TestRepo, marker: Option<&Path>) {
    r.write(".gitattributes", "*.slow filter=slow\n");
    r.write("s.slow", "slow\n");
    r.git(&["add", ".gitattributes", "s.slow"]);
    r.git(&["commit", "-q", "-m", "slow"]);
    // `other` has it too: the switch doesn't touch it.
    r.switch("other");
    r.git(&["merge", "-q", "-m", "slow too", "main"]);
    r.switch("main");
    let smudge = match marker {
        Some(m) => format!("sh -c 'if [ -f {} ]; then sleep 30; fi; cat'", crate::platform::fs::to_git_path(m)),
        None => "sh -c 'sleep 30; cat'".to_string(),
    };
    r.git(&["config", "filter.slow.smudge", &smudge]);
    r.git(&["config", "filter.slow.clean", "cat"]);
}

/// A Cancel while the push runs is a Stop: git's process group is stopped, the
/// stash git stored stays (`Stopped`), the op doesn't run, and nothing is restored.
#[tokio::test]
async fn a_stop_during_the_push_keeps_the_stash_and_skips_the_op() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    slow_filter(&r, None);
    // The filter says when it runs: by then git has stored the stash (a fixed wait can end
    // before that on a loaded machine).
    let smudging = r.root().join("smudging");
    let smudge = format!("sh -c 'touch {}; sleep 30; cat'", crate::platform::fs::to_git_path(&smudging));
    r.git(&["config", "filter.slow.smudge", &smudge]);
    r.write("d.txt", &lines(20, &[(1, "mine")]));
    r.write("s.slow", "slow, edited\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let mut rx = api.subscribe();
    let stop = async {
        loop {
            let Ok(ev) = tokio::time::timeout(std::time::Duration::from_secs(20), rx.recv()).await else { return };
            if let Ok(crate::events::AppEvent::OpStashStep {
                op, step: Some(crate::events::StashStep::Saving), ..
            }) = ev
            {
                crate::write::test_support::appears(&smudging).await;
                api.dispatch(Request::CancelOp { op }).await.unwrap();
                return;
            }
        }
    };
    let started = std::time::Instant::now();
    let (res, ()) = tokio::join!(switch(&api, id, &r, "other", false), stop);
    assert!(started.elapsed() < std::time::Duration::from_secs(20), "the filter was stopped: {res:?}");
    let err = res.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Other, "a failure, so the queue behind it stops");
    assert!(err.message.starts_with("Stopped saving your changes"), "{}", err.message);
    assert_eq!(r.git(&["rev-parse", "--abbrev-ref", "HEAD"]), "main", "the op didn't run");
    assert_eq!(stashes(&r), "On main: autostash before checkout other");
    let b = banners(&state(&api, id, &r).await);
    assert_eq!((b[0]["kind"].as_str(), b[0]["canDrop"].as_bool()), (Some("autostashStopped"), Some(false)));
}

/// The limit stops a hung apply: kept as `Stopped` (partly restored), the write
/// fails, and Drop is refused.
#[tokio::test]
async fn the_limit_stops_a_hung_restore() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let marker = r.root().join("restore-hangs");
    slow_filter(&r, Some(&marker));
    r.hook("post-checkout", &format!("#!/bin/sh\ntouch {}\n", crate::platform::fs::to_git_path(&marker)));
    r.write("d.txt", &lines(20, &[(1, "mine")]));
    r.write("s.slow", "slow, edited\n");
    let api = api(data.path()).with_autostash_timeout(std::time::Duration::from_secs(2));
    let id = open(&api, &r).await;
    let err = switch(&api, id, &r, "other", false).await.unwrap_err();
    assert!(err.message.starts_with("Stopped restoring your changes"), "{}", err.message);
    assert_eq!(stashes(&r), "On main: autostash before checkout other");
    let b = banners(&state(&api, id, &r).await);
    assert_eq!((b[0]["kind"].as_str(), b[0]["canDrop"].as_bool()), (Some("autostashPartial"), Some(false)));
    let entry = b[0]["entry"].as_u64().unwrap();
    assert_eq!(
        api.dispatch(Request::DismissBanner { repo: id, worktree: wt(&r), entry, drop_stash: Some(true) })
            .await
            .unwrap_err()
            .kind,
        GbErrorKind::InvalidInput
    );
}

/// A stash whose write is still running can't be applied or dismissed.
#[tokio::test]
async fn a_running_writes_stash_is_left_alone() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let owner = api.owner().unwrap();
    let entry = api
        .journal(&crate::platform::fs::canonicalize(r.path()).unwrap())
        .unwrap()
        .update(|j| {
            j.keep(KeptStash {
                id: 0,
                oid: Some("a".repeat(40)),
                stash_before: None,
                message: "autostash before checkout x".into(),
                label: "checkout x".into(),
                target: None,
                reason: KeptReason::Pending,
                created_ms: 1,
                owner: Some(owner),
            })
        })
        .unwrap();
    let err = api
        .dispatch(Request::ApplyKeptStash {
            repo: id,
            worktree: wt(&r),
            entry,
            without_index: None,
            confirm_autostash: None,
        })
        .await
        .unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InvalidInput);
    let err = api
        .dispatch(Request::DismissBanner { repo: id, worktree: wt(&r), entry, drop_stash: Some(false) })
        .await
        .unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InvalidInput);
}

/// Hooks: post-checkout output streams to Activity.
#[tokio::test]
async fn post_checkout_output_streams() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.hook("post-checkout", "#!/bin/sh\necho 'post-checkout ran'\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let mut rx = api.subscribe();
    switch(&api, id, &r, "other", false).await.unwrap();
    let mut lines = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let crate::events::AppEvent::OpOutput { line, .. } = ev {
            lines.push(line);
        }
    }
    assert!(lines.contains(&"post-checkout ran".to_string()), "{lines:?}");
}

#[cfg(unix)] // signing: the test's gpg/ssh-keygen wrappers are sh scripts (not yet on Windows)
#[tokio::test]
async fn the_autostash_plumbing_never_signs() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    if !r.signing_ssh() {
        return;
    }
    r.write("d.txt", &lines(20, &[(1, "mine")]));
    let api = api(data.path());
    let id = open(&api, &r).await;
    switch(&api, id, &r, "other", false).await.unwrap();
    assert_eq!(r.sign_count(), 0);
}

use super::*;
use crate::api::{Api, Request};
use crate::events::AppEvent;
use crate::git::GitCli;
use crate::log::CommandLog;
use crate::testing::{TestRepo, fixtures, isolated_git_env};
use crate::write::integrate::IntegrateKind;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn api() -> (Api, tempfile::TempDir) {
    let data = tempfile::tempdir().unwrap();
    (
        Api::new(GitCli::new(Arc::new(CommandLog::new(5000))).with_env(isolated_git_env()), None)
            .with_data_dir(data.path().to_path_buf()),
        data,
    )
}

async fn open(api: &Api, path: &Path) -> u32 {
    api.dispatch(Request::OpenRepo { path: path.display().to_string() }).await.unwrap()["id"].as_u64().unwrap() as u32
}

fn wt(p: &Path) -> String {
    crate::platform::fs::canonicalize(p).unwrap().display().to_string()
}

async fn rebase(
    api: &Api,
    id: u32,
    r: &Path,
    target: &str,
    update_refs: Option<bool>,
) -> Result<serde_json::Value, crate::error::GbError> {
    api.dispatch(Request::Integrate {
        repo: id,
        worktree: wt(r),
        kind: IntegrateKind::Rebase,
        target: target.into(),
        update_refs,
        expect: Default::default(),
        ff_only: None,
        confirm: Default::default(),
    })
    .await
}

async fn control(api: &Api, id: u32, r: &Path, action: RebaseAction) -> serde_json::Value {
    api.dispatch(Request::RebaseControl { repo: id, worktree: wt(r), action, message: None }).await.unwrap()
}

/// Continue commits the stopped pick with the commit panel's edited message.
#[tokio::test]
async fn continue_uses_the_edited_message() {
    let r = rebase_conflict();
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    rebase(&api, id, r.path(), "main", None).await.unwrap();
    r.write("c.txt", "resolved\n");
    r.git(&["add", "c.txt"]);
    let res = api
        .dispatch(Request::RebaseControl {
            repo: id,
            worktree: wt(r.path()),
            action: RebaseAction::Continue,
            message: Some("Fix x properly\n\nWith a body.".into()),
        })
        .await
        .unwrap();
    assert_eq!(res["outcome"]["status"], "done");
    assert_eq!(r.git(&["log", "-1", "--format=%B"]).trim_end(), "Fix x properly\n\nWith a body.");
}

/// An `edit` stop (started outside GitVolt): git already made the commit, so an edited
/// message amends it before Continue.
#[tokio::test]
async fn continue_after_an_edit_stop_amends_the_message() {
    let r = TestRepo::new();
    r.commit("base");
    r.commit("second");
    r.git(&["-c", "sequence.editor=sed -i.orig 1s/^pick/edit/", "rebase", "-q", "-i", "HEAD~1"]);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let res = api
        .dispatch(Request::RebaseControl {
            repo: id,
            worktree: wt(r.path()),
            action: RebaseAction::Continue,
            message: Some("second, renamed".into()),
        })
        .await
        .unwrap();
    assert_eq!(res["outcome"]["status"], "done");
    assert_eq!(r.git(&["log", "-1", "--format=%s"]), "second, renamed");
    assert_eq!(r.git(&["rev-list", "--count", "HEAD"]), "2");
}

/// At an `edit` stop where the user committed again (a split), HEAD isn't the
/// commit git stopped at: Continue amends nothing, whatever message it's sent.
#[tokio::test]
async fn an_edit_stop_where_head_moved_is_not_amended() {
    let r = TestRepo::new();
    r.commit("base");
    r.commit("second");
    r.git(&["-c", "sequence.editor=sed -i.orig 1s/^pick/edit/", "rebase", "-q", "-i", "HEAD~1"]);
    r.git(&["commit", "-q", "--allow-empty", "-m", "split piece"]);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let res = api
        .dispatch(Request::RebaseControl {
            repo: id,
            worktree: wt(r.path()),
            action: RebaseAction::Continue,
            message: Some("second".into()),
        })
        .await
        .unwrap();
    assert_eq!(res["outcome"]["status"], "done");
    assert_eq!(r.git(&["log", "-2", "--format=%s"]), "split piece\nsecond", "the split piece kept its own message");
}

fn tips(r: &TestRepo) -> Vec<String> {
    ["feature/a", "feature/b", "feature/c"].iter().map(|b| r.git(&["rev-parse", b])).collect()
}

/// Stacks: ticked, the three branches move; undo restores every ref.
#[tokio::test]
async fn a_stack_moves_together_and_undo_restores_every_ref() {
    let r = TestRepo::new();
    fixtures::stack(&r);
    let before = tips(&r);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let res = rebase(&api, id, r.path(), "main", Some(true)).await.unwrap();
    // The branch's 3 commits, not git's counter (which counts the update-ref steps).
    assert_eq!(res["outcome"], serde_json::json!({"status": "done", "commits": 3, "fastForward": false}));
    let main = r.git(&["rev-parse", "main"]);
    for b in ["feature/a", "feature/b", "feature/c"] {
        assert!(r.try_git(&["merge-base", "--is-ancestor", &main, b]).is_ok(), "{b} is on main now");
    }
    assert_eq!(res["journal"]["undo"]["label"], "rebase feature/c onto main");
    let entry = res["journal"]["undo"]["entry"].as_u64().unwrap();
    api.dispatch(Request::Undo {
        repo: id,
        worktree: wt(r.path()),
        entry,
        confirm: None,
        confirm_autostash: None,
        without_index: None,
        confirm_discard: None,
    })
    .await
    .unwrap();
    assert_eq!(tips(&r), before, "undo moved the stacked branches back too");
    assert_eq!(r.git(&["branch", "--show-current"]), "feature/c");
}

/// Unticked, only `X` moves.
#[tokio::test]
async fn unticked_only_the_checked_out_branch_moves() {
    let r = TestRepo::new();
    fixtures::stack(&r);
    let before = tips(&r);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    rebase(&api, id, r.path(), "main", Some(false)).await.unwrap();
    let after = tips(&r);
    assert_eq!((&after[0], &after[1]), (&before[0], &before[1]));
    assert_ne!(after[2], before[2]);
}

/// feature changes c.txt, main changes it too; d.txt has an uncommitted change. HEAD: feature.
fn rebase_conflict() -> TestRepo {
    let r = TestRepo::new();
    r.write("c.txt", "base\n");
    r.write("d.txt", "d\n");
    r.git(&["add", "c.txt", "d.txt"]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.switch_new("feature");
    r.write("c.txt", "feature\n");
    r.git(&["commit", "-q", "-am", "Fix x"]);
    r.switch("main");
    r.write("c.txt", "main\n");
    r.git(&["commit", "-q", "-am", "main"]);
    r.switch("feature");
    r.write("d.txt", "dirty\n");
    r
}

/// Stopped on conflicts, the rebase pauses with its autostash; Continue completes it,
/// the autostash comes back, and Undo is one "rebase" step.
#[tokio::test]
async fn a_stopped_rebase_continues_to_completion() {
    let r = rebase_conflict();
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let res = rebase(&api, id, r.path(), "main", None).await.unwrap();
    assert_eq!(res["outcome"], serde_json::json!({"status": "stopped", "kind": "rebase", "files": 1}));
    assert_eq!(res["journal"]["paused"]["kind"], "rebase");
    assert_eq!(std::fs::read_to_string(r.path().join("d.txt")).unwrap(), "d\n");
    r.write("c.txt", "resolved\n");
    r.git(&["add", "c.txt"]);
    let res = control(&api, id, r.path(), RebaseAction::Continue).await;
    assert_eq!(res["outcome"]["status"], "done");
    assert!(res["journal"]["paused"].is_null());
    assert_eq!(res["journal"]["undo"]["label"], "rebase feature onto main");
    assert_eq!(std::fs::read_to_string(r.path().join("d.txt")).unwrap(), "dirty\n");
    assert_eq!(r.git(&["log", "-1", "--format=%s"]), "Fix x", "git reused the commit's message");
}

#[tokio::test]
async fn abort_restores_the_branch_and_the_autostash_and_skip_drops_the_commit() {
    let r = rebase_conflict();
    let tip = r.git(&["rev-parse", "feature"]);
    let (api, data) = api();
    let id = open(&api, r.path()).await;
    rebase(&api, id, r.path(), "main", None).await.unwrap();
    let res = control(&api, id, r.path(), RebaseAction::Abort).await;
    assert_eq!(res["outcome"]["status"], "aborted");
    assert_eq!(r.git(&["rev-parse", "feature"]), tip);
    assert_eq!(std::fs::read_to_string(r.path().join("d.txt")).unwrap(), "dirty\n");
    let git_dir = crate::platform::fs::canonicalize(r.path().join(".git")).unwrap();
    assert!(
        crate::journal::JournalStore::new(data.path(), &git_dir, &crate::platform::fs::canonicalize(r.path()).unwrap())
            .load()
            .unwrap()
            .undo
            .is_empty()
    );

    rebase(&api, id, r.path(), "main", None).await.unwrap();
    let res = control(&api, id, r.path(), RebaseAction::Skip).await;
    assert_eq!(res["outcome"]["status"], "done");
    assert_eq!(r.git(&["rev-parse", "feature"]), r.git(&["rev-parse", "main"]), "the only commit was skipped");
}

/// False completion: aborted in a terminal, then reset to the target. The
/// branch now holds the target, but the rebase didn't complete: the entry goes, the autostash
/// comes back.
#[tokio::test]
async fn an_outside_abort_then_a_reset_to_the_target_settles_as_an_abort() {
    let r = rebase_conflict();
    let (api, data) = api();
    let id = open(&api, r.path()).await;
    rebase(&api, id, r.path(), "main", None).await.unwrap();
    r.git(&["rebase", "--abort"]);
    r.git(&["reset", "-q", "--hard", "main"]);
    let res = api.dispatch(Request::SettlePaused { repo: id, worktree: wt(r.path()) }).await.unwrap();
    assert!(res["journal"]["paused"].is_null());
    let git_dir = crate::platform::fs::canonicalize(r.path().join(".git")).unwrap();
    assert!(
        crate::journal::JournalStore::new(data.path(), &git_dir, &crate::platform::fs::canonicalize(r.path()).unwrap())
            .load()
            .unwrap()
            .undo
            .is_empty(),
        "not recorded as a rebase"
    );
    assert_eq!(std::fs::read_to_string(r.path().join("d.txt")).unwrap(), "dirty\n");
}

/// False abort: the target moved during the pause (a fetch, another worktree).
/// Continue still completes the rebase it paused, onto the commit it started with.
#[tokio::test]
async fn a_target_that_moves_during_the_pause_doesnt_turn_continue_into_an_abort() {
    let r = rebase_conflict();
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    rebase(&api, id, r.path(), "main", None).await.unwrap();
    let moved = r.git(&["commit-tree", "main^{tree}", "-p", "main", "-m", "moved"]);
    r.git(&["update-ref", "refs/heads/main", &moved]);
    r.write("c.txt", "resolved\n");
    r.git(&["add", "c.txt"]);
    let res = control(&api, id, r.path(), RebaseAction::Continue).await;
    assert_eq!(res["outcome"]["status"], "done");
    assert!(res["journal"]["paused"].is_null());
    assert_eq!(
        res["journal"]["undo"]["label"], "rebase feature onto main",
        "the completed rebase is still one undo step"
    );
    assert_eq!(std::fs::read_to_string(r.path().join("d.txt")).unwrap(), "dirty\n");
}

/// The watcher can't see a pick (`msgnum` sits in `rebase-merge/`),
/// so the tap carries each one. With picks slower than a tick, every step arrives, and so
/// does a graph reload per pick. Each pick's commit waits (its `prepare-commit-msg` hook)
/// until its step and the reload of the HEAD before it (the checkout of `main`, then each
/// pick's commit) have arrived, whichever first, so a poll never lands mid-pick, however
/// loaded the machine.
#[tokio::test(flavor = "multi_thread")]
async fn each_pick_reaches_the_ui_as_a_step_and_a_graph_reload() {
    let r = TestRepo::new();
    fixtures::stack(&r);
    let gate = tempfile::tempdir().unwrap();
    let g = crate::platform::fs::to_git_path(gate.path());
    // The nth commit waits for `go-n`: 10 s at most, so a missing reload fails, not hangs.
    r.hook("prepare-commit-msg", &format!("#!/bin/sh\ng='{g}'\nn=$(( $(cat \"$g/n\" 2>/dev/null || echo 0) + 1 ))\necho $n > \"$g/n\"\ni=0\nwhile [ ! -e \"$g/go-$n\" ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done\n"));
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let mut rx = api.subscribe();
    // The write's own refresh (`repoChanged`, then `refsUpdated`) comes after the run.
    let (mut steps, mut reloads, mut announced, mut released) = (Vec::new(), 0, false, 0);
    let mut seen = |ev: AppEvent| {
        match ev {
            AppEvent::OpProgress { step: Some(s), .. } => steps.push((s.n, s.m)),
            AppEvent::RefsUpdated { .. } if !announced => reloads += 1,
            AppEvent::RepoChanged { .. } => announced = true,
            _ => {}
        }
        let step = steps.last().map_or(0, |s| s.0);
        while released < step.min(reloads) {
            released += 1;
            std::fs::write(gate.path().join(format!("go-{released}")), "").unwrap();
        }
    };
    let run = rebase(&api, id, r.path(), "main", Some(false));
    tokio::pin!(run);
    let res = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            tokio::select! {
                res = &mut run => break res,
                Ok(ev) = rx.recv() => seen(ev),
            }
        }
    })
    .await
    .expect("the rebase ends")
    .unwrap();
    while let Ok(ev) = rx.try_recv() {
        seen(ev);
    }
    assert_eq!(res["outcome"], serde_json::json!({"status": "done", "commits": 3, "fastForward": false}));
    assert_eq!(steps, vec![(1, 3), (2, 3), (3, 3)]);
    assert!(reloads >= 3, "a graph reload per pick, before the end's: {reloads}");
}

/// The HEAD poll's `refsUpdated` comes only when HEAD moved: a detached HEAD (as during a
/// rebase) and a branch's, in the main worktree and a linked one.
#[test]
fn the_head_poll_announces_only_a_head_that_moved() {
    let r = TestRepo::new();
    r.commit("one");
    let bus = crate::events::EventBus::new();
    let mut rx = bus.subscribe();
    let mut moved = |poll: &mut dyn FnMut()| {
        poll();
        let mut n = 0;
        while let Ok(ev) = rx.try_recv() {
            assert!(matches!(ev, AppEvent::RefsUpdated { repo: 7 }), "{ev:?}");
            n += 1;
        }
        n
    };
    let mut poll = head_ticker(bus.clone(), vec![7], r.path(), Some(r.git(&["rev-parse", "HEAD"])));
    assert_eq!(moved(&mut poll), 0);
    r.commit("two");
    assert_eq!((moved(&mut poll), moved(&mut poll)), (1, 0), "on the branch");
    r.git(&["checkout", "-q", "--detach", "HEAD~1"]);
    assert_eq!((moved(&mut poll), moved(&mut poll)), (1, 0), "detached");
    r.git(&["commit", "-q", "--allow-empty", "-m", "picked"]);
    assert_eq!(moved(&mut poll), 1, "a commit on the detached HEAD");
    // A linked worktree's HEAD is its own.
    let wt = tempfile::tempdir().unwrap();
    let path = wt.path().join("linked");
    r.git(&["worktree", "add", "-q", "--detach", &path.display().to_string(), "main"]);
    let mut linked = head_ticker(bus.clone(), vec![7], &path, Some(r.git(&["rev-parse", "main"])));
    assert_eq!(moved(&mut linked), 0);
    r.git_in(&path, &["commit", "-q", "--allow-empty", "-m", "there"]);
    assert_eq!(moved(&mut linked), 1);
    assert_eq!(moved(&mut poll), 0, "the main worktree's HEAD didn't move");
}

#[tokio::test]
async fn a_detached_head_isnt_rebased() {
    let r = TestRepo::new();
    r.commit("one");
    r.git(&["switch", "-q", "--detach"]);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    assert_eq!(
        rebase(&api, id, r.path(), "main", None).await.unwrap_err().kind,
        crate::error::GbErrorKind::InvalidInput
    );
}

/// Signing: rebased commits come out signed by the user's own setup.
#[cfg(unix)] // signing: the test's gpg/ssh-keygen wrappers are sh scripts (signing isn't supported on Windows yet)
#[tokio::test]
async fn rebased_commits_are_signed() {
    let r = TestRepo::new();
    fixtures::stack(&r);
    if !r.signing_ssh() {
        return;
    }
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    rebase(&api, id, r.path(), "main", Some(false)).await.unwrap();
    let sig = r.git(&["log", "-1", "--format=%G?", "feature/c"]);
    assert!(sig == "G" || sig == "U", "{sig}");
}

fn journal(data: &Path, r: &TestRepo) -> crate::journal::Journal {
    let git_dir = crate::platform::fs::canonicalize(r.path().join(".git")).unwrap();
    crate::journal::JournalStore::new(data, &git_dir, &crate::platform::fs::canonicalize(r.path()).unwrap())
        .load()
        .unwrap()
}

/// Another worktree commits on its branch while the rebase is
/// paused. The rebase's entry records only its own branch, and Undo leaves the other one be.
#[tokio::test]
async fn a_commit_in_another_worktree_during_the_pause_isnt_the_rebases() {
    let r = rebase_conflict();
    r.git(&["branch", "other", "main"]);
    let w = r.add_worktree("o", "other");
    let (api, data) = api();
    let id = open(&api, r.path()).await;
    assert_eq!(rebase(&api, id, r.path(), "main", None).await.unwrap()["outcome"]["status"], "stopped");
    std::fs::write(w.join("o.txt"), "work in other\n").unwrap();
    r.git_in(&w, &["add", "o.txt"]);
    r.git_in(&w, &["commit", "-q", "-m", "other work"]);
    let other = r.git(&["rev-parse", "other"]);
    r.write("c.txt", "resolved\n");
    r.git(&["add", "c.txt"]);
    let res = control(&api, id, r.path(), RebaseAction::Continue).await;
    assert_eq!(res["outcome"]["status"], "done");
    let j = journal(data.path(), &r);
    assert_eq!(
        j.undo.last().unwrap().refs.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
        vec!["refs/heads/feature"]
    );
    let entry = res["journal"]["undo"]["entry"].as_u64().unwrap();
    api.dispatch(Request::Undo {
        repo: id,
        worktree: wt(r.path()),
        entry,
        confirm: None,
        confirm_autostash: None,
        without_index: None,
        confirm_discard: None,
    })
    .await
    .unwrap();
    assert_eq!(r.git(&["rev-parse", "other"]), other, "the other worktree's commit stays");
    assert!(r.git_in(&w, &["status", "--porcelain"]).is_empty());
}

/// `feature`: `feature work` (where `stk` points), then a `--no-ff` merge of `side`; main
/// moves. With `evil`, the merge adds a file of its own.
fn merged_side(evil: bool) -> TestRepo {
    let r = TestRepo::new();
    r.commit("base");
    r.switch_new("side");
    r.write("s.txt", "side\n");
    r.git(&["add", "s.txt"]);
    r.git(&["commit", "-q", "-m", "side work"]);
    r.switch("main");
    r.switch_new("feature");
    r.write("f.txt", "feature\n");
    r.git(&["add", "f.txt"]);
    r.git(&["commit", "-q", "-m", "feature work"]);
    r.git(&["branch", "stk"]);
    r.git(&["merge", "-q", "--no-ff", "--no-commit", "side"]);
    if evil {
        r.write("evil.txt", "made in the merge\n");
        r.git(&["add", "evil.txt"]);
    }
    r.git(&["commit", "-q", "-m", "Merge side"]);
    r.switch("main");
    r.write("m.txt", "m\n");
    r.git(&["add", "m.txt"]);
    r.git(&["commit", "-q", "-m", "main moves"]);
    r.switch("feature");
    r
}

/// A merge with a change of its own can't be remade by git; the
/// rebase refuses before anything moves, so the merge's own file survives and `side` stays.
#[tokio::test]
async fn a_merge_with_changes_of_its_own_isnt_rebased_away() {
    let r = merged_side(true);
    let (tip, side) = (r.git(&["rev-parse", "feature"]), r.git(&["rev-parse", "side"]));
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let e = rebase(&api, id, r.path(), "main", Some(true)).await.unwrap_err();
    assert_eq!(e.kind, crate::error::GbErrorKind::InvalidInput);
    assert!(e.message.contains("Merge side"), "{}", e.message);
    assert_eq!(r.git(&["rev-parse", "feature"]), tip);
    assert!(r.path().join("evil.txt").exists(), "the merge's own file survives");
    assert_eq!(r.git(&["rev-parse", "side"]), side);
}

/// `--rebase-merges` keeps the merge; `stk` (stacked) moves, `side` (merged in)
/// isn't stacked and stays where it was, and the count is the branch's own commits.
#[tokio::test]
async fn merges_survive_and_a_merged_in_branch_isnt_moved() {
    let r = merged_side(false);
    let (stk, side) = (r.git(&["rev-parse", "stk"]), r.git(&["rev-parse", "side"]));
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let p = api
        .dispatch(Request::IntegratePreview {
            repo: id,
            worktree: wt(r.path()),
            kind: IntegrateKind::Rebase,
            target: "main".into(),
        })
        .await
        .unwrap();
    assert_eq!(p["stacked"], serde_json::json!([{"name": "stk", "worktree": null}]));
    let res = rebase(&api, id, r.path(), "main", Some(true)).await.unwrap();
    assert_eq!(res["outcome"], serde_json::json!({"status": "done", "commits": 3, "fastForward": false}));
    assert_eq!(r.git(&["rev-list", "--count", "--merges", "main..feature"]), "1", "still a merge");
    assert!(r.path().join("s.txt").exists() && r.path().join("m.txt").exists());
    assert_eq!(r.git(&["rev-parse", "side"]), side, "merged in, not stacked");
    assert_ne!(r.git(&["rev-parse", "stk"]), stk);
    assert_eq!(r.git(&["rev-parse", "stk"]), r.git(&["rev-parse", "feature^1"]));
    let entry = res["journal"]["undo"]["entry"].as_u64().unwrap();
    api.dispatch(Request::Undo {
        repo: id,
        worktree: wt(r.path()),
        entry,
        confirm: None,
        confirm_autostash: None,
        without_index: None,
        confirm_discard: None,
    })
    .await
    .unwrap();
    assert_eq!(r.git(&["rev-parse", "stk"]), stk);
}

/// Across a pause: the merged-in branch leaves git's own update list, so the
/// Continue that ends the rebase doesn't move it either.
#[tokio::test]
async fn a_paused_rebase_doesnt_move_a_merged_in_branch_at_its_end() {
    let r = merged_side(false);
    r.switch("main");
    r.write("f.txt", "main's\n");
    r.git(&["add", "f.txt"]);
    r.git(&["commit", "-q", "-m", "main touches f"]);
    r.switch("feature");
    let side = r.git(&["rev-parse", "side"]);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    assert_eq!(rebase(&api, id, r.path(), "main", Some(true)).await.unwrap()["outcome"]["status"], "stopped");
    r.write("f.txt", "resolved\n");
    r.git(&["add", "f.txt"]);
    let res = control(&api, id, r.path(), RebaseAction::Continue).await;
    assert_eq!(res["outcome"]["status"], "done");
    assert_eq!(r.git(&["rev-parse", "side"]), side);
    assert_eq!(r.git(&["rev-parse", "stk"]), r.git(&["rev-parse", "feature^1"]), "the stacked one moved");
}

/// A sibling (`feature/c-twin`, at feature/c's own tip) isn't stacked: the preview doesn't list
/// it, and the rebase moves the stack below the tip but leaves the sibling on the old commits,
/// with the checkbox or with git's own `rebase.updateRefs`. Undo puts the rest back.
#[tokio::test]
async fn a_rebase_moves_the_stack_but_not_a_sibling_at_the_tip() {
    for (update_refs, config) in [(Some(true), None), (None, Some("true"))] {
        let r = TestRepo::new();
        fixtures::stack(&r);
        r.git(&["branch", "feature/c-twin"]);
        if let Some(c) = config {
            r.git(&["config", "rebase.updateRefs", c]);
        }
        let names = ["feature/a", "feature/b", "feature/c", "feature/c-twin"];
        let tips = || names.map(|b| r.git(&["rev-parse", b]));
        let before = tips();
        let (api, _data) = api();
        let id = open(&api, r.path()).await;
        let p = api
            .dispatch(Request::IntegratePreview {
                repo: id,
                worktree: wt(r.path()),
                kind: IntegrateKind::Rebase,
                target: "main".into(),
            })
            .await
            .unwrap();
        assert_eq!(
            p["stacked"],
            serde_json::json!([{"name": "feature/a", "worktree": null}, {"name": "feature/b", "worktree": null}]),
            "{config:?}"
        );
        let res = rebase(&api, id, r.path(), "main", update_refs).await.unwrap();
        assert_eq!(res["outcome"]["status"], "done", "{config:?}: {res}");
        assert_eq!(r.git(&["rev-parse", "feature/a~1"]), r.git(&["rev-parse", "main"]), "{config:?}: stacked, moved");
        assert_eq!(r.git(&["rev-parse", "feature/c~1"]), r.git(&["rev-parse", "feature/b"]), "{config:?}");
        assert_eq!(r.git(&["rev-parse", "feature/c-twin"]), before[3], "{config:?}: the sibling stays");
        let entry = res["journal"]["undo"]["entry"].as_u64().unwrap();
        api.dispatch(Request::Undo {
            repo: id,
            worktree: wt(r.path()),
            entry,
            confirm: None,
            confirm_autostash: None,
            without_index: None,
            confirm_discard: None,
        })
        .await
        .unwrap();
        assert_eq!(tips(), before, "{config:?}");
    }
}

/// Across a pause: the sibling leaves git's own update list, so the Continue that ends the
/// rebase moves the stacked branch but not the sibling.
#[tokio::test]
async fn a_paused_rebase_doesnt_move_a_sibling_at_its_end() {
    let r = TestRepo::new();
    r.commit("base");
    r.switch_new("feature");
    r.commit("feature one");
    r.git(&["branch", "stk"]);
    r.write("f.txt", "feature\n");
    r.git(&["add", "f.txt"]);
    r.git(&["commit", "-q", "-m", "feature two"]);
    r.git(&["branch", "twin"]);
    r.switch("main");
    r.write("f.txt", "main's\n");
    r.git(&["add", "f.txt"]);
    r.git(&["commit", "-q", "-m", "main touches f"]);
    r.switch("feature");
    let twin = r.git(&["rev-parse", "twin"]);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    assert_eq!(rebase(&api, id, r.path(), "main", Some(true)).await.unwrap()["outcome"]["status"], "stopped");
    r.write("f.txt", "resolved\n");
    r.git(&["add", "f.txt"]);
    let res = control(&api, id, r.path(), RebaseAction::Continue).await;
    assert_eq!(res["outcome"]["status"], "done");
    assert_eq!(r.git(&["rev-parse", "twin"]), twin, "the sibling stays");
    assert_eq!(r.git(&["rev-parse", "stk"]), r.git(&["rev-parse", "feature^1"]), "the stacked one moved");
}

/// Aborted outside, reset to the target, then new work: not the
/// rebase's commits, so not a completion.
#[tokio::test]
async fn an_outside_abort_reset_and_new_commit_isnt_a_completion() {
    let r = rebase_conflict();
    let (api, data) = api();
    let id = open(&api, r.path()).await;
    rebase(&api, id, r.path(), "main", None).await.unwrap();
    r.git(&["rebase", "--abort"]);
    r.git(&["reset", "-q", "--hard", "main"]);
    r.commit("unrelated new work");
    let res = api.dispatch(Request::SettlePaused { repo: id, worktree: wt(r.path()) }).await.unwrap();
    assert!(res["journal"]["paused"].is_null());
    assert!(journal(data.path(), &r).undo.is_empty(), "not recorded as a rebase");
}

/// A Cancel aborts the rebase it started; the branch and the changes are back.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_rebase_is_aborted_and_the_autostash_comes_back() {
    let r = TestRepo::new();
    fixtures::stack(&r);
    // The Cancel lands in the hook (a fixed wait missed it on a loaded machine).
    let hooked = r.root().join("hooked");
    r.hook("post-commit", &format!("#!/bin/sh\ntouch {}\nsleep 5\n", crate::platform::fs::to_git_path(&hooked)));
    r.write("file_0.txt", "dirty\n");
    let tip = r.git(&["rev-parse", "feature/c"]);
    let (api, data) = api();
    let api = Arc::new(api);
    let id = open(&api, r.path()).await;
    let mut rx = api.subscribe();
    let (a2, p) = (api.clone(), r.path().to_path_buf());
    let run = tokio::spawn(async move { rebase(&a2, id, &p, "main", Some(false)).await });
    let op = loop {
        if let Ok(AppEvent::OpStarted { op, .. }) = rx.recv().await {
            break op;
        }
    };
    crate::write::test_support::appears(&hooked).await;
    api.dispatch(Request::CancelOp { op }).await.unwrap();
    let e = run.await.unwrap().unwrap_err();
    assert_eq!(e.kind, crate::error::GbErrorKind::Cancelled, "{e:?}");
    assert_eq!(crate::in_progress::read(r.path()).unwrap(), None, "aborted, not paused");
    assert_eq!(r.git(&["rev-parse", "feature/c"]), tip);
    assert_eq!(r.git(&["branch", "--show-current"]), "feature/c");
    assert_eq!(std::fs::read_to_string(r.path().join("file_0.txt")).unwrap(), "dirty\n");
    let j = journal(data.path(), &r);
    assert!(j.undo.is_empty() && j.paused().is_none());
}

/// A branch behind its target fast-forwards, and says so.
#[tokio::test]
async fn a_branch_behind_its_target_fast_forwards() {
    let r = TestRepo::new();
    r.commit("base");
    r.switch_new("feature");
    r.switch("main");
    r.commit("m1");
    r.commit("m2");
    r.switch("feature");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let res = rebase(&api, id, r.path(), "main", Some(false)).await.unwrap();
    assert_eq!(res["outcome"], serde_json::json!({"status": "done", "commits": 2, "fastForward": true}));
    assert_eq!(rebase(&api, id, r.path(), "main", Some(false)).await.unwrap()["outcome"]["status"], "upToDate");
}

/// A conflicted Continue commits with `--cleanup=strip`, so a `#` line of the
/// message goes. It's still the rebase completing: Undo is one "rebase" step.
#[tokio::test]
async fn a_continue_that_strips_a_hash_line_still_completes() {
    let r = TestRepo::new();
    r.write("c.txt", "base\n");
    r.git(&["add", "c.txt"]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.switch_new("feature");
    r.write("c.txt", "feature\n");
    r.git(&["commit", "-q", "-am", "Fix x", "-m", "#123 related"]);
    r.switch("main");
    r.write("c.txt", "main\n");
    r.git(&["commit", "-q", "-am", "main"]);
    r.switch("feature");
    assert!(r.git(&["log", "-1", "--format=%B"]).contains("#123 related"));
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    assert_eq!(rebase(&api, id, r.path(), "main", None).await.unwrap()["outcome"]["status"], "stopped");
    r.write("c.txt", "resolved\n");
    r.git(&["add", "c.txt"]);
    let res = control(&api, id, r.path(), RebaseAction::Continue).await;
    assert_eq!(res["outcome"]["status"], "done");
    assert!(!r.git(&["log", "-1", "--format=%B"]).contains("#123"), "git's strip cleanup took the line");
    assert_eq!(res["journal"]["undo"]["label"], "rebase feature onto main");
}

/// Upstream already has one commit's change (with more of its own, so the
/// patch-ids differ). git drops that pick but still counts it; the outcome counts commits.
#[tokio::test]
async fn a_dropped_pick_isnt_counted() {
    let r = TestRepo::new();
    r.commit("base");
    r.switch_new("feature");
    r.write("a.txt", "a\n");
    r.git(&["add", "a.txt"]);
    r.git(&["commit", "-q", "-m", "Add a"]);
    r.write("b.txt", "b\n");
    r.git(&["add", "b.txt"]);
    r.git(&["commit", "-q", "-m", "Add b"]);
    r.switch("main");
    r.write("a.txt", "a\n");
    r.write("m.txt", "m\n");
    r.git(&["add", "a.txt", "m.txt"]);
    r.git(&["commit", "-q", "-m", "Upstream has a, and m"]);
    r.switch("feature");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let res = rebase(&api, id, r.path(), "main", Some(false)).await.unwrap();
    assert_eq!(r.git(&["rev-list", "--count", "main..feature"]), "1");
    assert_eq!(res["outcome"], serde_json::json!({"status": "done", "commits": 1, "fastForward": false}));
}

/// A rebase started in a terminal with `--update-refs` moves the branches the user
/// asked git to move; GitVolt's Continue never moves them back.
#[tokio::test]
async fn continuing_an_outside_rebase_keeps_its_update_refs() {
    let r = merged_side(false);
    r.switch("main");
    r.write("f.txt", "main's\n");
    r.git(&["add", "f.txt"]);
    r.git(&["commit", "-q", "-m", "main touches f"]);
    r.switch("feature");
    let side = r.git(&["rev-parse", "side"]);
    assert!(r.try_git(&["rebase", "--rebase-merges", "--update-refs", "main"]).is_err(), "stops on f.txt");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    r.write("f.txt", "resolved\n");
    r.git(&["add", "f.txt"]);
    let res = control(&api, id, r.path(), RebaseAction::Continue).await;
    assert_eq!(res["outcome"]["status"], "done");
    assert_ne!(r.git(&["rev-parse", "side"]), side, "git moved it, as the user asked");
    assert_eq!(r.git(&["rev-parse", "stk"]), r.git(&["rev-parse", "feature^1"]));
}

/// Untraced, a refusing `pre-rebase` is still named.
#[tokio::test]
async fn a_refusing_pre_rebase_hook_is_named() {
    let r = TestRepo::new();
    fixtures::stack(&r);
    r.hook("pre-rebase", "#!/bin/sh\necho 'not today' >&2\nexit 1\n");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let e = rebase(&api, id, r.path(), "main", Some(false)).await.unwrap_err();
    assert_eq!(e.kind, crate::error::GbErrorKind::HookFailed);
    assert_eq!(e.detail, Some(crate::error::ErrorDetail::Hook { hook: "pre-rebase".into() }));
}

/// Only git's own shape of `rebase-merge/update-refs` is edited.
#[test]
fn the_update_list_is_pruned_only_in_gits_shape() {
    let (a, b) = ("1".repeat(40), "2".repeat(40));
    let side = ("refs/heads/side".to_string(), ObjectId::from_hex(a.as_bytes()).unwrap());
    let text = format!("refs/heads/stk\n{a}\n{b}\nrefs/heads/side\n{a}\n{b}\n");
    assert_eq!(pruned_update_refs(&text, std::slice::from_ref(&side)), Some(format!("refs/heads/stk\n{a}\n{b}\n")));
    assert_eq!(pruned_update_refs("refs/heads/side\n", std::slice::from_ref(&side)), None, "not whole triples");
    assert_eq!(pruned_update_refs(&format!("refs/heads/side {a} {b}\nx\ny\n"), &[side]), None, "not ref, oid, oid");
}

/// The preview names the merge a rebase would refuse, before Rebase is pressed.
#[tokio::test]
async fn the_preview_flags_a_lossy_merge() {
    let r = merged_side(true);
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let p = api
        .dispatch(Request::IntegratePreview {
            repo: id,
            worktree: wt(r.path()),
            kind: IntegrateKind::Rebase,
            target: "main".into(),
        })
        .await
        .unwrap();
    assert!(
        p["lossyMerge"]
            .as_str()
            .is_some_and(|m| m.contains("Merge side") && m.starts_with("feature has a merge commit")),
        "{p}"
    );
    let clean = merged_side(false);
    let id = open(&api, clean.path()).await;
    let p = api
        .dispatch(Request::IntegratePreview {
            repo: id,
            worktree: wt(clean.path()),
            kind: IntegrateKind::Rebase,
            target: "main".into(),
        })
        .await
        .unwrap();
    assert!(p["lossyMerge"].is_null());
}

/// The label names the branch the op finds when it runs.
#[test]
fn the_label_settles_on_the_branch_the_op_runs_on() {
    let l = BranchLabel::new(Some("feature".into()), |b| format!("rebase {b} onto main"));
    assert_eq!(l.get(), "rebase feature onto main");
    l.settle("hotfix");
    assert_eq!(l.get(), "rebase hotfix onto main");
    assert_eq!(BranchLabel::new(None, |b| format!("rebase {b} onto main")).get(), "rebase HEAD onto main");
}

fn copy_repo(from: &Path, to: &Path) {
    let ok = std::process::Command::new("cp").args(["-a"]).arg(from).arg(to).status().unwrap();
    assert!(ok.success());
}

/// A 60-commit rebase through `Integrate`, request to result, takes ≤ 1.5× bare
/// `git rebase` on a copy of the same fixture, best of 5 each. No hook wrapping, and at most
/// one progress event per ~100 ms. (Run alone, with `ulimit -v 4000000` and `timeout 300`.)
#[tokio::test(flavor = "multi_thread")]
#[ignore = "timing: run alone (`cargo test -p gitvolt-core --lib -- --ignored a_60_commit`); next to the full suite GitVolt's extra processes lose to load"]
async fn a_60_commit_rebase_runs_at_cli_speed() {
    let base = TestRepo::new();
    fixtures::rebase60(&base);
    let scratch = tempfile::tempdir().unwrap();
    let mut cli_best = Duration::MAX;
    let mut gb_best = Duration::MAX;
    // Runs alternate, so both sides see the same machine load (the full suite runs this
    // test next to hundreds of others).
    for i in 0..5 {
        let dir = scratch.path().join(format!("cli-{i}"));
        copy_repo(base.path(), &dir);
        let t = Instant::now();
        let ok = std::process::Command::new("git")
            .current_dir(&dir)
            .args(["rebase", "main"])
            .envs(isolated_git_env())
            .env("GIT_EDITOR", "true")
            .output()
            .unwrap();
        cli_best = cli_best.min(t.elapsed());
        assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));

        let dir = scratch.path().join(format!("gb-{i}"));
        copy_repo(base.path(), &dir);
        let (api, _data) = api();
        let id = open(&api, &dir).await;
        let mut rx = api.subscribe();
        let t = Instant::now();
        let res = rebase(&api, id, &dir, "main", Some(false)).await.unwrap();
        let took = t.elapsed();
        gb_best = gb_best.min(took);
        assert_eq!(res["outcome"]["commits"], 60);
        let mut progress = 0u128;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, AppEvent::OpProgress { step: Some(_), .. }) {
                progress += 1;
            }
        }
        assert!(progress <= took.as_millis() / 100 + 2, "{progress} progress events in {took:?}");
        assert!(
            api.cli.log().entries().iter().all(|e| !e.args.iter().any(|a| a.contains("hooksPath"))),
            "core.hooksPath is never set"
        );
    }
    eprintln!("rebase60: GitVolt best {gb_best:?}, bare git best {cli_best:?}");
    assert!(gb_best.as_secs_f64() <= cli_best.as_secs_f64() * 1.5, "GitVolt {gb_best:?} vs bare git {cli_best:?}");
}

/// `AutostashRule::Rebased`: git checks out the target first, so an
/// untracked file where the local commits deleted a file the target still has is stashed,
/// not left for git to refuse ("could not detach HEAD").
#[tokio::test]
async fn an_untracked_file_the_targets_checkout_would_overwrite_is_stashed() {
    let r = TestRepo::new();
    r.write("x.txt", "tracked x\n");
    r.write("y.txt", "y\n");
    r.git(&["add", "x.txt", "y.txt"]);
    r.git(&["commit", "-q", "-m", "Base"]);
    r.switch_new("up");
    r.write("y.txt", "y upstream\n");
    r.git(&["commit", "-q", "-am", "Upstream change"]);
    r.switch("main");
    r.git(&["rm", "-q", "--cached", "x.txt"]);
    r.git(&["commit", "-q", "-m", "Untrack x"]);
    r.write("x.txt", "my untracked x\n");
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let res = rebase(&api, id, r.path(), "up", None).await.unwrap();
    assert_eq!(res["outcome"]["status"], "done");
    assert_eq!(std::fs::read_to_string(r.path().join("y.txt")).unwrap(), "y upstream\n");
    assert_eq!(std::fs::read_to_string(r.path().join("x.txt")).unwrap(), "my untracked x\n");
    assert!(r.git(&["ls-files", "x.txt"]).is_empty(), "still untracked");
}

/// `up` replaced the clean populated gitlink `sm` by a file; the rebase's first step
/// checks `up` out, which would delete the clone whole: refused, nothing changed.
#[tokio::test]
async fn a_rebase_never_deletes_a_populated_submodule_the_target_replaces_by_a_file() {
    let (r, _sub) = crate::write::integrate::tests::gitlink_to_file_repo();
    let (api, _data) = api();
    let id = open(&api, r.path()).await;
    let head = r.git(&["rev-parse", "HEAD"]);
    let e = rebase(&api, id, r.path(), "up", None).await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (crate::error::GbErrorKind::InvalidInput, "sm is a repository in the way of the rebase: move it first")
    );
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
    assert!(r.path().join("sm/.git").is_dir());
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

/// A Cancel at any moment of a long rebase leaves the repository as it was: no `.lock`, nothing
/// in progress, the branch where it was, no stray file and the untracked one kept. Or the rebase
/// was done first. The stop waits for git's step to end (`git::locks`); Windows kills git, which
/// can't remove its locks itself.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_at_any_moment_of_a_rebase_leaves_the_repository_as_it_was() {
    let mut wrong = Vec::new();
    for delay in [0, 40, 120, 250, 450, 800] {
        let r = TestRepo::new();
        fixtures::rebase60(&r);
        r.write("dirty.txt", "dirty\n");
        let tip = r.git(&["rev-parse", "HEAD"]);
        let (api, _data) = api();
        let api = Arc::new(api);
        let id = open(&api, r.path()).await;
        let mut rx = api.subscribe();
        let (a2, p) = (api.clone(), r.path().to_path_buf());
        let run = tokio::spawn(async move { rebase(&a2, id, &p, "main", Some(false)).await });
        let op = loop {
            if let Ok(AppEvent::OpStarted { op, .. }) = rx.recv().await {
                break op;
            }
        };
        tokio::time::sleep(Duration::from_millis(delay)).await;
        let _ = api.dispatch(Request::CancelOp { op }).await;
        let res = run.await.unwrap();
        let locks = crate::write::test_support::locks_in(&r.path().join(".git"));
        let state = crate::in_progress::read(r.path()).ok().flatten();
        let head = r.git(&["rev-parse", "HEAD"]);
        let ended = match &res {
            Ok(v) if v["outcome"]["status"] == "done" => head != tip,
            Ok(_) => false,
            Err(e) => e.kind == crate::error::GbErrorKind::Cancelled && head == tip,
        };
        let status = r.git(&["status", "--porcelain"]);
        let kept = r.git(&["branch", "--show-current"]) == "topic"
            && status == "?? dirty.txt"
            && std::fs::read_to_string(r.path().join("dirty.txt")).is_ok_and(|s| s == "dirty\n");
        if !ended || !kept || !locks.is_empty() || state.is_some() {
            let res = res.map(|v| v["outcome"].clone()).map_err(|e| (e.kind, e.message));
            let moved = head != tip;
            wrong.push(format!(
                "{delay} ms: {res:?}, in progress {state:?}, locks {locks:?}, head moved {moved}, {status:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

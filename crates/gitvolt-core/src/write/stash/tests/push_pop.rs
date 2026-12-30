use super::*;

#[test]
fn user_messages_drop_gits_prefix() {
    assert_eq!(user_message("On main: Fix x"), "Fix x");
    assert_eq!(user_message("WIP on feature/x: 1a2b3c4 Subject"), "1a2b3c4 Subject");
    assert_eq!(user_message("On (no branch): x"), "x");
    assert_eq!(user_message("plain"), "plain");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_named_stash_round_trips_with_its_split() {
    let env = WriteEnv::new();
    let r = repo();
    dirty(&r);
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let out = send(
        &env.api,
        json!({"method": "stashPush", "params": {"repo": id, "worktree": wt(&r), "message": "Fix x\n\nthe details"}}),
    )
    .await
    .unwrap();
    assert_eq!(out["outcome"]["status"], "stashed");
    assert_eq!(r.git(&["stash", "list", "--format=%gs"]), "On main: Fix x");
    assert_eq!(
        r.git(&["show", "-s", "--format=%B", "refs/stash"]),
        "On main: Fix x\n\nthe details",
        "the stash commit keeps the whole message"
    );
    assert!(!r.path().join("c.txt").exists(), "untracked files are stashed too");
    assert_eq!(journal(&env.api, id, &r).await["undo"]["label"], "stash \"Fix x\"");
    undo_redo(&env.api, id, &r, &before, |after| {
        assert_eq!(after.stashes.lines().count(), 1, "re-pushed");
        assert!(after.stashes.ends_with("On main: Fix x"));
        assert!(after.untracked.is_empty());
    })
    .await;
    // Redo recorded the new oid: undo again applies that one.
    let s = journal(&env.api, id, &r).await;
    send(&env.api, json!({"method": "undo", "params": {"repo": id, "worktree": wt(&r), "entry": s["undo"]["entry"]}}))
        .await
        .unwrap();
    assert_eq!(RepoState::capture(&r), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_message_names_the_branch_and_nothing_to_stash_is_no_entry() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let out = send(&env.api, json!({"method": "stashPush", "params": {"repo": id, "worktree": wt(&r), "message": ""}}))
        .await
        .unwrap();
    assert_eq!(out["outcome"], json!({"status": "nothingToStash"}));
    assert!(journal(&env.api, id, &r).await["undo"].is_null());
    dirty(&r);
    send(&env.api, json!({"method": "stashPush", "params": {"repo": id, "worktree": wt(&r), "message": "  "}}))
        .await
        .unwrap();
    assert_eq!(r.git(&["stash", "list", "--format=%gs"]), "On main: WIP on main");
    r.git(&["stash", "pop", "-q", "--index"]);
    r.git(&["switch", "-q", "--detach", "HEAD"]);
    send(&env.api, json!({"method": "stashPush", "params": {"repo": id, "worktree": wt(&r), "message": ""}}))
        .await
        .unwrap();
    assert!(r.git(&["stash", "list", "-1", "--format=%gs"]).ends_with(": WIP on (no branch)"));
}

#[tokio::test(flavor = "multi_thread")]
async fn apply_keeps_the_stash_and_isnt_journaled() {
    let env = WriteEnv::new();
    let r = repo();
    dirty(&r);
    r.git(&["stash", "push", "-q", "--include-untracked", "-m", "keep me"]);
    let id = open(&env.api, &r).await;
    let oid = top(&r);
    let out = send(
        &env.api,
        json!({"method": "stashApply", "params": {"repo": id, "worktree": wt(&r), "oid": oid, "pop": false}}),
    )
    .await
    .unwrap();
    assert_eq!(out["outcome"], json!({"status": "applied"}));
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "a.txt", "the index came back");
    assert_eq!(top(&r), oid, "kept");
    assert!(journal(&env.api, id, &r).await["undo"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_index_asks_and_without_index_applies() {
    let env = WriteEnv::new();
    let r = repo();
    r.write("a.txt", "a staged\n");
    r.git(&["add", "a.txt"]);
    r.git(&["stash", "push", "-q", "-m", "s"]);
    // The index now conflicts with the stash's index part.
    r.write("a.txt", "a other\n");
    r.git(&["add", "a.txt"]);
    r.git(&["commit", "-q", "-m", "moves a"]);
    let id = open(&env.api, &r).await;
    let oid = top(&r);
    let apply = |without: bool| json!({"method": "stashApply", "params": {"repo": id, "worktree": wt(&r), "oid": oid, "pop": false, "withoutIndex": without}});
    let e = send(&env.api, apply(false)).await.unwrap_err();
    assert_eq!(serde_json::to_value(&e).unwrap()["detail"], json!({"kind": "applyWithoutIndex"}));
    let out = send(&env.api, apply(true)).await.unwrap();
    assert_eq!(out["outcome"]["status"], "conflicts", "the content conflicts land in Conflicted");
}

#[tokio::test(flavor = "multi_thread")]
async fn pop_round_trips_and_a_conflicting_pop_keeps_the_stash() {
    pop_round_trip().await;
}

/// The stack guard: the pop round trip (a write, its undo and redo, each through `dispatch`)
/// fits a 2 MB thread, a spawned thread's and a tokio worker's default, in a debug build and
/// whatever RUST_MIN_STACK says. An overflow aborts the run: the write path's futures have
/// grown inline again (see `run_write`, `dispatch`).
#[test]
fn the_pop_round_trip_fits_a_2_mb_stack() {
    const STACK: usize = 2 * 1024 * 1024;
    let run = || {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_stack_size(STACK)
            .build()
            .unwrap()
            .block_on(pop_round_trip())
    };
    std::thread::Builder::new().stack_size(STACK).spawn(run).unwrap().join().unwrap();
}

async fn pop_round_trip() {
    let env = WriteEnv::new();
    let r = repo();
    dirty(&r);
    r.git(&["stash", "push", "-q", "--include-untracked", "-m", "to pop"]);
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let oid = top(&r);
    send(
        &env.api,
        json!({"method": "stashApply", "params": {"repo": id, "worktree": wt(&r), "oid": oid, "pop": true}}),
    )
    .await
    .unwrap();
    assert!(r.git(&["stash", "list"]).is_empty());
    assert_eq!(journal(&env.api, id, &r).await["undo"]["label"], "pop stash \"to pop\"");
    let after = RepoState::capture(&r);
    undo_redo(&env.api, id, &r, &before, |s| assert_eq!(s, &after)).await;

    let c = repo();
    c.write("a.txt", "a stashed\n");
    c.git(&["stash", "push", "-q", "-m", "conflicts"]);
    c.write("a.txt", "a committed\n");
    c.git(&["commit", "-q", "-am", "moves a"]);
    let cid = open(&env.api, &c).await;
    let coid = top(&c);
    let out = send(&env.api, json!({"method": "stashApply", "params": {"repo": cid, "worktree": wt(&c), "oid": coid, "pop": true, "withoutIndex": true}})).await.unwrap();
    assert_eq!(out["outcome"], json!({"status": "conflicts", "files": 1}));
    assert_eq!(top(&c), coid, "a conflicting pop keeps the stash, as git's own does");
}

/// A pop's undo overwrites P: an edit made since the pop asks first, as a Restore's does,
/// and an edit outside P doesn't.
#[tokio::test(flavor = "multi_thread")]
async fn undoing_a_pop_asks_before_overwriting_an_edit_made_since() {
    let env = WriteEnv::new();
    let r = repo();
    dirty(&r);
    r.git(&["stash", "push", "-q", "--include-untracked", "-m", "to pop"]);
    let id = open(&env.api, &r).await;
    let oid = top(&r);
    send(
        &env.api,
        json!({"method": "stashApply", "params": {"repo": id, "worktree": wt(&r), "oid": oid, "pop": true}}),
    )
    .await
    .unwrap();
    r.write("b.txt", "b edited since\n");
    let s = journal(&env.api, id, &r).await;
    let held = RepoState::capture(&r);
    let e = send(
        &env.api,
        json!({"method": "undo", "params": {"repo": id, "worktree": wt(&r), "entry": s["undo"]["entry"]}}),
    )
    .await
    .unwrap_err();
    assert_eq!(serde_json::to_value(&e).unwrap()["detail"]["kind"], "autostashConflict");
    assert_eq!(serde_json::to_value(&e).unwrap()["detail"]["paths"], json!(["b.txt"]));
    assert_eq!(RepoState::capture(&r), held, "asking changes nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn drop_round_trips_with_the_list_line_unchanged() {
    let env = WriteEnv::new();
    let r = repo();
    for m in ["first", "second"] {
        r.write("a.txt", &format!("{m}\n"));
        r.git(&["stash", "push", "-q", "-m", m]);
    }
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let second = top(&r);
    send(&env.api, json!({"method": "stashDrop", "params": {"repo": id, "worktree": wt(&r), "oid": second}}))
        .await
        .unwrap();
    assert_eq!(r.git(&["stash", "list", "--format=%gs"]), "On main: first");
    assert_eq!(journal(&env.api, id, &r).await["undo"]["label"], "drop stash \"second\"");
    undo_redo(&env.api, id, &r, &before, |s| assert_eq!(s.stashes.lines().count(), 1)).await;
}

/// A kept autostash's banner goes when the user pops or drops that stash from
/// the stash menus (the record too), and doesn't show while its stash isn't listed.
#[tokio::test(flavor = "multi_thread")]
async fn popping_or_dropping_a_kept_autostash_clears_its_banner() {
    use crate::journal::{KeptReason, KeptStash};
    for method in ["pop", "drop", "outside"] {
        let env = WriteEnv::new();
        let r = repo();
        r.write("a.txt", "kept\n");
        r.git(&["stash", "push", "-q", "-m", "autostash before checkout x"]);
        let oid = top(&r);
        let root = crate::platform::fs::canonicalize(r.path()).unwrap();
        let store = env.api.journal(&root).unwrap();
        let record = KeptStash {
            id: 0,
            oid: Some(oid.clone()),
            stash_before: None,
            message: "autostash before checkout x".into(),
            label: "checkout x".into(),
            target: Some("x".into()),
            reason: KeptReason::Refused,
            created_ms: 0,
            owner: None,
        };
        store.update(|j| j.keep(record.clone())).unwrap();
        let id = open(&env.api, &r).await;
        assert_eq!(journal(&env.api, id, &r).await["banners"][0]["stash"].as_str(), Some(oid.as_str()), "{method}");
        match method {
            "pop" => send(
                &env.api,
                json!({"method": "stashApply", "params": {"repo": id, "worktree": wt(&r), "oid": oid, "pop": true}}),
            )
            .await
            .map(drop)
            .unwrap(),
            "drop" => {
                send(&env.api, json!({"method": "stashDrop", "params": {"repo": id, "worktree": wt(&r), "oid": oid}}))
                    .await
                    .map(drop)
                    .unwrap()
            }
            _ => drop(r.git(&["stash", "drop", "-q"])),
        }
        assert_eq!(journal(&env.api, id, &r).await["banners"], json!([]), "{method}");
        let left = store.load().unwrap().kept.len();
        assert_eq!(
            left,
            usize::from(method == "outside"),
            "{method}: the menus clear the record; an outside drop only hides it"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_outside_stash_between_showing_and_dropping_drops_the_right_one() {
    let env = WriteEnv::new();
    let r = repo();
    r.write("a.txt", "shown\n");
    r.git(&["stash", "push", "-q", "-m", "shown"]);
    let id = open(&env.api, &r).await;
    let shown = top(&r);
    r.write("a.txt", "outside\n");
    r.git(&["stash", "push", "-q", "-m", "outside"]);
    send(&env.api, json!({"method": "stashDrop", "params": {"repo": id, "worktree": wt(&r), "oid": shown}}))
        .await
        .unwrap();
    assert_eq!(r.git(&["stash", "list", "--format=%gs"]), "On main: outside");
    let before = RepoState::capture(&r);
    let e = send(
        &env.api,
        json!({"method": "stashApply", "params": {"repo": id, "worktree": wt(&r), "oid": shown, "pop": true}}),
    )
    .await
    .unwrap_err();
    assert_eq!((e.kind, e.message.as_str()), (GbErrorKind::NotFound, "That stash is gone"));
    assert_eq!(RepoState::capture(&r), before);
}

#[test]
fn the_dropped_oid_is_read_from_gits_line() {
    assert_eq!(
        super::super::dropped_oid("Dropped stash@{0} (ba3ceed98797445279ae20220118f8b396323d70)\n").as_deref(),
        Some("ba3ceed98797445279ae20220118f8b396323d70")
    );
    assert_eq!(super::super::dropped_oid(""), None);
}

/// The drop/store pair of a multi-line push. A store that fails leaves the stash
/// out of the list: the push still succeeded, and the stash's banner shows at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_relist_whose_store_fails_keeps_the_push_and_raises_a_banner() {
    let env = WriteEnv::new();
    let r = repo();
    dirty(&r);
    // The 3rd refs/stash transaction (push, drop, store) is refused.
    let count = r.path().join(".git/stash-tx");
    r.hook("reference-transaction", &format!("#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\ngrep -q ' refs/stash$' || exit 0\nn=$(cat {c} 2>/dev/null || echo 0); n=$((n+1)); echo $n > {c}\n[ $n -ne 3 ]\n", c = crate::platform::fs::to_git_path(&count)));
    let id = open(&env.api, &r).await;
    let out = send(
        &env.api,
        json!({"method": "stashPush", "params": {"repo": id, "worktree": wt(&r), "message": "Fix x\n\nbody"}}),
    )
    .await
    .unwrap();
    assert_eq!(out["outcome"]["status"], "stashed");
    let oid = out["outcome"]["oid"].as_str().unwrap().to_string();
    assert_eq!(r.git(&["stash", "list"]), "", "the store was refused");
    let s = journal(&env.api, id, &r).await;
    assert_eq!(s["undo"]["label"], "stash \"Fix x\"");
    let b = s["banners"].as_array().unwrap();
    assert_eq!(b.len(), 1, "{b:?}");
    assert_eq!((b[0]["kind"].as_str(), b[0]["stash"].as_str()), (Some("recovery"), Some(oid.as_str())));
    // Its Apply brings the changes back, split included.
    let entry = b[0]["entry"].as_u64().unwrap();
    send(&env.api, json!({"method": "applyKeptStash", "params": {"repo": id, "worktree": wt(&r), "entry": entry}}))
        .await
        .unwrap();
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "a.txt");
    assert!(r.path().join("c.txt").exists());
}

/// A stash op that stopped after recording its stash. A recorded stash that's
/// no longer listed but still exists gets a Recovery banner at the next start; one still
/// listed gets none.
#[tokio::test(flavor = "multi_thread")]
async fn a_crashed_stash_op_whose_stash_is_unlisted_raises_a_banner_at_the_next_start() {
    use crate::journal::{HeadState, NewEntry, Owner, StashMove, UndoKind};
    let (first, data) = WriteEnv::new().into_parts();
    let r = repo();
    dirty(&r);
    r.git(&["stash", "push", "-q", "--include-untracked", "-m", "lost"]);
    let lost = top(&r);
    r.git(&["stash", "drop", "-q"]);
    r.write("b.txt", "kept\n");
    r.git(&["stash", "push", "-q", "-m", "kept"]);
    let kept = top(&r);
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    let dead = Owner { pid: 1, start: 0, instance: u64::MAX };
    let now = first.now();
    first
        .journal(&root)
        .unwrap()
        .update(|j| {
            for (oid, label, created) in
                [(lost.clone(), "stash \"lost\"", true), (kept.clone(), "drop stash \"kept\"", false)]
            {
                let id = j.begin(
                    NewEntry {
                        label: label.into(),
                        kind: crate::events::OpKind::Stash,
                        head_before: HeadState::default(),
                        undo: UndoKind::Stash,
                    },
                    now,
                );
                let e = j.entry_mut(id).unwrap();
                e.owner = Some(dead.clone());
                e.stashes.push(StashMove {
                    oid,
                    message: format!("On main: {}", &label[label.find('"').unwrap() + 1..label.len() - 1]),
                    created,
                    without_index: false,
                    paths: None,
                    part: None,
                    added: None,
                });
            }
        })
        .unwrap();
    drop(first);
    let api = crate::api::Api::new(
        crate::git::GitCli::new(std::sync::Arc::new(crate::log::CommandLog::new(10)))
            .with_env(crate::testing::isolated_git_env()),
        None,
    )
    .with_data_dir(data.path().to_path_buf());
    let id = open(&api, &r).await;
    let s = journal(&api, id, &r).await;
    let b = s["banners"].as_array().unwrap();
    assert_eq!(b.len(), 1, "{b:?}");
    assert_eq!(
        (b[0]["kind"].as_str(), b[0]["stash"].as_str(), b[0]["stashMessage"].as_str()),
        (Some("recovery"), Some(lost.as_str()), Some("lost"))
    );
    assert!(s["undo"].is_null());
    r.git(&["stash", "drop", "-q"]);
    send(&api, json!({"method": "applyKeptStash", "params": {"repo": id, "worktree": wt(&r), "entry": b[0]["entry"]}}))
        .await
        .unwrap();
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "a.txt", "the lost stash came back");
}

/// A conflicting pop has no `after`. Its undo refuses while a path is unmerged,
/// then asks before overwriting the user's resolution.
#[tokio::test(flavor = "multi_thread")]
async fn undoing_a_conflicting_pop_keeps_a_resolution_made_since() {
    let env = WriteEnv::new();
    let c = repo();
    c.write("a.txt", "a stashed\n");
    c.git(&["stash", "push", "-q", "-m", "conflicts"]);
    c.write("a.txt", "a committed\n");
    c.git(&["commit", "-q", "-am", "moves a"]);
    let id = open(&env.api, &c).await;
    let oid = top(&c);
    let out = send(&env.api, json!({"method": "stashApply", "params": {"repo": id, "worktree": wt(&c), "oid": oid, "pop": true, "withoutIndex": true}})).await.unwrap();
    assert_eq!(out["outcome"]["status"], "conflicts");
    let undo = || json!({"method": "undo", "params": {"repo": id, "worktree": wt(&c), "entry": 0}});
    let entry = journal(&env.api, id, &c).await["undo"]["entry"].clone();
    let mut req = undo();
    req["params"]["entry"] = entry;
    let e = send(&env.api, req.clone()).await.unwrap_err();
    assert_eq!(e.message, "Resolve or abort the conflicts first");
    c.write("a.txt", "a resolved\n");
    c.git(&["add", "a.txt"]);
    let held = RepoState::capture(&c);
    let e = send(&env.api, req).await.unwrap_err();
    assert_eq!(serde_json::to_value(&e).unwrap()["detail"]["kind"], "autostashConflict");
    assert_eq!(RepoState::capture(&c), held, "the resolution is kept");
}

/// Line 1 staged, then put back in the file, whose line 8 changed. Stashed, and line 1 committed otherwise
/// (`commit_line_1`): git refuses the index part, but the file's changes merge cleanly.
fn refused_index_repo() -> TestRepo {
    let r = TestRepo::new();
    identity(&r);
    r.write("a.txt", "1\n2\n3\n4\n5\n6\n7\n8\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "one"]);
    r.write("a.txt", "one\n2\n3\n4\n5\n6\n7\n8\n");
    r.git(&["add", "a.txt"]);
    r.write("a.txt", "1\n2\n3\n4\n5\n6\n7\neight\n");
    r
}

fn commit_line_1(r: &TestRepo) {
    r.write("a.txt", "uno\n2\n3\n4\n5\n6\n7\n8\n");
    r.git(&["commit", "-q", "-am", "uno"]);
}

/// The undo of a push asks "Apply without restoring what was staged?" as Apply
/// does, and applies without the index once confirmed.
#[tokio::test(flavor = "multi_thread")]
async fn a_pushs_undo_can_apply_without_the_index() {
    let env = WriteEnv::new();
    let r = refused_index_repo();
    let id = open(&env.api, &r).await;
    send(&env.api, json!({"method": "stashPush", "params": {"repo": id, "worktree": wt(&r), "message": "s"}}))
        .await
        .unwrap();
    commit_line_1(&r);
    let entry = journal(&env.api, id, &r).await["undo"]["entry"].clone();
    let undo = |without: bool| json!({"method": "undo", "params": {"repo": id, "worktree": wt(&r), "entry": entry, "withoutIndex": without}});
    let e = send(&env.api, undo(false)).await.unwrap_err();
    assert_eq!(serde_json::to_value(&e).unwrap()["detail"], json!({"kind": "applyWithoutIndex"}));
    send(&env.api, undo(true)).await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "uno\n2\n3\n4\n5\n6\n7\neight\n");
    assert_eq!(r.git(&["stash", "list"]), "");
}

/// A pop made without the index redoes without it, without asking again.
#[tokio::test(flavor = "multi_thread")]
async fn a_pop_made_without_the_index_redoes_without_it() {
    let env = WriteEnv::new();
    let r = refused_index_repo();
    r.git(&["stash", "push", "-q", "-m", "s"]);
    commit_line_1(&r);
    let id = open(&env.api, &r).await;
    let oid = top(&r);
    let pop = |without: bool| json!({"method": "stashApply", "params": {"repo": id, "worktree": wt(&r), "oid": oid, "pop": true, "withoutIndex": without}});
    let e = send(&env.api, pop(false)).await.unwrap_err();
    assert_eq!(serde_json::to_value(&e).unwrap()["detail"], json!({"kind": "applyWithoutIndex"}));
    assert!(journal(&env.api, id, &r).await["undo"].is_null(), "a refused index leaves no entry");
    send(&env.api, pop(true)).await.unwrap();
    let after = RepoState::capture(&r);
    let s = journal(&env.api, id, &r).await;
    send(&env.api, json!({"method": "undo", "params": {"repo": id, "worktree": wt(&r), "entry": s["undo"]["entry"]}}))
        .await
        .unwrap();
    let s = journal(&env.api, id, &r).await;
    send(&env.api, json!({"method": "redo", "params": {"repo": id, "worktree": wt(&r), "entry": s["redo"]["entry"]}}))
        .await
        .unwrap();
    assert_eq!(RepoState::capture(&r), after);
}

/// A crashed pop keeps its Restore banner, and its stash banner is raised
/// once: dismissed, it doesn't come back at the next start.
#[test]
fn a_resolved_stash_banner_isnt_raised_again() {
    use crate::journal::{HeadState, Journal, NewEntry, Snapshot, StashMove, UndoKind};
    let mut j = Journal::empty("/r");
    let id = j.begin(
        NewEntry {
            label: "pop stash \"x\"".into(),
            kind: crate::events::OpKind::Stash,
            head_before: HeadState::default(),
            undo: UndoKind::Stash,
        },
        1,
    );
    let e = j.entry_mut(id).unwrap();
    e.before = Some(Snapshot {
        commit: "c0ffee".into(),
        paths: vec!["a.txt".into()],
        untracked: Vec::new(),
        ..Default::default()
    });
    e.stashes.push(StashMove {
        oid: "1a2b".into(),
        message: "On main: x".into(),
        created: false,
        without_index: false,
        paths: None,
        part: None,
        added: None,
    });
    j.recover_unless(|_| false);
    j.resolve_stash_moves(&[], |_| true);
    assert_eq!(j.kept.len(), 1);
    assert_eq!(j.recovery.len(), 1, "the Restore banner stays");
    j.kept.clear();
    j.recover_unless(|_| false);
    j.resolve_stash_moves(&[], |_| true);
    assert!(j.kept.is_empty(), "dismissed: not raised again");
}

/// The redo of a multi-line push has no pending entry; its guard covers the
/// drop/store pair. A refused store keeps the redo, records the new oid and shows its banner.
#[tokio::test(flavor = "multi_thread")]
async fn a_redone_push_whose_relist_store_fails_raises_a_banner() {
    let env = WriteEnv::new();
    let r = repo();
    dirty(&r);
    // refs/stash transactions: push 1, drop 2, store 3; undo's drop 4; redo's push 5, drop 6,
    // store 7 (refused).
    let count = r.path().join(".git/stash-tx");
    r.hook("reference-transaction", &format!("#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\ngrep -q ' refs/stash$' || exit 0\nn=$(cat {c} 2>/dev/null || echo 0); n=$((n+1)); echo $n > {c}\n[ $n -ne 7 ]\n", c = crate::platform::fs::to_git_path(&count)));
    let id = open(&env.api, &r).await;
    let out = send(
        &env.api,
        json!({"method": "stashPush", "params": {"repo": id, "worktree": wt(&r), "message": "Fix x\n\nbody"}}),
    )
    .await
    .unwrap();
    assert_eq!(out["outcome"]["status"], "stashed");
    assert_eq!(r.git(&["stash", "list", "--format=%gs"]), "On main: Fix x");
    let s = journal(&env.api, id, &r).await;
    send(&env.api, json!({"method": "undo", "params": {"repo": id, "worktree": wt(&r), "entry": s["undo"]["entry"]}}))
        .await
        .unwrap();
    let s = journal(&env.api, id, &r).await;
    send(&env.api, json!({"method": "redo", "params": {"repo": id, "worktree": wt(&r), "entry": s["redo"]["entry"]}}))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(&count).unwrap().trim(), "7", "the store was the one refused");
    assert_eq!(r.git(&["stash", "list"]), "");
    let s = journal(&env.api, id, &r).await;
    assert_eq!(s["undo"]["label"], "stash \"Fix x\"");
    let b = s["banners"].as_array().unwrap();
    assert_eq!(b.len(), 1, "{b:?}");
    let again = b[0]["stash"].as_str().unwrap().to_string();
    assert_eq!(b[0]["kind"], "recovery");
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    let entry = env.api.journal(&root).unwrap().load().unwrap().undo_top().cloned().unwrap();
    assert_eq!(entry.stashes[0].oid, again, "the entry records the redo's oid");
    send(
        &env.api,
        json!({"method": "applyKeptStash", "params": {"repo": id, "worktree": wt(&r), "entry": b[0]["entry"]}}),
    )
    .await
    .unwrap();
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "a.txt");
    assert!(r.path().join("c.txt").exists());
}

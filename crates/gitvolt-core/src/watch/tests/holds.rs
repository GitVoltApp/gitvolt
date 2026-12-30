use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_hold_defers_changes_until_it_is_released() {
    let r = TestRepo::new();
    r.commit("c");
    let (api, id, mut rx) = watched(&r).await;
    let hold = with_watcher(&api, id, |w| w.hold());
    r.write("new.txt", "x\n");
    assert!(next_change(&mut rx, Duration::from_millis(700)).await.is_none(), "held while the write runs");
    drop(hold);
    let (kinds, worktrees) = next_change(&mut rx, Duration::from_secs(3)).await.expect("reported once released");
    assert!(kinds.contains(&ChangeKind::Worktree), "{kinds:?}");
    assert_eq!(worktrees, vec![canonical(r.path())]);
}

/// The write refreshed the cache itself, so the watcher's own pass
/// afterwards finds nothing new.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_write_absorbed_is_never_reported() {
    let r = TestRepo::new();
    let c = r.commit("c");
    let (api, id, mut rx) = watched(&r).await;
    let h = api.handle(id).unwrap();
    let hold = with_watcher(&api, id, |w| w.hold());
    r.write("new.txt", "x\n");
    r.git(&["update-ref", "refs/heads/x", &c]);
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    let write = api.repo_writes(&h).acquire().await;
    let (_, read) = keep_lists_after_write(&h.repo, &api.cli, &h.wip, &root, &write).await.unwrap();
    hold.absorb(root, read);
    hold.absorb_git();
    drop(hold);
    assert!(next_change(&mut rx, Duration::from_millis(900)).await.is_none(), "the write's own echo");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_outside_change_after_the_write_is_still_reported() {
    let r = TestRepo::new();
    let c = r.commit("c");
    let (api, id, mut rx) = watched(&r).await;
    let h = api.handle(id).unwrap();
    let hold = with_watcher(&api, id, |w| w.hold());
    r.write("mine.txt", "x\n");
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    let write = api.repo_writes(&h).acquire().await;
    let (_, read) = keep_lists_after_write(&h.repo, &api.cli, &h.wip, &root, &write).await.unwrap();
    hold.absorb(root, read);
    hold.absorb_git();
    r.write("theirs.txt", "y\n");
    r.git(&["update-ref", "refs/heads/outside", &c]);
    drop(hold);
    let (kinds, _) = next_change(&mut rx, Duration::from_secs(3)).await.expect("the outside change");
    assert!(kinds.contains(&ChangeKind::Worktree) && kinds.contains(&ChangeKind::Refs), "{kinds:?}");
}

/// What a write changed, seen by the watcher before the write's own status started, needs
/// no status of the watcher's: that read saw it.
#[cfg(target_os = "linux")] // exact git-run counts in a time window (inotify's timing)
#[tokio::test(flavor = "multi_thread")]
async fn a_writes_own_echo_runs_no_status() {
    let r = TestRepo::new();
    r.commit("c");
    let (api, id, mut rx) = watched(&r).await;
    let h = api.handle(id).unwrap();
    let hold = with_watcher(&api, id, |w| w.hold());
    r.write("new.txt", "x\n");
    // Its event arrives while the write still runs.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    let write = api.repo_writes(&h).acquire().await;
    let (_, read) = keep_lists_after_write(&h.repo, &api.cli, &h.wip, &root, &write).await.unwrap();
    let m = mark(&api);
    hold.absorb(root, read);
    hold.absorb_git();
    drop(write);
    drop(hold);
    assert!(next_change(&mut rx, Duration::from_millis(900)).await.is_none(), "the write's own echo");
    assert_eq!(ran_since(&api, m, "status", None), 0, "{:?}", ran_after(&api, m));
}

/// A commit reads status once (the fresh lists; its plan asks the index), and the watcher none for
/// what it changed; creating a branch reads none and announces only refs.
#[cfg(target_os = "linux")] // exact git-run counts in a time window (inotify's timing)
#[tokio::test(flavor = "multi_thread")]
async fn a_commit_reads_status_once_and_a_new_branch_never() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    r.write("file_1.txt", "changed\n");
    let (api, id, mut rx) = watched(&r).await;
    let wt = canonical(r.path());
    call(&api, serde_json::json!({"method": "stage", "params": {"repo": id, "worktree": wt, "paths": ["file_1.txt"]}}))
        .await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let m = mark(&api);
    call(&api, serde_json::json!({"method": "commit", "params": {"repo": id, "worktree": wt, "summary": "Saved"}}))
        .await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(ran_since(&api, m, "status", None), 1, "{:?}", ran_after(&api, m));
    while rx.try_recv().is_ok() {}
    let m = mark(&api);
    let head = r.git(&["rev-parse", "HEAD"]);
    call(&api, serde_json::json!({"method": "createBranch", "params": {"repo": id, "worktree": wt, "name": "side", "start": head, "checkout": false}})).await;
    let (kinds, worktrees) = next_change(&mut rx, Duration::from_secs(2)).await.expect("the write's announce");
    assert_eq!((kinds, worktrees), (vec![ChangeKind::Refs], vec![]), "refs only");
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(ran_since(&api, m, "status", None), 0, "{:?}", ran_after(&api, m));
    assert!(next_change(&mut rx, Duration::from_millis(300)).await.is_none(), "nothing from the watcher");
}

/// A kernel-queue overflow (events lost) with nothing actually changed: a rescan, and no
/// event (refs/HEAD/stash/config are checked against a snapshot, not assumed changed).
#[tokio::test(flavor = "multi_thread")]
async fn an_overflow_with_nothing_changed_emits_nothing() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx) = watched(&r).await;
    tokio::time::sleep(DEBOUNCE * 2).await; // past the first pass's own-overflow window
    with_watcher(&api, id, |w| w.inject(overflow()));
    assert!(next_change(&mut rx, Duration::from_millis(1500)).await.is_none());
    assert_eq!(wakeups(&api, id), 1, "one rescan, and no loop");
}

/// A file written while events were lost: the rescan finds it, and reports its worktree.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_lost_to_an_overflow_is_reported_by_its_rescan() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let deaf = Arc::new(AtomicBool::new(false));
    let (api, id, mut rx) = watched_tuned(&r, Tuning { deaf: Some(deaf.clone()), ..Default::default() }).await;
    tokio::time::sleep(DEBOUNCE * 2).await; // past the first pass's own-overflow window
    deaf.store(true, Ordering::SeqCst);
    r.write("brand-new.txt", "x\n");
    assert!(next_change(&mut rx, Duration::from_millis(600)).await.is_none(), "lost");
    with_watcher(&api, id, |w| w.inject(overflow()));
    let (kinds, worktrees) = next_change(&mut rx, Duration::from_secs(5)).await.expect("the rescan's find");
    assert!(kinds.contains(&ChangeKind::Worktree), "{kinds:?}");
    assert_eq!(worktrees, vec![canonical(r.path())]);
}

/// On a huge repo the watcher's own status reads can overflow the queue; those overflows are
/// its own doing and must not start another rescan (which would overflow again, forever),
/// even when they arrive with its refresh's index write.
#[tokio::test(flavor = "multi_thread")]
async fn overflows_from_its_own_status_reads_do_not_loop() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx) = watched_tuned(&r, Tuning { overflow_after_status: true, ..Default::default() }).await;
    r.write("brand-new.txt", "x\n");
    next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
    let after = wakeups(&api, id);
    let m = mark(&api);
    assert!(next_change(&mut rx, Duration::from_millis(1500)).await.is_none());
    assert_eq!(ran_after(&api, m), Vec::<String>::new(), "the self-inflicted overflows were dropped");
    assert!(wakeups(&api, id) <= after + 1, "at most its refresh's index write");
}

/// Dropping an older stash (`stash@{1}`) rewrites only `logs/refs/stash`, and `refs/stash`
/// stays put: the flat watch on `logs/refs` is what reports it.
#[tokio::test(flavor = "multi_thread")]
async fn dropping_an_older_stash_is_reported() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let file = r.git(&["ls-files"]).lines().next().unwrap().to_string();
    r.write(&file, "second stash\n");
    r.git(&["stash", "push", "-q"]);
    assert!(r.git(&["stash", "list"]).lines().count() >= 2);
    let (_api, _id, mut rx) = watched(&r).await;
    tokio::time::sleep(DEBOUNCE * 2).await;
    r.git(&["stash", "drop", "-q", "stash@{1}"]);
    let (kinds, _) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
    assert!(kinds.contains(&ChangeKind::Stash), "{kinds:?}");
}

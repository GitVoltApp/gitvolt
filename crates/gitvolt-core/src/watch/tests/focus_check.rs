use super::*;

/// A watcher whose events can be lost on demand (`Tuning::deaf`).
async fn deaf_watch(r: &TestRepo) -> (Api, u32, broadcast::Receiver<AppEvent>, Arc<AtomicBool>) {
    let deaf = Arc::new(AtomicBool::new(false));
    let (api, id, rx) = watched_tuned(r, Tuning { deaf: Some(deaf.clone()), ..Default::default() }).await;
    (api, id, rx, deaf)
}

async fn recheck(api: &Api, id: u32) {
    assert!(call(api, serde_json::json!({"method": "recheckRepo", "params": {"repo": id}})).await.is_null());
}

/// A commit from a terminal whose ref write the watcher never heard of (FSEvents fell behind)
/// is found when the window gets the focus back: refs reported, and the worktree whose HEAD
/// moved re-read, so what was staged leaves its WIP row.
#[tokio::test(flavor = "multi_thread")]
async fn a_missed_commit_is_found_by_the_focus_check() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    r.write("file_1.txt", "staged\n");
    r.git(&["add", "file_1.txt"]);
    let (api, id, mut rx, deaf) = deaf_watch(&r).await;
    deaf.store(true, Ordering::SeqCst);
    r.git(&["commit", "-q", "-m", "from a terminal"]);
    assert!(next_change(&mut rx, Duration::from_millis(600)).await.is_none(), "missed");
    deaf.store(false, Ordering::SeqCst);
    let m = mark(&api);
    recheck(&api, id).await;
    let (kinds, worktrees) =
        next_change(&mut rx, Duration::from_millis(100)).await.expect("reported by the time it returns");
    assert!(kinds.contains(&ChangeKind::Refs), "{kinds:?}");
    assert_eq!(worktrees, vec![canonical(r.path())]);
    assert_eq!(ran_since(&api, m, "status", None), 1, "{:?}", ran_after(&api, m));
    let fresh_api = self::api();
    let fresh = call(&fresh_api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"]
        .as_u64()
        .unwrap() as u32;
    let wt = canonical(r.path());
    assert_eq!(wip_view(&api, id, &wt).await, wip_view(&fresh_api, fresh, &wt).await);
}

/// Nothing moved: nothing is reported and no git runs, even with the index file rewritten
/// (a refresh's write leaves its entries as they were). A `git add` the watcher missed is
/// found from the index's entries, and re-reads only the shown worktree's status.
#[tokio::test(flavor = "multi_thread")]
async fn the_focus_check_runs_no_git_unless_something_moved() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx, deaf) = deaf_watch(&r).await;
    tokio::time::sleep(Duration::from_millis(600)).await; // the first pass's echoes
    let (m, woken) = (mark(&api), wakeups(&api, id));
    recheck(&api, id).await;
    deaf.store(true, Ordering::SeqCst);
    let index = r.path().join(".git/index");
    let bytes = std::fs::read(&index).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    std::fs::write(&index, &bytes).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    deaf.store(false, Ordering::SeqCst);
    recheck(&api, id).await;
    assert!(next_change(&mut rx, Duration::from_millis(300)).await.is_none());
    assert_eq!(ran_after(&api, m), Vec::<String>::new());
    assert_eq!(wakeups(&api, id), woken, "a check is no file event");

    deaf.store(true, Ordering::SeqCst);
    r.write("file_1.txt", "changed\n");
    r.git(&["add", "file_1.txt"]);
    tokio::time::sleep(Duration::from_millis(300)).await;
    deaf.store(false, Ordering::SeqCst);
    let m = mark(&api);
    recheck(&api, id).await;
    let (kinds, worktrees) = next_change(&mut rx, Duration::from_millis(100)).await.expect("the stage found");
    assert_eq!((kinds, worktrees), (vec![ChangeKind::Index], vec![canonical(r.path())]));
    assert_eq!(ran_since(&api, m, "status", None), 1, "{:?}", ran_after(&api, m));
    let m = mark(&api);
    recheck(&api, id).await;
    assert_eq!(ran_after(&api, m), Vec::<String>::new(), "checked once");
}

/// A checkout the watcher missed, found by the focus check, re-plans the watches: the
/// checked-out branch's new folders are watched (on macOS, their events were dropped).
#[tokio::test(flavor = "multi_thread")]
async fn a_checkout_found_by_the_focus_check_watches_its_new_folders() {
    let r = TestRepo::new();
    r.commit("c");
    let main = r.git(&["branch", "--show-current"]).trim().to_string();
    r.git(&["switch", "-q", "-c", "other"]);
    r.write("added/deep/notes.txt", "x\n");
    r.git(&["add", "added"]);
    r.git(&["commit", "-q", "-m", "a folder"]);
    r.git(&["switch", "-q", &main]);
    let (api, id, mut rx, deaf) = deaf_watch(&r).await;
    tokio::time::sleep(Duration::from_millis(600)).await; // the first pass's echoes
    let watched = with_watcher(&api, id, |w| w.watches_len());
    deaf.store(true, Ordering::SeqCst);
    r.git(&["switch", "-q", "other"]);
    tokio::time::sleep(Duration::from_millis(300)).await;
    deaf.store(false, Ordering::SeqCst);
    assert_eq!(with_watcher(&api, id, |w| w.watches_len()), watched, "missed");
    recheck(&api, id).await;
    let (kinds, _) = next_change(&mut rx, Duration::from_millis(100)).await.expect("the checkout found");
    assert!(kinds.contains(&ChangeKind::Head), "{kinds:?}");
    // Its own echoes (the status's index refresh) come and go first.
    tokio::time::sleep(Duration::from_millis(600)).await;
    while rx.try_recv().is_ok() {}
    r.write("added/deep/notes.txt", "edited\n");
    let (kinds, worktrees) =
        next_change(&mut rx, Duration::from_secs(5)).await.expect("an edit in a folder the checkout added");
    assert!(kinds.contains(&ChangeKind::Worktree), "{kinds:?}");
    assert_eq!(worktrees, vec![canonical(r.path())]);
}

/// A missed index change whose status read was skipped (the index locked) is still found
/// by a later check, once it can be read.
#[tokio::test(flavor = "multi_thread")]
async fn a_missed_index_change_read_later_is_still_found() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let linked = r.root().join("wt-hotfix");
    let deaf = Arc::new(AtomicBool::new(false));
    let (api, id, mut rx) = watched_tuned_at(&linked, Tuning { deaf: Some(deaf.clone()), ..Default::default() }).await;
    // The tab shows the linked worktree (its index is the only one locked by `index_locked`).
    call(
        &api,
        serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null, "active": canonical(&linked)}}),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let git_dir = PathBuf::from(r.git_in(&linked, &["rev-parse", "--absolute-git-dir"]).trim());
    deaf.store(true, Ordering::SeqCst);
    std::fs::write(linked.join("hotfix-note.txt"), "x\n").unwrap();
    r.git_in(&linked, &["add", "hotfix-note.txt"]);
    std::fs::write(git_dir.join("index.lock"), "").unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let m = mark(&api);
    recheck(&api, id).await;
    assert_eq!(ran_since(&api, m, "status", None), 0, "locked: not read");
    std::fs::remove_file(git_dir.join("index.lock")).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    deaf.store(false, Ordering::SeqCst);
    while rx.try_recv().is_ok() {}
    let m = mark(&api);
    recheck(&api, id).await;
    assert_eq!(ran_since(&api, m, "status", None), 1, "{:?}", ran_after(&api, m));
    let (kinds, worktrees) = next_change(&mut rx, Duration::from_millis(100)).await.expect("the stage found");
    assert!(kinds.contains(&ChangeKind::Index), "{kinds:?}");
    assert_eq!(worktrees, vec![canonical(&linked)]);
}

/// Lost events in a burst run one full rescan at once and one more for all the others,
/// `RESCAN_INTERVAL` after the first one ended (a big repository's takes seconds), never one
/// each. Until the held one runs, the status cache isn't trusted.
#[tokio::test(flavor = "multi_thread")]
async fn a_burst_of_lost_events_runs_two_rescans_spaced_from_the_end_of_the_first() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let slow = Duration::from_millis(1500);
    let (api, id, _rx) = watched_tuned(&r, Tuning { slow_rescan: Some(slow), ..Default::default() }).await;
    tokio::time::sleep(Duration::from_millis(600)).await; // the first pass's echoes
    let (m, start) = (mark(&api), Instant::now());
    // Each rescan reads both worktrees' status.
    let rescans = || ran_since(&api, m, "status", None) / 2;
    with_watcher(&api, id, |w| w.inject(overflow()));
    // The first ends after `slow` (and the own-overflow window after it).
    tokio::time::sleep_until(start + slow + Duration::from_millis(800)).await;
    assert_eq!(rescans(), 1, "{:?}", ran_after(&api, m));
    assert!(api.status_is_watched(id));
    for _ in 0..3 {
        with_watcher(&api, id, |w| w.inject(overflow()));
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    assert!(!api.status_is_watched(id), "events were lost: the cache isn't trusted meanwhile");
    // Started at once, the next would be due `RESCAN_INTERVAL` after the first started.
    tokio::time::sleep_until(start + slow + RESCAN_INTERVAL - Duration::from_millis(300)).await;
    assert_eq!(rescans(), 1, "{:?}", ran_after(&api, m));
    // Then it runs (its two status reads can take seconds on a loaded machine).
    let due = start + slow + RESCAN_INTERVAL + Duration::from_secs(5);
    while rescans() < 2 && Instant::now() < due {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(rescans(), 2, "{:?}", ran_after(&api, m));
    tokio::time::sleep(slow + RESCAN_INTERVAL).await;
    assert_eq!(rescans(), 2, "{:?}", ran_after(&api, m));
    assert!(api.status_is_watched(id));
}

/// A repository with no watcher (not the shown tab's) has nothing to check.
#[tokio::test(flavor = "multi_thread")]
async fn the_focus_check_of_an_unwatched_repository_does_nothing() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"]
        .as_u64()
        .unwrap() as u32;
    let m = mark(&api);
    recheck(&api, id).await;
    assert_eq!(ran_after(&api, m), Vec::<String>::new());
}

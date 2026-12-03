use super::*;

/// inotify's watch limit (ENOSPC): no more watches, and the cache is no longer trusted, so a
/// graph re-reads status even with the watcher running.
#[tokio::test(flavor = "multi_thread")]
async fn hitting_the_watch_limit_degrades_the_watch() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, _rx) = watched_tuned(&r, Tuning { max_watches: Some(3), ..Default::default() }).await;
    assert!(with_watcher(&api, id, |w| w.degraded() && w.watches_len() == 3));
    assert!(!api.status_is_watched(id));
    r.write("unseen.txt", "x\n");
    let g = call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
    assert_eq!(main_added(&g), 1, "status re-read");
}

/// Past the flat-watch cap: no recursive fallback over the worktree; the rest is left out and
/// the watch is degraded.
#[tokio::test(flavor = "multi_thread")]
async fn past_the_flat_cap_the_watch_is_degraded_not_recursive() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let common = crate::platform::fs::canonicalize(r.path().join(".git")).unwrap();
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    let p = plan_capped(&common, &[WatchedWorktree { root: root.clone(), git_dir: common.clone() }], 3);
    assert!(p.truncated && p.flat.len() == 3);
    assert_eq!(p.recursive, BTreeSet::from([common.join("refs")]));
    let (api, id, _rx) = watched_tuned(&r, Tuning { max_flat: 3, ..Default::default() }).await;
    assert!(with_watcher(&api, id, RepoWatcher::degraded));
    assert!(!api.status_is_watched(id));
}

/// `git worktree add`: the new worktree is listed, watched and reported; its edits are seen.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_linked_worktree_is_picked_up() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx) = watched(&r).await;
    let added = r.root().join("wt-added");
    r.git(&["worktree", "add", "-q", "-b", "added-branch", added.to_str().unwrap()]);
    let want = canonical(&added);
    let (kinds, wts) = loop {
        let (kinds, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
        if wts.contains(&want) {
            break (kinds, wts);
        }
    };
    assert!(kinds.contains(&ChangeKind::Head), "{kinds:?} {wts:?}");
    assert!(api.status_is_watched(id));
    std::fs::write(added.join("in-added.txt"), "x\n").unwrap();
    // An inactive worktree, read less than `INACTIVE_INTERVAL` ago (when it was added). A late
    // event of the `worktree add` itself (no worktree: Windows reports some later) may come first.
    let deadline = tokio::time::Instant::now() + INACTIVE_INTERVAL + Duration::from_secs(2);
    let wts = loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let (_, wts) = next_change(&mut rx, left).await.expect("an event");
        if !wts.is_empty() {
            break wts;
        }
    };
    assert_eq!(wts, vec![want]);
}

/// A tracked folder deleted and recreated is watched again (its old inotify watch died).
#[tokio::test(flavor = "multi_thread")]
async fn a_recreated_folder_is_watched_again() {
    let r = TestRepo::new();
    r.write("sub/x.txt", "x\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "sub"]);
    let (_api, _id, mut rx) = watched(&r).await;
    let sub = r.path().join("sub");
    std::fs::remove_dir_all(&sub).unwrap();
    next_change(&mut rx, Duration::from_secs(5)).await.expect("the deletion");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("x.txt"), "x\n").unwrap();
    next_change(&mut rx, Duration::from_secs(5)).await.expect("the restore");
    std::fs::write(sub.join("later.txt"), "x\n").unwrap();
    let (_, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("a file added in the recreated folder");
    assert_eq!(wts, vec![canonical(r.path())]);
}

/// A linked worktree whose directory is deleted behind git's back (`rm -rf`, no `git worktree
/// remove`, so `.git/worktrees/<name>` stays and the topology watch sees nothing): the watcher
/// stops watching it, reports it gone once, and never spawns git in the missing directory.
#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_worktree_directory_is_unwatched_not_polled_with_git() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, _id, mut rx) = watched(&r).await;
    let wt = r.root().join("wt-hotfix");
    let want = canonical(&wt);
    std::fs::remove_dir_all(&wt).unwrap();
    // Runs the watcher started while the removal was still under way don't count (one that
    // began before it finished can complete after): only runs that start once it is done.
    let removed_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let (kinds, wts) = loop {
        let (kinds, wts) =
            next_change(&mut rx, Duration::from_secs(5)).await.expect("the worktree's removal is reported");
        if wts.contains(&want) {
            break (kinds, wts);
        }
    };
    assert!(kinds.contains(&ChangeKind::Worktree) && kinds.contains(&ChangeKind::Head), "{kinds:?} {wts:?}");
    // Edits elsewhere are still seen, and nothing ran in the missing directory.
    r.write("after.txt", "x\n");
    let (_, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("the main worktree is still watched");
    assert_eq!(wts, vec![canonical(r.path())]);
    let missing = wt.display().to_string();
    let ran: Vec<_> = api
        .command_log()
        .entries()
        .into_iter()
        .filter(|e| e.started_ms > removed_ms && (e.cwd == missing || e.cwd == want))
        .collect();
    assert!(ran.is_empty(), "git ran in the deleted worktree: {ran:?}");
}

/// The worktree the repo was opened from is the one deleted: it's dropped from the watch
/// directly (nothing can be re-listed from its directory), reported once, and later changes
/// elsewhere don't name it again.
#[tokio::test(flavor = "multi_thread")]
async fn deleting_the_opened_worktree_is_reported_once() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let wt = r.root().join("wt-hotfix");
    let want = canonical(&wt);
    let api = api();
    let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": wt}})).await["id"].as_u64().unwrap()
        as u32;
    call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
    call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}})).await;
    let mut rx = api.subscribe();
    std::fs::remove_dir_all(&wt).unwrap();
    loop {
        let (_, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("the removal is reported");
        if wts.contains(&want) {
            break;
        }
    }
    for n in 0..3 {
        r.write(&format!("after-{n}.txt"), "x\n");
        let (_, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("the other worktree is still watched");
        assert!(!wts.contains(&want), "{wts:?} names the deleted worktree again");
    }
}

/// Staging in a linked worktree: `index` for that worktree.
#[tokio::test(flavor = "multi_thread")]
async fn staging_in_a_linked_worktree_names_it() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (_api, _id, mut rx) = watched(&r).await;
    let wt = r.root().join("wt-hotfix");
    r.git_in(&wt, &["add", "file_0.txt"]);
    let (kinds, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
    assert!(kinds.contains(&ChangeKind::Index), "{kinds:?}");
    assert_eq!(wts, vec![canonical(&wt)]);
}

/// A second `watchRepo` while the first is still setting up waits for it to be ready; until
/// then the pending watcher doesn't count for graphs.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_watch_waits_for_the_first_to_be_ready() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"]
        .as_u64()
        .unwrap() as u32;
    let watch = || call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}}));
    tokio::join!(watch(), async {
        tokio::task::yield_now().await;
        assert!(!api.status_is_watched(id), "pending: not trusted yet");
        watch().await;
        assert!(api.status_is_watched(id), "the second call returned only once the watch was ready");
    });
}

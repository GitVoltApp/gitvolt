use super::*;

/// inotify's watch limit (ENOSPC): no more watches, and with some of the repository's own
/// folders unwatched, no worktree's status is cached, so a graph re-reads status even with the
/// watcher running.
#[tokio::test(flavor = "multi_thread")]
async fn hitting_the_watch_limit_degrades_the_watch() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, _rx) = watched_tuned(&r, Tuning { max_watches: Some(3), ..Default::default() }).await;
    assert!(with_watcher(&api, id, |w| w.degraded() && w.watches_len() == 3));
    let wip = api.handle(id).unwrap().wip.clone();
    assert!(!wip.covered(r.path()) && !wip.covered(&r.root().join("wt-hotfix")));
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
    let main = WatchedWorktree { root: root.clone(), git_dir: common.clone() };
    // The repository's own: `.git`, its `info`, `logs/refs` and `worktrees`.
    let p = plan_capped(&common, &[main], 4, &mut Default::default());
    assert!(p.flat.len() == 4 && p.partial == BTreeSet::from([root]));
    assert_eq!(p.recursive, BTreeSet::from([common.join("refs")]));
    let (api, id, _rx) = watched_tuned(&r, Tuning { max_flat: 4, ..Default::default() }).await;
    assert!(with_watcher(&api, id, RepoWatcher::degraded));
    assert!(!api.handle(id).unwrap().wip.covered(r.path()));
}

/// Past the budget, only the worktree whose folders don't all fit loses its cached status (the
/// shown one's are watched first). A graph build re-reads that one alone, and a change in
/// either is still seen.
#[tokio::test(flavor = "multi_thread")]
async fn past_the_budget_only_the_worktree_left_out_is_re_read() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let hotfix = r.root().join("wt-hotfix");
    let api0 = api();
    let id0 = call(&api0, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"]
        .as_u64()
        .unwrap() as u32;
    let spec = api0.watch_spec(id0, &api0.handle(id0).unwrap()).await.unwrap();
    // The linked worktree's files are all at its top: its root is its one folder.
    let cap = plan(&spec.common_dir, &spec.worktrees).flat.len() - 1;
    let (api, id, mut rx) = watched_tuned(&r, Tuning { max_flat: cap, ..Default::default() }).await;
    let wip = api.handle(id).unwrap().wip.clone();
    assert!(with_watcher(&api, id, RepoWatcher::degraded) && api.status_is_watched(id));
    assert!(wip.covered(r.path()) && !wip.covered(&hotfix));

    let m = mark(&api);
    call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
    assert_eq!(ran_since(&api, m, "status", Some(r.path())), 0, "the shown worktree's status is cached");
    assert_eq!(ran_since(&api, m, "status", Some(&hotfix)), 1, "the other's is re-read");

    r.write("seen.txt", "x\n");
    change_naming(&mut rx, &canonical(r.path())).await;
    std::fs::write(hotfix.join("unwatched.txt"), "x\n").unwrap();
    let g = call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
    let added = g["rows"].as_array().unwrap().iter().find_map(|r| {
        r["wip"].as_object().filter(|w| w["worktreeName"] == "wt-hotfix").map(|w| w["added"].as_u64().unwrap())
    });
    assert_eq!(added, Some(1), "{g}");
    assert!(file_list(&api, id, &canonical(&hotfix), false).await.get("version").is_none(), "not kept");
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
    api.watch_all_settled(id).await;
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

/// Makes every `git status` in the worktree `wt` take `secs` seconds longer: its
/// fsmonitor hook sleeps, then fails (git then looks at every file, as without one).
fn slow_status(r: &TestRepo, wt: &Path, secs: u32) {
    let hook = r.root().join("slow-fsmonitor");
    std::fs::write(&hook, format!("#!/bin/sh\nsleep {secs}\nexit 1\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    r.git(&["config", "extensions.worktreeConfig", "true"]);
    r.git_in(wt, &["config", "--worktree", "core.fsmonitor", &crate::platform::fs::to_git_path(&hook)]);
}

/// The names of the graph's WIP rows' worktrees (`None`: the main one's).
fn wip_rows(g: &serde_json::Value) -> Vec<Option<String>> {
    g["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["wip"].as_object().map(|w| w["worktreeName"].as_str().map(str::to_string)))
        .collect()
}

/// A repository's first graph waits for the shown worktree's status alone: a slow linked
/// worktree's is read after, by the watch (the graph runs none of its own), uncached until it's
/// in, and its WIP row fills in once it lands (reported).
#[tokio::test(flavor = "multi_thread")]
async fn the_first_graph_waits_only_for_the_shown_worktree() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let hotfix = r.root().join("wt-hotfix");
    slow_status(&r, &hotfix, 2);
    let api = api();
    let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"]
        .as_u64()
        .unwrap() as u32;
    let mut rx = api.subscribe();
    let m = mark(&api);
    let watch = call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}}));
    let graph = async {
        while !api.watchers.lock().unwrap().contains_key(&id) {
            tokio::task::yield_now().await;
        }
        call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await
    };
    let (_, g) = futures_util::future::join(watch, graph).await;
    // A command is logged as it ends: the linked worktree's status is still running.
    assert_eq!(ran_since(&api, m, "status", Some(&hotfix)), 0, "{:?}", ran_after(&api, m));
    assert_eq!(wip_rows(&g), [None], "the main worktree's row, the linked one's not read yet");
    let wip = api.handle(id).unwrap().wip.clone();
    assert!(wip.covered(r.path()), "the shown worktree's status is cached");
    assert!(!wip.covered(&hotfix), "a worktree not read yet isn't");

    let want = canonical(&hotfix);
    let (kinds, _) = loop {
        let (kinds, wts) = next_change(&mut rx, Duration::from_secs(10)).await.expect("its status, reported");
        if wts.contains(&want) {
            break (kinds, wts);
        }
    };
    assert!(kinds.contains(&ChangeKind::Worktree), "{kinds:?}");
    api.watch_all_settled(id).await;
    assert!(wip.covered(&hotfix));
    let g = call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
    assert_eq!(wip_rows(&g).len(), 2, "both rows: {:?}", wip_rows(&g));
    assert_eq!(ran_since(&api, m, "status", Some(&hotfix)), 1, "the watch's alone: {:?}", ran_after(&api, m));
}

/// A tab on the linked worktree: its status is read first, and the main worktree's after.
#[tokio::test(flavor = "multi_thread")]
async fn a_linked_worktree_tab_is_read_first() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let hotfix = r.root().join("wt-hotfix");
    slow_status(&r, r.path(), 2);
    let api = api();
    let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": hotfix}})).await["id"]
        .as_u64()
        .unwrap() as u32;
    api.show_worktree(id, &hotfix.display().to_string());
    let m = mark(&api);
    call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}})).await;
    let g = call(
        &api,
        serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null, "active": hotfix.display().to_string()}}),
    )
    .await;
    assert_eq!(ran_since(&api, m, "status", Some(r.path())), 0, "{:?}", ran_after(&api, m));
    assert_eq!(wip_rows(&g).len(), 1, "the linked worktree's row: {:?}", wip_rows(&g));
    api.watch_all_settled(id).await;
    assert_eq!(ran_since(&api, m, "status", Some(r.path())), 1, "{:?}", ran_after(&api, m));
}

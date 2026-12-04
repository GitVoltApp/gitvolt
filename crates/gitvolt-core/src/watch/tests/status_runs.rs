use super::*;

// --- status frequency: how many git processes a change costs ---

/// What the UI asks after a `repoChanged`: the graph, and (refs, HEAD) the sidebar at once.
#[cfg(target_os = "linux")] // helper of the Linux-only timing tests
async fn ui_refresh(api: &Api, id: u32, side: bool) {
    let graph = call(api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}}));
    if side {
        let sidebar = call(api, serde_json::json!({"method": "sidebar", "params": {"repo": id}}));
        futures_util::future::join(graph, sidebar).await;
    } else {
        graph.await;
    }
}

/// One save: one status, one pair of numstats for the lists, and the graph the UI reloads
/// then runs no git process at all.
#[cfg(target_os = "linux")]
// exact git-run counts in a time window: inotify's timing (Windows' notifications and macOS's FSEvents batch changes differently)
#[tokio::test(flavor = "multi_thread")]
async fn a_single_save_runs_one_status_and_the_graph_reload_none() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx) = watched(&r).await;
    let wt = canonical(r.path());
    file_list(&api, id, &wt, false).await;
    ui_refresh(&api, id, true).await;
    let m = mark(&api);
    r.write("file_1.txt", "main change\nsaved\n");
    change_naming(&mut rx, &wt).await;
    ui_refresh(&api, id, false).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(ran_since(&api, m, "status", None), 1, "{:?}", ran_after(&api, m));
    assert_eq!(ran_since(&api, m, "diff --numstat", None), 1, "{:?}", ran_after(&api, m));
    assert_eq!(
        ran_since(&api, m, "diff --numstat --cached", None),
        0,
        "nothing staged: no staged diff: {:?}",
        ran_after(&api, m)
    );
    assert_eq!(ran_after(&api, m).len(), 2, "nothing else: {:?}", ran_after(&api, m));
}

/// Opening a repository runs one `git status` per worktree: the shown tab's watch starts
/// first, the graph waits for its first pass, and the first WIP lists come from the status
/// that pass kept.
#[tokio::test(flavor = "multi_thread")]
async fn opening_a_repository_runs_one_status() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    r.write("file_1.txt", "changed\n");
    let api = api();
    let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"]
        .as_u64()
        .unwrap() as u32;
    let m = mark(&api);
    let watch = call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}}));
    let graph = async {
        while !api.watchers.lock().unwrap().contains_key(&id) {
            tokio::task::yield_now().await;
        }
        call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await
    };
    let (_, g) = futures_util::future::join(watch, graph).await;
    assert!(!g["rows"].as_array().unwrap().is_empty());
    let wt = canonical(r.path());
    let unstaged = file_list(&api, id, &wt, false).await;
    assert_eq!(paths(&unstaged), ["file_1.txt"]);
    api.watch_all_settled(id).await;
    let hotfix = r.root().join("wt-hotfix");
    assert_eq!(
        (ran_since(&api, m, "status", Some(r.path())), ran_since(&api, m, "status", Some(&hotfix))),
        (1, 1),
        "{:?}",
        ran_after(&api, m)
    );
}

/// Showing a tab again (watch, graph, WIP lists) runs one `git status` per worktree, and
/// the lists' one numstat.
#[tokio::test(flavor = "multi_thread")]
async fn showing_a_tab_again_runs_one_status() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    r.write("file_1.txt", "changed\n");
    let (api, id, _rx) = watched(&r).await;
    let wt = canonical(r.path());
    file_list(&api, id, &wt, false).await;
    call(&api, serde_json::json!({"method": "unwatchRepo", "params": {"repo": id}})).await;
    let m = mark(&api);
    call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}})).await;
    call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
    let (staged, unstaged) =
        futures_util::future::join(file_list(&api, id, &wt, true), file_list(&api, id, &wt, false)).await;
    assert_eq!((paths(&staged), paths(&unstaged)), (vec![], vec!["file_1.txt".to_string()]));
    assert!(unstaged["version"].is_string(), "kept lists, versioned");
    api.watch_all_settled(id).await;
    let hotfix = r.root().join("wt-hotfix");
    assert_eq!(
        (ran_since(&api, m, "status", Some(r.path())), ran_since(&api, m, "status", Some(&hotfix))),
        (1, 1),
        "{:?}",
        ran_after(&api, m)
    );
    assert_eq!(ran_since(&api, m, "diff --numstat", None), 1, "{:?}", ran_after(&api, m));
}

/// A file dated in the future stays racily clean, so every refreshing status rewrites the
/// index. The watcher's status for that index change alone doesn't refresh: a save costs
/// two statuses, never a loop of them.
#[cfg(target_os = "linux")] // exact git-run counts in a time window (inotify's timing)
#[tokio::test(flavor = "multi_thread")]
async fn a_refreshs_own_index_write_never_loops() {
    let r = TestRepo::new();
    r.commit("a");
    r.commit("b");
    let f = std::fs::File::options().write(true).open(r.path().join("file_0.txt")).unwrap();
    f.set_modified(std::time::SystemTime::now() + Duration::from_secs(86_400)).unwrap();
    let (api, _id, _rx) = watched(&r).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let m = mark(&api);
    r.write("file_1.txt", "saved\n");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let statuses = ran_since(&api, m, "status", None);
    assert!((1..=2).contains(&statuses), "{:?}", ran_after(&api, m));
}

/// A file appended to every 200 ms (a growing log): after two quick runs, its status is
/// re-read at most every `STREAM_INTERVAL` while only it keeps changing, and once more when
/// it stops, so the counts end right.
#[tokio::test(flavor = "multi_thread")]
async fn a_growing_file_is_read_at_most_every_stream_interval() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, _rx) = watched(&r).await;
    let wt = canonical(r.path());
    file_list(&api, id, &wt, false).await;
    let m = mark(&api);
    let log = r.path().join("app.log");
    let mut text = String::new();
    for i in 0..30 {
        text.push_str(&format!("line {i}\n"));
        std::fs::write(&log, &text).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    tokio::time::sleep(STREAM_INTERVAL + Duration::from_millis(800)).await;
    let runs = ran_since(&api, m, "status", None);
    assert!((2..=7).contains(&runs), "{runs} status runs in 6 s");
    let list = file_list(&api, id, &wt, false).await;
    let added = list["files"].as_array().unwrap().iter().find(|f| f["path"] == "app.log").expect("listed")["additions"]
        .as_u64();
    assert_eq!(added, Some(30), "the last run counted every line");
}

/// A file git ignores, appended to every 100 ms in a tracked folder (a container's log): once
/// its writes keep coming, git is asked once whether it's ignored, and from then on they run
/// nothing and don't even wake the loop, however long it grows. A `.gitignore` that stops
/// ignoring it makes its writes count again.
#[cfg(target_os = "linux")] // exact git-run counts in a time window (inotify's timing)
#[tokio::test(flavor = "multi_thread")]
async fn an_ignored_growing_file_runs_no_git_once_asked() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    r.write(".gitignore", "*.log\n");
    let (api, id, mut rx) = watched(&r).await;
    let wt = canonical(r.path());
    file_list(&api, id, &wt, false).await;
    let log = r.path().join("app.log");
    let mut text = String::new();
    let mut grow = async |n: usize| {
        for _ in 0..n {
            text.push_str("line\n");
            std::fs::write(&log, &text).unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let m = mark(&api);
    grow(15).await;
    tokio::time::sleep(STREAM_INTERVAL).await;
    assert_eq!(ran_since(&api, m, "check-ignore", None), 1, "{:?}", ran_after(&api, m));
    assert!(ran_since(&api, m, "status", None) <= 2, "{:?}", ran_after(&api, m));
    let (m, woken) = (mark(&api), wakeups(&api, id));
    grow(20).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(ran_after(&api, m), Vec::<String>::new());
    assert_eq!(wakeups(&api, id), woken, "its writes never reach the loop");
    while next_change(&mut rx, Duration::from_millis(50)).await.is_some() {}
    r.write(".gitignore", "*.tmp\n");
    loop {
        change_naming(&mut rx, &wt).await;
        if paths(&file_list(&api, id, &wt, false).await).iter().any(|p| p == "app.log") {
            break;
        }
    }
    let m = mark(&api);
    grow(3).await;
    change_naming(&mut rx, &wt).await;
    assert!(ran_since(&api, m, "status", None) >= 1, "{:?}", ran_after(&api, m));
}

/// While one file streams, a save to another file is read at once.
#[tokio::test(flavor = "multi_thread")]
async fn another_path_changing_ends_the_stream_back_off() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx) = watched(&r).await;
    let wt = canonical(r.path());
    file_list(&api, id, &wt, false).await;
    let log = r.path().join("app.log");
    let mut text = String::new();
    for i in 0..6 {
        text.push_str(&format!("line {i}\n"));
        std::fs::write(&log, &text).unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    while next_change(&mut rx, Duration::from_millis(50)).await.is_some() {}
    let t0 = Instant::now();
    r.write("other.txt", "x\n");
    loop {
        change_naming(&mut rx, &wt).await;
        if paths(&file_list(&api, id, &wt, false).await).iter().any(|p| p == "other.txt") {
            break;
        }
    }
    assert!(t0.elapsed() < Duration::from_millis(1000), "{:?}", t0.elapsed());
}

/// A worktree the tab doesn't show (an agent editing and building in a linked worktree):
/// its status runs at most every `INACTIVE_INTERVAL` while its events keep coming, once more
/// when they stop, and no WIP lists (numstat) are computed for it, only its counts.
#[cfg(target_os = "linux")] // one write, one batch: inotify's timing (Windows' notifications and macOS's FSEvents batch changes differently)
#[tokio::test(flavor = "multi_thread")]
async fn a_busy_inactive_worktree_is_throttled_and_gets_counts_only() {
    // Writes further apart than `DEBOUNCE` (each its own batch, a run each unthrottled), for
    // about three intervals.
    let interval = Duration::from_millis(1500);
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx) = watched_tuned(&r, Tuning { inactive_interval: interval, ..Default::default() }).await;
    let hotfix = r.root().join("wt-hotfix");
    let m = mark(&api);
    for i in 0..15 {
        std::fs::write(hotfix.join(format!("new_{i}.txt")), "x\n").unwrap();
        tokio::time::sleep(DEBOUNCE * 2).await;
    }
    // The run after they stop reads them all.
    let added = || api.handle(id).unwrap().wip.get(&hotfix).map(|e| e.counts.added);
    while added() != Some(15) {
        next_change(&mut rx, Duration::from_secs(30)).await.expect("its runs report the files");
    }
    // At once for the first write, then each an interval after the last (half of one here:
    // a run's git starts a moment after its turn, a moment that varies).
    let starts: Vec<i64> = runs_since(&api, m, "status", Some(&hotfix)).iter().map(|e| e.started_ms).collect();
    assert!(starts.len() >= 2, "{starts:?}");
    let gaps: Vec<i64> = starts.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(gaps.iter().all(|g| *g >= interval.as_millis() as i64 / 2), "throttled: {gaps:?} ms apart");
    assert_eq!(
        ran_since(&api, m, "diff --numstat", Some(&hotfix))
            + ran_since(&api, m, "diff --numstat --cached", Some(&hotfix)),
        0,
        "no lists for it"
    );
    let g = call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
    let added = g["rows"].as_array().unwrap().iter().find_map(|r| {
        r["wip"].as_object().filter(|w| w["worktreeName"] == "wt-hotfix").map(|w| w["added"].as_u64().unwrap())
    });
    assert_eq!(added, Some(15), "the counts end right");
}

/// The worktree the graph lays out as the open one (`active`) is the responsive one.
#[tokio::test(flavor = "multi_thread")]
async fn the_graphs_active_worktree_gets_lists_at_once() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx) = watched(&r).await;
    let hotfix = r.root().join("wt-hotfix");
    let wt = canonical(&hotfix);
    call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null, "active": wt}})).await;
    std::fs::write(hotfix.join("added.txt"), "x\n").unwrap();
    let versions = change_naming(&mut rx, &wt).await;
    assert!(versions.contains_key(&wt), "the active worktree's lists are kept: {versions:?}");
}

/// An inactive worktree whose lists the UI reads (its WIP row selected) keeps them current;
/// once they go unread, they're dropped rather than recomputed.
#[tokio::test(flavor = "multi_thread")]
async fn an_inactive_worktrees_lists_are_kept_only_while_read() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx) = watched(&r).await;
    let hotfix = r.root().join("wt-hotfix");
    let wt = canonical(&hotfix);
    file_list(&api, id, &wt, false).await;
    std::fs::write(hotfix.join("one.txt"), "x\n").unwrap();
    assert!(change_naming(&mut rx, &wt).await.contains_key(&wt), "read since: recomputed");
    tokio::time::sleep(INACTIVE_INTERVAL).await;
    std::fs::write(hotfix.join("two.txt"), "x\n").unwrap();
    assert!(!change_naming(&mut rx, &wt).await.contains_key(&wt), "unread since: dropped");
    assert!(api.handle(id).unwrap().wip.lists(&hotfix).is_none());
    assert_eq!(paths(&file_list(&api, id, &wt, false).await), vec!["file_0.txt", "one.txt", "two.txt"]);
}

/// Nothing changing, nothing runs.
#[tokio::test(flavor = "multi_thread")]
async fn an_idle_watch_runs_no_git() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, _rx) = watched(&r).await;
    file_list(&api, id, &canonical(r.path()), false).await;
    let m = mark(&api);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(mark(&api), m);
}

/// Ignored build output (`target/`), in the open worktree and a linked one, runs no git.
#[tokio::test(flavor = "multi_thread")]
async fn ignored_build_output_runs_no_git() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    std::fs::write(r.path().join(".git/info/exclude"), "target/\n").unwrap();
    let hotfix = r.root().join("wt-hotfix");
    for root in [r.path().to_path_buf(), hotfix.clone()] {
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
    }
    let (api, _id, _rx) = watched(&r).await;
    let m = mark(&api);
    for i in 0..10 {
        for root in [r.path().to_path_buf(), hotfix.clone()] {
            std::fs::write(root.join(format!("target/debug/o{i}.o")), "x").unwrap();
            std::fs::write(root.join("target/.rustc_info.json"), format!("{i}")).unwrap();
            std::fs::create_dir_all(root.join(format!("target/debug/d{i}"))).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(mark(&api), m, "{:?}", ran_after(&api, m));
}

/// The UI reads both lists of a WIP row at once: one computation (from the status the
/// watch kept), so one numstat and no status.
#[cfg(target_os = "linux")]
// exact git-run counts in a time window: inotify's timing (Windows' notifications and macOS's FSEvents batch changes differently)
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_reads_of_a_worktrees_lists_share_one_computation() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, _rx) = watched(&r).await;
    let wt = canonical(r.path());
    let m = mark(&api);
    futures_util::future::join(file_list(&api, id, &wt, false), file_list(&api, id, &wt, true)).await;
    assert_eq!(ran_since(&api, m, "status", None), 0, "the watch's first status serves: {:?}", ran_after(&api, m));
    assert_eq!(ran_since(&api, m, "diff --numstat", None), 1, "{:?}", ran_after(&api, m));
}

/// A fetch moves refs only: no status and no lists.
#[cfg(target_os = "linux")]
// exact git-run counts in a time window: inotify's timing (Windows' notifications and macOS's FSEvents batch changes differently)
#[tokio::test(flavor = "multi_thread")]
async fn a_refs_only_change_runs_no_status() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx) = watched(&r).await;
    file_list(&api, id, &canonical(r.path()), false).await;
    let m = mark(&api);
    let head = r.git(&["rev-parse", "HEAD"]);
    r.git(&["update-ref", "refs/remotes/origin/fetched", head.trim()]);
    let (kinds, _) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
    assert!(kinds.contains(&ChangeKind::Refs));
    ui_refresh(&api, id, true).await;
    assert_eq!(ran_since(&api, m, "status", None), 0, "{:?}", ran_after(&api, m));
    assert_eq!(ran_since(&api, m, "diff --numstat", None), 0, "{:?}", ran_after(&api, m));
}

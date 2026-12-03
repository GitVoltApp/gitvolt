use super::*;

/// An index change says `submodules` only when it changed what the sidebar listed (a
/// gitlink unstaged in a terminal), not for an ordinary file staged.
#[tokio::test(flavor = "multi_thread")]
async fn an_index_change_says_submodules_only_for_a_gitlink() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    let (api, id, mut rx) = watched(&r).await;
    call(&api, serde_json::json!({"method": "sidebar", "params": {"repo": id}})).await;
    r.write("notes.txt", "n\n");
    r.git(&["add", "notes.txt"]);
    let (kinds, _) = next_change(&mut rx, Duration::from_secs(10)).await.expect("the stage reported");
    assert!(kinds.contains(&ChangeKind::Index) && !kinds.contains(&ChangeKind::Submodules), "{kinds:?}");
    r.git(&["rm", "-q", "--cached", "vendor/parser"]);
    let (kinds, _) = next_change(&mut rx, Duration::from_secs(10)).await.expect("the unstage reported");
    assert!(kinds.contains(&ChangeKind::Submodules), "{kinds:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn worktree_edits_emit_repo_changed_with_the_worktree() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (_api, _id, mut rx) = watched(&r).await;
    r.write("brand-new.txt", "x\n");
    let (kinds, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
    assert!(kinds.contains(&ChangeKind::Worktree), "{kinds:?}");
    assert_eq!(wts, vec![canonical(r.path())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn linked_worktree_edits_name_that_worktree() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (_api, _id, mut rx) = watched(&r).await;
    std::fs::write(r.root().join("wt-hotfix").join("added.txt"), "x\n").unwrap();
    let (_, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
    assert_eq!(wts, vec![canonical(&r.root().join("wt-hotfix"))]);
}

#[tokio::test(flavor = "multi_thread")]
async fn ref_changes_emit_refs() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (_api, _id, mut rx) = watched(&r).await;
    r.git(&["branch", "made-outside"]);
    let (kinds, _) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
    assert!(kinds.contains(&ChangeKind::Refs), "{kinds:?}");
}

/// `git add` rewrites the index and changes what status reports: `index` for that worktree.
#[tokio::test(flavor = "multi_thread")]
async fn staging_emits_index_for_the_worktree() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (_api, _id, mut rx) = watched(&r).await;
    r.git(&["add", "file_1.txt"]);
    let (kinds, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
    assert!(kinds.contains(&ChangeKind::Index), "{kinds:?}");
    assert_eq!(wts, vec![canonical(r.path())]);
}

/// Switching to a new branch at the same commit moves HEAD and adds a ref, but status is the
/// same: `head` and `refs`, and no `worktree`/`index` (nor any worktree path).
#[tokio::test(flavor = "multi_thread")]
async fn head_moves_without_status_changes_emit_head_only() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (_api, _id, mut rx) = watched(&r).await;
    r.git(&["switch", "-q", "-c", "same-commit"]);
    let (kinds, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
    assert!(kinds.contains(&ChangeKind::Head) && kinds.contains(&ChangeKind::Refs), "{kinds:?}");
    assert!(!kinds.contains(&ChangeKind::Worktree) && !kinds.contains(&ChangeKind::Index), "{kinds:?}");
    assert!(wts.is_empty(), "{wts:?}");
}

/// GitVolt's own status reads report nothing. One that refreshes the index rewrites it, but
/// its entries are as they were: the watcher runs no status for that.
#[tokio::test(flavor = "multi_thread")]
async fn own_status_reads_emit_nothing() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx) = watched(&r).await;
    for _ in 0..3 {
        call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null, "rescan": true}})).await;
    }
    let m = mark(&api);
    assert!(
        next_change(&mut rx, Duration::from_millis(1500)).await.is_none(),
        "GitVolt's own reads must not trigger events"
    );
    assert_eq!(
        ran_after(&api, m),
        Vec::<String>::new(),
        "GitVolt's own status reads must not make the watcher run git"
    );
}

/// The WIP panel's reads (`git diff`, `check-attr`, the worktree file itself) on a
/// stat-dirty tree: no event either, and no git process of the watcher's.
#[tokio::test(flavor = "multi_thread")]
async fn own_diff_reads_emit_nothing() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    // Stat-dirty but unchanged: a plain `git diff` would refresh (rewrite) the index here.
    let tracked = r.path().join("file_0.txt");
    let same = std::fs::read(&tracked).unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    std::fs::write(&tracked, &same).unwrap();
    let (api, id, mut rx) = watched(&r).await;
    let wt = canonical(r.path());
    for _ in 0..2 {
        for staged in [false, true] {
            call(&api, serde_json::json!({"method": "fileList", "params": {"repo": id, "spec": {"kind": "wip", "worktree": wt, "staged": staged}}})).await;
        }
        call(
            &api,
            serde_json::json!({"method": "diffContents", "params": {"repo": id, "path": "file_1.txt", "old": {"kind": "absent"}, "new": {"kind": "worktree", "worktree": wt}, "force": false}}),
        )
        .await;
    }
    let m = mark(&api);
    assert!(
        next_change(&mut rx, Duration::from_millis(1500)).await.is_none(),
        "GitVolt's own diff reads must not trigger events"
    );
    assert_eq!(ran_after(&api, m), Vec::<String>::new(), "GitVolt's own diff reads must not make the watcher run git");
}

/// Reads from outside (an editor, a build, git reading refs and objects): every file in the
/// worktree and the git dir opened, read and listed, over and over, and git's read-only
/// commands run. No event, no wakeup, no status run; a write after them is still reported.
#[tokio::test(flavor = "multi_thread")]
async fn reading_files_wakes_nothing() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx) = watched(&r).await;
    // The watch's first status refreshes the index (a write, so a wakeup): let it land first.
    assert!(next_change(&mut rx, Duration::from_millis(1500)).await.is_none());
    let woken = wakeups(&api, id);
    let ran = last_git(&api);
    fn read_all(dir: &Path) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            match e.file_type().unwrap().is_dir() {
                true => read_all(&e.path()),
                false => drop(std::fs::read(e.path()).unwrap()),
            }
        }
    }
    for _ in 0..20 {
        read_all(r.path());
    }
    for args in [&["log", "--oneline"][..], &["for-each-ref"], &["rev-parse", "HEAD"], &["cat-file", "-p", "HEAD"]] {
        r.git(args);
    }
    assert!(next_change(&mut rx, Duration::from_millis(1500)).await.is_none(), "reads must not trigger events");
    assert_eq!(wakeups(&api, id), woken, "reads must not even wake the watcher");
    assert_eq!(last_git(&api), ran, "no status run");
    r.write("file_0.txt", "changed\n");
    let (kinds, _) = next_change(&mut rx, Duration::from_secs(5)).await.expect("the write reported");
    assert!(kinds.contains(&ChangeKind::Worktree), "{kinds:?}");
}

/// The watcher's own status run (after a real change) must not start another: one change,
/// then silence. (Its refresh may rewrite the index, which may wake it, to no effect.)
#[tokio::test(flavor = "multi_thread")]
async fn the_watchers_own_status_run_does_not_start_another() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx) = watched(&r).await;
    r.write("brand-new.txt", "x\n");
    next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
    let after = wakeups(&api, id);
    assert!(after >= 1, "the event came from a batch");
    let m = mark(&api);
    assert!(next_change(&mut rx, Duration::from_millis(1500)).await.is_none());
    assert_eq!(ran_after(&api, m), Vec::<String>::new(), "no git after the watcher's own status run");
    assert!(wakeups(&api, id) <= after + 1, "at most its refresh's index write");
}

/// Files created later inside a new, untracked (not ignored) folder are seen: the folder is
/// watched once a status lists it.
#[tokio::test(flavor = "multi_thread")]
async fn new_files_in_an_untracked_folder_are_seen() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    r.write("newdir/first.txt", "x\n");
    // The first pass (status at watch start) lists newdir/first.txt, so newdir is watched.
    let (_api, _id, mut rx) = watched(&r).await;
    r.write("newdir/second.txt", "x\n");
    let (kinds, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
    assert!(kinds.contains(&ChangeKind::Worktree), "{kinds:?}");
    assert_eq!(wts, vec![canonical(r.path())]);
}

/// A change between the last graph build and the watch starting is still reported.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_before_the_watch_started_is_reported() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"]
        .as_u64()
        .unwrap() as u32;
    call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
    r.write("while-inactive.txt", "x\n");
    let mut rx = api.subscribe();
    call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}})).await;
    let (kinds, wts) = next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
    assert_eq!(kinds, vec![ChangeKind::Worktree, ChangeKind::Index]);
    assert_eq!(wts, vec![canonical(r.path())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn ignored_churn_emits_nothing() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    r.write(".gitignore", "build/\n");
    r.git(&["add", ".gitignore"]);
    r.git(&["commit", "-q", "-m", "ignore build"]);
    let (_api, _id, mut rx) = watched(&r).await;
    std::fs::create_dir_all(r.path().join("build")).unwrap();
    for i in 0..20 {
        std::fs::write(r.path().join("build").join(format!("out{i}.o")), "x").unwrap();
    }
    assert!(next_change(&mut rx, Duration::from_millis(1500)).await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn bursts_are_debounced() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (_api, _id, mut rx) = watched(&r).await;
    for i in 0..30 {
        r.write(&format!("burst-{i}.txt"), "x\n");
    }
    assert!(next_change(&mut rx, Duration::from_secs(5)).await.is_some());
    let mut extra = 0;
    while next_change(&mut rx, Duration::from_millis(600)).await.is_some() {
        extra += 1;
    }
    assert!(extra <= 1, "30 writes produced {} events", extra + 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn unwatch_stops_events_and_watch_is_idempotent() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx) = watched(&r).await;
    call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}})).await;
    assert_eq!(api.watched_repos(), vec![id]);
    call(&api, serde_json::json!({"method": "unwatchRepo", "params": {"repo": id}})).await;
    assert!(api.watched_repos().is_empty());
    r.write("after-unwatch.txt", "x\n");
    assert!(next_change(&mut rx, Duration::from_millis(1000)).await.is_none());
}

/// The status cache is trusted only while a watcher keeps it fresh: an unwatched repo's graph
/// always re-reads status, a watched one's reflects the change
/// the watcher saw.
#[tokio::test(flavor = "multi_thread")]
async fn graph_reuses_status_only_while_watched() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"]
        .as_u64()
        .unwrap() as u32;
    let graph = serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}});
    assert_eq!(main_added(&call(&api, graph.clone()).await), 0);
    r.write("unwatched.txt", "x\n");
    assert_eq!(main_added(&call(&api, graph.clone()).await), 1, "no watcher: status is re-read");
    call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}})).await;
    let mut rx = api.subscribe();
    r.write("watched.txt", "x\n");
    next_change(&mut rx, Duration::from_secs(5)).await.expect("an event");
    assert_eq!(main_added(&call(&api, graph).await), 2, "the watcher refreshed the cache");
}

/// Whatever a git command run outside GitVolt changes, the watched repo's WIP ends up as an
/// unwatched one reads it fresh. Each command here changes what status says while leaving
/// some of the watcher's triggers alone: a commit or `reset --soft` moves only the branch
/// HEAD names (and rewrites the index with the same entries), `update-ref` only the branch.
#[tokio::test(flavor = "multi_thread")]
async fn git_commands_run_outside_leave_the_wip_as_a_fresh_read_has_it() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (watched_api, id, _rx) = watched(&r).await;
    let fresh_api = api();
    let fresh = call(&fresh_api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"]
        .as_u64()
        .unwrap() as u32;
    let wt = canonical(r.path());
    let branch = r.git(&["symbolic-ref", "HEAD"]).trim().to_string();
    let steps: [(&str, &dyn Fn()); 9] = [
        ("add", &|| {
            r.write("staged.txt", "x\n");
            r.git(&["add", "staged.txt"]);
        }),
        ("commit", &|| drop(r.git(&["commit", "-q", "-m", "from the cli"]))),
        ("reset --soft", &|| drop(r.git(&["reset", "-q", "--soft", "HEAD~1"]))),
        ("commit again", &|| drop(r.git(&["commit", "-q", "-m", "again"]))),
        ("update-ref", &|| drop(r.git(&["update-ref", &branch, "HEAD~1"]))),
        ("reset", &|| drop(r.git(&["reset", "-q"]))),
        ("commit -a", &|| drop(r.git(&["commit", "-q", "-a", "-m", "all"]))),
        ("stash -u", &|| drop(r.git(&["stash", "push", "-q", "-u"]))),
        ("stash pop", &|| drop(r.git(&["stash", "pop", "-q"]))),
    ];
    let mut before = wip_view(&fresh_api, fresh, &wt).await;
    for (name, step) in steps {
        step();
        let want = wip_view(&fresh_api, fresh, &wt).await;
        assert_ne!(want, before, "{name}: the step changes what status says");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let got = wip_view(&watched_api, id, &wt).await;
            if got == want {
                break;
            }
            assert!(Instant::now() < deadline, "{name}: the watched WIP is stale\n got {got}\nwant {want}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        before = want;
    }
}

/// Requests run concurrently: an unwatch that lands while the watch is still being set up
/// wins, and nothing stays watched.
#[tokio::test(flavor = "multi_thread")]
async fn an_unwatch_during_setup_wins() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"]
        .as_u64()
        .unwrap() as u32;
    let mut rx = api.subscribe();
    tokio::join!(call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}})), async {
        tokio::task::yield_now().await;
        call(&api, serde_json::json!({"method": "unwatchRepo", "params": {"repo": id}})).await
    });
    assert!(api.watched_repos().is_empty());
    r.write("after-unwatch.txt", "x\n");
    assert!(next_change(&mut rx, Duration::from_millis(1000)).await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn unwatch_all_clears_every_watcher() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx) = watched(&r).await;
    assert_eq!(api.watched_repos(), vec![id]);
    api.unwatch_all();
    assert!(api.watched_repos().is_empty());
    r.write("after-unwatch-all.txt", "x\n");
    assert!(next_change(&mut rx, Duration::from_millis(1000)).await.is_none(), "unwatch_all stops the events too");
}

/// `unwatchAll` (the UI's startup reset) stops every repo's watcher, and is a no-op with none.
#[tokio::test(flavor = "multi_thread")]
async fn unwatch_all_request_stops_every_watcher() {
    let (a, b) = (TestRepo::new(), TestRepo::new());
    fixtures::basic(&a);
    fixtures::basic(&b);
    let (api, first, mut rx) = watched(&a).await;
    let second = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": b.path()}})).await["id"]
        .as_u64()
        .unwrap() as u32;
    call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": second}})).await;
    assert_eq!(api.watched_repos(), vec![first, second]);
    assert!(call(&api, serde_json::json!({"method": "unwatchAll"})).await.is_null());
    assert!(api.watched_repos().is_empty());
    a.write("after-unwatch-all.txt", "x\n");
    b.write("after-unwatch-all.txt", "x\n");
    assert!(next_change(&mut rx, Duration::from_millis(1000)).await.is_none(), "no watcher reports a change");
    assert!(call(&api, serde_json::json!({"method": "unwatchAll"})).await.is_null(), "nothing watched: still null");
}

/// `MAX_WAIT`: events that keep coming (every 100 ms, under the debounce) are cut into a
/// batch 1 s after the first.
#[tokio::test(start_paused = true)]
async fn steady_events_are_batched_at_max_wait() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let feeder = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if tx.send(notify::Event::new(EventKind::Any)).is_err() {
                return;
            }
        }
    });
    let start = Instant::now();
    let events =
        gather((notify::Event::new(EventKind::Any), Instant::now()), &mut rx, &CancellationToken::new(), |_| false)
            .await
            .unwrap();
    let took = start.elapsed();
    assert!(took >= MAX_WAIT && took < MAX_WAIT + Duration::from_millis(100), "{took:?}");
    assert!(events.len() >= 10, "{}", events.len());
    feeder.abort();
    // A single event: the batch closes after one quiet debounce.
    let (tx, mut rx) = mpsc::unbounded_channel::<notify::Event>();
    let start = Instant::now();
    gather((notify::Event::new(EventKind::Any), Instant::now()), &mut rx, &CancellationToken::new(), |_| false)
        .await
        .unwrap();
    assert_eq!(start.elapsed(), DEBOUNCE);
    drop(tx);
}

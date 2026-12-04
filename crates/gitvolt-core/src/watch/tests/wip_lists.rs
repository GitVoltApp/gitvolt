use super::*;

/// The index's entries (path, mode, blob, stage): what no read may change (a refresh
/// rewrites only their stat info).
fn index_state(r: &TestRepo) -> String {
    r.git(&["ls-files", "-s"])
}

/// Once watched, the WIP lists come from the watcher's cache (no git process, and a
/// version the UI may hold), and are recomputed when the worktree changes: the event carries
/// the new version, the next read has it and the new file, and the index's entries never change.
#[tokio::test(flavor = "multi_thread")]
async fn the_watcher_keeps_the_wip_lists_and_refreshes_them_on_change() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let index = index_state(&r);
    let (api, id, mut rx) = watched(&r).await;
    let wt = canonical(r.path());
    // The first read (the UI's read-ahead) computes and keeps them; the next ones are served.
    file_list(&api, id, &wt, false).await;
    let before = last_git(&api);
    let unstaged = file_list(&api, id, &wt, false).await;
    let staged = file_list(&api, id, &wt, true).await;
    assert_eq!(last_git(&api), before, "served from the kept lists: no git process");
    assert_eq!(paths(&unstaged), vec!["file_1.txt"]);
    assert!(paths(&staged).is_empty());
    let v1 = unstaged["version"].as_str().expect("a version").to_string();
    assert_eq!(staged["version"], unstaged["version"], "both lists share their version");

    r.write("brand-new.txt", "a\nb\n");
    let versions = change_naming(&mut rx, &wt).await;
    let v2 = versions.get(&wt).expect("the event carries the lists' version").clone();
    assert_ne!(v1, v2);
    let before = last_git(&api);
    let unstaged = file_list(&api, id, &wt, false).await;
    assert_eq!(last_git(&api), before, "refreshed before the event: still no git process");
    assert_eq!(paths(&unstaged), vec!["brand-new.txt", "file_1.txt"]);
    assert_eq!(unstaged["version"], v2.as_str());
    assert_eq!(index_state(&r), index, "the watcher's lists never change the index's entries");
}

/// A repository a tab let go of, opened again under its id (`repo_holds.rs`), is watched
/// afresh: a late `watchRepo` from the closed tab left no watcher to stand in for the new
/// handle's, so its WIP lists are the watcher's again and its graph shows the change.
#[tokio::test(flavor = "multi_thread")]
async fn a_repository_opened_again_after_it_was_let_go_is_watched_afresh() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let open = serde_json::json!({"method": "openRepo", "params": {"path": r.path()}});
    let id = call(&api, open.clone()).await["id"].as_u64().unwrap() as u32;
    let graph = serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}});
    let watch = serde_json::json!({"method": "watchRepo", "params": {"repo": id}});
    call(&api, serde_json::json!({"method": "holdRepo", "params": {"holder": "t1", "repo": id}})).await;
    call(&api, graph.clone()).await;
    call(&api, watch.clone()).await;
    call(&api, serde_json::json!({"method": "releaseRepo", "params": {"holder": "t1"}})).await;
    call(&api, watch.clone()).await; // late, from the closed tab
    assert!(api.watched_repos().is_empty());

    assert_eq!(call(&api, open).await["id"].as_u64(), Some(id as u64), "the same id");
    call(&api, serde_json::json!({"method": "holdRepo", "params": {"holder": "t2", "repo": id}})).await;
    assert_eq!(main_added(&call(&api, graph.clone()).await), 0);
    call(&api, watch).await;
    assert!(api.status_is_watched(id));
    let wt = canonical(r.path());
    let mut rx = api.subscribe();
    r.write("after.txt", "x\n");
    change_naming(&mut rx, &wt).await;
    file_list(&api, id, &wt, false).await;
    let before = last_git(&api);
    let unstaged = file_list(&api, id, &wt, false).await;
    assert_eq!(last_git(&api), before, "served from the watcher's lists");
    assert!(unstaged.get("version").is_some(), "kept by this handle's watcher");
    assert_eq!(paths(&unstaged), vec!["after.txt", "file_1.txt"]);
    assert_eq!(main_added(&call(&api, graph).await), 1, "the graph shows it");
}

/// Writing again to a file that's already modified leaves status alone but changes its line
/// counts: the lists are recomputed and reported.
#[tokio::test(flavor = "multi_thread")]
async fn rewriting_a_modified_file_refreshes_its_counts() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx) = watched(&r).await;
    let wt = canonical(r.path());
    let count = |l: &serde_json::Value| l["files"][0]["additions"].as_u64().unwrap();
    let first = file_list(&api, id, &wt, false).await;
    r.write("file_1.txt", "main change\nmore\nand more\n");
    let versions = change_naming(&mut rx, &wt).await;
    let next = file_list(&api, id, &wt, false).await;
    assert_eq!(next["version"].as_str(), versions.get(&wt).map(String::as_str));
    assert!(count(&next) > count(&first), "{first} → {next}");
}

/// A stat-dirty but unchanged tracked file (mtime bumped) while watched: no event, never
/// listed, and the index's entries untouched (only their stat info is refreshed).
#[tokio::test(flavor = "multi_thread")]
async fn a_stat_dirty_file_is_not_listed_by_the_kept_lists() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx) = watched(&r).await;
    let index = index_state(&r);
    let wt = canonical(r.path());
    let f = std::fs::File::options().write(true).open(r.path().join("file_0.txt")).unwrap();
    f.set_modified(f.metadata().unwrap().modified().unwrap() + Duration::from_secs(120)).unwrap();
    r.write("other.txt", "x\n"); // a real change, so a refresh certainly runs
    change_naming(&mut rx, &wt).await;
    let unstaged = file_list(&api, id, &wt, false).await;
    assert_eq!(paths(&unstaged), vec!["file_1.txt", "other.txt"]);
    assert_eq!(index_state(&r), index);
}

/// Linked worktrees' lists are kept too.
#[tokio::test(flavor = "multi_thread")]
async fn linked_worktree_lists_are_kept_while_watched() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, _rx) = watched(&r).await;
    let wt = canonical(&r.root().join("wt-hotfix"));
    let first = file_list(&api, id, &wt, false).await;
    assert!(first["version"].is_string(), "a watched worktree's lists are kept from the first read");
    let before = last_git(&api);
    let list = file_list(&api, id, &wt, false).await;
    assert_eq!(last_git(&api), before);
    assert_eq!(paths(&list), vec!["file_0.txt"]);
    assert_eq!(list["version"], first["version"]);
}

/// An edit in a linked worktree: a new version for it, in the event and the next read.
#[tokio::test(flavor = "multi_thread")]
async fn a_linked_worktree_edit_bumps_its_version() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, mut rx) = watched(&r).await;
    let dir = r.root().join("wt-hotfix");
    let wt = canonical(&dir);
    let v1 = file_list(&api, id, &wt, false).await["version"].as_str().unwrap().to_string();
    std::fs::write(dir.join("added.txt"), "x\n").unwrap();
    let versions = change_naming(&mut rx, &wt).await;
    let v2 = versions.get(&wt).expect("the linked worktree's new version").clone();
    assert_ne!(v1, v2);
    let before = last_git(&api);
    let list = file_list(&api, id, &wt, false).await;
    assert_eq!(last_git(&api), before);
    assert_eq!(list["version"], v2.as_str());
    assert_eq!(paths(&list), vec!["added.txt", "file_0.txt"]);
}

/// `ready` doesn't wait for any worktree's file lists (numstat on a big repo): they're
/// computed on the first read, or by the watcher once a worktree changes.
#[tokio::test(flavor = "multi_thread")]
async fn ready_does_not_wait_for_the_wip_lists() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, _rx) = watched(&r).await;
    let h = api.handle(id).unwrap();
    assert!(h.wip.lists(r.path()).is_none() && h.wip.lists(&r.root().join("wt-hotfix")).is_none());
}

/// The lists can't be recomputed after a write to a file status already lists (so status,
/// and the digest the old lists match, didn't change): they're dropped and the worktree is
/// reported, never served stale.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_relist_drops_the_lists_and_reports_the_worktree() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let fail = Arc::new(AtomicBool::new(false));
    let (api, id, mut rx) = watched_tuned(&r, Tuning { fail_lists: Some(fail.clone()), ..Default::default() }).await;
    let wt = canonical(r.path());
    let first = file_list(&api, id, &wt, false).await;
    assert!(first["version"].is_string());
    fail.store(true, Ordering::SeqCst);
    r.write("file_1.txt", "main change\nmore\nand more\n");
    let versions = change_naming(&mut rx, &wt).await;
    assert!(!versions.contains_key(&wt), "no lists kept, so no version: {versions:?}");
    assert!(api.handle(id).unwrap().wip.lists(r.path()).is_none(), "the stale lists are dropped");
    let next = file_list(&api, id, &wt, false).await;
    assert!(
        next["files"][0]["additions"].as_u64().unwrap() > first["files"][0]["additions"].as_u64().unwrap(),
        "read anew: {next}"
    );
}

/// Unwatched, or watched but degraded: the lists are read on request, with no version (the
/// UI must not hold them).
#[tokio::test(flavor = "multi_thread")]
async fn unwatched_or_degraded_lists_are_read_on_request_without_a_version() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (api, id, _rx) = watched(&r).await;
    let wt = canonical(r.path());
    call(&api, serde_json::json!({"method": "unwatchRepo", "params": {"repo": id}})).await;
    let before = last_git(&api);
    let list = file_list(&api, id, &wt, false).await;
    assert_ne!(last_git(&api), before, "read on request");
    assert_eq!(paths(&list), vec!["file_1.txt"]);
    assert!(list.get("version").is_none());

    let (api, id, _rx) = watched_tuned(&r, Tuning { max_watches: Some(3), ..Default::default() }).await;
    let list = file_list(&api, id, &wt, false).await;
    assert_eq!(paths(&list), vec!["file_1.txt"]);
    assert!(list.get("version").is_none(), "degraded: no version");
}

/// A worktree whose new untracked folders don't all fit the flat-watch cap stops being cached:
/// it's reported changed, with no version, so the UI drops what it held. The other worktree
/// stays cached.
#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_past_the_cap_is_reported_and_no_longer_cached() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let roots = [canonical(r.path()), canonical(&r.root().join("wt-hotfix"))];
    let cap = {
        let api = api();
        let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"]
            .as_u64()
            .unwrap() as u32;
        let spec = api.watch_spec(id, &api.handle(id).unwrap()).await.unwrap();
        plan(&spec.common_dir, &spec.worktrees).flat.len() + 2
    };
    let (api, id, mut rx) = watched_tuned(&r, Tuning { max_flat: cap, ..Default::default() }).await;
    let wip = api.handle(id).unwrap().wip.clone();
    assert!(roots.iter().all(|r| wip.covered(Path::new(r))));
    for i in 0..5 {
        r.write(&format!("new{i}/x.txt"), "x\n");
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(AppEvent::RepoChanged { worktrees, versions, .. }) = rx.recv().await
                && worktrees == [roots[0].clone()]
                && versions.is_empty()
            {
                return;
            }
        }
    })
    .await
    .expect("the worktree reported, with no version");
    // The report may be the read's own (it found no lists to keep): the coverage goes just after.
    for _ in 0..100 {
        if !wip.covered(Path::new(&roots[0])) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(api.status_is_watched(id));
    assert!(!wip.covered(Path::new(&roots[0])) && wip.covered(Path::new(&roots[1])));
}

/// A worktree being removed (`git worktree remove` deletes its `.git` first) changes while
/// its directory is still there: it's skipped quietly, with no WARN (a `git diff --cached`
/// run there failed with "unknown option `cached'"), and the other worktrees still refresh.
/// On the test's own thread, so the WARNs it logs are the ones captured.
#[tokio::test]
async fn a_worktree_losing_its_git_file_is_skipped_without_a_warning() {
    #[derive(Clone, Default)]
    struct Buf(Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let buf = Buf::default();
    let out = buf.clone();
    let sub = tracing_subscriber::fmt()
        .with_writer(move || out.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .finish();
    let _guard = tracing::subscriber::set_default(sub);
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (_api, _id, mut rx) = watched(&r).await;
    let hotfix = r.root().join("wt-hotfix");
    std::fs::remove_file(hotfix.join(".git")).unwrap();
    std::fs::write(hotfix.join("late.txt"), "x\n").unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    r.write("brand_new.txt", "new\n");
    change_naming(&mut rx, &canonical(r.path())).await;
    let text = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(!text.contains("WARN"), "{text}");
}

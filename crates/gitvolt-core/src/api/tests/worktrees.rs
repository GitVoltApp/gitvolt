use super::*;

// --- one handle per repository ---
/// A linked worktree's tab reuses the repository's handle (it
/// used to be one handle per worktree).
#[tokio::test]
async fn every_worktree_of_a_repository_opens_one_handle() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let linked = r.root().join("wt-hotfix");
    let first = api.dispatch(req(serde_json::json!({"method": "openRepo", "params": {"path": linked}}))).await.unwrap();
    let main = open(&api, &r).await;
    assert_eq!(first["id"].as_u64().unwrap(), main, "one handle, whichever worktree opened first");
    assert_eq!(
        first["path"].as_str().unwrap(),
        crate::platform::fs::canonicalize(r.path()).unwrap().display().to_string(),
        "the handle's path is the main worktree"
    );
    assert_eq!(
        first["worktree"].as_str().unwrap(),
        crate::platform::fs::canonicalize(&linked).unwrap().display().to_string(),
        "and the summary names the one opened"
    );
    let again =
        api.dispatch(req(serde_json::json!({"method": "openRepo", "params": {"path": r.path()}}))).await.unwrap();
    assert_eq!(
        again["worktree"].as_str().unwrap(),
        crate::platform::fs::canonicalize(r.path()).unwrap().display().to_string()
    );
    // The queue is the repository's, and its one id hears about it (queueChanged per open id).
    let h = api.handle(main as u32).unwrap();
    let mut rx = api.subscribe();
    let w = api.repo_writes(&h);
    let ticket = w.queue.enqueue("commit \"x\"", crate::events::OpKind::Commit, 1);
    let mut ids = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let AppEvent::QueueChanged { repo, .. } = ev {
            ids.push(repo);
        }
    }
    assert_eq!(ids, [main as u32]);
    drop(ticket);
}

/// A submodule's git dir is the superproject's `.git/modules/…`, where `git worktree list` names the git dir itself as
/// the main worktree: opened, it's its checkout, and its graph reads with the checkout as the active worktree.
#[tokio::test]
async fn a_submodule_opens_as_its_checkout_and_reads_its_graph() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    let sub = crate::platform::fs::canonicalize(r.path().join("vendor/parser")).unwrap();
    let api = api();
    let s = api.open_repo(sub.to_str().unwrap()).await.unwrap();
    assert_eq!(s.path, sub.display().to_string(), "its checkout, not its git dir");
    assert_eq!(s.worktree, sub.display().to_string());
    let graph = api.graph_payload(s.id, Some(50), None, None, Some(s.worktree.clone()), None, true).await;
    assert!(graph.is_ok(), "{:?}", graph.err().map(|e| e.message));
}

#[tokio::test]
async fn the_graph_lays_out_the_active_worktree_as_the_open_one() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = open(&api, &r).await;
    let linked = crate::platform::fs::canonicalize(r.root().join("wt-hotfix")).unwrap().display().to_string();
    let main = crate::platform::fs::canonicalize(r.path()).unwrap().display().to_string();
    let g = api
        .dispatch(req(serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null, "active": linked}})))
        .await
        .unwrap();
    assert_eq!(g["head"]["branch"], "refs/heads/hotfix");
    assert_eq!(g["openWorktree"].as_str(), Some(linked.as_str()));
    assert_eq!(
        g["rows"][0]["wip"]["worktreePath"].as_str(),
        Some(linked.as_str()),
        "the active worktree's WIP is row 0"
    );
    let wts = g["worktrees"].as_array().unwrap();
    assert_eq!(wts.len(), 2);
    let m = wts.iter().find(|w| w["isMain"] == true).unwrap();
    assert_eq!((m["path"].as_str(), m["branch"].as_str()), (Some(main.as_str()), Some("refs/heads/main")));
    let labels = g["labels"].as_array().unwrap();
    let label = |n: &str| labels.iter().find(|l| l["name"] == n).unwrap().clone();
    assert_eq!(label("hotfix")["checkedOut"].as_str(), Some(linked.as_str()));
    assert_eq!(label("main")["checkedOut"].as_str(), Some(main.as_str()));
    assert_eq!(label("hotfix")["isHead"], true);
    assert!(label("feature/login")["checkedOut"].is_null());
    let plain =
        api.dispatch(req(serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}}))).await.unwrap();
    assert_eq!(plain["head"]["branch"], "refs/heads/main", "without `active`: the handle's (main) worktree");
    let bad = api
        .dispatch(req(
            serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null, "active": "/nonexistent"}}),
        ))
        .await;
    assert_eq!(bad.unwrap_err().kind, GbErrorKind::InvalidInput);
    let outside = tempfile::tempdir().unwrap();
    let bad = api
        .dispatch(req(
            serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null, "active": outside.path()}}),
        ))
        .await;
    assert_eq!(bad.unwrap_err().kind, GbErrorKind::InvalidInput, "an existing folder that isn't one of its worktrees");
}

#[tokio::test]
async fn only_the_shown_tabs_read_or_show_sets_the_watchers_active_worktree() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = open(&api, &r).await as u32;
    let linked = crate::platform::fs::canonicalize(r.root().join("wt-hotfix")).unwrap();
    let main = crate::platform::fs::canonicalize(r.path()).unwrap();
    let active = || api.handle(id).unwrap().wip.active().map(|p| crate::platform::fs::canonicalize(p).unwrap());
    let read = |wt: &std::path::Path, shown| {
        api.graph_payload(id, Some(50), None, None, Some(wt.display().to_string()), None, shown)
    };
    read(&main, true).await.unwrap();
    assert_eq!(active(), Some(main.clone()));
    let g = read(&linked, false).await.unwrap();
    assert_eq!(g.head.branch.as_deref(), Some("refs/heads/hotfix"), "laid out as the background tab's worktree");
    assert_eq!(active(), Some(main.clone()), "a background tab's read leaves the shown worktree be");
    api.show_worktree(id, &linked.display().to_string());
    assert_eq!(active(), Some(linked));
}

#[tokio::test]
async fn the_sidebar_names_every_branchs_worktree_and_locked_worktrees() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    r.git(&["worktree", "lock", r.root().join("wt-hotfix").to_str().unwrap()]);
    let api = api();
    let id = open(&api, &r).await;
    let s = api.dispatch(req(serde_json::json!({"method": "sidebar", "params": {"repo": id}}))).await.unwrap();
    let local = |n: &str| s["locals"].as_array().unwrap().iter().find(|b| b["name"] == n).unwrap().clone();
    assert_eq!(
        local("main")["checkedOut"].as_str(),
        Some(crate::platform::fs::canonicalize(r.path()).unwrap().display().to_string().as_str())
    );
    assert!(local("hotfix")["checkedOut"].as_str().unwrap().ends_with("wt-hotfix"));
    let wt = s["worktrees"].as_array().unwrap().iter().find(|w| w["isMain"] == false).unwrap().clone();
    assert_eq!(wt["locked"], true);
}

/// Counted per handle (`snapshot::walks`): a global count would see the walks of the tests
/// running in parallel.
#[tokio::test]
async fn a_second_graph_over_unmoved_refs_reuses_the_walk() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = open(&api, &r).await;
    let h = api.handle(id as u32).unwrap();
    let graph = |active: Option<String>| {
        req(serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null, "active": active}}))
    };
    api.dispatch(graph(None)).await.unwrap();
    let walks = crate::snapshot::walks(&h.walk);
    assert_eq!(walks, 1);
    let linked = crate::platform::fs::canonicalize(r.root().join("wt-hotfix")).unwrap().display().to_string();
    api.dispatch(graph(Some(linked))).await.unwrap();
    assert_eq!(crate::snapshot::walks(&h.walk), walks, "the switch's relayout didn't walk");
    r.commit("moves main");
    let g = api.dispatch(graph(None)).await.unwrap();
    assert!(crate::snapshot::walks(&h.walk) > walks, "moved refs walk again");
    assert_eq!(g["rows"].as_array().unwrap().iter().filter(|row| row["summary"] == "moves main").count(), 1);
}

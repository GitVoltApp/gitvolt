use crate::api::Api;
use crate::write::test_support::{api, call, repo};
use serde_json::json;
use std::sync::{Arc, Mutex};

async fn open(api: &Api, dir: &std::path::Path) -> u32 {
    let s = call(api, "openRepo", json!({ "path": dir.display().to_string() })).await.unwrap();
    s["id"].as_u64().unwrap() as u32
}

async fn hold(api: &Api, holder: &str, repo: u32) {
    call(api, "holdRepo", json!({ "holder": holder, "repo": repo })).await.unwrap();
}

async fn release(api: &Api, holder: &str) {
    call(api, "releaseRepo", json!({ "holder": holder })).await.unwrap();
}

fn is_open(api: &Api, id: u32) -> bool {
    api.repos.lock().unwrap().contains_key(&id)
}

#[tokio::test]
async fn the_last_tab_to_let_go_takes_the_handle_and_a_reopen_keeps_the_id() {
    let r = repo();
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, r.path()).await;
    hold(&api, "t1", id).await;
    hold(&api, "t2", id).await; // a second tab on the same repository (another worktree)
    release(&api, "t1").await;
    assert!(is_open(&api, id), "another tab still holds it");
    release(&api, "t2").await;
    assert!(!is_open(&api, id), "nobody holds it");
    assert_eq!(open(&api, r.path()).await, id);
    assert!(is_open(&api, id));
}

#[tokio::test]
async fn a_request_for_an_id_let_go_opens_it_again() {
    let r = repo();
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, r.path()).await;
    hold(&api, "t1", id).await;
    release(&api, "t1").await;
    assert!(!is_open(&api, id));
    // A late request nobody holds it for (a Compare's cleanup after its tab closed):
    // answered, and the handle goes with it.
    call(&api, "queueState", json!({ "repo": id })).await.unwrap();
    assert!(!is_open(&api, id));
    // A tab that holds it again (its open raced another tab's close): kept.
    hold(&api, "t2", id).await;
    call(&api, "queueState", json!({ "repo": id })).await.unwrap();
    assert!(is_open(&api, id));
    // An id this session never opened is still an error.
    assert!(call(&api, "queueState", json!({ "repo": id + 100 })).await.is_err());
}

#[tokio::test]
async fn a_tab_moved_to_another_repository_lets_go_of_the_first() {
    let (a, b) = (repo(), repo());
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let (ia, ib) = (open(&api, a.path()).await, open(&api, b.path()).await);
    assert_ne!(ia, ib);
    hold(&api, "t1", ia).await;
    hold(&api, "t1", ia).await; // held again by the same tab: still one holder
    assert_eq!(api.holds.holders_of(ia), 1);
    hold(&api, "t1", ib).await;
    assert!(!is_open(&api, ia));
    assert!(is_open(&api, ib));
    release(&api, "nobody").await; // a tab that held nothing
    assert!(is_open(&api, ib));
}

/// A tab letting go while a request reopens its repository (`revive`'s open is slow): the
/// handle isn't kept for nobody.
#[tokio::test]
async fn a_tab_letting_go_during_a_revive_leaves_no_handle() {
    let r = repo();
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, r.path()).await;
    hold(&api, "t1", id).await;
    release(&api, "t1").await;
    hold(&api, "t2", id).await; // a tab whose open raced the close: the next request revives it
    *api.holds.during_open.lock().unwrap() = Some(Box::new(|api: &Api| api.release_repo("t2")));
    call(&api, "queueState", json!({ "repo": id })).await.unwrap();
    assert!(api.holds.during_open.lock().unwrap().is_none(), "the tab let go during the open");
    assert!(!is_open(&api, id), "nobody holds it any more");
}

/// A late `watchRepo` from a tab that closed (an unheld revive) starts nothing: nothing would
/// stop it, and it would feed a cache the next open of the repository doesn't have.
#[tokio::test]
async fn a_watch_for_a_repository_let_go_starts_no_watcher() {
    let r = repo();
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, r.path()).await;
    hold(&api, "t1", id).await;
    release(&api, "t1").await;
    call(&api, "watchRepo", json!({ "repo": id })).await.unwrap();
    assert!(api.watched_repos().is_empty());
    assert!(!is_open(&api, id));
}

/// Two requests reviving one held id at once (each opens it): one handle is kept, and both
/// get it.
#[tokio::test]
async fn two_revives_at_once_keep_one_handle() {
    let r = repo();
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, r.path()).await;
    hold(&api, "t1", id).await;
    release(&api, "t1").await;
    hold(&api, "t2", id).await;
    let theirs = Arc::new(Mutex::new(None));
    let slot = theirs.clone();
    *api.holds.during_open.lock().unwrap() = Some(Box::new(move |api: &Api| *slot.lock().unwrap() = api.revive(id)));
    let mine = api.revive(id).unwrap().unwrap();
    let theirs = theirs.lock().unwrap().take().unwrap().unwrap();
    let kept = api.repos.lock().unwrap()[&id].clone();
    assert!(Arc::ptr_eq(&mine, &kept) && Arc::ptr_eq(&theirs, &kept));
}

/// A reopen (a config change) of a handle let go since, and opened again, doesn't replace
/// the newer handle with one built from the old handle's caches.
#[tokio::test]
async fn a_reopen_of_a_handle_let_go_keeps_the_newer_one() {
    let r = repo();
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, r.path()).await;
    hold(&api, "t1", id).await;
    let old = api.handle(id).unwrap();
    release(&api, "t1").await;
    assert_eq!(open(&api, r.path()).await, id);
    hold(&api, "t2", id).await;
    let newer = api.repos.lock().unwrap()[&id].clone();
    api.reopen(id, &old).unwrap();
    assert!(Arc::ptr_eq(&api.repos.lock().unwrap()[&id], &newer));
    // The current handle's reopen still replaces it, caches kept.
    let fresh = api.reopen(id, &newer).unwrap();
    let now = api.repos.lock().unwrap()[&id].clone();
    assert!(Arc::ptr_eq(&now, &fresh) && Arc::ptr_eq(&now.wip, &newer.wip));
}

/// The UI's startup reset: a reloaded page's tabs are new, so every hold goes, and with it
/// every handle (and watcher); the ids stay, and the tabs hold them again.
#[tokio::test]
async fn release_all_lets_go_of_every_repository() {
    let (a, b) = (repo(), repo());
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let (ia, ib) = (open(&api, a.path()).await, open(&api, b.path()).await);
    hold(&api, "t1", ia).await; // b: opened, never held
    call(&api, "watchRepo", json!({ "repo": ia })).await.unwrap();
    api.dispatch(crate::api::Request::ReleaseAll).await.unwrap();
    assert_eq!(api.holds.holders_of(ia), 0);
    assert!(!is_open(&api, ia) && !is_open(&api, ib));
    assert!(api.watched_repos().is_empty());
    assert_eq!(open(&api, a.path()).await, ia);
    hold(&api, "t1", ia).await;
    assert!(is_open(&api, ia));
}

/// Letting go of a repository frees its remote tags and its idle write queue; one still in
/// use stays. Back (reopened, or revived for a tab), its queue announces to its id again.
#[tokio::test]
async fn letting_go_frees_the_repository_s_tags_and_idle_write_queue() {
    let r = repo();
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, r.path()).await;
    hold(&api, "t1", id).await;
    let cd = api.handle(id).unwrap().common_dir.clone();
    let _ = api.known_remote_tags(&api.handle(id).unwrap());
    assert!(api.write_locks.lock().unwrap().contains_key(&cd) && api.remote_tags.len() == 1);
    release(&api, "t1").await;
    assert!(!api.write_locks.lock().unwrap().contains_key(&cd), "idle: gone");
    assert_eq!(api.remote_tags.len(), 0);
    // Reopened: a queue that announces to the id.
    assert_eq!(open(&api, r.path()).await, id);
    hold(&api, "t1", id).await;
    assert_eq!(api.writes_for(&cd).ids(), [id]);
    // A queue someone still holds (a write running) stays.
    let running = api.writes_for(&cd);
    release(&api, "t1").await;
    assert!(Arc::ptr_eq(&api.writes_for(&cd), &running), "in use: kept");
    drop(running);
    // A tab holding the id again, then a request: the revived handle's queue knows the id.
    api.write_locks.lock().unwrap().clear();
    hold(&api, "t2", id).await;
    api.handle(id).unwrap();
    assert!(is_open(&api, id));
    assert_eq!(api.writes_for(&cd).ids(), [id]);
}

#[tokio::test]
async fn letting_go_stops_the_repository_s_watcher() {
    let r = repo();
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, r.path()).await;
    hold(&api, "t1", id).await;
    call(&api, "watchRepo", json!({ "repo": id })).await.unwrap();
    assert_eq!(api.watched_repos(), vec![id]);
    release(&api, "t1").await;
    assert!(api.watched_repos().is_empty());
}

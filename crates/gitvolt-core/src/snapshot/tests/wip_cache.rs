use super::*;

#[tokio::test]
async fn wip_cache_is_reused_unless_rescanning() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let cache = Arc::new(WipCache::default());
    let opts = || BuildOptions { wip_cache: Some(cache.clone()), ..Default::default() };
    let g = build(&r, opts()).await;
    let main_wip = |g: &GraphPayload| {
        g.rows.iter().find_map(|row| row.wip.as_ref().filter(|w| w.worktree_name.is_none()).cloned()).unwrap()
    };
    assert_eq!(main_wip(&g).modified, 1);
    r.write("brand-new.txt", "x\n");
    let g = build(&r, opts()).await;
    assert_eq!(main_wip(&g).added, 0, "cached counts are reused");
    let g = build(&r, BuildOptions { wip_cache: Some(cache.clone()), rescan: true, ..Default::default() }).await;
    assert_eq!(main_wip(&g).added, 1, "rescan refreshes");
}

/// `git worktree add` writes the checkout before its index: a status then reads every file as
/// deleted and untracked, so the worktree has no counts (and none are cached) until the index
/// exists.
#[tokio::test]
async fn a_worktree_being_checked_out_has_no_counts_until_its_index_exists() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let wt = r.root().join("wt-hotfix");
    let git_dir = r.path().join(".git/worktrees/wt-hotfix");
    let index = git_dir.join("index");
    let aside = git_dir.join("index.aside");
    let wt_wip = |g: &GraphPayload| {
        g.rows.iter().find_map(|row| row.wip.as_ref().filter(|w| w.worktree_name.is_some()).cloned())
    };
    let cache = Arc::new(WipCache::default());
    let opts = || BuildOptions { wip_cache: Some(cache.clone()), rescan: true, ..Default::default() };

    std::fs::rename(&index, &aside).unwrap();
    assert!(crate::status::checkout_pending(&wt));
    assert!(wt_wip(&build(&r, opts()).await).is_none(), "no index yet: no bogus counts");
    assert!(cache.get(&wt).is_none(), "and nothing cached");

    std::fs::rename(&aside, &index).unwrap();
    std::fs::write(git_dir.join("index.lock"), "").unwrap();
    assert!(wt_wip(&build(&r, opts()).await).is_none(), "index.lock held, nothing cached yet");
    std::fs::remove_file(git_dir.join("index.lock")).unwrap();
    assert_eq!(wt_wip(&build(&r, opts()).await).expect("index exists").modified, 1);
    std::fs::write(git_dir.join("index.lock"), "").unwrap();
    std::fs::write(wt.join("extra.txt"), "x\n").unwrap();
    let w = wt_wip(&build(&r, opts()).await).expect("index.lock held, counts cached");
    assert_eq!((w.modified, w.added), (1, 0), "the cached counts stay");
    std::fs::remove_file(git_dir.join("index.lock")).unwrap();

    assert!(!crate::status::checkout_pending(&wt));
    let w = wt_wip(&build(&r, opts()).await).expect("index exists");
    assert_eq!((w.modified, w.added, w.deleted), (1, 1, 0));
}

#[test]
fn wip_cache_put_returns_the_previous_entry() {
    let c = WipCache::default();
    let dir = tempfile::tempdir().unwrap();
    let e = WipEntry::from_raw(b"1 .M N... 100644 100644 100644 a b f\0");
    assert_eq!(c.put(dir.path(), c.stamp(), e), None);
    assert_eq!(c.put(dir.path(), c.stamp(), e), Some(e));
    let clean = WipEntry::from_raw(b"");
    assert_eq!(c.put(dir.path(), c.stamp(), clean), Some(e));
    assert_eq!(c.get(dir.path()).unwrap().counts, WipCounts::default());
}

/// Two writers (a graph build and the watcher): a status read that started earlier never
/// replaces one that started later, whichever finishes last.
#[test]
fn an_older_status_read_never_replaces_a_newer_one() {
    let c = WipCache::default();
    let dir = tempfile::tempdir().unwrap();
    let (older, newer) = (c.stamp(), c.stamp());
    let (old, new) = (WipEntry::from_raw(b"? a\0"), WipEntry::from_raw(b""));
    c.put(dir.path(), newer, new);
    assert_eq!(c.put(dir.path(), older, old), Some(new), "the stale put reports what stays");
    assert_eq!(c.get(dir.path()), Some(new));
}

/// A watched-only cache (a repo handle's) reuses an entry only for a worktree its watcher
/// covers, and only while that watcher's coverage stands.
/// Kept lists stand in for a `fileList` only while covered and computed from the status
/// held now; uncovering drops them.
#[test]
fn kept_wip_lists_are_fresh_only_while_covered_and_current() {
    let c = WipCache::watched_only();
    let a = tempfile::tempdir().unwrap();
    let root = crate::platform::fs::canonicalize(a.path()).unwrap();
    let empty = || FileListPayload { files: vec![], added: 0, deleted: 0, version: None };
    let e = WipEntry::from_raw(b"? a\0");
    c.put(&root, c.stamp(), e);
    c.put_lists(&root, WipLists::new(1, e.digest, empty(), empty()));
    assert!(c.fresh_lists(&root).is_none(), "not covered");
    c.cover(1, HashSet::from([root.clone()]));
    let l = c.fresh_lists(&root).expect("covered and current");
    assert_eq!(l.staged.version.as_deref(), Some(l.version.as_str()));
    c.put(&root, c.stamp(), WipEntry::from_raw(b""));
    assert!(c.fresh_lists(&root).is_none(), "computed from an older status");
    c.put(&root, c.stamp(), e);
    assert!(c.fresh_lists(&root).is_some());
    c.uncover(1);
    assert!(c.fresh_lists(&root).is_none() && c.lists(&root).is_none(), "dropped with the coverage");
}

#[test]
fn a_watched_only_cache_reuses_covered_worktrees_only() {
    let c = WipCache::watched_only();
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let e = WipEntry::from_raw(b"");
    c.put(a.path(), c.stamp(), e);
    c.put(b.path(), c.stamp(), e);
    assert_eq!(c.reusable(a.path()), None, "nothing is covered yet");
    c.cover(7, [crate::platform::fs::canonicalize(a.path()).unwrap()].into());
    assert_eq!(c.reusable(a.path()), Some(e));
    assert_eq!(c.reusable(b.path()), None, "not covered by the watcher");
    c.uncover(8);
    assert_eq!(c.reusable(a.path()), Some(e), "another watcher's uncover changes nothing");
    c.uncover(7);
    assert_eq!(c.reusable(a.path()), None);
    assert_eq!(WipCache::default().reusable(a.path()), None);
}

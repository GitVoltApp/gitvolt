use crate::log::CommandLog;
use crate::testing::{TestRepo, isolated_git_env};
use std::sync::Arc;

fn cli() -> super::super::git::GitCli {
    super::super::git::GitCli::new(Arc::new(CommandLog::new(10))).with_env(isolated_git_env())
}

#[cfg(unix)] // file names Windows forbids (*, ?, :, newlines)
#[tokio::test]
async fn parses_weird_paths_and_renames() {
    let r = TestRepo::new();
    for i in 0..4 {
        r.commit(&format!("c{i}"));
    }
    r.write("file_0.txt", "changed\n");
    r.git(&["mv", "file_1.txt", "renamed file.txt"]);
    std::fs::remove_file(r.path().join("file_2.txt")).unwrap();
    r.write("dir with space/ünï.txt", "new\n");
    r.git(&["add", "dir with space/ünï.txt"]);
    r.write("a\nb.txt", "untracked\n");

    let mut entries = super::status(&cli(), r.path()).await.unwrap();
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, vec!["a\nb.txt", "dir with space/ünï.txt", "file_0.txt", "file_2.txt", "renamed file.txt"]);

    let renamed = entries.iter().find(|e| e.path == "renamed file.txt").unwrap();
    assert_eq!(renamed.kind, super::EntryKind::Renamed);
    assert_eq!(renamed.orig_path.as_deref(), Some("file_1.txt"));
    assert_eq!(renamed.index, 'R');

    let untracked = entries.iter().find(|e| e.path == "a\nb.txt").unwrap();
    assert_eq!(untracked.kind, super::EntryKind::Untracked);

    assert_eq!(
        super::summarize(&entries),
        super::WipCounts { modified: 1, added: 2, deleted: 1, renamed: 1, conflicted: 0 }
    );
}

#[tokio::test]
async fn counts_conflicts() {
    let r = TestRepo::new();
    r.commit("base");
    r.switch_new("other");
    r.write("file_0.txt", "theirs\n");
    r.git(&["commit", "-qam", "theirs"]);
    r.switch("main");
    r.write("file_0.txt", "ours\n");
    r.git(&["commit", "-qam", "ours"]);
    assert!(r.try_git(&["merge", "-q", "other"]).is_err());
    let entries = super::status(&cli(), r.path()).await.unwrap();
    assert_eq!(super::summarize(&entries).conflicted, 1);
    assert_eq!(entries[0].kind, super::EntryKind::Unmerged);
}

#[tokio::test]
async fn clean_tree_is_empty() {
    let r = TestRepo::new();
    r.commit("c");
    assert!(super::summarize(&super::status(&cli(), r.path()).await.unwrap()).is_empty());
}

/// A plain `git status` refreshes stat info and rewrites `.git/index` whenever it can take
/// the (optional) lock, even though nothing tracked actually changed. A read without a
/// refresh permit runs with `GIT_OPTIONAL_LOCKS=0` (see git.rs), so `status()` here must
/// leave the index file untouched byte for byte, not just logically unchanged.
#[tokio::test]
async fn status_without_a_permit_does_not_rewrite_the_index() {
    let r = TestRepo::new();
    r.commit("c");
    let index_path = r.path().join(".git/index");
    let before_bytes = std::fs::read(&index_path).unwrap();
    let before_mtime = std::fs::metadata(&index_path).unwrap().modified().unwrap();

    // Touch a tracked file's mtime, without touching its content, far enough in the future
    // to defeat racy-git's same-second heuristic. A plain `git status` would re-stat it,
    // find the content unchanged, and still rewrite `.git/index` with the refreshed stat
    // info (a write GitVolt must never make).
    let tracked = r.path().join("file_0.txt");
    let f = std::fs::File::options().write(true).open(&tracked).unwrap();
    f.set_modified(before_mtime + std::time::Duration::from_secs(120)).unwrap();

    super::status(&cli(), r.path()).await.unwrap();

    let after_bytes = std::fs::read(&index_path).unwrap();
    let after_mtime = std::fs::metadata(&index_path).unwrap().modified().unwrap();
    assert_eq!(before_bytes, after_bytes, ".git/index bytes must be unchanged by status()");
    assert_eq!(before_mtime, after_mtime, ".git/index mtime must be unchanged by status()");
}

/// Moves `file_0.txt`'s mtime back a few minutes, its content untouched: stat-dirty, and
/// clean again once a refresh records the new mtime (in the past, so never racy).
fn stat_dirty(r: &TestRepo) {
    let f = std::fs::File::options().write(true).open(r.path().join("file_0.txt")).unwrap();
    f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(300)).unwrap();
}

fn permit(gate: &Arc<tokio::sync::RwLock<()>>) -> crate::write::queue::RefreshPermit<'static> {
    crate::write::queue::RefreshPermit::try_read(gate).unwrap()
}

/// With a permit, status writes back the stat info it re-hashed, as in a terminal: what git
/// compares by stat alone (`diff-files`) is clean afterwards. Only the stat info changes.
#[tokio::test]
async fn a_permitted_status_refreshes_the_index() {
    let r = TestRepo::new();
    r.commit("c");
    stat_dirty(&r);
    assert_eq!(r.git(&["diff-files", "--name-only"]), "file_0.txt", "stat-dirty");
    let entries = r.git(&["ls-files", "-s"]);
    let gate = Arc::default();
    let raw = super::status_raw_refreshing(&cli(), r.path(), Some(&permit(&gate))).await.unwrap();
    assert!(super::parse_porcelain_v2(&raw).is_empty(), "nothing changed");
    assert_eq!(r.git(&["diff-files", "--name-only"]), "", "refreshed");
    assert_eq!(r.git(&["ls-files", "-s"]), entries, "the entries are as they were");
}

/// `index.lock` held (a terminal's `git commit` part-way): git skips the refresh, and the
/// status still answers, without an error.
#[tokio::test]
async fn a_refresh_is_skipped_without_error_while_index_lock_is_held() {
    let r = TestRepo::new();
    r.commit("c");
    stat_dirty(&r);
    let lock = r.path().join(".git/index.lock");
    std::fs::write(&lock, b"").unwrap();
    let index = std::fs::read(r.path().join(".git/index")).unwrap();
    let gate = Arc::default();
    let raw = super::status_raw_refreshing(&cli(), r.path(), Some(&permit(&gate))).await.unwrap();
    assert!(super::parse_porcelain_v2(&raw).is_empty());
    assert_eq!(std::fs::read(r.path().join(".git/index")).unwrap(), index, "not refreshed");
    assert!(lock.exists(), "the lock is its owner's");
    std::fs::remove_file(&lock).unwrap();
}

/// No permit while a write holds the repository (it waits for a refresh already running),
/// and no refresh in a worktree mid-rebase, where a terminal's next step may need the lock.
#[tokio::test]
async fn no_refresh_while_a_write_runs_or_a_sequence_is_under_way() {
    let writes = crate::write::queue::RepoWrites::new(|_, _| {});
    let reading = crate::write::queue::RefreshPermit::try_read(&writes.refresh_gate);
    assert!(reading.is_some());
    let write = writes.acquire();
    tokio::pin!(write);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), &mut write).await.is_err(),
        "a write waits for a refresh running"
    );
    drop(reading);
    let guard = write.await;
    assert!(crate::write::queue::RefreshPermit::try_read(&writes.refresh_gate).is_none(), "none while a write runs");
    drop(guard);
    assert!(crate::write::queue::RefreshPermit::try_read(&writes.refresh_gate).is_some());

    let r = TestRepo::new();
    r.commit("c");
    stat_dirty(&r);
    std::fs::create_dir(r.path().join(".git/rebase-merge")).unwrap();
    let index = std::fs::read(r.path().join(".git/index")).unwrap();
    let gate = Arc::default();
    super::status_raw_refreshing(&cli(), r.path(), Some(&permit(&gate))).await.unwrap();
    assert_eq!(std::fs::read(r.path().join(".git/index")).unwrap(), index, "not refreshed mid-rebase");
}

/// A refresh leaves the entries' digest as it was; staging changes it.
#[tokio::test]
async fn the_index_digest_ignores_stat_info() {
    let r = TestRepo::new();
    r.commit("c");
    let before = super::index_digest(r.path()).unwrap();
    stat_dirty(&r);
    let gate = Arc::default();
    super::status_raw_refreshing(&cli(), r.path(), Some(&permit(&gate))).await.unwrap();
    assert_eq!(super::index_digest(r.path()), Some(before), "refreshed: the same entries");
    r.write("file_0.txt", "staged\n");
    r.git(&["add", "file_0.txt"]);
    assert_ne!(super::index_digest(r.path()), Some(before));
}

/// Reads of one worktree asked for at once share one `git status`; a read already running
/// that started before the caller's question doesn't serve it.
#[tokio::test]
async fn reads_of_a_worktree_share_a_status_started_late_enough() {
    let r = TestRepo::new();
    r.commit("c");
    let log = Arc::new(CommandLog::new(100));
    let cli = super::super::git::GitCli::new(log.clone()).with_env(isolated_git_env());
    let statuses = || log.entries().iter().filter(|e| e.args.iter().any(|a| a == "status")).count();
    let wip = crate::snapshot::WipCache::default();
    let since = wip.now();
    let (a, b) = futures_util::future::join(
        wip.read_status(&cli, r.path(), since, true),
        wip.read_status(&cli, r.path(), since, true),
    )
    .await;
    assert_eq!(a.unwrap().stamp, b.unwrap().stamp, "the same read");
    assert_eq!(statuses(), 1);
    let first = wip.read_status(&cli, r.path(), wip.now(), true);
    let later = async {
        tokio::task::yield_now().await;
        // Asked after the first read started: whatever changed meanwhile must be seen.
        wip.read_status(&cli, r.path(), wip.now(), true).await
    };
    let (a, b) = futures_util::future::join(first, later).await;
    assert!(a.unwrap().stamp < b.unwrap().stamp, "a read of its own");
    assert_eq!(statuses(), 3);
    assert!(wip.get(r.path()).is_some(), "kept in the cache");
}

#[test]
fn ignores_headers_and_handles_unmerged_record() {
    let h = "0".repeat(40);
    let raw =
        format!("# branch.oid {h}\0# branch.head main\0u UU N... 100644 100644 100644 100644 {h} {h} {h} x y.txt\0");
    let e = super::parse_porcelain_v2(raw.as_bytes());
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].path, "x y.txt");
    assert_eq!(e[0].kind, super::EntryKind::Unmerged);
    assert_eq!(e[0].submodule, None);
}

#[test]
fn reads_a_submodules_state_field() {
    let h = "0".repeat(40);
    let raw = format!(
        "1 .M SCMU 160000 160000 160000 {h} {h} vendor/lib\x001 .M S.M. 160000 160000 160000 {h} {h} vendor/other\x001 .M N... 100644 100644 100644 {h} {h} a.txt\0"
    );
    let e = super::parse_porcelain_v2(raw.as_bytes());
    assert_eq!(e[0].submodule, Some(super::SubmoduleFlags { commit: true, modified: true, untracked: true }));
    assert_eq!(e[1].submodule, Some(super::SubmoduleFlags { commit: false, modified: true, untracked: false }));
    assert_eq!(e[2].submodule, None);
}

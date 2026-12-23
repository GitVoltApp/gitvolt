use super::*;
use crate::write::test_support::repo;

fn cli() -> GitCli {
    GitCli::new(std::sync::Arc::new(crate::log::CommandLog::new(50))).with_env(crate::testing::isolated_git_env())
}

#[tokio::test]
async fn hunks_and_bases_for_each_side() {
    let r = repo();
    r.write("a.txt", "A\n");
    r.git(&["add", "a.txt"]);
    r.write("a.txt", "A\nmore\n");
    r.write("n.txt", "one\ntwo\n");
    let staged = wip_hunks(&cli(), r.path(), "a.txt", true).await.unwrap();
    assert_eq!(staged.hunks.len(), 1);
    assert_eq!((staged.hunks[0].del.clone(), staged.hunks[0].add.clone()), (vec![1], vec![1]));
    let unstaged = wip_hunks(&cli(), r.path(), "a.txt", false).await.unwrap();
    assert_eq!(unstaged.hunks[0].add, [2]);
    assert_eq!(unstaged.base.worktree.as_deref(), Some(worktree_id(r.hash(), b"A\nmore\n").as_str()));
    assert_eq!(unstaged.base.index, staged.base.index);
    let untracked = wip_hunks(&cli(), r.path(), "n.txt", false).await.unwrap();
    assert_eq!(
        (untracked.hunks[0].new_start, untracked.hunks[0].new_lines, untracked.base.index.clone()),
        (1, 2, None)
    );
    let staged_base = staged.base.clone();
    r.write("a.txt", "edited again\n");
    let now = base_of(r.path(), "a.txt").unwrap();
    assert!(staged_base.matches(&now, true), "a worktree edit doesn't stale the staged side");
    assert!(!unstaged.base.matches(&now, false));
}

#[tokio::test]
async fn a_user_noprefix_config_keeps_the_a_b_prefixes() {
    let r = repo();
    r.git(&["config", "diff.noprefix", "true"]);
    r.write("a.txt", "b\n");
    let diff = String::from_utf8(wip_diff(&cli(), r.path(), "a.txt", false).await.unwrap().unwrap()).unwrap();
    assert!(diff.contains("--- a/a.txt\n+++ b/a.txt\n"), "{diff}");
}

#[tokio::test]
async fn a_file_gone_with_its_folder_has_no_worktree_id() {
    let r = repo();
    r.write("sub/f.txt", "f\n");
    r.git(&["add", "sub/f.txt"]);
    std::fs::remove_dir_all(r.path().join("sub")).unwrap();
    let h = wip_hunks(&cli(), r.path(), "sub/f.txt", false).await.unwrap();
    assert_eq!((h.base.worktree, h.hunks.len()), (None, 1));
    assert_eq!(h.hunks[0].del, [1]);
}

#[tokio::test]
async fn a_binary_file_has_no_hunks() {
    let r = repo();
    r.write_bytes("b.bin", b"\0\x01\x02");
    r.git(&["add", "b.bin"]);
    r.write_bytes("b.bin", b"\0\x01\x03");
    let h = wip_hunks(&cli(), r.path(), "b.bin", false).await.unwrap();
    assert!(h.binary && h.hunks.is_empty(), "{h:?}");
    assert_eq!(h.refused.as_deref(), Some(crate::write::patch::BINARY));
}

/// A folder's diff has one section per file; its hunks are never offered.
#[tokio::test]
async fn a_folder_path_is_refused() {
    let r = repo();
    r.write("d/a", "x\ny\n");
    r.write("d/b", "x\ny\n");
    r.git(&["add", "d"]);
    r.git(&["commit", "-q", "-m", "d"]);
    r.write("d/a", "x\nY\n");
    r.write("d/b", "x\ny\nz\n");
    for staged in [false, true] {
        let err = wip_hunks(&cli(), r.path(), "d", staged).await.unwrap_err();
        assert_eq!((err.kind, err.message.as_str()), (GbErrorKind::InvalidInput, "d is not a file"));
    }
    // Gone from the worktree, the folder is still one in the index and HEAD.
    std::fs::remove_dir_all(r.path().join("d")).unwrap();
    assert_eq!(wip_hunks(&cli(), r.path(), "d", false).await.unwrap_err().kind, GbErrorKind::InvalidInput);
    assert_eq!(wip_hunks(&cli(), r.path(), "nowhere.txt", false).await.unwrap_err().kind, GbErrorKind::NotFound);
}

/// A file replaced by a symlink is a delete section and an add section.
#[cfg(unix)] // symlinks (Windows: privileges, and core.symlinks=false there)
#[tokio::test]
async fn a_typechange_is_refused() {
    let r = repo();
    r.write("f", "one\ntwo\nthree\n");
    r.git(&["add", "f"]);
    r.git(&["commit", "-q", "-m", "f"]);
    std::fs::remove_file(r.path().join("f")).unwrap();
    std::os::unix::fs::symlink("target", r.path().join("f")).unwrap();
    let typechange = Some("The file's type changed: stage the whole file");
    let h = wip_hunks(&cli(), r.path(), "f", false).await.unwrap();
    assert_eq!((h.hunks.len(), h.refused.as_deref()), (0, typechange), "{h:?}");
    r.git(&["add", "f"]);
    let h = wip_hunks(&cli(), r.path(), "f", true).await.unwrap();
    assert_eq!((h.hunks.len(), h.refused.as_deref()), (0, typechange), "{h:?}");
}

/// A symlink's target and a submodule's commit are whole-file changes only.
#[cfg(unix)] // symlinks (Windows: privileges, and core.symlinks=false there)
#[tokio::test]
async fn symlinks_and_submodules_are_refused() {
    let r = repo();
    std::os::unix::fs::symlink("old", r.path().join("l")).unwrap();
    let sm = r.path().join("sm");
    std::fs::create_dir(&sm).unwrap();
    r.git_in(&sm, &["init", "-q"]);
    std::fs::write(sm.join("s.txt"), "s\n").unwrap();
    r.git_in(&sm, &["add", "s.txt"]);
    r.git_in(&sm, &["commit", "-q", "-m", "s"]);
    r.git(&["add", "l", "sm"]);
    r.git(&["commit", "-q", "-m", "links"]);
    std::fs::remove_file(r.path().join("l")).unwrap();
    std::os::unix::fs::symlink("new", r.path().join("l")).unwrap();
    // A user's `diff.submodule=diff` would inline the submodule's own files.
    r.git(&["config", "diff.submodule", "diff"]);
    std::fs::write(sm.join("s.txt"), "s2\n").unwrap();
    r.git_in(&sm, &["commit", "-q", "-am", "s2"]);
    let h = wip_hunks(&cli(), r.path(), "l", false).await.unwrap();
    assert_eq!((h.hunks.len(), h.refused.as_deref()), (0, Some("Symlink: stage the whole file")), "{h:?}");
    let h = wip_hunks(&cli(), r.path(), "sm", false).await.unwrap();
    assert_eq!((h.hunks.len(), h.refused.as_deref()), (0, Some("Submodule: stage the whole file")), "{h:?}");
}

/// An untracked symlink, to a folder too (`--no-index` would follow it), is a whole-file change.
#[cfg(unix)] // symlinks (Windows: privileges, and core.symlinks=false there)
#[tokio::test]
async fn an_untracked_symlink_to_a_folder_is_refused() {
    let r = repo();
    std::fs::create_dir(r.path().join("deps")).unwrap();
    std::os::unix::fs::symlink("deps", r.path().join("link")).unwrap();
    std::os::unix::fs::symlink("nowhere", r.path().join("dangling")).unwrap();
    for path in ["link", "dangling"] {
        let h = wip_hunks(&cli(), r.path(), path, false).await.unwrap();
        assert_eq!((h.hunks.len(), h.refused.as_deref()), (0, Some("Symlink: stage the whole file")), "{path}: {h:?}");
    }
}

/// A dirty submodule still at its recorded commit: `git diff` prints `Subproject commit
/// X-dirty` with no `index` line, and it's still a whole-file change.
#[tokio::test]
async fn a_dirty_submodule_at_its_recorded_commit_is_refused() {
    let r = repo();
    let sm = r.path().join("sm");
    std::fs::create_dir(&sm).unwrap();
    r.git_in(&sm, &["init", "-q"]);
    std::fs::write(sm.join("s.txt"), "s\n").unwrap();
    r.git_in(&sm, &["add", "s.txt"]);
    r.git_in(&sm, &["commit", "-q", "-m", "s"]);
    r.git(&["add", "sm"]);
    r.git(&["commit", "-q", "-m", "sm"]);
    std::fs::write(sm.join("s.txt"), "dirty\n").unwrap();
    let h = wip_hunks(&cli(), r.path(), "sm", false).await.unwrap();
    assert_eq!((h.hunks.len(), h.refused.as_deref()), (0, Some("Submodule: stage the whole file")), "{h:?}");
}

#[tokio::test]
async fn a_conflicted_file_is_refused_on_both_sides() {
    let r = repo();
    r.git(&["checkout", "-q", "-b", "side"]);
    r.write("a.txt", "side\n");
    r.git(&["commit", "-q", "-am", "side"]);
    r.git(&["checkout", "-q", "-"]);
    r.write("a.txt", "main\n");
    r.git(&["commit", "-q", "-am", "main"]);
    assert!(r.try_git(&["merge", "-q", "side"]).is_err(), "a conflict");
    for staged in [false, true] {
        let h = wip_hunks(&cli(), r.path(), "a.txt", staged).await.unwrap();
        assert_eq!((h.hunks.len(), h.refused.as_deref()), (0, Some("Resolve the conflict first")), "{h:?}");
    }
}

/// Past the cap, no diff is read and no hunks are offered.
#[tokio::test]
async fn a_file_past_the_cap_is_too_large() {
    let r = repo();
    r.write_bytes("big.txt", &b"line\n".repeat(HUNKS_LIMIT as usize / 5 + 1));
    let h = wip_hunks(&cli(), r.path(), "big.txt", false).await.unwrap();
    assert_eq!((h.hunks.len(), h.refused.as_deref()), (0, Some(TOO_LARGE)));
}

/// Exit 1 is also how `--no-index` fails; that's an error, not an empty diff.
#[tokio::test]
async fn a_no_index_failure_is_an_error() {
    let r = repo();
    let err = diff_text(&cli(), r.path(), "gone.txt", false, false).await.unwrap_err();
    assert!(err.message.contains("Could not access"), "{err:?}");
}

#[tokio::test]
async fn a_mode_only_change_has_no_hunks_and_no_refusal() {
    let r = repo();
    r.git(&["update-index", "--chmod=+x", "a.txt"]);
    let h = wip_hunks(&cli(), r.path(), "a.txt", true).await.unwrap();
    assert_eq!((h.hunks.len(), h.refused), (0, None));
}

/// An LFS-tracked file (here untracked, so no pointer is anywhere yet) is staged whole:
/// no hunks, and a patch is refused.
#[tokio::test]
async fn an_lfs_file_has_no_hunk_staging() {
    use crate::write::test_support::{api, call, open, wt};
    use serde_json::json;
    let r = repo();
    r.write(".gitattributes", "*.csv filter=lfs diff=lfs merge=lfs -text\n");
    r.git(&["add", ".gitattributes"]);
    r.git(&["commit", "-qm", "lfs"]);
    r.write("data.csv", "a,b\n1,2\n");
    let h = wip_hunks(&cli(), r.path(), "data.csv", false).await.unwrap();
    assert_eq!((h.hunks.len(), h.refused.as_deref()), (0, Some(LFS_WHOLE)));
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let base = serde_json::to_value(&h.base).unwrap();
    let e = call(&api, "stagePatch", json!({ "repo": id, "worktree": wt(r.path()), "path": "data.csv", "staged": false, "selection": { "kind": "hunks", "hunks": [0] }, "base": base })).await.unwrap_err();
    assert!(e.message.contains("Git LFS"), "{}", e.message);
    assert_eq!(r.git(&["status", "--porcelain"]), "?? data.csv", "nothing staged");
    let c = call(&api, "diffContents", json!({ "repo": id, "path": "data.csv", "old": { "kind": "absent" }, "new": { "kind": "worktree", "worktree": wt(r.path()) }, "force": false })).await.unwrap();
    assert_eq!(c["lfs"], true, "the diff says so, for the UI's guard");
    let plain = call(&api, "diffContents", json!({ "repo": id, "path": "a.txt", "old": { "kind": "absent" }, "new": { "kind": "worktree", "worktree": wt(r.path()) }, "force": false })).await.unwrap();
    assert_eq!(plain.get("lfs"), None);
}

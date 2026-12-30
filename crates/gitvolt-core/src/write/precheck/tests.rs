use super::*;
use crate::log::CommandLog;
use crate::testing::{TestRepo, isolated_git_env};
use std::sync::Arc;

fn cli() -> GitCli {
    GitCli::new(Arc::new(CommandLog::new(100))).with_env(isolated_git_env())
}

fn lines(n: usize, change: Option<(usize, &str)>) -> String {
    (1..=n)
        .map(|i| match change {
            Some((at, s)) if at == i => format!("{s}\n"),
            _ => format!("line {i}\n"),
        })
        .collect()
}

/// main: f.txt (20 lines); other: f.txt's last line changed, and g.txt added.
fn two_branches() -> (TestRepo, gix::ObjectId) {
    let r = TestRepo::new();
    r.write("f.txt", &lines(20, None));
    r.git(&["add", "f.txt"]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.switch_new("other");
    r.write("f.txt", &lines(20, Some((20, "theirs"))));
    r.write("g.txt", "g\n");
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "other"]);
    r.switch("main");
    let other = gix::ObjectId::from_hex(r.git(&["rev-parse", "other"]).as_bytes()).unwrap();
    (r, other)
}

#[test]
fn the_paths_two_commits_differ_in() {
    let (r, other) = two_branches();
    let repo = gix::open(r.path()).unwrap();
    let head = repo.head_id().unwrap().detach();
    assert_eq!(tree_diff_paths(&repo, head, other).unwrap().into_iter().collect::<Vec<_>>(), ["f.txt", "g.txt"]);
}

#[tokio::test]
async fn dirty_splits_tracked_from_untracked() {
    let (r, _) = two_branches();
    r.write("f.txt", &lines(20, Some((1, "mine"))));
    r.write("u.txt", "u\n");
    let d = dirty(&cli(), r.path()).await.unwrap();
    assert_eq!(d.tracked.into_iter().collect::<Vec<_>>(), ["f.txt"]);
    assert_eq!(d.untracked.into_iter().collect::<Vec<_>>(), ["u.txt"]);
}

/// The index's unmerged paths are exactly the ones `git status` lists (`dirty`).
#[tokio::test]
async fn unmerged_reads_what_status_lists_from_the_index() {
    let r = TestRepo::new();
    crate::testing::fixtures::conflicts(&r);
    assert!(unmerged(r.path()).unwrap().is_empty());
    assert!(r.try_git(&["merge", "-q", "feature/x"]).is_err(), "conflicts");
    r.write("loose.txt", "untracked\n");
    let from_status = dirty(&cli(), r.path()).await.unwrap();
    assert_eq!(unmerged(r.path()).unwrap(), from_status.unmerged);
    assert_eq!(from_status.unmerged, ["a.txt", "gone.txt", "logo.bin"]);
}

#[tokio::test]
async fn a_restore_is_predicted_to_conflict_only_where_the_changes_meet() {
    let (r, other) = two_branches();
    let tmp = tempfile::tempdir().unwrap();
    r.write("f.txt", &lines(20, Some((1, "mine"))));
    assert!(
        predict_conflicts(&cli(), r.path(), tmp.path(), other, &["f.txt".into()]).await.unwrap().is_empty(),
        "far from the target's change"
    );
    r.write("f.txt", &lines(20, Some((20, "mine"))));
    assert_eq!(predict_conflicts(&cli(), r.path(), tmp.path(), other, &["f.txt".into()]).await.unwrap(), ["f.txt"]);
    r.write("g.txt", "untracked here\n");
    assert_eq!(
        predict_conflicts(&cli(), r.path(), tmp.path(), other, &["g.txt".into()]).await.unwrap(),
        ["g.txt"],
        "added on both sides, differently"
    );
    let before = std::fs::read(r.path().join(".git/index")).unwrap();
    predict_conflicts(&cli(), r.path(), tmp.path(), other, &["f.txt".into(), "g.txt".into()]).await.unwrap();
    assert_eq!(std::fs::read(r.path().join(".git/index")).unwrap(), before, "a prediction writes nothing");
}

// --- the staged side ---
/// `stash apply --index` re-applies the staged diff with exact context: line 1 staged and the
/// target changing line 3 is refused, though the worktree merge is clean.
#[tokio::test]
async fn a_staged_edit_near_the_targets_change_is_predicted() {
    let r = TestRepo::new();
    r.write("f.txt", &lines(20, None));
    r.git(&["add", "f.txt"]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.switch_new("other");
    r.write("f.txt", &lines(20, Some((3, "theirs"))));
    r.git(&["commit", "-q", "-am", "other"]);
    r.switch("main");
    let other = gix::ObjectId::from_hex(r.git(&["rev-parse", "other"]).as_bytes()).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    // Unstaged only: the worktree merge of line 1 and line 3 is clean.
    r.write("f.txt", &lines(20, Some((1, "mine"))));
    assert!(
        predict_conflicts(&cli(), r.path(), tmp.path(), other, &["f.txt".into()]).await.unwrap().is_empty(),
        "unstaged: clean"
    );
    // Staged: the index part's context (lines 2-4) holds the target's line 3.
    r.git(&["add", "f.txt"]);
    let before = std::fs::read(r.path().join(".git/index")).unwrap();
    assert_eq!(predict_conflicts(&cli(), r.path(), tmp.path(), other, &["f.txt".into()]).await.unwrap(), ["f.txt"]);
    assert_eq!(std::fs::read(r.path().join(".git/index")).unwrap(), before, "the repository's index isn't touched");
    // Staged far from the target's change: clean.
    r.write("f.txt", &lines(20, Some((15, "mine"))));
    r.git(&["add", "f.txt"]);
    assert!(
        predict_conflicts(&cli(), r.path(), tmp.path(), other, &["f.txt".into()]).await.unwrap().is_empty(),
        "far: clean"
    );
    // The user's diff config doesn't change the prediction. With 8 lines of
    // context, line 9 staged would reach the target's line 3; stash's patch has 3, so it applies.
    r.git(&["config", "diff.context", "8"]);
    r.git(&["config", "diff.algorithm", "patience"]);
    r.write("f.txt", &lines(20, Some((9, "mine"))));
    r.git(&["add", "f.txt"]);
    assert!(
        predict_conflicts(&cli(), r.path(), tmp.path(), other, &["f.txt".into()]).await.unwrap().is_empty(),
        "diff.context=8: still clean"
    );
    r.write("f.txt", &lines(20, Some((5, "mine"))));
    r.git(&["add", "f.txt"]);
    assert_eq!(
        predict_conflicts(&cli(), r.path(), tmp.path(), other, &["f.txt".into()]).await.unwrap(),
        ["f.txt"],
        "within 3 lines: refused"
    );
}

// --- ancestry counts and worktree display paths ---
#[tokio::test]
async fn ahead_behind_and_commits_not_in_count_both_sides() {
    let r = crate::testing::TestRepo::new();
    r.commit("base");
    r.switch_new("x");
    r.commit("x1");
    r.commit("x2");
    r.switch("main");
    r.commit("m1");
    let cli = crate::git::GitCli::new(std::sync::Arc::new(crate::log::CommandLog::new(50)))
        .with_env(crate::testing::isolated_git_env());
    assert_eq!(ahead_behind(&cli, r.path(), "refs/heads/x", "refs/heads/main").await.unwrap(), (2, 1));
    assert_eq!(commits_not_in(&cli, r.path(), "refs/heads/x", "refs/heads/main").await.unwrap(), 2);
    assert_eq!(commits_not_in(&cli, r.path(), "refs/heads/main", "refs/heads/main").await.unwrap(), 0);
}

#[test]
fn display_worktree_is_relative_beside_the_main_one() {
    assert_eq!(display_worktree(Path::new("/r/shop"), Path::new("/r/shop-feature-x")), "../shop-feature-x");
    assert_eq!(display_worktree(Path::new("/r/shop"), Path::new("/elsewhere/wt")), "/elsewhere/wt");
    assert_eq!(display_worktree(Path::new("/r/shop"), Path::new("/r/shop")), "/r/shop");
}

/// A `.git` of any kind, at any depth, valid or not, makes a
/// directory in the way a repository; a symlink at the path, or on the way to it, doesn't.
#[test]
fn any_dot_git_at_any_depth_is_in_the_way_and_a_symlink_at_the_path_is_not() {
    let r = TestRepo::new();
    r.write("d", "file\n");
    r.write("lib/sm", "file\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "base"]);
    let none = BTreeSet::new();
    let check = |p: &str| repos_at(r.path(), &none, [p.as_bytes().as_bstr()]);
    let repos = |p: &str| check(p).repos.into_iter().collect::<Vec<_>>();
    // A broken gitfile deep down: git lists nothing for it, and would delete it.
    std::fs::remove_file(r.path().join("d")).unwrap();
    std::fs::create_dir_all(r.path().join("d/a/b")).unwrap();
    std::fs::write(r.path().join("d/a/b/.git"), "gitdir: /nowhere\n").unwrap();
    assert_eq!(repos("d"), ["d/a/b"]);
    assert!(repo_at(r.path(), "d"));
    // A damaged `.git` folder (no HEAD, no refs), shallower: named first.
    std::fs::create_dir(r.path().join("d/a/.git")).unwrap();
    assert_eq!(repos("d"), ["d/a"]);
    // Only untracked files: a directory to list, no repository.
    std::fs::remove_dir(r.path().join("d/a/.git")).unwrap();
    std::fs::remove_file(r.path().join("d/a/b/.git")).unwrap();
    std::fs::write(r.path().join("d/a/b/f"), "f\n").unwrap();
    let scan = check("d");
    assert!(scan.repos.is_empty() && scan.dirs == [BString::from("d")], "{scan:?}");
    assert!(!repo_at(r.path(), "d"));
    // A symlink at the path to a folder holding a repository: git replaces the link.
    // (Unix only: folder symlinks.)
    #[cfg(unix)]
    {
        std::fs::remove_dir_all(r.path().join("d")).unwrap();
        let elsewhere = r.root().join("elsewhere");
        std::fs::create_dir_all(elsewhere.join(".git")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, r.path().join("d")).unwrap();
        let scan = check("d");
        assert!(scan.repos.is_empty() && scan.dirs.is_empty(), "{scan:?}");
        assert!(!repo_at(r.path(), "d"));
        // A symlink on the way: `lib` -> a folder with a repository at `sm`.
        std::fs::remove_dir_all(r.path().join("lib")).unwrap();
        std::fs::create_dir_all(elsewhere.join("sm/.git")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, r.path().join("lib")).unwrap();
        let scan = check("lib/sm");
        assert!(scan.repos.is_empty() && scan.dirs.is_empty(), "{scan:?}");
        assert!(!dir_on_disk(r.path(), b"lib/sm"));
    }
}

/// A directory whose name isn't UTF-8 reaches the disk check as its bytes,
/// so a repository in it is found (a lossy name would have missed the path).
#[cfg(all(unix, not(target_os = "macos")))] // non-UTF-8 file names: not on Windows, and APFS refuses them (EILSEQ)
#[test]
fn a_non_utf8_directory_name_is_checked_as_bytes() {
    use std::os::unix::ffi::OsStrExt;
    let r = TestRepo::new();
    let name: &[u8] = b"d\xff";
    let dir = r.path().join(std::ffi::OsStr::from_bytes(name));
    std::fs::create_dir_all(dir.join("sub/.git")).unwrap();
    assert!(dir_on_disk(r.path(), name));
    assert_eq!(dot_git_within(r.path(), name), Some(BString::from(&b"d\xff/sub"[..])));
    let scan = repos_at(r.path(), &BTreeSet::new(), [name.as_bstr()]);
    assert_eq!(scan.repos.into_iter().collect::<Vec<_>>(), ["d\u{FFFD}/sub"]);
    assert!(!dir_on_disk(r.path(), "d\u{FFFD}".as_bytes()), "the lossy name is another path");
}

/// Git is asked for the untracked paths only when one may be.
#[tokio::test]
async fn untracked_paths_are_told_from_the_index_when_it_knows_them_all() {
    let r = TestRepo::new();
    r.write(".gitignore", "*.log\n");
    r.write("a", "a\n");
    r.write("d/a", "a\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "one"]);
    r.git(&["rm", "-q", "--cached", "d/a"]);
    r.write("ita", "i\n");
    r.git(&["add", "-N", "ita"]);
    r.write("a.log", "log\n");
    for (paths, asked) in
        [(&["a", "none", "a/below", "ita"][..], false), (&["a", "d/a"], true), (&["d"], true), (&["a.log"], true)]
    {
        let log = Arc::new(CommandLog::new(100));
        let cli = GitCli::new(log.clone()).with_env(isolated_git_env());
        let paths: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
        let args = ["ls-files", "--others", "--exclude-standard", "--"];
        let gits = r.git(&args.into_iter().chain(paths.iter().map(String::as_str)).collect::<Vec<_>>());
        let ours = untracked_among(&cli, r.path(), &paths).await.unwrap();
        assert_eq!(ours, gits.lines().collect::<Vec<_>>(), "{paths:?}");
        assert_eq!(!log.entries().is_empty(), asked, "{paths:?}");
    }
}

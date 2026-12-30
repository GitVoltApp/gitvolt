use super::*;
use crate::log::CommandLog;
use crate::testing::{TestRepo, isolated_git_env};
use std::sync::Arc;

fn cli() -> GitCli {
    GitCli::new(Arc::new(CommandLog::new(200))).with_env(isolated_git_env())
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// a: fully staged; b: first line staged, last line not; c: untracked; d: deleted, unstaged.
fn dirty_repo() -> TestRepo {
    let r = TestRepo::new();
    r.write("a.txt", "a1\n");
    r.write("b.txt", "b1\nb2\nb3\nb4\nb5\nb6\nb7\nb8\n");
    r.write("d.txt", "d\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.write("a.txt", "a2\n");
    r.git(&["add", "a.txt"]);
    r.write("b.txt", "B1\nb2\nb3\nb4\nb5\nb6\nb7\nb8\n");
    r.git(&["add", "b.txt"]);
    r.write("b.txt", "B1\nb2\nb3\nb4\nb5\nb6\nb7\nB8\n");
    r.write("c.txt", "new\n");
    std::fs::remove_file(r.path().join("d.txt")).unwrap();
    r
}

fn split(r: &TestRepo) -> (String, String) {
    (r.git(&["diff", "--cached"]), r.git(&["diff"]))
}

fn destroy(r: &TestRepo) {
    r.git(&["reset", "-q", "--hard"]);
    r.git(&["clean", "-q", "-f"]);
}

#[tokio::test]
async fn restores_the_staged_split_and_the_untracked_files() {
    let r = dirty_repo();
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    let before = split(&r);
    let snap =
        create(&cx, "discard all changes", &strings(&["a.txt", "b.txt", "c.txt", "d.txt"]), &strings(&["c.txt"]))
            .await
            .unwrap();
    destroy(&r);
    assert_ne!(split(&r), before);
    restore(&cx, &snap).await.unwrap();
    assert_eq!(split(&r), before, "index and worktree come back separately");
    assert_eq!(std::fs::read_to_string(r.path().join("c.txt")).unwrap(), "new\n");
    assert!(!r.path().join("d.txt").exists(), "a file deleted before the op stays deleted");
    assert!(
        r.git(&["log", "--all", "--format=%s"]).lines().all(|s| !s.starts_with("gitvolt snapshot")),
        "no ref points at it"
    );
    assert!(std::fs::read_dir(tmp.path()).unwrap().next().is_none(), "temp indexes are removed");
}

#[tokio::test]
async fn creating_never_touches_the_real_index() {
    let r = dirty_repo();
    let index = r.path().join(".git/index");
    let (bytes, mtime) = (std::fs::read(&index).unwrap(), std::fs::metadata(&index).unwrap().modified().unwrap());
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    create(&cx, "x", &strings(&["a.txt", "b.txt"]), &[]).await.unwrap();
    assert_eq!(std::fs::read(&index).unwrap(), bytes);
    assert_eq!(std::fs::metadata(&index).unwrap().modified().unwrap(), mtime);
}

#[tokio::test]
async fn a_snapshot_never_calls_the_signer() {
    let r = dirty_repo();
    let counter = r.path().join("gpg-count");
    let fake = r.path().join("fake-gpg");
    std::fs::write(
        &fake,
        format!("#!/bin/sh\necho sign >> '{}'\nexit 1\n", crate::platform::fs::to_git_path(&counter)),
    )
    .unwrap();
    crate::platform::fs::set_mode(&fake, 0o755).unwrap();
    for (k, v) in [
        ("gpg.format", "openpgp"),
        ("commit.gpgsign", "true"),
        ("user.signingkey", "ABCDEF"),
        ("gpg.program", fake.to_str().unwrap()),
    ] {
        r.git(&["config", k, v]);
    }
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    create(&cx, "x", &strings(&["a.txt", "c.txt"]), &strings(&["c.txt"])).await.unwrap();
    assert!(!counter.exists(), "commit-tree --no-gpg-sign: the signer is never called");
}

#[tokio::test]
async fn works_in_an_unborn_repository() {
    let r = TestRepo::new();
    r.write("a.txt", "first\n");
    r.git(&["add", "a.txt"]);
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    let snap = create(&cx, "x", &strings(&["a.txt"]), &[]).await.unwrap();
    r.git(&["rm", "-q", "--cached", "a.txt"]);
    std::fs::remove_file(r.path().join("a.txt")).unwrap();
    restore(&cx, &snap).await.unwrap();
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "a.txt");
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "first\n");
}

/// A user can recover one by hand with `git stash apply --index <W>`.
#[tokio::test]
async fn git_stash_apply_index_restores_it_too() {
    let r = dirty_repo();
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    let before = split(&r);
    let snap = create(&cx, "x", &strings(&["a.txt", "b.txt", "c.txt", "d.txt"]), &strings(&["c.txt"])).await.unwrap();
    destroy(&r);
    r.git(&["stash", "apply", "-q", "--index", &snap.commit]);
    assert_eq!(split(&r), before);
    assert!(r.path().join("c.txt").exists());
}

#[tokio::test]
async fn it_exists_until_gc_prunes_it() {
    let r = dirty_repo();
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    let snap = create(&cx, "x", &strings(&["a.txt", "c.txt"]), &strings(&["c.txt"])).await.unwrap();
    assert!(exists(r.path(), &snap));
    r.git(&["gc", "-q", "--prune=now"]);
    assert!(!exists(r.path(), &snap));
    let err = restore(&cx, &snap).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::NotFound);
}

/// Pathspecs are literal and NUL-separated, never argv.
#[cfg(unix)] // file names Windows forbids (*, ?, :, newlines)
#[tokio::test]
async fn awkward_paths_round_trip() {
    let r = TestRepo::new();
    let names = ["-dash.txt", "a b.txt", "*.txt", "é.txt", "dir/[x].txt"];
    for n in names {
        r.write(n, "base\n");
    }
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "base"]);
    for n in names {
        r.write(n, "changed\n");
    }
    r.git(&["add", "--", "a b.txt"]);
    r.write("[new] *.txt", "untracked\n");
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    let before = split(&r);
    let mut paths = strings(&names);
    paths.push("[new] *.txt".into());
    let snap = create(&cx, "x", &paths, &strings(&["[new] *.txt"])).await.unwrap();
    destroy(&r);
    restore(&cx, &snap).await.unwrap();
    assert_eq!(split(&r), before);
    assert_eq!(std::fs::read_to_string(r.path().join("[new] *.txt")).unwrap(), "untracked\n");
}

#[tokio::test]
async fn refuses_a_conflicted_path() {
    let r = TestRepo::new();
    r.write("f.txt", "base\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.git(&["checkout", "-q", "-b", "other"]);
    r.write("f.txt", "other\n");
    r.git(&["commit", "-qam", "other"]);
    r.git(&["checkout", "-q", "-"]);
    r.write("f.txt", "mine\n");
    r.git(&["commit", "-qam", "mine"]);
    let _ = std::process::Command::new("git").current_dir(r.path()).args(["merge", "other"]).output();
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    let err = create(&cx, "x", &strings(&["f.txt"]), &[]).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InProgress);
    assert!(err.message.contains("resolve conflicts"));
}

/// `restore` refuses a conflicted path of P; `restore_with(unmerged_ok)` clears its
/// stages and restores it.
#[tokio::test]
async fn only_restore_with_unmerged_ok_restores_over_a_conflicted_path() {
    let r = TestRepo::new();
    r.write("f.txt", "base\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.git(&["checkout", "-q", "-b", "other"]);
    r.write("f.txt", "other\n");
    r.git(&["commit", "-qam", "other"]);
    r.git(&["checkout", "-q", "-"]);
    r.write("f.txt", "mine\n");
    r.git(&["commit", "-qam", "mine"]);
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    let snap = create(&cx, "x", &strings(&["f.txt"]), &[]).await.unwrap();
    let _ = std::process::Command::new("git").current_dir(r.path()).args(["merge", "other"]).output();
    assert_eq!(r.git(&["diff", "--name-only", "--diff-filter=U"]), "f.txt");
    let err = restore(&cx, &snap).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InProgress);
    assert_eq!(r.git(&["diff", "--name-only", "--diff-filter=U"]), "f.txt", "refused before writing");
    restore_with(&cx, &snap, true).await.unwrap();
    assert_eq!(r.git(&["diff", "--name-only", "--diff-filter=U"]), "");
    assert_eq!(r.git(&["ls-files", "-s", "f.txt"]).split_whitespace().nth(2), Some("0"), "stage 0 only");
    assert_eq!(std::fs::read_to_string(r.path().join("f.txt")).unwrap(), "mine\n");
    assert_eq!(r.git(&["diff", "HEAD", "--name-only"]), "");
}

/// Intent-to-add degrades: the file comes back with its content as an untracked file.
#[tokio::test]
async fn intent_to_add_degrades_to_untracked() {
    let r = TestRepo::new();
    r.write("base.txt", "b\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.write("n.txt", "content\n");
    r.git(&["add", "-N", "n.txt"]);
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    let snap = create(&cx, "x", &strings(&["n.txt"]), &[]).await.unwrap();
    std::fs::remove_file(r.path().join("n.txt")).unwrap();
    r.git(&["rm", "-q", "--cached", "n.txt"]);
    restore(&cx, &snap).await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("n.txt")).unwrap(), "content\n");
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "");
    assert_eq!(r.git(&["ls-files", "--others", "--exclude-standard"]), "n.txt");
}

#[tokio::test]
async fn untracked_directories_and_ignored_files_round_trip() {
    let r = TestRepo::new();
    r.write(".gitignore", "*.log\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.write("dir/one.txt", "1\n");
    r.write("dir/sub/two.txt", "2\n");
    r.write("x.log", "ignored\n");
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    let list = strings(&["dir", "x.log"]);
    let snap = create(&cx, "clean -x", &list, &list).await.unwrap();
    let files = strings(&["dir/one.txt", "dir/sub/two.txt", "x.log"]);
    assert_eq!((&snap.paths, &snap.untracked), (&files, &files), "P holds files only");
    std::fs::remove_dir_all(r.path().join("dir")).unwrap();
    std::fs::remove_file(r.path().join("x.log")).unwrap();
    restore(&cx, &snap).await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("dir/sub/two.txt")).unwrap(), "2\n");
    assert_eq!(std::fs::read_to_string(r.path().join("dir/one.txt")).unwrap(), "1\n");
    assert_eq!(std::fs::read_to_string(r.path().join("x.log")).unwrap(), "ignored\n");
}

/// A tracked directory stands for its index entries; a worktree-only one that
/// isn't in `untracked` (the op doesn't delete it) holds nothing of P.
#[tokio::test]
async fn a_tracked_directory_is_its_index_entries() {
    let r = TestRepo::new();
    r.write("src/a.txt", "a\n");
    r.write("src/deep/b.txt", "b\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.write("src/a.txt", "changed\n");
    r.write("src/new.txt", "untracked, kept\n");
    r.write("loose/c.txt", "untracked\n");
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    let snap = create(&cx, "checkout -- src", &strings(&["src", "loose"]), &[]).await.unwrap();
    assert_eq!(snap.paths, strings(&["src/a.txt", "src/deep/b.txt"]));
    assert!(snap.untracked.is_empty());
    r.git(&["checkout", "--", "src"]);
    restore(&cx, &snap).await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("src/a.txt")).unwrap(), "changed\n");
    assert_eq!(std::fs::read_to_string(r.path().join("src/new.txt")).unwrap(), "untracked, kept\n");
}

#[tokio::test]
async fn restore_tolerates_a_directory_where_a_path_was_absent() {
    let r = dirty_repo();
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    let snap = create(&cx, "x", &strings(&["a.txt", "d.txt"]), &[]).await.unwrap();
    r.write("d.txt/inner.txt", "now a dir\n");
    restore(&cx, &snap).await.unwrap();
    assert!(r.path().join("d.txt/inner.txt").exists());
}

/// A path whose metadata can't be read (permission denied) fails the snapshot;
/// only "not found" and "not a directory" mean no file.
#[cfg(unix)] // permission bits (Windows has none; git keeps the executable bit in the index)
#[tokio::test]
async fn an_unreadable_path_fails_the_snapshot() {
    let r = TestRepo::new();
    r.write("locked/f.txt", "f\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "base"]);
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    crate::platform::fs::set_mode(r.path().join("locked"), 0o000).unwrap();
    let res = create(&cx, "x", &strings(&["locked/f.txt"]), &[]).await;
    crate::platform::fs::set_mode(r.path().join("locked"), 0o755).unwrap();
    assert!(res.is_err(), "{res:?}");
}

/// Permission bits come back exactly, under `core.fileMode=false` too.
#[cfg(unix)] // permission bits (Windows has none; git keeps the executable bit in the index)
#[tokio::test]
async fn permission_bits_round_trip() {
    let r = TestRepo::new();
    r.git(&["config", "core.fileMode", "false"]);
    r.write("t.sh", "tracked\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.write("u.txt", "untracked secret\n");
    let mode = |p: &str| crate::platform::fs::mode(&std::fs::metadata(r.path().join(p)).unwrap()) & 0o7777;
    let set = |p: &str, m: u32| crate::platform::fs::set_mode(r.path().join(p), m).unwrap();
    set("t.sh", 0o750);
    set("u.txt", 0o600);
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    let snap = create(&cx, "x", &strings(&["t.sh", "u.txt"]), &strings(&["u.txt"])).await.unwrap();
    set("t.sh", 0o644);
    std::fs::remove_file(r.path().join("u.txt")).unwrap();
    restore(&cx, &snap).await.unwrap();
    assert_eq!((mode("t.sh"), mode("u.txt")), (0o750, 0o600));
    // A journal written before the field still loads.
    let old: Snapshot = serde_json::from_str(r#"{"commit":"w","paths":[],"untracked":[]}"#).unwrap();
    assert!(old.modes.is_empty());
}

/// A gitlink in P snapshots and restores (its commit isn't in this repository).
#[tokio::test]
async fn a_gitlink_in_p_snapshots_and_restores() {
    let r = TestRepo::new();
    r.commit("base");
    let inner = r.path().join("emb");
    std::fs::create_dir_all(&inner).unwrap();
    r.git_in(&inner, &["init", "-q"]);
    std::fs::write(inner.join("e.txt"), "e\n").unwrap();
    r.git_in(&inner, &["add", "."]);
    r.git_in(&inner, &["-c", "user.name=x", "-c", "user.email=x@x", "commit", "-q", "-m", "inner"]);
    r.git(&["add", "emb"]);
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    let staged = r.git(&["ls-files", "-s", "emb"]);
    let snap = create(&cx, "x", &strings(&["emb"]), &[]).await.unwrap();
    r.git(&["rm", "-q", "-f", "--cached", "emb"]);
    restore(&cx, &snap).await.unwrap();
    assert_eq!(r.git(&["ls-files", "-s", "emb"]), staged);
    assert!(inner.join("e.txt").exists() && inner.join(".git").exists());
}

/// I and W are edited along P's paths only, not built in a temp index of the whole tree:
/// with every changed path in P they must still be the trees git itself writes, I the
/// index's (`write-tree`) and W the tracked worktree's (`stash create`), across the shapes
/// a tree edit can get wrong: nested folders that empty or appear, a file where a folder
/// was (and back), renames, modes, symlinks and binary files.
#[cfg(unix)]
#[tokio::test]
async fn i_and_w_are_the_trees_git_writes() {
    let r = TestRepo::new();
    for i in 0..30 {
        r.write(&format!("src/m{}/f{i}.txt", i % 4), &format!("{i}\n"));
    }
    r.write("deep/a/b/c.txt", "c\n");
    r.write("gone/only.txt", "only\n");
    r.write("both.txt", "1\n2\n3\n");
    r.write("old.txt", "renamed\n");
    r.write("tool.sh", "echo\n");
    r.write("x", "a file, then a folder\n");
    r.write("y/inner.txt", "a folder, then a file\n");
    r.write_bytes("img.bin", &[0, 1, 2, 255, 0]);
    std::os::unix::fs::symlink("both.txt", r.path().join("link")).unwrap();
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.write("deep/a/b/c.txt", "c edited\n");
    std::fs::remove_file(r.path().join("gone/only.txt")).unwrap();
    r.write("both.txt", "1 staged\n2\n3\n");
    r.git(&["add", "both.txt"]);
    r.write("both.txt", "1 staged\n2\n3 unstaged\n");
    std::fs::create_dir_all(r.path().join("new")).unwrap();
    r.git(&["mv", "old.txt", "new/place.txt"]);
    crate::platform::fs::set_mode(r.path().join("tool.sh"), 0o755).unwrap();
    r.write_bytes("img.bin", &[9, 0, 8, 0]);
    std::fs::remove_file(r.path().join("link")).unwrap();
    std::os::unix::fs::symlink("tool.sh", r.path().join("link")).unwrap();
    r.git(&["rm", "-q", "--cached", "x"]);
    std::fs::remove_file(r.path().join("x")).unwrap();
    r.write("x/now.txt", "x is a folder\n");
    r.git(&["add", "x/now.txt"]);
    r.git(&["rm", "-q", "-r", "--cached", "y"]);
    std::fs::remove_dir_all(r.path().join("y")).unwrap();
    r.write("y", "y is a file\n");
    r.git(&["add", "y"]);
    r.write("added/n.txt", "staged new\n");
    r.git(&["add", "added/n.txt"]);
    let p = strings(&[
        "added/n.txt",
        "both.txt",
        "deep/a/b/c.txt",
        "gone/only.txt",
        "img.bin",
        "link",
        "new/place.txt",
        "old.txt",
        "tool.sh",
        "x",
        "x/now.txt",
        "y",
        "y/inner.txt",
    ]);
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    let snap = create(&cx, "x", &p, &[]).await.unwrap();
    let (w, i, _) = trees(r.path(), &snap).unwrap();
    assert_eq!(i, r.git(&["write-tree"]), "I is the index's tree");
    let stash = r.git(&["stash", "create"]);
    assert_eq!(w, r.git(&["rev-parse", &format!("{stash}^{{tree}}")]), "W is the tracked worktree's tree");
    // And a restore over a reset brings both back.
    let before = (split(&r), r.git(&["status", "--porcelain"]));
    r.git(&["reset", "-q", "--hard"]);
    restore(&cx, &snap).await.unwrap();
    assert_eq!((split(&r), r.git(&["status", "--porcelain"])), before);
}

/// A repository standing where a file of the snapshot goes back is
/// refused in words by the restore itself, and nothing changes.
#[tokio::test]
async fn restore_refuses_a_repository_standing_at_a_snapshot_path() {
    let r = dirty_repo();
    let tmp = tempfile::tempdir().unwrap();
    let (cli, token) = (cli(), WriteToken::for_tests());
    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
    let snap = create(&cx, "x", &strings(&["a.txt", "c.txt"]), &strings(&["c.txt"])).await.unwrap();
    destroy(&r);
    std::fs::create_dir(r.path().join("c.txt")).unwrap();
    r.git_in(&r.path().join("c.txt"), &["init", "-q"]);
    let before = split(&r);
    let err = restore(&cx, &snap).await.unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str()),
        (GbErrorKind::InvalidInput, "c.txt is a repository in the way of the restore: move it first")
    );
    assert_eq!(split(&r), before, "nothing changed");
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "a1\n", "W wasn't checked out either");
    assert!(r.path().join("c.txt/.git").is_dir());
}

/// Snapshots made here and by git are the same commits, of every kind of path: a rename's two sides, a mode, a file
/// for a folder, an intent to add, conversions and filters, names of all sorts, untracked files.
#[tokio::test]
async fn a_snapshot_made_here_is_the_one_git_makes() {
    for r in TestRepo::both() {
        let ten = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";
        r.write(".gitattributes", "*.flt filter=up\n*.lf eol=lf\n*.auto text=auto\n");
        r.git(&["config", "filter.up.clean", "sed s/shown/STORED/"]);
        for f in [
            "m", "s", "gone", "gone2", "ren", "mode", "f2d", "d2f/x", "e.flt", "e.lf", "e.auto", "d/a b", "-x",
            "d/\u{e9}",
        ] {
            r.write(f, ten);
        }
        r.git(&["add", "."]);
        r.git(&["commit", "-q", "-m", "one"]);
        for f in ["m", "s", "e.flt", "e.lf"] {
            r.write(f, &ten.replace("5\n", "shown\n"));
        }
        r.git(&["add", "."]);
        r.git(&["mv", "ren", "d/renamed"]);
        r.git(&["rm", "-q", "--cached", "gone2"]);
        r.git(&["update-index", "--chmod=+x", "mode"]);
        std::fs::remove_file(r.path().join("gone")).unwrap();
        std::fs::remove_file(r.path().join("f2d")).unwrap();
        r.write("f2d/in", "in\n");
        std::fs::remove_dir_all(r.path().join("d2f")).unwrap();
        r.write("d2f", "file\n");
        for f in ["m", "e.flt", "e.lf", "e.auto", "d/a b", "-x", "d/\u{e9}", "d/renamed"] {
            r.write(f, &ten.replace("8\n", "shown\r\n"));
        }
        for f in ["n", "deep/er/n", "n.flt", "n.auto", "ita"] {
            r.write(f, "shown\r\n");
        }
        r.git(&["add", "-N", "ita"]);
        let tracked = [
            "m",
            "s",
            "gone",
            "gone2",
            "ren",
            "mode",
            "f2d",
            "d2f",
            "d2f/x",
            "e.flt",
            "e.lf",
            "e.auto",
            "d/a b",
            "-x",
            "d/\u{e9}",
            "d/renamed",
            "ita",
            "never/there",
        ];
        let untracked = ["n", "deep/er/n", "n.flt", "n.auto", "f2d/in"];
        let mut sets: Vec<(Vec<&str>, Vec<&str>)> = tracked.iter().map(|p| (vec![*p], vec![])).collect();
        sets.extend(untracked.iter().map(|p| (vec!["m"], vec![*p])));
        sets.extend([(tracked.to_vec(), untracked.to_vec()), (vec!["m", "s"], vec!["n", "deep"]), (vec![], vec![])]);
        for config in ["false", "true"] {
            r.git(&["config", "core.autocrlf", config]);
            for (tracked, untracked) in &sets {
                let mut commits = Vec::new();
                let mut ran = Vec::new();
                // A variable only git knows: nothing is made here.
                for by_git in [false, true] {
                    let mut env = isolated_git_env();
                    env.push(("GIT_AUTHOR_DATE".into(), "@1767300000 +0200".into()));
                    env.push(("GIT_COMMITTER_DATE".into(), "@1767300060 -0330".into()));
                    if by_git {
                        env.push(("GIT_UNKNOWN_HERE".into(), "1".into()));
                    }
                    let log = Arc::new(CommandLog::new(100));
                    let cli = GitCli::new(log.clone()).with_env(env);
                    let (tmp, token) = (tempfile::tempdir().unwrap(), WriteToken::for_tests());
                    let cx = SnapshotCx { cli: &cli, token: &token, root: r.path(), tmp: tmp.path() };
                    let paths = strings(&[&tracked[..], untracked].concat());
                    let snap = create(&cx, "x", &paths, &strings(untracked)).await.unwrap();
                    restore_check(&r, &snap);
                    commits.push(snap);
                    ran.push(log.entries().len());
                }
                assert_eq!(commits[0].commit, commits[1].commit, "{tracked:?} {untracked:?} autocrlf={config}");
                assert!(ran[0] < ran[1], "git made less: {ran:?}");
            }
        }
        r.git(&["fsck", "--strict", "--no-dangling"]);
    }
}

/// Everything a restore reads is stored.
fn restore_check(r: &TestRepo, snap: &Snapshot) {
    r.git(&["rev-list", "--objects", "--quiet", &snap.commit]);
}

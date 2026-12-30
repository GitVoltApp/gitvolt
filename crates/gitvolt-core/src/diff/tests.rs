use super::*;
use crate::log::CommandLog;
use crate::testing::{TestRepo, fixtures, isolated_git_env};
use std::sync::Arc;

fn cli() -> GitCli {
    GitCli::new(Arc::new(CommandLog::new(100))).with_env(isolated_git_env())
}

fn setup() -> (TestRepo, gix::ThreadSafeRepository) {
    let r = TestRepo::new();
    fixtures::details(&r);
    let repo = gix::ThreadSafeRepository::discover(r.path()).unwrap();
    (r, repo)
}

fn by_path(list: &FileListPayload) -> HashMap<&str, &FileChange> {
    list.files.iter().map(|f| (f.path.as_str(), f)).collect()
}

#[test]
fn parses_raw_and_numstat_with_renames_binary_and_newlines() {
    let o = |c: char| c.to_string().repeat(40);
    let z = "0".repeat(40);
    let raw = format!(
        ":100644 100644 {a} {b} R073\0a.txt\0b new.txt\0:100644 100644 {c} {d} M\0bin.dat\0:000000 100644 {z} {e} A\0new\nline.txt\0:160000 160000 {a} {b} M\0sub\01\t0\t\0a.txt\0b new.txt\0-\t-\tbin.dat\01\t0\tnew\nline.txt\01\t1\tsub\0",
        a = o('a'),
        b = o('b'),
        c = o('c'),
        d = o('d'),
        e = o('e'),
    );
    let ch = parse_raw_numstat(raw.as_bytes()).unwrap();
    assert_eq!(ch.len(), 4);
    assert_eq!((ch[0].status, ch[0].old_path.as_deref(), ch[0].path.as_str()), ('R', Some("a.txt"), "b new.txt"));
    assert_eq!((ch[0].additions, ch[0].deletions), (Some(1), Some(0)));
    assert_eq!((ch[1].additions, ch[1].deletions), (None, None), "binary");
    assert_eq!(ch[2].path, "new\nline.txt");
    assert!(is_null_oid(&ch[2].old_oid));
    assert_eq!(ch[2].old_mode, 0);
    assert_eq!((ch[3].new_mode, ch[3].additions), (SUBMODULE_MODE, Some(1)));
}

#[test]
fn empty_output_is_no_changes_and_garbage_is_an_error() {
    assert!(parse_raw_numstat(b"").unwrap().is_empty());
    assert!(parse_raw_numstat(b":100644 M\0x\0").is_err());
}

#[tokio::test]
async fn rename_commit_lists_every_change_with_its_blob_sources() {
    let (r, repo) = setup();
    let id = r.git(&["rev-parse", "HEAD^1"]);
    let list = file_list(&repo, &cli(), r.path(), &DiffSpec::Commit { id, parent: 0 }, None).await.unwrap();
    let mut statuses: Vec<(&str, &str)> = list.files.iter().map(|f| (f.path.as_str(), f.status.as_str())).collect();
    statuses.sort();
    assert_eq!(
        statuses,
        vec![
            ("big.txt", "A"),
            ("crlf.txt", "M"),
            ("data.bin", "M"),
            ("dir with space/\u{fc}n\u{ef}.txt", "A"),
            ("docs/manual.txt", "R"),
            ("icon.svg", "M"),
            ("logo.png", "M"),
            ("old.txt", "D"),
            ("src/app.php", "M"),
            ("ws.txt", "M")
        ]
    );
    let f = by_path(&list);
    assert_eq!(f["docs/manual.txt"].old_path.as_deref(), Some("docs/guide.txt"));
    assert_eq!((f["docs/manual.txt"].additions, f["docs/manual.txt"].deletions), (Some(1), Some(1)));
    assert_eq!((f["logo.png"].additions, f["logo.png"].deletions), (None, None), "binary");
    assert_eq!(f["old.txt"].new, BlobSource::Absent);
    assert_eq!(f["big.txt"].old, BlobSource::Absent);
    assert_eq!(f["src/app.php"].new, BlobSource::Object { oid: r.git(&["rev-parse", "HEAD^1:src/app.php"]) });
    assert!(list.added > 80_000, "big.txt's lines count toward the total");
}

#[tokio::test]
async fn merge_commit_diffs_against_chosen_parent() {
    let (r, repo) = setup();
    let head = r.git(&["rev-parse", "HEAD"]);
    let first =
        file_list(&repo, &cli(), r.path(), &DiffSpec::Commit { id: head.clone(), parent: 0 }, None).await.unwrap();
    assert_eq!(first.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), vec!["feature.txt"]);
    let second =
        file_list(&repo, &cli(), r.path(), &DiffSpec::Commit { id: head.clone(), parent: 1 }, None).await.unwrap();
    assert_eq!(second.files.len(), 10);
    assert!(second.files.iter().all(|f| f.path != "feature.txt"));
    let err = file_list(&repo, &cli(), r.path(), &DiffSpec::Commit { id: head, parent: 2 }, None).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InvalidInput);
}

#[tokio::test]
async fn root_commit_lists_every_file_as_added() {
    let (r, repo) = setup();
    let root = r.git(&["rev-list", "--max-parents=0", "HEAD"]);
    let list = file_list(&repo, &cli(), r.path(), &DiffSpec::Commit { id: root, parent: 0 }, None).await.unwrap();
    assert_eq!(list.files.len(), 10);
    assert!(list.files.iter().all(|f| f.status == "A" && f.old == BlobSource::Absent));
}

#[tokio::test]
async fn compare_matches_the_direct_diff_and_rejects_non_ids() {
    let (r, repo) = setup();
    let root = r.git(&["rev-list", "--max-parents=0", "HEAD"]);
    let rename = r.git(&["rev-parse", "HEAD^1"]);
    let cmp = file_list(&repo, &cli(), r.path(), &DiffSpec::Compare { from: root.clone(), to: rename.clone() }, None)
        .await
        .unwrap();
    let direct =
        file_list(&repo, &cli(), r.path(), &DiffSpec::Commit { id: rename.clone(), parent: 0 }, None).await.unwrap();
    assert_eq!(cmp.files, direct.files);
    let back =
        file_list(&repo, &cli(), r.path(), &DiffSpec::Compare { from: rename.clone(), to: root }, None).await.unwrap();
    let f = by_path(&back);
    assert_eq!((f["old.txt"].status.as_str(), f["big.txt"].status.as_str()), ("A", "D"));
    let bad =
        file_list(&repo, &cli(), r.path(), &DiffSpec::Compare { from: "--output=/tmp/x".into(), to: rename }, None)
            .await
            .unwrap_err();
    assert_eq!(bad.kind, GbErrorKind::InvalidInput);
}

#[tokio::test]
async fn wip_lists_staged_unstaged_and_untracked() {
    let (r, repo) = setup();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let name = wt.to_string_lossy().into_owned();
    let staged = file_list(&repo, &cli(), r.path(), &DiffSpec::Wip { worktree: name.clone(), staged: true }, Some(&wt))
        .await
        .unwrap();
    assert_eq!(staged.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), vec!["src/app.php"]);
    assert!(matches!(staged.files[0].new, BlobSource::Object { .. }), "the staged side is the index blob");
    let unstaged =
        file_list(&repo, &cli(), r.path(), &DiffSpec::Wip { worktree: name.clone(), staged: false }, Some(&wt))
            .await
            .unwrap();
    assert_eq!(
        unstaged.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        vec!["docs/manual.txt", "notes.txt"]
    );
    let worktree = BlobSource::Worktree { worktree: name };
    assert_eq!(unstaged.files[0].new, worktree);
    assert!(matches!(unstaged.files[0].old, BlobSource::Object { .. }), "the unstaged old side is the index blob");
    assert_eq!(
        (unstaged.files[1].status.as_str(), unstaged.files[1].additions, &unstaged.files[1].new),
        ("A", Some(1), &worktree)
    );
}

/// The watcher passes the line counts it already has for untracked files nobody wrote to
/// since: those files aren't read again (a bogus count proves it); the others are.
#[tokio::test]
async fn wip_lists_reuse_the_given_untracked_counts() {
    let (r, repo) = setup();
    r.write("fresh.txt", "a\nb\nc\n");
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let entries = status(&cli(), &wt).await.unwrap();
    let reuse = HashMap::from([("notes.txt".to_string(), Some(99))]);
    let (_, unstaged) = wip_lists(&repo, &cli(), &wt, entries, &reuse, None).await.unwrap();
    let f = by_path(&unstaged);
    assert_eq!(f["notes.txt"].additions, Some(99), "reused, not re-read");
    assert_eq!(f["fresh.txt"].additions, Some(3), "counted");
}

/// A diff runs only for a side `git status` lists a change on, and the lists are what the
/// diffs give.
#[tokio::test]
async fn wip_lists_diff_only_the_sides_status_lists() {
    let (r, repo) = setup();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "everything"]);
    // Counts only git can give (`counts::records`).
    r.git(&["config", "diff.algorithm", "patience"]);
    let log = Arc::new(CommandLog::new(100));
    let cli = GitCli::new(log.clone()).with_env(isolated_git_env());
    let diffs = |since: u64| {
        log.entries()
            .iter()
            .filter(|e| e.id > since && e.args.iter().any(|a| a == "diff"))
            .map(|e| e.args.contains(&"--cached".to_string()))
            .collect::<Vec<_>>()
    };
    let lists = async |cli: &GitCli| {
        let since = log.next_id();
        let entries = status(cli, &wt).await.unwrap();
        let (staged, unstaged) = wip_lists(&repo, cli, &wt, entries, &HashMap::new(), None).await.unwrap();
        let names = |l: &FileListPayload| l.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>();
        (names(&staged), names(&unstaged), diffs(since))
    };
    assert_eq!(lists(&cli).await, (vec![], vec![], vec![]), "clean: no diff");
    r.write("u.txt", "untracked\n");
    assert_eq!(lists(&cli).await, (vec![], vec!["u.txt".to_string()], vec![]), "untracked only: still no diff");
    r.write("src/app.php", "changed\n");
    assert_eq!(
        lists(&cli).await,
        (vec![], vec!["src/app.php".to_string(), "u.txt".to_string()], vec![false]),
        "the unstaged diff alone"
    );
    r.git(&["add", "src/app.php"]);
    assert_eq!(
        lists(&cli).await,
        (vec!["src/app.php".to_string()], vec!["u.txt".to_string()], vec![true]),
        "the staged diff alone"
    );
    r.git(&["config", "--unset", "diff.algorithm"]);
    assert_eq!(
        lists(&cli).await,
        (vec!["src/app.php".to_string()], vec!["u.txt".to_string()], vec![]),
        "no diff: the counts are made here"
    );
}

/// The unstaged diff names the tracked paths status found changed (literally: `many/f1[0-9].txt`
/// is a file name here, not a glob of ten of the others), not the whole worktree, so the 200
/// stat-dirty files beside them aren't re-read; and under a permit it refreshes like a terminal's
/// `git diff`, listing no phantom.
#[tokio::test]
async fn the_unstaged_diff_covers_the_paths_status_found_changed() {
    // `*` would be the plainest glob, but Windows refuses it in a file name.
    const GLOB: &str = "many/f1[0-9].txt";
    let r = TestRepo::new();
    r.write("a.txt", "a\n");
    r.write(GLOB, "glob\n");
    for i in 0..200 {
        r.write(&format!("many/f{i}.txt"), "same\n");
    }
    r.commit_all_as("c", "Ada Lovelace", "ada@example.com");
    // Counts only git can give (`counts::records`).
    r.git(&["config", "diff.algorithm", "patience"]);
    let repo = gix::ThreadSafeRepository::discover(r.path()).unwrap();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    for i in 0..200 {
        let f = std::fs::File::options().write(true).open(wt.join(format!("many/f{i}.txt"))).unwrap();
        f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(300)).unwrap();
    }
    r.write(GLOB, "changed\n");
    let log = Arc::new(CommandLog::new(100));
    let cli = GitCli::new(log.clone()).with_env(isolated_git_env());
    let entries = status(&cli, &wt).await.unwrap();
    let gate = Arc::default();
    let permit = RefreshPermit::try_read(&gate).unwrap();
    let since = log.next_id();
    let (_, unstaged) = wip_lists(&repo, &cli, &wt, entries, &HashMap::new(), Some(&permit)).await.unwrap();
    assert_eq!(unstaged.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), [GLOB]);
    let diffs: Vec<Vec<String>> = log.entries().into_iter().filter(|e| e.id >= since).map(|e| e.args).collect();
    assert_eq!(diffs.len(), 1, "{diffs:?}");
    assert_eq!(
        diffs[0].iter().skip_while(|a| *a != "--").cloned().collect::<Vec<_>>(),
        ["--", GLOB],
        "only the changed path"
    );
    assert!(
        !diffs[0].iter().any(|a| a.contains("autoRefreshIndex")),
        "a terminal's diff under a permit: {:?}",
        diffs[0]
    );
    assert!(
        r.git(&["diff-files", "--name-only"]).lines().count() == 201,
        "the stat-dirty files weren't read: still stat-dirty, beside the glob-named file"
    );
}

#[test]
fn pathspecs_go_in_argv_sized_chunks_and_too_many_mean_the_whole_worktree() {
    let paths: Vec<String> = (0..3000).map(|i| format!("dir/file-{i:05}.txt")).collect();
    let chunks = pathspec_chunks(&paths).unwrap();
    assert!(chunks.iter().all(|c| c.iter().map(|p| p.len() + 1).sum::<usize>() <= PATHSPEC_CHUNK));
    assert_eq!(chunks.len() > 1, cfg!(windows), "one command where argv holds them all");
    assert_eq!(chunks.concat(), paths, "every path, in order");
    assert_eq!(pathspec_chunks(&paths[..1]).unwrap(), vec![&paths[..1]]);
    let many: Vec<String> = (0..10_000).map(|i| format!("dir/file-{i:05}.txt")).collect();
    assert!(pathspec_chunks(&many).is_none(), "past the limit: the whole worktree");
}

#[tokio::test]
async fn commit_against_worktree_mixes_index_and_worktree_sides() {
    let (r, repo) = setup();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let name = wt.to_string_lossy().into_owned();
    let root = r.git(&["rev-list", "--max-parents=0", "HEAD"]);
    let list =
        file_list(&repo, &cli(), r.path(), &DiffSpec::Worktree { from: root, worktree: name.clone() }, Some(&wt))
            .await
            .unwrap();
    let f = by_path(&list);
    assert_eq!(f["docs/manual.txt"].status, "R");
    assert_eq!(f["docs/manual.txt"].new, BlobSource::Worktree { worktree: name });
    assert!(
        matches!(f["src/app.php"].new, BlobSource::Object { .. }),
        "staged and unchanged since: git names the index blob"
    );
    assert!(f.contains_key("feature.txt"));
    assert!(!f.contains_key("notes.txt"), "untracked files aren't part of a commit-vs-worktree diff");
}

/// Bumps a file's mtime, without touching its content, far enough into the future to defeat
/// racy-git's same-second heuristic (see `status.rs`'s `status_does_not_rewrite_the_index`).
fn bump_mtime(path: &Path) {
    let f = std::fs::File::options().write(true).open(path).unwrap();
    let modified = f.metadata().unwrap().modified().unwrap();
    f.set_modified(modified + std::time::Duration::from_secs(120)).unwrap();
}

/// A stat-dirty (mtime bumped) but content-identical file must not be listed by either
/// porcelain diff, and without a refresh permit, running them must never touch `.git/index`
/// (byte-for-byte, mtime included): plain `git diff` refreshes the index for exactly this
/// case (`diff.autoRefreshIndex` defaults to true), even with `GIT_OPTIONAL_LOCKS=0`.
#[tokio::test]
async fn stat_dirty_unchanged_file_is_not_listed_and_index_is_untouched() {
    let r = TestRepo::new();
    r.write("f.txt", "hello\n");
    r.commit_all_as("c", "Ada Lovelace", "ada@example.com");
    let repo = gix::ThreadSafeRepository::discover(r.path()).unwrap();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let name = wt.to_string_lossy().into_owned();
    let root = r.git(&["rev-parse", "HEAD"]);

    bump_mtime(&wt.join("f.txt"));

    let index_path = wt.join(".git/index");
    let before_bytes = std::fs::read(&index_path).unwrap();
    let before_mtime = std::fs::metadata(&index_path).unwrap().modified().unwrap();

    let wip = file_list(&repo, &cli(), r.path(), &DiffSpec::Wip { worktree: name.clone(), staged: false }, Some(&wt))
        .await
        .unwrap();
    assert!(
        wip.files.iter().all(|f| f.path != "f.txt"),
        "stat-dirty but content-identical file must not be listed (Wip): {:?}",
        wip.files
    );

    let worktree_diff =
        file_list(&repo, &cli(), r.path(), &DiffSpec::Worktree { from: root, worktree: name }, Some(&wt))
            .await
            .unwrap();
    assert!(
        worktree_diff.files.iter().all(|f| f.path != "f.txt"),
        "stat-dirty but content-identical file must not be listed (Worktree): {:?}",
        worktree_diff.files
    );

    let after_bytes = std::fs::read(&index_path).unwrap();
    let after_mtime = std::fs::metadata(&index_path).unwrap().modified().unwrap();
    assert_eq!(before_bytes, after_bytes, ".git/index bytes must be unchanged by diff (Wip/Worktree)");
    assert_eq!(before_mtime, after_mtime, ".git/index mtime must be unchanged by diff (Wip/Worktree)");
}

/// The companion case: a file that's both stat-dirty *and* really changed must still be
/// listed, by both specs. The phantom-entry filter must not swallow real changes.
#[tokio::test]
async fn stat_dirty_and_really_changed_file_is_still_listed() {
    let r = TestRepo::new();
    r.write("f.txt", "hello\n");
    r.commit_all_as("c", "Ada Lovelace", "ada@example.com");
    let repo = gix::ThreadSafeRepository::discover(r.path()).unwrap();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let name = wt.to_string_lossy().into_owned();
    let root = r.git(&["rev-parse", "HEAD"]);

    r.write("f.txt", "hello\nworld\n");
    bump_mtime(&wt.join("f.txt"));

    let wip = file_list(&repo, &cli(), r.path(), &DiffSpec::Wip { worktree: name.clone(), staged: false }, Some(&wt))
        .await
        .unwrap();
    assert_eq!(
        wip.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        vec!["f.txt"],
        "a real change must still be listed (Wip)"
    );

    let worktree_diff =
        file_list(&repo, &cli(), r.path(), &DiffSpec::Worktree { from: root, worktree: name }, Some(&wt))
            .await
            .unwrap();
    assert!(
        worktree_diff.files.iter().any(|f| f.path == "f.txt"),
        "a real change must still be listed (Worktree): {:?}",
        worktree_diff.files
    );
}

/// A binary's numstat is always `-\t-\tpath` (`has_numstat` is
/// true even when nothing changed), so a stat-dirty-but-byte-identical binary must still be
/// dropped via the `dirty`/`git status` cross-check, not kept just because it has a numstat
/// record. And, as ever, no write to `.git/index`.
#[tokio::test]
async fn stat_dirty_unchanged_binary_is_not_listed_and_index_is_untouched() {
    let r = TestRepo::new();
    r.write_bytes("f.bin", b"\x00\x01\x02binary data\x00");
    r.commit_all_as("c", "Ada Lovelace", "ada@example.com");
    let repo = gix::ThreadSafeRepository::discover(r.path()).unwrap();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let name = wt.to_string_lossy().into_owned();
    let root = r.git(&["rev-parse", "HEAD"]);

    bump_mtime(&wt.join("f.bin"));

    let index_path = wt.join(".git/index");
    let before_bytes = std::fs::read(&index_path).unwrap();
    let before_mtime = std::fs::metadata(&index_path).unwrap().modified().unwrap();

    let wip = file_list(&repo, &cli(), r.path(), &DiffSpec::Wip { worktree: name.clone(), staged: false }, Some(&wt))
        .await
        .unwrap();
    assert!(
        wip.files.iter().all(|f| f.path != "f.bin"),
        "stat-dirty but byte-identical binary must not be listed (Wip): {:?}",
        wip.files
    );

    let worktree_diff =
        file_list(&repo, &cli(), r.path(), &DiffSpec::Worktree { from: root, worktree: name }, Some(&wt))
            .await
            .unwrap();
    assert!(
        worktree_diff.files.iter().all(|f| f.path != "f.bin"),
        "stat-dirty but byte-identical binary must not be listed (Worktree): {:?}",
        worktree_diff.files
    );

    let after_bytes = std::fs::read(&index_path).unwrap();
    let after_mtime = std::fs::metadata(&index_path).unwrap().modified().unwrap();
    assert_eq!(before_bytes, after_bytes, ".git/index bytes must be unchanged by diff (Wip/Worktree, binary)");
    assert_eq!(before_mtime, after_mtime, ".git/index mtime must be unchanged by diff (Wip/Worktree, binary)");
}

/// The companion case for a binary: stat-dirty *and* really changed must still be listed.
#[tokio::test]
async fn stat_dirty_binary_that_really_changed_is_still_listed() {
    let r = TestRepo::new();
    r.write_bytes("f.bin", b"\x00\x01\x02binary data\x00");
    r.commit_all_as("c", "Ada Lovelace", "ada@example.com");
    let repo = gix::ThreadSafeRepository::discover(r.path()).unwrap();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let name = wt.to_string_lossy().into_owned();
    let root = r.git(&["rev-parse", "HEAD"]);

    r.write_bytes("f.bin", b"\x00\x01\x02different binary\x00");
    bump_mtime(&wt.join("f.bin"));

    let wip = file_list(&repo, &cli(), r.path(), &DiffSpec::Wip { worktree: name.clone(), staged: false }, Some(&wt))
        .await
        .unwrap();
    assert_eq!(
        wip.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        vec!["f.bin"],
        "a real binary change must still be listed (Wip)"
    );

    let worktree_diff =
        file_list(&repo, &cli(), r.path(), &DiffSpec::Worktree { from: root, worktree: name }, Some(&wt))
            .await
            .unwrap();
    assert!(
        worktree_diff.files.iter().any(|f| f.path == "f.bin"),
        "a real binary change must still be listed (Worktree): {:?}",
        worktree_diff.files
    );
}

/// A binary edited in a commit after `from`, clean in the worktree: `status` calls it clean, but
/// it differs from `from`, so Compare with working tree must list it.
#[tokio::test]
async fn worktree_compare_with_an_older_commit_keeps_a_binary_changed_since() {
    let r = TestRepo::new();
    r.write_bytes("f.bin", b"\x00\x01old\x00");
    r.commit_all_as("c1", "Ada Lovelace", "ada@example.com");
    let from = r.git(&["rev-parse", "HEAD"]);
    r.write_bytes("f.bin", b"\x00\x01newer\x00");
    r.commit_all_as("c2", "Ada Lovelace", "ada@example.com");
    let repo = gix::ThreadSafeRepository::discover(r.path()).unwrap();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let name = wt.to_string_lossy().into_owned();
    let list =
        file_list(&repo, &cli(), r.path(), &DiffSpec::Worktree { from, worktree: name }, Some(&wt)).await.unwrap();
    assert_eq!(list.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), vec!["f.bin"]);
}

/// Advances a nested git repository's own HEAD (used to build a "dirty submodule" scenario:
/// a gitlink whose checkout has moved past what the superproject's index records).
fn commit_in(dir: &Path, msg: &str) -> String {
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .envs(isolated_git_env())
            .env("GIT_AUTHOR_DATE", "@1767225600 +0000")
            .env("GIT_COMMITTER_DATE", "@1767225600 +0000")
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        out
    };
    git(&["add", "-A"]);
    git(&["-c", "commit.gpgsign=false", "commit", "-q", "-m", msg]);
    String::from_utf8(git(&["rev-parse", "HEAD"]).stdout).unwrap().trim().to_string()
}

#[tokio::test]
async fn unmerged_wip_path_is_listed_once() {
    let r = TestRepo::new();
    r.write("conflict.txt", "base\n");
    r.commit_all_as("base", "Ada Lovelace", "ada@example.com");
    r.switch_new("a");
    r.write("conflict.txt", "A content\n");
    r.commit_all_as("a", "Ada Lovelace", "ada@example.com");
    r.switch("main");
    r.write("conflict.txt", "B content\n");
    r.commit_all_as("b", "Ada Lovelace", "ada@example.com");
    let _ = r.try_git(&["merge", "-q", "--no-ff", "a"]); // conflicts; left unresolved on purpose
    let stage2 = r.git(&["rev-parse", ":2:conflict.txt"]);

    let repo = gix::ThreadSafeRepository::discover(r.path()).unwrap();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let name = wt.to_string_lossy().into_owned();
    let list = file_list(&repo, &cli(), r.path(), &DiffSpec::Wip { worktree: name.clone(), staged: false }, Some(&wt))
        .await
        .unwrap();
    let matches: Vec<&FileChange> = list.files.iter().filter(|f| f.path == "conflict.txt").collect();
    assert_eq!(matches.len(), 1, "the conflicted path must not appear twice: {:?}", list.files);
    let f = matches[0];
    assert_eq!(f.status, "U");
    assert_eq!(f.old, BlobSource::Object { oid: stage2 }, "old is the stage-2 (\"ours\") blob");
    assert_eq!(f.new, BlobSource::Worktree { worktree: name });
    assert_eq!((f.additions, f.deletions), (Some(4), Some(0)));
    assert_eq!(list.added, 4, "the M record's counts must be totalled once, not twice");
}

/// Conflicted rows say what kind of conflict they are.
#[tokio::test]
async fn unmerged_wip_rows_carry_their_conflict_kind() {
    let r = TestRepo::new();
    crate::testing::fixtures::wip_conflict(&r);
    let repo = gix::ThreadSafeRepository::open(r.path()).unwrap();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let name = wt.display().to_string();
    let list =
        file_list(&repo, &cli(), r.path(), &DiffSpec::Wip { worktree: name, staged: false }, Some(&wt)).await.unwrap();
    let c = list.files.iter().find(|f| f.path == "c.txt").unwrap();
    assert_eq!(c.conflict, Some(crate::payload::ConflictKind::BothModified));
    let side = list.files.iter().find(|f| f.path == "side.txt").unwrap();
    assert_eq!(side.conflict, None);
}

#[tokio::test]
async fn dirty_submodule_resolves_to_its_checked_out_head() {
    let r = TestRepo::new();
    r.write("root.txt", "root\n");
    r.commit_all_as("root", "Ada Lovelace", "ada@example.com");
    let sub_dir = r.path().join("vendor/lib");
    std::fs::create_dir_all(&sub_dir).unwrap();
    let init = std::process::Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .current_dir(&sub_dir)
        .envs(isolated_git_env())
        .output()
        .unwrap();
    assert!(init.status.success(), "{}", String::from_utf8_lossy(&init.stderr));
    std::fs::write(sub_dir.join("f.txt"), "one\n").unwrap();
    commit_in(&sub_dir, "sub one");
    r.git(&["add", "vendor/lib"]); // any directory holding its own .git stages as a gitlink
    r.commit_all_as("add submodule", "Ada Lovelace", "ada@example.com");
    std::fs::write(sub_dir.join("f.txt"), "two\n").unwrap();
    let oid2 = commit_in(&sub_dir, "sub two"); // advances the checkout past the index's record

    let repo = gix::ThreadSafeRepository::discover(r.path()).unwrap();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let name = wt.to_string_lossy().into_owned();
    let list =
        file_list(&repo, &cli(), r.path(), &DiffSpec::Wip { worktree: name, staged: false }, Some(&wt)).await.unwrap();
    let f = list.files.iter().find(|f| f.path == "vendor/lib").unwrap();
    assert!(f.submodule);
    assert_eq!(
        f.new,
        BlobSource::Submodule { oid: oid2 },
        "resolved to what's actually checked out, not the null oid git printed"
    );
}

/// A WIP submodule row says what `git status` says of it, and an uninitialised one says so.
#[tokio::test]
async fn wip_submodule_rows_carry_their_state() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    let parser = r.path().join("vendor/parser");
    r.git_in(&parser, &["checkout", "-q", "HEAD~1"]);
    std::fs::write(parser.join("part_0.txt"), "edited\n").unwrap();
    std::fs::write(parser.join("scratch.txt"), "new\n").unwrap();
    let older = r.git_in(&parser, &["rev-parse", "HEAD"]);
    // The theme isn't initialised; a commit staged for it shows in the staged list.
    r.git(&["update-index", "--cacheinfo", &format!("160000,{older},vendor/theme")]);
    let repo = gix::ThreadSafeRepository::open(r.path()).unwrap();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let name = wt.display().to_string();
    let unstaged =
        file_list(&repo, &cli(), r.path(), &DiffSpec::Wip { worktree: name.clone(), staged: false }, Some(&wt))
            .await
            .unwrap();
    let p = unstaged.files.iter().find(|f| f.path == "vendor/parser").unwrap();
    assert_eq!(
        p.submodule_state,
        Some(SubmoduleState {
            new_commits: true,
            modified_content: true,
            untracked_content: true,
            uninitialized: false
        })
    );
    assert!(
        unstaged.files.iter().all(|f| f.path != "vendor/theme"),
        "an uninitialised submodule isn't changed: {:?}",
        unstaged.files
    );
    let staged =
        file_list(&repo, &cli(), r.path(), &DiffSpec::Wip { worktree: name, staged: true }, Some(&wt)).await.unwrap();
    let t = staged.files.iter().find(|f| f.path == "vendor/theme").unwrap();
    assert_eq!(t.submodule_state, Some(SubmoduleState { uninitialized: true, ..Default::default() }));
    // Only a submodule row has a state.
    assert!(staged.files.iter().chain(&unstaged.files).filter(|f| !f.submodule).all(|f| f.submodule_state.is_none()));
}

/// A submodule whose new commit is staged, with edits inside it left over, shows on the staged
/// side only; with nothing staged, the edits inside it still show as unstaged.
#[tokio::test]
async fn a_staged_submodule_with_only_edits_inside_isnt_listed_as_unstaged_too() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    let parser = r.path().join("vendor/parser");
    std::fs::write(parser.join("part_0.txt"), "edited\n").unwrap();
    let repo = gix::ThreadSafeRepository::open(r.path()).unwrap();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    async fn list(repo: &gix::ThreadSafeRepository, root: &Path, wt: &Path, staged: bool) -> FileListPayload {
        file_list(repo, &cli(), root, &DiffSpec::Wip { worktree: wt.display().to_string(), staged }, Some(wt))
            .await
            .unwrap()
    }
    let unstaged = list(&repo, r.path(), &wt, false).await;
    let p = unstaged.files.iter().find(|f| f.path == "vendor/parser").expect("edits inside, nothing staged: listed");
    assert_eq!(p.submodule_state, Some(SubmoduleState { modified_content: true, ..Default::default() }));
    // A new commit checked out and staged: the edits inside stay, but the row is staged only.
    r.git_in(&parser, &["checkout", "-q", "HEAD~1"]);
    std::fs::write(parser.join("part_0.txt"), "edited\n").unwrap();
    r.git(&["add", "vendor/parser"]);
    assert!(list(&repo, r.path(), &wt, true).await.files.iter().any(|f| f.path == "vendor/parser"));
    assert!(
        list(&repo, r.path(), &wt, false).await.files.iter().all(|f| f.path != "vendor/parser"),
        "not split across both lists"
    );
    // Moved again past what's staged: that's an unstaged change of its own.
    r.git_in(&parser, &["checkout", "-q", "--detach", "HEAD@{1}"]);
    let again = list(&repo, r.path(), &wt, false).await;
    assert!(
        again
            .files
            .iter()
            .find(|f| f.path == "vendor/parser")
            .is_some_and(|f| f.submodule_state.is_some_and(|s| s.new_commits))
    );
}

#[test]
fn submodule_head_is_absent_when_not_checked_out() {
    // Inside a real superproject (not a bare tempdir): an empty submodule directory must
    // never resolve to the *superproject's own* HEAD via upward repository discovery.
    let r = TestRepo::new();
    r.commit("root");
    let empty = r.path().join("vendor/lib");
    std::fs::create_dir_all(&empty).unwrap();
    assert_eq!(
        resolve_submodule_head(r.path(), "vendor/lib"),
        BlobSource::Absent,
        "must not fall back to the superproject's own HEAD"
    );
    assert_eq!(resolve_submodule_head(r.path(), "nope"), BlobSource::Absent, "path doesn't exist");
}

#[cfg(unix)]
#[test]
fn submodule_head_is_absent_for_a_symlinked_path() {
    let r = TestRepo::new();
    r.commit("root");
    std::os::unix::fs::symlink(".git", r.path().join("linked")).unwrap();
    assert_eq!(
        resolve_submodule_head(r.path(), "linked"),
        BlobSource::Absent,
        "a symlinked path must not be opened, even if it points at .git"
    );
}

// --- Image format changes (png → webp): one renamed row ---

fn change(path: &str, status: &str, oid: char) -> FileChange {
    let blob = BlobSource::Object { oid: oid.to_string().repeat(40) };
    let (old, new) = match status {
        "D" => (blob, BlobSource::Absent),
        "A" => (BlobSource::Absent, blob),
        _ => (blob.clone(), blob),
    };
    FileChange {
        path: path.into(),
        old_path: None,
        status: status.into(),
        additions: None,
        deletions: None,
        old,
        new,
        submodule: false,
        conflict: None,
        submodule_state: None,
    }
}

fn rows(files: &[FileChange]) -> Vec<(&str, Option<&str>, &str)> {
    files.iter().map(|f| (f.path.as_str(), f.old_path.as_deref(), f.status.as_str())).collect()
}

#[test]
fn a_deleted_and_an_added_image_with_the_same_stem_pair_as_a_rename() {
    let files = vec![
        change("docs/a.txt", "M", 'c'),
        change("docs/images/screenshot.png", "D", 'a'),
        change("docs/images/screenshot.webp", "A", 'b'),
    ];
    let paired = pair_image_conversions(files);
    assert_eq!(
        rows(&paired),
        vec![("docs/a.txt", None, "M"), ("docs/images/screenshot.webp", Some("docs/images/screenshot.png"), "R")]
    );
    assert_eq!(paired[1].old, BlobSource::Object { oid: "a".repeat(40) }, "old: the deleted blob");
    assert_eq!(paired[1].new, BlobSource::Object { oid: "b".repeat(40) }, "new: the added blob");
}

#[test]
fn every_image_type_the_image_diff_shows_pairs_in_any_case() {
    for (from, to) in
        [("png", "webp"), ("JPG", "avif"), ("jpeg", "gif"), ("bmp", "ico"), ("svg", "png"), ("png", "SVG")]
    {
        let paired =
            pair_image_conversions(vec![change(&format!("i.{to}"), "A", 'b'), change(&format!("i.{from}"), "D", 'a')]);
        assert_eq!(
            rows(&paired),
            vec![(format!("i.{to}").as_str(), Some(format!("i.{from}").as_str()), "R")],
            "{from} → {to}"
        );
    }
}

#[test]
fn an_svg_side_keeps_its_line_count() {
    let mut svg = change("logo.svg", "D", 'a');
    svg.deletions = Some(12);
    let paired = pair_image_conversions(vec![svg, change("logo.png", "A", 'b')]);
    assert_eq!((paired[0].additions, paired[0].deletions), (None, Some(12)));
    assert_eq!(totals(paired).deleted, 12, "the totals don't change");
}

#[test]
fn images_in_different_folders_or_with_other_stems_stay_apart() {
    let apart = vec![
        change("a/shot.png", "D", 'a'),
        change("b/shot.webp", "A", 'b'),
        change("x.png", "D", 'c'),
        change("y.webp", "A", 'd'),
    ];
    assert_eq!(pair_image_conversions(apart.clone()), apart);
}

#[test]
fn two_candidates_for_one_stem_stay_apart() {
    let two_added = vec![change("i.png", "D", 'a'), change("i.webp", "A", 'b'), change("i.avif", "A", 'c')];
    assert_eq!(pair_image_conversions(two_added.clone()), two_added);
    let two_deleted = vec![change("i.png", "D", 'a'), change("i.jpg", "D", 'c'), change("i.webp", "A", 'b')];
    assert_eq!(pair_image_conversions(two_deleted.clone()), two_deleted);
}

#[test]
fn non_images_and_other_statuses_stay_apart() {
    let other = vec![
        change("notes.txt", "D", 'a'),
        change("notes.md", "A", 'b'),
        change("pic.png", "D", 'c'),
        change("pic.tiff", "A", 'd'),
        change("m.png", "M", 'e'),
        change("m.webp", "A", 'f'),
        change(".png", "D", '1'),
        change(".webp", "A", '2'),
    ];
    assert_eq!(pair_image_conversions(other.clone()), other);
    let mut sub = vec![change("s.png", "D", 'a'), change("s.webp", "A", 'b')];
    sub[0].submodule = true;
    assert_eq!(pair_image_conversions(sub.clone()), sub, "a submodule is never an image");
}

fn png() -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    b.extend([7u8; 64]);
    b
}

fn webp() -> Vec<u8> {
    let mut b = b"RIFF\x40\0\0\0WEBPVP8L".to_vec();
    b.extend([3u8; 64]);
    b
}

#[tokio::test]
async fn a_commit_converting_an_image_lists_one_renamed_row() {
    let r = TestRepo::new();
    r.write_bytes("docs/images/screenshot.png", &png());
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "png"]);
    std::fs::remove_file(r.path().join("docs/images/screenshot.png")).unwrap();
    r.write_bytes("docs/images/screenshot.webp", &webp());
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "webp"]);
    let repo = gix::ThreadSafeRepository::discover(r.path()).unwrap();
    let id = r.git(&["rev-parse", "HEAD"]);
    let list = file_list(&repo, &cli(), r.path(), &DiffSpec::Commit { id, parent: 0 }, None).await.unwrap();
    assert_eq!(rows(&list.files), vec![("docs/images/screenshot.webp", Some("docs/images/screenshot.png"), "R")]);
    assert_eq!(
        list.files[0].old,
        BlobSource::Object { oid: r.git(&["rev-parse", "HEAD^:docs/images/screenshot.png"]) }
    );
    assert_eq!(
        list.files[0].new,
        BlobSource::Object { oid: r.git(&["rev-parse", "HEAD:docs/images/screenshot.webp"]) }
    );
}

#[tokio::test]
async fn wip_pairs_within_one_stage_only() {
    let r = TestRepo::new();
    r.write_bytes("a.png", &png());
    r.write_bytes("b.png", &png());
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "pngs"]);
    let repo = gix::ThreadSafeRepository::discover(r.path()).unwrap();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let name = wt.to_string_lossy().into_owned();
    let wip = |staged| DiffSpec::Wip { worktree: name.clone(), staged };
    let c = cli();
    // a: both halves unstaged (a deleted tracked file and an untracked one): one row.
    std::fs::remove_file(r.path().join("a.png")).unwrap();
    r.write_bytes("a.webp", &webp());
    // b: the deletion staged, the new file not: two rows, one in each list.
    r.git(&["rm", "-q", "b.png"]);
    r.write_bytes("b.webp", &webp());
    let (staged, unstaged) = (
        file_list(&repo, &c, r.path(), &wip(true), Some(&wt)).await.unwrap(),
        file_list(&repo, &c, r.path(), &wip(false), Some(&wt)).await.unwrap(),
    );
    assert_eq!(rows(&staged.files), vec![("b.png", None, "D")]);
    assert_eq!(rows(&unstaged.files), vec![("a.webp", Some("a.png"), "R"), ("b.webp", None, "A")]);
    assert_eq!(unstaged.files[0].new, BlobSource::Worktree { worktree: name.clone() });
    // Staging a's two halves pairs them in the staged list instead.
    r.git(&["add", "-A", "--", "a.png", "a.webp"]);
    let (staged, unstaged) = (
        file_list(&repo, &c, r.path(), &wip(true), Some(&wt)).await.unwrap(),
        file_list(&repo, &c, r.path(), &wip(false), Some(&wt)).await.unwrap(),
    );
    assert_eq!(rows(&staged.files), vec![("a.webp", Some("a.png"), "R"), ("b.png", None, "D")]);
    assert_eq!(rows(&unstaged.files), vec![("b.webp", None, "A")]);
}

/// Compare with working tree reads status and the index only for the records that may be
/// stat-dirty phantoms, and only theirs: a text edit has a numstat, so one diff answers.
#[tokio::test]
async fn worktree_compare_checks_only_phantom_suspects() {
    let r = TestRepo::new();
    r.write("a.txt", "one\n");
    r.write("b.txt", "same\n");
    r.commit_all_as("c", "Ada Lovelace", "ada@example.com");
    let from = r.git(&["rev-parse", "HEAD"]);
    let repo = gix::ThreadSafeRepository::discover(r.path()).unwrap();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let name = wt.to_string_lossy().into_owned();
    r.write("a.txt", "two\n");
    let spec = DiffSpec::Worktree { from, worktree: name };
    let cli = cli();
    let list = file_list(&repo, &cli, r.path(), &spec, Some(&wt)).await.unwrap();
    assert_eq!(list.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["a.txt"]);
    assert_eq!(cli.log().entries().len(), 1, "{:?}", cli.log().entries());
    // A stat-dirty but identical file: a suspect, checked (and dropped) by its own path.
    bump_mtime(&wt.join("b.txt"));
    let cli = self::cli();
    let list = file_list(&repo, &cli, r.path(), &spec, Some(&wt)).await.unwrap();
    assert_eq!(list.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["a.txt"]);
    let log = cli.log().entries();
    assert_eq!(log.len(), 3, "{log:?}");
    assert!(log.iter().skip(1).all(|e| e.args.last().is_some_and(|a| a == "b.txt")), "{log:?}");
}

/// Without a watch, a worktree's staged list runs no diff while its index and HEAD are as they
/// were when nothing was staged (by the unstaged list's status, or an empty staged diff), and
/// does once either changed: a stage, an unstage, a soft reset (HEAD alone moves).
#[tokio::test]
async fn unwatched_staged_list_skips_its_diff_while_nothing_is_staged() {
    let r = TestRepo::new();
    r.write("a.txt", "one\n");
    r.commit_all_as("c1", "Ada Lovelace", "ada@example.com");
    r.write("a.txt", "two\n");
    r.commit_all_as("c2", "Ada Lovelace", "ada@example.com");
    r.write("a.txt", "three\n");
    let repo = gix::ThreadSafeRepository::discover(r.path()).unwrap();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let name = wt.to_string_lossy().into_owned();
    let memo = WipMemo::default();
    let cli = cli();
    let list = async |staged: bool| {
        let spec = DiffSpec::Wip { worktree: name.clone(), staged };
        let before = cli.log().entries().len();
        let l = file_list_kept(&repo, &cli, r.path(), &spec, Some(&wt), Some(&memo)).await.unwrap();
        (l.files.into_iter().map(|f| f.path).collect::<Vec<_>>(), cli.log().entries().len() - before)
    };
    assert_eq!(list(false).await, (vec!["a.txt".to_string()], 2), "status and the diff");
    assert_eq!(list(true).await, (vec![], 0), "status found nothing staged");
    r.git(&["add", "a.txt"]);
    assert_eq!(list(true).await, (vec!["a.txt".to_string()], 1));
    r.git(&["reset", "-q"]);
    assert_eq!(list(true).await, (vec![], 1), "the index changed: its diff, empty");
    assert_eq!(list(true).await, (vec![], 0));
    r.git(&["reset", "-q", "--soft", "HEAD~"]);
    assert_eq!(list(true).await, (vec!["a.txt".to_string()], 1), "HEAD moved, the index didn't");
}

/// Without a watch, an untracked file's line count is reused while its stamp (size, mtime,
/// inode) stays, once it was settled when counted; a file written just before is read again.
#[tokio::test]
async fn unwatched_untracked_counts_are_reused_while_the_file_is_unchanged() {
    let r = TestRepo::new();
    r.commit("root");
    let repo = gix::ThreadSafeRepository::discover(r.path()).unwrap();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let spec = DiffSpec::Wip { worktree: wt.to_string_lossy().into_owned(), staged: false };
    let memo = WipMemo::default();
    let count = async |path: &str| {
        let l = file_list_kept(&repo, &cli(), r.path(), &spec, Some(&wt), Some(&memo)).await.unwrap();
        l.files.into_iter().find(|f| f.path == path).unwrap().additions
    };
    // Rewritten in place with the same size and mtime: only the count shows whether it was read.
    let rewrite = |path: &str, content: &str, mtime: std::time::SystemTime| {
        std::fs::write(wt.join(path), content).unwrap();
        std::fs::File::options().write(true).open(wt.join(path)).unwrap().set_modified(mtime).unwrap();
    };
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    rewrite("old.txt", "a\nb\n", old);
    assert_eq!(count("old.txt").await, Some(2));
    rewrite("old.txt", "abc\n", old);
    assert_eq!(count("old.txt").await, Some(2), "same stamp: the count kept");
    rewrite("old.txt", "a\nb\nc\n", old);
    assert_eq!(count("old.txt").await, Some(3), "another size: counted again");
    let recent = std::time::SystemTime::now();
    rewrite("new.txt", "a\nb\n", recent);
    assert_eq!(count("new.txt").await, Some(2));
    rewrite("new.txt", "abc\n", recent);
    assert_eq!(count("new.txt").await, Some(1), "written within the clock's tick: never kept");
}

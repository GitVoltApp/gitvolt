use super::*;
use crate::testing::write::{WriteEnv, open, send, wt};
use crate::testing::{TestRepo, fixtures};
use serde_json::{Value, json};

async fn page(env: &WriteEnv, id: u32, r: &TestRepo, path: &str, rev: Option<&str>, skip: u32, limit: u32) -> Value {
    send(&env.api, json!({"method": "fileHistory", "params": {"repo": id, "worktree": wt(r), "path": path, "rev": rev, "skip": skip, "limit": limit}})).await.unwrap()
}
fn col(p: &Value, field: &str) -> Vec<String> {
    p["rows"].as_array().unwrap().iter().map(|r| r[field].as_str().unwrap_or("").to_string()).collect()
}
fn sha_of(r: &TestRepo, subject: &str) -> String {
    r.git(&["log", "--all", "--format=%H", "-F", &format!("--grep={subject}"), "-1"])
}

#[tokio::test]
async fn history_follows_the_rename_with_each_rows_path() {
    let r = TestRepo::new();
    fixtures::file_history(&r);
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    let p = page(&env, id, &r, "src/story.txt", None, 0, 200).await;
    assert_eq!(
        col(&p, "summary"),
        ["Sharpen the opening", "Move the story under src", "Add the middle", "Start the story"]
    );
    assert_eq!(col(&p, "path"), ["src/story.txt", "src/story.txt", "story.txt", "story.txt"]);
    assert_eq!(col(&p, "status"), ["M", "R", "M", "A"]);
    assert_eq!(p["rows"][1]["oldPath"], "story.txt");
    assert_eq!(p["rows"][0]["author"], "Ada Lovelace");
    assert_eq!(p["rows"][0]["email"], "ada@example.com");
    assert_eq!(p["rows"][2]["parents"].as_array().unwrap().len(), 1);
    assert_eq!(p["more"], false);
}

/// Git's `--skip` drops `--follow`'s rename; pages are cut here instead.
#[tokio::test]
async fn pages_cross_the_rename_and_say_when_theres_more() {
    let r = TestRepo::new();
    fixtures::file_history(&r);
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    let a = page(&env, id, &r, "src/story.txt", None, 0, 2).await;
    assert_eq!(col(&a, "summary"), ["Sharpen the opening", "Move the story under src"]);
    assert_eq!(a["more"], true);
    let b = page(&env, id, &r, "src/story.txt", None, 2, 2).await;
    assert_eq!(col(&b, "summary"), ["Add the middle", "Start the story"]);
    assert_eq!(col(&b, "path"), ["story.txt", "story.txt"]);
    assert_eq!(b["more"], false);
    let c = page(&env, id, &r, "src/story.txt", None, 9, 2).await;
    assert_eq!(c["rows"].as_array().unwrap().len(), 0);
    assert_eq!(c["more"], false);
}

#[tokio::test]
async fn rev_starts_the_walk_at_that_commit() {
    let r = TestRepo::new();
    fixtures::file_history(&r);
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    let middle = sha_of(&r, "Add the middle");
    let p = page(&env, id, &r, "story.txt", Some(&middle), 0, 200).await;
    assert_eq!(col(&p, "summary"), ["Add the middle", "Start the story"]);
}

/// `[draft]` is a glob class that would also match `notes d.txt`.
#[tokio::test]
async fn a_path_with_glob_characters_is_taken_literally() {
    let r = TestRepo::new();
    r.write("notes [draft].txt", "1\n");
    r.commit_all_as("Draft one", "Ada Lovelace", "ada@example.com");
    r.write("notes d.txt", "d\n");
    r.commit_all_as("Other notes", "Ada Lovelace", "ada@example.com");
    r.write("notes [draft].txt", "2\n");
    r.commit_all_as("Draft two", "Ada Lovelace", "ada@example.com");
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    let p = page(&env, id, &r, "notes [draft].txt", None, 0, 200).await;
    assert_eq!(col(&p, "summary"), ["Draft two", "Draft one"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    let b = send(&env.api, json!({"method": "blame", "params": {"repo": id, "worktree": wt(&r), "rev": head, "path": "notes [draft].txt"}})).await.unwrap();
    assert_eq!(b["hunks"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_rev_or_path_that_looks_like_an_option_is_refused() {
    let r = TestRepo::new();
    fixtures::file_history(&r);
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    let e = send(&env.api, json!({"method": "fileHistory", "params": {"repo": id, "worktree": wt(&r), "path": "src/story.txt", "rev": "--all", "skip": 0, "limit": 5}})).await.unwrap_err();
    assert_eq!(e.kind, crate::error::GbErrorKind::InvalidInput);
    let e = send(
        &env.api,
        json!({"method": "blame", "params": {"repo": id, "worktree": wt(&r), "rev": "HEAD", "path": "../x"}}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, crate::error::GbErrorKind::InvalidInput);
}

/// Each line group carries its commit; hunks are in file order.
#[tokio::test]
async fn blame_groups_lines_by_commit_with_their_authors() {
    let r = TestRepo::new();
    fixtures::file_history(&r);
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    let head = r.git(&["rev-parse", "HEAD"]);
    let b = send(
        &env.api,
        json!({"method": "blame", "params": {"repo": id, "worktree": wt(&r), "rev": head, "path": "src/story.txt"}}),
    )
    .await
    .unwrap();
    let summary = |sha: &str| {
        b["commits"].as_array().unwrap().iter().find(|c| c["sha"] == sha).unwrap()["summary"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let hunks: Vec<(String, u64, u64)> = b["hunks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| (summary(h["sha"].as_str().unwrap()), h["start"].as_u64().unwrap(), h["lines"].as_u64().unwrap()))
        .collect();
    let s = |x: &str| x.to_string();
    assert_eq!(
        hunks,
        [
            (s("Sharpen the opening"), 1, 1),
            (s("Start the story"), 2, 1),
            (s("Add the middle"), 3, 2),
            (s("Start the story"), 5, 1),
            (s("Move the story under src"), 6, 1),
            (s("Start the story"), 7, 2)
        ]
    );
    assert_eq!(b["commits"].as_array().unwrap().len(), 4);
    let start = b["commits"].as_array().unwrap().iter().find(|c| c["summary"] == "Start the story").unwrap();
    assert_eq!(start["author"], "Ada Lovelace");
    assert_eq!(start["email"], "ada@example.com");
    assert!(start["time"].as_i64().unwrap() > 0);
}

/// An older commit is blamed at its own path.
#[tokio::test]
async fn blame_at_an_older_commit_reads_its_path() {
    let r = TestRepo::new();
    fixtures::file_history(&r);
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    let middle = sha_of(&r, "Add the middle");
    let b = send(
        &env.api,
        json!({"method": "blame", "params": {"repo": id, "worktree": wt(&r), "rev": middle, "path": "story.txt"}}),
    )
    .await
    .unwrap();
    let spans: Vec<(u64, u64)> = b["hunks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| (h["start"].as_u64().unwrap(), h["lines"].as_u64().unwrap()))
        .collect();
    assert_eq!(spans, [(1, 2), (3, 2), (5, 4)]);
}

/// A file renamed twice, edited on a branch merged back between edits on main: the walk
/// crosses both renames and the merge.
fn renamed_and_merged(r: &TestRepo) {
    let lines = |tag: &str| (1..=40).map(|i| format!("line {i} {tag}\n")).collect::<String>();
    r.write("a.txt", &lines("one"));
    r.commit_all_as("Start a", "Ada Lovelace", "ada@example.com");
    for i in 0..5 {
        r.write("a.txt", &lines(&format!("a{i}")));
        r.commit_all_as(&format!("Edit a {i}"), "Ada Lovelace", "ada@example.com");
    }
    r.git(&["mv", "a.txt", "b.txt"]);
    r.commit_all_as("Rename a to b", "Grace Hopper", "grace@example.com");
    r.switch_new("side");
    let mut side = lines("b-side");
    side.push_str("side tail\n");
    r.write("b.txt", &side);
    r.commit_all_as("Side edit of b", "Grace Hopper", "grace@example.com");
    r.switch("main");
    r.write("other.txt", "unrelated\n");
    r.commit_all_as("Unrelated", "Lars Tidemann", "lars@example.com");
    r.merge("side", "Merge side");
    for i in 0..4 {
        let mut t = std::fs::read_to_string(r.path().join("b.txt")).unwrap();
        t.push_str(&format!("main tail {i}\n"));
        r.write("b.txt", &t);
        r.commit_all_as(&format!("Edit b {i}"), "Lars Tidemann", "lars@example.com");
    }
    r.git(&["mv", "b.txt", "c.txt"]);
    r.commit_all_as("Rename b to c", "Ada Lovelace", "ada@example.com");
    r.write("c.txt", &lines("c"));
    r.commit_all_as("Edit c", "Ada Lovelace", "ada@example.com");
}

/// Pages of one walk are the full walk cut in pages: across both renames (each row's path)
/// and the merge. Between pages, the walk is parked; after the last, it's gone.
#[tokio::test]
async fn pages_of_one_walk_equal_the_full_walk_across_renames_and_a_merge() {
    let r = TestRepo::new();
    renamed_and_merged(&r);
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    let full = page(&env, id, &r, "c.txt", None, 0, 1000).await;
    assert_eq!(full["more"], false);
    let all = full["rows"].as_array().unwrap().clone();
    assert!(all.len() > 12, "{all:?}");
    assert_eq!(env.api.history_walks.len(), 0);
    let paths: std::collections::BTreeSet<_> = all.iter().map(|r| r["path"].as_str().unwrap().to_string()).collect();
    assert_eq!(paths.into_iter().collect::<Vec<_>>(), ["a.txt", "b.txt", "c.txt"]);
    // As git itself walks it, in one go.
    let raw = r.git(&["log", "--follow", "-M", "--format=%H", "--", "c.txt"]);
    assert_eq!(all.iter().map(|r| r["sha"].as_str().unwrap()).collect::<Vec<_>>(), raw.lines().collect::<Vec<_>>());
    for size in [1u32, 3, 4] {
        let mut paged = Vec::new();
        loop {
            let p = page(&env, id, &r, "c.txt", None, paged.len() as u32, size).await;
            paged.extend(p["rows"].as_array().unwrap().iter().cloned());
            if p["more"] == false {
                break;
            }
            assert_eq!(env.api.history_walks.len(), 1, "parked between pages");
        }
        assert_eq!(paged, all, "pages of {size}");
        assert_eq!(env.api.history_walks.len(), 0, "the walk ends with its last page");
    }
}

/// A page asked for out of turn (no walk there: closed, idle, another history's) starts a
/// new walk, cut at `skip`, still across the renames.
#[tokio::test]
async fn a_page_with_no_walk_at_its_row_walks_again_from_the_start() {
    let r = TestRepo::new();
    renamed_and_merged(&r);
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    let all = page(&env, id, &r, "c.txt", None, 0, 1000).await["rows"].as_array().unwrap().clone();
    let first = page(&env, id, &r, "c.txt", None, 0, 2).await;
    assert_eq!(first["rows"].as_array().unwrap()[..], all[..2]);
    let later = page(&env, id, &r, "c.txt", None, 9, 3).await;
    assert_eq!(later["rows"].as_array().unwrap()[..], all[9..12]);
    // The parked walk was at row 2, not 9: replaced by the new one, now at row 12.
    assert_eq!(env.api.history_walks.len(), 1);
    let next = page(&env, id, &r, "c.txt", None, 12, 3).await;
    assert_eq!(next["rows"].as_array().unwrap()[..], all[12..(12 + 3).min(all.len())]);
}

#[tokio::test]
async fn closing_the_history_stops_its_walk() {
    let r = TestRepo::new();
    renamed_and_merged(&r);
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    page(&env, id, &r, "c.txt", None, 0, 2).await;
    assert_eq!(env.api.history_walks.len(), 1);
    // Another history's close leaves it.
    send(&env.api, json!({"method": "fileHistoryClose", "params": {"repo": id, "worktree": wt(&r), "path": "b.txt"}}))
        .await
        .unwrap();
    assert_eq!(env.api.history_walks.len(), 1);
    send(&env.api, json!({"method": "fileHistoryClose", "params": {"repo": id, "worktree": wt(&r), "path": "c.txt"}}))
        .await
        .unwrap();
    assert_eq!(env.api.history_walks.len(), 0);
    let log = env.api.cli.log().entries();
    let walk = log.iter().rev().find(|e| e.args.iter().any(|a| a == "--follow")).unwrap();
    assert!(walk.ok && walk.exit_code.is_none(), "{walk:?}");
}

#[tokio::test]
async fn an_idle_walk_is_stopped() {
    let r = TestRepo::new();
    renamed_and_merged(&r);
    let env = WriteEnv::new();
    open(&env.api, &r).await;
    let walks = HistoryWalks::with_idle(Duration::from_millis(50));
    let mut walk = HistoryWalk::start(&env.api, r.path(), "c.txt", "HEAD").await.unwrap();
    assert!(walk.page(2).await.unwrap().more);
    let key = WalkKey { repo: 1, worktree: wt(&r), path: "c.txt".into(), rev: None };
    walks.park(key.clone(), walk);
    assert_eq!(walks.len(), 1);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(walks.len(), 0);
    assert!(walks.take(&key, 2).is_none());
}

/// A file with lines moved within it, lines copied in from another file, and a rename.
fn moved_and_copied(r: &TestRepo) {
    let block = |tag: &str, n: usize| (1..=n).map(|i| format!("{tag} {i}\n")).collect::<String>();
    r.write("a.txt", &(block("intro", 6) + &block("middle", 10) + &block("outro", 6)));
    r.write("lib.txt", &block("library function body line", 12));
    r.commit_all_as("Start", "Ada Lovelace", "ada@example.com");
    // The middle moves to the end.
    r.write("a.txt", &(block("intro", 6) + &block("outro", 6) + &block("middle", 10)));
    r.commit_all_as("Move the middle down", "Grace Hopper", "grace@example.com");
    // Most of lib.txt is copied in, between edits.
    let mut t = block("intro", 3)
        + "edited\n"
        + &block("intro", 6)[24..]
        + &block("library function body line", 12)[..300]
        + &block("outro", 6)
        + &block("middle", 10);
    t.push_str("closing\n");
    r.write("a.txt", &t);
    r.commit_all_as("Copy the library in", "Lars Tidemann", "lars@example.com");
    r.git(&["mv", "a.txt", "src.txt"]);
    let t = std::fs::read_to_string(r.path().join("src.txt")).unwrap().replacen("middle 4", "middle four", 1);
    r.write("src.txt", &t);
    r.commit_all_as("Rename to src", "Ada Lovelace", "ada@example.com");
}

/// `--incremental` is parsed to what `--porcelain` gives, hunk for hunk and commit for
/// commit: with git's defaults and with move and copy detection (more, smaller entries to
/// merge), at each commit.
#[test]
fn incremental_blame_equals_porcelain_blame() {
    let r = TestRepo::new();
    moved_and_copied(&r);
    fixtures::file_history(&r);
    let revs = r.git(&["log", "--format=%H"]);
    let mut compared = 0;
    for rev in revs.lines() {
        let files = r.git(&["ls-tree", "--name-only", "-r", rev]);
        for file in files.lines().filter(|f| ["src.txt", "a.txt", "src/story.txt", "story.txt"].contains(f)) {
            for flags in [&[][..], &["-M"][..], &["-C", "-C", "-M"][..]] {
                let run = |mode: &str| {
                    let mut args = vec!["blame", mode];
                    args.extend_from_slice(flags);
                    args.extend([rev, "--", file]);
                    let out = std::process::Command::new("git").current_dir(r.path()).args(&args).output().unwrap();
                    assert!(out.status.success(), "{args:?}");
                    out.stdout
                };
                let porcelain = parse_blame(&run("--porcelain"));
                assert!(!porcelain.hunks.is_empty());
                assert_eq!(parse_blame_incremental(&run("--incremental")), porcelain, "{rev} {file} {flags:?}");
                compared += 1;
            }
        }
    }
    assert!(compared >= 20, "{compared}");
}

/// A merge shows no change of its own: its row keeps the path of the rows above it.
#[test]
fn a_record_without_a_change_keeps_the_current_path() {
    let out = b"\x1em1\0p1 p2\0Ada\0a@x\x001\0Merge\0\x1ec1\0p1\0Ada\0a@x\x002\0Edit\0\nM\0f.txt\0\x1ec0\0\0Ada\0a@x\x003\0Add\0\nR100\0old.txt\0f.txt\0";
    let rows = parse_follow_log(out, "f.txt");
    assert_eq!(
        rows.iter().map(|r| (r.path.as_str(), r.status.as_str())).collect::<Vec<_>>(),
        [("f.txt", ""), ("f.txt", "M"), ("f.txt", "R")]
    );
    assert_eq!(rows[0].parents, ["p1", "p2"]);
    assert!(rows[2].parents.is_empty());
    assert_eq!(rows[2].old_path.as_deref(), Some("old.txt"));
}

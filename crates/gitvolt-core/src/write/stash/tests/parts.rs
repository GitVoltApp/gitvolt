use super::*;

// --- a WIP list's part ---

#[tokio::test(flavor = "multi_thread")]
async fn a_staged_stash_takes_the_staged_part_only() {
    let env = WriteEnv::new();
    let status = |r: &TestRepo| r.git(&["status", "--porcelain", "-uall"]);
    for (paths, left, held, name) in [
        // Mixed: the further edit stays, unstaged, on HEAD's line 1.
        (
            vec!["m.txt"],
            "MM d/x.txt\n M m.txt\nM  o.txt\nM  s.txt\n M u.txt\n?? d/y.txt\n?? n.txt",
            "M\tm.txt",
            "WIP on main: m.txt (staged)",
        ),
        (
            vec!["s.txt"],
            "MM d/x.txt\nMM m.txt\nM  o.txt\n M u.txt\n?? d/y.txt\n?? n.txt",
            "M\ts.txt",
            "WIP on main: s.txt (staged)",
        ),
        // A folder: its untracked file stays.
        (
            vec!["d"],
            " M d/x.txt\nMM m.txt\nM  o.txt\nM  s.txt\n M u.txt\n?? d/y.txt\n?? n.txt",
            "M\td/x.txt",
            "WIP on main: d (staged)",
        ),
    ] {
        let r = mixed();
        let id = open(&env.api, &r).await;
        let before = RepoState::capture(&r);
        let out = stash_part(&env.api, id, &r, &paths, "staged").await.unwrap();
        assert_eq!(out["outcome"]["oid"].as_str(), Some(top(&r).as_str()));
        assert_eq!(status(&r), left, "{paths:?}: the others untouched");
        assert_eq!(
            parts(&r),
            (held.to_string(), String::new()),
            "{paths:?}: the staged part, as both index and worktree parts"
        );
        assert!(r.try_git(&["rev-parse", "-q", "--verify", "stash@{0}^3"]).is_err(), "no untracked files");
        assert_eq!(r.git(&["rev-parse", "stash@{0}^1"]), r.git(&["rev-parse", "HEAD"]));
        assert_eq!(r.git(&["stash", "list", "--format=%gs"]), format!("On main: {name}"));
        let after = RepoState::capture(&r);
        if paths == ["m.txt"] {
            assert_eq!(std::fs::read_to_string(r.path().join("m.txt")).unwrap(), TEN.replace("8\n", "eight\n"));
        }
        undo_redo(&env.api, id, &r, &before, |s| {
            assert_eq!(s.files, after.files, "{paths:?}: redo takes the staged part again");
            assert_eq!(s.index, after.index);
            assert_eq!(parts(&r).0, held);
        })
        .await;
        let s = journal(&env.api, id, &r).await;
        send(
            &env.api,
            json!({"method": "undo", "params": {"repo": id, "worktree": wt(&r), "entry": s["undo"]["entry"]}}),
        )
        .await
        .unwrap();
        assert_eq!(RepoState::capture(&r), before, "{paths:?}: undo puts the staged part back, staged");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unstaged_stash_takes_the_unstaged_part_only() {
    let env = WriteEnv::new();
    let status = |r: &TestRepo| r.git(&["status", "--porcelain", "-uall"]);
    for (paths, left, name) in [
        // Mixed: the staged part stays staged, and in the file.
        (
            vec!["m.txt"],
            "MM d/x.txt\nM  m.txt\nM  o.txt\nM  s.txt\n M u.txt\n?? d/y.txt\n?? n.txt",
            "WIP on main: m.txt (unstaged)",
        ),
        (
            vec!["u.txt"],
            "MM d/x.txt\nMM m.txt\nM  o.txt\nM  s.txt\n?? d/y.txt\n?? n.txt",
            "WIP on main: u.txt (unstaged)",
        ),
        (
            vec!["n.txt"],
            "MM d/x.txt\nMM m.txt\nM  o.txt\nM  s.txt\n M u.txt\n?? d/y.txt",
            "WIP on main: n.txt (unstaged)",
        ),
        (vec!["d"], "M  d/x.txt\nMM m.txt\nM  o.txt\nM  s.txt\n M u.txt\n?? n.txt", "WIP on main: d (unstaged)"),
    ] {
        let r = mixed();
        let id = open(&env.api, &r).await;
        let before = RepoState::capture(&r);
        let s_txt = std::fs::metadata(r.path().join("s.txt")).unwrap().modified().unwrap();
        stash_part(&env.api, id, &r, &paths, "unstaged").await.unwrap();
        assert_eq!(status(&r), left, "{paths:?}: the others untouched");
        assert_eq!(
            std::fs::metadata(r.path().join("s.txt")).unwrap().modified().unwrap(),
            s_txt,
            "a staged-only file isn't written"
        );
        assert_eq!(r.git(&["stash", "list", "--format=%gs"]), format!("On main: {name}"));
        let after = RepoState::capture(&r);
        undo_redo(&env.api, id, &r, &before, |s| {
            assert_eq!(s.files, after.files, "{paths:?}: redo takes the unstaged part again");
            assert_eq!(s.index, after.index);
            assert_eq!(s.untracked, after.untracked);
        })
        .await;
        let s = journal(&env.api, id, &r).await;
        send(
            &env.api,
            json!({"method": "undo", "params": {"repo": id, "worktree": wt(&r), "entry": s["undo"]["entry"]}}),
        )
        .await
        .unwrap();
        assert_eq!(RepoState::capture(&r), before, "{paths:?}: undo puts the unstaged part back, unstaged");
    }
    // Nothing unstaged: nothing to stash, and a staged-only file in Staged's terms neither.
    let r = mixed();
    let id = open(&env.api, &r).await;
    let held = RepoState::capture(&r);
    assert_eq!(
        stash_part(&env.api, id, &r, &["s.txt"], "unstaged").await.unwrap()["outcome"],
        json!({"status": "nothingToStash"})
    );
    assert_eq!(
        stash_part(&env.api, id, &r, &["u.txt", "n.txt"], "staged").await.unwrap()["outcome"],
        json!({"status": "nothingToStash"})
    );
    assert_eq!(RepoState::capture(&r), held);
}

/// One mixed file's Staged and Unstaged stashes, pushed and popped in each order, give back
/// exactly what it was: its staged part staged, its unstaged part unstaged.
#[tokio::test(flavor = "multi_thread")]
async fn both_parts_of_a_mixed_file_pop_back_in_either_order() {
    let env = WriteEnv::new();
    for pushed in [["staged", "unstaged"], ["unstaged", "staged"]] {
        for popped_first in ["staged", "unstaged"] {
            let r = mixed();
            let id = open(&env.api, &r).await;
            let before = RepoState::capture(&r);
            let mut oids = std::collections::HashMap::new();
            for part in pushed {
                let out = stash_part(&env.api, id, &r, &["m.txt"], part).await.unwrap();
                oids.insert(part, out["outcome"]["oid"].as_str().unwrap().to_string());
            }
            assert!(!r.git(&["status", "--porcelain"]).contains("m.txt"), "{pushed:?}: both parts stashed");
            for part in [popped_first, if popped_first == "staged" { "unstaged" } else { "staged" }] {
                let out = send(&env.api, json!({"method": "stashApply", "params": {"repo": id, "worktree": wt(&r), "oid": oids[part], "pop": true}})).await;
                assert_eq!(out.unwrap()["outcome"]["status"], "applied", "{pushed:?}, {part} popped");
            }
            assert_eq!(RepoState::capture(&r), before, "{pushed:?}, {popped_first} popped first");
        }
    }
}

/// A terminal's pop: a Staged stash pops back with `--index` onto unedited files (nothing
/// else staged: git's resets the whole index first); an Unstaged one with `--index` while the
/// index is its index part, else without it (before 2.98, git's `--index` refuses a staged part).
#[tokio::test(flavor = "multi_thread")]
async fn a_terminals_pop_restores_each_part() {
    let env = WriteEnv::new();
    let r = TestRepo::new();
    identity(&r);
    r.write("a.txt", TEN);
    r.write("b.txt", TEN);
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "one"]);
    r.write("a.txt", &TEN.replacen("1\n", "one\n", 1));
    r.git(&["add", "a.txt"]);
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    stash_part(&env.api, id, &r, &["a.txt"], "staged").await.unwrap();
    r.git(&["stash", "pop", "-q", "--index"]);
    assert_eq!(RepoState::capture(&r), before);
    r.write("a.txt", &TEN.replacen("1\n", "one\n", 1).replace("8\n", "eight\n"));
    r.write("b.txt", "b\n");
    r.write("n.txt", "n\n");
    let before = RepoState::capture(&r);
    stash_part(&env.api, id, &r, &["a.txt", "b.txt", "n.txt"], "unstaged").await.unwrap();
    // The index is the stash's index part whole: git skips it.
    r.git(&["stash", "pop", "-q", "--index"]);
    assert_eq!(RepoState::capture(&r), before);
    // Another file staged since: git's `--index` refuses before 2.98 ("Conflicts in index"), and without it the stash
    // comes back the same.
    stash_part(&env.api, id, &r, &["a.txt", "b.txt", "n.txt"], "unstaged").await.unwrap();
    r.write("c.txt", "c\n");
    r.git(&["add", "c.txt"]);
    let before = RepoState::capture(&r);
    if r.try_git(&["stash", "apply", "-q", "--index"]).is_err() {
        assert_eq!(RepoState::capture(&r), before, "git's refusal changed nothing");
        r.git(&["stash", "pop", "-q"]);
    }
    assert_eq!(r.git(&["status", "--porcelain"]), "MM a.txt\n M b.txt\nA  c.txt\n?? n.txt");
}

/// A Staged stash popped onto its file's unstaged edits (git's merge refuses a file with local
/// changes): its patch goes to the index and the file. Apply keeps the stash.
#[tokio::test(flavor = "multi_thread")]
async fn a_staged_stash_applies_onto_the_files_unstaged_edits() {
    let env = WriteEnv::new();
    let r = mixed();
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    stash_part(&env.api, id, &r, &["m.txt"], "staged").await.unwrap();
    let oid = top(&r);
    let out = send(
        &env.api,
        json!({"method": "stashApply", "params": {"repo": id, "worktree": wt(&r), "oid": oid, "pop": false}}),
    )
    .await
    .unwrap();
    assert_eq!(out["outcome"]["status"], "applied");
    let mut now = RepoState::capture(&r);
    assert_eq!(top(&r), oid, "kept");
    (now.stashes, now.refs) = (before.stashes.clone(), before.refs.clone());
    assert_eq!(now, before);
}

/// A staged edit and an unstaged one on the same lines (or next to each other): the staged
/// part can't come out of the file alone. Refused, nothing changed, no entry. (`ONE`: an
/// edit of the same size in the same second as the staging, which only the content shows.)
#[tokio::test(flavor = "multi_thread")]
async fn a_staged_stash_over_overlapping_edits_is_refused() {
    let env = WriteEnv::new();
    for further in ["ONE\n2\n", "one\ntwo\n"] {
        let r = TestRepo::new();
        identity(&r);
        r.write("a.txt", TEN);
        r.write("b.txt", "b\n");
        r.git(&["add", "."]);
        r.git(&["commit", "-q", "-m", "one"]);
        r.write("a.txt", &TEN.replacen("1\n", "one\n", 1));
        r.write("b.txt", "b staged\n");
        r.git(&["add", "."]);
        r.write("a.txt", &TEN.replacen("1\n2\n", further, 1));
        let id = open(&env.api, &r).await;
        let held = RepoState::capture(&r);
        let e = stash_part(&env.api, id, &r, &["a.txt"], "staged").await.unwrap_err();
        assert_eq!(e.kind, GbErrorKind::Conflict, "{further:?}");
        assert_eq!(
            e.message,
            "Can't stash the staged changes alone: a.txt has unstaged edits on or next to the same lines. Stash its unstaged changes first, or stage them. Nothing was stashed"
        );
        assert_eq!(RepoState::capture(&r), held, "{further:?}");
        assert!(journal(&env.api, id, &r).await["undo"].is_null());
        // Its unstaged part alone is fine.
        stash_part(&env.api, id, &r, &["a.txt"], "unstaged").await.unwrap();
        assert_eq!(r.git(&["status", "--porcelain"]), "M  a.txt\nM  b.txt");
        pop_top(&env.api, id, &r).await;
        assert_eq!(RepoState::capture(&r), held, "{further:?}: popped back");
    }
}

/// A staged rename is in Staged: both sides go (whichever is asked), and come back as the
/// rename. Edited further, the edit would have no file to stay in: refused. From Unstaged,
/// the edit goes and the rename stays staged.
#[tokio::test(flavor = "multi_thread")]
async fn a_staged_rename_stashes_whole_from_staged() {
    let env = WriteEnv::new();
    let r = repo();
    r.write("a.txt", TEN);
    r.git(&["commit", "-q", "-am", "ten"]);
    r.git(&["mv", "a.txt", "moved.txt"]);
    r.write("b.txt", "b unstaged\n");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    for asked in ["moved.txt", "a.txt"] {
        stash_part(&env.api, id, &r, &[asked], "staged").await.unwrap();
        assert_eq!(r.git(&["status", "--porcelain"]), " M b.txt", "{asked}");
        assert_eq!(parts(&r), ("D\ta.txt\nA\tmoved.txt".to_string(), String::new()));
        pop_top(&env.api, id, &r).await;
        assert_eq!(RepoState::capture(&r), before, "{asked}");
    }
    r.write("moved.txt", &TEN.replace("8\n", "eight\n"));
    let held = RepoState::capture(&r);
    let e = stash_part(&env.api, id, &r, &["moved.txt"], "staged").await.unwrap_err();
    assert_eq!(
        e.message,
        "Can't stash the staged changes alone: moved.txt is renamed with unstaged edits, which would have no file to stay in. Stash its unstaged changes first, or stage them. Nothing was stashed"
    );
    assert_eq!(RepoState::capture(&r), held);
    stash_part(&env.api, id, &r, &["moved.txt"], "unstaged").await.unwrap();
    assert_eq!(r.git(&["status", "--porcelain"]), " M b.txt\nR  a.txt -> moved.txt");
    assert_eq!(parts(&r).1, "M\tmoved.txt", "the edit, over the staged rename");
    pop_top(&env.api, id, &r).await;
    assert_eq!(RepoState::capture(&r), held);
}

/// A staged hunk whose context also matches elsewhere: a patch (git's `--staged`, `apply`)
/// lands on the nearest match once unstaged lines moved it, editing a committed line. The
/// 3-way merge takes it out of, and puts it back into, its own lines.
#[tokio::test(flavor = "multi_thread")]
async fn a_staged_part_comes_out_of_and_back_into_its_own_lines() {
    let env = WriteEnv::new();
    let filler = |from: usize, to: usize| (from..=to).map(|n| format!("{n}\n")).collect::<String>();
    let thirty: String = (0..30).map(|n| format!("added {n}\n")).collect();
    // Out: `p y q` at 1-3 matches the reversed hunk (y→x) nearer its place than its own lines.
    let out_head = format!("p\ny\nq\n{}p\nx\nq\n{}", filler(4, 20), filler(24, 30));
    // Back: `p x q` at 5-7 matches the hunk (x→y) nearer than its own lines.
    let back_head = format!("{}p\nx\nq\n{}p\nx\nq\n{}", filler(1, 4), filler(8, 20), filler(24, 30));
    for (head, at) in [(out_head, 3), (back_head, 10)] {
        let r = TestRepo::new();
        identity(&r);
        r.write("a.txt", &head);
        r.git(&["add", "."]);
        r.git(&["commit", "-q", "-m", "one"]);
        let lines: Vec<&str> = head.lines().collect();
        let with = |staged: bool, added: bool| {
            let mut l: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
            if staged {
                l[21] = "y".into();
            }
            if added {
                l.insert(at, thirty.trim_end().to_string());
            }
            l.iter().map(|s| format!("{s}\n")).collect::<String>()
        };
        r.write("a.txt", &with(true, false));
        r.git(&["add", "a.txt"]);
        r.write("a.txt", &with(true, true));
        let id = open(&env.api, &r).await;
        let before = RepoState::capture(&r);
        stash_part(&env.api, id, &r, &["a.txt"], "staged").await.unwrap();
        assert_eq!(
            std::fs::read_to_string(r.path().join("a.txt")).unwrap(),
            with(false, true),
            "only the staged line goes"
        );
        assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "");
        pop_top(&env.api, id, &r).await;
        assert_eq!(RepoState::capture(&r), before, "and it comes back at its own line");
    }
}

/// The Unstaged part of a staged rename's new side whose old side is gone from disk: when
/// narrowing fails and git's own stash is kept, the old side stays deleted (git's index part
/// has it, as the push put it back first).
#[tokio::test(flavor = "multi_thread")]
async fn an_unstaged_stash_keeps_a_staged_deletion_when_narrowing_fails() {
    let env = WriteEnv::new();
    let r = repo();
    r.write("a.txt", TEN);
    r.git(&["commit", "-q", "-am", "ten"]);
    r.git(&["mv", "a.txt", "moved.txt"]);
    r.write("moved.txt", &TEN.replace("8\n", "eight\n"));
    NARROW_FAILS.lock().unwrap().push(crate::platform::fs::canonicalize(r.path()).unwrap());
    let id = open(&env.api, &r).await;
    let held = RepoState::capture(&r);
    stash_part(&env.api, id, &r, &["moved.txt"], "unstaged").await.unwrap();
    assert_eq!(r.git(&["status", "--porcelain"]), "R  a.txt -> moved.txt");
    assert!(!r.path().join("a.txt").exists());
    pop_top(&env.api, id, &r).await;
    assert_eq!(RepoState::capture(&r), held);
}

/// A file's permission bits stay as they were through both parts' stashes and pops, and a
/// staged mode change comes out of and back into a file with unstaged edits.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn both_parts_keep_a_files_permission_bits() {
    use std::os::unix::fs::PermissionsExt;
    let env = WriteEnv::new();
    let bits = |r: &TestRepo, f: &str| std::fs::metadata(r.path().join(f)).unwrap().permissions().mode() & 0o7777;
    let set = |r: &TestRepo, f: &str, m: u32| {
        std::fs::set_permissions(r.path().join(f), std::fs::Permissions::from_mode(m)).unwrap()
    };
    for part in ["staged", "unstaged"] {
        let r = mixed();
        set(&r, "m.txt", 0o600);
        let id = open(&env.api, &r).await;
        let before = RepoState::capture(&r);
        stash_part(&env.api, id, &r, &["m.txt"], part).await.unwrap();
        assert_eq!(bits(&r, "m.txt"), 0o600, "{part}");
        if part == "staged" {
            pop_top(&env.api, id, &r).await;
            assert_eq!(RepoState::capture(&r), before, "{part}");
        }
    }
    // A staged exec bit, with an unstaged edit: the edit stays, the bit goes and comes back.
    let r = mixed();
    set(&r, "s.txt", 0o750);
    r.git(&["add", "s.txt"]);
    r.write("s.txt", &TEN.replacen("1\n", "one\n", 1).replace("8\n", "eight\n"));
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    stash_part(&env.api, id, &r, &["s.txt"], "staged").await.unwrap();
    assert_eq!(
        (bits(&r, "s.txt"), std::fs::read_to_string(r.path().join("s.txt")).unwrap()),
        (0o640, TEN.replace("8\n", "eight\n"))
    );
    pop_top(&env.api, id, &r).await;
    assert_eq!(RepoState::capture(&r), before);
}

/// Each refusal says what's in the way.
#[tokio::test(flavor = "multi_thread")]
async fn a_staged_stash_refusal_says_why() {
    let env = WriteEnv::new();
    let r = repo();
    r.write("new.txt", "new\n");
    r.git(&["add", "new.txt"]);
    r.write("new.txt", "new, edited\n");
    r.git(&["rm", "-q", "b.txt"]);
    r.write("b.txt", "back\n");
    r.write("later.txt", "later\n");
    r.git(&["add", "-N", "later.txt"]);
    let id = open(&env.api, &r).await;
    let held = RepoState::capture(&r);
    for (path, why) in [
        ("later.txt", "later.txt is a new file with unstaged edits, which would have no file to stay in"),
        ("new.txt", "new.txt is a new file with unstaged edits, which would have no file to stay in"),
        ("b.txt", "b.txt is staged as deleted, but there's a file there again"),
    ] {
        let e = stash_part(&env.api, id, &r, &[path], "staged").await.unwrap_err();
        assert_eq!(
            e.message,
            format!(
                "Can't stash the staged changes alone: {why}. Stash its unstaged changes first, or stage them. Nothing was stashed"
            )
        );
    }
    assert_eq!(RepoState::capture(&r), held);
}

use super::*;

// --- Add to the latest stash ---

async fn add_part(
    api: &crate::api::Api,
    id: u32,
    r: &TestRepo,
    paths: &[&str],
    part: &str,
) -> Result<serde_json::Value, crate::error::GbError> {
    send(api, json!({"method": "stashPush", "params": {"repo": id, "worktree": wt(r), "message": "", "paths": paths, "part": part, "into": top(r)}})).await
}

fn list(r: &TestRepo) -> String {
    r.git(&["stash", "list", "--format=%gs"])
}

/// Staged files, unstaged ones, untracked ones and a folder's, added one after another: one
/// stash, its name and place kept, each part in its own; the other files untouched. Its Pop
/// puts each back where it was (a folder's staged part, kept staged, and the others not).
#[tokio::test(flavor = "multi_thread")]
async fn parts_added_to_the_latest_stash_pop_back_where_they_were() {
    let env = WriteEnv::new();
    let r = mixed();
    let id = open(&env.api, &r).await;
    let status = || r.git(&["status", "--porcelain", "-uall"]);
    let before = RepoState::capture(&r);
    stash_part(&env.api, id, &r, &["s.txt"], "staged").await.unwrap();
    let name = "On main: WIP on main: s.txt (staged)";
    for (paths, part, left, held) in [
        (vec!["o.txt"], "staged", "MM d/x.txt\nMM m.txt\n M u.txt\n?? d/y.txt\n?? n.txt", ("M\to.txt\nM\ts.txt", "")),
        (vec!["u.txt", "n.txt"], "unstaged", "MM d/x.txt\nMM m.txt\n?? d/y.txt", ("M\to.txt\nM\ts.txt", "M\tu.txt")),
        (vec!["d"], "unstaged", "M  d/x.txt\nMM m.txt", ("M\td/x.txt\nM\to.txt\nM\ts.txt", "M\td/x.txt\nM\tu.txt")),
    ] {
        let out = add_part(&env.api, id, &r, &paths, part).await.unwrap();
        assert_eq!(out["outcome"]["oid"].as_str(), Some(top(&r).as_str()));
        assert_eq!(status(), left, "{paths:?}: the others untouched");
        assert_eq!(list(&r), name, "{paths:?}: one stash, its name kept");
        assert_eq!(parts(&r), (held.0.to_string(), held.1.to_string()), "{paths:?}");
        assert_eq!(
            r.git(&["rev-parse", "stash@{0}^1", "stash@{0}^2^"]),
            r.git(&["rev-parse", "HEAD", "HEAD"]),
            "on HEAD, as git's"
        );
    }
    assert_eq!(r.git(&["ls-tree", "-r", "--name-only", "stash@{0}^3"]), "d/y.txt\nn.txt");
    assert_eq!(journal(&env.api, id, &r).await["undo"]["label"], "add to stash \"WIP on main: s.txt (staged)\"");
    pop_top(&env.api, id, &r).await;
    assert_eq!(RepoState::capture(&r), before);
}

/// A file in both: each part 3-way merged with its own, in either order of the parts; on
/// the same lines, refused with nothing changed and no entry.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_in_both_combines_or_refuses() {
    let env = WriteEnv::new();
    for (first, then) in [("staged", "unstaged"), ("unstaged", "staged")] {
        let r = mixed();
        let id = open(&env.api, &r).await;
        let before = RepoState::capture(&r);
        stash_part(&env.api, id, &r, &["m.txt"], first).await.unwrap();
        add_part(&env.api, id, &r, &["m.txt"], then).await.unwrap();
        assert!(!r.git(&["status", "--porcelain"]).contains("m.txt"), "{first}, then {then}: both parts stashed");
        assert_eq!(r.git(&["show", "stash@{0}^2:m.txt"]), TEN.replacen("1\n", "one\n", 1).trim_end());
        assert_eq!(
            r.git(&["show", "stash@{0}:m.txt"]),
            TEN.replacen("1\n", "one\n", 1).replace("8\n", "eight\n").trim_end()
        );
        pop_top(&env.api, id, &r).await;
        assert_eq!(RepoState::capture(&r), before, "{first}, then {then}");
    }
    let r = TestRepo::new();
    identity(&r);
    r.write("a.txt", TEN);
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "one"]);
    r.write("a.txt", &TEN.replacen("1\n", "one\n", 1));
    r.git(&["add", "a.txt"]);
    let id = open(&env.api, &r).await;
    stash_part(&env.api, id, &r, &["a.txt"], "staged").await.unwrap();
    r.write("a.txt", &TEN.replace("8\n", "eight\n"));
    r.git(&["add", "a.txt"]);
    let before = RepoState::capture(&r);
    add_part(&env.api, id, &r, &["a.txt"], "staged").await.unwrap();
    assert_eq!(
        r.git(&["show", "stash@{0}^2:a.txt"]),
        TEN.replacen("1\n", "one\n", 1).replace("8\n", "eight\n").trim_end(),
        "both staged changes"
    );
    let s = journal(&env.api, id, &r).await;
    send(&env.api, json!({"method": "undo", "params": {"repo": id, "worktree": wt(&r), "entry": s["undo"]["entry"]}}))
        .await
        .unwrap();
    assert_eq!(RepoState::capture(&r), before);
    // The same lines in both: refused, nothing changed, no entry.
    for (staged, unstaged) in [("1\n2\n", "uno\n2\n"), ("1\n2\n", "1\ntwo\n")] {
        r.write("a.txt", &TEN.replacen(staged, unstaged, 1));
        r.git(&["add", "a.txt"]);
        let held = RepoState::capture(&r);
        let label = journal(&env.api, id, &r).await["undo"]["label"].clone();
        let e = add_part(&env.api, id, &r, &["a.txt"], "staged").await.unwrap_err();
        assert_eq!(
            (e.kind, e.message.as_str()),
            (
                GbErrorKind::Conflict,
                "Can't add to \"WIP on main: a.txt (staged)\": a.txt has changes in both on or next to the same lines. Nothing changed"
            ),
            "{unstaged:?}"
        );
        assert_eq!(RepoState::capture(&r), held, "{unstaged:?}");
        assert_eq!(journal(&env.api, id, &r).await["undo"]["label"], label, "no entry");
    }
}

/// Untracked files: the stash's and the new ones together; the same file with other
/// contents refuses.
#[tokio::test(flavor = "multi_thread")]
async fn untracked_files_join_the_stashs_own() {
    let env = WriteEnv::new();
    let r = repo();
    r.write("n.txt", "n\n");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    stash_part(&env.api, id, &r, &["n.txt"], "unstaged").await.unwrap();
    r.write("z.txt", "z\n");
    let with_z = RepoState::capture(&r);
    add_part(&env.api, id, &r, &["z.txt"], "unstaged").await.unwrap();
    assert_eq!(r.git(&["ls-tree", "-r", "--name-only", "stash@{0}^3"]), "n.txt\nz.txt");
    assert_eq!(r.git(&["status", "--porcelain", "-uall"]), "");
    r.write("n.txt", "another n\n");
    let held = RepoState::capture(&r);
    let e = add_part(&env.api, id, &r, &["n.txt"], "unstaged").await.unwrap_err();
    assert_eq!(
        e.message,
        "Can't add to \"WIP on main: n.txt (unstaged)\": n.txt is untracked in both, with different contents. Nothing changed"
    );
    assert_eq!(RepoState::capture(&r), held);
    std::fs::remove_file(r.path().join("n.txt")).unwrap();
    // Undo, then Pop: each step back exactly.
    let s = journal(&env.api, id, &r).await;
    send(&env.api, json!({"method": "undo", "params": {"repo": id, "worktree": wt(&r), "entry": s["undo"]["entry"]}}))
        .await
        .unwrap();
    assert_eq!(RepoState::capture(&r), with_z);
    std::fs::remove_file(r.path().join("z.txt")).unwrap();
    pop_top(&env.api, id, &r).await;
    assert_eq!(RepoState::capture(&r), before);
}

/// Undo puts the very same stash back on top and the changes back in the files; redo adds
/// them again, the same combined stash; undo again.
#[tokio::test(flavor = "multi_thread")]
async fn adding_undoes_and_redoes_exactly() {
    let env = WriteEnv::new();
    for (paths, part) in [(vec!["o.txt"], "staged"), (vec!["d", "u.txt"], "unstaged"), (vec!["m.txt"], "unstaged")] {
        let r = mixed();
        let id = open(&env.api, &r).await;
        stash_part(&env.api, id, &r, &["s.txt", "m.txt"], "staged").await.unwrap();
        let before = RepoState::capture(&r);
        add_part(&env.api, id, &r, &paths, part).await.unwrap();
        let after = RepoState::capture(&r);
        let held = (parts(&r), stashed(&r));
        undo_redo(&env.api, id, &r, &before, |s| {
            assert_eq!((&s.files, &s.index, &s.untracked), (&after.files, &after.index, &after.untracked), "{paths:?}");
            assert_eq!(list(&r), "On main: WIP on main: s.txt and 1 more (staged)");
            assert_eq!((parts(&r), stashed(&r)), held, "{paths:?}");
        })
        .await;
        let s = journal(&env.api, id, &r).await;
        send(
            &env.api,
            json!({"method": "undo", "params": {"repo": id, "worktree": wt(&r), "entry": s["undo"]["entry"]}}),
        )
        .await
        .unwrap();
        assert_eq!(RepoState::capture(&r), before, "{paths:?}");
    }
}

/// Refused, nothing changed: HEAD moved since the stash, no stash, one that's no longer the
/// latest, and the part alone (no paths).
#[tokio::test(flavor = "multi_thread")]
async fn adding_is_refused_off_the_stashs_base_or_without_it() {
    let env = WriteEnv::new();
    let r = mixed();
    let id = open(&env.api, &r).await;
    let held = RepoState::capture(&r);
    let into = |oid: &str| json!({"method": "stashPush", "params": {"repo": id, "worktree": wt(&r), "message": "", "paths": ["o.txt"], "part": "staged", "into": oid}});
    let e = send(&env.api, into(r.made_up_oid('0').as_str())).await.unwrap_err();
    assert_eq!((e.kind, e.message.as_str()), (GbErrorKind::NotFound, "That stash is gone"));
    assert_eq!(RepoState::capture(&r), held);
    stash_part(&env.api, id, &r, &["s.txt"], "staged").await.unwrap();
    let older = top(&r);
    stash_part(&env.api, id, &r, &["u.txt"], "unstaged").await.unwrap();
    let held = RepoState::capture(&r);
    let e = send(&env.api, into(&older)).await.unwrap_err();
    assert_eq!(e.message, "The latest stash changed; nothing was added");
    let e = send(
        &env.api,
        json!({"method": "stashPush", "params": {"repo": id, "worktree": wt(&r), "message": "", "into": top(&r)}}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, GbErrorKind::InvalidInput);
    assert_eq!(RepoState::capture(&r), held);
    r.git(&["commit", "-q", "-m", "staged ones"]);
    let held = RepoState::capture(&r);
    let e = add_part(&env.api, id, &r, &["m.txt"], "unstaged").await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (
            GbErrorKind::InvalidInput,
            "\"WIP on main: u.txt (unstaged)\" was stashed on another commit (HEAD moved since): stash the changes on their own instead. Nothing changed"
        )
    );
    assert_eq!(RepoState::capture(&r), held);
}

/// A fold that fails once the part is stashed: the latest stash stays as it was, the part
/// is kept in a stash of its own, and Undo puts it back.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_fold_keeps_the_part_in_its_own_stash() {
    let env = WriteEnv::new();
    let r = mixed();
    let id = open(&env.api, &r).await;
    stash_part(&env.api, id, &r, &["s.txt"], "staged").await.unwrap();
    let (before, old) = (RepoState::capture(&r), top(&r));
    FOLD_FAILS.lock().unwrap().push(crate::platform::fs::canonicalize(r.path()).unwrap());
    let e = add_part(&env.api, id, &r, &["o.txt"], "staged").await.unwrap_err();
    assert_eq!(
        e.message,
        "The changes are stashed on their own as \"WIP on main: o.txt (staged)\": they couldn't be added to \"WIP on main: s.txt (staged)\" (folding fails (test))"
    );
    assert_eq!(list(&r), "On main: WIP on main: o.txt (staged)\nOn main: WIP on main: s.txt (staged)");
    assert_eq!(r.git(&["rev-parse", "stash@{1}"]), old);
    let s = journal(&env.api, id, &r).await;
    send(&env.api, json!({"method": "undo", "params": {"repo": id, "worktree": wt(&r), "entry": s["undo"]["entry"]}}))
        .await
        .unwrap();
    assert_eq!(RepoState::capture(&r), before);
}

/// The combined stash is shaped as git's: a terminal's `git stash pop --index` restores it.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminals_pop_restores_a_combined_stash() {
    let env = WriteEnv::new();
    let r = TestRepo::new();
    identity(&r);
    for f in ["a.txt", "b.txt", "c.txt"] {
        r.write(f, TEN);
    }
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "one"]);
    r.write("a.txt", &TEN.replacen("1\n", "one\n", 1));
    r.write("b.txt", &TEN.replacen("1\n", "one\n", 1));
    r.git(&["add", "."]);
    r.write("c.txt", &TEN.replace("8\n", "eight\n"));
    r.write("n.txt", "n\n");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    stash_part(&env.api, id, &r, &["a.txt"], "staged").await.unwrap();
    add_part(&env.api, id, &r, &["b.txt"], "staged").await.unwrap();
    add_part(&env.api, id, &r, &["c.txt", "n.txt"], "unstaged").await.unwrap();
    assert_eq!(r.git(&["status", "--porcelain", "-uall"]), "");
    r.git(&["stash", "pop", "-q", "--index"]);
    assert_eq!(RepoState::capture(&r), before);
}

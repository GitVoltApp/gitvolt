use super::*;

// --- some paths only ---

/// `dirty`, and: e staged (another file's staged change), d/x unstaged, d/y untracked.
fn dirtier(r: &TestRepo) {
    r.write("d/x.txt", "x\n");
    r.write("e.txt", "e\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "two"]);
    dirty(r);
    r.write("e.txt", "e staged\n");
    r.git(&["add", "e.txt"]);
    r.write("d/x.txt", "x unstaged\n");
    r.write("d/y.txt", "y untracked\n");
}

async fn stash_some(api: &crate::api::Api, id: u32, r: &TestRepo, paths: &[&str]) -> serde_json::Value {
    send(api, json!({"method": "stashPush", "params": {"repo": id, "worktree": wt(r), "message": "", "paths": paths}}))
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stash_of_some_files_leaves_the_others_and_their_staged_state() {
    let env = WriteEnv::new();
    let r = repo();
    dirtier(&r);
    let id = open(&env.api, &r).await;
    let status = || r.git(&["status", "--porcelain", "-uall"]);
    let before = RepoState::capture(&r);
    // A staged file (its unstaged edit too), an unstaged one, an untracked one, a folder.
    for (paths, gone, left, name) in [
        (vec!["a.txt"], vec!["a.txt"], " M b.txt\n M d/x.txt\nM  e.txt\n?? c.txt\n?? d/y.txt", "WIP on main: a.txt"),
        (vec!["b.txt"], vec!["b.txt"], "M  a.txt\n M d/x.txt\nM  e.txt\n?? c.txt\n?? d/y.txt", "WIP on main: b.txt"),
        (vec!["c.txt"], vec!["c.txt"], "M  a.txt\n M b.txt\n M d/x.txt\nM  e.txt\n?? d/y.txt", "WIP on main: c.txt"),
        (vec!["d"], vec!["d/x.txt", "d/y.txt"], "M  a.txt\n M b.txt\nM  e.txt\n?? c.txt", "WIP on main: d"),
        (
            vec!["a.txt", "c.txt"],
            vec!["a.txt", "c.txt"],
            " M b.txt\n M d/x.txt\nM  e.txt\n?? d/y.txt",
            "WIP on main: a.txt and 1 more",
        ),
    ] {
        let out = stash_some(&env.api, id, &r, &paths).await;
        assert_eq!(out["outcome"]["status"], "stashed", "{paths:?}");
        assert_eq!(out["outcome"]["oid"].as_str(), Some(top(&r).as_str()));
        assert_eq!(status(), left, "{paths:?}: the others untouched, staged ones still staged");
        assert_eq!(stashed(&r), gone, "{paths:?}: the stash holds those only");
        assert_eq!(r.git(&["stash", "list", "--format=%gs"]), format!("On main: {name}"));
        assert_eq!(journal(&env.api, id, &r).await["undo"]["label"], format!("stash \"{name}\""));
        undo_redo(&env.api, id, &r, &before, |after| {
            assert_eq!(after.stashes.lines().count(), 1, "re-pushed");
            assert_eq!(stashed(&r), gone, "{paths:?}: redo stashes those only");
        })
        .await;
        let s = journal(&env.api, id, &r).await;
        send(
            &env.api,
            json!({"method": "undo", "params": {"repo": id, "worktree": wt(&r), "entry": s["undo"]["entry"]}}),
        )
        .await
        .unwrap();
        assert_eq!(RepoState::capture(&r), before, "{paths:?}: undo applies it back, staged as it was");
    }
}

/// A staged rename's other side goes with it, whichever side is asked: never half a rename.
#[tokio::test(flavor = "multi_thread")]
async fn a_stash_of_a_renamed_file_takes_both_sides() {
    let env = WriteEnv::new();
    let r = repo();
    r.git(&["mv", "a.txt", "moved.txt"]);
    r.write("b.txt", "b unstaged\n");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    assert_eq!(r.git(&["status", "--porcelain"]), " M b.txt\nR  a.txt -> moved.txt");
    stash_some(&env.api, id, &r, &["moved.txt"]).await;
    assert_eq!(r.git(&["status", "--porcelain"]), " M b.txt", "a.txt is back, moved.txt gone");
    assert_eq!(stashed(&r), ["a.txt", "moved.txt"]);
    assert_eq!(r.git(&["stash", "list", "--format=%gs"]), "On main: WIP on main: moved.txt");
    undo_redo(&env.api, id, &r, &before, |_| {}).await;
    assert_eq!(r.git(&["status", "--porcelain"]), " M b.txt");
    r.git(&["stash", "pop", "-q", "--index"]);
    assert_eq!(RepoState::capture(&r).index, before.index);
    stash_some(&env.api, id, &r, &["a.txt"]).await;
    assert_eq!(r.git(&["status", "--porcelain"]), " M b.txt", "from the old side too");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stash_of_unchanged_files_is_nothing_to_stash() {
    let env = WriteEnv::new();
    let r = repo();
    r.write("b.txt", "b unstaged\n");
    let id = open(&env.api, &r).await;
    let held = RepoState::capture(&r);
    for paths in [vec!["a.txt"], vec!["gone.txt"]] {
        let out = stash_some(&env.api, id, &r, &paths).await;
        assert_eq!(out["outcome"], json!({"status": "nothingToStash"}), "{paths:?}");
    }
    assert!(journal(&env.api, id, &r).await["undo"].is_null());
    let e = send(
        &env.api,
        json!({"method": "stashPush", "params": {"repo": id, "worktree": wt(&r), "message": "", "paths": []}}),
    )
    .await
    .unwrap_err();
    assert_eq!(serde_json::to_value(&e).unwrap()["kind"], "InvalidInput", "an empty list never stashes everything");
    assert_eq!(RepoState::capture(&r), held);
}

/// A staged deletion whose file is gone (`git rm`) is stashed staged, and comes back so.
#[tokio::test(flavor = "multi_thread")]
async fn a_stash_of_a_staged_deletion_keeps_it_staged() {
    let env = WriteEnv::new();
    let r = repo();
    r.git(&["rm", "-q", "a.txt"]);
    r.write("b.txt", "b unstaged\n");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    assert_eq!(stash_some(&env.api, id, &r, &["a.txt"]).await["outcome"]["status"], "stashed");
    assert_eq!(r.git(&["status", "--porcelain"]), " M b.txt");
    assert_eq!(r.git(&["diff", "--name-status", "stash@{0}^1", "stash@{0}^2"]), "D\ta.txt", "staged in the stash");
    undo_redo(&env.api, id, &r, &before, |_| {}).await;
    assert_eq!(r.git(&["status", "--porcelain"]), " M b.txt");
}

/// Pop and Apply never change the staged state of the files outside the stash: git's own
/// `apply --index` resets the whole index and then refuses over a staged change.
#[tokio::test(flavor = "multi_thread")]
async fn a_pop_keeps_the_other_files_staged() {
    let env = WriteEnv::new();
    let pop = async |r: &TestRepo, id: u32| {
        send(
            &env.api,
            json!({"method": "stashApply", "params": {"repo": id, "worktree": wt(r), "oid": top(r), "pop": true}}),
        )
        .await
    };
    // Some paths, the other file staged all along.
    let r = repo();
    dirty(&r);
    r.git(&["add", "b.txt"]);
    r.write("a.txt", "a staged and more\n");
    let id = open(&env.api, &r).await;
    let held = RepoState::capture(&r);
    stash_some(&env.api, id, &r, &["a.txt"]).await;
    assert_eq!(r.git(&["status", "--porcelain"]), "M  b.txt\n?? c.txt");
    pop(&r, id).await.unwrap();
    assert_eq!(RepoState::capture(&r), held, "a's staged part staged again, b still staged");
    // A whole stash with a staged part, another file staged since.
    let r = repo();
    dirty(&r);
    r.git(&["stash", "push", "-q", "--include-untracked"]);
    r.write("e.txt", "e staged since\n");
    r.git(&["add", "e.txt"]);
    let id = open(&env.api, &r).await;
    pop(&r, id).await.unwrap();
    assert_eq!(r.git(&["status", "--porcelain"]), "M  a.txt\n M b.txt\nA  e.txt\n?? c.txt");
    assert!(r.git(&["stash", "list"]).is_empty());
    // A path of the stash that's staged now: git's refusal, the question, nothing changed.
    let r = repo();
    dirty(&r);
    r.git(&["stash", "push", "-q", "--include-untracked"]);
    r.write("a.txt", "a staged since\n");
    r.git(&["add", "a.txt"]);
    let id = open(&env.api, &r).await;
    let held = RepoState::capture(&r);
    let e = pop(&r, id).await.unwrap_err();
    assert_eq!(serde_json::to_value(&e).unwrap()["detail"], json!({"kind": "applyWithoutIndex"}));
    assert_eq!(RepoState::capture(&r), held);
}

/// Undo applies the stash itself: a `before` that's older than what was stashed (an editor's
/// autosave in between) is never restored over it.
#[tokio::test(flavor = "multi_thread")]
async fn undoing_a_stash_of_some_paths_applies_what_it_holds() {
    let env = WriteEnv::new();
    let r = repo();
    r.write("a.txt", "older\n");
    let older = r.git(&["stash", "create"]);
    r.write("a.txt", "autosaved\n");
    r.write("b.txt", "b staged\n");
    r.git(&["add", "b.txt"]);
    let id = open(&env.api, &r).await;
    stash_some(&env.api, id, &r, &["a.txt"]).await;
    let root = std::fs::canonicalize(r.path()).unwrap();
    let stale = crate::journal::Snapshot {
        commit: older,
        paths: vec!["a.txt".into()],
        untracked: vec![],
        modes: Default::default(),
    };
    env.api.journal(&root).unwrap().update(|j| j.undo.last_mut().unwrap().before = Some(stale)).unwrap();
    let s = journal(&env.api, id, &r).await;
    send(&env.api, json!({"method": "undo", "params": {"repo": id, "worktree": wt(&r), "entry": s["undo"]["entry"]}}))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("a.txt")).unwrap(), "autosaved\n");
    assert_eq!(r.git(&["status", "--porcelain"]), " M a.txt\nM  b.txt");
}

/// Narrowed with no identity configured: the stash keeps the one git chose for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_stash_of_some_paths_narrows_without_an_identity() {
    use crate::git::GitCli;
    use std::sync::Arc;
    const IDENT: [&str; 5] =
        ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL", "EMAIL"];
    let env: Vec<_> =
        crate::testing::isolated_git_env().into_iter().filter(|(k, _)| !IDENT.iter().any(|i| k == i)).collect();
    // Nobody named, but what a command is given itself.
    let cli = GitCli::new(Arc::new(crate::log::CommandLog::new(100))).with_env(env).with_command_hook(Arc::new(
        |cmd: &mut std::process::Command| {
            let given: Vec<String> =
                cmd.get_envs().filter(|(_, v)| v.is_some()).map(|(k, _)| k.to_string_lossy().into_owned()).collect();
            for var in IDENT.into_iter().filter(|v| !given.iter().any(|g| g == v)) {
                cmd.env_remove(var);
            }
        },
    ));
    let data = tempfile::tempdir().unwrap();
    let api = crate::api::Api::new(cli, None).with_data_dir(data.path().to_path_buf());
    let r = TestRepo::new();
    r.write("a.txt", "a\n");
    r.write("b.txt", "b\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "one"]);
    r.write("a.txt", "a edited\n");
    r.write("b.txt", "b staged\n");
    r.git(&["add", "b.txt"]);
    let id = open(&api, &r).await;
    stash_some(&api, id, &r, &["a.txt"]).await;
    assert_eq!(stashed(&r), ["a.txt"], "narrowed");
    assert_eq!(r.git(&["show", "-s", "--format=%an <%ae>", "stash@{0}"]), "git stash <git@stash>");
}

/// A name that isn't UTF-8 is stashed as itself: the narrowed stash never holds a made-up one.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_stash_of_a_folder_keeps_names_that_arent_utf8() {
    use std::os::unix::ffi::OsStrExt;
    let name = std::path::Path::new(std::ffi::OsStr::from_bytes(b"d/caf\xe9.txt"));
    let env = WriteEnv::new();
    let r = repo();
    r.write("d/x.txt", "x\n");
    match std::fs::write(r.path().join(name), "base\n") {
        // APFS takes only UTF-8 names: no such file can be in a worktree there.
        Err(_) if cfg!(target_os = "macos") => return,
        written => written.unwrap(),
    }
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "two"]);
    std::fs::write(r.path().join(name), "edited\n").unwrap();
    r.write("b.txt", "b staged\n");
    r.git(&["add", "b.txt"]);
    let id = open(&env.api, &r).await;
    stash_some(&env.api, id, &r, &["d"]).await;
    assert_eq!(std::fs::read(r.path().join(name)).unwrap(), b"base\n");
    assert_eq!(r.git(&["status", "--porcelain"]), "M  b.txt");
    r.git(&["stash", "pop", "-q"]);
    assert_eq!(std::fs::read(r.path().join(name)).unwrap(), b"edited\n");
    assert_eq!(std::fs::read_dir(r.path().join("d")).unwrap().count(), 2, "no other name made up");
}

/// git stores the stash, then fails cleaning the file up (a clean filter that fails once a
/// stash is stored: the cleanup's `add`): the stash is recorded (Undo applies it) and the
/// error says where the changes are.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_stash_git_stored_before_failing_is_recorded() {
    let env = WriteEnv::new();
    let r = repo();
    let stored = r.path().join(".git/logs/refs/stash");
    r.git(&["config", "filter.flaky.clean", &format!("[ -e {} ] && exit 1; cat", stored.display())]);
    r.git(&["config", "filter.flaky.required", "true"]);
    std::fs::write(r.path().join(".git/info/attributes"), "a.txt filter=flaky\n").unwrap();
    r.write("a.txt", "a edited\n");
    let id = open(&env.api, &r).await;
    let e = send(
        &env.api,
        json!({"method": "stashPush", "params": {"repo": id, "worktree": wt(&r), "message": "", "paths": ["a.txt"]}}),
    )
    .await
    .unwrap_err();
    assert!(e.message.starts_with("git stored the stash \"WIP on main: a.txt\", then failed"), "{}", e.message);
    assert_eq!(r.git(&["stash", "list", "--format=%gs"]), "On main: WIP on main: a.txt");
    assert_eq!(journal(&env.api, id, &r).await["undo"]["label"], "stash \"WIP on main: a.txt\"");
}

/// A path with glob characters is taken literally.
#[tokio::test(flavor = "multi_thread")]
async fn a_stash_of_some_paths_takes_them_literally() {
    let env = WriteEnv::new();
    let r = repo();
    r.write("[ab].txt", "glob\n");
    r.write("b.txt", "b unstaged\n");
    let id = open(&env.api, &r).await;
    stash_some(&env.api, id, &r, &["[ab].txt"]).await;
    assert_eq!(stashed(&r), ["[ab].txt"]);
    assert_eq!(r.git(&["status", "--porcelain"]), " M b.txt");
}

use super::*;

// --- Repo safety ---

/// A repository to clone from, with one commit.
fn upstream() -> TestRepo {
    let s = TestRepo::new();
    identity(&s);
    s.write("s.txt", "s\n");
    s.git(&["add", "."]);
    s.git(&["commit", "-q", "-m", "s"]);
    s
}

/// `git clone` of `from` at `at`, with a local-only commit (what the user would lose).
fn embed(r: &TestRepo, from: &TestRepo, at: &str) {
    r.git(&["clone", "-q", &from.path().display().to_string(), at]);
    let sm = r.path().join(at);
    for args in [&["config", "user.name", "Ada Lovelace"][..], &["config", "user.email", "ada@example.com"]] {
        r.git_in(&sm, args);
    }
    std::fs::write(sm.join("local.txt"), "local\n").unwrap();
    r.git_in(&sm, &["add", "local.txt"]);
    r.git_in(&sm, &["commit", "-q", "-m", "local-only"]);
}

fn stash_push(id: u32, r: &TestRepo, message: &str) -> serde_json::Value {
    json!({"method": "stashPush", "params": {"repo": id, "worktree": wt(r), "message": message}})
}

/// HEAD has the file `b.txt`; the user replaced it by a folder holding a clone.
/// `stash push -u` skips the clone, then its `reset --hard` writes the file over the folder,
/// clone and all: refused, nothing changed.
#[tokio::test(flavor = "multi_thread")]
async fn a_stash_never_deletes_a_clone_in_place_of_a_tracked_file() {
    let sub = upstream();
    let r = repo();
    std::fs::remove_file(r.path().join("b.txt")).unwrap();
    embed(&r, &sub, "b.txt/lib");
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    let shown = RepoState::capture(&r);
    let e = send(&env.api, stash_push(id, &r, "s")).await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::InvalidInput, "b.txt/lib is a repository in the way of the stash: move it first")
    );
    assert_eq!(RepoState::capture(&r), shown);
    assert!(r.path().join("b.txt/lib/.git").is_dir());
    assert_eq!(r.git(&["stash", "list"]), "");
}

/// HEAD has a populated gitlink `sm`; the stash replaced it by the file `sm`.
/// Popping it would write the file over the clone (a local-only commit inside): refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_pop_never_deletes_a_populated_submodule_where_the_stash_has_a_file() {
    let sub = upstream();
    let r = repo();
    embed(&r, &sub, "sm");
    r.git(&["add", "sm"]);
    r.git(&["commit", "-q", "-m", "gitlink"]);
    r.git(&["rm", "-q", "--cached", "sm"]);
    let aside = r.root().join("sm-aside");
    std::fs::rename(r.path().join("sm"), &aside).unwrap();
    r.write("sm", "file\n");
    r.git(&["add", "sm"]);
    r.git(&["stash", "push", "-q", "-m", "s"]);
    let _ = std::fs::remove_dir(r.path().join("sm"));
    std::fs::rename(&aside, r.path().join("sm")).unwrap();
    assert_eq!(r.git(&["status", "--porcelain"]), "", "clean");
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    let shown = RepoState::capture(&r);
    for pop in [true, false] {
        let e = send(
            &env.api,
            json!({"method": "stashApply", "params": {"repo": id, "worktree": wt(&r), "oid": top(&r), "pop": pop}}),
        )
        .await
        .unwrap_err();
        let what = if pop { "pop" } else { "apply" };
        assert_eq!(
            (e.kind, e.message.as_str()),
            (GbErrorKind::InvalidInput, format!("sm is a repository in the way of the {what}: move it first").as_str())
        );
    }
    assert_eq!(RepoState::capture(&r), shown);
    assert!(r.path().join("sm/.git").is_dir());
}

/// The stash turned the tracked folder `vendor/` into the file `vendor`; since the
/// push, an ignored clone sits at `vendor/lib`. Undoing the push (an apply) would delete it,
/// ignored or not: refused, and the stash stays.
#[tokio::test(flavor = "multi_thread")]
async fn undoing_a_push_never_deletes_an_ignored_clone_under_a_replaced_folder() {
    let sub = upstream();
    let r = repo();
    r.write("vendor/x", "vx\n");
    r.write(".gitignore", "vendor/lib/\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "vendor"]);
    r.git(&["rm", "-q", "-r", "vendor"]);
    r.write("vendor", "file\n");
    r.git(&["add", "vendor"]);
    let env = WriteEnv::new();
    let id = open(&env.api, &r).await;
    send(&env.api, stash_push(id, &r, "s")).await.unwrap();
    assert_eq!(std::fs::read_to_string(r.path().join("vendor/x")).unwrap(), "vx\n");
    embed(&r, &sub, "vendor/lib");
    assert_eq!(r.git(&["status", "--porcelain"]), "", "the clone is ignored");
    let shown = RepoState::capture(&r);
    let s = journal(&env.api, id, &r).await;
    let e = send(
        &env.api,
        json!({"method": "undo", "params": {"repo": id, "worktree": wt(&r), "entry": s["undo"]["entry"]}}),
    )
    .await
    .unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::InvalidInput, "vendor/lib is a repository in the way of the undo: move it first")
    );
    assert_eq!(RepoState::capture(&r), shown);
    assert!(r.path().join("vendor/lib/.git").is_dir());
    assert_eq!(r.git(&["stash", "list"]).lines().count(), 1);
}

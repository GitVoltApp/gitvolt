use super::*;

fn wt(root: &str, git_dir: &str) -> WatchedWorktree {
    WatchedWorktree { root: root.into(), git_dir: git_dir.into() }
}

#[test]
fn a_merge_head_changes_the_state_digest() {
    let r = TestRepo::new();
    r.commit("c");
    let wts = [WatchedWorktree { root: r.path().to_path_buf(), git_dir: r.path().join(".git") }];
    let digests = Default::default();
    let before = git_state(&r.path().join(".git"), &wts, &digests);
    std::fs::write(r.path().join(".git/MERGE_HEAD"), "x\n").unwrap();
    let after = git_state(&r.path().join(".git"), &wts, &digests);
    assert_eq!(changed_kinds(&before, &after), [ChangeKind::State].into_iter().collect());
}

/// A terminal's `git status` takes and drops `index.lock` on every run: none of it reaches
/// the loop. Renaming a lock into place, a folder named `*.lock`, and an overflow still do.
#[test]
fn lock_files_alone_are_not_relevant() {
    let ev = |kind, paths: &[&str]| paths.iter().fold(notify::Event::new(kind), |e, p| e.add_path(PathBuf::from(p)));
    let lock = "/r/.git/index.lock";
    for kind in [
        EventKind::Create(CreateKind::File),
        EventKind::Access(AccessKind::Close(AccessMode::Write)),
        EventKind::Modify(ModifyKind::Data(notify::event::DataChange::Any)),
        EventKind::Remove(RemoveKind::File),
    ] {
        assert!(!relevant(&ev(kind, &[lock])), "{kind:?}");
    }
    assert!(relevant(&ev(EventKind::Access(AccessKind::Close(AccessMode::Write)), &["/r/.git/index"])));
    assert!(relevant(&ev(EventKind::Modify(ModifyKind::Name(RenameMode::Both)), &[lock, "/r/.git/index"])));
    assert!(relevant(&ev(EventKind::Remove(RemoveKind::Folder), &["/r/build.lock"])));
    assert!(relevant(&overflow()));
}

#[test]
fn classifies_git_dir_and_worktree_paths() {
    let c = Path::new("/r/.git");
    let wts = [
        wt("/r", "/r/.git"),
        wt("/w/hotfix", "/r/.git/worktrees/hotfix"),
        wt("/r/nested-wt", "/r/.git/worktrees/nested"),
    ];
    let k = |p: &str| classify(Path::new(p), c, &wts).map(|x| (x.kind, x.worktree));
    assert_eq!(k("/r/.git/HEAD"), Some((ChangeKind::Head, Some(0))));
    assert_eq!(k("/r/.git/index"), Some((ChangeKind::Index, Some(0))));
    assert_eq!(k("/r/.git/refs/heads/main"), Some((ChangeKind::Refs, None)));
    assert_eq!(k("/r/.git/packed-refs"), Some((ChangeKind::Refs, None)));
    assert_eq!(k("/r/.git/refs/stash"), Some((ChangeKind::Stash, None)));
    assert_eq!(k("/r/.git/logs/refs/stash"), Some((ChangeKind::Stash, None)));
    assert_eq!(k("/r/.git/config"), Some((ChangeKind::Config, None)));
    assert_eq!(k("/r/.git/MERGE_HEAD"), Some((ChangeKind::State, Some(0))));
    assert_eq!(k("/r/.git/rebase-merge"), Some((ChangeKind::State, Some(0))));
    assert_eq!(k("/r/.git/rebase-merge/msgnum"), Some((ChangeKind::State, Some(0))));
    assert_eq!(k("/r/.git/worktrees/hotfix/CHERRY_PICK_HEAD"), Some((ChangeKind::State, Some(1))));
    assert_eq!(k("/r/.git/worktrees/hotfix/rebase-apply/next"), Some((ChangeKind::State, Some(1))));
    assert_eq!(k("/r/.git/MERGE_MSG"), None, "the message alone isn't a state change");
    assert_eq!(k("/r/.git/worktrees/hotfix/HEAD"), Some((ChangeKind::Head, Some(1))));
    assert_eq!(k("/r/.git/worktrees/hotfix/index"), Some((ChangeKind::Index, Some(1))));
    assert_eq!(k("/r/.git/index.lock"), None);
    assert_eq!(k("/r/.git/refs/heads/main.lock"), None);
    assert_eq!(k("/r/.git/objects/ab/cdef"), None);
    assert_eq!(k("/r/.git/FETCH_HEAD"), None);
    assert_eq!(k("/r/.git/logs/HEAD"), None);
    assert_eq!(k("/r/src/a.php"), Some((ChangeKind::Worktree, Some(0))));
    assert_eq!(k("/w/hotfix/src/a.php"), Some((ChangeKind::Worktree, Some(1))));
    assert_eq!(k("/r/nested-wt/x"), Some((ChangeKind::Worktree, Some(2))), "longest root wins");
    assert_eq!(k("/w/hotfix/.git"), None);
    assert_eq!(k("/elsewhere/x"), None);
}

#[test]
fn plans_flat_watches_on_tracked_dirs_only() {
    let r = TestRepo::new();
    r.write("src/deep/a.txt", "a\n");
    r.write("top.txt", "t\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "c"]);
    std::fs::create_dir_all(r.path().join("node_modules/pkg")).unwrap();
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    let common = root.join(".git");
    let p = plan(&common, &[WatchedWorktree { root: root.clone(), git_dir: common.clone() }]);
    assert!(p.flat.contains(&root) && p.flat.contains(&root.join("src")) && p.flat.contains(&root.join("src/deep")));
    assert!(p.flat.contains(&common));
    assert!(p.recursive.contains(&common.join("refs")));
    assert!(!p.flat.iter().any(|d| d.starts_with(root.join("node_modules"))), "untracked trees aren't watched");
}

/// Each snapshot reads only the files whose stat moved since the last one, and still sees a
/// branch moved (its ref file rewritten at the same size).
#[test]
fn the_git_snapshot_tells_which_kinds_changed() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let common = crate::platform::fs::canonicalize(r.path().join(".git")).unwrap();
    let wts = [WatchedWorktree { root: crate::platform::fs::canonicalize(r.path()).unwrap(), git_dir: common.clone() }];
    let digests = Default::default();
    let snap = || git_state(&common, &wts, &digests);
    let mut before = snap();
    assert!(changed_kinds(&before, &snap()).is_empty(), "stable");
    let mut step = |f: &dyn Fn(), want: &[ChangeKind]| {
        f();
        let now = snap();
        assert_eq!(changed_kinds(&before, &now), want.iter().copied().collect::<BTreeSet<_>>());
        before = now;
    };
    step(&|| drop(r.git(&["branch", "snap-branch"])), &[ChangeKind::Refs]);
    step(&|| drop(r.git(&["update-ref", "refs/heads/snap-branch", "HEAD~1"])), &[ChangeKind::Refs]);
    step(&|| drop(r.git(&["config", "gitvolt.test", "1"])), &[ChangeKind::Config]);
    step(&|| drop(r.git(&["switch", "-q", "snap-branch"])), &[ChangeKind::Head]);
    step(&|| drop(r.git(&["stash", "push", "-q"])), &[ChangeKind::Stash]);
}

/// Only what moves the commit a worktree's HEAD resolves to counts: a commit on its branch,
/// or a detached HEAD moved; not another branch, a remote ref, or the refs being packed.
#[test]
fn the_git_snapshot_tells_whose_head_moved() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let common = crate::platform::fs::canonicalize(r.path().join(".git")).unwrap();
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    let wts = [WatchedWorktree { root: root.clone(), git_dir: common.clone() }];
    let digests = Default::default();
    let mut before = git_state(&common, &wts, &digests);
    let head = || r.git(&["rev-parse", "HEAD"]).trim().to_string();
    assert_eq!(before.tips[&root], Some(head()), "a loose branch");
    let mut step = |f: &dyn Fn(), moved: bool| {
        f();
        let now = git_state(&common, &wts, &digests);
        assert_eq!(moved_tips(&before, &now), if moved { vec![root.clone()] } else { vec![] });
        assert_eq!(now.tips[&root], Some(head()));
        before = now;
    };
    step(&|| drop(r.git(&["branch", "elsewhere"])), false);
    step(&|| drop(r.git(&["update-ref", "refs/remotes/origin/fetched", "HEAD~1"])), false);
    step(&|| drop(r.git(&["pack-refs", "--all"])), false);
    step(&|| drop(r.git(&["commit", "-q", "--allow-empty", "-m", "on the branch"])), true);
    step(&|| drop(r.git(&["pack-refs", "--all"])), false);
    step(&|| drop(r.git(&["switch", "-q", "--detach"])), false);
    step(&|| drop(r.git(&["commit", "-q", "--allow-empty", "-m", "detached"])), true);
    r.git(&["symbolic-ref", "HEAD", "refs/heads/unborn"]);
    assert_eq!(git_state(&common, &wts, &digests).tips[&root], None, "an unborn branch");
}

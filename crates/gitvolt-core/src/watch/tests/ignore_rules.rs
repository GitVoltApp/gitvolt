use super::*;

// --- the ignore rules no worktree holds: `info/exclude`, and the global excludes file ---

/// `basic`, with an untracked `x/` in both of its worktrees.
fn with_untracked() -> (TestRepo, String, String) {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let hotfix = r.root().join("wt-hotfix");
    r.write("x/one.js", "1\n");
    std::fs::create_dir_all(hotfix.join("x")).unwrap();
    std::fs::write(hotfix.join("x/one.js"), "1\n").unwrap();
    let (main, linked) = (canonical(r.path()), canonical(&hotfix));
    (r, main, linked)
}

/// Waits for changes to be reported until each worktree's unstaged list is as wanted.
async fn until_listed(api: &Api, id: u32, rx: &mut broadcast::Receiver<AppEvent>, want: &[(&str, &[&str])]) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let mut lists = Vec::new();
        for (wt, _) in want {
            lists.push(paths(&file_list(api, id, wt, false).await));
        }
        if lists.iter().zip(want).all(|(l, (_, w))| l == w) {
            return;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(next_change(rx, left).await.is_some(), "never reported: {lists:?}, wanted {want:?}");
    }
}

/// A rule added to `info/exclude`, then removed: no file changed, yet every worktree's files
/// come and go. Written again as it was, it runs no git.
#[tokio::test(flavor = "multi_thread")]
async fn an_exclude_rule_added_or_removed_rereads_every_worktree() {
    let (r, main, hotfix) = with_untracked();
    let exclude = r.path().join(".git/info/exclude");
    let (api, id, mut rx) = watched(&r).await;
    let shown: [(&str, &[&str]); 2] = [(&main, &["file_1.txt", "x/one.js"]), (&hotfix, &["file_0.txt", "x/one.js"])];
    until_listed(&api, id, &mut rx, &shown).await;
    std::fs::write(&exclude, "/x/\n").unwrap();
    until_listed(&api, id, &mut rx, &[(&main, &["file_1.txt"]), (&hotfix, &["file_0.txt"])]).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let m = mark(&api);
    std::fs::write(&exclude, "/x/\n").unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(ran_after(&api, m), Vec::<String>::new(), "the same rules");
    std::fs::write(&exclude, "").unwrap();
    until_listed(&api, id, &mut rx, &shown).await;
}

/// A file just read about is written again together with the rule that ignores it: by the new
/// rules its write can't matter, but the list still shows it.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_to_a_file_the_new_rule_ignores_hides_no_change() {
    let (r, main, _) = with_untracked();
    let (api, id, mut rx) = watched(&r).await;
    r.write("x/two.js", "1\n");
    until_listed(&api, id, &mut rx, &[(&main, &["file_1.txt", "x/one.js", "x/two.js"])]).await;
    r.write("x/two.js", "2\n");
    std::fs::write(r.path().join(".git/info/exclude"), "/x/\n").unwrap();
    until_listed(&api, id, &mut rx, &[(&main, &["file_1.txt"])]).await;
}

/// A repository made without git's templates has no `.git/info`: made later, it's watched.
#[tokio::test(flavor = "multi_thread")]
async fn an_info_folder_made_later_is_watched() {
    let (r, main, _) = with_untracked();
    let info = r.path().join(".git/info");
    std::fs::remove_dir_all(&info).unwrap();
    let (api, id, mut rx) = watched(&r).await;
    std::fs::create_dir(&info).unwrap();
    std::fs::write(info.join("exclude"), "/x/\n").unwrap();
    until_listed(&api, id, &mut rx, &[(&main, &["file_1.txt"])]).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    std::fs::write(info.join("exclude"), "").unwrap();
    until_listed(&api, id, &mut rx, &[(&main, &["file_1.txt", "x/one.js"])]).await;
}

/// The global excludes file is watched by nobody: the focus check finds it changed, and runs no
/// git while it isn't.
#[tokio::test(flavor = "multi_thread")]
async fn an_edited_excludes_file_is_found_by_the_focus_check() {
    let (r, main, hotfix) = with_untracked();
    let global = r.root().join("global-ignore");
    std::fs::write(&global, "*.log\n").unwrap();
    r.git(&["config", "core.excludesFile", global.to_str().unwrap()]);
    let (api, id, mut rx) = watched(&r).await;
    let recheck = async || call(&api, serde_json::json!({"method": "recheckRepo", "params": {"repo": id}})).await;
    tokio::time::sleep(Duration::from_millis(600)).await; // the first pass's echoes
    let m = mark(&api);
    recheck().await;
    assert_eq!(ran_after(&api, m), Vec::<String>::new());
    std::fs::write(&global, "*.log\n/x/\n").unwrap();
    recheck().await;
    until_listed(&api, id, &mut rx, &[(&main, &["file_1.txt"]), (&hotfix, &["file_0.txt"])]).await;
    let m = mark(&api);
    recheck().await;
    assert_eq!(ran_after(&api, m), Vec::<String>::new(), "found once");
}

/// `git config core.excludesFile`: the rules change with the file it names.
#[tokio::test(flavor = "multi_thread")]
async fn naming_another_excludes_file_rereads_every_worktree() {
    let (r, main, hotfix) = with_untracked();
    let global = r.root().join("global-ignore");
    std::fs::write(&global, "/x/\n").unwrap();
    let (api, id, mut rx) = watched(&r).await;
    r.git(&["config", "core.excludesFile", global.to_str().unwrap()]);
    until_listed(&api, id, &mut rx, &[(&main, &["file_1.txt"]), (&hotfix, &["file_0.txt"])]).await;
}

/// A rule added while a write runs, after the write's own status read: the write's snapshot,
/// taken last, doesn't pass it off as seen.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_added_during_a_write_is_still_reported() {
    let (r, main, hotfix) = with_untracked();
    let (api, id, mut rx) = watched(&r).await;
    let h = api.handle(id).unwrap();
    let hold = with_watcher(&api, id, |w| w.hold());
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    let write = api.repo_writes(&h).acquire().await;
    let (_, read) = keep_lists_after_write(&h.repo, &api.cli, &h.wip, &root, &write).await.unwrap();
    hold.absorb(root, read);
    std::fs::write(r.path().join(".git/info/exclude"), "/x/\n").unwrap();
    hold.absorb_git();
    drop(write);
    drop(hold);
    until_listed(&api, id, &mut rx, &[(&main, &["file_1.txt"]), (&hotfix, &["file_0.txt"])]).await;
}

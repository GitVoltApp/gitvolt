//! Another program changes something between a stash's read of the repository and git's stash: nothing is lost.

use super::*;

/// `change` runs once in `r`'s repository, `when` its stash gets there.
fn then(r: &TestRepo, when: When, change: impl FnOnce() + Send + 'static) {
    MEANWHILE.lock().unwrap().push((std::path::PathBuf::from(wt(r)), when, Box::new(change)));
}

/// `git <args>` in `dir`, by another program.
fn git_in(dir: std::path::PathBuf, args: &'static [&'static str]) -> impl FnOnce() + Send {
    move || {
        let git = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .envs(crate::testing::isolated_git_env())
            .status();
        assert!(git.unwrap().success(), "{args:?}");
    }
}

/// Something staged meanwhile: a Staged part is refused, the index and the files as the other program left them.
#[tokio::test(flavor = "multi_thread")]
async fn a_staged_stash_refuses_what_was_staged_meanwhile() {
    let env = WriteEnv::new();
    for (change, what) in [
        (&["add", "m.txt"][..], "The staged files changed during the stash; nothing was stashed"),
        (&["commit", "-q", "-m", "theirs"], "HEAD moved during the stash; nothing was stashed"),
    ] {
        let r = mixed();
        let id = open(&env.api, &r).await;
        let files = RepoState::capture(&r).files;
        then(&r, When::Stash, git_in(r.path().to_path_buf(), change));
        let e = stash_part(&env.api, id, &r, &["m.txt"], "staged").await.unwrap_err();
        assert_eq!((e.kind, e.message.as_str()), (GbErrorKind::Stale, what));
        let after = RepoState::capture(&r);
        assert_eq!((after.files, after.stashes.as_str()), (files, ""), "{change:?}");
        assert!(r.git(&["show", "HEAD:m.txt", ":m.txt"]).contains("one"), "{change:?}: their change stays");
    }
}

/// HEAD moved right after the status was read, to a commit with another version of the file: the file isn't merged
/// towards the version it no longer has there.
#[tokio::test(flavor = "multi_thread")]
async fn a_staged_stash_refuses_another_head_than_it_read() {
    let env = WriteEnv::new();
    let r = mixed();
    r.git(&["reset", "-q", "--hard"]);
    r.write("m.txt", &TEN.replacen("10\n", "ten\n", 1));
    r.git(&["commit", "-q", "-am", "two"]);
    r.write("m.txt", &TEN.replacen("1\n", "one\n", 1));
    r.git(&["add", "m.txt"]);
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    then(&r, When::Read, git_in(r.path().to_path_buf(), &["reset", "-q", "--soft", "HEAD~1"]));
    let e = stash_part(&env.api, id, &r, &["m.txt"], "staged").await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::Stale, "The staged files changed during the stash; nothing was stashed")
    );
    let after = RepoState::capture(&r);
    assert_eq!((after.files, after.index, after.stashes), (before.files, before.index, String::new()));
}

/// A file edited meanwhile isn't written over by a Staged part's move: nothing is stashed, the edit stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_staged_stash_never_writes_over_an_edit_made_meanwhile() {
    let env = WriteEnv::new();
    let r = mixed();
    let id = open(&env.api, &r).await;
    let index = RepoState::capture(&r).index;
    let file = r.path().join("m.txt");
    let edited = std::fs::read_to_string(&file).unwrap() + "typed meanwhile\n";
    let (at, typed) = (file.clone(), edited.clone());
    then(&r, When::Stash, move || std::fs::write(at, typed).unwrap());
    let e = stash_part(&env.api, id, &r, &["m.txt"], "staged").await.unwrap_err();
    assert!(e.message.ends_with("nothing was stashed"), "{}", e.message);
    let after = RepoState::capture(&r);
    assert_eq!((std::fs::read_to_string(&file).unwrap(), after.index, after.stashes), (edited, index, String::new()));
}

/// Another file staged, or a file of the stash edited and staged again, before git's push of some files: all of it is
/// in the stash or still where it was, and Undo puts it back.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_keeps_what_was_staged_or_edited_meanwhile() {
    let env = WriteEnv::new();
    for part in ["", "unstaged"] {
        for (path, stage) in [("u.txt", true), ("m.txt", true), ("m.txt", false)] {
            let r = mixed();
            let id = open(&env.api, &r).await;
            let file = r.path().join(path);
            let edited = std::fs::read_to_string(&file).unwrap() + "typed meanwhile\n";
            let (at, typed, dir) = (file.clone(), edited.clone(), r.path().to_path_buf());
            then(&r, When::Stash, move || {
                std::fs::write(at, typed).unwrap();
                if stage {
                    git_in(dir, if path == "u.txt" { &["add", "u.txt"] } else { &["add", "m.txt"] })();
                }
            });
            let params = json!({"repo": id, "worktree": wt(&r), "message": "", "paths": ["m.txt", "n.txt"], "part": Some(part).filter(|p| !p.is_empty())});
            send(&env.api, json!({"method": "stashPush", "params": params})).await.unwrap();
            let what = format!("{part:?} {path} staged {stage}");
            let staged = r.git(&["diff", "--cached", "--name-only"]);
            if path == "u.txt" {
                assert_eq!(std::fs::read_to_string(&file).unwrap(), edited, "{what}: not asked for");
                assert!(staged.contains("u.txt"), "{what}: still staged: {staged}");
            } else {
                assert_eq!(r.git(&["show", "stash@{0}:m.txt"]) + "\n", edited, "{what}: in the stash");
            }
            let s = journal(&env.api, id, &r).await;
            let undo = json!({"repo": id, "worktree": wt(&r), "entry": s["undo"]["entry"]});
            send(&env.api, json!({"method": "undo", "params": undo})).await.unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), edited, "{what}: undone");
            assert_eq!(std::fs::read_to_string(r.path().join("n.txt")).unwrap(), "n\n", "{what}");
            assert_eq!(r.git(&["stash", "list"]), "", "{what}");
        }
    }
}

/// Another program stashes between a narrowed stash's store and the drop of git's own: the list shifted, so nothing is
/// dropped, and every stash stays where it is.
#[tokio::test(flavor = "multi_thread")]
async fn a_stash_pushed_meanwhile_is_never_dropped() {
    let env = WriteEnv::new();
    let r = mixed();
    let id = open(&env.api, &r).await;
    then(&r, When::Drop, git_in(r.path().to_path_buf(), &["stash", "push", "-q", "-m", "theirs", "--", "o.txt"]));
    let params = json!({"repo": id, "worktree": wt(&r), "message": "ours", "paths": ["u.txt"]});
    let out = send(&env.api, json!({"method": "stashPush", "params": params})).await.unwrap();
    let listed = r.git(&["stash", "list", "--format=%gs"]);
    assert_eq!(listed, "On main: theirs\nOn main: ours\nOn main: ours", "git's own stays, the oldest");
    assert_eq!(out["outcome"]["oid"].as_str(), Some(r.git(&["rev-parse", "stash@{1}"]).as_str()));
    assert_eq!(r.git(&["diff", "--name-only", "stash@{1}^1", "stash@{1}"]), "u.txt");
}

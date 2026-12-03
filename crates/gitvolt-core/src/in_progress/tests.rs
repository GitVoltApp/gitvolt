use super::*;
use crate::testing::TestRepo;

fn two_sides(r: &TestRepo) {
    r.write("c.txt", "base\n");
    r.git(&["add", "c.txt"]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.switch_new("feature");
    r.write("c.txt", "feature\n");
    r.git(&["commit", "-q", "-am", "Fix x"]);
    r.switch("main");
    r.write("c.txt", "main\n");
    r.git(&["commit", "-q", "-am", "main"]);
}

#[test]
fn nothing_in_progress() {
    let r = TestRepo::new();
    r.commit("c");
    assert_eq!(read(r.path()).unwrap(), None);
}

#[test]
fn a_conflicted_merge() {
    let r = TestRepo::new();
    two_sides(&r);
    assert!(r.try_git(&["merge", "--no-edit", "feature"]).is_err());
    match read(r.path()).unwrap() {
        Some(InProgress::Merge { merge_head, message, conflicted }) => {
            assert_eq!(merge_head, r.git(&["rev-parse", "feature"]));
            assert!(message.starts_with("Merge branch 'feature'"), "{message}");
            assert_eq!(conflicted, 1);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_stopped_rebase() {
    let r = TestRepo::new();
    two_sides(&r);
    r.switch("feature");
    assert!(r.try_git(&["rebase", "main"]).is_err());
    match read(r.path()).unwrap() {
        Some(InProgress::Rebase {
            onto,
            head_name,
            step,
            total,
            stopped_at,
            edit_stop,
            edit_base,
            edit_added,
            edit_changed,
            edit_conflict,
            message_failed,
            gitvolt,
            conflicted,
            message,
        }) => {
            assert_eq!((edit_base, edit_added.len(), edit_changed), (None, 0, false), "not an Edit stop");
            assert!(!gitvolt, "started in a terminal");
            assert!(!edit_conflict && message_failed.is_none(), "a pick's conflict, no note");
            assert!(message.starts_with("Fix x\n"), "{message}");
            assert_eq!(edit_stop, None, "a conflict, not an edit stop");
            assert_eq!(onto, r.git(&["rev-parse", "main"]));
            assert_eq!(head_name, "refs/heads/feature");
            assert_eq!((step, total, conflicted), (1, 1, 1));
            assert!(stopped_at.is_some());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_sequencer_alone_is_no_operation() {
    let r = TestRepo::new();
    r.commit("c");
    let seq = r.path().join(".git").join("sequencer");
    std::fs::create_dir(&seq).unwrap();
    std::fs::write(seq.join("todo"), "pick 0000000 x\n").unwrap();
    assert!(!mid_operation(r.path()), "nothing could act on it: no WIP row kept for it");
    assert_eq!(read(r.path()).unwrap(), None);
}

/// An `edit` stop shows HEAD's message: the one Continue keeps.
#[test]
fn an_edit_stop_shows_heads_message() {
    let r = TestRepo::new();
    r.commit("base");
    r.commit("second");
    r.git(&["-c", "sequence.editor=sed -i.orig 1s/^pick/edit/", "rebase", "-q", "-i", "HEAD~1"]);
    let made = r.git(&["rev-parse", "HEAD"]);
    r.git(&["commit", "-q", "--amend", "-m", "reworded at the stop"]);
    match read(r.path()).unwrap() {
        Some(InProgress::Rebase { message, edit_stop, gitvolt, .. }) => {
            assert!(!gitvolt, "a terminal's rebase isn't GitVolt's");
            assert_eq!(message.trim_end(), "reworded at the stop");
            assert_eq!(edit_stop.as_deref(), Some(made.as_str()), "the commit git made at the stop");
        }
        other => panic!("{other:?}"),
    }
}

/// GitVolt's Edit stop moves HEAD off git's commit (the note
/// first, then `reset --soft`) while the watcher may be reading the stop. A read that saw
/// HEAD on git's commit, then took the message from HEAD again after the reset, showed the
/// parent's message, and the box kept it for the whole stop. HEAD is read once.
#[test]
fn an_edit_stop_being_staged_never_shows_the_parents_message() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let r = TestRepo::new();
    r.commit("base");
    r.commit("first");
    r.commit("second");
    r.git(&["-c", "sequence.editor=sed -i.orig 1s/^pick/edit/", "rebase", "-q", "-i", "HEAD~1"]);
    let made = r.git(&["rev-parse", "HEAD"]);
    let base = r.git(&["rev-parse", "HEAD~1"]);
    let git_dir = r.path().join(".git");
    std::fs::write(git_dir.join(GITVOLT_MARKER), "x\n").unwrap();
    let at = last_done(&git_dir).unwrap();
    write_edit_staged(
        &git_dir,
        &EditStaged { at, amend: made.clone(), base: base.clone(), added: Vec::new(), message: "second\n".into() },
    )
    .unwrap();
    // HEAD flips between git's commit and its parent (atomically, as git's lock-and-rename
    // does), as the stop's reset moves it, while the stop is read.
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let flipper = {
        let (stop, git_dir) = (stop.clone(), git_dir.clone());
        std::thread::spawn(move || {
            let tmp = git_dir.join("HEAD.flip");
            for i in 0usize.. {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                std::fs::write(&tmp, format!("{}\n", if i % 2 == 0 { &base } else { &made })).unwrap();
                std::fs::rename(&tmp, git_dir.join("HEAD")).unwrap();
            }
        })
    };
    let started = std::time::Instant::now();
    let mut reads = 0;
    let mut seen = Ok(());
    while reads < 3000 && started.elapsed() < std::time::Duration::from_secs(3) {
        match read(r.path()) {
            Ok(Some(InProgress::Rebase { message, .. })) if message.trim_end() == "second" => {}
            other => {
                seen = Err(format!("read {reads}: {other:?}"));
                break;
            }
        }
        reads += 1;
    }
    stop.store(true, Ordering::Relaxed);
    flipper.join().unwrap();
    seen.unwrap();
}

#[test]
fn a_stopped_cherry_pick_and_revert() {
    let r = TestRepo::new();
    two_sides(&r);
    assert!(!mid_operation(r.path()));
    let feature = r.git(&["rev-parse", "feature"]);
    assert!(r.try_git(&["cherry-pick", "feature"]).is_err());
    assert!(mid_operation(r.path()));
    match read(r.path()).unwrap() {
        Some(InProgress::CherryPick { head, message, conflicted }) => {
            assert_eq!(head.as_deref(), Some(feature.as_str()));
            assert!(message.starts_with("Fix x"), "{message}");
            assert_eq!(conflicted, 1);
        }
        other => panic!("{other:?}"),
    }
    r.git(&["cherry-pick", "--abort"]);
    r.write("c.txt", "edited again\n");
    r.git(&["commit", "-q", "-am", "again"]);
    let reverted = r.git(&["rev-parse", "HEAD~1"]);
    assert!(r.try_git(&["revert", "--no-edit", "HEAD~1"]).is_err());
    match read(r.path()).unwrap() {
        Some(InProgress::Revert { head, message, conflicted }) => {
            assert_eq!(head.as_deref(), Some(reverted.as_str()));
            assert!(message.starts_with("Revert \"main\""), "{message}");
            assert_eq!(conflicted, 1);
        }
        other => panic!("{other:?}"),
    }
}

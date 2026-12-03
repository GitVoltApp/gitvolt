use super::*;
use crate::journal::{ConfigChange, HeadState, NewEntry, RefMove, Snapshot};

fn head(oid: &str) -> HeadState {
    HeadState { branch: Some("main".into()), oid: Some(oid.into()) }
}

fn snap(paths: &[&str]) -> Snapshot {
    Snapshot { commit: "c".into(), paths: paths.iter().map(|p| p.to_string()).collect(), ..Default::default() }
}

fn add(j: &mut Journal, label: &str, undo: UndoKind, f: impl FnOnce(&mut JournalEntry)) -> u64 {
    let id = j.begin(NewEntry { label: label.into(), kind: OpKind::Discard, head_before: head("a"), undo }, 0);
    let e = j.entry_mut(id).unwrap();
    f(e);
    e.state = EntryState::Done;
    id
}

fn discard(j: &mut Journal, paths: &[&str]) -> u64 {
    add(j, &format!("discard {}", paths.join(", ")), UndoKind::Restore, |e| {
        e.before = Some(snap(paths));
        e.after = Some(snap(paths));
    })
}

#[test]
fn a_discard_is_independent_of_a_later_change_to_another_file() {
    let mut j = Journal::empty("/w");
    let a = discard(&mut j, &["a.txt"]);
    discard(&mut j, &["b.txt"]);
    assert!(j.out_of_order(a, None).is_ok());
    let rows = j.history(None, &None);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].label, "discard b.txt");
    assert_eq!(rows[1].blocked, None);
    assert_eq!(rows[1].touched, vec!["a.txt".to_string()]);
}

#[test]
fn a_later_change_to_the_same_path_or_folder_makes_it_dependent() {
    let mut j = Journal::empty("/w");
    let a = discard(&mut j, &["src/app.ts"]);
    discard(&mut j, &["src/app.ts"]);
    assert_eq!(j.out_of_order(a, None).unwrap_err(), "A later action changed src/app.ts");
    let mut j = Journal::empty("/w");
    let a = discard(&mut j, &["src/app.ts"]);
    discard(&mut j, &["src"]);
    assert_eq!(j.out_of_order(a, None).unwrap_err(), "A later action changed src/app.ts");
    assert_eq!(j.history(None, &None)[1].blocked.as_deref(), Some("A later action changed src/app.ts"));
    // `srcx` isn't under `src`.
    let mut j = Journal::empty("/w");
    let a = discard(&mut j, &["src/app.ts"]);
    discard(&mut j, &["srcx"]);
    assert!(j.out_of_order(a, None).is_ok());
}

#[test]
fn a_later_commit_moves_head_under_a_snapshot() {
    let mut j = Journal::empty("/w");
    let a = discard(&mut j, &["a.txt"]);
    add(&mut j, "commit \"x\"", UndoKind::MoveRefs, |e| {
        e.refs = vec![RefMove { name: "refs/heads/main".into(), old: Some("a".into()), new: Some("b".into()) }];
        e.head_after = head("b");
    });
    assert!(j.out_of_order(a, None).is_err());
}

/// Follow-up 1: a commit, a checkout or a stash touches the paths it changed (`tree_paths`);
/// resets stay strict, and an unrecorded HEAD move touches every path.
#[test]
fn recorded_tree_paths_make_commits_checkouts_and_stashes_path_based() {
    fn commit(paths: Option<&'static [&'static str]>) -> impl FnOnce(&mut JournalEntry) {
        move |e: &mut JournalEntry| {
            e.refs = vec![RefMove { name: "refs/heads/main".into(), old: Some("a".into()), new: Some("b".into()) }];
            e.head_after = head("b");
            e.tree_paths = paths.map(|p| p.iter().map(|s| s.to_string()).collect());
        }
    }
    let mut j = Journal::empty("/w");
    let a = discard(&mut j, &["a.txt"]);
    add(&mut j, "commit B", UndoKind::MoveRefs, commit(Some(&["b.txt"])));
    assert!(j.out_of_order(a, None).is_ok(), "the commit didn't touch a.txt");
    let mut j = Journal::empty("/w");
    let a = discard(&mut j, &["a.txt"]);
    add(&mut j, "commit A", UndoKind::MoveRefs, commit(Some(&["a.txt"])));
    assert_eq!(j.out_of_order(a, None).unwrap_err(), "A later action changed a.txt");
    // An earlier commit, a later one on the same branch: the ref blocks it.
    let mut j = Journal::empty("/w");
    let first = add(&mut j, "commit B", UndoKind::MoveRefs, commit(Some(&["b.txt"])));
    add(&mut j, "commit C", UndoKind::MoveRefs, commit(Some(&["c.txt"])));
    assert_eq!(j.out_of_order(first, None).unwrap_err(), "A later action moved main");
    // A checkout and a stash by their paths; a reset strict whatever it recorded.
    for (undo, ok) in [(UndoKind::Switch, true), (UndoKind::Stash, true), (UndoKind::ResetSoft, false)] {
        let mut j = Journal::empty("/w");
        let a = discard(&mut j, &["a.txt"]);
        add(&mut j, "later", undo, |e| {
            e.head_after = HeadState { branch: Some("y".into()), oid: Some("b".into()) };
            e.tree_paths = Some(vec!["c.txt".into()]);
        });
        assert_eq!(j.out_of_order(a, None).is_ok(), ok, "{undo:?}");
    }
    // Not recorded (an older journal): every path.
    let mut j = Journal::empty("/w");
    let a = discard(&mut j, &["a.txt"]);
    add(&mut j, "commit ?", UndoKind::MoveRefs, commit(None));
    assert_eq!(j.out_of_order(a, None).unwrap_err(), "A later action changed the working tree (commit ?)");
}

/// Two 2000-path entries are checked by lookups, not pair by pair: fast.
#[test]
fn two_2000_path_entries_check_fast() {
    let paths = |dir: &str| (0..2000).map(|i| format!("src/{dir}/{i:04}.rs")).collect::<Vec<_>>();
    let (a, b) = (paths("a"), paths("b"));
    let mut j = Journal::empty("/w");
    let target = add(&mut j, "discard a", UndoKind::Restore, |e| {
        let s = Snapshot { commit: "c".into(), paths: a.clone(), ..Default::default() };
        e.before = Some(s.clone());
        e.after = Some(s);
    });
    add(&mut j, "commit b", UndoKind::MoveRefs, |e| {
        e.refs = vec![RefMove { name: "refs/heads/main".into(), old: Some("a".into()), new: Some("b".into()) }];
        e.head_after = head("b");
        e.tree_paths = Some(b.clone());
    });
    assert!(j.history(None, &None)[1].blocked.is_none());
    // This thread's own CPU time (`/proc/thread-self/schedstat`, ns), not the wall clock: every
    // test runs in parallel, and a loaded machine leaves a thread waiting. Best of 3.
    let cpu = || {
        std::fs::read_to_string("/proc/thread-self/schedstat")
            .ok()
            .and_then(|s| s.split_whitespace().next()?.parse::<u64>().ok())
    };
    let took = (0..3)
        .map(|_| {
            let (wall, ns) = (std::time::Instant::now(), cpu());
            assert!(j.out_of_order(target, None).is_ok());
            match (ns, cpu()) {
                (Some(a), Some(b)) => std::time::Duration::from_nanos(b - a),
                _ => wall.elapsed(),
            }
        })
        .min()
        .unwrap();
    assert!(took < std::time::Duration::from_millis(50), "{took:?}");
}

#[test]
fn ref_overlap_and_upstream_config_are_dependent_and_unrelated_refs_are_not() {
    let mut j = Journal::empty("/w");
    let x = add(&mut j, "create branch x", UndoKind::MoveRefs, |e| {
        e.refs = vec![RefMove { name: "refs/heads/x".into(), old: None, new: Some("a".into()) }]
    });
    add(&mut j, "create branch y", UndoKind::MoveRefs, |e| {
        e.refs = vec![RefMove { name: "refs/heads/y".into(), old: None, new: Some("a".into()) }]
    });
    discard(&mut j, &["a.txt"]);
    assert!(j.out_of_order(x, None).is_ok(), "nothing later touched x");
    add(&mut j, "set upstream of x", UndoKind::MoveRefs, |e| {
        e.config = vec![ConfigChange { key: "branch.x.merge".into(), old: vec![], new: vec!["refs/heads/x".into()] }]
    });
    let up = j.undo.last().unwrap().id;
    add(&mut j, "move x", UndoKind::MoveRefs, |e| {
        e.refs = vec![RefMove { name: "refs/heads/x".into(), old: Some("a".into()), new: Some("b".into()) }]
    });
    assert_eq!(j.out_of_order(x, None).unwrap_err(), "A later action moved x");
    add(&mut j, "set upstream again", UndoKind::MoveRefs, |e| {
        e.config = vec![ConfigChange { key: "branch.x.merge".into(), old: vec!["refs/heads/x".into()], new: vec![] }]
    });
    assert_eq!(j.out_of_order(up, None).unwrap_err(), "A later action changed branch.x.merge");
}

#[test]
fn a_checkout_onto_a_created_branch_depends_on_it() {
    let mut j = Journal::empty("/w");
    let x = add(&mut j, "create branch x", UndoKind::MoveRefs, |e| {
        e.refs = vec![RefMove { name: "refs/heads/x".into(), old: None, new: Some("a".into()) }]
    });
    add(&mut j, "checkout x", UndoKind::Switch, |e| {
        e.head_after = HeadState { branch: Some("x".into()), oid: Some("a".into()) }
    });
    assert_eq!(j.out_of_order(x, None).unwrap_err(), "A later action moved x");
}

#[test]
fn undeterminable_entries_refuse() {
    // A later push, a running op, an unverified write: dependent.
    for f in [
        (|e: &mut JournalEntry| e.undo = UndoKind::Barrier) as fn(&mut JournalEntry),
        |e| e.blocked = Some(crate::journal::UNVERIFIED.into()),
        |e| e.stopped_pick = Some(Default::default()),
    ] {
        let mut j = Journal::empty("/w");
        let a = discard(&mut j, &["a.txt"]);
        add(&mut j, "later", UndoKind::MoveRefs, f);
        assert!(j.out_of_order(a, None).is_err());
    }
    let mut j = Journal::empty("/w");
    let a = discard(&mut j, &["a.txt"]);
    j.begin(
        NewEntry { label: "running".into(), kind: OpKind::Commit, head_before: head("a"), undo: UndoKind::MoveRefs },
        0,
    );
    assert_eq!(j.out_of_order(a, None).unwrap_err(), "Another action is still running");
    let running = j.undo.last().unwrap().id;
    assert!(j.out_of_order(a, Some(running)).is_ok(), "its own entry is left out");
    // A checkout rewrote files it didn't list: any snapshot under it is dependent.
    let mut j = Journal::empty("/w");
    let a = discard(&mut j, &["a.txt"]);
    add(&mut j, "checkout y", UndoKind::Switch, |e| {
        e.head_after = HeadState { branch: Some("y".into()), oid: Some("b".into()) }
    });
    assert!(j.out_of_order(a, None).is_err());
}

#[test]
fn only_restores_and_ref_moves_undo_out_of_order() {
    let mut j = Journal::empty("/w");
    let sw = add(&mut j, "checkout y", UndoKind::Switch, |e| {
        e.head_after = HeadState { branch: Some("y".into()), oid: Some("b".into()) }
    });
    let no_after = add(&mut j, "discard q", UndoKind::Restore, |e| e.before = Some(snap(&["q"])));
    add(&mut j, "create branch z", UndoKind::MoveRefs, |e| {
        e.refs = vec![RefMove { name: "refs/heads/z".into(), old: None, new: Some("a".into()) }]
    });
    assert!(j.out_of_order(sw, None).is_err());
    assert!(j.out_of_order(no_after, None).is_err());
    assert_eq!(j.out_of_order(999, None).unwrap_err(), "The undo history changed; refreshed");
}

#[test]
fn the_list_is_the_newest_ten_and_busy_blocks_the_older_ones() {
    let mut j = Journal::empty("/w");
    for i in 0..12 {
        discard(&mut j, &[&format!("f{i}")]);
    }
    let rows = j.history(None, &None);
    assert_eq!(rows.len(), HISTORY_ROWS);
    assert_eq!(rows[0].label, "discard f11");
    let rows = j.history(Some("rebase"), &Some("Finish or abort the rebase first".into()));
    assert!(rows.iter().all(|r| r.blocked.as_deref() == Some("Finish or abort the rebase first")));
}

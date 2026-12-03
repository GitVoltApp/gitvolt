use super::*;
use crate::error::GbErrorKind;
use crate::write::irebase::types::{ChipAt, ChipPlan, RebaseRowAction as A};

fn oid(c: char) -> String {
    c.to_string().repeat(40)
}

/// Row `c` ("C" for 'c'), its message "C\n", authored at a distinct time.
fn row(c: char, action: A) -> PlannedRow {
    let s = c.to_ascii_uppercase();
    PlannedRow {
        oid: oid(c),
        action,
        message: None,
        original: format!("{s}\n"),
        guard: format!("ada@example.com {} {s}", c as u32),
    }
}

fn chip(branch: &str, at: ChipAt) -> ChipPlan {
    ChipPlan { branch: branch.into(), at }
}

/// Rows newest first; branches `a`, `b`, `c` (the rebased one) at rows 'a', 'b', 'c'.
fn plan(rows: Vec<PlannedRow>, chips: Vec<ChipPlan>) -> TodoPlan {
    let tips = [("a", 'a'), ("b", 'b'), ("c", 'c')].iter().map(|(b, c)| (b.to_string(), oid(*c))).collect();
    TodoPlan {
        branch: "c".into(),
        base: oid('0'),
        rows,
        chips,
        tips,
        locked: Default::default(),
        dir: "/data dir/s1".into(),
    }
}

/// The todo's lines after its header comment.
fn body(t: &Todo) -> Vec<String> {
    t.text.lines().skip(1).map(str::to_string).collect()
}

fn pick(c: char) -> String {
    format!("pick {} {}", oid(c), c.to_ascii_uppercase())
}

const EXEC_1: &str = "exec sh '/data dir/s1/1.sh'";

#[test]
fn picks_replay_oldest_first() {
    let t = build(&plan(vec![row('c', A::Pick), row('b', A::Pick), row('a', A::Pick)], vec![])).unwrap();
    assert_eq!(body(&t), [pick('a'), pick('b'), pick('c')]);
    assert!(t.files.is_empty() && t.update_refs.is_empty() && t.deletes.is_empty());
}

#[test]
fn a_reword_amends_through_its_guarded_script() {
    let mut b = row('b', A::Reword);
    b.message = Some("B, reworded\n\nBody".into());
    let t = build(&plan(vec![row('c', A::Pick), b, row('a', A::Pick)], vec![])).unwrap();
    assert_eq!(body(&t), [pick('a'), pick('b'), EXEC_1.to_string(), pick('c')]);
    let file =
        |name: &str| t.files.iter().find(|(p, _)| p.ends_with(name)).unwrap_or_else(|| panic!("{name}")).1.clone();
    assert_eq!(file("1.msg"), "B, reworded\n\nBody\n");
    let script = file("1.sh");
    assert!(
        script.contains(
            "[ \"$(git log -1 --no-show-signature --format='%ae %at %s')\" = 'ada@example.com 98 B' ] || exit 0"
        ),
        "{script}"
    );
    assert!(script.contains("exec git commit -q --amend --only --allow-empty -F '/data dir/s1/1.msg'"), "{script}");
}

#[test]
fn an_unchanged_message_adds_no_exec() {
    let mut b = row('b', A::Reword);
    b.message = Some("B\r\n\n".into());
    let t = build(&plan(vec![b, row('a', A::Pick)], vec![])).unwrap();
    assert_eq!(body(&t), [pick('a'), pick('b')]);
}

/// Squash and Fixup fold down into the nearest row below that isn't dropped; the merged
/// default is the target's message, then each Squash row's (never a Fixup's), oldest first.
#[test]
fn a_squash_group_merges_its_messages_and_skips_fixups_and_drops() {
    let rows = vec![row('e', A::Squash), row('d', A::Fixup), row('c', A::Drop), row('b', A::Squash), row('a', A::Pick)];
    let t = build(&plan(rows, vec![])).unwrap();
    assert_eq!(
        body(&t),
        [
            pick('a'),
            format!("fixup {} B", oid('b')),
            format!("# dropped {} C", oid('c')),
            format!("fixup {} D", oid('d')),
            format!("fixup {} E", oid('e')),
            EXEC_1.to_string()
        ]
    );
    assert_eq!(t.files.iter().find(|(p, _)| p.ends_with("1.msg")).unwrap().1, "A\n\nB\n\nE\n");
    // The script guards on the target's author and subject: after the fixups HEAD keeps A's.
    assert!(t.files.iter().any(|(p, s)| p.ends_with("1.sh") && s.contains("'ada@example.com 97 A'")));
}

#[test]
fn a_fixup_only_group_keeps_the_targets_message() {
    let t = build(&plan(vec![row('b', A::Fixup), row('a', A::Pick)], vec![])).unwrap();
    assert_eq!(body(&t), [pick('a'), format!("fixup {} B", oid('b'))]);
    assert!(t.files.is_empty());
}

#[test]
fn a_reword_target_uses_its_own_edited_message() {
    let mut a = row('a', A::Reword);
    a.message = Some("A and B together".into());
    let t = build(&plan(vec![row('b', A::Squash), a], vec![])).unwrap();
    assert_eq!(body(&t), [pick('a'), format!("fixup {} B", oid('b')), EXEC_1.to_string()]);
    assert_eq!(t.files.iter().find(|(p, _)| p.ends_with("1.msg")).unwrap().1, "A and B together\n");
}

#[test]
fn an_edit_row_stops_and_keeps_its_new_message_for_the_stop() {
    let mut b = row('b', A::Edit);
    b.message = Some("B at the stop".into());
    let t = build(&plan(vec![b, row('a', A::Pick)], vec![])).unwrap();
    assert_eq!(body(&t), [pick('a'), format!("edit {} B", oid('b'))]);
    assert_eq!(t.edit_messages.get(&oid('b')).unwrap(), std::path::Path::new("/data dir/s1/1.msg"));
}

#[test]
fn every_row_dropped_ends_the_branch_at_the_base() {
    // The rebased branch's chip and a chip on a dropped row land on the base.
    let chips = vec![chip("c", ChipAt::Row(oid('0'))), chip("b", ChipAt::Row(oid('0'))), chip("a", ChipAt::Delete)];
    let t = build(&plan(vec![row('c', A::Drop), row('b', A::Drop), row('a', A::Drop)], chips)).unwrap();
    assert_eq!(
        body(&t),
        [
            format!("# dropped {} A", oid('a')),
            format!("# dropped {} B", oid('b')),
            format!("# dropped {} C", oid('c')),
            "update-ref refs/heads/b".into(),
            "noop".into(),
        ]
    );
    assert_eq!((t.update_refs, t.deletes), (vec!["b".to_string()], vec!["a".to_string()]));
}

#[test]
fn refusals() {
    let msg = |rows: Vec<PlannedRow>| {
        let e = build(&plan(rows, vec![])).unwrap_err();
        assert_eq!(e.kind, GbErrorKind::InvalidInput);
        e.message
    };
    assert!(msg(vec![row('b', A::Pick), row('a', A::Squash)]).starts_with("Nothing below aaaaaaa A"));
    assert!(msg(vec![row('b', A::Fixup), row('a', A::Edit)]).contains("an Edit row"));
    assert!(msg(vec![row('a', A::Pick), row('a', A::Pick)]).contains("twice"));
    // Drops don't open a group: a Squash with only drops below it has nothing to fold into,
    // and a Fixup reaches an Edit target through a drop.
    assert!(msg(vec![row('b', A::Squash), row('a', A::Drop)]).starts_with("Nothing below bbbbbbb B"));
    assert!(msg(vec![row('c', A::Fixup), row('b', A::Drop), row('a', A::Edit)]).contains("an Edit row"));
    let mut b = row('b', A::Reword);
    b.message = Some("  \n".into());
    assert!(msg(vec![b, row('a', A::Pick)]).starts_with("Write a message for bbbbbbb"));
}

#[test]
fn chips_follow_their_rows_through_folds_and_drops() {
    // Newest first: e dropped, d squashed into c, c picked, b and a dropped.
    let rows = vec![row('e', A::Drop), row('d', A::Squash), row('c', A::Pick), row('b', A::Drop), row('a', A::Drop)];
    let chips = vec![
        chip("on-squash", ChipAt::New(oid('d'))), // d folds into c: after c's group
        chip("on-drop", ChipAt::New(oid('e'))),   // e dropped: the group below it, c's
        chip("a", ChipAt::Row(oid('b'))),         // b dropped and nothing survives below: before the first pick
        chip("b", ChipAt::Row(oid('0'))),         // the base: before the first pick
        chip("c", ChipAt::Row(oid('c'))),         // the rebased branch: git moves it, no line
    ];
    let t = build(&plan(rows, chips)).unwrap();
    assert_eq!(
        body(&t),
        [
            format!("# dropped {} A", oid('a')),
            format!("# dropped {} B", oid('b')),
            "update-ref refs/heads/a".to_string(),
            "update-ref refs/heads/b".to_string(),
            pick('c'),
            format!("fixup {} D", oid('d')),
            format!("# dropped {} E", oid('e')),
            EXEC_1.to_string(), // "C\n\nD\n", the merged default
            "update-ref refs/heads/on-drop".to_string(),
            "update-ref refs/heads/on-squash".to_string(),
        ]
    );
    assert_eq!(t.update_refs, ["a", "b", "on-drop", "on-squash"]);
}

#[test]
fn deletes_new_branches_and_locked_chips() {
    let rows = || vec![row('c', A::Pick), row('b', A::Pick), row('a', A::Pick)];
    let t = build(&plan(rows(), vec![chip("a", ChipAt::Delete), chip("b", ChipAt::Row(oid('b')))])).unwrap();
    assert_eq!(t.deletes, ["a"]);
    assert_eq!(body(&t), [pick('a'), pick('b'), "update-ref refs/heads/b".to_string(), pick('c')]);
    let err = |chips: Vec<ChipPlan>, locked: &[(&str, &str)]| {
        let mut p = plan(rows(), chips);
        p.locked = locked.iter().map(|(b, w)| (b.to_string(), w.to_string())).collect();
        build(&p).map(|t| body(&t)).map_err(|e| e.message)
    };
    assert_eq!(err(vec![chip("b", ChipAt::New(oid('a')))], &[]).unwrap_err(), "b already exists");
    assert!(err(vec![chip("x y", ChipAt::New(oid('a')))], &[]).unwrap_err().contains("isn't a valid branch name"));
    assert!(err(vec![chip("gone", ChipAt::Row(oid('a')))], &[]).unwrap_err().contains("doesn't exist"));
    assert!(err(vec![chip("a", ChipAt::Row(oid('9')))], &[]).unwrap_err().contains("isn't one of the rebased commits"));
    // A locked chip on its own tip stays where it is, with no line; anything else is refused.
    assert_eq!(
        err(vec![chip("a", ChipAt::Row(oid('a')))], &[("a", "checked out in /w")]).unwrap(),
        [pick('a'), pick('b'), pick('c')]
    );
    assert_eq!(
        err(vec![chip("a", ChipAt::Delete)], &[("a", "checked out in /w")]).unwrap_err(),
        "a can't move: checked out in /w"
    );
    assert!(
        err(vec![chip("b", ChipAt::Row(oid('b'))), chip("b", ChipAt::Delete)], &[]).unwrap_err().contains("two chips")
    );
}

/// Stay: no line, no delete, locked or not; a branch that doesn't exist is refused.
#[test]
fn a_stay_chip_gets_no_line() {
    let rows = || vec![row('c', A::Pick), row('b', A::Pick), row('a', A::Pick)];
    let mut p = plan(rows(), vec![chip("a", ChipAt::Stay), chip("b", ChipAt::Stay)]);
    p.locked = [("a".to_string(), "checked out in /w".to_string())].into();
    let t = build(&p).unwrap();
    assert_eq!(body(&t), [pick('a'), pick('b'), pick('c')]);
    assert!(t.update_refs.is_empty() && t.deletes.is_empty());
    assert_eq!(build(&plan(rows(), vec![chip("gone", ChipAt::Stay)])).unwrap_err().message, "gone doesn't exist");
    assert_eq!(serde_json::to_value(ChipAt::Stay).unwrap(), serde_json::json!({ "kind": "stay" }));
}

/// The rebased branch (`c`) stays on the last group's commit, git moving it: its chip there
/// gets no line, and anywhere else, Delete or a second chip is refused.
#[test]
fn the_rebased_branchs_chip_stays_on_top() {
    let run = |rows: Vec<PlannedRow>, chips: Vec<ChipPlan>| {
        build(&plan(rows, chips)).map(|t| body(&t)).map_err(|e| e.message)
    };
    let picks = || vec![row('c', A::Pick), row('b', A::Pick), row('a', A::Pick)];
    assert_eq!(run(picks(), vec![chip("c", ChipAt::Row(oid('c')))]).unwrap(), [pick('a'), pick('b'), pick('c')]);
    // The effective top: a dropped or folded newest row belongs to the last group.
    assert!(
        run(vec![row('c', A::Drop), row('b', A::Pick), row('a', A::Pick)], vec![chip("c", ChipAt::Row(oid('c')))])
            .is_ok()
    );
    assert!(
        run(vec![row('c', A::Fixup), row('b', A::Pick), row('a', A::Pick)], vec![chip("c", ChipAt::Row(oid('b')))])
            .is_ok()
    );
    for at in [ChipAt::Row(oid('b')), ChipAt::Row(oid('0')), ChipAt::Delete, ChipAt::New(oid('c'))] {
        assert_eq!(
            run(picks(), vec![chip("c", at)]).unwrap_err(),
            "c is the rebased branch: it stays on the top commit"
        );
    }
    assert!(
        run(picks(), vec![chip("c", ChipAt::Row(oid('c'))), chip("c", ChipAt::Row(oid('c')))])
            .unwrap_err()
            .contains("two chips")
    );
}

#[test]
fn short_never_splits_a_char() {
    assert_eq!(short("ééééé"), "ééééé"); // byte 7 falls inside a char: the whole string
    assert_eq!(short("abc"), "abc");
    assert_eq!(short(&oid('a')), "aaaaaaa");
}

/// A guard with a quote, and paths with a space and a quote.
#[test]
fn quoting_survives_quotes_and_spaces() {
    assert_eq!(sh_quote("it's a $(x) `y`"), r#"'it'\''s a $(x) `y`'"#);
    let mut b = row('b', A::Reword);
    b.guard = "o'brien@example.com 5 Don't".into();
    b.message = Some("New".into());
    let mut p = plan(vec![b, row('a', A::Pick)], vec![]);
    p.dir = "/it's here/s".into();
    let t = build(&p).unwrap();
    assert!(t.text.contains(r"exec sh '/it'\''s here/s/1.sh'"), "{}", t.text);
    let script = &t.files.iter().find(|(p, _)| p.ends_with("1.sh")).unwrap().1;
    assert!(script.contains(r"= 'o'\''brien@example.com 5 Don'\''t' ]"), "{script}");
}

#[test]
fn merged_drops_empty_messages_and_normalises() {
    assert_eq!(merged(&["A\r\n", "", "B\n\n"]), "A\n\nB\n");
}

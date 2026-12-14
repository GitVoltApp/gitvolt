use super::*;
use std::prelude::v1::test;

fn plan() -> Value {
    let row = |o: &str, s: &str| json!({ "oid": o, "summary": s, "message": format!("{s}\n"), "authorName": "Ada", "authorEmail": "ada@example.com", "authorTime": 0, "upstream": false });
    json!({ "branch": "main", "base": "trunk", "baseOid": "base", "baseSummary": "Base", "baseChips": ["trunk"], "merges": 0, "behind": 0, "rows": [row("c", "Third"), row("b", "Second"), row("a", "First")], "chips": [{ "branch": "feature/x", "at": "b", "locked": null }, { "branch": "locked", "at": "a", "locked": "checked out in /w" }], "branches": ["main", "trunk", "feature/x", "locked"], "expect": { "refs/heads/main": "c" } })
}

fn st() -> EditorState {
    from_plan(&plan(), None)
}

fn oids(s: &EditorState) -> Vec<&str> {
    s.rows.iter().map(|r| r.oid.as_str()).collect()
}

fn act(s: &mut EditorState, oid: &str, a: RowAction) {
    set_actions(s, &[oid.to_string()], a);
}

#[test]
fn a_plan_reads_newest_first_all_pick() {
    let s = st();
    assert_eq!(oids(&s), ["c", "b", "a"]);
    assert!(s.rows.iter().all(|r| r.action == RowAction::Pick));
    assert_eq!(s.chips[1].locked.as_deref(), Some("checked out in /w"));
    assert!(!dirty(&s));
}

#[test]
fn folds_go_into_the_nearest_older_row_that_isnt_dropped() {
    let mut s = st();
    act(&mut s, "c", RowAction::Squash);
    act(&mut s, "b", RowAction::Drop);
    let g = grouping(&s.rows);
    assert_eq!(g.into.get("c").map(String::as_str), Some("a"));
    assert_eq!(rebased_row(&s, &g), "a");
    assert_eq!(target_message(&s, "a", &g), "First\n\nThird\n");
}

#[test]
fn a_fixup_keeps_only_the_targets_message() {
    let mut s = st();
    act(&mut s, "c", RowAction::Fixup);
    let g = grouping(&s.rows);
    assert_eq!(target_message(&s, "b", &g), "Second\n");
    let (rows, _) = to_request(&s);
    assert_eq!(rows[1], json!({ "oid": "b", "action": "pick" }));
}

#[test]
fn a_chip_lands_on_the_first_row_that_survives_or_its_target() {
    let mut s = st();
    let g = grouping(&s.rows);
    assert_eq!(chip_row(&s, "b", &g), "b");
    act(&mut s, "b", RowAction::Drop);
    let g = grouping(&s.rows);
    assert_eq!(chip_row(&s, "b", &g), "a");
    act(&mut s, "a", RowAction::Drop);
    let g = grouping(&s.rows);
    assert_eq!(chip_row(&s, "b", &g), "base");
    let mut s = st();
    act(&mut s, "b", RowAction::Squash);
    let g = grouping(&s.rows);
    assert_eq!(chip_row(&s, "b", &g), "a");
}

#[test]
fn squashing_the_bottom_row_rewords_it_and_alone_is_refused() {
    let mut s = st();
    assert_eq!(choose_action(&mut s, &["a".to_string()], RowAction::Squash), Err(NOTHING_BELOW));
    assert_eq!(
        choose_action(&mut s, &["b".to_string(), "a".to_string()], RowAction::Squash),
        Ok(Some("a".to_string()))
    );
    assert_eq!(s.rows[2].action, RowAction::Reword);
    assert_eq!(s.rows[1].action, RowAction::Squash);
    let mut s = st();
    assert_eq!(choose_action(&mut s, &["b".to_string(), "a".to_string()], RowAction::Fixup), Ok(None));
    assert_eq!(s.rows[2].action, RowAction::Pick);
}

#[test]
fn a_message_equal_to_what_it_would_be_is_no_edit() {
    let mut s = st();
    edit_message(&mut s, "a", "First\n\n");
    assert_eq!(s.rows[2].edited, None);
    edit_message(&mut s, "a", "New\r\nbody  ");
    assert_eq!(s.rows[2].edited.as_deref(), Some("New\nbody\n"));
    assert!(dirty(&s));
}

#[test]
fn moves_keep_the_selection_together() {
    let mut s = st();
    s.selected = vec!["b".into(), "a".into()];
    move_selected(&mut s, false);
    assert_eq!(oids(&s), ["b", "a", "c"]);
    move_selected(&mut s, false);
    assert_eq!(oids(&s), ["b", "a", "c"], "at the edge");
    move_selected(&mut s, true);
    assert_eq!(oids(&s), ["c", "b", "a"]);
    move_rows(&mut s, &["c".to_string(), "a".to_string()], 1);
    assert_eq!(oids(&s), ["b", "c", "a"], "a scattered group closes up");
}

#[test]
fn select_takes_clicks_shift_and_ctrl() {
    let mut s = st();
    select(&mut s, "c", false, false);
    assert_eq!(s.selected, ["c"]);
    select(&mut s, "a", true, false);
    assert_eq!(s.selected, ["c", "b", "a"], "a range from the anchor");
    select(&mut s, "b", false, true);
    assert_eq!(s.selected, ["c", "a"], "off");
    select(&mut s, "b", false, true);
    assert_eq!(s.selected, ["c", "a", "b"], "on again");
}

#[test]
fn chips_move_add_strike_out_and_revert() {
    let mut s = st();
    move_chip(&mut s, "feature/x", "c");
    assert_eq!(chip_change(&s.chips[0]), ChipChange::Moved);
    move_chip(&mut s, "locked", "c");
    assert_eq!(s.chips[1].at, "a", "a locked chip stays");
    revert_chip(&mut s, "feature/x");
    assert_eq!(chip_change(&s.chips[0]), ChipChange::None);
    remove_chip(&mut s, "feature/x");
    assert_eq!(chip_change(&s.chips[0]), ChipChange::Deleted);
    remove_chip(&mut s, "feature/x");
    assert_eq!(chip_change(&s.chips[0]), ChipChange::None, "the × brings it back");
    assert_eq!(add_chip(&mut s, "main", "c"), Err("main already exists".to_string()));
    add_chip(&mut s, " fresh ", "c").unwrap();
    assert_eq!(chip_change(&s.chips[2]), ChipChange::Added);
    remove_chip(&mut s, "fresh");
    assert_eq!(s.chips.len(), 2, "an added one goes");
}

#[test]
fn the_problems_are_the_cores() {
    let mut s = st();
    let g = grouping(&s.rows);
    assert!(problems(&s, &g).is_empty());
    act(&mut s, "a", RowAction::Squash);
    let g = grouping(&s.rows);
    assert_eq!(problems(&s, &g)[0], "Nothing below a First to squash it into");
    let mut s = st();
    act(&mut s, "a", RowAction::Edit);
    act(&mut s, "b", RowAction::Fixup);
    let g = grouping(&s.rows);
    assert_eq!(problems(&s, &g)[0], "b can't fold into a: an Edit row stops before the commits above it fold in");
}

#[test]
fn every_row_dropped_ends_the_branch_at_the_base_and_start_says_so() {
    let mut s = st();
    assert_eq!(start_hint(&s), "Rebase main onto trunk");
    for o in ["a", "b", "c"] {
        act(&mut s, o, RowAction::Drop);
    }
    let g = grouping(&s.rows);
    assert!(problems(&s, &g).is_empty());
    assert_eq!(rebased_row(&s, &g), "base");
    assert_eq!(start_hint(&s), "Every commit is dropped: main will end at trunk");
    let (_, chips) = to_request(&s);
    assert_eq!(chips[0], json!({ "branch": "feature/x", "at": { "kind": "row", "oid": "base" } }));
}

#[test]
fn the_request_says_each_chips_landing() {
    let mut s = st();
    act(&mut s, "b", RowAction::Drop);
    add_chip(&mut s, "new-one", "b").unwrap();
    s.chips[1].deleted = false;
    let (rows, chips) = to_request(&s);
    assert_eq!(rows[1], json!({ "oid": "b", "action": "drop" }));
    assert_eq!(chips[0], json!({ "branch": "feature/x", "at": { "kind": "row", "oid": "a" } }));
    assert_eq!(chips[1], json!({ "branch": "locked", "at": { "kind": "row", "oid": "a" } }));
    assert_eq!(chips[2], json!({ "branch": "new-one", "at": { "kind": "new", "oid": "a" } }));
}

#[test]
fn a_reload_keeps_what_it_can() {
    let mut old = st();
    act(&mut old, "c", RowAction::Reword);
    edit_message(&mut old, "c", "Edited");
    move_rows(&mut old, &["a".to_string()], 0);
    move_chip(&mut old, "feature/x", "c");
    add_chip(&mut old, "added", "gone").unwrap();
    add_chip(&mut old, "kept", "a").unwrap();
    let mut p = plan();
    p["rows"].as_array_mut().unwrap().insert(0, json!({ "oid": "n", "summary": "New", "message": "New\n", "authorName": "A", "authorEmail": "a@example.com", "authorTime": 0, "upstream": false }));
    let s = reload(&old, &p);
    assert_eq!(oids(&s), ["n", "a", "c", "b"], "old's order among themselves; the new one where the plan has it");
    assert_eq!(s.rows[2].action, RowAction::Reword);
    assert_eq!(s.rows[2].edited.as_deref(), Some("Edited\n"));
    assert_eq!(s.chips[0].at, "c");
    assert!(s.chips.iter().any(|c| c.branch == "kept"));
    assert!(!s.chips.iter().any(|c| c.branch == "added"), "its row's gone");
}

#[test]
fn a_preset_gathers_its_folds_above_the_target() {
    let mut preset = Preset::default();
    preset.rows.insert("c".to_string(), RowAction::Squash);
    preset.gather = Some("a".to_string());
    let s = from_plan(&plan(), Some(&preset));
    assert_eq!(oids(&s), ["b", "c", "a"]);
    assert!(!dirty(&s), "the preset is the opening plan");
    let mut s2 = s.clone();
    act(&mut s2, "b", RowAction::Drop);
    assert!(dirty(&s2));
    reset(&mut s2);
    assert_eq!(s2.rows, s.rows);
}

#[test]
fn the_inspected_row_follows_the_selection() {
    let mut s = st();
    s.anchor = Some("c".into());
    s.selected = vec!["c".into(), "b".into(), "a".into()];
    assert_eq!(focus_of(&s, &["c".to_string()], None).as_deref(), Some("a"), "a range's far end");
    s.selected = vec!["c".into()];
    assert_eq!(focus_of(&s, &["c".to_string(), "b".to_string()], Some("c")).as_deref(), Some("c"));
    assert_eq!(focus_of(&s, &["c".to_string(), "b".to_string()], Some("b")).as_deref(), Some("c"));
}

#[test]
fn a_drags_slot_is_past_a_rows_midpoint() {
    let h = [30., 30., 30., 30.];
    assert_eq!(group_target(&h, &[0], 0, 0.), 0);
    assert_eq!(group_target(&h, &[0], 0, 14.), 0);
    assert_eq!(group_target(&h, &[0], 0, 16.), 1);
    assert_eq!(group_target(&h, &[0], 0, 80.), 3);
    assert_eq!(group_target(&h, &[1, 2], 1, 0.), 1, "a group stays home");
    assert_eq!(group_target(&h, &[1, 2], 1, 20.), 2);
    assert_eq!(slot_shifts(&h, &[0], 2), [60., -30., -30., 0.]);
    assert_eq!(group_offset(&h, &[0, 2], 0, 2, 10.), 10. - 60. + 30., "closed up under the pressed row");
}

#[test]
fn what_fits_shows_and_the_rest_goes_behind_the_pill() {
    let item = |n: &str| (n.to_string(), true);
    assert_eq!(chips_shown(&[item("a"), item("b")], LIST_W), 2);
    let many: Vec<_> = (0..6).map(|i| item(&format!("feature/{i}"))).collect();
    assert_eq!(chips_shown(&many, LIST_W), 2);
    assert_eq!(share_widths(&[(40., 20.), (500., 62.)], 201.), [40., 155.], "a short name keeps its width");
    assert_eq!(share_widths(&[(79., 62.), (79., 62.)], 201.), [79., 79.]);
}

/// "Also move N stacked branches" (web: model.test.ts's): the free existing chips, ticked as the plan says; off, they
/// stay (their moves and deletes kept for later), new chips still go.
#[test]
fn the_stacked_checkbox_holds_the_existing_branches_where_they_are() {
    let mut s = st();
    assert_eq!(stacked_branches(&s), ["feature/x"], "the locked one isn't listed");
    assert!(s.move_stacked);
    let mut off_plan = plan();
    off_plan["updateRefsDefault"] = json!(false);
    assert!(!from_plan(&off_plan, None).move_stacked, "rebase.updateRefs=false");
    let mut bare = plan();
    bare["chips"] = json!([]);
    assert_eq!(update_refs(&from_plan(&bare, None)), None, "no checkbox, no updateRefs");
    move_chip(&mut s, "feature/x", "c");
    add_chip(&mut s, "new", "c").unwrap();
    assert_eq!(update_refs(&s), Some(true));
    let mut off = s.clone();
    off.move_stacked = false;
    assert!(dirty(&off));
    assert_eq!(update_refs(&off), Some(false));
    let (_, chips) = to_request(&off);
    assert_eq!(
        chips,
        [
            json!({ "branch": "feature/x", "at": { "kind": "stay" } }),
            json!({ "branch": "locked", "at": { "kind": "row", "oid": "a" } }),
            json!({ "branch": "new", "at": { "kind": "new", "oid": "c" } }),
        ]
    );
    // Shown on its own row, locked; the drag's and the menu's edits leave it alone.
    let x = chip_view(&off).into_iter().find(|c| c.branch == "feature/x").unwrap();
    assert_eq!((x.at.as_str(), x.locked.as_deref(), x.deleted), ("b", Some(STAYS), false));
    let before = off.clone();
    move_chip(&mut off, "feature/x", "a");
    remove_chip(&mut off, "feature/x");
    revert_chip(&mut off, "feature/x");
    assert_eq!(off, before);
    off.move_stacked = true;
    assert_eq!(off.chips[0].at, "c", "ticked again: its move is back");
    reset(&mut off);
    assert!(off.move_stacked);
}

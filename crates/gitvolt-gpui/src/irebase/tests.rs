use super::*;
use crate::app::GitVolt;
use crate::ui::arm::ArmRequest;
use crate::write::call;
use crate::write::testing::Fixture;
use serde_json::json;
use std::prelude::v1::test;

#[test]
fn a_prediction_reads_its_conflicts_or_why_there_are_none() {
    let v = prediction_view(
        &json!({ "rows": [{ "oid": "a", "conflicts": ["x.txt"] }, { "oid": "b", "conflicts": [] }], "off": null }),
    );
    assert_eq!(v.by_row.get("a").map(Vec::len), Some(1));
    assert!(!v.by_row.contains_key("b"));
    assert_eq!(prediction_view(&json!({ "rows": [], "off": "Superseded" })).note.as_deref(), Some("Superseded"));
}

/// A fixture: five commits on `main` above `Second`.
async fn fixture() -> (Fixture, String) {
    let f = Fixture::new().await;
    let base = f.git(&["rev-parse", "HEAD"]);
    for i in 1..=5 {
        f.write(&format!("f{i}.txt"), &format!("{i}\n"));
        f.git(&["add", "."]);
        f.git(&["commit", "-qm", &format!("Commit {i}")]);
    }
    (f, base)
}

fn subjects(f: &Fixture) -> Vec<String> {
    f.git(&["log", "--format=%s", "-6"]).lines().map(str::to_string).collect()
}

#[tokio::test]
async fn a_plan_goes_through_the_core_as_the_editor_says() {
    let (f, base) = fixture().await;
    let plan = f
        .ok(call(
            "rebasePlan",
            json!({ "repo": crate::app::core_repo(f.repo), "worktree": f.worktree, "branch": "main", "base": base }),
        ))
        .await;
    let mut s = from_plan(&plan, None);
    let oid = |s: &EditorState, sub: &str| s.rows.iter().find(|r| r.summary == sub).unwrap().oid.clone();
    assert_eq!(s.rows.len(), 5);
    // Reorder, squash, reword, drop.
    let (c5, c4, c3, c2) = (oid(&s, "Commit 5"), oid(&s, "Commit 4"), oid(&s, "Commit 3"), oid(&s, "Commit 2"));
    move_rows(&mut s, std::slice::from_ref(&c5), 2);
    set_actions(&mut s, std::slice::from_ref(&c2), RowAction::Drop);
    set_actions(&mut s, std::slice::from_ref(&c3), RowAction::Reword);
    edit_message(&mut s, &c3, "Reworded three");
    set_actions(&mut s, std::slice::from_ref(&c4), RowAction::Squash);
    let (rows, chips) = to_request(&s);
    let body = call(
        "interactiveRebase",
        json!({ "repo": crate::app::core_repo(f.repo), "worktree": f.worktree, "branch": s.branch, "base": s.base.name, "expect": s.expect, "rows": rows, "chips": chips, "confirm": { "autostash": false } }),
    );
    let out = f.ok(body).await;
    assert_eq!(out["outcome"]["status"], "done");
    assert_eq!(subjects(&f), ["Reworded three", "Commit 5", "Commit 1", "Second", "Base"]);
    let body = f.git(&["log", "-1", "--format=%B", "HEAD"]);
    assert!(body.starts_with("Reworded three"), "{body}");
    assert!(!f.path.join("f2.txt").exists(), "the dropped commit's file went");
    assert!(f.path.join("f4.txt").exists(), "the squashed one's stayed");
}

#[tokio::test]
async fn an_edit_stop_is_about_to_commit_and_continue_goes_on() {
    let (f, base) = fixture().await;
    let plan = f
        .ok(call(
            "rebasePlan",
            json!({ "repo": crate::app::core_repo(f.repo), "worktree": f.worktree, "branch": "main", "base": base }),
        ))
        .await;
    let mut s = from_plan(&plan, None);
    let c3 = s.rows.iter().find(|r| r.summary == "Commit 3").unwrap().oid.clone();
    set_actions(&mut s, std::slice::from_ref(&c3), RowAction::Edit);
    let (rows, chips) = to_request(&s);
    let out = f.ok(call("interactiveRebase", json!({ "repo": crate::app::core_repo(f.repo), "worktree": f.worktree, "branch": s.branch, "base": s.base.name, "expect": s.expect, "rows": rows, "chips": chips, "confirm": { "autostash": false } }))).await;
    assert_eq!(out["outcome"]["status"], "stopped");
    let graph = f.api.graph_payload(f.repo, Some(100), None, None, None, None, true).await.unwrap();
    let progress = serde_json::to_value(&graph).unwrap()["inProgress"][&f.worktree].clone();
    let op = progress.clone();
    assert_eq!(op["kind"], "rebase");
    assert!(op["editBase"].is_string(), "GitVolt's stop has HEAD on the parent: {op}");
    assert_eq!(f.git(&["diff", "--cached", "--name-only"]), "f3.txt", "its changes staged");
    let out = f.ok(call("rebaseControl", json!({ "repo": crate::app::core_repo(f.repo), "worktree": f.worktree, "action": "continue", "message": null }))).await;
    assert_eq!(out["outcome"]["status"], "done");
    assert_eq!(subjects(&f)[..3], ["Commit 5", "Commit 4", "Commit 3"]);
}

fn open_plan(window: &WindowHandle<GitVolt>, vcx: &mut VisualTestContext) {
    window
        .update(vcx, |v, _, cx| {
            let row = |o: &str| json!({ "oid": o, "summary": o, "message": format!("{o}\n"), "authorName": "x", "authorEmail": "x@example.com" });
            let plan = json!({ "branch": "main", "base": "t", "baseOid": "b", "baseSummary": "B", "baseChips": [], "merges": 0, "rows": [row("c"), row("b1"), row("a")], "chips": [], "branches": [], "expect": {} });
            let ctx = WriteCtx { repo: 1, worktree: "/w".into() };
            v.show_rebase_plan(1, ctx, OpenRebase { branch: "main".into(), base: "t".into(), preset: None }, &plan, cx);
        })
        .unwrap();
    vcx.run_until_parked();
}

/// The later of the editor and a file is on top, as the web's `centerViewOnTop`: at a stop reached with the plan still
/// open, a file's diff was drawn under it.
#[gpui::test]
fn a_file_opened_over_the_editor_shows_and_closing_it_brings_the_editor_back(cx: &mut TestAppContext) {
    let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
    open_plan(&window, &mut vcx);
    let editor_drawn = |vcx: &mut VisualTestContext| {
        window.update(vcx, |_, _, cx| cx.notify()).unwrap();
        vcx.run_until_parked();
        vcx.update(|_, cx| crate::ui::Ui::get(cx).drawn("rebase-cancel"))
    };
    assert!(editor_drawn(&mut vcx));
    window
        .update(&mut vcx, |v, _, cx| {
            let file = crate::details::file_in_worktree("a.txt", "/w");
            v.tabs[0].files = Some(crate::details::Files::new(vec![file], 0, 0));
            v.open_file(0, cx);
        })
        .unwrap();
    assert!(!editor_drawn(&mut vcx), "the file's on top");
    vcx.simulate_keystrokes("escape");
    window
        .read_with(&vcx, |v, _| {
            assert!(v.tabs[0].diff.is_none(), "Esc closes the file");
            assert!(v.tabs[0].rebase.is_some(), "not the plan under it");
        })
        .unwrap();
    assert!(editor_drawn(&mut vcx), "the editor's back");
    vcx.simulate_keystrokes("down d");
    window
        .read_with(&vcx, |v, _| {
            let rows = &v.tabs[0].rebase.as_ref().unwrap().state.rows;
            assert_eq!(rows[0].action, RowAction::Drop, "with the keyboard");
        })
        .unwrap();
}

/// File History closes on its own, not as a file does.
#[gpui::test]
fn closing_file_history_over_the_editor_gives_it_the_keyboard_back(cx: &mut TestAppContext) {
    let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
    open_plan(&window, &mut vcx);
    window.update(&mut vcx, |v, _, cx| v.open_history_at("a.txt", None, "/w", false, cx)).unwrap();
    vcx.run_until_parked();
    window.read_with(&vcx, |v, _| assert!(v.tabs[0].rebase_shown().is_none(), "File History's on top")).unwrap();
    vcx.simulate_keystrokes("escape");
    window
        .read_with(&vcx, |v, _| {
            assert!(v.tabs[0].history.is_none(), "Esc closes File History");
            assert!(v.tabs[0].rebase_shown().is_some(), "the editor's back");
        })
        .unwrap();
    vcx.simulate_keystrokes("down d");
    window
        .read_with(&vcx, |v, _| {
            let rows = &v.tabs[0].rebase.as_ref().unwrap().state.rows;
            assert_eq!(rows[0].action, RowAction::Drop, "with the keyboard");
        })
        .unwrap();
}

#[gpui::test]
fn the_keys_walk_the_rows_set_their_actions_and_esc_cancels(cx: &mut TestAppContext) {
    let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
    open_plan(&window, &mut vcx);
    let read = |window: &WindowHandle<GitVolt>, vcx: &mut VisualTestContext| {
        window
            .read_with(vcx, |v, _| {
                v.tabs[0].rebase.as_ref().map(|s| {
                    (
                        s.state.selected.clone(),
                        s.state.rows.iter().map(|r| r.action).collect::<Vec<_>>(),
                        s.state.rows.iter().map(|r| r.oid.clone()).collect::<Vec<_>>(),
                    )
                })
            })
            .unwrap()
    };
    vcx.simulate_keystrokes("up");
    assert_eq!(read(&window, &mut vcx).unwrap().0, ["c"], "nothing selected: ↑ starts at the top too, as the web's");
    vcx.simulate_keystrokes("down d");
    let (sel, actions, _) = read(&window, &mut vcx).unwrap();
    assert_eq!(sel, ["a"], "the key moved on");
    assert_eq!(actions[1], RowAction::Drop);
    vcx.simulate_keystrokes("d");
    let (sel, actions, _) = read(&window, &mut vcx).unwrap();
    assert_eq!(sel, ["a"], "the last row stays");
    assert_eq!(actions[2], RowAction::Drop);
    vcx.simulate_keystrokes("up shift-up p");
    let (sel, actions, _) = read(&window, &mut vcx).unwrap();
    assert_eq!(sel, ["a"], "several rows: the one after the last selected");
    assert_eq!(actions[..2], [RowAction::Pick, RowAction::Pick]);
    vcx.simulate_keystrokes("up");
    vcx.simulate_keystrokes("shift-up");
    assert_eq!(read(&window, &mut vcx).unwrap().0.len(), 2, "a range");
    vcx.simulate_keystrokes("down ctrl-up");
    assert_eq!(read(&window, &mut vcx).unwrap().2, ["c", "a", "b1"], "the selected one moved a place");
    vcx.simulate_keystrokes("secondary-z");
    assert_eq!(read(&window, &mut vcx).unwrap().2, ["c", "b1", "a"], "the plan's undo");
    // An edited plan arms its Cancel first; a press of Esc again disarms it.
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(read(&window, &mut vcx).is_some(), "still open");
    assert!(vcx.update(|_, cx| crate::ui::arm::is_armed(cx)));
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(!vcx.update(|_, cx| crate::ui::arm::is_armed(cx)));
    // Reset, then Esc closes at once.
    window.update(&mut vcx, |v, _, cx| v.with_rebase(cx, |s, _| s.edit(reset))).unwrap();
    vcx.run_until_parked();
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(read(&window, &mut vcx).is_none());
}

#[gpui::test]
fn a_drag_past_the_threshold_moves_and_a_press_without_one_selects(cx: &mut TestAppContext) {
    let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
    open_plan(&window, &mut vcx);
    window
        .update(&mut vcx, |v, _, cx| {
            let s = v.tabs[0].rebase.as_mut().unwrap();
            s.row_drag = Some(RowDrag {
                from: 0,
                group: vec![0],
                oids: vec!["c".into()],
                home: 0,
                to: 0,
                dy: 0.,
                heights: vec![30., 30., 30.],
                start: point(px(0.), px(0.)),
                active: false,
                oid: "c".into(),
                shift: false,
                ctrl: false,
            });
            v.end_rebase_drag(cx);
            assert_eq!(v.tabs[0].rebase.as_ref().unwrap().state.selected, ["c"], "a click");
            let s = v.tabs[0].rebase.as_mut().unwrap();
            s.row_drag = Some(RowDrag {
                from: 0,
                group: vec![0],
                oids: vec!["c".into()],
                home: 0,
                to: 0,
                dy: 0.,
                heights: vec![30., 30., 30.],
                start: point(px(0.), px(0.)),
                active: false,
                oid: "c".into(),
                shift: false,
                ctrl: false,
            });
            let e = MouseMoveEvent {
                position: point(px(0.), px(2.)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            };
            v.on_rebase_drag(&e, cx);
            assert!(!v.tabs[0].rebase.as_ref().unwrap().row_drag.as_ref().unwrap().active, "under the threshold");
            let e = MouseMoveEvent { position: point(px(0.), px(40.)), ..e };
            v.on_rebase_drag(&e, cx);
            v.end_rebase_drag(cx);
            let oids: Vec<String> =
                v.tabs[0].rebase.as_ref().unwrap().state.rows.iter().map(|r| r.oid.clone()).collect();
            assert_eq!(oids, ["b1", "c", "a"]);
        })
        .unwrap();
}

#[gpui::test]
fn reload_keeps_an_open_message_of_a_commit_still_planned_and_drops_one_gone(cx: &mut TestAppContext) {
    let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
    open_plan(&window, &mut vcx);
    window
        .update(&mut vcx, |v, _, cx| {
            let row = |o: &str| json!({ "oid": o, "summary": o, "message": format!("{o}\n"), "authorName": "x", "authorEmail": "x@example.com" });
            let plan = |rows: Vec<serde_json::Value>| json!({ "branch": "main", "base": "t", "baseOid": "b", "baseSummary": "B", "baseChips": [], "merges": 0, "rows": rows, "chips": [], "branches": [], "expect": {} });
            v.tabs[0].rebase.as_mut().unwrap().editing = Some("b1".into());
            v.rebase_reloaded(1, &plan(vec![row("c"), row("b1"), row("a")]), cx);
            assert_eq!(v.tabs[0].rebase.as_ref().unwrap().editing.as_deref(), Some("b1"));
            v.rebase_reloaded(1, &plan(vec![row("c2"), row("a")]), cx);
            assert_eq!(v.tabs[0].rebase.as_ref().unwrap().editing, None);
        })
        .unwrap();
}

#[gpui::test]
fn undo_and_redo_walk_the_plan_and_the_selection_stays(cx: &mut TestAppContext) {
    let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
    window
        .update(&mut vcx, |v, _, cx| {
            let plan = json!({ "branch": "main", "base": "t", "baseOid": "b", "baseSummary": "B", "baseChips": [], "merges": 0, "rows": [{ "oid": "a", "summary": "A", "message": "A\n", "authorName": "x", "authorEmail": "x@example.com" }], "chips": [], "branches": [], "expect": {} });
            let ctx = WriteCtx { repo: 1, worktree: "/w".into() };
            v.show_rebase_plan(1, ctx, OpenRebase { branch: "main".into(), base: "t".into(), preset: None }, &plan, cx);
            let s = v.tabs[0].rebase.as_mut().unwrap();
            s.state.selected = vec!["a".into()];
            s.edit(|st| set_actions(st, &["a".to_string()], RowAction::Drop));
            assert_eq!(s.past.len(), 1);
            assert!(s.step(true));
            assert_eq!(s.state.rows[0].action, RowAction::Pick);
            assert_eq!(s.state.selected, ["a"]);
            assert!(s.step(false));
            assert_eq!(s.state.rows[0].action, RowAction::Drop);
            s.editing = Some("a".into());
            assert!(!s.step(true), "a message editor holds it");
        })
        .unwrap();
}

#[gpui::test]
fn the_chips_controls_take_enter_and_shift_f10(cx: &mut TestAppContext) {
    let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
    open_plan(&window, &mut vcx);
    let focus = |key: String, vcx: &mut VisualTestContext| {
        window
            .update(vcx, |v, window, cx| {
                let f = v.tabs[0].rebase.as_ref().unwrap().stop(&key, cx);
                window.focus(&f, cx);
            })
            .unwrap();
        vcx.run_until_parked();
    };
    focus("ichip-add:b1".into(), &mut vcx);
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    assert!(window.read_with(&vcx, |v, _| v.tabs[0].rebase.as_ref().unwrap().add_branch.is_some()).unwrap());
    vcx.simulate_input("topic");
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    let chips = |vcx: &mut VisualTestContext| {
        window
            .read_with(vcx, |v, _| {
                v.tabs[0].rebase.as_ref().unwrap().state.chips.iter().map(|c| c.branch.clone()).collect::<Vec<_>>()
            })
            .unwrap()
    };
    assert_eq!(chips(&mut vcx), ["topic"]);
    // Shift+F10 on its ×: the chip's menu.
    focus("ichip:b1:topic:x".into(), &mut vcx);
    vcx.simulate_keystrokes("shift-f10");
    vcx.run_until_parked();
    let menu = vcx.update(|_, cx| crate::ui::menu::shown(cx));
    assert!(menu[0].iter().any(|r| r.ends_with("Delete branch")), "{menu:?}");
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    // Enter on it: an added chip goes, and the keyboard goes back to the editor.
    focus("ichip:b1:topic:x".into(), &mut vcx);
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    assert!(chips(&mut vcx).is_empty());
    let back =
        window.update(&mut vcx, |v, window, _| v.tabs[0].rebase.as_ref().unwrap().focus.is_focused(window)).unwrap();
    assert!(back);
}

fn stacked_plan(update_refs_default: bool) -> Value {
    let row = |o: &str| json!({ "oid": o, "summary": o, "message": format!("{o}\n"), "authorName": "x", "authorEmail": "x@example.com" });
    json!({ "branch": "main", "base": "t", "baseOid": "base", "baseSummary": "B", "baseChips": [], "merges": 0, "rows": [row("c"), row("b1"), row("a")], "chips": [{ "branch": "lower", "at": "a", "locked": null }], "branches": ["main", "lower"], "expect": { "refs/heads/main": "c", "refs/heads/lower": "a" }, "updateRefsDefault": update_refs_default })
}

/// Drop commit always arms; Squash only when stacked branches would move. Either way, with any, Rebase's checkbox
/// rides under the armed row, its default the plan's (web: squash.test.ts).
#[test]
fn a_one_shot_edit_asks_about_stacked_branches_only_when_it_would_move_some() {
    let mut drop = Preset::default();
    drop.rows.insert("a".into(), RowAction::Drop);
    let s = from_plan(&stacked_plan(true), Some(&drop));
    let req = entry::preset_confirm(
        &s,
        &entry::Ask { always: true, req: ArmRequest::danger("Click again to drop a", "Drop a?", "Drop") },
    )
    .expect("Drop arms");
    let opt = req.option.expect("the checkbox");
    assert_eq!(
        (opt.label.as_ref(), opt.checked, opt.detail.as_deref()),
        ("Also move 1 stacked branch", true, Some("lower"))
    );
    let s = from_plan(&stacked_plan(false), Some(&drop));
    let ask = entry::Ask { always: false, req: ArmRequest::danger("x", "x", "x") };
    assert_eq!(
        entry::preset_confirm(&s, &ask).and_then(|r| r.option).map(|o| o.checked),
        Some(false),
        "rebase.updateRefs=false"
    );
    let mut bare = stacked_plan(true);
    bare["chips"] = json!([]);
    let s = from_plan(&bare, Some(&drop));
    assert!(entry::preset_confirm(&s, &ask).is_none(), "nothing stacked: Squash just runs");
    let always = entry::Ask { always: true, ..ask };
    assert!(
        entry::preset_confirm(&s, &always).is_some_and(|r| r.option.is_none()),
        "Drop still arms, with no checkbox"
    );
}

/// With no row to arm, the confirm's a popover: its checkbox unticked, the request keeps the stacked branch where it
/// is.
#[gpui::test]
fn dropping_below_a_stacked_branch_can_leave_it_where_it_is(cx: &mut TestAppContext) {
    let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
    window
        .update(&mut vcx, |v, _, cx| {
            let mut drop = Preset::default();
            drop.rows.insert("a".into(), RowAction::Drop);
            let ask = entry::Ask { always: true, req: ArmRequest::danger("Click again to drop a", "Drop a?", "Drop") };
            let ctx = WriteCtx { repo: 1, worktree: "/w".into() };
            v.preset_planned(ctx, "t".into(), &stacked_plan(true), &drop, "Dropped a".into(), ask, Origin::None, cx);
        })
        .unwrap();
    vcx.run_until_parked();
    assert!(vcx.update(|_, cx| crate::ui::popover::is_open(cx)), "it asks");
    for anchor in ["popover:option", "popover:confirm"] {
        vcx.update(|_, cx| crate::ui::popover::age_for_test(cx));
        let at = vcx.update(|_, cx| crate::ui::Ui::get(cx).anchor(anchor)).unwrap_or_else(|| panic!("{anchor}"));
        vcx.simulate_click(at.center(), Modifiers::none());
        vcx.run_until_parked();
    }
    let sent = window.read_with(&vcx, |v, _| v.sent.borrow().clone()).unwrap();
    let req = sent.iter().find(|b| b["method"] == "interactiveRebase").expect("sent");
    assert_eq!(req["params"]["updateRefs"], false);
    assert_eq!(req["params"]["chips"], json!([{ "branch": "lower", "at": { "kind": "stay" } }]));
}

/// The editor's footer: the checkbox only with a stacked branch to move; a click is one Undo step.
#[gpui::test]
fn the_editor_footer_toggles_moving_the_stacked_branches(cx: &mut TestAppContext) {
    let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
    open_plan(&window, &mut vcx);
    assert!(vcx.update(|_, cx| crate::ui::Ui::get(cx).anchor("rebase-stacked")).is_none(), "no stacked branch: none");
    window
        .update(&mut vcx, |v, _, cx| {
            let ctx = WriteCtx { repo: 1, worktree: "/w".into() };
            v.show_rebase_plan(
                1,
                ctx,
                OpenRebase { branch: "main".into(), base: "t".into(), preset: None },
                &stacked_plan(true),
                cx,
            );
        })
        .unwrap();
    vcx.run_until_parked();
    let at = vcx.update(|_, cx| crate::ui::Ui::get(cx).anchor("rebase-stacked")).expect("the checkbox");
    vcx.simulate_click(at.center(), Modifiers::none());
    vcx.run_until_parked();
    let on = |window: &WindowHandle<GitVolt>, vcx: &mut VisualTestContext| {
        window.read_with(vcx, |v, _| v.tabs[0].rebase.as_ref().unwrap().state.move_stacked).unwrap()
    };
    assert!(!on(&window, &mut vcx));
    window.update(&mut vcx, |v, _, cx| v.rebase_undo(true, cx)).unwrap();
    assert!(on(&window, &mut vcx), "Undo ticks it again");
}

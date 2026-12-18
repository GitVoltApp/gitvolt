use super::super::model::{FlatRow, SectionKind, build_panels, sections_of};
use super::*;
use serde_json::json;
use std::collections::HashSet;
use std::prelude::v1::test;

fn sections() -> Vec<Section> {
    let local = |n: &str, t: u32| json!({"name": n, "fullName": format!("refs/heads/{n}"), "target": format!("{t:040}"), "tipTime": 1});
    let remote = |n: &str| json!({"name": n, "fullName": format!("refs/remotes/origin/{n}"), "target": format!("{:040}", 1), "tipTime": 1});
    sections_of(
        &json!({
            "locals": [
                {"name": "main", "fullName": "refs/heads/main", "target": format!("{:040}", 0), "isHead": true, "tipTime": 5},
                local("dev", 2), local("feature/a", 1), local("feature/b", 1), local("feature/deep/c", 1),
            ],
            "remotes": [{"name": "origin", "branches": [remote("main"), remote("feature/a")]}],
            "worktrees": [], "stashes": [], "tags": [], "submodules": {},
        }),
        "/w",
        None,
    )
}

fn keys(rows: &[FlatRow]) -> Vec<&str> {
    rows.iter().map(FlatRow::key).collect()
}

#[test]
fn a_toggle_takes_the_anchor_along_the_first_time() {
    let mut picks = Vec::new();
    toggle(&mut picks, Some("a"), "b");
    assert_eq!(picks, ["a", "b"], "click a, then Ctrl+click b: both");
    toggle(&mut picks, Some("b"), "a");
    assert_eq!(picks, ["b"]);
    let mut alone = Vec::new();
    toggle(&mut alone, Some("c"), "c");
    assert_eq!(alone, ["c"], "the anchor itself: once");
}

#[test]
fn a_range_runs_in_the_lists_order_from_the_anchor_and_a_picked_folder_shows_whats_under_it() {
    let p = build_panels(&sections(), "", &HashSet::new(), &HashSet::new());
    let local = &p.iter().find(|p| p.kind == SectionKind::Local).unwrap().rows;
    assert_eq!(
        keys(local),
        [
            "refs/heads/main",
            "refs/heads/dev",
            "local:feature",
            "refs/heads/feature/a",
            "refs/heads/feature/b",
            "local:feature/deep",
            "refs/heads/feature/deep/c"
        ]
    );
    assert_eq!(
        range(local, Some("refs/heads/feature/b"), 1),
        ["refs/heads/dev", "local:feature", "refs/heads/feature/a", "refs/heads/feature/b"]
    );
    assert_eq!(range(local, None, 1), ["refs/heads/dev"], "no anchor: the row alone");
    let shown = shown(local, &["local:feature/deep".to_string(), "refs/heads/dev".to_string()]);
    assert_eq!(shown, HashSet::from([1, 5, 6]));
    let all = super::shown(local, &["local:feature".to_string()]);
    assert_eq!(all, HashSet::from([2, 3, 4, 5, 6]));
}

#[test]
fn a_folder_stands_for_every_branch_under_it_that_the_filter_shows() {
    let s = sections();
    let mut p = Picked::default();
    resolve(
        &s,
        SectionKind::Local,
        &["local:feature".into(), "refs/heads/dev".into(), "refs/heads/feature/a".into()],
        "",
        &mut p,
    );
    assert_eq!(p.locals, ["feature/a", "feature/b", "feature/deep/c", "dev"], "each once");
    let mut r = Picked::default();
    resolve(&s, SectionKind::Remote, &["remote:origin/feature".into()], "", &mut r);
    assert_eq!(r.remotes, [("origin".to_string(), "feature/a".to_string())]);
    let mut all = Picked::default();
    resolve(&s, SectionKind::Remote, &["remote:origin".into()], "", &mut all);
    assert_eq!(all.len(), 2, "a remote's folder: all its branches");
    let mut filtered = Picked::default();
    resolve(&s, SectionKind::Local, &["local:feature".into()], "deep", &mut filtered);
    assert_eq!(filtered.locals, ["feature/deep/c"]);
}

/// The fixture's window with the branch panels: `main` checked out on row 0, `dev` on row 2, a `feature/` folder.
fn with_branches(
    cx: &mut gpui::TestAppContext,
) -> (gpui::WindowHandle<crate::app::GitVolt>, gpui::VisualTestContext, tokio::runtime::Runtime) {
    let (window, mut cx, rt) = crate::app::tests::with_rows(cx, 5);
    window
        .update(&mut cx, |v, _, cx| {
            let tab = &mut v.tabs[0];
            tab.sidebar_open = true;
            tab.side.sections = sections();
            tab.side.relist(cx);
            cx.notify();
        })
        .unwrap();
    for _ in 0..2 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    (window, cx, rt)
}

fn row_at(key: &str, cx: &mut gpui::VisualTestContext) -> gpui::Point<gpui::Pixels> {
    cx.update(|_, cx| crate::ui::Ui::get(cx).anchor(&format!("side:{key}")).expect("a row").center())
}

fn picks(window: gpui::WindowHandle<crate::app::GitVolt>, cx: &mut gpui::VisualTestContext) -> Vec<String> {
    window.read_with(cx, |v, _| v.tabs[0].side.picks.get(&SectionKind::Local).cloned().unwrap_or_default()).unwrap()
}

#[gpui::test]
fn ctrl_and_shift_clicks_pick_and_a_plain_click_or_esc_clears(cx: &mut gpui::TestAppContext) {
    use gpui::Modifiers;
    let (window, mut cx, _rt) = with_branches(cx);
    let (dev, a, b) = (
        row_at("refs/heads/dev", &mut cx),
        row_at("refs/heads/feature/a", &mut cx),
        row_at("refs/heads/feature/b", &mut cx),
    );
    cx.simulate_click(dev, Modifiers::none());
    let selected = window.read_with(&cx, |v, _| v.tabs[0].selected).unwrap();
    assert_eq!(selected, Some(2), "a plain click selects in the graph, as before");
    cx.simulate_click(b, Modifiers::control());
    assert_eq!(picks(window, &mut cx), ["refs/heads/dev", "refs/heads/feature/b"]);
    assert_eq!(window.read_with(&cx, |v, _| v.tabs[0].selected).unwrap(), Some(2), "a Ctrl+click moves nothing else");
    cx.simulate_click(dev, Modifiers::shift());
    assert_eq!(
        picks(window, &mut cx),
        ["refs/heads/dev", "local:feature", "refs/heads/feature/a", "refs/heads/feature/b"],
        "from the anchor, b"
    );
    cx.simulate_click(dev, Modifiers::none());
    assert!(picks(window, &mut cx).is_empty(), "a plain click clears");
    cx.simulate_click(a, Modifiers::control());
    // The deep folder's row may be below the list's fold here: its click, as the row's handler takes it.
    window
        .update(&mut cx, |v, _, cx| assert!(v.pick_click(SectionKind::Local, 5, Modifiers::control().into(), cx)))
        .unwrap();
    assert_eq!(picks(window, &mut cx), ["refs/heads/dev", "refs/heads/feature/a", "local:feature/deep"]);
    let collapsed = window.read_with(&cx, |v, _| v.tabs[0].side.collapsed.clone()).unwrap();
    assert!(collapsed.is_empty(), "a Ctrl+click on a folder doesn't fold it");
    let picked = window.read_with(&cx, |v, cx| v.side_picked(cx)).unwrap();
    assert_eq!(picked.locals, ["dev", "feature/a", "feature/deep/c"]);
    cx.simulate_keystrokes("escape");
    assert!(picks(window, &mut cx).is_empty(), "Esc clears");
}

#[gpui::test]
fn the_keyboard_extends_toggles_and_delete_opens_the_bulk_delete(cx: &mut gpui::TestAppContext) {
    use gpui::Modifiers;
    let (window, mut cx, _rt) = with_branches(cx);
    let dev = row_at("refs/heads/dev", &mut cx);
    cx.simulate_click(dev, Modifiers::none());
    cx.simulate_keystrokes("shift-down shift-down");
    assert_eq!(picks(window, &mut cx), ["refs/heads/dev", "local:feature", "refs/heads/feature/a"]);
    cx.simulate_keystrokes("shift-up");
    assert_eq!(picks(window, &mut cx), ["refs/heads/dev", "local:feature"]);
    let cursor = window.read_with(&cx, |v, _| v.tabs[0].side.cursor.get(&SectionKind::Local).copied()).unwrap();
    assert_eq!(cursor, Some(2));
    cx.simulate_keystrokes("down down secondary-space");
    assert_eq!(picks(window, &mut cx), ["refs/heads/dev", "local:feature", "refs/heads/feature/b"]);
    cx.simulate_keystrokes("secondary-space");
    assert_eq!(picks(window, &mut cx), ["refs/heads/dev", "local:feature"]);
    window.update(&mut cx, |v, _, _| v.sent.borrow_mut().clear()).unwrap();
    cx.simulate_keystrokes("delete");
    let sent = window.read_with(&cx, |v, _| v.sent.borrow().clone()).unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["method"], "branchDeletePlan");
    assert_eq!(sent[0]["params"]["locals"], json!(["dev", "feature/a", "feature/b", "feature/deep/c"]));
    assert_eq!(sent[0]["params"]["remotes"], json!([]));
}

#[gpui::test]
fn a_picked_rows_menu_is_the_selections_and_a_folders_ends_with_its_bulk_delete(cx: &mut gpui::TestAppContext) {
    use crate::ui::menu::labels;
    use gpui::Modifiers;
    let (window, mut cx, _rt) = with_branches(cx);
    let (dev, a) = (row_at("refs/heads/dev", &mut cx), row_at("refs/heads/feature/a", &mut cx));
    cx.simulate_click(dev, Modifiers::none());
    cx.simulate_click(a, Modifiers::control());
    let (picked, folder, remote) = window
        .update(&mut cx, |v, _, cx| {
            let weak = cx.weak_entity();
            let panel =
                |v: &crate::app::GitVolt, kind| v.tabs[0].side.panels.iter().find(|p| p.kind == kind).cloned().unwrap();
            let local = panel(v, SectionKind::Local);
            let remotes = panel(v, SectionKind::Remote);
            (
                labels(&v.side_row_menu(SectionKind::Local, 3, &local.rows[3], &weak, cx)),
                labels(&v.side_row_menu(SectionKind::Local, 5, &local.rows[5], &weak, cx)),
                labels(&v.side_row_menu(SectionKind::Remote, 0, &remotes.rows[0], &weak, cx)),
            )
        })
        .unwrap();
    assert_eq!(picked, ["Delete 2 branches…"]);
    assert_eq!(folder.last().map(String::as_str), Some("Delete 1 branch…"));
    assert_eq!(remote.last().map(String::as_str), Some("Delete 2 branches…"), "a remote's folder: all its branches");
}

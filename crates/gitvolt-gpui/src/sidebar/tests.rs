use super::model::{
    FlatRow, Panel, PanelSpec, build_panels, by_name, default_recent, divider_targets, layout_panels, resize_pair,
};
use super::state::{side_prefs, write_side_prefs};
use super::view::{fetch_failed_tip, tilde_in};
use super::*;
use serde_json::json;
use std::collections::HashSet;
use std::prelude::v1::test;

#[test]
fn names_sort_without_case_or_accents() {
    let mut names = ["zeta", "Éclair", "eclat", "Alpha"];
    names.sort_by(|a, b| by_name(a, b));
    assert_eq!(names, ["Alpha", "Éclair", "eclat", "zeta"]);
}

#[test]
fn the_home_folder_reads_as_a_tilde_but_on_windows() {
    assert_eq!(tilde_in("/home/ada/repos/quay", Some("/home/ada")), "~/repos/quay");
    assert_eq!(tilde_in("/home/ada", Some("/home/ada/")), "~");
    assert_eq!(tilde_in("/home/adam/quay", Some("/home/ada")), "/home/adam/quay", "a folder that only starts like it");
    assert_eq!(tilde_in(r"C:\Users\ada\quay", Some(r"C:\Users\ada")), r"C:\Users\ada\quay");
    assert_eq!(tilde_in("/srv/quay", None), "/srv/quay");
}

fn sample() -> Vec<Section> {
    sections_of(
        &json!({
            "locals": [
                {"name": "main", "fullName": "refs/heads/main", "target": "a", "isHead": true, "tipTime": 5},
                {"name": "feature/b10", "fullName": "refs/heads/feature/b10", "target": "c", "tipTime": 9},
                {"name": "feature/b1", "fullName": "refs/heads/feature/b1", "target": "b", "tipTime": 1},
                {"name": "dev", "fullName": "refs/heads/dev", "target": "d", "tipTime": 3},
            ],
            "remotes": [{"name": "origin", "branches": [{"name": "origin/main", "fullName": "refs/remotes/origin/main", "target": "a", "tipTime": 2}]}],
            "worktrees": [{"name": "w", "path": "/w", "isCurrent": true, "head": "a"}],
            "stashes": [],
            "tags": [{"name": "v1", "fullName": "refs/tags/v1", "target": "t", "time": 1}],
            "submodules": {},
        }),
        "/w",
        None,
    )
}

fn labels(p: &Panel) -> Vec<String> {
    p.rows
        .iter()
        .map(|r| match r {
            FlatRow::Folder { name, .. } => format!("{name}/"),
            FlatRow::Item { label, .. } => label.clone(),
        })
        .collect()
}

#[test]
fn the_sidebar_marks_the_tabs_own_worktree() {
    let mut v = serde_json::json!({
        "locals": [{ "name": "main", "isHead": true, "checkedOut": "/a", "worktree": null }, { "name": "one", "isHead": false, "checkedOut": "/b", "worktree": "/b" }, { "name": "free", "isHead": false, "checkedOut": null, "worktree": null }],
        "worktrees": [{ "path": "/a", "isCurrent": true }, { "path": "/b", "isCurrent": false }],
    });
    with_active_sidebar(&mut v, "/b");
    assert_eq!(v["locals"][0]["isHead"], false);
    assert_eq!(v["locals"][0]["worktree"], "/a");
    assert_eq!(v["locals"][1]["isHead"], true);
    assert_eq!(v["locals"][1]["worktree"], serde_json::Value::Null);
    assert_eq!(v["locals"][2]["isHead"], false);
    assert_eq!(v["worktrees"][0]["isCurrent"], false);
    assert_eq!(v["worktrees"][1]["isCurrent"], true);
}

#[test]
fn one_list_per_level_folders_and_branches_mixed() {
    let p = build_panels(&sample(), "", &HashSet::new(), &HashSet::new());
    assert_eq!(labels(&p[0]), ["main", "dev", "feature/", "b1", "b10"]);
    assert_eq!(p[0].matched, 4);
    assert_eq!(labels(&p[1]), ["origin/", "main"]);
}

#[test]
fn the_filter_keeps_and_opens_the_parents_of_a_match_and_counts_it() {
    let mut collapsed = HashSet::new();
    collapsed.insert("local:feature".to_string());
    let closed = build_panels(&sample(), "", &HashSet::new(), &collapsed);
    assert_eq!(labels(&closed[0]), ["main", "dev", "feature/"]);
    let p = build_panels(&sample(), "B1", &HashSet::new(), &collapsed);
    assert_eq!(labels(&p[0]), ["feature/", "b1", "b10"], "open while filtering");
    assert_eq!(p[0].matched, 2);
    assert_eq!(p[1].matched, 0);
    assert_eq!(
        build_panels(&sample(), "origin/m", &HashSet::new(), &collapsed)[1].matched,
        1,
        "a remote's name counts"
    );
}

// Web: model.test.ts, "the trunk branches lead their level".
#[test]
fn the_trunk_branches_lead_their_level_production_then_development() {
    let local = |n: &str| json!({"name": n, "fullName": format!("refs/heads/{n}"), "target": "a", "tipTime": 1});
    let remote = |r: &str, n: &str| json!({"name": format!("{r}/{n}"), "fullName": format!("refs/remotes/{r}/{n}"), "target": "r", "tipTime": 1});
    let (locals, fork, origin) = (
        ["backup/old", "feature/login", "dev", "master", "alpha", "production"].map(local),
        ["ci/table", "develop", "main", "backup/main", "production"].map(|n| remote("fork", n)),
        ["a-fix", "production", "trunk"].map(|n| remote("origin", n)),
    );
    let v = json!({
        "locals": locals,
        "remotes": [
            {"name": "fork", "branches": fork},
            {"name": "origin", "defaultBranch": "refs/remotes/origin/production", "branches": origin},
        ],
        "worktrees": [], "stashes": [], "tags": [], "submodules": {},
    });
    let p = build_panels(&sections_of(&v, "/w", None), "", &HashSet::new(), &HashSet::new());
    // Local counts any remote's default branch; a remote only its own. `backup/main` isn't a trunk.
    assert_eq!(labels(&p[0]), ["master", "production", "dev", "alpha", "backup/", "old", "feature/", "login"]);
    assert_eq!(
        labels(&p[1]),
        [
            "fork/",
            "main",
            "develop",
            "backup/",
            "main",
            "ci/",
            "table",
            "production",
            "origin/",
            "production",
            "trunk",
            "a-fix"
        ]
    );
    // Git flow's names count; its develop comes after main even as the default branch.
    let flow_locals = ["alpha", "next", "stable", "main"].map(local);
    let flow = json!({
        "locals": flow_locals,
        "remotes": [{"name": "origin", "defaultBranch": "refs/remotes/origin/next", "branches": []}],
        "gitflow": {"master": "stable", "develop": "next", "feature": "feature/", "release": "release/", "hotfix": "hotfix/", "versionTag": "v"},
        "worktrees": [], "stashes": [], "tags": [], "submodules": {},
    });
    let p = build_panels(&sections_of(&flow, "/w", None), "", &HashSet::new(), &HashSet::new());
    let local = p.iter().find(|p| p.kind == SectionKind::Local).unwrap();
    assert_eq!(labels(local), ["main", "stable", "next", "alpha"]);
    // Newest first keeps its own order.
    let recent = build_panels(&sample(), "", &HashSet::from([SectionKind::Local]), &HashSet::new());
    assert_eq!(labels(&recent[0]), ["feature/b10", "main", "dev", "feature/b1"]);
}

#[test]
fn the_collapsed_panels_and_the_sorts_are_the_profiles_per_repository() {
    let rs =
        json!({"collapsed": ["section:tags", "local:feature"], "sidebarSort": {"tags": "tree", "remote": "recent"}});
    let (collapsed, recent) = side_prefs(&rs);
    assert_eq!(collapsed, HashSet::from(["section:tags".to_string(), "local:feature".to_string()]));
    assert_eq!(recent, HashSet::from([SectionKind::Remote]));
    assert_eq!(side_prefs(&json!({})).1, default_recent(), "Tags start newest first");
    let mut rs = rs;
    write_side_prefs(
        &mut rs,
        &HashSet::from(["local:feature".to_string(), "section:stashes".to_string()]),
        &[(SectionKind::Tags, true)],
    );
    assert_eq!(rs["collapsed"], json!(["local:feature", "section:stashes"]));
    assert_eq!(rs["sidebarSort"], json!({"tags": "recent", "remote": "recent"}));
}

#[test]
fn newest_first_is_flat_and_a_collapsed_panel_has_no_rows() {
    let mut recent = HashSet::new();
    recent.insert(SectionKind::Local);
    recent.insert(SectionKind::Remote);
    let p = build_panels(&sample(), "", &recent, &HashSet::new());
    assert_eq!(labels(&p[0]), ["feature/b10", "main", "dev", "feature/b1"]);
    assert_eq!(labels(&p[1]), ["origin/", "main"]);
    let mut collapsed = HashSet::new();
    collapsed.insert(section_key(SectionKind::Local));
    let c = build_panels(&sample(), "", &HashSet::new(), &collapsed);
    assert!(c[0].rows.is_empty());
    assert_eq!(c[0].matched, 4);
}

#[test]
fn tags_start_newest_first_and_the_tree_nests_them_again() {
    let tag = |name: &str, time: i64| json!({"name": name, "fullName": format!("refs/tags/{name}"), "target": "t", "time": time});
    let v = json!({"locals": [], "remotes": [], "worktrees": [], "stashes": [], "submodules": {}, "tags": [tag("rel/v1", 10), tag("v2", 30), tag("rel/v3", 20)]});
    let s = sections_of(&v, "/w", None);
    let tags = |recent: &HashSet<SectionKind>| {
        build_panels(&s, "", recent, &HashSet::new()).into_iter().find(|p| p.kind == SectionKind::Tags).unwrap()
    };
    assert_eq!(labels(&tags(&default_recent())), ["v2", "rel/v3", "rel/v1"]);
    assert_eq!(labels(&tags(&HashSet::new())), ["rel/", "v1", "v3", "v2"]);
}

fn spec(collapsed: bool, weight: Option<f32>) -> PanelSpec {
    PanelSpec { collapsed, weight }
}

// Web: sidebar/layout.test.ts.
#[test]
fn the_stack_fills_its_height_exactly() {
    let h = layout_panels(600., &[spec(false, None), spec(true, None), spec(false, None)]);
    assert_eq!(h, [287., 26., 287.]);
    let weighted = layout_panels(600., &[spec(false, Some(400.)), spec(false, Some(200.))]);
    assert_eq!(weighted, [400., 200.]);
    let pinned = layout_panels(400., &[spec(false, Some(1000.)), spec(false, Some(10.))]);
    assert_eq!(pinned[1], MIN_PANEL_H);
    assert_eq!(pinned.iter().sum::<f32>(), 400.);
    let tight = layout_panels(100., &[spec(false, None), spec(false, None), spec(false, None)]);
    assert_eq!(tight.iter().sum::<f32>(), 100.);
}

#[test]
fn a_divider_trades_with_the_next_open_panel_within_the_minimums() {
    assert_eq!(
        divider_targets(&[spec(false, None), spec(true, None), spec(false, None), spec(true, None)]),
        [Some(2), None, None, None]
    );
    assert_eq!(resize_pair(200., 200., 30.4), (230., 170.));
    assert_eq!(resize_pair(200., 200., 500.), (400. - MIN_PANEL_H, MIN_PANEL_H));
    assert_eq!(resize_pair(200., 200., -500.), (MIN_PANEL_H, 400. - MIN_PANEL_H));
}

#[test]
fn a_stash_says_its_message_and_dims_its_branch() {
    assert_eq!(stash_label("WIP on main: 5df155c Merge"), ("5df155c Merge".to_string(), Some("main".to_string())));
    assert_eq!(stash_label("On dev: my work"), ("my work".to_string(), Some("dev".to_string())));
    assert_eq!(stash_label("plain"), ("plain".to_string(), None));
}

#[gpui::test]
fn the_sidebars_edge_takes_the_arrows_home_end_and_enter(cx: &mut gpui::TestAppContext) {
    use gpui::{Keystroke, VisualTestContext};
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 0);
    let key = |k: &'static str, cx: &mut VisualTestContext| {
        let k = Keystroke::parse(k).unwrap();
        window.update(cx, move |v, _, cx| v.edge_key(Edge::Sidebar, &k, cx)).unwrap()
    };
    let width = |cx: &mut VisualTestContext| window.read_with(cx, |v, _| v.sidebar_w).unwrap();
    window.update(&mut cx, |v, _, _| v.sidebar_w = 400.).unwrap();
    assert!(key("left", &mut cx));
    assert_eq!(width(&mut cx), 384.);
    key("right", &mut cx);
    key("right", &mut cx);
    assert_eq!(width(&mut cx), 416.);
    key("home", &mut cx);
    assert_eq!(width(&mut cx), MIN_W);
    key("end", &mut cx);
    assert_eq!(width(&mut cx), MAX_W);
    key("enter", &mut cx);
    assert_eq!(width(&mut cx), DEFAULT_SIDEBAR_W);
    assert!(!key("ctrl-left", &mut cx), "a chord isn't the edge's");
    // The details panel's grows to the left.
    window
        .update(&mut cx, |v, _, cx| {
            v.details_w = 400.;
            v.edge_key(Edge::Details, &Keystroke::parse("left").unwrap(), cx);
            assert_eq!(v.details_w, 416.);
            // Its widest leaves the centre 320 px of what's right of the sidebar.
            v.details_room = 800.;
            v.edge_key(Edge::Details, &Keystroke::parse("end").unwrap(), cx);
            assert_eq!(v.details_w, 480.);
        })
        .unwrap();
}

#[gpui::test]
fn a_press_on_the_edge_gives_it_the_keyboard_and_a_press_elsewhere_takes_it_back(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, point, px};
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 3);
    cx.run_until_parked();
    let width = window.read_with(&cx, |v, _| v.sidebar_w).unwrap();
    cx.simulate_click(point(px(width + 1.), px(400.)), Modifiers::none());
    cx.simulate_keystrokes("left");
    assert_eq!(window.read_with(&cx, |v, _| v.sidebar_w).unwrap(), width - 16.);
    cx.simulate_click(point(px(width + 300.), px(400.)), Modifiers::none());
    cx.simulate_keystrokes("left");
    assert_eq!(window.read_with(&cx, |v, _| v.sidebar_w).unwrap(), width - 16., "the graph's now");
}

#[test]
fn a_page_is_the_rows_the_list_shows_less_one() {
    assert_eq!(super::actions::page_rows(240.), 9);
    assert_eq!(super::actions::page_rows(250.), 9);
    assert_eq!(super::actions::page_rows(0.), 9, "not laid out yet: the web's 240 px");
    assert_eq!(super::actions::page_rows(30.), 1);
}

/// The fixture's window with a sidebar: `main` checked out on row 0, `dev` on row 2, and a submodule.
fn with_sidebar(
    cx: &mut gpui::TestAppContext,
) -> (gpui::WindowHandle<crate::app::GitVolt>, gpui::VisualTestContext, tokio::runtime::Runtime) {
    let (window, mut cx, rt) = crate::app::tests::with_rows(cx, 5);
    window
        .update(&mut cx, |v, _, cx| {
            let tab = &mut v.tabs[0];
            tab.sidebar_open = true;
            tab.side.sections = sections_of(
                &json!({
                    "locals": [
                        {"name": "main", "fullName": "refs/heads/main", "target": format!("{:040}", 0), "isHead": true, "tipTime": 5},
                        {"name": "dev", "fullName": "refs/heads/dev", "target": format!("{:040}", 2), "tipTime": 3},
                    ],
                    "remotes": [], "worktrees": [], "stashes": [], "tags": [],
                    "submodules": {"/w": [{"path": "lib/vendored", "name": "lib/vendored", "recorded": "a1", "status": "newCommits"}]},
                }),
                "/w",
                None,
            );
            tab.side.relist(cx);
            cx.notify();
        })
        .unwrap();
    // The lists take their rows' height on the frame after.
    for _ in 0..2 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    (window, cx, rt)
}

fn row_at(key: &str, cx: &mut gpui::VisualTestContext) -> gpui::Point<gpui::Pixels> {
    cx.update(|_, cx| {
        let ui = crate::ui::Ui::get(cx);
        ui.anchor(&format!("side:{key}"))
            .unwrap_or_else(|| panic!("{key}: {:?}", ui.all_anchors().iter().map(|a| a.0.clone()).collect::<Vec<_>>()))
            .center()
    })
}

/// While a divider's dragged, the rows the pointer crosses, in its sections or another, show no card: the drag holds the
/// pointer, as the web's pointer capture. Released, a row's card comes back.
#[gpui::test]
fn a_dividers_drag_opens_no_card_under_the_pointer(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, MouseButton, point, px};
    let (window, mut cx, _rt) = with_sidebar(cx);
    let first = window.read_with(&cx, |v, _| v.tabs[0].side.panels[0].kind).unwrap();
    assert_eq!(first, SectionKind::Local);
    let divider = cx.debug_bounds("side-divider-0").expect("the branches' divider").center();
    let (dev, sub) = (row_at("refs/heads/dev", &mut cx), row_at("submodule:lib/vendored", &mut cx));
    let card = |cx: &mut gpui::VisualTestContext| {
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        cx.update(|_, cx| crate::ui::Ui::get(cx).tips.text().map(|t| t.to_string()))
    };
    cx.simulate_mouse_down(divider, MouseButton::Left, Modifiers::none());
    for at in [dev, sub, point(dev.x + px(4.), dev.y)] {
        cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        assert_eq!(card(&mut cx), None, "{at:?}");
    }
    cx.simulate_mouse_up(dev, MouseButton::Left, Modifiers::none());
    let sub = row_at("submodule:lib/vendored", &mut cx);
    cx.simulate_mouse_move(sub, None, Modifiers::none());
    assert_eq!(card(&mut cx).as_deref(), Some("side:submodule:lib/vendored"), "released: a row's card");
}

#[gpui::test]
fn alt_click_hides_without_selecting_and_a_submodule_click_only_selects(cx: &mut gpui::TestAppContext) {
    use gpui::Modifiers;
    let (window, mut cx, _rt) = with_sidebar(cx);
    let selected = |cx: &mut gpui::VisualTestContext| window.read_with(cx, |v, _| v.tabs[0].selected).unwrap();
    let dev = row_at("refs/heads/dev", &mut cx);
    cx.simulate_click(dev, Modifiers::alt());
    assert_eq!(selected(&mut cx), None, "Alt+click doesn't select");
    cx.simulate_click(dev, Modifiers::none());
    assert_eq!(selected(&mut cx), Some(2));
    let sub = row_at("submodule:lib/vendored", &mut cx);
    cx.simulate_click(sub, Modifiers::none());
    assert_eq!(cx.update(|_, cx| crate::ui::toast::message(cx)), None, "no \"Not in the loaded history\"");
    let keys = window.read_with(&cx, |v, _| (v.tabs[0].side.keys, v.tabs[0].selected)).unwrap();
    assert_eq!(keys, (Some(SectionKind::Submodules), Some(2)), "selected in the sidebar, the graph as it was");
}

#[gpui::test]
fn the_menu_key_and_shift_f10_open_the_active_rows_menu_under_it(cx: &mut gpui::TestAppContext) {
    use gpui::Modifiers;
    let (window, mut cx, _rt) = with_sidebar(cx);
    let dev = row_at("refs/heads/dev", &mut cx);
    cx.simulate_click(dev, Modifiers::none());
    for key in ["shift-f10", "menu"] {
        cx.simulate_keystrokes(key);
        assert!(cx.update(|_, cx| crate::ui::menu::is_target("refs/heads/dev", cx)), "{key}: the row's menu");
        let at = cx.update(|_, cx| crate::ui::menu::last_origin(cx));
        let row = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor("side:refs/heads/dev").unwrap());
        assert!(
            at.y >= row.bottom() - gpui::px(1.) && at.x <= row.left() + gpui::px(1.),
            "{key}: under the row, {at:?}"
        );
        cx.simulate_keystrokes("escape");
        assert!(!cx.update(|_, cx| crate::ui::menu::is_open(cx)));
    }
    cx.simulate_keystrokes("ctrl-shift-f10");
    assert!(!cx.update(|_, cx| crate::ui::menu::is_open(cx)), "a chord isn't the menu key");
    let _ = window;
}

/// H on a branch's row is its eye: it hides it (the profile's picks change), and the keyboard stays in the sidebar.
#[gpui::test]
fn h_on_a_row_hides_its_branch_as_the_eye_does(cx: &mut gpui::TestAppContext) {
    use gpui::Modifiers;
    let (window, mut cx, _rt) = with_sidebar(cx);
    window.update(&mut cx, |v, _, _| v.profile = json!({})).unwrap();
    let dev = row_at("refs/heads/dev", &mut cx);
    cx.simulate_click(dev, Modifiers::none());
    let picks = |cx: &mut gpui::VisualTestContext| window.read_with(cx, |v, _| v.profile["repos"].clone()).unwrap();
    let before = picks(&mut cx);
    cx.simulate_keystrokes("h");
    assert_ne!(picks(&mut cx), before, "hidden");
    let keys = window.read_with(&cx, |v, _| v.tabs[0].side.keys).unwrap();
    assert_eq!(keys, Some(SectionKind::Local));
}

#[gpui::test]
fn the_arrows_and_page_keys_move_the_sidebars_row_not_the_graphs(cx: &mut gpui::TestAppContext) {
    use gpui::Modifiers;
    let (window, mut cx, _rt) = with_sidebar(cx);
    let main = row_at("refs/heads/main", &mut cx);
    cx.simulate_click(main, Modifiers::none());
    let at = |cx: &mut gpui::VisualTestContext| {
        window
            .read_with(cx, |v, _| (v.tabs[0].side.cursor.get(&SectionKind::Local).copied(), v.tabs[0].selected))
            .unwrap()
    };
    assert_eq!(at(&mut cx), (Some(0), Some(0)));
    cx.simulate_keystrokes("down");
    assert_eq!(at(&mut cx), (Some(1), Some(0)));
    cx.simulate_keystrokes("pageup");
    assert_eq!(at(&mut cx), (Some(0), Some(0)));
    cx.simulate_keystrokes("pagedown");
    assert_eq!(at(&mut cx), (Some(1), Some(0)), "the panel's last row");
    // A click in the graph takes the keyboard back.
    cx.simulate_click(gpui::point(gpui::px(1100.), gpui::px(500.)), Modifiers::none());
    let before = at(&mut cx);
    cx.simulate_keystrokes("down");
    assert_eq!(at(&mut cx).0, before.0, "the sidebar's row stays");
    assert_ne!(at(&mut cx).1, before.1, "the graph's moves");
}

#[gpui::test]
fn a_tags_push_skips_the_remotes_that_have_it_and_a_remotes_rows_read_its_url(cx: &mut gpui::TestAppContext) {
    use crate::ui::menu::{MenuRow, action};
    use gitvolt_graph::{HostKind, TagRemoteLabel, TagRemoteState};
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 2);
    let on = |remote: &str, state, commit: Option<String>| TagRemoteLabel {
        remote: remote.into(),
        host: None,
        host_kind: HostKind::Generic,
        state,
        commit,
    };
    let sha = format!("{:040}", 1);
    let (tag, remote) = window
        .update(&mut cx, |v, _, cx| {
            let tab = &mut v.tabs[0];
            let groups = json!([{ "name": "backup", "branches": [] }, { "name": "origin", "branches": [] }, { "name": "up", "branches": [] }]);
            tab.sidebar = std::rc::Rc::new(json!({ "remotes": groups }));
            tab.info = json!({ "remotes": [{ "name": "origin", "url": "https://git.example.com/quay.git" }] });
            let g = std::rc::Rc::get_mut(tab.graph.as_mut().unwrap()).unwrap();
            g.rows[1].chips = vec![crate::model::Chip {
                name: "v2.4.0".into(),
                tag: true,
                tag_remotes: Some(
                    vec![
                        on("origin", TagRemoteState::Same, None),
                        on("up", TagRemoteState::Other, Some("c".repeat(40))),
                        on("backup", TagRemoteState::Missing, None),
                    ]
                    .into(),
                ),
                ..Default::default()
            }];
            let weak = cx.weak_entity();
            (v.tag_rows("v2.4.0", Some(&sha), false, &weak), v.remote_rows("up", &weak))
        })
        .unwrap();
    // origin has it at this commit: no row; up has another one, which it says.
    let rows = tag
        .iter()
        .find_map(|r| match r {
            MenuRow::Submenu { id, rows, .. } if id.as_ref() == "tag.push" => Some(rows.clone()),
            _ => None,
        })
        .expect("a Push submenu");
    assert_eq!(crate::ui::menu::labels(&rows), ["backup", "up"]);
    assert_eq!(
        action(&rows, "tag.push.up").unwrap().tooltip.as_ref(),
        "up has another v2.4.0 (at cccccc): it refuses the push"
    );
    // Delete ▸ Remote: origin, which may have it (backup doesn't).
    let delete = action(&tag, "tag.delete").unwrap();
    assert!(
        delete.variants.iter().any(|v| v.tooltip.as_ref() == "Delete v2.4.0 from origin (a push: can't be undone)")
    );
    // up's URL isn't in the tab's info: Copy URL waits for it.
    let copy = action(&remote, "sidebar.copyUrl").unwrap();
    assert_eq!(copy.disabled.as_deref(), Some("Not loaded yet"));
    assert!(
        action(&remote, "sidebar.removeRemote").unwrap().tooltip.contains("lose their upstream (you can undo this)")
    );
}

#[test]
fn a_failed_fetchs_tooltip_says_why_and_when() {
    assert_eq!(
        fetch_failed_tip("couldn't reach git.example.com", 0, 3. * 3600.),
        "Last fetch failed: couldn't reach git.example.com (3 hours ago)"
    );
}

#[gpui::test]
fn a_submodules_and_a_commits_menus_have_the_webs_copy_and_worktree_rows(cx: &mut gpui::TestAppContext) {
    use crate::ui::menu::{MenuRow, action, labels};
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 3);
    let (sub, commit) = window
        .update(&mut cx, |v, _, cx| {
            let tab = &mut v.tabs[0];
            tab.sidebar = std::rc::Rc::new(json!({
                "locals": [{"name": "side", "fullName": "refs/heads/side", "target": format!("{:040}", 1), "checkedOut": "/r/w-side"}],
                "worktrees": [{"path": "/r/w-side", "locked": true}],
            }));
            let g = std::rc::Rc::get_mut(tab.graph.as_mut().unwrap()).unwrap();
            g.worktrees = vec![
                gitvolt_graph::GraphWorktree {
                    path: "/r/w".into(),
                    branch: None,
                    head: None,
                    is_main: true,
                    locked: false,
                    in_progress: None,
                },
                gitvolt_graph::GraphWorktree {
                    path: "/r/w-side".into(),
                    branch: Some("refs/heads/side".into()),
                    head: None,
                    is_main: false,
                    locked: true,
                    in_progress: None,
                },
            ];
            g.rows[1].chips = vec![
                crate::model::Chip { name: "side".into(), local: true, worktree: Some("/r/w-side".into()), ..Default::default() },
                crate::model::Chip {
                    name: "origin/feat".into(),
                    remote: true,
                    remotes: vec![("origin".into(), "refs/remotes/origin/feat".into())],
                    ..Default::default()
                },
            ];
            let weak = cx.weak_entity();
            let sub = v.sidebar_submodule_rows(
                "lib/vendored",
                "newCommits",
                Some("https://git.example.com/vendored.git"),
                &"a1".repeat(20),
                &weak,
            );
            (sub, v.commit_rows(1, None, &weak))
        })
        .unwrap();
    let flat = |rows: &[MenuRow]| -> Vec<MenuRow> {
        rows.iter()
            .flat_map(|r| match r {
                MenuRow::Submenu { rows, .. } => rows.to_vec(),
                r => vec![r.clone()],
            })
            .collect()
    };
    assert_eq!(
        action(&sub, "sidebar.copyUrl").unwrap().tooltip.as_ref(),
        "Copy the submodule's URL (https://git.example.com/vendored.git)"
    );
    assert!(action(&sub, "sidebar.copySha").is_some());
    // Create worktree from ▸: not `side`, which a worktree has; a new tracking branch for origin/feat; a new branch here.
    let worktree = commit
        .iter()
        .find_map(|r| match r {
            MenuRow::Submenu { id, rows, .. } if id.as_ref() == "branch.createWorktree" => Some(rows.clone()),
            _ => None,
        })
        .expect("Create worktree from");
    assert_eq!(labels(&worktree), ["origin/feat", "New branch here…"]);
    assert_eq!(
        action(&worktree, "wt:refs/remotes/origin/feat").unwrap().tooltip.as_ref(),
        "A worktree on a new feat tracking origin/feat"
    );
    assert_eq!(
        action(&worktree, "wt:new").unwrap().tooltip.as_ref(),
        format!("A worktree on a new branch at {}", &format!("{:040}", 1)[..7])
    );
    // `side`'s own menu: Delete with its worktree, greyed while that worktree is locked.
    let side = window
        .update(&mut cx, |v, _, cx| {
            let chip = v.tabs[0].graph.as_ref().unwrap().rows[1].chips[0].clone();
            v.commit_rows(1, Some(&chip), &cx.weak_entity())
        })
        .unwrap();
    let row = flat(&side).into_iter().find_map(|r| match r {
        MenuRow::Action(a) if a.id.as_ref() == "branch.removeWorktree" => Some(a),
        _ => None,
    });
    let row = row.expect("Delete with its worktree");
    assert_eq!(row.label.as_ref(), "Delete with its worktree");
    assert_eq!(row.tooltip.as_ref(), "Remove ../w-side, then delete side (you can undo deleting the branch)");
    assert_eq!(row.disabled.as_deref(), Some("../w-side is locked: unlock it first"));
}

#[gpui::test]
fn a_file_a_commit_deleted_offers_delete_rather_than_restore(cx: &mut gpui::TestAppContext) {
    use crate::details::{FileChange, Origin};
    use crate::ui::menu::action;
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
    let sha = "c".repeat(40);
    let file = |status: char, new: serde_json::Value| FileChange {
        path: "docs/ferry.md".into(),
        old_path: None,
        status,
        additions: None,
        deletions: None,
        old: json!({"kind": "atCommit"}),
        new,
        origin: Origin::Commit { id: sha.clone() },
        conflict: None,
        submodule: None,
    };
    let (gone, kept) = window
        .update(&mut cx, |v, _, cx| {
            let weak = cx.weak_entity();
            (
                v.file_rows(&file('D', json!({"kind": "absent"})), &weak),
                v.file_rows(&file('M', json!({"kind": "atCommit"})), &weak),
            )
        })
        .unwrap();
    let gone = action(&gone, "file.restore").unwrap();
    assert_eq!(gone.label.as_ref(), "Delete docs/ferry.md");
    assert_eq!(
        gone.tooltip.as_ref(),
        "docs/ferry.md isn't in cccccc: delete it from the working tree (you can undo this)"
    );
    let kept = action(&kept, "file.restore").unwrap();
    assert_eq!(kept.label.as_ref(), "Restore from this commit");
    assert_eq!(
        kept.tooltip.as_ref(),
        "Write docs/ferry.md as it is in cccccc into the working tree, unstaged (you can undo this)"
    );
}

#[gpui::test]
fn a_compares_file_restores_and_starts_its_history_at_the_compares_ends(cx: &mut gpui::TestAppContext) {
    use crate::details::{FileChange, Origin};
    use crate::selection::{Compare, CompareTo};
    use crate::ui::menu::action;
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
    let (from, to) = ("a".repeat(40), "b".repeat(40));
    let file = |status: char, old: serde_json::Value, new: serde_json::Value| FileChange {
        path: "docs/ferry.md".into(),
        old_path: None,
        status,
        additions: None,
        deletions: None,
        old,
        new,
        origin: Origin::Commit { id: String::new() },
        conflict: None,
        submodule: None,
    };
    let at = json!({"kind": "atCommit"});
    window
        .update(&mut cx, |v, _, cx| {
            let weak = cx.weak_entity();
            v.tabs[0].compare = Some(Compare { from: from.clone(), to: CompareTo::Commit(to.clone()) });
            let rows = v.file_rows(&file('M', at.clone(), at.clone()), &weak);
            let restore = action(&rows, "file.restore").expect("Restore from the compare's to");
            assert!(restore.tooltip.contains("bbbbbb"));
            let start = crate::history::start_of(&v.tabs[0], &file('M', at.clone(), at.clone())).unwrap();
            assert_eq!(start.rev.as_deref(), Some(to.as_str()));
            let gone = crate::history::start_of(&v.tabs[0], &file('D', at.clone(), json!({"kind": "absent"}))).unwrap();
            assert_eq!(gone.rev.as_deref(), Some(from.as_str()), "a deleted file's, at the compare's from");
            // Against the working tree: from the compare's from, a rename not at all.
            v.tabs[0].compare = Some(Compare { from: from.clone(), to: CompareTo::Worktree("/w".into()) });
            let rows = v.file_rows(&file('A', json!({"kind": "absent"}), at.clone()), &weak);
            let delete = action(&rows, "file.restore").expect("Delete: it isn't in from");
            assert_eq!(delete.label.as_ref(), "Delete docs/ferry.md");
            assert!(action(&v.file_rows(&file('R', at.clone(), at.clone()), &weak), "file.restore").is_none());
            let start = crate::history::start_of(&v.tabs[0], &file('M', at.clone(), at.clone())).unwrap();
            assert_eq!((start.rev, start.worktree.as_str()), (None, "/w"));
        })
        .unwrap();
}

#[gpui::test]
fn a_press_on_a_menu_leaves_the_keyboard_where_it_was_opened_from(cx: &mut gpui::TestAppContext) {
    use crate::ui::menu::MenuRow;
    use gpui::{Modifiers, point, px};
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 3);
    cx.run_until_parked();
    window
        .update(&mut cx, |v, window, cx| {
            v.tabs[0].side.keys = Some(SectionKind::Local);
            let rows = vec![MenuRow::action("t.row", "A row", "x", "Off", |_, _| {}).disabled("Off")];
            crate::ui::menu::open_context(rows, point(px(600.), px(400.)), window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.update(|_, cx| crate::ui::menu::is_open(cx)));
    cx.simulate_click(point(px(630.), px(412.)), Modifiers::none());
    window.read_with(&cx, |v, _| assert_eq!(v.tabs[0].side.keys, Some(SectionKind::Local))).unwrap();
}

#[gpui::test]
fn a_double_click_on_a_branch_checked_out_elsewhere_goes_to_its_worktree(cx: &mut gpui::TestAppContext) {
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
    window
        .update(&mut cx, |v, _, cx| {
            let sidebar = json!({
                "locals": [
                    { "name": "main", "fullName": "refs/heads/main", "target": format!("{:040}", 0), "isHead": true, "checkedOut": "/r/w" },
                    { "name": "side", "fullName": "refs/heads/side", "target": format!("{:040}", 0), "checkedOut": "/r/w-side", "worktree": "/r/w-side" },
                ],
                "worktrees": [{ "path": "/r/w", "isCurrent": true }, { "path": "/r/w-side", "isCurrent": false }],
            });
            v.tabs[0].worktree = "/r/w".into();
            v.tabs[0].sidebar = std::rc::Rc::new(sidebar.clone());
            let item = super::model::sections_of(&sidebar, "/r/w", None)
                .into_iter()
                .flat_map(|s| s.items)
                .find(|i| i.name == "side")
                .unwrap();
            v.side_double_click(&item, cx);
            assert_eq!(v.tabs[0].worktree, "/r/w-side", "the tab's worktree is now the branch's, not a refused checkout");
        })
        .unwrap();
}

#[gpui::test]
fn a_folder_reads_as_hidden_while_all_under_it_are_and_again_after_a_relist(cx: &mut gpui::TestAppContext) {
    let (window, mut cx, _rt) = with_sidebar(cx);
    let read = |hidden: &[&str], v: &mut crate::app::GitVolt, cx: &mut gpui::Context<crate::app::GitVolt>| {
        let branches: Vec<_> = ["team/a", "team/b", "solo"]
            .iter()
            .map(|n| json!({ "name": n, "state": if hidden.contains(n) { "hidden" } else { "shown" } }))
            .collect();
        let locals: Vec<_> = ["team/a", "team/b", "solo"]
            .iter()
            .map(|n| json!({ "name": n, "fullName": format!("refs/heads/{n}"), "target": format!("{:040}", 1) }))
            .collect();
        let payload = json!({ "locals": locals, "remotes": [], "worktrees": [], "stashes": [], "tags": [] });
        let tab = &mut v.tabs[0];
        tab.side.sections = sections_of(&payload, "/w", Some(&json!({ "branches": branches })));
        tab.side.relist(cx);
        let local = tab.side.panels.iter().find(|p| p.kind == SectionKind::Local).expect("a Local panel");
        let folders: Vec<(String, String)> = local
            .rows
            .iter()
            .filter_map(|r| match r {
                FlatRow::Folder { key, .. } => Some((key.clone(), "team/".to_string())),
                _ => None,
            })
            .collect();
        v.hidden_folders(SectionKind::Local, folders.iter().map(|(k, f)| (k.as_str(), f.clone()))).len()
    };
    window
        .update(&mut cx, |v, _, cx| {
            assert_eq!(read(&["team/a"], v, cx), 0, "one of two hidden: the folder isn't");
            assert_eq!(
                read(&["team/a", "team/b"], v, cx),
                1,
                "both are: the folder too, once the sections are read again"
            );
            assert_eq!(read(&["team/b"], v, cx), 0, "and back");
        })
        .unwrap();
}

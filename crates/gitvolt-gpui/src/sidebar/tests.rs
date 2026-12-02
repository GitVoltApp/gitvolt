use super::model::{
    FlatRow, Panel, PanelSpec, build_panels, default_recent, divider_targets, layout_panels, resize_pair,
};
use super::state::{side_prefs, write_side_prefs};
use super::view::tilde_in;
use super::*;
use serde_json::json;
use std::collections::HashSet;
use std::prelude::v1::test;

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

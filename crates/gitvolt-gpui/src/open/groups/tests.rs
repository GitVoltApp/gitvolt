use super::*;
use crate::app::GitVolt;
use crate::app::tests::with_rows;
use crate::open::OpenView;
use crate::open::view::stop;
use crate::ui::menu;
use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, WindowHandle};
use std::prelude::v1::test;

fn repo(name: &str) -> GroupedRepo {
    GroupedRepo { path: format!("/r/{name}"), name: name.into() }
}

fn group(id: &str, parent: Option<&str>, repos: &[&str]) -> RepoGroup {
    RepoGroup {
        id: id.into(),
        name: id.into(),
        color: "blue".into(),
        parent: parent.map(Into::into),
        repos: repos.iter().map(|r| repo(r)).collect(),
    }
}

/// Every group open.
fn profile(groups: &[RepoGroup]) -> Value {
    let mut p = json!({ "id": "p", "recent": [], "repoGroups": groups });
    set_all_open(&mut p, true);
    p
}

fn sample() -> Value {
    profile(&[
        group("work", None, &["zephyr", "Atlas"]),
        group("home", None, &["atlas-notes"]),
        group("api", Some("work"), &["harbor"]),
        group("v2", Some("api"), &["harbor", "Atlas"]),
    ])
}

/// The tree as drawn: a dot a level, `+`/`-` for a closed or open group with its count.
fn drawn(p: &Value, filter: &str) -> Vec<String> {
    group_rows(&groups_of(p), &open_groups_of(p), filter)
        .iter()
        .map(|r| {
            let dots = ".".repeat(r.depth() - 1);
            match r {
                GroupRow::Group { group, open, opens, .. } => {
                    format!("{dots}{}{} {}", if *open { '-' } else { '+' }, group.name, repo_count(opens))
                }
                GroupRow::Repo { repo, .. } => format!("{dots}{}", repo.name),
            }
        })
        .collect()
}

#[test]
fn groups_come_before_repositories_and_one_in_several_has_a_row_in_each_and_counts_once() {
    let all = [
        "-home 1",
        ".atlas-notes",
        "-work 3",
        ".-api 2",
        "..-v2 2",
        "...Atlas",
        "...harbor",
        "..harbor",
        ".Atlas",
        ".zephyr",
    ];
    assert_eq!(drawn(&sample(), ""), all);
    let p = sample();
    let groups = groups_of(&p);
    let keys: HashSet<String> =
        group_rows(&groups, &open_groups_of(&p), "").iter().map(|r| r.key().to_string()).collect();
    assert_eq!(keys.len(), all.len(), "each row has its own key");
}

#[test]
fn a_group_opens_as_itself_then_those_under_it_each_repository_in_the_first_that_has_it() {
    let mut p = sample();
    set_all_open(&mut p, false);
    let groups = groups_of(&p);
    let opens = |id: &str| {
        let named = |(g, repos): GroupToOpen| {
            format!("{}: {}", g.id, repos.iter().map(|r| r.name.as_str()).collect::<Vec<_>>().join(" "))
        };
        groups_to_open(&groups, id).into_iter().map(named).collect::<Vec<_>>()
    };
    assert_eq!(opens("work"), ["work: Atlas zephyr", "api: harbor"], "v2 has none left");
    assert_eq!(opens("api"), ["api: harbor", "v2: Atlas"]);
    assert_eq!(opens("home"), ["home: atlas-notes"]);
    assert!(opens("gone").is_empty());
}

#[test]
fn a_closed_group_hides_whats_under_it_which_stays_as_it_was_and_all_fold_at_once() {
    let mut p = sample();
    set_group_open(&mut p, "v2", false);
    set_group_open(&mut p, "work", false);
    assert_eq!(drawn(&p, ""), ["-home 1", ".atlas-notes", "+work 3"]);
    set_group_open(&mut p, "work", true);
    assert_eq!(drawn(&p, "")[2..], ["-work 3", ".-api 2", "..+v2 2", "..harbor", ".Atlas", ".zephyr"]);
    set_all_open(&mut p, false);
    assert_eq!(drawn(&p, ""), ["+home 1", "+work 3"]);
    set_all_open(&mut p, true);
    assert_eq!(drawn(&p, ""), drawn(&sample(), ""));
}

#[test]
fn a_filter_opens_the_way_to_a_match_whatever_is_collapsed() {
    let mut p = sample();
    set_all_open(&mut p, false);
    assert_eq!(drawn(&p, " HARB "), ["-work 3", ".-api 2", "..-v2 2", "...harbor", "..harbor"]);
    assert_eq!(drawn(&p, "home"), ["-home 1", ".atlas-notes"], "a group found by name shows all it has");
    assert!(drawn(&p, "nothing").is_empty());
    assert!(open_groups_of(&p).is_empty(), "as they were");
}

#[test]
fn a_new_group_takes_a_free_colour_and_opens_the_one_it_goes_in() {
    let mut p = profile(&[group("work", None, &[])]);
    set_all_open(&mut p, false);
    add_group(&mut p, "new".into(), "  Tools ", Some("work"), Some(repo("harbor")));
    assert_eq!(drawn(&p, ""), ["-work 1", ".-Tools 1", "..harbor"]);
    let groups = groups_of(&p);
    assert_eq!((groups[1].name.as_str(), groups[1].color.as_str()), ("Tools", "purple"));
    assert_eq!(groups[1].repos, [repo("harbor")]);
}

#[test]
fn a_repository_joins_and_leaves_one_group_its_others_untouched() {
    let mut p = sample();
    let of = |p: &Value| -> Vec<String> {
        groups_of(p).iter().filter(|g| has_repo(g, "/r/harbor")).map(|g| g.id.clone()).collect()
    };
    set_repo_in_group(&mut p, "home", &repo("harbor"), true);
    set_repo_in_group(&mut p, "home", &repo("harbor"), true);
    assert_eq!(of(&p), ["home", "api", "v2"]);
    assert_eq!(groups_of(&p)[1].repos.len(), 2, "joining twice changes nothing");
    set_repo_in_group(&mut p, "api", &repo("harbor"), false);
    assert_eq!(of(&p), ["home", "v2"]);
}

#[test]
fn a_group_moves_and_goes_with_those_in_it_and_never_into_itself() {
    let mut p = sample();
    move_group(&mut p, "api", Some("home".into()));
    assert_eq!(group_path(&groups_of(&p), "v2"), "home / api / v2");
    move_group(&mut p, "api", None);
    let order: Vec<String> = groups_in_order(&groups_of(&p)).iter().map(|g| g.id.clone()).collect();
    assert_eq!(order, ["api", "v2", "home", "work"]);

    let mut p = sample();
    move_group(&mut p, "work", Some("v2".into()));
    move_group(&mut p, "work", Some("work".into()));
    assert_eq!(p, sample());
    delete_group(&mut p, "work");
    assert_eq!(groups_of(&p).iter().map(|g| g.id.as_str()).collect::<Vec<_>>(), ["home"]);
}

/// The Open tab over `profile`, wide enough for three columns.
fn open(
    cx: &mut TestAppContext,
    profile: Value,
) -> (WindowHandle<GitVolt>, VisualTestContext, tokio::runtime::Runtime, u32) {
    let (window, mut cx, rt) = with_rows(cx, 0);
    let id = window
        .update(&mut cx, |v, _, cx| {
            v.profile = profile;
            v.open_view = OpenView::Groups;
            v.open_blank_tab(cx)
        })
        .unwrap();
    // A picker's Enter goes to the active window.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (window, cx, rt, id)
}

fn tree(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) -> Vec<String> {
    window.read_with(cx, |v, _| drawn(&v.profile, "")).unwrap()
}

/// Presses the middle of what's anchored at `key`.
fn press(cx: &mut VisualTestContext, key: &str, button: MouseButton) {
    cx.run_until_parked();
    let at = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor(key)).unwrap_or_else(|| panic!("{key} is drawn")).center();
    cx.simulate_mouse_down(at, button, Modifiers::none());
    cx.simulate_mouse_up(at, button, Modifiers::none());
    cx.run_until_parked();
}

fn pick(cx: &mut VisualTestContext, label: &str) {
    let at = cx.update(|_, cx| menu::row_point(label, cx)).unwrap_or_else(|| panic!("{label} is in the menu"));
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

#[gpui::test]
fn a_click_folds_a_group_and_the_buttons_fold_them_all(cx: &mut TestAppContext) {
    let (window, mut cx, _rt, _) = open(cx, sample());
    let folded =
        |cx: &mut VisualTestContext| tree(&window, cx).into_iter().filter(|r| r.contains('+')).collect::<Vec<_>>();
    press(&mut cx, "open-group-row:api", MouseButton::Left);
    assert_eq!(folded(&mut cx), [".+api 2"]);
    press(&mut cx, "open-group-row:api", MouseButton::Left);
    press(&mut cx, "open-group-row:home", MouseButton::Left);
    assert_eq!(folded(&mut cx), ["+home 1"]);
    press(&mut cx, "open-expand-groups", MouseButton::Left);
    assert!(folded(&mut cx).is_empty());
    press(&mut cx, "open-group-row:home", MouseButton::Left);
    press(&mut cx, "open-collapse-groups", MouseButton::Left);
    assert_eq!(tree(&window, &mut cx), ["+home 1", "+work 3"]);
}

#[gpui::test]
fn repositories_and_groups_are_the_pages_tabs_and_the_next_opens_on_the_last_chosen(cx: &mut TestAppContext) {
    let (window, mut cx, _rt, id) = open(cx, sample());
    let on_groups = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        window.read_with(cx, |v, _| v.open_tab(v.tabs[v.active].id).unwrap().view == OpenView::Groups).unwrap()
    };
    assert!(on_groups(&mut cx));
    press(&mut cx, "open-view-repositories", MouseButton::Left);
    assert!(!on_groups(&mut cx));
    // Enter on a tab, as a click.
    window
        .update(&mut cx, |v, window, cx| {
            stop(&mut v.open_tab_mut(id).unwrap().focus, "open-view-groups".into(), cx).focus(window, cx);
        })
        .unwrap();
    cx.simulate_keystrokes("enter");
    assert!(on_groups(&mut cx));
    let mut next = |show: fn(&mut GitVolt, &mut gpui::Context<GitVolt>)| {
        window.update(&mut cx, |v, _, cx| show(v, cx)).unwrap();
        on_groups(&mut cx)
    };
    assert!(next(|v, cx| _ = v.open_blank_tab(cx)));
    assert!(!next(|v, cx| v.open_clone_tab(None, cx)), "Clone is in Repositories");
    assert!(next(|v, cx| _ = v.open_blank_tab(cx)), "which isn't a choice");
}

#[gpui::test]
fn the_arrows_move_fold_and_go_up_to_the_group_and_into_it(cx: &mut TestAppContext) {
    let (window, mut cx, _rt, id) =
        open(cx, profile(&[group("work", None, &["harbor"]), group("zeta", Some("work"), &["atlas"])]));
    window
        .update(&mut cx, |v, window, cx| {
            let h = stop(&mut v.open_tab_mut(id).unwrap().focus, "groups".into(), cx);
            h.focus(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let row = |cx: &mut VisualTestContext| {
        window.read_with(cx, |v, _| v.open_tab(id).unwrap().groups_row.clone().unwrap_or_default()).unwrap()
    };
    let mut key = |k: &str| {
        cx.simulate_keystrokes(k);
        cx.run_until_parked();
        (row(&mut cx), tree(&window, &mut cx).len())
    };
    // ↑ and ↓ are the graph's bindings: the tree has them while it has the keyboard.
    assert_eq!(key("down"), ("zeta".into(), 4));
    assert_eq!(key("down"), ("zeta:/r/atlas".into(), 4));
    assert_eq!(key("left"), ("zeta".into(), 4), "to the group it's in");
    assert_eq!(key("left"), ("zeta".into(), 3), "closes it");
    assert_eq!(key("left"), ("work".into(), 3));
    assert_eq!(key("right"), ("zeta".into(), 3), "into it");
    assert_eq!(key("right"), ("zeta".into(), 4), "opens it");
    assert_eq!(key("end"), ("work:/r/harbor".into(), 4));
    assert_eq!(key("home"), ("work".into(), 4));
    assert_eq!(key("up"), ("work".into(), 4));
    assert_eq!(key("space"), ("work".into(), 1));
    key("shift-f10");
    let rows = cx.update(|_, cx| menu::shown(cx));
    assert_eq!(
        rows[0],
        ["*Open all", "Add repositories…", "New group inside…", "Rename…", "Colour", "Move to", "-", "Delete group"]
    );
}

#[gpui::test]
fn a_repositorys_menu_lists_the_groups_and_the_list_stays_for_the_next(cx: &mut TestAppContext) {
    let mut p = profile(&[group("work", None, &[]), group("home", None, &[])]);
    p["recent"] = json!([{ "path": "/r/harbor", "name": "harbor", "pinned": false, "openedAt": 1.0 }]);
    let (window, mut cx, _rt, id) = open(cx, p);
    window.update(&mut cx, |v, _, cx| v.show_open_view(id, OpenView::Repositories, cx)).unwrap();
    press(&mut cx, "open-recent:harbor", MouseButton::Right);
    pick(&mut cx, "Groups…");
    pick_listed(&mut cx, "home");
    pick_listed(&mut cx, "work");
    assert_eq!(tree(&window, &mut cx), ["-home 1", ".harbor", "-work 1", ".harbor"]);
    let tip = cx.update(|_, cx| crate::ui::tooltip::shown_from_code(cx));
    assert_eq!(tip, None, "\"Add harbor to work\" is no longer what a pick does");
    pick_listed(&mut cx, "home");
    assert_eq!(tree(&window, &mut cx), ["-home 0", "-work 1", ".harbor"], "a second pick takes it out");
}

/// Presses the row of the open list whose label holds `label`.
fn pick_listed(cx: &mut VisualTestContext, label: &str) {
    let at = cx.update(|_, cx| crate::ui::picker::row_point(label, cx)).unwrap_or_else(|| panic!("{label} is listed"));
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

#[gpui::test]
fn a_groups_plus_lists_the_repositories_known_and_stays_for_the_next(cx: &mut TestAppContext) {
    let mut p = profile(&[group("work", None, &["atlas"]), group("empty", None, &[])]);
    set_group_open(&mut p, "empty", false);
    p["recent"] = json!([
        { "path": "/r/harbor", "name": "harbor", "pinned": false, "openedAt": 1 },
        { "path": "/r/atlas", "name": "atlas", "pinned": false, "openedAt": 2 },
    ]);
    let (window, mut cx, _rt, id) = open(cx, p);
    window
        .update(&mut cx, |v, _, _| {
            let scanned = json!([{ "path": "/r/lantern", "name": "lantern", "branch": "main", "modified": 1 },
                { "path": "/r/harbor", "name": "harbor", "branch": "main", "modified": 1 }]);
            v.open_tab_mut(id).unwrap().repos = Some(crate::open::scanned_of(&scanned));
        })
        .unwrap();
    press(&mut cx, "open-add-repos:empty", MouseButton::Left);
    assert_eq!(tree(&window, &mut cx), ["+empty 0", "-work 1", ".atlas"], "not the row's own click");
    let listed = |cx: &mut VisualTestContext| cx.update(|_, cx| crate::ui::picker::shown(cx));
    assert_eq!(listed(&mut cx), ["atlas", "harbor", "lantern"], "each once");
    pick_listed(&mut cx, "lantern");
    pick_listed(&mut cx, "harbor");
    assert_eq!(tree(&window, &mut cx), ["-empty 2", ".harbor", ".lantern", "-work 1", ".atlas"], "it opened");
    let typing = cx.update(|window, _| crate::ui::input::in_field(window));
    assert!(typing, "the search box keeps the keyboard");
    // The keyboard's row is the last one pressed: Enter takes it out again.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(tree(&window, &mut cx), ["-empty 1", ".lantern", "-work 1", ".atlas"]);
    assert_eq!(listed(&mut cx), ["atlas", "harbor", "lantern"], "still open");
}

#[gpui::test]
fn open_all_makes_a_tab_group_of_each_group_in_the_open_tabs_place_and_again_completes_them(cx: &mut TestAppContext) {
    let (window, mut cx, rt, _) = open(cx, profile(&[]));
    let (a, b) = rt
        .block_on(async { (crate::write::testing::Fixture::new().await, crate::write::testing::Fixture::new().await) });
    let at = |name: &str, path: &str| GroupedRepo { path: path.into(), name: name.into() };
    let mut work = group("work", None, &[]);
    work.repos = vec![at("b", &b.worktree), at("gone", "/r/gone")];
    let mut api = group("api", Some("work"), &[]);
    api.repos = vec![at("a", &a.worktree), at("b", &b.worktree)];
    window
        .update(&mut cx, |v, _, cx| {
            v.profile["repoGroups"] = json!([work, api, group("empty", None, &[])]);
            set_all_open(&mut v.profile, true);
            cx.notify();
        })
        .unwrap();
    let strip = |cx: &mut VisualTestContext| {
        window
            .read_with(cx, |v, _| {
                let shown = |t: &crate::app::Tab| match (&t.unopened, t.is_open_tab()) {
                    (Some(p), _) => format!("couldn't open {p}"),
                    (None, true) => "Open".to_string(),
                    (None, false) => t.worktree.clone(),
                };
                (v.tabs.iter().map(shown).collect::<Vec<_>>(), v.active)
            })
            .unwrap()
    };
    let (before, on) = strip(&mut cx);
    assert_eq!((before.len(), before[on].as_str()), (2, "Open"));
    press(&mut cx, "open-all:work", MouseButton::Left);
    let gone = "couldn't open /r/gone".to_string();
    let all = vec![before[0].clone(), b.worktree.clone(), gone, a.worktree.clone()];
    assert_eq!(strip(&mut cx), (all.clone(), 1), "the group's, then those of the one in it, the first shown");
    let waits = window.read_with(&cx, |v, _| (v.tabs[1].stale.is_some(), v.tabs[3].stale.is_some())).unwrap();
    assert_eq!(waits, (false, true), "the others are read once shown");
    assert!(tree(&window, &mut cx).contains(&"-work 3".to_string()), "the group didn't fold");
    assert!(window.read_with(&cx, |v, _| v.tabs.iter().all(|t| !t.opening)).unwrap(), "nothing left to open");

    let ids = window.read_with(&cx, |v, _| v.tabs.iter().map(|t| t.state_id.clone()).collect::<Vec<_>>()).unwrap();
    let tab_groups = |cx: &mut VisualTestContext| window.read_with(cx, |v, _| v.groups()).unwrap();
    let made = |id: &str, tabs: &[&String], folded: bool| json!({ "id": id, "name": id, "color": "blue", "collapsed": folded, "tabs": tabs });
    let both = |folded: bool| vec![made("work", &[&ids[1], &ids[2]], folded), made("api", &[&ids[3]], folded)];
    assert_eq!(tab_groups(&mut cx), both(false));

    // Again, from another Open tab: they're all open, and the tab groups folded.
    let mut again = |groups: Value| {
        window
            .update(&mut cx, |v, _, cx| {
                v.profile["tabGroups"] = groups;
                v.active = 0;
                v.open_blank_tab(cx);
            })
            .unwrap();
        press(&mut cx, "open-group-row:work", MouseButton::Right);
        pick(&mut cx, "Open all");
        (strip(&mut cx), tab_groups(&mut cx))
    };
    assert_eq!(again(json!(both(true))), ((all.clone(), 1), both(false)));

    // One the user has in a group of theirs stays there; the others join.
    let mine = json!({ "id": "mine", "name": "", "color": "red", "collapsed": false, "tabs": [ids[1]] });
    let (got, groups) = again(json!([mine]));
    assert_eq!(got, (vec![all[0].clone(), all[2].clone(), all[3].clone(), all[1].clone()], 3));
    assert_eq!(groups, [mine, made("work", &[&ids[2]], false), made("api", &[&ids[3]], false)]);
}

#[gpui::test]
fn the_menu_adds_the_repository_a_directory_is_in(cx: &mut TestAppContext) {
    let (window, mut cx, rt, _) = open(cx, profile(&[group("work", None, &[])]));
    let f = rt.block_on(crate::write::testing::Fixture::new());
    std::fs::create_dir_all(f.path.join("src")).unwrap();
    let mut choose = |dir: &std::path::Path| {
        let dir = dir.to_string_lossy().into_owned();
        window.update(&mut cx, |v, _, _| v.script_folder = Some(dir)).unwrap();
        press(&mut cx, "open-group-row:work", MouseButton::Right);
        pick(&mut cx, "Add repositories…");
        // Past the listed ones, the action under them.
        cx.simulate_keystrokes("down down down enter");
        cx.run_until_parked();
        window.read_with(&cx, |v, _| groups_of(&v.profile)[0].repos.clone()).unwrap()
    };
    let got = choose(&f.path.join("src"));
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].path, f.worktree, "the repository, not the directory in it");
    let linked = f.root.join("linked");
    crate::write::testing::git(&f.path, &["worktree", "add", "-q", "--detach", &linked.to_string_lossy()]);
    let got = choose(&linked);
    assert_eq!((got.len(), got[1].name.as_str()), (2, "linked"), "a linked worktree as itself");
    assert!(got[1].path.ends_with("linked"));
    assert_eq!(choose(&std::env::temp_dir()).len(), 2, "no repository there: nothing added");
    let recent = window.read_with(&cx, |v, _| v.profile["recent"].clone()).unwrap();
    assert_eq!(recent, json!([]), "it wasn't opened");
}

#[gpui::test]
fn the_x_takes_a_repository_out_of_that_group_alone_and_opens_nothing(cx: &mut TestAppContext) {
    let (window, mut cx, _rt, _) =
        open(cx, profile(&[group("work", None, &["harbor"]), group("home", None, &["harbor"])]));
    press(&mut cx, "open-ungroup:home:/r/harbor", MouseButton::Left);
    assert_eq!(tree(&window, &mut cx), ["-home 0", "-work 1", ".harbor"]);
    assert!(window.read_with(&cx, |v, _| v.tabs[v.active].is_open_tab()).unwrap());
}

#[gpui::test]
fn deleting_a_group_arms_first_and_says_what_else_goes(cx: &mut TestAppContext) {
    let (window, mut cx, _rt, id) = open(cx, sample());
    press(&mut cx, "open-group-row:work", MouseButton::Right);
    let row = window.read_with(&cx, |v, _| v.open_tab(id).unwrap().groups_row.clone()).unwrap();
    assert_eq!(row.as_deref(), Some("work"), "the keyboard's row is the one pressed");
    pick(&mut cx, "Delete group");
    assert_eq!(tree(&window, &mut cx).len(), 10, "armed");
    let armed = cx.update(|_, cx| crate::ui::Ui::get(cx).arm.armed.as_ref().map(|a| a.req.clone())).expect("armed");
    assert_eq!(armed.arm.as_ref(), "Click again to delete it and 2 groups in it");
    cx.update(|_, cx| crate::ui::arm::age_for_test(cx));
    pick(&mut cx, "Delete group");
    assert_eq!(tree(&window, &mut cx), ["-home 1", ".atlas-notes"]);
}

#[gpui::test]
fn a_row_says_what_isnt_committed_in_it_read_again_unless_it_was_a_moment_ago(cx: &mut TestAppContext) {
    let (window, mut cx, rt, id) = open(cx, profile(&[]));
    let fixture = || rt.block_on(crate::write::testing::Fixture::new());
    let (a, b) = (fixture(), fixture());
    let at = |name: &str, path: &str| GroupedRepo { path: path.into(), name: name.into() };
    let repos = [at("a", &a.worktree), at("b", &b.worktree), at("gone", "/r/gone")];
    let said = |cx: &mut VisualTestContext, repos: &[&GroupedRepo]| {
        cx.run_until_parked();
        window.read_with(cx, |v, _| v.group_changes.added_up(repos).map(|(_, text)| text)).unwrap()
    };
    let all: Vec<&GroupedRepo> = repos.iter().collect();
    std::fs::write(a.path.join("one-more.txt"), "1\n").unwrap();
    let mut work = group("work", None, &[]);
    work.repos = repos.to_vec();
    window
        .update(&mut cx, |v, _, cx| {
            v.profile["repoGroups"] = json!([work]);
            cx.notify();
        })
        .unwrap();
    assert_eq!(said(&mut cx, &all).as_deref(), Some("Not committed yet in 1 of 3 repositories: 1 added"));
    assert_eq!(said(&mut cx, &[&repos[0]]).as_deref(), Some("Not committed yet: 1 added"));
    assert_eq!(said(&mut cx, &[&repos[1]]), None, "nothing to say");

    let update = |cx: &mut VisualTestContext, change: &dyn Fn(&mut GitVolt, &mut gpui::Context<GitVolt>)| {
        window.update(cx, |v, _, cx| change(v, cx)).unwrap();
        cx.run_until_parked();
    };
    let show = |cx: &mut VisualTestContext, view: OpenView| update(cx, &|v, cx| v.show_open_view(id, view, cx));
    std::fs::write(a.path.join("another.txt"), "2\n").unwrap();
    std::fs::write(b.path.join("another.txt"), "2\n").unwrap();
    let old = "Not committed yet in 1 of 3 repositories: 1 added";
    show(&mut cx, OpenView::Repositories);
    show(&mut cx, OpenView::Groups);
    update(&mut cx, &|v, cx| v.read_group_changes(cx));
    assert_eq!(said(&mut cx, &all).as_deref(), Some(old), "read a moment ago");

    // Later, as the window comes back; `a` is still being read.
    let hung = rt.spawn(std::future::pending::<()>());
    let git = hung.abort_handle();
    update(&mut cx, &|v, cx| {
        v.group_changes.read_at.clear();
        let reading = super::changes::Reading { git: git.clone(), _shown: gpui::Task::ready(()) };
        v.group_changes.reading.insert(a.worktree.clone(), reading);
        v.read_group_changes(cx);
    });
    let one = "Not committed yet in 2 of 3 repositories: 2 added";
    assert_eq!(said(&mut cx, &all).as_deref(), Some(one), "b's is in, a's isn't asked for again");
    show(&mut cx, OpenView::Repositories);
    assert!(rt.block_on(hung).unwrap_err().is_cancelled(), "leaving the view stops it");
    update(&mut cx, &|v, _| v.group_changes.read_at.clear());
    assert_eq!(said(&mut cx, &all).as_deref(), Some(one), "nothing is read while it isn't shown");
    show(&mut cx, OpenView::Groups);
    assert_eq!(said(&mut cx, &all).as_deref(), Some("Not committed yet in 2 of 3 repositories: 3 added"));
}

/// The name being typed, and whether its box has the keyboard.
fn naming(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext, id: u32) -> Option<(String, bool)> {
    cx.run_until_parked();
    window
        .update(cx, |v, window, cx| {
            let input = v.open_tab(id)?.naming.as_ref()?.input.read(cx);
            Some((input.text().to_string(), input.is_focused(window)))
        })
        .unwrap()
}

/// Types `text` and presses `keys` after it.
fn type_name(cx: &mut VisualTestContext, text: &str, keys: &str) {
    cx.simulate_input(text);
    if !keys.is_empty() {
        cx.simulate_keystrokes(keys);
    }
    cx.run_until_parked();
}

/// The keyboard's row, if the tree has it.
fn key_row(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext, id: u32) -> Option<String> {
    cx.run_until_parked();
    window
        .update(cx, |v, window, cx| {
            let screen = v.open_tab_mut(id)?;
            stop(&mut screen.focus, "groups".into(), cx).is_focused(window).then(|| screen.groups_row.clone())?
        })
        .unwrap()
}

fn named(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext, name: &str) -> RepoGroup {
    let groups = window.read_with(cx, |v, _| groups_of(&v.profile)).unwrap();
    groups.into_iter().find(|g| g.name == name).unwrap_or_else(|| panic!("no group {name}"))
}

fn anchor_y(cx: &mut VisualTestContext, key: &str) -> f32 {
    cx.run_until_parked();
    cx.update(|_, cx| crate::ui::Ui::get(cx).anchor(key)).unwrap_or_else(|| panic!("{key} is drawn")).top().as_f32()
}

#[gpui::test]
fn the_first_group_is_named_under_the_sentence_and_the_keyboard_goes_on_from_it(cx: &mut TestAppContext) {
    let (window, mut cx, _rt, id) = open(cx, profile(&[]));
    press(&mut cx, "open-new-group", MouseButton::Left);
    assert_eq!(naming(&window, &mut cx, id), Some((String::new(), true)));
    assert!(anchor_y(&mut cx, "open-group-naming") > anchor_y(&mut cx, "open-new-group"));
    type_name(&mut cx, " ", "enter");
    assert_eq!(naming(&window, &mut cx, id), Some((" ".into(), true)), "no name: nothing made, the box stays");
    type_name(&mut cx, "Work ", "enter");
    assert_eq!((tree(&window, &mut cx), naming(&window, &mut cx, id)), (vec!["-Work 0".to_string()], None));
    let work = named(&window, &mut cx, "Work").id;
    assert_eq!(key_row(&window, &mut cx, id), Some(work.clone()));
    // → stays on an empty group, and its menu makes one in it.
    cx.simulate_keystrokes("right shift-f10");
    pick(&mut cx, "New group inside…");
    type_name(&mut cx, "Backend", "enter");
    assert_eq!(tree(&window, &mut cx), ["-Work 0", ".-Backend 0"]);
    assert_eq!(named(&window, &mut cx, "Backend").parent, Some(work));
}

#[gpui::test]
fn a_group_in_a_closed_one_is_named_as_its_first_and_esc_leaves_it_closed(cx: &mut TestAppContext) {
    let mut p = sample();
    set_group_open(&mut p, "work", false);
    let (window, mut cx, _rt, id) = open(cx, p);
    let start = |cx: &mut VisualTestContext| {
        press(cx, "open-group-row:work", MouseButton::Right);
        pick(cx, "New group inside…");
        let at = ["open-group-row:work", "open-group-naming", "open-group-row:api"].map(|key| anchor_y(cx, key));
        assert_eq!([at[1] - at[0], at[2] - at[1]], [26., 26.], "the first in it, a row high");
    };
    start(&mut cx);
    type_name(&mut cx, "Tools", "escape");
    assert_eq!(naming(&window, &mut cx, id), None);
    assert_eq!(tree(&window, &mut cx), ["-home 1", ".atlas-notes", "+work 3"], "as it was");
    assert_eq!(key_row(&window, &mut cx, id).as_deref(), Some("work"));
    start(&mut cx);
    type_name(&mut cx, "Tools", "enter");
    assert_eq!(tree(&window, &mut cx)[2..5], ["-work 3", ".-api 2", "..-v2 2"]);
    let tools = named(&window, &mut cx, "Tools");
    assert_eq!((tools.parent.as_deref(), tools.color.as_str()), (Some("work"), "purple"));
    assert_eq!(key_row(&window, &mut cx, id), Some(tools.id));
}

#[gpui::test]
fn a_rename_starts_selected_in_the_rows_place(cx: &mut TestAppContext) {
    let (window, mut cx, _rt, id) = open(cx, sample());
    let rename = |cx: &mut VisualTestContext| {
        let before = anchor_y(cx, "open-group-row:v2");
        press(cx, "open-group-row:api", MouseButton::Right);
        pick(cx, "Rename…");
        assert_eq!(anchor_y(cx, "open-group-row:v2"), before, "nothing moves");
    };
    rename(&mut cx);
    assert_eq!(naming(&window, &mut cx, id), Some(("api".into(), true)));
    type_name(&mut cx, "Services", "escape");
    assert_eq!(tree(&window, &mut cx), drawn(&sample(), ""));
    rename(&mut cx);
    // The letters, Space and the arrows are the text's, not the tree's.
    type_name(&mut cx, "Our services", "left down up end enter");
    assert_eq!(tree(&window, &mut cx)[3], ".-Our services 2");
    assert_eq!(key_row(&window, &mut cx, id).as_deref(), Some("api"));
    press(&mut cx, "open-group-row:api", MouseButton::Right);
    pick(&mut cx, "Rename…");
    cx.simulate_keystrokes("backspace enter");
    assert_eq!(naming(&window, &mut cx, id), Some((String::new(), true)), "a group has a name");
    // The filter, left of the buttons.
    let fold = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor("open-collapse-groups")).unwrap();
    cx.simulate_click(gpui::point(fold.left() - gpui::px(60.), fold.center().y), Modifiers::none());
    assert_eq!(naming(&window, &mut cx, id), None);
    assert_eq!(tree(&window, &mut cx)[3], ".-Our services 2", "left empty, it keeps the one it had");
}

#[gpui::test]
fn leaving_the_box_keeps_a_name_and_drops_none_and_theres_one_at_a_time(cx: &mut TestAppContext) {
    let (window, mut cx, _rt, id) = open(cx, sample());
    press(&mut cx, "open-new-group", MouseButton::Left);
    type_name(&mut cx, "Zoo", "");
    // On the box's own row nothing ends, and nothing folds.
    let row = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor("open-group-naming")).unwrap();
    cx.simulate_click(gpui::point(row.left() + gpui::px(4.), row.center().y), Modifiers::none());
    assert_eq!(naming(&window, &mut cx, id), Some(("Zoo".into(), true)));
    // New group again: that one is made, and another box is there.
    press(&mut cx, "open-new-group", MouseButton::Left);
    assert_eq!(naming(&window, &mut cx, id), Some((String::new(), true)));
    assert_eq!(tree(&window, &mut cx).last().unwrap(), "-Zoo 0");
    // The row pressed is the one that folds, though the box's row above it goes.
    press(&mut cx, "open-group-row:api", MouseButton::Left);
    assert_eq!(naming(&window, &mut cx, id), None);
    let folded = tree(&window, &mut cx).into_iter().filter(|r| r.contains('+')).collect::<Vec<_>>();
    assert_eq!(folded, [".+api 2"], "no name: none made");
    // The keyboard leaving, too.
    press(&mut cx, "open-new-group", MouseButton::Left);
    type_name(&mut cx, "Yard", "tab");
    assert_eq!(naming(&window, &mut cx, id), None);
    named(&window, &mut cx, "Yard");
}

#[gpui::test]
fn the_window_in_the_background_keeps_the_box_and_another_page_drops_it(cx: &mut TestAppContext) {
    let (window, mut cx, _rt, id) = open(cx, sample());
    press(&mut cx, "open-new-group", MouseButton::Left);
    type_name(&mut cx, "Zoo", "");
    cx.deactivate_window();
    assert_eq!(naming(&window, &mut cx, id), Some(("Zoo".into(), true)));
    cx.update(|window, _| window.activate_window());
    assert_eq!(naming(&window, &mut cx, id), Some(("Zoo".into(), true)));
    window.update(&mut cx, |v, _, cx| v.show_open_view(id, OpenView::Repositories, cx)).unwrap();
    assert_eq!(naming(&window, &mut cx, id), None);
    window.update(&mut cx, |v, _, cx| v.show_open_view(id, OpenView::Groups, cx)).unwrap();
    assert_eq!(naming(&window, &mut cx, id), None);
    press(&mut cx, "open-new-group", MouseButton::Left);
    type_name(&mut cx, "Zoo", "");
    let next = window.update(&mut cx, |v, _, cx| v.open_blank_tab(cx)).unwrap();
    assert_eq!((naming(&window, &mut cx, id), naming(&window, &mut cx, next)), (None, None));
    assert_eq!(tree(&window, &mut cx), drawn(&sample(), ""), "none made");
}

#[gpui::test]
fn a_filter_shows_the_box_and_goes_if_it_would_hide_the_new_group(cx: &mut TestAppContext) {
    let (window, mut cx, _rt, id) = open(cx, sample());
    let filter = |cx: &mut VisualTestContext, to: Option<&str>| {
        window
            .update(cx, |v, _, cx| {
                let input = v.open_tab(id).unwrap().groups_filter.clone();
                if let Some(to) = to {
                    input.update(cx, |i, cx| i.set_text(to, cx));
                    cx.notify();
                }
                input.read(cx).text().to_string()
            })
            .unwrap()
    };
    filter(&mut cx, Some("nothing like it"));
    press(&mut cx, "open-new-group", MouseButton::Left);
    anchor_y(&mut cx, "open-group-naming");
    type_name(&mut cx, "Zoo", "enter");
    assert_eq!(filter(&mut cx, None), "");
    filter(&mut cx, Some("api"));
    press(&mut cx, "open-group-row:api", MouseButton::Right);
    pick(&mut cx, "New group inside…");
    type_name(&mut cx, "Yard", "enter");
    assert_eq!(filter(&mut cx, None), "api", "shown with the one it's in");
}

#[gpui::test]
fn a_repositorys_groups_list_makes_the_one_typed_and_stays(cx: &mut TestAppContext) {
    let (window, mut cx, _rt, _) =
        open(cx, profile(&[group("work", None, &["harbor"]), group("api", Some("work"), &[])]));
    press(&mut cx, "open-group-row:work:/r/harbor", MouseButton::Right);
    pick(&mut cx, "Groups…");
    let foot = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        let (rows, on) = cx.update(|_, cx| crate::ui::picker::actions_shown(cx));
        let (label, why) = rows.into_iter().next().expect("the list is open");
        (label, why.unwrap_or_default(), on.is_some())
    };
    let greyed = |why: &str| ("New group…".to_string(), why.to_string(), false);
    assert_eq!(foot(&mut cx), greyed("Type its name above"));
    type_name(&mut cx, "API", "");
    assert_eq!(foot(&mut cx), greyed("A group named API already exists"));
    type_name(&mut cx, " docs", "");
    assert_eq!(foot(&mut cx), ("New group \"API docs\"".into(), String::new(), true), "nothing matches: Enter runs it");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(cx.update(|_, cx| crate::ui::picker::shown(cx)), ["API docs"], "still open");
    assert_eq!(foot(&mut cx), greyed("A group named API docs already exists"));
    assert_eq!(named(&window, &mut cx, "API docs").repos, [repo("harbor")]);
    // The cursor is on the one made: Enter takes the repository out of it.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(named(&window, &mut cx, "API docs").repos.is_empty());
    // With a match the cursor is on it, and ↓ reaches the action.
    cx.simulate_keystrokes("secondary-a");
    type_name(&mut cx, "wor", "");
    assert!(!foot(&mut cx).2);
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert_eq!(named(&window, &mut cx, "wor").repos, [repo("harbor")]);
}

/// The two UIs say the same (`ui/src/open/`).
#[test]
fn the_web_uis_groups_say_the_same() {
    let box_ = include_str!("../../../../../ui/src/open/RepoGroups.tsx");
    for line in [
        "Group repositories your way: one can be in several groups, and groups can hold groups.",
        "No group or repository matches.",
        "Make a group of repositories",
        "Collapse every group",
        "Expand every group",
        "Collapse all",
        "Expand all",
        "Add repositories",
        "Choose the repositories in ",
        "Open all in ",
    ] {
        assert!(box_.contains(line), "the web UI lacks: {line}");
    }
    let changes = include_str!("../../../../../ui/src/open/GroupChanges.tsx");
    for line in ["`Not committed yet${where}: ", "` in ${changed} of ${repos.length} repositories`"] {
        assert!(changes.contains(line), "the web UI lacks: {line}");
    }
    let menu = include_str!("../../../../../ui/src/open/groupMenu.ts");
    for line in [
        "'Open all'",
        "Open the repository in ",
        " repositories in ${name}, ",
        "each group in its own tab group",
        "in a tab group",
        " has no repositories yet",
        " is already ",
        "'Groups…'",
    ] {
        assert!(menu.contains(line), "the web UI lacks: {line}");
    }
    for line in ["New group inside…", "Make a group in ", "Rename…", "Give this group another name"] {
        assert!(menu.contains(line), "the web UI lacks: {line}");
    }
    let picker = include_str!("../../../../../ui/src/open/GroupsPicker.tsx");
    for line in [
        "Groups of ",
        "New group…",
        "New group \"",
        "Type its name above",
        "A group named ",
        " already exists",
        " in it",
    ] {
        assert!(picker.contains(line), "the web UI lacks: {line}");
    }
    assert!(include_str!("../../../../../ui/src/open/useNaming.tsx").contains("Group name"));
    let list = include_str!("../../../../../ui/src/open/AddRepos.tsx");
    for line in ["Repositories in ", "Choose a directory…", "Add a repository that isn't listed here"] {
        assert!(list.contains(line), "the web UI lacks: {line}");
    }
}

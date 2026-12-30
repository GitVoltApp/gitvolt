use super::super::{Modal, ids, is_open, open};
use super::*;
use crate::app::GitVolt;
use crate::sidebar::{SectionKind, add_button, sections_of};
use serde_json::json;
use std::prelude::v1::test;

/// A section's +, its form's dialog.
const FORMS: [(&str, &str); 4] = [
    ("side-add:gitflow", "gitflow-start"),
    ("side-add:remote", "add-remote"),
    ("side-add:worktrees", "create-worktree"),
    ("side-add:submodules", "add-submodule"),
];

/// A repository with git flow and a submodule, so the sidebar has the four sections.
fn fixture(cx: &mut TestAppContext) -> (WindowHandle<GitVolt>, VisualTestContext, tokio::runtime::Runtime) {
    let (window, mut cx, rt) = crate::app::tests::with_rows(cx, 5);
    window
        .update(&mut cx, |v, window, cx| {
            let sidebar = json!({
                "locals": [
                    {"name": "main", "fullName": "refs/heads/main", "target": format!("{:040}", 0), "isHead": true, "tipTime": 5},
                    {"name": "develop", "fullName": "refs/heads/develop", "target": format!("{:040}", 1), "tipTime": 4},
                ],
                "remotes": [], "worktrees": [], "stashes": [], "tags": [],
                "submodules": {"/w": [{"path": "lib/vendored", "name": "lib/vendored", "recorded": "a1", "status": "ok"}]},
                "gitflow": {"master": "main", "develop": "develop", "feature": "feature/", "release": "release/", "hotfix": "hotfix/", "versionTag": "v"},
            });
            let tab = &mut v.tabs[0];
            tab.worktree = "/w".into();
            if let Some(graph) = tab.graph.as_mut().and_then(Rc::get_mut) {
                graph.head_sha = Some(format!("{:040}", 0));
                graph.rows.iter_mut().for_each(|r| r.kind = gitvolt_graph::NodeKind::Commit);
            }
            tab.sidebar_open = true;
            tab.side.sections = sections_of(&sidebar, "/w", None);
            tab.sidebar = sidebar.into();
            tab.side.relist(cx);
            window.focus(&v.focus, cx);
            cx.notify();
        })
        .unwrap();
    settle(&mut cx);
    (window, cx, rt)
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}

fn at(key: &str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.update(|_, cx| Ui::get(cx).anchor(key)).unwrap_or_else(|| panic!("no {key}"))
}

fn click(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_click(at, Modifiers::none());
    settle(cx);
}

fn shown(id: &str, cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| is_open(id, cx))
}

fn keyboard(cx: &mut VisualTestContext) -> Option<FocusHandle> {
    cx.update(|window, cx| window.focused(cx))
}

/// Under `button` or above it, in line with it, give or take the pixel it's snapped to.
fn hangs_from(panel: Bounds<Pixels>, button: Bounds<Pixels>) -> bool {
    let near = |a: Pixels, b: Pixels| (a - b).abs() <= px(1.);
    near(panel.left(), button.left())
        && (near(panel.top(), button.bottom() + px(6.)) || near(panel.bottom(), button.top() - px(6.)))
}

fn palette(name: &str, window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) {
    window.update(cx, |v, window, cx| v.open_palette("", window, cx)).unwrap();
    cx.run_until_parked();
    cx.simulate_input(name);
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    settle(cx);
}

/// A press here is on the graph: nothing of a panel reaches it.
const OUTSIDE: Point<Pixels> = Point { x: px(1500.), y: px(300.) };

#[gpui::test]
fn each_form_hangs_from_its_button_and_esc_gives_the_keyboard_back(cx: &mut TestAppContext) {
    let (_window, mut cx, _rt) = fixture(cx);
    let before = keyboard(&mut cx);
    for (button, id) in FORMS {
        let b = at(button, &mut cx);
        click(b.center(), &mut cx);
        assert!(shown(id, &mut cx), "{id}");
        let panel = at("form-panel", &mut cx);
        assert!(hangs_from(panel, b), "{id}: {panel:?} from {b:?}");
        assert!(panel.size.width >= px(340.) && panel.size.width <= px(420.), "{id}: {panel:?}");
        assert_ne!(keyboard(&mut cx), before, "{id}: a field has it");
        cx.simulate_keystrokes("escape");
        settle(&mut cx);
        assert!(!shown(id, &mut cx), "{id}: Esc");
        assert_eq!(keyboard(&mut cx), before, "{id}");
    }
}

#[gpui::test]
fn a_second_click_on_the_button_closes_it_typed_in_or_not(cx: &mut TestAppContext) {
    let (_window, mut cx, _rt) = fixture(cx);
    for (button, id) in FORMS {
        let b = at(button, &mut cx).center();
        for typed in ["", "x"] {
            click(b, &mut cx);
            assert!(shown(id, &mut cx), "{id}");
            cx.simulate_input(typed);
            click(b, &mut cx);
            assert!(!shown(id, &mut cx), "{id} with {typed:?}: closed, and not opened again");
        }
    }
}

#[gpui::test]
fn a_press_outside_closes_it_only_while_nothing_is_typed(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = fixture(cx);
    let selected = |cx: &mut VisualTestContext| window.read_with(cx, |v, _| v.tabs[0].selected).unwrap();
    for (button, id) in FORMS {
        let b = at(button, &mut cx).center();
        click(b, &mut cx);
        click(OUTSIDE, &mut cx);
        assert!(!shown(id, &mut cx), "{id}: nothing typed");
        click(b, &mut cx);
        cx.simulate_input("lantern");
        let field = keyboard(&mut cx);
        click(OUTSIDE, &mut cx);
        assert!(shown(id, &mut cx), "{id}: half filled");
        assert_eq!(keyboard(&mut cx), field, "{id}: the keyboard stays in its field");
        cx.simulate_keystrokes("secondary-a backspace");
        click(OUTSIDE, &mut cx);
        assert!(!shown(id, &mut cx), "{id}: emptied again");
    }
    assert_eq!(selected(&mut cx), None, "none of them reached the graph");
}

#[gpui::test]
fn a_press_outside_keeps_the_second_fields_keyboard(cx: &mut TestAppContext) {
    let (_window, mut cx, _rt) = fixture(cx);
    let b = at("side-add:remote", &mut cx).center();
    click(b, &mut cx);
    let first = keyboard(&mut cx);
    cx.simulate_keystrokes("tab");
    let second = keyboard(&mut cx);
    assert_ne!(first, second);
    cx.simulate_input("quay");
    click(OUTSIDE, &mut cx);
    assert_eq!(keyboard(&mut cx), second);
}

/// The folder chosen with Browse… is something filled in too.
#[gpui::test]
fn a_folder_chosen_for_a_worktree_keeps_the_panel(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = fixture(cx);
    let b = at("side-add:worktrees", &mut cx).center();
    click(b, &mut cx);
    window.update(&mut cx, |v, _, _| v.script_folder = Some("/r/quay-lights".into())).unwrap();
    let browse = at("wt-browse", &mut cx).center();
    click(browse, &mut cx);
    assert!(shown("create-worktree", &mut cx), "the folder dialog closes nothing");
    click(OUTSIDE, &mut cx);
    assert!(shown("create-worktree", &mut cx));
}

#[gpui::test]
fn it_stays_inside_a_small_window_and_follows_a_resize(cx: &mut TestAppContext) {
    let (_window, mut cx, _rt) = fixture(cx);
    for (button, id) in FORMS {
        cx.simulate_resize(size(px(1600.), px(900.)));
        settle(&mut cx);
        let b = at(button, &mut cx).center();
        click(b, &mut cx);
        for (w, h) in [(900., 500.), (380., 220.), (1200., 700.)] {
            cx.simulate_resize(size(px(w), px(h)));
            settle(&mut cx);
            let p = at("form-panel", &mut cx);
            let inside = p.left() >= px(8.) && p.top() >= px(8.) && p.right() <= px(w - 8.) && p.bottom() <= px(h - 8.);
            assert!(inside, "{id} in {w}x{h}: {p:?}");
        }
        let (p, b) = (at("form-panel", &mut cx), at(button, &mut cx));
        assert!(hangs_from(p, b), "{id}: still at its button, {p:?} from {b:?}");
        cx.simulate_keystrokes("escape");
        settle(&mut cx);
    }
}

#[gpui::test]
fn from_the_palette_it_hangs_from_the_sections_button_or_is_centred(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = fixture(cx);
    let before = keyboard(&mut cx);
    palette("Start release", &window, &mut cx);
    assert!(shown("gitflow-start", &mut cx));
    let (p, b) = (at("form-panel", &mut cx), at("side-add:gitflow", &mut cx));
    assert!(hangs_from(p, b), "{p:?} from {b:?}");
    cx.simulate_keystrokes("escape");
    settle(&mut cx);
    assert_eq!(keyboard(&mut cx), before);

    window.update(&mut cx, |v, _, cx| v.toggle_sidebar(cx)).unwrap();
    settle(&mut cx);
    for (name, id) in
        [("Start release", "gitflow-start"), ("Add remote", "add-remote"), ("Submodules: Add", "add-submodule")]
    {
        palette(name, &window, &mut cx);
        assert!(shown(id, &mut cx), "{id}");
        let p = at("form-panel", &mut cx);
        assert_eq!(p.top(), px(108.), "{id}: the palette's 12 % down");
        assert!((p.center().x - px(800.)).abs() <= px(1.), "{id}: {p:?}");
        click(OUTSIDE, &mut cx);
        assert!(!shown(id, &mut cx), "{id}");
    }
}

#[gpui::test]
fn from_a_commits_menu_it_takes_the_menus_place(cx: &mut TestAppContext) {
    let (_window, mut cx, _rt) = fixture(cx);
    let row = point(px(1100.), px(200.));
    cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(row, MouseButton::Right, Modifiers::none());
    settle(&mut cx);
    let menu = cx.update(|_, cx| crate::ui::menu::last_origin(cx));
    for label in ["Create worktree from", "New branch here"] {
        let (row, menu) = cx.update(|_, cx| (crate::ui::menu::row_point(label, cx), crate::ui::menu::shown(cx)));
        let row = row.unwrap_or_else(|| panic!("no {label} in {menu:?}"));
        click(row, &mut cx);
    }
    assert!(shown("create-worktree", &mut cx));
    let p = at("form-panel", &mut cx);
    let off = p.origin - point(menu.x, menu.y + px(2.));
    assert!(off.x.abs() <= px(1.) && off.y.abs() <= px(1.), "where the menu was: {p:?}, {menu:?}");
}

#[gpui::test]
fn one_at_a_time_and_gone_with_its_tab(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = fixture(cx);
    let before = keyboard(&mut cx);
    let b = at("side-add:remote", &mut cx).center();
    click(b, &mut cx);
    cx.update(|window, cx| {
        let form = Modal::new("other", |_, _| div().into_any_element());
        open(form.panel(add_button(SectionKind::Worktrees), || "Other".into(), |_| true), window, cx);
        assert_eq!(ids(cx), ["other"]);
    });
    settle(&mut cx);
    window
        .update(&mut cx, |v, _, cx| {
            v.tabs.push(crate::app::Tab::new(2, "lantern".into(), cx));
            v.active = 1;
            cx.notify();
        })
        .unwrap();
    settle(&mut cx);
    assert!(!shown("other", &mut cx), "another tab came up under it");
    assert_eq!(keyboard(&mut cx), before);
}

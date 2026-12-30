use super::*;
use crate::app::tests::with_rows;
use crate::model::Chip;
use crate::ui::{Ui, menu, picker, toast};
use serde_json::{Value, json};
use std::prelude::v1::test;
use std::rc::Rc;

type App3 = (WindowHandle<GitVolt>, VisualTestContext, tokio::runtime::Runtime);

fn sha(i: usize) -> String {
    format!("{i:040}")
}

const LIGHTS: &str = "refs/heads/feature/lights";

/// `main` checked out on row 0, `feature/lights` on row 1, `dev` on row 2, as a read of the repository gives them.
fn lists() -> Value {
    let local = |name: &str, at: usize| json!({ "name": name, "fullName": format!("refs/heads/{name}"), "target": sha(at), "isHead": name == "main", "checkedOut": (name == "main").then_some("/w") });
    json!({
        "locals": [local("main", 0), local("feature/lights", 1), local("dev", 2)],
        "remotes": [
            { "name": "backup", "branches": [] },
            { "name": "origin", "branches": [{ "name": "main", "fullName": "refs/remotes/origin/main", "target": sha(0) }] },
        ],
        "worktrees": [], "stashes": [], "tags": [{ "name": "v1", "fullName": "refs/tags/v1", "target": sha(2) }],
    })
}

/// A read of the repository came in, with these lists.
fn read(v: &mut GitVolt, lists: Value, cx: &mut Context<GitVolt>) {
    let tab = &mut v.tabs[0];
    tab.side.sections = crate::sidebar::sections_of(&lists, "/w", None);
    tab.sidebar = Rc::new(lists);
    tab.side.relist(cx);
    v.recheck_name_box(1, cx);
    cx.notify();
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}

fn open(cx: &mut TestAppContext) -> App3 {
    let (window, mut cx, rt) = with_rows(cx, 5);
    cx.update(|window, _| window.activate_window());
    window
        .update(&mut cx, |v, window, cx| {
            v.window = Some(window.window_handle());
            v.tabs[0].worktree = "/w".into();
            v.tabs[0].sidebar_open = true;
            let g = Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
            for (i, name) in [(0, "main"), (1, "feature/lights"), (2, "dev")] {
                g.rows[i].chips = vec![Chip { name: name.into(), local: true, head: i == 0, ..Default::default() }];
            }
            g.head_sha = Some(sha(0));
            read(v, lists(), cx);
        })
        .unwrap();
    settle(&mut cx);
    (window, cx, rt)
}

/// The box: where it is, what's in it and what's said under it.
fn shown(window: &WindowHandle<GitVolt>, cx: &VisualTestContext) -> Option<(Place, String, String)> {
    window
        .read_with(cx, |v, cx| {
            let b = v.tabs[0].name_box.as_ref()?;
            Some((b.place.clone(), b.text(cx).to_string(), b.error(cx).or(b.failed.clone()).unwrap_or_default()))
        })
        .unwrap()
}

fn side() -> Place {
    Place::Side(SectionKind::Local, LIGHTS.into())
}

fn sent(window: &WindowHandle<GitVolt>, cx: &VisualTestContext) -> Vec<Value> {
    window.read_with(cx, |v, _| v.sent.borrow().clone()).unwrap()
}

fn answer(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext, with: Result<Value, GbError>) {
    window.update(cx, |v, _, cx| v.answer_write(with, cx)).unwrap();
    settle(cx);
}

fn right_click(key: &str, cx: &mut VisualTestContext) {
    let at = cx.update(|_, cx| Ui::get(cx).anchor(key)).unwrap_or_else(|| panic!("{key} isn't drawn")).center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    settle(cx);
}

fn pick(label: &str, cx: &mut VisualTestContext) {
    let at = cx.update(|_, cx| menu::row_point(label, cx)).unwrap_or_else(|| panic!("no {label}"));
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.simulate_click(at, Modifiers::none());
    settle(cx);
}

fn rename(panel: Option<SectionKind>, window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) {
    window.update(cx, |v, w, cx| v.rename_branch("feature/lights".into(), sha(1), panel, w, cx)).unwrap();
    settle(cx);
}

fn has_keys(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) -> bool {
    window
        .update(cx, |v, window, cx| {
            v.tabs[0].name_box.as_ref().is_some_and(|b| b.name.read(cx).focus.is_focused(window))
        })
        .unwrap()
}

fn app_has_keys(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) -> bool {
    window.update(cx, |v, window, _| v.focus.is_focused(window)).unwrap()
}

#[gpui::test]
fn rename_from_the_sidebar_is_in_the_row_with_the_whole_name_and_enter_keeps_it(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = open(cx);
    right_click(&format!("side:{LIGHTS}"), &mut cx);
    pick("Rename feature/lights", &mut cx);
    assert_eq!(shown(&window, &cx), Some((side(), "feature/lights".into(), String::new())), "its folder too");
    assert!(has_keys(&window, &mut cx));
    // All of it selected: typing replaces it.
    cx.simulate_input("feature/lamps");
    cx.simulate_keystrokes("enter");
    let refs = json!({ LIGHTS: sha(1), "refs/heads/feature/lamps": null });
    assert_eq!(
        sent(&window, &cx),
        [
            json!({ "method": "renameBranch", "params": { "repo": 1, "worktree": "/w", "from": "feature/lights", "to": "feature/lamps", "expect": { "head": null, "refs": refs } } })
        ]
    );
    settle(&mut cx);
    assert!(window.read_with(&cx, |v, _| v.tabs[0].name_box.as_ref().unwrap().busy).unwrap(), "there while it runs");
    cx.simulate_input("x");
    cx.simulate_keystrokes("enter");
    assert_eq!(sent(&window, &cx).len(), 1, "and takes nothing meanwhile");
    // The lists have the new name before the answer: the old one going isn't news.
    let mut now = lists();
    now["locals"][1] = json!({ "name": "feature/lamps", "fullName": "refs/heads/feature/lamps", "target": sha(1) });
    window.update(&mut cx, |v, _, cx| read(v, now, cx)).unwrap();
    assert!(shown(&window, &cx).is_some());
    answer(&window, &mut cx, Ok(json!({ "outcome": null })));
    assert_eq!(shown(&window, &cx), None);
    assert!(app_has_keys(&window, &mut cx));
    assert_eq!(cx.update(|_, cx| toast::message(cx)), None);
}

#[gpui::test]
fn rename_from_a_chip_is_on_its_row(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = open(cx);
    right_click("chip:1:feature/lights", &mut cx);
    pick("Rename feature/lights", &mut cx);
    assert_eq!(shown(&window, &cx), Some((Place::Row(sha(1)), "feature/lights".into(), String::new())));
    assert!(has_keys(&window, &mut cx));
    assert_eq!(window.read_with(&cx, |v, _| v.tabs[0].selected).unwrap(), None, "the selection stays");
}

#[gpui::test]
fn rename_goes_where_the_branch_shows_without_opening_anything(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = open(cx);
    let place = |cx: &VisualTestContext| shown(&window, cx).unwrap().0;
    // Its folder folded: its commit's row.
    window
        .update(&mut cx, |v, _, cx| {
            v.tabs[0].side.collapsed.insert("local:feature".into());
            v.tabs[0].side.relist(cx);
        })
        .unwrap();
    rename(Some(SectionKind::Local), &window, &mut cx);
    assert_eq!(place(&cx), Place::Row(sha(1)));
    // Branch / Tag hidden too: a box of its own.
    window.update(&mut cx, |v, _, _| v.tabs[0].hidden_columns.insert(Col::Labels)).unwrap();
    rename(None, &window, &mut cx);
    assert_eq!(place(&cx), Place::Float(PanelAt::Top));
    assert!(cx.update(|_, cx| Ui::get(cx).drawn("form-panel")));
    // The sidebar's row, asked from the graph.
    window
        .update(&mut cx, |v, _, cx| {
            v.tabs[0].side.collapsed.clear();
            v.tabs[0].side.relist(cx);
        })
        .unwrap();
    rename(None, &window, &mut cx);
    assert_eq!(place(&cx), side());
    assert!(!cx.update(|_, cx| Ui::get(cx).drawn("form-panel")), "one box at a time");
    window.update(&mut cx, |v, _, _| v.sidebar_narrow = true).unwrap();
    rename(Some(SectionKind::Local), &window, &mut cx);
    assert_eq!(place(&cx), Place::Float(PanelAt::Top));
}

#[gpui::test]
fn a_box_with_no_row_goes_in_the_place_of_the_menu_it_was_asked_from(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = open(cx);
    window
        .update(&mut cx, |v, _, _| {
            v.sidebar_narrow = true;
        })
        .unwrap();
    settle(&mut cx);
    right_click("chip:1:feature/lights", &mut cx);
    let at = cx.update(|_, cx| menu::last_origin(cx));
    window.update(&mut cx, |v, _, _| v.tabs[0].hidden_columns.insert(Col::Labels)).unwrap();
    pick("Rename feature/lights", &mut cx);
    let b = cx.update(|_, cx| Ui::get(cx).anchor("form-panel")).expect("the box");
    assert!((b.left() - at.x).abs() < px(9.) && (b.top() - at.y).abs() < px(9.), "{b:?} at {at:?}");
}

#[gpui::test]
fn a_taken_or_invalid_name_says_why_and_enter_does_nothing(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = open(cx);
    rename(Some(SectionKind::Local), &window, &mut cx);
    for (typed, why) in
        [("dev", "A branch named dev already exists"), ("a..b", "A branch name can't contain .."), ("", "")]
    {
        cx.simulate_keystrokes("secondary-a backspace");
        cx.simulate_input(typed);
        assert_eq!(shown(&window, &cx).unwrap().2, why);
        cx.simulate_keystrokes("enter");
        settle(&mut cx);
        assert_eq!(shown(&window, &cx).unwrap().1, typed, "still there");
    }
    assert!(sent(&window, &cx).is_empty());
    // The name it has is no error, and nothing to do.
    cx.simulate_input("feature/lights");
    assert_eq!(shown(&window, &cx).unwrap().2, "");
    cx.simulate_keystrokes("enter");
    settle(&mut cx);
    assert_eq!((shown(&window, &cx), sent(&window, &cx).len()), (None, 0));
}

#[gpui::test]
fn esc_drops_the_name_and_gives_the_keyboard_back(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = open(cx);
    window.update(&mut cx, |v, window, cx| v.focus_sidebar_filter(window, cx)).unwrap();
    settle(&mut cx);
    rename(None, &window, &mut cx);
    // Another takes its place: the keyboard still goes back to the filter.
    window.update(&mut cx, |v, w, cx| v.create_tag_at(sha(2), false, w, cx)).unwrap();
    settle(&mut cx);
    assert_eq!(shown(&window, &cx).unwrap().0, Place::Row(sha(2)));
    cx.simulate_input("v2");
    cx.simulate_keystrokes("escape");
    settle(&mut cx);
    assert_eq!((shown(&window, &cx), sent(&window, &cx).len()), (None, 0));
    let filter = window.update(&mut cx, |v, w, cx| v.tabs[0].side.filter.read(cx).is_focused(w)).unwrap();
    assert!(filter);
}

#[gpui::test]
fn leaving_it_drops_a_name_not_typed_and_keeps_one_that_is_without_the_write(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = open(cx);
    let away = point(px(1100.), px(700.));
    for panel in [Some(SectionKind::Local), None] {
        rename(panel, &window, &mut cx);
        cx.simulate_click(away, Modifiers::none());
        settle(&mut cx);
        assert_eq!(shown(&window, &cx), None, "the name it had");
        rename(panel, &window, &mut cx);
        cx.simulate_input("feature/lamps");
        cx.simulate_click(away, Modifiers::none());
        settle(&mut cx);
        assert_eq!(shown(&window, &cx).unwrap().1, "feature/lamps");
        assert!(!has_keys(&window, &mut cx), "it has let the keyboard go");
    }
    assert!(sent(&window, &cx).is_empty());
}

#[gpui::test]
fn the_window_losing_focus_keeps_it(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = open(cx);
    rename(Some(SectionKind::Local), &window, &mut cx);
    cx.deactivate_window();
    settle(&mut cx);
    assert_eq!(shown(&window, &cx).unwrap().1, "feature/lights");
}

#[gpui::test]
fn a_failed_write_is_said_in_the_box_with_what_was_typed(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = open(cx);
    rename(Some(SectionKind::Local), &window, &mut cx);
    cx.simulate_input("feature/lamps");
    cx.simulate_keystrokes("enter");
    answer(
        &window,
        &mut cx,
        Err(GbError::new(GbErrorKind::InvalidInput, "A branch named feature/lamps already exists")),
    );
    let said = |s: &str| Some((side(), "feature/lamps".to_string(), s.to_string()));
    assert_eq!(shown(&window, &cx), said("A branch named feature/lamps already exists"));
    assert_eq!(cx.update(|_, cx| toast::message(cx)), None, "not in a toast too");
    assert!(has_keys(&window, &mut cx));
    // Again as it is, then with something typed.
    cx.simulate_keystrokes("enter");
    answer(&window, &mut cx, Err(GbError::new(GbErrorKind::IndexLocked, "The index is locked")));
    assert!(shown(&window, &cx).unwrap().2.starts_with("Repository is locked: The index is locked"));
    assert!(cx.update(|_, cx| toast::message(cx)).is_some(), "the lock's way out is the toast's");
    cx.simulate_input("s");
    assert_eq!(shown(&window, &cx).unwrap().2, "");
    assert_eq!(sent(&window, &cx).len(), 2);
    // Dropped while it runs: its failure is a toast.
    cx.simulate_keystrokes("enter");
    cx.simulate_keystrokes("escape");
    settle(&mut cx);
    assert_eq!(shown(&window, &cx), None);
    answer(&window, &mut cx, Err(GbError::other("no such luck")));
    let toast = cx.update(|_, cx| toast::message(cx)).expect("a toast");
    assert!(toast.contains("no such luck"), "{toast}");
}

#[gpui::test]
fn a_read_meanwhile_keeps_whats_typed_and_follows_the_branch(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = open(cx);
    rename(None, &window, &mut cx);
    cx.simulate_input("feature/lamps");
    let mut moved = lists();
    moved["locals"][1]["target"] = json!(sha(3));
    window.update(&mut cx, |v, _, cx| read(v, moved.clone(), cx)).unwrap();
    settle(&mut cx);
    assert_eq!(shown(&window, &cx), Some((Place::Row(sha(3)), "feature/lamps".into(), String::new())));
    assert!(has_keys(&window, &mut cx), "on its new row, with the keyboard");
    moved["locals"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "name": "feature/lamps", "fullName": "refs/heads/feature/lamps", "target": sha(0) }));
    window.update(&mut cx, |v, _, cx| read(v, moved.clone(), cx)).unwrap();
    assert_eq!(shown(&window, &cx).unwrap().2, "A branch named feature/lamps already exists", "made meanwhile");
    cx.simulate_input("2");
    cx.simulate_keystrokes("enter");
    assert_eq!(sent(&window, &cx)[0]["params"]["expect"]["refs"][LIGHTS], sha(3), "checked where it is now");
    answer(&window, &mut cx, Err(GbError::other("no")));
    moved["locals"].as_array_mut().unwrap().remove(1);
    window.update(&mut cx, |v, _, cx| read(v, moved, cx)).unwrap();
    settle(&mut cx);
    assert_eq!(shown(&window, &cx), None);
    let toast = cx.update(|_, cx| toast::message(cx)).expect("a toast");
    assert_eq!(toast.as_ref(), "feature/lights no longer exists: nothing was renamed");
}

#[gpui::test]
fn create_branch_is_on_the_commits_row_and_checks_out_unless_ctrl_enter(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = open(cx);
    for (keys, checkout) in [("enter", true), ("secondary-enter", false)] {
        window.update(&mut cx, |v, w, cx| v.create_branch_at(sha(2), Some("refs/heads/dev".into()), w, cx)).unwrap();
        settle(&mut cx);
        assert_eq!(shown(&window, &cx).unwrap().0, Place::Row(sha(2)));
        assert_eq!(window.read_with(&cx, |v, _| v.tabs[0].selected).unwrap(), Some(2));
        cx.simulate_input("topic");
        cx.simulate_keystrokes(keys);
        let p = sent(&window, &cx).last().unwrap()["params"].clone();
        assert_eq!(
            (&p["name"], &p["start"], &p["startRef"]),
            (&json!("topic"), &json!(sha(2)), &json!("refs/heads/dev"))
        );
        assert_eq!(p["checkout"], checkout);
        assert_eq!(p["expect"], json!({ "head": null, "refs": { "refs/heads/topic": null } }));
        answer(&window, &mut cx, Ok(json!({ "outcome": null })));
        assert_eq!(shown(&window, &cx), None);
    }
}

#[gpui::test]
fn with_no_row_a_branch_and_a_tag_are_named_in_a_box_of_their_own(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = open(cx);
    // Not loaded.
    window.update(&mut cx, |v, w, cx| v.create_branch_at("b".repeat(40), None, w, cx)).unwrap();
    settle(&mut cx);
    assert_eq!(shown(&window, &cx).unwrap().0, Place::Float(PanelAt::Top));
    let title =
        |cx: &VisualTestContext| window.read_with(cx, |v, _| v.tabs[0].name_box.as_ref().unwrap().title()).unwrap();
    assert_eq!(title(&cx), "Create a branch at bbbbbbb");
    assert!(has_keys(&window, &mut cx));
    // A press on the box beside its field leaves it the keyboard; one elsewhere, with nothing typed, drops it.
    let b = cx.update(|_, cx| Ui::get(cx).anchor("form-panel")).expect("drawn");
    assert!((b.center().x - px(800.)).abs() < px(2.), "centred: {b:?}");
    cx.simulate_click(point(b.right() - px(5.), b.top() + px(5.)), Modifiers::none());
    settle(&mut cx);
    assert!(has_keys(&window, &mut cx));
    cx.simulate_input("dev");
    assert_eq!(shown(&window, &cx).unwrap().2, "A branch named dev already exists");
    // As any form's panel: with something typed, a press outside leaves it there, and the keyboard in it.
    cx.simulate_click(point(px(1100.), px(700.)), Modifiers::none());
    settle(&mut cx);
    assert_eq!(shown(&window, &cx).unwrap().1, "dev");
    assert!(has_keys(&window, &mut cx));
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_click(point(px(1100.), px(700.)), Modifiers::none());
    settle(&mut cx);
    assert_eq!(shown(&window, &cx), None);
    // An annotated tag's message goes in the same box.
    window
        .update(&mut cx, |v, w, cx| {
            v.tabs[0].hidden_columns.insert(Col::Labels);
            v.create_tag_at(sha(2), true, w, cx);
        })
        .unwrap();
    settle(&mut cx);
    assert_eq!(title(&cx), format!("Create a tag at {}", &sha(2)[..crate::model::SHORT_SHA]));
    cx.simulate_input("v1");
    assert_eq!(shown(&window, &cx).unwrap().2, "A tag named v1 already exists");
    cx.simulate_input(".1");
    cx.simulate_keystrokes("enter");
    settle(&mut cx);
    let on_message = |cx: &mut VisualTestContext| {
        window
            .update(cx, |v, w, cx| {
                let m = v.tabs[0].name_box.as_ref()?.message.clone()?;
                Some((m.read(cx).text().to_string(), m.read(cx).is_focused(w)))
            })
            .unwrap()
    };
    assert_eq!(on_message(&mut cx), Some((String::new(), true)));
    cx.simulate_keystrokes("enter");
    assert!(sent(&window, &cx).is_empty(), "not without a message");
    cx.simulate_input("Harbour");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("lights");
    cx.simulate_keystrokes("enter");
    let p = sent(&window, &cx)[0]["params"].clone();
    assert_eq!((&p["name"], &p["message"], &p["target"]), (&json!("v1.1"), &json!("Harbour\nlights"), &json!(sha(2))));
    answer(&window, &mut cx, Err(GbError::other("no")));
    assert_eq!(on_message(&mut cx), Some(("Harbour\nlights".into(), true)), "with its message, to try again");
    cx.simulate_keystrokes("enter");
    answer(&window, &mut cx, Ok(json!({ "outcome": null })));
    assert_eq!(shown(&window, &cx), None);
    assert_eq!(cx.update(|_, cx| toast::message(cx)).as_deref(), Some("Created annotated tag v1.1"));
}

#[gpui::test]
fn the_toolbars_branch_over_an_open_file_is_named_under_its_button_the_shortcuts_at_the_top(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = open(cx);
    window.update(&mut cx, |v, _, cx| v.tabs[0].diff = Some(crate::app::tests::unsaved_file(cx))).unwrap();
    settle(&mut cx);
    let button = cx.update(|_, cx| Ui::get(cx).anchor("tb-branch")).expect("the button");
    cx.simulate_click(button.center(), Modifiers::none());
    settle(&mut cx);
    assert_eq!(shown(&window, &cx).unwrap().0, Place::Float(PanelAt::Control("tb-branch".into())));
    assert!(window.read_with(&cx, |v, _| v.tabs[0].diff.is_some()).unwrap(), "the file stays");
    cx.simulate_keystrokes("escape");
    settle(&mut cx);
    cx.simulate_keystrokes("secondary-shift-n");
    settle(&mut cx);
    assert_eq!(shown(&window, &cx).unwrap().0, Place::Float(PanelAt::Top));
}

#[gpui::test]
fn create_file_with_no_list_is_a_box_and_one_in_a_list_takes_its_place(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = open(cx);
    window
        .update(&mut cx, |v, window, cx| {
            Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap().open_worktree = Some("/w".into());
            crate::commands::invoke("file.create", v, window, cx);
        })
        .unwrap();
    settle(&mut cx);
    assert_eq!(shown(&window, &cx).unwrap().0, Place::Float(PanelAt::Top));
    cx.simulate_input("../x");
    assert_eq!(shown(&window, &cx).unwrap().2, "The path can't leave the repository (..)");
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("docs/new.md");
    cx.simulate_keystrokes("enter");
    assert_eq!(sent(&window, &cx)[0]["params"]["path"], "docs/new.md");
    answer(&window, &mut cx, Err(GbError::new(GbErrorKind::InvalidInput, "docs/new.md already exists")));
    assert_eq!(
        shown(&window, &cx),
        Some((Place::Float(PanelAt::Top), "docs/new.md".into(), "docs/new.md already exists".into()))
    );
    window
        .update(&mut cx, |v, _, cx| {
            v.open_create_file_inline(None, None, cx);
            assert!(v.tabs[0].name_box.is_none() && v.tabs[0].create_file.is_some());
        })
        .unwrap();
    settle(&mut cx);
    assert!(!cx.update(|_, cx| Ui::get(cx).drawn("form-panel")), "its panel too");
    rename(None, &window, &mut cx);
    assert!(window.read_with(&cx, |v, _| v.tabs[0].create_file.is_none()).unwrap(), "never two");
}

/// Set upstream's picker names a remote branch the next push creates in its own search box.
#[gpui::test]
fn an_upstream_that_isnt_there_yet_is_typed_in_the_picker(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = open(cx);
    let start = |cx: &mut VisualTestContext| {
        window
            .update(cx, |v, _, cx| {
                let ctx = v.tabs[0].write_target();
                v.pick_upstream(ctx, "feature/lights".into(), cx);
            })
            .unwrap();
        settle(cx);
    };
    let last = |cx: &mut VisualTestContext| cx.update(|_, cx| picker::actions_shown(cx));
    let greyed = |label: &str, why: &str| vec![(label.to_string(), Some(why.to_string()))];
    start(&mut cx);
    assert_eq!(cx.update(|_, cx| picker::shown(cx)), ["None", "origin/main"]);
    assert_eq!(last(&mut cx).0, greyed("A branch the next push creates…", "Type its name above"));
    cx.simulate_input("a..b");
    let why = "A branch name can't contain ..";
    assert_eq!(last(&mut cx), (greyed(why, why), None));
    cx.simulate_keystrokes("enter");
    settle(&mut cx);
    assert!(sent(&window, &cx).is_empty() && cx.update(|_, cx| Ui::get(cx).picker.is_some()));
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("lamps");
    let made = "New branch \"origin/lamps\"".to_string();
    assert_eq!(last(&mut cx), (vec![(made, None)], Some(0)), "on the default remote, the cursor on it");
    cx.simulate_keystrokes("enter");
    settle(&mut cx);
    assert!(cx.update(|_, cx| Ui::get(cx).picker.is_none()), "it closes");
    let p = sent(&window, &cx)[0].clone();
    assert_eq!(p["method"], "setUpstream");
    assert_eq!(p["params"]["branch"], "feature/lights");
    assert_eq!(p["params"]["upstream"], json!({ "remote": "origin", "branch": "lamps" }));
}

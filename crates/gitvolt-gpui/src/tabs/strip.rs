//! The tab strip (`ui/src/tabs/`: `TabBar.tsx`, `useTabDrag.ts`, `tabGroups.ts`): a drag previews the strip a release would give, the others
//! sliding aside over 150 ms; a tab goes into a group, out of one, or onto another to make one; a group moves by its chip. The
//! strip scrolls under the wheel; a chip's rest shows its tabs; Rename is the inline field.
//!
//! What's pure here works on `Strip`, the tabs' ids and their groups, as the profile holds them.

use crate::ui::input::TextInput;
use crate::ui::lift::{HYSTERESIS, SLIDE, Slide, THRESHOLD};
use gpui::*;
use std::collections::HashMap;
use std::time::Duration;

mod actions;
mod drop;
mod keys;
mod model;
mod view;

use drop::{DragBox, TabDrop};
use model::Strip;
pub(crate) use view::strip;

const ONTO_EDGE: f32 = 0.3;
const ZONE: f32 = 0.4;
const ZONE_MAX: f32 = 44.;
/// `GROUP_LIST_DELAY_MS`, the strip's hover delay.
const LIST_DELAY: Duration = Duration::from_millis(400);
const LEAVE_GRACE: Duration = Duration::from_millis(120);
/// A drag this close to the strip's visible left or right edge scrolls it that way (`EDGE_ZONE_PX`).
const EDGE_ZONE: f32 = 40.;
/// The scroll per frame at the edge itself and past it (`EDGE_MAX_PX`).
const EDGE_MAX: f32 = 14.;

/// The strip's scroll per frame for a drag's pointer at `x`, its visible edges `left` and `right`: none outside the edge
/// zones, else toward that edge, faster the closer the pointer is, in whole px (web: `edgeScrollStep`).
fn edge_scroll_step(x: f32, left: f32, right: f32) -> f32 {
    let depth = if x < left + EDGE_ZONE {
        x - (left + EDGE_ZONE)
    } else if x > right - EDGE_ZONE {
        x - (right - EDGE_ZONE)
    } else {
        0.
    };
    if depth == 0. {
        return 0.;
    }
    depth.signum() * (EDGE_MAX * (depth.abs() / EDGE_ZONE).min(1.)).round().max(1.)
}

/// What a release at some offset gives.
#[derive(Clone, Debug)]
struct Preview {
    order: Vec<String>,
    color: Option<String>,
    onto: Option<String>,
    result: Option<Strip>,
}

#[derive(Clone)]
enum Plan {
    Tab { id: String, boxes: Vec<DragBox>, from: usize, entries: Vec<(Option<String>, Option<String>)> },
    Group { id: String, firsts: Vec<(String, String)>, from: usize, lefts: Vec<f32>, widths: Vec<f32> },
}

struct StripDrag {
    key: String,
    moving: Vec<String>,
    press_x: f32,
    /// Where the pointer is, and the strip's scroll when the drag began: a scroll since (the edge zones) moves the pointer
    /// through the content, not the measures.
    pointer_x: f32,
    scroll0: f32,
    active: bool,
    dx: f32,
    range: (f32, f32),
    strip: Strip,
    plan: Option<Plan>,
    lefts: HashMap<String, f32>,
    widths: HashMap<String, f32>,
    start: f32,
    held: Option<TabDrop>,
    preview: Option<Preview>,
    slides: HashMap<String, Slide>,
    /// Released: what's lifted slides to its slot, then the strip takes `result`.
    settle: Option<(Slide, Option<Strip>)>,
    /// The tab's id, when it's the tab that was pressed: a click activates it.
    click: Option<usize>,
}

#[derive(Default)]
pub(crate) struct StripState {
    drag: Option<StripDrag>,
    handle: ScrollHandle,
    /// The tab being renamed, by its id, and its field.
    pub(crate) renaming: Option<(u32, Entity<TextInput>)>,
    /// The chip whose list of tabs shows.
    pub(super) list: Option<String>,
    /// The pointer is on a chip, and on the list: moved from one to the other, either may hear of it first.
    on_chip: bool,
    on_list: bool,
    /// Its row with the keyboard, when ↓ on the chip opened it.
    pub(super) list_keys: Option<usize>,
    list_gen: u64,
    revealed: Option<u32>,
    /// Each tab's width when last drawn whole, by its state id: a collapse slides it from there.
    widths: HashMap<String, f32>,
    /// The tab or chip with the keyboard, by its strip key (`tab:<state id>`, `chip:<group id>`).
    pub(super) keys: Option<String>,
    /// The tab (its state id) or chip (`chip:<group id>`) a middle press went down on: its release there closes it
    /// (`auxclick`).
    pub(crate) middle: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::drop::{Kind, tab_drop_at};
    use super::model::Place;
    use super::view::edge_fades;
    use super::*;
    use serde_json::json;
    use std::prelude::v1::test;

    fn tab(g: Option<&str>, left: f32) -> DragBox {
        DragBox { kind: Kind::Tab(g.map(String::from)), left, width: 100. }
    }

    #[test]
    fn a_drag_near_an_edge_scrolls_that_way_faster_the_closer() {
        assert_eq!(edge_scroll_step(500., 0., 1000.), 0.);
        assert_eq!(edge_scroll_step(40., 0., 1000.), 0.);
        assert_eq!(edge_scroll_step(39.5, 0., 1000.), -1., "at least a px");
        assert_eq!(edge_scroll_step(20., 0., 1000.), -7.);
        assert_eq!(edge_scroll_step(-30., 0., 1000.), -14., "past the edge, the most");
        assert_eq!(edge_scroll_step(990., 0., 1000.), 11.);
    }

    #[test]
    fn a_tab_passes_another_past_its_far_edge_and_drops_onto_its_middle() {
        let items = [tab(None, 0.), tab(None, 100.), tab(None, 200.)];
        assert_eq!(tab_drop_at(&items, 0, 10., None), TabDrop::Gap { gap: 0, group: None });
        // Its leading edge at 40 is in the next one's middle.
        assert_eq!(tab_drop_at(&items, 0, 40., None), TabDrop::Onto(1));
        assert_eq!(tab_drop_at(&items, 0, 80., None), TabDrop::Gap { gap: 1, group: None });
        assert_eq!(tab_drop_at(&items, 2, -80., None), TabDrop::Gap { gap: 1, group: None });
    }

    #[test]
    fn a_tab_goes_into_a_group_past_its_chip_and_out_past_its_edge() {
        let chip = DragBox { kind: Kind::Chip("g".into()), left: 100., width: 34. };
        let items = [tab(None, 0.), chip, tab(Some("g"), 134.), tab(Some("g"), 234.)];
        let into = tab_drop_at(&items, 0, 45., None);
        assert_eq!(into, TabDrop::Gap { gap: 1, group: Some("g".into()) });
        // From inside: past the chip's far side it's out.
        assert_eq!(tab_drop_at(&items, 2, -50., None), TabDrop::Gap { gap: 1, group: None });
    }

    #[test]
    fn a_zone_is_held_past_its_edge() {
        let items = [tab(None, 0.), tab(None, 100.)];
        let held = TabDrop::Onto(1);
        // 28 is before the onto zone's start, but within hysteresis of it.
        assert_eq!(tab_drop_at(&items, 0, 28., Some(&held)), held);
        assert_eq!(tab_drop_at(&items, 0, 15., Some(&held)), TabDrop::Gap { gap: 0, group: None });
    }

    fn strip() -> Strip {
        Strip {
            tabs: vec!["a".into(), "b".into(), "c".into(), "d".into()],
            groups: vec![json!({ "id": "g", "name": "", "color": "blue", "collapsed": false, "tabs": ["b", "c"] })],
        }
    }

    #[test]
    fn placing_a_tab_leaves_and_joins_as_one_change() {
        let q = strip().place_tab("a", Some(&Place::After("b".into())), Some("g"));
        assert_eq!(q.tabs, ["b", "a", "c", "d"]);
        assert_eq!(q.groups[0]["tabs"], json!(["b", "a", "c"]));
        let q = strip().place_tab("c", Some(&Place::After("d".into())), None);
        assert_eq!(q.tabs, ["a", "b", "d", "c"]);
        assert_eq!(q.groups[0]["tabs"], json!(["b"]));
    }

    #[test]
    fn a_group_of_one_that_empties_goes() {
        let s = Strip {
            tabs: vec!["a".into(), "b".into()],
            groups: vec![json!({ "id": "g", "name": "", "color": "blue", "collapsed": false, "tabs": ["a"] })],
        };
        assert_eq!(s.place_tab("a", None, None).groups.len(), 0);
    }

    #[test]
    fn dropping_onto_a_tab_makes_a_group_or_joins_its() {
        let q = strip().group_onto("a", "d", "new", "red");
        assert_eq!(q.tabs, ["b", "c", "a", "d"]);
        assert_eq!(q.groups[1]["tabs"], json!(["a", "d"]));
        let q = strip().group_onto("d", "c", "new", "red");
        assert_eq!(q.groups.len(), 1);
        assert_eq!(q.groups[0]["tabs"], json!(["b", "c", "d"]));
    }

    #[test]
    fn a_group_moves_whole_past_others() {
        let q = strip().move_group("g", &Place::After("d".into()));
        assert_eq!(q.tabs, ["a", "d", "b", "c"]);
        let q = strip().move_group("g", &Place::Before("a".into()));
        assert_eq!(q.tabs, ["b", "c", "a", "d"]);
    }

    #[test]
    fn a_collapsed_groups_tabs_are_left_out_but_the_active_one() {
        let mut s = strip();
        s.groups[0]["collapsed"] = json!(true);
        assert_eq!(s.items(Some("c")), ["tab:a", "chip:g", "tab:c", "tab:d"]);
        assert_eq!(s.items(Some("a")), ["tab:a", "chip:g", "tab:d"]);
        // Laid out, they're there, hidden: their width slides to and from none.
        let hidden = |k: &str| (k.to_string(), k == "tab:b" || k == "tab:c");
        assert_eq!(s.laid_out(Some("a")), ["tab:a", "chip:g", "tab:b", "tab:c", "tab:d"].map(hidden));
    }

    #[test]
    fn an_edge_fades_with_tabs_past_it() {
        assert_eq!(edge_fades(0., 0.), (false, false), "all of them fit");
        assert_eq!(edge_fades(0., 300.), (false, true));
        assert_eq!(edge_fades(120., 300.), (true, true));
        assert_eq!(edge_fades(300., 300.), (true, false));
    }

    #[test]
    fn the_arrows_wrap_and_home_and_end_go_to_the_ends() {
        use super::keys::next_stop;
        assert_eq!(next_stop(3, 2, "right"), Some(0));
        assert_eq!(next_stop(3, 0, "left"), Some(2));
        assert_eq!(next_stop(3, 1, "home"), Some(0));
        assert_eq!(next_stop(3, 1, "end"), Some(2));
        assert_eq!(next_stop(3, 1, "down"), None);
        assert_eq!(next_stop(0, 0, "right"), None);
    }

    #[gpui::test]
    fn a_pressed_tab_takes_the_keyboard_and_the_arrows_move_it_without_switching(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 3);
        window
            .update(&mut cx, |v, _, cx| {
                let tab = crate::app::Tab::new(2, "second".into(), cx);
                v.tabs.push(tab);
            })
            .unwrap();
        cx.run_until_parked();
        let ids = window.read_with(&cx, |v, _| (v.tabs[0].state_id.clone(), v.tabs[1].state_id.clone())).unwrap();
        let keys =
            |cx: &mut gpui::VisualTestContext| window.read_with(cx, |v, _| v.strip_keys().map(String::from)).unwrap();
        let active = |cx: &mut gpui::VisualTestContext| window.read_with(cx, |v, _| v.active).unwrap();
        let first = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor("tabx:0").unwrap().center());
        cx.simulate_click(first, Modifiers::none());
        assert_eq!(keys(&mut cx), Some(format!("tab:{}", ids.0)));
        cx.simulate_keystrokes("right");
        assert_eq!(keys(&mut cx), Some(format!("tab:{}", ids.1)));
        assert_eq!(active(&mut cx), 0, "moving isn't switching");
        cx.simulate_keystrokes("right");
        assert_eq!(keys(&mut cx), Some(format!("tab:{}", ids.0)), "wrapping");
        cx.simulate_keystrokes("end enter");
        assert_eq!(active(&mut cx), 1);
        cx.simulate_keystrokes("home space");
        assert_eq!(active(&mut cx), 0);
        cx.simulate_keystrokes("shift-f10");
        assert!(cx.update(|_, cx| crate::ui::menu::is_target(&format!("tab:{}", 1), cx)), "the tab's menu");
        cx.simulate_keystrokes("escape");
        // A press elsewhere takes the keyboard back: the arrows are the graph's again.
        cx.simulate_click(point(px(1100.), px(500.)), Modifiers::none());
        assert_eq!(keys(&mut cx), None);
    }

    #[gpui::test]
    fn a_middle_click_closes_a_tab_on_its_release_there(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 3);
        window
            .update(&mut cx, |v, _, cx| {
                let tab = crate::app::Tab::new(2, "second".into(), cx);
                v.tabs.push(tab);
            })
            .unwrap();
        cx.run_until_parked();
        let count = |cx: &mut gpui::VisualTestContext| window.read_with(cx, |v, _| v.tabs.len()).unwrap();
        let tab = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor("tabx:0").unwrap().center());
        cx.simulate_mouse_down(tab, MouseButton::Middle, Modifiers::none());
        assert_eq!(count(&mut cx), 2, "not on the press");
        cx.simulate_mouse_up(point(px(1100.), px(500.)), MouseButton::Middle, Modifiers::none());
        assert_eq!(count(&mut cx), 2, "nor on a release elsewhere");
        cx.simulate_mouse_down(tab, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(tab, MouseButton::Middle, Modifiers::none());
        assert_eq!(count(&mut cx), 1);
    }

    /// The pointer goes from the chip into its list, and back, in one move each: the list stays, and a row in it opens its
    /// tab. Off both, it closes.
    #[gpui::test]
    fn a_chips_list_stays_as_the_pointer_goes_into_it(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 3);
        window
            .update(&mut cx, |v, _, cx| {
                for (id, name) in [(2, "a"), (3, "b")] {
                    let mut tab = crate::app::Tab::new(id, name.into(), cx);
                    tab.worktree = format!("/r/{name}");
                    tab.repo_path = tab.worktree.clone();
                    v.tabs.push(tab);
                }
                let tabs = [v.tabs[1].state_id.clone(), v.tabs[2].state_id.clone()];
                v.profile["tabGroups"] =
                    json!([{ "id": "w", "name": "Work", "color": "blue", "collapsed": false, "tabs": tabs }]);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let shown = |cx: &VisualTestContext| window.read_with(cx, |v, _| v.strip_ui.list.is_some()).unwrap();
        let go = |cx: &mut VisualTestContext, to: Point<Pixels>, wait: Duration| {
            cx.simulate_mouse_move(to, None, Modifiers::none());
            cx.executor().advance_clock(wait);
            cx.run_until_parked();
        };
        let chip = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor("tab-group:w").unwrap());
        let (on_chip, in_list) = (chip.center(), point(chip.left() + px(40.), chip.bottom() + px(18.)));
        go(&mut cx, on_chip, LIST_DELAY * 2);
        assert!(shown(&cx));
        go(&mut cx, in_list, LEAVE_GRACE * 3);
        assert!(shown(&cx), "into the list");
        go(&mut cx, on_chip, LEAVE_GRACE * 3);
        assert!(shown(&cx), "and back");
        go(&mut cx, point(px(600.), px(400.)), LEAVE_GRACE * 3);
        assert!(!shown(&cx), "off both");
        go(&mut cx, on_chip, LIST_DELAY * 2);
        go(&mut cx, in_list, LEAVE_GRACE * 3);
        cx.simulate_click(in_list, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            window.read_with(&cx, |v, _| (v.active, v.strip_ui.list.is_some())).unwrap(),
            (1, false),
            "its first tab"
        );
    }

    #[gpui::test]
    fn a_middle_click_on_a_chip_saves_and_closes_that_group_alone(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 3);
        window
            .update(&mut cx, |v, _, cx| {
                for (id, name) in [(2, "a"), (3, "b")] {
                    let mut tab = crate::app::Tab::new(id, name.into(), cx);
                    tab.repo_path = format!("/r/{name}");
                    tab.worktree = tab.repo_path.clone();
                    v.tabs.push(tab);
                }
                let of = |id: &str, tab: &crate::app::Tab| serde_json::json!({ "id": id, "name": id, "color": "blue", "collapsed": false, "tabs": [tab.state_id] });
                v.profile["tabGroups"] = serde_json::json!([of("w", &v.tabs[1]), of("i", &v.tabs[2])]);
                v.profile["savedGroups"] = serde_json::json!([]);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let left = |cx: &mut gpui::VisualTestContext| {
            let ids = |v: &serde_json::Value| -> Vec<String> {
                v.as_array().unwrap().iter().map(|g| g["id"].as_str().unwrap().to_string()).collect()
            };
            cx.run_until_parked();
            window
                .read_with(cx, |v, _| (v.tabs.len(), ids(&v.profile["tabGroups"]), ids(&v.profile["savedGroups"])))
                .unwrap()
        };
        let chip = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor("tab-group:w").unwrap().center());
        cx.simulate_mouse_down(chip, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(point(px(1100.), px(500.)), MouseButton::Middle, Modifiers::none());
        assert_eq!(left(&mut cx).0, 3, "not on a release elsewhere");
        cx.simulate_mouse_down(chip, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(chip, MouseButton::Middle, Modifiers::none());
        assert_eq!(left(&mut cx), (2, vec!["i".into()], vec!["w".into()]));
    }
}

use super::pointer::aims_at;
use super::row::{first_enabled, step};
use super::*;
use crate::Opened as _;
use std::cell::RefCell;
use std::prelude::v1::test;

type Log = Rc<RefCell<Vec<&'static str>>>;

fn rows(log: &Log) -> Vec<MenuRow> {
    let a = log.clone();
    let b = log.clone();
    let c = log.clone();
    vec![
        MenuRow::action("one", "One", "check", "first", move |_, _| a.borrow_mut().push("one")),
        MenuRow::action("off", "Off", "check", "", |_, _| {}).disabled("nope"),
        MenuRow::Separator,
        MenuRow::submenu(
            "sub",
            "Sub",
            "check",
            "more",
            vec![MenuRow::action("deep", "Deep", "check", "", move |_, _| b.borrow_mut().push("deep"))],
        ),
        MenuRow::action("two", "Two", "check", "", move |_, _| c.borrow_mut().push("two")),
    ]
}

struct Host {
    log: Log,
}
impl Render for Host {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        super::super::begin_frame(window, cx);
        let log = self.log.clone();
        let log2 = self.log.clone();
        div()
            .size_full()
            .relative()
            .child(super::super::anchor(
                "opener",
                div().id("opener").w(px(60.)).h(px(24.)).on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    open_below("opener", rows(&log2), OpenOptions::default(), window, cx);
                }),
            ))
            .child(div().id("field").w_full().h(px(400.)).on_mouse_down(MouseButton::Right, move |e, window, cx| {
                open_context(rows(&log), e.position, window, cx);
            }))
            .children(super::super::overlays(window, cx))
    }
}

fn open_window(cx: &mut TestAppContext) -> (VisualTestContext, Log) {
    cx.update(super::super::init);
    let log: Log = Rc::default();
    let host = log.clone();
    let window = cx
        .update(|cx| {
            let bounds = Bounds::new(point(px(0.), px(0.)), size(px(1000.), px(800.)));
            cx.open_window(
                WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
                move |_, cx| cx.new(|_| Host { log: host }),
            )
        })
        .opened(cx);
    let v = VisualTestContext::from_window(window.into(), cx);
    v.run_until_parked();
    (v, log)
}

fn levels(cx: &mut VisualTestContext) -> Vec<Vec<String>> {
    cx.update(|_, cx| shown(cx))
}

const FIRST: f32 = 200. + BORDER + PAD_Y + ROW_H / 2.;

fn row_y(i: usize) -> f32 {
    // One, Off, separator, Sub, Two.
    let heights = [ROW_H, ROW_H, SEP_H, ROW_H, ROW_H];
    200. + BORDER + PAD_Y + heights[..i].iter().sum::<f32>() + heights[i] / 2.
}

#[test]
fn the_aim_counts_a_move_into_the_submenus_edge_only() {
    let sub = Rect { left: 300., right: 500., top: 100., bottom: 400. };
    assert_eq!(aims_at((280., 150.), (290., 155.), sub), Some(true));
    assert_eq!(aims_at((280., 150.), (280., 180.), sub), Some(false), "straight down");
    assert_eq!(aims_at((280., 150.), (270., 150.), sub), Some(false), "away");
    assert_eq!(aims_at((280., 150.), (280., 150.), sub), None);
}

#[test]
fn stepping_skips_what_cant_be_used_and_wraps() {
    let log: Log = Rc::default();
    let r = rows(&log);
    assert_eq!(first_enabled(&r), 0);
    assert_eq!(step(&r, 0, true), 3);
    assert_eq!(step(&r, 4, true), 0);
    assert_eq!(step(&r, 0, false), 4);
    assert_eq!(start_index(&r, Some("two")), 4);
    assert_eq!(start_index(&r, Some("off")), 0);
}

#[gpui::test]
fn a_right_click_opens_and_a_row_click_picks_and_closes(cx: &mut TestAppContext) {
    let (mut cx, log) = open_window(cx);
    cx.simulate_mouse_down(point(px(100.), px(200.)), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(point(px(100.), px(200.)), MouseButton::Right, Modifiers::none());
    assert_eq!(levels(&mut cx), [["*One", "Off", "-", "Sub", "Two"]], "a still release doesn't pick");
    let at = point(px(150.), px(row_y(4)));
    cx.simulate_mouse_move(at, None, Modifiers::none());
    assert_eq!(levels(&mut cx)[0][4], "*Two");
    cx.simulate_click(at, Modifiers::none());
    assert_eq!(*log.borrow(), ["two"]);
    assert!(levels(&mut cx).is_empty());
}

#[gpui::test]
fn a_held_row_keeps_its_menu_until_it_is_released(cx: &mut TestAppContext) {
    let (mut cx, _) = open_window(cx);
    let hold: Rc<std::cell::Cell<Option<u64>>> = Rc::default();
    let runs: Rc<std::cell::Cell<u32>> = Rc::default();
    let (h, n) = (hold.clone(), runs.clone());
    cx.update(|window, cx| {
        open_context(
            vec![MenuRow::action("ask", "Ask", "check", "", move |_, cx| {
                n.set(n.get() + 1);
                h.set(arm::hold_row(cx));
            })],
            point(px(100.), px(200.)),
            window,
            cx,
        );
    });
    cx.simulate_click(point(px(150.), px(row_y(0))), Modifiers::none());
    assert!(hold.get().is_some());
    assert_eq!(levels(&mut cx).len(), 1, "the action asks later");
    assert_eq!(
        cx.update(|_, cx| Ui::get(cx).menu.as_ref().and_then(|m| m.held_row)),
        Some((0, 0)),
        "the row shows it's working"
    );
    cx.simulate_click(point(px(150.), px(row_y(0))), Modifiers::none());
    cx.simulate_keystrokes("enter");
    assert_eq!(runs.get(), 1, "a pick while it's held runs nothing");
    cx.update(|window, cx| arm::release_row(hold.get(), window, cx));
    assert!(levels(&mut cx).is_empty());
}

#[gpui::test]
fn an_armed_row_stays_armed_when_its_menu_rebuilds_in_place(cx: &mut TestAppContext) {
    let (mut cx, _) = open_window(cx);
    let extra = Rc::new(std::cell::Cell::new(false));
    let confirmed: Rc<std::cell::Cell<u32>> = Rc::default();
    let rows = {
        let (extra, confirmed) = (extra.clone(), confirmed.clone());
        move || {
            let confirmed = confirmed.clone();
            let mut rows = vec![MenuRow::action("go", "Go", "check", "", move |window, cx| {
                let confirmed = confirmed.clone();
                arm::request(
                    arm::ArmRequest::danger("Really go", "Go", "Go"),
                    arm::Origin::current(cx),
                    move |a, _, _| {
                        if a.ok {
                            confirmed.set(confirmed.get() + 1);
                        }
                    },
                    window,
                    cx,
                );
            })];
            // What every opening loads late: a row above it moves its index.
            if extra.get() {
                rows.insert(0, MenuRow::action("late", "Late", "check", "", |_, _| {}));
            }
            rows
        }
    };
    let build = rows.clone();
    cx.update(|window, cx| {
        open(
            rows(),
            (100., 200.),
            None,
            OpenOptions { build: Some(Rc::new(move |_| build())), ..Default::default() },
            None,
            window,
            cx,
        );
    });
    cx.simulate_click(point(px(150.), px(row_y(0))), Modifiers::none());
    assert!(cx.update(|_, cx| arm::armed_on_row(cx)), "the first click arms it");
    extra.set(true);
    cx.update(refresh);
    assert!(cx.update(|_, cx| arm::armed_on_row(cx)), "still armed after the rebuild");
    assert_eq!(
        cx.update(|_, cx| Ui::get(cx).menu.as_ref().and_then(|m| m.armed_row)),
        Some((0, 1)),
        "at its new place"
    );
    cx.update(|_, cx| arm::age_for_test(cx));
    cx.simulate_click(point(px(150.), px(row_y(1))), Modifiers::none());
    assert_eq!(confirmed.get(), 1, "the second click confirms it");
}

#[gpui::test]
fn press_drag_release_picks(cx: &mut TestAppContext) {
    let (mut cx, log) = open_window(cx);
    cx.simulate_mouse_down(point(px(100.), px(200.)), MouseButton::Right, Modifiers::none());
    let at = point(px(150.), px(row_y(0)));
    cx.simulate_mouse_move(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    assert_eq!(*log.borrow(), ["one"]);
}

#[gpui::test]
fn a_press_on_the_dropdowns_opener_toggles_it(cx: &mut TestAppContext) {
    let (mut cx, _) = open_window(cx);
    let at = point(px(10.), px(10.));
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    assert_eq!(levels(&mut cx).len(), 1, "open, and stays open after its press's release");
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    assert!(levels(&mut cx).is_empty(), "the second press closes it, and doesn't reopen");
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    assert_eq!(levels(&mut cx).len(), 1);
}

#[gpui::test]
fn the_keyboard_moves_opens_submenus_and_picks(cx: &mut TestAppContext) {
    let (mut cx, log) = open_window(cx);
    cx.simulate_mouse_down(point(px(100.), px(200.)), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(point(px(100.), px(200.)), MouseButton::Right, Modifiers::none());
    cx.simulate_keystrokes("down");
    assert_eq!(levels(&mut cx)[0][3], "*Sub", "past the disabled row and the separator");
    cx.simulate_keystrokes("right");
    assert_eq!(levels(&mut cx)[1], ["*Deep"]);
    cx.simulate_keystrokes("escape");
    assert_eq!(levels(&mut cx).len(), 1, "Esc closes the submenu first");
    cx.simulate_keystrokes("enter");
    cx.simulate_keystrokes("enter");
    assert_eq!(*log.borrow(), ["deep"]);
    assert!(levels(&mut cx).is_empty());
}

#[gpui::test]
fn home_and_end_in_an_empty_submenu_move_nowhere(cx: &mut TestAppContext) {
    let (mut cx, _) = open_window(cx);
    cx.update(|window, cx| {
        open_context(
            vec![MenuRow::submenu("sub", "Sub", "check", "", Vec::new())],
            point(px(100.), px(200.)),
            window,
            cx,
        )
    });
    cx.simulate_keystrokes("right home end");
    assert_eq!(levels(&mut cx).len(), 2);
}

#[gpui::test]
fn a_held_enter_picks_no_row(cx: &mut TestAppContext) {
    let (mut cx, log) = open_window(cx);
    cx.simulate_mouse_down(point(px(100.), px(200.)), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(point(px(100.), px(200.)), MouseButton::Right, Modifiers::none());
    crate::zoom::set_key_held(true);
    cx.simulate_keystrokes("enter");
    crate::zoom::set_key_held(false);
    assert!(log.borrow().is_empty(), "a repeat picks nothing");
    assert_eq!(levels(&mut cx).len(), 1);
    cx.simulate_keystrokes("enter");
    assert_eq!(*log.borrow(), ["one"]);
}

#[gpui::test]
fn a_submenu_opens_at_once_on_hover_and_survives_a_diagonal(cx: &mut TestAppContext) {
    let (mut cx, _) = open_window(cx);
    cx.simulate_mouse_down(point(px(100.), px(200.)), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(point(px(100.), px(200.)), MouseButton::Right, Modifiers::none());
    let (right, sub_y) = cx.update(|_, cx| (Ui::get(cx).menu.as_ref().unwrap().levels[0].rect().right, row_y(3)));
    // Onto Sub: open at once.
    cx.simulate_mouse_move(point(px(right - 40.), px(sub_y + 11.)), None, Modifiers::none());
    cx.simulate_mouse_move(point(px(right - 38.), px(sub_y + 11.)), None, Modifiers::none());
    assert_eq!(levels(&mut cx).len(), 2);
    // Toward the submenu, across Two: nothing changes yet.
    cx.simulate_mouse_move(point(px(right - 24.), px(row_y(4) - 11.)), None, Modifiers::none());
    assert_eq!(levels(&mut cx).len(), 2);
    assert_eq!(levels(&mut cx)[0][3], "*Sub");
    // Straight back up and down the rows: the row takes it at once.
    cx.simulate_mouse_move(point(px(right - 24.), px(row_y(0))), None, Modifiers::none());
    assert_eq!(levels(&mut cx).len(), 1);
    assert_eq!(levels(&mut cx)[0][0], "*One");
}

#[gpui::test]
fn a_row_that_asks_arms_in_place_and_its_second_pick_confirms(cx: &mut TestAppContext) {
    let (mut cx, _) = open_window(cx);
    let done: Rc<RefCell<Vec<bool>>> = Rc::default();
    let log = done.clone();
    cx.update(|window, cx| {
        let row = MenuRow::action("del", "Delete", "check", "", move |window, cx| {
            let log = log.clone();
            let origin = arm::Origin::current(cx);
            arm::request(
                arm::ArmRequest::danger("Click again to delete", "Delete?", "Delete"),
                origin,
                move |a, _, _| log.borrow_mut().push(a.ok),
                window,
                cx,
            );
        });
        open_context(vec![row], point(px(100.), px(200.)), window, cx);
    });
    cx.run_until_parked();
    let at = point(px(150.), px(FIRST));
    cx.simulate_click(at, Modifiers::none());
    assert!(cx.update(|_, cx| is_open(cx) && arm::armed_on_row(cx)), "armed, the menu stays");
    cx.update(|_, cx| arm::age_for_test(cx));
    cx.simulate_click(at, Modifiers::none());
    assert_eq!(*done.borrow(), [true]);
    assert!(!cx.update(|_, cx| is_open(cx)));
}

#[gpui::test]
fn the_wheel_outside_it_moves_nothing(cx: &mut TestAppContext) {
    let (mut cx, _) = open_window(cx);
    cx.simulate_mouse_down(point(px(100.), px(200.)), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(point(px(100.), px(200.)), MouseButton::Right, Modifiers::none());
    cx.simulate_event(ScrollEvent {
        position: point(px(900.), px(700.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(-40.))),
        ..Default::default()
    });
    assert_eq!(levels(&mut cx).len(), 1, "a scroll doesn't close it");
}

#[gpui::test]
fn a_click_where_it_opened_closes_it(cx: &mut TestAppContext) {
    let (mut cx, log) = open_window(cx);
    let at = point(px(100.), px(200.));
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    assert_eq!(levels(&mut cx).len(), 1);
    cx.simulate_click(at, Modifiers::none());
    assert!(levels(&mut cx).is_empty(), "the pointer's pixel is outside the menu");
    assert!(log.borrow().is_empty(), "and picked nothing");
}

#[gpui::test]
fn a_second_right_click_where_it_opened_closes_it_and_one_elsewhere_moves_it(cx: &mut TestAppContext) {
    let (mut cx, _) = open_window(cx);
    let right_click = |at: Point<Pixels>, cx: &mut VisualTestContext| {
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    };
    let at = point(px(100.), px(200.));
    right_click(at, &mut cx);
    assert_eq!(levels(&mut cx).len(), 1);
    right_click(at, &mut cx);
    assert!(levels(&mut cx).is_empty(), "closed, not opened again");
    right_click(at, &mut cx);
    assert_eq!(levels(&mut cx).len(), 1, "a third opens it");
    right_click(point(px(600.), px(300.)), &mut cx);
    assert_eq!(levels(&mut cx).len(), 1, "elsewhere, it opens there");
    let left = cx.update(|_, cx| Ui::get(cx).menu.as_ref().map(|m| m.levels[0].left));
    assert!(left.is_some_and(|l| l > 600.), "{left:?}");
}

//! What floats over a row's chips (`RefLabels.tsx`'s `Chip` and `LabelStack`): a hovered chip's untruncated copy, or, from
//! the row's first chip or its `+N`, the stack of every label, the first over that chip and the rest below it. It stays
//! while the pointer's on the chip, the `+N` or the float, and the row stays hovered under it, as the web's float is a DOM
//! child of the chip and of the row.
//!
//! GPUI tells a hover in paint order once a frame has painted: the chip the float now covers leaves before the float is
//! entered. So a leave only marks where the pointer isn't; the float closes once the move's or the frame's hovers have
//! all been told (`settle`).
//!
//! It's placed once, from its chip, as the web's is measured on mount; a wheel then moves it with its chip (the rows'
//! edges clip it), and the next hover change closes it if the pointer's no longer on it.

use crate::app::{GitVolt, Tab};
use crate::model::chip_refs;
use gpui::*;

/// `Float::chip` for the dimmed membership chip and the rebasing chip, which float their copy too: past any row's labels.
pub(crate) const DIM: usize = usize::MAX;
pub(crate) const REBASING: usize = usize::MAX - 1;

/// Where a float was put when it opened, and the rows' scroll then.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Placed {
    /// The float's left: its chip's, slid left where its labels would pass the table's right edge.
    pub(crate) left: Pixels,
    /// The float's top: its chip's, slid up at the bottom of the rows.
    pub(crate) top: Pixels,
    pub(crate) chip_top: Pixels,
    pub(crate) min_w: Pixels,
    pub(crate) scroll: Pixels,
}

/// What the pointer entered or left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Part {
    /// A resting chip, by its place in the row.
    Chip(usize),
    More,
    Float,
    /// One of the float's rows, by its label's place in the row.
    Row(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Float {
    pub(crate) row: usize,
    pub(crate) id: SharedString,
    /// The chip it floats from: the first, for a stack.
    pub(crate) chip: usize,
    pub(crate) stacked: bool,
    on_chip: bool,
    on_more: bool,
    on_float: bool,
    /// The float's row under the pointer.
    pub(crate) over: Option<usize>,
    /// The graph row's own hover, which the float takes from it: its leave waits for the float to go.
    pub(crate) row_in: bool,
    /// Set by the first frame that draws it.
    pub(crate) placed: std::cell::Cell<Option<Placed>>,
}

/// The tab's float and the branch focus it asked for.
#[derive(Default)]
pub(crate) struct ChipHover {
    pub(crate) float: Option<Float>,
    /// The refs it focused, and `Tab::branch_hover` once it had: another chip's focus since isn't its to end.
    focus: Option<(Vec<String>, u64)>,
    /// A menu opened from the float, at this pointer: the float stays until the pointer moves.
    pub(crate) hold: Option<Point<Pixels>>,
}

impl Float {
    fn new(row: usize, id: &SharedString, chip: usize, stacked: bool) -> Self {
        Self {
            row,
            id: id.clone(),
            chip,
            stacked,
            on_chip: false,
            on_more: false,
            on_float: false,
            over: None,
            row_in: true,
            placed: Default::default(),
        }
    }

    /// `part` of row `row` entered or left. `stacks`: the row has labels in a `+N`, so its first chip opens the stack.
    pub(crate) fn step(
        cur: Option<Float>,
        row: usize,
        id: &SharedString,
        part: Part,
        entered: bool,
        stacks: bool,
    ) -> Option<Float> {
        let ours = |f: &Float| f.row == row && f.id == *id;
        match (part, entered) {
            (Part::Chip(i), true) => {
                let stacked = stacks && i == 0;
                let mut f = cur
                    .filter(|f| ours(f) && f.chip == i && f.stacked == stacked)
                    .unwrap_or_else(|| Float::new(row, id, i, stacked));
                f.on_chip = true;
                Some(f)
            }
            (Part::More, true) => {
                let mut f = cur.filter(|f| ours(f) && f.stacked).unwrap_or_else(|| Float::new(row, id, 0, true));
                f.on_more = true;
                Some(f)
            }
            (_, _) => {
                let mut f = cur?;
                if ours(&f) {
                    match part {
                        Part::Chip(i) if f.chip == i => f.on_chip = false,
                        Part::More => f.on_more = false,
                        Part::Float => {
                            f.on_float = entered;
                            if !entered {
                                f.over = None;
                            }
                        }
                        Part::Row(k) if entered => {
                            f.on_float = true;
                            f.over = Some(k);
                        }
                        Part::Row(k) if f.over == Some(k) => f.over = None,
                        _ => {}
                    }
                }
                Some(f)
            }
        }
    }

    /// Once every hover of a move or a frame is told: gone when the pointer's on none of its parts.
    pub(crate) fn settle(self) -> Option<Float> {
        (self.on_chip || self.on_more || self.on_float).then_some(self)
    }

    /// The label whose branch is focused: the stack's row under the pointer (its first while it's still the resting chip),
    /// or the copy's chip.
    pub(crate) fn focus(&self) -> Option<usize> {
        if self.stacked {
            self.over.or(self.on_chip.then_some(0))
        } else {
            (self.on_chip || self.on_float).then_some(self.chip)
        }
    }
}

impl GitVolt {
    /// A chip's, the `+N`'s or the float's hover, on the active tab's row `row`.
    pub(super) fn ref_chip_hover(
        &mut self,
        row: usize,
        id: SharedString,
        part: Part,
        entered: bool,
        stacks: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let old = tab.chip_hover.float.take();
        let new = Float::step(old.clone(), row, &id, part, entered, stacks);
        if let Some(o) = old.as_ref().filter(|o| new.as_ref().is_none_or(|n| n.row != o.row || n.id != o.id)) {
            release(tab, o);
        }
        if new != old {
            cx.notify();
        }
        tab.chip_hover.float = new;
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            this.update(cx, |v, cx| v.settle_chip_hover(cx)).ok();
        });
    }

    fn settle_chip_hover(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if tab.chip_hover.hold.is_some() {
            return self.chip_focus(cx);
        }
        if let Some(f) = tab.chip_hover.float.take() {
            tab.chip_hover.float = f.clone().settle();
            if tab.chip_hover.float.is_none() {
                release(tab, &f);
                cx.notify();
            }
        }
        self.chip_focus(cx);
    }

    /// A menu opened from one of the float's rows, at `at`.
    pub(super) fn hold_chip_float(&mut self, at: Point<Pixels>) {
        if let Some(tab) = self.tabs.get_mut(self.active).filter(|t| t.chip_hover.float.is_some()) {
            tab.chip_hover.hold = Some(at);
        }
    }

    /// The pointer moved since the float's menu opened: the float goes if it's no longer under it.
    pub(super) fn release_chip_hold(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if tab.chip_hover.hold.take().is_some() {
            self.settle_chip_hover(cx);
        }
    }

    /// The rows scrolled: the float moves with its chip (`chip_float`), and goes once its chip has left them. Its chip and
    /// badge moved from under the pointer, whose next hover over the float or past it decides.
    pub(crate) fn scroll_chip_float(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let Some(f) = tab.chip_hover.float.as_mut() else { return };
        f.on_chip = false;
        f.on_more = false;
        let handle = tab.list.0.borrow().base_handle.clone();
        let list = handle.bounds();
        let gone = f.placed.get().is_some_and(|p| {
            let top = p.chip_top + (handle.offset().y - p.scroll);
            top + px(crate::metrics::chip_h()) <= list.top() || top >= list.bottom()
        });
        if gone || !f.on_float {
            let f = tab.chip_hover.float.take().expect("checked above");
            tab.chip_hover.hold = None;
            release(tab, &f);
            self.chip_focus(cx);
        }
        cx.notify();
    }

    /// Asks for the focus the float's hover wants, once it changes.
    fn chip_focus(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let want = tab.chip_hover.float.as_ref().and_then(|f| {
            let g = tab.graph.as_ref()?;
            let row = g.rows.get(f.row).filter(|r| r.id == f.id)?;
            let refs = match f.focus()? {
                DIM => vec![g.membership.get(f.row)?.as_ref()?.full_ref.clone()],
                k => chip_refs(row.chips.get(k)?),
            };
            Some(refs).filter(|r| !r.is_empty())
        });
        match (want, tab.chip_hover.focus.take()) {
            (Some(w), Some((s, at))) if w == s => tab.chip_hover.focus = Some((s, at)),
            (Some(w), _) => {
                self.hover_branch(Some(w.clone()), cx);
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    tab.chip_hover.focus = Some((w, tab.branch_hover));
                }
            }
            (None, Some((_, at))) if tab.branch_hover == at => self.hover_branch(None, cx),
            (None, _) => {}
        }
    }
}

/// The float's row gets back the leave it held, if the pointer left it meanwhile.
fn release(tab: &mut Tab, f: &Float) {
    if !f.row_in && tab.hover_chip.as_ref() == Some(&f.id) {
        tab.hover_chip = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn go(f: Option<Float>, part: Part, entered: bool) -> Option<Float> {
        Float::step(f, 3, &"c3".into(), part, entered, true)
    }

    #[test]
    fn the_first_chip_or_the_badge_opens_the_stack_and_the_others_their_copy() {
        let f = go(None, Part::Chip(0), true).unwrap();
        assert!(f.stacked && f.chip == 0);
        let f = go(None, Part::More, true).unwrap();
        assert!(f.stacked && f.chip == 0);
        let f = go(None, Part::Chip(1), true).unwrap();
        assert!(!f.stacked && f.chip == 1);
        // A single label (nothing in a `+N`): the first chip's copy.
        let f = Float::step(None, 3, &"c3".into(), Part::Chip(0), true, false).unwrap();
        assert!(!f.stacked);
    }

    #[test]
    fn it_stays_while_the_pointer_goes_from_the_chip_onto_the_float_whatever_order_the_hovers_come_in() {
        let open = go(None, Part::Chip(0), true);
        // The frame that paints the float: the chip it covers leaves first.
        let f = go(go(open.clone(), Part::Chip(0), false), Part::Float, true);
        assert!(f.clone().and_then(Float::settle).is_some());
        let f = go(go(open, Part::Float, true), Part::Chip(0), false);
        assert!(f.and_then(Float::settle).is_some());
    }

    #[test]
    fn it_stays_from_the_badge_onto_the_float_and_closes_once_the_pointer_is_on_none_of_them() {
        let f = go(go(go(None, Part::More, true), Part::More, false), Part::Float, true);
        let f = go(f, Part::Row(2), true).and_then(Float::settle).unwrap();
        assert_eq!(f.over, Some(2));
        let f = go(go(Some(f), Part::Row(2), false), Part::Float, false);
        assert_eq!(f.and_then(Float::settle), None);
    }

    #[test]
    fn the_focus_is_the_stack_row_under_the_pointer_or_the_copys_chip() {
        let f = go(None, Part::Chip(0), true).unwrap();
        assert_eq!(f.focus(), Some(0), "the resting chip, before the stack paints");
        let f = go(go(Some(f), Part::Chip(0), false), Part::Row(1), true).unwrap();
        assert_eq!(f.focus(), Some(1));
        let f = go(Some(f), Part::Row(1), false).unwrap();
        assert_eq!(f.focus(), None, "between rows: none, as the web's row leave ends it");
        let f = go(None, Part::More, true).unwrap();
        assert_eq!(f.focus(), None, "the badge has no branch");
        let f = go(go(go(None, Part::Chip(2), true), Part::Float, true), Part::Chip(2), false).unwrap();
        assert_eq!(f.focus(), Some(2));
    }

    use crate::app::tests::with_rows;
    use crate::model::Chip;
    use crate::ui::Ui;

    fn branch(name: &str) -> Chip {
        Chip {
            name: name.to_string().into(),
            head: false,
            local: true,
            remote: false,
            tag: false,
            remotes: Vec::new(),
            worktree: None,
            mismatch: None,
            ..Default::default()
        }
    }

    const NAMES: [&str; 3] =
        ["feature/an-extremely-long-branch-name", "feature/another-long-branch-name", "feature/a-third-long-one"];

    fn at(cx: &mut gpui::VisualTestContext, key: &str) -> Option<Bounds<Pixels>> {
        cx.update(|_, cx| Ui::get(cx).anchor(key))
    }

    fn mid(b: Bounds<Pixels>) -> Point<Pixels> {
        b.center()
    }

    #[gpui::test]
    fn the_first_chip_or_the_badge_floats_the_stack_which_stays_while_the_pointer_is_on_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, mut cx, _runtime) = with_rows(cx, 8);
        window
            .update(&mut cx, |v, _, cx| {
                let g = std::rc::Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
                g.rows.iter_mut().for_each(|r| r.kind = gitvolt_graph::NodeKind::Commit);
                g.rows[1].chips = NAMES.iter().map(|n| branch(n)).collect();
                g.rows[4].chips = vec![branch(NAMES[0])];
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let float =
            |cx: &mut gpui::VisualTestContext| window.read_with(cx, |v, _| v.tabs[0].chip_hover.float.clone()).unwrap();
        let move_to = |cx: &mut gpui::VisualTestContext, p: Point<Pixels>| {
            cx.simulate_mouse_move(p, None, Modifiers::none());
            cx.run_until_parked();
        };
        cx.simulate_mouse_move(point(px(1100.), px(800.)), None, Modifiers::none());
        cx.run_until_parked();
        let chip = at(&mut cx, &format!("chip:1:{}", NAMES[0])).expect("the first chip");
        let more = at(&mut cx, "chip-more:1").expect("a +N for the rest");
        assert!(at(&mut cx, &format!("chip:1:{}", NAMES[1])).is_none());

        move_to(&mut cx, mid(chip));
        let f = float(&mut cx).expect("open");
        assert!(f.stacked);
        // Once painted, the stack covers the chip: the pointer's on its first row, and it stays.
        move_to(&mut cx, mid(chip) + point(px(1.), px(0.)));
        assert_eq!(float(&mut cx).and_then(|f| f.over), Some(0));
        let stack = at(&mut cx, "chip-float").unwrap();
        assert_eq!((stack.left(), stack.top()), (chip.left(), chip.top()), "its first row over the chip");
        assert!(stack.right() >= more.right(), "never narrower than chip and +N");
        let rows: Vec<_> = NAMES.iter().map(|n| at(&mut cx, &format!("chip-float:1:{n}")).unwrap()).collect();
        assert_eq!(rows[0].size.height, chip.size.height);
        assert_eq!(rows[1].top(), rows[0].bottom(), "no gaps");
        assert!(rows.iter().all(|r| r.size.width == stack.size.width), "as wide as the widest");
        window
            .read_with(&cx, |v, _| {
                assert_eq!(
                    v.tabs[0].chip_hover.focus.as_ref().map(|f| f.0.clone()),
                    Some(vec![format!("refs/heads/{}", NAMES[0])])
                )
            })
            .unwrap();

        // Down into the third label's row, over the graph rows below: still open, that label's branch focused.
        move_to(&mut cx, mid(rows[2]));
        assert_eq!(float(&mut cx).and_then(|f| f.over), Some(2));
        window
            .read_with(&cx, |v, _| {
                assert_eq!(
                    v.tabs[0].chip_hover.focus.as_ref().map(|f| f.0.clone()),
                    Some(vec![format!("refs/heads/{}", NAMES[2])])
                )
            })
            .unwrap();

        // Its right-click is that label's menu, on the row it's in.
        cx.simulate_mouse_down(mid(rows[2]), MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(mid(rows[2]), MouseButton::Right, Modifiers::none());
        assert!(cx.update(|_, cx| crate::ui::menu::is_open(cx)
            && crate::ui::menu::is_target(&crate::menus::row_target(&format!("{:040}", 1)), cx)));
        let menu = cx.update(|_, cx| crate::ui::menu::shown(cx)).concat().join("|");
        assert!(menu.contains(NAMES[2]) && !menu.contains(NAMES[0]), "{menu}");
        cx.run_until_parked();
        assert!(float(&mut cx).is_some(), "the stack stays under its menu until the pointer moves");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();

        // Off it: gone, and so is the focus.
        move_to(&mut cx, point(px(1100.), rows[2].bottom() + px(60.)));
        assert_eq!(float(&mut cx), None);
        window.read_with(&cx, |v, _| assert!(v.tabs[0].chip_hover.focus.is_none())).unwrap();

        // The badge opens the same stack.
        move_to(&mut cx, mid(more));
        assert!(float(&mut cx).is_some_and(|f| f.stacked && f.chip == 0));
        move_to(&mut cx, mid(more) + point(px(1.), px(0.)));
        assert!(float(&mut cx).is_some(), "the stack now over the badge keeps it");
        move_to(&mut cx, point(px(1100.), rows[2].bottom() + px(60.)));
        assert_eq!(float(&mut cx), None);

        // A single label: its copy, no stack.
        let single = at(&mut cx, &format!("chip:4:{}", NAMES[0])).unwrap();
        move_to(&mut cx, mid(single));
        move_to(&mut cx, mid(single) + point(px(1.), px(0.)));
        let f = float(&mut cx).expect("its copy");
        assert!(!f.stacked);
        let copy = at(&mut cx, "chip-float").unwrap();
        assert_eq!((copy.origin, copy.size.height), (single.origin, single.size.height));
    }

    #[test]
    fn another_rows_chip_takes_over_and_a_late_leave_of_the_old_one_does_nothing() {
        let f = go(go(None, Part::Chip(0), true), Part::Float, true);
        let f = Float::step(f, 5, &"c5".into(), Part::Chip(0), true, false);
        let f = go(f, Part::Float, false).unwrap();
        assert_eq!((f.row, f.stacked), (5, false));
        assert!(f.settle().is_some());
    }

    #[gpui::test]
    fn a_wheel_moves_the_stack_with_its_chip_and_it_goes_once_the_chip_leaves_the_rows(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _runtime) = with_rows(cx, 60);
        window
            .update(&mut cx, |v, _, cx| {
                let g = std::rc::Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
                g.rows.iter_mut().for_each(|r| r.kind = gitvolt_graph::NodeKind::Commit);
                g.rows[3].chips = NAMES.iter().map(|n| branch(n)).collect();
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let float =
            |cx: &mut gpui::VisualTestContext| window.read_with(cx, |v, _| v.tabs[0].chip_hover.float.clone()).unwrap();
        let wheel = |cx: &mut gpui::VisualTestContext, at: Point<Pixels>, dy: f32| {
            cx.simulate_event(ScrollEvent {
                position: at,
                delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                ..Default::default()
            });
            cx.run_until_parked();
        };
        let chip = at(&mut cx, &format!("chip:3:{}", NAMES[0])).unwrap();
        cx.simulate_mouse_move(mid(chip), None, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_mouse_move(mid(chip) + point(px(1.), px(0.)), None, Modifiers::none());
        cx.run_until_parked();
        let before = at(&mut cx, "chip-float").unwrap();
        let row_h = px(crate::metrics::row_h());

        wheel(&mut cx, mid(chip), -crate::metrics::row_h());
        assert!(float(&mut cx).is_some(), "still open");
        let after = at(&mut cx, "chip-float").unwrap();
        assert_eq!(after.top(), before.top() - row_h, "moved with its chip");

        wheel(&mut cx, mid(chip), -3. * crate::metrics::row_h());
        assert_eq!(float(&mut cx), None, "its chip scrolled out of the rows");
    }
}

//! Moving the graph's columns: a header dragged sideways, the header menu's Move left and Move right, and Settings ›
//! Graph's Column order. The order itself is `model/order.rs`.

use super::{HeadContext, column_head};
use crate::app::{GitVolt, icon};
use crate::model::*;
use crate::settings::frame::{focus_ring, reorder_step};
use crate::settings::pages::Def;
use crate::theme;
use crate::ui::lift::{self, Slide, THRESHOLD, slide_to};
use crate::ui::menu::MenuRow;
use gpui::prelude::*;
use gpui::*;
use std::collections::HashMap;
use std::time::Instant;

/// The header's `Ui::anchor` name.
pub(super) const HEADER: &str = "graph-header";
/// The dragged header's.
const LIFTED: &str = "graph-header-lifted";

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Pressed,
    /// Past `THRESHOLD`.
    Dragging,
    /// Dropped or let go: every header slides to its place, and then this is over (`HeadDrag::columns`).
    Settling,
}

/// A column's header pressed and dragged as a tab is (`tabs/strip.rs`): it follows the pointer, and the others slide aside
/// to leave the gap it would land in. The rows wait for the drop, then take the new order at once.
pub(crate) struct HeadDrag {
    item: Col,
    phase: Phase,
    /// The header as it was at the press; once dropped, as it is now.
    head: HeadContext,
    /// Where along the header it was taken.
    grab: f32,
    dx: f32,
    /// The place it would take among what shows.
    to: usize,
    slides: HashMap<Col, Slide>,
}

impl HeadDrag {
    pub(crate) fn dragging(&self) -> bool {
        self.phase == Phase::Dragging
    }

    /// How far a column's header is from where `head` has it.
    fn offset(&self, col: Col, now: Instant) -> f32 {
        if self.dragging() && col.item() == self.item {
            self.dx
        } else {
            self.slides.get(&col).map_or(0., |s| s.now(now))
        }
    }

    fn sliding(&self, now: Instant) -> bool {
        self.slides.values().any(|s| s.running(now))
    }

    fn aim(&mut self, dx: f32, to: usize, cx: &App) {
        self.dx = dx;
        if to == self.to {
            return;
        }
        self.to = to;
        let cols = self.head.cols;
        let Some(order) = cols.placed(self.item, to) else { return };
        let next = cols.in_order(order);
        self.slides = slide_to(&self.slides, order.columns().map(|c| (c, next.x(c) - cols.x(c))), cx);
    }

    /// From where they are, every header slides to its place in `order`.
    fn settle(&mut self, order: ColumnOrder, cx: &App) {
        let now = Instant::now();
        let (was, next) = (self.head.cols, self.head.cols.in_order(order));
        let slide = |c: Col| (c, Slide::new(was.x(c) + self.offset(c, now) - next.x(c), 0., cx));
        self.slides = order.columns().map(slide).into_iter().collect();
        self.head.cols = next;
        self.phase = Phase::Settling;
    }

    /// The header's columns on the move, the dragged one over the others, and the next frame while any still slides; `None`
    /// once they're at rest.
    pub(super) fn columns(
        &self,
        this: &GitVolt,
        window: &Window,
        cx: &mut Context<GitVolt>,
    ) -> Option<Vec<AnyElement>> {
        let now = Instant::now();
        if self.sliding(now) {
            window.request_animation_frame();
        } else if !self.dragging() {
            return None;
        }
        let cols = self.head.cols;
        let left = |c: Col| px(cols.x(c) + self.offset(c, now));
        let (lifted, others): (Vec<Col>, Vec<Col>) =
            cols.order.columns().into_iter().filter(|c| cols.width(*c) > 0.).partition(|c| c.item() == self.item);
        let mut out: Vec<AnyElement> = others
            .into_iter()
            .map(|c| {
                let cell = column_head(this, c, &self.head, cx);
                div().absolute().top_0().h_full().left(left(c)).child(cell).into_any_element()
            })
            .collect();
        if let Some(first) = lifted.first().copied() {
            let cells: Vec<AnyElement> = lifted.into_iter().map(|c| column_head(this, c, &self.head, cx)).collect();
            let row = div().flex().h_full().children(cells);
            out.push(
                crate::ui::anchor(LIFTED, lift::lifted(theme::panel_bg(), row).left(left(first))).into_any_element(),
            );
        }
        Some(out)
    }
}

/// The header's column under `at`.
pub(super) fn column_under(cols: &Columns, at: Point<Pixels>, cx: &App) -> Option<Col> {
    let head = crate::ui::Ui::get(cx).anchor(HEADER)?;
    cols.at((at.x - head.left()).as_f32())
}

impl GitVolt {
    pub(super) fn start_head_drag(&mut self, head: &HeadContext, at: Point<Pixels>, cx: &App) {
        // Still sliding to its place: a press then is no drag, as in the tab strip.
        if self.head_drag.as_ref().is_some_and(|d| d.sliding(Instant::now())) {
            return;
        }
        let ui = crate::ui::Ui::get(cx);
        self.head_drag = ui.anchor(HEADER).zip(column_under(&head.cols, at, cx)).and_then(|(b, col)| {
            let item = col.item();
            Some(HeadDrag {
                item,
                phase: Phase::Pressed,
                head: head.clone(),
                grab: (at.x - b.left()).as_f32(),
                dx: 0.,
                to: head.cols.place(item)?,
                slides: HashMap::new(),
            })
        });
    }

    /// Esc, or the window lost the focus: everything slides back, and the release does nothing.
    pub(crate) fn cancel_head_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(d) = self.head_drag.as_mut().filter(|d| d.dragging()) else { return false };
        d.settle(d.head.cols.order, cx);
        cx.notify();
        true
    }

    pub(crate) fn blur_head_drag(&mut self, cx: &mut Context<Self>) {
        if !self.cancel_head_drag(cx) {
            self.head_drag.take_if(|d| d.phase == Phase::Pressed);
        }
    }

    pub(crate) fn on_head_drag(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let ui = crate::ui::Ui::get(cx);
        let Some((d, head)) = self.head_drag.as_mut().filter(|d| d.phase != Phase::Settling).zip(ui.anchor(HEADER))
        else {
            return;
        };
        if e.pressed_button != Some(MouseButton::Left) {
            return self.blur_head_drag(cx);
        }
        // In the header's own px, which a sideways scroll moves under the pointer.
        let along = (e.position.x - head.left()).as_f32() - d.grab;
        if !d.dragging() && along.abs() < THRESHOLD {
            return;
        }
        // Over the header, as far as the table shows it: a drop anywhere else moves nothing.
        let shown = self.tabs.get(self.active).map(|t| t.list.0.borrow().base_handle.bounds());
        let on = (head.top()..head.bottom()).contains(&e.position.y)
            && shown.is_some_and(|b| (b.left()..b.right()).contains(&e.position.x));
        let cols = d.head.cols;
        let Some(((dx, over), rest)) = cols.dragged(d.item, along, d.to).zip(cols.place(d.item)) else { return };
        let to = if on { over } else { rest };
        if d.dragging() && (dx, to) == (d.dx, d.to) {
            return;
        }
        d.phase = Phase::Dragging;
        d.aim(dx, to, cx);
        cx.notify();
    }

    pub(crate) fn end_head_drag(&mut self, cx: &mut Context<Self>) {
        self.head_drag.take_if(|d| d.phase == Phase::Pressed);
        let Some(d) = self.head_drag.as_mut().filter(|d| d.dragging()) else { return };
        let order = d.head.cols.placed(d.item, d.to).unwrap_or(self.column_order);
        d.settle(order, cx);
        if order != self.column_order {
            self.set_column_order(order, cx);
        }
        cx.notify();
    }

    fn set_column_order(&mut self, order: ColumnOrder, cx: &mut Context<Self>) {
        self.set_settings(|s| s["columnOrder"] = order.saved(), cx);
    }

    /// The header menu's rows that move `under`, the column under the pointer, and the default order back when it isn't.
    pub(super) fn move_rows(&self, this: &WeakEntity<GitVolt>, cols: &Columns, under: Option<Col>) -> Vec<MenuRow> {
        let row = |id: &'static str, label: &'static str, glyph, tip: String, to: Option<ColumnOrder>| {
            let weak = this.clone();
            MenuRow::action(id, label, glyph, tip, move |_, cx| {
                if let Some(to) = to {
                    weak.update(cx, |v, cx| v.set_column_order(to, cx)).ok();
                }
            })
        };
        let mut rows = Vec::new();
        if let Some(col) = under {
            let name = col.item_name();
            let what = if col.item() == Col::Graph { "columns" } else { "column" };
            for (id, label, glyph, side, right) in [
                ("column.moveLeft", "Move left", "arrow-left", "left", false),
                ("column.moveRight", "Move right", "arrow-right", "right", true),
            ] {
                let to = cols.stepped(col, right);
                let edge = to.is_none().then(|| format!("Nothing is {side} of the {name} {what}"));
                let tip = format!("Move the {name} {what} one place {side}, in every repository");
                rows.push(row(id, label, glyph, tip, to).disabled_if(edge));
            }
        }
        if self.column_order != ColumnOrder::default() {
            let tip = "Put the graph's columns back in their default order".to_string();
            rows.push(row("column.resetOrder", "Reset column order", "rotate-ccw", tip, Some(ColumnOrder::default())));
        }
        rows
    }
}

fn row_key(i: usize) -> String {
    format!("column-order:{i}")
}

/// A row's Tab stop goes by its column, so the keyboard stays with it as it moves; the first is the setting's own
/// (`reveal_setting`, ↺).
fn stop_key(col: Col) -> String {
    format!("column-order-{}", col.key())
}

/// Settings › Graph › Column order (web: `ColumnOrderControl.tsx`): the columns as rows, left to right from the top; drag
/// one, or Alt+↑/↓ on it.
pub(crate) fn order_control(
    this: &mut GitVolt,
    def: &'static Def,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let dragged = this.settings_ui.order_drag.filter(|d| d.moved).map(|d| d.at);
    let mut list = div()
        .id("column-order")
        .role(Role::List)
        .aria_label(def.label)
        .flex()
        .flex_col()
        .w(px(240.))
        .bg(theme::panel_bg())
        .border_1()
        .border_color(theme::section_border())
        .rounded(px(6.));
    for (i, col) in this.column_order.items().into_iter().enumerate() {
        let name = col.item_name();
        let focus = this.settings_stop(&stop_key(col), cx);
        if i == 0 {
            this.settings_ui.item_stops.insert(format!("input-{}", def.id), focus.clone());
        }
        let grip = focus_ring(
            div()
                .id(("column-order-grip", col as usize))
                .role(Role::Button)
                .aria_label(format!("Reorder {name}"))
                .flex()
                .flex_none()
                .size(px(20.))
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .cursor_grab()
                .hover(|d| d.bg(theme::hover_row()))
                .child(icon("grip-vertical", 14., theme::text_secondary())),
            &focus,
            3.,
            window,
        );
        list = list.child(crate::ui::anchor(
            row_key(i),
            div()
                .id(("column-order-row", col as usize))
                .role(Role::ListItem)
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(28.))
                .px(px(4.))
                .cursor_grab()
                .when(i > 0, |d| d.border_t_1().border_color(theme::section_border()))
                .when(dragged == Some(i), |d| d.bg(theme::selected_row()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, _, _, _| {
                        v.settings_ui.order_drag = Some(OrderDrag { at: i, moved: false, before: v.column_order });
                    }),
                )
                .on_key_down(cx.listener(move |v, e: &KeyDownEvent, window, cx| {
                    let Some(step) = reorder_step(e, true) else { return };
                    cx.stop_propagation();
                    if let Some(to) = i.checked_add_signed(step).filter(|to| *to < v.column_order.items().len()) {
                        v.set_column_order(v.column_order.moved(i, to), cx);
                        let f = v.settings_stop(&stop_key(col), cx);
                        window.focus(&f, cx);
                    }
                }))
                .child(grip)
                .child(div().flex_1().min_w_0().truncate().text_color(theme::text_normal()).child(name)),
        ));
    }
    list.into_any_element()
}

/// A row of Column order being dragged: where it is now, and the order it started from.
#[derive(Clone, Copy)]
pub(crate) struct OrderDrag {
    at: usize,
    moved: bool,
    before: ColumnOrder,
}

impl GitVolt {
    /// The row takes the place of the one the pointer's over, as the other lists' do.
    pub(crate) fn on_order_drag(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(d) = self.settings_ui.order_drag else { return };
        let ui = crate::ui::Ui::get(cx);
        let y = e.position.y;
        let Some(to) = (0..self.column_order.items().len())
            .find(|i| *i != d.at && ui.anchor(&row_key(*i)).is_some_and(|b| y >= b.top() && y < b.bottom()))
        else {
            return;
        };
        self.settings_ui.order_drag = Some(OrderDrag { at: to, moved: true, ..d });
        self.set_column_order(self.column_order.moved(d.at, to), cx);
    }

    /// Esc in a drag: the order it started from.
    pub(crate) fn cancel_order_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(d) = self.settings_ui.order_drag.filter(|d| d.moved) else { return false };
        self.settings_ui.order_drag = None;
        self.set_column_order(d.before, cx);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::with_rows;
    use crate::ui::{Ui, menu};
    use gitvolt_graph::NodeKind;
    use serde_json::{Value, json};
    use std::prelude::v1::test;
    use std::rc::Rc;

    type Fixture = (WindowHandle<GitVolt>, VisualTestContext, tokio::runtime::Runtime);

    /// Commits with a label on the first, in `order`, with no motion: a header is where it's going at once.
    fn fixture(cx: &mut TestAppContext, order: Value) -> Fixture {
        let (window, mut cx, runtime) = with_rows(cx, 6);
        cx.update(|_, cx| cx.set_reduce_motion(true));
        window
            .update(&mut cx, |v, _, cx| {
                let g = Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
                g.rows.iter_mut().for_each(|r| r.kind = NodeKind::Commit);
                g.rows[0].chips = vec![Chip { name: "main".into(), local: true, head: true, ..Default::default() }];
                v.settings = json!({ "columnOrder": order });
                v.settings_changed(cx);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        (window, cx, runtime)
    }

    fn order(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) -> String {
        window.read_with(cx, |v, _| v.column_order.items().map(Col::key).join(" ")).unwrap()
    }

    fn saved(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) -> Value {
        window.read_with(cx, |v, _| v.settings["columnOrder"].clone()).unwrap()
    }

    fn anchor(cx: &mut VisualTestContext, key: &str) -> Bounds<Pixels> {
        cx.update(|_, cx| Ui::get(cx).anchor(key)).unwrap_or_else(|| panic!("{key} is drawn"))
    }

    fn columns(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) -> Columns {
        let head = anchor(cx, HEADER);
        window
            .read_with(cx, |v, _| {
                let t = &v.tabs[0];
                let hidden = crate::forge::pipelines::hidden_columns(t, &v.profile, &v.settings);
                allocate_columns(
                    &t.column_prefs,
                    head.size.width.as_f32(),
                    &hidden,
                    t.graph.as_ref().unwrap().max_lanes,
                    false,
                )
                .in_order(v.column_order)
            })
            .unwrap()
    }

    /// `x` from the table's left, on the header.
    fn on_head(cx: &mut VisualTestContext, x: f32) -> Point<Pixels> {
        let head = anchor(cx, HEADER);
        point(head.left() + px(x), head.center().y)
    }

    fn press(cx: &mut VisualTestContext, at: Point<Pixels>) {
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    }

    /// The next frame's callbacks, and what they draw: how many there were.
    fn frame(cx: &mut VisualTestContext) -> usize {
        let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        ran
    }

    fn drag(cx: &mut VisualTestContext, from: f32, to: f32) {
        let (from, to) = (on_head(cx, from), on_head(cx, to));
        press(cx, from);
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }

    /// The headers' offsets from their places `at` a time: one before a slide has it where it starts.
    fn offsets(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext, at: Instant, cols: &[Col]) -> Vec<f32> {
        window
            .read_with(cx, |v, _| cols.iter().map(|c| v.head_drag.as_ref().unwrap().offset(*c, at)).collect())
            .unwrap()
    }

    /// Once every slide is over.
    fn after() -> Instant {
        Instant::now() + lift::SLIDE
    }

    /// Whether the last frame drew a header lifted.
    fn lifted(cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| Ui::get(cx).drawn(LIFTED))
    }

    fn dragging(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) -> bool {
        window.read_with(cx, |v, _| v.head_drag.as_ref().is_some_and(HeadDrag::dragging)).unwrap()
    }

    #[gpui::test]
    fn a_dragged_header_follows_the_pointer_over_the_gap_it_would_fill_and_the_rows_wait(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = fixture(cx, json!([]));
        let c = columns(&window, &mut cx);
        let before = order(&window, &mut cx);
        let (from, to) = (on_head(&mut cx, c.x(Col::Sha) + 5.), on_head(&mut cx, c.x(Col::Message) + 25.));
        press(&mut cx, from);
        cx.simulate_mouse_move(from + point(px(3.), px(0.)), MouseButton::Left, Modifiers::none());
        assert!(!dragging(&window, &mut cx), "a few pixels: a click");
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        assert!(dragging(&window, &mut cx));
        assert_eq!(window.read_with(&cx, |v, _| v.resizing()).unwrap(), Some(CursorStyle::ClosedHand));
        let all = [Col::Labels, Col::Graph, Col::Message, Col::Author, Col::Date];
        assert_eq!(
            offsets(&window, &mut cx, after(), &all),
            [0., 0., c.sha, c.sha, c.sha],
            "SHA's room, where it would land"
        );
        let tile = anchor(&mut cx, LIFTED);
        assert_eq!((tile.left(), tile.size.width), (on_head(&mut cx, c.x(Col::Message) + 20.).x, px(c.sha)));
        assert_eq!((order(&window, &mut cx), saved(&window, &mut cx)), (before, json!([])));
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        assert_eq!(
            saved(&window, &mut cx),
            json!(["labels", "graph", "sha", "message", "author", "date", "pipeline"]),
            "kept in the settings, for every repository"
        );
        cx.run_until_parked();
        assert!(!lifted(&mut cx));
    }

    #[gpui::test]
    fn a_drop_and_esc_slide_from_where_they_are_and_then_no_frame_is_asked_for(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = fixture(cx, json!([]));
        cx.update(|_, cx| cx.set_reduce_motion(false));
        let (c, before) = (columns(&window, &mut cx), Instant::now());
        let (from, to) = (on_head(&mut cx, c.x(Col::Sha) + 5.), on_head(&mut cx, c.x(Col::Date) + 25.));
        let settled = |cx: &mut VisualTestContext| {
            assert!(lifted(cx) && frame(cx) > 0, "sliding");
            std::thread::sleep(lift::SLIDE);
            frame(cx);
            assert!(!lifted(cx));
            assert_eq!(frame(cx), 0, "at rest");
        };
        for esc in [true, false] {
            press(&mut cx, from);
            cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
            assert_eq!(offsets(&window, &mut cx, before, &[Col::Date]), [0.], "aside, from its place");
            assert_eq!(offsets(&window, &mut cx, after(), &[Col::Date, Col::Sha]), [c.sha, 20. - c.date]);
            // The pointer at rest: once the others are aside, no frame is asked for.
            std::thread::sleep(lift::SLIDE);
            frame(&mut cx);
            assert_eq!(frame(&mut cx), 0, "nothing moves");
            if esc {
                cx.simulate_keystrokes("escape");
                assert_eq!(offsets(&window, &mut cx, before, &[Col::Date, Col::Sha]), [c.sha, 20. - c.date]);
            }
            cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
            assert_eq!(offsets(&window, &mut cx, after(), &[Col::Date, Col::Sha]), [0., 0.]);
            if !esc {
                assert_eq!(
                    offsets(&window, &mut cx, before, &[Col::Date, Col::Sha]),
                    [0., 20.],
                    "the way left to its gap"
                );
            }
            let now =
                if esc { "graph message author date pipeline sha" } else { "graph message author sha date pipeline" };
            assert_eq!(order(&window, &mut cx), now, "the rows don't wait for the slide");
            settled(&mut cx);
        }
    }

    #[gpui::test]
    fn branch_tag_and_graph_move_as_one_by_either_header(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = fixture(cx, json!([]));
        let c = columns(&window, &mut cx);
        let gap = |cx: &mut VisualTestContext| anchor(cx, "graph-pin").left() - anchor(cx, "chip:0:main").left();
        let apart = gap(&mut cx);
        let (from, to) = (on_head(&mut cx, 5.), on_head(&mut cx, 45.));
        press(&mut cx, from);
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        assert_eq!(offsets(&window, &mut cx, after(), &[Col::Labels, Col::Graph]), [40., 40.]);
        assert_eq!(anchor(&mut cx, LIFTED).size.width, px(c.labels + c.graph));
        cx.simulate_keystrokes("escape");
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        drag(&mut cx, 5., c.end() - 3.);
        assert_eq!(order(&window, &mut cx), "message author date pipeline sha graph");
        let c = columns(&window, &mut cx);
        assert_eq!(gap(&mut cx), apart, "the labels beside their nodes");
        let left = anchor(&mut cx, HEADER).left() + px(c.x(Col::Labels) + crate::metrics::cell_pad());
        assert_eq!(anchor(&mut cx, "chip:0:main").left(), left);
        drag(&mut cx, c.x(Col::Graph) + 15., 2.);
        assert_eq!(saved(&window, &mut cx), json!([]), "first again: the default");
    }

    #[gpui::test]
    fn esc_a_lost_focus_a_release_off_the_header_and_a_click_move_nothing(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = fixture(cx, json!([]));
        let c = columns(&window, &mut cx);
        let (from, to) = (on_head(&mut cx, c.x(Col::Sha) + 5.), on_head(&mut cx, 5.));
        let begin = |cx: &mut VisualTestContext| {
            press(cx, from);
            cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
            assert!(dragging(&window, cx));
            assert_eq!(offsets(&window, cx, after(), &[Col::Message]), [c.sha]);
        };
        let over = |cx: &mut VisualTestContext, at: Point<Pixels>| {
            cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
            assert!(!dragging(&window, cx) && !lifted(cx));
        };
        begin(&mut cx);
        cx.simulate_keystrokes("escape");
        assert!(!dragging(&window, &mut cx));
        cx.simulate_mouse_move(from, MouseButton::Left, Modifiers::none());
        assert!(!dragging(&window, &mut cx), "the same press starts nothing again");
        over(&mut cx, to);
        begin(&mut cx);
        window.update(&mut cx, |v, _, cx| v.blur_head_drag(cx)).unwrap();
        assert!(!dragging(&window, &mut cx));
        over(&mut cx, to);
        begin(&mut cx);
        let off = to + point(px(0.), px(60.));
        cx.simulate_mouse_move(off, MouseButton::Left, Modifiers::none());
        assert_eq!(offsets(&window, &mut cx, after(), &[Col::Message]), [0.], "no gap where a drop moves nothing");
        over(&mut cx, off);
        press(&mut cx, from);
        over(&mut cx, from);
        // The pin button's press is its own.
        let pin = anchor(&mut cx, "graph-pin").center();
        press(&mut cx, pin);
        over(&mut cx, pin);
        assert_eq!(saved(&window, &mut cx), json!([]));
    }

    #[gpui::test]
    fn a_moved_columns_edge_resizes_that_column_and_message_still_fills(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = fixture(cx, json!(["date", "graph", "pipeline", "message", "author", "sha"]));
        let c = columns(&window, &mut cx);
        assert_eq!(c.x(Col::Labels), c.date);
        drag(&mut cx, c.date, c.date + 30.);
        let after = columns(&window, &mut cx);
        assert_eq!((after.date, after.message), (c.date + 30., c.message - 30.));
        assert_eq!((after.labels, after.author, after.end()), (c.labels, c.author, c.end()));
        assert_eq!(order(&window, &mut cx), "date graph pipeline message author sha", "the edge moves nothing");
    }

    #[gpui::test]
    fn the_header_menu_moves_the_column_under_the_pointer_and_resets_the_order(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = fixture(cx, json!([]));
        let open = |cx: &mut VisualTestContext, x: f32| {
            let at = on_head(cx, x);
            cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
            cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
            let rows = cx.update(|_, cx| menu::shown(cx));
            rows[0].iter().map(|r| r.trim_start_matches('*').to_string()).collect::<Vec<_>>()
        };
        let c = columns(&window, &mut cx);
        let rows = open(&mut cx, c.x(Col::Date) + 5.);
        assert_eq!(rows[4..7], ["-", "Move left", "Move right"]);
        assert!(!rows.iter().any(|r| r == "Reset column order"));
        // Past the four columns to Move left.
        cx.simulate_keystrokes("down down down down enter");
        cx.run_until_parked();
        assert_eq!(order(&window, &mut cx), "graph message date author pipeline sha");
        assert_eq!(open(&mut cx, 5.)[4..8], ["-", "Move left", "Move right", "Reset column order"]);
        window
            .update(&mut cx, |v, _, cx| {
                let rows = v.move_rows(&cx.weak_entity(), &c, Some(Col::Labels));
                let MenuRow::Action(left) = &rows[0] else { panic!("an action") };
                assert_eq!(
                    left.disabled.as_deref(),
                    Some("Nothing is left of the Branch / Tag and Graph columns"),
                    "at the table's edge"
                );
                assert_eq!(v.move_rows(&cx.weak_entity(), &c, None).len(), 1, "past the last column: Reset alone");
            })
            .unwrap();
        cx.simulate_keystrokes("escape");
        window.update(&mut cx, |v, _, cx| v.set_column_order(ColumnOrder::default(), cx)).unwrap();
        assert_eq!(saved(&window, &mut cx), json!([]));
    }

    #[gpui::test]
    fn a_long_label_in_a_last_column_floats_inside_the_table(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = fixture(cx, json!(["pipeline", "message", "author", "date", "sha", "graph"]));
        let name = "feature/a-branch-name-much-longer-than-the-column-has-room-for-beside-the-graph";
        window
            .update(&mut cx, |v, _, cx| {
                let g = Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
                g.rows[0].chips[0].name = name.into();
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let chip = anchor(&mut cx, &format!("chip:0:{name}"));
        cx.simulate_mouse_move(chip.center(), None, Modifiers::none());
        cx.run_until_parked();
        window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
        cx.run_until_parked();
        let float = anchor(&mut cx, "chip-float");
        let table = anchor(&mut cx, HEADER);
        assert!(float.size.width > chip.size.width && float.left() < chip.left());
        assert!(float.right() <= table.right() + px(0.5), "{float:?} in {table:?}");
        assert!(float.contains(&chip.center()), "still under the pointer");
    }

    #[gpui::test]
    fn settings_moves_a_column_by_drag_and_by_keyboard_and_restores_the_default(cx: &mut TestAppContext) {
        use crate::settings::test_support::{focus_stop, open_on, stop_focused};
        let (window, mut cx, _rt) = open_on("graph", json!({ "columnOrder": [] }), json!({}), cx);
        window.update(&mut cx, |v, window, cx| v.show_settings(Some("columnOrder"), window, cx)).unwrap();
        cx.run_until_parked();
        assert!(stop_focused(&window, "column-order-graph", &mut cx), "a link to it starts on its first row");
        focus_stop(&window, "column-order-message", &mut cx);
        cx.simulate_keystrokes("alt-up");
        assert_eq!(order(&window, &mut cx), "message graph author date pipeline sha");
        assert!(stop_focused(&window, "column-order-message", &mut cx), "the keyboard goes along");
        cx.simulate_keystrokes("alt-up");
        assert_eq!(order(&window, &mut cx), "message graph author date pipeline sha", "nowhere further up");
        let carry = |cx: &mut VisualTestContext, esc: bool| {
            let (from, to) = (anchor(cx, &row_key(5)).center(), anchor(cx, &row_key(1)).center());
            cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
            if esc {
                cx.simulate_keystrokes("escape");
            }
            cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
        };
        carry(&mut cx, false);
        assert_eq!(order(&window, &mut cx), "message sha graph author date pipeline");
        carry(&mut cx, true);
        assert_eq!(order(&window, &mut cx), "message sha graph author date pipeline", "Esc puts it back");
        assert!(window.read_with(&cx, |v, _| v.settings_ui.open).unwrap(), "Settings stays open");
        let reset = anchor(&mut cx, "setting-reset:columnOrder").center();
        cx.simulate_click(reset, Modifiers::none());
        assert_eq!(saved(&window, &mut cx), json!([]));
    }
}

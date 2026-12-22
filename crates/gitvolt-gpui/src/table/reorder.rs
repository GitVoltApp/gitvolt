//! Moving the graph's columns: a header dragged sideways, the header menu's Move left and Move right, and Settings ›
//! Graph's Column order. The order itself is `model/order.rs`.

use crate::app::{GitVolt, icon};
use crate::model::*;
use crate::settings::frame::{focus_ring, reorder_step};
use crate::settings::pages::Def;
use crate::theme;
use crate::ui::menu::MenuRow;
use gpui::prelude::*;
use gpui::*;

/// The header's `Ui::anchor` name.
pub(super) const HEADER: &str = "graph-header";
const DRAG_THRESHOLD: f32 = 4.;
const LINE_W: f32 = 2.;

/// A column's header pressed, and past `DRAG_THRESHOLD` dragged. Nothing moves until the release.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HeadDrag {
    pub(crate) item: Col,
    from: Point<Pixels>,
    pub(crate) active: bool,
    /// The columns as they were at the press.
    cols: Columns,
    over: Option<ColumnDrop>,
}

impl HeadDrag {
    /// The line where it would land.
    pub(super) fn line(&self) -> Option<Div> {
        let drop = self.over.filter(|_| self.active)?;
        let left = (drop.line - LINE_W / 2.).clamp(0., self.cols.end() - LINE_W);
        Some(div().absolute().top_0().bottom_0().left(px(left)).w(px(LINE_W)).bg(theme::blue()))
    }
}

/// The header's column under `at`.
pub(super) fn column_under(cols: &Columns, at: Point<Pixels>, cx: &App) -> Option<Col> {
    let head = crate::ui::Ui::get(cx).anchor(HEADER)?;
    cols.at((at.x - head.left()).as_f32())
}

impl GitVolt {
    pub(super) fn start_head_drag(&mut self, cols: Columns, at: Point<Pixels>, cx: &App) {
        self.head_drag =
            column_under(&cols, at, cx).map(|c| HeadDrag { item: c.item(), from: at, active: false, cols, over: None });
    }

    /// The window lost the focus: the drag ends where it began, its release wherever it comes.
    pub(crate) fn blur_head_drag(&mut self, cx: &mut Context<Self>) {
        if self.head_drag.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn on_head_drag(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(d) = self.head_drag.as_mut() else { return };
        if e.pressed_button != Some(MouseButton::Left) {
            return self.blur_head_drag(cx);
        }
        if !d.active && (e.position.x - d.from.x).as_f32().abs() < DRAG_THRESHOLD {
            return;
        }
        // Over the header, as far as the table shows it: a drop anywhere else moves nothing.
        let list = self.tabs.get(self.active).map(|t| t.list.0.borrow().base_handle.bounds());
        let over = crate::ui::Ui::get(cx)
            .anchor(HEADER)
            .zip(list)
            .filter(|(head, list)| {
                (head.top()..head.bottom()).contains(&e.position.y)
                    && (list.left()..list.right()).contains(&e.position.x)
            })
            .and_then(|(head, _)| d.cols.drop_at(d.item, (e.position.x - head.left()).as_f32()));
        if !d.active || d.over != over {
            (d.active, d.over) = (true, over);
            cx.notify();
        }
    }

    pub(crate) fn end_head_drag(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.head_drag.take() else { return };
        if let Some(to) = d.over {
            self.set_column_order(self.column_order.beside(d.item, to.onto, to.after), cx);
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

    /// Commits with a label on the first, in `order`.
    fn fixture(cx: &mut TestAppContext, order: Value) -> Fixture {
        let (window, mut cx, runtime) = with_rows(cx, 6);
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

    fn drag(cx: &mut VisualTestContext, from: f32, to: f32) {
        let (from, to) = (on_head(cx, from), on_head(cx, to));
        press(cx, from);
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_dragged_header_lands_beside_the_one_it_is_over_and_nothing_moves_before(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = fixture(cx, json!([]));
        let c = columns(&window, &mut cx);
        let places = |cx: &mut VisualTestContext| (anchor(cx, "graph-pin"), anchor(cx, "chip:0:main"));
        let before = places(&mut cx);
        let (from, to) = (on_head(&mut cx, c.x(Col::Sha) + 5.), on_head(&mut cx, c.x(Col::Message) + 20.));
        press(&mut cx, from);
        cx.simulate_mouse_move(from + point(px(3.), px(0.)), MouseButton::Left, Modifiers::none());
        window.read_with(&cx, |v, _| assert!(!v.head_drag.as_ref().unwrap().active, "a few pixels: a click")).unwrap();
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        window
            .read_with(&cx, |v, _| {
                let d = v.head_drag.as_ref().unwrap();
                assert_eq!((d.item, d.over.unwrap().line), (Col::Sha, c.x(Col::Message)));
                assert!(d.line().is_some() && v.resizing() == Some(CursorStyle::ClosedHand));
            })
            .unwrap();
        assert_eq!((places(&mut cx), saved(&window, &mut cx)), (before, json!([])));
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            saved(&window, &mut cx),
            json!(["labels", "graph", "pipeline", "sha", "message", "author", "date"]),
            "kept in the settings, for every repository"
        );
        assert!(window.read_with(&cx, |v, _| v.head_drag.is_none()).unwrap());
    }

    #[gpui::test]
    fn branch_tag_and_graph_move_as_one_by_either_header(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = fixture(cx, json!([]));
        let c = columns(&window, &mut cx);
        let gap = |cx: &mut VisualTestContext| anchor(cx, "graph-pin").left() - anchor(cx, "chip:0:main").left();
        let apart = gap(&mut cx);
        drag(&mut cx, 5., c.end() - 3.);
        assert_eq!(order(&window, &mut cx), "pipeline message author date sha graph");
        let c = columns(&window, &mut cx);
        assert_eq!(gap(&mut cx), apart, "the labels beside their nodes");
        let left = anchor(&mut cx, HEADER).left() + px(c.x(Col::Labels) + crate::metrics::cell_pad());
        assert_eq!(anchor(&mut cx, "chip:0:main").left(), left);
        drag(&mut cx, c.x(Col::Graph) + 15., 2.);
        assert_eq!(saved(&window, &mut cx), json!([]), "first again, the hidden Pipeline status after it: the default");
    }

    #[gpui::test]
    fn esc_a_release_off_the_header_and_a_click_move_nothing(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = fixture(cx, json!([]));
        let c = columns(&window, &mut cx);
        let (from, to) = (on_head(&mut cx, c.x(Col::Sha) + 5.), on_head(&mut cx, 5.));
        press(&mut cx, from);
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_keystrokes("escape");
        assert!(window.read_with(&cx, |v, _| v.head_drag.is_none()).unwrap());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        press(&mut cx, from);
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        let off = to + point(px(0.), px(60.));
        cx.simulate_mouse_move(off, MouseButton::Left, Modifiers::none());
        assert!(window.read_with(&cx, |v, _| v.head_drag.as_ref().unwrap().line().is_none()).unwrap());
        cx.simulate_mouse_up(off, MouseButton::Left, Modifiers::none());
        press(&mut cx, from);
        cx.simulate_mouse_up(from, MouseButton::Left, Modifiers::none());
        // The pin button's press is its own.
        let pin = anchor(&mut cx, "graph-pin").center();
        press(&mut cx, pin);
        assert!(window.read_with(&cx, |v, _| v.head_drag.is_none()).unwrap());
        cx.simulate_mouse_up(pin, MouseButton::Left, Modifiers::none());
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
        assert_eq!(order(&window, &mut cx), "graph pipeline message date author sha");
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
        focus_stop(&window, "column-order-pipeline", &mut cx);
        cx.simulate_keystrokes("alt-up");
        assert_eq!(order(&window, &mut cx), "pipeline graph message author date sha");
        assert!(stop_focused(&window, "column-order-pipeline", &mut cx), "the keyboard goes along");
        cx.simulate_keystrokes("alt-up");
        assert_eq!(order(&window, &mut cx), "pipeline graph message author date sha", "nowhere further up");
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
        assert_eq!(order(&window, &mut cx), "pipeline sha graph message author date");
        carry(&mut cx, true);
        assert_eq!(order(&window, &mut cx), "pipeline sha graph message author date", "Esc puts it back");
        assert!(window.read_with(&cx, |v, _| v.settings_ui.open).unwrap(), "Settings stays open");
        let reset = anchor(&mut cx, "setting-reset:columnOrder").center();
        cx.simulate_click(reset, Modifiers::none());
        assert_eq!(saved(&window, &mut cx), json!([]));
    }
}

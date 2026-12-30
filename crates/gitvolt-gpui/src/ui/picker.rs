//! A small searchable list anchored under a button (`ui/src/ui/RefPicker.tsx`): the toolbar's branch picker, Set upstream, the
//! graph header's pin. Typing filters by substring; ↑, ↓ move, Enter picks, Esc closes, a press outside closes it. Opened
//! by a press: a release on an item picks it. While it's open it owns the keyboard, as a menu does.

use super::Ui;
use super::controls::clearable;
use super::input::{InputEvent, TextInput};
use super::tooltip::tip;
use crate::app::icon;
use crate::theme;
use crate::ui::scrollbar::OneAxis;
use gpui::prelude::*;
use gpui::*;
use std::rc::Rc;

const WIDTH: f32 = 300.;
const MAX_H: f32 = 360.;
const ROW_H: f32 = 24.;
const HEAD_H: f32 = 30.2 + 12.;

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct PickItem {
    pub(crate) id: SharedString,
    pub(crate) label: SharedString,
    pub(crate) detail: Option<SharedString>,
    pub(crate) icon: Option<&'static str>,
    pub(crate) current: bool,
    /// On or off by itself: a check or nothing in the icon's place, and a pick leaves the picker open, its items built again
    /// (`PickRequest::build`).
    pub(crate) checked: Option<bool>,
    pub(crate) tooltip: Option<SharedString>,
}

type OnPick = Rc<dyn Fn(&PickItem, &mut Window, &mut App)>;
type Build = Rc<dyn Fn(&App) -> Vec<PickItem>>;
pub(crate) type Typed = Rc<dyn Fn(&str, &App) -> PickAction>;

/// The toggle right of the search box (the branch picker's alphabetical or recent).
#[derive(Clone)]
pub(crate) struct PickToggle {
    pub(crate) icon: &'static str,
    pub(crate) label: SharedString,
    pub(crate) run: super::Action,
}

/// A row under the list, after a separator, never filtered (the branch picker's Visit branch in browser): ↓ past the
/// last item reaches it, Enter runs it. Greyed, with why, when `disabled`.
#[derive(Clone)]
pub(crate) struct PickAction {
    pub(crate) id: SharedString,
    pub(crate) label: SharedString,
    pub(crate) icon: &'static str,
    pub(crate) tooltip: SharedString,
    pub(crate) run: super::Action,
    pub(crate) disabled: Option<SharedString>,
}

/// The cursor on nothing: no item matches (and Enter mustn't run an action the user never moved to).
const NOWHERE: usize = usize::MAX;

pub(crate) struct PickRequest {
    /// What opened it: a press on it closes it, and it doesn't reopen.
    pub(crate) key: Option<SharedString>,
    /// The box it opens under.
    pub(crate) anchor: Bounds<Pixels>,
    pub(crate) items: Vec<PickItem>,
    /// Makes the items again after a pick of a `checked` one.
    pub(crate) build: Option<Build>,
    pub(crate) placeholder: SharedString,
    pub(crate) toggle: Option<PickToggle>,
    pub(crate) on_pick: OnPick,
    pub(crate) actions: Vec<PickAction>,
    /// An action after `actions`, made from what's typed (the Groups… list's New group, an upstream that isn't there yet). It
    /// runs with the picker open, the cursor then on the item it made, unless it closes it; nothing matching, the cursor
    /// starts on it unless it's greyed.
    pub(crate) typed: Option<Typed>,
}

pub(crate) struct Picker {
    key: Option<SharedString>,
    anchor: Bounds<Pixels>,
    items: Rc<Vec<PickItem>>,
    build: Option<Build>,
    toggle: Option<PickToggle>,
    on_pick: OnPick,
    /// `PickRequest::actions`, then `typed`'s.
    actions: Rc<Vec<PickAction>>,
    typed: Option<Typed>,
    input: Entity<TextInput>,
    shown: Rc<Vec<usize>>,
    cursor: usize,
    list: UniformListScrollHandle,
    return_to: Option<FocusHandle>,
    _keys: Subscription,
    bounds: Bounds<Pixels>,
}

/// `shown`: the items whose label holds the query.
fn filtered(items: &[PickItem], query: &str) -> Vec<usize> {
    let q = query.trim().to_lowercase();
    (0..items.len()).filter(|i| q.is_empty() || items[*i].label.to_lowercase().contains(&q)).collect()
}

fn current_of(items: &[PickItem], shown: &[usize]) -> usize {
    shown.iter().position(|i| items[*i].current).unwrap_or(0)
}

/// Where the cursor starts: `current_of`, or on nothing when nothing matches.
fn home(items: &[PickItem], shown: &[usize]) -> usize {
    if shown.is_empty() { NOWHERE } else { current_of(items, shown) }
}

/// The items and the action for `q`, just typed, and the cursor back at its start.
fn retype(q: &str, cx: &mut App) {
    let typed = Ui::get(cx).picker.as_ref().and_then(|p| p.typed.clone()).map(|make| make(q, cx));
    if let Some(p) = Ui::get_mut(cx).picker.as_mut() {
        let shown = filtered(&p.items, q);
        p.cursor = home(&p.items, &shown);
        p.shown = Rc::new(shown);
        if let Some(action) = typed {
            let on = action.disabled.is_none();
            p.set_typed(action);
            if p.cursor == NOWHERE && on {
                p.cursor = p.shown.len() + p.actions.len() - 1;
            }
        }
    }
    cx.refresh_windows();
}

impl Picker {
    /// `action` in the place of the last one, which was `typed`'s too.
    fn set_typed(&mut self, action: PickAction) {
        let mut actions = self.actions.to_vec();
        actions.pop();
        actions.push(action);
        self.actions = Rc::new(actions);
    }
}

/// The cursor one row down or up, over the items then the actions (`total` rows).
fn step(cursor: usize, down: bool, total: usize) -> usize {
    let last = total.saturating_sub(1);
    match (cursor, down) {
        (NOWHERE, true) => 0,
        (NOWHERE, false) => NOWHERE,
        (c, true) => (c + 1).min(last),
        (c, false) => c.saturating_sub(1),
    }
}

/// Opens it. A press on `key`'s control that closed it swallows this.
pub(crate) fn open(req: PickRequest, window: &mut Window, cx: &mut App) {
    if let (Some(k), Some(sw)) = (&req.key, &Ui::get(cx).swallow_anchor)
        && k == sw
    {
        return;
    }
    super::menu::close(window, cx);
    super::tooltip::hide(cx);
    let placeholder = req.placeholder;
    let input = cx.new(|cx| TextInput::new(cx).placeholder(placeholder).claim_arrows().claim_escape());
    let keys = cx.subscribe(&input, |input, e: &InputEvent, cx| match e {
        InputEvent::Changed => {
            let q = input.read(cx).text().to_string();
            retype(&q, cx);
            if let Some(p) = Ui::get(cx).picker.as_ref() {
                p.list.scroll_to_item(p.cursor.min(p.shown.len().saturating_sub(1)), ScrollStrategy::Nearest);
            }
        }
        InputEvent::Arrow { down, .. } => {
            if let Some(p) = Ui::get_mut(cx).picker.as_mut() {
                p.cursor = step(p.cursor, *down, p.shown.len() + p.actions.len());
                if p.cursor < p.shown.len() {
                    p.list.scroll_to_item(p.cursor, ScrollStrategy::Nearest);
                }
            }
            cx.refresh_windows();
        }
        InputEvent::Submit { .. } => {
            cx.defer(|cx| {
                let Some(w) = cx.active_window() else { return };
                w.update(cx, |_, window, cx| pick_cursor(window, cx)).ok();
            });
        }
        InputEvent::Escape => {
            cx.defer(|cx| {
                let Some(w) = cx.active_window() else { return };
                w.update(cx, |_, window, cx| close(window, cx)).ok();
            });
        }
        _ => {}
    });
    let shown = filtered(&req.items, "");
    let cursor = home(&req.items, &shown);
    let list = UniformListScrollHandle::new();
    list.scroll_to_item(cursor, ScrollStrategy::Center);
    let mut actions = req.actions;
    actions.extend(req.typed.as_ref().map(|make| make("", cx)));
    let return_to = window.focused(cx);
    window.focus(&input.read(cx).focus.clone(), cx);
    Ui::get_mut(cx).picker = Some(Picker {
        key: req.key,
        anchor: req.anchor,
        items: Rc::new(req.items),
        build: req.build,
        toggle: req.toggle,
        on_pick: req.on_pick,
        actions: Rc::new(actions),
        typed: req.typed,
        input,
        shown: Rc::new(shown),
        cursor,
        list,
        return_to,
        _keys: keys,
        bounds: Bounds::default(),
    });
    cx.refresh_windows();
}

/// Where the menu it's chosen from is: it takes that menu's place.
pub(crate) fn in_menus_place(cx: &App) -> Bounds<Pixels> {
    let at = super::menu::last_origin(cx);
    Bounds::new(point(at.x, at.y - px(4.)), size(px(0.), px(0.)))
}

/// Opens it under a control marked with `ui::anchor(key, ..)`, or at (`fallback`).
pub(crate) fn open_below(
    key: impl Into<SharedString>,
    items: Vec<PickItem>,
    placeholder: impl Into<SharedString>,
    toggle: Option<PickToggle>,
    on_pick: impl Fn(&PickItem, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    open_below_with(key, items, placeholder, toggle, Vec::new(), on_pick, window, cx);
}

/// `open_below`, with `actions` under the list.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_below_with(
    key: impl Into<SharedString>,
    items: Vec<PickItem>,
    placeholder: impl Into<SharedString>,
    toggle: Option<PickToggle>,
    actions: Vec<PickAction>,
    on_pick: impl Fn(&PickItem, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let key: SharedString = key.into();
    let anchor =
        Ui::get(cx).anchor(&key).unwrap_or_else(|| Bounds::new(point(px(200.), px(100.)), size(px(0.), px(0.))));
    open(
        PickRequest {
            key: Some(key),
            anchor,
            items,
            build: None,
            placeholder: placeholder.into(),
            toggle,
            on_pick: Rc::new(on_pick),
            actions,
            typed: None,
        },
        window,
        cx,
    );
}

fn is_open(cx: &App) -> bool {
    Ui::get(cx).picker.is_some()
}

pub(crate) fn is_open_on(key: &str, cx: &App) -> bool {
    Ui::get(cx).picker.as_ref().is_some_and(|p| p.key.as_deref() == Some(key))
}

/// For the toggle: the items anew, the cursor back on the current one.
pub(crate) fn set_items(items: Vec<PickItem>, toggle: Option<PickToggle>, cx: &mut App) {
    let Some(q) = Ui::get(cx).picker.as_ref().map(|p| p.input.read(cx).text().to_string()) else { return };
    if let Some(p) = Ui::get_mut(cx).picker.as_mut() {
        let shown = filtered(&items, &q);
        p.cursor = home(&items, &shown);
        p.shown = Rc::new(shown);
        p.items = Rc::new(items);
        p.toggle = toggle;
        p.list.scroll_to_item(p.cursor.min(p.shown.len().saturating_sub(1)), ScrollStrategy::Center);
    }
    cx.refresh_windows();
}

pub(crate) fn close(window: &mut Window, cx: &mut App) {
    let Some(p) = Ui::get_mut(cx).picker.take() else { return };
    if let Some(back) = p.return_to {
        window.focus(&back, cx);
    }
    cx.refresh_windows();
}

fn pick_at(index: usize, window: &mut Window, cx: &mut App) {
    let Some(p) = Ui::get(cx).picker.as_ref() else { return };
    let Some(item) = p.items.get(index).cloned() else { return };
    let run = p.on_pick.clone();
    if item.checked.is_some() {
        run(&item, window, cx);
        return rebuild(false, cx);
    }
    close(window, cx);
    run(&item, window, cx);
}

/// The items as they are after a pick: the filter stays, and the cursor, unless one was `made`, which takes it.
fn rebuild(made: bool, cx: &mut App) {
    let Some(p) = Ui::get(cx).picker.as_ref() else { return };
    let Some(build) = p.build.clone() else { return };
    let (q, items) = (p.input.read(cx).text().to_string(), build(cx));
    let typed = p.typed.clone().map(|make| make(&q, cx));
    if let Some(p) = Ui::get_mut(cx).picker.as_mut() {
        p.shown = Rc::new(filtered(&items, &q));
        let new = |i: &usize| made && !p.items.iter().any(|had| had.id == items[*i].id);
        let last = (p.shown.len() + p.actions.len()).saturating_sub(1);
        p.cursor = p.shown.iter().position(new).unwrap_or(p.cursor.min(last));
        p.items = Rc::new(items);
        if let Some(action) = typed {
            p.set_typed(action);
        }
        if made {
            p.list.scroll_to_item(p.cursor.min(p.shown.len().saturating_sub(1)), ScrollStrategy::Nearest);
        }
    }
    super::tooltip::hide(cx);
    cx.refresh_windows();
}

fn pick_cursor(window: &mut Window, cx: &mut App) {
    let Some(p) = Ui::get(cx).picker.as_ref() else { return };
    let (item, action) = (p.shown.get(p.cursor).copied(), p.cursor.wrapping_sub(p.shown.len()));
    match item {
        Some(index) => pick_at(index, window, cx),
        None => run_action(action, window, cx),
    }
}

/// Runs action `k` unless it's greyed: the picker closes first, but for `typed`'s.
fn run_action(k: usize, window: &mut Window, cx: &mut App) {
    let Some(p) = Ui::get(cx).picker.as_ref() else { return };
    let Some(a) = p.actions.get(k).filter(|a| a.disabled.is_none()).cloned() else { return };
    if p.typed.is_some() && k + 1 == p.actions.len() {
        (a.run)(window, cx);
        return rebuild(true, cx);
    }
    close(window, cx);
    (a.run)(window, cx);
}

/// For a script: where an item's row is, and the picker's items as text.
pub(crate) fn row_point(text: &str, cx: &App) -> Option<Point<Pixels>> {
    let p = Ui::get(cx).picker.as_ref()?;
    let row = p.shown.iter().position(|i| p.items[*i].label.contains(text))?;
    let top = p.bounds.origin.y.as_f32() + HEAD_H + row as f32 * ROW_H + ROW_H / 2.;
    Some(point(p.bounds.origin.x + px(40.), px(top)))
}

/// For the real-input flows: the rows shown and the point to press.
pub(crate) fn rows_at(cx: &App) -> Vec<serde_json::Value> {
    let Some(p) = Ui::get(cx).picker.as_ref() else { return Vec::new() };
    p.shown.iter().enumerate().map(|(row, i)| serde_json::json!({ "label": p.items[*i].label.to_string(), "x": p.bounds.origin.x.as_f32() + 40., "y": p.bounds.origin.y.as_f32() + HEAD_H + row as f32 * ROW_H + ROW_H / 2. })).collect()
}

pub(crate) fn shown(cx: &App) -> Vec<String> {
    Ui::get(cx).picker.as_ref().map_or(Vec::new(), |p| p.shown.iter().map(|i| p.items[*i].label.to_string()).collect())
}

/// A press outside closes it; on what opened it, the opener's own handler doesn't open it again.
pub(super) fn on_press(e: &MouseDownEvent, window: &mut Window, cx: &mut App) {
    let Some(p) = Ui::get(cx).picker.as_ref() else {
        return;
    };
    if p.bounds.contains(&e.position) {
        return;
    }
    let on_opener = p.key.clone().filter(|_| p.anchor.contains(&e.position));
    if let Some(k) = on_opener {
        Ui::get_mut(cx).swallow_anchor = Some(k);
    }
    close(window, cx);
}

pub(super) fn element(window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let p = Ui::get(cx).picker.as_ref()?;
    let vp = window.viewport_size();
    let (items, shown, cursor, actions) = (p.items.clone(), p.shown.clone(), p.cursor, p.actions.clone());
    let count = shown.len();
    let foot_h = if actions.is_empty() { 0. } else { actions.len() as f32 * ROW_H + 9. };
    let list_h = if count == 0 { 30.2 } else { (count as f32 * ROW_H + 4.).min(MAX_H - 2. - HEAD_H - foot_h) };
    let h = HEAD_H + list_h + foot_h + 2.;
    let left = (vp.width.as_f32() - WIDTH - 4.).min(p.anchor.left().as_f32()).max(4.);
    let top = (vp.height.as_f32() - h - 4.).min(p.anchor.bottom().as_f32() + 4.).max(4.);
    let input = p.input.clone();
    let toggle = p.toggle.clone();
    let list_handle = p.list.clone();
    let on_clear = input.clone();
    let head = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .m(px(6.))
        .child(
            clearable(
                "picker-input",
                &input,
                move |_, cx| {
                    on_clear.update(cx, |i, cx| i.set_text("", cx));
                    retype("", cx);
                },
                window,
                cx,
            )
            .h(px(30.2)),
        )
        .children(toggle.map(|t| {
            let run = t.run.clone();
            tip(
                t.label.clone(),
                div()
                    .id("picker-toggle")
                    .flex()
                    .flex_none()
                    .size(px(22.))
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::hover_row()))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(move |_, window, cx| run(window, cx))
                    .child(icon(t.icon, 14., theme::text_secondary())),
            )
        }));
    let body: AnyElement = if count == 0 {
        div().px(px(10.)).py(px(6.)).text_color(theme::text_disabled()).child("No matches").into_any_element()
    } else {
        uniform_list("picker-list", count, move |range, _, _| {
            range
                .map(|row| {
                    let i = shown[row];
                    let item = &items[i];
                    let on = row == cursor;
                    let color = if on { theme::text_selected() } else { theme::text_normal() };
                    let el = div()
                        .id(("picker-item", i))
                        .flex()
                        .w_full()
                        .h(px(ROW_H))
                        .items_center()
                        .gap(px(6.))
                        .px(px(10.))
                        .whitespace_nowrap()
                        .cursor_pointer()
                        .text_color(color)
                        .when(on, |d| d.bg(theme::selected_row()))
                        .on_mouse_move(move |_, _, cx| {
                            if let Some(p) = Ui::get_mut(cx).picker.as_mut()
                                && p.cursor != row
                            {
                                p.cursor = row;
                                cx.refresh_windows();
                            }
                        })
                        .on_mouse_up(MouseButton::Left, move |_, window, cx| pick_at(i, window, cx))
                        .children(match item.checked {
                            Some(true) => Some(icon("check", 13., color).into_any_element()),
                            Some(false) => Some(div().flex_none().size(px(13.)).into_any_element()),
                            None => item.icon.map(|g| icon(g, 13., color).into_any_element()),
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .when(item.current, |d| d.font_weight(FontWeight::SEMIBOLD))
                                .child(item.label.clone()),
                        )
                        .children(item.detail.clone().map(|d| {
                            div().flex_none().text_size(px(11.)).text_color(theme::text_secondary()).child(d)
                        }));
                    match &item.tooltip {
                        Some(t) => tip(t.clone(), el).into_any_element(),
                        None => el.into_any_element(),
                    }
                })
                .collect()
        })
        .track_scroll(&list_handle)
        .one_axis()
        .h(px(list_h - 4.))
        .into_any_element()
    };
    let bounds = Bounds::new(point(px(left), px(top)), size(px(WIDTH), px(h)));
    if let Some(p) = Ui::get_mut(cx).picker.as_mut() {
        p.bounds = bounds;
    }
    Some(
        div()
            .id("picker")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(WIDTH))
            .h(px(h))
            .occlude()
            .child(crate::ui::spin::cover())
            .flex()
            .flex_col()
            .bg(theme::panel_bg1())
            .border_1()
            .border_color(theme::section_border())
            .rounded(px(6.))
            .shadow(super::shadow(theme::shadow_popup(), 6., 20.))
            .text_color(theme::text_normal())
            .child(head)
            .child(body)
            .when(!actions.is_empty(), |d| d.child(footer(&actions, count, cursor)))
            .into_any_element(),
    )
}

/// The actions under the list, after a line: rows `count..` of the cursor's.
fn footer(actions: &[PickAction], count: usize, cursor: usize) -> impl IntoElement {
    div().flex_none().border_t_1().border_color(theme::section_border()).py(px(4.)).children(
        actions.iter().enumerate().map(|(k, a)| {
            let row = count + k;
            let on = row == cursor;
            let off = a.disabled.is_some();
            let color = if off {
                theme::text_disabled()
            } else if on {
                theme::text_selected()
            } else {
                theme::text_normal()
            };
            let el = div()
                .id(SharedString::from(format!("picker-action-{}", a.id)))
                .flex()
                .w_full()
                .h(px(ROW_H))
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .whitespace_nowrap()
                .when(!off, |d| d.cursor_pointer())
                .text_color(color)
                .when(on, |d| d.bg(theme::selected_row()))
                .on_mouse_move(move |_, _, cx| {
                    if let Some(p) = Ui::get_mut(cx).picker.as_mut()
                        && p.cursor != row
                    {
                        p.cursor = row;
                        cx.refresh_windows();
                    }
                })
                .on_mouse_up(MouseButton::Left, move |_, window, cx| run_action(k, window, cx))
                .child(icon(a.icon, 13., color))
                .child(div().flex_1().min_w_0().truncate().child(a.label.clone()));
            tip(a.disabled.clone().unwrap_or_else(|| a.tooltip.clone()), el)
        }),
    )
}

/// For a test: the actions under the list, and which the cursor is on.
#[cfg(test)]
pub(crate) fn actions_shown(cx: &App) -> (Vec<(String, Option<String>)>, Option<usize>) {
    let Some(p) = Ui::get(cx).picker.as_ref() else { return (Vec::new(), None) };
    let rows = p.actions.iter().map(|a| (a.label.to_string(), a.disabled.as_ref().map(|d| d.to_string()))).collect();
    (rows, p.cursor.checked_sub(p.shown.len()).filter(|k| *k < p.actions.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn item(label: &str, current: bool) -> PickItem {
        PickItem { id: label.to_string().into(), label: label.to_string().into(), current, ..Default::default() }
    }

    #[test]
    fn typing_filters_and_the_cursor_starts_on_what_is_current() {
        let items = vec![item("main", false), item("feature/one", true), item("Feature/two", false)];
        assert_eq!(filtered(&items, ""), [0, 1, 2]);
        assert_eq!(filtered(&items, " FEAT "), [1, 2]);
        assert_eq!(current_of(&items, &filtered(&items, "")), 1);
        assert_eq!(current_of(&items, &filtered(&items, "main")), 0);
    }

    #[test]
    fn the_cursor_steps_past_the_items_onto_the_actions_and_starts_nowhere_without_a_match() {
        let items = vec![item("main", true), item("dev", false)];
        assert_eq!(home(&items, &filtered(&items, "")), 0);
        assert_eq!(home(&items, &filtered(&items, "zzz")), NOWHERE);
        assert_eq!(step(1, true, 4), 2, "onto the first action");
        assert_eq!(step(3, true, 4), 3, "the last stays");
        assert_eq!(step(NOWHERE, true, 2), 0);
        assert_eq!(step(NOWHERE, false, 2), NOWHERE);
        assert_eq!(step(0, false, 4), 0);
    }

    #[gpui::test]
    fn a_second_click_on_what_opened_it_closes_it(cx: &mut gpui::TestAppContext) {
        let (_window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        cx.run_until_parked();
        let at = cx.update(|_, cx| Ui::get(cx).anchor("toolbar.branch")).expect("the branch button").center();
        let mut open_after_a_click = || {
            cx.simulate_click(at, Modifiers::none());
            cx.run_until_parked();
            cx.update(|_, cx| is_open_on("toolbar.branch", cx))
        };
        let clicks = [open_after_a_click(), open_after_a_click(), open_after_a_click()];
        assert_eq!(clicks, [true, false, true]);
    }
}

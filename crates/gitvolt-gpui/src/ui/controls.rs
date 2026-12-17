//! The small controls: a dialog's buttons, `select` (`ui/Select.tsx`: the app's own menu, no native
//! popup), `switch` (`ui/Switch.tsx`), `check_box`, `keycaps` (`ui/keycaps.css`), and a clearable
//! filter box (`ui/ClearableInput.tsx`).

use super::input::TextInput;
use super::menu::{self, MenuRow, OpenOptions};
use super::tooltip::tip;
use crate::app::icon;
use crate::theme;
use gpui::prelude::*;
use gpui::*;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ButtonKind {
    Plain,
    Primary,
    /// Green outlined, filled on hover.
    Positive,
    /// Red; it arms before it goes.
    Danger,
    /// The quiet Cancel of a popover.
    Quiet,
}

/// `.modal-actions button`.
pub(crate) fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    enabled: bool,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    let base = div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .px(px(14.))
        .py(px(5.))
        .rounded(px(4.))
        .border_1()
        .whitespace_nowrap()
        .child(label);
    let base = match kind {
        ButtonKind::Plain => base
            .bg(theme::control_bg())
            .border_color(theme::section_border())
            .text_color(theme::text_normal())
            .when(enabled, |d| d.hover(|d| d.bg(theme::hover_row()).text_color(theme::text_selected()))),
        // `.modal-actions button[type="submit"]:disabled`: no blue.
        ButtonKind::Primary if !enabled => {
            base.bg(theme::panel_bg1()).border_color(theme::section_border()).text_color(theme::text_selected())
        }
        ButtonKind::Primary => base.bg(theme::blue()).border_color(theme::blue()).text_color(theme::text_on_accent()),
        ButtonKind::Positive => base
            .border_color(theme::green())
            .text_color(theme::green())
            .when(enabled, |d| d.hover(|d| d.bg(theme::green()).text_color(theme::text_on_accent()))),
        ButtonKind::Danger => base
            .border_color(theme::red())
            .text_color(theme::mix(theme::red(), 0.6, theme::text_selected()))
            .when(enabled, |d| d.hover(|d| d.bg(theme::mix(theme::red(), 0.2, transparent_black())))),
        ButtonKind::Quiet => base
            .border_color(transparent_black())
            .text_color(theme::text_secondary())
            .when(enabled, |d| d.hover(|d| d.bg(theme::hover_row()).text_color(theme::text_selected()))),
    };
    base.when(enabled, |d| d.cursor_pointer()).when(!enabled, |d| d.opacity(0.5))
}

/// `.text-button`: a small blue button in a pane (Show hex, the system's player, a page's browser), lighter under the
/// pointer and darker while pressed, as the app's other buttons answer.
pub(crate) fn text_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    let label: SharedString = label.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .flex_none()
        .px(px(10.))
        .py(px(3.))
        .rounded(px(4.))
        .bg(theme::blue())
        .text_color(theme::text_on_accent())
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|d| d.bg(theme::mix(theme::blue(), 0.85, white())))
        .active(|d| d.bg(theme::mix(theme::blue(), 0.8, black())))
        .child(label)
}

/// `(value, label, tooltip)`s.
pub(crate) type SelectOptions<T> = Rc<Vec<(T, SharedString, Option<SharedString>)>>;
pub(crate) type OnSelect<T> = Rc<dyn Fn(&T, &mut Window, &mut App)>;

/// A dropdown: its options in the app's menu, under the button, the chosen one checked and started
/// on. Enter or Space and the arrows open it where the owner routes them; a press opens it at once.
pub(crate) fn select<T: Clone + PartialEq + 'static>(
    key: impl Into<SharedString>,
    value: T,
    options: SelectOptions<T>,
    shown: Option<SharedString>,
    on_change: OnSelect<T>,
    cx: &App,
) -> AnyElement {
    select_look(key, value, options, shown, None, on_change, Look::Field, cx)
}

/// `select` whose shown choice has a colour's square before it (`.fc-strip-scope`).
pub(crate) fn select_swatched<T: Clone + PartialEq + 'static>(
    key: impl Into<SharedString>,
    value: T,
    options: SelectOptions<T>,
    swatch: Option<Hsla>,
    on_change: OnSelect<T>,
    cx: &App,
) -> AnyElement {
    select_look(key, value, options, None, swatch, on_change, Look::Field, cx)
}

/// `select` beside a button, as Settings › Forge hosts' (`.host-add button` outranks `.select`): the button's ground and padding.
pub(crate) fn select_as_button<T: Clone + PartialEq + 'static>(
    key: impl Into<SharedString>,
    value: T,
    options: SelectOptions<T>,
    shown: Option<SharedString>,
    on_change: OnSelect<T>,
    cx: &App,
) -> AnyElement {
    select_look(key, value, options, shown, None, on_change, Look::Button, cx)
}

/// `select` as wide as what it shows, a little shorter, among words on a line (Settings › Branch presets' rules:
/// `.bp-rule-what .select`).
pub(crate) fn select_fit<T: Clone + PartialEq + 'static>(
    key: impl Into<SharedString>,
    value: T,
    options: SelectOptions<T>,
    shown: Option<SharedString>,
    on_change: OnSelect<T>,
    cx: &App,
) -> AnyElement {
    select_look(key, value, options, shown, None, on_change, Look::Fit, cx)
}

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Field,
    Button,
    Fit,
}

#[allow(clippy::too_many_arguments)]
fn select_look<T: Clone + PartialEq + 'static>(
    key: impl Into<SharedString>,
    value: T,
    options: SelectOptions<T>,
    shown: Option<SharedString>,
    swatch: Option<Hsla>,
    on_change: OnSelect<T>,
    look: Look,
    cx: &App,
) -> AnyElement {
    let button = look == Look::Button;
    let key: SharedString = key.into();
    let open = menu::is_open_on(&key, cx);
    let current = shown.or_else(|| options.iter().find(|o| o.0 == value).map(|o| o.1.clone())).unwrap_or_default();
    let (k, options, chosen) = (key.clone(), options.clone(), value);
    super::anchor(
        key.clone(),
        div()
            .id(ElementId::Name(key))
            .flex()
            .when(look != Look::Fit, |d| d.flex_1().min_w_0())
            .when(look == Look::Fit, |d| d.flex_none())
            .items_center()
            .justify_between()
            .gap(px(8.))
            .pl(px(if button { 12. } else { 8. }))
            .pr(px(if button { 12. } else { 10. }))
            .py(px(if look == Look::Fit { 3. } else { 5. }))
            .text_color(theme::text_selected())
            .bg(if button { theme::panel_bg1() } else { theme::app_bg() })
            .border_1()
            .border_color(if open { theme::blue() } else { theme::section_border() })
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|d| d.bg(theme::hover_row()))
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                open_select(&k, &options, &chosen, &on_change, window, cx)
            })
            .child(match swatch {
                None => div().min_w_0().truncate().child(current),
                Some(c) => div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_none().size(px(10.)).rounded(px(3.)).bg(c))
                    .child(div().min_w_0().truncate().child(current)),
            })
            .child(icon("chevron-down", 14., theme::text_secondary())),
    )
    .into_any_element()
}

/// A select's menu, under the control `key` anchors.
pub(crate) fn open_select<T: Clone + PartialEq + 'static>(
    key: &SharedString,
    options: &SelectOptions<T>,
    chosen: &T,
    on_change: &OnSelect<T>,
    window: &mut Window,
    cx: &mut App,
) {
    let rows = options
        .iter()
        .enumerate()
        .map(|(i, (v, label, tip))| {
            let (v, on_change) = (v.clone(), on_change.clone());
            MenuRow::action(
                format!("select.{i}"),
                label.clone(),
                if v == *chosen { "check" } else { "" },
                tip.clone().unwrap_or_else(|| label.clone()),
                move |window, cx| on_change(&v, window, cx),
            )
        })
        .collect();
    let initial = options.iter().position(|o| o.0 == *chosen).map(|i| SharedString::from(format!("select.{i}")));
    menu::open_below(key.clone(), rows, OpenOptions { initial, ..Default::default() }, window, cx);
}

/// A switch's track and knob (`.switch-track`).
pub(crate) fn switch_track(checked: bool, disabled: bool) -> Div {
    div()
        .relative()
        .flex_none()
        .w(px(30.))
        .h(px(17.))
        .rounded(px(9.))
        .bg(if checked { theme::switch_on() } else { theme::switch_off() })
        .when(disabled, |d| d.opacity(0.55))
        .child(
            div()
                .absolute()
                .top(px(2.))
                .left(px(if checked { 15. } else { 2. }))
                .size(px(13.))
                .rounded_full()
                .bg(theme::text_on_accent()),
        )
}

/// An on/off toggle, with its label and a line under it; a click on either flips it. With `focus`, Tab reaches its track,
/// where Space and Enter flip it once a press (a held key's repeats don't); a flyout's switch is reached by its own ring
/// instead, through its anchor.
pub(crate) fn switch(
    id: impl Into<ElementId>,
    checked: bool,
    label: impl Into<SharedString>,
    description: Option<SharedString>,
    disabled: bool,
    focus: Option<&FocusHandle>,
    on_change: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (id, label): (ElementId, SharedString) = (id.into(), label.into());
    let on_change = Rc::new(on_change);
    let on_key = on_change.clone();
    // `.switch:focus-visible`: a 2 px ring 2 px off the track, in a box the track's layout doesn't see.
    let track = div()
        .id(ElementId::NamedChild(std::sync::Arc::new(id.clone()), "track".into()))
        .flex_none()
        .m(px(-4.))
        .p(px(2.))
        .border_2()
        .border_color(transparent_black())
        .rounded(px(13.))
        .role(Role::Switch)
        .aria_label(label.clone())
        .when_some(focus.filter(|_| !disabled), |d, focus| {
            d.track_focus(focus).focus_visible(|s| s.border_color(theme::focus_outline())).on_key_down(
                move |e: &KeyDownEvent, window, cx| {
                    if is_press(e) {
                        cx.stop_propagation();
                        if !e.is_held {
                            on_key(!checked, window, cx);
                        }
                    }
                },
            )
        })
        .child(switch_track(checked, disabled));
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(10.))
        .min_w_0()
        .px(px(4.))
        .py(px(6.))
        .rounded(px(6.))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .hover(|d| d.bg(theme::control_bg()))
                .on_click(move |_, window, cx| on_change(!checked, window, cx))
        })
        .child(track)
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(if disabled { theme::text_secondary() } else { theme::text_normal() })
                        .child(label),
                )
                .when_some(description, |d, t| {
                    d.child(div().truncate().text_size(px(11.5)).text_color(theme::text_disabled()).child(t))
                }),
        )
}

/// Space or Enter, unmodified: what presses a focused control.
pub(crate) fn is_press(e: &KeyDownEvent) -> bool {
    let m = &e.keystroke.modifiers;
    matches!(e.keystroke.key.as_str(), "enter" | "space") && !m.control && !m.alt && !m.shift && !m.platform
}

/// The box of a checkbox: green with a tick when it's on (`.ctx-arm-box`).
pub(crate) fn check_box(checked: bool, size_px: f32) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size_px))
        .mt(px(2.))
        .border_1()
        .border_color(if checked { native_accent() } else { native_border() })
        .rounded(px(2.))
        .bg(if checked { native_accent() } else { native_ground() })
        .when(checked, |d| d.child(icon("check", size_px - 2., native_mark())))
}

/// What Chromium draws a native checkbox and radio with, in the colour scheme of the theme.
fn native_accent() -> Hsla {
    rgb(if theme::light_now() { 0x0075ff } else { 0x99c8ff }).into()
}

fn native_border() -> Hsla {
    rgb(if theme::light_now() { 0x767676 } else { 0x858585 }).into()
}

fn native_ground() -> Hsla {
    rgb(if theme::light_now() { 0xffffff } else { 0x3b3b3b }).into()
}

fn native_mark() -> Hsla {
    rgb(if theme::light_now() { 0xffffff } else { 0x3b3b3b }).into()
}

/// A labelled checkbox row (`.modal-check`).
pub(crate) fn check_row(
    id: impl Into<ElementId>,
    checked: bool,
    label: impl Into<SharedString>,
    on_change: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .cursor_pointer()
        .on_click(move |_, window, cx| on_change(!checked, window, cx))
        .child(check_box(checked, 13.).mt_0())
        .child(label.into())
}

/// A control Tab reaches in a dialog: Enter or Space runs it, and while the keyboard has it, it wears a dialog button's
/// `:focus-visible` ring: 1 px of the selected text's colour 2 px off it, which shows on a primary (blue) button too.
/// Spread shadows draw it (the ring, then the dialog's ground over its inside), so nothing moves.
pub(crate) fn tabbable(
    el: Stateful<Div>,
    focus: &FocusHandle,
    run: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let spread = |color, by: f32| BoxShadow {
        color,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(by),
        inset: false,
    };
    let ring = vec![spread(theme::text_selected(), 2.5), spread(theme::panel_bg(), 1.5)];
    tabbable_bare(el.focus_visible(move |s| s.shadow(ring.clone())), focus, run)
}

/// `tabbable` without its ring: the caller draws its own (Settings' `button.primary`, a ring off the button).
pub(crate) fn tabbable_bare(
    el: Stateful<Div>,
    focus: &FocusHandle,
    run: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let run = Rc::new(run);
    let (up, (on, mine)) = (run.clone(), (focus.downgrade(), focus.downgrade()));
    // In the capture phase: GPUI's own keyboard click (a focused element's `on_click` on the key's release) records its
    // press in the bubble phase, and the control would run twice.
    el.track_focus(focus)
        .capture_key_down(move |e: &KeyDownEvent, window, cx| {
            if is_press(e) {
                cx.stop_propagation();
                // A button's Space acts on its release, once, if the keyboard's still on it; Enter repeats, as a
                // browser's, but never onto an armed control.
                if e.keystroke.key == "space" {
                    if !e.is_held {
                        SPACE_ON.set(Some(on.clone()));
                    }
                } else if !(e.is_held && super::arm::is_armed(cx)) {
                    run(window, cx);
                }
            }
        })
        .on_key_up(move |e: &KeyUpEvent, window, cx| {
            if e.keystroke.key == "space" && SPACE_ON.take().is_some_and(|f| f == mine) {
                cx.stop_propagation();
                up(window, cx);
            }
        })
}

thread_local! {
    /// The control Space went down on: its release presses it.
    static SPACE_ON: std::cell::Cell<Option<WeakFocusHandle>> = const { std::cell::Cell::new(None) };
}

/// Space pressed and let go, as a person does: a button acts on the release.
#[cfg(test)]
pub(crate) fn press_space(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("space");
    cx.simulate_event(KeyUpEvent { keystroke: Keystroke::parse("space").unwrap() });
    cx.run_until_parked();
}

/// `:focus-visible`'s ring over a control whose view keeps the keyboard's place itself (a Markdown body's): 2 px, a pixel
/// off it. Its parent is `relative`.
pub(crate) fn key_ring(radius: f32) -> Div {
    div()
        .absolute()
        .top(px(-3.))
        .left(px(-3.))
        .right(px(-3.))
        .bottom(px(-3.))
        .rounded(px(radius + 3.))
        .border_2()
        .border_color(theme::focus_outline())
}

/// A chord as keycaps: `Ctrl+Shift+T` draws three.
pub(crate) fn keycaps(chord: &str) -> Div {
    let mut row = div().flex().flex_none().gap(px(3.));
    for key in split_chord(chord) {
        row = row.child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .min_w(px(18.))
                .px(px(6.))
                .py(px(3.))
                .text_size(px(11.))
                .line_height(px(11.))
                .border_1()
                .border_b_2()
                .border_color(theme::section_border())
                .rounded(px(4.))
                .bg(theme::app_bg())
                .text_color(theme::text_selected())
                .child(key),
        );
    }
    row
}

/// One keycap holding a whole chord (`.sc-key`).
pub(crate) fn keycap_one(text: &str) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .min_w(px(18.))
        .px(px(6.))
        .py(px(3.))
        .text_size(px(11.))
        .line_height(px(11.))
        .border_1()
        .border_b_2()
        .border_color(theme::section_border())
        .rounded(px(4.))
        .bg(theme::app_bg())
        .text_color(theme::text_secondary())
        .child(text.to_string())
}

/// `keycaps`: a trailing `+` key stays a key. A macOS chord as it's shown (`⇧⌘N`) is a keycap to each modifier's glyph, then its key.
pub(crate) fn split_chord(chord: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let glyphs = chord.chars().take_while(|c| matches!(c, '⌃' | '⌥' | '⇧' | '⌘')).count();
    if glyphs > 0 && glyphs < chord.chars().count() {
        out.extend(chord.chars().take(glyphs).map(String::from));
        out.push(chord.chars().skip(glyphs).collect());
        return out;
    }
    let mut rest = chord;
    while let Some(i) = rest[..rest.char_indices().last().map_or(0, |c| c.0)].find('+') {
        out.push(rest[..i].to_string());
        rest = &rest[i + 1..];
    }
    if !rest.is_empty() {
        out.push(rest.to_string());
    }
    out
}

/// A filter box: its field with a clear (×) inside its right edge, there while it has text. The space
/// for it is always reserved, and the button never takes the focus.
pub(crate) fn clearable(
    id: impl Into<ElementId>,
    input: &Entity<TextInput>,
    on_clear: impl Fn(&mut Window, &mut App) + 'static,
    window: &Window,
    cx: &App,
) -> Stateful<Div> {
    let field = input.read(cx);
    let (empty, focused) = (field.text().is_empty(), field.is_focused(window));
    let handle = field.focus.clone();
    let id: ElementId = id.into();
    div()
        .id(id.clone())
        .relative()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .h(px(26.))
        .pl(px(8.))
        .pr(px(24.))
        .bg(theme::app_bg())
        .border_1()
        .border_color(if focused { theme::blue() } else { theme::section_border() })
        .rounded(px(4.))
        .text_color(theme::text_selected())
        .child(input.clone())
        .when(!empty, |d| {
            d.child(
                div().absolute().right(px(3.)).top_0().bottom_0().flex().items_center().child(tip(
                    "Clear filter",
                    div()
                        .id(ElementId::NamedChild(std::sync::Arc::new(id), "clear".into()))
                        .flex()
                        .p(px(2.))
                        .rounded(px(3.))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::hover_row()))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                            window.focus(&handle, cx);
                        })
                        .on_click(move |_, window, cx| on_clear(window, cx))
                        .child(icon("x", 12., theme::text_secondary())),
                )),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Opened as _;
    use std::prelude::v1::test;

    #[test]
    fn a_chord_splits_into_its_keys() {
        assert_eq!(split_chord("Ctrl+Shift+T"), ["Ctrl", "Shift", "T"]);
        assert_eq!(split_chord("Ctrl++"), ["Ctrl", "+"]);
        assert_eq!(split_chord("F7"), ["F7"]);
    }

    #[test]
    fn a_control_that_acts_has_the_pointer_and_a_disabled_one_doesnt() {
        let cursor = |mut d: Stateful<Div>| d.style().mouse_cursor;
        assert_eq!(cursor(button("b", "Fetch", ButtonKind::Plain, true)), Some(CursorStyle::PointingHand));
        assert_eq!(cursor(button("b", "Fetch", ButtonKind::Plain, false)), None);
        assert_eq!(
            cursor(crate::details::segment("s", "Split", false, true)),
            Some(CursorStyle::PointingHand),
            "a segmented control's choice"
        );
        assert_eq!(
            cursor(crate::details::segment("s", "Split", true, true)),
            Some(CursorStyle::PointingHand),
            "the chosen one too, as `.segmented > button`"
        );
        assert_eq!(cursor(crate::details::segment("s", "Hunk", false, false)), None);
    }

    struct Switches {
        on: Rc<std::cell::Cell<bool>>,
        focus: FocusHandle,
    }
    impl Render for Switches {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            super::super::begin_frame(window, cx);
            let on = self.on.clone();
            div().size_full().child(switch("s", self.on.get(), "Squash commits", None, false, Some(&self.focus), {
                move |v, _, cx| {
                    on.set(v);
                    cx.refresh_windows();
                }
            }))
        }
    }

    #[gpui::test]
    fn a_switch_takes_tab_and_flips_once_a_press(cx: &mut TestAppContext) {
        cx.update(super::super::init);
        let on: Rc<std::cell::Cell<bool>> = Rc::default();
        let state = on.clone();
        let window = cx
            .update(|cx| {
                cx.open_window(WindowOptions::default(), move |_, cx| {
                    cx.new(|cx| Switches { on: state, focus: cx.focus_handle().tab_stop(true) })
                })
            })
            .opened(cx);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        cx.update(|window, cx| window.focus_next(cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("space");
        assert!(on.get(), "Space flips it");
        cx.simulate_keystrokes("enter");
        assert!(!on.get(), "so does Enter");
        let held = KeyDownEvent {
            keystroke: Keystroke::parse("space").unwrap(),
            is_held: true,
            prefer_character_input: false,
        };
        cx.simulate_event(held.clone());
        cx.simulate_event(held);
        assert!(!on.get(), "a held key's repeats don't");
    }

    struct Buttons {
        pressed: Rc<std::cell::Cell<u32>>,
        stops: [FocusHandle; 2],
    }
    impl Render for Buttons {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            super::super::begin_frame(window, cx);
            // Its click and its keys press it alike, as a control's do: once a press, never twice.
            let (pressed, clicked) = (self.pressed.clone(), self.pressed.clone());
            let a = div().id("a").size(px(20.)).on_click(move |_, _, _| clicked.set(clicked.get() + 1));
            div()
                .size_full()
                .child(tabbable_bare(a, &self.stops[0], move |_, _| pressed.set(pressed.get() + 1)))
                .child(tabbable_bare(div().id("b").size(px(20.)), &self.stops[1], |_, _| {}))
        }
    }

    #[gpui::test]
    fn a_buttons_space_acts_on_its_release_while_the_keyboard_stays_on_it(cx: &mut TestAppContext) {
        cx.update(super::super::init);
        let pressed: Rc<std::cell::Cell<u32>> = Rc::default();
        let state = pressed.clone();
        let window = cx
            .update(|cx| {
                cx.open_window(WindowOptions::default(), move |_, cx| {
                    cx.new(|cx| Buttons {
                        pressed: state,
                        stops: [cx.focus_handle().tab_stop(true), cx.focus_handle().tab_stop(true)],
                    })
                })
            })
            .opened(cx);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        cx.update(|window, cx| window.focus_next(cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("space");
        assert_eq!(pressed.get(), 0, "not as it goes down");
        cx.simulate_event(KeyUpEvent { keystroke: Keystroke::parse("space").unwrap() });
        cx.run_until_parked();
        assert_eq!(pressed.get(), 1, "as it comes up");
        cx.simulate_keystrokes("space");
        cx.update(|window, cx| window.focus_next(cx));
        cx.run_until_parked();
        cx.simulate_event(KeyUpEvent { keystroke: Keystroke::parse("space").unwrap() });
        cx.run_until_parked();
        assert_eq!(pressed.get(), 1, "the keyboard went on before it came up");
        cx.update(|window, cx| window.focus_prev(cx));
        cx.simulate_keystrokes("enter");
        cx.simulate_event(KeyUpEvent { keystroke: Keystroke::parse("enter").unwrap() });
        cx.run_until_parked();
        assert_eq!(pressed.get(), 2, "Enter acts as it goes down, and only then");
    }

    struct Rows(f32);
    impl Render for Rows {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            super::super::begin_frame(window, cx);
            let row = |i: usize, label: &'static str| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .py(px(5.))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .gap(px(4.))
                            .child(super::super::anchor(format!("label{i}"), div().child(label))),
                    )
                    .child(keycaps("Ctrl+PageDown"))
            };
            div().size_full().flex().flex_col().child(
                div()
                    .id("body")
                    .w(px(self.0))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .restrict_scroll_to_axis()
                    .child(row(0, "Close tab"))
                    .child(row(1, "Open repository…"))
                    .child(row(2, "Reopen closed tab")),
            )
        }
    }

    #[gpui::test]
    fn a_short_label_beside_keycaps_stays_on_one_line(cx: &mut TestAppContext) {
        cx.update(super::super::init);
        let window =
            cx.update(|cx| cx.open_window(WindowOptions::default(), move |_, cx| cx.new(|_| Rows(600.)))).opened(cx);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        let one = cx.update(|_, cx| super::super::Ui::get(cx).anchor("label2")).expect("drawn").size.height;
        for i in 0..3 {
            let b = cx.update(|_, cx| super::super::Ui::get(cx).anchor(&format!("label{i}"))).expect("drawn");
            assert_eq!(b.size.height, one, "label{i} wrapped: {b:?}");
        }
    }
}

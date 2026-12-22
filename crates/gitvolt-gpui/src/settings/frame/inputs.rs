//! A setting's inputs: the number field and its stepper, the switch, the select, the choice group and the restart button.

use super::{bound, next_choice, set_bound};
use crate::app::{GitVolt, icon};
use crate::settings::pages::{self, Ctl, Def, NumberSpec};
use crate::theme;
use crate::ui::controls::{self, OnSelect};
use crate::ui::tooltip::tip;
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};
use std::rc::Rc;

pub(super) fn number_control(
    this: &mut GitVolt,
    def: &'static Def,
    spec: NumberSpec,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let value = (spec.get)(this);
    let shown = spec.shown(value);
    let id = def.id;
    let commit: crate::settings::Commit = Rc::new(move |v, text, cx| {
        let def = pages::def(id).expect("a setting");
        let Ctl::Number(spec) = &def.control else { return };
        let now = (spec.get)(v);
        if let Some(n) = spec.committed(text, now)
            && n != now
        {
            (spec.set)(v, n, cx);
        }
        // Back to the applied value when what's typed isn't one.
        let applied = spec.shown((spec.get)(v));
        if let Some(f) = v.settings_ui.fields.get_mut(id) {
            f.shown = "\0".into();
            let _ = applied;
        }
        cx.notify();
    });
    let input = this.settings_field(id, &shown, spec.placeholder, commit, None, window, cx);
    let focus = input.read(cx).focus.clone();
    let step_button = |dir: f64, cx: &mut Context<GitVolt>| {
        let at_limit = spec.at_limit(dir, value);
        let name = if dir > 0. { "plus" } else { "minus" };
        let label = format!("{} {}", if dir > 0. { "Increase" } else { "Decrease" }, pages::lower_first(def.label));
        tip(
            label,
            crate::ui::anchor(
                format!("setting-step:{id}:{name}"),
                div()
                    .id(ElementId::Name(format!("{id}-{name}").into()))
                    .flex()
                    .flex_none()
                    .w(px(26.))
                    .items_center()
                    .justify_center()
                    .when(!at_limit, |d| d.cursor_pointer().hover(|d| d.bg(theme::hover_row())))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.number_press(id, dir, cx);
                        }),
                    )
                    .child(icon(name, 12., if at_limit { theme::text_disabled() } else { theme::text_secondary() })),
            ),
        )
    };
    let minus = step_button(-1., cx);
    let plus = step_button(1., cx);
    let is_focused = focus.is_focused(window);
    div()
        .id(ElementId::Name(format!("{id}-number").into()))
        .relative()
        .flex()
        .flex_none()
        // The CSS's 132 is the content's; its border is on top.
        .w(px(134.))
        .h(px(28.))
        .rounded(px(4.))
        .bg(theme::app_bg())
        .border_1()
        .border_color(if is_focused { theme::blue() } else { theme::section_border() })
        .text_color(theme::text_selected())
        .on_key_down(cx.listener(move |this, e: &KeyDownEvent, _, cx| {
            let k = &e.keystroke;
            if matches!(k.key.as_str(), "up" | "down") && !k.modifiers.control && !k.modifiers.alt {
                cx.stop_propagation();
                this.number_step(
                    id,
                    if k.key == "up" { 1. } else { -1. },
                    if k.modifiers.shift { 10. } else { 1. },
                    cx,
                );
            }
        }))
        .on_scroll(cx.listener(move |this, e: &ScrollEvent, window, cx| {
            let focused = this.settings_ui.fields.get(id).is_some_and(|f| f.input.read(cx).is_focused(window));
            let dy = e.delta.pixel_delta(px(16.)).y.as_f32();
            if focused && dy != 0. && !e.modifiers.control {
                cx.stop_propagation();
                // A notch is a step; a touchpad's pixels add up to one (`wheelAccumulator`).
                let lines = matches!(e.delta, ScrollDelta::Lines(_));
                let step = crate::diff::image::wheel_step(&mut this.settings_ui.wheel_travel, dy, lines);
                if step != 0 {
                    this.number_step(id, step as f64, 1., cx);
                }
            }
        }))
        .when(is_focused, |d| d.child(crate::ui::wheel::steps_here()))
        .child(minus)
        .child({
            // Centred, as the CSS's `text-align`: the field is as wide as its text, and a press beside it still lands in it.
            // Empty, it's the placeholder ("None") that takes the room.
            let typed = input.read(cx).text().to_string();
            let typed = if typed.is_empty() { spec.placeholder.to_string() } else { typed };
            let run = TextRun {
                len: typed.len(),
                font: window.text_style().font(),
                color: black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let width = window
                .text_system()
                .shape_line(typed.into(), window.text_style().font_size.to_pixels(window.rem_size()), &[run], None)
                .width
                .as_f32();
            let press = focus.clone();
            div()
                .id(ElementId::Name(format!("{id}-field").into()))
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .cursor(CursorStyle::IBeam)
                .on_mouse_down(MouseButton::Left, move |_, window, cx| window.focus(&press, cx))
                .child(div().flex_none().w(px(width + 2.)).max_w_full().child(input))
        })
        .child(plus)
        .into_any_element()
}

impl GitVolt {
    /// A step of a number field: applied at once, clamped; what's typed is where it starts.
    fn number_step(&mut self, id: &'static str, dir: f64, times: f64, cx: &mut Context<Self>) {
        let Some(def) = pages::def(id) else { return };
        let Ctl::Number(spec) = &def.control else { return };
        let now = (spec.get)(self);
        let typed = self.settings_ui.fields.get(id).map_or(String::new(), |f| f.input.read(cx).text().to_string());
        let start = spec.blank_start.map_or(spec.min, |f| f(self));
        let next = spec.stepped(&typed, now, dir, times, start);
        if next != now {
            (spec.set)(self, next, cx);
        }
        if let Some(f) = self.settings_ui.fields.get_mut(id) {
            let text = spec.shown(next);
            f.shown = text.clone();
            f.input.clone().update(cx, |i, cx| i.set_text(&text, cx));
        }
        cx.notify();
    }

    /// A press on − or +: a step now, then repeats until the release.
    fn number_press(&mut self, id: &'static str, dir: f64, cx: &mut Context<Self>) {
        self.number_step(id, dir, 1., cx);
        self.settings_ui.hold += 1;
        let hold = self.settings_ui.hold;
        cx.spawn(async move |this, cx| {
            let mut delay = 400;
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(delay)).await;
                delay = 60;
                let go = this.update(cx, |v, cx| {
                    if v.settings_ui.hold != hold {
                        return false;
                    }
                    let Some(def) = pages::def(id) else { return false };
                    let Ctl::Number(spec) = &def.control else { return false };
                    let now = (spec.get)(v);
                    if spec.at_limit(dir, now) {
                        return false;
                    }
                    v.number_step(id, dir, 1., cx);
                    true
                });
                if !matches!(go, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }

    /// What's at a release: a held button stops, drags end.
    pub(super) fn settings_release(&mut self, cx: &mut Context<Self>) {
        self.settings_ui.hold += 1;
        self.settings_ui.float_drag = None;
        // A drag that moved something: its release's click doesn't also open or select it.
        let fc = &mut self.settings_ui.file_colours;
        fc.swallow_click |= fc.drag.take().is_some_and(|d| d.1);
        let presets = &mut self.settings_ui.presets;
        presets.swallow_click |= presets.drag.take().is_some_and(|d| d.1 != presets.drag_from.0 || presets.travelled);
        self.end_lane_drag(cx);
        if self.settings_ui.order_drag.take().is_some() {
            cx.notify();
        }
    }
}

/// A control's Tab stop, the same one each frame.
fn stop(this: &mut GitVolt, id: &'static str, cx: &mut Context<GitVolt>) -> FocusHandle {
    this.settings_ui.stops.entry(id).or_insert_with(|| cx.focus_handle().tab_stop(true)).clone()
}

pub(super) fn switch_control(this: &mut GitVolt, on: bool, def: &'static Def, cx: &mut Context<GitVolt>) -> AnyElement {
    let focus = stop(this, def.id, cx);
    let weak = cx.weak_entity();
    crate::ui::anchor(
        format!("setting:{}", def.id),
        div()
            .id(ElementId::Name(format!("input-{}", def.id).into()))
            .role(Role::Switch)
            .aria_label(def.label)
            .flex()
            .flex_none()
            .p(px(3.))
            .border_1()
            .border_color(transparent_black())
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|d| d.bg(theme::control_bg()))
            .on_click(cx.listener(move |this, _, _, cx| {
                set_bound(this, &def.binding, json!(!on), cx);
            }))
            .child(controls::switch_track(on, false))
            .track_focus(&focus)
            .focus(|s| s.border_color(theme::blue()))
            // One flip a press: a held key's repeats don't (`Switch.tsx`).
            .capture_key_down(move |e: &KeyDownEvent, _, cx| {
                if controls::is_press(e) {
                    cx.stop_propagation();
                    if !e.is_held {
                        weak.update(cx, |this, cx| set_bound(this, &def.binding, json!(!on), cx)).ok();
                    }
                }
            }),
    )
    .into_any_element()
}

pub(super) fn select_control(
    this: &mut GitVolt,
    def: &'static Def,
    options: Vec<(Value, String)>,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let focus = stop(this, def.id, cx);
    let focus_on = focus.is_focused(window);
    let value = bound(this, &def.binding);
    let weak = cx.weak_entity();
    let opts: controls::SelectOptions<Value> =
        Rc::new(options.into_iter().map(|(v, l)| (v, SharedString::from(l), None)).collect());
    let on_change: OnSelect<Value> = Rc::new(move |v, _, cx| {
        let v = v.clone();
        weak.update(cx, |this, cx| set_bound(this, &def.binding, v, cx)).ok();
    });
    let shown = if opts.iter().any(|o| o.0 == value) { None } else { opts.first().map(|o| o.1.clone()) };
    let chosen =
        if opts.iter().any(|o| o.0 == value) { value } else { opts.first().map_or(Value::Null, |o| o.0.clone()) };
    let key: SharedString = format!("setting:{}", def.id).into();
    let (k2, o2, c2, f2) = (key.clone(), opts.clone(), chosen.clone(), on_change.clone());
    div()
        .id(ElementId::Name(format!("stop-{}", def.id).into()))
        .role(Role::ComboBox)
        .aria_label(def.label)
        .relative()
        .flex()
        .flex_none()
        .w(px(240.))
        .track_focus(&focus)
        .on_key_down(move |e: &KeyDownEvent, window, cx| {
            if matches!(e.keystroke.key.as_str(), "enter" | "space" | "down" | "up") {
                cx.stop_propagation();
                controls::open_select(&k2, &o2, &c2, &f2, window, cx);
            }
        })
        .child(controls::select(key, chosen, opts, shown, on_change, cx))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .rounded(px(4.))
                .border_1()
                .border_color(transparent_black())
                .when(focus_on, |d| d.border_color(theme::blue())),
        )
        .into_any_element()
}

/// What a [`choice_group`] offers: `(value, label)`s, and what a choice does.
pub(crate) struct Choices<'a> {
    pub(crate) value: &'a str,
    pub(crate) options: &'static [(&'static str, &'static str)],
    pub(crate) disabled: bool,
    pub(crate) set: fn(&mut GitVolt, &'static str, &mut Context<GitVolt>),
}

/// A setting's choice of a few, as one row of joined buttons, the chosen one highlighted. A radio group: Tab stops on it, the arrows
/// (wrapping), Home and End move and choose, Space or Enter chooses. Its keyboard is the group's, its ring on the chosen button, by the keyboard only (web: `ChoiceGroup`).
pub(crate) fn choice_group(
    this: &mut GitVolt,
    def: &'static Def,
    choice: Choices<'_>,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let Choices { value, options, disabled, set } = choice;
    let id = def.id;
    let focus = stop(this, id, cx);
    let ring = !disabled && focus.is_focused(window) && window.last_input_was_keyboard();
    let chosen = options.iter().position(|o| o.0 == value);
    let running = std::cell::Cell::new(false);
    let eased = |slot: usize, target: Hsla, ms: u64| {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (id, slot).hash(&mut h);
        let mut on = false;
        let c = crate::ui::ease::colour(
            h.finish(),
            target,
            std::time::Duration::from_millis(ms),
            crate::ui::ease::Curve::EaseIn,
            &mut on,
        );
        running.set(running.get() || on);
        c
    };
    let at = chosen.unwrap_or(0);
    let mut group = div()
        .id(ElementId::Name(format!("choice-{id}").into()))
        .role(Role::RadioGroup)
        .aria_label(def.label)
        .flex()
        .flex_none()
        .border_1()
        .border_color(theme::section_border())
        .rounded(px(4.))
        .overflow_hidden();
    if !disabled {
        group = group.track_focus(&focus).on_key_down(cx.listener(move |this, e: &KeyDownEvent, _, cx| {
            let m = &e.keystroke.modifiers;
            if m.alt || m.control || m.platform {
                return;
            }
            let Some(to) = next_choice(&e.keystroke.key, at, options.len()) else { return };
            cx.stop_propagation();
            set(this, options[to].0, cx);
        }));
    }
    for (i, (v, label)) in options.iter().copied().enumerate() {
        let on = chosen == Some(i);
        // `:disabled`, and the chosen one's `:disabled` a little stronger.
        let ink = match (disabled, on) {
            (true, true) => theme::text_secondary(),
            (true, false) => theme::text_disabled(),
            (false, true) => theme::text_selected(),
            (false, false) => theme::text_secondary(),
        };
        let button = div()
            .id(ElementId::Name(format!("choice-{id}-{v}").into()))
            .role(Role::RadioButton)
            .aria_label(label)
            .relative()
            .flex_none()
            .px(px(12.))
            .py(px(4.))
            .line_height(px(18.))
            .whitespace_nowrap()
            .text_color(eased(2 * i, ink, 50))
            .bg(eased(2 * i + 1, if on { theme::selected_row() } else { transparent_black() }, 150))
            .when(i > 0, |d| d.border_l_1().border_color(theme::section_border()))
            .when(!disabled, |d| {
                d.cursor_pointer()
                    .hover(|d| d.text_color(theme::text_selected()))
                    .on_click(cx.listener(move |this, _, _, cx| set(this, v, cx)))
            })
            .when(on && ring, |d| {
                d.child(div().absolute().top_0().left_0().size_full().border_2().border_color(theme::blue()))
            })
            .child(label);
        group = group.child(crate::ui::anchor(format!("setting:{id}:{v}"), button));
    }
    if running.get() {
        window.request_animation_frame();
    }
    group.into_any_element()
}

/// `.setting-control button.primary`: Restart GitVolt. Hidden, it keeps its place and takes no press.
pub(crate) fn restart_button(
    this: &mut GitVolt,
    shown: bool,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let button = theme::button_primary();
    let lit = Rgba::from(button);
    let lit = Rgba { r: (lit.r * 1.1).min(1.), g: (lit.g * 1.1).min(1.), b: (lit.b * 1.1).min(1.), a: lit.a };
    const ANCHOR: &str = "setting:titleBarRestart";
    let el = div()
        .id("input-titleBarRestart")
        .role(Role::Button)
        .aria_label("Restart GitVolt")
        .flex()
        .flex_none()
        .items_center()
        .px(px(12.))
        .py(px(5.))
        .rounded(px(4.))
        .border_1()
        .border_color(button)
        .bg(button)
        .text_color(theme::text_on_accent())
        .child("Restart GitVolt");
    if !shown {
        return el.into_any_element();
    }
    let focus = stop(this, "titleBarRestart", cx);
    let weak = cx.weak_entity();
    let el = el
        .cursor_pointer()
        .hover(move |d| d.bg(lit).border_color(lit))
        .on_click(cx.listener(|this, _, _, cx| this.restart_app(|| Request::RelaunchApp, ANCHOR, cx)));
    let el = controls::tabbable_bare(el, &focus, move |_, cx| {
        weak.update(cx, |this, cx| this.restart_app(|| Request::RelaunchApp, ANCHOR, cx)).ok();
    });
    // `.setting-control button.primary:focus-visible`: 2 px, a pixel off it.
    let el = super::focus_ring(el, &focus, 4., window);
    crate::ui::anchor(ANCHOR, el).into_any_element()
}

//! The overlay: `SettingsOverlay.tsx`, `Nav.tsx`, `SearchResults.tsx`, `SettingRow.tsx`, `fields.tsx`, `settings.css`.

use super::pages::{self, Binding, Def, Page, Scope};
use crate::app::{GitVolt, icon};
use crate::theme;
use crate::ui::controls;
use crate::ui::modal::{CloseModal, FocusNext, FocusPrev};
use crate::ui::tooltip::tip;
use gpui::prelude::*;
use gpui::*;
use serde_json::Value;
use std::ops::Range;

mod inputs;
mod page;

pub(crate) use inputs::{Choices, choice_group, restart_button};
pub(crate) use page::{group_title, rows_card};
use page::{nav, page_view, results_view};

/// A control button (`.setting-control button`).
pub(crate) fn plain_button(id: impl Into<ElementId>, label: impl Into<SharedString>, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .px(px(12.))
        .py(px(5.))
        .rounded(px(4.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::panel_bg1())
        .text_color(if enabled { theme::text_selected() } else { theme::text_disabled() })
        .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(theme::hover_row())))
        .child(label.into())
}

/// `plain_button` as the web's `<button>`: a Tab stop (by its id) that a click, Enter or Space runs, ringed while the
/// keyboard has it. A disabled one is no stop.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plain_action(
    this: &mut GitVolt,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    enabled: bool,
    run: impl Fn(&mut GitVolt, &mut Window, &mut Context<GitVolt>) + 'static,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> Stateful<Div> {
    let id: SharedString = id.into();
    let label: SharedString = label.into();
    let el = plain_button(ElementId::Name(id.clone()), label.clone(), enabled).role(Role::Button).aria_label(label);
    if !enabled {
        return el;
    }
    let focus = this.settings_stop(&id, cx);
    let run = std::rc::Rc::new(run);
    let (r, weak) = (run.clone(), cx.weak_entity());
    let el = el.on_click(cx.listener(move |this, _, window, cx| r(this, window, cx)));
    let el = controls::tabbable_bare(el, &focus, move |window, cx| {
        weak.update(cx, |this, cx| run(this, window, cx)).ok();
    });
    focus_ring(el, &focus, 4., window)
}

/// A page's own control as a Tab stop (a grip, a lane): it takes the keyboard on a press too, and wears `:focus-visible`'s
/// ring, 2 px a pixel off it, over its neighbours, while the keyboard has it.
pub(crate) fn focus_ring(el: Stateful<Div>, focus: &FocusHandle, radius: f32, window: &Window) -> Stateful<Div> {
    let on = focus.is_focused(window) && window.last_input_was_keyboard();
    el.relative().track_focus(focus).when(on, |d| {
        d.child(
            div()
                .absolute()
                .top(px(-3.))
                .left(px(-3.))
                .right(px(-3.))
                .bottom(px(-3.))
                .rounded(px(radius + 3.))
                .border_2()
                .border_color(theme::focus_outline()),
        )
    })
}

/// Alt+↑/↓ (`vertical`) or Alt+←/→ on a list's item: which way it moves (`useSortable`'s keys).
pub(crate) fn reorder_step(e: &KeyDownEvent, vertical: bool) -> Option<isize> {
    let m = &e.keystroke.modifiers;
    if !m.alt || m.control || m.platform {
        return None;
    }
    match (e.keystroke.key.as_str(), vertical) {
        ("up", true) | ("left", false) => Some(-1),
        ("down", true) | ("right", false) => Some(1),
        _ => None,
    }
}

pub(crate) fn input_box(
    id: impl Into<ElementId>,
    input: Entity<crate::ui::input::TextInput>,
    invalid: bool,
    window: &Window,
    cx: &App,
) -> Stateful<Div> {
    let focused = input.read(cx).is_focused(window);
    // Grows from its own size (`flex: 1 1 auto`), not from none: in a column, `flex: 1`'s zero basis took the height's place and
    // the box shrank to its text (Trunk branches).
    div()
        .id(id)
        .flex()
        .flex_grow(1.)
        .flex_shrink(1.)
        .min_w_0()
        .items_center()
        .h(px(28.))
        .px(px(8.))
        .rounded(px(4.))
        .bg(theme::app_bg())
        .border_1()
        .border_color(if invalid {
            theme::status_deleted()
        } else if focused {
            theme::blue()
        } else {
            theme::section_border()
        })
        .text_color(theme::text_selected())
        .overflow_hidden()
        .child(input)
}

fn marked(text: &str, ranges: &[Range<usize>]) -> AnyElement {
    if ranges.is_empty() {
        return div().child(text.to_string()).into_any_element();
    }
    let style = HighlightStyle { background_color: Some(Hsla { a: 0.3, ..theme::yellow() }), ..Default::default() };
    StyledText::new(text.to_string()).with_highlights(ranges.iter().map(|r| (r.clone(), style))).into_any_element()
}

pub(crate) fn scope_label(scope: Scope, this: &GitVolt) -> String {
    match scope {
        Scope::App => "GitVolt".into(),
        Scope::Profile => {
            let name = this.profile["name"].as_str().unwrap_or_default().trim();
            if name.is_empty() { "Profile".into() } else { format!("Profile · {name}") }
        }
        Scope::Repo => format!(
            "Repository · {}",
            this.tabs.get(this.active).filter(|t| !t.is_open_tab()).map_or(String::new(), |t| t.name.to_string())
        ),
    }
}

/// `Binding`'s value.
pub(crate) fn bound(this: &GitVolt, b: &Binding) -> Value {
    match b {
        Binding::None => Value::Null,
        Binding::App(k, _, _) => this.settings[*k].clone(),
        Binding::Profile(k, _) => this.profile[*k].clone(),
        Binding::Repo(k, _, _) => {
            this.tabs.get(this.active).map_or(Value::Null, |t| this.profile["repos"][&t.settings_key()][*k].clone())
        }
        Binding::Local(k, _) => this.prefs[*k].clone(),
        Binding::Computed { get, .. } => get(this),
    }
}

fn default_of(b: &Binding) -> Value {
    match b {
        Binding::None => Value::Null,
        Binding::App(_, d, _) | Binding::Profile(_, d) | Binding::Repo(_, d, _) | Binding::Local(_, d) => (d)(),
        Binding::Computed { default, .. } => default(),
    }
}

fn modified(this: &GitVolt, def: &Def) -> bool {
    if matches!(def.binding, Binding::None) {
        return false;
    }
    if def.id == "fetchInterval" {
        return crate::feedback::clamp_fetch_interval(this.settings["fetchIntervalSecs"].as_f64().unwrap_or(60.)) != 60;
    }
    if matches!(def.binding, Binding::Computed { .. }) && bound(this, &def.binding).is_null() {
        return false;
    }
    bound(this, &def.binding) != default_of(&def.binding)
}

/// Writes through the binding, and runs what the change has to do.
pub(crate) fn set_bound(this: &mut GitVolt, b: &Binding, value: Value, cx: &mut Context<GitVolt>) {
    match b {
        Binding::None => {}
        Binding::App(k, _, after) => {
            let k = *k;
            this.set_settings(move |s| s[k] = value, cx);
            if let Some(after) = after {
                after(this, cx);
            }
        }
        Binding::Profile(k, _) => {
            let k = *k;
            this.update_profile(move |p| p[k] = value, cx);
        }
        Binding::Repo(k, _, after) => {
            let k = *k;
            let Some(path) = this.tabs.get(this.active).map(|t| t.settings_key()) else { return };
            this.update_repo(&path, move |r| r[k] = value, cx);
            if let Some(after) = after {
                after(this, cx);
            }
        }
        Binding::Local(k, _) => {
            let k = *k;
            this.prefs[k] = value;
            this.save_layout();
            this.settings_changed(cx);
            cx.notify();
        }
        Binding::Computed { set, .. } => set(this, value, cx),
    }
}

fn reset(this: &mut GitVolt, def: &Def, cx: &mut Context<GitVolt>) {
    // An editor picker follows the value from outside: not its Custom being typed (`EditorPicker.tsx`).
    this.settings_ui.editor_custom.remove(def.id);
    // Back to the default (↺, Reset all): a font's custom box goes with it; asked for on the default, it shows.
    this.settings_ui.font_asked.remove(def.id);
    let d = default_of(&def.binding);
    set_bound(this, &def.binding, d, cx);
}

/// A row's ↺: the default back, and the keyboard on the row's control (`focusSettingControl`).
fn restore_default(this: &mut GitVolt, def: &Def, window: &mut Window, cx: &mut Context<GitVolt>) {
    reset(this, def, cx);
    let ui = &mut this.settings_ui;
    let control = if let Some(f) = ui.stops.get(def.id) {
        Some(f.clone())
    } else if let Some(f) = ui.fields.get_mut(def.id) {
        // It shows the default though it has the keyboard, or its blur would commit what it showed.
        f.shown = "\0".into();
        f.restored = true;
        Some(f.input.read(cx).focus.clone())
    } else {
        ui.item_stops.get(&format!("input-{}", def.id)).cloned()
    };
    if let Some(f) = control {
        window.focus(&f, cx);
    }
    cx.notify();
}

/// Every setting on an app-scope page that has a binding (web: `resetAppSettings`).
pub(crate) fn reset_app_settings(this: &mut GitVolt, cx: &mut Context<GitVolt>) {
    for def in pages::defs().iter() {
        if pages::page(def.page).is_some_and(|p| p.scope == Scope::App) && modified(this, def) {
            reset(this, def, cx);
        }
    }
}

/// Where a key goes from choice `at` of `len`, or `None` for a key that isn't the group's.
fn next_choice(key: &str, at: usize, len: usize) -> Option<usize> {
    match key {
        "right" | "down" => Some((at + 1) % len),
        "left" | "up" => Some((at + len - 1) % len),
        "home" => Some(0),
        "end" => Some(len - 1),
        "space" | "enter" => Some(at),
        _ => None,
    }
}

/// `Description`'s lines: whether it's a `• ` bullet, its text without that, and where the text starts in the whole.
fn description_lines(text: &str) -> Vec<(bool, &str, usize)> {
    let mut at = 0;
    text.split('\n')
        .map(|line| {
            let start = at;
            at += line.len() + 1;
            match line.strip_prefix("• ") {
                Some(body) => (true, body, start + "• ".len()),
                None => (false, line, start),
            }
        })
        .collect()
}

/// `clip`: `ranges` over a whole text, within its part from `start`, `len` long, from 0.
fn clip(ranges: &[Range<usize>], start: usize, len: usize) -> Vec<Range<usize>> {
    ranges
        .iter()
        .filter(|r| r.end > start && r.start < start + len)
        .map(|r| r.start.max(start) - start..r.end.min(start + len) - start)
        .collect()
}

impl GitVolt {
    fn settings_set_page(&mut self, id: &str, cx: &mut Context<Self>) {
        self.settings_ui.page = id.to_string();
        if id != "theme" {
            self.leave_theme_page(cx);
        }
        // A field of the page that's going keeps no keyboard: the dialog's Esc still has to reach it.
        self.focus_next_frame = self.settings_ui.focus.clone();
        self.settings_ui.flash = None;
        self.settings_ui.reveal = None;
        if let Some(s) = self.settings_ui.search.clone() {
            s.update(cx, |i, cx| i.set_text("", cx));
        }
        cx.notify();
    }

    /// The pages this tab shows: Repository's only with a repository.
    pub(crate) fn settings_pages(&self) -> Vec<&'static Page> {
        let has_repo = self.tabs.get(self.active).is_some_and(|t| !t.is_open_tab());
        pages::pages().iter().filter(|p| p.scope != Scope::Repo || has_repo).collect()
    }

    /// The nav's keys, while the dialog itself has the keyboard (no control or field does).
    fn settings_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let listed = self.settings_pages();
        let m = &k.modifiers;
        if m.control || m.alt || m.platform {
            return false;
        }
        let at = self
            .settings_ui
            .nav_cursor
            .or_else(|| listed.iter().position(|p| p.id == self.settings_ui.page))
            .unwrap_or(0);
        let to = match k.key.as_str() {
            "down" => Some(at + 1),
            "up" => Some(at.saturating_sub(1)),
            "home" => Some(0),
            "end" => Some(listed.len() - 1),
            _ => None,
        };
        if let Some(to) = to {
            self.settings_ui.nav_cursor = Some(to.min(listed.len() - 1));
            cx.notify();
            return true;
        }
        if matches!(k.key.as_str(), "enter" | "space")
            && let Some(i) = self.settings_ui.nav_cursor
        {
            let id = listed[i.min(listed.len() - 1)].id;
            self.settings_set_page(id, cx);
            return true;
        }
        if let Some(c) = k.key_char.as_deref().filter(|c| c.chars().count() == 1 && k.key != "enter" && k.key != "tab")
        {
            let search = self.settings_search(cx);
            let text = format!("{}{c}", search.read(cx).text());
            search.update(cx, |i, cx| i.set_text(&text, cx));
            let f = search.read(cx).focus.clone();
            window.focus(&f, cx);
            cx.notify();
            return true;
        }
        false
    }

    /// The chords it owns while open (`app_key` asks first). Every other chord stops here.
    pub(crate) fn settings_chord(&mut self, combo: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        use crate::commands::resolve_chord;
        if combo == resolve_chord("Mod+,") {
            self.close_settings(window, cx);
        } else if combo == resolve_chord("Mod+F") {
            let search = self.settings_search(cx);
            search.update(cx, |i, cx| i.select_all_text(cx));
            let f = search.read(cx).focus.clone();
            window.focus(&f, cx);
        } else if combo == resolve_chord("Mod+V") && !crate::ui::input::is_typing(window) {
            self.settings_paste(cx);
        } else {
            return false;
        }
        true
    }
}

pub(crate) const SETTINGS_W: f32 = 1120.;

/// The overlay. `None`: it's closed.
pub(crate) fn settings_overlay(
    this: &mut GitVolt,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> Option<AnyElement> {
    if !this.settings_ui.open {
        return None;
    }
    if this.settings_ui.floating {
        return Some(super::themes::floating_editor(this, window, cx));
    }
    let viewport = window.viewport_size();
    let (vw, vh) = (viewport.width.as_f32(), viewport.height.as_f32());
    let listed = this.settings_pages();
    let page = listed
        .iter()
        .copied()
        .find(|p| p.id == this.settings_ui.page)
        .or_else(|| listed.iter().copied().find(|p| p.id == "general"))
        .unwrap_or(listed[0]);
    let query = this.settings_query(cx);
    let searching = !query.trim().is_empty();
    let search = this.settings_search(cx);
    // Another page, or the search starting or ending, starts at the top; typing on in a search keeps the place.
    if this.settings_ui.shown != Some((page.id, searching)) {
        this.settings_ui.shown = Some((page.id, searching));
        this.settings_ui.scroll = ScrollHandle::new();
    }
    let counts: Option<Vec<(&'static str, usize)>> = searching.then(|| {
        let words = super::search::words(&query);
        listed
            .iter()
            .map(|p| {
                (
                    p.id,
                    pages::defs()
                        .iter()
                        .filter(|d| {
                            d.page == p.id && super::search::matches(&words, d.label, &d.description, d.keywords)
                        })
                        .count(),
                )
            })
            .collect()
    });
    let body: Vec<AnyElement> =
        if searching { results_view(this, &query, &listed, window, cx) } else { page_view(this, page, window, cx) };
    let focus = this.settings_ui.focus.get_or_insert_with(|| cx.focus_handle()).clone();
    let keycap = (query.is_empty()).then(|| {
        div().absolute().right(px(6.)).top(px(6.)).child(controls::keycap_one(&crate::commands::display_chord("Mod+F")))
    });
    let weak = cx.weak_entity();
    let search_box = {
        let field = search.read(cx);
        let (empty, focused) = (field.text().is_empty(), field.is_focused(window));
        let w2 = weak.clone();
        div()
            .relative()
            .child(
                div()
                    .id("settings-search")
                    .relative()
                    .flex()
                    .items_center()
                    .h(px(30.))
                    .pl(px(8.))
                    .pr(px(24.))
                    .rounded(px(4.))
                    .bg(theme::app_bg())
                    .border_1()
                    .border_color(if focused { theme::blue() } else { theme::section_border() })
                    .text_color(theme::text_selected())
                    .child(search.clone())
                    .when(!empty, |d| {
                        d.child(
                            div().absolute().right(px(3.)).top(px(4.)).child(tip(
                                "Clear filter",
                                div()
                                    .id("settings-search-clear")
                                    .p(px(2.))
                                    .rounded(px(3.))
                                    .cursor_pointer()
                                    .hover(|d| d.bg(theme::hover_row()))
                                    .on_click(move |_, _, cx| {
                                        w2.update(cx, |v, cx| {
                                            if let Some(s) = v.settings_ui.search.clone() {
                                                s.update(cx, |i, cx| i.set_text("", cx));
                                            }
                                            cx.notify();
                                        })
                                        .ok();
                                    })
                                    .child(icon("x", 12., theme::text_secondary())),
                            )),
                        )
                    }),
            )
            .children(keycap)
    };
    let scroll = this.settings_ui.scroll.clone();
    let panel = div()
        .id("settings-dialog")
        .occlude()
        .child(crate::ui::spin::cover())
        .relative()
        .flex()
        .flex_none()
        .w(px(SETTINGS_W.min(vw - 48.)))
        .h(px(vh - 48.))
        .bg(theme::panel_bg1())
        .border_1()
        .border_color(theme::section_border())
        .rounded(px(8.))
        .overflow_hidden()
        .shadow(crate::ui::shadow(theme::shadow_modal(), 10., 32.))
        .text_color(theme::text_normal())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .gap(px(10.))
                .w(px(if vw <= 760. { 180. } else { 220. }))
                .h_full()
                .min_h_0()
                .px(px(8.))
                .py(px(12.))
                .bg(theme::panel_bg())
                .border_r_1()
                .border_color(theme::section_border())
                .child(search_box)
                .child(nav(this, &listed, if searching { "" } else { page.id }, counts.as_deref(), cx)),
        )
        .child(
            div().relative().flex_1().min_w_0().h_full().child(
                div()
                    .flex()
                    .size_full()
                    .child(
                        div()
                            .id("settings-body")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_y_scroll()
                            .restrict_scroll_to_axis()
                            .track_scroll(&scroll)
                            .px(px(28.))
                            .pt(px(18.))
                            .pb(px(28.))
                            .children(body),
                    )
                    .child(crate::ui::scrollbar::vertical("settings-bar", &scroll)),
            ),
        )
        .child(tip(
            "Close (Esc)",
            crate::ui::anchor(
                "settings-close",
                div()
                    .id("settings-close")
                    .absolute()
                    .top(px(12.))
                    .right(px(12.))
                    .flex()
                    .size(px(22.))
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::hover_row()))
                    .on_click(cx.listener(|this, _, window, cx| this.close_settings(window, cx)))
                    .child(icon("x", 14., theme::text_secondary())),
            ),
        ));
    Some(
        div()
            .id("settings-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .child(crate::ui::spin::cover())
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::backdrop())
            .key_context("Modal")
            .track_focus(&focus)
            .on_action(cx.listener(|this, _: &CloseModal, window, cx| {
                let query = this.settings_query(cx);
                if query.is_empty() {
                    this.close_settings(window, cx);
                } else if let Some(s) = this.settings_ui.search.clone() {
                    // Cleared, and the keyboard goes to it (`SettingsOverlay.tsx`).
                    s.update(cx, |i, cx| i.set_text("", cx));
                    window.focus(&s.read(cx).focus.clone(), cx);
                    cx.notify();
                }
            }))
            .on_action({
                let root = focus.clone();
                move |_: &FocusNext, window, cx| crate::ui::modal::step_focus(&root, false, window, cx)
            })
            .on_action({
                let root = focus.clone();
                move |_: &FocusPrev, window, cx| crate::ui::modal::step_focus(&root, true, window, cx)
            })
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.close_settings(window, cx)))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                // The nav's keys, typing into the search among them, only while it has the keyboard: the dialog's own
                // focus, where a press on a page leaves it. A control's keys stay its own, as the web's.
                if crate::ui::input::is_typing(window)
                    || !this.settings_ui.focus.as_ref().is_some_and(|f| f.is_focused(window))
                {
                    return;
                }
                if this.settings_key(&e.keystroke, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(panel)
            .child(release_listener(cx))
            .into_any_element(),
    )
}

/// Drags and a held button end wherever the release lands, and follow the pointer wherever it goes.
pub(crate) fn release_listener(cx: &mut Context<GitVolt>) -> AnyElement {
    let (up, moved) = (cx.weak_entity(), cx.weak_entity());
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    up.update(cx, |this, cx| this.settings_release(cx)).ok();
                }
            });
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && e.pressed_button.is_some() {
                    moved.update(cx, |this, cx| this.on_settings_drag(e, cx)).ok();
                }
            });
        },
    )
    .absolute()
    .size_0()
    .into_any_element()
}

impl GitVolt {
    /// A deep link's row, drawn at `row`: in the middle of the body, and its control has the keyboard (`SettingsOverlay.tsx`).
    pub(super) fn reveal_setting(
        &mut self,
        id: &'static str,
        row: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_ui.reveal.as_deref() != Some(id) {
            return;
        }
        self.settings_ui.reveal = None;
        let scroll = &self.settings_ui.scroll;
        let (body, at) = (scroll.bounds(), scroll.offset());
        let by = (body.origin.y + body.size.height / 2.) - (row.origin.y + row.size.height / 2.);
        scroll.set_offset(point(at.x, (at.y + by).clamp(-scroll.max_offset().y, px(0.))));
        let control = self
            .settings_ui
            .stops
            .get(id)
            .cloned()
            .or_else(|| self.settings_ui.fields.get(id).map(|f| f.input.read(cx).focus.clone()))
            .or_else(|| self.settings_ui.item_stops.get(&format!("input-{id}")).cloned());
        if let Some(f) = control {
            window.focus(&f, cx);
        }
        cx.notify();
    }

    fn on_settings_drag(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        self.on_lane_drag(e, cx);
        self.on_order_drag(e, cx);
        self.on_float_drag(e, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::pages::Ctl;
    use serde_json::json;
    use std::prelude::v1::test;

    #[gpui::test]
    fn a_deep_link_opens_its_page_and_gives_its_control_the_keyboard(cx: &mut TestAppContext) {
        use crate::settings::test_support::{field, open_on};
        let (window, mut cx, _rt) = open_on("general", json!({}), json!({}), cx);
        window.update(&mut cx, |v, window, cx| v.show_settings(Some("editorTabSize"), window, cx)).unwrap();
        cx.run_until_parked();
        let input = field(&window, "editorTabSize", &mut cx);
        window
            .update(&mut cx, |v, window, cx| {
                assert_eq!(v.settings_ui.page, "diffs");
                assert!(input.read(cx).is_focused(window), "the setting's box has the keyboard");
            })
            .unwrap();
        window.update(&mut cx, |v, window, cx| v.show_settings(Some("editorMinimap"), window, cx)).unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |v, window, _| {
                assert!(v.settings_ui.stops["editorMinimap"].is_focused(window), "its switch")
            })
            .unwrap();
    }

    #[test]
    fn a_groups_keys_wrap_and_choose() {
        assert_eq!(next_choice("left", 0, 3), Some(2));
        assert_eq!(next_choice("right", 2, 3), Some(0));
        assert_eq!(next_choice("down", 0, 3), Some(1));
        assert_eq!(next_choice("up", 1, 3), Some(0));
        assert_eq!(next_choice("home", 2, 3), Some(0));
        assert_eq!(next_choice("end", 0, 3), Some(2));
        assert_eq!(next_choice("space", 1, 3), Some(1));
        assert_eq!(next_choice("enter", 1, 3), Some(1));
        assert_eq!(next_choice("a", 1, 3), None);
    }

    #[test]
    fn a_description_of_several_lines_has_bullets_each_with_its_share_of_the_marks() {
        let text = "Intro.\n• Alpha: first.\n• Beta: second.\nAfter.";
        let lines = description_lines(text);
        assert_eq!(
            lines.iter().map(|l| (l.0, l.1)).collect::<Vec<_>>(),
            [(false, "Intro."), (true, "Alpha: first."), (true, "Beta: second."), (false, "After.")]
        );
        for (_, line, start) in &lines {
            assert_eq!(&text[*start..*start + line.len()], *line);
        }
        let at = |w: &str| text.find(w).unwrap()..text.find(w).unwrap() + w.len();
        let marks = [at("Alpha"), at("second"), at("After")];
        let shown: Vec<Vec<&str>> = lines
            .iter()
            .map(|(_, line, start)| clip(&marks, *start, line.len()).into_iter().map(|r| &line[r]).collect())
            .collect();
        assert_eq!(shown, [vec![], vec!["Alpha"], vec!["second"], vec!["After"]]);
    }

    #[test]
    fn the_title_bar_comes_before_the_fonts_and_lists_its_choices() {
        let mut groups: Vec<&str> = Vec::new();
        for d in pages::defs().iter().filter(|d| d.page == "appearance") {
            if !groups.contains(&d.group) {
                groups.push(d.group);
            }
        }
        assert_eq!(groups, ["Density", "Window", "Fonts", "Scrolling"]);
        let lines = description_lines(&pages::def("titleBar").unwrap().description);
        assert_eq!(lines.iter().filter(|l| l.0).count(), 3);
        assert_eq!(lines.last().unwrap().1, "Takes effect when GitVolt restarts.");
        assert!(pages::def("systemTitleBar").is_none(), "the switch is gone");
    }

    #[gpui::test]
    fn a_plain_button_is_a_tab_stop_whose_enter_arms_and_then_confirms(cx: &mut TestAppContext) {
        use crate::settings::test_support::{focus_stop, open_on};
        let (window, mut cx, _rt) = open_on("advanced", json!({ "updateCheck": false }), json!({}), cx);
        focus_stop(&window, "input-resetAll", &mut cx);
        cx.simulate_keystrokes("enter");
        let armed = cx.update(|_, cx| crate::ui::arm::armed_control(cx));
        assert_eq!(armed.as_deref(), Some("setting:resetAll"));
        // A second Enter too soon (a held key's) doesn't confirm; a fresh one does.
        cx.simulate_keystrokes("enter");
        assert!(cx.update(|_, cx| crate::ui::arm::is_armed(cx)));
        cx.update(|_, cx| crate::ui::arm::age_for_test(cx));
        cx.simulate_keystrokes("enter");
        assert!(!cx.update(|_, cx| crate::ui::arm::is_armed(cx)));
        assert_eq!(window.read_with(&cx, |v, _| v.settings["updateCheck"].clone()).unwrap(), json!(true));
    }

    #[gpui::test]
    fn the_restore_button_is_a_stop_and_puts_the_keyboard_on_the_control(cx: &mut TestAppContext) {
        use crate::settings::test_support::{focus_stop, open_on};
        let (window, mut cx, _rt) = open_on("general", json!({ "updateCheck": false }), json!({}), cx);
        focus_stop(&window, "reset-updateCheck", &mut cx);
        cx.simulate_keystrokes("enter");
        let (value, focused) = window
            .update(&mut cx, |v, window, _| {
                (v.settings["updateCheck"].clone(), v.settings_ui.stops["updateCheck"].is_focused(window))
            })
            .unwrap();
        assert_eq!(value, json!(true));
        assert!(focused, "the switch has the keyboard");
    }

    #[gpui::test]
    fn a_restored_field_shows_the_default_while_it_has_the_keyboard(cx: &mut TestAppContext) {
        use crate::settings::test_support::{field, focus_stop, open_on};
        let def = pages::defs().iter().find(|d| matches!(d.control, Ctl::Number(_)) && d.page == "appearance").unwrap();
        let Ctl::Number(spec) = &def.control else { unreachable!() };
        let (window, mut cx, _rt) = open_on("appearance", json!({}), json!({}), cx);
        let default = window.read_with(&cx, |v, _| spec.shown((spec.get)(v))).unwrap();
        let reset_key = format!("reset-{}", def.id);
        window
            .update(&mut cx, |v, _, cx| {
                let d = default_of(&def.binding);
                let other = json!(d.as_f64().unwrap_or(1.) + 1.);
                set_bound(v, &def.binding, other, cx);
            })
            .unwrap();
        cx.run_until_parked();
        focus_stop(&window, &reset_key, &mut cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let input = field(&window, def.id, &mut cx);
        let (text, focused) = window
            .update(&mut cx, |_, window, cx| (input.read(cx).text().to_string(), input.read(cx).is_focused(window)))
            .unwrap();
        assert!(focused);
        assert_eq!(text, default);
    }
}

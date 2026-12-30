//! The strip's elements (`TabBar.tsx`): a tab, a group's chip, its list of tabs, the scrolling strip and its edge fades.

use super::SLIDE;
use crate::app::{GitVolt, icon};
use crate::theme;
use crate::ui::menu;
use gpui::prelude::*;
use gpui::*;
use serde_json::Value;
use std::time::Instant;

/// `.tab`: one, as the strip or the lifted copy draws it.
fn tab_element(
    this: &GitVolt,
    i: usize,
    group_color: Option<Hsla>,
    separator: bool,
    ring: bool,
    cx: &mut Context<GitVolt>,
) -> Stateful<Div> {
    let tab = &this.tabs[i];
    let active = i == this.active;
    let outlined = menu::is_target(&format!("tab:{}", tab.id), cx);
    let key: SharedString = format!("tab:{}", tab.id).into();
    let renaming = this.strip_ui.renaming.as_ref().filter(|(id, _)| *id == tab.id).map(|(_, input)| input.clone());
    // Not connected, it's a shade under the others.
    let waiting = tab.waiting_place();
    let fg = match (active, waiting.is_some()) {
        (true, false) => theme::text_selected(),
        (true, true) | (false, false) => theme::text_secondary(),
        (false, true) => theme::text_disabled(),
    };
    let state_key = format!("tab:{}", tab.state_id);
    // A remote tab's machine before its path (`host:path`).
    let unconnected = waiting.map(|place| match tab.connecting() {
        true => format!("{place} (connecting)"),
        false => format!("{place} (not connected)"),
    });
    let said = match unconnected {
        Some(_) if !tab.connecting() => SharedString::from(format!("{}, not connected", tab.name)),
        _ => tab.name.clone(),
    };
    let path = unconnected.or_else(|| {
        (!tab.is_open_tab()).then(|| match &tab.remote {
            Some(host) => format!("{host}:{}", tab.repo_path),
            None => tab.repo_path.clone(),
        })
    });
    let label = match tab.remote.is_some() || tab.reconnect.is_some() {
        // On another machine: the server before its name.
        true => div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(4.))
            .child(icon("server", 11., fg))
            .child(div().flex_1().min_w_0().truncate().child(tab.name.clone())),
        false => div().flex_1().min_w_0().truncate().child(tab.name.clone()),
    };
    let group_id: SharedString = format!("tab-close-group-{i}").into();
    let tab_group: SharedString = format!("tab-group-{i}").into();
    let close = icon("x", 12., Hsla { a: fg.a * 0.6, ..fg }).group_hover(group_id.clone(), move |d| d.text_color(fg));
    // While its repository opens, a spinner in the ×'s place, which is back under the pointer.
    let close = match tab.opening || tab.connecting() {
        true => div()
            .relative()
            .child(div().invisible().group_hover(tab_group.clone(), |d| d.visible()).child(close))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .group_hover(tab_group.clone(), |d| d.invisible())
                    .child(crate::commit_box::spinner(("tab-opening", i), 12., theme::text_secondary())),
            )
            .into_any_element(),
        false => close.into_any_element(),
    };
    div()
        .id(("tab", i))
        .group(tab_group)
        .role(Role::Tab)
        .aria_label(said)
        .aria_selected(active)
        .flex()
        // `.tab`'s `flex: 0 1 auto`: too many tabs shrink to their minimum before the strip scrolls.
        .flex_grow_0()
        .flex_shrink(1.)
        .items_center()
        .gap(px(6.))
        .h(px(crate::app::TAB_H))
        // The CSS's 90 (72 in the title bar) and 220 are the content's: padding and the border are on top of them.
        .min_w(px(this.chrome.tab_min_w()))
        .max_w(px(239.))
        .pl(px(12.))
        .pr(px(6.))
        .cursor_pointer()
        .border_r_1()
        .border_color(if separator { theme::section_border() } else { transparent_black() })
        .text_color(fg)
        .when(active, |d| d.bg(theme::action_bar_bg()))
        .when(!active, |d| d.hover(|d| d.bg(theme::hover_row())))
        .relative()
        .when(outlined, |d| d.child(crate::ui::outline()))
        .when(ring, |d| d.child(focus_ring()))
        .when_some(group_color, |d, c| d.child(div().absolute().top_0().left_0().right(px(-1.)).h(px(2.)).bg(c)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                if e.click_count == 2 {
                    this.strip_ui.drag = None;
                    this.start_tab_rename(i, window, cx);
                    return;
                }
                let Some(t) = this.tabs.get(i) else { return };
                // The tab takes the keyboard, as a click focuses it in the web UI.
                this.strip_ui.keys = Some(format!("tab:{}", t.state_id));
                this.strip_press(format!("tab:{}", t.state_id), Some(i), e.position.x.as_f32());
            }),
        )
        // Closes on the release, on the tab it went down on.
        .on_mouse_down(MouseButton::Middle, {
            let id = tab.state_id.clone();
            cx.listener(move |this, _, _, _| this.strip_ui.middle = Some(id.clone()))
        })
        .on_mouse_up(MouseButton::Middle, {
            let id = tab.state_id.clone();
            cx.listener(move |this, _, _, cx| {
                if this.strip_ui.middle.take().as_ref() == Some(&id) {
                    this.close_tab(i, cx);
                }
            })
        })
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                let weak = cx.weak_entity();
                let rows = this.tab_rows(i, &weak);
                menu::open_context_for(key.clone(), rows, e.position, window, cx);
            }),
        )
        .map(|d| {
            let _ = &state_key;
            match renaming {
                Some(input) => d.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(4.))
                        .py(px(1.))
                        .border_1()
                        .border_color(theme::blue())
                        .rounded(px(3.))
                        .bg(theme::panel_bg1())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(input),
                ),
                None => match path {
                    Some(p) => d.child(div().flex_1().min_w_0().child(crate::ui::tooltip::tip(p, label).delay(400))),
                    None => d.child(label),
                },
            }
        })
        .child(
            div()
                .id(("tab-close", i))
                .role(Role::Button)
                .cursor_pointer()
                .aria_label(format!("Close {}", tab.name))
                .group(group_id.clone())
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(18.))
                .rounded(px(3.))
                .hover(|d| d.bg(theme::control_hover_bg()))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.close_tab(i, cx);
                }))
                .child(close),
        )
}

/// A focused tab's ring: no rule of the web's own, so Chromium's `:focus-visible` default, a light line edged in near-black
/// in a dark theme (the other way round in a light one), on the tab's edge.
fn focus_ring() -> Div {
    let (line, edge) = if theme::light_now() { (0x101010, 0xffffff) } else { (0xeeeeee, 0x101010) };
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .rounded(px(2.))
        .border_1()
        .border_color(rgb(edge))
        .child(div().absolute().top_0().left_0().size_full().rounded(px(1.)).border(px(1.7)).border_color(rgb(line)))
}

/// `.tab-group-chip`: its colour, its name in the ink that reads on it, a 2 px line from its pill along its tabs. Folding
/// fades its fill out and its name to the colour, and back (`.tg-chip-pill`'s `transition: background-color, color
/// var(--motion-fast)`); `running` is set while it does.
fn chip_element(this: &GitVolt, g: &Value, ring: bool, running: &mut bool, cx: &mut Context<GitVolt>) -> AnyElement {
    let id = g["id"].as_str().unwrap_or_default().to_string();
    let collapsed = g["collapsed"] == true;
    let color = theme::tag_group(g["color"].as_str().unwrap_or("gray"));
    let fill = crate::ui::ease::eased(
        chip_fill_key(&id),
        if collapsed { 0. } else { 1. },
        // `--motion-fast` is 0s under reduced motion.
        if cx.reduce_motion() { std::time::Duration::ZERO } else { CHIP_FADE },
        crate::ui::ease::Curve::EaseIn,
        running,
    );
    let ink = theme::tg_ink();
    let mix = |a: f32, b: f32| a + (b - a) * fill;
    let (from, to) = (Rgba::from(color), Rgba::from(ink));
    let name_colour: Hsla =
        Rgba { r: mix(from.r, to.r), g: mix(from.g, to.g), b: mix(from.b, to.b), a: mix(from.a, to.a) }.into();
    let name = g["name"].as_str().unwrap_or_default().to_string();
    let key: SharedString = format!("tab-group:{id}").into();
    let (i_menu, k_menu, i_hover) = (id.clone(), key.clone(), id.clone());
    let press_key = format!("chip:{id}");
    let _ = this;
    crate::ui::anchor(
        key,
        div()
            .id(ElementId::Name(format!("tab-group-{id}").into()))
            .role(Role::Button)
            .aria_label(format!("Tab group: {}", crate::tabs::group_label(g)))
            .aria_expanded(!collapsed)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .h_full()
            .px(px(6.))
            .cursor_pointer()
            .on_hover(cx.listener(move |this, on: &bool, _, cx| this.chip_hover(i_hover.clone(), *on, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.strip_ui.list = None;
                    this.strip_ui.list_keys = None;
                    this.strip_ui.list_gen += 1;
                    this.strip_ui.keys = Some(press_key.clone());
                    this.strip_press(press_key.clone(), None, e.position.x.as_f32());
                    cx.notify();
                }),
            )
            // On the release there, as a tab's.
            .on_mouse_down(MouseButton::Middle, {
                let key = format!("chip:{id}");
                cx.listener(move |this, _, _, _| this.strip_ui.middle = Some(key.clone()))
            })
            .on_mouse_up(MouseButton::Middle, {
                let id = id.clone();
                cx.listener(move |this, _, _, cx| {
                    if this.strip_ui.middle.take() == Some(format!("chip:{id}")) {
                        this.close_tab_group(&id, cx);
                    }
                })
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |v, _, window, cx| {
                    cx.stop_propagation();
                    v.open_group_menu(i_menu.clone(), k_menu.clone(), window, cx);
                }),
            )
            .when(!collapsed, |d| d.child(div().absolute().top_0().left(px(6.)).right_0().h(px(2.)).bg(color)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .min_w(px(22.))
                    .max_w(px(140.))
                    .h(px(22.))
                    .when(!name.is_empty(), |d| d.px(px(9.)))
                    .border_2()
                    .border_color(color)
                    .rounded_tr(px(11.))
                    .rounded_br(px(11.))
                    .rounded_bl(px(11.))
                    .text_size(px(12.))
                    // The web's 600 is drawn heavier, dark on the colour, than GPUI draws a 600: bold reads the same.
                    .font_weight(FontWeight::BOLD)
                    .when(fill > 0., |d| d.bg(Hsla { a: color.a * fill, ..color }))
                    // `.tab-group-chip:focus-visible .tg-chip-pill`.
                    .when(ring, |d| {
                        d.shadow(vec![BoxShadow {
                            color: theme::focus_outline(),
                            offset: point(px(0.), px(0.)),
                            blur_radius: px(0.),
                            spread_radius: px(2.),
                            inset: false,
                        }])
                    })
                    .text_color(name_colour)
                    .when(!name.is_empty(), |d| d.child(div().min_w_0().truncate().child(name))),
            ),
    )
    .into_any_element()
}

/// Under the chip while the pointer's on the chip or the list (web: `GroupTabList`).
fn group_list(this: &GitVolt, id: &str, cx: &mut Context<GitVolt>) -> Option<AnyElement> {
    let g = this.profile["tabGroups"].as_array()?.iter().find(|g| g["id"] == id)?;
    let color = theme::tag_group(g["color"].as_str().unwrap_or("gray"));
    let chip = crate::ui::Ui::get(cx).anchor(&format!("tab-group:{id}"))?;
    let tabs: Vec<(usize, SharedString, bool)> = g["tabs"]
        .as_array()?
        .iter()
        .filter_map(|t| {
            let i = this.tabs.iter().position(|x| t == x.state_id.as_str())?;
            Some((i, this.tabs[i].name.clone(), i == this.active))
        })
        .collect();
    let (hover_id, list_id) = (id.to_string(), id.to_string());
    let mut list = div()
        .id("tg-list")
        .flex()
        .flex_col()
        .min_w(px(180.))
        .max_w(px(320.))
        .py(px(4.))
        .bg(theme::panel_bg1())
        .border_1()
        .border_t_2()
        .border_color(theme::section_border())
        .border_t_2()
        .rounded(px(6.))
        .shadow(vec![BoxShadow {
            color: theme::shadow_popup(),
            offset: point(px(0.), px(6.)),
            blur_radius: px(20.),
            spread_radius: px(0.),
            inset: false,
        }])
        .text_color(theme::text_normal())
        .occlude()
        .on_hover(cx.listener(move |this, on: &bool, _, cx| {
            this.strip_ui.on_list = *on;
            if !*on {
                this.list_hover(hover_id.clone(), false, cx);
            }
        }))
        .child(div().absolute().top(px(-2.)).left(px(-1.)).right(px(-1.)).h(px(2.)).bg(color));
    let keyed = this.strip_ui.list_keys;
    for (row, (i, name, active)) in tabs.into_iter().enumerate() {
        let _ = &list_id;
        list = list.child(
            div()
                .id(("tg-row", i))
                // `:focus`: the row the keyboard is on.
                .when(keyed == Some(row), |d| d.bg(theme::hover_row()).text_color(theme::text_selected()))
                .flex()
                .items_center()
                .gap(px(8.))
                .pl(px(8.))
                .pr(px(12.))
                .py(px(4.))
                .cursor_pointer()
                .hover(|d| d.bg(theme::hover_row()).text_color(theme::text_selected()))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.active = i;
                    this.strip_ui.list = None;
                    this.strip_ui.list_keys = None;
                    this.save_tabs(cx);
                    cx.notify();
                }))
                .child(if active {
                    icon("check", 12., theme::text_normal()).into_any_element()
                } else {
                    div().flex_none().size(px(12.)).into_any_element()
                })
                .child(div().min_w_0().truncate().child(name)),
        );
    }
    Some(
        deferred(anchored().position(point(chip.left(), chip.bottom())).snap_to_window().child(list))
            .with_priority(1)
            .into_any_element(),
    )
}

/// `.tabs`: the strip, a child of the tab bar.
pub(crate) fn strip(this: &mut GitVolt, window: &mut Window, cx: &mut Context<GitVolt>) -> AnyElement {
    if this.strip_edge_scroll(cx) {
        window.request_animation_frame();
    }
    let now = Instant::now();
    let done = this
        .strip_ui
        .drag
        .as_ref()
        .and_then(|d| d.settle.as_ref())
        .filter(|(s, _)| !s.running(now))
        .map(|(_, r)| r.clone());
    if let Some(result) = done {
        this.finish_strip_drag(result, cx);
    }
    let reveal = this.tabs.get(this.active).map(|t| t.id);
    let handle = this.strip_ui.handle.clone();
    let groups = this.profile["tabGroups"].as_array().cloned().unwrap_or_default();
    let strip_state = this.strip();
    let active_state = this.tabs.get(this.active).map(|t| t.state_id.clone());
    let drag = this.strip_ui.drag.as_ref();
    let animating = drag.is_some_and(|d| {
        d.settle.as_ref().is_some_and(|(s, _)| s.running(now)) || d.slides.values().any(|s| s.running(now))
    });
    // A collapsed group's tabs are laid out too while nothing's dragged, at a width that slides to and from none.
    let order: Vec<(String, bool)> = match drag.filter(|d| d.active) {
        Some(d) => d.strip.items(active_state.as_deref()).into_iter().map(|k| (k, false)).collect(),
        None if drag.is_none() => strip_state.laid_out(active_state.as_deref()),
        None => strip_state.items(active_state.as_deref()).into_iter().map(|k| (k, false)).collect(),
    };
    let mut sliding = false;
    let mut seen_widths = Vec::new();
    let moving: Vec<String> = drag.filter(|d| d.active).map(|d| d.moving.clone()).unwrap_or_default();
    // In the strip's content, less what it's scrolled since the drag began: the lifted unit isn't in the scrolled row.
    let lifted_dx = drag.map_or(0., |d| {
        d.settle.as_ref().map_or(d.dx, |(s, _)| s.now(now)) - (-handle.offset().x.as_f32() - d.scroll0)
    });
    let (mut row, mut lifted_children) = (
        div()
            .id("tabs")
            .role(Role::TabList)
            .aria_label("Repositories")
            .flex()
            .size_full()
            .overflow_x_scroll()
            .track_scroll(&handle),
        Vec::new(),
    );
    let mut reveal_child = None;
    // The row's children so far: a hidden tab at rest isn't one, so the scroll handle's index isn't `order`'s.
    let mut placed = 0usize;
    let view = crate::ui::Ui::get(cx).anchor("strip-view");
    // The ring on the stop with the keyboard, by the keyboard only (`:focus-visible`).
    let ring = this.strip_keys().filter(|_| window.last_input_was_keyboard()).map(String::from);
    for (child, (key, hidden)) in order.iter().enumerate() {
        let is_moving = moving.contains(key);
        let offset = drag.and_then(|d| d.slides.get(key)).map_or(0., |s| s.now(now));
        let width = drag.and_then(|d| d.widths.get(key)).copied();
        let home = drag.and_then(|d| d.lefts.get(key)).copied();
        // A tab at rest shrinks to `.tab`'s minimum, not to its label's width (its wrapper's automatic minimum).
        let mut shrinks_to = None;
        let element = if let Some(id) = key.strip_prefix("chip:") {
            let Some(g) = groups.iter().find(|g| g["id"] == id) else { continue };
            let mut fading = false;
            let chip = chip_element(this, g, ring.as_deref() == Some(key.as_str()), &mut fading, cx);
            sliding |= fading;
            chip
        } else {
            let Some(state_id) = key.strip_prefix("tab:") else { continue };
            let Some(i) = this.tabs.iter().position(|t| t.state_id == state_id) else { continue };
            if reveal == Some(this.tabs[i].id) {
                reveal_child = Some(placed);
            }
            let in_order = |q: usize| {
                order
                    .get(q)
                    .and_then(|(k, _)| k.strip_prefix("tab:"))
                    .and_then(|s| this.tabs.iter().position(|t| t.state_id == s))
            };
            let next_is_active = in_order(child + 1) == Some(this.active);
            let separator = i != this.active && !next_is_active;
            // What a drag previews on the tab that's dragged and the one it would drop onto, else its group's.
            let previewed = drag.and_then(|d| {
                d.preview.as_ref().filter(|p| is_moving || p.onto.as_deref() == Some(key)).map(|p| p.color.clone())
            });
            let colour = match previewed {
                Some(c) => c,
                None => groups
                    .iter()
                    .find(|g| g["tabs"].as_array().is_some_and(|t| t.iter().any(|x| x == state_id)))
                    .and_then(|g| g["color"].as_str().map(String::from)),
            };
            let element = crate::ui::anchor(
                format!("tabx:{i}"),
                tab_element(
                    this,
                    i,
                    colour.map(|c| theme::tag_group(&c)),
                    separator,
                    ring.as_deref() == Some(key.as_str()),
                    cx,
                ),
            )
            .into_any_element();
            // `.tab-hidden`'s slide: the width and the opacity, 150 ms ease-out, to and from none.
            let mut running = false;
            let to = if *hidden { 0. } else { 1. };
            let shown = if cx.reduce_motion() {
                to
            } else {
                crate::ui::ease::number(slide_key(state_id), to, SLIDE, &mut running)
            };
            sliding |= running;
            if shown >= 1. {
                shrinks_to = Some(this.chrome.tab_min_w());
                if let Some(b) = crate::ui::Ui::get(cx).anchor(&format!("tabx:{i}")) {
                    seen_widths.push((state_id.to_string(), b.size.width.as_f32()));
                }
                element
            } else if shown <= 0. && !running {
                continue;
            } else {
                let whole = this.strip_ui.widths.get(state_id).copied().unwrap_or(this.chrome.tab_min_w() + 19.);
                div()
                    .flex_none()
                    .h_full()
                    .overflow_hidden()
                    .w(px(whole * shown))
                    .opacity(shown)
                    .child(div().flex().h_full().w(px(whole)).child(element))
                    .into_any_element()
            }
        };
        if is_moving {
            let (Some(w), Some(l)) = (width, home) else { continue };
            row = row.child(div().flex_none().w(px(w)).h_full());
            placed += 1;
            let origin = view.map_or(0., |v| v.left().as_f32());
            lifted_children
                .push(crate::ui::lift::lifted(theme::tab_bar_bg(), element).left(px(l - origin + lifted_dx)));
            continue;
        }
        let strip_key = format!("strip:{key}");
        row = row.child(crate::ui::anchor(
            strip_key,
            div()
                .flex()
                .flex_grow_0()
                .flex_shrink(1.)
                .when_some(shrinks_to, |d, w| d.min_w(px(w)))
                .relative()
                .h_full()
                .left(px(offset))
                .child(element),
        ));
        placed += 1;
    }
    this.strip_ui.widths.extend(seen_widths);
    if sliding {
        window.request_animation_frame();
        // A group expanding grows its tabs in: the active one stays in view to the end.
        this.strip_ui.revealed = None;
    }
    if this.strip_ui.revealed != reveal && drag.is_none() {
        this.strip_ui.revealed = reveal;
        if let Some(c) = reveal_child {
            handle.scroll_to_item(c);
        }
    }
    if animating {
        window.request_animation_frame();
    }
    let list =
        this.strip_ui.list.clone().filter(|_| this.strip_ui.drag.is_none()).and_then(|id| group_list(this, &id, cx));
    // One that went from under the pointer says nothing.
    this.strip_ui.on_list &= list.is_some();
    let row = row
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, e: &MouseDownEvent, window, cx| {
                // Empty space only, as a browser's tab strip: a new tab on the Open repository screen, or where the strip is the title bar what a
                // title bar's double click does; else it moves the window.
                if e.click_count == 2 {
                    this.window_press = None;
                    if this.chrome.compact {
                        crate::chrome::title_double_click(e.position, window);
                    } else {
                        this.open_blank_tab_at(this.tabs.len(), cx);
                    }
                } else {
                    this.window_press(e);
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, e: &MouseDownEvent, window, cx| {
                let weak = cx.weak_entity();
                let rows = this.tabbar_rows(&weak);
                menu::open_context(rows, e.position, window, cx);
            }),
        );
    // Tabs past either edge: a fade there says the strip scrolls (the wheel turns it).
    let (at, max) = (-handle.offset().x.as_f32(), handle.max_offset().x.as_f32());
    let fade = |left: bool| {
        let (a, b) = (theme::tab_bar_bg(), Hsla { a: 0., ..theme::tab_bar_bg() });
        let stops = if left {
            (linear_color_stop(a, 0.), linear_color_stop(b, 1.))
        } else {
            (linear_color_stop(b, 0.), linear_color_stop(a, 1.))
        };
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(EDGE_FADE))
            .when(left, |d| d.left_0())
            .when(!left, |d| d.right_0())
            .bg(linear_gradient(90., stops.0, stops.1))
    };
    let (fade_left, fade_right) = edge_fades(at, max);
    crate::ui::anchor(
        "strip-view",
        div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .child(row)
            .when(fade_left, |d| d.child(fade(true)))
            .when(fade_right, |d| d.child(fade(false)))
            .children(lifted_children)
            .children(list),
    )
    .into_any_element()
}

/// How wide the strip's edge fades are.
const EDGE_FADE: f32 = 28.;

/// Which edges fade, scrolled `at` px of `max`: one with tabs past it.
pub(super) fn edge_fades(at: f32, max: f32) -> (bool, bool) {
    (at > 0.5, max - at > 0.5)
}

/// `--motion-fast`: 50 ms, ease-in.
const CHIP_FADE: std::time::Duration = std::time::Duration::from_millis(50);

fn chip_fill_key(group: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ("chip-fill", group).hash(&mut h);
    h.finish()
}

fn slide_key(state_id: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ("tab-slide", state_id).hash(&mut h);
    h.finish()
}

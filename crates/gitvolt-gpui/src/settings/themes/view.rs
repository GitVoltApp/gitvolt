//! Settings › Theme as drawn: the colour rows and lists, lane colours, theme cards, the editing strip, the preview and the floating editor.

use super::share::{export_file_name, theme_to_json};
use super::{CORE_COLOURS, CORE_GROUPS, FLOAT_W, TOKEN_GROUPS, as_hex, customs, in_window, token_label, typed_colour};
use crate::app::{GitVolt, icon};
use crate::settings::frame::{Choices, choice_group, group_title, rows_card};
use crate::settings::pages::{Binding, Ctl, Def};
use crate::theme::{self, Col, ThemeDef, ThemePatch};
use crate::ui::controls::{self, OnSelect};
use crate::ui::{arm, colour, toast};
use gpui::prelude::*;
use gpui::*;
use serde_json::json;
use std::rc::Rc;

fn preview_colour(token: Option<&str>, v: Option<&str>, cx: &mut App) {
    match (token, v.and_then(Col::parse)) {
        (Some(t), Some(c)) => theme::preview(Some(ThemePatch { colors: vec![(t.to_string(), c)], graph: None })),
        _ => theme::preview(None),
    }
    cx.refresh_windows();
}

fn translucent(def: &ThemeDef, token: &str) -> bool {
    let base = def.base.as_deref().or(theme::is_theme_id(&def.id).then_some(def.id.as_str()));
    base.and_then(theme::builtin).map_or(def.colors.get(token), |b| b.colors.get(token)).is_some_and(|c| c.a < 1.)
}

/// One colour: its swatch (the picker, previewing on the app), its name, and a field that applies on Enter or blur.
#[allow(clippy::too_many_arguments)]
fn colour_row(
    this: &mut GitVolt,
    token: &'static str,
    label: &'static str,
    note: &str,
    compact: bool,
    def: &ThemeDef,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let value = def.colors.get(token).copied().unwrap_or(Col::opaque(0, 0, 0));
    let shown = as_hex(value);
    let weak = cx.weak_entity();
    let w2 = weak.clone();
    let swatch = colour::swatch(
        format!("colour:{token}"),
        &value.css(),
        format!("{label} colour"),
        translucent(def, token),
        22.,
        Rc::new(move |v, _, cx| preview_colour(Some(token), Some(v), cx)),
        Rc::new(move |v, _, cx| {
            preview_colour(None, None, cx);
            let v = v.to_string();
            w2.update(cx, |this, cx| {
                if Col::parse(&v) != Some(value) {
                    this.set_theme_colour(token, &v, cx);
                }
            })
            .ok();
        }),
        Rc::new(|_, cx| preview_colour(None, None, cx)),
        cx,
    );
    let key = format!("{}colour-value:{token}", if compact { "float-" } else { "" });
    let field_key = key.clone();
    let input = this.settings_field(
        &key,
        &shown,
        "",
        Rc::new(move |v, text, cx| {
            let Some(typed) = typed_colour(text) else {
                // Not a colour: back to what it was, once it's left (the next frame sets an unfocused field's text).
                v.settings_forget_shown(&field_key);
                cx.notify();
                return;
            };
            let (def, _) = v.edited_theme();
            if Col::parse(&typed) != def.colors.get(token).copied() {
                v.set_theme_colour(token, &typed, cx);
            }
        }),
        Some(Rc::new(|_, _, cx| cx.notify())),
        window,
        cx,
    );
    input.update(cx, |i, _| i.set_max_len(32));
    let invalid = typed_colour(input.read(cx).text()).is_none();
    let focused = input.read(cx).is_focused(window);
    let (w, mono) = (if compact { 86. } else { 110. }, crate::diff::view::FONT);
    div()
        .flex()
        .items_center()
        .gap(px(9.))
        .min_h(px(if compact { 28. } else { 30. }))
        .child(swatch)
        .child(
            div()
                .flex()
                .items_baseline()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(12.))
                .text_color(theme::text_normal())
                .child(label)
                .when(!note.is_empty(), |d| {
                    d.child(
                        div()
                            .ml(px(2.5))
                            .text_size(px(10.))
                            .text_color(theme::text_secondary())
                            .child(note.to_string()),
                    )
                }),
        )
        .child(crate::ui::anchor(
            key.clone(),
            div()
                .flex()
                .flex_none()
                .items_center()
                .w(px(w))
                .h(px(24.))
                .px(px(6.))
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
                .font_family(mono)
                .text_size(px(12.))
                .text_color(theme::text_selected())
                .overflow_hidden()
                .child(input),
        ))
        .into_any_element()
}

fn colour_group_title(t: &str) -> Div {
    div()
        .mb(px(4.))
        .font_features(crate::glyphs::spacing(0.05))
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_secondary())
        .child(t.to_uppercase())
}

/// The core colours in four groups, then All colours behind a disclosure (web: `ThemeColourList`).
fn colour_list(
    this: &mut GitVolt,
    filter: &str,
    compact: bool,
    extra: Option<AnyElement>,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let (def, _) = this.edited_theme();
    let q = filter.trim().to_lowercase();
    let keep = |token: &str, label: &str, note: &str| {
        q.is_empty() || [label, note, token].iter().any(|s| s.to_lowercase().contains(&q))
    };
    let core: Vec<_> = CORE_COLOURS.iter().filter(|c| keep(c.1, c.2, c.3)).collect();
    let all: Vec<(&str, Vec<&'static str>)> = TOKEN_GROUPS
        .iter()
        .map(|(g, t)| (*g, t.iter().copied().filter(|t| keep(t, token_label(t), "")).collect::<Vec<_>>()))
        .filter(|g| !g.1.is_empty())
        .collect();
    let open = if compact { this.settings_ui.float_all } else { this.settings_ui.all_colours };
    let expanded = open.unwrap_or(!q.is_empty() && core.is_empty() && !all.is_empty());
    let mut list = div().flex().flex_col().min_w_0();
    // `@container (max-width: 600px)`: beside the preview the list is narrower than that.
    let stacked = compact
        || (this.window_width > 900. && this.settings_body_width() - 360. <= 600.)
        || this.settings_body_width() <= 600.;
    let columns = |items: Vec<AnyElement>, compact: bool| -> AnyElement {
        if compact || stacked {
            return div().flex().flex_col().gap(px(8.)).children(items).into_any_element();
        }
        // Two columns, filled across as a grid is.
        let mut rows = div().flex().flex_col().gap(px(12.));
        let mut it = items.into_iter().peekable();
        while it.peek().is_some() {
            let mut row = div().flex().gap(px(24.)).child(div().flex_1().min_w_0().child(it.next().expect("peeked")));
            row = row.child(div().flex_1().min_w_0().children(it.next()));
            rows = rows.child(row);
        }
        rows.into_any_element()
    };
    if !core.is_empty() {
        let mut groups = Vec::new();
        for g in CORE_GROUPS {
            let rows: Vec<_> = core.iter().filter(|c| c.0 == g).collect();
            if rows.is_empty() {
                continue;
            }
            let rows: Vec<AnyElement> =
                rows.iter().map(|c| colour_row(this, c.1, c.2, c.3, compact, &def, window, cx)).collect();
            groups.push(div().child(colour_group_title(g)).children(rows).into_any_element());
        }
        list = list.child(columns(groups, compact));
    }
    let has_extra = extra.is_some();
    list = list.children(extra.map(|e| div().mt(px(8.)).child(e)));
    if !all.is_empty() {
        list = list.child(crate::ui::anchor(
            if compact { "float-all-colours" } else { "all-colours" },
            div()
                .id(if compact { "float-all-toggle" } else { "all-toggle" })
                .flex()
                .items_center()
                .gap(px(4.))
                .mt(px(10.))
                .py(px(2.))
                .text_size(px(12.))
                .text_color(theme::link())
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if compact {
                        this.settings_ui.float_all = Some(!expanded);
                    } else {
                        this.settings_ui.all_colours = Some(!expanded);
                    }
                    cx.notify();
                }))
                .child(icon(if expanded { "chevron-down" } else { "chevron-right" }, 14., theme::link()))
                .child("All colours")
                .child(
                    div()
                        .ml(px(6.))
                        .text_size(px(11.))
                        .text_color(theme::text_secondary())
                        .child("every token; the ones above set most of them"),
                ),
        ));
    }
    if expanded {
        let mut groups = Vec::new();
        for (g, tokens) in &all {
            let rows: Vec<AnyElement> =
                tokens.iter().map(|t| colour_row(this, t, token_label(t), t, compact, &def, window, cx)).collect();
            groups.push(div().child(colour_group_title(g)).children(rows).into_any_element());
        }
        list = list.child(div().mt(px(8.)).child(columns(groups, compact)));
    }
    if core.is_empty() && all.is_empty() && !has_extra {
        list = list.child(
            div()
                .my(px(4.))
                .text_size(px(12.))
                .text_color(theme::text_secondary())
                .child(format!("No colour matches \"{}\"", filter.trim())),
        );
    }
    list.into_any_element()
}

/// Drag one to reorder, click to change it in the picker (web: `LaneColours`). Each is a Tab stop: Alt+←/→ moves it, the
/// keyboard going along, and Enter or Space opens its picker.
fn lane_colours(this: &mut GitVolt, compact: bool, window: &Window, cx: &mut Context<GitVolt>) -> AnyElement {
    let (def, _) = this.edited_theme();
    let lanes: Vec<Col> = def.graph.clone();
    let n = lanes.len();
    let mut row = div().relative().flex().gap(px(if compact { 4. } else { 6. }));
    for (i, c) in lanes.iter().enumerate() {
        let c = *c;
        let graph: Vec<Col> = lanes.clone();
        let weak = cx.weak_entity();
        let on_preview: colour::OnValue = Rc::new(move |v, _, cx| {
            if let Some(n) = Col::parse(v) {
                let mut g = graph.clone();
                g[i] = n;
                theme::preview(Some(ThemePatch { colors: Vec::new(), graph: Some(g) }));
                cx.refresh_windows();
            }
        });
        let on_commit: colour::OnValue = Rc::new(move |v, _, cx| {
            preview_colour(None, None, cx);
            let v = v.to_string();
            weak.update(cx, |this, cx| {
                if Col::parse(&v) != Some(c) {
                    this.set_lane_colour(i, &v, cx);
                }
            })
            .ok();
        });
        let on_cancel: crate::ui::Action = Rc::new(|_, cx| preview_colour(None, None, cx));
        let (key, label) = (format!("lane-colour:{i}"), format!("Lane {} colour", i + 1));
        let swatch = colour::swatch(
            key.clone(),
            &c.css(),
            label.clone(),
            false,
            if compact { 18. } else { 24. },
            on_preview.clone(),
            on_commit.clone(),
            on_cancel.clone(),
            cx,
        );
        let focus = this.settings_stop(&lane_key(compact, i), cx);
        // `.colour-swatch:focus-visible`: the swatch's own border goes blue.
        let ring = focus.is_focused(window) && window.last_input_was_keyboard();
        let swatch = div().relative().flex().child(swatch).when(ring, |d| {
            d.child(
                div().absolute().top_0().left_0().size_full().rounded(px(4.)).border_1().border_color(theme::blue()),
            )
        });
        let dragging = this.settings_ui.lane_drag.is_some_and(|d| d.0 == i && d.1);
        row = row.child(crate::ui::anchor(
            format!("lane:{i}"),
            div()
                .id(("lane", i))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.))
                .when(!compact, |d| {
                    d.flex_1()
                        .min_w_0()
                        .px(px(2.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme::section_border())
                        .bg(if dragging { theme::panel_bg1() } else { theme::panel_bg() })
                })
                .when(compact, |d| d.p(px(3.)))
                .cursor_grab()
                .track_focus(&focus)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.settings_ui.lane_drag = Some((i, false, e.position));
                    }),
                )
                .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                    if let Some(step) = crate::settings::frame::reorder_step(e, false) {
                        cx.stop_propagation();
                        this.step_lane(compact, i, step, n, window, cx);
                    } else if controls::is_press(e) {
                        cx.stop_propagation();
                        if !e.is_held {
                            let (k, l) = (SharedString::from(key.clone()), SharedString::from(label.clone()));
                            let (p, m, x) = (on_preview.clone(), on_commit.clone(), on_cancel.clone());
                            colour::open_picker(k, &c.css(), false, l, p, m, x, window, cx);
                        }
                    }
                }))
                .child(swatch)
                .when(!compact, |d| {
                    d.child(
                        div()
                            .max_w_full()
                            .overflow_hidden()
                            .font_family(crate::diff::view::FONT)
                            .text_size(px(11.))
                            .text_color(theme::text_secondary())
                            .child(c.css()),
                    )
                }),
        ));
    }
    row.into_any_element()
}

fn lane_key(compact: bool, i: usize) -> String {
    format!("lane:{compact}:{i}")
}

impl GitVolt {
    /// Alt+←/→ on lane `from`: one place along, the keyboard going with it.
    fn step_lane(
        &mut self,
        compact: bool,
        from: usize,
        step: isize,
        n: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(to) = from.checked_add_signed(step).filter(|t| *t < n) else { return };
        self.move_lane(from, to, cx);
        let f = self.settings_stop(&lane_key(compact, to), cx);
        window.focus(&f, cx);
    }

    /// The floating editor's own stops have the keyboard: the app's shortcuts leave their keys to them (Alt+← there moves
    /// the panel or a lane, not back).
    pub(crate) fn float_has_keys(&self, window: &Window) -> bool {
        let ui = &self.settings_ui;
        ui.floating
            && ui
                .item_stops
                .iter()
                .any(|(k, f)| (k == FLOAT_BAR || k.starts_with("lane:true:")) && f.is_focused(window))
    }
}

const FLOAT_BAR: &str = "theme-float-bar";
pub(super) const EDIT_MODE: &str = "theme-edit-mode";
/// How far Alt+an arrow moves the floating editor.
const FLOAT_STEP: f32 = 16.;

/// A card's picture of a theme, in that theme's own colours.
fn card_preview(def: &ThemeDef) -> Div {
    let get = |t: &str| def.colors.get(t).copied().unwrap_or(Col::opaque(0, 0, 0)).hsla();
    let lanes = def.graph.iter().take(4).map(|g| div().size(px(10.)).rounded_full().border_2().border_color(g.hsla()));
    div()
        .flex()
        .gap(px(6.))
        .h(px(66.))
        .flex_none()
        .p(px(8.))
        .bg(get("app-bg0"))
        .child(div().flex_none().w(px(22.)).h_full().rounded(px(3.)).bg(get("panel-bg0")))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(5.))
                .pt(px(2.))
                .child(div().h(px(6.)).w(relative(0.7)).rounded(px(3.)).bg(get("blue")))
                .child(div().h(px(6.)).w(relative(0.9)).rounded(px(3.)).opacity(0.35).bg(get("text-normal")))
                .child(div().flex().gap(px(3.)).mt(px(2.)).children(lanes)),
        )
}

/// Where the theme cards' arrows go from card `at` of `n` (`ThemeCards`): along, not round; Home and End to the ends.
fn next_card(key: &str, at: usize, n: usize) -> Option<usize> {
    let last = n.checked_sub(1)?;
    match key {
        "right" | "down" => Some((at + 1).min(last)),
        "left" | "up" => Some(at.saturating_sub(1)),
        "home" => Some(0),
        "end" => Some(last),
        _ => None,
    }
}

/// The themes as cards, a radio group (`ThemeCards`): one Tab stop, on the card the arrows were last on, else the chosen
/// one; the arrows, Home and End move along them, Space or Enter chooses, as a click does.
fn theme_cards(this: &mut GitVolt, window: &Window, cx: &mut Context<GitVolt>) -> AnyElement {
    let (current, _) = this.edited_theme();
    // Following the system: which cards are the light and the dark mode's themes.
    let following = this.settings["themeFollowsSystem"] == true;
    let mode_of = |slot: &str| following.then(|| this.settings[slot].as_str().unwrap_or_default().to_string());
    let (light_id, dark_id) = (mode_of("lightTheme"), mode_of("darkTheme"));
    let list = customs(this);
    let mut cards: Vec<(ThemeDef, bool)> = theme::builtins().iter().map(|t| (t.clone(), false)).collect();
    cards.extend(list.iter().map(|c| (theme::custom_theme_def(c), true)));
    let width = this.settings_body_width() - 2.;
    // `repeat(auto-fill, minmax(150px, 1fr))`, gap 10.
    let cols = (((width + 10.) / 160.).floor() as usize).max(1);
    let card_w = (width - (cols as f32 - 1.) * 10.) / cols as f32;
    let ids: Rc<Vec<String>> = Rc::new(cards.iter().map(|c| c.0.id.clone()).collect());
    let roving = this.settings_ui.card_cursor.clone().filter(|r| ids.contains(r)).unwrap_or_else(|| current.id.clone());
    let at = ids.iter().position(|i| *i == roving).unwrap_or(0);
    let focus = this.settings_stop("theme-cards", cx);
    let ring = focus.is_focused(window) && window.last_input_was_keyboard();
    let keys = {
        let ids = ids.clone();
        cx.listener(move |this: &mut GitVolt, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<GitVolt>| {
            let m = &e.keystroke.modifiers;
            if m.alt || m.control || m.platform {
                return;
            }
            let key = e.keystroke.key.as_str();
            if let Some(to) = next_card(key, at, ids.len()) {
                cx.stop_propagation();
                this.settings_ui.card_cursor = Some(ids[to].clone());
                cx.notify();
            } else if matches!(key, "space" | "enter") {
                cx.stop_propagation();
                if !e.is_held {
                    let id = ids[at].clone();
                    this.settings_ui.card_cursor = Some(id.clone());
                    this.set_settings(move |s| theme::pick_page_theme(s, json!(id)), cx);
                }
            }
        })
    };
    // The grid's the group too; the paste card in it isn't one of its radios, and is a stop of its own.
    let mut grid = div()
        .id("theme-cards")
        .role(Role::RadioGroup)
        .aria_label("Theme")
        .track_focus(&focus)
        .on_key_down(keys)
        .flex()
        .flex_wrap()
        .gap(px(10.));
    for (i, (def, custom)) in cards.into_iter().enumerate() {
        let checked = def.id == current.id;
        let id = def.id.clone();
        let (light, dark) = (light_id.as_deref() == Some(def.id.as_str()), dark_id.as_deref() == Some(def.id.as_str()));
        let mode = match (light, dark) {
            (true, true) => ", the light and the dark mode's theme",
            (true, false) => ", the light mode's theme",
            (false, true) => ", the dark mode's theme",
            (false, false) => "",
        };
        let label = def.label.clone();
        let focused = ring && i == at;
        grid = grid.child(
            div()
                .relative()
                .flex_none()
                .child(crate::ui::anchor(
                    format!("theme-card:{}", def.id),
                    div()
                        .id(("theme-card", i))
                        .role(Role::RadioButton)
                        .aria_label(format!("{label}{mode}"))
                        .flex()
                        .flex_col()
                        .flex_none()
                        .w(px(card_w))
                        .h(px(98.))
                        .overflow_hidden()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(theme::section_border())
                        .bg(theme::panel_bg())
                        .text_color(theme::text_selected())
                        .cursor_pointer()
                        .hover(|d| d.border_color(theme::text_secondary()))
                        .relative()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let id = id.clone();
                            this.settings_ui.card_cursor = Some(id.clone());
                            this.set_settings(move |s| theme::pick_page_theme(s, json!(id)), cx);
                        }))
                        .child(card_preview(&def))
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .items_center()
                                .justify_between()
                                .gap(px(6.))
                                .px(px(9.))
                                .text_size(px(12.))
                                .border_t_1()
                                .border_color(theme::section_border())
                                .child(div().min_w_0().truncate().child(label))
                                .when(light || dark || custom, |d| {
                                    d.child(
                                        div()
                                            .flex()
                                            .flex_none()
                                            .items_center()
                                            .gap(px(4.))
                                            .text_color(theme::text_secondary())
                                            .when(light, |d| d.child(icon("sun", 12., theme::text_secondary())))
                                            .when(dark, |d| d.child(icon("moon", 12., theme::text_secondary())))
                                            .when(custom, |d| d.child("✎")),
                                    )
                                }),
                        ),
                    // The CSS's outline: 2 px, a pixel off the card; `:focus-visible`'s over the chosen one's.
                ))
                .when(checked || focused, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(-3.))
                            .left(px(-3.))
                            .right(px(-3.))
                            .bottom(px(-3.))
                            .rounded(px(11.))
                            .border_2()
                            .border_color(if focused { theme::focus_outline() } else { theme::blue() }),
                    )
                }),
        );
    }
    // A Tab stop of its own, after the group's: Space or Enter pastes.
    let paste_focus = this.settings_stop("theme-paste", cx);
    let paste = |this: &mut GitVolt, cx: &mut Context<GitVolt>| {
        let text = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
        this.paste_theme(&text, cx);
    };
    grid.child(crate::ui::anchor(
        "theme-paste",
        crate::settings::frame::focus_ring(
            div()
                .id("theme-paste")
                .flex()
                .flex_col()
                .flex_none()
                .w(px(card_w))
                .h(px(98.))
                .items_center()
                .justify_center()
                .gap(px(4.))
                .rounded(px(8.))
                .border_1()
                .border_dashed()
                .border_color(theme::section_border())
                .text_color(theme::text_secondary())
                .cursor_pointer()
                .hover(|d| d.text_color(theme::text_selected()).border_color(theme::text_secondary()))
                .on_click(cx.listener(move |this, _, _, cx| paste(this, cx)))
                .capture_key_down(cx.listener(move |this, e: &KeyDownEvent, _, cx| {
                    if controls::is_press(e) {
                        cx.stop_propagation();
                        if !e.is_held {
                            paste(this, cx);
                        }
                    }
                }))
                .child(icon("clipboard-paste", 16., theme::text_secondary()))
                .child("Paste a theme")
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme::text_disabled())
                        .child(format!("or {} on this page", crate::commands::display_chord("Mod+V"))),
                ),
            &paste_focus,
            8.,
            window,
        ),
    ))
    .into_any_element()
}

fn strip_button(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .px(px(12.))
        .py(px(4.))
        .rounded(px(4.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::panel_bg1())
        .text_color(theme::text_selected())
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|d| d.bg(theme::hover_row()))
        .child(label)
}

/// Under the cards: for a custom theme, its name and what to do with it; for a built-in, a line and Edit mode.
fn editing_strip(this: &mut GitVolt, window: &Window, cx: &mut Context<GitVolt>) -> AnyElement {
    let (def, custom) = this.edited_theme();
    // A Tab stop: Done gives the keyboard back to it (`data-float-opener`).
    let opener = this.settings_stop(EDIT_MODE, cx);
    let weak = cx.weak_entity();
    let edit_mode = crate::ui::anchor(
        EDIT_MODE,
        crate::settings::frame::focus_ring(
            controls::tabbable_bare(
                div()
                    .id("theme-edit-mode")
                    .flex()
                    .flex_none()
                    .items_center()
                    .px(px(12.))
                    .py(px(4.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(theme::button_primary())
                    .bg(theme::button_primary())
                    .text_color(theme::text_on_accent())
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| this.open_floating_editor(window, cx)))
                    .child("Edit mode"),
                &opener,
                move |window, cx| {
                    weak.update(cx, |this, cx| this.open_floating_editor(window, cx)).ok();
                },
            ),
            &opener,
            4.,
            window,
        ),
    );
    let Some(custom) = custom else {
        return div()
            .flex()
            .items_center()
            .gap(px(12.))
            .min_h(px(66.))
            .mt(px(10.))
            .px(px(12.))
            .py(px(6.))
            .text_size(px(12.))
            .text_color(theme::text_secondary())
            .child(div().flex_1().min_w_0().child("Change any colour below to make your own copy."))
            .child(edit_mode)
            .into_any_element();
    };
    let base = custom["base"].as_str().and_then(theme::builtin).map_or("Default Dark".to_string(), |b| b.label.clone());
    let name = custom["name"].as_str().unwrap_or_default().to_string();
    let id = def.id.clone();
    let id2 = id.clone();
    let input = this.settings_field(
        "theme-name",
        &name,
        "",
        Rc::new(move |v, text, cx| v.rename_theme(&id2, text, cx)),
        None,
        window,
        cx,
    );
    input.update(cx, |i, _| i.set_max_len(80));
    let focused = input.read(cx).is_focused(window);
    let (json_def, json_custom) = (def.clone(), custom.clone());
    let (export_def, export_custom) = (def.clone(), custom.clone());
    let (remove_id, remove_name, remove_base) = (id.clone(), name.clone(), base.clone());
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .min_h(px(66.))
        .mt(px(10.))
        .px(px(12.))
        .py(px(6.))
        .rounded(px(8.))
        .border_1()
        .border_color(Hsla { a: 0.35, ..theme::blue() })
        .bg(Hsla { a: 0.08, ..theme::blue() })
        .text_size(px(12.))
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .flex_wrap()
                .items_center()
                .gap(px(2.))
                .child("Editing ")
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .w(px(170.))
                        .h(px(24.))
                        .mx(px(2.))
                        .px(px(8.))
                        .rounded(px(4.))
                        .bg(theme::app_bg())
                        .border_1()
                        .border_color(if focused { theme::blue() } else { theme::section_border() })
                        .text_color(theme::text_selected())
                        .overflow_hidden()
                        .child(input),
                )
                .child(" made from ")
                .child(div().font_weight(FontWeight::BOLD).text_color(theme::text_selected()).child(base))
                .child("; your other themes are untouched."),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .flex_none()
                .justify_end()
                .gap(px(8.))
                .child(edit_mode)
                .child(crate::ui::anchor(
                    "theme-copy",
                    strip_button("theme-copy", "Copy as JSON").on_click(cx.listener(move |_, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(theme_to_json(&json_def, Some(&json_custom))));
                        toast::show(format!("Copied {} as JSON", json_def.label), cx);
                    })),
                ))
                .child(crate::ui::anchor(
                    "theme-export",
                    strip_button("theme-export", "Export file…").on_click(cx.listener(move |this, _, _, cx| {
                        this.save_export(
                            export_file_name(&export_def.label, "theme"),
                            theme_to_json(&export_def, Some(&export_custom)),
                            cx,
                        );
                    })),
                ))
                .child(crate::ui::anchor(
                    "theme-delete",
                    strip_button("theme-delete", "Delete").text_color(theme::status_deleted()).on_click(cx.listener(
                        move |_, _, window, cx| {
                            let weak = cx.weak_entity();
                            let id = remove_id.clone();
                            let req = arm::ArmRequest {
                            body: format!(
                                "{remove_base} is selected instead. A theme you copied or exported can be pasted back."
                            )
                            .into(),
                            ..arm::ArmRequest::danger(
                                format!("Click again to delete {remove_name}"),
                                format!("Delete {remove_name}?"),
                                "Delete",
                            )
                        };
                            arm::request(
                                req,
                                arm::Origin::control("theme-delete"),
                                move |answer, window, cx| {
                                    if answer.ok {
                                        // The keyboard goes to the theme now selected (`EditingStrip.tsx`).
                                        weak.update(cx, |v, cx| {
                                            v.delete_theme(&id, cx);
                                            v.settings_ui.card_cursor = None;
                                            let cards = v.settings_stop("theme-cards", cx);
                                            window.focus(&cards, cx);
                                        })
                                        .ok();
                                    }
                                },
                                window,
                                cx,
                            );
                        },
                    )),
                )),
        )
        .into_any_element()
}

/// A static slice of the app beside the colours: drawn with the theme's tokens, previews included.
/// `LivePreview`: a few graph rows drawn by the graph itself (its painter and chips), a changed file and three diff lines,
/// in the applied theme.
fn live_preview(cx: &App) -> AnyElement {
    // The box's 340, less its border; the graph runs to the border, past the padding.
    let graph = div().mx(px(-8.)).child(crate::table::preview_graph(338., cx));
    let code = |text: &'static str, bg: Option<Hsla>| {
        div()
            .px(px(4.))
            .py(px(1.))
            .font_family(crate::diff::view::FONT)
            .text_size(px(10.))
            .whitespace_nowrap()
            .overflow_hidden()
            .text_color(theme::text_selected())
            .when_some(bg, |d, b| d.bg(b))
            .child(text)
    };
    div()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(340.))
        .p(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::app_bg())
        .text_size(px(11.))
        .text_color(theme::text_normal())
        .child(div().mb(px(4.)).text_size(px(10.)).text_color(theme::text_secondary()).child("LIVE PREVIEW"))
        .child(graph)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .mt(px(6.))
                .px(px(6.))
                .py(px(4.))
                .rounded_t(px(4.))
                .bg(theme::panel_bg())
                .child(icon("status-modified", 12., theme::status_modified()))
                .child("economy.rs"),
        )
        .child(
            div()
                .px(px(6.))
                .pb(px(6.))
                .rounded_b(px(4.))
                .bg(theme::panel_bg())
                .child(code("  let base = cargo.value();", None))
                .child(code("- let fee = base * 0.9;", Some(theme::diff_removed_line())))
                .child(code("+ let fee = base * SELL_SHARE;", Some(theme::diff_inserted_line()))),
        )
        .into_any_element()
}

const PAGE_MODES: &[(&str, &str)] = &[("light", "Light mode"), ("dark", "Dark mode")];

/// While following the system: which mode's theme the cards choose and the editors change, and the app shows meanwhile
/// (web: `ThemeModeTabs`). It starts on the system's mode.
fn theme_mode_tabs(this: &mut GitVolt, window: &mut Window, cx: &mut Context<GitVolt>) -> AnyElement {
    static DEF: std::sync::OnceLock<Def> = std::sync::OnceLock::new();
    let def = DEF.get_or_init(|| Def {
        id: "themePageMode",
        label: "The theme for",
        page: "theme",
        group: "Theme",
        keywords: "",
        description: String::new(),
        control: Ctl::OpenPage,
        binding: Binding::None,
    });
    let set = |this: &mut GitVolt, mode: &'static str, cx: &mut Context<GitVolt>| {
        if theme::set_page_dark(Some(mode == "dark")) {
            this.sync_theme(cx);
        }
        cx.notify();
    };
    let value = if theme::page_dark() { "dark" } else { "light" };
    let tabs = choice_group(this, def, Choices { value, options: PAGE_MODES, disabled: false, set }, window, cx);
    div().flex().mb(px(10.)).child(tabs).into_any_element()
}

/// Settings › Theme's body.
pub(crate) fn theme_body(this: &mut GitVolt, window: &mut Window, cx: &mut Context<GitVolt>) -> Vec<AnyElement> {
    let follow = rows_card(this, &["themeFollowsSystem"], window, cx);
    let tabs = (this.settings["themeFollowsSystem"] == true).then(|| theme_mode_tabs(this, window, cx));
    let cards = theme_cards(this, window, cx);
    let strip = editing_strip(this, window, cx);
    let lanes = lane_colours(this, false, window, cx);
    let colours = colour_list(this, "", false, None, window, cx);
    let wide = window.viewport_size().width.as_f32() > 900.;
    vec![
        div()
            .mt(px(20.))
            .child(group_title("Theme", None))
            .child(div().mb(px(12.)).child(follow))
            .children(tabs)
            .child(cards)
            .child(strip)
            .into_any_element(),
        div()
            .mt(px(20.))
            .child(group_title("Graph lanes", Some("drag to reorder, click to change")))
            .child(lanes)
            .into_any_element(),
        div()
            .mt(px(20.))
            .child(group_title("Colours", None))
            .child(if wide {
                div()
                    .flex()
                    .items_start()
                    .gap(px(20.))
                    .child(div().flex_1().min_w_0().child(colours))
                    .child(live_preview(cx))
            } else {
                div().flex().flex_col().gap(px(20.)).child(colours).child(live_preview(cx))
            })
            .into_any_element(),
    ]
}

/// The theme's control in the search results (web: `ThemeSelect`).
pub(crate) fn theme_select(
    this: &mut GitVolt,
    _: &'static Def,
    _: &mut Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let (def, _) = this.edited_theme();
    let mut options: Vec<(String, SharedString, Option<SharedString>)> =
        theme::builtins().iter().map(|t| (t.id.clone(), t.label.clone().into(), None)).collect();
    options.extend(customs(this).iter().map(|c| {
        (
            c["id"].as_str().unwrap_or_default().to_string(),
            c["name"].as_str().unwrap_or_default().to_string().into(),
            None,
        )
    }));
    let weak = cx.weak_entity();
    let on_change: OnSelect<String> = Rc::new(move |v, _, cx| {
        let v = v.clone();
        weak.update(cx, |this, cx| this.set_settings(move |s| theme::pick_page_theme(s, json!(v)), cx)).ok();
    });
    div()
        .flex()
        .flex_none()
        .w(px(240.))
        .child(controls::select("setting:theme", def.id, Rc::new(options), None, on_change, cx))
        .into_any_element()
}

/// The light theme, while following the system (web: `themeModeSelect`).
pub(crate) fn light_theme_select(
    this: &mut GitVolt,
    def: &'static Def,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    theme_mode_select(this, def, "lightTheme", window, cx)
}

/// The dark theme, while following the system.
pub(crate) fn dark_theme_select(
    this: &mut GitVolt,
    def: &'static Def,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    theme_mode_select(this, def, "darkTheme", window, cx)
}

/// The theme select's choices for one mode. An id that names no theme shows as the one drawn for it.
fn theme_mode_select(
    this: &mut GitVolt,
    _: &'static Def,
    slot: &'static str,
    _: &mut Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let id = this.settings[slot].as_str().unwrap_or_default();
    let shown = theme::theme_def(id, &this.settings["customThemes"]).id;
    let mut options: Vec<(String, SharedString, Option<SharedString>)> =
        theme::builtins().iter().map(|t| (t.id.clone(), t.label.clone().into(), None)).collect();
    options.extend(customs(this).iter().map(|c| {
        (
            c["id"].as_str().unwrap_or_default().to_string(),
            c["name"].as_str().unwrap_or_default().to_string().into(),
            None,
        )
    }));
    let weak = cx.weak_entity();
    let on_change: OnSelect<String> = Rc::new(move |v, _, cx| {
        let v = v.clone();
        weak.update(cx, |this, cx| this.set_settings(move |s| s[slot] = json!(v), cx)).ok();
    });
    div()
        .flex()
        .flex_none()
        .w(px(240.))
        .child(controls::select(format!("setting:{slot}"), shown, Rc::new(options), None, on_change, cx))
        .into_any_element()
}

/// The editor as a small panel over the live app, which stays usable behind it (web: `FloatingThemeEditor`).
pub(crate) fn floating_editor(this: &mut GitVolt, window: &mut Window, cx: &mut Context<GitVolt>) -> AnyElement {
    let (def, _) = this.edited_theme();
    let viewport = window.viewport_size();
    let (fx, fy) = in_window(this.settings_ui.float_at.0, this.settings_ui.float_at.1, viewport);
    let filter = this.settings_ui.float_filter.clone().expect("opened with it");
    let q = filter.read(cx).text().to_string();
    let lanes = q.trim().is_empty() || "graph lanes".contains(&q.trim().to_lowercase());
    let extra = lanes.then(|| {
        let l = lane_colours(this, true, window, cx);
        div().child(colour_group_title("Graph lanes")).child(l).into_any_element()
    });
    let list = colour_list(this, &q, true, extra, window, cx);
    let h = 560f32.min(viewport.height.as_f32() * 0.8);
    let bar_focus = this.settings_stop(FLOAT_BAR, cx);
    let (done_focus, done_weak) = (this.settings_stop("theme-float-done", cx), cx.weak_entity());
    let root = this.settings_ui.float_root.get_or_insert_with(|| cx.focus_handle()).clone();
    let bar_ring = bar_focus.is_focused(window) && window.last_input_was_keyboard();
    let bar = div()
        .id("theme-float-bar")
        .relative()
        .role(Role::Group)
        .aria_label(format!("Move the {} editor", def.label))
        .track_focus(&bar_focus)
        // Alt+an arrow moves it, while the bar has the keyboard.
        .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
            let m = &e.keystroke.modifiers;
            if !m.alt || m.control || m.platform || m.shift {
                return;
            }
            let (dx, dy) = match e.keystroke.key.as_str() {
                "left" => (-FLOAT_STEP, 0.),
                "right" => (FLOAT_STEP, 0.),
                "up" => (0., -FLOAT_STEP),
                "down" => (0., FLOAT_STEP),
                _ => return,
            };
            cx.stop_propagation();
            let at = this.settings_ui.float_at;
            this.settings_ui.float_at = in_window(at.0 + dx, at.1 + dy, window.viewport_size());
            cx.notify();
        }))
        // `.theme-float-bar:focus-visible`: an inset ring.
        .when(bar_ring, |d| {
            d.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded_t(px(8.))
                    .border_2()
                    .border_color(theme::focus_outline()),
            )
        })
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .h(px(34.))
        .pl(px(10.))
        .pr(px(8.))
        .border_b_1()
        .border_color(theme::section_border())
        .text_color(theme::text_selected())
        .cursor_move()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, e: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.settings_ui.float_drag = Some((e.position, this.settings_ui.float_at));
            }),
        )
        .child(icon("grip-vertical", 14., theme::text_disabled()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(def.label.clone()),
        )
        .child(crate::ui::anchor(
            "theme-float-done",
            // `.theme-float-done:focus-visible`: a ring off it, as its border is its fill.
            crate::settings::frame::focus_ring(
                controls::tabbable_bare(
                    div()
                        .id("theme-float-done")
                        .flex()
                        .flex_none()
                        .px(px(10.))
                        .py(px(3.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(theme::button_primary())
                        .bg(theme::button_primary())
                        .text_color(theme::text_on_accent())
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| this.floating_done(cx)))
                        .child("Done"),
                    &done_focus,
                    move |_, cx| {
                        done_weak.update(cx, |this, cx| this.floating_done(cx)).ok();
                    },
                ),
                &done_focus,
                4.,
                window,
            ),
        ));
    let find = {
        let weak = cx.weak_entity();
        let f = filter.clone();
        div().flex_none().px(px(10.)).pt(px(8.)).pb(px(4.)).child(controls::clearable(
            "theme-float-find",
            &filter,
            move |_, cx| {
                f.update(cx, |i, cx| i.set_text("", cx));
                weak.update(cx, |_, cx| cx.notify()).ok();
            },
            window,
            cx,
        ))
    };
    div()
        .id("theme-float")
        .absolute()
        .right(px(24. - fx))
        .bottom(px(24. - fy))
        .occlude()
        .flex()
        .flex_col()
        .w(px(FLOAT_W))
        .h(px(h))
        .overflow_hidden()
        .bg(theme::panel_bg())
        .border_1()
        .border_color(theme::section_border())
        .rounded(px(8.))
        .shadow(crate::ui::shadow(theme::shadow_modal(), 14., 40.))
        .text_size(px(12.))
        .text_color(theme::text_normal())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        // Its own Tab ring (the bar, Done, the find box, the lanes), as a dialog's; Esc is Done.
        .key_context("Modal")
        .track_focus(&root)
        .on_action({
            let root = root.clone();
            move |_: &crate::ui::modal::FocusNext, window, cx| crate::ui::modal::step_focus(&root, false, window, cx)
        })
        .on_action({
            let root = root.clone();
            move |_: &crate::ui::modal::FocusPrev, window, cx| crate::ui::modal::step_focus(&root, true, window, cx)
        })
        .on_action(cx.listener(|this, _: &crate::ui::modal::CloseModal, _, cx| this.floating_done(cx)))
        .child(crate::settings::frame::release_listener(cx))
        .child(bar)
        .child(find)
        .child(
            div()
                .id("theme-float-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .restrict_scroll_to_axis()
                .px(px(10.))
                .pt(px(6.))
                .pb(px(10.))
                .child(list),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::test_support::{field, focus_stop, open_on, stop_focused};
    use std::prelude::v1::test;

    fn chosen(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) -> String {
        window.read_with(cx, |v, _| v.edited_theme().0.id).unwrap()
    }

    #[test]
    fn the_cards_arrows_go_along_not_round() {
        assert_eq!(next_card("right", 2, 3), Some(2));
        assert_eq!(next_card("down", 0, 3), Some(1));
        assert_eq!(next_card("left", 0, 3), Some(0));
        assert_eq!(next_card("end", 0, 3), Some(2));
        assert_eq!(next_card("home", 2, 3), Some(0));
        assert_eq!(next_card("a", 0, 3), None);
    }

    #[gpui::test]
    fn the_theme_cards_are_one_stop_the_arrows_move_and_enter_or_space_chooses(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = open_on("theme", json!({}), json!({}), cx);
        let ids: Vec<String> = theme::builtins().iter().map(|t| t.id.clone()).collect();
        let start = ids.iter().position(|i| *i == chosen(&window, &mut cx)).unwrap();
        focus_stop(&window, "theme-cards", &mut cx);
        cx.simulate_keystrokes("right");
        assert_eq!(chosen(&window, &mut cx), ids[start], "the arrows only move");
        cx.simulate_keystrokes("enter");
        assert_eq!(chosen(&window, &mut cx), ids[(start + 1).min(ids.len() - 1)]);
        cx.simulate_keystrokes("end space");
        assert_eq!(chosen(&window, &mut cx), *ids.last().unwrap());
        cx.simulate_keystrokes("home left enter");
        assert_eq!(chosen(&window, &mut cx), ids[0]);
    }

    #[gpui::test]
    fn following_the_system_keeps_the_theme_and_the_mode_tabs_say_which_the_cards_choose(cx: &mut TestAppContext) {
        theme::set_system_dark(false);
        let (window, mut cx, _rt) = open_on("theme", json!({ "theme": "nord" }), json!({}), cx);
        let settings = |cx: &mut VisualTestContext| window.read_with(cx, |v, _| v.settings.clone()).unwrap();
        // A setting's control: its own stop (`stops`), not a page item's.
        let focus_control = |id: &str, cx: &mut VisualTestContext| {
            window.update(cx, |v, window, cx| window.focus(&v.settings_ui.stops[id].clone(), cx)).unwrap();
            cx.run_until_parked();
        };
        let flip = |cx: &mut VisualTestContext| {
            focus_control("themeFollowsSystem", cx);
            cx.simulate_keystrokes("space");
        };
        flip(&mut cx);
        // Nord is dark: it's the dark theme now; the system is in light mode, so the light one shows, and the tabs start there.
        let s = settings(&mut cx);
        assert_eq!(
            (&s["themeFollowsSystem"], &s["darkTheme"], &s["theme"]),
            (&json!(true), &json!("nord"), &json!("nord"))
        );
        assert_eq!((chosen(&window, &mut cx), theme::applied().id.clone()), ("light".into(), "light".into()));
        assert!(!theme::page_dark());
        // From Light, six cards along: Solarized Light, for light mode.
        focus_stop(&window, "theme-cards", &mut cx);
        cx.simulate_keystrokes("right right right right right right enter");
        let s = settings(&mut cx);
        assert_eq!((&s["lightTheme"], &s["darkTheme"]), (&json!("solarized-light"), &json!("nord")));
        // Dark mode: the cards choose the dark theme, and the app shows it meanwhile.
        focus_control("themePageMode", &mut cx);
        cx.simulate_keystrokes("right");
        assert!(theme::page_dark());
        assert_eq!((chosen(&window, &mut cx), theme::applied().id.clone()), ("nord".into(), "nord".into()));
        focus_stop(&window, "theme-cards", &mut cx);
        cx.simulate_keystrokes("home right right right right enter");
        let s = settings(&mut cx);
        assert_eq!(
            (&s["lightTheme"], &s["darkTheme"], &s["theme"]),
            (&json!("solarized-light"), &json!("dracula"), &json!("nord"))
        );
        // Leaving the page: the system's mode again.
        window.update(&mut cx, |v, window, cx| v.close_settings(window, cx)).unwrap();
        cx.run_until_parked();
        assert!(!theme::page_dark());
        assert_eq!(theme::applied().id, "solarized-light");
        // Off: the theme is the one on screen.
        window.update(&mut cx, |v, window, cx| v.show_settings(Some("themeFollowsSystem"), window, cx)).unwrap();
        cx.run_until_parked();
        flip(&mut cx);
        assert_eq!(
            (&settings(&mut cx)["themeFollowsSystem"], &settings(&mut cx)["theme"]),
            (&json!(false), &json!("solarized-light"))
        );
        theme::set_system_dark(true);
    }

    #[gpui::test]
    fn turning_following_off_under_dark_mode_keeps_the_dark_theme_the_page_shows(cx: &mut TestAppContext) {
        theme::set_system_dark(false);
        let s = json!({ "themeFollowsSystem": true, "lightTheme": "solarized-light", "darkTheme": "dracula" });
        let (window, mut cx, _rt) = open_on("theme", s, json!({}), cx);
        let focus_control = |id: &str, cx: &mut VisualTestContext| {
            window.update(cx, |v, window, cx| window.focus(&v.settings_ui.stops[id].clone(), cx)).unwrap();
            cx.run_until_parked();
        };
        focus_control("themePageMode", &mut cx);
        cx.simulate_keystrokes("right");
        assert_eq!(theme::applied().id, "dracula");
        focus_control("themeFollowsSystem", &mut cx);
        cx.simulate_keystrokes("space");
        let s = window.read_with(&cx, |v, _| v.settings.clone()).unwrap();
        assert_eq!((&s["themeFollowsSystem"], &s["theme"]), (&json!(false), &json!("dracula")));
        assert_eq!(theme::applied().id, "dracula");
        // The tabs start over on the system's mode.
        assert!(!theme::page_dark());
        theme::set_system_dark(true);
    }

    #[gpui::test]
    fn alt_and_an_arrow_moves_a_lane_and_the_keyboard_goes_along(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = open_on("theme", json!({}), json!({}), cx);
        let lanes = |cx: &mut VisualTestContext| window.read_with(cx, |v, _| v.edited_theme().0.graph).unwrap();
        let before = lanes(&mut cx);
        focus_stop(&window, &lane_key(false, 0), &mut cx);
        cx.simulate_keystrokes("alt-right");
        let after = lanes(&mut cx);
        assert_eq!((after[0], after[1]), (before[1], before[0]));
        assert!(stop_focused(&window, &lane_key(false, 1), &mut cx), "the keyboard went with it");
        cx.simulate_keystrokes("alt-left");
        assert_eq!(lanes(&mut cx), before);
        cx.simulate_keystrokes("alt-left");
        assert_eq!(lanes(&mut cx), before, "the first stays first");
    }

    #[gpui::test]
    fn the_floating_editor_moves_by_alt_and_an_arrow_and_done_gives_edit_mode_the_keyboard(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = open_on("theme", json!({}), json!({}), cx);
        window.update(&mut cx, |v, window, cx| v.open_floating_editor(window, cx)).unwrap();
        cx.run_until_parked();
        focus_stop(&window, FLOAT_BAR, &mut cx);
        cx.simulate_keystrokes("alt-left alt-up alt-left");
        let at = window.read_with(&cx, |v, _| v.settings_ui.float_at).unwrap();
        assert_eq!(at, (-2. * FLOAT_STEP, -FLOAT_STEP), "moved, not sent back by the app's Alt+←");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!window.read_with(&cx, |v, _| v.settings_ui.floating).unwrap());
        assert!(stop_focused(&window, EDIT_MODE, &mut cx), "Edit mode has the keyboard back");
    }

    #[gpui::test]
    fn a_colour_box_that_isnt_a_colour_goes_back_when_left(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = open_on("theme", json!({}), json!({}), cx);
        let key = format!("colour-value:{}", CORE_COLOURS[0].1);
        let input = field(&window, &key, &mut cx);
        let was = input.read_with(&cx, |i, _| i.text().to_string());
        window.update(&mut cx, |_, window, cx| window.focus(&input.read(cx).focus.clone(), cx)).unwrap();
        cx.simulate_input("zz");
        cx.simulate_keystrokes("enter");
        assert_ne!(input.read_with(&cx, |i, _| i.text().to_string()), was, "Enter leaves it, marked");
        window.update(&mut cx, |v, window, cx| window.focus(&v.settings_ui.focus.clone().unwrap(), cx)).unwrap();
        cx.run_until_parked();
        assert_eq!(input.read_with(&cx, |i, _| i.text().to_string()), was);
    }

    #[gpui::test]
    fn a_cleared_theme_name_snaps_back_and_a_long_one_stops_at_80(cx: &mut TestAppContext) {
        let mine = json!({ "id": "custom-a", "name": "Mine", "base": theme::DEFAULT_THEME_ID, "colors": {} });
        let (window, mut cx, _rt) =
            open_on("theme", json!({ "theme": "custom-a", "customThemes": [mine] }), json!({}), cx);
        let input = field(&window, "theme-name", &mut cx);
        let text = |cx: &mut VisualTestContext| input.read_with(cx, |i, _| i.text().to_string());
        window.update(&mut cx, |_, window, cx| window.focus(&input.read(cx).focus.clone(), cx)).unwrap();
        cx.simulate_keystrokes("secondary-a backspace enter");
        assert_eq!(text(&mut cx), "Mine");
        cx.simulate_keystrokes("secondary-a");
        cx.simulate_input(&"x".repeat(100));
        assert_eq!(text(&mut cx).len(), 80);
    }
}

//! Settings › Theme as drawn: the colour rows and lists, lane colours, theme cards, the editing strip, the preview and the floating editor.

use super::share::{export_file_name, theme_to_json};
use super::{CORE_COLOURS, CORE_GROUPS, FLOAT_W, TOKEN_GROUPS, as_hex, customs, in_window, token_label, typed_colour};
use crate::app::{GitVolt, icon};
use crate::settings::frame::group_title;
use crate::settings::pages::Def;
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
    let input = this.settings_field(
        &key,
        &shown,
        "",
        Rc::new(move |v, text, cx| {
            let Some(typed) = typed_colour(text) else {
                // Not a colour: back to what it was.
                if let Some(f) = v.settings_ui.fields.values_mut().find(|f| f.shown == text) {
                    f.shown = "\0".into();
                }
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

/// Drag one to reorder, click to change it in the picker (web: `LaneColours`).
fn lane_colours(this: &mut GitVolt, compact: bool, cx: &mut Context<GitVolt>) -> AnyElement {
    let (def, _) = this.edited_theme();
    let lanes: Vec<Col> = def.graph.clone();
    let mut row = div().relative().flex().gap(px(if compact { 4. } else { 6. }));
    for (i, c) in lanes.iter().enumerate() {
        let c = *c;
        let graph: Vec<Col> = lanes.clone();
        let weak = cx.weak_entity();
        let swatch = colour::swatch(
            format!("lane-colour:{i}"),
            &c.css(),
            format!("Lane {} colour", i + 1),
            false,
            if compact { 18. } else { 24. },
            Rc::new(move |v, _, cx| {
                if let Some(n) = Col::parse(v) {
                    let mut g = graph.clone();
                    g[i] = n;
                    theme::preview(Some(ThemePatch { colors: Vec::new(), graph: Some(g) }));
                    cx.refresh_windows();
                }
            }),
            Rc::new(move |v, _, cx| {
                preview_colour(None, None, cx);
                let v = v.to_string();
                weak.update(cx, |this, cx| {
                    if Col::parse(&v) != Some(c) {
                        this.set_lane_colour(i, &v, cx);
                    }
                })
                .ok();
            }),
            Rc::new(|_, cx| preview_colour(None, None, cx)),
            cx,
        );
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
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.settings_ui.lane_drag = Some((i, false, e.position));
                    }),
                )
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

fn theme_cards(this: &mut GitVolt, cx: &mut Context<GitVolt>) -> AnyElement {
    let (current, _) = this.edited_theme();
    let list = customs(this);
    let mut cards: Vec<(ThemeDef, bool)> = theme::builtins().iter().map(|t| (t.clone(), false)).collect();
    cards.extend(list.iter().map(|c| (theme::custom_theme_def(c), true)));
    let width = this.settings_body_width() - 2.;
    // `repeat(auto-fill, minmax(150px, 1fr))`, gap 10.
    let cols = (((width + 10.) / 160.).floor() as usize).max(1);
    let card_w = (width - (cols as f32 - 1.) * 10.) / cols as f32;
    let mut grid = div().flex().flex_wrap().gap(px(10.));
    for (i, (def, custom)) in cards.into_iter().enumerate() {
        let checked = def.id == current.id;
        let id = def.id.clone();
        let label = def.label.clone();
        grid = grid.child(
            div()
                .relative()
                .flex_none()
                .child(crate::ui::anchor(
                    format!("theme-card:{}", def.id),
                    div()
                        .id(("theme-card", i))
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
                            this.set_settings(move |s| s["theme"] = json!(id), cx);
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
                                .when(custom, |d| {
                                    d.child(div().flex_none().text_color(theme::text_secondary()).child("✎"))
                                }),
                        ),
                    // The CSS's outline: 2 px, a pixel off the card.
                ))
                .when(checked, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(-3.))
                            .left(px(-3.))
                            .right(px(-3.))
                            .bottom(px(-3.))
                            .rounded(px(11.))
                            .border_2()
                            .border_color(theme::blue()),
                    )
                }),
        );
    }
    grid.child(crate::ui::anchor(
        "theme-paste",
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
            .on_click(cx.listener(|this, _, _, cx| {
                let text = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
                this.paste_theme(&text, cx);
            }))
            .child(icon("clipboard-paste", 16., theme::text_secondary()))
            .child("Paste a theme")
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme::text_disabled())
                    .child(format!("or {} on this page", crate::commands::display_chord("Mod+V"))),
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
    let edit_mode = crate::ui::anchor(
        "theme-edit-mode",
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
                                move |answer, _, cx| {
                                    if answer.ok {
                                        weak.update(cx, |v, cx| v.delete_theme(&id, cx)).ok();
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

/// Settings › Theme's body.
pub(crate) fn theme_body(this: &mut GitVolt, window: &mut Window, cx: &mut Context<GitVolt>) -> Vec<AnyElement> {
    let cards = theme_cards(this, cx);
    let strip = editing_strip(this, window, cx);
    let lanes = lane_colours(this, false, cx);
    let colours = colour_list(this, "", false, None, window, cx);
    let wide = window.viewport_size().width.as_f32() > 900.;
    vec![
        div().mt(px(20.)).child(group_title("Theme", None)).child(cards).child(strip).into_any_element(),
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
        weak.update(cx, |this, cx| this.set_settings(move |s| s["theme"] = json!(v), cx)).ok();
    });
    div()
        .flex()
        .flex_none()
        .w(px(240.))
        .child(controls::select("setting:theme", def.id, Rc::new(options), None, on_change, cx))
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
        let l = lane_colours(this, true, cx);
        div().child(colour_group_title("Graph lanes")).child(l).into_any_element()
    });
    let list = colour_list(this, &q, true, extra, window, cx);
    let h = 560f32.min(viewport.height.as_f32() * 0.8);
    let bar = div()
        .id("theme-float-bar")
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
        .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
            let k = &e.keystroke;
            if k.key == "escape" && !k.modifiers.modified() {
                cx.stop_propagation();
                this.floating_done(cx);
            }
        }))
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

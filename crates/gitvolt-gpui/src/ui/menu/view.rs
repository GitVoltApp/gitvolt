//! A menu's element: its levels, rows, variants, radio marks and shortcuts.

use super::keys::watch_window;
use super::row::MenuRow;
use super::{BORDER, Level, NOTE_LINE_H, NOTE_PAD_Y, OPTION_H, PAD_Y, ROW_H, variant_w};
use crate::app::icon;
use crate::theme;
use crate::ui::Ui;
use crate::ui::arm;
use gpui::prelude::*;
use gpui::*;

pub(in crate::ui) fn element(window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    Ui::get(cx).menu.as_ref()?;
    watch_window(window, cx);
    let m = Ui::get(cx).menu.as_ref()?;
    let armed = Ui::get(cx).arm.armed.as_ref().filter(|a| a.origin == arm::Origin::MenuRow);
    let mut root = div().absolute().top_0().left_0().size_0();
    for (depth, lv) in m.levels.iter().enumerate() {
        let mut level = div()
            .id(("menu-level", depth))
            .debug_selector(move || format!("menu-level-{depth}"))
            .role(Role::Menu)
            .absolute()
            .left(px(lv.left))
            .top(px(lv.top))
            .w(px(lv.w))
            .min_h(px(lv.h))
            .occlude()
            .child(crate::ui::spin::cover())
            .flex()
            .flex_col()
            .py(px(PAD_Y))
            .bg(theme::panel_bg1())
            .border_1()
            .border_color(theme::section_border())
            .rounded(px(6.))
            .shadow(crate::ui::shadow(theme::shadow_popup(), 6., 20.))
            .text_size(px(13.))
            .text_color(theme::text_normal());
        for (i, r) in lv.rows.iter().enumerate() {
            let active = i == lv.active;
            match r {
                MenuRow::Separator => {
                    level = level.child(div().flex_none().h(px(1.)).my(px(4.)).bg(theme::section_border()))
                }
                MenuRow::Note { label, lines } => {
                    level = level.child(
                        div()
                            .flex_none()
                            .h(px(r.height()))
                            .max_h(px(NOTE_PAD_Y + *lines as f32 * NOTE_LINE_H))
                            .pt(px(4.))
                            .pb(px(6.))
                            .px(px(12.))
                            .text_size(px(11.))
                            .line_height(px(NOTE_LINE_H))
                            .text_color(theme::text_secondary())
                            .child(label.clone()),
                    );
                }
                MenuRow::Header { label, detail, swatch, .. } => {
                    level = level.child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(8.))
                            .h(px(ROW_H))
                            .pl(px(10.))
                            .pr(px(8.))
                            .whitespace_nowrap()
                            .text_color(theme::text_secondary())
                            .when_some(*swatch, |d, s| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .size(px(10.))
                                        .rounded(px(3.))
                                        .bg(s)
                                        .border_1()
                                        .border_color(theme::section_border()),
                                )
                            })
                            .child(div().flex_1().child(label.clone()))
                            .when_some(detail.clone(), |d, t| {
                                d.child(div().ml_auto().font_family(crate::app::MONO_FONT).text_size(px(11.)).child(t))
                            }),
                    );
                }
                MenuRow::Submenu { label, icon: name, .. } => {
                    let color = if active { theme::text_selected() } else { theme::text_normal() };
                    level = level.child(
                        row_base(active, false)
                            .text_color(color)
                            .child(icon_slot(name, color))
                            .child(div().flex_1().child(label.clone()))
                            .child(icon("chevron-right", 12., theme::text_secondary())),
                    );
                }
                MenuRow::Action(a) => {
                    let disabled = a.disabled.is_some();
                    let color = if let Some(t) = a.tint.filter(|_| !disabled) {
                        t
                    } else if disabled {
                        theme::text_disabled()
                    } else if a.radio == Some(true) {
                        theme::green()
                    } else if active {
                        theme::text_selected()
                    } else {
                        theme::text_normal()
                    };
                    let armed_here = armed.is_some() && m.armed_row == Some((depth, i));
                    let held_here = !armed_here && m.held_row == Some((depth, i));
                    let over_variant = m.over_variant == Some((depth, i));
                    let mut row = row_base(active, disabled)
                        .text_color(color)
                        .when(a.tint.is_some(), |d| d.font_weight(FontWeight::SEMIBOLD))
                        .when(a.tint.is_none(), |d| {
                            d.child(match a.radio {
                                Some(on) => radio_mark(on),
                                // Held (its action finding out whether to ask): a spinner in the icon's place.
                                None if held_here => {
                                    crate::ui::spin::spinner("loader-circle", 14., Hsla { a: color.a * 0.85, ..color })
                                        .into_any_element()
                                }
                                None => match a.dot {
                                    // `profileDotIcon`: the colour in the icon's place, a ring round the current one.
                                    Some((c, current)) => div()
                                        .flex()
                                        .flex_none()
                                        .size(px(14.))
                                        .items_center()
                                        .justify_center()
                                        .when(current, |d| {
                                            d.child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .size(px(13.))
                                                    .rounded_full()
                                                    .border_1()
                                                    .border_color(color)
                                                    .child(div().size(px(7.)).rounded_full().bg(c)),
                                            )
                                        })
                                        .when(!current, |d| d.child(div().size(px(8.)).rounded_full().bg(c)))
                                        .into_any_element(),
                                    None => icon_slot(a.icon, color).into_any_element(),
                                },
                            })
                        })
                        .when_some(a.swatch, |d, s| d.child(div().flex_none().size(px(8.)).rounded_full().bg(s)))
                        .child(div().flex_1().child(a.label.clone()))
                        .when_some(a.shortcut.clone(), |d, s| {
                            d.child(div().ml(px(16.)).text_size(px(11.)).text_color(theme::text_secondary()).child(s))
                        });
                    if !a.variants.is_empty() {
                        let mut group = div().flex().flex_none().ml(px(12.)).rounded(px(3.)).overflow_hidden();
                        for (j, v) in a.variants.iter().enumerate() {
                            let on = active && lv.variant == Some(j);
                            let lit = active
                                && !disabled
                                && lv.variant.is_none()
                                && !over_variant
                                && a.default_variant.as_ref() == Some(&v.id);
                            let vd = v.disabled.is_some();
                            let hovered = m.over_variant == Some((depth, i))
                                && m.over.is_some()
                                && hovered_variant(lv, i, j, window, cx);
                            let bg = if vd {
                                transparent_black()
                            } else if on || hovered {
                                theme::blue()
                            } else if lit {
                                theme::mix(theme::blue(), 0.7, theme::control_bg())
                            } else {
                                theme::control_bg()
                            };
                            let fg =
                                if on || hovered || lit { theme::text_on_accent() } else { theme::text_secondary() };
                            group = group.child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .justify_center()
                                    .min_w(px(22.))
                                    .h(px(20.))
                                    .px(px(5.))
                                    .when(j > 0, |d| d.border_l_1().border_color(theme::section_border()))
                                    .when(vd, |d| d.opacity(0.35))
                                    .bg(bg)
                                    .text_size(px(11.))
                                    .text_color(fg)
                                    .when_some(v.icon, |d, n| d.child(icon(n, 13., fg)))
                                    .when(v.icon.is_none(), |d| d.children(v.label.clone())),
                            );
                        }
                        row = row.child(group);
                    }
                    if armed_here && let Some(armed) = armed {
                        let tone = armed.req.tone.color();
                        let needed = Ui::get(cx).measure(&armed.req.arm, 13., FontWeight::SEMIBOLD) + 40.;
                        row = row.child(
                            div()
                                .absolute()
                                .left(px(2.))
                                .top(px(1.))
                                .bottom(px(1.))
                                .w(px(needed.max(lv.w - 6.)))
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .px(px(8.))
                                .border_1()
                                .border_color(tone)
                                .rounded(px(4.))
                                .bg(theme::mix(tone, 0.22, theme::panel_bg1()))
                                .text_color(theme::mix(tone, 0.35, theme::text_selected()))
                                .font_weight(FontWeight::SEMIBOLD)
                                .whitespace_nowrap()
                                .shadow(crate::ui::shadow(theme::shadow_popup(), 2., 8.))
                                .child(icon_slot(a.icon, theme::mix(tone, 0.35, theme::text_selected())))
                                .child(armed.req.arm.clone()),
                        );
                    }
                    level = level.child(row);
                    if armed_here && let Some(option) = armed.and_then(|a| a.req.option.as_ref()) {
                        let checked = armed.is_some_and(|a| a.checked);
                        level = level.child(
                            div()
                                .flex()
                                .flex_none()
                                .items_start()
                                .gap(px(8.))
                                .pt(px(4.))
                                .pb(px(5.))
                                .pl(px(12.))
                                .pr(px(8.))
                                .h(px(OPTION_H))
                                .when(m.on_option, |d| d.bg(theme::hover_row()).text_color(theme::text_selected()))
                                .child(crate::ui::controls::check_box(checked, 12.))
                                .child(div().flex_1().child(option.label.clone())),
                        );
                    }
                }
            }
        }
        root = root.child(level);
    }
    Some(root.into_any_element())
}

fn hovered_variant(lv: &Level, i: usize, j: usize, window: &Window, cx: &App) -> bool {
    let p = window.mouse_position();
    lv.variant_at(i, p.x.as_f32(), cx) == Some(j)
}

fn row_base(active: bool, _disabled: bool) -> Div {
    div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .h(px(ROW_H))
        .pl(px(10.))
        .pr(px(8.))
        .whitespace_nowrap()
        .when(active, |d| d.bg(theme::selected_row()))
}

/// For a script: where the open menu's row whose label holds `text` is, the deepest level first.
pub(crate) fn row_point(text: &str, cx: &App) -> Option<Point<Pixels>> {
    let menu = Ui::get(cx).menu.as_ref()?;
    menu.levels.iter().rev().find_map(|lv| {
        let i = lv.rows.iter().position(|r| match r {
            MenuRow::Action(a) => a.label.contains(text),
            MenuRow::Submenu { label, .. } => label.contains(text),
            _ => false,
        })?;
        Some(point(px(lv.left + 40.), px(lv.row_top(i, None) + lv.rows[i].height() / 2.)))
    })
}

/// For the real-input flows: every row of every level, its label and the point to press.
pub(crate) fn rows_at(cx: &App) -> Vec<serde_json::Value> {
    let Some(menu) = Ui::get(cx).menu.as_ref() else { return Vec::new() };
    let mut out = Vec::new();
    for (level, lv) in menu.levels.iter().enumerate() {
        for (i, r) in lv.rows.iter().enumerate() {
            let label = match r {
                MenuRow::Action(a) => a.label.to_string(),
                MenuRow::Submenu { label, .. } => label.to_string(),
                _ => continue,
            };
            let y = lv.row_top(i, None) + lv.rows[i].height() / 2.;
            let mut variants = Vec::new();
            if let MenuRow::Action(a) = r {
                let mut right = lv.left + lv.w - BORDER - 8.;
                for v in a.variants.iter().rev() {
                    let w = variant_w(v, cx);
                    variants.push(serde_json::json!({ "label": v.label.as_ref().map_or(v.id.to_string(), |l| l.to_string()), "x": right - w / 2. }));
                    right -= w;
                }
            }
            let (held, armed) =
                (menu.held_row == Some((level, i)), menu.armed_row == Some((level, i)) && arm::armed_on_row(cx));
            out.push(serde_json::json!({ "level": level, "label": label, "x": lv.left + 40., "y": y, "variants": variants, "held": held, "armed": armed }));
        }
    }
    out
}

/// For a script: where the variant `label` of the open menu's row holding `text` is.
pub(crate) fn variant_point(text: &str, label: &str, cx: &App) -> Option<Point<Pixels>> {
    let menu = Ui::get(cx).menu.as_ref()?;
    menu.levels.iter().rev().find_map(|lv| {
        let i = lv
            .rows
            .iter()
            .position(|r| matches!(r, MenuRow::Action(a) if a.label.contains(text) && !a.variants.is_empty()))?;
        let MenuRow::Action(a) = &lv.rows[i] else { return None };
        let mut right = lv.left + lv.w - BORDER - 8.;
        for v in a.variants.iter().rev() {
            let w = variant_w(v, cx);
            if v.label.as_ref().is_some_and(|l| l.as_ref() == label) || v.id.as_ref() == label {
                return Some(point(px(right - w / 2.), px(lv.row_top(i, None) + lv.rows[i].height() / 2.)));
            }
            right -= w;
        }
        None
    })
}

/// `.tb-radio`.
fn radio_mark(on: bool) -> AnyElement {
    let ring = if on { theme::green() } else { theme::text_secondary() };
    div()
        .flex()
        .flex_none()
        .size(px(14.))
        .items_center()
        .justify_center()
        .rounded_full()
        .border(px(1.5))
        .border_color(ring)
        .when(on, |d| d.child(div().size(px(7.)).rounded_full().bg(theme::green())))
        .into_any_element()
}

/// The row's icon, 14 px at 85%; a blank keeps the column (a select's unchosen rows).
fn icon_slot(name: &'static str, color: Hsla) -> AnyElement {
    if name.is_empty() {
        div().flex_none().size(px(14.)).into_any_element()
    } else {
        icon(name, 14., Hsla { a: color.a * 0.85, ..color }).into_any_element()
    }
}

/// `{X}` the HEAD branch, `{Y}` the clicked branch (`registry.ts`'s `tmpl`).
fn tmpl(label: &str, x: Option<&str>, y: Option<&str>) -> String {
    label
        .replace("{X}", x.filter(|s| !s.is_empty()).unwrap_or("HEAD"))
        .replace("{Y}", y.filter(|s| !s.is_empty()).unwrap_or("this branch"))
}

/// Joins groups with separators, leaving out the empty ones: `buildMenu`'s grouping.
pub(crate) fn grouped(groups: Vec<Vec<MenuRow>>) -> Vec<MenuRow> {
    let mut out = Vec::new();
    for g in groups {
        if g.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(MenuRow::Separator);
        }
        out.extend(g);
    }
    out
}

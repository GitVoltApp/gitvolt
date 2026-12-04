//! A menu's keys and wheel, and the window events that close it.

use super::pointer::{activate_row, activate_variant, open_sub, tip_row, tip_variant};
use super::row::{MenuRow, Variant, step};
use super::{BLUR_SETTLE, close, with_menu};
use crate::ui::Ui;
use crate::ui::arm;
use crate::ui::tooltip;
use gpui::*;

pub(in crate::ui) fn on_wheel(e: &ScrollEvent, _: &mut Window, cx: &mut App) {
    // A scroll doesn't close it, and the wheel outside it moves nothing behind it.
    let Some(m) = Ui::get(cx).menu.as_ref() else { return };
    let p = (e.position.x.as_f32(), e.position.y.as_f32());
    if m.hit(p, cx).is_none() {
        cx.stop_propagation();
    }
}

pub(in crate::ui) fn on_key(k: &Keystroke, window: &mut Window, cx: &mut App) {
    let Some(m) = Ui::get(cx).menu.as_ref() else { return };
    let depth = m.levels.len() - 1;
    let lv = &m.levels[depth];
    let rows = lv.rows.clone();
    let (active, variant) = (lv.active, lv.variant);
    let armed = arm::armed_on_row(cx);
    // The armed row's option: ↓ reaches it and ↑ goes back without disarming; Enter or Space toggles.
    let has_option = armed
        && m.armed_row == Some((depth, active))
        && Ui::get(cx).arm.armed.as_ref().is_some_and(|a| a.req.option.is_some());
    let on_option = m.on_option;
    if has_option {
        match k.key.as_str() {
            "down" if !on_option => {
                with_menu(cx, |m| m.on_option = true);
                return cx.refresh_windows();
            }
            "up" if on_option => {
                with_menu(cx, |m| m.on_option = false);
                return cx.refresh_windows();
            }
            "enter" | "space" if on_option => {
                let checked = Ui::get(cx).arm.armed.as_ref().is_some_and(|a| !a.checked);
                return arm::set_option(checked, cx);
            }
            _ => {}
        }
    }
    let move_to = |to: usize, window: &mut Window, cx: &mut App| {
        if armed {
            arm::disarm(window, cx);
        }
        with_menu(cx, |m| {
            let lv = &mut m.levels[depth];
            lv.active = to;
            lv.variant = None;
            m.armed_row = None;
            m.on_option = false;
        });
        tip_row(depth, to, cx);
        cx.refresh_windows();
    };
    let to_variant = |v: Option<usize>, window: &mut Window, cx: &mut App| {
        if armed {
            arm::disarm(window, cx);
        }
        with_menu(cx, |m| m.levels[depth].variant = v);
        match v {
            Some(v) => tip_variant(depth, active, v, cx),
            None => tip_row(depth, active, cx),
        }
        cx.refresh_windows();
    };
    let variants: &[Variant] = match rows.get(active) {
        Some(MenuRow::Action(a)) => &a.variants,
        _ => &[],
    };
    match k.key.as_str() {
        "down" => move_to(step(&rows, active, true), window, cx),
        "up" => move_to(step(&rows, active, false), window, cx),
        "home" => move_to(step(&rows, rows.len().saturating_sub(1), true), window, cx),
        "end" => move_to(step(&rows, 0, false), window, cx),
        "right" => {
            if matches!(rows.get(active), Some(MenuRow::Submenu { .. })) {
                open_sub(depth, active, window, cx);
            } else {
                let mut v = variant.map_or(0, |v| v + 1);
                while v < variants.len() && variants[v].disabled.is_some() {
                    v += 1;
                }
                if v < variants.len() {
                    to_variant(Some(v), window, cx);
                }
            }
        }
        "left" => {
            if let Some(cur) = variant {
                let prev = (0..cur).rev().find(|v| variants[*v].disabled.is_none());
                to_variant(prev, window, cx);
            } else if depth > 0 {
                tooltip::hide(cx);
                with_menu(cx, |m| {
                    m.levels.pop();
                });
                cx.refresh_windows();
            }
        }
        // A held key's repeats pick nothing (`if (e.repeat) break`).
        "enter" | "space" if crate::zoom::key_held() => {}
        "enter" | "space" => match rows.get(active) {
            Some(MenuRow::Submenu { .. }) => open_sub(depth, active, window, cx),
            Some(MenuRow::Action(_)) => match variant {
                Some(v) => activate_variant(depth, active, v, true, window, cx),
                None => activate_row(depth, active, true, window, cx),
            },
            _ => {}
        },
        "escape" => {
            // Esc disarms an armed row first; the menu stays.
            if armed {
                arm::disarm(window, cx);
                with_menu(cx, |m| {
                    m.armed_row = None;
                    m.on_option = false;
                });
            } else if depth > 0 {
                tooltip::hide(cx);
                with_menu(cx, |m| {
                    m.levels.pop();
                });
                cx.refresh_windows();
            } else {
                close(window, cx);
            }
        }
        "tab" => close(window, cx),
        _ => {}
    }
}

pub(super) fn watch_window(window: &mut Window, cx: &mut App) {
    let Some(m) = Ui::get(cx).menu.as_ref() else { return };
    // A resize closes it.
    if m.viewport != window.viewport_size() {
        return window.defer(cx, close);
    }
    // So does the window losing focus, once that lasts. A scripted run may never have had it.
    if window.is_window_active() || m.blur_pending || crate::hook("GITVOLT_SCRIPT").is_some() {
        return;
    }
    with_menu(cx, |m| m.blur_pending = true);
    let handle = window.window_handle();
    let seq = Ui::get(cx).menu_seq;
    let timer = cx.background_executor().timer(BLUR_SETTLE);
    cx.spawn(async move |cx| {
        timer.await;
        handle
            .update(cx, |_, window, cx| {
                if Ui::get(cx).menu_seq != seq {
                    return;
                }
                with_menu(cx, |m| m.blur_pending = false);
                if !window.is_window_active() {
                    close(window, cx);
                }
            })
            .ok();
    })
    .detach();
}

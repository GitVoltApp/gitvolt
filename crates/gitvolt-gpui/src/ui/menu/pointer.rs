//! The pointer in a menu: aiming at a submenu, its grace, hover, press and release, and picking a row.

use super::row::{MenuRow, start_index};
use super::{
    AIM_TRAIL, BORDER, CONTEXT_GUARD, Grace, Hit, Level, PRESS_SLOP, Run, SUB_MIN_W, SUBMENU_GRACE, close, level_size,
    variant_w, with_menu,
};
use crate::ui::Ui;
use crate::ui::arm;
use crate::ui::place::{self, Rect};
use crate::ui::tooltip::{self, Placement};
use gpui::*;
use std::rc::Rc;

/// Whether `p` lies inside the triangle (either winding, edges included).
fn in_triangle(p: (f32, f32), t: [(f32, f32); 3]) -> bool {
    let cross = |o: (f32, f32), a: (f32, f32), b: (f32, f32)| (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0);
    let (d1, d2, d3) = (cross(t[0], t[1], p), cross(t[1], t[2], p), cross(t[2], t[0], p));
    !((d1 < 0. || d2 < 0. || d3 < 0.) && (d1 > 0. || d2 > 0. || d3 > 0.))
}

/// Whether the move `from` → `to` heads into the submenu's box: `to` lies in the triangle from `from`
/// to the submenu's near edge (4 px past its corners). `None`: the pointer didn't move.
pub(super) fn aims_at(from: (f32, f32), to: (f32, f32), sub: Rect) -> Option<bool> {
    if from == to {
        return None;
    }
    let edge = if sub.left >= from.0 { sub.left } else { sub.right };
    Some(in_triangle(to, [from, (edge, sub.top - 4.), (edge, sub.bottom + 4.)]))
}

/// A row's tooltip sits beside the menu, on the side away from its parent level.
pub(super) fn tip_row(depth: usize, index: usize, cx: &mut App) {
    if arm::armed_on_row(cx) {
        return;
    }
    let Some(m) = Ui::get(cx).menu.as_ref() else { return };
    let Some(lv) = m.levels.get(depth) else { return };
    let Some(row) = lv.rows.get(index) else { return };
    let tip = row.tip();
    if tip.is_empty() {
        return tooltip::hide(cx);
    }
    let leftward = lv.anchor.is_some_and(|a| lv.left < a.left);
    let r = lv.row_rect(index, m.option_after(depth, cx));
    let bounds = Bounds::from_corners(point(px(r.left), px(r.top)), point(px(r.right), px(r.bottom)));
    tooltip::show_at(tip, bounds, if leftward { Placement::Left } else { Placement::Right }, cx);
}

pub(super) fn tip_variant(depth: usize, index: usize, variant: usize, cx: &mut App) {
    if arm::armed_on_row(cx) {
        return;
    }
    let Some(m) = Ui::get(cx).menu.as_ref() else { return };
    let Some(lv) = m.levels.get(depth) else { return };
    let Some(MenuRow::Action(a)) = lv.rows.get(index) else { return };
    let Some(v) = a.variants.get(variant) else { return };
    let tip = v.disabled.clone().unwrap_or_else(|| v.tooltip.clone());
    let r = lv.row_rect(index, m.option_after(depth, cx));
    let mut right = r.right - BORDER - 8.;
    for vv in a.variants[variant + 1..].iter().rev() {
        right -= variant_w(vv, cx);
    }
    let w = variant_w(v, cx);
    let bounds = Bounds::from_corners(point(px(right - w), px(r.top + 3.)), point(px(right), px(r.bottom - 3.)));
    tooltip::show_at(tip, bounds, Placement::Below, cx);
}

/// Opens the submenu of row `index` at `depth` now, kept as it is if it's open already.
pub(super) fn open_sub(depth: usize, index: usize, window: &Window, cx: &mut App) {
    tooltip::hide(cx);
    let viewport = window.viewport_size();
    let (vw, vh) = (viewport.width.as_f32(), viewport.height.as_f32());
    let Some(m) = Ui::get(cx).menu.as_ref() else { return };
    let Some(lv) = m.levels.get(depth) else { return };
    let Some(MenuRow::Submenu { rows, initial, .. }) = lv.rows.get(index) else { return };
    let rows = rows.clone();
    let start = start_index(&rows, initial.as_deref());
    let a = lv.row_rect(index, m.option_after(depth, cx));
    let already = m.levels.get(depth + 1).is_some_and(|l| l.parent == Some(index) && Rc::ptr_eq(&l.rows, &rows));
    let (w, h) = level_size(&rows, SUB_MIN_W, cx);
    let (left, top) = place::on_pixels(place::place_submenu(a, w, h, vw, vh), window.scale_factor());
    with_menu(cx, |m| {
        m.levels[depth].active = index;
        m.levels[depth].variant = None;
        if already {
            m.levels.truncate(depth + 2);
        } else {
            m.levels.truncate(depth + 1);
            m.levels.push(Level {
                rows,
                active: start,
                variant: None,
                left,
                top,
                w,
                h,
                anchor: Some(a),
                parent: Some(index),
            });
        }
    });
    cx.refresh_windows();
}

fn row_enter_now(depth: usize, index: usize, window: &Window, cx: &mut App) {
    let Some(m) = Ui::get_mut(cx).menu.as_mut() else { return };
    let Some(lv) = m.levels.get_mut(depth) else { return };
    let Some(row) = lv.rows.get(index) else { return };
    let is_sub = matches!(row, MenuRow::Submenu { .. });
    lv.active = index;
    lv.variant = None;
    let sub_open = m.levels.get(depth + 1).is_some_and(|l| l.parent == Some(index));
    if is_sub {
        if sub_open {
            // Back on the open submenu's own row: keep it, and no tooltip over it.
            tooltip::hide(cx);
            cx.refresh_windows();
            return;
        }
        tip_row(depth, index, cx);
        open_sub(depth, index, window, cx);
        return;
    }
    m.levels.truncate(depth + 1);
    tip_row(depth, index, cx);
    cx.refresh_windows();
}

fn end_grace(apply: bool, window: &Window, cx: &mut App) {
    let Some(g) = with_menu(cx, |m| m.grace.take()).flatten() else { return };
    if apply {
        row_enter_now(g.pending.0, g.pending.1, window, cx);
    }
}

/// The rest timer: without a move toward the submenu for this long, the row under the pointer takes over.
fn arm_grace(window: &Window, cx: &mut App) {
    let Some(generation) = with_menu(cx, |m| {
        m.grace_generation += 1;
        if let Some(g) = m.grace.as_mut() {
            g.generation = m.grace_generation;
        }
        m.grace_generation
    }) else {
        return;
    };
    let handle = window.window_handle();
    let timer = cx.background_executor().timer(SUBMENU_GRACE);
    cx.spawn(async move |cx| {
        timer.await;
        handle
            .update(cx, |_, window, cx| {
                if Ui::get(cx).menu.as_ref().and_then(|m| m.grace.as_ref()).is_some_and(|g| g.generation == generation)
                {
                    end_grace(true, window, cx);
                }
            })
            .ok();
    })
    .detach();
}

fn aiming(depth: usize, p: (f32, f32), cx: &App) -> Option<bool> {
    let m = Ui::get(cx).menu.as_ref()?;
    let from = *m.trail.first()?;
    let sub = m.levels.get(depth + 1)?;
    aims_at(from, p, sub.rect())
}

pub(in crate::ui) fn on_move(e: &MouseMoveEvent, window: &mut Window, cx: &mut App) {
    if Ui::get(cx).menu.is_none() {
        return;
    }
    let p = (e.position.x.as_f32(), e.position.y.as_f32());
    if Ui::get(cx).menu.as_ref().and_then(|m| m.trail.last().copied()) == Some(p) {
        return;
    }
    // Each move still toward the submenu restarts the rest timer; any other hands over at once.
    if let Some(depth) = Ui::get(cx).menu.as_ref().and_then(|m| m.grace.as_ref().map(|g| g.depth)) {
        match aiming(depth, p, cx) {
            Some(true) => arm_grace(window, cx),
            Some(false) => end_grace(true, window, cx),
            None => {}
        }
    }
    let hit = Ui::get(cx).menu.as_ref().and_then(|m| m.hit(p, cx));
    let (row, variant) = match hit {
        Some(Hit::Row(d, i)) => (Some((d, i)), None),
        Some(Hit::Variant(d, i, v)) => (Some((d, i)), Some((d, i, v))),
        _ => (None, None),
    };
    let was = Ui::get(cx).menu.as_ref().and_then(|m| m.over);
    let was_variant = Ui::get(cx).menu.as_ref().and_then(|m| m.over_variant);
    with_menu(cx, |m| {
        m.over = row;
        m.over_variant = variant.map(|(d, i, _)| (d, i));
        m.trail.push(p);
        if m.trail.len() > AIM_TRAIL {
            m.trail.remove(0);
        }
    });
    if was != row {
        if let Some((d, i)) = row {
            on_row_enter(d, i, p, window, cx);
        } else if !Ui::get(cx).menu.as_ref().is_some_and(|m| m.grace.is_some()) {
            // Off the rows: the tooltip goes unless it's an open submenu's own row.
            tooltip::hide(cx);
        }
        cx.refresh_windows();
    }
    if let Some((d, i, v)) = variant {
        if was_variant != Some((d, i)) || was != row {
            tip_variant(d, i, v, cx);
            cx.refresh_windows();
        } else {
            tip_variant(d, i, v, cx);
        }
    } else if was_variant.is_some() {
        if let Some((d, i)) = row {
            tip_row(d, i, cx);
        }
        cx.refresh_windows();
    }
}

fn on_row_enter(depth: usize, index: usize, p: (f32, f32), window: &Window, cx: &mut App) {
    let Some(m) = Ui::get(cx).menu.as_ref() else { return };
    let Some(lv) = m.levels.get(depth) else { return };
    if !lv.rows.get(index).is_some_and(MenuRow::interactive) {
        return;
    }
    // Reaching a submenu's level: it stays open, its row active again.
    if depth > 0 {
        let parent = lv.parent;
        with_menu(cx, |m| {
            m.grace = None;
            m.levels.truncate(depth + 1);
            if let Some(parent) = parent {
                m.levels[depth - 1].active = parent;
                m.levels[depth - 1].variant = None;
            }
        });
    }
    let Some(m) = Ui::get(cx).menu.as_ref() else { return };
    let has_sub = m.levels.len() > depth + 1;
    let sub_here = m.levels.get(depth + 1).is_some_and(|l| l.parent == Some(index));
    // A sibling of the open submenu's row, crossed on the way into the submenu: nothing changes yet.
    if has_sub && !sub_here && aiming(depth, p, cx) == Some(true) {
        with_menu(cx, |m| match m.grace.as_mut() {
            Some(g) if g.depth == depth => g.pending = (depth, index),
            _ => m.grace = Some(Grace { depth, pending: (depth, index), generation: 0 }),
        });
        arm_grace(window, cx);
        return;
    }
    end_grace(false, window, cx);
    row_enter_now(depth, index, window, cx);
}

pub(in crate::ui) fn on_press(e: &MouseDownEvent, window: &mut Window, cx: &mut App) {
    // A press carries on to what it hit. Its release may be the toggle's.
    let p = (e.position.x.as_f32(), e.position.y.as_f32());
    let ui = Ui::get_mut(cx);
    ui.held = Some((p, e.button == MouseButton::Right));
    ui.swallow_anchor = None;
    ui.swallow_context = false;
    let Some(m) = Ui::get(cx).menu.as_ref() else { return };
    let hit = m.hit(p, cx);
    let armed_row = m.armed_row;
    let opened_at = m.at;
    match hit {
        Some(h) => {
            // A press on another row while one is armed only disarms it.
            let on_armed = match h {
                Hit::Row(d, i) | Hit::Variant(d, i, _) => armed_row == Some((d, i)),
                Hit::Option => true,
                Hit::Inside => false,
            };
            if armed_row.is_some() && arm::armed_on_row(cx) && !on_armed {
                arm::disarm(window, cx);
                with_menu(cx, |m| {
                    m.down = None;
                    m.armed_row = None;
                    m.press = None;
                });
                return;
            }
            with_menu(cx, |m| {
                m.down = Some(h);
                m.press = None;
            });
        }
        None => {
            let anchor = m.anchor.clone();
            let on_anchor =
                anchor.as_ref().and_then(|k| Ui::get(cx).anchor(k)).is_some_and(|b| b.contains(&e.position));
            if on_anchor {
                Ui::get_mut(cx).swallow_anchor = anchor;
            }
            // A second right-click where the menu opened closes it, rather than opening it again there.
            let again = e.button == MouseButton::Right
                && opened_at.is_some_and(|a| ((p.0 - a.0).powi(2) + (p.1 - a.1).powi(2)).sqrt() < PRESS_SLOP);
            Ui::get_mut(cx).swallow_context = again;
            close(window, cx);
        }
    }
}

pub(in crate::ui) fn on_release(e: &MouseUpEvent, window: &mut Window, cx: &mut App) {
    let p = (e.position.x.as_f32(), e.position.y.as_f32());
    let ui = Ui::get_mut(cx);
    ui.held = None;
    let swallow = ui.swallow_anchor.take();
    let _ = swallow;
    let Some(m) = ui.menu.as_mut() else { return };
    let press = m.press.take();
    let down = m.down.take();
    let hit = Ui::get(cx).menu.as_ref().and_then(|m| m.hit(p, cx));
    if let Some(press) = press {
        // The release of the press that opened it.
        let far = ((p.0 - press.at.0).powi(2) + (p.1 - press.at.1).powi(2)).sqrt() >= PRESS_SLOP;
        if !far && !(press.right && press.opened.elapsed() >= CONTEXT_GUARD) {
            return;
        }
        if let Some(hit) = hit {
            click(hit, window, cx);
        }
    } else if let (Some(a), Some(b)) = (down, hit)
        && a == b
    {
        click(a, window, cx);
    }
}

/// A row, a variant or the armed row's option clicked.
fn click(hit: Hit, window: &mut Window, cx: &mut App) {
    match hit {
        Hit::Row(d, i) => activate_row(d, i, false, window, cx),
        Hit::Variant(d, i, v) => activate_variant(d, i, v, false, window, cx),
        Hit::Option => {
            let checked = Ui::get(cx).arm.armed.as_ref().is_some_and(|a| !a.checked);
            arm::set_option(checked, cx);
        }
        Hit::Inside => {}
    }
}

pub(super) fn activate_row(depth: usize, index: usize, by_key: bool, window: &mut Window, cx: &mut App) {
    let Some(m) = Ui::get(cx).menu.as_ref() else { return };
    let Some(row) = m.levels.get(depth).and_then(|l| l.rows.get(index)).cloned() else { return };
    match row {
        MenuRow::Submenu { .. } => open_sub(depth, index, window, cx),
        MenuRow::Action(a) if a.disabled.is_none() => pick(depth, index, (&a.id, &a.label), a.run, by_key, window, cx),
        _ => {}
    }
}

pub(super) fn activate_variant(
    depth: usize,
    index: usize,
    variant: usize,
    by_key: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(m) = Ui::get(cx).menu.as_ref() else { return };
    let Some(MenuRow::Action(a)) = m.levels.get(depth).and_then(|l| l.rows.get(index)).cloned() else { return };
    if let Some(v) = a.variants.get(variant).filter(|v| v.disabled.is_none()) {
        let label = format!("{}: {}", a.label, v.label.as_ref().unwrap_or(&v.tooltip));
        pick(depth, index, (&v.id, &label), v.run.clone(), by_key, window, cx);
    }
}

/// Runs a pick with its row as the origin: an action that asks arms the row and the menu stays open,
/// and the armed row's own second pick confirms it. Otherwise the menu closes after it.
fn pick(
    depth: usize,
    index: usize,
    (id, label): (&str, &str),
    run: Run,
    by_key: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(m) = Ui::get(cx).menu.as_ref() else { return };
    let seq = m.seq;
    // Its action is still finding out whether to ask: it already runs, so a pick meanwhile runs nothing. The row arms,
    // or the menu closes, once the answer comes.
    if m.held_row == Some((depth, index)) {
        return;
    }
    if m.armed_row == Some((depth, index)) && arm::armed_on_row(cx) {
        if if by_key { arm::confirm_key(window, cx) } else { arm::confirm_click(window, cx) } {
            close(window, cx);
        }
        return;
    }
    Ui::get_mut(cx).arm.running_row = true;
    match Ui::get(cx).row_runner.clone() {
        Some(runner) => runner(id, label, &run, window, cx),
        None => run(window, cx),
    }
    Ui::get_mut(cx).arm.running_row = false;
    let held = std::mem::take(&mut Ui::get_mut(cx).arm.held);
    if arm::armed_on_row(cx) || held {
        let armed = arm::armed_on_row(cx);
        with_menu(cx, |m| {
            m.armed_row = Some((depth, index));
            m.held_row = (held && !armed).then_some((depth, index));
        });
        tooltip::hide(cx);
        cx.refresh_windows();
        return;
    }
    if Ui::get(cx).menu.as_ref().is_some_and(|m| m.seq == seq) {
        close(window, cx);
    }
}

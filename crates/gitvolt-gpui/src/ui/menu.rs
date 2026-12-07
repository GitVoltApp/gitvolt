//! Context menus and dropdowns (`ui/src/menu/*`): rows with icons, shortcuts and variants, separators,
//! headers and submenus; the keyboard; press, drag and release to pick; a row takes the pointer at
//! once unless it's heading into the open submenu (menu-aim).
//!
//! ```ignore
//! on_mouse_down(MouseButton::Right, |e, window, cx| {
//!     menu::open_context(rows(), e.position, window, cx);
//! })
//! // A dropdown under a `ui::anchor("toolbar.fetch", ..)`, opened by its press:
//! menu::open_below("toolbar.fetch", rows(), Default::default(), window, cx);
//! ```
//!
//! A row's `run` gets the window; it arms itself with `arm::request(req, Origin::current(cx), ..)`, and
//! then the menu stays open with the row armed. Without arming, the menu closes after `run`.

use super::Ui;
use super::arm;
use super::place::{self, Rect};
use super::tooltip;
use gpui::*;
use std::rc::Rc;
use std::time::{Duration, Instant};

mod keys;
mod pointer;
mod row;
mod view;

pub(super) use keys::{on_key, on_wheel};
use pointer::open_sub;
pub(super) use pointer::{on_move, on_press, on_release};
use row::start_index;
pub(crate) use row::{MenuRow, NOT_YET, Variant};
#[cfg(test)]
pub(crate) use row::{action, labels};
pub(super) use view::element;
pub(crate) use view::{grouped, row_point, rows_at, variant_point};

const ROW_H: f32 = 26.;
const SEP_H: f32 = 9.;
const PAD_Y: f32 = 4.;
const BORDER: f32 = 1.;
const ROOT_MIN_W: f32 = 220.;
const SUB_MIN_W: f32 = 200.;
const OPTION_H: f32 = 28.;
const NOTE_W: f32 = 264.;
const NOTE_LINE_H: f32 = 15.;
const NOTE_PAD_Y: f32 = 10.;
/// The pointer may cross sibling rows on a diagonal into an open submenu: a row takes over once it
/// stops heading there, at once for any other move, or after this long without one.
const SUBMENU_GRACE: Duration = Duration::from_millis(300);
const AIM_TRAIL: usize = 3;
/// A release this near the press point is a click on the opener, not a drag onto an item.
const PRESS_SLOP: f32 = 4.;
/// A right press's menu opens under the pointer: how long before a still release picks.
const CONTEXT_GUARD: Duration = Duration::from_millis(150);
/// A window blur closes the menu only once it's stayed unfocused this long (a window manager's focus
/// bounce on a press).
pub(super) const BLUR_SETTLE: Duration = Duration::from_millis(150);

type Run = super::Action;
pub(crate) type Builder = Rc<dyn Fn(&mut App) -> Vec<MenuRow>>;

/// One open level: the root, then each open submenu.
struct Level {
    rows: Rc<Vec<MenuRow>>,
    active: usize,
    /// The variant the keyboard's on.
    variant: Option<usize>,
    left: f32,
    top: f32,
    w: f32,
    h: f32,
    /// The row it hangs from, and that row's index a level up.
    anchor: Option<Rect>,
    parent: Option<usize>,
}

impl Level {
    fn rect(&self) -> Rect {
        Rect { left: self.left, right: self.left + self.w, top: self.top, bottom: self.top + self.h }
    }

    /// The row at `y` (window coordinates) and its top.
    fn row_at(&self, y: f32, option_after: Option<usize>) -> Option<usize> {
        let mut at = self.top + BORDER + PAD_Y;
        for (i, r) in self.rows.iter().enumerate() {
            let h = r.height();
            if y >= at && y < at + h {
                return Some(i);
            }
            at += h;
            if option_after == Some(i) {
                at += OPTION_H;
            }
        }
        None
    }

    fn row_top(&self, index: usize, option_after: Option<usize>) -> f32 {
        let mut at = self.top + BORDER + PAD_Y;
        for (i, r) in self.rows.iter().enumerate() {
            if i == index {
                return at;
            }
            at += r.height();
            if option_after == Some(i) {
                at += OPTION_H;
            }
        }
        at
    }

    fn row_rect(&self, index: usize, option_after: Option<usize>) -> Rect {
        let top = self.row_top(index, option_after);
        Rect {
            left: self.left,
            right: self.left + self.w,
            top,
            bottom: top + self.rows.get(index).map_or(ROW_H, MenuRow::height),
        }
    }

    /// The variant under `x` on row `i`.
    fn variant_at(&self, i: usize, x: f32, cx: &App) -> Option<usize> {
        let MenuRow::Action(a) = self.rows.get(i)? else { return None };
        if a.variants.is_empty() {
            return None;
        }
        let mut right = self.left + self.w - BORDER - 8.;
        for (j, v) in a.variants.iter().enumerate().rev() {
            let w = variant_w(v, cx);
            if x >= right - w && x < right {
                return Some(j);
            }
            right -= w;
        }
        None
    }
}

fn variant_w(v: &Variant, cx: &App) -> f32 {
    match (&v.icon, &v.label) {
        (Some(_), _) => 23.,
        (None, Some(l)) => (Ui::get(cx).measure(l, 11., FontWeight::NORMAL) + 10.).max(22.) + 1.,
        _ => 23.,
    }
}

/// The press that opened the menu, still held.
#[derive(Clone, Copy)]
struct Press {
    at: (f32, f32),
    right: bool,
    opened: Instant,
}

/// What's waiting while the pointer heads into the open submenu below `depth`.
struct Grace {
    depth: usize,
    pending: (usize, usize),
    generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    Row(usize, usize),
    Variant(usize, usize, usize),
    Option,
    Inside,
}

pub(crate) struct MenuState {
    levels: Vec<Level>,
    build: Option<Builder>,
    anchor: Option<SharedString>,
    target: Option<SharedString>,
    pub(super) seq: u64,
    label: Option<SharedString>,
    /// Where a context menu (one not dropped from an anchor) opened: a right press there again only closes it.
    at: Option<(f32, f32)>,
    press: Option<Press>,
    down: Option<Hit>,
    trail: Vec<(f32, f32)>,
    grace: Option<Grace>,
    grace_generation: u64,
    over: Option<(usize, usize)>,
    over_variant: Option<(usize, usize)>,
    /// The keyboard's on the armed row's option.
    on_option: bool,
    /// The row that's armed: (depth, index).
    armed_row: Option<(usize, usize)>,
    /// The row whose action holds the menu open while it finds out whether to ask (`arm::hold_row`): it shows a
    /// spinner in its icon's place, and a pick on it runs nothing more.
    held_row: Option<(usize, usize)>,
    viewport: Size<Pixels>,
    blur_pending: bool,
}

#[derive(Default, Clone)]
pub(crate) struct OpenOptions {
    /// The row to start on, else the first enabled one.
    pub(crate) initial: Option<SharedString>,
    /// Re-run by `refresh`.
    pub(crate) build: Option<Builder>,
    pub(crate) label: Option<SharedString>,
    /// As narrow as its longest row.
    pub(crate) narrow: bool,
}

fn level_size(rows: &[MenuRow], min_w: f32, cx: &App) -> (f32, f32) {
    let ui = Ui::get(cx);
    let mut w = min_w;
    let mut h = 2. * (PAD_Y + BORDER);
    for r in rows {
        h += r.height();
        let row = match r {
            MenuRow::Separator => 0.,
            MenuRow::Note { label, .. } => 24. + ui.measure(label, 11., FontWeight::NORMAL).min(NOTE_W),
            MenuRow::Header { label, detail, swatch, .. } => {
                18. + ui.measure(label, 13., FontWeight::NORMAL)
                    + swatch.map_or(0., |_| 18.)
                    + detail.as_ref().map_or(0., |d| 24. + ui.measure(d, 11., FontWeight::NORMAL))
            }
            MenuRow::Submenu { label, .. } => 18. + 22. + ui.measure(label, 13., FontWeight::NORMAL) + 20.,
            MenuRow::Action(a) => {
                let variants: f32 = a.variants.iter().map(|v| variant_w(v, cx)).sum();
                if a.tint.is_some() {
                    w = w.max((18. + ui.measure(&a.label, 13., FontWeight::SEMIBOLD)).ceil() + 2. * BORDER);
                    continue;
                }
                18. + 22.
                    + ui.measure(&a.label, 13., FontWeight::NORMAL)
                    + a.swatch.map_or(0., |_| 16.)
                    + a.shortcut.as_ref().map_or(0., |s| 24. + ui.measure(s, 11., FontWeight::NORMAL))
                    + if a.variants.is_empty() { 0. } else { 20. + variants }
            }
        };
        w = w.max(row.ceil() + 2. * BORDER);
    }
    (w, h)
}

impl MenuState {
    fn option_after(&self, depth: usize, cx: &App) -> Option<usize> {
        let (d, i) = self.armed_row?;
        (d == depth && Ui::get(cx).arm.armed.as_ref().is_some_and(|a| a.req.option.is_some())).then_some(i)
    }

    fn hit(&self, p: (f32, f32), cx: &App) -> Option<Hit> {
        for (d, lv) in self.levels.iter().enumerate().rev() {
            if !lv.rect().contains(p.0, p.1) {
                continue;
            }
            let option = self.option_after(d, cx);
            if let Some(i) = option {
                let top = lv.row_top(i, option) + ROW_H;
                if p.1 >= top && p.1 < top + OPTION_H {
                    return Some(Hit::Option);
                }
            }
            let Some(i) = lv.row_at(p.1, option) else { return Some(Hit::Inside) };
            return Some(match lv.variant_at(i, p.0, cx) {
                Some(v) => Hit::Variant(d, i, v),
                None => Hit::Row(d, i),
            });
        }
        None
    }
}

fn with_menu<R>(cx: &mut App, f: impl FnOnce(&mut MenuState) -> R) -> Option<R> {
    Ui::get_mut(cx).menu.as_mut().map(f)
}

fn open(
    rows: Vec<MenuRow>,
    at: (f32, f32),
    anchor: Option<SharedString>,
    o: OpenOptions,
    target: Option<SharedString>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    if rows.is_empty() {
        return false;
    }
    arm::disarm(window, cx);
    tooltip::hide(cx);
    let viewport = window.viewport_size();
    let (vw, vh) = (viewport.width.as_f32(), viewport.height.as_f32());
    let (w, h) = level_size(&rows, if o.narrow { 0. } else { ROOT_MIN_W }, cx);
    let bounds = anchor.as_ref().and_then(|k| Ui::get(cx).anchor(k)).map(Rect::of);
    let (left, top) = place::on_pixels(place::place_menu(at.0, at.1, w, h, vw, vh, bounds), window.scale_factor());
    let active = start_index(&rows, o.initial.as_deref());
    let press = Ui::get(cx).held_press().map(|(p, right)| Press { at: p, right, opened: Instant::now() });
    let ui = Ui::get_mut(cx);
    ui.menu_seq += 1;
    let seq = ui.menu_seq;
    ui.menu = Some(MenuState {
        levels: vec![Level { rows: Rc::new(rows), active, variant: None, left, top, w, h, anchor: None, parent: None }],
        build: o.build,
        anchor,
        target,
        seq,
        label: o.label,
        at: bounds.is_none().then_some(at),
        press,
        down: None,
        trail: Vec::new(),
        grace: None,
        grace_generation: 0,
        over: None,
        over_variant: None,
        on_option: false,
        armed_row: None,
        held_row: None,
        viewport,
        blur_pending: false,
    });
    cx.refresh_windows();
    true
}

/// Opens at the pointer. `true` when it opened.
pub(crate) fn open_context(rows: Vec<MenuRow>, at: Point<Pixels>, window: &mut Window, cx: &mut App) -> bool {
    if std::mem::take(&mut Ui::get_mut(cx).swallow_context) {
        return false;
    }
    open(rows, (at.x.as_f32(), at.y.as_f32()), None, OpenOptions::default(), None, window, cx)
}

/// `open_context`, the row it's for marked (`is_target`) while it's open. A right-click never moves
/// a list's selection; the row gets an outline.
pub(crate) fn open_context_for(
    key: impl Into<SharedString>,
    rows: Vec<MenuRow>,
    at: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    if std::mem::take(&mut Ui::get_mut(cx).swallow_context) {
        return false;
    }
    open(rows, (at.x.as_f32(), at.y.as_f32()), None, OpenOptions::default(), Some(key.into()), window, cx)
}

/// Opens under an `anchor`, which toggles it: a press on it while it's open just closes it.
pub(crate) fn open_below(
    key: impl Into<SharedString>,
    rows: Vec<MenuRow>,
    o: OpenOptions,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let key = key.into();
    if Ui::get(cx).swallow_anchor.as_ref() == Some(&key) {
        return false;
    }
    open(rows, (0., 0.), Some(key), o, None, window, cx)
}

/// Whether the press now going down just closed `key`'s menu.
pub(crate) fn press_closed(key: &str, cx: &App) -> bool {
    Ui::get(cx).swallow_anchor.as_ref().is_some_and(|k| k.as_ref() == key)
}

pub(crate) fn is_open(cx: &App) -> bool {
    Ui::get(cx).menu.is_some()
}

/// Whether `key`'s menu is the open one, for an opener's look.
pub(crate) fn is_open_on(key: &str, cx: &App) -> bool {
    Ui::get(cx).menu.as_ref().is_some_and(|m| m.anchor.as_ref().is_some_and(|a| a.as_ref() == key))
}

/// Whether `at` is on the open menu, any of its levels.
pub(crate) fn contains(at: Point<Pixels>, cx: &App) -> bool {
    Ui::get(cx).menu.as_ref().is_some_and(|m| m.hit((at.x.as_f32(), at.y.as_f32()), cx).is_some())
}

/// Whether the menu open now is for the row `key` (a right-click's outline).
pub(crate) fn is_target(key: &str, cx: &App) -> bool {
    Ui::get(cx).menu.as_ref().is_some_and(|m| m.target.as_ref().is_some_and(|t| t.as_ref() == key))
}

/// What's open, for a test: the deepest level's rows, active marked.
pub(crate) fn shown(cx: &App) -> Vec<Vec<String>> {
    Ui::get(cx)
        .menu
        .as_ref()
        .map(|m| {
            m.levels
                .iter()
                .map(|l| {
                    l.rows
                        .iter()
                        .enumerate()
                        .map(|(i, r)| {
                            let label = match r {
                                MenuRow::Action(a) => a.label.to_string(),
                                MenuRow::Submenu { label, .. }
                                | MenuRow::Header { label, .. }
                                | MenuRow::Note { label, .. } => label.to_string(),
                                MenuRow::Separator => "-".to_string(),
                            };
                            if i == l.active { format!("*{label}") } else { label }
                        })
                        .collect()
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Opens the root level's row `index`'s submenu: a scripted screenshot's stand-in for the pointer.
pub(crate) fn open_sub_for_screenshot(index: usize, window: &Window, cx: &mut App) {
    with_menu(cx, |m| m.levels[0].active = index);
    open_sub(0, index, window, cx);
}

/// Closes it; what's armed on a row goes too.
pub(super) fn close(window: &mut Window, cx: &mut App) {
    if arm::armed_on_row(cx) {
        arm::disarm(window, cx);
    }
    tooltip::hide(cx);
    let at = Ui::get(cx).menu.as_ref().and_then(|m| m.levels.first()).map(|l| point(px(l.left), px(l.top)));
    if let Some(at) = at {
        Ui::get_mut(cx).last_menu_at = at;
    }
    if Ui::get_mut(cx).menu.take().is_some() {
        cx.refresh_windows();
    }
}

/// Where the last menu stood: what's chained off it takes its place.
pub(crate) fn last_origin(cx: &App) -> Point<Pixels> {
    let ui = Ui::get(cx);
    ui.menu.as_ref().and_then(|m| m.levels.first()).map_or(ui.last_menu_at, |l| point(px(l.left), px(l.top)))
}

/// Runs the menu's builder again: the rows update, the open submenus and the active rows stay. Without a builder (or
/// with no menu open) nothing happens.
pub(crate) fn refresh(window: &mut Window, cx: &mut App) {
    let Some(build) = Ui::get(cx).menu.as_ref().and_then(|m| m.build.clone()) else { return };
    let rows = build(cx);
    if rows.is_empty() {
        return;
    }
    let (root_w, root_h) = level_size(&rows, ROOT_MIN_W, cx);
    let viewport = window.viewport_size();
    let (vw, vh) = (viewport.width.as_f32(), viewport.height.as_f32());
    let Some(old) = Ui::get_mut(cx).menu.as_mut().map(|m| std::mem::take(&mut m.levels)) else { return };
    let mut out: Vec<Level> = Vec::with_capacity(old.len());
    let mut cur = Rc::new(rows);
    let mut initial: Option<SharedString> = None;
    for (d, o) in old.iter().enumerate() {
        let id = o.rows.get(o.active).and_then(MenuRow::id).cloned();
        let found = id.as_ref().and_then(|id| cur.iter().position(|r| r.id() == Some(id)));
        let active = match found {
            Some(i) if cur[i].enabled() || matches!(cur[i], MenuRow::Submenu { .. }) => i,
            _ => start_index(&cur, initial.as_deref()),
        };
        let (w, h) = if d == 0 { (root_w, root_h) } else { level_size(&cur, SUB_MIN_W, cx) };
        let (left, top) = match o.anchor {
            Some(a) if d > 0 => place::on_pixels(place::place_submenu(a, w, h, vw, vh), window.scale_factor()),
            _ => (o.left, o.top),
        };
        let variant = o
            .variant
            .filter(|v| Some(active) == found && matches!(&cur[active], MenuRow::Action(a) if *v < a.variants.len()));
        let parent = (d > 0).then(|| out[d - 1].active);
        out.push(Level { rows: cur.clone(), active, variant, left, top, w, h, anchor: o.anchor, parent });
        let next = old.get(d + 1);
        let MenuRow::Submenu { rows, initial: i, id: sub_id, .. } = &cur[active] else { break };
        if next.is_none() || Some(sub_id) != id.as_ref() {
            break;
        }
        initial = i.clone();
        cur = rows.clone();
    }
    // The armed and held rows by their id and level, not their index, which a rebuild may move: the armed row stays
    // armed while it's still offered and enabled. Disarming on any rebuild let a late answer drop the arm, and the
    // click meant to confirm ran the row again.
    let find = |at: Option<(usize, usize)>| {
        let (d, i) = at?;
        let id = old.get(d)?.rows.get(i)?.id()?;
        let lv = out.get(d)?;
        lv.rows.iter().position(|r| r.id() == Some(id) && r.enabled()).map(|i| (d, i))
    };
    let (armed, held) = Ui::get(cx).menu.as_ref().map_or((None, None), |m| (m.armed_row, m.held_row));
    let (armed, held) = (find(armed), find(held));
    if armed.is_none() && arm::armed_on_row(cx) {
        arm::disarm(window, cx);
    }
    if let Some(m) = Ui::get_mut(cx).menu.as_mut() {
        m.levels = out;
        m.armed_row = armed;
        m.held_row = held;
    }
    cx.refresh_windows();
}

/// The hold of menu `seq` is over: its row no longer shows it's working.
pub(super) fn unhold(seq: u64, cx: &mut App) {
    if let Some(m) = Ui::get_mut(cx).menu.as_mut().filter(|m| m.seq == seq && m.held_row.is_some()) {
        m.held_row = None;
        cx.refresh_windows();
    }
}

#[cfg(test)]
mod tests;

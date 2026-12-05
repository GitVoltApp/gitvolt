//! App zoom (`ui/src/ui/zoom.ts`): Chromium scales the whole page; here the platform's window says it's that much
//! denser than it is: a larger scale factor over a smaller logical size, so everything lays out and rasterizes as at a
//! browser's zoom, sharp. `Zoomed` wraps the platform only to wrap its windows; the delegation (`zoom/platform.rs`,
//! `zoom/window.rs`) is mechanical, one method per trait method of `gpui`'s `Platform` and `PlatformWindow`.

use gpui::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

mod platform;
mod window;

pub(crate) use platform::Zoomed;

/// `ZOOM_STEPS`.
pub(crate) const ZOOM_STEPS: [u32; 12] = [80, 90, 100, 110, 120, 130, 140, 150, 175, 200, 250, 300];

static ZOOM: AtomicU32 = AtomicU32::new(100);

thread_local! {
    /// The cursor last asked of the platform, for the real-input flows: the window server's isn't readable from a client.
    static LAST_CURSOR: RefCell<String> = const { RefCell::new(String::new()) };
}

/// The last events as the platform gave them, for the real-input flows; empty unless `GITVOLT_DEBUG_PIPE` turned it on.
static TRACE_INPUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
thread_local! {
    static INPUT_TRACE: RefCell<std::collections::VecDeque<String>> = const { RefCell::new(std::collections::VecDeque::new()) };
}

thread_local! {
    /// Whether the key going through dispatch now is a held key's repeat: GPUI's interceptors, where the app's chords run,
    /// aren't told.
    static KEY_HELD: Cell<bool> = const { Cell::new(false) };
}

thread_local! {
    /// The lines a wheel gave for the scroll going through dispatch now, `None` for a touchpad's pixels: `wheel_delta` turns
    /// them into pixels, as a touchpad's are, before any view sees it.
    static WHEEL_LINES: Cell<Option<Point<f32>>> = const { Cell::new(None) };
}

pub(crate) fn key_held() -> bool {
    KEY_HELD.get()
}

#[cfg(test)]
pub(crate) fn set_key_held(held: bool) {
    KEY_HELD.set(held);
}

pub(crate) fn wheel_lines() -> Option<Point<f32>> {
    WHEEL_LINES.get()
}

#[cfg(test)]
pub(crate) fn set_wheel_lines(lines: Option<Point<f32>>) {
    WHEEL_LINES.set(lines);
}

fn note_input(e: &PlatformInput) {
    match e {
        PlatformInput::KeyDown(k) => KEY_HELD.set(k.is_held),
        PlatformInput::Scroll(s) => WHEEL_LINES.set(match s.delta {
            ScrollDelta::Lines(l) => Some(l),
            ScrollDelta::Pixels(_) => None,
        }),
        _ => {}
    }
}

pub(crate) fn trace_input() {
    TRACE_INPUT.store(true, Relaxed);
}

/// Where a frame's time goes, for the real-input flows; only with `GITVOLT_DEBUG_PIPE`.
#[derive(Default, Clone, Copy)]
pub(crate) struct FrameTimes {
    pub(crate) frames: u64,
    pub(crate) render_us: u64,
    pub(crate) layout_paint_us: u64,
    pub(crate) submit_us: u64,
    start: Option<std::time::Instant>,
    rendered: Option<std::time::Instant>,
}

thread_local! {
    static FRAMES: std::cell::Cell<FrameTimes> = std::cell::Cell::new(FrameTimes::default());
}

pub(crate) fn frame_times() -> FrameTimes {
    FRAMES.get()
}

/// The perf overlay's frame count since its last read: frames drawn, and those that took over 20 ms from the render's
/// start to the draw's end. `None` while the overlay's off: nothing is counted then.
#[derive(Default, Clone, Copy)]
struct Meter {
    frames: u32,
    dropped: u32,
    start: Option<std::time::Instant>,
}

thread_local! {
    static METER: std::cell::Cell<Option<Meter>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn meter(on: bool) {
    METER.set(on.then(Meter::default));
}

/// The frames drawn, and the slow ones, since the last call.
pub(crate) fn meter_take() -> (u32, u32) {
    match METER.get() {
        Some(m) => {
            METER.set(Some(Meter { start: m.start, ..Meter::default() }));
            (m.frames, m.dropped)
        }
        None => (0, 0),
    }
}

pub(crate) fn frame_start() {
    if let Some(m) = METER.get() {
        METER.set(Some(Meter { start: Some(std::time::Instant::now()), ..m }));
    }
    if TRACE_INPUT.load(Relaxed) {
        FRAMES.set(FrameTimes { start: Some(std::time::Instant::now()), ..FRAMES.get() });
    }
}

pub(crate) fn frame_rendered() {
    if !TRACE_INPUT.load(Relaxed) {
        return;
    }
    let mut f = FRAMES.get();
    let now = std::time::Instant::now();
    if let Some(s) = f.start {
        f.render_us += (now - s).as_micros() as u64;
    }
    f.rendered = Some(now);
    FRAMES.set(f);
}

fn frame_drawn(before: std::time::Instant) {
    if let Some(mut m) = METER.get() {
        m.frames += 1;
        // A frame the app's view didn't render (another view's) counts from its draw.
        if m.start.take().unwrap_or(before).elapsed() > std::time::Duration::from_millis(20) {
            m.dropped += 1;
        }
        METER.set(Some(m));
    }
    if !TRACE_INPUT.load(Relaxed) {
        return;
    }
    let mut f = FRAMES.get();
    f.frames += 1;
    if let Some(r) = f.rendered.take() {
        f.layout_paint_us += (before - r).as_micros() as u64;
    }
    f.submit_us += before.elapsed().as_micros() as u64;
    FRAMES.set(f);
}

pub(crate) fn input_trace() -> Vec<String> {
    INPUT_TRACE.with_borrow(|t| t.iter().cloned().collect())
}

fn trace(e: &PlatformInput) {
    if !TRACE_INPUT.load(Relaxed) {
        return;
    }
    let line = match e {
        PlatformInput::MouseMove(m) => {
            format!("move {:.0},{:.0} {:?}", m.position.x.as_f32(), m.position.y.as_f32(), m.pressed_button)
        }
        PlatformInput::MouseDown(m) => {
            format!("down {:.0},{:.0} {:?} x{}", m.position.x.as_f32(), m.position.y.as_f32(), m.button, m.click_count)
        }
        PlatformInput::MouseUp(m) => {
            format!("up {:.0},{:.0} {:?}", m.position.x.as_f32(), m.position.y.as_f32(), m.button)
        }
        PlatformInput::KeyDown(k) => format!(
            "key {:?} {:?} {:?} held {}",
            k.keystroke.modifiers, k.keystroke.key, k.keystroke.key_char, k.is_held
        ),
        PlatformInput::Scroll(s) => format!("wheel {:?}", s.delta),
        other => format!("{other:?}").chars().take(40).collect(),
    };
    INPUT_TRACE.with_borrow_mut(|t| {
        if t.len() == 24 {
            t.pop_front();
        }
        t.push_back(line);
    });
}

pub(crate) fn last_cursor() -> String {
    LAST_CURSOR.with_borrow(Clone::clone)
}

pub(crate) fn percent() -> u32 {
    ZOOM.load(Relaxed)
}

fn factor() -> f32 {
    percent() as f32 / 100.
}

/// The step after `current` that way, clamped; `0` resets (web: `nextZoom`).
pub(crate) fn next_zoom(current: u32, dir: i32) -> u32 {
    match dir {
        0 => 100,
        d if d > 0 => ZOOM_STEPS.iter().copied().find(|s| *s > current).unwrap_or(300),
        _ => ZOOM_STEPS.iter().rev().copied().find(|s| *s < current).unwrap_or(80),
    }
}

/// Anything that isn't one of the steps isn't a zoom (web: `parseZoom`).
pub(crate) fn parse_zoom(raw: Option<u64>) -> Option<u32> {
    raw.and_then(|n| u32::try_from(n).ok()).filter(|n| ZOOM_STEPS.contains(n))
}

/// Sets the zoom before the first window. A shown one takes it through `apply`.
pub(crate) fn set_percent(p: u32) {
    ZOOM.store(p, Relaxed);
}

/// Sets the zoom and has every window take it at once, as on a resize: GPUI keeps a window's scale, size and pointer from
/// the platform's last resize, which a zoom isn't, and laid out with those while input came in at the new zoom. Not from
/// inside a window's update, which can't update that window: `GitVolt::set_zoom` defers it.
pub(crate) fn apply(p: u32, cx: &mut App) {
    set_percent(p);
    for w in cx.windows() {
        w.update(cx, |_, window, cx| window.bounds_changed(cx)).ok();
    }
}

fn scaled_down(s: Size<Pixels>) -> Size<Pixels> {
    size(s.width / factor(), s.height / factor())
}

fn scaled_up(s: Size<Pixels>) -> Size<Pixels> {
    size(s.width * factor(), s.height * factor())
}

fn down(p: Point<Pixels>) -> Point<Pixels> {
    point(p.x / factor(), p.y / factor())
}

fn up(p: Point<Pixels>) -> Point<Pixels> {
    point(p.x * factor(), p.y * factor())
}

/// A size in the screen's pixels as the zoomed app's: what `open_window` scales back up. The main window's saved size is
/// the screen's (`window_bounds` isn't scaled), as the web's window state keeps DIPs whatever the page's zoom: so a window
/// left at 120 % reopens at its size, not 1.2 times it.
pub(crate) fn in_app_pixels(s: Size<Pixels>) -> Size<Pixels> {
    scaled_down(s)
}

/// Where the pointer is for GPUI once it's left the window: over nothing in it.
const OUTSIDE: Point<Pixels> = Point { x: px(-1.), y: px(-1.) };

/// A pointer leaving with no button held, as a move out of the window first. GPUI keeps the last position it had inside,
/// so the next frame's hover check found it over what it had left and hovered that again: a collapsed row's panel stayed
/// open once the pointer had left the window from it. Chromium's pointer is over nothing once it's out.
fn moved_out(e: &PlatformInput) -> Option<PlatformInput> {
    match e {
        PlatformInput::MouseExited(x) if x.pressed_button.is_none() => Some(PlatformInput::MouseMove(MouseMoveEvent {
            position: OUTSIDE,
            pressed_button: None,
            modifiers: x.modifiers,
        })),
        _ => None,
    }
}

fn input_down(e: PlatformInput) -> PlatformInput {
    match e {
        PlatformInput::MouseDown(mut x) => {
            x.position = down(x.position);
            PlatformInput::MouseDown(x)
        }
        PlatformInput::MouseUp(mut x) => {
            x.position = down(x.position);
            PlatformInput::MouseUp(x)
        }
        PlatformInput::MousePressure(mut x) => {
            x.position = down(x.position);
            PlatformInput::MousePressure(x)
        }
        PlatformInput::MouseMove(mut x) => {
            x.position = down(x.position);
            PlatformInput::MouseMove(x)
        }
        PlatformInput::MouseExited(mut x) => {
            x.position = down(x.position);
            PlatformInput::MouseExited(x)
        }
        PlatformInput::Scroll(mut x) => {
            x.position = down(x.position);
            x.delta = wheel_delta(x.delta, x.modifiers.shift);
            PlatformInput::Scroll(x)
        }
        other => other,
    }
}

/// A wheel's notch in Chromium on Linux (`kPixelsPerTick`), and what GPUI's platforms call a notch.
const NOTCH_PX: f32 = 53.;
const NOTCH_LINES: f32 = 3.;

/// The wheel as Chromium moves it: the same pixels a notch in every view, where GPUI's lines are worth whatever line height
/// was current for the view asking (81 px a notch in the graph, 117 in a diff). A platform swaps the axes under Shift on
/// some platforms and not others; the views get across for Shift, always.
fn wheel_delta(delta: ScrollDelta, shift: bool) -> ScrollDelta {
    let d = match delta {
        ScrollDelta::Pixels(d) => d,
        ScrollDelta::Lines(l) => point(px(l.x * NOTCH_PX / NOTCH_LINES), px(l.y * NOTCH_PX / NOTCH_LINES)),
    };
    let d = if shift && d.x == px(0.) { point(d.y, px(0.)) } else { d };
    ScrollDelta::Pixels(down(d))
}

struct ZoomWindow {
    inner: Box<dyn PlatformWindow>,
    /// The pointer's left the window (`moved_out`).
    out: Rc<Cell<bool>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_saved_window_reopens_at_its_size_whatever_the_zoom() {
        // Saved as the screen has it, 1920 × 1080; opened at 120 % as 1600 × 900 of the app's, which `open_window` scales
        // back to 1920 × 1080 (it was 2304 × 1296).
        set_percent(120);
        let s = in_app_pixels(size(px(1920.), px(1080.)));
        assert_eq!((s.width.as_f32().round(), s.height.as_f32().round()), (1600., 900.));
        assert_eq!(scaled_up(s).width.as_f32().round(), 1920.);
        set_percent(100);
    }

    #[test]
    fn at_any_zoom_the_pointer_lands_on_what_is_drawn_under_it() {
        // A 1600 × 900 window on the screen, at a desktop's 100 % and 125 %; the zoom changed in between, as from the
        // status bar.
        let (screen, at) = (size(px(1600.), px(900.)), point(px(613.), px(377.)));
        for desktop in [1., 1.25] {
            for zoom in [120, 80, 150, 100] {
                set_percent(zoom);
                let (logical, scale, pointer) = (scaled_down(screen), desktop * factor(), down(at));
                let device = |p: Pixels| (p.as_f32() * scale).round();
                assert_eq!(device(logical.width), (1600. * desktop).round(), "{zoom}% keeps the window's size");
                assert_eq!(device(logical.height), (900. * desktop).round());
                assert_eq!(
                    (device(pointer.x), device(pointer.y)),
                    ((613. * desktop).round(), (377. * desktop).round()),
                    "{zoom}% at {desktop}"
                );
            }
        }
    }

    #[gpui::test]
    fn a_zoom_from_the_windows_own_menu_relays_the_window_out(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 0);
        let relaid = Rc::new(Cell::new(0));
        let r = relaid.clone();
        window
            .update(&mut cx, |_, window, cx| {
                cx.observe_window_bounds(window, move |_, _, _| r.set(r.get() + 1)).detach()
            })
            .unwrap();
        // Inside the window's update, as the status bar's menu and the zoom keys are.
        window.update(&mut cx, |v, _, cx| v.set_zoom(120, cx)).unwrap();
        cx.run_until_parked();
        assert_eq!((percent(), relaid.get()), (120, 1), "the window read its scale and size again");
        window.update(&mut cx, |v, _, cx| v.set_zoom(100, cx)).unwrap();
        cx.run_until_parked();
        assert_eq!((percent(), relaid.get()), (100, 2));
    }

    /// Zoom skips an open menu, which takes every other key (web: `keyRouter.ts`).
    #[gpui::test]
    fn the_zoom_keys_reach_the_app_while_a_menu_is_open(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 0);
        cx.update(|window, cx| {
            let rows = vec![crate::ui::menu::MenuRow::action("a", "A", "check", "", |_, _| {})];
            crate::ui::menu::open_context(rows, point(px(100.), px(200.)), window, cx);
        });
        assert!(cx.update(|_, cx| crate::ui::menu::is_open(cx)));
        cx.simulate_keystrokes("secondary-=");
        cx.run_until_parked();
        assert_eq!(percent(), 110);
        window.update(&mut cx, |v, _, cx| v.set_zoom(100, cx)).unwrap();
        cx.run_until_parked();
    }

    #[test]
    fn a_pointer_leaving_the_window_moves_out_of_it_unless_a_button_is_held() {
        let exit = |pressed_button| {
            PlatformInput::MouseExited(MouseExitEvent {
                position: point(px(650.), px(229.)),
                pressed_button,
                modifiers: Modifiers::default(),
            })
        };
        let Some(PlatformInput::MouseMove(m)) = moved_out(&exit(None)) else { panic!("no move out") };
        assert_eq!((m.position, m.pressed_button), (OUTSIDE, None));
        assert!(moved_out(&exit(Some(MouseButton::Left))).is_none(), "a drag keeps its pointer");
    }

    #[test]
    fn a_step_goes_to_the_next_and_stops_at_the_ends() {
        assert_eq!(next_zoom(100, 1), 110);
        assert_eq!(next_zoom(100, -1), 90);
        assert_eq!(next_zoom(105, 1), 110, "between steps, the nearest that way");
        assert_eq!(next_zoom(300, 1), 300);
        assert_eq!(next_zoom(80, -1), 80);
        assert_eq!(next_zoom(175, 0), 100);
        assert_eq!(parse_zoom(Some(150)), Some(150));
        assert_eq!(parse_zoom(Some(151)), None);
        assert_eq!(parse_zoom(Some(u64::from(u32::MAX) + 101)), None, "not 100 once cut to 32 bits");
    }
}

#[cfg(test)]
mod wheel_tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_notch_is_chromiums_whatever_the_view() {
        let ScrollDelta::Pixels(d) = wheel_delta(ScrollDelta::Lines(point(0., -3.)), false) else {
            panic!("not pixels")
        };
        assert_eq!((d.x.as_f32(), d.y.as_f32()), (0., -53.));
    }

    #[test]
    fn shift_goes_across_with_or_without_the_platform_having_swapped() {
        let ScrollDelta::Pixels(d) = wheel_delta(ScrollDelta::Lines(point(0., -3.)), true) else {
            panic!("not pixels")
        };
        assert_eq!((d.x.as_f32(), d.y.as_f32()), (-53., 0.));
        let ScrollDelta::Pixels(d) = wheel_delta(ScrollDelta::Lines(point(-3., 0.)), true) else {
            panic!("not pixels")
        };
        assert_eq!((d.x.as_f32(), d.y.as_f32()), (-53., 0.));
    }

    #[test]
    fn a_touchpads_pixels_stay_as_they_came() {
        let ScrollDelta::Pixels(d) = wheel_delta(ScrollDelta::Pixels(point(px(0.), px(7.))), false) else {
            panic!("not pixels")
        };
        assert_eq!(d.y.as_f32(), 7.);
    }
}

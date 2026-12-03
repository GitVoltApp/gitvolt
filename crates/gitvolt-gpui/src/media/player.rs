//! A sound's player, as Chromium draws `<audio controls>` (the web UI's `.media-audio`): a pill at most 480 px wide with
//! Play or Pause, the time as `0:00 / 0:12`, a bar that seeks where it's pressed and as it's dragged, the volume (a click
//! mutes; the pointer on it opens its slider) and ⋮ for the playback speed.

use super::MediaSide;
use crate::app::GitVolt;
use crate::audio::{self, SoundId};
use crate::theme;
use crate::ui::menu::{self, MenuRow};
use gpui::prelude::*;
use gpui::*;
use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

/// `.media-audio`'s width, and Chromium's panel's height.
const MAX_W: f32 = 480.;
const H: f32 = 54.;
const BUTTON: f32 = 32.;
/// The volume slider's width, open.
pub(super) const VOLUME_W: f32 = 52.;
pub(super) const SPEEDS: [f32; 8] = [0.25, 0.5, 0.75, 1., 1.25, 1.5, 1.75, 2.];

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Slider {
    Seek,
    Volume,
}

thread_local! {
    /// The slider a press is dragging: its side, which, and where it's got to (0 to 1).
    pub(super) static DRAG: Cell<Option<(usize, Slider, f32)>> = const { Cell::new(None) };
    /// The slider last pressed: it keeps its knob, as a focused range input does, until a press elsewhere.
    static FOCUS: Cell<Option<(usize, Slider)>> = const { Cell::new(None) };
    /// The side whose volume control has the pointer.
    pub(super) static VOLUME_HOVER: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Chromium's dark or light controls, by the app's theme: the panel, its text and icons, and the bars' track.
fn colours() -> (Hsla, Hsla, Hsla) {
    if theme::app_bg().l < 0.5 {
        (rgb(0x383838).into(), white(), hsla(0., 0., 1., 0.63))
    } else {
        (rgb(0xf1f3f4).into(), black(), hsla(0., 0., 0., 0.4))
    }
}

/// Where `x` is along a bar from `left`, `width` wide, 0 to 1.
pub(super) fn seek_fraction(x: f32, left: f32, width: f32) -> f32 {
    if width <= 0. { 0. } else { ((x - left) / width).clamp(0., 1.) }
}

/// A bar: its track, `thick` px, the part up to `frac` in `fill`, a knob while it's hovered, dragged or last pressed. A
/// press on it (or near: its box is taller than the track) goes there and drags; `apply` gets each fraction.
#[allow(clippy::too_many_arguments)]
pub(super) fn bar(
    id: ElementId,
    side: usize,
    which: Slider,
    frac: f32,
    fill_colour: Hsla,
    track: Hsla,
    knob: Hsla,
    thick: f32,
    apply: impl Fn(f32, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let apply = std::rc::Rc::new(apply);
    let shown = DRAG.get().filter(|d| d.0 == side && d.1 == which).map_or(frac, |d| d.2);
    div()
        .id(id)
        .relative()
        .h(px(24.))
        .flex_1()
        .min_w_0()
        .cursor_pointer()
        .child(
            canvas(
                |_, _, _| {},
                move |b, _, window, _| {
                    let y = b.origin.y + b.size.height / 2.;
                    let (left, w) = (b.origin.x, b.size.width);
                    let top = y - px(thick / 2.);
                    window.paint_quad(
                        fill(Bounds::new(point(left, top), size(w, px(thick))), track).corner_radii(px(thick / 2.)),
                    );
                    window.paint_quad(
                        fill(Bounds::new(point(left, top), size(w * shown, px(thick))), fill_colour)
                            .corner_radii(px(thick / 2.)),
                    );
                    if b.contains(&window.mouse_position())
                        || DRAG.get().is_some_and(|d| d.0 == side && d.1 == which)
                        || FOCUS.get() == Some((side, which))
                    {
                        let c = point(left + w * shown, y);
                        window.paint_quad(
                            fill(Bounds::new(point(c.x - px(6.), c.y - px(6.)), size(px(12.), px(12.))), knob)
                                .corner_radii(px(6.)),
                        );
                    }
                    let at = move |x: Pixels| seek_fraction(x.as_f32(), left.as_f32(), w.as_f32());
                    let down = apply.clone();
                    window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble {
                            return;
                        }
                        if !b.contains(&e.position) {
                            if FOCUS.get() == Some((side, which)) {
                                FOCUS.set(None);
                                window.refresh();
                            }
                            return;
                        }
                        if e.button == MouseButton::Left {
                            let f = at(e.position.x);
                            FOCUS.set(Some((side, which)));
                            DRAG.set(Some((side, which, f)));
                            down(f, window, cx);
                            window.refresh();
                        }
                    });
                    let moved = apply.clone();
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble || !DRAG.get().is_some_and(|d| d.0 == side && d.1 == which) {
                            return;
                        }
                        if e.pressed_button != Some(MouseButton::Left) {
                            DRAG.set(None);
                            window.refresh();
                            return;
                        }
                        let f = at(e.position.x);
                        DRAG.set(Some((side, which, f)));
                        moved(f, window, cx);
                        window.refresh();
                    });
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, window, _| {
                        if phase == DispatchPhase::Bubble
                            && e.button == MouseButton::Left
                            && DRAG.get().is_some_and(|d| d.0 == side && d.1 == which)
                        {
                            DRAG.set(None);
                            window.refresh();
                        }
                    });
                },
            )
            .absolute()
            .size_full(),
        )
        // The knob shows while the pointer's on it.
        .on_hover(|_, window, _| window.refresh())
}

/// A round button of the panel, `paint` drawing its icon in its centre.
fn button(
    id: impl Into<ElementId>,
    fg: Hsla,
    paint: impl Fn(Point<Pixels>, Hsla, &mut Window) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex_none()
        .size(px(BUTTON))
        .rounded_full()
        .cursor_pointer()
        .child(canvas(|_, _, _| {}, move |b, _, window, _| paint(b.center(), fg, window)).size_full())
}

fn fill_path(points: &[(f32, f32)], at: Point<Pixels>, colour: Hsla, window: &mut Window) {
    let mut p = PathBuilder::fill();
    for (i, (x, y)) in points.iter().enumerate() {
        let to = point(at.x + px(*x), at.y + px(*y));
        if i == 0 { p.move_to(to) } else { p.line_to(to) }
    }
    p.close();
    if let Ok(path) = p.build() {
        window.paint_path(path, colour);
    }
}

pub(super) fn play_icon(c: Point<Pixels>, fg: Hsla, window: &mut Window) {
    fill_path(&[(-4., -6.), (6., 0.), (-4., 6.)], c, fg, window);
}

pub(super) fn pause_icon(c: Point<Pixels>, fg: Hsla, window: &mut Window) {
    for x in [-5., 1.] {
        window.paint_quad(fill(Bounds::new(point(c.x + px(x), c.y - px(6.)), size(px(4.), px(12.))), fg));
    }
}

/// Chromium's speaker: its body, then waves by the level, or a cross when muted.
pub(super) fn volume_icon(level: f32, muted: bool) -> impl Fn(Point<Pixels>, Hsla, &mut Window) + 'static {
    move |c, fg, window| {
        fill_path(&[(-8., -3.), (-4., -3.), (1., -7.), (1., 7.), (-4., 3.), (-8., 3.)], c, fg, window);
        let stroke = |pts: &[(f32, f32)], window: &mut Window| {
            let mut p = PathBuilder::stroke(px(2.));
            p.move_to(point(c.x + px(pts[0].0), c.y + px(pts[0].1)));
            for &(x, y) in &pts[1..] {
                p.line_to(point(c.x + px(x), c.y + px(y)));
            }
            if let Ok(path) = p.build() {
                window.paint_path(path, fg);
            }
        };
        if muted || level <= 0. {
            stroke(&[(3.5, -3.5), (9.5, 3.5)], window);
            stroke(&[(9.5, -3.5), (3.5, 3.5)], window);
            return;
        }
        // The waves as short polylines: an arc each.
        let wave = |r: f32| {
            (0..=6)
                .map(move |k| {
                    let a = (-50. + k as f32 * 100. / 6.).to_radians();
                    (2. + r * a.cos(), r * a.sin())
                })
                .collect::<Vec<_>>()
        };
        stroke(&wave(3.5), window);
        if level > 0.5 {
            stroke(&wave(7.), window);
        }
    }
}

pub(super) fn menu_icon(c: Point<Pixels>, fg: Hsla, window: &mut Window) {
    for y in [-6., 0., 6.] {
        window.paint_quad(
            fill(Bounds::new(point(c.x - px(2.), c.y + px(y - 2.)), size(px(4.), px(4.))), fg).corner_radii(px(2.)),
        );
    }
}

/// The player for side `i`'s sound; `None` without its bytes.
pub(super) fn audio_player(i: usize, side: &MediaSide, cx: &mut Context<GitVolt>) -> Option<AnyElement> {
    let bytes = side.bytes.clone()?;
    let id: SoundId = (Arc::as_ptr(&bytes) as usize, i);
    let st = audio::state();
    let controls = audio::controls();
    let mine = st.id == Some(id);
    let playing = mine && st.playing;
    let total = if mine { st.total.or(side.length) } else { side.length };
    let pos = if mine { st.pos } else { Duration::ZERO };
    let dragged = DRAG.get().filter(|d| d.0 == i && d.1 == Slider::Seek).map(|d| d.2);
    let frac = total.filter(|t| !t.is_zero()).map_or(0., |t| (pos.as_secs_f32() / t.as_secs_f32()).clamp(0., 1.));
    let shown_pos = match (dragged, total) {
        (Some(f), Some(t)) => t.mul_f32(f),
        _ => pos,
    };
    let error = if mine { st.error.clone() } else { None };
    let (panel, fg, track) = colours();
    let weak = cx.weak_entity();
    let follow = move |cx: &mut App| {
        weak.update(cx, |this, cx| this.follow_audio(cx)).ok();
    };
    let toggle = {
        let (bytes, follow) = (bytes.clone(), follow.clone());
        let icon: fn(Point<Pixels>, Hsla, &mut Window) = if playing { pause_icon } else { play_icon };
        button(if i == 0 { "media-play-old" } else { "media-play-new" }, fg, icon).on_click(move |_, _, cx| {
            if playing {
                audio::pause();
            } else {
                audio::play(id, bytes.clone());
            }
            follow(cx);
        })
    };
    let seek = {
        let follow = follow.clone();
        bar(
            if i == 0 { "media-seek-old".into() } else { "media-seek-new".into() },
            i,
            Slider::Seek,
            frac,
            fg,
            track,
            fg,
            4.,
            move |f, _, cx| {
                if let Some(t) = total {
                    audio::seek(id, bytes.clone(), t.mul_f32(f));
                    follow(cx);
                }
            },
        )
    };
    let level = if controls.muted { 0. } else { controls.volume };
    let volume_open = VOLUME_HOVER.get() == Some(i) || DRAG.get().is_some_and(|d| d.0 == i && d.1 == Slider::Volume);
    let volume = div()
        .id(if i == 0 { "media-volume-old" } else { "media-volume-new" })
        .flex()
        .flex_none()
        .items_center()
        .on_hover(move |over, window, _| {
            VOLUME_HOVER.set(if *over { Some(i) } else { VOLUME_HOVER.get().filter(|v| *v != i) });
            window.refresh();
        })
        .when(volume_open, |d| {
            d.child(div().flex().w(px(VOLUME_W)).mr(px(4.)).child(bar(
                if i == 0 { "media-volume-bar-old".into() } else { "media-volume-bar-new".into() },
                i,
                Slider::Volume,
                level,
                track,
                Hsla { a: track.a * 0.4, ..track },
                fg,
                4.,
                |f, _, _| {
                    audio::set_controls(|c| {
                        c.volume = f;
                        c.muted = f <= 0.;
                    });
                },
            )))
        })
        .child(
            button(if i == 0 { "media-mute-old" } else { "media-mute-new" }, fg, volume_icon(level, controls.muted))
                .on_click(|_, window, _| {
                    audio::set_controls(|c| {
                        c.muted = !c.muted;
                        if !c.muted && c.volume <= 0. {
                            c.volume = 1.;
                        }
                    });
                    window.refresh();
                }),
        );
    let menu_key: SharedString = format!("media-menu-{i}").into();
    let more = crate::ui::anchor(
        menu_key.clone(),
        button(if i == 0 { "media-more-old" } else { "media-more-new" }, fg, menu_icon).on_click(
            move |_, window, cx| {
                let speed = audio::controls().speed;
                let rows = SPEEDS
                    .iter()
                    .map(|&s| {
                        let label = if s == 1. { "Normal".to_string() } else { format!("{s}") };
                        MenuRow::action(format!("media-speed-{s}"), label, "", "", move |window, _| {
                            audio::set_controls(|c| c.speed = s);
                            window.refresh();
                        })
                        .radio(speed == s)
                    })
                    .collect();
                menu::open_below(
                    menu_key.clone(),
                    vec![MenuRow::submenu("media-speed", "Playback speed", "gauge", "", rows)],
                    menu::OpenOptions { narrow: true, ..Default::default() },
                    window,
                    cx,
                );
            },
        ),
    );
    let time = format!("{} / {}", audio::clock(shown_pos), audio::clock(total.unwrap_or_default()));
    Some(
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .w_full()
            .max_w(px(MAX_W))
            .child(
                div()
                    .flex()
                    .items_center()
                    .w_full()
                    .h(px(H))
                    .pl(px(10.))
                    .pr(px(11.))
                    .rounded_full()
                    .bg(panel)
                    .text_color(fg)
                    .text_size(px(14.))
                    // Anchored, so a script can press it (`clickon media-play-new`).
                    .child(crate::ui::anchor(if i == 0 { "media-play-old" } else { "media-play-new" }, toggle))
                    .child(div().flex_none().ml(px(6.)).mr(px(16.)).whitespace_nowrap().child(time))
                    .child(seek)
                    .child(div().w(px(16.)).flex_none())
                    .child(volume)
                    .child(more),
            )
            .when_some(error, |d, e| d.child(div().text_color(theme::text_secondary()).child(e)))
            .into_any_element(),
    )
}

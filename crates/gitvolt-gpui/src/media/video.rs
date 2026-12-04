//! A video's player, as Chromium draws `<video controls>` (the web UI's `VideoPlayer`): the picture at its own size, made
//! smaller to fit; over its foot, while the pointer's on it or once it has played and is paused, a shade with Play or
//! Pause, the time as `0:00 / 0:04`, the volume (a click mutes; the pointer on it opens its slider), ⋮ for the playback
//! speed and, under them, a bar that seeks where it's pressed and as it's dragged. A press on the picture plays or
//! pauses. Overlaid: showing the controls moves nothing. Zoomed past its box (`zoom.rs`), the picture is clipped there,
//! the controls stay over the box, and a drag on the picture pans it.

use super::mpv::{self, Cmd, Video};
use super::player::{DRAG, SPEEDS, Slider, VOLUME_HOVER, VOLUME_W, bar, pause_icon, play_icon, volume_icon};
use crate::ui::menu::{self, MenuRow};
use gpui::prelude::*;
use gpui::*;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Chromium's video controls, in CSS pixels: 48 px buttons in a row 23 px above the foot, the bar 16 px in from each
/// side, 3⅓ px thick (4 device pixels at 120 %: 3.5 here, as GPUI snaps it) and centred 21 px above it, under a
/// shade 97 px tall.
const BUTTON: f32 = 48.;
const ROW_BOTTOM: f32 = 23.;
const BAR_INSET: f32 = 16.;
const BAR_CENTRE: f32 = 21.75;
const BAR_THICK: f32 = 3.5;
/// The shade's black, by its height from the foot: Chromium's, sampled.
const SHADE: [(f32, f32); 10] = [
    (0., 1.),
    (8.3, 0.984),
    (19.2, 0.941),
    (33.3, 0.804),
    (46.7, 0.627),
    (58.3, 0.451),
    (70., 0.282),
    (83.3, 0.129),
    (91.7, 0.063),
    (97.5, 0.),
];

/// A Markdown body's videos' keys: the diff's sides are 0 and 1.
static NEXT_KEY: AtomicUsize = AtomicUsize::new(2);

/// A key for a video shown elsewhere than a diff's side, its own for the hover, a drag and its elements' ids.
pub(crate) fn video_key() -> usize {
    NEXT_KEY.fetch_add(1, Ordering::Relaxed)
}

/// An element's id in video `i`'s player: a diff's sides keep `-old` and `-new`, which scripts press by.
fn fid(name: &str, i: usize) -> SharedString {
    match i {
        0 => format!("{name}-old"),
        1 => format!("{name}-new"),
        _ => format!("{name}-{i}"),
    }
    .into()
}

thread_local! {
    /// The video that has the pointer.
    static HOVER: Cell<Option<usize>> = const { Cell::new(None) };
    /// The video a press has panned since it went down: its release isn't a click.
    static PANNED: Cell<Option<usize>> = const { Cell::new(None) };
}

fn round_button(id: impl Into<ElementId>, paint: impl Fn(Point<Pixels>, Hsla, &mut Window) + 'static) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex_none()
        .size(px(BUTTON))
        .cursor_pointer()
        .child(canvas(|_, _, _| {}, move |b, _, window, _| paint(b.center(), white(), window)).size_full())
}

/// ⋮, Chromium's video one: smaller dots than its audio panel's.
fn menu_icon(c: Point<Pixels>, fg: Hsla, window: &mut Window) {
    let d = 10. / 3.;
    for y in [-5., 0., 5.] {
        window.paint_quad(
            fill(Bounds::new(point(c.x - px(d / 2.), c.y + px(y - d / 2.)), size(px(d), px(d))), fg)
                .corner_radii(px(d / 2.)),
        );
    }
}

fn shade(b: Bounds<Pixels>, window: &mut Window) {
    let foot = b.bottom();
    for pair in SHADE.windows(2) {
        let ((low, low_a), (high, high_a)) = (pair[0], pair[1]);
        let band = Bounds::new(point(b.origin.x, foot - px(high)), size(b.size.width, px(high - low)));
        window.paint_quad(fill(
            band,
            linear_gradient(
                180.,
                linear_color_stop(hsla(0., 0., 0., high_a), 0.),
                linear_color_stop(hsla(0., 0., 0., low_a), 1.),
            ),
        ));
    }
}

/// A pan of video `i` moved the picture: the press's release doesn't play or pause it.
pub(crate) fn panned(i: usize) {
    PANNED.set(Some(i));
}

/// A zoomed picture in its box: its top left and size, past the box where it's clipped; and what a press on it (not on
/// the controls) starts, a pan.
pub(crate) struct Zoomed {
    pub(crate) at: (f32, f32, f32, f32),
    pub(crate) press: Press,
}

pub(crate) type Press = Rc<dyn Fn(Point<Pixels>, &mut Window, &mut App)>;

/// Video `i`'s player at `(w, h)` exactly, as a `<video>` given its width is drawn.
pub(crate) fn player_at(i: usize, video: &Arc<Video>, size: (f32, f32)) -> AnyElement {
    player_in(i, video, size, None)
}

/// Video `i`'s player in a box of `(w, h)`, its picture filling it or, `zoomed`, placed in it. The picture's frames are
/// drawn no larger than the video's own size: a zoom past it scales them up as they're painted.
pub(crate) fn player_in(i: usize, video: &Arc<Video>, (w, h): (f32, f32), zoomed: Option<Zoomed>) -> AnyElement {
    let st = video.state();
    let frame = video.frame();
    let dragging = DRAG.get().is_some_and(|d| d.0 == i);
    let hovered = HOVER.get() == Some(i);
    let shown = st.loaded && (hovered || dragging || (st.played && st.paused) || VOLUME_HOVER.get() == Some(i));
    let playing = !st.paused && !st.ended;
    // Played to its end, it's at its length, as a `<video>`'s `currentTime` is (mpv's is the last frame's).
    let pos = if st.ended { st.duration.unwrap_or(st.pos) } else { st.pos };
    let bounds: Rc<Cell<Bounds<Pixels>>> = Rc::default();
    let at = zoomed.as_ref().map(|z| z.at);
    let natural = st.size.filter(|s| s.0 > 0 && s.1 > 0);
    let picture = {
        let (video, bounds) = (video.clone(), bounds.clone());
        canvas(
            move |b, window, _| {
                bounds.set(b);
                let scale = window.scale_factor();
                let (pw, ph) = at.map_or((b.size.width.as_f32(), b.size.height.as_f32()), |a| (a.2, a.3));
                let (mut dw, mut dh) = ((pw * scale).round() as u32, (ph * scale).round() as u32);
                if let Some((nw, nh)) = natural.filter(|n| dw > n.0 || dh > n.1) {
                    (dw, dh) = (nw, nh);
                }
                video.draw_at(dw, dh);
            },
            move |b, _, window, _| {
                if let Some(image) = frame {
                    let to = at.map_or(b, |a| Bounds::new(b.origin + point(px(a.0), px(a.1)), size(px(a.2), px(a.3))));
                    window.paint_image(b, to, Corners::default(), image, 0, false).ok();
                }
            },
        )
        .absolute()
        .size_full()
    };
    let toggle = {
        let video = video.clone();
        move |_: &mut Window, _: &mut App| video.send(if playing { Cmd::Pause } else { Cmd::Play })
    };
    let toggle = Rc::new(toggle);
    let mut player = div()
        .id(fid("media-video", i))
        .relative()
        .flex_none()
        .w(px(w))
        .h(px(h))
        .overflow_hidden()
        .bg(black())
        .on_hover(move |over, window, _| {
            HOVER.set(if *over { Some(i) } else { HOVER.get().filter(|v| *v != i) });
            window.refresh();
        })
        .on_click({
            let (toggle, bounds) = (toggle.clone(), bounds.clone());
            move |e, window, cx| {
                if PANNED.take() == Some(i) {
                    return;
                }
                // The controls' own presses aren't the picture's.
                let b = bounds.get();
                if !shown || e.position().y < b.bottom() - px(ROW_BOTTOM + BUTTON) {
                    toggle(window, cx);
                }
            }
        })
        .when_some(zoomed.map(|z| z.press), |d, press| {
            let bounds = bounds.clone();
            d.on_mouse_down(MouseButton::Left, move |e, window, cx| {
                PANNED.set(None);
                if e.position.y < bounds.get().bottom() - px(ROW_BOTTOM + BUTTON) {
                    press(e.position, window, cx);
                }
            })
        })
        .child(picture);
    if !shown {
        return player.into_any_element();
    }
    let dragged = DRAG.get().filter(|d| d.0 == i && d.1 == Slider::Seek).map(|d| d.2);
    let shown_pos = match (dragged, mpv::seek_to(dragged.unwrap_or(0.), st.duration)) {
        (Some(_), Some(at)) => at,
        _ => pos,
    };
    let track = hsla(0., 0., 1., 0.68);
    let seek = {
        let (video, duration) = (video.clone(), st.duration);
        bar(
            fid("video-seek", i).into(),
            i,
            Slider::Seek,
            mpv::fraction(pos, st.duration),
            white(),
            track,
            white(),
            BAR_THICK,
            move |f, _, _| {
                if let Some(at) = mpv::seek_to(f, duration) {
                    video.send(Cmd::Seek(at));
                }
            },
        )
    };
    let level = if st.muted { 0. } else { st.level };
    let volume_open = VOLUME_HOVER.get() == Some(i) || DRAG.get().is_some_and(|d| d.0 == i && d.1 == Slider::Volume);
    let volume = div()
        .id(fid("video-volume", i))
        .flex()
        .flex_none()
        .items_center()
        .on_hover(move |over, window, _| {
            VOLUME_HOVER.set(if *over { Some(i) } else { VOLUME_HOVER.get().filter(|v| *v != i) });
            window.refresh();
        })
        .when(volume_open, |d| {
            let video = video.clone();
            d.child(div().flex().w(px(VOLUME_W)).child(bar(
                fid("video-volume-bar", i).into(),
                i,
                Slider::Volume,
                level,
                track,
                Hsla { a: track.a * 0.4, ..track },
                white(),
                BAR_THICK,
                move |f, _, _| video.send(Cmd::Level(f)),
            )))
        })
        .child(round_button(fid("video-mute", i), volume_icon(level, st.muted)).on_click({
            let (video, muted, level) = (video.clone(), st.muted, st.level);
            move |_, window, _| {
                if muted && level <= 0. {
                    video.send(Cmd::Level(1.));
                } else {
                    video.send(Cmd::Mute(!muted));
                }
                window.refresh();
            }
        }));
    let menu_key: SharedString = format!("video-menu-{i}").into();
    let more = crate::ui::anchor(
        menu_key.clone(),
        round_button(fid("video-more", i), menu_icon).on_click({
            let (video, speed) = (video.clone(), st.speed);
            move |_, window, cx| {
                let rows = SPEEDS
                    .iter()
                    .map(|&s| {
                        let video = video.clone();
                        let label = if s == 1. { "Normal".to_string() } else { format!("{s}") };
                        MenuRow::action(format!("video-speed-{s}"), label, "", "", move |window, _| {
                            video.send(Cmd::Speed(s));
                            window.refresh();
                        })
                        .radio(speed == s)
                    })
                    .collect();
                menu::open_below(
                    menu_key.clone(),
                    vec![MenuRow::submenu("video-speed", "Playback speed", "gauge", "", rows)],
                    menu::OpenOptions { narrow: true, ..Default::default() },
                    window,
                    cx,
                );
            }
        }),
    );
    let icon: fn(Point<Pixels>, Hsla, &mut Window) = if playing { pause_icon } else { play_icon };
    let play = round_button(fid("video-play", i), icon).on_click(move |_, window, cx| toggle(window, cx));
    let time = format!("{} / {}", mpv::clock(shown_pos), mpv::clock(st.duration.unwrap_or(0.)));
    player = player
        .child(canvas(|_, _, _| {}, |b, _, window, _| shade(b, window)).absolute().size_full())
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(ROW_BOTTOM))
                .h(px(BUTTON))
                .flex()
                .items_center()
                .text_color(white())
                .text_size(px(14.))
                // Anchored, so a script can press it (`clickon video-play-new`).
                .child(crate::ui::anchor(fid("video-play", i), play))
                .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().child(time))
                .child(volume)
                .child(more),
        )
        .child(
            div().absolute().left(px(BAR_INSET)).right(px(BAR_INSET)).bottom(px(BAR_CENTRE - 12.)).flex().child(seek),
        );
    player.into_any_element()
}

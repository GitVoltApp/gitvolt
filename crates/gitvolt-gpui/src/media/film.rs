//! A film's player, as Chromium draws `<video controls>` (the web UI's `VideoPlayer`): the picture at its own size, made
//! smaller to fit; over its foot, while the pointer's on it or once it has played and is paused, a shade with Play or
//! Pause, the time as `0:00 / 0:04`, the volume (a click mutes; the pointer on it opens its slider), ⋮ for the playback
//! speed and, under them, a bar that seeks where it's pressed and as it's dragged. A press on the picture plays or
//! pauses. Overlaid: showing the controls moves nothing.

use super::mpv::{self, Cmd, Film};
use super::player::{DRAG, SPEEDS, Slider, VOLUME_HOVER, VOLUME_W, bar, pause_icon, play_icon, volume_icon};
use crate::ui::menu::{self, MenuRow};
use gpui::prelude::*;
use gpui::*;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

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

thread_local! {
    /// The side whose film has the pointer.
    static HOVER: Cell<Option<usize>> = const { Cell::new(None) };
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

/// Side `i`'s film in a pane with `room` for it: an empty box until mpv knows its size.
pub(super) fn film_player(i: usize, film: &Arc<Film>, room: (f32, f32)) -> AnyElement {
    let st = film.state();
    let (w, h) = st.size.map_or((0., 0.), |s| mpv::fit(s, room));
    let frame = film.frame();
    let dragging = DRAG.get().is_some_and(|d| d.0 == i);
    let hovered = HOVER.get() == Some(i);
    let shown = st.loaded && (hovered || dragging || (st.played && st.paused) || VOLUME_HOVER.get() == Some(i));
    let playing = !st.paused && !st.ended;
    // Played to its end, it's at its length, as a `<video>`'s `currentTime` is (mpv's is the last frame's).
    let pos = if st.ended { st.duration.unwrap_or(st.pos) } else { st.pos };
    let bounds: Rc<Cell<Bounds<Pixels>>> = Rc::default();
    let picture = {
        let (film, bounds) = (film.clone(), bounds.clone());
        canvas(
            move |b, window, _| {
                bounds.set(b);
                let scale = window.scale_factor();
                film.draw_at(
                    (b.size.width.as_f32() * scale).round() as u32,
                    (b.size.height.as_f32() * scale).round() as u32,
                );
            },
            move |b, _, window, _| {
                if let Some(image) = frame {
                    window.paint_image(b, b, Corners::default(), image, 0, false).ok();
                }
            },
        )
        .absolute()
        .size_full()
    };
    let toggle = {
        let film = film.clone();
        move |_: &mut Window, _: &mut App| film.send(if playing { Cmd::Pause } else { Cmd::Play })
    };
    let toggle = Rc::new(toggle);
    let mut player = div()
        .id(if i == 0 { "media-film-old" } else { "media-film-new" })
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
                // The controls' own presses aren't the picture's.
                let b = bounds.get();
                if !shown || e.position().y < b.bottom() - px(ROW_BOTTOM + BUTTON) {
                    toggle(window, cx);
                }
            }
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
        let (film, duration) = (film.clone(), st.duration);
        bar(
            if i == 0 { "film-seek-old".into() } else { "film-seek-new".into() },
            i,
            Slider::Seek,
            mpv::fraction(pos, st.duration),
            white(),
            track,
            white(),
            BAR_THICK,
            move |f, _, _| {
                if let Some(at) = mpv::seek_to(f, duration) {
                    film.send(Cmd::Seek(at));
                }
            },
        )
    };
    let level = if st.muted { 0. } else { st.level };
    let volume_open = VOLUME_HOVER.get() == Some(i) || DRAG.get().is_some_and(|d| d.0 == i && d.1 == Slider::Volume);
    let volume = div()
        .id(if i == 0 { "film-volume-old" } else { "film-volume-new" })
        .flex()
        .flex_none()
        .items_center()
        .on_hover(move |over, window, _| {
            VOLUME_HOVER.set(if *over { Some(i) } else { VOLUME_HOVER.get().filter(|v| *v != i) });
            window.refresh();
        })
        .when(volume_open, |d| {
            let film = film.clone();
            d.child(div().flex().w(px(VOLUME_W)).child(bar(
                if i == 0 { "film-volume-bar-old".into() } else { "film-volume-bar-new".into() },
                i,
                Slider::Volume,
                level,
                track,
                Hsla { a: track.a * 0.4, ..track },
                white(),
                BAR_THICK,
                move |f, _, _| film.send(Cmd::Level(f)),
            )))
        })
        .child(
            round_button(if i == 0 { "film-mute-old" } else { "film-mute-new" }, volume_icon(level, st.muted))
                .on_click({
                    let (film, muted, level) = (film.clone(), st.muted, st.level);
                    move |_, window, _| {
                        if muted && level <= 0. {
                            film.send(Cmd::Level(1.));
                        } else {
                            film.send(Cmd::Mute(!muted));
                        }
                        window.refresh();
                    }
                }),
        );
    let menu_key: SharedString = format!("film-menu-{i}").into();
    let more = crate::ui::anchor(
        menu_key.clone(),
        round_button(if i == 0 { "film-more-old" } else { "film-more-new" }, menu_icon).on_click({
            let (film, speed) = (film.clone(), st.speed);
            move |_, window, cx| {
                let rows = SPEEDS
                    .iter()
                    .map(|&s| {
                        let film = film.clone();
                        let label = if s == 1. { "Normal".to_string() } else { format!("{s}") };
                        MenuRow::action(format!("film-speed-{s}"), label, "", "", move |window, _| {
                            film.send(Cmd::Speed(s));
                            window.refresh();
                        })
                        .radio(speed == s)
                    })
                    .collect();
                menu::open_below(
                    menu_key.clone(),
                    vec![MenuRow::submenu("film-speed", "Playback speed", "gauge", "", rows)],
                    menu::OpenOptions { narrow: true, ..Default::default() },
                    window,
                    cx,
                );
            }
        }),
    );
    let icon: fn(Point<Pixels>, Hsla, &mut Window) = if playing { pause_icon } else { play_icon };
    let play = round_button(if i == 0 { "film-play-old" } else { "film-play-new" }, icon)
        .on_click(move |_, window, cx| toggle(window, cx));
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
                // Anchored, so a script can press it (`clickon film-play-new`).
                .child(crate::ui::anchor(if i == 0 { "film-play-old" } else { "film-play-new" }, play))
                .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().child(time))
                .child(volume)
                .child(more),
        )
        .child(
            div().absolute().left(px(BAR_INSET)).right(px(BAR_INSET)).bottom(px(BAR_CENTRE - 12.)).flex().child(seek),
        );
    player.into_any_element()
}

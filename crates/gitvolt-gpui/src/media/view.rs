//! The media panes (`ui/src/media/`): a font's samples, a sound's or a film's player with its controls, the panel's body.

use super::sniff::{Kind, video_format};
use super::{GUTTER, MediaSide, MediaView, PAD, TOOLBAR_H};
use crate::app::GitVolt;
use crate::theme;
use crate::ui::tooltip::tip;
use gpui::prelude::*;
use gpui::*;
use std::rc::Rc;
use std::sync::Arc;

fn thumb(view: f32, total: f32, at: f32, max: f32) -> (f32, f32) {
    let size = (view * view / total.max(1.)).max(24.);
    (size, (view - size) * (at / max.max(1.)))
}

fn font_pane(
    i: usize,
    media: &MediaView,
    side: &MediaSide,
    label: Option<&'static str>,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let name = side.name.as_ref().map_or(" ".to_string(), |n| {
        if n.style.is_empty() { n.family.clone() } else { format!("{} · {}", n.family, n.style) }
    });
    let sample = side.sample.clone();
    let failed = side.failed;
    let loading = !failed && sample.is_none();
    let (sy, sx) = media.scroll[i];
    let (max_y, max_x) = media.max_scroll(i);
    let (sy, sx) = (sy.min(max_y), sx.min(max_x));
    let room = sample.as_ref().map_or(media.pane_w() - 2. * PAD, |s| s.content_w);
    let centre_w = room + 2. * PAD;
    let (view_w, view_h) = (media.pane_w(), media.stage.1);
    let picture = sample.clone();
    div()
        .id(if i == 0 { "media-font-old" } else { "media-font-new" })
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_hidden()
        .bg(theme::app_bg())
        .on_scroll(cx.listener(move |this, e: &ScrollEvent, window, cx| {
            let delta = e.delta.pixel_delta(window.line_height());
            let (dx, dy) = (delta.x.as_f32(), delta.y.as_f32());
            this.with_diff(cx, |d| {
                if let Some(m) = d.media.as_mut() {
                    let (my, mx) = m.max_scroll(i);
                    m.scroll[i] = ((m.scroll[i].0 - dy).clamp(0., my), (m.scroll[i].1 - dx).clamp(0., mx));
                }
            });
            cx.stop_propagation();
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                this.with_diff(cx, |d| {
                    d_grab(d, i, e);
                });
            }),
        )
        .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
            let Some(m) = this.tabs.get_mut(this.active).and_then(|t| t.diff.as_mut()).and_then(|d| d.media.as_mut())
            else {
                return;
            };
            let Some((pane, down, from, start)) = m.drag.filter(|_| e.pressed_button == Some(MouseButton::Left)) else {
                return;
            };
            let (my, mx) = m.max_scroll(pane);
            if down {
                let (t, _) = thumb(view_h, view_h + my, 0., my);
                m.scroll[pane].0 = (start + (e.position.y.as_f32() - from) * my / (view_h - t).max(1.)).clamp(0., my);
            } else {
                let (t, _) = thumb(view_w, view_w + mx, 0., mx);
                m.scroll[pane].1 = (start + (e.position.x.as_f32() - from) * mx / (view_w - t).max(1.)).clamp(0., mx);
            }
            cx.notify();
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, _, _| {
                if let Some(m) =
                    this.tabs.get_mut(this.active).and_then(|t| t.diff.as_mut()).and_then(|d| d.media.as_mut())
                {
                    m.drag = None;
                }
            }),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .right(px(if room < view_w - 2. * PAD { GUTTER } else { 0. }))
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .left(px(-sx))
                        .top(px(-sy))
                        .w(px(centre_w))
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .p(px(PAD))
                        .when_some(label, |d, l| {
                            d.child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .justify_center()
                                    .h(px(15.4))
                                    .font_features(crate::glyphs::spacing(0.03))
                                    .text_size(px(11.))
                                    .line_height(px(15.4))
                                    .text_color(theme::text_secondary())
                                    .child(l.to_uppercase()),
                            )
                        })
                        .child(
                            div()
                                .flex_none()
                                .h(px(18.2))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_color(theme::text_secondary())
                                .child(name),
                        )
                        .when(failed, |d| {
                            d.child(
                                div()
                                    .flex()
                                    .justify_center()
                                    .text_color(theme::text_secondary())
                                    .child("This font couldn't be loaded"),
                            )
                        })
                        .when(loading, |d| d.child(div().text_color(theme::text_secondary()).child("Loading…")))
                        .when_some(picture, |d, s| {
                            let (w, h, image, lines, grid) = (s.w, s.h, s.image.clone(), s.lines.clone(), s.grid);
                            d.child(
                                canvas(
                                    |_, _, _| {},
                                    move |b, _, window, cx| {
                                        let border = theme::section_border();
                                        let (top, cw, ch, per) = grid;
                                        for i in 0..94usize {
                                            let (x, y) =
                                                ((i % per) as f32 * (cw + 2.), (i / per) as f32 * (ch + 2.) + top);
                                            window.paint_quad(PaintQuad {
                                                bounds: Bounds::new(
                                                    b.origin + point(px(x), px(y)),
                                                    size(px(cw), px(ch)),
                                                ),
                                                corner_radii: Corners::all(px(3.)),
                                                background: transparent_black().into(),
                                                border_widths: Edges::all(px(1.)),
                                                border_color: border,
                                                border_style: BorderStyle::Solid,
                                            });
                                        }
                                        let at = Bounds::new(b.origin, size(px(w), px(h)));
                                        window.paint_image(at, at, Corners::default(), image.clone(), 0, false).ok();
                                        let font = window.text_style().font();
                                        for (size_px, base) in &lines {
                                            let text: SharedString = format!("{}", *size_px as u32).into();
                                            let run = TextRun {
                                                len: text.len(),
                                                font: font.clone(),
                                                color: theme::text_secondary(),
                                                background_color: None,
                                                underline: None,
                                                strikethrough: None,
                                            };
                                            let line = window.text_system().shape_line(text, px(10.), &[run], None);
                                            let x = b.origin.x + px(12.) - line.width;
                                            line.paint(
                                                point(x, b.origin.y + px(*base - 11.)),
                                                px(14.),
                                                TextAlign::Left,
                                                None,
                                                window,
                                                cx,
                                            )
                                            .ok();
                                        }
                                    },
                                )
                                .w(px(w))
                                .h(px(h))
                                .flex_none(),
                            )
                        }),
                ),
        )
        .when(max_y > 0., |d| {
            let (t, at) = thumb(view_h, view_h + max_y, sy, max_y);
            d.child(
                div().absolute().right(px(2.)).top(px(at)).w(px(6.)).h(px(t)).rounded(px(3.)).bg(theme::scroll_thumb()),
            )
        })
        .when(max_x > 0., |d| {
            let (t, at) = thumb(view_w, view_w + max_x, sx, max_x);
            d.child(
                div()
                    .absolute()
                    .bottom(px(2.))
                    .left(px(at))
                    .h(px(6.))
                    .w(px(t))
                    .rounded(px(3.))
                    .bg(theme::scroll_thumb()),
            )
        })
        .into_any_element()
}

/// A press on a font pane's scrollbars.
fn d_grab(d: &mut crate::diff::view::DiffState, i: usize, e: &MouseDownEvent) {
    let Some(m) = d.media.as_mut() else { return };
    let (my, mx) = m.max_scroll(i);
    let (w, h) = (m.pane_w(), m.stage.1);
    let (_, top) = (0., m.stage_origin.get());
    let (x, y) =
        (e.position.x.as_f32() - top.0 - if i == 1 && m.both() { w + 2. } else { 0. }, e.position.y.as_f32() - top.1);
    if my > 0. && x >= w - 10. {
        m.drag = Some((i, true, e.position.y.as_f32(), m.scroll[i].0));
    } else if mx > 0. && y >= h - 10. {
        m.drag = Some((i, false, e.position.x.as_f32(), m.scroll[i].1));
    }
}

/// The note: what Chromium couldn't play says as the web does; a film, that it plays in the system's player.
pub(super) fn unplayable_note(side_kind: Kind, mime: &str, codec: Option<&str>) -> String {
    let format = video_format(mime, codec);
    match (side_kind, codec) {
        (Kind::Audio, _) => format!("This sound's format ({format}) can't play here"),
        (_, Some("H.264" | "HEVC")) => format!("This video's format ({format}) can't play here"),
        _ => format!("Video ({format}) plays in your system's player"),
    }
}

/// Where a press on the seek bar is along it, 0 to 1.
pub(super) fn seek_fraction(x: f32, left: f32, width: f32) -> f32 {
    if width <= 0. { 0. } else { ((x - left) / width).clamp(0., 1.) }
}

/// A sound's controls (`<audio controls>`'s): Play or Pause, the time, and a bar that seeks.
fn audio_controls(i: usize, side: &MediaSide, cx: &mut Context<GitVolt>) -> Option<AnyElement> {
    let bytes = side.bytes.clone()?;
    let id: crate::audio::SoundId = (Arc::as_ptr(&bytes) as usize, i);
    let st = crate::audio::state();
    let mine = st.id == Some(id);
    let playing = mine && st.playing;
    let (pos, total) = if mine { (st.pos, st.total) } else { (std::time::Duration::ZERO, None) };
    let frac = total.filter(|t| !t.is_zero()).map_or(0., |t| (pos.as_secs_f32() / t.as_secs_f32()).clamp(0., 1.));
    let error = if mine { st.error.clone() } else { None };
    let toggle = div()
        .id(if i == 0 { "media-play-old" } else { "media-play-new" })
        .flex()
        .flex_none()
        .size(px(28.))
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(theme::control_bg())
        .hover(|d| d.bg(theme::hover_row()))
        .cursor_pointer()
        .child(if playing {
            div()
                .flex()
                .gap(px(3.))
                .child(div().w(px(3.)).h(px(10.)).bg(theme::text_selected()))
                .child(div().w(px(3.)).h(px(10.)).bg(theme::text_selected()))
                .into_any_element()
        } else {
            crate::app::icon("play", 14., theme::text_selected()).into_any_element()
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            if playing {
                crate::audio::pause();
            } else {
                crate::audio::play(id, bytes.clone());
            }
            this.follow_audio(cx);
        }));
    let track_w = 180.;
    // Where the bar is on screen, for a press on it: there it seeks.
    let at: Rc<std::cell::Cell<Bounds<Pixels>>> = Rc::default();
    let painted = at.clone();
    let bar =
        div()
            .id(if i == 0 { "media-seek-old" } else { "media-seek-new" })
            .relative()
            .w(px(track_w))
            .py(px(6.))
            .cursor_pointer()
            .child(canvas(move |b, _, _| painted.set(b), |_, _, _, _| {}).absolute().size_full())
            .child(div().relative().h(px(4.)).rounded(px(2.)).bg(theme::section_border()).child(
                div().absolute().left_0().top_0().h_full().w(px(track_w * frac)).rounded(px(2.)).bg(theme::blue()),
            ))
            .when_some(total.filter(|_| mine), |d, t| {
                d.on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, _, _| {
                    let b = at.get();
                    crate::audio::seek(t.mul_f32(seek_fraction(
                        e.position.x.as_f32(),
                        b.origin.x.as_f32(),
                        b.size.width.as_f32(),
                    )));
                })
            });
    Some(
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .child(div().flex().items_center().gap(px(10.)).child(toggle).child(bar).child(
                div().text_color(theme::text_secondary()).child(format!(
                    "{} / {}",
                    crate::audio::clock(pos),
                    total.map_or("–:––".to_string(), crate::audio::clock)
                )),
            ))
            .when_some(error, |d, e| d.child(div().text_color(theme::text_secondary()).child(e)))
            .into_any_element(),
    )
}

fn player_pane(
    i: usize,
    side: &MediaSide,
    label: Option<&'static str>,
    open_in: Option<AnyElement>,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let controls = if side.kind == Kind::Audio { audio_controls(i, side, cx) } else { None };
    let film = side.kind == Kind::Video;
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .h_full()
        .items_center()
        .justify_center()
        .gap(px(12.))
        .p(px(16.))
        .bg(theme::app_bg())
        .when_some(label, |d, l| {
            d.child(
                div()
                    .h(px(15.4))
                    .font_features(crate::glyphs::spacing(0.03))
                    .text_size(px(11.))
                    .line_height(px(15.4))
                    .text_color(theme::text_secondary())
                    .child(l.to_uppercase()),
            )
        })
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .text_color(theme::text_secondary())
                .when(controls.is_none(), |d| d.child(unplayable_note(side.kind, side.mime, side.codec)))
                .children(controls)
                .when_some(side.info.clone(), |d, i| d.child(i))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .children(open_in)
                        .when(film, |d| {
                            d.child(
                                div()
                                    .id(if i == 0 { "media-system-player-old" } else { "media-system-player-new" })
                                    .px(px(10.))
                                    .py(px(3.))
                                    .rounded(px(3.))
                                    .bg(theme::blue())
                                    .text_color(theme::text_on_accent())
                                    .cursor_pointer()
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.open_side_in_default_app(i == 0, cx)),
                                    )
                                    .child("Play in the system player"),
                            )
                        })
                        .child(
                            div()
                                .id(if i == 0 { "media-show-hex-old" } else { "media-show-hex-new" })
                                .px(px(10.))
                                .py(px(3.))
                                .rounded(px(3.))
                                .bg(theme::blue())
                                .text_color(theme::text_on_accent())
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_rich_hex(cx)))
                                .child("Show hex"),
                        ),
                ),
        )
        .into_any_element()
}

/// Audio, video or a font, in the diff panel's body.
pub(crate) fn media_body(
    media: &MediaView,
    source: Option<AnyElement>,
    open_in: Option<AnyElement>,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let both = media.both();
    let sizes: Vec<String> = [media.side(0), media.side(1)]
        .into_iter()
        .flatten()
        .map(|s| crate::format::format_bytes(Some(s.size)))
        .collect();
    let single = media.single();
    let meta_text = format!("{}{}", sizes.join(" → "), single.map_or(String::new(), |s| format!(" ({s})")));
    let source_on = media.source_on;
    let shown = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(3.5))
        .text_color(theme::text_disabled())
        .child(crate::diff::image::arrowed(sizes))
        .when_some(single, |d, s| d.child(format!("({s})")));
    let head = div()
        .flex()
        .flex_none()
        .h(px(TOOLBAR_H))
        .items_center()
        .gap(px(10.))
        .px(px(8.))
        .border_b_1()
        .border_color(theme::section_border())
        .child(
            div()
                .id("media-hex")
                .flex_none()
                .px(px(8.))
                .py(px(2.))
                .border_1()
                .border_color(theme::section_border())
                .rounded(px(4.))
                .text_color(if source_on { theme::text_selected() } else { theme::text_secondary() })
                .when(source_on, |d| d.bg(theme::selected_row()))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_rich_hex(cx)))
                .child("Hex"),
        )
        .child(tip(meta_text, div().id("media-meta").ml(px(6.)).child(shown)));
    let stage: AnyElement = match source {
        Some(s) if source_on => div().flex().flex_col().flex_1().min_h_0().child(s).into_any_element(),
        _ => {
            let mut open_in = open_in;
            let origin = media.stage_origin.clone();
            let mut row = div().id("media-stage").relative().flex().gap(px(2.)).flex_1().min_h_0().child(
                canvas(move |b, _, _| origin.set((b.origin.x.as_f32(), b.origin.y.as_f32())), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            );
            let label = |text: &'static str| both.then_some(text);
            for (i, text) in [(0, "Old"), (1, "New")] {
                let Some(side) = media.side(i) else { continue };
                let pane = if side.kind == Kind::Font {
                    font_pane(i, media, side, label(text), cx)
                } else {
                    // Open in opens the new side, or the one side there is.
                    let here = if i == 1 || !both { open_in.take() } else { None };
                    player_pane(i, side, label(text), here, cx)
                };
                row = row.child(pane);
            }
            if both {
                row = row.child(
                    div().absolute().top_0().bottom_0().left(relative(0.5)).w(px(1.)).bg(theme::section_border()),
                );
            }
            row.into_any_element()
        }
    };
    div().flex().flex_col().flex_1().min_w_0().min_h_0().child(head).child(stage).into_any_element()
}

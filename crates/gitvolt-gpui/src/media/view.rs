//! The media panes (`ui/src/media/`): a font's samples, a sound's or a video's player with its controls, the panel's body.

use super::sniff::{Kind, video_format};
use super::{GUTTER, MediaSide, MediaView, PAD, TOOLBAR_H};
use crate::app::GitVolt;
use crate::theme;
use crate::ui::scrollbar::thumb_colour;
use crate::ui::tooltip::tip;
use gpui::prelude::*;
use gpui::*;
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
    let held = |down: bool| media.drag.is_some_and(|d| d.0 == i && d.1 == down);
    let (held_y, held_x) = (held(true), held(false));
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
            let Some((pane, down, from, start)) = m.drag else { return };
            if e.pressed_button != Some(MouseButton::Left) {
                // Let go outside the pane: the held thumb's colour goes.
                m.drag = None;
                cx.notify();
                return;
            }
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
            cx.listener(|this, _, _, cx| {
                if let Some(m) =
                    this.tabs.get_mut(this.active).and_then(|t| t.diff.as_mut()).and_then(|d| d.media.as_mut())
                    && m.drag.take().is_some()
                {
                    cx.notify();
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
                        .child(div().flex_none().h(px(18.2)).truncate().text_color(theme::text_secondary()).child(name))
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
                div()
                    .absolute()
                    .right(px(2.))
                    .top(px(at))
                    .w(px(6.))
                    .h(px(t))
                    .rounded(px(3.))
                    .bg(thumb_colour(false, held_y))
                    .hover(|d| d.bg(theme::scroll_thumb_hover())),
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
                    .bg(thumb_colour(false, held_x))
                    .hover(|d| d.bg(theme::scroll_thumb_hover())),
            )
        })
        .into_any_element()
}

/// A press on a font pane's scrollbars; elsewhere, it ends a drag whose release came outside the pane.
fn d_grab(d: &mut crate::diff::view::DiffState, i: usize, e: &MouseDownEvent) {
    let Some(m) = d.media.as_mut() else { return };
    m.drag = None;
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

/// The note: what Chromium couldn't play says as the web does; a video, that it plays in the system's player.
pub(crate) fn unplayable_note(side_kind: Kind, mime: &str, codec: Option<&str>) -> String {
    let format = video_format(mime, codec);
    match (side_kind, codec) {
        (Kind::Audio, _) => format!("This audio file's format ({format}) can't play here"),
        (_, Some("H.264" | "HEVC")) => format!("This video's format ({format}) can't play here"),
        _ => format!("Video ({format}) plays in your system's player"),
    }
}

/// A sound or a video (`PlayerPane`): one that plays here shows its player alone; one that can't (a video without libmpv,
/// or that libmpv couldn't play) says so, with Open in, the system's player for a video, and Show hex; without libmpv,
/// how to get it. `room` is the
/// video's: the pane's inside, 32 px less high (`.media-video`'s `max-height`).
fn player_pane(
    i: usize,
    side: &MediaSide,
    label: Option<&'static str>,
    open_in: Option<AnyElement>,
    room: (f32, f32),
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let st = crate::audio::state();
    let failed = side.kind == Kind::Audio
        && st.unreadable
        && st.id.is_some_and(|id| id.1 == i && side.bytes.as_ref().is_some_and(|b| id.0 == Arc::as_ptr(b) as usize));
    let player = if side.kind == Kind::Audio && !failed { super::player::audio_player(i, side, cx) } else { None };
    let video = side.kind == Kind::Video;
    let video_failed = side.video.as_ref().is_some_and(|f| f.state().failed.is_some());
    let video_player = side
        .video
        .as_ref()
        .filter(|_| video && super::mpv::plays_here(side.library, video_failed))
        .map(|f| super::video::video_player(i, f, room));
    let pane = div()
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
        });
    if let Some(player) = player.or(video_player) {
        return pane.child(player).into_any_element();
    }
    if video && super::mpv::plays_here(side.library, video_failed) {
        // Its player starts with the next frame.
        return pane.into_any_element();
    }
    let note = match st.error.filter(|_| failed) {
        Some(e) => e,
        None => unplayable_note(side.kind, side.mime, side.codec),
    };
    pane.child(
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .text_color(theme::text_secondary())
            .child(note)
            .when_some(side.info.clone(), |d, i| d.child(i))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .children(open_in)
                    .when(video, |d| {
                        d.child(
                            crate::ui::controls::text_button(
                                if i == 0 { "media-system-player-old" } else { "media-system-player-new" },
                                "Play in the system player",
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.open_side_in_default_app(i == 0, cx))),
                        )
                    })
                    .child(
                        crate::ui::controls::text_button(
                            if i == 0 { "media-show-hex-old" } else { "media-show-hex-new" },
                            "Show hex",
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_rich_hex(cx))),
                    ),
            )
            .when(video && !side.library, |d| {
                d.child(super::install::advice_line(
                    if i == 0 { "media-libmpv-old" } else { "media-libmpv-new" }.into(),
                    None,
                ))
            }),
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
                .cursor_pointer()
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
                    let room = (media.pane_w() - 2. * PAD, media.stage.1 - 2. * PAD - 32.);
                    player_pane(i, side, label(text), here, room, cx)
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

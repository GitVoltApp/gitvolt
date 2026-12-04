//! Audio, video and fonts (`ui/src/media/`), laid out as the image diff is. A sound plays through rodio (`audio.rs`), a
//! video through libmpv in a worker process when it's here (`mpv.rs`), else in the system's player; either shows what
//! its bytes say, with Open in and Show hex. A font is drawn from its own outlines, never added to the app's fonts: a
//! repository's font can't change what the app's text looks like.

use crate::app::GitVolt;
use crate::diff::image::ZOOM_STEPS;
use crate::theme;
use gpui::prelude::*;
use gpui::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

mod font;
pub(crate) mod install;
pub(crate) mod mpv;
mod player;
pub(crate) mod sniff;
pub(crate) mod video;
mod view;
mod zoom;

use font::{FontName, FontSample, font_name, font_sample, sfnt_of};
pub(crate) use mpv::run_if_worker as run_if_video_worker;
pub(crate) use sniff::media_of;
use sniff::{Kind, describe, video_codec};
pub(crate) use view::{media_body, unplayable_note};

pub(crate) const TOOLBAR_H: f32 = 33.;
const PANGRAM: &str = "The quick brown fox jumps over the lazy dog";
const SAMPLE_SIZES: [f32; 5] = [12., 18., 24., 36., 48.];
/// A packed table that unpacks past this is hostile.
const MAX_FONT_TABLE: u64 = 64 << 20;
const MAX_NAME_TABLE: u64 = 1 << 20;
const MAX_NAME_BYTES: usize = 1024;
/// A sample's outlines, as SVG path data: past this a crafted font's glyphs aren't drawn.
const MAX_OUTLINE_BYTES: usize = 8 << 20;
/// A sample's picture, each way: a crafted font's advances can't ask for more.
const MAX_SAMPLE_PX: f32 = 8192.;
/// `body`'s line height, each sample's.
const LINE_HEIGHT: f32 = 1.4;
/// The size column and its gap, `.font-size` and `.font-line`'s.
const LABEL_W: f32 = 22.;
const GAP: f32 = 10.;
/// A scrollbar's gutter.
const GUTTER: f32 = 10.;
const PAD: f32 = 16.;

pub(crate) struct MediaSide {
    kind: Kind,
    mime: &'static str,
    size: u64,
    codec: Option<&'static str>,
    /// What its bytes say of it.
    info: Option<String>,
    /// A font's.
    sfnt: Option<Arc<Vec<u8>>>,
    name: Option<FontName>,
    sample: Option<Arc<FontSample>>,
    sample_for: (f32, f32),
    drawing: bool,
    failed: bool,
    theme: u64,
    /// A sound's or a video's bytes, for its player, and a sound's length.
    bytes: Option<Arc<Vec<u8>>>,
    length: Option<std::time::Duration>,
    /// A video's: whether libmpv is here, and its player once the pane shows it.
    library: bool,
    video: Option<Arc<mpv::Video>>,
}

impl MediaSide {
    /// Reads what's cheap from a side's bytes, off the UI thread.
    pub(crate) fn of(shared: &Arc<Vec<u8>>, size: u64, kind: Kind, mime: &'static str) -> Self {
        let bytes: &[u8] = shared;
        let playable = matches!(kind, Kind::Audio | Kind::Video);
        let mut side = Self {
            kind,
            mime,
            size,
            codec: None,
            info: None,
            sfnt: None,
            name: None,
            sample: None,
            sample_for: (0., 0.),
            drawing: false,
            failed: false,
            theme: 0,
            bytes: playable.then(|| shared.clone()),
            length: None,
            library: false,
            video: None,
        };
        match kind {
            Kind::Font => match sfnt_of(bytes) {
                Some(s) if ttf_parser::Face::parse(&s, 0).is_ok() => {
                    side.name = font_name(&s);
                    side.sfnt = Some(Arc::new(s.into_owned()));
                }
                _ => side.failed = true,
            },
            Kind::Video | Kind::Audio => {
                side.codec = video_codec(bytes);
                side.info = describe(bytes);
                if kind == Kind::Audio {
                    side.length = side.bytes.as_ref().and_then(crate::audio::length);
                } else {
                    // Here, off the UI thread: a video about to show asks a worker whether the library loads.
                    side.library = mpv::look();
                }
            }
        }
        side
    }
}

pub(crate) struct MediaView {
    old: Option<MediaSide>,
    new: Option<MediaSide>,
    /// File View: the one version, the new side's if there is one.
    file: bool,
    pub(crate) source_on: bool,
    retired: Rc<RefCell<Vec<Arc<RenderImage>>>>,
    /// The stage's size, and each pane's scroll: down and across. Font panes scroll apart, as the web's.
    stage: (f32, f32),
    scroll: [(f32, f32); 2],
    drag: Option<(usize, bool, f32, f32)>,
    /// Where the stage is on screen, for a press.
    stage_origin: Rc<std::cell::Cell<(f32, f32)>>,
    /// The videos' zoom.
    pub(crate) zoom: zoom::VideoZoom,
}

impl Drop for MediaView {
    fn drop(&mut self) {
        // A sound stops with its file.
        if [self.old.as_ref(), self.new.as_ref()].into_iter().flatten().any(|s| {
            s.bytes.as_ref().is_some_and(|b| crate::audio::state().id.is_some_and(|id| id.0 == Arc::as_ptr(b) as usize))
        }) {
            crate::audio::stop();
        }
        for s in [self.old.as_mut(), self.new.as_mut()].into_iter().flatten() {
            if let Some(sample) = &s.sample {
                self.retired.borrow_mut().push(sample.image.clone());
            }
            retire_video(s, &self.retired);
        }
    }
}

/// Stops a side's video (its threads end with it), its frames dropped from the atlas.
fn retire_video(side: &mut MediaSide, retired: &RefCell<Vec<Arc<RenderImage>>>) {
    if let Some(video) = side.video.take() {
        let mut r = retired.borrow_mut();
        r.extend(video.frame());
        r.extend(video.take_retired());
    }
}

impl MediaView {
    pub(crate) fn new(
        old: Option<MediaSide>,
        new: Option<MediaSide>,
        file: bool,
        retired: Rc<RefCell<Vec<Arc<RenderImage>>>>,
    ) -> Self {
        Self {
            old,
            new,
            file,
            source_on: false,
            retired,
            stage: (0., 0.),
            scroll: [(0., 0.); 2],
            drag: None,
            stage_origin: Rc::default(),
            zoom: zoom::VideoZoom::default(),
        }
    }

    fn side(&self, i: usize) -> Option<&MediaSide> {
        match i {
            0 if self.file && self.new.is_some() => None,
            0 => self.old.as_ref(),
            _ => self.new.as_ref(),
        }
    }

    fn both(&self) -> bool {
        self.side(0).is_some() && self.side(1).is_some()
    }

    pub(crate) fn set_file(&mut self, file: bool) {
        self.file = file;
    }

    fn single(&self) -> Option<&'static str> {
        if self.file {
            None
        } else if self.old.is_none() {
            Some("added")
        } else if self.new.is_none() {
            Some("deleted")
        } else {
            None
        }
    }

    /// What's above a font's samples: the padding, the label with two sides, its name.
    fn above_samples(&self) -> f32 {
        PAD + if self.both() { 15.4 + 12. } else { 0. } + 18.2 + 12.
    }

    fn pane_w(&self) -> f32 {
        if self.both() { (self.stage.0 - 2.) / 2. } else { self.stage.0 }
    }

    /// A video's shown: the toolbar has the zoom.
    fn has_video(&self) -> bool {
        [self.side(0), self.side(1)].into_iter().flatten().any(|s| s.kind == Kind::Video)
    }

    /// A video's room in its pane: the pane's inside, 32 px less high (`.media-video`'s `max-height`).
    fn room(&self) -> (f32, f32) {
        ((self.pane_w() - 2. * PAD).max(0.), (self.stage.1 - 2. * PAD - 32.).max(0.))
    }

    /// Side `i`'s video's own size, once its player knows it.
    fn video_size(&self, i: usize) -> Option<(f32, f32)> {
        let s = self.side(i)?.video.as_ref()?.state().size.filter(|s| s.0 > 0 && s.1 > 0)?;
        Some((s.0 as f32, s.1 as f32))
    }

    /// The videos' largest size, which Fit fits.
    fn content(&self) -> (f32, f32) {
        [0, 1].into_iter().filter_map(|i| self.video_size(i)).fold((0., 0.), |a, d| (a.0.max(d.0), a.1.max(d.1)))
    }

    fn scale(&self) -> f32 {
        self.zoom.scale(self.content(), self.room())
    }

    /// Ctrl+wheel or a rung: `to`, around the point `at` of side `i` (from its box's top left), or the boxes' centre.
    fn zoom_to(&mut self, to: f32, at: Option<(usize, f32, f32)>) {
        let (now, room) = (self.scale(), self.room());
        let at = at.and_then(|(i, x, y)| {
            let d = self.video_size(i)?;
            let b = zoom::video_box(d, now, room);
            Some((d, b, (x - b.0 / 2., y - b.1 / 2.)))
        });
        self.zoom.zoom_to(now, to, at);
    }

    /// How far a pane scrolls, down and across.
    fn max_scroll(&self, i: usize) -> (f32, f32) {
        let Some(sample) = self.side(i).and_then(|s| s.sample.as_ref()) else { return (0., 0.) };
        (
            (self.above_samples() + sample.h + PAD - self.stage.1).max(0.),
            (PAD + sample.w - (self.pane_w() - if sample.content_w < self.pane_w() - 2. * PAD { GUTTER } else { 0. }))
                .max(0.),
        )
    }

    /// What a script checks.
    pub(crate) fn dump(&self) -> serde_json::Value {
        let side = |s: Option<&MediaSide>| {
            s.map(|s| {
                let video = s.video.as_ref().map(|f| {
                    let st = f.state();
                    serde_json::json!({ "loaded": st.loaded, "failed": st.failed, "pos": st.pos, "duration": st.duration, "paused": st.paused, "ended": st.ended, "size": st.size, "frame": f.frame().map(|i| { let s = i.size(0); (s.width.0, s.height.0) }) })
                });
                serde_json::json!({ "kind": format!("{:?}", s.kind), "codec": s.codec, "info": s.info, "family": s.name.as_ref().map(|n| n.family.clone()), "style": s.name.as_ref().map(|n| n.style.clone()), "sample": s.sample.as_ref().map(|i| (i.w, i.h)), "failed": s.failed, "size": s.size, "library": s.library, "video": video })
            })
        };
        let zoom = self.has_video().then(|| serde_json::json!({ "fit": self.zoom.fit, "pct": self.zoom.pct(self.content(), self.room()), "focus": self.zoom.focus }));
        serde_json::json!({ "hex": self.source_on, "single": self.single(), "file": self.file, "old": side(self.side(0)), "new": side(self.side(1)), "zoom": zoom })
    }
}

impl GitVolt {
    /// A font pane's samples, for its size and the theme's text.
    pub(crate) fn draw_font_samples(&mut self, width: f32, height: f32, cx: &mut Context<Self>) {
        let repo = self.tabs.get(self.active).map_or(0, |t| t.id);
        let rt = self.rt.clone();
        let svg = crate::svg::Svg;
        let Some(diff) = self.tabs.get_mut(self.active).and_then(|t| t.diff.as_mut()) else { return };
        let generation = diff.generation;
        let Some(media) = diff.media.as_mut() else { return };
        media.stage = (width, height);
        let color = Rgba::from(theme::text_normal());
        let (above, pane_w, both) = (media.above_samples(), media.pane_w() - 2. * PAD, media.both());
        let at = (pane_w, height);
        for i in 0..2 {
            let shown = media.side(i).is_some();
            let side = if i == 0 { media.old.as_mut() } else { media.new.as_mut() };
            let Some(side) = side.filter(|_| shown) else { continue };
            let Some(sfnt) = side.sfnt.clone() else { continue };
            if side.drawing || (side.sample_for == at && side.theme == theme::version()) {
                continue;
            }
            side.drawing = true;
            side.sample_for = at;
            let job = rt.spawn_blocking(move || font_sample(&sfnt, pane_w, above, height, &color, &svg));
            let _ = both;
            cx.spawn(async move |this, cx| {
                let made = job.await.ok().flatten();
                this.update(cx, |this, cx| {
                    let Some(media) = this
                        .tabs
                        .iter_mut()
                        .find(|t| t.id == repo)
                        .and_then(|t| t.diff.as_mut())
                        .filter(|d| d.generation == generation)
                        .and_then(|d| d.media.as_mut())
                    else {
                        return;
                    };
                    let retired = media.retired.clone();
                    let side = if i == 0 { media.old.as_mut() } else { media.new.as_mut() };
                    let Some(side) = side else { return };
                    side.drawing = false;
                    side.theme = theme::version();
                    side.failed = made.is_none();
                    if let Some(old) = side.sample.take() {
                        retired.borrow_mut().push(old.image.clone());
                    }
                    side.sample = made.map(Arc::new);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// The shown videos' players, started when their pane first shows (each on its first frame, paused), stopped when
    /// it no longer does (the hex view, File View's old side); a change in one redraws.
    pub(crate) fn start_videos(&mut self, width: f32, height: f32, cx: &mut Context<Self>) {
        let Some(media) = self.tabs.get_mut(self.active).and_then(|t| t.diff.as_mut()).and_then(|d| d.media.as_mut())
        else {
            return;
        };
        media.stage = (width, height);
        let retired = media.retired.clone();
        for i in 0..2 {
            let shown = !media.source_on && media.side(i).is_some();
            let Some(side) = (if i == 0 { media.old.as_mut() } else { media.new.as_mut() }) else { continue };
            if !shown {
                retire_video(side, &retired);
                continue;
            }
            if let Some(video) = &side.video {
                retired.borrow_mut().extend(video.take_retired());
                continue;
            }
            let library = side.library || mpv::found();
            let Some(bytes) = side.bytes.clone().filter(|_| side.kind == Kind::Video && library) else { continue };
            side.library = true;
            let (video, mut changes) = mpv::Video::new(bytes);
            side.video = Some(Arc::new(video));
            cx.spawn(async move |this, cx| {
                while changes.next().await {
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    /// The open file's video that plays here: its new side's, or the one there is.
    fn video(&self) -> Option<&Arc<mpv::Video>> {
        let media = self.tabs.get(self.active)?.diff.as_ref()?.media.as_ref().filter(|m| !m.source_on)?;
        [1, 0]
            .into_iter()
            .find_map(|i| media.side(i).and_then(|s| s.video.as_ref()).filter(|f| f.state().failed.is_none()))
    }

    pub(crate) fn video_shown(&self) -> bool {
        self.video().is_some()
    }

    pub(crate) fn toggle_video(&mut self, cx: &mut Context<Self>) {
        if let Some(video) = self.video() {
            let st = video.state();
            video.send(if st.paused || st.ended { mpv::Cmd::Play } else { mpv::Cmd::Pause });
            cx.notify();
        }
    }

    /// libmpv may have been installed meanwhile: as the window comes to the front, and only while its install advice is
    /// on screen, it's looked for again (`mpv::recheck`, off the UI thread); found, the videos waiting for it start as
    /// they're drawn next.
    pub(crate) fn videos_on_focus(&mut self, cx: &mut Context<Self>) {
        if !install::advice_on_screen() {
            return;
        }
        let job = self.rt.spawn_blocking(mpv::recheck);
        cx.spawn(async move |this, cx| {
            if matches!(job.await, Ok(true)) {
                this.update(cx, |_, cx| cx.notify()).ok();
            }
        })
        .detach();
    }

    fn with_media(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut MediaView)) {
        self.with_diff(cx, |d| {
            if let Some(m) = d.media.as_mut() {
                f(m);
            }
        });
    }

    /// The videos' Fit.
    fn media_fit(&mut self, cx: &mut Context<Self>) {
        self.with_media(cx, |m| m.zoom.apply_fit());
    }

    /// A press or a drag on the zoom slider, at `frac` of its track.
    fn media_slide(&mut self, frac: f32, cx: &mut Context<Self>) {
        let i = (frac * (ZOOM_STEPS.len() - 1) as f32).round() as usize;
        self.with_media(cx, |m| m.zoom_to(ZOOM_STEPS[i], None));
    }

    /// A rung of the ladder, from a double click (100%) or a key.
    fn media_step(&mut self, i: usize, cx: &mut Context<Self>) {
        self.with_media(cx, |m| m.zoom_to(ZOOM_STEPS[i.min(ZOOM_STEPS.len() - 1)], None));
    }

    /// A key on the zoom slider that has the keyboard, as on the web's range input. Whether it took it.
    fn media_slider_key(&mut self, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(m) = self.tabs.get(self.active).and_then(|t| t.diff.as_ref()).and_then(|d| d.media.as_ref()) else {
            return false;
        };
        if k.modifiers.modified() {
            return false;
        }
        let now = m.zoom.step(m.content(), m.room()) as i64;
        let Some(to) = crate::diff::image::range_key(now, (0, ZOOM_STEPS.len() as i64 - 1), &k.key) else {
            return false;
        };
        self.media_step(to as usize, cx);
        true
    }

    /// Ctrl+wheel over the stage at `(x, y)` from its top left.
    fn media_wheel(&mut self, dy: f32, lines: bool, (x, y): (f32, f32), cx: &mut Context<Self>) {
        self.with_media(cx, |m| {
            let step = m.zoom.wheel_step(dy, lines);
            if step == 0 {
                return;
            }
            let to = ZOOM_STEPS[crate::diff::image::next_step_index(m.scale(), step > 0)];
            // The pane under the pointer, and the point in its video's box: centred in the pane, under the label.
            let w = m.pane_w();
            let i = if m.both() && x > w {
                1
            } else if m.side(0).is_some() {
                0
            } else {
                1
            };
            let at = m.video_size(i).map(|d| {
                let b = zoom::video_box(d, m.scale(), m.room());
                let px = x - if i == 1 && m.both() { w + 2. } else { 0. };
                let label = if m.both() { 15.4 + 12. } else { 0. };
                let top = (m.stage.1 - b.1 - label) / 2. + label;
                (i, px - (w - b.0) / 2., y - top)
            });
            m.zoom_to(to, at);
        });
    }

    /// A press on side `i`'s picture: a pan starts where it's zoomed past its box.
    fn media_press(&mut self, i: usize, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.with_media(cx, |m| {
            let Some(d) = m.video_size(i) else { return };
            let (s, room) = (m.scale(), m.room());
            let b = zoom::video_box(d, s, room);
            if d.0 * s > b.0 + 0.5 || d.1 * s > b.1 + 0.5 {
                m.zoom.pan = Some((i, at.x.as_f32(), at.y.as_f32()));
            }
        });
    }

    /// The pointer while the slider or a picture is dragged; `pressed` false ends it.
    fn media_drag_to(&mut self, pos: (f32, f32), pressed: bool, cx: &mut Context<Self>) {
        self.with_media(cx, |m| {
            if !pressed {
                m.zoom.sliding = false;
                m.zoom.pan = None;
                return;
            }
            if m.zoom.sliding {
                if let Some((left, width)) = m.zoom.track.get() {
                    let frac = crate::diff::image::slider_frac(pos.0, left, width);
                    let i = (frac * (ZOOM_STEPS.len() - 1) as f32).round() as usize;
                    m.zoom_to(ZOOM_STEPS[i], None);
                }
                return;
            }
            let Some((i, x, y)) = m.zoom.pan else { return };
            let Some(d) = m.video_size(i) else { return };
            let (s, room) = (m.scale(), m.room());
            if (pos.0, pos.1) != (x, y) {
                m.zoom.pan_by(pos.0 - x, pos.1 - y, d, s, zoom::video_box(d, s, room));
                m.zoom.pan = Some((i, pos.0, pos.1));
                video::panned(i);
            }
        });
    }

    /// A click on the zoom %: type an exact one.
    fn start_media_zoom_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut pct = None;
        self.with_media(cx, |m| {
            m.zoom.edit = true;
            pct = Some(m.zoom.pct(m.content(), m.room()));
        });
        let Some(pct) = pct else { return };
        let Some(zoom_input) = self.tabs.get(self.active).map(|t| t.zoom_input.clone()) else { return };
        zoom_input.update(cx, |input, cx| {
            input.set_text(&pct.to_string(), cx);
            input.select_all_text(cx);
        });
        window.focus(&zoom_input.read(cx).focus.clone(), cx);
    }

    /// Enter or leaving the zoom % applies what's typed; Esc doesn't. Whether it was being typed.
    pub(crate) fn end_media_zoom_edit(&mut self, typed: &str, commit: bool, cx: &mut Context<Self>) -> bool {
        let mut was = false;
        self.with_media(cx, |m| {
            was = std::mem::take(&mut m.zoom.edit);
            if was
                && commit
                && let Ok(n) = typed.trim().parse::<f32>()
                && n.is_finite()
                && n > 0.
            {
                m.zoom_to(n / 100., None);
            }
        });
        was
    }

    pub(crate) fn media_scroll(&mut self, by: f32, cx: &mut Context<Self>) {
        self.with_diff(cx, |d| {
            if let Some(m) = d.media.as_mut() {
                for i in 0..2 {
                    let max = m.max_scroll(i).0;
                    m.scroll[i].0 = (m.scroll[i].0 + by).clamp(0., max);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::font::{fallback_face, glyph_in, inflate, read_names, sample_layout, text_path};
    use super::player::seek_fraction;
    use super::sniff::video_format;
    use super::view::unplayable_note;
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_file_is_told_by_its_extension() {
        assert_eq!(media_of("a/b.MP3"), Some((Kind::Audio, "audio/mpeg")));
        assert_eq!(media_of("clip.webm"), Some((Kind::Video, "video/webm")));
        assert_eq!(media_of("f.woff2"), Some((Kind::Font, "font/woff2")));
        assert_eq!(media_of("a.png"), None);
        assert_eq!(media_of("noext"), None);
    }

    #[test]
    fn an_mp4_names_its_codec() {
        let mut b = vec![0, 0, 0, 20];
        b.extend_from_slice(b"ftypisom");
        b.extend_from_slice(&[0; 8]);
        b.extend_from_slice(b"....avc1....");
        assert_eq!(video_codec(&b), Some("H.264"));
        assert_eq!(video_codec(b"not a video at all"), None);
        assert_eq!(video_format("video/mp4", Some("H.264")), "H.264");
        assert_eq!(video_format("audio/flac", None), "FLAC");
    }

    #[test]
    fn a_wav_says_its_length_rate_and_channels() {
        let mut b = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&22050u32.to_le_bytes());
        b.extend_from_slice(&44100u32.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&44100u32.to_le_bytes());
        assert_eq!(describe(&b).as_deref(), Some("1.0 s · 22050 Hz · mono"));
        assert_eq!(describe(b"RIFF"), None);
    }

    #[test]
    fn a_table_of_names_gives_the_family_and_style() {
        // format, count, strings at; then records (platform 3, en) for ids 1 and 2.
        let (fam, sty): (Vec<u8>, Vec<u8>) = (
            "Quay".encode_utf16().flat_map(|u| u.to_be_bytes()).collect(),
            "Bold".encode_utf16().flat_map(|u| u.to_be_bytes()).collect(),
        );
        let mut t = Vec::new();
        for v in [0u16, 2, 30] {
            t.extend_from_slice(&v.to_be_bytes());
        }
        for (id, len, off) in [(1u16, fam.len() as u16, 0u16), (2, sty.len() as u16, fam.len() as u16)] {
            for v in [3u16, 1, 0x409, id, len, off] {
                t.extend_from_slice(&v.to_be_bytes());
            }
        }
        t.extend_from_slice(&fam);
        t.extend_from_slice(&sty);
        assert_eq!(read_names(&t), Some(FontName { family: "Quay".into(), style: "Bold".into() }));
    }

    #[test]
    fn the_bundled_font_gives_its_name_and_a_woff_of_it_the_same() {
        let ttf = include_bytes!("../assets/fonts/JetBrainsMono-Latin-400.ttf");
        let name = font_name(ttf).unwrap();
        assert!(name.family.contains("JetBrains"), "{name:?}");
        assert!(ttf_parser::Face::parse(ttf, 0).is_ok());
        // A hostile WOFF: a table claiming to unpack to gigabytes is refused before it's unpacked.
        let mut w = b"wOFF\0\x01\0\0".to_vec();
        w.resize(44, 0);
        w[12] = 0;
        w[13] = 1;
        w.extend_from_slice(b"name");
        w.extend_from_slice(&64u32.to_be_bytes());
        w.extend_from_slice(&4u32.to_be_bytes());
        w.extend_from_slice(&u32::MAX.to_be_bytes());
        w.extend_from_slice(&0u32.to_be_bytes());
        w.extend_from_slice(&[1, 2, 3, 4]);
        assert!(sfnt_of(&w).is_none());
        assert!(sfnt_of(b"wOF2 and so on").is_none(), "WOFF2 has no name here");
    }

    #[test]
    fn a_woff_of_4096_empty_tables_is_rebuilt_without_overflowing() {
        let mut w = b"wOFF\0\x01\0\0".to_vec();
        w.resize(44, 0);
        w[12..14].copy_from_slice(&4096u16.to_be_bytes());
        w.resize(44 + 4096 * 20, 0);
        let sfnt = sfnt_of(&w).unwrap();
        assert_eq!(sfnt[4..6], 4096u16.to_be_bytes());
    }

    #[test]
    fn the_samples_lay_out_as_the_web_measures_them() {
        // JetBrains Mono's metrics, in a 536 px pane: the reference's rows and cells.
        let (lines, top, (_, cell_w, cell_h, per), h) = sample_layout(1.02, 0.3, 536.);
        assert_eq!(lines.len(), 5);
        assert!((top - 251.2).abs() < 0.01, "{top}");
        assert_eq!(per, 10);
        assert!((cell_w - 51.8).abs() < 0.01 && (cell_h - 41.6).abs() < 0.01);
        assert!((h - 684.8).abs() < 1., "{h}");
    }

    #[test]
    fn a_fonts_outlines_stop_at_their_bound() {
        let ttf = include_bytes!("../assets/fonts/JetBrainsMono-Latin-400.ttf");
        let face = ttf_parser::Face::parse(ttf, 0).unwrap();
        let mut d = String::new();
        let w = text_path(&[&face], PANGRAM, 12., 0., 12., &mut d);
        assert!(w > 0. && !d.is_empty());
        let mut full = "x".repeat(MAX_OUTLINE_BYTES);
        let same = text_path(&[&face], PANGRAM, 12., 0., 12., &mut full);
        assert_eq!(full.len(), MAX_OUTLINE_BYTES, "no more outlines");
        assert_eq!(same, w, "the width's still known");
    }

    #[test]
    fn a_character_the_font_lacks_comes_from_the_fallback() {
        let ttf = include_bytes!("../assets/fonts/JetBrainsMono-Latin-400.ttf");
        let font = ttf_parser::Face::parse(ttf, 0).unwrap();
        let fallback = fallback_face().unwrap();
        let faces = [&font, &fallback];
        let (first, _) = glyph_in(&faces, '$').unwrap();
        assert!(std::ptr::eq(first, &font), "the font's own when it has it");
        assert!(glyph_in(&faces, '\u{4e2d}').is_none(), "nothing has it: a gap, as before");
        // A face with only letters and digits (the dot-matrix font of the report) still has the whole grid drawn.
        let letters_only = |c: char| if c.is_ascii_alphanumeric() { font.glyph_index(c) } else { None };
        let drawn =
            ('\u{21}'..='\u{7e}').filter(|c| letters_only(*c).or_else(|| fallback.glyph_index(*c)).is_some()).count();
        assert_eq!(drawn, 94, "every glyph of the grid");
    }

    #[test]
    fn a_press_on_the_seek_bar_goes_that_far_in() {
        assert_eq!(seek_fraction(145., 100., 180.), 0.25);
        assert_eq!(seek_fraction(20., 100., 180.), 0.);
        assert_eq!(seek_fraction(400., 100., 180.), 1.);
        assert_eq!(seek_fraction(100., 100., 0.), 0.);
    }

    #[test]
    fn what_cant_play_here_says_so() {
        assert_eq!(
            unplayable_note(Kind::Video, "video/mp4", Some("H.264")),
            "This video's format (H.264) can't play here"
        );
        assert_eq!(unplayable_note(Kind::Video, "video/webm", None), "Video (WebM) plays in your system's player");
        assert_eq!(unplayable_note(Kind::Audio, "audio/wav", None), "This audio file's format (WAV) can't play here");
    }

    #[test]
    fn a_zip_bomb_in_a_table_stops_at_its_limit() {
        use std::io::Write;
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        z.write_all(&vec![0u8; 8 << 20]).unwrap();
        let packed = z.finish().unwrap();
        assert!(inflate(&packed, 1 << 20).is_none());
        assert_eq!(inflate(&packed, 8 << 20).map(|v| v.len()), Some(8 << 20));
    }

    /// A video side with no player (none is started in a test): its zoom is the toolbar's all the same.
    fn video_side() -> MediaSide {
        MediaSide {
            kind: Kind::Video,
            mime: "video/webm",
            size: 100,
            codec: None,
            info: None,
            sfnt: None,
            name: None,
            sample: None,
            sample_for: (0., 0.),
            drawing: false,
            failed: false,
            theme: 0,
            bytes: None,
            length: None,
            library: false,
            video: None,
        }
    }

    #[gpui::test]
    fn a_videos_zoom_opens_fitted_takes_its_keys_and_a_typed_percent_and_fit_puts_it_back(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::diff::image::DEFAULT_STEP;
        use serde_json::Value;
        let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                let mut d = crate::diff::view::DiffState::new(crate::details::FileChange {
                    path: "clip.webm".into(),
                    old_path: None,
                    status: 'M',
                    additions: None,
                    deletions: None,
                    old: Value::Null,
                    new: Value::Null,
                    conflict: None,
                    submodule: None,
                    origin: crate::details::Origin::Commit { id: "c".into() },
                });
                d.notice = None;
                d.media = Some(MediaView::new(Some(video_side()), Some(video_side()), false, Rc::default()));
                v.tabs[0].diff = Some(d);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let zoom = |cx: &mut gpui::VisualTestContext| {
            window
                .read_with(cx, |v, _| {
                    let m = v.tabs[0].diff.as_ref().unwrap().media.as_ref().unwrap();
                    (m.zoom.fit, m.zoom.pct(m.content(), m.room()), m.zoom.focus)
                })
                .unwrap()
        };
        // No size known yet: Fit is 100%, never larger than the video.
        assert_eq!(zoom(&mut cx), (true, 100, (0.5, 0.5)));
        window
            .update(&mut cx, |v, window, cx| {
                let m = v.tabs[0].diff.as_ref().unwrap().media.as_ref().unwrap();
                let f = m.zoom.stop.borrow().clone().expect("the slider is drawn, a Tab stop");
                window.focus(&f, cx);
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes("right");
        assert!(!zoom(&mut cx).0);
        assert_eq!(zoom(&mut cx).1, 110);
        // ↑ is the app's action before it's a key: the slider takes it all the same.
        cx.simulate_keystrokes("up end");
        assert_eq!(zoom(&mut cx).1, 1000);
        cx.simulate_keystrokes("home");
        assert_eq!(zoom(&mut cx).1, 10, "the ladder's own minimum, not Fit");
        // The zoom %, typed: Enter applies it.
        window
            .update(&mut cx, |v, window, cx| {
                v.start_media_zoom_edit(window, cx);
                v.tabs[0].zoom_input.update(cx, |input, cx| input.set_text("250", cx));
                v.end_zoom_edit(true, cx);
            })
            .unwrap();
        assert_eq!(zoom(&mut cx).1, 250);
        window.update(&mut cx, |v, _, cx| v.media_step(DEFAULT_STEP, cx)).unwrap();
        assert_eq!(zoom(&mut cx).1, 100);
        window
            .update(&mut cx, |v, _, cx| {
                v.with_media(cx, |m| m.zoom.focus = (0.1, 0.9));
                v.media_fit(cx);
            })
            .unwrap();
        assert_eq!(zoom(&mut cx), (true, 100, (0.5, 0.5)));
    }
}

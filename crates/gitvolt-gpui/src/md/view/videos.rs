//! A video an image link names (`MdVideo.tsx`, `videos.ts`): fetched through the core by an image's rules (the forge's
//! own hosts with the account's token, any other once allowed), never autoplayed. With libmpv it plays in place
//! through the diff's player, in a worker of its own, laid over the box the layout keeps for it; without, or when mpv
//! can't play it, the box says so, with Open in browser, Open with default app and, without libmpv, how to get it.

use super::{Focus, MdState, MdView, SlotState};
use crate::md::boxes::{BoxKind, BoxNode, Item};
use crate::md::layout::{Laid, LaidKind};
use crate::md::links::ImageSource;
use crate::media::mpv::{self, Video};
use crate::media::sniff::{Kind, video_codec, video_format};
use crate::media::video::{player_at, video_key};
use crate::theme;
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// `.md-video-el`'s `max-height`.
const MAX_H: f32 = 480.;
/// A few videos' bytes for the session (each up to 100 MB): the oldest is let go.
const KEPT: usize = 6;

/// A video's bytes, as the forge sent them.
pub(super) struct VideoBytes {
    pub(super) bytes: Arc<Vec<u8>>,
    pub(super) mime: String,
    pub(super) codec: Option<&'static str>,
}

type Key = (u32, bool, String);

/// One core request per video for the session, by repository, whether it was allowed, and address; an `expired`
/// answer or a failure isn't kept.
static LOADED: Mutex<VecDeque<(Key, Arc<VideoBytes>)>> = Mutex::new(VecDeque::new());

fn kept(key: &Key) -> Option<Arc<VideoBytes>> {
    LOADED.lock().ok()?.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

fn keep(key: Key, video: Arc<VideoBytes>) {
    if let Ok(mut l) = LOADED.lock() {
        l.retain(|(k, _)| *k != key);
        l.push_back((key, video));
        while l.len() > KEPT {
            l.pop_front();
        }
    }
}

/// What the core said, made ready off the UI thread.
pub(super) enum Fetched {
    Video(Arc<VideoBytes>),
    Ask(String),
}

/// Where a slot goes once its video's fetched: `library` is whether libmpv is here.
#[derive(Debug, PartialEq)]
pub(super) enum Next {
    Play,
    Unplayable { note: String, missing: bool },
    Ask { host: String },
    Broken { why: String },
}

pub(super) fn next(result: &Result<Fetched, String>, library: bool) -> Next {
    match result {
        Ok(Fetched::Video(_)) if library => Next::Play,
        Ok(Fetched::Video(v)) => {
            Next::Unplayable { note: crate::media::unplayable_note(Kind::Video, &v.mime, v.codec), missing: true }
        }
        Ok(Fetched::Ask(host)) => Next::Ask { host: host.clone() },
        Err(why) => Next::Broken { why: format!("Couldn't load: {why}") },
    }
}

/// What a video libmpv couldn't play says (web: `md-video-why`).
pub(super) fn failed_note(video: &VideoBytes) -> String {
    format!("This video's format ({}) can't play here", video_format(&video.mime, video.codec))
}

/// Its box: its own size, at `width` if the image says one, no taller than `.md-video-el`'s `max-height` (the column's
/// width is the layout's to fit).
pub(super) fn video_size(natural: (u32, u32), width: Option<f32>) -> (f32, f32) {
    let (w, h) = (natural.0 as f32, natural.1 as f32);
    if w <= 0. || h <= 0. {
        return (0., 0.);
    }
    let (w, h) = match width {
        Some(aw) if aw > 0. => (aw, aw * h / w),
        _ => (w, h),
    };
    let scale = (MAX_H / h).min(1.);
    (w * scale, h * scale)
}

/// The box's `md-img-box` buttons: padding 2px 8px, a border, the control's colours.
fn load_button(id: SharedString, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .border_1()
        .border_color(theme::section_border())
        .rounded(px(4.))
        .bg(theme::control_bg())
        .hover(|d| d.bg(theme::control_hover_bg()))
        .text_color(theme::text_normal())
        .cursor_pointer()
        .child(label)
}

impl MdView {
    /// A video's slot: asked for, refused, or fetched and played or not.
    pub(super) fn load_video(&mut self, slot: u32, source: ImageSource, consent: bool, cx: &mut Context<Self>) {
        let url = match source {
            ImageSource::Remote { host, .. } if !consent => return self.set_slot(slot, SlotState::Ask { host }, cx),
            ImageSource::Remote { url, .. } | ImageSource::Forge { url } => url,
            _ => {
                let why = "Not loaded: GitVolt plays videos from the forge only".to_string();
                return self.set_slot(slot, SlotState::Broken { why }, cx);
            }
        };
        let (repo, api, rt, generation) = {
            let st = self.state.borrow();
            (st.opts.ctx.repo(), st.api.clone(), st.rt.clone(), st.generation)
        };
        let key: Key = (repo, consent, url.clone());
        let job = rt.spawn(async move {
            let fetched = match kept(&key) {
                Some(v) => Ok(Fetched::Video(v)),
                None => {
                    let mut v = api
                        .dispatch(Request::ForgeVideo { repo, url, user_allowed: consent })
                        .await
                        .map_err(|e| e.message)?;
                    match v["kind"].as_str() {
                        Some("found") => {
                            let (mime, b64) = (v["mime"].as_str().unwrap_or_default().to_string(), v["base64"].take());
                            let made = tokio::task::spawn_blocking(move || {
                                use base64::Engine;
                                let bytes = base64::engine::general_purpose::STANDARD
                                    .decode(b64.as_str().unwrap_or_default())
                                    .map_err(|_| "the video didn't load".to_string())?;
                                Ok::<_, String>(VideoBytes { codec: video_codec(&bytes), bytes: Arc::new(bytes), mime })
                            })
                            .await
                            .map_err(|e| e.to_string())??;
                            let made = Arc::new(made);
                            keep(key, made.clone());
                            Ok(Fetched::Video(made))
                        }
                        Some("ask") => Ok(Fetched::Ask(v["host"].as_str().unwrap_or_default().to_string())),
                        Some("expired") => Err("its link expired".to_string()),
                        _ => Err(v["reason"].as_str().unwrap_or("not found").to_string()),
                    }
                }
            };
            // Whether libmpv is here is asked of a worker the first time: not on the UI thread.
            let library = matches!(fetched, Ok(Fetched::Video(_)))
                && tokio::task::spawn_blocking(mpv::look).await.unwrap_or(false);
            Ok::<_, String>((fetched, library))
        });
        cx.spawn(async move |this, cx| {
            let (fetched, library) = match job.await {
                Ok(Ok((fetched, library))) => (fetched, library),
                Ok(Err(e)) => (Err(e), false),
                Err(e) => (Err(e.to_string()), false),
            };
            this.update(cx, |this, cx| {
                if this.state.borrow().generation != generation {
                    return;
                }
                let state = match (next(&fetched, library), fetched) {
                    (Next::Play, Ok(Fetched::Video(video))) => return this.start_video(slot, video, cx),
                    (Next::Unplayable { note, missing }, Ok(Fetched::Video(video))) => {
                        SlotState::Unplayable { note, missing, bytes: video }
                    }
                    (Next::Ask { host }, _) => SlotState::Ask { host },
                    (Next::Broken { why }, _) => SlotState::Broken { why },
                    _ => return,
                };
                this.set_slot(slot, state, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Its player, paused on its first frame; a change in it redraws.
    fn start_video(&mut self, slot: u32, fetched: Arc<VideoBytes>, cx: &mut Context<Self>) {
        let (video, mut changes) = Video::new(fetched.bytes.clone());
        let state = SlotState::Video { video: Arc::new(video), key: video_key(), sized: false, bytes: fetched };
        self.set_slot(slot, state, cx);
        cx.spawn(async move |this, cx| {
            while changes.next().await {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Before a render: a video that's learnt its size takes its room, one mpv couldn't play says so, and one that
    /// waited for libmpv plays once it's here (`GitVolt::videos_on_focus` looks for it again).
    pub(super) fn settle_videos(&mut self, cx: &mut Context<Self>) {
        let mut change: Vec<(u32, Option<SlotState>)> = Vec::new();
        let mut start = Vec::new();
        {
            let st = self.state.borrow();
            let Some(d) = st.doc.as_ref() else { return };
            let mut retired = st.retired.borrow_mut();
            for (i, s) in d.slots.iter().enumerate() {
                match &s.state {
                    SlotState::Video { video, bytes, sized, .. } => {
                        retired.extend(video.take_retired());
                        let fs = video.state();
                        if fs.failed.is_some() {
                            retired.extend(video.frame());
                            let note = failed_note(bytes);
                            change.push((
                                i as u32,
                                Some(SlotState::Unplayable { note, missing: false, bytes: bytes.clone() }),
                            ));
                        } else if fs.size.is_some() && !sized {
                            change.push((i as u32, None));
                        }
                    }
                    SlotState::Unplayable { missing: true, bytes, .. } if mpv::found() => {
                        start.push((i as u32, bytes.clone()))
                    }
                    _ => {}
                }
            }
        }
        for (slot, state) in change {
            match state {
                Some(state) => self.set_slot(slot, state, cx),
                None => {
                    let mut st = self.state.borrow_mut();
                    if let Some(SlotState::Video { sized, .. }) =
                        st.doc.as_mut().and_then(|d| d.slots.get_mut(slot as usize)).map(|s| &mut s.state)
                    {
                        *sized = true;
                    }
                    drop(st);
                    self.relayout_slot(slot);
                }
            }
        }
        for (slot, video) in start {
            self.start_video(slot, video, cx);
        }
    }

    /// Space or Enter on a video: its video plays or pauses; one that can't play here opens in the system's player.
    pub(super) fn activate_video(&mut self, slot: u32, cx: &mut Context<Self>) -> bool {
        let st = self.state.borrow();
        let Some(s) = st.doc.as_ref().and_then(|d| d.slots.get(slot as usize)) else { return false };
        match &s.state {
            SlotState::Video { video, .. } => {
                let fs = video.state();
                video.send(if fs.paused || fs.ended { mpv::Cmd::Play } else { mpv::Cmd::Pause });
                drop(st);
                cx.notify();
                true
            }
            SlotState::Unplayable { .. } => {
                drop(st);
                self.open_video_in_app(slot, cx);
                true
            }
            _ => false,
        }
    }

    pub(super) fn slot_url(&self, slot: u32) -> Option<String> {
        let st = self.state.borrow();
        match &st.doc.as_ref()?.slots.get(slot as usize)?.source {
            ImageSource::Forge { url } | ImageSource::Remote { url, .. } => Some(url.clone()),
            _ => None,
        }
    }

    /// Open with default app: the core fetches it again (its cache has it) and opens a copy (`forgeOpenVideo`).
    fn open_video_in_app(&mut self, slot: u32, cx: &mut Context<Self>) {
        let Some(url) = self.slot_url(slot) else { return };
        let (repo, api, rt, allowed) = {
            let st = self.state.borrow();
            let allowed = super::consented(&url);
            (st.opts.ctx.repo(), st.api.clone(), st.rt.clone(), allowed)
        };
        let job =
            rt.spawn(async move { api.dispatch(Request::ForgeOpenVideo { repo, url, user_allowed: allowed }).await });
        cx.spawn(async move |_, cx| {
            if let Ok(Err(e)) = job.await {
                cx.update(|cx| {
                    crate::ui::toast::show_with(
                        e.message,
                        crate::ui::toast::Options { error: true, ..Default::default() },
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    /// What's laid over each video's box: its player, or what can be done with it.
    pub(super) fn videos(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let at = self.state.borrow().video_boxes();
        self.state.borrow_mut().videos_at = at.clone();
        let st = self.state.borrow();
        let Some(d) = st.doc.as_ref() else { return Vec::new() };
        let mut out = Vec::new();
        for &(slot, x, y, w, h) in &at {
            let Some(s) = d.slots.get(slot as usize) else { continue };
            let el = match &s.state {
                // Its box, the picture made larger or smaller to fit it (`object-fit: contain`).
                SlotState::Video { video, key, .. } => {
                    let Some((nw, nh)) = video.state().size.filter(|s| s.0 > 0 && s.1 > 0) else { continue };
                    let scale = (w / nw as f32).min(h / nh as f32);
                    player_at(*key, video, (nw as f32 * scale, nh as f32 * scale))
                }
                SlotState::Unplayable { note, missing, .. } => {
                    let url = match &s.source {
                        ImageSource::Forge { url } | ImageSource::Remote { url, .. } => url.clone(),
                        _ => continue,
                    };
                    // Tab's stops are the body's own: the one it's on wears the ring.
                    let ring = |f: Focus| (st.focused == Some(f)).then(|| crate::ui::controls::key_ring(4.));
                    let browser = load_button(format!("md-video-browser-{slot}").into(), "Open in browser")
                        .children(ring(Focus::Browser(slot)))
                        .on_click(cx.listener(move |this, _, _, cx| this.open_external(url.clone(), cx)));
                    let app = load_button(format!("md-video-app-{slot}").into(), "Open with default app")
                        .children(ring(Focus::Image(slot)))
                        .on_click(cx.listener(move |this, _, _, cx| this.open_video_in_app(slot, cx)));
                    let advice = match st.focused {
                        Some(Focus::Advice(s, a)) if s == slot => Some(a),
                        _ => None,
                    };
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .px(px(8.))
                        .py(px(4.))
                        .text_size(px(11.))
                        .text_center()
                        .text_color(theme::text_secondary())
                        .child(note.clone())
                        .child(div().flex().flex_wrap().justify_center().gap(px(6.)).child(browser).child(app))
                        .when(*missing, |d| {
                            d.child(crate::media::install::advice_line(format!("md-libmpv-{slot}").into(), advice))
                        })
                        .into_any_element()
                }
                _ => continue,
            };
            out.push(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w))
                    .h(px(h))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(matches!(s.state, SlotState::Video { .. }), |d| d.bg(theme::app_bg()))
                    .occlude()
                    // Its presses are its own: no selection starts under it.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    // Anchored, so a script can press it (`clickon md-video-<slot>`).
                    .child(crate::ui::anchor(format!("md-video-{slot}"), el))
                    .into_any_element(),
            );
        }
        out
    }
}

impl MdState {
    /// Each video's box that something's laid over, as laid out now, from the element's top-left: its slot, left, top,
    /// width and height. A table's cells scroll and clip on their own: a video in one isn't reached.
    pub(super) fn video_boxes(&self) -> Vec<(u32, f32, f32, f32, f32)> {
        let Some(d) = self.doc.as_ref() else { return Vec::new() };
        let over = |slot: u32| {
            d.slots
                .get(slot as usize)
                .is_some_and(|s| matches!(s.state, SlotState::Unplayable { .. } | SlotState::Video { sized: true, .. }))
        };
        if !d.slots.iter().enumerate().any(|(i, _)| over(i as u32)) {
            return Vec::new();
        }
        fn find(
            node: &BoxNode,
            laid: &Laid,
            x: f32,
            y: f32,
            over: &dyn Fn(u32) -> bool,
            out: &mut Vec<(u32, f32, f32, f32, f32)>,
        ) {
            match (&node.kind, &laid.kind) {
                (BoxKind::Inline(ib), LaidKind::Inline(l)) => {
                    let (x0, y0) = (x + node.padding.left + node.border.left, y + node.padding.top + node.border.top);
                    for line in &l.lines {
                        for f in &line.frags {
                            if let Some(Item::Image { slot, .. }) = ib.items.get(f.item as usize)
                                && over(*slot)
                            {
                                out.push((*slot, x0 + line.x + f.x, y0 + line.y + line.baseline - f.above, f.w, f.h));
                            }
                        }
                    }
                }
                (BoxKind::Flow(kids), LaidKind::Flow(p)) | (BoxKind::Columns { cols: kids, .. }, LaidKind::Flow(p)) => {
                    for (k, pl) in kids.iter().zip(p) {
                        find(k, &pl.laid, x + pl.x, y + pl.y, over, out);
                    }
                }
                (BoxKind::Details { summary, body, open }, LaidKind::Flow(p)) => {
                    let list: Vec<&BoxNode> =
                        if *open { std::iter::once(&**summary).chain(body.iter()).collect() } else { vec![&**summary] };
                    for (k, pl) in list.into_iter().zip(p) {
                        find(k, &pl.laid, x + pl.x, y + pl.y, over, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        let (left, _) = self.column(self.bounds.size.width.as_f32());
        let top = self.pad_top() - self.scroll;
        for (i, node) in d.built.tops.iter().enumerate() {
            if let (Some(laid), Some(at)) = (d.tops.get(i).and_then(|t| t.laid.as_ref()), d.offsets.get(i)) {
                find(node, laid, left, top + at, &over, &mut out);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn video(mime: &str, codec: Option<&'static str>) -> Arc<VideoBytes> {
        Arc::new(VideoBytes { bytes: Arc::new(vec![0; 8]), mime: mime.into(), codec })
    }

    #[test]
    fn a_fetched_video_plays_here_with_libmpv_and_says_why_not_without() {
        let webm = Ok(Fetched::Video(video("video/webm", Some("VP9"))));
        assert_eq!(next(&webm, true), Next::Play);
        assert_eq!(
            next(&webm, false),
            Next::Unplayable { note: "Video (VP9) plays in your system's player".into(), missing: true }
        );
        let mp4 = Ok(Fetched::Video(video("video/mp4", Some("H.264"))));
        assert_eq!(
            next(&mp4, false),
            Next::Unplayable { note: "This video's format (H.264) can't play here".into(), missing: true }
        );
        assert_eq!(
            next(&Ok(Fetched::Ask("cdn.example.org".into())), true),
            Next::Ask { host: "cdn.example.org".into() }
        );
        assert_eq!(
            next(&Err("its link expired".into()), true),
            Next::Broken { why: "Couldn't load: its link expired".into() }
        );
        assert_eq!(failed_note(&video("video/quicktime", None)), "This video's format (QuickTime) can't play here");
    }

    #[test]
    fn a_video_takes_its_own_size_its_width_and_no_more_than_480_high() {
        assert_eq!(video_size((64, 48), None), (64., 48.));
        assert_eq!(video_size((640, 360), Some(320.)), (320., 180.));
        assert_eq!(video_size((1920, 1080), None), (480. * 16. / 9., 480.));
        assert_eq!(video_size((0, 48), None), (0., 0.));
    }

    #[test]
    fn the_session_keeps_the_last_few_videos() {
        let key = |n: usize| (7_u32, false, format!("https://gitlab.example.com/uploads/k{n}/clip.webm"));
        for n in 0..=KEPT {
            keep(key(n), video("video/webm", None));
        }
        assert!(kept(&key(0)).is_none(), "the oldest went");
        assert!(kept(&key(KEPT)).is_some() && kept(&key(1)).is_some());
        assert!(kept(&(7, true, key(1).2)).is_none(), "allowed or not are two");
    }
}

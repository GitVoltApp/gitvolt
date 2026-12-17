//! Images: fetched off the UI thread from the web, the repository or a data URL, shrunk to their box, and slotted in.

use super::{MdView, SlotState};
use crate::md::links::ImageSource;
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;

/// Hosts whose image addresses carry a signature that changes each time the body is fetched.
const SIGNED_IMAGE_HOSTS: [&str; 1] = ["private-user-images.githubusercontent.com"];
const SHOWN_KEPT: usize = 100;

/// A signed image's identity, its picture and its size.
type ShownSigned = (String, Arc<RenderImage>, f32, f32);

thread_local! {
    /// Signed images shown this session, by identity: a body drawn again with fresh signatures shows them at once while
    /// their new addresses load (web: `shownSigned`).
    static SHOWN_SIGNED: RefCell<VecDeque<ShownSigned>> = RefCell::default();
}

/// A GitHub signed attachment's address less its query (a poll re-signs it: the image is the same) (web: `imageIdentity`).
fn signed_identity(source: &ImageSource) -> Option<String> {
    let (ImageSource::Forge { url } | ImageSource::Remote { url, .. }) = source else { return None };
    let rest = url.get(..8).filter(|s| s.eq_ignore_ascii_case("https://")).map(|_| &url[8..])?;
    let at = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    let host = at.split('/').next()?.to_ascii_lowercase();
    SIGNED_IMAGE_HOSTS.contains(&host.as_str()).then(|| format!("https://{host}{}", &at[host.len()..]))
}

/// The picture a slot's signed image showed before, to show while its new address loads.
pub(super) fn shown_before(source: &ImageSource) -> Option<SlotState> {
    let id = signed_identity(source)?;
    SHOWN_SIGNED.with(|s| {
        s.borrow().iter().find(|e| e.0 == id).map(|e| SlotState::Shown {
            image: e.1.clone(),
            w: e.2,
            h: e.3,
            thumb: None,
        })
    })
}

fn remember_shown(id: String, image: Arc<RenderImage>, w: f32, h: f32) {
    SHOWN_SIGNED.with(|s| {
        let mut s = s.borrow_mut();
        s.retain(|e| e.0 != id);
        s.push_back((id, image, w, h));
        if s.len() > SHOWN_KEPT {
            s.pop_front();
        }
    });
}

/// A copy's width for a box `device` pixels wide: no wider than the picture.
fn thumb_width(image: &RenderImage, device: f32) -> u32 {
    (device.ceil() as u32).clamp(1, crate::bordered::picture_size(image).0.max(1))
}

impl MdView {
    pub(super) fn load_images(&mut self, cx: &mut Context<Self>) {
        let wanted: Vec<u32> = std::mem::take(&mut self.state.borrow_mut().pending_load);
        for slot in wanted {
            self.load_image(slot, false, cx);
        }
    }

    /// Every picture's copy again, for a new width or scale.
    pub(super) fn shrink_images(&mut self, cx: &mut Context<Self>) {
        let n = self.state.borrow().doc.as_ref().map_or(0, |d| d.slots.len());
        for slot in 0..n as u32 {
            self.shrink_image(slot, cx);
        }
    }

    /// A picture much larger than its column is drawn from a copy at the column's size, in device pixels: the GPU's
    /// sampling alone leaves a moiré where Chromium's is smooth. Made again when the column or the scale changes.
    pub(super) fn shrink_image(&mut self, slot: u32, cx: &mut Context<Self>) {
        let (image, want, rt, generation) = {
            let mut st = self.state.borrow_mut();
            let (scale, retired) = (st.scale, st.retired.clone());
            let Some(d) = st.doc.as_mut() else { return };
            let width = d.width;
            let Some(SlotState::Shown { image, w, thumb, .. }) = d.slots.get_mut(slot as usize).map(|s| &mut s.state)
            else {
                return;
            };
            if width <= 0. {
                return;
            }
            if *w < width * scale * 1.25 {
                retired.borrow_mut().extend(thumb.take());
                return;
            }
            let want = thumb_width(image, width * scale);
            if thumb.as_ref().is_some_and(|t| crate::bordered::picture_size(t).0 == want) {
                return;
            }
            (image.clone(), want, st.rt.clone(), st.generation)
        };
        let job = rt.spawn_blocking(move || {
            let rgba = crate::bordered::picture(&image)?;
            let (w, h) = rgba.dimensions();
            let th = ((h as f32 * want as f32 / w as f32).round() as u32).max(1);
            // Its bytes are BGRA already: a resize doesn't mind.
            let small = image::imageops::resize(&rgba, want, th, image::imageops::FilterType::Triangle);
            Some(Arc::new(crate::bordered::from_bgra(&small)))
        });
        cx.spawn(async move |this, cx| {
            let Ok(Some(made)) = job.await else { return };
            this.update(cx, |this, cx| {
                let mut st = this.state.borrow_mut();
                let (scale, retired) = (st.scale, st.retired.clone());
                let generation_now = st.generation;
                let Some(d) = st.doc.as_mut() else { return };
                let width = d.width;
                // A copy for a width that's gone by the time it's made (the window still being resized) isn't kept.
                let fits = |image: &Arc<RenderImage>| {
                    generation_now == generation && thumb_width(image, width * scale) == want
                };
                match d.slots.get_mut(slot as usize).map(|s| &mut s.state) {
                    Some(SlotState::Shown { image, thumb, .. }) if fits(image) => {
                        retired.borrow_mut().extend(thumb.replace(made));
                    }
                    _ => retired.borrow_mut().push(made),
                }
                drop(st);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn set_slot(&mut self, slot: u32, state: SlotState, cx: &mut Context<Self>) {
        let shown = matches!(state, SlotState::Shown { .. });
        self.set_slot_state(slot, state, cx);
        if shown {
            self.shrink_image(slot, cx);
        }
    }

    fn set_slot_state(&mut self, slot: u32, state: SlotState, cx: &mut Context<Self>) {
        {
            let mut st = self.state.borrow_mut();
            let Some(s) = st.doc.as_mut().and_then(|d| d.slots.get_mut(slot as usize)) else { return };
            let was = std::mem::replace(&mut s.state, state);
            if let SlotState::Video { video, .. } = was {
                let mut retired = st.retired.borrow_mut();
                retired.extend(video.frame());
                retired.extend(video.take_retired());
            }
        }
        self.relayout_slot(slot);
        cx.notify();
    }

    /// Its block is laid out again, for the slot's new size.
    pub(super) fn relayout_slot(&mut self, slot: u32) {
        let mut st = self.state.borrow_mut();
        let Some(d) = st.doc.as_mut() else { return };
        let Some(top) = d.slots.get(slot as usize).map(|s| s.top) else { return };
        if let Some(t) = d.tops.get_mut(top) {
            t.laid = None;
            if t.measured {
                t.measured = false;
                d.measured -= 1;
            }
        }
    }

    pub(super) fn load_image(&mut self, slot: u32, consent: bool, cx: &mut Context<Self>) {
        let (source, video, repo, api, rt, worktree, generation) = {
            let st = self.state.borrow();
            let Some(s) = st.doc.as_ref().and_then(|d| d.slots.get(slot as usize)) else { return };
            (
                s.source.clone(),
                s.src.video,
                st.opts.ctx.repo(),
                st.api.clone(),
                st.rt.clone(),
                st.opts.worktree.clone(),
                st.generation,
            )
        };
        let consent = consent
            || matches!(&source, ImageSource::Remote { url, .. } | ImageSource::Forge { url } if super::consented(url));
        if video {
            return self.load_video(slot, source, consent, cx);
        }
        match source {
            ImageSource::None => self.set_slot(
                slot,
                SlotState::Broken { why: "Not loaded: GitVolt doesn't load images from this address".into() },
                cx,
            ),
            ImageSource::Remote { host, .. } if !consent => self.set_slot(slot, SlotState::Ask { host }, cx),
            ImageSource::Data { url } => {
                let job = rt.spawn_blocking(move || {
                    let b64 =
                        url.split_once(',').map(|x| x.1).unwrap_or_default().split_whitespace().collect::<String>();
                    crate::diff::image::decode_raster_base64(&b64)
                });
                self.finish_image(slot, generation, job, cx);
            }
            ImageSource::Repo { path, commit } => {
                let svg = crate::svg::Svg;
                let side = if commit == "worktree" {
                    serde_json::json!({ "kind": "worktree", "worktree": worktree })
                } else {
                    serde_json::json!({ "kind": "atCommit", "commit": commit })
                };
                let job = rt.spawn(async move {
                    let (Ok(old), Ok(new)) =
                        (serde_json::from_value(serde_json::json!({ "kind": "absent" })), serde_json::from_value(side))
                    else {
                        return Err("the repository isn't available here".to_string());
                    };
                    let c = crate::diff::read_contents(&api, repo, path.clone(), old, new, false, None, false)
                        .await
                        .map_err(|e| e.message)?;
                    if let Some(size) = c.held {
                        return Err(format!(
                            "{} on the remote machine: open the file to load it",
                            crate::format::format_bytes(Some(size))
                        ));
                    }
                    let known = c.v["image"].as_bool() == Some(true) || path.to_ascii_lowercase().ends_with(".svg");
                    if !known || c.v["tooLarge"].as_bool() == Some(true) {
                        return Err("not found in the repository".to_string());
                    }
                    tokio::task::spawn_blocking(move || {
                        match crate::diff::image::decode_side(&c.v["new"], c.new.as_deref().map(Vec::as_slice), &svg) {
                            crate::diff::image::Side::Image { decoded, .. } => Ok(decoded),
                            crate::diff::image::Side::None => Err("not found in the repository".to_string()),
                            crate::diff::image::Side::Failed { .. } => Err("the image didn't decode".to_string()),
                        }
                    })
                    .await
                    .map_err(|e| e.to_string())?
                });
                cx.spawn(async move |this, cx| {
                    let result = job.await;
                    this.update(cx, |this, cx| {
                        if this.state.borrow().generation != generation {
                            return;
                        }
                        let state = match result {
                            Ok(Ok(d)) => SlotState::Shown { image: d.image.clone(), w: d.w, h: d.h, thumb: None },
                            Ok(Err(why)) => SlotState::Broken { why: format!("Couldn't load: {why}") },
                            Err(e) => SlotState::Broken { why: format!("Couldn't load: {e}") },
                        };
                        this.set_slot(slot, state, cx);
                    })
                    .ok();
                })
                .detach();
            }
            ImageSource::Forge { url } | ImageSource::Remote { url, .. } => {
                let id = signed_identity(&ImageSource::Forge { url: url.clone() });
                let job = rt.spawn(async move {
                    let v = api
                        .dispatch(Request::ForgeImage { repo, url, user_allowed: consent })
                        .await
                        .map_err(|e| e.message)?;
                    match v["kind"].as_str() {
                        Some("found") => {
                            let b64 = v["base64"].as_str().unwrap_or_default().to_string();
                            tokio::task::spawn_blocking(move || {
                                crate::diff::image::decode_raster_base64(&b64)
                                    .map(Ok)
                                    .unwrap_or(Err("the image didn't decode".to_string()))
                            })
                            .await
                            .map_err(|e| e.to_string())?
                            .map(FetchedImage::Image)
                        }
                        Some("ask") => Ok(FetchedImage::Ask(v["host"].as_str().unwrap_or_default().to_string())),
                        Some("expired") => Ok(FetchedImage::Expired),
                        _ => Err(v["reason"].as_str().unwrap_or("not found").to_string()),
                    }
                });
                cx.spawn(async move |this, cx| {
                    let result = job.await;
                    this.update(cx, |this, cx| {
                        let st = this.state.borrow();
                        if st.generation != generation {
                            return;
                        }
                        // The same picture already shows (a re-signed address): it stays unless the new one is in.
                        let showing = id.is_some()
                            && st
                                .doc
                                .as_ref()
                                .and_then(|d| d.slots.get(slot as usize))
                                .is_some_and(|s| matches!(s.state, SlotState::Shown { .. }));
                        drop(st);
                        let state = match result {
                            Ok(Ok(FetchedImage::Image(d))) => {
                                if let Some(id) = id {
                                    remember_shown(id, d.image.clone(), d.w, d.h);
                                }
                                SlotState::Shown { w: d.w, h: d.h, image: d.image, thumb: None }
                            }
                            Ok(Ok(FetchedImage::Ask(host))) => SlotState::Ask { host },
                            _ if showing => return,
                            Ok(Ok(FetchedImage::Expired)) => {
                                cx.emit(super::MdEvent::ImageExpired);
                                SlotState::Broken { why: "Couldn't load: its link expired".into() }
                            }
                            Ok(Err(why)) => SlotState::Broken { why: format!("Couldn't load: {why}") },
                            Err(e) => SlotState::Broken { why: format!("Couldn't load: {e}") },
                        };
                        this.set_slot(slot, state, cx);
                    })
                    .ok();
                })
                .detach();
            }
        }
    }

    fn finish_image(
        &mut self,
        slot: u32,
        generation: u64,
        job: tokio::task::JoinHandle<Option<crate::diff::image::Decoded>>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = job.await.ok().flatten();
            this.update(cx, |this, cx| {
                if this.state.borrow().generation != generation {
                    return;
                }
                let state = match result {
                    Some(d) => SlotState::Shown { w: d.w, h: d.h, image: d.image, thumb: None },
                    None => SlotState::Broken { why: "Couldn't load: the image didn't decode".into() },
                };
                this.set_slot(slot, state, cx);
            })
            .ok();
        })
        .detach();
    }
}

enum FetchedImage {
    Image(crate::diff::image::Decoded),
    Ask(String),
    Expired,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_signed_attachment_is_the_same_image_whatever_its_signature() {
        let forge = |url: &str| ImageSource::Forge { url: url.into() };
        assert_eq!(
            signed_identity(&forge("https://private-user-images.githubusercontent.com/1/2-ab.png?jwt=a")).as_deref(),
            Some("https://private-user-images.githubusercontent.com/1/2-ab.png")
        );
        assert_eq!(signed_identity(&forge("https://gitlab.example.com/uploads/a.png?x=1")), None);
        assert_eq!(signed_identity(&forge("http://private-user-images.githubusercontent.com/1.png")), None);
    }
}

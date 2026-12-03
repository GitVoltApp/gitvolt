//! Images: fetched off the UI thread from the web, the repository or a data URL, shrunk to their box, and slotted in.

use super::{MdView, SlotState};
use crate::md::links::ImageSource;
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use std::sync::Arc;

impl MdView {
    pub(super) fn load_images(&mut self, cx: &mut Context<Self>) {
        let wanted: Vec<u32> = std::mem::take(&mut self.state.borrow_mut().pending_load);
        for slot in wanted {
            self.load_image(slot, false, cx);
        }
    }

    /// A picture much larger than its column is drawn from a copy at the column's size: the GPU's sampling alone leaves
    /// a moiré where Chromium's is smooth.
    pub(super) fn shrink_image(&mut self, slot: u32, cx: &mut Context<Self>) {
        let (image, want, rt, generation) = {
            let st = self.state.borrow();
            let Some(d) = st.doc.as_ref() else { return };
            let Some(SlotState::Shown { image, w, thumb: None, .. }) = d.slots.get(slot as usize).map(|s| &s.state)
            else {
                return;
            };
            if *w < d.width * 1.25 || d.width <= 0. {
                return;
            }
            (image.clone(), d.width, st.rt.clone(), st.generation)
        };
        let job = rt.spawn_blocking(move || {
            let s = image.size(0);
            let (w, h) = (s.width.0 as u32, s.height.0 as u32);
            let rgba = image::RgbaImage::from_raw(w, h, image.as_bytes(0)?.to_vec())?;
            let tw = (want.ceil() as u32).clamp(1, w);
            let th = ((h as f32 * tw as f32 / w as f32).round() as u32).max(1);
            // Its bytes are BGRA already: a resize doesn't mind.
            let small = image::imageops::resize(&rgba, tw, th, image::imageops::FilterType::Triangle);
            Some(Arc::new(RenderImage::new(vec![image::Frame::new(small)])))
        });
        cx.spawn(async move |this, cx| {
            let Ok(Some(made)) = job.await else { return };
            this.update(cx, |this, cx| {
                let mut st = this.state.borrow_mut();
                if st.generation != generation {
                    return;
                }
                if let Some(SlotState::Shown { thumb, .. }) =
                    st.doc.as_mut().and_then(|d| d.slots.get_mut(slot as usize)).map(|s| &mut s.state)
                {
                    *thumb = Some(made);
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
            || matches!(&source, ImageSource::Remote { url, .. } | ImageSource::Forge { url } if self.state.borrow().consented.contains(url));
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
                    let c = crate::diff::read_contents(&api, repo, path.clone(), old, new, false, None)
                        .await
                        .map_err(|e| e.message)?;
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
                        Some("expired") => Err("its link expired".to_string()),
                        _ => Err(v["reason"].as_str().unwrap_or("not found").to_string()),
                    }
                });
                cx.spawn(async move |this, cx| {
                    let result = job.await;
                    this.update(cx, |this, cx| {
                        if this.state.borrow().generation != generation {
                            return;
                        }
                        let state = match result {
                            Ok(Ok(FetchedImage::Image(d))) => {
                                SlotState::Shown { w: d.w, h: d.h, image: d.image, thumb: None }
                            }
                            Ok(Ok(FetchedImage::Ask(host))) => SlotState::Ask { host },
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
}

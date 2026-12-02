//! Mermaid diagrams: drawn off the UI thread, shown in their slot, and opened full size.

use super::focus::{contains_id, set_kids};
use super::{MdView, SlotState};
use crate::md::links::ImageSource;
use crate::theme;
use gpui::prelude::*;
use gpui::*;

impl MdView {
    /// The document's diagrams, in turn, each by what's cached of it or the worker; the next starts when one's done.
    pub(super) fn draw_mermaid(&mut self, index: usize, cx: &mut Context<Self>) {
        if cfg!(test) || index >= crate::md::mermaid::MAX_DIAGRAMS {
            return;
        }
        let dark = !theme::applied().light;
        let (source, width, generation, rt, diagrams, cached) = {
            let st = self.state.borrow();
            let Some(d) = st.doc.as_ref() else { return };
            let Some(m) = d.built.mermaids.get(index) else { return };
            let key = (m.source.clone(), dark);
            (m.source.clone(), d.width, st.generation, st.rt.clone(), st.diagrams.clone(), st.drawn.get(&key).cloned())
        };
        if let Some(done) = cached {
            self.show_mermaid(index, done, cx);
            return self.draw_mermaid(index + 1, cx);
        }
        // The column's width isn't known until the first layout: its paint asks again.
        if width <= 0. {
            self.state.borrow_mut().mermaid_waits = true;
            return;
        }
        let svg = cx.svg_renderer();
        let key = (source.clone(), dark);
        let job = rt.spawn_blocking(move || diagrams.draw(&source, dark, width, &svg));
        cx.spawn(async move |this, cx| {
            let result = job.await.unwrap_or_else(|e| Err(e.to_string()));
            this.update(cx, |this, cx| {
                if this.state.borrow().generation != generation {
                    return;
                }
                this.state.borrow_mut().drawn.insert(key, result.clone());
                this.show_mermaid(index, result, cx);
                this.draw_mermaid(index + 1, cx);
            })
            .ok();
        })
        .detach();
    }

    fn show_mermaid(
        &mut self,
        index: usize,
        result: Result<crate::md::mermaid::Drawn, String>,
        cx: &mut Context<Self>,
    ) {
        let mut st = self.state.borrow_mut();
        let Some(d) = st.doc.as_mut() else { return };
        let Some(m) = d.built.mermaids.get(index).cloned() else { return };
        let Some(i) = d.built.tops.iter().position(|t| contains_id(t, m.id)) else { return };
        let (kids, state) = match result {
            Ok(done) => (vec![m.drawn], SlotState::Shown { image: done.image, w: done.w, h: done.h, thumb: None }),
            Err(why) => {
                let mut note = m.drawn;
                note.margin.top = 4.;
                let why = why.split('\n').next().unwrap_or_default().chars().take(200).collect::<String>();
                (vec![m.code, note], SlotState::Broken { why })
            }
        };
        let shown = matches!(state, SlotState::Shown { .. });
        set_kids(&mut d.built.tops[i], m.id, kids);
        if let Some(s) = d.slots.get_mut(m.slot as usize) {
            s.state = state;
            s.asked = true;
            s.top = i;
        }
        d.tops[i].laid = None;
        if d.tops[i].measured {
            d.tops[i].measured = false;
            d.measured -= 1;
        }
        drop(st);
        if shown {
            self.shrink_image(m.slot, cx);
        }
        cx.notify();
    }

    pub(super) fn open_slot(&mut self, slot: u32, modifiers: Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        let item = {
            let st = self.state.borrow();
            let Some(s) = st.doc.as_ref().and_then(|d| d.slots.get(slot as usize)).filter(|s| !s.src.mermaid) else {
                return;
            };
            let SlotState::Shown { image, w, h, .. } = &s.state else { return };
            let browser_url = match &s.source {
                ImageSource::Forge { url } | ImageSource::Remote { url, .. } => Some(url.clone()),
                _ => None,
            };
            crate::lightbox::Item {
                image: image.clone(),
                w: *w,
                h: *h,
                browser_url,
                api: st.api.clone(),
                rt: st.rt.clone(),
            }
        };
        if modifiers.control || modifiers.platform {
            if let Some(url) = item.browser_url {
                self.open_external(url, cx);
            }
            return;
        }
        crate::lightbox::open(item, window, cx);
    }
}

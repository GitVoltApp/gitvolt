//! Laying out what's near the view: adopting a prepared body, the column, and the chunks laid out as the view moves.

use super::focus::{slots_of, walk_focus};
use super::{
    BAR, Doc, Focus, KEPT_GLYPHS, MEASURE_SLICE_MS, MdState, PANE_PAD_TOP, Slot, SlotState, Top, WinShaper, estimate,
};
use crate::md::boxes::{BoxKind, BoxNode, Built, LinkSrc};
use crate::md::layout::layout_box;
use crate::md::layout::{Laid, LaidKind};
use crate::md::links::{LinkTarget, MdContext, resolve_image, target_of_href, target_of_reference};
use gpui::*;
use std::collections::HashMap;
use std::rc::Rc;

/// A block with a change in it, or holding one (`collect_marks`).
fn marked(node: &BoxNode) -> bool {
    node.mark.is_some()
        || match &node.kind {
            BoxKind::Flow(kids) | BoxKind::Columns { cols: kids, .. } => kids.iter().any(marked),
            BoxKind::Details { summary, body, open } => marked(summary) || (*open && body.iter().any(marked)),
            BoxKind::Table(t) => t.rows.iter().any(|r| r.mark.is_some()),
            _ => false,
        }
}

impl MdState {
    pub(super) fn link_env_side(&self, old_side: bool) -> &MdContext {
        if old_side { self.opts.old_ctx.as_ref().unwrap_or(&self.opts.ctx) } else { &self.opts.ctx }
    }

    pub(super) fn adopt(&mut self, built: Built) {
        let env = self.opts.env.clone();
        let targets: Vec<LinkTarget> = built
            .links
            .iter()
            .map(|l| match l {
                LinkSrc::Href { href, old_side, .. } => target_of_href(&env, self.link_env_side(*old_side), href),
                LinkSrc::Ref { node, .. } => target_of_reference(&env, node),
            })
            .collect();
        let mut tops_of = Vec::new();
        for (i, t) in built.tops.iter().enumerate() {
            slots_of(t, i, &mut tops_of);
        }
        let mut slots: Vec<Slot> = built
            .images
            .iter()
            .map(|src| {
                let source = resolve_image(&env, self.link_env_side(src.old_side), &src.src);
                let state = super::images::shown_before(&source).unwrap_or(SlotState::Loading);
                Slot { src: src.clone(), source, state, asked: false, top: 0 }
            })
            .collect();
        for (slot, top) in tops_of {
            if let Some(s) = slots.get_mut(slot as usize) {
                s.top = top;
            }
        }
        let mut focusables = Vec::new();
        for t in &built.tops {
            walk_focus(t, &mut focusables);
        }
        focusables.retain(|(f, _)| {
            !matches!(f, Focus::Link(l) if targets.get(*l as usize) == Some(&LinkTarget::Inert))
                && !matches!(f, Focus::Image(s) if slots.get(*s as usize).is_some_and(|s| s.src.mermaid))
        });
        let tops = built
            .tops
            .iter()
            .map(|_| Top { laid: None, glyphs: 0, h: 0., mt: 0., mb: 0., measured: false, marks: Vec::new() })
            .collect();
        let colours = vec![None; built.codes.len()];
        let first_marked = built.tops.iter().position(marked);
        if let Some(old) = self.doc.as_ref() {
            let mut retired = self.retired.borrow_mut();
            for s in &old.slots {
                if let SlotState::Video { video, .. } = &s.state {
                    retired.extend(video.frame());
                    retired.extend(video.take_retired());
                }
            }
        }
        self.doc = Some(Doc {
            built,
            targets,
            slots,
            tops,
            offsets: Vec::new(),
            width: -1.,
            colours,
            measured: 0,
            focusables,
            first_marked,
        });
        self.selection = None;
        self.hover_link = None;
        self.focused = None;
        self.hscroll.clear();
    }

    pub(super) fn content_h(&self) -> f32 {
        self.doc.as_ref().and_then(|d| d.offsets.last().copied()).unwrap_or(0.)
    }

    /// The column's left and its width, in a pane `w` wide.
    pub(super) fn column(&self, w: f32) -> (f32, f32) {
        if !self.opts.pane {
            return (0., w);
        }
        if let Some((x, _)) = self.opts.inset {
            return (x, (w - 2. * x).max(0.));
        }
        let room = if self.opts.ruled { (w - 24. - 54.).max(0.) } else { (w - 48. - BAR).max(0.) };
        let ch = (self.opts.params.font_px * 0.5).round();
        let measure = match (self.opts.split, self.opts.measure_ch) {
            (true, Some(n)) => 2. * n * ch + 24.,
            (true, None) => 1784.,
            (false, Some(n)) => n * ch,
            (false, None) => 880.,
        };
        let cw = room.min(measure);
        (24. + (room - cw) / 2., cw)
    }

    pub(super) fn pad_top(&self) -> f32 {
        match (self.opts.pane, self.opts.inset) {
            (true, Some((_, y))) => y,
            (true, None) => PANE_PAD_TOP,
            _ => 0.,
        }
    }

    pub(crate) fn max_scroll(&self) -> f32 {
        (self.content_h() + 2. * self.pad_top() - self.view_h).max(0.)
    }

    pub(super) fn top_at(d: &Doc, y: f32) -> usize {
        d.offsets.partition_point(|o| *o <= y).saturating_sub(1).min(d.tops.len().saturating_sub(1))
    }

    /// Where each block lies: the margins between them collapse, as they do in a flow.
    fn reflow(d: &mut Doc) {
        let mut y = 0.;
        let mut pending: f32 = 0.;
        d.offsets.clear();
        let mut first = true;
        for t in &d.tops {
            // An empty block's margins collapse through it.
            if t.h == 0. {
                d.offsets.push(y + pending.max(t.mt));
                pending = pending.max(t.mt).max(t.mb);
                continue;
            }
            y += if first { t.mt.max(pending) } else { pending.max(t.mt) };
            first = false;
            d.offsets.push(y);
            y += t.h;
            pending = t.mb;
        }
        d.offsets.push(y + if d.tops.is_empty() { 0. } else { pending.max(0.) });
    }

    /// Lays out what's near the view, and, up to a slice of time, what isn't yet. `true`: there's more for the next frame.
    pub(super) fn ensure(&mut self, bounds: Bounds<Pixels>, window: &mut Window) -> bool {
        self.bounds = bounds;
        let (_, cw) = self.column(bounds.size.width.as_f32());
        self.view_h = bounds.size.height.as_f32();
        let pane = self.opts.pane;
        let (pad_top, view_h) = (self.pad_top(), self.view_h);
        if self.scale != window.scale_factor() {
            self.scale = window.scale_factor();
            self.reshrink = true;
        }
        if self.held_at.take().is_some_and(|y| (y - self.scroll).abs() > 0.5) {
            self.reveal_first_change = false;
            self.pending_scroll = None;
        }
        let Some(d) = self.doc.as_mut() else { return false };
        // The box's edges snap to device pixels after the layout measured it: within a device pixel it's the width measured,
        // which laying out again would wrap otherwise than the height the box was given.
        let cw = if !pane && d.width > 0. && (cw - d.width).abs() * self.scale < 1. { d.width } else { cw };
        let base = self.font.clone().unwrap_or_else(|| window.text_style().font());
        let stream = std::mem::take(&mut d.built.stream);
        if d.width != cw || self.laid_font.as_ref() != Some(&base) {
            self.laid_font = Some(base.clone());
            self.reshrink |= d.width > 0.;
            d.width = cw;
            d.measured = 0;
            for (t, node) in d.tops.iter_mut().zip(&d.built.tops) {
                t.laid = None;
                t.measured = false;
                t.h = estimate(node, cw, &stream);
                t.mt = node.margin.top;
                t.mb = node.margin.bottom;
            }
            Self::reflow(d);
        }
        let code_font = {
            let mut f = crate::diff::view::mono();
            if !self.opts.params.editor_code {
                f.family = "Noto Sans Mono".into();
            }
            f
        };
        let sys = window.text_system().clone();
        let colours = std::mem::take(&mut d.colours);
        let mut slots = std::mem::take(&mut d.slots);
        let mut shaper = WinShaper {
            sys: &sys,
            base,
            reading: self.opts.reading_font.as_deref(),
            code_font,
            slots: &mut slots,
            colours: &colours,
            wanted: Vec::new(),
            metrics: HashMap::new(),
            font_px: self.opts.params.font_px,
        };
        let mut more = false;
        let measure_one = |i: usize, d: &mut Doc, s: &mut WinShaper| -> f32 {
            let laid = layout_box(&d.built.tops[i], cw, &stream, s);
            #[cfg(test)]
            super::count_work(|w| w.layouts += 1);
            let t = &mut d.tops[i];
            let change = laid.h - t.h;
            if !t.measured {
                d.measured += 1;
            }
            t.h = laid.h;
            t.mt = laid.mt;
            t.mb = laid.mb;
            t.measured = true;
            t.marks.clear();
            MdState::collect_marks(&d.built.tops[i], &laid, 0., &mut t.marks);
            t.glyphs = laid.glyphs();
            t.laid = Some(Rc::new(laid));
            change
        };
        if pane {
            // A diff opening on a change further down: its block first, the view near it, so the reveal below finds it in
            // this frame; what's above comes in later, moving the scroll with it.
            if self.reveal_first_change
                && let Some(i) = d.first_marked.filter(|i| !d.tops[*i].measured)
            {
                measure_one(i, d, &mut shaper);
                Self::reflow(d);
                self.scroll = (d.offsets[i] + pad_top - view_h / 2.).max(0.);
            }
            // What's on screen, at its real height, before it's drawn; a block above that changed moves the rest, and
            // the view moves with it, so nothing on screen jumps.
            for _ in 0..4 {
                let (from, to) = {
                    let top = self.scroll - pad_top;
                    (Self::top_at(d, top - view_h / 4.), Self::top_at(d, top + view_h * 1.25))
                };
                let mut changed = false;
                let anchor_block = Self::top_at(d, self.scroll - pad_top);
                for i in from..=to.min(d.tops.len().saturating_sub(1)) {
                    if d.tops.is_empty() || d.tops[i].laid.is_some() {
                        continue;
                    }
                    let change = measure_one(i, d, &mut shaper);
                    if change != 0. {
                        changed = true;
                        if i < anchor_block {
                            self.scroll += change;
                        }
                    }
                }
                if changed {
                    Self::reflow(d);
                } else {
                    break;
                }
            }
            // Then, a slice of time a frame: a screen above and two below, for a scroll to find laid out; then the
            // rest, so the scrollbar comes true, and kept, so a scroll back lays nothing out again.
            let near = {
                let top = self.scroll - pad_top;
                (Self::top_at(d, top - view_h), Self::top_at(d, top + 2. * view_h))
            };
            let started = std::time::Instant::now();
            let anchor_block = Self::top_at(d, self.scroll - pad_top);
            let mut changed = false;
            let wanted = |t: &Top, i: usize| t.laid.is_none() && (!t.measured || (near.0..=near.1).contains(&i));
            let order = (near.0..=near.1).chain(0..d.tops.len());
            for i in order {
                if started.elapsed().as_millis() >= MEASURE_SLICE_MS {
                    break;
                }
                if i >= d.tops.len() || !wanted(&d.tops[i], i) {
                    continue;
                }
                let change = measure_one(i, d, &mut shaper);
                changed = true;
                if i < anchor_block {
                    self.scroll += change;
                }
            }
            if changed {
                Self::reflow(d);
            }
            more = d.tops.iter().enumerate().any(|(i, t)| wanted(t, i));
            Self::keep_within(d, near);
        } else {
            let mut changed = false;
            for i in 0..d.tops.len() {
                if d.tops[i].laid.is_none() {
                    measure_one(i, d, &mut shaper);
                    changed = true;
                }
            }
            if changed {
                Self::reflow(d);
            }
        }
        let wanted = std::mem::take(&mut shaper.wanted);
        drop(shaper);
        d.colours = colours;
        d.slots = slots;
        d.built.stream = stream;
        let mut marks = Vec::new();
        for (t, y) in d.tops.iter().zip(&d.offsets) {
            marks.extend(t.marks.iter().map(|(top, h, m)| (y + top, *h, *m)));
        }
        if marks != *self.marks {
            self.marks = Rc::new(marks);
        }
        self.pending_images(wanted);
        // A file's rendered diff opens at its first change, once it's where it will stay.
        if self.reveal_first_change
            && let Some(first) = self.marks.first().copied()
        {
            let (fits, pad) = (first.0 + first.1 + 16. + self.pad_top() <= self.view_h, self.pad_top());
            // Where it stays once it and every block above it are measured, whatever's still to come below.
            let settled = self.doc.as_ref().is_some_and(|d| {
                d.tops.iter().position(|t| !t.marks.is_empty()).is_some_and(|i| d.tops[..=i].iter().all(|t| t.measured))
            });
            self.scroll = if fits { 0. } else { Self::reveal_top(first.0 + pad, first.1, self.view_h) };
            if settled {
                self.reveal_first_change = false;
            }
        }
        if let Some(y) = self.pending_scroll {
            self.scroll = y.clamp(0., self.max_scroll().max(0.));
            if self.doc.as_ref().is_some_and(|d| d.measured == d.tops.len()) {
                self.pending_scroll = None;
            }
        }
        if let Some(id) = self.pending_anchor.clone()
            && self.scroll_to_anchor(&id, bounds, window)
        {
            self.pending_anchor = None;
        }
        self.scroll = self.scroll.clamp(0., self.max_scroll());
        if self.reveal_first_change || self.pending_scroll.is_some() {
            self.held_at = Some(self.scroll);
        }
        more
    }

    /// Past `KEPT_GLYPHS`, what's farthest from `near` lets its layout go.
    fn keep_within(d: &mut Doc, near: (usize, usize)) {
        let mut kept: usize = d.tops.iter().filter(|t| t.laid.is_some()).map(|t| t.glyphs).sum();
        if kept <= KEPT_GLYPHS {
            return;
        }
        let distance = |i: usize| if i < near.0 { near.0 - i } else { i.saturating_sub(near.1) };
        let mut far: Vec<usize> = (0..d.tops.len()).filter(|&i| d.tops[i].laid.is_some() && distance(i) > 0).collect();
        far.sort_by_key(|&i| std::cmp::Reverse(distance(i)));
        for i in far {
            if kept <= KEPT_GLYPHS {
                break;
            }
            kept -= d.tops[i].glyphs;
            d.tops[i].laid = None;
        }
    }

    fn pending_images(&mut self, wanted: Vec<u32>) {
        self.pending_load.extend(wanted);
    }
}

impl MdState {
    /// Each suggestion block's box, as laid out now, from the element's top-left: left, top, width (`None` for one not
    /// laid out yet).
    pub(super) fn suggestion_boxes(&self) -> Vec<Option<(f32, f32, f32)>> {
        let Some(d) = self.doc.as_ref().filter(|d| !d.built.suggestions.is_empty()) else { return Vec::new() };
        fn find(node: &BoxNode, laid: &Laid, x: f32, y: f32, ids: &[u32], out: &mut [Option<(f32, f32, f32)>]) {
            if let Some(k) = ids.iter().position(|id| *id == node.id) {
                out[k] = Some((x, y, laid.w));
                return;
            }
            match (&node.kind, &laid.kind) {
                (BoxKind::Flow(kids), LaidKind::Flow(p)) | (BoxKind::Columns { cols: kids, .. }, LaidKind::Flow(p)) => {
                    for (k, pl) in kids.iter().zip(p) {
                        find(k, &pl.laid, x + pl.x, y + pl.y, ids, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = vec![None; d.built.suggestions.len()];
        let (left, _) = self.column(self.bounds.size.width.as_f32());
        let top = self.pad_top() - self.scroll;
        for (i, node) in d.built.tops.iter().enumerate() {
            if let (Some(laid), Some(at)) = (d.tops.get(i).and_then(|t| t.laid.as_ref()), d.offsets.get(i)) {
                find(node, laid, left, top + at, &d.built.suggestions, &mut out);
            }
        }
        out
    }
}

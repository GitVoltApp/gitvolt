//! What's under the pointer: the fragment, character and link at a point, and the selection's text.

use super::{BAR, COPY_SIZE, Drag, MdState, SlotState};
use crate::md::boxes::{BoxKind, BoxNode, InlineBlock, Item};
use crate::md::layout::{Frag, Laid, LaidInline, LaidKind, Placed, Shaped};
use crate::ui::input::words;
use gpui::*;

/// A press's or a hover's find.
#[derive(Debug, Clone, Default)]
pub(super) struct Hit {
    pub(super) offset: Option<usize>,
    pub(super) link: Option<u32>,
    pub(super) slot: Option<u32>,
    pub(super) load: bool,
    pub(super) summary: Option<u32>,
    pub(super) code: Option<u32>,
    pub(super) copy: Option<u32>,
    /// How far into the Copy button, from its corner.
    pub(super) copy_at: (f32, f32),
    pub(super) bar: Option<(u32, f32, f32, f32)>,
    /// A block under it that scrolls sideways, and how far it can.
    pub(super) hblock: Option<(u32, f32)>,
    pub(super) text: bool,
    /// How far into an image's box.
    ask_x: Option<f32>,
}

fn frag_text_offset(item: &Item, sh: &Shaped, frag: &Frag, rel_x: f32) -> usize {
    let range = match item {
        Item::Text { range, .. } | Item::Kbd { range, .. } => range.clone(),
        _ => return 0,
    };
    let (from, to) = (frag.from as usize, frag.to as usize);
    let base = sh.glyphs.get(from).map_or(0., |g| g.x);
    for i in from..to {
        let g = &sh.glyphs[i];
        let x = g.x - base;
        let next = sh.glyphs.get(i + 1).map_or(sh.width, |n| n.x) - base;
        if rel_x < (x + next) / 2. {
            return range.start + g.index as usize;
        }
    }
    range.start + sh.glyphs.get(to).map_or(range.end - range.start, |g| g.index as usize)
}

impl MdState {
    fn hit_inline(ib: &InlineBlock, l: &LaidInline, x: f32, y: f32, hit: &mut Hit) {
        let Some(line) = l.lines.iter().find(|line| y < line.y + line.h).or(l.lines.last()) else {
            hit.offset = Some(ib.range.start);
            return;
        };
        let rel = x - line.x;
        let inside_y = y >= line.y && y < line.y + line.h;
        hit.offset = line.frags.first().map(|f| {
            let it = &ib.items[f.item as usize];
            frag_text_offset(it, &l.shaped[f.item as usize], f, 0.).max(ib.range.start)
        });
        for f in &line.frags {
            let it = &ib.items[f.item as usize];
            if rel >= f.x + f.w {
                if matches!(it, Item::Text { .. } | Item::Kbd { .. }) {
                    hit.offset = Some(frag_text_offset(it, &l.shaped[f.item as usize], f, f.w + 1.));
                }
                continue;
            }
            if rel < f.x {
                break;
            }
            match it {
                Item::Text { style, .. } => {
                    hit.offset = Some(frag_text_offset(it, &l.shaped[f.item as usize], f, rel - f.x));
                    if inside_y {
                        hit.link = style.link;
                        hit.text = true;
                    }
                }
                Item::Kbd { style, .. } => {
                    hit.offset = Some(frag_text_offset(it, &l.shaped[f.item as usize], f, rel - f.x - 6.));
                    if inside_y {
                        hit.link = style.link;
                        hit.text = true;
                    }
                }
                Item::Image { slot, style } => {
                    let top = line.baseline - f.above;
                    if y >= line.y + top && y < line.y + top + f.h {
                        hit.slot = Some(*slot);
                        hit.link = style.link;
                        hit.ask_x = Some(rel - f.x);
                    }
                }
                _ => {}
            }
            break;
        }
    }

    fn hit_node(&self, node: &BoxNode, laid: &Laid, x: f32, y: f32, hit: &mut Hit) {
        let (inner_x, inner_y) = (node.padding.left + node.border.left, node.padding.top + node.border.top);
        match (&node.kind, &laid.kind) {
            (BoxKind::Inline(ib), LaidKind::Inline(l)) => Self::hit_inline(ib, l, x - inner_x, y - inner_y, hit),
            (BoxKind::Flow(kids), LaidKind::Flow(p)) => self.hit_list(kids.iter(), p, x, y, hit),
            (BoxKind::Columns { cols, .. }, LaidKind::Flow(p)) => self.hit_list(cols.iter(), p, x, y, hit),
            (BoxKind::Details { summary, body, open }, LaidKind::Flow(p)) => {
                if let Some(first) = p.first()
                    && y >= first.y
                    && y < first.y + first.laid.h
                {
                    hit.summary = Some(node.id);
                }
                let list: Vec<&BoxNode> =
                    if *open { std::iter::once(&**summary).chain(body.iter()).collect() } else { vec![&**summary] };
                self.hit_list(list.into_iter(), p, x, y, hit);
            }
            (BoxKind::Code(c), LaidKind::Code(l)) => {
                hit.code = Some(c.index);
                let view_w = laid.w;
                if c.copy_button
                    && (view_w - 4. - COPY_SIZE..view_w - 4.).contains(&x)
                    && (4. ..4. + COPY_SIZE).contains(&y)
                {
                    hit.copy = Some(c.index);
                    hit.copy_at = (x - (view_w - 4. - COPY_SIZE), y - 4.);
                }
                let scroll = self.hscroll.get(&node.id).copied().unwrap_or(0.);
                if l.overflow {
                    let (track, content) = (view_w, l.width + 20.);
                    hit.hblock = Some((node.id, content - track));
                    if y >= laid.h - BAR {
                        hit.bar = Some((node.id, scroll, track, content));
                    }
                }
                let row = ((y - inner_y) / l.line_h).floor().clamp(0., (l.lines.len().max(1) - 1) as f32) as usize;
                if let (Some(sh), Some(r)) = (l.lines.get(row), c.lines.get(row)) {
                    let sign_w = if c.signs { (c.style.size * 0.6).round() * 2. } else { 0. };
                    let rx = x - inner_x + scroll - sign_w;
                    let i = sh
                        .glyphs
                        .iter()
                        .position(|g| rx < g.x + (c.style.size * 0.3))
                        .map_or(r.len(), |k| sh.glyphs[k].index as usize);
                    hit.offset = Some(r.start + i);
                    hit.text = true;
                }
            }
            (BoxKind::Table(t), LaidKind::Table(l)) => {
                let scroll = self.hscroll.get(&node.id).copied().unwrap_or(0.);
                if l.overflow {
                    hit.hblock = Some((node.id, l.width - l.view_w));
                    if y >= laid.h - BAR {
                        hit.bar = Some((node.id, scroll, l.view_w, l.width));
                    }
                }
                let (rx, ry) = (x - inner_x + scroll, y - inner_y);
                let Some((i, row)) =
                    l.rows.iter().enumerate().find(|(_, r)| ry < r.y + r.h).or(l.rows.iter().enumerate().next_back())
                else {
                    return;
                };
                let Some(rb) = t.rows.get(i) else { return };
                let at = row.boxes.iter().position(|(cx, w)| rx < cx + w).unwrap_or(row.boxes.len().saturating_sub(1));
                if let (Some(cell), Some(p)) = (rb.cells.get(at), row.cells.get(at)) {
                    self.hit_node(&cell.content, &p.laid, rx - p.x, ry - row.y - p.y, hit);
                }
            }
            _ => {}
        }
    }

    fn hit_list<'a>(&self, kids: impl Iterator<Item = &'a BoxNode>, placed: &[Placed], x: f32, y: f32, hit: &mut Hit) {
        let mut chosen: Option<(&BoxNode, &Placed)> = None;
        for (k, p) in kids.zip(placed) {
            if y >= p.y {
                if p.laid.h > 0. || chosen.is_none() {
                    chosen = Some((k, p));
                }
            } else {
                if chosen.is_none() {
                    chosen = Some((k, p));
                }
                break;
            }
        }
        if let Some((k, p)) = chosen {
            self.hit_node(k, &p.laid, x - p.x, y - p.y, hit);
        }
    }

    /// `pos`, in the window.
    pub(super) fn hit(&self, pos: Point<Pixels>) -> Hit {
        let mut hit = Hit::default();
        let Some(d) = self.doc.as_ref() else { return hit };
        let (left, _) = self.column(self.bounds.size.width.as_f32());
        let x = (pos.x - self.bounds.origin.x).as_f32() - left;
        let y = (pos.y - self.bounds.origin.y).as_f32() + self.scroll - self.pad_top();
        if d.tops.is_empty() {
            return hit;
        }
        let i = Self::top_at(d, y);
        if let Some(laid) = d.tops[i].laid.as_ref() {
            self.hit_node(&d.built.tops[i], laid, x, y - d.offsets[i], &mut hit);
        }
        // An image waiting to be asked for: all of its box is the button's way in, past its alt text.
        if let Some(slot) = hit.slot
            && let Some(s) = d.slots.get(slot as usize)
            && matches!(s.state, SlotState::Ask { .. })
        {
            hit.load = true;
            hit.link = None;
        }
        hit
    }

    /// A point on the stream's byte `at`, found by the hit test, as a test presses there.
    #[cfg(test)]
    pub(crate) fn spot(&self, at: usize) -> Option<Point<Pixels>> {
        let b = self.bounds;
        let mut y = b.origin.y + px(1.);
        while y < b.origin.y + b.size.height {
            let mut x = b.origin.x;
            while x < b.origin.x + b.size.width {
                if self.hit(point(x, y)).offset == Some(at) {
                    return Some(point(x + px(2.), y));
                }
                x += px(1.);
            }
            y += px(2.);
        }
        None
    }

    /// A double click's word or a triple click's paragraph (a block, a line of a `pre`, a `br`'s line) around `at`.
    pub(super) fn unit_at(&self, unit: u8, at: usize) -> (usize, usize) {
        let Some(d) = self.doc.as_ref() else { return (at, at) };
        let s = &d.built.stream;
        let r = if unit == 2 { words::word_in(s, at) } else { words::paragraph_in(s, at) };
        (r.start, r.end)
    }

    /// The selection's head to `at`, by the press's unit.
    pub(super) fn extend_to(&mut self, at: usize) {
        if self.sel_unit == 1 {
            if let Some(sel) = self.selection.as_mut() {
                sel.1 = at;
            }
            return;
        }
        let (o, around) = (self.sel_origin, self.unit_at(self.sel_unit, at));
        let (r, back) = words::extend(o.0..o.1, around.0..around.1, at);
        self.selection = Some(if back { (r.end, r.start) } else { (r.start, r.end) });
    }

    /// A selection's drag is going on.
    pub(crate) fn text_dragging(&self) -> bool {
        matches!(self.drag, Drag::Text)
    }

    pub(crate) fn selected_text(&self) -> Option<String> {
        let (a, b) = self.selection?;
        let (a, b) = (a.min(b), a.max(b));
        let d = self.doc.as_ref()?;
        let text = d.built.stream.get(a..b)?.trim_end_matches('\n');
        (!text.is_empty()).then(|| text.to_string())
    }

    pub(crate) fn focused_name(&self) -> Option<String> {
        self.focused.map(|f| format!("{f:?}"))
    }

    pub(crate) fn select_all(&mut self) {
        if let Some(d) = self.doc.as_ref() {
            self.selection = Some((0, d.built.stream.len()));
        }
    }
}

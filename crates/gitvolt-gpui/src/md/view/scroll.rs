//! Scrolling: the view's bounds and heights, the offsets of anchors and changes, and stepping between changes.

use super::{Doc, MdState};
use crate::md::ast::Mark;
use crate::md::boxes::{BoxKind, BoxNode, Item};
use crate::md::layout::{Laid, LaidKind, Placed};
use gpui::*;
use std::rc::Rc;

/// A document's change marks: top, height, kind.
pub(crate) type ChangeMarks = Rc<Vec<(f32, f32, Mark)>>;

impl MdState {
    /// The pane's box, for what's past its edge.
    pub(crate) fn view_bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    pub(crate) fn view_height(&self) -> f32 {
        self.view_h
    }

    /// The change marks in the pane's content, its top padding in (`total_height`'s), as the ruler maps them: top, height,
    /// kind.
    pub(crate) fn change_marks(&self) -> Rc<Vec<(f32, f32, Mark)>> {
        let pad = self.pad_top();
        if pad == 0. {
            return self.marks.clone();
        }
        Rc::new(self.marks.iter().map(|&(top, h, m)| (top + pad, h, m)).collect())
    }

    /// `change_marks` as laid out, and the top padding it adds: the same `Rc` while the layout is, for a ruler's cache.
    pub(crate) fn laid_marks(&self) -> (ChangeMarks, f32) {
        (self.marks.clone(), self.pad_top())
    }

    /// The pane's content height, what a ruler maps its marks against.
    pub(crate) fn total_height(&self) -> f32 {
        self.content_h() + 2. * self.pad_top()
    }

    pub(crate) fn hscrolled(&self) -> f32 {
        self.hscroll.values().fold(0., |a, b| a.max(*b))
    }

    /// For a script: where each top-level block lies, in the document.
    pub(crate) fn top_offsets(&self) -> Vec<f32> {
        self.doc.as_ref().map_or(Vec::new(), |d| d.offsets.clone())
    }

    pub(crate) fn set_scroll(&mut self, y: f32) {
        self.scroll = y.clamp(0., self.max_scroll());
    }

    pub(crate) fn scroll_by(&mut self, px: f32) {
        self.scroll = (self.scroll + px).clamp(0., self.max_scroll());
    }

    fn anchor_offset(&self, id: &str) -> Option<usize> {
        self.doc.as_ref()?.built.anchors.get(id).copied()
    }

    /// The y of `offset`, in the document: the top of its line when it's laid out.
    pub(super) fn y_of_offset(d: &Doc, offset: usize) -> Option<(usize, f32)> {
        let i = d.built.tops.partition_point(|t| t.start <= offset).saturating_sub(1);
        let base = *d.offsets.get(i)?;
        let inner = d.tops.get(i)?.laid.as_ref().and_then(|l| Self::y_in(&d.built.tops[i], l, offset));
        Some((i, base + inner.unwrap_or(0.)))
    }

    fn y_in(node: &BoxNode, laid: &Laid, offset: usize) -> Option<f32> {
        let pad = node.padding.top + node.border.top;
        match (&node.kind, &laid.kind) {
            (BoxKind::Inline(ib), LaidKind::Inline(l)) => {
                for line in &l.lines {
                    for f in &line.frags {
                        if let Item::Text { range, .. } = &ib.items[f.item as usize]
                            && offset <= range.end
                        {
                            return Some(pad + line.y);
                        }
                    }
                }
                Some(pad)
            }
            (BoxKind::Flow(kids), LaidKind::Flow(p)) => Self::y_in_list(kids.iter(), p, offset),
            (BoxKind::Columns { cols, .. }, LaidKind::Flow(p)) => Self::y_in_list(cols.iter(), p, offset),
            (BoxKind::Details { summary, body, open }, LaidKind::Flow(p)) => {
                let list: Vec<&BoxNode> =
                    if *open { std::iter::once(&**summary).chain(body.iter()).collect() } else { vec![&**summary] };
                Self::y_in_list(list.into_iter(), p, offset)
            }
            (BoxKind::Code(c), LaidKind::Code(l)) => {
                let row = c.lines.partition_point(|r| r.end < offset);
                Some(pad + row as f32 * l.line_h)
            }
            (BoxKind::Table(t), LaidKind::Table(l)) => {
                for (rb, row) in t.rows.iter().zip(&l.rows) {
                    let end = rb.cells.last().map_or(0, |c| c.content.start);
                    if offset <= end + 1 {
                        return Some(pad + row.y);
                    }
                }
                Some(pad)
            }
            _ => Some(0.),
        }
    }

    fn y_in_list<'a>(kids: impl Iterator<Item = &'a BoxNode>, p: &[Placed], offset: usize) -> Option<f32> {
        let mut chosen = None;
        for (k, placed) in kids.zip(p) {
            if k.start <= offset {
                chosen = Some((k, placed));
            } else {
                break;
            }
        }
        let (k, placed) = chosen?;
        Some(placed.y + Self::y_in(k, &placed.laid, offset).unwrap_or(0.))
    }

    /// `true`: it's done, or there's no such place.
    pub(super) fn scroll_to_anchor(&mut self, id: &str, bounds: Bounds<Pixels>, _: &mut Window) -> bool {
        let Some(offset) = self.anchor_offset(id) else { return true };
        let _ = bounds;
        let pad = self.pad_top();
        let Some(d) = self.doc.as_ref() else { return false };
        let Some((i, y)) = Self::y_of_offset(d, offset) else { return true };
        if !d.tops[i].measured || d.tops[i].laid.is_none() {
            // Near enough to be laid out next frame.
            self.scroll = (y - pad).max(0.);
            return false;
        }
        self.scroll = (y + pad - pad).clamp(0., self.max_scroll());
        true
    }

    /// The change marks, top-level: a rendered diff's stepper and ruler go by them.
    pub(super) fn collect_marks(node: &BoxNode, laid: &Laid, y: f32, out: &mut Vec<(f32, f32, Mark)>) {
        if let Some(m) = node.mark {
            if let (BoxKind::Columns { cols, split: true, .. }, LaidKind::Flow(p)) = (&node.kind, &laid.kind)
                && let Some(inner) = Self::split_row_marks(cols, p, y)
            {
                out.extend(inner);
                return;
            }
            out.push((y, laid.h.max(1.), m));
            return;
        }
        match (&node.kind, &laid.kind) {
            (BoxKind::Flow(kids), LaidKind::Flow(p)) => {
                kids.iter().zip(p).for_each(|(k, pl)| Self::collect_marks(k, &pl.laid, y + pl.y, out))
            }
            (BoxKind::Details { summary, body, open }, LaidKind::Flow(p)) => {
                let list: Vec<&BoxNode> =
                    if *open { std::iter::once(&**summary).chain(body.iter()).collect() } else { vec![&**summary] };
                list.into_iter().zip(p).for_each(|(k, pl)| Self::collect_marks(k, &pl.laid, y + pl.y, out));
            }
            (BoxKind::Table(t), LaidKind::Table(l)) => {
                for (rb, row) in t.rows.iter().zip(&l.rows) {
                    if let Some(m) = rb.mark {
                        out.push((y + row.y, row.h, m));
                    }
                }
            }
            (BoxKind::Columns { cols, .. }, LaidKind::Flow(p)) => {
                cols.iter().zip(p).for_each(|(k, pl)| Self::collect_marks(k, &pl.laid, y + pl.y, out))
            }
            _ => {}
        }
    }

    /// A split row's own changes (web: `rowTargets`): a row that holds a container whose rows or items carry their own
    /// marks (a table, a list) gives those, the new side's then the old side's removed ones; `None` when the row itself is
    /// the change (a marked block in it, or one side only).
    fn split_row_marks(cols: &[BoxNode], placed: &[Placed], y: f32) -> Option<Vec<(f32, f32, Mark)>> {
        let [old, neu] = cols else { return None };
        let whole = |cell: &BoxNode| match &cell.kind {
            BoxKind::Flow(kids) => kids.is_empty() || kids.iter().any(|k| k.mark.is_some()),
            _ => true,
        };
        if whole(old) || whole(neu) || placed.len() < 2 {
            return None;
        }
        let mut inner = Vec::new();
        Self::collect_marks(neu, &placed[1].laid, y + placed[1].y, &mut inner);
        let mut removed = Vec::new();
        Self::collect_marks(old, &placed[0].laid, y + placed[0].y, &mut removed);
        inner.extend(removed.into_iter().filter(|m| m.2 == Mark::Removed));
        (!inner.is_empty()).then_some(inner)
    }

    /// A change centred, or its top in view when it's taller than the pane (web: `revealTop`).
    pub(super) fn reveal_top(top: f32, h: f32, view: f32) -> f32 {
        const STEP_MARGIN: f32 = 16.;
        if h + 2. * STEP_MARGIN >= view { top - STEP_MARGIN } else { top + h / 2. - view / 2. }
    }

    /// Next, the first change starting below the pane's centre line; Previous, the last one ending above it. Past the
    /// last it wraps to the first, and before the first to the last. Right after a step, on from the one it went to.
    pub(crate) fn step_change(&mut self, forward: bool) {
        let marks = self.marks.clone();
        if marks.is_empty() {
            return;
        }
        let pad = self.pad_top();
        let centre = self.scroll + self.view_h / 2.;
        let current =
            self.last_step.filter(|(i, top)| *i < marks.len() && (self.scroll - top).abs() <= 1.).map(|x| x.0);
        let i = match (current, forward) {
            (Some(i), true) => (i + 1) % marks.len(),
            (Some(i), false) => (i + marks.len() - 1) % marks.len(),
            (None, true) => marks.iter().position(|m| m.0 + pad > centre).unwrap_or(0),
            (None, false) => marks.iter().rposition(|m| m.0 + pad + m.1 < centre).unwrap_or(marks.len() - 1),
        };
        self.scroll = Self::reveal_top(marks[i].0 + pad, marks[i].1, self.view_h).clamp(0., self.max_scroll());
        self.last_step = Some((i, self.scroll));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::md::ast::Flavor;
    use crate::md::boxes::{Params, build};
    use crate::md::layout::layout_box;
    use crate::md::layout::tests::Fake;
    use std::prelude::v1::test;

    /// The ruler's marks of a split diff of `old` to `new`, and each top block's height.
    fn split_marks(old: &str, new: &str) -> (Vec<(f32, f32, Mark)>, Vec<f32>) {
        let root = crate::md::diff::split_tree(crate::md::diff::diff_markdown(old, new, Flavor::Github).root);
        let b =
            build(&crate::md::safe::to_dom(&root), Params { font_px: 13., line_height: 1.55, editor_code: true }, None);
        let mut marks = Vec::new();
        let mut heights = Vec::new();
        for top in &b.tops {
            let laid = layout_box(top, 800., &b.stream, &mut Fake);
            MdState::collect_marks(top, &laid, 0., &mut marks);
            heights.push(laid.h);
        }
        (marks, heights)
    }

    #[test]
    fn a_split_table_marks_only_its_changed_rows() {
        let (marks, heights) = split_marks(
            "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n| 5 | 6 |\n",
            "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 9 |\n| 5 | 6 |\n",
        );
        assert_eq!(marks.len(), 1, "{marks:?}");
        assert_eq!(marks[0].2, Mark::Changed);
        assert!(marks[0].0 > 0. && marks[0].1 < heights[0] / 3., "the row, not the table: {marks:?} in {heights:?}");
    }

    #[test]
    fn a_split_paragraph_is_its_row() {
        let (marks, heights) = split_marks("Alpha beta.\n", "Alpha gamma.\n");
        assert_eq!(marks.len(), 1);
        assert_eq!((marks[0].0, marks[0].1), (0., heights[0]));
    }
}

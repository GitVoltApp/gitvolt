//! A long file's diff kept piece by piece, so a keystroke works out again only the pieces around it, and still comes to
//! what a whole build makes of the new text.
//!
//! The lines line up by anchors (`super::anchors`), then Monaco's heuristics run over the list of changes (cheap: a
//! pass over the changes, reading only the lines next to them). Comparing characters is the costly part, so each change,
//! and each equal line whose whitespace changed, keeps its runs of changed characters: a keystroke compares again only
//! those between the last change before it that stayed as it was and the first one after it.

use super::anchors::{Anchors, diffs_of};
use super::lines::{LineChange, SeqDiff, Span, Texts, Unit, group, js_trim};
use similar::DiffOp;
use std::borrow::Cow;
use std::time::Instant;

pub(crate) struct Kept {
    anchors: Anchors,
    /// How the lines line up, as `Anchors` keeps it.
    aligned: Vec<DiffOp>,
    /// The changes of lines, after the heuristics.
    diffs: Vec<SeqDiff>,
    /// Their units, and those of the equal lines whose whitespace changed, in order.
    units: Vec<Unit>,
}

impl Kept {
    /// What changed between `t`'s texts (lists of lines), and what a keystroke's diff starts from (`None` past the
    /// deadline: the whole text is one change).
    pub(crate) fn build(
        old: &[&str],
        new: &[&str],
        ignore_whitespace: bool,
        deadline: Instant,
    ) -> (Vec<LineChange>, Option<Self>) {
        let t = Texts { old: &old, new: &new, ignore_whitespace };
        if old.is_empty() || new.is_empty() || old == [""] || new == [""] {
            return (t.whole(), None);
        }
        let (ka, kb): (Vec<&str>, Vec<&str>) =
            (old.iter().map(|l| js_trim(l)).collect(), new.iter().map(|l| js_trim(l)).collect());
        let (aligned, anchors) = Anchors::build(&ka, &kb, deadline);
        let (ha, hb) = anchors.hashes();
        let diffs = t.line_diffs(ha, hb, diffs_of(&aligned));
        let mut units = Vec::new();
        if t.units(&diffs, (0, 0), (old.len(), new.len()), deadline, &mut units).is_none() {
            return (t.whole(), None);
        }
        let kept = Self { anchors, aligned, diffs, units };
        (kept.changes(), Some(kept))
    }

    pub(crate) fn changes(&self) -> Vec<LineChange> {
        group(self.units.iter().flat_map(|u| &u.1))
    }

    /// After the new text's lines `first..first + gone` became `added` lines: what `build` makes of `t`'s texts. `old_keys`
    /// are the old side's lines trimmed, `added_keys` the added lines'. `None` past the deadline.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn rebuild<'a>(
        &mut self,
        t: &Texts,
        old_keys: &[&str],
        first: usize,
        gone: usize,
        added_keys: &[&str],
        new_key: impl Fn(usize) -> Cow<'a, str>,
        deadline: Instant,
    ) -> Option<Vec<LineChange>> {
        let added = added_keys.len();
        self.anchors.rebuild(&mut self.aligned, old_keys, first..first + gone, added_keys, new_key, deadline);
        let (ha, hb) = self.anchors.hashes();
        let diffs = t.line_diffs(ha, hb, diffs_of(&self.aligned));
        let by = added as isize - gone as isize;
        let edit_end = first + added;
        let moved = |d: SeqDiff| SeqDiff::new(d.a, d.b.delta(by));
        // The changes before the edit that stayed as they were, and after it.
        let (p, c) = (&self.diffs, &diffs);
        let mut k = 0;
        while k < p.len() && k < c.len() && p[k] == c[k] && c[k].b.end < first {
            k += 1;
        }
        let mut s = 0;
        while s < p.len() - k
            && s < c.len() - k
            && moved(p[p.len() - 1 - s]) == c[c.len() - 1 - s]
            && c[c.len() - 1 - s].b.start > edit_end
        {
            s += 1;
        }
        let (pm, cm) = (&p[k..p.len() - s], &c[k..c.len() - s]);
        // The new lines compared again: from the edit's line before (an equal line just above it reads it), or the first
        // change that's new or gone, to the end of the edit or the last such change.
        let lo_new = [Some(first.saturating_sub(1)), pm.first().map(|d| d.b.start), cm.first().map(|d| d.b.start)]
            .into_iter()
            .flatten()
            .min()
            .expect("one at least");
        let in_new = |n: usize| match n {
            n if n <= first => n,
            n if n > first + gone => n.wrapping_add_signed(by),
            _ => edit_end,
        };
        let hi_new = [Some(edit_end), pm.last().map(|d| in_new(d.b.end)), cm.last().map(|d| d.b.end)]
            .into_iter()
            .flatten()
            .max()
            .expect("one at least");
        // The old lines they're paired with: those runs of equal lines go on as before on both sides.
        let off_lo = k.checked_sub(1).map_or(0, |i| c[i].b.end as isize - c[i].a.end as isize);
        let off_hi = match s {
            0 => t.new.count() as isize - t.old.count() as isize,
            _ => c[c.len() - s].b.start as isize - c[c.len() - s].a.start as isize,
        };
        let (lo, hi) = (lo_new.wrapping_add_signed(-off_lo), hi_new.wrapping_add_signed(-off_hi));
        let hi_was = hi_new.wrapping_add_signed(-by);
        let units = std::mem::take(&mut self.units);
        let mut out: Vec<Unit> = Vec::with_capacity(units.len() + 8);
        let mut rest = units.into_iter().peekable();
        while let Some(u) = rest.next_if(|u| u.0.b.end <= lo_new && u.0.a.end <= lo) {
            out.push(u);
        }
        let ok = t.units(cm, (lo, lo_new), (hi, hi_new), deadline, &mut out);
        out.extend(rest.filter(|u| u.0.b.start >= hi_was && u.0.a.start >= hi).map(|(d, items)| {
            (
                SeqDiff::new(d.a, Span::new(d.b.start.wrapping_add_signed(by), d.b.end.wrapping_add_signed(by))),
                items.iter().map(|i| i.moved(by)).collect(),
            )
        }));
        self.units = out;
        self.diffs = diffs;
        ok.map(|()| self.changes())
    }
}

//! The merge editors' line correspondence, pure (web: `conflicts/align.ts`): how one editor's lines stand against
//! another's, so corresponding lines stay level whichever editor scrolls (Monaco's merge editor's, VS Code's
//! `DocumentLineRangeMap` and `ScrollSynchronizer`), and which of a side's lines are its own changes besides its conflicts.

use super::model::{Segment, Side, build_output, empty_picks, take_all};
use std::ops::Range;
use std::time::{Duration, Instant};

/// A long diff stops looking for the best one past this, and takes what it has.
const BUDGET: Duration = Duration::from_millis(100);

/// Lines `a` of one text against lines `b` of another, from 0: the same in both, or changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stretch {
    pub(crate) a: Range<usize>,
    pub(crate) b: Range<usize>,
    pub(crate) same: bool,
}

/// Two texts' stretches, covering both, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LineMap(pub(crate) Vec<Stretch>);

/// A text's lines as an editor counts them (a last line break leaves an empty last line), each without its `\r`.
pub(crate) fn lines_of(text: &str) -> Vec<&str> {
    text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

impl LineMap {
    pub(crate) fn of(a: &[&str], b: &[&str]) -> Self {
        let ops = similar::capture_diff_slices_deadline(similar::Algorithm::Myers, a, b, Some(Instant::now() + BUDGET));
        let mut out: Vec<Stretch> = Vec::new();
        for op in ops {
            let (a, b) = (op.old_range(), op.new_range());
            let same = op.tag() == similar::DiffTag::Equal;
            match out.last_mut() {
                Some(last) if !same && !last.same => {
                    last.a.end = a.end;
                    last.b.end = b.end;
                }
                _ => out.push(Stretch { a, b, same }),
            }
        }
        Self(out)
    }

    /// The stretch whose lines (`b`'s, `backwards`) hold `line`: the first ending past it, or the last past the end.
    fn at(&self, line: usize, backwards: bool) -> Option<&Stretch> {
        let end = |s: &Stretch| if backwards { s.b.end } else { s.a.end };
        let i = self.0.partition_point(|s| end(s) <= line);
        self.0.get(i).or(self.0.last())
    }

    /// Where the other text scrolls to as one scrolls to `top` px, its lines `line_h` tall (`backwards`: from `b` to `a`):
    /// as far into the other's stretch as the top is into its own, which in a same stretch is line for line, and through
    /// a changed one in proportion (VS Code's `synchronizeScrolling`).
    pub(crate) fn project(&self, top: f32, line_h: f32, backwards: bool) -> f32 {
        let Some(s) = self.at((top / line_h).max(0.) as usize, backwards) else { return top };
        let (from, to) = if backwards { (&s.b, &s.a) } else { (&s.a, &s.b) };
        let share = if from.is_empty() {
            1.
        } else {
            ((top - from.start as f32 * line_h) / (from.len() as f32 * line_h)).clamp(0., 1.)
        };
        (to.start as f32 + to.len() as f32 * share) * line_h
    }

    /// Line `n` of `b` in `a`, as a place before a line: line for line in a same stretch, else the changed stretch's start
    /// (its end, for a range's `end`).
    fn place_in_a(&self, n: usize, end: bool) -> usize {
        let Some(s) = self.at(if end { n.saturating_sub(1) } else { n }, true) else { return n };
        match (s.same, end) {
            (true, _) => s.a.start + (n - s.b.start.min(n)).min(s.a.len()),
            (false, false) => s.a.start,
            (false, true) => s.a.end,
        }
    }
}

/// The lines of `side` that are its own changes besides its conflicts, from 0 (an empty range: lines it removed, before
/// its start). `other_taken`: the merged text with every conflict taken from the other side. What that has and the other
/// side's text hasn't is this side's (git merged it in), found again in this side's text.
pub(crate) fn own_changes(side: &[&str], other: &[&str], other_taken: &[&str]) -> Vec<Range<usize>> {
    let changed: Vec<Range<usize>> =
        LineMap::of(other, other_taken).0.into_iter().filter(|s| !s.same).map(|s| s.b).collect();
    if changed.is_empty() {
        return Vec::new();
    }
    let mine = LineMap::of(side, other_taken);
    changed
        .into_iter()
        .map(|m| {
            let start = mine.place_in_a(m.start, false);
            let end = if m.is_empty() { start } else { mine.place_in_a(m.end, true).max(start) };
            start..end
        })
        .collect()
}

/// The merged text with every conflict taken from `side`.
pub(super) fn taken_from(segments: &[Segment], side: Side) -> String {
    build_output(segments, &take_all(&empty_picks(segments), segments, side, true), "\n").0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    const H: f32 = 18.;

    fn map(a: &str, b: &str) -> LineMap {
        LineMap::of(&lines_of(a), &lines_of(b))
    }

    #[test]
    fn stretches_cover_both_texts_and_scroll_line_for_line_past_an_insertion() {
        let m = map("top\nx\ny\nmid\nend\n", "top\nins 1\nins 2\nins 3\nx\ny\nmid\nchanged\nend\n");
        let s = |a: Range<usize>, b: Range<usize>, same| Stretch { a, b, same };
        assert_eq!(
            m.0,
            [
                s(0..1, 0..1, true),
                s(1..1, 1..4, false),
                s(1..4, 4..7, true),
                s(4..4, 7..8, false),
                s(4..6, 8..10, true)
            ]
        );
        assert_eq!(m.project(2. * H + 5., H, false), 5. * H + 5., "`y`, 5 px in, against `y`");
        assert_eq!(m.project(5. * H + 5., H, true), 2. * H + 5.);
        assert_eq!(m.project(0., H, false), 0.);
        assert_eq!(m.project(2. * H, H, true), H, "inside what only one has, the other waits at the line after it");
    }

    #[test]
    fn a_changed_stretch_goes_by_in_proportion() {
        let m = map("a\none\ntwo\nz", "a\nuno\ndos\ntres\ncuatro\nz");
        assert_eq!(m.project(2. * H, H, false), 3. * H, "halfway through two lines, halfway through four");
        assert_eq!(m.project(3. * H, H, false), 5. * H);
        assert_eq!(lines_of("a\r\nb\n"), ["a", "b", ""]);
    }

    #[test]
    fn each_sides_own_changes_are_found_in_it_and_not_the_conflicts() {
        use super::super::model::ConflictSegment;
        // Base: top, sep, mid, six, end. Current inserts `ours`; Incoming changes `six`; a conflict after `sep`.
        let segments = vec![
            Segment::Common("top\nours\nsep\n".into()),
            Segment::Conflict(ConflictSegment {
                id: 0,
                current: vec!["one\n".into()],
                incoming: vec!["uno\n".into(), "eins\n".into()],
            }),
            Segment::Common("mid\nsix!\nend\n".into()),
        ];
        let current = "top\nours\nsep\none\nmid\nsix\nend\n";
        let incoming = "top\nsep\nuno\neins\nmid\nsix!\nend\n";
        let (c, i) = (lines_of(current), lines_of(incoming));
        let (ti, tc) = (taken_from(&segments, Side::Incoming), taken_from(&segments, Side::Current));
        let r = |a, z| a..z;
        assert_eq!(own_changes(&c, &i, &lines_of(&ti)), [r(1, 2)]);
        assert_eq!(own_changes(&i, &c, &lines_of(&tc)), [r(5, 6)]);
        // Incoming still has `gone`, which Current removed: in Current, an empty range before `mid`.
        let gone = lines_of("top\nsep\nuno\neins\ngone\nmid\nsix!\nend\n");
        assert_eq!(own_changes(&c, &gone, &lines_of(&ti)), [1..2, 4..4]);
    }
}

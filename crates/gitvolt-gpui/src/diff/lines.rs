//! How a small file's lines line up, as Monaco does it (`DefaultLinesDiffComputer`, what the web's diff shows): under
//! `DP_MAX_LINES` lines together, a weighted longest common subsequence instead of Myers. An equal line counts for more
//! the longer it is (a blank one hardly at all) and more again when it extends a run, and the table is walked back from
//! the end: where several alignments match as many lines, a blank line pairs with the later of two blanks, and a
//! changed line with the one at the same place in the block. Then a lone insertion or deletion is slid along its
//! repeats to where its edges are least indented (`optimizeSequenceDiffs`). Myers (git's choice) keeps the first
//! blank, so the two drew some changes differently.

use similar::DiffOp;
use std::ops::Range;

/// Monaco's switch to Myers: both sides' lines together.
pub(super) const DP_MAX_LINES: usize = 1700;

/// A change: lines `a` of the old side became lines `b` of the new.
#[derive(Debug, Clone, PartialEq)]
struct Change {
    a: Range<usize>,
    b: Range<usize>,
}

impl Change {
    fn delta(&self, d: isize) -> Change {
        let m = |r: &Range<usize>| (r.start as isize + d) as usize..(r.end as isize + d) as usize;
        Change { a: m(&self.a), b: m(&self.b) }
    }
}

/// The two sides: `keys` decide equality (trimmed when whitespace is ignored); `raw` are the lines as they are.
pub(super) struct Sides<'a> {
    pub(crate) keys_a: &'a [&'a str],
    pub(crate) keys_b: &'a [&'a str],
    pub(crate) raw_a: &'a [&'a str],
    pub(crate) raw_b: &'a [&'a str],
}

/// The line ops of two small sides, Monaco's way.
pub(super) fn monaco_ops(s: &Sides) -> Vec<DiffOp> {
    let changes = weighted_lcs(s);
    let changes = join_by_shifting(s, changes);
    let changes = join_by_shifting(s, changes);
    let changes = shift_to_boundaries(s, changes);
    to_ops(&changes, s.keys_a.len(), s.keys_b.len())
}

/// `DynamicProgrammingDiffing` with the line score `DefaultLinesDiffComputer` gives it.
fn weighted_lcs(s: &Sides) -> Vec<Change> {
    let (n, m) = (s.keys_a.len(), s.keys_b.len());
    if n == 0 || m == 0 {
        return if n == 0 && m == 0 { Vec::new() } else { vec![Change { a: 0..n, b: 0..m }] };
    }
    let at = |i: usize, j: usize| i * m + j;
    let mut lcs = vec![0f64; n * m];
    let mut dir = vec![0u8; n * m];
    let mut len = vec![0u32; n * m];
    for i in 0..n {
        for j in 0..m {
            let h = if i == 0 { 0. } else { lcs[at(i - 1, j)] };
            let v = if j == 0 { 0. } else { lcs[at(i, j - 1)] };
            let ext = if s.keys_a[i] == s.keys_b[j] {
                let mut e = if i == 0 || j == 0 { 0. } else { lcs[at(i - 1, j - 1)] };
                // Prefer consecutive diagonals.
                if i > 0 && j > 0 && dir[at(i - 1, j - 1)] == 3 {
                    e += f64::from(len[at(i - 1, j - 1)]);
                }
                let raw = s.raw_b[j];
                e + if s.raw_a[i] == raw {
                    if raw.is_empty() { 0.1 } else { 1. + (1. + raw.chars().count() as f64).ln() }
                } else {
                    0.99
                }
            } else {
                -1.
            };
            let best = h.max(v).max(ext);
            if best == ext {
                len[at(i, j)] = if i > 0 && j > 0 { len[at(i - 1, j - 1)] } else { 0 } + 1;
                dir[at(i, j)] = 3;
            } else if best == h {
                dir[at(i, j)] = 1;
            } else {
                dir[at(i, j)] = 2;
            }
            lcs[at(i, j)] = best;
        }
    }
    // Backtracking, from the end.
    let mut out = Vec::new();
    let (mut last_a, mut last_b) = (n as isize, m as isize);
    let mut report = |i: isize, j: isize, out: &mut Vec<Change>| {
        if i + 1 != last_a || j + 1 != last_b {
            out.push(Change { a: (i + 1) as usize..last_a as usize, b: (j + 1) as usize..last_b as usize });
        }
        (last_a, last_b) = (i, j);
    };
    let (mut i, mut j) = (n as isize - 1, m as isize - 1);
    while i >= 0 && j >= 0 {
        match dir[at(i as usize, j as usize)] {
            3 => {
                report(i, j, &mut out);
                i -= 1;
                j -= 1;
            }
            1 => i -= 1,
            _ => j -= 1,
        }
    }
    report(-1, -1, &mut out);
    out.reverse();
    out
}

/// A lone insertion or deletion moved left as far as its lines repeat, joined to the
/// change before when it reaches it; then right, joined to the one after (web: `joinSequenceDiffsByShifting`).
fn join_by_shifting(s: &Sides, changes: Vec<Change>) -> Vec<Change> {
    if changes.is_empty() {
        return changes;
    }
    let mut result: Vec<Change> = vec![changes[0].clone()];
    for cur in changes.into_iter().skip(1) {
        let prev = result.last().expect("one at least").clone();
        let mut cur = cur;
        if cur.a.is_empty() || cur.b.is_empty() {
            let length = cur.a.start - prev.a.end;
            let mut d = 1;
            while d <= length {
                if s.keys_a[cur.a.start - d] != s.keys_a[cur.a.end - d]
                    || s.keys_b[cur.b.start - d] != s.keys_b[cur.b.end - d]
                {
                    break;
                }
                d += 1;
            }
            d -= 1;
            if d == length {
                *result.last_mut().expect("one at least") =
                    Change { a: prev.a.start..cur.a.end - length, b: prev.b.start..cur.b.end - length };
                continue;
            }
            cur = cur.delta(-(d as isize));
        }
        result.push(cur);
    }
    let mut out = Vec::new();
    for i in 0..result.len() - 1 {
        let next = result[i + 1].clone();
        let mut cur = result[i].clone();
        if cur.a.is_empty() || cur.b.is_empty() {
            let length = next.a.start - cur.a.end;
            let mut d = 0;
            while d < length {
                if s.raw_a[cur.a.start + d] != s.raw_a[cur.a.end + d]
                    || s.raw_b[cur.b.start + d] != s.raw_b[cur.b.end + d]
                {
                    break;
                }
                d += 1;
            }
            if d == length {
                result[i + 1] = Change { a: cur.a.start + length..next.a.end, b: cur.b.start + length..next.b.end };
                continue;
            }
            if d > 0 {
                cur = cur.delta(d as isize);
            }
        }
        out.push(cur);
    }
    out.push(result.last().expect("one at least").clone());
    out
}

fn indentation(line: &str) -> usize {
    line.bytes().take_while(|b| *b == b' ' || *b == b'\t').count()
}

/// `LineSequence.getBoundaryScore`: a cut between two lines is better the less they're indented.
fn boundary(lines: &[&str], at: usize) -> i64 {
    let before = if at == 0 { 0 } else { indentation(lines[at - 1]) };
    let after = if at == lines.len() { 0 } else { indentation(lines[at]) };
    1000 - (before + after) as i64
}

/// Each lone insertion (or deletion) slid, within its repeats and its neighbours, to the place
/// whose edges score best (web: `shiftSequenceDiffs`).
fn shift_to_boundaries(s: &Sides, mut changes: Vec<Change>) -> Vec<Change> {
    for i in 0..changes.len() {
        let valid_a = i.checked_sub(1).map_or(0, |p| changes[p].a.end + 1)
            ..changes.get(i + 1).map_or(s.raw_a.len(), |n| n.a.start.saturating_sub(1));
        let valid_b = i.checked_sub(1).map_or(0, |p| changes[p].b.end + 1)
            ..changes.get(i + 1).map_or(s.raw_b.len(), |n| n.b.start.saturating_sub(1));
        let c = changes[i].clone();
        if c.a.is_empty() {
            changes[i] = shift(&c.a, &c.b, s.raw_a, s.raw_b, &valid_a, &valid_b).map_or(c.clone(), |d| c.delta(d));
        } else if c.b.is_empty() {
            changes[i] = shift(&c.b, &c.a, s.raw_b, s.raw_a, &valid_b, &valid_a).map_or(c.clone(), |d| c.delta(d));
        }
    }
    changes
}

/// `shiftDiffToBetterPosition`, for an insertion of `ins` lines of `lines2` at `at` of `lines1`: how far to slide it.
fn shift(
    at: &Range<usize>,
    ins: &Range<usize>,
    lines1: &[&str],
    lines2: &[&str],
    valid1: &Range<usize>,
    valid2: &Range<usize>,
) -> Option<isize> {
    const MAX: isize = 100;
    let (a, s, e) = (at.start as isize, ins.start as isize, ins.end as isize);
    let eq = |x: isize, y: isize| {
        x >= 0
            && y >= 0
            && (x as usize) < lines2.len()
            && (y as usize) < lines2.len()
            && lines2[x as usize] == lines2[y as usize]
    };
    let mut before = 1;
    while a - before >= valid1.start as isize
        && s - before >= valid2.start as isize
        && eq(s - before, e - before)
        && before < MAX
    {
        before += 1;
    }
    before -= 1;
    let mut after = 0;
    while a + after < valid1.end as isize && e + after < valid2.end as isize && eq(s + after, e + after) && after < MAX
    {
        after += 1;
    }
    if before == 0 && after == 0 {
        return None;
    }
    let (mut best, mut best_score) = (0, i64::MIN);
    for d in -before..=after {
        let score = boundary(lines1, (a + d) as usize)
            + boundary(lines2, (s + d) as usize)
            + boundary(lines2, (e + d) as usize);
        if score > best_score {
            (best, best_score) = (d, score);
        }
    }
    Some(best)
}

/// The changes as `similar`'s ops, with the equal runs between them.
fn to_ops(changes: &[Change], n: usize, m: usize) -> Vec<DiffOp> {
    let mut ops = Vec::new();
    let (mut i, mut j) = (0, 0);
    let equal = |from_a: usize, from_b: usize, to_a: usize, ops: &mut Vec<DiffOp>| {
        if to_a > from_a {
            ops.push(DiffOp::Equal { old_index: from_a, new_index: from_b, len: to_a - from_a });
        }
    };
    for c in changes {
        equal(i, j, c.a.start, &mut ops);
        match (c.a.is_empty(), c.b.is_empty()) {
            (false, false) => ops.push(DiffOp::Replace {
                old_index: c.a.start,
                old_len: c.a.len(),
                new_index: c.b.start,
                new_len: c.b.len(),
            }),
            (false, true) => {
                ops.push(DiffOp::Delete { old_index: c.a.start, old_len: c.a.len(), new_index: c.b.start })
            }
            (true, false) => {
                ops.push(DiffOp::Insert { old_index: c.a.start, new_index: c.b.start, new_len: c.b.len() })
            }
            (true, true) => {}
        }
        (i, j) = (c.a.end, c.b.end);
    }
    equal(i, j, n, &mut ops);
    debug_assert_eq!(n - i, m - j, "the tail is equal on both sides");
    ops
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn ops_of(a: &str, b: &str) -> Vec<DiffOp> {
        let (a, b): (Vec<&str>, Vec<&str>) = (a.split('\n').collect(), b.split('\n').collect());
        monaco_ops(&Sides { keys_a: &a, keys_b: &b, raw_a: &a, raw_b: &b })
    }

    fn changes(ops: &[DiffOp]) -> Vec<(Range<usize>, Range<usize>)> {
        ops.iter().filter(|o| !matches!(o, DiffOp::Equal { .. })).map(|o| (o.old_range(), o.new_range())).collect()
    }

    const OLD: &str = "---\ntitle: Gallery release notes\nversion: 1.0\ndate: 2026-03-02\ntags: [gallery, spring]\ndraft: true\n---\n\n# Gallery 1.0\n\nThe first hang of the **Harbour Lights** collection.\n\n- Twelve photographs of the harbour\n- A printed ferry timetable\n\n> Opening night is Saturday.";
    const NEW: &str = "---\ntitle: Gallery release notes\nversion: 1.1\ndate: 2026-06-14\ntags: [gallery, summer, night]\ndraft: false\n---\n\n# Gallery 1.1\n\nThe summer hang of the **Harbour Lights** collection.\n\n- Twelve photographs of the harbour\n- Six new night photographs\n- The summer ferry timetable, with fares\n\n| Room | Theme |\n| --- | --- |\n| Main hall | The harbour at dawn |\n| East room | After dark |\n\n> Night walks start on Friday.";

    /// The report's file: Monaco (CEF) pairs the old blank line with the new one before the quote, so the two quotes
    /// line up as a changed line, where Myers kept the first blank and showed the quote removed and the table added.
    /// The ranges are what Monaco 0.55's `DefaultLinesDiffComputer` gives for these two texts.
    #[test]
    fn a_blank_line_pairs_with_the_later_blank_as_monaco_does() {
        assert_eq!(
            changes(&ops_of(OLD, NEW)),
            [(2..6, 2..6), (8..9, 8..9), (10..11, 10..11), (13..14, 13..20), (15..16, 21..22)]
        );
    }

    #[test]
    fn an_insertion_slides_to_its_least_indented_edges() {
        // Monaco's: the blank line and the new function, after the closing brace (its old 3..3 → new 3..7).
        let old = "fn a() {\n    x();\n}\n\nfn c() {}";
        let new = "fn a() {\n    x();\n}\n\nfn b() {\n    y();\n}\n\nfn c() {}";
        assert_eq!(changes(&ops_of(old, new)), [(3..3, 3..7)]);
    }

    #[test]
    fn the_ops_cover_both_sides() {
        for (a, b) in [("", "x"), ("x", ""), ("a\nb\nc", "a\nc"), ("a\nb", "c\nd"), ("same", "same")] {
            let ops = ops_of(a, b);
            let (na, nb) = (a.split('\n').count(), b.split('\n').count());
            assert_eq!(ops.iter().map(|o| o.old_range().len()).sum::<usize>(), na, "{a:?} → {b:?}");
            assert_eq!(ops.iter().map(|o| o.new_range().len()).sum::<usize>(), nb, "{a:?} → {b:?}");
        }
    }
}

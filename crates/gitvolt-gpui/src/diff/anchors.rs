//! A long file's lines lined up piece by piece, so a keystroke compares again only the pieces around it.
//!
//! Past Monaco's dynamic programming (`super::lines`), the lines found once on each side and in the same order on both
//! (patience's anchors: the longest such run) pair up, and Myers lines up each stretch between two of them. Myers over the
//! whole file splits it where its search from both ends meets, so one line typed anywhere could change how a far stretch
//! lines up, and nothing short of running it again can tell. Here a stretch's lines and its two anchors are all that
//! decide it: a keystroke works the anchors out again (hashes, then the run), keeps every stretch whose anchors and lines
//! are as they were, and compares only the others.

use super::lines::{SeqDiff, Span};
use similar::DiffOp;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::ops::Range;
use std::time::Instant;

/// A line's key hashed twice over, so that a collision a repository could craft would take some 2^64 tries.
fn key_hash(key: &str) -> u128 {
    let one = |seed: u64| {
        let mut h = std::hash::BuildHasherDefault::<std::hash::DefaultHasher>::default().build_hasher();
        h.write_u64(seed);
        h.write(key.as_bytes());
        h.finish()
    };
    (u128::from(one(0x9e37_79b9_7f4a_7c15)) << 64) | u128::from(one(0x2545_f491_4f6c_dd1d))
}

/// What the line up of two texts was made of, kept for the next keystroke's.
#[derive(Clone)]
pub(crate) struct Anchors {
    /// Each side's lines' keys, hashed.
    old_hash: Vec<u128>,
    new_hash: Vec<u128>,
    /// The old side's keys: the line it's on when it's on one only.
    old_once: HashMap<u128, Option<u32>>,
    /// How many of the new side's lines have each key.
    new_count: HashMap<u128, u32>,
    /// The anchors, (old line, new line), in order.
    pairs: Vec<(u32, u32)>,
}

/// The lines on one side only once, on the other once too, as (old line, new line) in the new side's order.
/// Only those next to a line equal on both sides too: a lone one, in lines moved about, would pin how they line up where
/// Monaco's Myers over the whole text takes another, equally short, way.
fn candidates(
    old_once: &HashMap<u128, Option<u32>>,
    old_hash: &[u128],
    new_hash: &[u128],
    new_count: &HashMap<u128, u32>,
) -> Vec<(u32, u32)> {
    let beside = |i: usize, j: usize| {
        (i > 0 && j > 0 && old_hash[i - 1] == new_hash[j - 1])
            && (i + 1 < old_hash.len() && j + 1 < new_hash.len() && old_hash[i + 1] == new_hash[j + 1])
    };
    new_hash
        .iter()
        .enumerate()
        .filter_map(|(j, h)| match (old_once.get(h), new_count.get(h)) {
            (Some(Some(i)), Some(1)) if beside(*i as usize, j) => Some((*i, j as u32)),
            _ => None,
        })
        .collect()
}

/// The longest run of `pairs` (in the new side's order) whose old lines go up too; of equally long ones, patience
/// sorting's.
fn longest_run(pairs: &[(u32, u32)]) -> Vec<(u32, u32)> {
    // `tails[k]`: the pair ending the best run of k + 1 found so far, the one with the lowest old line.
    let mut tails: Vec<usize> = Vec::new();
    let mut before: Vec<Option<usize>> = Vec::with_capacity(pairs.len());
    for (at, &(i, _)) in pairs.iter().enumerate() {
        let k = tails.partition_point(|&t| pairs[t].0 < i);
        before.push(k.checked_sub(1).map(|p| tails[p]));
        if k == tails.len() {
            tails.push(at);
        } else {
            tails[k] = at;
        }
    }
    let mut run = Vec::with_capacity(tails.len());
    let mut at = tails.last().copied();
    while let Some(i) = at {
        run.push(pairs[i]);
        at = before[i];
    }
    run.reverse();
    run
}

/// Changes as ops, with the equal runs between them.
pub(crate) fn ops_of(diffs: &[SeqDiff], n: usize, m: usize) -> Vec<DiffOp> {
    let mut ops = Vec::with_capacity(diffs.len() * 2 + 1);
    let (mut i, mut j) = (0, 0);
    for d in diffs {
        if d.a.start > i {
            ops.push(DiffOp::Equal { old_index: i, new_index: j, len: d.a.start - i });
        }
        let (old_index, old_len, new_index, new_len) = (d.a.start, d.a.end - d.a.start, d.b.start, d.b.end - d.b.start);
        match (old_len, new_len) {
            (0, 0) => {}
            (0, _) => ops.push(DiffOp::Insert { old_index, new_index, new_len }),
            (_, 0) => ops.push(DiffOp::Delete { old_index, old_len, new_index }),
            _ => ops.push(DiffOp::Replace { old_index, old_len, new_index, new_len }),
        }
        (i, j) = (d.a.end, d.b.end);
    }
    if n > i {
        ops.push(DiffOp::Equal { old_index: i, new_index: j, len: n - i });
    }
    debug_assert_eq!(n - i, m - j, "the tail is equal on both sides");
    ops
}

/// Ops' changes, a deletion and the insertion right after it one change.
pub(crate) fn diffs_of(ops: &[DiffOp]) -> Vec<SeqDiff> {
    let mut out: Vec<SeqDiff> = Vec::new();
    for op in ops.iter().filter(|o| !matches!(o, DiffOp::Equal { .. })) {
        let (a, b) = (op.old_range(), op.new_range());
        match out.last_mut() {
            Some(l) if l.a.end == a.start && l.b.end == b.start => (l.a.end, l.b.end) = (a.end, b.end),
            _ => out.push(SeqDiff::new(Span::new(a.start, a.end), Span::new(b.start, b.end))),
        }
    }
    out
}

fn shifted(op: DiffOp, by_old: usize, by_new: usize) -> DiffOp {
    match op {
        DiffOp::Equal { old_index, new_index, len } => {
            DiffOp::Equal { old_index: old_index + by_old, new_index: new_index + by_new, len }
        }
        DiffOp::Delete { old_index, old_len, new_index } => {
            DiffOp::Delete { old_index: old_index + by_old, old_len, new_index: new_index + by_new }
        }
        DiffOp::Insert { old_index, new_index, new_len } => {
            DiffOp::Insert { old_index: old_index + by_old, new_index: new_index + by_new, new_len }
        }
        DiffOp::Replace { old_index, old_len, new_index, new_len } => {
            DiffOp::Replace { old_index: old_index + by_old, old_len, new_index: new_index + by_new, new_len }
        }
    }
}

/// `op`'s new lines moved by `by` (a keystroke's lines added, or taken when negative).
fn moved(op: DiffOp, by: isize) -> DiffOp {
    let at = |n: usize| n.checked_add_signed(by).unwrap_or(0);
    match op {
        DiffOp::Equal { old_index, new_index, len } => DiffOp::Equal { old_index, new_index: at(new_index), len },
        DiffOp::Delete { old_index, old_len, new_index } => {
            DiffOp::Delete { old_index, old_len, new_index: at(new_index) }
        }
        DiffOp::Insert { old_index, new_index, new_len } => {
            DiffOp::Insert { old_index, new_index: at(new_index), new_len }
        }
        DiffOp::Replace { old_index, old_len, new_index, new_len } => {
            DiffOp::Replace { old_index, old_len, new_index: at(new_index), new_len }
        }
    }
}

/// `op` pushed, joined to the last one when both are equal lines that meet.
fn push(out: &mut Vec<DiffOp>, op: DiffOp) {
    if let (Some(DiffOp::Equal { old_index, new_index, len }), DiffOp::Equal { old_index: o, new_index: n, len: l }) =
        (out.last_mut(), op)
        && *old_index + *len == o
        && *new_index + *len == n
    {
        *len += l;
        return;
    }
    if !matches!(op, DiffOp::Equal { len: 0, .. }) {
        out.push(op);
    }
}

/// The lines from just after anchor `from` to just before anchor `to` (`None`: the texts' start or end), with the
/// anchors between: Myers on each stretch, each anchor an equal line. `new` is `new_lines`' lines from `new_at` on.
#[allow(clippy::too_many_arguments)]
fn stretch(
    old: &[&str],
    new_lines: &[&str],
    new_at: usize,
    from: Option<(u32, u32)>,
    to: (usize, usize),
    between: &[(u32, u32)],
    deadline: Instant,
    out: &mut Vec<DiffOp>,
) {
    let mut at = from.map_or((0, new_at), |(i, j)| (i as usize + 1, j as usize + 1));
    for end in between.iter().map(|&(i, j)| (i as usize, j as usize)).chain(std::iter::once(to)) {
        let (o, n) = (&old[at.0..end.0], &new_lines[at.1 - new_at..end.1 - new_at]);
        let diffs = super::lines::myers(o, n, deadline)
            .unwrap_or_else(|| vec![super::lines::SeqDiff::new(Span::new(0, o.len()), Span::new(0, n.len()))]);
        for op in ops_of(&diffs, o.len(), n.len()) {
            push(out, shifted(op, at.0, at.1));
        }
        if end != to {
            push(out, DiffOp::Equal { old_index: end.0, new_index: end.1, len: 1 });
        }
        at = (end.0 + 1, end.1 + 1);
    }
}

impl Anchors {
    /// How `old`'s and `new`'s keys line up, and what that was made of.
    pub(crate) fn build(old: &[&str], new: &[&str], deadline: Instant) -> (Vec<DiffOp>, Self) {
        let old_hash: Vec<u128> = old.iter().map(|k| key_hash(k)).collect();
        let new_hash: Vec<u128> = new.iter().map(|k| key_hash(k)).collect();
        let mut old_once: HashMap<u128, Option<u32>> = HashMap::with_capacity(old.len());
        for (i, h) in old_hash.iter().enumerate() {
            old_once.entry(*h).and_modify(|e| *e = None).or_insert(Some(i as u32));
        }
        let mut new_count: HashMap<u128, u32> = HashMap::with_capacity(new.len());
        for h in &new_hash {
            *new_count.entry(*h).or_default() += 1;
        }
        let mut a = Self { old_hash, new_hash, old_once, new_count, pairs: Vec::new() };
        a.pairs = a.anchors();
        let mut ops = Vec::new();
        stretch(old, new, 0, None, (old.len(), new.len()), &a.pairs, deadline, &mut ops);
        (ops, a)
    }

    /// Each side's lines' keys, hashed.
    pub(crate) fn hashes(&self) -> (&[u128], &[u128]) {
        (&self.old_hash, &self.new_hash)
    }

    /// The anchors. Lines are told apart by their hashes alone: the same 128 bits on two lines that differ would take
    /// some 2^64 tries to find, and a whole build and a keystroke's go by the same.
    fn anchors(&self) -> Vec<(u32, u32)> {
        longest_run(&candidates(&self.old_once, &self.old_hash, &self.new_hash, &self.new_count))
    }

    /// After the new text's lines `gone` became `added` (their keys): `ops`, made by `build` or this, made what
    /// `build` would make of the new text, comparing again only what lies between the nearest anchors that stay. `new_key`
    /// gives the new text's line `j`'s key. Returns the range of `ops` that's new, and the range of the ops it replaced
    /// in the ops before.
    pub(crate) fn rebuild<'a>(
        &mut self,
        ops: &mut Vec<DiffOp>,
        old: &[&str],
        gone: Range<usize>,
        added: &[&str],
        new_key: impl Fn(usize) -> std::borrow::Cow<'a, str>,
        deadline: Instant,
    ) -> (Range<usize>, Range<usize>) {
        let (first, gone) = (gone.start, gone.len());
        let by = added.len() as isize - gone as isize;
        // The keys' counts and hashes, for the lines that changed.
        let hashes: Vec<u128> = added.iter().map(|k| key_hash(k)).collect();
        for h in self.new_hash.splice(first..first + gone, hashes.iter().copied()) {
            if let Some(n) = self.new_count.get_mut(&h) {
                *n -= 1;
                if *n == 0 {
                    self.new_count.remove(&h);
                }
            }
        }
        for h in &hashes {
            *self.new_count.entry(*h).or_default() += 1;
        }
        let (edit_end, new_len) = (first + added.len(), self.new_hash.len());
        let pairs = self.anchors();
        // The old anchors in the new text's lines: those in the lines replaced go, those after move.
        let was: Vec<(u32, u32)> = self
            .pairs
            .iter()
            .filter(|p| !(first..first + gone).contains(&(p.1 as usize)))
            .map(|&(i, j)| if j as usize >= first + gone { (i, (j as isize + by) as u32) } else { (i, j) })
            .collect();
        let before = pairs.iter().zip(&was).take_while(|(p, w)| p == w && (p.1 as usize) < first).count();
        let after = pairs
            .iter()
            .rev()
            .zip(was.iter().rev())
            .take(pairs.len().min(was.len()) - before)
            .take_while(|(p, w)| p == w && (p.1 as usize) >= edit_end)
            .count();
        let from = before.checked_sub(1).map(|k| pairs[k]);
        let to = (after > 0).then(|| pairs[pairs.len() - after]);
        let (to_old, to_new) = to.map_or((old.len(), new_len), |(i, j)| (i as usize, j as usize));
        // The new lines from just after `from` to `to`'s line, read once.
        let new_from = from.map_or(0, |p| p.1 as usize + 1);
        let span: Vec<std::borrow::Cow<'a, str>> = (new_from..to_new).map(&new_key).collect();
        let span: Vec<&str> = span.iter().map(|k| k.as_ref()).collect();
        let mut fresh = Vec::new();
        stretch(
            old,
            &span,
            new_from,
            from,
            (to_old, to_new),
            &pairs[before..pairs.len() - after],
            deadline,
            &mut fresh,
        );
        self.pairs = pairs;
        // An anchor line is in an equal op, before as now: the ops before `from`'s are kept, with its own up to that line,
        // and from `to`'s on, moved; the rest is what was compared again.
        let holding = |line: u32| ops.partition_point(|op| op.old_range().end <= line as usize);
        let cut_from = from.map_or(0, |p| holding(p.0));
        let cut_to = to.map_or(ops.len(), |p| holding(p.0) + 1);
        let mut out: Vec<DiffOp> = Vec::with_capacity(ops.len() + fresh.len());
        out.extend_from_slice(&ops[..cut_from]);
        if let (Some(p), Some(DiffOp::Equal { old_index, new_index, .. })) = (from, ops.get(cut_from).copied()) {
            push(&mut out, DiffOp::Equal { old_index, new_index, len: p.0 as usize + 1 - old_index });
        }
        let start = out.len().saturating_sub(1);
        for op in fresh {
            push(&mut out, op);
        }
        if let (Some(p), Some(DiffOp::Equal { old_index, new_index, len })) = (to, ops.get(cut_to - 1).copied()) {
            let skip = p.0 as usize - old_index;
            push(
                &mut out,
                moved(DiffOp::Equal { old_index: p.0 as usize, new_index: new_index + skip, len: len - skip }, by),
            );
        }
        let end = out.len();
        for op in &ops[cut_to..] {
            push(&mut out, moved(*op, by));
        }
        *ops = out;
        (start..end, cut_from..cut_to)
    }
}

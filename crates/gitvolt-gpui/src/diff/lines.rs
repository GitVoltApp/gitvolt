//! What changed between two texts, as Monaco's `DefaultLinesDiffComputer` works it out (Monaco 0.57, the web's `advanced`
//! diff), so the rows and the marks are the web's. Lines are compared by their text without the whitespace at either
//! end: under `DP_MAX_LINES` lines together by a weighted longest common subsequence (an equal line counts for more the
//! longer it is, a blank one hardly at all, and more again when it extends a run), past it by Myers (Monaco's own: one
//! pass from the start, where `similar`'s splits from both ends and ties break otherwise). The changes are slid along
//! their repeats to where their edges are least indented, and two a few characters of unchanged lines apart are joined.
//! Then each one, and each equal line whose whitespace changed, is compared character by character, and the lines the
//! characters that changed fall on are what changed: a block whose first line only gained a word at its end starts a
//! line lower, and lines the characters show unchanged split a block in two.
//!
//! Lengths and columns count UTF-16 units, as JavaScript's strings do.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::time::Instant;

/// Monaco's switch to Myers: both sides' lines together.
pub(super) const DP_MAX_LINES: usize = 1700;
/// Characters (both sides) under which a change's characters are compared by the dynamic programming, not Myers.
const DP_MAX_CHARS: usize = 500;
/// Myers' steps past which a change's characters aren't compared one by one: about 0.1 s of them. They grow with the
/// square of the characters one side has more of than the other, so a long file cut down to a few lines would pin a
/// core for seconds, then give up at `LINE_DIFF_LIMIT` (Monaco runs into its own 5 s limit on one). Such a change's
/// characters are all changed past those both start with, where Myers' first step goes.
const MYERS_MAX_STEPS: u64 = 30_000_000;

/// A run of elements (lines, or a slice's UTF-16 units), Monaco's `OffsetRange`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

impl Span {
    pub(crate) fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }
    fn len(self) -> usize {
        self.end - self.start
    }
    fn is_empty(self) -> bool {
        self.start == self.end
    }
    fn join(self, o: Span) -> Span {
        Span::new(self.start.min(o.start), self.end.max(o.end))
    }
    /// Empty when they only touch; `None` when they don't.
    fn intersect(self, o: Span) -> Option<Span> {
        let (s, e) = (self.start.max(o.start), self.end.min(o.end));
        (s <= e).then_some(Span::new(s, e))
    }
    fn intersects(self, o: Span) -> bool {
        self.start.max(o.start) < self.end.min(o.end)
    }
    pub(crate) fn delta(self, d: isize) -> Span {
        Span::new(self.start.wrapping_add_signed(d), self.end.wrapping_add_signed(d))
    }
}

/// Elements `a` of the old side became `b` of the new (Monaco's `SequenceDiff`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SeqDiff {
    pub(crate) a: Span,
    pub(crate) b: Span,
}

impl SeqDiff {
    pub(crate) fn new(a: Span, b: Span) -> Self {
        Self { a, b }
    }
    fn join(self, o: SeqDiff) -> SeqDiff {
        SeqDiff::new(self.a.join(o.a), self.b.join(o.b))
    }
    fn delta(self, d: isize) -> SeqDiff {
        SeqDiff::new(self.a.delta(d), self.b.delta(d))
    }
    fn intersect(self, o: SeqDiff) -> Option<SeqDiff> {
        Some(SeqDiff::new(self.a.intersect(o.a)?, self.b.intersect(o.b)?))
    }
    fn starts(self) -> (usize, usize) {
        (self.a.start, self.b.start)
    }
    fn ends(self) -> (usize, usize) {
        (self.a.end, self.b.end)
    }
    fn swap(self) -> SeqDiff {
        SeqDiff::new(self.b, self.a)
    }
    fn between(start: (usize, usize), end: (usize, usize)) -> SeqDiff {
        SeqDiff::new(Span::new(start.0, end.0), Span::new(start.1, end.1))
    }
}

/// JavaScript's whitespace, what `trim` and `\s` take.
fn js_space(c: u32) -> bool {
    matches!(c, 0x09..=0x0d | 0x20 | 0xa0 | 0x1680 | 0x2000..=0x200a | 0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000 | 0xfeff)
}

/// `String.prototype.trim`.
pub(crate) fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| js_space(c as u32))
}

fn utf16_len(s: &str) -> usize {
    if s.is_ascii() { s.len() } else { s.encode_utf16().count() }
}

/// JavaScript's `undefined` (NaN, once in a sum) among Myers' x values.
const NAN: i64 = i64::MIN;

/// Monaco's `FastInt32Array`, as it behaves: it holds 10 a side at first and doubles when a write goes past that; a read
/// past what it holds is `undefined`, a write past twice that is lost. That shows in which of equally short ways Myers
/// takes.
struct Diagonals {
    pos: Vec<i32>,
    neg: Vec<i32>,
}

impl Diagonals {
    #[inline]
    fn get(&self, k: isize) -> i64 {
        let (arr, i) = if k < 0 { (&self.neg, (-k - 1) as usize) } else { (&self.pos, k as usize) };
        arr.get(i).map_or(NAN, |v| i64::from(*v))
    }
    #[inline]
    fn set(&mut self, k: isize, v: i64) {
        let (arr, i) = if k < 0 { (&mut self.neg, (-k - 1) as usize) } else { (&mut self.pos, k as usize) };
        if i >= arr.len() {
            arr.resize(arr.len() * 2, 0);
        }
        if let Some(slot) = arr.get_mut(i) {
            *slot = if v == NAN { 0 } else { v as i32 };
        }
    }
}

/// Each diagonal's path: the index of its last snake plus one (0: none), and whether it's set at all, which Monaco's
/// paths don't tell apart either.
struct Paths {
    pos: Vec<u32>,
    neg: Vec<u32>,
}

impl Paths {
    #[inline]
    fn get(&self, k: isize) -> u32 {
        let (arr, i) = if k < 0 { (&self.neg, (-k - 1) as usize) } else { (&self.pos, k as usize) };
        arr.get(i).copied().unwrap_or(0)
    }
    #[inline]
    fn set(&mut self, k: isize, s: u32) {
        let (arr, i) = if k < 0 { (&mut self.neg, (-k - 1) as usize) } else { (&mut self.pos, k as usize) };
        if arr.len() <= i {
            arr.resize(i + 1, 0);
        }
        arr[i] = s;
    }
}

/// Myers' O(ND), one pass from the start (`MyersDiffAlgorithm`). `None`: past the deadline.
pub(crate) fn myers<T: PartialEq>(x: &[T], y: &[T], deadline: Instant) -> Option<Vec<SeqDiff>> {
    if x.is_empty() || y.is_empty() {
        return Some(vec![SeqDiff::new(Span::new(0, x.len()), Span::new(0, y.len()))]);
    }
    let (n, m) = (x.len() as i64, y.len() as i64);
    let snake = |mut i: i64, mut j: i64| {
        if i == NAN || j < 0 {
            return i;
        }
        while i < n && j < m && x[i as usize] == y[j as usize] {
            i += 1;
            j += 1;
        }
        i
    };
    let mut v = Diagonals { pos: vec![0; 10], neg: vec![0; 10] };
    let mut paths = Paths { pos: Vec::new(), neg: Vec::new() };
    // (previous, x, y, length), each previous an index plus one.
    let mut snakes: Vec<(u32, i64, i64, i64)> = Vec::new();
    v.set(0, snake(0, 0));
    if v.get(0) != 0 {
        snakes.push((0, 0, 0, v.get(0)));
        paths.set(0, 1);
    }
    let mut d = 0isize;
    let mut k;
    let (xn, ym) = (x.len() as isize, y.len() as isize);
    'search: loop {
        d += 1;
        if Instant::now() >= deadline {
            return None;
        }
        let lower = -d.min(ym + d % 2);
        let upper = d.min(xn + d % 2);
        k = lower;
        while k <= upper {
            let top = if k == upper { -1 } else { v.get(k + 1) };
            let left = match v.get(k - 1) {
                _ if k == lower => -1,
                NAN => NAN,
                l => l + 1,
            };
            let x0 = if top == NAN || left == NAN { NAN } else { top.max(left).min(n) };
            let y0 = if x0 == NAN { NAN } else { x0 - k as i64 };
            if x0 != NAN && (x0 > n || y0 > m) {
                k += 2;
                continue;
            }
            let end = snake(x0, y0);
            v.set(k, end);
            // NaN equals nothing, itself included.
            let last = if x0 != NAN && x0 == top { paths.get(k + 1) } else { paths.get(k - 1) };
            let here = if end == NAN || end != x0 {
                snakes.push((last, x0, y0, if end == NAN { NAN } else { end - x0 }));
                snakes.len() as u32
            } else {
                last
            };
            paths.set(k, here);
            let at = v.get(k);
            if at == n && at - k as i64 == m {
                break 'search;
            }
            k += 2;
        }
    }
    let mut out = Vec::new();
    let (mut last_x, mut last_y) = (n, m);
    let mut p = paths.get(k);
    loop {
        let s = (p > 0).then(|| snakes[p as usize - 1]);
        let (ex, ey) = s.map_or((0, 0), |s| (s.1 + s.3, s.2 + s.3));
        if ex != last_x || ey != last_y {
            out.push(SeqDiff::new(Span::new(ex as usize, last_x as usize), Span::new(ey as usize, last_y as usize)));
        }
        let Some(s) = s else { break };
        (last_x, last_y) = (s.1, s.2);
        p = s.0;
    }
    out.reverse();
    Some(out)
}

/// At least how many diagonals `myers` visits on `x` and `y`: each character one has more of than the other is an edit,
/// and edit `d` visits about half of `min(d, len)` of each side's.
fn myers_steps(x: &[u16], y: &[u16]) -> u64 {
    let below = |d: u64, len: u64| if d <= len { d * (d + 1) / 2 } else { len * (len + 1) / 2 + (d - len) * len };
    let (n, m) = (x.len() as u64, y.len() as u64);
    let steps = |d: u64| (below(d, n) + below(d, m)) / 2;
    let least = steps(n.abs_diff(m));
    if least > MYERS_MAX_STEPS || steps(n + m) <= MYERS_MAX_STEPS {
        return least;
    }
    let mut count = vec![0i32; 1 << 16];
    x.iter().for_each(|&u| count[usize::from(u)] += 1);
    y.iter().for_each(|&u| count[usize::from(u)] -= 1);
    steps(count.iter().map(|c| u64::from(c.unsigned_abs())).sum())
}

/// The longest common subsequence by dynamic programming, an equal pair worth `score` (1 without), walked back from the
/// end (`DynamicProgrammingDiffing`). `None`: past the deadline.
fn dynamic<T: PartialEq>(
    s1: &[T],
    s2: &[T],
    score: Option<&dyn Fn(usize, usize) -> f64>,
    deadline: Instant,
) -> Option<Vec<SeqDiff>> {
    let (n, m) = (s1.len(), s2.len());
    if n == 0 || m == 0 {
        return Some(vec![SeqDiff::new(Span::new(0, n), Span::new(0, m))]);
    }
    let at = |i: usize, j: usize| i * m + j;
    let mut lcs = vec![0f64; n * m];
    let mut dir = vec![0u8; n * m];
    let mut len = vec![0u32; n * m];
    for i in 0..n {
        if Instant::now() >= deadline {
            return None;
        }
        for j in 0..m {
            let h = if i == 0 { 0. } else { lcs[at(i - 1, j)] };
            let v = if j == 0 { 0. } else { lcs[at(i, j - 1)] };
            let ext = if s1[i] == s2[j] {
                let mut e = if i == 0 || j == 0 { 0. } else { lcs[at(i - 1, j - 1)] };
                // Prefer consecutive diagonals.
                if i > 0 && j > 0 && dir[at(i - 1, j - 1)] == 3 {
                    e += f64::from(len[at(i - 1, j - 1)]);
                }
                e + score.map_or(1., |f| f(i, j))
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
    let mut out = Vec::new();
    let (mut last_a, mut last_b) = (n as isize, m as isize);
    let mut report = |i: isize, j: isize, out: &mut Vec<SeqDiff>| {
        if i + 1 != last_a || j + 1 != last_b {
            out.push(SeqDiff::new(
                Span::new((i + 1) as usize, last_a as usize),
                Span::new((j + 1) as usize, last_b as usize),
            ));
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
    Some(out)
}

/// What the shifting heuristics ask of a sequence.
trait Seq {
    fn len(&self) -> usize;
    /// Equal as compared (lines: trimmed).
    fn same(&self, i: usize, j: usize) -> bool;
    /// Equal as they are.
    fn strongly_same(&self, i: usize, j: usize) -> bool;
    /// How good a place the cut before element `at` is for a change's edge.
    fn boundary(&self, at: usize) -> i64;
}

/// A text's lines, from a list or the editor's rope.
pub(crate) trait Lines {
    fn count(&self) -> usize;
    /// Line `i`, without its line break.
    fn line(&self, i: usize) -> Cow<'_, str>;
}

impl Lines for &[&str] {
    fn count(&self) -> usize {
        self.len()
    }
    fn line(&self, i: usize) -> Cow<'_, str> {
        Cow::Borrowed(self[i])
    }
}

impl Lines for Vec<&str> {
    fn count(&self) -> usize {
        self.len()
    }
    fn line(&self, i: usize) -> Cow<'_, str> {
        Cow::Borrowed(self[i])
    }
}

/// A side's lines: each one's trimmed text's number (or hash), and the lines as they are.
struct LineSeq<'a, H> {
    hash: &'a [H],
    lines: &'a dyn Lines,
}

fn indentation(line: &str) -> usize {
    line.bytes().take_while(|b| *b == b' ' || *b == b'\t').count()
}

impl<H: Eq> Seq for LineSeq<'_, H> {
    fn len(&self) -> usize {
        self.hash.len()
    }
    fn same(&self, i: usize, j: usize) -> bool {
        self.hash[i] == self.hash[j]
    }
    fn strongly_same(&self, i: usize, j: usize) -> bool {
        self.lines.line(i) == self.lines.line(j)
    }
    fn boundary(&self, at: usize) -> i64 {
        let before = if at == 0 { 0 } else { indentation(&self.lines.line(at - 1)) };
        let after = if at == self.lines.count() { 0 } else { indentation(&self.lines.line(at)) };
        1000 - (before + after) as i64
    }
}

/// `optimizeSequenceDiffs`.
fn optimize(s1: &impl Seq, s2: &impl Seq, diffs: Vec<SeqDiff>) -> Vec<SeqDiff> {
    let diffs = join_by_shifting(s1, s2, diffs);
    let diffs = join_by_shifting(s1, s2, diffs);
    shift_to_boundaries(s1, s2, diffs)
}

/// A lone insertion or deletion moved left as far as its elements repeat, joined to the change before when it reaches
/// it; then right, joined to the one after (`joinSequenceDiffsByShifting`).
fn join_by_shifting(s1: &impl Seq, s2: &impl Seq, diffs: Vec<SeqDiff>) -> Vec<SeqDiff> {
    if diffs.is_empty() {
        return diffs;
    }
    let mut result: Vec<SeqDiff> = vec![diffs[0]];
    for &cur in &diffs[1..] {
        let prev = *result.last().expect("one at least");
        let mut cur = cur;
        if cur.a.is_empty() || cur.b.is_empty() {
            let length = cur.a.start - prev.a.end;
            let mut d = 1;
            while d <= length {
                if !s1.same(cur.a.start - d, cur.a.end - d) || !s2.same(cur.b.start - d, cur.b.end - d) {
                    break;
                }
                d += 1;
            }
            d -= 1;
            if d == length {
                *result.last_mut().expect("one at least") = SeqDiff::new(
                    Span::new(prev.a.start, cur.a.end - length),
                    Span::new(prev.b.start, cur.b.end - length),
                );
                continue;
            }
            cur = cur.delta(-(d as isize));
        }
        result.push(cur);
    }
    let mut out = Vec::with_capacity(result.len());
    for i in 0..result.len() - 1 {
        let next = result[i + 1];
        let mut cur = result[i];
        if cur.a.is_empty() || cur.b.is_empty() {
            let length = next.a.start - cur.a.end;
            let mut d = 0;
            while d < length {
                if !s1.strongly_same(cur.a.start + d, cur.a.end + d)
                    || !s2.strongly_same(cur.b.start + d, cur.b.end + d)
                {
                    break;
                }
                d += 1;
            }
            if d == length {
                result[i + 1] = SeqDiff::new(
                    Span::new(cur.a.start + length, next.a.end),
                    Span::new(cur.b.start + length, next.b.end),
                );
                continue;
            }
            if d > 0 {
                cur = cur.delta(d as isize);
            }
        }
        out.push(cur);
    }
    out.push(*result.last().expect("one at least"));
    out
}

/// Each lone insertion (or deletion) slid, within its repeats and its neighbours, to the place whose edges score best
/// (`shiftSequenceDiffs`).
fn shift_to_boundaries(s1: &impl Seq, s2: &impl Seq, mut diffs: Vec<SeqDiff>) -> Vec<SeqDiff> {
    for i in 0..diffs.len() {
        let prev = i.checked_sub(1).map(|p| diffs[p]);
        let next = diffs.get(i + 1).copied();
        let valid1 = Span::new(prev.map_or(0, |p| p.a.end + 1), next.map_or(s1.len(), |n| n.a.start.wrapping_sub(1)));
        let valid2 = Span::new(prev.map_or(0, |p| p.b.end + 1), next.map_or(s2.len(), |n| n.b.start.wrapping_sub(1)));
        let d = diffs[i];
        if d.a.is_empty() {
            diffs[i] = shift(d, s1, s2, valid1, valid2);
        } else if d.b.is_empty() {
            diffs[i] = shift(d.swap(), s2, s1, valid2, valid1).swap();
        }
    }
    diffs
}

/// `shiftDiffToBetterPosition`, for an insertion: `d.b` of `s2` put in at `d.a.start` of `s1`.
fn shift(d: SeqDiff, s1: &impl Seq, s2: &impl Seq, valid1: Span, valid2: Span) -> SeqDiff {
    const MAX: isize = 100;
    let (a, s, e) = (d.a.start as isize, d.b.start as isize, d.b.end as isize);
    let (v1s, v1e, v2s, v2e) = (valid1.start as isize, valid1.end as isize, valid2.start as isize, valid2.end as isize);
    let mut before = 1;
    while a - before >= v1s
        && s - before >= v2s
        && s2.strongly_same((s - before) as usize, (e - before) as usize)
        && before < MAX
    {
        before += 1;
    }
    before -= 1;
    let mut after = 0;
    while a + after < v1e
        && e + after < v2e
        && s2.strongly_same((s + after) as usize, (e + after) as usize)
        && after < MAX
    {
        after += 1;
    }
    if before == 0 && after == 0 {
        return d;
    }
    let (mut best, mut best_score) = (0, -1);
    for delta in -before..=after {
        let score =
            s1.boundary((a + delta) as usize) + s2.boundary((s + delta) as usize) + s2.boundary((e + delta) as usize);
        if score > best_score {
            (best, best_score) = (delta, score);
        }
    }
    d.delta(best)
}

/// Two changes with at most four non-blank characters of unchanged lines between them are one, when either is more
/// than five lines (`removeVeryShortMatchingLinesBetweenDiffs`).
fn join_across_short_lines(old: &dyn Lines, diffs: Vec<SeqDiff>) -> Vec<SeqDiff> {
    let mut diffs = diffs;
    if diffs.is_empty() {
        return diffs;
    }
    let short = |range: Span| {
        let mut n = 0;
        for i in range.start..range.end {
            // JS's `length`: UTF-16 units, an emoji two.
            n += old.line(i).chars().filter(|c| !js_space(*c as u32)).map(char::len_utf16).sum::<usize>();
            if n > 4 {
                return false;
            }
        }
        true
    };
    for _ in 0..=10 {
        let mut again = false;
        let mut result = vec![diffs[0]];
        for &cur in &diffs[1..] {
            let last = *result.last().expect("one at least");
            if short(Span::new(last.a.end, cur.a.start))
                && (last.a.len() + last.b.len() > 5 || cur.a.len() + cur.b.len() > 5)
            {
                again = true;
                *result.last_mut().expect("one at least") = last.join(cur);
            } else {
                result.push(cur);
            }
        }
        diffs = result;
        if !again {
            break;
        }
    }
    diffs
}

/// A place in a text: 1-based line and column, columns in UTF-16 units (Monaco's `Position`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Pos {
    pub(crate) line: usize,
    pub(crate) col: usize,
}

/// From `start` to `end` (Monaco's `Range`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TextRange {
    pub(crate) start: Pos,
    pub(crate) end: Pos,
}

/// The characters `old` of the old text became `new` of the new (Monaco's `RangeMapping`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Inner {
    pub(crate) old: TextRange,
    pub(crate) new: TextRange,
}

impl Inner {
    /// Moved down `by` lines on the new side.
    pub(crate) fn moved(self, by: isize) -> Inner {
        let m = |p: Pos| Pos { line: p.line.wrapping_add_signed(by), col: p.col };
        Inner { old: self.old, new: TextRange { start: m(self.new.start), end: m(self.new.end) } }
    }
}

/// Lines `old` became `new` (0-based, end exclusive), and the characters that changed in them (Monaco's
/// `DetailedLineRangeMapping`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LineChange {
    pub(crate) old: Range<usize>,
    pub(crate) new: Range<usize>,
    pub(crate) inner: Vec<Inner>,
}

/// Part of a text as one run of UTF-16 units, lines joined by `\n` (`LinesSliceCharSequence`).
struct Slice {
    units: Vec<u16>,
    /// Where each line's units start.
    first: Vec<usize>,
    /// The column (0-based) each line's units start at in it, and how much leading whitespace was left out.
    line_start: Vec<usize>,
    trimmed: Vec<usize>,
    start_line: usize,
}

impl Slice {
    fn new(lines: &dyn Lines, range: TextRange, whitespace: bool) -> Self {
        let mut s = Slice {
            units: Vec::new(),
            first: vec![0],
            line_start: Vec::new(),
            trimmed: Vec::new(),
            start_line: range.start.line,
        };
        for n in range.start.line..=range.end.line {
            let mut line: Vec<u16> = lines.line(n - 1).encode_utf16().collect();
            let mut start = 0;
            if n == range.start.line && range.start.col > 1 {
                start = range.start.col - 1;
                line.drain(..start.min(line.len()));
            }
            s.line_start.push(start);
            let mut trimmed = 0;
            if !whitespace {
                let kept = trim16(&line);
                trimmed = line.iter().take_while(|u| js_space(u32::from(**u))).count();
                line = kept.to_vec();
            }
            s.trimmed.push(trimmed);
            let len = if n == range.end.line {
                (range.end.col as isize - 1 - start as isize - trimmed as isize).min(line.len() as isize).max(0)
                    as usize
            } else {
                line.len()
            };
            s.units.extend_from_slice(&line[..len]);
            if n < range.end.line {
                s.units.push(u16::from(b'\n'));
                s.first.push(s.units.len());
            }
        }
        s
    }

    fn translate(&self, offset: usize, left: bool) -> Pos {
        let i = self.first.partition_point(|&v| v <= offset) - 1;
        let in_line = offset - self.first[i];
        let ws = if in_line == 0 && left { 0 } else { self.trimmed[i] };
        Pos { line: self.start_line + i, col: 1 + self.line_start[i] + in_line + ws }
    }

    fn translate_range(&self, r: Span) -> TextRange {
        let (a, b) = (self.translate(r.start, false), self.translate(r.end, true));
        if b < a { TextRange { start: b, end: b } } else { TextRange { start: a, end: b } }
    }

    fn word(&self, at: usize) -> Option<Span> {
        let w = |u: u16| u8::try_from(u).is_ok_and(|b| b.is_ascii_alphanumeric());
        if at >= self.units.len() || !w(self.units[at]) {
            return None;
        }
        let mut start = at;
        while start > 0 && w(self.units[start - 1]) {
            start -= 1;
        }
        let mut end = at;
        while end < self.units.len() && w(self.units[end]) {
            end += 1;
        }
        Some(Span::new(start, end))
    }

    fn count_lines(&self, r: Span) -> usize {
        self.translate(r.end, false).line - self.translate(r.start, false).line
    }

    fn full_lines(&self, r: Span) -> Span {
        let start = self.first[self.first.partition_point(|&x| x <= r.start) - 1];
        let end = self.first.get(self.first.partition_point(|&x| x < r.end)).copied().unwrap_or(self.units.len());
        Span::new(start, end)
    }

    /// The units of `r` without whitespace at either end.
    fn trimmed_text(&self, r: Span) -> &[u16] {
        trim16(&self.units[r.start..r.end])
    }
}

fn category(u: Option<u16>) -> u8 {
    match u {
        Some(10) => 8,
        Some(13) => 7,
        Some(32 | 9) => 6,
        Some(97..=122) => 0,
        Some(65..=90) => 1,
        Some(48..=57) => 2,
        None => 3,
        Some(44 | 59) => 5,
        Some(_) => 4,
    }
}

impl Seq for Slice {
    fn len(&self) -> usize {
        self.units.len()
    }
    fn same(&self, i: usize, j: usize) -> bool {
        self.units[i] == self.units[j]
    }
    fn strongly_same(&self, i: usize, j: usize) -> bool {
        self.units[i] == self.units[j]
    }
    fn boundary(&self, at: usize) -> i64 {
        const SCORE: [i64; 9] = [0, 0, 0, 10, 2, 30, 3, 10, 10];
        let prev = category(at.checked_sub(1).map(|i| self.units[i]));
        let next = category(self.units.get(at).copied());
        if prev == 7 && next == 8 {
            return 0;
        }
        if prev == 8 {
            return 150;
        }
        let mut score = 0;
        if prev != next {
            score += 10;
            if prev == 0 && next == 1 {
                score += 1;
            }
        }
        score + SCORE[prev as usize] + SCORE[next as usize]
    }
}

/// The equal runs around `diffs` (`SequenceDiff.invert`).
fn invert(diffs: &[SeqDiff], len1: usize) -> Vec<SeqDiff> {
    let mut out = Vec::with_capacity(diffs.len() + 1);
    for i in 0..=diffs.len() {
        let a = i.checked_sub(1).map(|p| diffs[p]);
        let b = diffs.get(i);
        let start = a.map_or((0, 0), SeqDiff::ends);
        let tail = |a: Option<SeqDiff>| {
            (len1, (a.map_or(0, |a| a.b.end as isize - a.a.end as isize) + len1 as isize) as usize)
        };
        let end = b.map_or_else(|| tail(a), |b| b.starts());
        out.push(SeqDiff::between(start, end));
    }
    out
}

/// `mergeSequenceDiffs`.
fn merge(d1: Vec<SeqDiff>, d2: Vec<SeqDiff>) -> Vec<SeqDiff> {
    let (mut d1, mut d2): (VecDeque<SeqDiff>, VecDeque<SeqDiff>) = (d1.into(), d2.into());
    let mut out: Vec<SeqDiff> = Vec::new();
    while !d1.is_empty() || !d2.is_empty() {
        let next = match (d1.front(), d2.front()) {
            (Some(a), b) if b.is_none_or(|b| a.a.start < b.a.start) => d1.pop_front(),
            _ => d2.pop_front(),
        }
        .expect("one is left");
        match out.last_mut() {
            Some(last) if last.a.end >= next.a.start => *last = last.join(next),
            _ => out.push(next),
        }
    }
    out
}

/// A change that leaves less than a third of a word it touches unchanged takes the whole word
/// (`extendDiffsToEntireWordIfAppropriate`).
fn extend_to_words(s1: &Slice, s2: &Slice, diffs: Vec<SeqDiff>) -> Vec<SeqDiff> {
    let mut equal: VecDeque<SeqDiff> = invert(&diffs, s1.len()).into();
    let mut additional = Vec::new();
    let mut last = (0, 0);
    let mut scan = |pair: (usize, usize), mapping: SeqDiff, equal: &mut VecDeque<SeqDiff>| {
        if pair.0 < last.0 || pair.1 < last.1 {
            return;
        }
        let (Some(w1), Some(w2)) = (s1.word(pair.0), s2.word(pair.1)) else { return };
        let mut w = SeqDiff::new(w1, w2);
        let part = w.intersect(mapping).expect("the pair is in both");
        let (mut eq1, mut eq2) = (part.a.len(), part.b.len());
        while let Some(&next) = equal.front() {
            if !(next.a.intersects(w.a) || next.b.intersects(w.b)) {
                break;
            }
            let (Some(v1), Some(v2)) = (s1.word(next.a.start), s2.word(next.b.start)) else { break };
            let v = SeqDiff::new(v1, v2);
            if let Some(part) = v.intersect(next) {
                eq1 += part.a.len();
                eq2 += part.b.len();
            }
            w = w.join(v);
            if w.a.end >= next.a.end {
                equal.pop_front();
            } else {
                break;
            }
        }
        if (eq1 + eq2) * 3 < (w.a.len() + w.b.len()) * 2 {
            additional.push(w);
        }
        last = w.ends();
    };
    while let Some(next) = equal.pop_front() {
        if next.a.is_empty() {
            continue;
        }
        scan(next.starts(), next, &mut equal);
        scan((next.a.end - 1, next.b.end - 1), next, &mut equal);
    }
    merge(diffs, additional)
}

/// Changes two characters or fewer apart are one (`removeShortMatches`).
fn join_close(diffs: Vec<SeqDiff>) -> Vec<SeqDiff> {
    let mut out: Vec<SeqDiff> = Vec::with_capacity(diffs.len());
    for s in diffs {
        match out.last_mut() {
            Some(last) if s.a.start - last.a.end <= 2 || s.b.start - last.b.end <= 2 => *last = last.join(s),
            _ => out.push(s),
        }
    }
    out
}

/// Long changes a few characters apart are one, and a change of many characters takes in a line's short start or end
/// (`removeVeryShortMatchingTextBetweenLongDiffs`).
fn join_long(s1: &Slice, s2: &Slice, diffs: Vec<SeqDiff>) -> Vec<SeqDiff> {
    let mut diffs = diffs;
    if diffs.is_empty() {
        return diffs;
    }
    let weight = |lines: usize, len: usize| ((lines * 40 + len) as f64).min(130.);
    let side = |s: &Slice, r: Span| weight(s.count_lines(r), r.len()).powf(1.5);
    let size = |d: SeqDiff| (side(s1, d.a) + side(s2, d.b)).powf(1.5);
    for _ in 0..=10 {
        let mut again = false;
        let mut result = vec![diffs[0]];
        for &cur in &diffs[1..] {
            let last = *result.last().expect("one at least");
            let gap = Span::new(last.a.end, cur.a.start);
            let join = s1.count_lines(gap) <= 5 && gap.len() <= 500 && {
                let t = s1.trimmed_text(gap);
                t.len() <= 20
                    && !t.contains(&10)
                    && !t.contains(&13)
                    && size(last) + size(cur) > 130f64.powf(1.5).powf(1.5) * 1.3
            };
            if join {
                again = true;
                *result.last_mut().expect("one at least") = last.join(cur);
            } else {
                result.push(cur);
            }
        }
        diffs = result;
        if !again {
            break;
        }
    }
    let mut out: Vec<SeqDiff> = Vec::with_capacity(diffs.len());
    for (i, &cur) in diffs.iter().enumerate() {
        let (prev, next) = (i.checked_sub(1).map(|p| diffs[p]), diffs.get(i + 1));
        let mut d = cur;
        let changed = |t: &[u16]| !t.is_empty() && trim16(t).len() <= 3 && cur.a.len() + cur.b.len() > 100;
        let full = s1.full_lines(cur.a);
        let prefix = &s1.units[full.start..cur.a.start];
        if changed(prefix) {
            d.a.start -= prefix.len();
            d.b.start = d.b.start.saturating_sub(prefix.len());
        }
        let suffix = &s1.units[cur.a.end..full.end];
        if changed(suffix) {
            d.a.end += suffix.len();
            d.b.end += suffix.len();
        }
        let space =
            SeqDiff::between(prev.map_or((0, 0), |p| p.ends()), next.map_or((usize::MAX, usize::MAX), |n| n.starts()));
        let r = d.intersect(space).unwrap_or(d);
        match out.last_mut() {
            Some(last) if r.starts() == last.ends() => *last = last.join(r),
            _ => out.push(r),
        }
    }
    out
}

fn trim16(t: &[u16]) -> &[u16] {
    let lead = t.iter().take_while(|u| js_space(u32::from(**u))).count();
    let tail = t[lead..].iter().rev().take_while(|u| js_space(u32::from(**u))).count();
    &t[lead..t.len() - tail]
}

/// A run of changed characters and the lines it puts in a change (`getLineRangeMapping`'s).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Item {
    pub(crate) inner: Inner,
    pub(crate) old: Range<usize>,
    pub(crate) new: Range<usize>,
}

impl Item {
    /// Moved down `by` lines on the new side.
    pub(crate) fn moved(&self, by: isize) -> Item {
        let n = &self.new;
        Item {
            inner: self.inner.moved(by),
            old: self.old.clone(),
            new: n.start.wrapping_add_signed(by)..n.end.wrapping_add_signed(by),
        }
    }
}

/// A change of lines, or an equal line whose whitespace changed, and its runs of changed characters.
pub(crate) type Unit = (SeqDiff, Vec<Item>);

/// Runs of changed characters as the changes of lines they're on, each joined to the one before when their lines touch
/// (`lineRangeMappingFromRangeMappings`).
pub(crate) fn group<'a>(items: impl IntoIterator<Item = &'a Item>) -> Vec<LineChange> {
    let touch = |a: &Range<usize>, b: &Range<usize>| a.start <= b.end && b.start <= a.end;
    let join = |a: &Range<usize>, b: &Range<usize>| a.start.min(b.start)..a.end.max(b.end);
    // Each group's first item, its last, and its runs.
    let mut groups: Vec<(&Item, &Item, Vec<Inner>)> = Vec::new();
    for item in items {
        match groups.last_mut() {
            Some((_, last, list)) if touch(&last.old, &item.old) || touch(&last.new, &item.new) => {
                *last = item;
                list.push(item.inner);
            }
            _ => groups.push((item, item, vec![item.inner])),
        }
    }
    groups
        .into_iter()
        .map(|(first, last, inner)| LineChange {
            old: join(&first.old, &last.old),
            new: join(&first.new, &last.new),
            inner,
        })
        .collect()
}

/// Each line's trimmed text as a number, the same number for the same text on either side.
fn hashes(old: &[&str], new: &[&str]) -> (Vec<u32>, Vec<u32>) {
    let mut ids: HashMap<&str, u32> = HashMap::with_capacity(old.len() + new.len());
    let mut out = (Vec::with_capacity(old.len()), Vec::with_capacity(new.len()));
    for (lines, list) in [(old, &mut out.0), (new, &mut out.1)] {
        for l in lines {
            let next = ids.len() as u32;
            list.push(*ids.entry(js_trim(l)).or_insert(next));
        }
    }
    out
}

/// The whole text as one change, as Monaco shows a diff that timed out (`None`, when a side has no lines).
fn whole(old: &dyn Lines, new: &dyn Lines) -> Vec<LineChange> {
    let (n, m) = (old.count(), new.count());
    if n == 0 || m == 0 {
        return vec![LineChange { old: 0..n, new: 0..m, inner: Vec::new() }];
    }
    let end = |lines: &dyn Lines, n: usize| Pos { line: n, col: utf16_len(&lines.line(n - 1)) + 1 };
    let start = Pos { line: 1, col: 1 };
    let inner = Inner { old: TextRange { start, end: end(old, n) }, new: TextRange { start, end: end(new, m) } };
    vec![LineChange { old: 0..n, new: 0..m, inner: vec![inner] }]
}

/// Everything that changed between two texts, Monaco's way, its lines lined up by the weighted dynamic programming
/// under `DP_MAX_LINES` lines and by Myers past it. Past the deadline, the whole text is one change.
pub(crate) fn diff(old: &[&str], new: &[&str], ignore_whitespace: bool, deadline: Instant) -> Vec<LineChange> {
    if old.len() <= 1 && old == new {
        return Vec::new();
    }
    // A text with no lines (a file added or deleted, or empty) is Monaco's one empty line, and the same change.
    if old.is_empty()
        || new.is_empty()
        || (old.len() == 1 && old[0].is_empty())
        || (new.len() == 1 && new[0].is_empty())
    {
        return whole(&old, &new);
    }
    let (ha, hb) = hashes(old, new);
    let aligned = if ha.len() + hb.len() < DP_MAX_LINES {
        let score = |i: usize, j: usize| {
            if old[i] == new[j] {
                if new[j].is_empty() { 0.1 } else { 1. + (1. + utf16_len(new[j]) as f64).ln() }
            } else {
                0.99
            }
        };
        dynamic(&ha, &hb, Some(&score), deadline)
    } else {
        myers(&ha, &hb, deadline)
    };
    let t = Texts { old: &old, new: &new, ignore_whitespace };
    let Some(aligned) = aligned else { return whole(&old, &new) };
    let diffs = t.line_diffs(&ha, &hb, aligned);
    let mut units = Vec::new();
    if t.units(&diffs, (0, 0), (old.len(), new.len()), deadline, &mut units).is_none() {
        return whole(&old, &new);
    }
    group(units.iter().flat_map(|u| &u.1))
}

/// The two texts' lines, and whether whitespace counts.
pub(crate) struct Texts<'a> {
    pub(crate) old: &'a dyn Lines,
    pub(crate) new: &'a dyn Lines,
    pub(crate) ignore_whitespace: bool,
}

impl Texts<'_> {
    fn line_len(lines: &dyn Lines, line: usize) -> usize {
        utf16_len(&lines.line(line - 1))
    }

    /// The end of line `line` (`normalizePosition` of its last column).
    fn line_end(lines: &dyn Lines, line: usize) -> Pos {
        let n = lines.count();
        if line < 1 {
            return Pos { line: 1, col: 1 };
        }
        if line > n {
            return Pos { line: n, col: Self::line_len(lines, n) + 1 };
        }
        Pos { line, col: Self::line_len(lines, line) + 1 }
    }

    /// The characters of a change of lines (`LineRangeMapping.toRangeMapping2`).
    fn char_ranges(&self, d: SeqDiff) -> (TextRange, TextRange) {
        let (o, n) = (self.old, self.new);
        let (oe, ne) = (d.a.end + 1, d.b.end + 1);
        if oe <= o.count() && ne <= n.count() {
            let r = |s: usize, e: usize| TextRange { start: Pos { line: s + 1, col: 1 }, end: Pos { line: e, col: 1 } };
            return (r(d.a.start, oe), r(d.b.start, ne));
        }
        if !d.a.is_empty() && !d.b.is_empty() {
            let r = |lines: &dyn Lines, s: usize, e: usize| TextRange {
                start: Pos { line: s + 1, col: 1 },
                end: Self::line_end(lines, e - 1),
            };
            return (r(o, d.a.start, oe), r(n, d.b.start, ne));
        }
        // An insertion or deletion at the end: from the end of the line before.
        let r = |lines: &dyn Lines, s: usize, e: usize| TextRange {
            start: Self::line_end(lines, s),
            end: Self::line_end(lines, e - 1),
        };
        (r(o, d.a.start, oe), r(n, d.b.start, ne))
    }

    /// A change of lines compared character by character (`refineDiff`), each run with its lines. `None`: past the
    /// deadline.
    pub(crate) fn refine(&self, d: SeqDiff, deadline: Instant) -> Option<Vec<Item>> {
        let (r1, r2) = self.char_ranges(d);
        let ws = !self.ignore_whitespace;
        let (s1, s2) = (Slice::new(self.old, r1, ws), Slice::new(self.new, r2, ws));
        let diffs = if s1.len() + s2.len() < DP_MAX_CHARS {
            dynamic(&s1.units, &s2.units, None, deadline)
        } else if myers_steps(&s1.units, &s2.units) > MYERS_MAX_STEPS {
            let same = s1.units.iter().zip(&s2.units).take_while(|(a, b)| a == b).count();
            Some(vec![SeqDiff::new(Span::new(same, s1.len()), Span::new(same, s2.len()))])
        } else {
            myers(&s1.units, &s2.units, deadline)
        };
        let diffs = optimize(&s1, &s2, diffs?);
        let diffs = extend_to_words(&s1, &s2, diffs);
        let diffs = join_close(diffs);
        let diffs = join_long(&s1, &s2, diffs);
        Some(
            diffs
                .into_iter()
                .map(|d| {
                    let inner = Inner { old: s1.translate_range(d.a), new: s2.translate_range(d.b) };
                    let (old, new) = self.lines_of(&inner);
                    Item { inner, old, new }
                })
                .collect(),
        )
    }

    /// The lines a run of changed characters is on (`getLineRangeMapping`): not the line it starts at the end of, nor
    /// the one it ends at the start of.
    fn lines_of(&self, m: &Inner) -> (Range<usize>, Range<usize>) {
        let (o, n) = (m.old, m.new);
        let mut end = 0isize;
        if n.end.col == 1 && o.end.col == 1 && o.start.line <= o.end.line && n.start.line <= n.end.line {
            end = -1;
        }
        let mut start = 0;
        if n.start.col > Self::line_len(self.new, n.start.line)
            && o.start.col > Self::line_len(self.old, o.start.line)
            && o.start.line as isize <= o.end.line as isize + end
            && n.start.line as isize <= n.end.line as isize + end
        {
            start = 1;
        }
        let r = |a: usize, b: usize| (a + start - 1)..((b as isize + end) as usize);
        (r(o.start.line, o.end.line), r(n.start.line, n.end.line))
    }

    /// The line changes after the heuristics, from how the lines line up; `ha` and `hb` tell lines apart by their
    /// trimmed text.
    pub(crate) fn line_diffs<H: Eq>(&self, ha: &[H], hb: &[H], aligned: Vec<SeqDiff>) -> Vec<SeqDiff> {
        let (s1, s2) = (LineSeq { hash: ha, lines: self.old }, LineSeq { hash: hb, lines: self.new });
        let diffs = optimize(&s1, &s2, aligned);
        join_across_short_lines(self.old, diffs)
    }

    /// The units of the equal lines `a..a + len` and `b..`: those whose whitespace changed, compared character by
    /// character. `None`: past the deadline.
    fn equal_units(&self, a: usize, b: usize, len: usize, deadline: Instant, out: &mut Vec<Unit>) -> Option<()> {
        if self.ignore_whitespace {
            return Some(());
        }
        for i in 0..len {
            if self.old.line(a + i) != self.new.line(b + i) {
                let d = SeqDiff::new(Span::new(a + i, a + i + 1), Span::new(b + i, b + i + 1));
                out.push((d, self.refine(d, deadline)?));
            }
        }
        Some(())
    }

    /// The units from `from` to `to` (old line, new line), `diffs` the changes between, in order. `None`: past the
    /// deadline.
    pub(crate) fn units(
        &self,
        diffs: &[SeqDiff],
        from: (usize, usize),
        to: (usize, usize),
        deadline: Instant,
        out: &mut Vec<Unit>,
    ) -> Option<()> {
        let (mut a, mut b) = from;
        for &d in diffs {
            self.equal_units(a, b, d.a.start - a, deadline, out)?;
            (a, b) = (d.a.end, d.b.end);
            out.push((d, self.refine(d, deadline)?));
        }
        self.equal_units(a, b, to.0 - a, deadline, out)
    }

    /// The whole text as one change.
    pub(crate) fn whole(&self) -> Vec<LineChange> {
        whole(self.old, self.new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;
    use std::time::Duration;

    fn changes(a: &str, b: &str) -> Vec<(Range<usize>, Range<usize>)> {
        let (a, b): (Vec<&str>, Vec<&str>) = (a.split('\n').collect(), b.split('\n').collect());
        diff(&a, &b, false, Instant::now() + Duration::from_secs(5)).into_iter().map(|c| (c.old, c.new)).collect()
    }

    const OLD: &str = "---\ntitle: Gallery release notes\nversion: 1.0\ndate: 2026-03-02\ntags: [gallery, spring]\ndraft: true\n---\n\n# Gallery 1.0\n\nThe first hang of the **Harbour Lights** collection.\n\n- Twelve photographs of the harbour\n- A printed ferry timetable\n\n> Opening night is Saturday.";
    const NEW: &str = "---\ntitle: Gallery release notes\nversion: 1.1\ndate: 2026-06-14\ntags: [gallery, summer, night]\ndraft: false\n---\n\n# Gallery 1.1\n\nThe summer hang of the **Harbour Lights** collection.\n\n- Twelve photographs of the harbour\n- Six new night photographs\n- The summer ferry timetable, with fares\n\n| Room | Theme |\n| --- | --- |\n| Main hall | The harbour at dawn |\n| East room | After dark |\n\n> Night walks start on Friday.";

    /// The report's file: Monaco (CEF) pairs the old blank line with the new one before the quote, so the two quotes
    /// line up as a changed line, where Myers kept the first blank and showed the quote removed and the table added.
    /// The ranges are what Monaco 0.57's `DefaultLinesDiffComputer` gives for these two texts.
    #[test]
    fn a_blank_line_pairs_with_the_later_blank_as_monaco_does() {
        assert_eq!(
            changes(OLD, NEW),
            [(2..6, 2..6), (8..9, 8..9), (10..11, 10..11), (13..14, 13..20), (15..16, 21..22)]
        );
    }

    #[test]
    fn a_gap_of_short_lines_counts_utf16_units_as_monaco() {
        let d = |a: (usize, usize), b: (usize, usize)| SeqDiff { a: Span::new(a.0, a.1), b: Span::new(b.0, b.1) };
        let long = d((0, 6), (0, 6));
        let next = |gap: &'static str| {
            let old: Vec<&str> = vec!["x", "x", "x", "x", "x", "x", gap, "y"];
            join_across_short_lines(&old, vec![long, d((7, 8), (7, 8))]).len()
        };
        assert_eq!(next("ab c"), 1, "three non-blank characters: one change");
        assert_eq!(next("😀😀😀"), 2, "three emoji are six units: two changes");
    }

    #[test]
    fn an_insertion_slides_to_its_least_indented_edges() {
        // Monaco's: the blank line and the new function, after the closing brace (its old 3..3 → new 3..7).
        let old = "fn a() {\n    x();\n}\n\nfn c() {}";
        let new = "fn a() {\n    x();\n}\n\nfn b() {\n    y();\n}\n\nfn c() {}";
        assert_eq!(changes(old, new), [(3..3, 3..7)]);
    }

    #[test]
    fn monacos_myers_takes_the_first_of_equally_short_paths() {
        assert_eq!(
            myers(&[1, 2, 3], &[1, 3], Instant::now() + Duration::from_secs(1)),
            Some(vec![SeqDiff::new(Span::new(1, 2), Span::new(1, 1))])
        );
        let ab = myers(&b"abcabba"[..], &b"cbabac"[..], Instant::now() + Duration::from_secs(1)).unwrap();
        let (n, m) = ab.iter().fold((0, 0), |(n, m), d| (n + d.a.len(), m + d.b.len()));
        assert_eq!((n, m), (3, 2), "a shortest edit script");
    }
}

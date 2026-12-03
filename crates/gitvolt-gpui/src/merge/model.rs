//! The merge tool's model, pure (`ui/src/conflicts/model.ts`, `lineMarks.ts`, `sides.ts`). The output is the
//! merged text: the common parts as they are, each conflict region filled with its ticked lines, the side
//! ticked first going first. Every conflict line carries its own terminator, so the output is them joined;
//! the file's line ending goes in only after a ticked line without one that another ticked line follows.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Side {
    Current,
    Incoming,
}

impl Side {
    fn other(self) -> Self {
        match self {
            Side::Current => Side::Incoming,
            Side::Incoming => Side::Current,
        }
    }

    pub(crate) fn index(self) -> usize {
        match self {
            Side::Current => 0,
            Side::Incoming => 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ConflictSegment {
    pub(super) id: u32,
    pub(super) current: Vec<String>,
    pub(super) incoming: Vec<String>,
}

impl ConflictSegment {
    pub(super) fn of(&self, side: Side) -> &[String] {
        match side {
            Side::Current => &self.current,
            Side::Incoming => &self.incoming,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Segment {
    Common(String),
    Conflict(ConflictSegment),
}

/// A region's ticks. `first`: whose lines go first in the output, the side that got a tick first. A side
/// whose last tick goes and that is ticked again comes after the other. `None`: Current's go first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Pick {
    current: Vec<bool>,
    incoming: Vec<bool>,
    first: Option<Side>,
}

impl Pick {
    pub(super) fn of(&self, side: Side) -> &[bool] {
        match side {
            Side::Current => &self.current,
            Side::Incoming => &self.incoming,
        }
    }

    fn set(&mut self, side: Side, flags: Vec<bool>) {
        match side {
            Side::Current => self.current = flags,
            Side::Incoming => self.incoming = flags,
        }
    }

    pub(crate) fn any(&self) -> bool {
        self.current.iter().any(|b| *b) || self.incoming.iter().any(|b| *b)
    }
}

pub(super) type Picks = BTreeMap<u32, Pick>;

/// A region's place in the output: its 1-based first line and its line count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OutRegion {
    pub(super) id: u32,
    pub(super) start: usize,
    pub(super) lines: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CheckState {
    All,
    None,
    Some,
}

/// A pane's region: `start` is 1-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PaneRegion {
    pub(super) id: u32,
    pub(super) start: usize,
    pub(super) lines: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PaneData {
    pub(super) text: String,
    pub(super) regions: Vec<PaneRegion>,
}

impl PaneData {
    /// The region holding line `line` (1-based), and the line's index in it.
    pub(super) fn region_at(&self, line: usize) -> Option<(u32, usize)> {
        self.regions
            .iter()
            .find(|g| g.lines > 0 && line >= g.start && line < g.start + g.lines)
            .map(|g| (g.id, line - g.start))
    }
}

/// `ConflictFilePayload`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConflictFile {
    pub(super) path: String,
    pub(super) kind: String,
    pub(super) text: bool,
    pub(super) segments: Vec<Segment>,
    pub(super) current: Option<PaneData>,
    pub(super) incoming: Option<PaneData>,
    pub(super) label_current: String,
    pub(super) label_incoming: String,
    pub(super) eol: String,
    pub(super) base: Option<String>,
}

impl ConflictFile {
    /// The core's answer; `None`: the file isn't conflicted.
    pub(super) fn of(v: &Value) -> Option<Self> {
        if !v.is_object() {
            return None;
        }
        let strs = |x: &Value| {
            x.as_array()
                .map_or(Vec::new(), |a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect::<Vec<_>>())
        };
        let segments = v["segments"].as_array().map_or(Vec::new(), |list| {
            list.iter()
                .map(|s| {
                    if s["kind"] == "conflict" {
                        Segment::Conflict(ConflictSegment {
                            id: s["id"].as_u64().unwrap_or(0) as u32,
                            current: strs(&s["current"]),
                            incoming: strs(&s["incoming"]),
                        })
                    } else {
                        Segment::Common(s["text"].as_str().unwrap_or_default().to_string())
                    }
                })
                .collect()
        });
        let pane = |p: &Value| {
            p.is_object().then(|| PaneData {
                text: p["text"].as_str().unwrap_or_default().to_string(),
                regions: p["regions"].as_array().map_or(Vec::new(), |r| {
                    r.iter()
                        .map(|g| PaneRegion {
                            id: g["id"].as_u64().unwrap_or(0) as u32,
                            start: g["start"].as_u64().unwrap_or(0) as usize,
                            lines: g["lines"].as_u64().unwrap_or(0) as usize,
                        })
                        .collect()
                }),
            })
        };
        Some(Self {
            path: v["path"].as_str().unwrap_or_default().to_string(),
            kind: v["kind"].as_str().unwrap_or_default().to_string(),
            text: v["text"].as_bool().unwrap_or(false),
            segments,
            current: pane(&v["current"]),
            incoming: pane(&v["incoming"]),
            label_current: v["labels"]["current"].as_str().unwrap_or("Current").to_string(),
            label_incoming: v["labels"]["incoming"].as_str().unwrap_or("Incoming").to_string(),
            eol: v["eol"].as_str().unwrap_or("lf").to_string(),
            base: v["base"].as_str().map(str::to_string),
        })
    }

    /// Text on both sides: the panes and the output. Otherwise the buttons.
    pub(super) fn textual(&self) -> bool {
        self.text && self.current.is_some() && self.incoming.is_some()
    }

    pub(super) fn pane(&self, side: Side) -> Option<&PaneData> {
        match side {
            Side::Current => self.current.as_ref(),
            Side::Incoming => self.incoming.as_ref(),
        }
    }

    pub(super) fn conflict(&self, id: u32) -> Option<&ConflictSegment> {
        conflicts(&self.segments).find(|s| s.id == id)
    }
}

pub(super) fn conflicts(segs: &[Segment]) -> impl Iterator<Item = &ConflictSegment> {
    segs.iter().filter_map(|s| if let Segment::Conflict(c) = s { Some(c) } else { None })
}

fn newlines(t: &str) -> usize {
    t.bytes().filter(|b| *b == b'\n').count()
}

/// Whether any line of any region is ticked.
pub(super) fn any_picked(picks: &Picks) -> bool {
    picks.values().any(Pick::any)
}

/// Whether `side` has lines in any region (else its Take all box has nothing to take).
pub(super) fn side_has_lines(segs: &[Segment], side: Side) -> bool {
    conflicts(segs).any(|s| !s.of(side).is_empty())
}

pub(super) fn eol_text(eol: &str) -> &'static str {
    if eol == "crlf" { "\r\n" } else { "\n" }
}

/// A region's ticked lines as output text: joined as they are, with `eol` after a line with no terminator of
/// its own when another line follows it.
pub(super) fn region_text(lines: &[String], eol: &str) -> String {
    let mut out = String::new();
    for (i, l) in lines.iter().enumerate() {
        out.push_str(l);
        if i + 1 < lines.len() && !l.ends_with('\n') {
            out.push_str(eol);
        }
    }
    out
}

pub(super) fn empty_picks(segs: &[Segment]) -> Picks {
    conflicts(segs)
        .map(|s| {
            (s.id, Pick { current: vec![false; s.current.len()], incoming: vec![false; s.incoming.len()], first: None })
        })
        .collect()
}

/// The sides in a region's output order.
fn side_order(pick: Option<&Pick>) -> (Side, Side) {
    if pick.is_some_and(|p| p.first == Some(Side::Incoming)) {
        (Side::Incoming, Side::Current)
    } else {
        (Side::Current, Side::Incoming)
    }
}

pub(super) fn region_lines(seg: &ConflictSegment, pick: Option<&Pick>) -> Vec<String> {
    let Some(pick) = pick else { return Vec::new() };
    let (a, b) = side_order(Some(pick));
    let mut out = Vec::new();
    for side in [a, b] {
        for (i, line) in seg.of(side).iter().enumerate() {
            if pick.of(side).get(i).copied().unwrap_or(false) {
                out.push(line.clone());
            }
        }
    }
    out
}

/// `eol`: the file's, put after a ticked line with no terminator of its own.
pub(super) fn build_output(segs: &[Segment], picks: &Picks, eol: &str) -> (String, Vec<OutRegion>) {
    let mut text = String::new();
    let mut line = 1;
    let mut out = Vec::new();
    for s in segs {
        match s {
            Segment::Common(t) => {
                text.push_str(t);
                line += newlines(t);
            }
            Segment::Conflict(c) => {
                let lines = region_lines(c, picks.get(&c.id));
                out.push(OutRegion { id: c.id, start: line, lines: lines.len() });
                text.push_str(&region_text(&lines, eol));
                line += lines.len();
            }
        }
    }
    (text, out)
}

fn state_of(flags: &[bool]) -> CheckState {
    if flags.iter().all(|b| *b) {
        CheckState::All
    } else if flags.iter().any(|b| *b) {
        CheckState::Some
    } else {
        CheckState::None
    }
}

pub(super) fn hunk_state(seg: &ConflictSegment, pick: &Pick, side: Side) -> CheckState {
    if seg.of(side).is_empty() { CheckState::All } else { state_of(pick.of(side)) }
}

pub(super) fn side_state(segs: &[Segment], picks: &Picks, side: Side) -> CheckState {
    let states: Vec<CheckState> = conflicts(segs)
        .filter(|s| !s.of(side).is_empty())
        .map(|s| picks.get(&s.id).map_or(CheckState::None, |p| state_of(p.of(side))))
        .collect();
    if states.is_empty() || states.iter().all(|s| *s == CheckState::All) {
        CheckState::All
    } else if states.iter().all(|s| *s == CheckState::None) {
        CheckState::None
    } else {
        CheckState::Some
    }
}

fn with_side(picks: &Picks, id: u32, side: Side, flags: Vec<bool>) -> Picks {
    let mut out = picks.clone();
    let p = out.entry(id).or_default();
    let had = p.of(side).iter().any(|b| *b);
    let has = flags.iter().any(|b| *b);
    let other_has = p.of(side.other()).iter().any(|b| *b);
    if has && !had {
        p.first = Some(if other_has { side.other() } else { side });
    } else if !has && had {
        p.first = other_has.then(|| side.other());
    }
    p.set(side, flags);
    out
}

pub(super) fn toggle_hunk(picks: &Picks, seg: &ConflictSegment, side: Side) -> Picks {
    let pick = picks.get(&seg.id).cloned().unwrap_or_default();
    let all = hunk_state(seg, &pick, side) == CheckState::All && !seg.of(side).is_empty();
    with_side(picks, seg.id, side, vec![!all; seg.of(side).len()])
}

pub(super) fn toggle_line(picks: &Picks, id: u32, side: Side, index: usize) -> Picks {
    let flags = picks
        .get(&id)
        .map_or(Vec::new(), |p| p.of(side).iter().enumerate().map(|(i, f)| if i == index { !f } else { *f }).collect());
    with_side(picks, id, side, flags)
}

/// "Take all from this side": that side alone.
pub(super) fn take_all(picks: &Picks, segs: &[Segment], side: Side, on: bool) -> Picks {
    let mut p = picks.clone();
    for s in conflicts(segs) {
        p = with_side(&p, s.id, side, vec![on; s.of(side).len()]);
        if on {
            p = with_side(&p, s.id, side.other(), vec![false; s.of(side.other()).len()]);
        }
    }
    p
}

pub(super) fn unpicked_count(segs: &[Segment], picks: &Picks, edited: &BTreeSet<u32>) -> usize {
    conflicts(segs).filter(|s| !edited.contains(&s.id) && region_lines(s, picks.get(&s.id)).is_empty()).count()
}

/// Where the tool opens: the first region with nothing ticked or typed in it, else the first region.
pub(super) fn opening_region(segs: &[Segment], picks: &Picks, edited: &BTreeSet<u32>) -> Option<u32> {
    conflicts(segs)
        .find(|s| !edited.contains(&s.id) && region_lines(s, picks.get(&s.id)).is_empty())
        .or_else(|| conflicts(segs).next())
        .map(|s| s.id)
}

/// F7 and Shift+F7, wrapping round.
pub(super) fn next_region(rs: &[OutRegion], line: usize, forward: bool) -> Option<OutRegion> {
    let mut sorted = rs.to_vec();
    sorted.sort_by_key(|r| r.start);
    if forward {
        sorted.iter().find(|r| r.start > line).or(sorted.first()).copied()
    } else {
        sorted.iter().rev().find(|r| r.start < line).or(sorted.last()).copied()
    }
}

/// Whether a change at `offset` (replacing `length` bytes with `inserted` bytes), in the output as it was
/// before it, is inside the region `[a, b]`. Typing at the region's end, column 1 of the line after it, isn't;
/// typing at its start, or into an empty region, is. `open_end`: the region ends the file on an unterminated
/// line, so typing at `b` is on its last line.
pub(super) fn change_hits(offset: usize, length: usize, inserted: usize, a: usize, b: usize, open_end: bool) -> bool {
    if length > 0 && offset < b && offset + length > a {
        return true;
    }
    if offset > a && offset < b {
        return true;
    }
    if open_end && offset == b && inserted > 0 {
        return true;
    }
    offset == a && inserted > 0
}

/// A region's place in the output, in bytes of the text as the editor holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    pub(super) id: u32,
    pub(crate) from: usize,
    pub(crate) to: usize,
}

/// An edge of a tracked range through one edit, as Monaco's `nodeAcceptEdit` moves an edge that sticks to the
/// character before it (`GrowsOnlyWhenTypingBefore`: the region's start takes what's typed there, its end doesn't).
fn move_edge(pos: usize, start: usize, end: usize, inserted: usize) -> usize {
    let deleting = end - start;
    let common = deleting.min(inserted);
    if pos <= start {
        return pos;
    }
    // Inside what's replaced, up to the common length, the edge stays where it is.
    if common > 0 && (pos < start + common || (pos == start + common && deleting > inserted)) {
        return pos;
    }
    if pos <= end {
        return start + inserted;
    }
    pos + inserted - deleting
}

/// The spans through one edit.
pub(super) fn track_spans(spans: &[Span], start: usize, removed: usize, inserted: usize) -> Vec<Span> {
    let end = start + removed;
    spans
        .iter()
        .map(|s| {
            let from = move_edge(s.from, start, end, inserted);
            let to = move_edge(s.to, start, end, inserted).max(from);
            Span { id: s.id, from, to }
        })
        .collect()
}

/// Where each span is once `text` is built: from a region's start line, the length of what fills it.
pub(super) fn spans_of_built(segs: &[Segment], picks: &Picks, eol: &str) -> Vec<Span> {
    let mut at = 0;
    let mut out = Vec::new();
    for s in segs {
        match s {
            Segment::Common(t) => at += normalized_len(t),
            Segment::Conflict(c) => {
                let len = normalized_len(&region_text(&region_lines(c, picks.get(&c.id)), eol));
                out.push(Span { id: c.id, from: at, to: at + len });
                at += len;
            }
        }
    }
    out
}

/// What `text`'s length comes to in the editor, whose lines all end in `\n`.
fn normalized_len(text: &str) -> usize {
    normalized(text).len()
}

pub(super) fn normalized(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// A span's place in lines of `text`.
pub(super) fn region_of(text: &str, s: &Span) -> OutRegion {
    let start = text[..s.from].bytes().filter(|b| *b == b'\n').count() + 1;
    let inner = &text[s.from..s.to];
    let breaks = inner.bytes().filter(|b| *b == b'\n').count();
    let lines = if inner.is_empty() { 0 } else { breaks + usize::from(!inner.ends_with('\n')) };
    OutRegion { id: s.id, start, lines }
}

/// Which lines of the region the side `lead` gave, in order: `(lead's count, exact)`.
pub(super) fn tint_kinds(pick: Option<&Pick>, lines: usize, edited: bool) -> Vec<OutputTint> {
    let (lead, then) = side_order(pick);
    let count = |s: Side| pick.map_or(0, |p| p.of(s).iter().filter(|b| **b).count());
    let led = count(lead);
    let exact = !edited && pick.is_some() && lines == led + count(then);
    (0..lines)
        .map(|i| match (exact, i < led) {
            (false, _) => OutputTint::Edited,
            (true, true) => OutputTint::From(lead),
            (true, false) => OutputTint::From(then),
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OutputTint {
    From(Side),
    Edited,
}

// ---- The sides' names (`sides.ts`) ----

/// `CONFLICT_SENTENCE`: "Deleted in main (current), modified in feature/x (incoming)".
pub(crate) fn conflict_sentence(kind: &str, current: Option<&str>, incoming: Option<&str>) -> String {
    let c = current.map_or("current".to_string(), |n| format!("{n} (current)"));
    let i = incoming.map_or("incoming".to_string(), |n| format!("{n} (incoming)"));
    match kind {
        "bothAdded" => format!("Added in both {c} and {i}"),
        "bothDeleted" => format!("Deleted in both {c} and {i}"),
        "addedByUs" => format!("Added in {c} only"),
        "addedByThem" => format!("Added in {i} only"),
        "deletedByUs" => format!("Deleted in {c}, modified in {i}"),
        "deletedByThem" => format!("Modified in {c}, deleted in {i}"),
        _ => format!("Changed in both {c} and {i}"),
    }
}

#[cfg(test)]
mod tests;

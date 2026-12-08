//! Review mode in the source diff (`ui/src/diff/review/`, `monaco/reviewZones.ts`, `reviewGutter.ts`): the gutter's "+", cards under their lines, F9 between them.
//!
//! A card takes its space among the diff's rows as a `RowKind::Zone` row, which the painter leaves blank, and the card itself is an ordinary element laid over
//! that row (as a hunk row's buttons are), with a real width and its own keyboard. Its height is what it measures: a change comes back through
//! `DiffState::zones` and lays the rows out again, keeping the lines in view where they are.

use super::{CommentableFile, PlacedItem, ReviewSession};
use crate::diff::model::{Row, RowKind};
use crate::md::field::MarkdownField;
use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::types::{DiffSide, ForgeDiscussion, ReviewAnchor, ReviewDraft};
use gpui::*;
use std::collections::HashMap;

mod actions;
mod view;

pub(crate) use view::{
    badge_placements, draft_card, drag_marks, overlays, range_marks, review_chip, row_badge, submit_popover,
};

const NO_SUGGESTION: &str = "Suggestions are for the new side’s lines";
const NO_DRAFTS: &str = "This GitLab keeps no pending comments (16.3 or later does): use Comment now";
/// `TOO_LARGE`: the forge has no diff for the file. `UNSENT`: it sent none, and the repository's own couldn't be worked out.
const TOO_LARGE: &str = "The forge shows no diff for this file (it's too large): it takes no line comments";
const UNSENT: &str =
    "The forge sent no diff for this file and its commits aren't all in this repository: fetch to comment on its lines";
const NOT_COMMENTABLE: &str =
    "No review comments here: the forge only takes them on the merge request's changed lines and the lines around them";
const GLYPH_TIP: &str = "Comment on this line (drag for several)";
const CARD_RIGHT: f32 = 12.;
const CARD_MARGIN: f32 = 12.;
/// A card's height until it's measured.
const FIRST_H: f32 = 80.;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ZoneSlot {
    key: String,
    new_side: bool,
    /// 1-based, on its side.
    line: u32,
    /// Where its range starts, when it has lines before `line`.
    start_line: Option<u32>,
    pub(crate) height: f32,
}

/// The rows with a card's zone after its line. In Split each side has its own; in Inline and Hunk an old line's card goes under its removed block (web: `zoneTarget`).
pub(crate) fn with_zones(rows: Vec<Row>, zones: &[ZoneSlot], split: bool) -> Vec<Row> {
    if zones.is_empty() {
        return rows;
    }
    let mut places: Vec<(usize, usize)> = zones
        .iter()
        .enumerate()
        .map(|(i, z)| {
            let line = z.line.saturating_sub(1);
            let found = rows.iter().position(|r| {
                !matches!(r.kind, RowKind::Hidden { .. })
                    && if z.new_side { r.new == Some(line) } else { r.old == Some(line) }
            });
            let at = match found {
                Some(mut p) => {
                    if !z.new_side && !split {
                        while rows.get(p + 1).is_some_and(|r| {
                            r.new.is_none() && r.old.is_some() && !matches!(r.kind, RowKind::Hidden { .. })
                        }) {
                            p += 1;
                        }
                    }
                    p + 1
                }
                // Folded away: below the fold.
                None => rows
                    .iter()
                    .rposition(|r| {
                        if z.new_side { r.new.is_some_and(|n| n <= line) } else { r.old.is_some_and(|n| n <= line) }
                    })
                    .map_or(0, |p| p + 1),
            };
            (at, i)
        })
        .collect();
    places.sort_unstable();
    let mut out = Vec::with_capacity(rows.len() + places.len());
    let mut next = places.into_iter().peekable();
    for (i, r) in rows.into_iter().enumerate() {
        while let Some((_, zone)) = next.next_if(|p| p.0 <= i) {
            out.push(Row { old: None, new: None, kind: RowKind::Zone { zone: zone as u32 } });
        }
        out.push(r);
    }
    for (_, zone) in next {
        out.push(Row { old: None, new: None, kind: RowKind::Zone { zone: zone as u32 } });
    }
    out
}

/// What a card under a line is.
#[derive(Clone)]
enum Entry {
    Thread { thread: ForgeDiscussion, outdated: bool },
    Draft { draft: ReviewDraft, outdated: bool },
    Box(OpenBox),
}

#[derive(Debug, Clone, PartialEq)]
struct OpenBox {
    key: String,
    anchor: ReviewAnchor,
    suggestion: Option<String>,
}

fn box_key(a: &ReviewAnchor) -> String {
    format!(
        "{}:{:?}:{}-{}",
        a.path,
        a.end.side(),
        a.start.map_or(String::new(), |s| s.number().to_string()),
        a.end.number()
    )
}

/// Suggest change's block: GitHub's `suggestion` replaces the commented lines; GitLab's `suggestion:-N+0` the commented line and the N above it. A longer fence when the code has one.
fn suggestion_block(kind: ForgeKind, lines: &[String]) -> String {
    let fence = if lines.iter().any(|l| l.contains("```")) { "````" } else { "```" };
    let info = if kind == ForgeKind::GitLab {
        format!("suggestion:-{}+0", lines.len().saturating_sub(1))
    } else {
        "suggestion".to_string()
    };
    format!("{fence}{info}\n{}\n{fence}", lines.join("\n"))
}

/// The session's diff refs aren't its Compare's head: the forge's lines and positions aren't the Compare's.
fn compare_stale(s: &ReviewSession) -> bool {
    match (&s.compare, &s.refs) {
        (Some(c), Some(r)) => r.head_sha != c.1,
        _ => false,
    }
}

/// On when the open diff is the session's Compare for a file of the MR. `file`: the lines that take a comment, once read (web: `reviewModeOf`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Mode {
    Off,
    On { stale: bool, updating: bool, too_large: bool, unsent: bool, file: Option<CommentableFile> },
}

fn review_mode(
    s: Option<&ReviewSession>,
    compare: Option<(&str, &str)>,
    path: &str,
    view_is_diff: bool,
    mr_head: Option<&str>,
) -> Mode {
    let Some(s) = s else { return Mode::Off };
    let Some(c) = &s.compare else { return Mode::Off };
    if !view_is_diff || compare != Some((c.0.as_str(), c.1.as_str())) {
        return Mode::Off;
    }
    if compare_stale(s) {
        return Mode::On {
            stale: true,
            updating: mr_head == Some(c.1.as_str()),
            too_large: false,
            unsent: false,
            file: None,
        };
    }
    let read = s.diff_head.as_deref() == Some(c.1.as_str());
    let file = if read { s.files.get(path) } else { None };
    if read && file.is_none() {
        return Mode::Off;
    }
    Mode::On {
        stale: false,
        updating: false,
        too_large: file.is_some_and(|f| f.too_large),
        unsent: file.is_some_and(|f| f.unsent),
        file: file.filter(|f| !f.too_large && !f.unsent).cloned(),
    }
}

/// One file's cards, in line order (at one line: its threads, then drafts, then boxes), with whether a thread's folded to the gutter (web: `reviewEntries`).
fn entries(placed: &[PlacedItem], boxes: &[OpenBox]) -> Vec<(String, bool, u32, Option<u32>, Entry)> {
    let mut out: Vec<(u8, String, bool, u32, Option<u32>, Entry)> = Vec::new();
    for p in placed.iter().filter(|p| p.shown()) {
        match p {
            PlacedItem::Draft { draft, at } => out.push((
                1,
                format!("d:{}", draft.id),
                at.side == DiffSide::New,
                at.line,
                at.start_line,
                Entry::Draft { draft: draft.clone(), outdated: at.outdated },
            )),
            PlacedItem::Thread { thread, at } => out.push((
                0,
                format!("t:{}", thread.id),
                at.side == DiffSide::New,
                at.line,
                at.start_line,
                Entry::Thread { thread: thread.clone(), outdated: at.outdated },
            )),
        }
    }
    for b in boxes {
        let side = b.anchor.end.side();
        let start = b.anchor.start.filter(|s| s.side() == side).map(|s| s.number());
        out.push((
            2,
            format!("b:{}", b.key),
            side == DiffSide::New,
            b.anchor.end.number(),
            start,
            Entry::Box(b.clone()),
        ));
    }
    out.sort_by_key(|e| (e.3, e.0));
    out.into_iter().map(|e| (e.1, e.2, e.3, e.4, e.5)).collect()
}

/// What review mode keeps in a tab, for the session.
#[derive(Default)]
pub(crate) struct ReviewUi {
    boxes: Vec<OpenBox>,
    folds: HashMap<String, bool>,
    fields: HashMap<String, Entity<MarkdownField>>,
    pub(super) errors: HashMap<String, String>,
    pub(crate) busy: Option<String>,
    /// Where each file's badge went last.
    turns: HashMap<String, (String, usize)>,
    pub(crate) submit_open: Option<u64>,
    /// A press on the "+": the side, and the lines it's gone over.
    drag: Option<(bool, u32, u32)>,
    stop: Option<String>,
}

/// The rows that show a side's lines `lo..=hi`.
fn rows_of_lines(rows: &[Row], new_side: bool, lo: u32, hi: u32) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, r)| if new_side { r.new } else { r.old }.is_some_and(|n| (lo..=hi).contains(&(n + 1))))
        .map(|(i, _)| i)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn row(old: Option<u32>, new: Option<u32>) -> Row {
        Row { old, new, kind: RowKind::Same }
    }

    fn slot(key: &str, new_side: bool, line: u32) -> ZoneSlot {
        ZoneSlot { key: key.into(), new_side, line, start_line: None, height: 40. }
    }

    #[test]
    fn a_ranges_rows_are_its_sides_lines_and_skip_what_the_other_side_alone_shows() {
        let rows = vec![
            row(Some(0), Some(0)),
            row(Some(1), None),
            row(None, Some(1)),
            row(Some(2), Some(2)),
            row(Some(3), Some(3)),
        ];
        assert_eq!(rows_of_lines(&rows, true, 2, 3), [2, 3], "the new side's lines 2 and 3");
        assert_eq!(rows_of_lines(&rows, false, 2, 3), [1, 3], "the old side's");
        assert!(rows_of_lines(&rows, true, 9, 12).is_empty());
    }

    #[test]
    fn a_zone_goes_under_its_line_and_an_old_lines_under_its_removed_block() {
        let rows = vec![
            row(Some(0), Some(0)),
            row(Some(1), None),
            row(Some(2), None),
            row(None, Some(1)),
            row(Some(3), Some(2)),
        ];
        let out = with_zones(rows.clone(), &[slot("n", true, 2)], false);
        assert!(matches!(out[4].kind, RowKind::Zone { zone: 0 }), "under the added line");
        let out = with_zones(rows.clone(), &[slot("o", false, 2)], false);
        assert!(matches!(out[3].kind, RowKind::Zone { zone: 0 }), "under the whole removed block");
        let out = with_zones(rows, &[slot("o", false, 2)], true);
        assert!(matches!(out[2].kind, RowKind::Zone { zone: 0 }), "split: right under its line");
    }

    #[test]
    fn a_file_the_forge_sent_no_diff_for_takes_comments_once_its_lines_are_worked_out() {
        use gitvolt_core::forge::types::{DiffRefs, LineKind, ReviewFile, ReviewLine};
        let (base, head) = ("b".repeat(40), "h".repeat(40));
        let mut s = super::super::new_session(ForgeKind::GitHub, 3, Some((base.clone(), head.clone())));
        s.refs = Some(DiffRefs { base_sha: base.clone(), start_sha: base.clone(), head_sha: head.clone() });
        s.diff_head = Some(head.clone());
        let line = ReviewLine { kind: LineKind::Added, old_line: 1, new_line: 1 };
        let mut put = |path: &str, lines: Vec<ReviewLine>, too_large: bool, unsent: bool| {
            let f = ReviewFile { path: path.into(), old_path: path.into(), lines, too_large, unsent };
            s.files.insert(path.into(), super::super::commentable_index(&f));
        };
        put("worked-out.json", vec![line], false, false);
        put("missing.json", Vec::new(), false, true);
        put("huge.json", Vec::new(), true, false);
        let mode = |path: &str| review_mode(Some(&s), Some((base.as_str(), head.as_str())), path, true, None);
        let Mode::On { too_large: false, unsent: false, file: Some(f), .. } = mode("worked-out.json") else {
            panic!("its lines take comments")
        };
        assert_eq!(f.lines, [line]);
        assert!(matches!(mode("missing.json"), Mode::On { unsent: true, too_large: false, file: None, .. }));
        assert!(matches!(mode("huge.json"), Mode::On { unsent: false, too_large: true, file: None, .. }));
    }

    #[test]
    fn until_its_lines_are_read_a_file_shows_its_plain_diff_without_a_note() {
        let (base, head) = ("b".repeat(40), "h".repeat(40));
        let s = super::super::new_session(ForgeKind::GitLab, 12, Some((base.clone(), head.clone())));
        let mode = review_mode(Some(&s), Some((base.as_str(), head.as_str())), "src/lib.rs", true, None);
        assert_eq!(mode, Mode::On { stale: false, updating: false, too_large: false, unsent: false, file: None });
    }

    #[test]
    fn a_suggestion_says_what_each_forge_replaces() {
        let lines = vec!["a".to_string(), "b".to_string()];
        assert_eq!(suggestion_block(ForgeKind::GitHub, &lines), "```suggestion\na\nb\n```");
        assert_eq!(suggestion_block(ForgeKind::GitLab, &lines), "```suggestion:-1+0\na\nb\n```");
        assert_eq!(suggestion_block(ForgeKind::Forgejo, &["```".to_string()]), "````suggestion\n```\n````");
    }
}

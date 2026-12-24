use super::data::{Read, contents, mode_key, mode_of, wants_hex};
use super::*;
use crate::details::FileChange;
use crate::diff::Contents;
use crate::diff::hex::HexData;
use crate::diff::textmate::Span;
use ropey::Rope;
use std::collections::HashSet;
use std::prelude::v1::test;
use std::sync::Arc;

fn same_data(got: &DiffData, want: &DiffData, what: &str) {
    assert_eq!(got.ops, want.ops, "{what}: ops");
    assert_eq!(got.widest, want.widest, "{what}: widest");
    for (side, (g, w)) in [("old", (&got.old, &want.old)), ("new", (&got.new, &want.new))] {
        assert_eq!(g.lines.len(), w.lines.len(), "{what}: {side}'s lines");
        for (i, (a, b)) in g.lines.iter().zip(&w.lines).enumerate() {
            assert_eq!(
                (&a.text, &a.marks, a.to_end, a.guides, &a.tab_spans),
                (&b.text, &b.marks, b.to_end, b.guides, &b.tab_spans),
                "{what}: {side} line {i}"
            );
        }
    }
}

#[test]
fn a_keystrokes_rebuild_is_what_a_whole_build_makes() {
    let old =
        "fn main() {\n\tlet a = 1;\n\n    \n    if a > 0 {\r\n        go(a);\n    }\n}\n\nmod rest {\n    // more\n}\n";
    // Each: replace `range` of the text so far with `with`, a range past the end clamped to it.
    let edits: &[(std::ops::Range<usize>, &str)] = &[
        (0..0, "x"),
        (14..15, ""),
        (20..20, "\n"),
        (5..30, ""),
        (6..6, "\n\n    \n"),
        (1000..1000, "tail\n"),
        (0..3, "pub fn"),
        (9..10, "\t"),
        (30..45, "one\ntwo\n\nthree"),
        (2..2, "\r\n"),
        (0..1000, "all of it\n"),
        (0..0, "    \n\n"),
    ];
    for ignore_whitespace in [false, true] {
        let mut text = old.replace("let a = 1;", "let a = 2;");
        let mut data = DiffData::build(Some(old), Some(&text), ignore_whitespace, "UTF-8".into(), None);
        for (n, (range, with)) in edits.iter().enumerate() {
            let before = text.clone();
            let (start, end) = (range.start.min(text.len()), range.end.min(text.len()));
            text.replace_range(start..end, with);
            data = data.rebuild(Some(old), &Rope::from_str(&before), &Rope::from_str(&text), ignore_whitespace);
            let whole = DiffData::build(Some(old), Some(&text), ignore_whitespace, "UTF-8".into(), None);
            same_data(
                &data,
                &whole,
                &format!("edit {n} {:?}, ignoring whitespace {ignore_whitespace}", (start..end, with)),
            );
        }
    }
}

/// Random edits on random long texts: each keystroke's rebuild, compared only around its anchors, is what a whole build
/// makes, ops, lines and marks.
#[test]
fn a_long_files_keystroke_rebuild_is_a_whole_builds_whatever_is_typed() {
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n.max(1) as u64) as usize
    };
    // Lines that repeat (never anchors), and lines found once until a paste repeats them.
    let common = ["}", "", "    ok(())", "\tlet x = 1;", "  ", "fn go() {", "    x += 1;\r", "]"];
    for round in 0..6 {
        let ignore_whitespace = round % 2 == 1;
        let line = |next: &mut dyn FnMut(usize) -> usize| -> String {
            if next(3) == 0 {
                format!("unique {} {}", next(100_000), "word ".repeat(next(4)))
            } else {
                common[next(common.len())].to_string()
            }
        };
        let old: Vec<String> = (0..900 + next(300)).map(|_| line(&mut next)).collect();
        let mut new: Vec<String> = Vec::new();
        for l in &old {
            match next(10) {
                0 => new.push(line(&mut next)),
                1 => {}
                2 => {
                    new.push(l.clone());
                    new.push(line(&mut next));
                }
                3 => new.push(format!("{l} changed")),
                _ => new.push(l.clone()),
            }
        }
        let old = old.join("\n");
        let mut text = new.join("\n");
        let mut data = DiffData::build(Some(&old), Some(&text), ignore_whitespace, "UTF-8".into(), None);
        assert!(data.kept.is_some(), "long enough to be lined up by anchors");
        for n in 0..60 {
            let before = text.clone();
            let at = next(text.len() + 1);
            let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
            let line_end = text[at..].find('\n').map_or(text.len(), |i| at + i);
            match next(8) {
                // Typing: a character, a word, a line break.
                0 | 1 => text.insert(at, ['x', ' ', '}', '\t'][next(4)]),
                2 => text.insert(at, '\n'),
                3 => text.insert_str(at, " word"),
                // Deleting a few characters, or lines.
                4 => {
                    let end = (at + next(40)).min(text.len());
                    text.replace_range(at..end, "");
                }
                // Pasting a copy of another line: what was found once may now be twice.
                5 => {
                    let lines: Vec<&str> = text.split('\n').collect();
                    let copy = format!("{}\n", lines[next(lines.len())]);
                    text.insert_str(line_start, &copy);
                }
                // The line taken whole.
                6 => {
                    let end = (line_end + 1).min(text.len());
                    text.replace_range(line_start..end, "");
                }
                // Undoing a paste of many lines: a big stretch at once.
                _ => {
                    let lines: Vec<&str> = old.split('\n').collect();
                    let from = next(lines.len());
                    let block = lines[from..(from + next(80)).min(lines.len())].join("\n");
                    text.insert_str(line_start, &format!("{block}\n"));
                }
            }
            data = data.rebuild(Some(&old), &Rope::from_str(&before), &Rope::from_str(&text), ignore_whitespace);
            let whole = DiffData::build(Some(&old), Some(&text), ignore_whitespace, "UTF-8".into(), None);
            same_data(&data, &whole, &format!("round {round}, edit {n}"));
        }
    }
}

#[test]
fn a_keystrokes_rebuild_from_ropes_of_many_chunks_is_a_whole_builds() {
    let old: String = (0..3000).map(|i| format!("line {i} é😀\n")).collect();
    let mut text = Rope::from_str(&old.replace("line 1 ", "LINE 1 ").replace("line 2000 ", "LINE 2000 "));
    let mut data = DiffData::build(Some(&old), Some(&text.to_string()), false, "UTF-8".into(), None);
    // Edits near the start, at the end, across many chunks, a whole line taken and given back, and none.
    let edits: &[(usize, usize, &str)] =
        &[(0, 0, "x"), (40_000, 40_000, "\n"), (900, 20_000, ""), (5, 30, "a\nb\n"), (0, 0, ""), (1000, 1000, "tail")];
    for (n, (from, to, with)) in edits.iter().enumerate() {
        let before = text.clone();
        let (from, to) =
            (text.byte_to_char((*from).min(text.len_bytes())), text.byte_to_char((*to).min(text.len_bytes())));
        text.remove(from..to);
        text.insert(from, with);
        data = data.rebuild(Some(&old), &before, &text, false);
        let whole = DiffData::build(Some(&old), Some(&text.to_string()), false, "UTF-8".into(), None);
        same_data(&data, &whole, &format!("edit {n}"));
    }
}

#[test]
fn a_slow_diff_shows_its_text_first_then_what_build_makes() {
    let old: String = (0..4000).map(|i| format!("line {i}\n")).collect();
    let new = old.replace("line 1\n", "LINE 1\n").replace("line 2000\n", "LINE 2000\n");
    let mut early = None;
    let built =
        DiffData::build_showing(Some(&old), Some(&new), false, "UTF-8".into(), None, std::time::Duration::ZERO, |d| {
            early = Some(d)
        });
    same_data(&built, &DiffData::build(Some(&old), Some(&new), false, "UTF-8".into(), None), "aligned");
    assert!(!built.unaligned);
    let early = early.expect("no time to wait: the text first");
    assert!(early.unaligned && early.ops.is_empty());
    assert_eq!(
        early.new.lines.iter().map(|l| l.text.clone()).collect::<Vec<_>>(),
        built.new.lines.iter().map(|l| l.text.clone()).collect::<Vec<_>>()
    );
    let mut d = DiffState::new(change());
    d.set_unaligned(Arc::new(early));
    assert!(
        d.rows.iter().enumerate().all(|(i, r)| r.new == Some(i as u32) && r.old.is_none()) && d.changes.is_empty(),
        "plain, the new side's lines"
    );
    let mut called = false;
    DiffData::build_showing(
        Some("a\nb"),
        Some("a\nc"),
        false,
        "UTF-8".into(),
        None,
        std::time::Duration::from_secs(5),
        |_| called = true,
    );
    assert!(!called, "a quick one shows its diff at once");
}

pub(super) fn change() -> FileChange {
    FileChange {
        path: "a.rs".into(),
        old_path: None,
        status: 'M',
        additions: None,
        deletions: None,
        old: Value::Null,
        new: Value::Null,
        conflict: None,
        submodule: None,
        origin: crate::details::Origin::Commit { id: "c".into() },
    }
}

fn state(old: &str, new: &str) -> DiffState {
    let mut d = DiffState::new(change());
    d.set_data(Arc::new(DiffData::build(Some(old), Some(new), false, "UTF-8".into(), None)));
    d
}

#[test]
fn stale_spans_never_end_a_run_inside_a_character() {
    // Colours from the text before a stage: one span ends inside the "×" now, another overlaps it.
    let font = mono();
    let text = "  // at 3× scale";
    let spans = [
        Span { start: 2, end: 9, color: 1, font: 0 },
        Span { start: 7, end: 12, color: 2, font: 0 },
        Span { start: 30, end: 40, color: 3, font: 0 },
    ];
    let r = runs(text, &spans, &font);
    assert_eq!(r.iter().map(|x| x.len).sum::<usize>(), text.len(), "the runs cover the line exactly");
    let mut at = 0;
    for x in &r {
        at += x.len;
        assert!(text.is_char_boundary(at), "a run ends at byte {at}, inside a character");
    }
}

#[test]
fn runs_cover_the_whole_line_with_the_default_colour_in_the_gaps() {
    let font = mono();
    let spans = [Span { start: 2, end: 4, color: 0x123456, font: 0 }];
    let r = runs("abcdef", &spans, &font);
    assert_eq!(r.iter().map(|x| x.len).collect::<Vec<_>>(), [2, 2, 2]);
    assert_eq!(runs("abc", &[], &font).iter().map(|x| x.len).sum::<usize>(), 3);
}

#[test]
fn whitespace_in_a_selection_is_its_own_rows_and_side() {
    use super::paint::selected_bytes;
    let pos = |row, byte| TextPos { row, byte };
    let sel = Some(Selection { anchor: pos(4, 6), head: pos(2, 3), old_side: true });
    assert_eq!(selected_bytes(None, 2, true, true), None);
    assert_eq!(selected_bytes(sel, 1, true, true), None);
    assert_eq!(selected_bytes(sel, 2, true, true), Some((3, usize::MAX)), "the first row from its start on");
    assert_eq!(selected_bytes(sel, 3, true, true), Some((0, usize::MAX)));
    assert_eq!(selected_bytes(sel, 4, true, true), Some((0, 6)));
    assert_eq!(selected_bytes(sel, 3, false, true), None, "Split: the other pane's not selected");
    assert_eq!(selected_bytes(sel, 3, false, false), Some((0, usize::MAX)), "one pane: each row's own side");
}

#[test]
fn a_selection_end_inside_a_character_copies_up_to_it() {
    // An end can land inside one when the text changed under it (the editable side's selection follows its buffer).
    let mut d = state("one\nabcdef\nthree", "one\nabcde×\nthree");
    d.selection =
        Some(Selection { anchor: TextPos { row: 2, byte: 0 }, head: TextPos { row: 2, byte: 6 }, old_side: false });
    assert_eq!(d.selected_text().as_deref(), Some("abcde"), "back to the boundary before the ×");
    d.snap_selection();
    assert_eq!(d.selection.map(|s| s.head.byte), Some(5));
    // Rows that are gone go to the last one.
    d.selection =
        Some(Selection { anchor: TextPos { row: 40, byte: 9 }, head: TextPos { row: 2, byte: 6 }, old_side: false });
    d.snap_selection();
    assert!(d.selection.is_some_and(|s| s.anchor.row < d.rows.len()));
}

#[test]
fn a_selection_copies_its_lines_from_the_shown_side() {
    let mut d = state("one\ntwo\nthree", "one\nTWO\nthree");
    // Rows: one, two (removed), TWO (added), three.
    d.selection =
        Some(Selection { anchor: TextPos { row: 2, byte: 1 }, head: TextPos { row: 3, byte: 2 }, old_side: false });
    assert_eq!(d.selected_text().as_deref(), Some("WO\nth"));
    d.selection =
        Some(Selection { anchor: TextPos { row: 3, byte: 2 }, head: TextPos { row: 2, byte: 1 }, old_side: false });
    assert_eq!(d.selected_text().as_deref(), Some("WO\nth"), "backwards too");
    d.selection =
        Some(Selection { anchor: TextPos { row: 1, byte: 0 }, head: TextPos { row: 1, byte: 0 }, old_side: false });
    assert_eq!(d.selected_text(), None, "nothing selected");
}

#[test]
fn inline_copies_skip_removed_lines_unless_only_they_are_selected() {
    let mut d = state("one\ntwo\nthree\nfour", "one\nTWO\nfour");
    // Rows: one, two (removed), three (removed), TWO (added), four.
    d.selection =
        Some(Selection { anchor: TextPos { row: 0, byte: 1 }, head: TextPos { row: 4, byte: 2 }, old_side: false });
    assert_eq!(d.selected_text().as_deref(), Some("ne\nTWO\nfo"), "the new side's code, as Monaco copies it");
    d.selection =
        Some(Selection { anchor: TextPos { row: 1, byte: 1 }, head: TextPos { row: 3, byte: 2 }, old_side: false });
    assert_eq!(
        d.selected_text().as_deref(),
        Some("TW"),
        "from inside removed lines: no line break before the first kept one"
    );
    d.selection =
        Some(Selection { anchor: TextPos { row: 1, byte: 1 }, head: TextPos { row: 2, byte: 3 }, old_side: false });
    assert_eq!(d.selected_text().as_deref(), Some("wo\nthr"), "within removed lines, those");
    d.mode = Mode::Hunk;
    d.relayout();
    d.selection =
        Some(Selection { anchor: TextPos { row: 0, byte: 0 }, head: TextPos { row: 4, byte: 4 }, old_side: false });
    assert_eq!(d.selected_text().as_deref(), Some("one\nTWO\nfour"), "Hunk too");
}

#[test]
fn a_click_on_removed_lines_copies_the_line_or_with_shift_the_block() {
    let mut d = state("one\ntwo\nthree\nfour", "one\nTWO\nfour");
    assert_eq!(d.removed_lines_at(2, false), Some(vec!["three".to_string()]));
    assert_eq!(d.removed_lines_at(1, true), Some(vec!["two".to_string(), "three".to_string()]));
    assert_eq!(d.removed_lines_at(3, false), None, "an added line");
    // The whole file deleted: its block starts at the first row.
    let gone = state("a\nb", "");
    assert_eq!(gone.removed_lines_at(0, true), Some(vec!["a".to_string(), "b".to_string()]));
    d.mode = Mode::Split;
    d.relayout();
    assert_eq!(d.removed_lines_at(1, false), None, "Split selects its old side as text");
}

#[test]
fn the_next_diff_with_none_open_takes_the_last_mode_wrap_and_whitespace() {
    load_saved_prefs(&serde_json::json!({ "diffMode": "split", "ignoreWhitespace": true, "wordWrap": true }));
    let d = DiffState::carrying(change(), None);
    assert_eq!((d.mode, d.ignore_whitespace, d.wrap), (Mode::Split, true, true));
    let mut open = DiffState::carrying(change(), None);
    open.mode = Mode::Hunk;
    let next = DiffState::carrying(change(), Some(&open));
    assert_eq!(next.mode, Mode::Hunk, "with one open, its prefs carry");
    load_saved_prefs(&serde_json::json!({ "diffMode": "bogus" }));
    assert_eq!(DiffState::carrying(change(), None).mode, Mode::Split, "an unknown mode keeps the last");
    assert_eq!(mode_of(mode_key(Mode::Hunk)), Some(Mode::Hunk));
    load_saved_prefs(&serde_json::json!({ "diffMode": "inline", "ignoreWhitespace": false, "wordWrap": false }));
}

#[test]
fn split_copies_from_the_side_it_started_on() {
    let mut d = state("one\ntwo", "one\nTWO");
    d.mode = Mode::Split;
    d.relayout();
    d.selection =
        Some(Selection { anchor: TextPos { row: 1, byte: 0 }, head: TextPos { row: 1, byte: 3 }, old_side: true });
    assert_eq!(d.selected_text().as_deref(), Some("two"));
}

fn long_pair() -> (String, String) {
    let old: Vec<String> = (0..400).map(|i| format!("line {i}")).collect();
    let mut new = old.clone();
    new[100] = "changed 100".into();
    new[300] = "changed 300".into();
    (old.join("\n"), new.join("\n"))
}

/// The e2e's `ledger.php`: Monaco's two editors drifted apart on a file opened again. Here both sides are one list of rows with one scroll.
#[test]
fn split_opens_a_file_again_with_both_sides_at_its_first_change() {
    let old: Vec<String> = (0..2800).map(|i| format!("line {i}")).collect();
    let mut new = old.clone();
    new.insert(1654, "inserted one".into());
    new.insert(1655, "inserted two".into());
    let (old, new) = (old.join("\n"), new.join("\n"));
    for _ in 0..2 {
        let mut d = state(&old, &new);
        d.mode = Mode::Split;
        d.relayout();
        d.reveal_first = true;
        d.ensure_layout(800., 600.);
        assert!(d.scroll > 0., "at the change, not the top");
        let top = &d.rows[d.layout.row_at(d.scroll)];
        let (top_old, top_new) = (top.old.unwrap(), top.new.unwrap());
        assert_eq!(top_old, top_new, "above the insertions the two sides show the same line at the top");
        assert!(top_new > 1600, "{top_new}");
        let change = d.rows[d.changes[0]].new.unwrap();
        assert!(
            d.rows[d.layout.row_at(d.scroll + 300.)].new.is_some_and(|n| n.abs_diff(change) <= 1),
            "the change in the middle"
        );
    }
}

#[test]
fn colours_ask_for_a_frame_only_for_the_lines_on_screen() {
    let old: Vec<String> = (0..2800).map(|i| format!("line {i}")).collect();
    let mut new = old.clone();
    new.insert(1654, "inserted".into());
    let (old, new) = (old.join("\n"), new.join("\n"));
    let mut d = state(&old, &new);
    assert!(actions::shows(d.drawn_lines(), false, 0..128), "not laid out yet: any piece may be on screen");
    d.reveal_first = true;
    d.ensure_layout(800., 600.);
    let drawn = d.drawn_lines();
    let [Some((first, last)), Some((new_first, new_last))] = drawn.unwrap() else { panic!("both sides show") };
    assert!(first < 1654 && last > 1640 && new_first <= 1654 && new_last >= 1655, "around the change: {drawn:?}");
    let piece = |at: u32| at * 128..(at + 1) * 128;
    assert!(!actions::shows(drawn, true, piece(0)), "the file's top, off screen");
    assert!(actions::shows(drawn, true, piece(1654 / 128)) && actions::shows(drawn, false, piece(1655 / 128)));
    assert!(!actions::shows(drawn, false, piece(20)), "past the end of what's shown");
    d.scroll = 0.;
    assert!(actions::shows(d.drawn_lines(), true, piece(0)), "scrolled to the top, the top's colours show");
}

#[test]
fn a_change_of_mode_keeps_the_line_at_the_viewports_centre() {
    let (old, new) = long_pair();
    let mut d = state(&old, &new);
    d.ensure_layout(800., 600.);
    // The user's place, somewhere that's no change's: into the hidden lines Hunk leaves out.
    d.scroll = d.layout.offsets[200];
    let y = d.scroll + 300.;
    let line = d.rows[d.layout.row_at(y)].new;
    d.set_mode(Mode::Split);
    d.ensure_layout(800., 600.);
    assert_eq!(d.rows[d.layout.row_at(d.scroll + 300.)].new, line, "the same line in Split");
    d.set_mode(Mode::Hunk);
    d.ensure_layout(800., 600.);
    assert!(d.scroll < d.layout.max_scroll(), "not the empty end of a shorter view");
    let shown = d.rows[d.layout.row_at(d.scroll + 300.)].new;
    assert!(shown.is_some_and(|n| n >= line.unwrap_or(0)), "the first line shown after it, not the end: {shown:?}");
}

/// Past the last change, Hunk folds the rest of the file into one row: the place goes to that fold, not past the end.
#[test]
fn a_change_of_mode_past_the_last_change_shows_the_end_fold() {
    let (old, new) = long_pair();
    let mut d = state(&old, &new);
    d.ensure_layout(800., 600.);
    d.scroll = d.layout.offsets[370];
    d.set_mode(Mode::Hunk);
    d.ensure_layout(800., 600.);
    let shown = d.layout.row_at(d.scroll + 300.);
    assert!(
        d.layout.offsets[shown] >= d.scroll && d.layout.offsets[shown] < d.scroll + 600.,
        "a row on screen, not the empty end"
    );
    assert!(
        matches!(d.rows[shown].kind, RowKind::Hidden { .. }) || d.rows[shown].new.is_some_and(|n| n >= 300),
        "the end fold or the lines by the last change: {:?}",
        d.rows[shown]
    );
}

#[test]
fn a_change_of_mode_shows_the_opens_first_change_while_its_still_there() {
    let (old, new) = long_pair();
    let mut d = state(&old, &new);
    d.reveal_first = true;
    d.ensure_layout(800., 600.);
    let first = d.first_change_at;
    assert_eq!(first, Some(d.scroll));
    d.set_mode(Mode::Hunk);
    d.ensure_layout(800., 600.);
    let at = d.changes.first().map_or(-1., |c| d.layout.offsets[*c]);
    assert!(at >= d.scroll && at < d.scroll + 600., "the change is in view: at {at}, scrolled {}", d.scroll);
}

#[test]
fn a_change_of_mode_at_the_top_stays_at_the_top() {
    let (old, new) = long_pair();
    let mut d = state(&old, &new);
    d.ensure_layout(800., 600.);
    d.scroll = 0.;
    d.set_mode(Mode::Split);
    d.ensure_layout(800., 600.);
    assert_eq!(d.scroll, 0.);
}

#[test]
fn stepping_changes_wraps_around() {
    let mut d = state("a\nb\nc\nd\ne\nf\ng\nh\ni\nj", "A\nb\nc\nd\ne\nf\ng\nh\ni\nJ");
    assert_eq!(d.changes, [0, 10]);
    assert_eq!(d.step_change(true, 0), Some(10));
    assert_eq!(d.step_change(true, 10), Some(0), "past the last");
    assert_eq!(d.step_change(false, 5), Some(0));
    assert_eq!(d.step_change(false, 0), Some(10), "before the first");
}

/// Changes on the first screen, which the view can't centre: each step goes on from the last (web: `stepTarget`'s
/// `current`), until the view moves.
#[test]
fn steps_go_on_from_the_last_change_where_the_view_couldnt_centre_it() {
    let old: String = (0..40).map(|i| format!("line {i}\n")).collect();
    let new = old.replace("line 2\n", "two\n").replace("line 5\n", "five\n").replace("line 30\n", "thirty\n");
    let mut d = state(&old, &new);
    d.ensure_layout(800., 20. * crate::metrics::line_h());
    let rows = d.changes.clone();
    assert_eq!(rows.len(), 3);
    let step = |d: &mut DiffState, forward| {
        d.step(forward);
        d.cursor
    };
    assert_eq!((d.scroll, d.first_change_at), (0., Some(0.)), "the open's reveal of the first, at the top");
    assert_eq!(step(&mut d, true), rows[1], "on from the open's, not past the centre line");
    assert_eq!(d.scroll, 0.);
    assert_eq!(step(&mut d, true), rows[2]);
    assert!(d.scroll > 0.);
    assert_eq!(step(&mut d, true), rows[0], "wraps");
    assert_eq!(step(&mut d, true), rows[1], "on from the last step");
    assert_eq!(step(&mut d, false), rows[0]);
    d.scroll_by(1.);
    d.scroll_by(-1.);
    assert_eq!(step(&mut d, true), rows[1], "back where it was: still on from it");
    d.scroll_by(3. * crate::metrics::line_h());
    assert_eq!(step(&mut d, true), rows[2], "moved: from the centre line");
}

#[test]
fn file_view_lists_the_new_side_and_has_no_changes() {
    let mut d = state("a\nb", "a\nc\nd");
    d.view = ViewKind::File;
    d.relayout();
    assert_eq!(d.rows.len(), 3);
    assert!(d.changes.is_empty());
}

#[test]
fn an_added_file_has_no_old_side() {
    let data = DiffData::build(None, Some("x\ny"), false, "UTF-8".into(), None);
    assert!(data.old.lines.is_empty());
    assert_eq!(rows(&data.ops, Mode::Inline, &HashSet::new()).iter().filter(|r| r.kind == RowKind::Added).count(), 2);
}

#[test]
fn a_hidden_row_is_taller_and_wrapped_rows_take_their_lines() {
    let old: String = (0..30).map(|i| format!("l{i}\n")).collect();
    let new = old.replace("l15\n", "changed\n");
    let mut d = state(&old, &new);
    d.mode = Mode::Hunk;
    d.relayout();
    d.ensure_layout(600., 200.);
    let hidden = d.rows.iter().position(|r| matches!(r.kind, RowKind::Hidden { .. })).unwrap();
    assert_eq!(hidden, 0);
    assert_eq!(
        (d.layout.offsets[0], d.layout.offsets[1], d.layout.offsets[2]),
        (0., HIDDEN_H, HIDDEN_H + crate::metrics::line_h())
    );
    assert_eq!((d.layout.row_at(0.), d.layout.row_at(HIDDEN_H - 1.), d.layout.row_at(HIDDEN_H)), (0, 0, 1));

    let long = "word ".repeat(100);
    let mut d = state(&format!("a\n{long}\nb"), &format!("a\n{long}\nb"));
    d.ensure_layout(600., 200.);
    assert_eq!(d.layout.content(), 3. * crate::metrics::line_h());
    d.wrap = true;
    d.ensure_layout(600., 200.);
    let lines = 1 + d.layout.breaks(false, 1).len();
    assert!(lines > 1);
    assert_eq!(d.layout.content(), (2 + lines) as f32 * crate::metrics::line_h());
    assert_eq!(d.layout.row_at(crate::metrics::line_h() * 2.), 1, "a continuation belongs to its row");
}

#[test]
fn a_diff_opens_with_its_first_change_centred_and_scroll_stays_in_range() {
    let old: String = (0..100).map(|i| format!("l{i}\n")).collect();
    let new = old.replace("l50\n", "changed\n");
    let mut d = state(&old, &new);
    d.ensure_layout(600., 180.);
    assert_eq!(d.scroll, 50. * crate::metrics::line_h() - 90. + crate::metrics::line_h() / 2., "row 50 in the middle");
    d.scroll_by(-1e6);
    assert_eq!(d.scroll, 0.);
    d.scroll_by(1e6);
    assert_eq!(d.scroll, d.layout.content() - crate::metrics::line_h(), "the last line can reach the top");
}

#[test]
fn pasted_lines_are_selected_from_the_first_ones_start_with_the_caret_there() {
    let text: String = (0..60).map(|i| format!("line {i}\n")).collect();
    let mut d = state(&text, &text);
    d.view = ViewKind::File;
    d.relayout();
    (d.pending_line, d.pending_select_to) = (Some(11), Some(19));
    d.ensure_layout(600., 180.);
    assert_eq!(d.cursor, 11);
    let sel = d.selection.expect("selected");
    assert_eq!((sel.head, sel.anchor), (TextPos { row: 11, byte: 0 }, TextPos { row: 19, byte: "line 19".len() }));
    assert_eq!((d.pending_line, d.pending_select_to), (None, None));
}

#[test]
fn folding_a_line_in_file_view_takes_out_what_is_under_it() {
    let mut d = state("x", "a {\n    b\n    c\n}");
    d.view = ViewKind::File;
    d.relayout();
    assert_eq!(d.rows.len(), 4);
    d.folded.insert(0);
    d.relayout();
    assert_eq!(d.rows.iter().filter_map(|r| r.new).collect::<Vec<_>>(), [0, 3]);
}

#[test]
fn a_double_click_takes_the_word_under_it() {
    assert_eq!(word_at("let some_name = 1", 6), (4, 13));
    assert_eq!(word_at("a b", 1), (0, 1));
    assert_eq!(word_at("", 0), (0, 0));
}

#[test]
fn a_hex_view_lays_out_by_width_and_opens_on_its_first_change_when_that_is_further_down() {
    let bytes = |at: Option<usize>| serde_json::json!({ "size": 2048, "shown": 2048, "dump": (0..128).map(|r| format!("{:08x}  {}\n", r * 16, (0..16).map(|j| format!("{:02x}{}", if Some(r * 16 + j) == at { 1 } else { 0 }, if j == 7 { "  " } else { " " })).collect::<String>())).collect::<String>() });
    let data =
        Arc::new(HexData::of(&serde_json::json!({ "old": bytes(None), "new": bytes(Some(1000)), "cap": 262_144 })));
    let mut d = DiffState::new(change());
    d.set_hex(data);
    d.ensure_layout(1128., 600.);
    let hex = d.hex.as_ref().unwrap();
    assert_eq!((hex.per, hex.rows(false)), (8, 256), "too narrow for 16 a row beside each other");
    assert_eq!(d.changes, [125]);
    assert_eq!(d.scroll, 122. * crate::metrics::line_h(), "three rows above the change");
    // Wider: the same byte stays at the top.
    d.ensure_layout(1400., 600.);
    assert_eq!(d.hex.as_ref().unwrap().per, 16);
    assert_eq!(d.scroll, 61. * crate::metrics::line_h());
    // One side in File View, with nothing to step through.
    d.view = ViewKind::File;
    d.relayout();
    d.ensure_layout(1400., 600.);
    assert!(d.changes.is_empty());
}

#[test]
fn a_raw_side_reaches_its_view_as_the_bytes_blob_bytes_read() {
    let svg = crate::svg::Svg;
    let c = Contents {
        v: serde_json::json!({"pdf": true, "new": {"binary": true, "raw": true, "size": 4}}),
        old: None,
        new: Some(Arc::new(b"%PDF".to_vec())),
        held: None,
    };
    match contents("a.pdf", false, &c, false, false, false, &svg, |_, _| {}) {
        Read::Binary(crate::diff::view::state::Binary::Pdf { old: None, new: Some((bytes, 4)), .. }) => {
            assert_eq!(bytes.as_slice(), b"%PDF")
        }
        _ => panic!("a PDF with its bytes shows as one"),
    }
    assert!(
        wants_hex(&Contents::json(serde_json::json!({"pdf": true, "new": {"binary": true, "raw": true}})), false),
        "a PDF whose bytes didn't come is its hex"
    );
}

#[test]
fn what_a_sides_read_says_decides_what_shows() {
    let svg = crate::svg::Svg;
    let notice = |v: Value| match contents("a.rs", false, &Contents::json(v), false, false, false, &svg, |_, _| {}) {
        Read::Notice(n) => Some(n),
        Read::Text(..) | Read::Binary(_) => None,
    };
    assert_eq!(
        notice(serde_json::json!({"tooLarge": true, "old": {"size": 9_000_000}, "new": {"size": 70_000_000}})),
        Some(Notice::TooLarge { old: Some(9_000_000), new: Some(70_000_000), forced: false }),
        "with each side's size, for the prompt"
    );
    assert!(wants_hex(&Contents::json(serde_json::json!({"new": {"binary": true}})), false));
    assert!(
        !wants_hex(&Contents::json(serde_json::json!({"new": {"binary": true}, "image": true})), false),
        "an image shows as one"
    );
    assert!(
        wants_hex(&Contents::json(serde_json::json!({"new": {"binary": true}, "image": true})), true),
        "but as hex in File History's File"
    );
    assert!(!wants_hex(&Contents::json(serde_json::json!({"new": {"binary": true}, "tooLarge": true})), false));
    assert_eq!(notice(serde_json::json!({"old": {"text": "a"}, "new": {"text": "b", "encoding": "UTF-8"}})), None);
}

#[test]
fn a_rendered_view_or_a_table_builds_its_source_diff_only_when_asked() {
    let svg = crate::svg::Svg;
    let v = serde_json::json!({"old": {"text": "# Gallery\n\nOld line\n"}, "new": {"text": "# Gallery\n\nNew line\nMore\n", "encoding": "UTF-8"}});
    let read = |path: &str, defer: bool| match contents(
        path,
        false,
        &Contents::json(v.clone()),
        false,
        false,
        defer,
        &svg,
        |_, _| {},
    ) {
        Read::Text(data, texts) => (data, texts),
        _ => panic!("{path} is text"),
    };
    for path in ["notes/release-notes.md", "data/stations.csv"] {
        let (waiting, texts) = read(path, true);
        assert_eq!(waiting.waiting, Some((true, true)), "{path}");
        assert!(
            waiting.ops.is_empty() && waiting.old.lines.is_empty() && waiting.new.lines.is_empty(),
            "{path}: nothing aligned or made"
        );
        assert!(texts.old.is_none() && texts.new.is_none(), "{path}: nothing to colour");
        assert_eq!(
            waiting.raw.as_ref().map(|(o, n)| (o.len(), n.len())),
            Some((20, 25)),
            "{path}: the texts as they are"
        );
        assert_eq!(waiting.encoding, "UTF-8");
        // Source: what an open in Source would have built, and its colours' texts.
        let (built, texts) = waiting.source(path, false).expect("it waits");
        let (now, _) = read(path, false);
        same_data(&built, &now, path);
        assert_eq!(built.raw, now.raw);
        assert!(built.waiting.is_none() && built.source(path, false).is_none());
        assert_eq!(
            (texts.old.as_deref(), texts.new.as_deref()),
            (Some("# Gallery\n\nOld line\n"), Some("# Gallery\n\nNew line\nMore\n"))
        );
    }
    // An added file's absent side stays absent.
    let added = serde_json::json!({"new": {"text": "a,b\n1,2\n"}});
    let Read::Text(waiting, _) =
        contents("data/new.csv", false, &Contents::json(added), false, false, true, &svg, |_, _| {})
    else {
        panic!()
    };
    let (built, texts) = waiting.source("data/new.csv", false).unwrap();
    assert!(texts.old.is_none() && built.old.lines.is_empty());
    // Anything else is built at once.
    let (rs, _) = read("src/main.rs", true);
    assert!(rs.waiting.is_none() && !rs.ops.is_empty());
}

#[test]
fn an_eol_only_change_names_both_sides_and_code_shows_for_the_zoom_keys() {
    let svg = crate::svg::Svg;
    let v = serde_json::json!({"eolOnly": true, "old": {"text": "a\n", "eol": "lf"}, "new": {"text": "a\r\n", "eol": "crlf"}});
    match contents("a.rs", false, &Contents::json(v), false, false, false, &svg, |_, _| {}) {
        Read::Text(d, _) => assert_eq!(d.eol_only, Some(("LF", "CRLF"))),
        _ => panic!("a text"),
    }
    let mut d = state("a\n", "b\n");
    assert!(d.shows_code_text());
    d.notice = Some(Notice::TooLarge { old: Some(1), new: Some(2), forced: true });
    assert!(!d.shows_code_text(), "the large-file note isn't code: the app zooms");
}

#[test]
fn open_in_lands_on_the_first_changed_line() {
    use super::data::first_changed_line;
    assert_eq!(first_changed_line(&["a", "b", ""], &["a", "b", ""]), None, "the same");
    assert_eq!(first_changed_line(&["a", "b", ""], &["a", "c", ""]), Some(2));
    assert_eq!(first_changed_line(&[], &["x", "y"]), Some(1), "an added file");
    assert_eq!(
        first_changed_line(&["a", "b", "c", ""], &["a", "b", ""]),
        Some(2),
        "lines removed at the end: its last"
    );
    assert_eq!(state("a\nb\n", "a\nB\n").data.as_ref().unwrap().first_changed_line(), Some(2));
}

#[test]
fn ctrl_click_finds_the_web_or_mail_link_under_the_pointer() {
    use super::mouse::link_at;
    let line = "see https://git.example.com/a_b(1). or mailto:ada@example.com, then (http://x.example/y)";
    assert_eq!(link_at(line, 10).as_deref(), Some("https://git.example.com/a_b(1)"), "its brackets kept, the stop not");
    assert_eq!(link_at(line, 2), None, "plain text");
    assert_eq!(link_at(line, 45).as_deref(), Some("mailto:ada@example.com"));
    assert_eq!(link_at(line, line.len() - 3).as_deref(), Some("http://x.example/y"), "an unopened bracket dropped");
    assert_eq!(link_at("ftp://x.example/a", 3), None, "only web and mail links open");
}

#[gpui::test]
fn a_right_click_away_from_the_selection_moves_the_caret_there(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
    let text = "alpha one\nbeta two\ngamma three\n";
    window
        .update(&mut cx, |v, _, cx| {
            let mut d = DiffState::new(FileChange {
                path: "a.txt".into(),
                old_path: None,
                status: 'M',
                additions: None,
                deletions: None,
                old: Value::Null,
                new: Value::Null,
                conflict: None,
                submodule: None,
                origin: crate::details::Origin::Commit { id: "c".into() },
            });
            d.view = ViewKind::File;
            d.set_data(Arc::new(DiffData::build(Some(text), Some(text), false, SharedString::default(), None)));
            let (anchor, head) = (TextPos { row: 0, byte: 0 }, TextPos { row: 1, byte: 4 });
            d.selection = Some(Selection { anchor, head, old_side: false });
            v.tabs[0].diff = Some(d);
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    let body = window.read_with(&cx, |v, _| v.tabs[0].diff.as_ref().unwrap().body.get()).unwrap();
    let line = |n: f32| body.origin.y + px(crate::metrics::line_h() * (n + 0.5));
    let x = body.origin.x + body.size.width / 2.;
    let right_click = |y: Pixels, cx: &mut VisualTestContext| {
        cx.simulate_mouse_down(point(x, y), MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(point(x, y), MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        window
            .read_with(cx, |v, _| {
                let d = v.tabs[0].diff.as_ref().unwrap();
                (d.selection.map(|s| s.range()), d.selected_text())
            })
            .unwrap()
    };
    let (kept, copied) = right_click(line(0.), &mut cx);
    assert_eq!(copied.as_deref(), Some("alpha one\nbeta"), "inside the selection, it stays: {kept:?}");
    let (moved, copied) = right_click(line(2.), &mut cx);
    let (from, to) = moved.unwrap();
    assert_eq!((from.row, from == to, copied), (2, true, None), "elsewhere, the caret goes there and Copy has nothing");
}

#[gpui::test]
fn whitespace_in_a_selection_shows_over_it_on_each_selected_row(cx: &mut TestAppContext) {
    use super::paint::{PAINTED, Painted};
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
    // A tab is four spaces wide, its arrow at its start.
    let text = "fn a() {\n    let x = 1;\n\tgo(x);  \n}\n";
    window
        .update(&mut cx, |v, _, cx| {
            let mut d = DiffState::new(FileChange {
                path: "a.rs".into(),
                old_path: None,
                status: 'M',
                additions: None,
                deletions: None,
                old: Value::Null,
                new: Value::Null,
                conflict: None,
                submodule: None,
                origin: crate::details::Origin::Commit { id: "c".into() },
            });
            d.view = ViewKind::File;
            d.set_data(Arc::new(DiffData::build(Some(text), Some(text), false, SharedString::default(), None)));
            // From the space after `let` to the first trailing space.
            let (anchor, head) = (TextPos { row: 1, byte: 7 }, TextPos { row: 2, byte: 11 });
            d.selection = Some(Selection { anchor, head, old_side: false });
            v.tabs[0].diff = Some(d);
            crate::metrics::set_editor_style(crate::metrics::EditorStyle {
                whitespace: "selection".into(),
                ..crate::metrics::editor_style()
            });
            PAINTED.take();
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    let painted = PAINTED.take();
    let ws = |row, dots: &[usize], arrows: &[usize]| Painted::Whitespace(row, dots.to_vec(), arrows.to_vec());
    assert_eq!(
        painted[..6],
        [
            ws(0, &[], &[]),
            Painted::Selection(1),
            ws(1, &[7, 9, 11], &[]),
            Painted::Selection(2),
            ws(2, &[10], &[0]),
            ws(3, &[], &[]),
        ],
        "the selected spaces and tab only, each painted over its row's selection: {painted:?}"
    );
}

#[gpui::test]
fn whitespace_dots_are_one_size_at_every_scale_and_scroll(cx: &mut TestAppContext) {
    use crate::visual::{OFFSETS, SCALES, assert_same_size, at_scales};
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
    let text: String = (0..200).map(|i| format!("let x{i} = a  +   b {i};\n")).collect();
    window
        .update(&mut cx, |v, _, cx| {
            let mut d = DiffState::new(change());
            d.view = ViewKind::File;
            d.set_data(Arc::new(DiffData::build(Some(&text), Some(&text), false, SharedString::default(), None)));
            v.tabs[0].diff = Some(d);
            crate::metrics::set_editor_style(crate::metrics::EditorStyle {
                whitespace: "all".into(),
                ..crate::metrics::editor_style()
            });
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    let scroll = move |o: f32, cx: &mut VisualTestContext| {
        window
            .update(cx, |v, _, cx| {
                v.tabs[0].diff.as_mut().unwrap().scroll = 200. + o;
                cx.notify();
            })
            .unwrap();
    };
    let colour = crate::theme::editor().whitespace;
    at_scales(&mut cx, &SCALES, &OFFSETS, scroll, |f| {
        let dots = f.filled(colour);
        assert!(dots.len() > 100, "{} dots at {}x", dots.len(), f.scale);
        assert_same_size(&dots, &format!("the dots at {}x, scrolled {}", f.scale, f.offset));
    });
}

#[test]
fn a_tabs_arrow_spans_it_on_whole_device_pixels() {
    use super::paint::tab_arrow;
    let advance = 7.8;
    for scale in [1., 1.2, 1.25] {
        for (columns, left) in [(4., 33.3), (1., 18.7)] {
            let right = left + columns * advance;
            let quads = tab_arrow(left, right, 40.45, advance, scale);
            let whole = |v: Pixels| ((v.as_f32() * scale) - (v.as_f32() * scale).round()).abs() < 1e-3;
            for q in &quads {
                assert!(
                    whole(q.origin.x) && whole(q.origin.y) && whole(q.size.width) && whole(q.size.height),
                    "{columns} columns at {scale}: {q:?} on whole device pixels"
                );
            }
            let line = quads[0];
            let (l, r) = (line.left().as_f32(), line.right().as_f32());
            assert!(left <= l && l < left + 0.3 * advance, "{columns} at {scale}: starts near the tab's start, {l}");
            assert!(right - 0.3 * advance < r && r <= right, "{columns} at {scale}: ends near its end, {r}");
            let mid = (line.top() + line.bottom()).as_f32() / 2.;
            assert!((mid - 40.45).abs() <= 0.5 / scale + 1e-3, "{columns} at {scale}: centred, {mid}");
            // A head: its arms above and below the line, back from its end.
            assert!(quads.len() >= 5, "{columns} at {scale}: {quads:?}");
            assert!(quads[1..].iter().all(|q| q.right() < line.right() && q.left() >= line.left()));
            assert!(
                quads[1..].iter().any(|q| q.bottom() <= line.top()) && quads.iter().any(|q| q.top() >= line.bottom())
            );
        }
    }
}

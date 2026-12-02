use super::*;
use std::prelude::v1::test;

fn seg(id: u32, current: &[&str], incoming: &[&str]) -> ConflictSegment {
    ConflictSegment {
        id,
        current: current.iter().map(|s| s.to_string()).collect(),
        incoming: incoming.iter().map(|s| s.to_string()).collect(),
    }
}

fn segs() -> Vec<Segment> {
    vec![
        Segment::Common("top\n".into()),
        Segment::Conflict(seg(1, &["a\n", "b\n"], &["x\n"])),
        Segment::Common("mid\n".into()),
        Segment::Conflict(seg(2, &["c\n"], &[])),
        Segment::Common("end\n".into()),
    ]
}

#[test]
fn nothing_ticked_builds_the_common_parts_with_empty_regions() {
    let s = segs();
    let (text, regions) = build_output(&s, &empty_picks(&s), "\n");
    assert_eq!(text, "top\nmid\nend\n");
    assert_eq!(regions, [OutRegion { id: 1, start: 2, lines: 0 }, OutRegion { id: 2, start: 3, lines: 0 }]);
}

#[test]
fn the_side_ticked_first_goes_first_and_a_side_ticked_again_goes_after() {
    let s = segs();
    let c = seg(1, &["a\n", "b\n"], &["x\n"]);
    let p = toggle_hunk(&empty_picks(&s), &c, Side::Incoming);
    let p = toggle_hunk(&p, &c, Side::Current);
    assert_eq!(region_lines(&c, p.get(&1)), ["x\n", "a\n", "b\n"]);
    // Incoming's tick goes, then comes back: it now follows Current.
    let p = toggle_line(&p, 1, Side::Incoming, 0);
    let p = toggle_line(&p, 1, Side::Incoming, 0);
    assert_eq!(region_lines(&c, p.get(&1)), ["a\n", "b\n", "x\n"]);
}

#[test]
fn take_all_takes_that_side_alone_and_clearing_it_leaves_nothing() {
    let s = segs();
    let p = take_all(&empty_picks(&s), &s, Side::Current, true);
    assert_eq!(build_output(&s, &p, "\n").0, "top\na\nb\nmid\nc\nend\n");
    assert_eq!(side_state(&s, &p, Side::Current), CheckState::All);
    let q = take_all(&p, &s, Side::Incoming, true);
    assert_eq!(build_output(&s, &q, "\n").0, "top\nx\nmid\nend\n");
    assert_eq!(side_state(&s, &q, Side::Current), CheckState::None);
    assert!(!any_picked(&take_all(&q, &s, Side::Incoming, false)));
}

#[test]
fn a_hunk_with_some_lines_ticks_the_rest_first() {
    let s = segs();
    let c = seg(1, &["a\n", "b\n"], &["x\n"]);
    let p = toggle_line(&empty_picks(&s), 1, Side::Current, 0);
    assert_eq!(hunk_state(&c, &p[&1], Side::Current), CheckState::Some);
    let p = toggle_hunk(&p, &c, Side::Current);
    assert_eq!(hunk_state(&c, &p[&1], Side::Current), CheckState::All);
    let p = toggle_hunk(&p, &c, Side::Current);
    assert_eq!(hunk_state(&c, &p[&1], Side::Current), CheckState::None);
}

#[test]
fn a_line_with_no_terminator_gets_the_files_only_before_another() {
    let lines = vec!["a".to_string(), "b".to_string()];
    assert_eq!(region_text(&lines, "\r\n"), "a\r\nb");
    assert_eq!(region_text(&lines[..1], "\r\n"), "a");
}

#[test]
fn the_counts_and_the_opening_region_skip_what_has_work() {
    let s = segs();
    let mut edited = BTreeSet::new();
    let p = empty_picks(&s);
    assert_eq!(unpicked_count(&s, &p, &edited), 2);
    assert_eq!(opening_region(&s, &p, &edited), Some(1));
    edited.insert(1);
    assert_eq!(unpicked_count(&s, &p, &edited), 1);
    assert_eq!(opening_region(&s, &p, &edited), Some(2));
    edited.insert(2);
    assert_eq!(opening_region(&s, &p, &edited), Some(1), "all done: the first");
}

#[test]
fn next_and_previous_wrap_round() {
    let rs = [OutRegion { id: 1, start: 5, lines: 1 }, OutRegion { id: 2, start: 9, lines: 0 }];
    assert_eq!(next_region(&rs, 1, true).map(|r| r.id), Some(1));
    assert_eq!(next_region(&rs, 5, true).map(|r| r.id), Some(2));
    assert_eq!(next_region(&rs, 9, true).map(|r| r.id), Some(1));
    assert_eq!(next_region(&rs, 5, false).map(|r| r.id), Some(2));
    assert_eq!(next_region(&rs, 9, false).map(|r| r.id), Some(1));
    assert_eq!(next_region(&[], 1, true), None);
}

#[test]
fn typing_at_a_regions_end_stays_out_and_at_its_start_goes_in() {
    assert!(change_hits(10, 0, 1, 10, 20, false), "at its start");
    assert!(change_hits(15, 0, 1, 10, 20, false), "inside");
    assert!(!change_hits(20, 0, 1, 10, 20, false), "at its end: the next line's start");
    assert!(change_hits(20, 0, 1, 10, 20, true), "unless it ends the file unterminated");
    assert!(change_hits(10, 0, 1, 10, 10, false), "into an empty one");
    assert!(change_hits(5, 8, 0, 10, 20, false), "a deletion over its edge");
    assert!(!change_hits(0, 10, 0, 10, 20, false), "a deletion up to it");
}

#[test]
fn edges_move_as_monacos_do() {
    let s = [Span { id: 1, from: 10, to: 20 }];
    assert_eq!(track_spans(&s, 0, 0, 3), [Span { id: 1, from: 13, to: 23 }], "typing before it moves it");
    assert_eq!(track_spans(&s, 10, 0, 3), [Span { id: 1, from: 10, to: 23 }], "at its start, it grows");
    assert_eq!(track_spans(&s, 15, 0, 3), [Span { id: 1, from: 10, to: 23 }], "inside");
    assert_eq!(track_spans(&s, 20, 0, 3), s, "at its end, it doesn't");
    assert_eq!(track_spans(&s, 30, 0, 3), s, "after it");
    assert_eq!(track_spans(&s, 12, 4, 0), [Span { id: 1, from: 10, to: 16 }], "a deletion inside shrinks it");
    assert_eq!(track_spans(&s, 5, 10, 0), [Span { id: 1, from: 5, to: 10 }], "over its start");
    assert_eq!(
        track_spans(&s, 10, 10, 2),
        [Span { id: 1, from: 10, to: 12 }],
        "the whole of it replaced keeps the new text inside"
    );
    assert_eq!(track_spans(&s, 5, 20, 0), [Span { id: 1, from: 5, to: 5 }], "gone, it's empty where it was");
}

#[test]
fn a_span_knows_its_lines() {
    let text = "a\nb\nc\nd";
    assert_eq!(region_of(text, &Span { id: 1, from: 2, to: 6 }), OutRegion { id: 1, start: 2, lines: 2 });
    assert_eq!(region_of(text, &Span { id: 1, from: 2, to: 2 }), OutRegion { id: 1, start: 2, lines: 0 });
    assert_eq!(region_of(text, &Span { id: 1, from: 6, to: 7 }), OutRegion { id: 1, start: 4, lines: 1 });
}

#[test]
fn built_spans_cover_what_fills_each_region_in_the_editors_line_endings() {
    let s = vec![Segment::Common("top\r\n".into()), Segment::Conflict(seg(1, &["a\r\n"], &[]))];
    let p = take_all(&empty_picks(&s), &s, Side::Current, true);
    assert_eq!(spans_of_built(&s, &p, "\r\n"), [Span { id: 1, from: 4, to: 6 }]);
}

#[test]
fn each_output_line_is_tinted_by_its_side_and_an_edited_region_by_the_base() {
    let p = Pick { current: vec![true], incoming: vec![true], first: Some(Side::Incoming) };
    assert_eq!(tint_kinds(Some(&p), 2, false), [OutputTint::From(Side::Incoming), OutputTint::From(Side::Current)]);
    assert_eq!(tint_kinds(Some(&p), 2, true), [OutputTint::Edited, OutputTint::Edited]);
    assert_eq!(
        tint_kinds(Some(&p), 3, false),
        [OutputTint::Edited, OutputTint::Edited, OutputTint::Edited],
        "a line count that doesn't add up was typed"
    );
}

#[test]
fn a_core_answer_reads_as_the_payload() {
    let v = serde_json::json!({ "path": "a", "kind": "bothModified", "text": true, "segments": [{ "kind": "common", "text": "x\n" }, { "kind": "conflict", "id": 3, "base": [], "current": ["a\n"], "incoming": ["b\n"] }], "current": { "text": "x\na\n", "regions": [{ "id": 3, "start": 2, "lines": 1 }] }, "incoming": { "text": "x\nb\n", "regions": [{ "id": 3, "start": 2, "lines": 1 }] }, "labels": { "current": "main", "incoming": "topic" }, "encoding": "UTF-8", "eol": "lf", "base": "h" });
    let f = ConflictFile::of(&v).unwrap();
    assert!(f.textual());
    assert_eq!(f.conflict(3).unwrap().incoming, ["b\n"]);
    assert_eq!(f.pane(Side::Incoming).unwrap().region_at(2), Some((3, 0)));
    assert_eq!(f.pane(Side::Incoming).unwrap().region_at(1), None);
    assert_eq!(f.label_incoming, "topic");
    assert_eq!(ConflictFile::of(&Value::Null), None);
}

#[test]
fn the_sentence_names_the_sides_it_knows() {
    assert_eq!(
        conflict_sentence("deletedByUs", Some("main"), Some("topic")),
        "Deleted in main (current), modified in topic (incoming)"
    );
    assert_eq!(conflict_sentence("bothModified", None, None), "Changed in both current and incoming");
}

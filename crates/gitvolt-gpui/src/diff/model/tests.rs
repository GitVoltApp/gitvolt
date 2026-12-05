use super::*;

#[test]
fn whitespace_shows_by_its_mode() {
    use crate::metrics::Whitespace as W;
    let marks = |text: &str, tabs: &[(u32, u32)], mode, sel| whitespace_marks(text, tabs, 0, text.len(), mode, sel);
    assert_eq!(marks("  a b  ", &[], W::None, Some((0, 7))).0, [0usize; 0]);
    assert_eq!(
        marks("  a b  ", &[], W::Boundary, None).0,
        [0, 1, 5, 6],
        "at boundaries: not the single one between words"
    );
    assert_eq!(marks("  a b  ", &[], W::All, None).0, [0, 1, 3, 5, 6]);
    let (dots, tabs) = marks("    a", &[(0, 4)], W::All, None);
    assert_eq!((dots, tabs), (vec![], vec![(0, 4)]), "a tab's spaces are its arrow");
    // "abc\t  ": a tab one column wide, and the spaces after it dots.
    assert_eq!(marks("abc   ", &[(3, 4)], W::All, None), (vec![4, 5], vec![(3, 4)]));

    // In a selection: every space it holds, the single ones between words too, and none without one.
    assert_eq!(marks("  a b  ", &[], W::Selection, None).0, [0usize; 0]);
    assert_eq!(marks("  a b  ", &[], W::Selection, Some((1, 4))).0, [1, 3]);
    assert_eq!(marks("  a b  ", &[], W::Selection, Some((5, usize::MAX))).0, [5, 6], "selected on past the line's end");
    assert_eq!(marks("a   b", &[(1, 4)], W::Selection, Some((0, 1))), (vec![], vec![]));
    assert_eq!(marks("a   b", &[(1, 4)], W::Selection, Some((1, 2))).1, [(1, 4)], "a tab by its first byte");

    // Trailing: only past the last other character; a blank line's all.
    assert_eq!(marks("  a b  ", &[], W::Trailing, None).0, [5, 6]);
    assert_eq!(marks("    ", &[], W::Trailing, None).0, [0, 1, 2, 3]);
    // "\ta \t" at four columns a tab: the leading tab plain, the trailing space and tab marked.
    assert_eq!(marks("    a   ", &[(0, 4), (6, 8)], W::Trailing, None), (vec![5], vec![(6, 8)]));
    assert_eq!(marks("        ", &[(0, 4), (4, 8)], W::Trailing, None).1, [(0, 4), (4, 8)]);

    // A wrapped line's part: only its own bytes, judged against the whole line.
    assert_eq!(whitespace_marks("  a b  ", &[], 4, 7, W::Trailing, None).0, [5, 6]);
}

fn ops(a: &str, b: &str) -> Vec<DiffOp> {
    line_ops(&split_lines(Some(a)), &split_lines(Some(b)), false)
}

#[test]
fn inline_rows_put_a_changes_removed_lines_before_its_added_ones() {
    let r = rows(&ops("a\nb\nc", "a\nB\nc"), Mode::Inline, &HashSet::new());
    assert_eq!(
        r.iter().map(|x| (x.old, x.new, x.kind)).collect::<Vec<_>>(),
        [
            (Some(0), Some(0), RowKind::Same),
            (Some(1), None, RowKind::Removed),
            (None, Some(1), RowKind::Added),
            (Some(2), Some(2), RowKind::Same),
        ]
    );
}

#[test]
fn split_rows_pair_a_change_and_fill_the_shorter_side() {
    let r = rows(&ops("a\nb\nz", "a\nB\nC\nz"), Mode::Split, &HashSet::new());
    assert_eq!(
        r.iter().map(|x| (x.old, x.new)).collect::<Vec<_>>(),
        [(Some(0), Some(0)), (Some(1), Some(1)), (None, Some(2)), (Some(2), Some(3))]
    );
    assert_eq!(r[2].kind, RowKind::Change);
}

#[test]
fn hunk_mode_folds_all_but_three_lines_around_a_change_until_opened() {
    let old: String = (0..30).map(|i| format!("l{i}\n")).collect();
    let new = old.replace("l15\n", "changed\n");
    let d = ops(&old, &new);
    let folded = rows(&d, Mode::Hunk, &HashSet::new());
    let hidden: Vec<(usize, u32)> = folded
        .iter()
        .enumerate()
        .filter_map(|(i, r)| match r.kind {
            RowKind::Hidden { count, .. } => Some((i, count)),
            _ => None,
        })
        .collect();
    // Start of file to 3 above; 3 below to the end, and the final empty line.
    assert_eq!(hidden.iter().map(|h| h.1).collect::<Vec<_>>(), [12, 12]);
    assert_eq!(
        folded.iter().filter(|r| !matches!(r.kind, RowKind::Hidden { .. })).filter_map(|r| r.old).count(),
        7,
        "3 + the removed line + 3"
    );
    let RowKind::Hidden { region, .. } = folded[hidden[0].0].kind else { unreachable!() };
    let opened = rows(&d, Mode::Hunk, &HashSet::from([region]));
    assert_eq!(opened.iter().filter(|r| matches!(r.kind, RowKind::Hidden { .. })).count(), 1);
}

#[test]
fn a_short_unchanged_run_isnt_folded() {
    let d = ops("a\nb\nc\nd\ne\nf\ng\nh\ni", "A\nb\nc\nd\ne\nf\ng\nh\nI");
    assert!(
        !rows(&d, Mode::Hunk, &HashSet::new()).iter().any(|r| matches!(r.kind, RowKind::Hidden { .. })),
        "7 lines: 3 + 3 + 1, under the minimum of 3 to hide"
    );
}

#[test]
fn whitespace_at_a_lines_ends_can_be_ignored() {
    let (a, b) = (split_lines(Some("  x\ny")), split_lines(Some("x  \ny")));
    assert!(line_ops(&a, &b, true).iter().all(|o| matches!(o, DiffOp::Equal { .. })));
    assert!(line_ops(&a, &b, false).iter().any(|o| !matches!(o, DiffOp::Equal { .. })));
}

/// Both sides marked as `build` marks them.
fn marked(a: &str, b: &str) -> (Side, Side) {
    let (ra, rb) = (split_lines(Some(a)), split_lines(Some(b)));
    let (changes, _) = line_diff(&ra, &rb, false);
    let (mut old, mut new) = (Side::new(Some(a)), Side::new(Some(b)));
    mark_changes(&changes, &ra, &rb, &mut old, &mut new);
    (old, new)
}

/// Each line's marks and where its tint runs to the row's end.
type Marks = Vec<(Vec<(u32, u32)>, Option<u32>)>;

fn marks(side: &Side) -> Marks {
    side.lines.iter().map(|l| (l.marks.clone(), l.to_end)).collect()
}

// The marks below are Monaco 0.57's inner changes for the same texts (`DefaultLinesDiffComputer`), as the web draws them.

#[test]
fn a_change_marks_the_characters_monaco_marks() {
    let (old, new) = marked("let count = 1;", "let total = 1 + 2;");
    assert_eq!(marks(&old), [(vec![(4, 9)], None)]);
    assert_eq!(marks(&new), [(vec![(4, 9), (13, 17)], None)]);
}

#[test]
fn an_insertion_takes_the_earliest_of_its_equally_good_places() {
    let b = "if rank == nil or visited[rank] then";
    let (old, new) = marked("if visited[rank] then", b);
    assert_eq!(marks(&old), [(vec![], None)], "nothing of the old line changed");
    assert_eq!(&b[new.lines[0].marks[0].0 as usize..new.lines[0].marks[0].1 as usize], " rank == nil or");
}

#[test]
fn a_change_across_lines_tints_to_the_end_of_each_but_the_last() {
    let (old, new) = marked("x", "one\ntwo\nthree");
    assert_eq!(marks(&old), [(vec![(0, 1)], None)]);
    assert_eq!(marks(&new), [(vec![], Some(0)), (vec![], Some(0)), (vec![(0, 5)], None)]);
    let (_, new) = marked("one two", "one\ntwo three");
    assert_eq!(marks(&new), [(vec![], Some(3)), (vec![(3, 9)], None)], "from the space, on to the row's end");
}

#[test]
fn a_line_added_whole_tints_to_its_end_and_a_block_marks_its_characters() {
    let (_, new) = marked("a", "a\nb");
    assert_eq!(marks(&new)[1], (vec![], Some(0)));
    // Monaco's one block, its characters changed from the second line's start to the third's end.
    let (old, new) = marked("keep\ngone\na b", "keep\na c\nnew");
    assert_eq!(marks(&old), [(vec![], None), (vec![], Some(0)), (vec![(0, 3)], None)]);
    assert_eq!(marks(&new), [(vec![], None), (vec![], Some(0)), (vec![(0, 3)], None)]);
}

#[test]
fn a_line_whose_indent_changed_marks_the_whitespace() {
    let (_, new) = marked("a\n  b\nc", "a\n    b\nc");
    assert_eq!(marks(&new)[1], (vec![(0, 2)], None));
}

/// Fictional texts, short and past 1,700 lines (a lock file, a CSV, a long source file, a JSON lock file), and what
/// Monaco's diff makes of them (`assets/monaco-diffs.mjs`): each change's lines and its runs of changed characters,
/// whitespace counted and ignored. `ui/src/diff/monacoDiffs.test.ts` checks the file against Monaco itself.
#[test]
fn the_changes_are_monacos() {
    use std::io::Read;
    let mut json = String::new();
    flate2::read::GzDecoder::new(&include_bytes!("../testdata/monaco-diffs.json.gz")[..])
        .read_to_string(&mut json)
        .unwrap();
    let pairs: serde_json::Value = serde_json::from_str(&json).unwrap();
    for p in pairs.as_array().unwrap() {
        let (old, new) = (split_lines(p["old"].as_str()), split_lines(p["new"].as_str()));
        for (key, ignore_whitespace) in [("changes", false), ("ignoringWhitespace", true)] {
            let got: Vec<serde_json::Value> = line_diff(&old, &new, ignore_whitespace)
                .0
                .iter()
                .map(|c| {
                    let inner: Vec<[usize; 8]> = c
                        .inner
                        .iter()
                        .map(|i| {
                            let (o, n) = (i.old, i.new);
                            [
                                o.start.line,
                                o.start.col,
                                o.end.line,
                                o.end.col,
                                n.start.line,
                                n.start.col,
                                n.end.line,
                                n.end.col,
                            ]
                        })
                        .collect();
                    serde_json::json!([c.old.start, c.old.end, c.new.start, c.new.end, inner])
                })
                .collect();
            assert!(serde_json::Value::from(got) == p[key], "{} ({key}): not Monaco's", p["name"]);
        }
    }
}

#[test]
fn tabs_expand_to_their_stops_and_offsets_follow() {
    let l = Line::new("a\tb\tc");
    assert_eq!(l.text.as_ref(), "a   b   c");
    assert_eq!((l.display(0), l.display(2), l.display(4)), (0, 4, 8));
    assert_eq!(Line::new("\r").text.as_ref(), "");
    assert_eq!(l.raw_text(0, 9), "a\tb\tc");
    assert_eq!(l.raw_text(2, 9), "\tb\tc", "from inside a tab's spaces, the tab");
    assert_eq!(l.raw_text(4, 6), "b\t", "to inside one");
    assert_eq!(l.raw_text(2, 3), "\t");
    assert_eq!(l.raw_text(2, 2), "");
}

#[test]
fn a_tab_is_one_character_the_caret_on_its_edges() {
    // "a\tb\tc": the tabs' spaces are 1..4 and 5..8.
    let l = Line::new("a\tb\tc");
    assert_eq!(l.tab_spans, [(1, 4), (5, 8)]);
    let near: Vec<usize> = (0..=9).map(|b| l.snap(b, None)).collect();
    assert_eq!(near, [0, 1, 1, 4, 4, 5, 5, 8, 8, 9], "inside one, its nearer edge; a tie its start");
    assert_eq!((l.snap(2, Some(true)), l.snap(3, Some(false))), (4, 1));
    assert_eq!((l.snap(1, Some(true)), l.snap(4, Some(false))), (1, 4), "on an edge, it stays");
    // A tab one column wide has no inside.
    let l = Line::new("abc\td");
    assert_eq!(l.tab_spans, [(3, 4)]);
    assert_eq!((0..=5).map(|b| l.snap(b, None)).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5]);
}

#[test]
fn a_line_stops_at_10000_utf16_units_as_monacos() {
    assert_eq!(Line::new(&"x".repeat(10_001)).text.len(), 10_000);
    assert_eq!(Line::new(&"😀".repeat(6_000)).text.chars().count(), 5_000, "an emoji is two");
}

#[test]
fn a_blank_line_takes_the_lesser_guides_around_it() {
    let side = Side::new(Some("a\n        b\n\n    c\n\nd"));
    assert_eq!(side.lines.iter().map(|l| l.guides).collect::<Vec<_>>(), [0, 2, 1, 1, 0, 0]);
}

#[test]
fn a_minimaps_slider_moves_slower_than_the_file_and_ends_at_its_end() {
    let s = minimap_slider(0., 18., 2., 700., 700., 18_000.);
    assert_eq!(s.height, (2. * 700f32 / 18.).floor());
    assert_eq!(s.top, 0.);
    let max = 18_000. - 700.;
    let end = minimap_slider(max, 18., 2., 700., 700., 18_000.);
    assert!((end.top - (700. - s.height)).abs() < 1., "the slider's at the strip's end at the file's end: {}", end.top);
}

#[test]
fn a_held_slider_stays_under_the_pointer_and_a_press_off_it_centres() {
    let (visible, content, strip) = (400., 1000., 400.);
    let s = slider_of(visible, content, 300., strip).unwrap();
    assert_eq!((s.top, s.height), (120., 160.), "proportional");
    let y = 150.;
    let at = slider_grab(y, visible, content, 300., strip);
    assert!(at > 0. && at < 1.);
    assert!((scroll_top_at(y, visible, content, strip, at) - 300.).abs() < 0.5, "holding it doesn't move the view");
    assert_eq!(slider_grab(380., visible, content, 300., strip), 0.5);
    assert_eq!(scroll_top_at(10_000., visible, content, strip, 0.5), content - visible, "past the end");
    assert_eq!(scroll_top_at(-10_000., visible, content, strip, 0.5), 0., "before the start");
}

#[test]
fn a_long_files_slider_keeps_its_least_size_and_a_short_one_has_none() {
    assert_eq!(slider_of(400., 100_000., 0., 400.).unwrap().height, 20.);
    assert_eq!(slider_of(400., 300., 0., 400.), None);
    assert_eq!(slider_grab(5., 400., 300., 0., 400.), 0.5);
}

#[test]
fn a_short_change_still_shows_on_the_strip_and_stays_on_it() {
    assert_eq!(mark_span(100., 1., 0.1, 400.), (9., 2.));
    assert_eq!(mark_span(0., 1., 0.1, 400.), (0., 2.), "at the top");
    assert_eq!(mark_span(3999., 1., 0.1, 400.), (398., 2.), "at the end");
}

#[test]
fn changes_step_by_block_and_the_ruler_has_one_mark_per_run_and_colour() {
    let r = rows(&ops("a\nb\nc\nd", "a\nB\nc\nD\nE"), Mode::Inline, &HashSet::new());
    assert_eq!(change_starts(&r), [1, 4]);
    assert_eq!(ruler_marks(&r), [(1, 1, true), (2, 1, false), (4, 1, true), (5, 2, false)]);
}

#[test]
fn unaligned_rows_show_the_texts_as_they_are() {
    let (old, new) = (Side::new(Some("a\nb\nc")), Side::new(Some("a\nB")));
    let pairs = |r: Vec<Row>| r.iter().map(|x| (x.old, x.new, x.kind)).collect::<Vec<_>>();
    assert_eq!(
        pairs(unaligned_rows(&old, &new, false)),
        [(None, Some(0), RowKind::Same), (None, Some(1), RowKind::Same)],
        "the new side alone"
    );
    assert_eq!(
        pairs(unaligned_rows(&old, &new, true)),
        [(Some(0), Some(0), RowKind::Same), (Some(1), Some(1), RowKind::Same), (Some(2), None, RowKind::Same)],
        "side by side"
    );
    assert_eq!(unaligned_rows(&old, &Side::new(None), false).len(), 3, "a file that's gone: its old lines");
}

#[test]
fn the_rulers_pieces_lie_where_its_marks_do_as_many_deep() {
    // A big file's marks, packed many to a pixel, some running on, at a ratio that leaves their spans on half pixels.
    let (red, green) = (gpui::hsla(0., 0.6, 0.5, 0.6), gpui::hsla(0.33, 0.6, 0.5, 0.6));
    let mut marks = Vec::new();
    for i in 0..3000usize {
        marks.push((i * 10, 1 + i % 3, true));
        marks.push((i * 10 + 3, if i % 50 == 0 { 40 } else { 1 }, false));
    }
    let (ratio, strip) = (0.0137, 413.);
    let top_of = |row: usize| row as f32 * 19.;
    let span = |&(first, rows, _): &(usize, usize, bool)| {
        mark_span(top_of(first), top_of(first + rows) - top_of(first), ratio, strip)
    };
    let laid: Vec<(usize, f32, f32, Hsla)> =
        marks.iter().map(|m| (usize::from(!m.2), span(m).0, span(m).1, if m.2 { red } else { green })).collect();
    let pieces = ruler_pieces(&laid);
    assert!(pieces.len() < 1000, "far fewer pieces than marks: {}", pieces.len());
    for (lane, colour) in [(0, red), (1, green)] {
        let mine: Vec<&RulerPiece> = pieces.iter().filter(|p| p.lane == lane).collect();
        assert!(
            mine.windows(2).all(|w| w[0].top + w[0].height <= w[1].top + 1e-3
                && (w[0].colour != w[1].colour || w[0].top + w[0].height < w[1].top)),
            "apart, and joined where they meet in one colour"
        );
        // Every quarter pixel: the colour as many times over as marks lie there.
        for q in 0..(strip as usize * 4) {
            let y = q as f32 / 4. + 0.125;
            let over = laid.iter().filter(|m| m.0 == lane && y >= m.1 && y < m.1 + m.2).count();
            let piece = mine.iter().find(|p| y >= p.top && y < p.top + p.height);
            match piece {
                None => assert_eq!(over, 0, "at {y}, lane {lane}"),
                Some(p) => {
                    assert_eq!(Hsla { a: colour.a, ..p.colour }, colour, "its own colour, at {y}");
                    assert!(
                        (p.colour.a - (1. - (1. - colour.a).powi(over as i32))).abs() < 1e-5,
                        "{over} deep at {y}, lane {lane}"
                    );
                }
            }
        }
    }
}

#[test]
fn the_rulers_colours_lie_over_each_other_in_their_order() {
    let (red, green) = (gpui::hsla(0., 1., 0.5, 0.6), gpui::hsla(1. / 3., 1., 0.5, 0.6));
    let pieces = ruler_pieces(&[(0, 0., 4., red), (0, 2., 4., green), (0, 6., 2., green)]);
    assert_eq!(
        pieces.iter().map(|p| (p.top, p.height)).collect::<Vec<_>>(),
        [(0., 2.), (2., 2.), (4., 4.)],
        "the second and third meet in one colour"
    );
    assert_eq!((pieces[0].colour, pieces[2].colour), (red, green));
    // Green over red, as the GPU blends them over whatever's below: premultiplied, in sRGB.
    let both = Rgba::from(pieces[1].colour);
    let want = [0.6 * 0.4 / 0.84, 0.6 / 0.84, 0., 0.84];
    for (got, want) in [both.r, both.g, both.b, both.a].into_iter().zip(want) {
        assert!((got - want).abs() < 1e-4, "{both:?}");
    }
    let other_way = ruler_pieces(&[(0, 2., 4., green), (0, 0., 4., red)]);
    assert_ne!(other_way[1].colour, pieces[1].colour, "red over green isn't green over red");
    assert!(ruler_pieces(&[]).is_empty());
}

#[test]
fn a_fold_runs_over_what_is_indented_deeper() {
    let side = Side::new(Some("a {\n    b {\n        c\n\n        d\n    }\n\n    e\n}\nf"));
    assert_eq!(fold_ends(&side, 4), [Some(7), Some(4), None, None, None, None, None, None, None, None]);
    let open = rows_of_file(&side, &HashSet::new());
    assert_eq!(open.len(), 10);
    assert_eq!(
        rows_of_file(&side, &HashSet::from([1])).iter().filter_map(|r| r.new).collect::<Vec<_>>(),
        [0, 1, 5, 6, 7, 8, 9]
    );
    assert_eq!(rows_of_file(&side, &HashSet::from([0])).iter().filter_map(|r| r.new).collect::<Vec<_>>(), [0, 8, 9]);
}

#[test]
fn the_folds_open_at_a_line_are_those_above_it_that_run_past_it() {
    let brute = |ends: &[Option<u32>], n: u32| {
        (0..n).filter(|i| ends.get(*i as usize).copied().flatten().is_some_and(|e| e > n)).collect::<Vec<u32>>()
    };
    let text = "a {\n    b {\n        c\n\n        d\n    }\n\n    e\n}\nf\nclass S\n{\n    fn g()\n    {\n        h\n    }\n}\n";
    let ends = fold_ends(&Side::new(Some(text)), 4);
    // And folds that don't nest, which an indentation's never makes but a moved fold might.
    let crossed = [Some(5), Some(8), None, Some(4), None, None, Some(9), None, None, None, None];
    for ends in [&ends[..], &crossed[..]] {
        let scopes = Scopes::of(ends);
        for n in 0..ends.len() as u32 + 2 {
            assert_eq!(scopes.around(ends, n), brute(ends, n), "line {n} of {ends:?}");
        }
    }
}

/// Each fold's (start, end), by line.
fn folds(text: &str) -> Vec<(u32, u32)> {
    let ends = fold_ends(&Side::new(Some(text)), 4);
    ends.iter().enumerate().filter_map(|(i, e)| e.map(|e| (i as u32, e))).collect()
}

#[test]
fn a_brace_on_its_own_line_folds_from_the_declaration_above() {
    let psr12 = "class Store\n{\n    public function save(User $user)\n    {\n        $this->db->put($user);\n    }\n}";
    assert_eq!(folds(psr12), [(0, 5), (2, 4)], "the class and the method, not their braces");
    let allman = "if (ready)\n{\n    go();\n}\nelse\n{ // not yet\n    wait();\n}";
    assert_eq!(folds(allman), [(0, 2), (4, 6)]);
    let chained = "} else\n{\n    b();\n}";
    assert_eq!(folds(chained), [(0, 2)]);
    let continued = "class Store extends Base\n    implements Saves\n{\n    int n;\n}";
    assert_eq!(folds(continued), [(0, 3)], "over the continuation, from the line that starts it");
    let csharp = "namespace Shop\n{\n    [Serializable]\n    public class Cart\n    {\n        int n;\n    }\n}";
    assert_eq!(folds(csharp), [(0, 6), (3, 5)]);
    let tabs = "function save()\n{\n\treturn 1;\n}";
    assert_eq!(folds(tabs), [(0, 2)], "a tab indents too");
}

#[test]
fn other_blocks_fold_as_indented() {
    assert_eq!(folds("function save() {\n    return 1;\n}"), [(0, 1)], "K&R");
    assert_eq!(folds("def save(user):\n    if user:\n        put(user)\n    return\n"), [(0, 3), (1, 2)], "Python");
    assert_eq!(folds("{\n    \"a\": 1\n}"), [(0, 1)], "nothing above");
    assert_eq!(
        folds("[\n    {\n        1\n    },\n    {\n        2\n    }\n]"),
        [(0, 6), (1, 2), (4, 5)],
        "after a closing one"
    );
    assert_eq!(folds("go();\n{\n    scoped();\n}"), [(1, 2)], "after a finished statement");
    assert_eq!(folds("// note\n{\n    a;\n}"), [(1, 2)], "after a comment");
    assert_eq!(folds("f()\n{\n    {\n        a;\n    }\n}"), [(0, 4), (2, 3)], "an inner one, under a brace");
}

fn rows_of_file(side: &Side, folded: &HashSet<u32>) -> Vec<Row> {
    file_rows(side, &Side::new(None), folded, &fold_ends(side, 4))
}

#[test]
fn wrapping_prefers_a_space_or_punctuation_and_keeps_the_indent() {
    assert_eq!(wrap_points("short", 10, 0), Vec::<u32>::new());
    assert_eq!(wrap_points("aaaa bbbb cccc", 10, 0), [10], "after the space that fits");
    assert_eq!(wrap_points("aaaaaaaaaaaaaaa", 10, 0), [10], "anywhere when it must");
    assert_eq!(wrap_points("aaaaaaaaaaaaaaaaaaaaaaaaa", 10, 0), [10, 20]);
    assert_eq!(wrap_points("foo(bar, baz)", 6, 0), [3, 9], "before the opening one, after the comma");
    assert_eq!(wrap_points("    aaaaaaaaaaaaaaaa", 10, 4), [10, 16], "continuations have the indent's fewer columns");
    assert_eq!(wrap_points("語語語", 4, 0), [6], "a wide character takes two columns");
}

#[test]
fn file_view_shows_the_new_side_or_a_deleted_files_old_one() {
    let (a, b) = (Side::new(Some("x\ny")), Side::new(None));
    assert_eq!(file_rows(&a, &b, &HashSet::new(), &[])[1], Row { old: None, new: Some(1), kind: RowKind::Same });
    assert_eq!(file_rows(&b, &a, &HashSet::new(), &[])[1], Row { old: Some(1), new: None, kind: RowKind::Same });
}

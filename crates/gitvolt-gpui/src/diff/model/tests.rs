use super::*;

#[test]
fn whitespace_shows_by_its_mode() {
    let (dots, _) = whitespace_marks("  a b  ", &[], 0, 7, 1, 4);
    assert_eq!(dots, [0, 1, 5, 6], "at boundaries: not the single one between words");
    let (dots, _) = whitespace_marks("  a b  ", &[], 0, 7, 2, 4);
    assert_eq!(dots, [0, 1, 3, 5, 6]);
    let (dots, tabs) = whitespace_marks("    a", &[0], 0, 5, 2, 4);
    assert_eq!((dots, tabs), (vec![], vec![0]), "a tab's spaces are its arrow");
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

#[test]
fn a_change_marks_the_words_that_differ() {
    let (l, r) = word_changes("let count = 1;", "let total = 1 + 2;");
    assert_eq!((l.as_slice(), r.as_slice()), (&[(4, 9)][..], &[(4, 9), (13, 17)][..]));
}

#[test]
fn a_block_of_unequal_length_spreads_its_marks_over_its_lines() {
    let (old_raw, new_raw) = (vec!["one two"], vec!["one", "two three"]);
    let d = vec![DiffOp::Replace { old_index: 0, old_len: 1, new_index: 0, new_len: 2 }];
    let (mut old, mut new) = (Side::new(Some("one two")), Side::new(Some("one\ntwo three")));
    mark_words(&d, &old_raw, &new_raw, &mut old, &mut new);
    assert!(!old.lines[0].marks.is_empty());
    assert_eq!(new.lines[1].marks.last().map(|m| m.1), Some(9), "through the line's end, within it");
    assert!(new.lines[0].marks.iter().all(|m| m.1 <= 3));
}

#[test]
fn tabs_expand_to_their_stops_and_offsets_follow() {
    let l = Line::new("a\tb\tc");
    assert_eq!(l.text.as_ref(), "a   b   c");
    assert_eq!((l.display(0), l.display(2), l.display(4)), (0, 4, 8));
    assert_eq!(Line::new("\r").text.as_ref(), "");
}

#[test]
fn a_blank_line_takes_the_lesser_guides_around_it() {
    let side = Side::new(Some("a\n        b\n\n    c\n\nd"));
    assert_eq!(side.lines.iter().map(|l| l.guides).collect::<Vec<_>>(), [0, 2, 1, 1, 0, 0]);
}

#[test]
fn an_insertion_takes_the_earliest_of_its_equally_good_places() {
    let (left, right) = word_changes("if visited[rank] then", "if rank == nil or visited[rank] then");
    assert!(left.is_empty(), "nothing of the old line changed");
    assert_eq!(&"if rank == nil or visited[rank] then"[right[0].0..right[0].1], " rank == nil or");
}

#[test]
fn a_line_added_or_removed_whole_tints_to_its_end_and_a_paired_one_only_its_words() {
    let (old_raw, new_raw) = (["keep", "gone", "a b"], ["keep", "a c", "new"]);
    let ops = [
        DiffOp::Equal { old_index: 0, new_index: 0, len: 1 },
        DiffOp::Delete { old_index: 1, old_len: 1, new_index: 1 },
        DiffOp::Replace { old_index: 2, old_len: 1, new_index: 1, new_len: 1 },
        DiffOp::Insert { old_index: 3, new_index: 2, new_len: 1 },
    ];
    let mut old = Side::new(Some(&old_raw.join("\n")));
    let mut new = Side::new(Some(&new_raw.join("\n")));
    mark_words(&ops, &old_raw, &new_raw, &mut old, &mut new);
    assert_eq!(old.lines[1].to_end, Some(0));
    assert_eq!(new.lines[2].to_end, Some(0));
    assert_eq!(old.lines[2].to_end, None);
    assert_eq!(new.lines[1].to_end, None);
    assert!(!new.lines[1].marks.is_empty());
}

#[test]
fn a_block_of_unequal_sides_pairs_its_lines_by_their_words_and_the_rest_are_whole() {
    let pairs = align_lines(
        &["local function step30(rank)", "    local v31 = 31"],
        &["    replaced_a = 1", "    replaced_b = 2", "    replaced_c = 3"],
    );
    assert_eq!(pairs, Some(vec![(1, 2)]), "the later line of the equally good ones");
    let huge = vec!["x"; 60];
    assert_eq!(align_lines(&huge, &huge[..59]), None);
}

#[test]
fn a_change_across_lines_tints_to_the_end_of_each_but_the_last() {
    let (a, b) = ("x", "one\ntwo\nthree");
    let (_, r) = word_changes(a, b);
    let mut new = Side::new(Some(b));
    spread_marks(b, &r, &mut new, 0);
    assert_eq!(new.lines[0].to_end, Some(0));
    assert_eq!(new.lines[1].to_end, Some(0));
    assert_eq!(new.lines[2].to_end, None);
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
fn a_long_files_lines_compared_as_numbers_line_up_as_their_text_does() {
    let old: Vec<String> = (0..3000).map(|i| format!("  \"pkg-{}\": \"{}.0.0\",", i % 700, i % 7)).collect();
    let new: Vec<String> = old
        .iter()
        .enumerate()
        .map(|(i, l)| if i % 9 == 0 { l.replace(".0.0", ".1.0") } else { l.clone() })
        .filter(|l| !l.contains("pkg-13\""))
        .collect();
    let (old, new): (Vec<&str>, Vec<&str>) =
        (old.iter().map(String::as_str).collect(), new.iter().map(String::as_str).collect());
    let by_text = capture_diff_slices_deadline(Algorithm::Myers, &old, &new, None);
    assert_eq!(line_ops(&old, &new, false), by_text);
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
    assert_eq!(fold_ends(&side), [Some(7), Some(4), None, None, None, None, None, None, None, None]);
    let open = rows_of_file(&side, &HashSet::new());
    assert_eq!(open.len(), 10);
    assert_eq!(
        rows_of_file(&side, &HashSet::from([1])).iter().filter_map(|r| r.new).collect::<Vec<_>>(),
        [0, 1, 5, 6, 7, 8, 9]
    );
    assert_eq!(rows_of_file(&side, &HashSet::from([0])).iter().filter_map(|r| r.new).collect::<Vec<_>>(), [0, 8, 9]);
}

fn rows_of_file(side: &Side, folded: &HashSet<u32>) -> Vec<Row> {
    file_rows(side, &Side::new(None), folded, &fold_ends(side))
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

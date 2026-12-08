use super::super::ast::{Flavor, parse};
use super::super::boxes::{Params, build};
use super::super::safe::to_dom;
use super::*;
use std::prelude::v1::test;

/// Every character `0.5 em` wide, on a font with an ascent of 14 and a descent of 4 at 13 px.
pub(in crate::md) struct Fake;

impl Shaper for Fake {
    fn shape(&mut self, text: &str, style: &TextStyle) -> Shaped {
        let adv = (style.size * 0.5).round();
        let glyphs: Vec<Glyph> = text
            .char_indices()
            .enumerate()
            .map(|(i, (b, _))| Glyph {
                id: GlyphId(0),
                font: FontId(0),
                index: b as u32,
                x: i as f32 * adv,
                emoji: false,
            })
            .collect();
        let width = glyphs.len() as f32 * adv;
        Shaped { glyphs, width }
    }
    fn metrics(&mut self, style: &TextStyle) -> FontM {
        FontM {
            ascent: (style.size * 14. / 13.).round(),
            descent: (style.size * 4. / 13.).round(),
            gap: 0.,
            x_height: (style.size / 2.).round(),
        }
    }
    fn image(&mut self, _: u32) -> ImageState {
        ImageState::Shown { w: 100., h: 50. }
    }
}

#[test]
fn a_column_with_room_is_never_a_fraction_short_of_its_widest_cell() {
    // "East room" measured 85.7 with its padding: rounded down to 85, it wrapped.
    assert_eq!(whole_columns(&[85.7, 140.2], &[0., 0.], 400., true), [86., 141.]);
    // No room for it: down, the rest to the last, as before.
    assert_eq!(whole_columns(&[85.7, 140.2], &[0., 0.], 226., true), [85., 141.]);
    assert_eq!(whole_columns(&[60.5, 90.5], &[0., 0.], 151., false), [60., 91.]);
    // A column at its least keeps all of it, from the last.
    assert_eq!(whole_columns(&[60.5, 90.5], &[60.5, 40.], 151., false), [61., 90.]);
    assert_eq!(whole_columns(&[60.4, 30.3, 90.5], &[60.4, 30.3, 40.], 181., false), [61., 31., 89.]);
}

#[test]
fn glyphs_land_on_device_pixels_at_any_scale() {
    let at_125 = super::super::view::device_snap(1.25);
    // 7.3 and 14.6 apart: on 1.25's grid, 7.2 and 14.4, not 7 and 15.
    assert_eq!([at_125(7.3), at_125(14.6)], [7.2, 14.4]);
    assert_eq!(super::super::view::device_snap(1.)(7.6), 8.);
}

pub(super) fn built(md: &str) -> Built {
    build(
        &to_dom(&parse(md, Flavor::Github, false).root),
        Params { font_px: 13., line_height: 1.55, editor_code: true },
        None,
    )
}

fn tops(md: &str, w: f32) -> (Built, Vec<Laid>) {
    let b = built(md);
    let laid = b.tops.iter().map(|t| layout_box(t, w, &b.stream, &mut Fake)).collect();
    (b, laid)
}

fn lines(l: &Laid) -> &LaidInline {
    match &l.kind {
        LaidKind::Inline(i) => i,
        other => panic!("not inline: {other:?}"),
    }
}

#[test]
fn a_paragraph_breaks_where_it_may_and_keeps_its_line_height() {
    let (_, l) = tops("aaaa bbbb cccc dddd", 7. * 10.);
    let i = lines(&l[0]);
    assert_eq!(i.lines.len(), 2, "ten characters a line");
    assert_eq!(l[0].h, 2. * lu(13. * 1.55));
    assert_eq!(i.lines[0].baseline, 14. + 1., "ascent and half the leading, floored");
}

#[test]
fn a_word_too_long_for_the_line_breaks_at_a_character() {
    let (_, l) = tops(&"x".repeat(25), 70.);
    assert_eq!(lines(&l[0]).lines.len(), 3);
}

#[test]
fn margins_collapse_between_siblings_and_through_parents() {
    let (b, l) = tops("para\n\n## head\n\n> quote\n\nend", 700.);
    // A heading's top of 16 beats a paragraph's bottom of 10.
    assert_eq!(b.tops[1].margin.top, 16.);
    assert_eq!(l[1].mt, 16.);
    // A quote takes its last paragraph's 10, not 20.
    assert_eq!(l[2].mb, 10.);
    assert_eq!(l[0].mb, 10.);
}

#[test]
fn the_first_and_the_last_blocks_lose_their_outer_margins() {
    let (b, _) = tops("## a\n\nb", 700.);
    assert_eq!(b.tops[0].margin.top, 0.);
    assert_eq!(b.tops[1].margin.bottom, 0.);
}

#[test]
fn a_tight_item_has_no_paragraph_and_a_nested_list_a_margin() {
    let (b, l) = tops("- one\n- two\n  - three\n", 700.);
    let BoxKind::Flow(items) = &b.tops[0].kind else { panic!() };
    assert_eq!(items[1].margin.top, 2.);
    assert!(matches!(items[0].marker, Some(Marker::Bullet(MarkerKind::Disc))));
    let LaidKind::Flow(p) = &l[0].kind else { panic!() };
    assert_eq!(p[0].x, 26., "2em of 13 px");
    assert_eq!(p[1].y - p[0].y, lu(13. * 1.55) + 2.);
}

#[test]
fn a_list_numbered_from_the_largest_number_stays_there() {
    let b = built("<ol start=\"9223372036854775807\"><li>a</li><li>b</li></ol>");
    let BoxKind::Flow(items) = &b.tops[0].kind else { panic!() };
    assert!(matches!(&items[1].marker, Some(Marker::Number(n)) if n == "9223372036854775807. "));
}

#[test]
fn inline_code_has_its_padding_and_sub_and_sup_leave_the_line_alone() {
    let (_, l) = tops("a `b` c<sup>2</sup>", 700.);
    let i = lines(&l[0]);
    assert_eq!(l[0].h, lu(13. * 1.55), "the line's as tall as the strut");
    assert!(i.lines[0].frags.iter().any(|f| f.w > 4. && f.w < 5.), "0.35em");
}

#[test]
fn a_table_takes_its_contents_width_up_to_the_measure() {
    let (b, l) = tops("| a | b |\n|---|---|\n| long cell | x |\n", 700.);
    let LaidKind::Table(t) = &l[0].kind else { panic!() };
    assert_eq!(t.rows.len(), 2);
    assert_eq!(t.rows[0].boxes[0].1, 9. * 7. + 20. + 1., "max content, padding, half borders");
    assert_eq!(t.width, 84. + 28. + 1.);
    let BoxKind::Table(tb) = &b.tops[0].kind else { panic!() };
    assert_eq!(tb.rows[1].bg, None, "the first row of tbody isn't shaded");
    assert!(!t.overflow);
    // Narrower than its contents: the columns give up what they can.
    let (_, l) = tops("| a | b |\n|---|---|\n| one two three four five six | x |\n", 150.);
    let LaidKind::Table(t) = &l[0].kind else { panic!() };
    assert!(t.width <= 150.);
    assert!(t.rows[1].h > 30., "the long cell wraps");
    let (_, l) = tops(&format!("| a |\n|---|\n| {} |\n", "x".repeat(50)), 100.);
    let LaidKind::Table(t) = &l[0].kind else { panic!() };
    assert!(t.overflow, "a word it can't break scrolls");
}

#[test]
fn the_front_matter_fills_a_room_of_a_fraction_without_scrolling() {
    for w in [300., 300.3, 300.5, 300.7, 517.6] {
        let b = build(
            &to_dom(
                &parse("---\ntitle: Gallery release notes\nversion: 1\n---\n\n# Gallery\n", Flavor::Github, true).root,
            ),
            Params { font_px: 13., line_height: 1.55, editor_code: true },
            None,
        );
        let l: Vec<Laid> = b.tops.iter().map(|t| layout_box(t, w, &b.stream, &mut Fake)).collect();
        let LaidKind::Table(t) = &l[0].kind else { panic!("{:?}", l[0].kind) };
        assert!(!t.overflow, "at {w}");
        let right = t.rows[0].boxes.last().map(|(x, cw)| x + cw).unwrap();
        assert!(right <= w && right >= w - 1.5, "at {w}: the values end at {right}");
    }
}

#[test]
fn colspans_cannot_multiply_a_table_into_billions_of_columns() {
    let row = "<td colspan=1000>x</td>".repeat(50_000);
    let (_, l) = tops(&format!("<table><tr>{row}</tr><tr><td>a</td></tr></table>"), 700.);
    let LaidKind::Table(t) = &l[0].kind else { panic!() };
    assert_eq!(t.rows.len(), 2);
    assert!(t.rows[0].boxes.len() <= MAX_COLUMNS);
}

#[test]
fn tables_in_tables_with_spans_cost_their_size_not_two_to_their_depth() {
    let s = "<table><tr><td colspan=2>".repeat(40) + "x";
    let started = std::time::Instant::now();
    let (_, l) = tops(&s, 700.);
    assert!(!l.is_empty());
    assert!(started.elapsed().as_secs() < 30);
}

#[test]
fn the_deepest_tree_lets_boxes_and_layout_finish_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(1 << 21)
        .spawn(|| {
            for s in [
                "<div>".repeat(5_000) + "x",
                "<details open>".repeat(5_000) + "x",
                "<blockquote>".repeat(5_000) + "x",
                "> ".repeat(5_000) + "x",
                "- ".repeat(5_000) + "x",
                "<ul><li>".repeat(5_000) + "x",
                "<table><tr><td>".repeat(5_000) + "x",
            ] {
                let (_, l) = tops(&s, 700.);
                assert!(!l.is_empty(), "{}", &s[..8]);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_long_code_line_scrolls_and_takes_a_scrollbars_room() {
    let (_, l) = tops(&format!("```\n{}\n```\n", "x".repeat(200)), 300.);
    let LaidKind::Code(c) = &l[0].kind else { panic!() };
    assert!(c.overflow);
    assert_eq!(l[0].h, c.line_h + 16. + 10.);
}

#[test]
fn an_empty_html_block_takes_no_room_and_an_anchor_stays() {
    let (b, l) = tops("before\n\n<a name=\"here\"></a>\n\nafter", 700.);
    // Its paragraph holds nothing, so its margins collapse through it, as in the browser.
    assert_eq!(l[1].h, 0.);
    assert!(b.anchors.contains_key("user-content-here"));
}

#[test]
fn a_closed_details_shows_only_its_summary() {
    let (_, closed) = tops("<details><summary>S</summary>\n\nbody\n\n</details>", 700.);
    let (_, open) = tops("<details open><summary>S</summary>\n\nbody\n\n</details>", 700.);
    assert!(open[0].h > closed[0].h);
}

#[test]
fn the_stream_holds_the_text_in_order_for_a_selection() {
    let b = built("# T\n\na **b** c\n\n- x\n- y\n\n| h |\n|---|\n| d |\n");
    assert_eq!(b.stream, "T\n\na b c\n\nx\ny\nh\nd\n\n");
}

/// Advances of a fraction of a pixel, wider in bold, as a real font's: what whole columns round against.
struct Fractional;

impl Shaper for Fractional {
    fn shape(&mut self, text: &str, style: &TextStyle) -> Shaped {
        let adv = style.size * if style.weight >= 600 { 0.537 } else { 0.491 };
        let glyphs: Vec<Glyph> = text
            .char_indices()
            .enumerate()
            .map(|(i, (b, _))| Glyph {
                id: GlyphId(0),
                font: FontId(0),
                index: b as u32,
                x: i as f32 * adv,
                emoji: false,
            })
            .collect();
        let width = glyphs.len() as f32 * adv;
        Shaped { glyphs, width }
    }
    fn metrics(&mut self, style: &TextStyle) -> FontM {
        Fake.metrics(style)
    }
    fn image(&mut self, _: u32) -> ImageState {
        ImageState::Shown { w: 100., h: 50. }
    }
}

#[test]
fn a_tables_words_stay_whole_while_their_columns_can_grow() {
    // A reference's parameters: a short bold header word over shorter cells, code spans with their padding, and a
    // description long enough that the columns share out the room between their least and their most.
    let mut md = String::from("| Name | Type | Required | Default | Description |\n|---|---|---|---|---|\n");
    for k in 0..6 {
        md += &format!(
            "| `grove_{k}_label` | `string` | {} | `{}` | The grove's label, as the owner set it, trimmed to 64 characters and ignored when deleted. |\n",
            if k % 2 == 0 { "Yes" } else { "No" },
            k * 10
        );
    }
    let b = built(&md);
    let BoxKind::Table(tb) = &b.tops[0].kind else { panic!() };
    let (_, least, _) = table_columns(tb, &b.stream, &mut Fractional);
    let need = least.iter().map(|m| m.ceil()).sum::<f32>() + 1.;
    let mut w = need.floor();
    while w < 900. {
        let laid = layout_box(&b.tops[0], w, &b.stream, &mut Fractional);
        let LaidKind::Table(t) = &laid.kind else { panic!() };
        for (r, row) in t.rows.iter().enumerate() {
            // Every cell but the description's is one word: one line, never "Require" over "d".
            for (c, cell) in row.cells.iter().enumerate().take(4) {
                assert_eq!(lines(&cell.laid).lines.len(), 1, "row {r}, column {c} at {w}");
            }
        }
        assert!(!t.overflow || w < need, "at {w} it fits, at its least {need}");
        w += 0.7;
    }
}

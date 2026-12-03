use super::*;
use crate::media::pdf::encode;

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}
fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).rposition(|w| w == needle)
}

fn sample() -> Doc {
    Doc {
        title: "Orbital design".into(),
        subtitle: "Game design document".into(),
        author: "Wen Castellano".into(),
        date: "2025-02-20".into(),
        meta: vec![("Version".into(), "0.4".into()), ("Status".into(), "Draft".into())],
        cover: Some(Canvas::filled(48, 27, 3)),
        blocks: vec![
            Block::H1("Overview".into()),
            Block::Para("Orbital is a game about orbits, cargo and bad decisions. ".repeat(60)),
            Block::H2("The loop".into()),
            Block::Bullets(vec!["Fly between stations".into(), "Trade what you carry".into()]),
            Block::Callout("Fuel is the one resource you can't buy back mid-burn.".into()),
            Block::Table(Table {
                columns: vec![
                    Column { title: "Ship".into(), width: 0.6, right: false },
                    Column { title: "Cargo".into(), width: 0.4, right: true },
                ],
                rows: (0..80).map(|i| vec![format!("Ship {i}"), format!("{i} t")]).collect(),
                caption: "Ship classes".into(),
            }),
            Block::Diagram(Diagram {
                height: 160.0,
                caption: "A transfer orbit".into(),
                shapes: vec![
                    Shape::Disc { cx: 233.0, cy: 80.0, r: 20.0, colour: TEAL },
                    Shape::Ellipse { cx: 233.0, cy: 80.0, rx: 120.0, ry: 50.0, colour: GOLD, dashed: true },
                    Shape::Arrow { from: (40.0, 140.0), to: (120.0, 100.0), colour: INK },
                    Shape::Box { x: 300.0, y: 20.0, w: 100.0, h: 30.0, fill: NAVY, label: "Station".into() },
                    Shape::Line { from: (0.0, 80.0), to: (467.0, 80.0), colour: RULE, dashed: true },
                    Shape::Label { x: 10.0, y: 20.0, text: "Burn here".into(), size: 9.0, colour: INK, bold: true },
                ],
            }),
            Block::Image { canvas: Canvas::filled(32, 18, 12), scale: 6.0, caption: "The title".into() },
        ],
    }
}

#[test]
fn xref_offsets_and_stream_lengths_are_right() {
    let pdf = render(&sample());
    assert!(pdf.starts_with(b"%PDF-1.7\n"));
    let sx = rfind(&pdf, b"startxref\n").unwrap() + 10;
    let end = sx + pdf[sx..].iter().position(|&b| b == b'\n').unwrap();
    let xref: usize = std::str::from_utf8(&pdf[sx..end]).unwrap().parse().unwrap();
    assert!(pdf[xref..].starts_with(b"xref\n0 "));
    let table = std::str::from_utf8(&pdf[xref..sx]).unwrap();
    for (i, line) in table.lines().skip(3).take_while(|l| l.ends_with(" n ")).enumerate() {
        let off: usize = line[..10].parse().unwrap();
        assert!(pdf[off..].starts_with(format!("{} 0 obj\n", i + 1).as_bytes()), "object {}", i + 1);
    }
    let mut at = 0;
    while let Some(s) = find(&pdf[at..], b">>\nstream\n") {
        let start = at + s + 10;
        let dict_start = rfind(&pdf[..start], b"<<").unwrap();
        let dict = std::str::from_utf8(&pdf[dict_start..start]).unwrap();
        let len: usize = dict.split("/Length ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
        assert!(pdf[start + len..].starts_with(b"\nendstream"), "stream at {start}");
        at = start + len;
    }
}

#[test]
fn content_flows_across_pages_and_tables_repeat_their_header() {
    let pdf = render(&sample());
    let text = String::from_utf8_lossy(&pdf);
    let count: usize = text.split("/Count ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
    assert!(count >= 4, "cover, long paragraph, long table: {count} pages");
    let Ok(dir) = tempfile::tempdir() else { return };
    let path = dir.path().join("doc.pdf");
    std::fs::write(&path, &pdf).unwrap();
    let Ok(info) = std::process::Command::new("pdfinfo").arg(&path).output() else {
        eprintln!("skipping: no poppler-utils");
        return;
    };
    let info = String::from_utf8_lossy(&info.stdout);
    // Poppler pads its labels to its longest one, which varies by version.
    let field = |name: &str| info.lines().find_map(|l| l.strip_prefix(name)).map(str::trim);
    assert_eq!(field("Title:"), Some("Orbital design"), "{info}");
    assert_eq!(field("Pages:"), Some(count.to_string().as_str()), "{info}");
    let out = std::process::Command::new("pdftotext").arg(&path).arg("-").output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    for want in [
        "Overview",
        "The loop",
        "Fly between stations",
        "Ship 79",
        "A transfer orbit",
        "Burn here",
        &format!("Page {count} of {count}"),
    ] {
        assert!(text.contains(want), "{want:?} in the text");
    }
    assert!(text.matches("Cargo").count() >= 2, "the table's header repeats on its second page");
}

fn bare(blocks: Vec<Block>) -> Doc {
    Doc {
        title: "Orbital design".into(),
        subtitle: "Notes".into(),
        author: "Wen Castellano".into(),
        date: "2025-02-20".into(),
        meta: Vec::new(),
        cover: None,
        blocks,
    }
}

#[test]
fn an_h1_is_never_left_alone_above_its_h2() {
    // The filler's length sweeps the heading through every height on the page.
    for words in 1..900 {
        let doc = bare(vec![
            Block::Para("filler ".repeat(words)),
            Block::H1("Heading".into()),
            Block::H2("Subhead".into()),
            Block::Para("Body text under the subhead.".into()),
        ]);
        let l = paginate(&doc);
        let page_of = |text: &str| l.pages.iter().position(|p| p.0.contains(&encode(text))).expect(text);
        assert_eq!(page_of("Heading"), page_of("Subhead"), "{words} words of filler");
    }
}

#[test]
fn a_split_table_keeps_three_rows_on_each_side_or_moves_whole() {
    // The filler's length sweeps the table's break through every row of a page.
    for rows_n in [5, 8] {
        for words in 1..700 {
            let rows: Vec<Vec<String>> =
                (0..rows_n).map(|i| vec![format!("Row {i}"), "Some words in the cell".into()]).collect();
            let columns = vec![
                Column { title: "Item".into(), width: 0.5, right: false },
                Column { title: "Note".into(), width: 0.5, right: false },
            ];
            let doc = bare(vec![
                Block::Para("filler ".repeat(words)),
                Block::Table(Table { columns, rows, caption: "Sizes".into() }),
            ]);
            let l = paginate(&doc);
            let counts: Vec<usize> = l.pages.iter().map(|p| p.0.matches("(Row ").count()).filter(|&c| c > 0).collect();
            assert_eq!(counts.iter().sum::<usize>(), rows_n, "{words} words: {counts:?}");
            assert!(
                counts.len() == 1 || counts.iter().all(|&c| c >= SPLIT_MIN_ROWS),
                "{rows_n} rows, {words} words of filler: {counts:?}"
            );
        }
    }
}

#[test]
fn info_strings_are_pdfdocencoded() {
    assert_eq!(encode_info("Orbital \u{2014} design"), "(Orbital \\204 design)");
    assert_eq!(
        encode_info("\u{201C}a\u{201D} \u{2018}b\u{2019} \u{2013}\u{2022}\u{2026}"),
        "(\\215a\\216 \\217b\\220 \\205\\200\\203)"
    );
    assert_eq!(encode_info("caf\u{e9} \u{4e2d}"), "(caf\\351 ?)");
    let pdf = render(&bare(vec![Block::Para("Text.".into())]));
    let mut doc = bare(vec![Block::Para("Text.".into())]);
    doc.title = "Orbital \u{2014} design".into();
    let pdf_titled = render(&doc);
    assert!(find(&pdf_titled, b"/Title (Orbital \\204 design)").is_some());
    assert!(find(&pdf, b"/Title (Orbital design)").is_some());
    let Ok(dir) = tempfile::tempdir() else { return };
    let path = dir.path().join("titled.pdf");
    std::fs::write(&path, &pdf_titled).unwrap();
    let Ok(info) = std::process::Command::new("pdfinfo").arg(&path).output() else {
        eprintln!("skipping: no poppler-utils");
        return;
    };
    let info = String::from_utf8_lossy(&info.stdout);
    let title = info.lines().find_map(|l| l.strip_prefix("Title:")).map(str::trim);
    assert_eq!(title, Some("Orbital \u{2014} design"), "{info}");
}

#[test]
fn rendering_repeats_and_strings_are_escaped() {
    assert_eq!(render(&sample()), render(&sample()));
    assert_eq!(crate::media::pdf::encode("a (b) \\ é — •"), "(a \\(b\\) \\\\ \\351 \\227 \\225)");
    assert!(
        crate::media::pdf::text_width(Font::Bold, 10.0, "WWW")
            > crate::media::pdf::text_width(Font::Regular, 10.0, "iii") * 3.0
    );
}

//! A long generated API reference in Markdown, its new version with as many sections again inserted between the old
//! ones: some 2,200 lines against 4,100, most of them table rows and examples alike from one section to the next. Its
//! markers mustn't wait seconds for its lines to be compared.

use super::data::{DiffData, colourable};
use super::tests::change;
use super::*;
use crate::diff::lines::{LineChange, SeqDiff, Texts};
use crate::diff::model::{Side, change_ops, line_diff, mark_changes, split_lines};
use crate::md::sample::reference;
use std::prelude::v1::test;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The shape it's tested on: about the size of the file that was slow.
fn pair() -> (String, String) {
    (reference(70, |i| i % 2 == 0, false), reference(70, |_| true, true))
}

#[test]
fn the_synthetic_reference_has_the_slow_files_shape() {
    let (old, new) = pair();
    let (a, b) = (split_lines(Some(&old)), split_lines(Some(&new)));
    assert!((1_900..2_300).contains(&a.len()) && (4_000..4_400).contains(&b.len()), "{} against {}", a.len(), b.len());
    assert!(b.iter().filter(|l| l.starts_with('|')).count() > 1_500);
}

/// Its lines compare in a moment, each inserted section an insertion of its own and each section revised a change of its
/// line. Monaco's one pass over the whole text takes another, equally short, way at those 7: it pairs the revised
/// section's heading with the inserted one's before it, which differs by a digit, and inserts the rest after.
#[test]
fn a_long_reference_with_sections_inserted_compares_in_a_moment() {
    let (old, new) = pair();
    let (a, b) = (split_lines(Some(&old)), split_lines(Some(&new)));
    let start = Instant::now();
    let (changes, _) = line_diff(&a, &b, false);
    let took = start.elapsed();
    // A debug build on a loaded machine: a few ms in a release build.
    assert!(took < Duration::from_millis(1500), "{took:?}");
    let inserted = changes.iter().filter(|c| c.old.is_empty()).count();
    let revised = changes.iter().filter(|c| c.old.len() == 1 && c.new.len() == 1).count();
    assert_eq!((inserted, revised, changes.len()), (35, 7, 42), "{changes:?}");
}

fn as_json(changes: &[LineChange]) -> serde_json::Value {
    changes
        .iter()
        .map(|c| {
            let inner: Vec<[usize; 8]> = c
                .inner
                .iter()
                .map(|i| {
                    let (o, n) = (i.old, i.new);
                    [o.start.line, o.start.col, o.end.line, o.end.col, n.start.line, n.start.col, n.end.line, n.end.col]
                })
                .collect();
            serde_json::json!([c.old.start, c.old.end, c.new.start, c.new.end, inner])
        })
        .collect()
}

/// The line diff's stages on two texts, timed.
pub(super) fn stages(old: &str, new: &str, monaco: Option<serde_json::Value>) {
    use crate::diff::anchors::{Anchors, diffs_of};
    use crate::diff::lines::js_trim;
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    let (a, b) = (split_lines(Some(old)), split_lines(Some(new)));
    println!("old {} lines, {} bytes; new {} lines, {} bytes", a.len(), old.len(), b.len(), new.len());
    let start = Instant::now();
    let (changes, _) = line_diff(&a, &b, false);
    println!(
        "line diff, all of it (line_diff)                 {:>9.2} ms, {} changes",
        ms(start.elapsed()),
        changes.len()
    );
    if let Some(m) = monaco {
        println!("  Monaco's: {}", if as_json(&changes) == m { "the same" } else { "DIFFERENT" });
    }
    let far = Instant::now() + Duration::from_secs(120);
    let (ka, kb): (Vec<&str>, Vec<&str>) =
        (a.iter().map(|l| js_trim(l)).collect(), b.iter().map(|l| js_trim(l)).collect());
    let start = Instant::now();
    let (aligned, anchors) = Anchors::build(&ka, &kb, far);
    println!("  lines lined up (Anchors::build)                {:>9.2} ms", ms(start.elapsed()));
    let t = Texts { old: &a, new: &b, ignore_whitespace: false };
    let (ha, hb) = anchors.hashes();
    let start = Instant::now();
    let diffs = t.line_diffs(ha, hb, diffs_of(&aligned));
    println!(
        "  heuristics (line_diffs)                        {:>9.2} ms, {} changes",
        ms(start.elapsed()),
        diffs.len()
    );
    let mut each: Vec<(Duration, SeqDiff, usize)> = diffs
        .iter()
        .map(|&d| {
            let start = Instant::now();
            let items = t.refine(d, far).unwrap();
            (start.elapsed(), d, items.len())
        })
        .collect();
    let total: Duration = each.iter().map(|e| e.0).sum();
    each.sort_by_key(|e| std::cmp::Reverse(e.0));
    println!("  characters, change by change (refine)          {:>9.2} ms", ms(total));
    for (d, c, n) in each.iter().take(5) {
        println!("    {:>9.2} ms  old {:?} new {:?}, {n} runs", ms(*d), c.a, c.b);
    }
    for (name, text) in [("old", old), ("new", new)] {
        let Some((mut tk, raw, _)) = colourable("api.md", Some(text)) else {
            println!("colours, {name} side: none, past the highlighting limit");
            continue;
        };
        let mut each: Vec<(Duration, usize)> = raw
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let start = Instant::now();
                tk.lines(&[l]).unwrap();
                (start.elapsed(), i)
            })
            .collect();
        let total: Duration = each.iter().map(|e| e.0).sum();
        each.sort_by_key(|e| std::cmp::Reverse(e.0));
        println!("colours, {name} side, line by line                {:>9.2} ms", ms(total));
        for (d, i) in each.iter().take(4) {
            println!("    {:>9.2} ms  line {i}", ms(*d));
        }
    }
}

/// By hand, in a release build: `cargo nextest run -p gitvolt-gpui --release --run-ignored only bench_a_long_reference_s
/// --no-capture`. What each stage of opening its source diff takes. `GITVOLT_DIFF_PAIRS`, a folder of `name.old` and
/// `name.new` (and Monaco's changes as `name.monaco.json`, to compare): the stages of each pair there instead, printing
/// times, counts and line numbers, none of their text.
#[test]
#[ignore = "bench: prints times"]
fn bench_a_long_reference_source_diff() {
    if let Ok(dir) = std::env::var("GITVOLT_DIFF_PAIRS") {
        let mut names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok()?.path().to_str()?.strip_suffix(".old").map(str::to_string))
            .collect();
        names.sort();
        for n in names {
            println!("=== {n}");
            let (old, new) = (
                std::fs::read_to_string(format!("{n}.old")).unwrap(),
                std::fs::read_to_string(format!("{n}.new")).unwrap(),
            );
            let monaco =
                std::fs::read_to_string(format!("{n}.monaco.json")).ok().map(|j| serde_json::from_str(&j).unwrap());
            stages(&old, &new, monaco);
        }
        return;
    }
    let (old, new) = pair();
    stages(&old, &new, None);
    open_stages(&old, &new);
}

/// What the rest of opening a source diff takes: its sides, marks, colours, rows and layout.
pub(super) fn open_stages(old: &str, new: &str) {
    let (old, new) = (old.to_string(), new.to_string());
    let time = |name: &str, f: &mut dyn FnMut()| {
        let start = Instant::now();
        f();
        println!("{name:<48} {:>9.2} ms", start.elapsed().as_secs_f64() * 1e3);
    };
    time("DiffData::build, all of it (off the UI thread)", &mut || {
        DiffData::build(Some(&old), Some(&new), false, "UTF-8".into(), None);
    });
    let (a, b) = (split_lines(Some(&old)), split_lines(Some(&new)));
    let mut sides = None;
    time("sides (lines, tabs, guides, swatches)", &mut || sides = Some((Side::new(Some(&old)), Side::new(Some(&new)))));
    let (mut sa, mut sb) = sides.unwrap();
    let (changes, _) = line_diff(&a, &b, false);
    time("marks (change_ops, mark_changes)", &mut || {
        change_ops(&changes, a.len(), b.len());
        mark_changes(&changes, &a, &b, &mut sa, &mut sb);
    });
    for (name, text) in [("old", &old), ("new", &new)] {
        let Some((mut tk, raw, _)) = colourable("api.md", Some(text.as_str())) else {
            println!("colours, {name} side: none, past the highlighting limit");
            continue;
        };
        let first = raw.len().min(128);
        time(&format!("colours, {name} side, first 128 lines (grammar)"), &mut || {
            tk.lines(&raw[..first]).unwrap();
        });
        time(&format!("colours, {name} side, the rest"), &mut || {
            tk.lines(&raw[first..]).unwrap();
        });
    }
    let data = Arc::new(DiffData::build(Some(&old), Some(&new), false, "UTF-8".into(), None));
    for mode in [Mode::Hunk, Mode::Inline, Mode::Split] {
        let mut d = DiffState::new(change());
        d.mode = mode;
        time(&format!("rows and layout, {mode:?} (set_data, ensure_layout)"), &mut || {
            d.set_data(data.clone());
            d.reveal_first = true;
            d.ensure_layout(1200., 800.);
        });
    }
}

/// By hand, in a release build: what opening the diff takes on the UI thread, view by view, to its first frame drawn.
#[gpui::test]
#[ignore = "bench: prints times"]
fn bench_a_long_reference_first_frame(cx: &mut gpui::TestAppContext) {
    let (old, new) = pair();
    first_frames(cx, &old, &new);
}

/// What opening a diff takes on the UI thread, view by view, to its first frame drawn, and a scroll frame after it.
pub(super) fn first_frames(cx: &mut gpui::TestAppContext, old: &str, new: &str) {
    use gpui::PlatformTextSystem;
    let platform = gpui_platform::current_platform(false).text_system();
    let text: Arc<dyn PlatformTextSystem> = Arc::new(crate::glyphs::Whole::new(platform));
    text.add_fonts(crate::glyphs::bundled_fonts()).expect("the bundled fonts");
    let mut app = gpui::TestAppContext::build_with_text_system(cx.dispatcher.clone(), None, text);
    for (name, view, mode, minimap) in [
        ("inline", ViewKind::Diff, Mode::Inline, false),
        ("split", ViewKind::Diff, Mode::Split, false),
        ("file+minimap", ViewKind::File, Mode::Inline, true),
    ] {
        crate::metrics::set_editor_style(crate::metrics::EditorStyle {
            sticky: true,
            minimap,
            ..crate::metrics::editor_style()
        });
        let start = Instant::now();
        let mut f = super::keys_tests::open(&mut app, old, new, mode, false);
        let opened = start.elapsed();
        let start = Instant::now();
        f.window
            .update(&mut f.cx, |v, _, cx| {
                let d = v.tabs[0].diff.as_mut().unwrap();
                d.view = view;
                d.relayout();
                cx.notify();
            })
            .unwrap();
        f.cx.run_until_parked();
        let switched = start.elapsed();
        let start = Instant::now();
        f.window
            .update(&mut f.cx, |v, _, cx| {
                v.tabs[0].diff.as_mut().unwrap().scroll_by(40.);
                cx.notify();
            })
            .unwrap();
        f.cx.run_until_parked();
        println!(
            "{name:<14} opened (build, set_data, first frame) {:>8.2} ms; view set {:>8.2} ms; a scroll frame {:>6.2} ms",
            opened.as_secs_f64() * 1e3,
            switched.as_secs_f64() * 1e3,
            start.elapsed().as_secs_f64() * 1e3
        );
    }
    app.run_until_parked();
    app.quit();
    app.run_until_parked();
}

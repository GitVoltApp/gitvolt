//! A long file cut down to a few lines: a controller of some 2,000 lines of TypeScript split into files of their own,
//! one diff change of most of it against a handful of lines, then a removal to the end. Its characters are what's
//! costly to compare; its colours mustn't wait for them.

use super::data::{DiffData, colourable};
use super::tests::change;
use super::*;
use crate::diff::lines::{SeqDiff, Span as Run, Texts};
use crate::diff::model::{Side, change_ops, line_diff, mark_changes, split_lines};
use std::fmt::Write;
use std::prelude::v1::test;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A fictional controller: imports, a class of `handlers` handlers (classes, strings, template literals, regex literals,
/// comments), its export, then helpers. Its new side: the imports cut down to re-exports of the files it was split into,
/// and the export, with what followed it gone.
pub(super) fn split_controller(handlers: usize) -> (String, String) {
    let mut old = String::from(
        "import { Router, type Request, type Response } from \"../http/router\";\n\
         import { ShelfStore } from \"../store/shelves\";\n\
         import { audit } from \"../audit\";\n\
         \n\
         /** Shelves, their entries and who may read them. */\n\
         export class ShelfController {\n  constructor(private readonly store: ShelfStore) {}\n\n",
    );
    for i in 0..handlers {
        let _ = write!(
            old,
            "  /** Shelf {i}, newest first ({kind}). */\n\
             \x20 async listShelf{i}(req: Request, res: Response) {{\n\
             \x20   const limit = Number(req.query.limit ?? {limit});\n\
             \x20   const id = /^shelf-{i}-[a-z0-9]{{4,12}}$/i;\n\
             \x20   if (!id.test(String(req.params.id))) {{\n\
             \x20     res.status(400).json({{ error: `No shelf ${{req.params.id}}` }});\n\
             \x20     return;\n\
             \x20   }}\n\
             \x20   // Newest first; the store pages them.\n\
             \x20   const list = await this.store.entries(\"shelf-{i}\", limit);\n\
             \x20   const names = list.map((e) => `${{e.title}} (${{e.pages}})`);\n\
             \x20   audit(\"list\", {{ shelf: {i}, count: list.length }});\n\
             \x20   res.json({{ shelf: {i}, names }});\n\
             \x20 }}\n\n",
            kind = ["atlas", "novel", "journal", "map"][i % 4],
            limit = 10 + i % 7,
        );
    }
    old.push_str("}\n\nconst shelfController = new ShelfController(new ShelfStore());\n");
    old.push_str("export default shelfController;\n");
    for i in 0..handlers / 12 {
        let _ = write!(
            old,
            "\n/** Shelf {i}'s label, as the catalogue prints it. */\n\
             export function shelfLabel{i}(name: string, pages: number): string {{\n\
             \x20 const short = name.length > 40 ? `${{name.slice(0, 39)}}…` : name;\n\
             \x20 return `${{short}} · ${{pages}} p. · shelf {i}`;\n\
             }}\n\
             \n\
             export const SHELF_{i}_CODE = /^[A-Z]{{2}}-{i}-\\d{{3}}$/;\n\
             // Codes before the 2019 catalogue had no dash.\n\
             export const OLD_SHELF_{i}_CODE = /^[A-Z]{{2}}{i}\\d{{3}}$/;\n\
             export const shelf{i}Title = \"Shelf {i}: the reading room's \\\"{kind}\\\" stacks\";\n\
             export function isShelf{i}(code: string): boolean {{\n\
             \x20 return SHELF_{i}_CODE.test(code) || OLD_SHELF_{i}_CODE.test(code);\n\
             }}\n",
            kind = ["atlas", "novel", "journal", "map"][i % 4],
        );
    }
    let mut new = String::from(
        "import { Router, type Request, type Response } from \"../http/router\";\n\
         import { ShelfStore } from \"../store/shelves\";\n\n",
    );
    for area in ["lists", "entries", "readers", "labels", "codes", "audit", "search", "export", "import", "shares"] {
        let _ = writeln!(new, "export * from \"./shelves/{area}\";");
    }
    new.push_str("\nconst shelfController = new ShelfController(new ShelfStore());\n");
    new.push_str("export default shelfController;\n");
    (old, new)
}

/// The shape it's tested on: about the size of the file that was slow.
fn pair() -> (String, String) {
    split_controller(125)
}

#[test]
fn the_synthetic_controller_has_the_slow_files_shape() {
    let (old, new) = pair();
    let (a, b) = (split_lines(Some(&old)), split_lines(Some(&new)));
    assert!((1_900..2_200).contains(&a.len()) && b.len() < 25, "{} lines against {}", a.len(), b.len());
    assert!(a.iter().map(|l| l.len()).max().unwrap() <= 130);
}

/// The characters of a change of most of a long file against a few lines aren't compared one by one: Myers' cost
/// grows with the square of the characters only one side has. Its lines still line up: the export the two sides
/// share stays equal, and what's after it is a removal of its own.
#[test]
fn a_long_file_cut_to_a_few_lines_compares_in_a_moment() {
    let (old, new) = pair();
    let (a, b) = (split_lines(Some(&old)), split_lines(Some(&new)));
    let start = Instant::now();
    let (changes, _) = line_diff(&a, &b, false);
    let took = start.elapsed();
    // A debug build on a loaded machine: the bounded comparison takes a few ms in a release build, the unbounded one
    // seconds.
    assert!(took < Duration::from_millis(1500), "{took:?}");
    let export = a.iter().position(|l| l.starts_with("export default")).unwrap();
    let export_new = b.iter().position(|l| l.starts_with("export default")).unwrap();
    assert_eq!(changes.len(), 2, "the cut, then the removal past the export: {changes:?}");
    let cut = &changes[0];
    assert!(!cut.old.is_empty() && cut.old.end < export && cut.new.end < export_new, "{cut:?}");
    assert!(changes[1].old.start == export + 1 && changes[1].new.is_empty(), "{:?}", changes[1]);
}

/// The colours of a long file's first lines are the same whether made from its text before its lines are compared or
/// after: the early ones stay.
#[test]
fn colours_made_before_the_diff_are_the_diffs() {
    let (old, new) = pair();
    let mut early = None;
    let built = DiffData::build_showing(Some(&old), Some(&new), false, "UTF-8".into(), None, Duration::ZERO, |d| {
        early = Some(d)
    });
    let early = early.expect("no time to wait: the text first");
    for (text, early, built) in [(&old, &early.old, &built.old), (&new, &early.new, &built.new)] {
        let colour = |side: &Side| {
            let (mut t, raw, _) = colourable("shelves.ts", Some(text.as_str())).unwrap();
            side.mapped_spans(0, t.lines(&raw[..raw.len().min(128)]).unwrap())
        };
        assert_eq!(colour(early), colour(built));
    }
}

/// By hand, in a release build: `cargo nextest run -p gitvolt-gpui --release --run-ignored only lopsided` (add
/// `--no-capture`). What each stage of opening the diff takes.
#[test]
#[ignore = "bench: prints times"]
fn bench_a_long_file_cut_to_a_few_lines() {
    let (old, new) = pair();
    let time = |name: &str, f: &mut dyn FnMut()| {
        let start = Instant::now();
        f();
        println!("{name:<44} {:>9.2} ms", start.elapsed().as_secs_f64() * 1e3);
    };
    let (a, b) = (split_lines(Some(&old)), split_lines(Some(&new)));
    println!("old {} lines, {} bytes; new {} lines, {} bytes", a.len(), old.len(), b.len(), new.len());
    let mut sides = None;
    time("sides (lines, tabs, guides, swatches)", &mut || sides = Some((Side::new(Some(&old)), Side::new(Some(&new)))));
    let (mut sa, mut sb) = sides.unwrap();
    let mut diff = None;
    time("line diff, all of it (line_diff)", &mut || diff = Some(line_diff(&a, &b, false)));
    let (changes, _) = diff.unwrap();
    println!("  {} changes: {:?}", changes.len(), changes.iter().map(|c| (&c.old, &c.new)).collect::<Vec<_>>());
    let t = Texts { old: &a, new: &b, ignore_whitespace: false };
    if let Some(big) = changes.iter().find(|c| !c.old.is_empty() && !c.new.is_empty()) {
        let d = SeqDiff::new(Run::new(big.old.start, big.old.end), Run::new(big.new.start, big.new.end));
        time("  its characters, the big change (refine)", &mut || {
            t.refine(d, Instant::now() + Duration::from_secs(120));
        });
    }
    time("marks (change_ops, mark_changes)", &mut || {
        change_ops(&changes, a.len(), b.len());
        mark_changes(&changes, &a, &b, &mut sa, &mut sb);
    });
    for (name, text) in [("old", &old), ("new", &new)] {
        let (mut tk, raw, _) = colourable("shelves.ts", Some(text.as_str())).unwrap();
        let first = raw.len().min(128);
        time(&format!("colours, {name} side, first 128 lines (grammar)"), &mut || {
            tk.lines(&raw[..first]).unwrap();
        });
        time(&format!("colours, {name} side, the rest"), &mut || {
            tk.lines(&raw[first..]).unwrap();
        });
    }
    let (mut tk, raw, _) = colourable("shelves.ts", Some(old.as_str())).unwrap();
    let start = Instant::now();
    tk.lines(&raw).unwrap();
    println!("  warm: {:.1} µs a line", start.elapsed().as_secs_f64() * 1e6 / raw.len() as f64);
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

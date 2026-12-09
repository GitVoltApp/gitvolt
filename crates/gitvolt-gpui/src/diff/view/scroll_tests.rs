//! What a scroll frame costs: the lines it shapes and the minimap's drawing, and (ignored, run by hand in a release build)
//! where a frame's time goes in each view.

use super::data::Highlight;
use super::keys_tests::{Fx, open};
use super::*;
use crate::diff::textmate::Span;
use gpui::{
    FontId, FontMetrics, FontRun, GlyphId, LineLayout, PlatformTextSystem, RenderGlyphParams, TextRenderingMode,
};
use std::borrow::Cow;
use std::cell::RefCell;
use std::prelude::v1::test;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

thread_local! {
    static STAGES: RefCell<Vec<(&'static str, Duration)>> = const { RefCell::new(Vec::new()) };
}

/// `timed`'s: a stage's time, added up until `take_stages`.
pub(super) fn note(stage: &'static str, d: Duration) {
    STAGES.with_borrow_mut(|s| match s.iter_mut().find(|x| x.0 == stage) {
        Some(x) => x.1 += d,
        None => s.push((stage, d)),
    });
}

fn take_stages() -> Vec<(&'static str, Duration)> {
    STAGES.take()
}

/// A text system whose shapings are counted and timed: the lines GPUI's line cache didn't already have.
struct Counted {
    inner: Arc<dyn PlatformTextSystem>,
    lines: AtomicU64,
    nanos: AtomicU64,
}

impl Counted {
    fn new(inner: Arc<dyn PlatformTextSystem>) -> Arc<Self> {
        Arc::new(Self { inner, lines: AtomicU64::new(0), nanos: AtomicU64::new(0) })
    }

    /// Lines shaped and the time it took, since the last call.
    fn take(&self) -> (u64, Duration) {
        (self.lines.swap(0, Relaxed), Duration::from_nanos(self.nanos.swap(0, Relaxed)))
    }
}

impl PlatformTextSystem for Counted {
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> anyhow::Result<()> {
        self.inner.add_fonts(fonts)
    }
    fn all_font_names(&self) -> Vec<String> {
        self.inner.all_font_names()
    }
    fn font_id(&self, descriptor: &Font) -> anyhow::Result<FontId> {
        self.inner.font_id(descriptor)
    }
    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        self.inner.font_metrics(font_id)
    }
    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> anyhow::Result<Bounds<f32>> {
        self.inner.typographic_bounds(font_id, glyph_id)
    }
    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> anyhow::Result<Size<f32>> {
        self.inner.advance(font_id, glyph_id)
    }
    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        self.inner.glyph_for_char(font_id, ch)
    }
    fn glyph_raster_bounds(&self, params: &RenderGlyphParams) -> anyhow::Result<Bounds<DevicePixels>> {
        self.inner.glyph_raster_bounds(params)
    }
    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> anyhow::Result<(Size<DevicePixels>, Vec<u8>)> {
        self.inner.rasterize_glyph(params, raster_bounds)
    }
    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        let at = Instant::now();
        let out = self.inner.layout_line(text, font_size, runs);
        self.nanos.fetch_add(at.elapsed().as_nanos() as u64, Relaxed);
        self.lines.fetch_add(1, Relaxed);
        out
    }
    fn recommended_rendering_mode(&self, font_id: FontId, font_size: Pixels) -> TextRenderingMode {
        self.inner.recommended_rendering_mode(font_id, font_size)
    }
}

/// `test` in a test app on `cx`'s scheduler whose text goes through `text`.
fn with_text(cx: &TestAppContext, text: Arc<Counted>, test: impl FnOnce(&mut TestAppContext)) {
    let mut app = TestAppContext::build_with_text_system(cx.dispatcher.clone(), None, text);
    test(&mut app);
    app.run_until_parked();
    app.quit();
    app.run_until_parked();
}

/// A long, fictional TypeScript file: a namespace of classes of short methods, nested four deep, so sticky scroll has
/// scopes to pin. `changed`: every 37th line differs.
fn harbour(lines: usize, changed: bool) -> String {
    let mut out = String::new();
    let mut n = 0;
    out.push_str("export namespace Harbour {\n");
    'all: for class in 0.. {
        out.push_str(&format!("    export class Dock{class} extends Berth {{\n"));
        out.push_str(&format!("        private value{class}: number = {class};\n"));
        for method in 0..20 {
            let tide = if changed && (n / 10) % 37 == 3 { "ebb" } else { "flood" };
            let body = [
                format!("        public moor{method}(value: number, tide: string): number {{"),
                format!("            const level = value * {method} + this.value{class};"),
                format!("            if (level > {method} && tide !== '{tide}') {{"),
                format!("                return this.moor{}(value - 1, tide);", method.max(1) - 1),
                "            }".into(),
                format!("            // The {tide} tide at berth {method} of dock {class}."),
                "            return level + tide.length;".into(),
                "        }".into(),
                String::new(),
                format!("        public static readonly NAME_{method} = 'dock-{class}-{method}';"),
            ];
            for line in body {
                out.push_str(&line);
                out.push('\n');
                n += 1;
                if n >= lines {
                    break 'all;
                }
            }
        }
        out.push_str("    }\n");
    }
    out.push_str("}\n");
    out
}

/// Colour spans as a TypeScript grammar would give them: keywords, types, numbers, strings, comments; punctuation
/// the editor's own colour.
fn spans(line: &str) -> Vec<Span> {
    const KEYWORDS: [&str; 14] = [
        "export",
        "namespace",
        "class",
        "extends",
        "private",
        "public",
        "static",
        "readonly",
        "const",
        "if",
        "return",
        "this",
        "number",
        "string",
    ];
    let b = line.as_bytes();
    let mut out = Vec::new();
    let span =
        |start: usize, end: usize, color: u32, font: u8| Span { start: start as u32, end: end as u32, color, font };
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'/' && b.get(i + 1) == Some(&b'/') {
            out.push(span(i, b.len(), 0x6a9955, crate::diff::textmate::FONT_ITALIC));
            break;
        }
        let start = i;
        if c == b'\'' {
            i += 1;
            while i < b.len() && b[i] != b'\'' {
                i += 1;
            }
            i = (i + 1).min(b.len());
            out.push(span(start, i, 0xce9178, 0));
        } else if c.is_ascii_digit() {
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            out.push(span(start, i, 0xb5cea8, 0));
        } else if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let word = &line[start..i];
            let color = if KEYWORDS.contains(&word) {
                0x569cd6
            } else if word.starts_with(|c: char| c.is_ascii_uppercase()) {
                0x4ec9b0
            } else {
                0x9cdcfe
            };
            out.push(span(start, i, color, 0));
        } else {
            i += 1;
        }
    }
    out
}

fn colours(text: &str) -> Vec<Arc<Vec<Vec<Span>>>> {
    let lines: Vec<Vec<Span>> = text.split('\n').map(spans).collect();
    lines.chunks(COLOUR_CHUNK).map(|c| Arc::new(c.to_vec())).collect()
}

#[derive(Clone, Copy)]
struct Config {
    name: &'static str,
    view: ViewKind,
    mode: Mode,
    whitespace: bool,
    occurrences: bool,
    sticky: bool,
    minimap: bool,
}

const PLAIN: Config = Config {
    name: "",
    view: ViewKind::Diff,
    mode: Mode::Inline,
    whitespace: false,
    occurrences: false,
    sticky: false,
    minimap: false,
};

/// `old` and `new` open in `config`'s view, coloured, at row `top`: the caret on a `value` when it shows occurrences.
fn shown(cx: &mut TestAppContext, old: &str, new: &str, config: Config, top: usize) -> Fx {
    crate::metrics::set_editor_style(crate::metrics::EditorStyle {
        whitespace: if config.whitespace { "all" } else { "none" }.into(),
        sticky: config.sticky,
        minimap: config.minimap,
        ..crate::metrics::editor_style()
    });
    let mut f = open(cx, old, new, Mode::Inline, false);
    let highlight = Arc::new(Highlight { old: colours(old), new: colours(new) });
    f.window
        .update(&mut f.cx, |v, _, cx| {
            let d = v.tabs[0].diff.as_mut().unwrap();
            d.highlight = highlight;
            d.coloured = true;
            d.view = config.view;
            d.set_mode(config.mode);
            cx.notify();
        })
        .unwrap();
    f.cx.run_until_parked();
    f.cx.simulate_scale_factor_change(1.25);
    f.cx.run_until_parked();
    f.window
        .update(&mut f.cx, |v, _, cx| {
            let d = v.tabs[0].diff.as_mut().unwrap();
            d.scroll = d.layout.offsets.get(top).copied().unwrap_or(0.);
            cx.notify();
        })
        .unwrap();
    f.cx.run_until_parked();
    if config.occurrences {
        let (row, byte) = f.diff(|d| {
            // Below what sticky scroll pins.
            let first = d.layout.row_at(d.scroll) + 10;
            let data = d.data.clone().unwrap();
            d.rows[first..]
                .iter()
                .enumerate()
                .find_map(|(i, r)| {
                    let n = r.new? as usize;
                    data.new.lines[n].text.find("(value").map(|b| (first + i, b + 2))
                })
                .unwrap()
        });
        // From the line's start by the keys: a click far into a line can land off where the test's font is narrower.
        f.click(row, 0, false);
        f.keys(&vec!["right"; byte].join(" "));
        f.cx.executor().advance_clock(Duration::from_millis(60));
        f.cx.run_until_parked();
        assert!(f.diff(|d| d.occurrences.marks().words.len()) > 100, "`value` marked all down the file");
    }
    f
}

/// A frame after scrolling `dy` px: its time, the scroll's and the frame's drawing (a test window draws as the update ends).
fn frame(f: &mut Fx, dy: f32) -> Duration {
    let at = Instant::now();
    f.window
        .update(&mut f.cx, |v, _, cx| {
            v.tabs[0].diff.as_mut().unwrap().scroll_by(dy);
            cx.notify();
        })
        .unwrap();
    f.cx.run_until_parked();
    at.elapsed()
}

/// Sticky scroll's rows by halves are the rows a walk up from the top finds: past removed rows and hidden regions, whose
/// rows show no new line.
#[test]
fn a_scopes_row_by_halves_is_the_one_a_walk_finds() {
    let mut rows = Vec::new();
    let mut new = 0;
    for i in 0..400u32 {
        let kind = match i % 13 {
            3 | 4 => RowKind::Removed,
            9 => RowKind::Hidden { count: 5, region: i },
            _ => RowKind::Same,
        };
        let shows = matches!(kind, RowKind::Same);
        rows.push(Row { old: Some(i), new: shows.then_some(new), kind });
        // A hidden region's lines take numbers too.
        new += if shows {
            1
        } else if matches!(kind, RowKind::Hidden { .. }) {
            5
        } else {
            0
        };
    }
    let walk = |end: usize, n: u32| (0..end).find(|&r| rows[r].new == Some(n));
    for end in [1, 2, 17, 200, 400] {
        for n in 0..new + 2 {
            assert_eq!(super::layout::row_of(&rows[..end], n, |r| r.new), walk(end, n), "line {n} in {end} rows");
        }
    }
}

/// Sticky scroll's top line inside a long removed block is the line above it, from the rows' index: no walk up the block.
#[test]
fn a_rows_line_above_is_kept_with_the_rows() {
    let mut rows = vec![Row { old: Some(0), new: Some(0), kind: RowKind::Same }];
    rows.extend((1..5001).map(|i| Row { old: Some(i), new: None, kind: RowKind::Removed }));
    rows.push(Row { old: Some(5001), new: Some(1), kind: RowKind::Same });
    let above = super::layout::Above::of(&rows);
    assert_eq!((above.new[4000], above.new[5001]), (Some(0), Some(1)));
    assert_eq!((above.old[4000], above.either[4000]), (Some(4000), Some(4000)));
    for (ix, at) in above.new.iter().enumerate() {
        assert_eq!(*at, rows[..=ix].iter().rev().find_map(|r| r.new), "row {ix}");
    }
}

/// A text whose scope index isn't built yet pins nothing, rather than walking every line above; built, the same scopes.
#[gpui::test]
fn sticky_scroll_waits_for_the_scope_index(cx: &mut TestAppContext) {
    let (old, new) = (harbour(3000, false), harbour(3000, true));
    let mut f = shown(cx, &old, &new, Config { sticky: true, ..PLAIN }, 1000);
    let pinned = f.diff(|d| d.sticky_rows());
    assert!(!pinned.is_empty(), "scopes pinned at line 1000");
    f.window
        .update(&mut f.cx, |v, _, cx| {
            let d = v.tabs[0].diff.as_mut().unwrap();
            d.fold_ends = std::rc::Rc::new(Vec::new());
            assert!(d.sticky_rows().is_empty(), "none before the index is built");
            d.relayout();
            cx.notify();
        })
        .unwrap();
    f.cx.run_until_parked();
    assert_eq!(f.diff(|d| d.sticky_rows()), pinned, "the same once it is");
}

/// A scroll frame shapes only what came into view: each new line's text and its number, nothing already drawn.
#[gpui::test]
fn a_scroll_frame_shapes_only_the_lines_that_came_into_view(cx: &mut TestAppContext) {
    let text = Counted::new(Arc::new(gpui::NoopTextSystem));
    let (old, new) = (harbour(3000, false), harbour(3000, true));
    with_text(cx, text.clone(), |cx| {
        let all = Config { sticky: true, whitespace: true, occurrences: true, ..PLAIN };
        for config in [all, Config { mode: Mode::Split, ..all }, Config { view: ViewKind::File, minimap: true, ..all }]
        {
            let mut f = shown(cx, &old, &new, config, 1000);
            frame(&mut f, 0.);
            text.take();
            frame(&mut f, 0.);
            assert_eq!(text.take().0, 0, "a frame with nothing moved shapes nothing");
            let h = crate::metrics::line_h();
            for lines in [1, 3] {
                frame(&mut f, lines as f32 * h);
                let shaped = text.take().0;
                // A line's text and its numbers: Inline's two, each side's text and number in Split, File View's one. A
                // pinned scope can come with them.
                let per = match (config.view, config.mode) {
                    (ViewKind::File, _) => 2,
                    (_, Mode::Split) => 4,
                    _ => 3,
                };
                let most = lines * per + 2;
                assert!(shaped >= 1 && shaped <= most as u64, "{lines} lines in: {shaped} shaped, at most {most}");
            }
        }
    });
}

/// A scroll frame places the minimap's bands, drawn once: no quad a word, and no band drawn again while it stays in view.
#[gpui::test]
fn a_scroll_frame_draws_no_minimap_line_again(cx: &mut TestAppContext) {
    let (old, new) = (harbour(3000, false), harbour(3000, true));
    let config = Config { view: ViewKind::File, minimap: true, ..PLAIN };
    let mut f = shown(cx, &old, &new, config, 1000);
    let drawn = |f: &mut Fx| f.diff(|d| d.minimap_bands.borrow().drawn);
    let (body, minimap) = f.diff(|d| (d.body.get(), super::strip::minimap_width(d.body.get().size.width.as_f32())));
    // At 1.25 a row is 2.5 device pixels: a band has two drawings, by whether its top is on a pixel's edge or half way.
    let h = crate::metrics::line_h();
    for _ in 0..6 {
        frame(&mut f, h);
    }
    let before = drawn(&mut f);
    for _ in 0..30 {
        frame(&mut f, h);
        let quads = f.cx.update(|window, _| window.painted_quads());
        let s = 1.25;
        let on_map = quads
            .iter()
            .filter(|q| {
                let (l, t) = (q.bounds.origin.x.0, q.bounds.origin.y.0);
                l >= body.right().as_f32() * s - 1.
                    && l < (body.right().as_f32() + minimap) * s
                    && t >= body.top().as_f32() * s
            })
            .count();
        assert!(on_map <= 2, "the slider at most, not the text: {on_map} quads");
    }
    // 30 lines on, the map's first row is at most 30 rows on, under a band's 128: the next band came into view at most.
    assert!(drawn(&mut f) - before <= 2, "{} bands drawn", drawn(&mut f) - before);
}

/// A press at a strip's left edge, in the device pixel its drawing starts in at a fractional scale (left of its box, over
/// the text's edge) or just inside its box, and a drag from there, scroll the file; the text's selection stays. The strips:
/// File View's minimap, and in Diff View the overview ruler and each side's pane's strip (its editor's scrollbar, where the
/// word's occurrences show), in Inline, Hunk and Split.
#[gpui::test]
fn a_drag_from_a_strips_left_edge_scrolls_and_keeps_the_selection(cx: &mut TestAppContext) {
    let (old, new) = (harbour(3000, false), harbour(3000, true));
    let file = Config { view: ViewKind::File, minimap: true, ..PLAIN };
    let modes = [file, PLAIN, Config { mode: Mode::Hunk, ..PLAIN }, Config { mode: Mode::Split, ..PLAIN }];
    for config in modes {
        let mut f = shown(cx, &old, &new, config, 1000);
        for scale in [1., 1.2, 1.25] {
            f.cx.simulate_scale_factor_change(scale);
            f.cx.run_until_parked();
            let start = f.diff(|d| d.layout.max_scroll() / 2.);
            f.window
                .update(&mut f.cx, |v, _, cx| {
                    v.tabs[0].diff.as_mut().unwrap().scroll = start;
                    cx.notify();
                })
                .unwrap();
            f.cx.run_until_parked();
            let r = f.diff(|d| {
                let first = d.layout.row_at(d.scroll) + 12;
                first + d.rows[first..].iter().position(|r| r.new.is_some() && r.kind == RowKind::Same).unwrap()
            });
            f.click(r, 2, false);
            f.keys("shift-right shift-right shift-right");
            let selected = f.diff(|d| d.selection);
            assert!(selected.is_some_and(|s| s.anchor != s.head));
            let body = f.diff(|d| d.body.get());
            // Each strip's left edge: at 125 % a pointer on its first device column can be up to 0.4 px left of it.
            let edges = match (config.view, config.mode) {
                (ViewKind::File, _) => vec![body.right()],
                (_, Mode::Split) => {
                    vec![body.right(), body.right() - px(SCROLLBAR_W), body.center().x - px(SCROLLBAR_W)]
                }
                _ => vec![body.right(), body.right() - px(SCROLLBAR_W)],
            };
            for x in edges.into_iter().flat_map(|e| [e - px(0.4), e + px(0.1)]) {
                f.window
                    .update(&mut f.cx, |v, _, cx| {
                        v.tabs[0].diff.as_mut().unwrap().scroll = start;
                        cx.notify();
                    })
                    .unwrap();
                f.cx.run_until_parked();
                let y = body.origin.y + px(200.);
                f.press(point(x, y), 1);
                f.cx.simulate_event(MouseMoveEvent {
                    position: point(x, y + px(100.)),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::none(),
                });
                f.release(point(x, y + px(100.)));
                let (now, selection, drag) = f.diff(|d| (d.scroll, d.selection, d.drag));
                let at = format!("{:?} {:?} at {scale}, x {x:?}", config.view, config.mode);
                assert!(now != start, "{at}: the strip scrolls the file: {start} -> {now}");
                assert_eq!(selection, selected, "{at}: the text's selection stays");
                assert_eq!(drag, Drag::None, "{at}: let go");
            }
        }
    }
}

/// File View's minimap slider, held, moves exactly as far as the pointer, step by step, on a file whose map scrolls too
/// (3000 lines at 2 px a line, taller than the strip): the point taken stays under the pointer, as Monaco's.
#[gpui::test]
fn a_held_minimap_slider_moves_as_far_as_the_pointer(cx: &mut TestAppContext) {
    let (old, new) = (harbour(3000, false), harbour(3000, true));
    let mut f = shown(cx, &old, &new, Config { view: ViewKind::File, minimap: true, ..PLAIN }, 1000);
    let body = f.diff(|d| d.body.get());
    let x = body.right() + px(20.);
    let mut y = body.origin.y + px(150.);
    f.press(point(x, y), 1);
    f.cx.run_until_parked();
    // The slider's top, in the window.
    let top = |f: &mut Fx| {
        f.diff(|d| {
            let (b, _, minimap) = d.strip_held.expect("the minimap's slider is held");
            assert!(minimap);
            let strip = b.size.height.as_f32();
            assert!(d.layout.total() / crate::metrics::line_h() * MINIMAP_LINE > strip * 2., "the map scrolls");
            let s = crate::diff::model::minimap_slider(
                d.scroll,
                crate::metrics::line_h(),
                MINIMAP_LINE,
                strip,
                d.layout.height,
                d.layout.total(),
            );
            b.origin.y.as_f32() + s.top
        })
    };
    let grab = y.as_f32() - top(&mut f);
    for dy in [7., 13., -5., 40., 3., -60.] {
        y += px(dy);
        f.cx.simulate_event(MouseMoveEvent {
            position: point(x, y),
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::none(),
        });
        f.cx.run_until_parked();
        let off = y.as_f32() - top(&mut f);
        assert!((off - grab).abs() < 0.01, "{dy} px on, the slider's {off} px over the pointer, not {grab}");
    }
    f.release(point(x, y));
}

/// Where a scroll frame's time goes, in each view with what can be on: run by hand, in a release build, with
/// `cargo nextest run --release -p gitvolt-gpui --run-ignored only --no-capture scroll_frame_bench`. The platform's own
/// text system shapes; nothing is rendered (no GPU), so a frame here is the app's CPU time before the GPU takes it, its
/// glyphs rasterized once.
#[gpui::test]
#[ignore = "a bench: by hand, in a release build"]
fn scroll_frame_bench(cx: &mut TestAppContext) {
    let platform = gpui_platform::current_platform(false).text_system();
    let text = Counted::new(Arc::new(crate::glyphs::Whole::new(platform)));
    PlatformTextSystem::add_fonts(&*text, crate::glyphs::bundled_fonts()).expect("the bundled fonts");
    let lines = 20_000;
    let (old, new) = (harbour(lines, false), harbour(lines, true));
    with_text(cx, text.clone(), |cx| {
        let configs = [
            Config { name: "inline", ..PLAIN },
            Config { name: "inline+whitespace", whitespace: true, ..PLAIN },
            Config { name: "inline+occurrences", occurrences: true, ..PLAIN },
            Config { name: "inline+sticky", sticky: true, ..PLAIN },
            Config { name: "split", mode: Mode::Split, ..PLAIN },
            Config { name: "file", view: ViewKind::File, ..PLAIN },
            Config { name: "file+minimap", view: ViewKind::File, minimap: true, ..PLAIN },
            Config { name: "inline+all", whitespace: true, occurrences: true, sticky: true, ..PLAIN },
            Config { name: "split+all", mode: Mode::Split, whitespace: true, occurrences: true, sticky: true, ..PLAIN },
            Config {
                name: "file+all",
                view: ViewKind::File,
                minimap: true,
                whitespace: true,
                occurrences: true,
                sticky: true,
                ..PLAIN
            },
        ];
        // A notch (three lines, Monaco's 50/53) a frame at 20 a second; smooth scrolling's frames at 60 a second while
        // the wheel turns 20 notches a second.
        let notch = 3. * 20. * MONACO_WHEEL;
        for config in configs {
            for (step, fps, label) in [(notch, 20., "notch"), (notch * 20. / 60., 60., "smooth")] {
                let mut f = shown(cx, &old, &new, config, lines / 4);
                for _ in 0..10 {
                    frame(&mut f, step);
                }
                take_stages();
                text.take();
                let n = 120;
                let mut times: Vec<f32> = (0..n).map(|_| frame(&mut f, step).as_secs_f32() * 1000.).collect();
                let stages = take_stages();
                let (shaped, shaping) = text.take();
                let (quads, sprites) = f.cx.update(|window, _| {
                    let s = window.rendered_scene();
                    (s.quads.len(), s.monochrome_sprites.len() + s.polychrome_sprites.len())
                });
                times.sort_by(f32::total_cmp);
                let mean = times.iter().sum::<f32>() / n as f32;
                let per = |d: Duration| d.as_secs_f32() * 1000. / n as f32;
                let stages: Vec<String> = stages.iter().map(|(s, d)| format!("{s} {:.3}", per(*d))).collect();
                println!(
                    "{:<20} {label:<6} frame {mean:.3} ms (median {:.3}) | {} | shaped {:.1}/frame {:.3} ms | {quads} quads, {sprites} sprites | {:.1}% of a core at {fps} fps",
                    config.name,
                    times[n / 2],
                    stages.join(", "),
                    shaped as f32 / n as f32,
                    per(shaping),
                    mean * fps / 10.,
                );
            }
        }
    });
}

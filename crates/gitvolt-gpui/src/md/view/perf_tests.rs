//! A long API reference (`crate::md::sample`): what a scroll frame lays out and paints, and, by hand, what each stage
//! of showing it and its diff takes.

use super::*;
use crate::Opened as _;
use crate::md::sample::reference;
use gitvolt_core::git::GitCli;
use gitvolt_core::log::CommandLog;
use std::prelude::v1::test;
use std::time::{Duration, Instant};

pub(super) struct Host {
    pub(super) view: Entity<MdView>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(1200.)).h(px(900.)).flex().text_size(px(13.)).child(self.view.clone())
    }
}

/// `content` in a File View's or a diff's pane (`ruled`), 1200 by 900.
pub(super) fn pane(
    cx: &mut TestAppContext,
    content: Content,
    ruled: bool,
) -> (Entity<MdView>, VisualTestContext, tokio::runtime::Runtime) {
    cx.update(crate::ui::init);
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let handle = runtime.handle().clone();
    let api = Arc::new(crate::backend::Backends::new(Arc::new(gitvolt_core::api::Api::new(
        GitCli::new(Arc::new(CommandLog::new(10))),
        None,
    ))));
    let window = cx
        .update(|cx| {
            cx.open_window(WindowOptions::default(), move |_, cx| {
                let ctx = MdContext::File { repo: 0, commit: "worktree".into(), path: "docs/api.md".into() };
                let mut opts = MdOptions::for_comment(0, Default::default(), Flavor::Github, Default::default());
                opts.ctx = ctx;
                opts.pane = true;
                opts.ruled = ruled;
                opts.frontmatter = true;
                opts.params = Params { font_px: 13., line_height: 1.55, editor_code: true };
                opts.max_bytes = DEFAULT_MAX_BYTES;
                let view = cx.new(|cx| {
                    let mut v = MdView::new(opts, api, handle, Rc::default(), cx);
                    v.state.borrow_mut().reveal_first_change = ruled;
                    v.set_content(content, false, cx);
                    v
                });
                cx.new(|_| Host { view })
            })
        })
        .opened(cx);
    let view = window.read_with(cx, |h, _| h.view.clone()).unwrap();
    let visual = VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    (view, visual, runtime)
}

pub(super) fn work() -> Work {
    WORK.with(|w| w.take())
}

/// A frame drawn: what asked for the next one runs first, as the platform's frame does.
pub(super) fn frame(cx: &mut VisualTestContext) -> Duration {
    let start = Instant::now();
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.refresh();
    });
    cx.run_until_parked();
    start.elapsed()
}

/// Frames until every block's height is known, and how many it took.
pub(super) fn settle(view: &Entity<MdView>, cx: &mut VisualTestContext) -> usize {
    let mut frames = 0;
    while !view.read_with(cx, |v, _| v.state.borrow().doc.as_ref().is_some_and(|d| d.measured == d.tops.len())) {
        frame(cx);
        frames += 1;
        assert!(frames < 10_000, "it never settles");
    }
    frames
}

/// Where the next frame draws it from.
pub(super) fn scroll_to(view: &Entity<MdView>, y: f32, cx: &VisualTestContext) {
    view.read_with(cx, |v, _| v.state.borrow_mut().set_scroll(y));
}

#[gpui::test]
fn a_scroll_frame_lays_out_nothing_again_and_paints_only_whats_in_view(cx: &mut TestAppContext) {
    let (view, mut cx, _rt) = pane(cx, Content::Text(reference(12, |_| true, false).into()), false);
    let frames = settle(&view, &mut cx);
    assert!(frames > 0, "the first frame lays out what's in view, not all of it");
    let (max, all_laid) = view.read_with(&cx, |v, _| {
        let st = v.state.borrow();
        (st.max_scroll(), st.doc.as_ref().unwrap().tops.iter().all(|t| t.laid.is_some()))
    });
    assert!(max > 10_000., "a long document: {max}");
    assert!(all_laid, "kept laid out once its heights are known");
    work();
    frame(&mut cx);
    assert_eq!(work().layouts, 0, "an idle frame lays nothing out");
    // A wheel down and back, then jumps of the scrollbar's thumb: nothing's laid out again.
    let ys = (1..60).map(|k| k as f32 * 60.).chain((1..60).rev().map(|k| k as f32 * 60.)).chain([max, 0., max / 2.]);
    for y in ys {
        scroll_to(&view, y, &cx);
        frame(&mut cx);
        let w = work();
        assert_eq!(w.layouts, 0, "a frame at {y}");
        // A screen's lines and rows, of the document's thousands.
        assert!(w.painted > 20 && w.painted < 400, "at {y}: {} lines and rows painted", w.painted);
    }
}

/// A wheel's turn over the pane.
fn wheel(cx: &mut VisualTestContext, dy: f32) {
    cx.simulate_event(ScrollEvent {
        position: point(px(600.), px(450.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(-dy))),
        ..Default::default()
    });
}

/// Where the block at the view's top is on screen, and which it is.
fn top_block(view: &Entity<MdView>, cx: &VisualTestContext) -> (usize, f32) {
    view.read_with(cx, |v, _| {
        let st = v.state.borrow();
        let d = st.doc.as_ref().unwrap();
        let i = MdState::top_at(d, st.scroll);
        (i, d.offsets[i] - st.scroll)
    })
}

fn measured(view: &Entity<MdView>, cx: &VisualTestContext) -> (usize, usize) {
    view.read_with(cx, |v, _| v.state.borrow().doc.as_ref().map_or((0, 0), |d| (d.measured, d.tops.len())))
}

/// A long rendered diff scrolls from its first frame, before the rest of it is laid out: the wheel moves it, a frame
/// paints what it moved to, and what's on screen stays put while the heights below and above come in. Opened on its
/// first change (here at the top), or on one further down, the view isn't held there once the wheel has moved it.
#[gpui::test]
fn a_long_rendered_diff_scrolls_before_its_layout_is_done(cx: &mut TestAppContext) {
    let (old, new) = crate::md::sample::changelog();
    // A made-up one with a line changed a third of the way down.
    let (_, long) = crate::md::sample::long_changelog(3_000);
    let far = long.replacen("in release 950.", "in release nine fifty.", 1);
    for (name, old, new, dy) in [("changelog", &old, &new, 900.), ("far change", &long, &far, -300.)] {
        let content = Content::Diff { old: old.as_str().into(), new: new.as_str().into(), split: false };
        let (view, mut cx, _rt) = pane(cx, content, true);
        let (done, tops) = measured(&view, &cx);
        assert!(done < tops, "{name}: the first frame lays out what's in view, not all of it ({done} of {tops})");
        let (first, scroll, pad, h) = view.read_with(&cx, |v, _| {
            let st = v.state.borrow();
            (st.marks.first().copied(), st.scroll, st.pad_top(), st.view_h)
        });
        let first = first.expect("its first change laid out").0 + pad;
        assert!(scroll <= first && first < scroll + h, "{name}: it opens on its first change, at {first}: {scroll}");
        // Heights coming in above move the scroll with them: what's on screen is what moves by the wheel's turn.
        let (block, y) = top_block(&view, &cx);
        work();
        wheel(&mut cx, dy);
        frame(&mut cx);
        let painted = work().painted;
        let moved = view.read_with(&cx, |v, _| {
            let st = v.state.borrow();
            st.doc.as_ref().unwrap().offsets[block] - st.scroll
        });
        assert!((moved - (y - dy)).abs() < 2., "{name}: the wheel moves it at once: block {block} from {y} to {moved}");
        assert!(painted > 10, "{name}: what it moved to is painted ({painted} lines)");
        assert!(measured(&view, &cx).0 < tops, "{name}: still laying out");
        let shown = top_block(&view, &cx);
        settle(&view, &mut cx);
        let now = top_block(&view, &cx);
        assert!(now.0 == shown.0 && (now.1 - shown.1).abs() < 1., "{name}: what's on screen stays: {shown:?}, {now:?}");
    }
}

/// The app's text system, its fonts, as the app has them: the bench's times are the shaping's too.
fn with_text_system(cx: &TestAppContext, test: impl FnOnce(&mut TestAppContext)) {
    let text = Arc::new(crate::glyphs::Whole::new(gpui_platform::current_platform(!cfg!(windows)).text_system()));
    gpui::PlatformTextSystem::add_fonts(&*text, crate::glyphs::bundled_fonts()).expect("the bundled fonts");
    let assets = Arc::new(crate::visual::Icons::default());
    let mut app = TestAppContext::build_with_assets(cx.dispatcher.clone(), None, text, assets, None);
    test(&mut app);
    app.run_until_parked();
    app.quit();
    app.run_until_parked();
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

/// By hand, in a release build: `cargo nextest run -p gitvolt-gpui --release --run-ignored only bench_a_long_reference
/// --no-capture`. What opening it and its diff takes, stage by stage, and a scroll through it, frame by frame.
#[gpui::test]
#[ignore = "bench: prints times"]
fn bench_a_long_reference(cx: &mut TestAppContext) {
    let new = reference(70, |_| true, true);
    let old = reference(70, |i| i % 2 == 0, false);
    println!(
        "new {} lines, {} bytes; old {} lines; {} table rows",
        new.lines().count(),
        new.len(),
        old.lines().count(),
        new.lines().filter(|l| l.starts_with("| `")).count()
    );
    let time = |name: &str, f: &mut dyn FnMut()| {
        let start = Instant::now();
        f();
        println!("{name:<48} {:>9.2} ms", ms(start.elapsed()));
    };
    let mut parsed = None;
    time("parse (ast::parse), new", &mut || parsed = Some(crate::md::ast::parse(&new, Flavor::Github, true)));
    let mut dom = Vec::new();
    time("to_dom", &mut || dom = safe::to_dom(&parsed.take().unwrap().root));
    time("boxes::build", &mut || {
        boxes::build(&dom, Params { font_px: 13., line_height: 1.55, editor_code: true }, None);
    });
    let mut result = None;
    time("rendered diff (diff_markdown: parses and diffs)", &mut || {
        result = Some(crate::md::diff::diff_markdown(&old, &new, Flavor::Github))
    });
    let result = result.unwrap();
    assert!(!result.gave_up);
    time("its dom and boxes (to_dom, build)", &mut || {
        boxes::build(&safe::to_dom(&result.root), Params { font_px: 13., line_height: 1.55, editor_code: true }, None);
    });
    with_text_system(cx, |cx| {
        for (name, content, ruled) in [
            ("File View", Content::Text(new.as_str().into()), false),
            ("diff", Content::Diff { old: old.as_str().into(), new: new.as_str().into(), split: false }, true),
            ("split diff", Content::Diff { old: old.as_str().into(), new: new.as_str().into(), split: true }, true),
        ] {
            println!("--- {name}");
            work();
            let start = Instant::now();
            let (view, mut cx, _rt) = pane(cx, content, ruled);
            let first = work();
            println!(
                "first frame (prepare, adopt, layout near the view)     {:>9.2} ms ({} blocks laid out, layout {:.2} ms, paint {:.2} ms)",
                ms(start.elapsed()),
                first.layouts,
                ms(first.ensure),
                ms(first.paint)
            );
            let (quads, glyphs) = cx.update(|window, _| {
                let scene = window.rendered_scene();
                (scene.quads.len(), scene.monochrome_sprites.len())
            });
            let (bounds, columns) = view.read_with(&cx, |v, _| {
                let st = v.state.borrow();
                let d = st.doc.as_ref().unwrap();
                let columns = d.tops.iter().find_map(|t| match &t.laid.as_ref()?.kind {
                    LaidKind::Table(t) => Some(t.rows[0].boxes.iter().map(|b| b.1).collect::<Vec<_>>()),
                    _ => None,
                });
                (st.bounds, columns)
            });
            println!("{bounds:?}: {quads} quads, {glyphs} glyphs drawn; the first table's columns {columns:?}");
            let start = Instant::now();
            let frames = settle(&view, &mut cx);
            let rest = work();
            println!(
                "every height known                                     {:>9.2} ms over {frames} frames ({} layouts)",
                ms(start.elapsed()),
                rest.layouts
            );
            let (max, tops) = view.read_with(&cx, |v, _| {
                let st = v.state.borrow();
                (st.max_scroll(), st.doc.as_ref().map_or(0, |d| d.tops.len()))
            });
            println!("{tops} top-level blocks, {max:.0} px to scroll");
            // A wheel's notches (3 lines a step) down and back up, a page a frame (a fling, Page Down held), and the
            // scrollbar's thumb dragged about.
            let mut seed = 7_u32;
            let mut jump = move || {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (seed >> 8) as f32 / (1 << 24) as f32 * max
            };
            let drag: Vec<f32> = (0..300).map(|_| jump()).collect();
            let wheel: Vec<f32> = (1..=(max / 60.) as usize).map(|k| k as f32 * 60.).collect();
            let up: Vec<f32> = wheel.iter().rev().copied().collect();
            let page: Vec<f32> = (1..=(max / 860.) as usize).map(|k| k as f32 * 860.).collect();
            for (how, ys) in
                [("wheel down", wheel), ("wheel up", up), ("a page a frame", page), ("thumb dragged", drag)]
            {
                scroll_to(&view, if how == "wheel down" || how == "a page a frame" { 0. } else { max }, &cx);
                frame(&mut cx);
                let mut times = Vec::new();
                let mut total = Work::default();
                let mut worst = (Duration::ZERO, Work::default());
                for y in ys {
                    scroll_to(&view, y, &cx);
                    work();
                    let t = frame(&mut cx);
                    let w = work();
                    total.layouts += w.layouts;
                    total.ensure += w.ensure;
                    total.paint += w.paint;
                    total.shaping += w.shaping;
                    total.columns += w.columns;
                    if t > worst.0 {
                        worst = (t, w);
                    }
                    times.push(t);
                }
                let n = times.len().max(1);
                times.sort();
                println!(
                    "{how}, {n} frames: mean {:.2} ms, p50 {:.2}, p95 {:.2}, max {:.2}",
                    ms(times.iter().sum::<Duration>()) / n as f64,
                    ms(times[n / 2]),
                    ms(times[n * 95 / 100]),
                    ms(times[n - 1])
                );
                let per = |d: Duration| ms(d) / n as f64;
                println!(
                    "  a frame: {:.2} blocks laid out in {:.2} ms (shaping {:.2}, table columns {:.2}), paint {:.2} ms",
                    total.layouts as f64 / n as f64,
                    per(total.ensure),
                    per(total.shaping),
                    per(total.columns),
                    per(total.paint)
                );
                let w = worst.1;
                println!(
                    "  the worst: {} blocks in {:.2} ms (shaping {:.2}, columns {:.2}), paint {:.2} ms",
                    w.layouts,
                    ms(w.ensure),
                    ms(w.shaping),
                    ms(w.columns),
                    ms(w.paint)
                );
            }
            // Idle: a frame with nothing changed.
            work();
            let t = frame(&mut cx);
            let w = work();
            println!("an idle frame: {:.2} ms, {} blocks laid out", ms(t), w.layouts);
        }
    });
}

/// By hand, in a release build: `cargo nextest run -p gitvolt-gpui --release --run-ignored only bench_changelog_rendered
/// --no-capture`. A long changelog with its top section rewritten (`sample::changelog`, and a made-up 20,000-line one):
/// each stage of its rendered diff, to its first frame and a scroll frame after it.
#[gpui::test]
#[ignore = "bench: prints times"]
fn bench_changelog_rendered_diff(cx: &mut TestAppContext) {
    use crate::md::sample::{changelog, long_changelog};
    let time = |name: &str, f: &mut dyn FnMut()| {
        let start = Instant::now();
        f();
        println!("{name:<52} {:>9.2} ms", ms(start.elapsed()));
    };
    for (name, (old, new)) in
        [("CHANGELOG.md at 1f09c52f", changelog()), ("a 20,000-line changelog", long_changelog(20_000))]
    {
        println!("=== {name}: {} lines against {}", old.lines().count(), new.lines().count());
        let (mut a, mut b) = (None, None);
        time("parse, old (ast::parse)", &mut || a = Some(crate::md::ast::parse(&old, Flavor::Github, true)));
        time("parse, new", &mut || b = Some(crate::md::ast::parse(&new, Flavor::Github, true)));
        let mut result = None;
        time("blocks matched (diff_trees)", &mut || {
            result = Some(crate::md::diff::diff_trees(a.as_ref().unwrap(), b.as_ref().unwrap(), Duration::from_secs(5)))
        });
        let result = result.unwrap();
        let mut dom = Vec::new();
        time("to_dom", &mut || dom = safe::to_dom(&result.root));
        time("boxes::build", &mut || {
            boxes::build(&dom, Params { font_px: 13., line_height: 1.55, editor_code: true }, None);
        });
        let prep = Prep {
            sha256: false,
            flavor: Flavor::Github,
            frontmatter: true,
            max_bytes: DEFAULT_MAX_BYTES,
            params: Params { font_px: 13., line_height: 1.55, editor_code: true },
            base: None,
        };
        let content = Content::Diff { old: old.as_str().into(), new: new.as_str().into(), split: false };
        time("prepare, all of it (off the UI thread)", &mut || {
            prepare(&content, &prep).ok();
        });
        with_text_system(cx, |cx| {
            for split in [false, true] {
                work();
                let start = Instant::now();
                let content = Content::Diff { old: old.as_str().into(), new: new.as_str().into(), split };
                let (view, mut cx, _rt) = pane(cx, content, true);
                let first = work();
                println!(
                    "{} first frame (prepare, adopt, layout) {:>9.2} ms ({} blocks laid out in {:.2} ms, paint {:.2} ms)",
                    if split { "split " } else { "inline" },
                    ms(start.elapsed()),
                    first.layouts,
                    ms(first.ensure),
                    ms(first.paint)
                );
                // The view's held on its first change until that's where it stays: a wheel does nothing meanwhile.
                let mut held = 0;
                while held < 10_000 && view.read_with(&cx, |v, _| v.state.borrow().reveal_first_change) {
                    frame(&mut cx);
                    held += 1;
                }
                println!("  held on its first change for {held} more frames");
                let max = view.read_with(&cx, |v, _| v.state.borrow().max_scroll());
                scroll_to(&view, 600., &cx);
                let t = frame(&mut cx);
                println!("  then a scroll frame {:.2} ms; {max:.0} px to scroll so far", ms(t));
                let start = Instant::now();
                let frames = settle(&view, &mut cx);
                println!("  every height known {:>9.2} ms over {frames} frames", ms(start.elapsed()));
            }
        });
    }
}

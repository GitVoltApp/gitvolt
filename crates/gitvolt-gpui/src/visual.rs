//! Test-only checks on what a frame paints, in device pixels as the renderer gets them: the scene's quads, their draw
//! order and their clipped bounds (`Window::painted_quads`). Paint bugs that a layout test can't see show here: a menu
//! under a floating panel, the same mark 1 or 2 device px by where it falls, a hairline that rounds to nothing.

use crate::Opened as _;
use gpui::prelude::*;
use gpui::{
    App, AssetSource, Bounds, Hsla, MonochromeSprite, Pixels, PolychromeSprite, Quad, SharedString, TestAppContext,
    VisualTestContext, Window, canvas, div,
};
use std::borrow::Cow;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

#[cfg(target_os = "linux")]
pub(crate) mod pixels;

/// A rectangle in device pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rect {
    pub(crate) l: f32,
    pub(crate) t: f32,
    pub(crate) r: f32,
    pub(crate) b: f32,
}

impl Rect {
    /// Logical bounds (a debug selector's, an anchor's) at `scale`.
    pub(crate) fn device(b: Bounds<Pixels>, scale: f32) -> Self {
        let (o, s) = (b.origin, b.size);
        let (l, t) = (o.x.as_f32() * scale, o.y.as_f32() * scale);
        Rect { l, t, r: l + s.width.as_f32() * scale, b: t + s.height.as_f32() * scale }
    }

    pub(crate) fn w(&self) -> f32 {
        self.r - self.l
    }

    pub(crate) fn h(&self) -> f32 {
        self.b - self.t
    }

    pub(crate) fn of(b: Bounds<gpui::ScaledPixels>) -> Self {
        Rect { l: b.origin.x.0, t: b.origin.y.0, r: b.origin.x.0 + b.size.width.0, b: b.origin.y.0 + b.size.height.0 }
    }

    fn overlaps(&self, o: &Rect) -> bool {
        self.l.max(o.l) < self.r.min(o.r) && self.t.max(o.t) < self.b.min(o.b)
    }

    /// Within `o`, give or take a device pixel of snapping.
    pub(crate) fn inside(&self, o: &Rect) -> bool {
        self.l >= o.l - 1. && self.t >= o.t - 1. && self.r <= o.r + 1. && self.b <= o.b + 1.
    }

    pub(crate) fn same(&self, o: &Rect) -> bool {
        self.inside(o) && o.inside(self)
    }
}

/// A quad as drawn: its bounds clipped to its content mask, `None` when nothing of it shows.
pub(crate) fn visible(q: &Quad) -> Option<Rect> {
    let (b, m) = (q.bounds, q.content_mask.bounds);
    let r = Rect {
        l: b.origin.x.0.max(m.origin.x.0),
        t: b.origin.y.0.max(m.origin.y.0),
        r: (b.origin.x.0 + b.size.width.0).min(m.origin.x.0 + m.size.width.0),
        b: (b.origin.y.0 + b.size.height.0).min(m.origin.y.0 + m.size.height.0),
    };
    (r.l < r.r && r.t < r.b).then_some(r)
}

/// What shows of the box drawn on `bounds`. GPUI draws a box with a border or round corners as its inside and the strips
/// around it, each the whole quad clipped to its part, so what shows is all of them together.
pub(crate) fn visible_box(quads: &[Quad], bounds: &Rect) -> Option<Rect> {
    quads.iter().filter(|q| Rect::of(q.bounds).same(bounds)).filter_map(visible).reduce(|a, b| Rect {
        l: a.l.min(b.l),
        t: a.t.min(b.t),
        r: a.r.max(b.r),
        b: a.b.max(b.b),
    })
}

/// That the element boxed by `top` is drawn over every quad of what's under `under` it overlaps. `top`'s quads are its
/// box (the first quad drawn on those bounds) and what's inside it drawn after; every other quad inside `under` that
/// shares a device pixel with one of them must come earlier in the draw order.
#[track_caller]
pub(crate) fn assert_drawn_over(quads: &[Quad], top: Rect, under: Rect, what: &str) {
    let shown: Vec<(u32, Rect)> = quads.iter().filter_map(|q| Some((q.order, visible(q)?))).collect();
    // The box's first piece: GPUI may draw it as its inside and the strips around it (`visible_box`).
    let base = quads
        .iter()
        .filter(|q| Rect::of(q.bounds).same(&top) && visible(q).is_some())
        .map(|q| q.order)
        .min()
        .unwrap_or_else(|| panic!("{what}: no quad boxes {top:?}"));
    let (mine, others): (Vec<_>, Vec<_>) = shown.iter().partition(|(o, r)| *o >= base && r.inside(&top));
    let mut checked = 0;
    for (o, r) in others.iter().filter(|(_, r)| r.inside(&under)) {
        for (mo, mr) in mine.iter().filter(|(_, mr)| mr.overlaps(r)) {
            checked += 1;
            assert!(mo > o, "{what}: a quad of it at {mr:?} (order {mo}) is drawn under one at {r:?} (order {o})");
        }
    }
    assert!(checked > 0, "{what}: nothing of {under:?} under {top:?} to check");
}

/// The fractional scales Chromium and GPUI round differently from 2x (the test window's default): 120 % is the
/// maintainer's desktop.
pub(crate) const SCALES: [f32; 4] = [1.0, 1.2, 1.25, 1.5];

/// Scroll offsets that put a mark at each fraction of a device pixel at those scales.
pub(crate) const OFFSETS: [f32; 6] = [0.0, 0.3, 0.5, 0.7, 1.1, 3.9];

/// One frame of a sweep: its scale, the offset `set` put the view at, and its quads.
pub(crate) struct Frame {
    pub(crate) scale: f32,
    pub(crate) offset: f32,
    pub(crate) quads: Vec<Quad>,
    /// Glyphs and icons: drawn only by a test app with the text system and assets (`with_icons`).
    pub(crate) sprites: Vec<MonochromeSprite>,
    /// Pictures.
    pub(crate) images: Vec<PolychromeSprite>,
}

impl Frame {
    /// The quads filled with `colour`, as laid out (not clipped): what a mark was sized to.
    pub(crate) fn filled(&self, colour: Hsla) -> Vec<Rect> {
        self.quads.iter().filter(|q| q.background.as_solid() == Some(colour)).map(|q| Rect::of(q.bounds)).collect()
    }
}

/// Draws the window at each scale and, at each, each offset: `set` moves the view to it (a scroll, a padding), `check`
/// looks at the frame.
pub(crate) fn at_scales(
    cx: &mut VisualTestContext,
    scales: &[f32],
    offsets: &[f32],
    mut set: impl FnMut(f32, &mut VisualTestContext),
    mut check: impl FnMut(&Frame),
) {
    for &scale in scales {
        cx.simulate_scale_factor_change(scale);
        for &offset in offsets {
            set(offset, cx);
            cx.run_until_parked();
            let (quads, sprites, images) = cx.update(|window, _| {
                assert_eq!(window.scale_factor(), scale);
                let scene = window.rendered_scene();
                (scene.quads.clone(), scene.monochrome_sprites.clone(), scene.polychrome_sprites.clone())
            });
            check(&Frame { scale, offset, quads, sprites, images });
        }
    }
}

/// That repeated marks are one size in device pixels: at a fractional place the same logical size rounds to 1 or 2.
#[track_caller]
pub(crate) fn assert_same_size(marks: &[Rect], what: &str) {
    let first = marks.first().unwrap_or_else(|| panic!("{what}: none drawn"));
    for m in marks {
        assert!(
            (m.w() - first.w()).abs() < 0.01 && (m.h() - first.h()).abs() < 0.01,
            "{what}: {}x{} device px at {m:?}, {}x{} at {first:?}",
            m.w(),
            m.h(),
            first.w(),
            first.h()
        );
    }
}

/// That each line is a hairline: its thin side the device pixels Chromium gives a 1 px border at `scale` (one below
/// 2x), never a pixel more or none.
#[track_caller]
pub(crate) fn assert_hairlines(lines: &[Rect], scale: f32, what: &str) {
    let want = scale.floor().max(1.);
    assert!(!lines.is_empty(), "{what}: none drawn");
    for l in lines {
        let thin = l.w().min(l.h());
        assert!((thin - want).abs() < 0.01, "{what}: {thin} device px thick at {l:?}, {want} at {scale}x");
    }
}

type Paint = Rc<dyn Fn(f32, &mut Window, &mut App)>;

struct Canvas {
    offset: Rc<Cell<f32>>,
    paint: Paint,
}

impl Render for Canvas {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let (offset, paint) = (self.offset.clone(), self.paint.clone());
        div()
            .size_full()
            .child(canvas(|_, _, _| {}, move |_, _, window, cx| paint(offset.get(), window, cx)).size_full())
    }
}

/// A window that `paint`s straight onto the frame, at the offset the sweep's `set` (the second value) moves it to.
pub(crate) fn painted(
    cx: &mut TestAppContext,
    paint: impl Fn(f32, &mut Window, &mut App) + 'static,
) -> (VisualTestContext, impl FnMut(f32, &mut VisualTestContext)) {
    let offset = Rc::new(Cell::new(0.));
    let host = Canvas { offset: offset.clone(), paint: Rc::new(paint) };
    let window = cx.update(|cx| cx.open_window(Default::default(), move |_, cx| cx.new(|_| host))).opened(cx);
    let set = move |o: f32, cx: &mut VisualTestContext| {
        offset.set(o);
        cx.update(|window, _| window.refresh());
    };
    (VisualTestContext::from_window(window.into(), cx), set)
}

/// The app's icons as its assets (`main`'s `Assets`), noting each one loaded.
#[derive(Clone, Default)]
pub(crate) struct Icons(Arc<Mutex<Vec<String>>>);

impl Icons {
    pub(crate) fn loaded(&self, path: &str) -> bool {
        self.0.lock().unwrap().iter().any(|p| p == path)
    }
}

impl AssetSource for Icons {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        self.0.lock().unwrap().push(path.to_string());
        Ok(crate::icons::load(path).map(Cow::Borrowed))
    }

    fn list(&self, _: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

/// Runs `test` in a test app whose frames draw the app's SVG icons (the test context's have no assets), on `cx`'s
/// scheduler. Text is still the test platform's, unmeasured and undrawn.
pub(crate) fn with_icons(cx: &TestAppContext, test: impl FnOnce(&mut TestAppContext, &Icons)) {
    let icons = Icons::default();
    let text = Arc::new(gpui::NoopTextSystem);
    let mut app = TestAppContext::build_with_assets(cx.dispatcher.clone(), None, text, Arc::new(icons.clone()), None);
    test(&mut app, &icons);
    app.run_until_parked();
    app.quit();
    app.run_until_parked();
}

//! An open image diff (`ImageView`): its mode, background, zoom and pan, the drag, and the copies it's waiting for.

use super::geometry::{
    Rect, View, centered, clamp_swipe, clamp_view, default_match, fit_scale, matched_rect, nearest_step_index,
    sizes_differ, start_view, zoom_around,
};
use super::pixels::{Side, crisp_factor};
use super::{AMPLIFY_DEFAULT, DEFAULT_STEP, MODE_START, WHEEL_STEP_PX, ZOOM_STEPS};
use crate::format::format_bytes;
use gpui::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Side,
    Swipe,
    Onion,
    Difference,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Background {
    Checker,
    Black,
    White,
    Grey,
}

/// What's being dragged.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ImageDrag {
    None,
    Pan(f32, f32),
    Swipe,
    Zoom,
    Opacity,
    Amplify,
}

/// A shown image diff.
pub(crate) struct ImageView {
    old: Side,
    new: Side,
    /// An SVG: its toggle's Source shows text instead of hex.
    pub(crate) svg: bool,
    mode: Mode,
    pub(super) background: Background,
    pub(super) view: View,
    /// The target rung, and the zoom % shown, set by every zoom action.
    pub(super) step: usize,
    pub(super) zoom_pct: u32,
    pub(super) fit: bool,
    pub(super) amplify: u32,
    pub(super) swipe: f32,
    pub(super) opacity: f32,
    pub(super) match_pick: Option<bool>,
    /// The zoom % being typed.
    /// A number's being typed for the zoom (`GitVolt::zoom_input`).
    pub(super) zoom_edit: bool,
    /// The Hex or Source toggle.
    pub(crate) source_on: bool,
    pub(super) drag: ImageDrag,
    /// The stage, as last laid out.
    pub(super) stage: (f32, f32),
    last_box: Option<(f32, f32)>,
    placed: bool,
    wheel: f32,
    /// The Difference canvas; a newer computation replaces an older one.
    pub(super) diff_image: Option<Arc<RenderImage>>,
    pub(super) diff_generation: u64,
    /// What the canvas was computed for: amplify, matched.
    pub(super) diff_key: Option<(u32, bool)>,
    /// The stage's left edge and the sliders' tracks, as last painted, for the mouse.
    pub(super) stage_left: Rc<Cell<Option<f32>>>,
    pub(super) zoom_track: Rc<Cell<Option<(f32, f32)>>>,
    pub(super) opacity_track: Rc<Cell<Option<(f32, f32)>>>,
    pub(super) amplify_track: Rc<Cell<Option<(f32, f32)>>>,
    /// Crisp copies by the image they're of and their factor, and what's being made.
    pub(super) crisp: HashMap<(usize, u32), Arc<RenderImage>>,
    pub(super) crisp_pending: HashMap<(usize, u32), ()>,
    /// Images no longer shown, for the window to drop.
    retired: Rc<RefCell<Vec<Arc<RenderImage>>>>,
    /// The sliders' and the swipe handle's Tab stops, by id.
    stops: RefCell<HashMap<&'static str, FocusHandle>>,
}

impl Drop for ImageView {
    fn drop(&mut self) {
        let mut retired = self.retired.borrow_mut();
        for side in [&self.old, &self.new] {
            if let Some(d) = side.decoded() {
                retired.push(d.image.clone());
            }
        }
        retired.extend(self.diff_image.take());
        retired.extend(self.crisp.drain().map(|(_, v)| v));
    }
}

impl ImageView {
    pub(crate) fn new(
        old: Side,
        new: Side,
        svg: bool,
        background: Background,
        match_pick: Option<bool>,
        retired: Rc<RefCell<Vec<Arc<RenderImage>>>>,
    ) -> Self {
        Self {
            old,
            new,
            svg,
            mode: Mode::Side,
            background,
            view: View { scale: 1., x: 0., y: 0. },
            step: DEFAULT_STEP,
            zoom_pct: 100,
            fit: false,
            amplify: AMPLIFY_DEFAULT,
            swipe: MODE_START,
            opacity: MODE_START,
            match_pick,
            zoom_edit: false,
            source_on: false,
            drag: ImageDrag::None,
            stage: (0., 0.),
            last_box: None,
            placed: false,
            wheel: 0.,
            diff_image: None,
            diff_generation: 0,
            diff_key: None,
            stage_left: Rc::default(),
            zoom_track: Rc::default(),
            opacity_track: Rc::default(),
            amplify_track: Rc::default(),
            crisp: HashMap::new(),
            crisp_pending: HashMap::new(),
            retired,
            stops: RefCell::default(),
        }
    }

    /// The Tab stop `id` (a slider, the swipe handle).
    pub(super) fn stop(&self, id: &'static str, cx: &mut App) -> FocusHandle {
        self.stops.borrow_mut().entry(id).or_insert_with(|| cx.focus_handle().tab_stop(true)).clone()
    }

    /// The sides a view shows: File View has one revision.
    pub(super) fn sides(&self, file: bool) -> (&Side, &Side) {
        let none = &Side::None;
        (
            if file && self.new.exists() { none } else { &self.old },
            if file && !self.new.exists() { none } else { &self.new },
        )
    }

    pub(super) fn both(&self, file: bool) -> bool {
        let (o, n) = self.sides(file);
        o.exists() && n.exists()
    }

    pub(super) fn active_mode(&self, file: bool) -> Mode {
        if self.both(file) { self.mode } else { Mode::Side }
    }

    pub(super) fn can_match(&self, file: bool) -> bool {
        let (o, n) = self.sides(file);
        self.both(file) && sizes_differ(o.dim(), n.dim())
    }

    pub(super) fn matched(&self, file: bool) -> bool {
        let (o, n) = self.sides(file);
        self.can_match(file) && self.match_pick.unwrap_or_else(|| default_match(o.dim(), n.dim()))
    }

    /// Where the old side is drawn while matched, in the new image's pixels.
    pub(super) fn old_rect(&self, file: bool) -> Option<Rect> {
        let (o, n) = self.sides(file);
        if self.matched(file) { Some(matched_rect(o.dim()?, n.dim()?)) } else { None }
    }

    /// The common size every mode, zoom and pan work in: the new image's while matched.
    pub(super) fn content(&self, file: bool) -> (f32, f32) {
        let (o, n) = self.sides(file);
        if self.matched(file)
            && let Some(d) = n.dim()
        {
            return d;
        }
        let (a, b) = (o.dim().unwrap_or((0., 0.)), n.dim().unwrap_or((0., 0.)));
        (a.0.max(b.0), a.1.max(b.1))
    }

    /// A viewport's size: side-by-side has two, with a gap.
    /// The right-click menu's images, as the web UI's `imageMenuRows`: each side drawn, the one under `x` first in
    /// Side by side; one alone is plain Copy Image.
    pub(super) fn copy_choices(&self, file: bool, x: f32) -> Vec<(&'static str, &'static str, Arc<RenderImage>)> {
        let (o, n) = self.sides(file);
        let (o, n) = (o.decoded().map(|d| d.image.clone()), n.decoded().map(|d| d.image.clone()));
        match (o, n) {
            (Some(o), Some(n)) => {
                let rows = vec![("copy-old", "Copy Old Image", o), ("copy-new", "Copy New Image", n)];
                let on_new = self.active_mode(file) == Mode::Side
                    && self.stage_left.get().is_some_and(|left| x > left + self.box_size(file).0 + 2.);
                if on_new { rows.into_iter().rev().collect() } else { rows }
            }
            (Some(only), None) | (None, Some(only)) => vec![("copy-image", "Copy Image", only)],
            (None, None) => Vec::new(),
        }
    }

    pub(super) fn box_size(&self, file: bool) -> (f32, f32) {
        let (w, h) = self.stage;
        if self.active_mode(file) == Mode::Side && self.both(file) { ((w - 2.) / 2., h) } else { (w, h) }
    }

    fn clamped(&self, v: View, file: bool) -> View {
        let (w, h) = self.content(file);
        let (bw, bh) = self.box_size(file);
        clamp_view(v, w, h, bw, bh)
    }

    /// A rung of the ladder. `around`: the point to keep steady; `start`: a new image.
    pub(crate) fn apply_step(&mut self, step: usize, around: Option<(f32, f32)>, start: bool, file: bool) {
        self.step = step;
        self.zoom_pct = (ZOOM_STEPS[step] * 100.).round() as u32;
        self.fit = false;
        let (w, h) = self.content(file);
        if w == 0. {
            return;
        }
        let (bw, bh) = self.box_size(file);
        self.last_box = Some((bw, bh));
        let s = ZOOM_STEPS[step];
        let (px, py) = around.unwrap_or((bw / 2., bh / 2.));
        self.view =
            if start { start_view(s, w, h, bw, bh) } else { self.clamped(zoom_around(self.view, s, px, py), file) };
    }

    /// The Fit button: the exact % that fits, kept across a resize until another zoom turns it off.
    pub(crate) fn apply_fit(&mut self, file: bool) {
        let (w, h) = self.content(file);
        if w == 0. {
            return;
        }
        let (bw, bh) = self.box_size(file);
        self.last_box = Some((bw, bh));
        let s = fit_scale(w, h, bw, bh);
        self.view = centered(s, w, h, bw, bh);
        self.zoom_pct = (s * 100.).round() as u32;
        self.step = nearest_step_index(s);
        self.fit = true;
    }

    /// A typed exact %, zoomed around the box's centre.
    pub(super) fn apply_scale(&mut self, scale: f32, file: bool) {
        let scale = scale.clamp(ZOOM_STEPS[0], ZOOM_STEPS[ZOOM_STEPS.len() - 1]);
        let (bw, bh) = self.box_size(file);
        self.last_box = Some((bw, bh));
        self.view = self.clamped(zoom_around(self.view, scale, bw / 2., bh / 2.), file);
        self.zoom_pct = (scale * 100.).round() as u32;
        self.step = nearest_step_index(scale);
        self.fit = false;
    }

    pub(super) fn pan_by(&mut self, dx: f32, dy: f32, file: bool) {
        self.view = self.clamped(View { x: self.view.x + dx, y: self.view.y + dy, ..self.view }, file);
    }

    /// After a layout, a mode switch or a match toggle: places a new image at 100%, refits while on
    /// Fit, otherwise keeps the view and its centre.
    pub(crate) fn sync(&mut self, stage: (f32, f32), file: bool) {
        self.stage = stage;
        if !self.placed {
            self.placed = true;
            self.apply_step(DEFAULT_STEP, None, true, file);
            return;
        }
        if self.fit {
            self.apply_fit(file);
            return;
        }
        let (w, h) = self.box_size(file);
        let prev = self.last_box.replace((w, h));
        if let Some(prev) = prev
            && prev != (w, h)
        {
            self.view = self.clamped(
                View { x: self.view.x + (w - prev.0) / 2., y: self.view.y + (h - prev.1) / 2., ..self.view },
                file,
            );
        } else {
            self.view = self.clamped(self.view, file);
        }
    }

    /// File View and Diff View show different sides: it opens anew.
    pub(crate) fn view_changed(&mut self) {
        self.placed = false;
    }

    pub(crate) fn set_mode(&mut self, mode: Mode) {
        if mode != self.mode && mode == Mode::Swipe {
            self.swipe = MODE_START;
        }
        if mode != self.mode && mode == Mode::Onion {
            self.opacity = MODE_START;
        }
        self.mode = mode;
        self.source_on = false;
    }

    /// A double click on the swipe handle: back to the middle (`onResetDoubleClick`).
    pub(super) fn reset_swipe(&mut self) {
        self.swipe = MODE_START;
        self.drag = ImageDrag::None;
    }

    /// The handle's place over the whole image, in % of the box.
    pub(super) fn swipe_pct(&self, file: bool) -> f32 {
        let (bw, _) = self.box_size(file);
        let (w, _) = self.content(file);
        if bw > 0. && w > 0. { clamp_swipe(self.swipe / 100. * bw, self.view, w, bw) / bw * 100. } else { self.swipe }
    }

    /// A wheel's travel: 1 (zoom in), -1 (out) or 0 (not a step yet).
    pub(super) fn wheel_step(&mut self, dy: f32, lines: bool) -> i32 {
        wheel_step(&mut self.wheel, dy, lines)
    }

    /// The toolbar's "320×200 → 400×240 · 106.7 KB → 128.7 KB".
    pub(super) fn meta(&self, file: bool) -> (Vec<String>, Vec<String>, Option<&'static str>) {
        let (o, n) = self.sides(file);
        if o.exists() && n.exists() {
            return (vec![o.dims(), n.dims()], vec![format_bytes(o.size()), format_bytes(n.size())], None);
        }
        let side = if o.exists() { o } else { n };
        let single = if file {
            None
        } else if !self.old.exists() {
            Some("added")
        } else {
            Some("deleted")
        };
        (vec![side.dims()], vec![format_bytes(side.size())], single)
    }

    /// The images a frame at this scale would show, and the factor of each one's crisp copy.
    pub(super) fn wanted_crisp(&self, file: bool) -> Vec<(Arc<RenderImage>, u32)> {
        let (o, n) = self.sides(file);
        let mut out = Vec::new();
        let images = [
            o.decoded().map(|d| d.image.clone()),
            n.decoded().map(|d| d.image.clone()),
            if self.active_mode(file) == Mode::Difference { self.diff_image.clone() } else { None },
        ];
        for image in images.into_iter().flatten() {
            let s = image.size(0);
            if let Some(f) = crisp_factor(self.view.scale, s.width.0 as u32, s.height.0 as u32) {
                out.push((image, f));
            }
        }
        out
    }

    pub(super) fn crisp_or<'a>(&'a self, image: &'a Arc<RenderImage>, scale: f32) -> &'a Arc<RenderImage> {
        let s = image.size(0);
        crisp_factor(scale, s.width.0 as u32, s.height.0 as u32)
            .and_then(|f| self.crisp.get(&(image_key(image), f)))
            .unwrap_or(image)
    }

    pub(super) fn retire(&self, image: Arc<RenderImage>) {
        self.retired.borrow_mut().push(image);
    }
}

/// Ctrl+wheel's zoom steps (`wheelAccumulator`), for the image diff, the PDF and the lightbox: 1 (zoom in),
/// -1 (out) or 0 (not a step yet). Travel adds up in `acc` until it's a step; turning the other way starts over.
pub(crate) fn wheel_step(acc: &mut f32, dy: f32, lines: bool) -> i32 {
    if dy == 0. {
        return 0;
    }
    if lines {
        *acc = 0.;
        return if dy > 0. { 1 } else { -1 };
    }
    if dy.signum() != acc.signum() {
        *acc = 0.;
    }
    *acc += dy;
    if acc.abs() < WHEEL_STEP_PX {
        return 0;
    }
    *acc = 0.;
    if dy > 0. { 1 } else { -1 }
}

pub(super) fn image_key(image: &RenderImage) -> usize {
    image.id.0
}

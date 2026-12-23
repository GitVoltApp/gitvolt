//! The element: `MdView` holds a body's boxes, lays out what's near the view, paints it glyph by glyph and takes the
//! mouse and the keyboard. It's an entity, as `TextInput` is: its owner makes one, shows it as a child and hears what
//! leaves it through `MdEvent`. In a pane (`MdOptions::pane`) it scrolls itself; otherwise it's as tall as its content.

#![allow(clippy::too_many_arguments)]

use super::ast::{Flavor, Mark};
use super::boxes::{self, *};
// What's in both this crate's and GPUI's preludes, by name.
use super::boxes::TextStyle;
use super::layout::*;
use super::links::ImageSource;
use super::links::*;
use super::safe;
use crate::backend::Backends;
use crate::diff::textmate::{FONT_BOLD, FONT_ITALIC, Span, Tokenizer};
use crate::theme;
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(test)]
mod cursor_tests;
mod element;
mod focus;
mod hit;
mod images;
mod input;
mod mermaid;
mod paint;
#[cfg(test)]
mod paint_tests;
#[cfg(test)]
mod perf_tests;
mod reflow;
mod scroll;
#[cfg(test)]
mod select_tests;
mod shaper;
mod videos;

use focus::{contains_code, contains_id, toggle_in, walk_details, walk_focus};
use hit::Hit;
use shaper::prepare;

/// `DEFAULT_MAX_BYTES`: bodies over this render as written.
pub(super) const DEFAULT_MAX_BYTES: usize = 5_000_000;
/// `MR_BODY_MAX_BYTES`.
const MR_BODY_MAX_BYTES: usize = 1_000_000;
/// `SYNC_PARSE_CHARS`: up to here it's rendered in the first paint.
const SYNC_PARSE_CHARS: usize = 16_384;

thread_local! {
    /// The remote images and videos "Load … from <host>" allowed: each URL, for the session, in every body (`images.ts`).
    static CONSENTED: RefCell<HashSet<String>> = RefCell::default();
}

pub(super) fn consented(url: &str) -> bool {
    CONSENTED.with(|c| c.borrow().contains(url))
}

pub(super) fn consent(url: String) {
    CONSENTED.with(|c| c.borrow_mut().insert(url));
}
/// What a test counts of the frames' work: top-level blocks laid out, and the time the layout and the paint took.
#[cfg(test)]
#[derive(Default, Clone, Copy, Debug)]
pub(in crate::md) struct Work {
    pub(super) layouts: usize,
    pub(super) ensure: std::time::Duration,
    pub(super) paint: std::time::Duration,
    pub(in crate::md) shaping: std::time::Duration,
    pub(in crate::md) columns: std::time::Duration,
    /// Lines and table rows painted.
    pub(super) painted: usize,
}

#[cfg(test)]
thread_local! {
    pub(super) static WORK: std::cell::Cell<Work> = std::cell::Cell::default();
}

#[cfg(test)]
pub(in crate::md) fn count_work(f: impl FnOnce(&mut Work)) {
    WORK.with(|w| {
        let mut x = w.get();
        f(&mut x);
        w.set(x);
    });
}

const COPY_SIZE: f32 = 20.;
const MEASURE_SLICE_MS: u128 = 4;
/// The glyphs a pane keeps laid out (about 24 bytes each): past them, what's farthest from the view lets its layout go,
/// to be laid out again when it's reached. A long reference (300 KB) is kept whole, so a scroll lays nothing out.
const KEPT_GLYPHS: usize = 600_000;
const BAR: f32 = 10.;
/// The pane's padding, and the fifth of a pixel Chromium's toolbar leaves over it: a baseline rounds as it does there.
const PANE_PAD_TOP: f32 = 16.19;

/// What leaves the element: what only its owner can do. Links out and copies it does itself.
#[derive(Debug, Clone)]
pub(crate) enum MdEvent {
    OpenFile {
        path: String,
        commit: String,
        anchor: Option<String>,
    },
    ShowCommit {
        sha: String,
    },
    OpenMr {
        number: u64,
        web_url: String,
    },
    /// The body's over what renders, or the parse gave up: its owner shows Source.
    TooLarge,
    /// A signed picture's address expired: the owner fetches the body again, for fresh ones.
    ImageExpired,
    /// Ctrl+wheel over it: the reading size, a step.
    Zoom(i32),
}

#[derive(Clone)]
pub(crate) struct MdOptions {
    pub(super) ctx: MdContext,
    /// A rendered diff's old side: what removed parts resolve against.
    pub(super) old_ctx: Option<MdContext>,
    pub(super) env: LinkEnv,
    pub(super) flavor: Flavor,
    pub(super) frontmatter: bool,
    pub(super) params: Params,
    /// It scrolls itself, in a reading column.
    pub(super) pane: bool,
    pub(crate) base: Option<super::SuggestionBase>,
    /// Where `worktree` is, for a relative image.
    pub(super) worktree: String,
    pub(super) reading_font: Option<String>,
    pub(super) max_bytes: usize,
    /// `--md-measure`: in characters.
    pub(super) measure_ch: Option<f32>,
    /// A rendered diff's pane: an overview ruler stands in for its scrollbar, and the text keeps clear of it.
    pub(super) ruled: bool,
    /// Side by side: two reading columns and the gap between them.
    pub(super) split: bool,
    /// A pane with this padding, sides and top, and its whole width: the field's preview.
    pub(super) inset: Option<(f32, f32)>,
}

impl MdOptions {
    pub(crate) fn for_comment(repo: u32, env: LinkEnv, flavor: Flavor, params: Params) -> Self {
        Self {
            ctx: MdContext::Forge { repo },
            old_ctx: None,
            env,
            flavor,
            frontmatter: false,
            params,
            pane: false,
            base: None,
            worktree: String::new(),
            reading_font: None,
            max_bytes: MR_BODY_MAX_BYTES,
            measure_ch: None,
            ruled: false,
            split: false,
            inset: None,
        }
    }
}

/// What it shows.
#[derive(Clone)]
pub(crate) enum Content {
    Text(Arc<str>),
    /// A rendered diff.
    Diff {
        old: Arc<str>,
        new: Arc<str>,
        split: bool,
    },
}

enum SlotState {
    Loading,
    /// The picture and its copy for the column, each inside its border (`crate::bordered`).
    Shown {
        image: Arc<RenderImage>,
        w: f32,
        h: f32,
        thumb: Option<Arc<RenderImage>>,
    },
    Ask {
        host: String,
    },
    Broken {
        why: String,
    },
    /// A video playing here, in its worker: its player is laid over the box once mpv knows its size (`sized`).
    Video {
        video: Arc<crate::media::mpv::Video>,
        key: usize,
        sized: bool,
        bytes: Arc<videos::VideoBytes>,
    },
    /// A video fetched that can't play here, for want of libmpv (`missing`) or as mpv couldn't: what can be done.
    Unplayable {
        note: String,
        missing: bool,
        bytes: Arc<videos::VideoBytes>,
    },
}

struct Slot {
    src: ImageSrc,
    source: ImageSource,
    state: SlotState,
    asked: bool,
    top: usize,
}

struct Top {
    laid: Option<Rc<Laid>>,
    /// The glyphs its layout holds: what keeping it costs.
    glyphs: usize,
    h: f32,
    mt: f32,
    mb: f32,
    measured: bool,
    /// Its changes: top inside it, height, kind.
    marks: Vec<(f32, f32, Mark)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Focus {
    Link(u32),
    /// A shown picture, a playing video, a remote one's Load button, or an unplayable video's Open with default app.
    Image(u32),
    Summary(u32),
    Copy(u32),
    /// An unplayable video's Open in browser.
    Browser(u32),
    /// The libmpv advice's action under an unplayable video.
    Advice(u32, crate::media::install::AdviceAction),
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    Text,
    Pane { grab: f32 },
    Bar { id: u32, start_x: f32, start: f32, ratio: f32 },
}

/// A top-level block's place in the stream, for what asks by offset.
struct Doc {
    built: Built,
    targets: Vec<LinkTarget>,
    slots: Vec<Slot>,
    tops: Vec<Top>,
    offsets: Vec<f32>,
    width: f32,
    /// By code block: each line's colours.
    colours: Vec<Option<Arc<Vec<Vec<Span>>>>>,
    measured: usize,
    focusables: Vec<(Focus, usize)>,
    /// A rendered diff's first block with a change in it, so it opens there before what's above it is laid out.
    first_marked: Option<usize>,
}

pub(crate) struct MdState {
    opts: MdOptions,
    diagrams: Arc<super::mermaid::Diagrams>,
    /// Each diagram's picture or error, by source and dark or not, so a rebuild doesn't draw them again.
    drawn: HashMap<(String, bool), Result<super::mermaid::Drawn, String>>,
    mermaid_waits: bool,
    /// The window's device pixels to a pixel, which a picture's smaller copy is made at.
    scale: f32,
    /// The font the element inherits, as its `request_layout` finds it: the layout measures it outside its parents' text
    /// style, where the window's default font would wrap it otherwise than it's painted. And the one it was laid out in.
    font: Option<Font>,
    laid_font: Option<Font>,
    /// The column's width or the scale changed: the pictures' smaller copies are made again.
    reshrink: bool,
    api: Arc<Backends>,
    rt: tokio::runtime::Handle,
    retired: Rc<RefCell<Vec<Arc<RenderImage>>>>,
    content: Option<Content>,
    dom: Option<Arc<Vec<safe::Dom>>>,
    doc: Option<Doc>,
    too_large: bool,
    generation: u64,
    stop: Arc<AtomicBool>,
    theme_version: u64,
    pub(crate) scroll: f32,
    view_h: f32,
    bounds: Bounds<Pixels>,
    selection: Option<(usize, usize)>,
    /// The last press's granularity (Chromium's: a double click's words, a triple click's paragraphs), which its drag and a
    /// Shift+click extend by, and the unit it took.
    sel_unit: u8,
    sel_origin: (usize, usize),
    drag: Drag,
    hover_link: Option<u32>,
    hover_code: Option<u32>,
    hover_copy: Option<u32>,
    hover_load: Option<u32>,
    /// A broken picture's "Couldn't load" is up, which goes when the pointer does (the web's `title`).
    hover_broken: bool,
    hscroll: HashMap<u32, f32>,
    focused: Option<Focus>,
    cursor: CursorStyle,
    /// A click on an anchor, or a heading asked for: where to scroll once it's laid out.
    pending_anchor: Option<String>,
    /// Keeps a rendered diff's first change at the top once it's opened.
    pub(super) reveal_first_change: bool,
    /// Back/Forward's scroll for a document shown again: held while it's laid out, then let go.
    pub(crate) pending_scroll: Option<f32>,
    /// Where the last layout held the view for those two: moved from there by anything else (the wheel, a key, the
    /// scrollbar), they let go, so the view scrolls while the rest is still being laid out.
    held_at: Option<f32>,
    /// Each suggestion block's place as the last render put its header's control: left, top, width.
    pub(super) heads_at: Vec<Option<(f32, f32, f32)>>,
    /// Each video's box as the last render laid its player or note over it: slot, left, top, width, height.
    videos_at: Vec<(u32, f32, f32, f32, f32)>,
    /// The change marks, for the ruler: top, height, kind.
    marks: Rc<Vec<(f32, f32, Mark)>>,
    pending_load: Vec<u32>,
    press_hit: Option<Hit>,
    press_at: Point<Pixels>,
    last_step: Option<(usize, f32)>,
    pub(super) ruler_drag: bool,
    /// The slider's point a press on the ruler took.
    pub(super) ruler_grab: f32,
    /// A diff's ruler's pieces: what `files.rs`' ruler worked them out from, and them.
    pub(super) ruler: crate::diff::model::RulerCache<super::files::RulerKey>,
}

pub(crate) struct MdView {
    pub(crate) state: Rc<RefCell<MdState>>,
    focus: FocusHandle,
    /// What goes in each suggestion's header, from its owner (a published comment's Apply).
    heads: Option<HeadFn>,
    /// Ctrl+wheel's travel toward the next step of the reading size (`fontZoom.ts`'s `WHEEL_STEP_PX`).
    zoom_travel: f32,
}

/// Builds what goes at the end of a suggestion's header (web: `MdSuggestionApply`), by the suggestion's place among the
/// body's, or nothing.
pub(crate) type HeadFn = Rc<dyn Fn(usize, &mut Window, &mut App) -> Option<AnyElement>>;

impl EventEmitter<MdEvent> for MdView {}

impl MdState {
    /// A text that won't render, as written (web: `PlainBody`): over the size limit alone, or with "Too large to render"
    /// when the parse gave up on it. File View shows its Source instead.
    fn plain_body(&self) -> Option<Built> {
        let Some(Content::Text(text)) = &self.content else { return None };
        let note = (!utf8_over(text, self.opts.max_bytes)).then_some(super::files::TOO_LARGE_TO_RENDER);
        Some(boxes::plain(text, self.opts.params, note))
    }
}

fn utf8_over(text: &str, max: usize) -> bool {
    text.len() > max
}

fn sized_lh(style: &TextStyle) -> f32 {
    match style.line {
        LineH::Num(k) => lu(style.size * k),
        _ => style.size * 1.32,
    }
}

/// About how tall a block will be: a character is half an em, lines are as wide as `w`. Close enough to scroll by,
/// until it's reached and laid out.
fn estimate(node: &BoxNode, w: f32, stream: &str) -> f32 {
    let inner = (w
        - node.margin.left
        - node.margin.right
        - node.padding.left
        - node.padding.right
        - node.border.left
        - node.border.right)
        .max(40.);
    let body = match &node.kind {
        BoxKind::Inline(ib) => {
            let chars = stream.get(ib.range.clone()).map_or(0, str::len) as f32;
            let lines = (chars * ib.strut.size * 0.5 / inner).ceil().max(1.);
            lines * sized_lh(&ib.strut)
        }
        BoxKind::Code(c) => c.lines.len() as f32 * sized_lh(&c.style),
        BoxKind::Flow(kids) => {
            kids.iter().map(|k| estimate(k, inner, stream) + k.margin.top.max(k.margin.bottom)).sum()
        }
        BoxKind::Details { summary, body, open } => {
            estimate(summary, inner, stream)
                + if *open { body.iter().map(|k| estimate(k, inner, stream)).sum() } else { 0. }
        }
        BoxKind::Table(t) => t
            .rows
            .iter()
            .map(|r| {
                r.cells
                    .iter()
                    .map(|c| estimate(&c.content, inner / r.cells.len().max(1) as f32, stream))
                    .fold(0., f32::max)
                    + 1.
            })
            .sum::<f32>(),
        BoxKind::Columns { cols, .. } => cols.iter().map(|k| estimate(k, inner / 2., stream)).fold(0., f32::max),
        BoxKind::Rule => 2.,
        _ => 0.,
    };
    body + node.padding.top + node.padding.bottom + node.border.top + node.border.bottom
}

/// What the window's text system answers.
struct WinShaper<'a> {
    sys: &'a WindowTextSystem,
    base: Font,
    reading: Option<&'a str>,
    code_font: Font,
    slots: &'a mut Vec<Slot>,
    colours: &'a [Option<Arc<Vec<Vec<Span>>>>],
    wanted: Vec<u32>,
    metrics: HashMap<(Family, u32, u16, bool), (Font, FontM)>,
    font_px: f32,
}

/// What parsing needs of the options: what can leave the UI thread.
#[derive(Clone)]
struct Prep {
    flavor: Flavor,
    /// The repository's ids are SHA-256's (`LinkEnv`).
    sha256: bool,
    frontmatter: bool,
    max_bytes: usize,
    params: Params,
    base: Option<super::SuggestionBase>,
}

struct PaintCx<'a> {
    st: &'a MdState,
    d: &'a Doc,
    band: (f32, f32),
    origin: Point<Pixels>,
    selection: Option<(usize, usize)>,
    /// `Family::Code`'s colours fall back to the pre's.
    editor_fg: Hsla,
}

/// Rounds a position to a whole device pixel at `scale`.
pub(super) fn device_snap(scale: f32) -> impl Fn(f32) -> f32 {
    move |v| if scale > 0. { (v * scale).round() / scale } else { v.round() }
}

impl MdView {
    /// What it painted and the box the layout gave it: their heights, and the font it was laid out in.
    #[cfg(test)]
    pub(crate) fn painted_and_box_heights(&self) -> (f32, f32, Option<SharedString>) {
        let st = self.state.borrow();
        (st.content_h(), st.bounds.size.height.as_f32(), st.laid_font.as_ref().map(|f| f.family.clone()))
    }

    pub(crate) fn new(
        opts: MdOptions,
        api: Arc<Backends>,
        rt: tokio::runtime::Handle,
        retired: Rc<RefCell<Vec<Arc<RenderImage>>>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = MdState {
            opts,
            api,
            rt,
            retired,
            content: None,
            dom: None,
            doc: None,
            too_large: false,
            generation: 0,
            diagrams: Arc::default(),
            drawn: HashMap::new(),
            mermaid_waits: false,
            scale: 1.,
            font: None,
            laid_font: None,
            reshrink: false,
            stop: Arc::default(),
            theme_version: theme::version(),
            scroll: 0.,
            view_h: 0.,
            bounds: Bounds::default(),
            selection: None,
            sel_unit: 1,
            sel_origin: (0, 0),
            drag: Drag::None,
            hover_link: None,
            hover_code: None,
            hover_copy: None,
            hover_load: None,
            hover_broken: false,
            hscroll: HashMap::new(),
            focused: None,
            cursor: CursorStyle::Arrow,
            pending_anchor: None,
            reveal_first_change: false,
            pending_scroll: None,
            held_at: None,
            heads_at: Vec::new(),
            videos_at: Vec::new(),
            marks: Rc::default(),
            pending_load: Vec::new(),
            press_hit: None,
            press_at: Point::default(),
            last_step: None,
            ruler_drag: false,
            ruler_grab: 0.5,
            ruler: Default::default(),
        };
        Self { state: Rc::new(RefCell::new(state)), focus: cx.focus_handle(), heads: None, zoom_travel: 0. }
    }

    /// What its suggestions' headers end with.
    pub(crate) fn set_heads(&mut self, heads: Option<HeadFn>) {
        self.heads = heads;
    }

    /// What it shows now. `None` from `too_large` afterwards: the owner shows Source.
    pub(crate) fn set_content(&mut self, content: Content, keep_scroll: bool, cx: &mut Context<Self>) {
        let (opts, generation, small) = {
            let mut st = self.state.borrow_mut();
            st.generation += 1;
            st.stop.store(true, Ordering::Relaxed);
            st.stop = Arc::default();
            if !keep_scroll {
                st.scroll = 0.;
            }
            st.held_at = None;
            st.too_large = false;
            let small = match &content {
                Content::Text(t) => t.len() <= SYNC_PARSE_CHARS,
                Content::Diff { old, new, .. } => old.len() + new.len() <= SYNC_PARSE_CHARS,
            };
            st.content = Some(content.clone());
            let o = &st.opts;
            (
                Prep {
                    flavor: o.flavor,
                    sha256: o.env.sha256,
                    frontmatter: o.frontmatter,
                    max_bytes: o.max_bytes,
                    params: o.params,
                    base: o.base.clone(),
                },
                st.generation,
                small,
            )
        };
        if small || cfg!(test) {
            let result = prepare(&content, &opts);
            self.adopt(result, cx);
            return;
        }
        let rt = self.state.borrow().rt.clone();
        let job = rt.spawn_blocking(move || prepare(&content, &opts));
        cx.spawn(async move |this, cx| {
            let Ok(result) = job.await else { return };
            this.update(cx, |this, cx| {
                if this.state.borrow().generation == generation {
                    this.adopt(result, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn adopt(&mut self, result: Result<(Arc<Vec<safe::Dom>>, Built), bool>, cx: &mut Context<Self>) {
        match result {
            Ok((dom, mut built)) => {
                let mut st = self.state.borrow_mut();
                st.dom = Some(dom);
                // A read of the same file again (a theme switch, a save) keeps what was opened, as the web's DOM does.
                let mut opened = Vec::new();
                if let Some(old) = st.doc.as_mut() {
                    old.built.tops.iter_mut().for_each(|t| walk_details(t, &mut |o| opened.push(*o)));
                }
                let mut fresh = 0;
                built.tops.iter_mut().for_each(|t| walk_details(t, &mut |_| fresh += 1));
                if fresh == opened.len() {
                    let mut at = opened.into_iter();
                    built.tops.iter_mut().for_each(|t| walk_details(t, &mut |o| *o = at.next().unwrap_or(*o)));
                }
                st.adopt(built);
                drop(st);
                self.colour(cx);
                self.draw_mermaid(0, cx);
            }
            Err(_) => {
                let mut st = self.state.borrow_mut();
                st.too_large = true;
                if let Some(built) = st.plain_body() {
                    st.dom = None;
                    st.adopt(built);
                }
                drop(st);
                cx.emit(MdEvent::TooLarge);
            }
        }
        cx.notify();
    }

    pub(crate) fn too_large(&self) -> bool {
        self.state.borrow().too_large
    }

    /// Goes to a heading, as a link to it does.
    pub(super) fn go_to_anchor(&mut self, anchor: &str, cx: &mut Context<Self>) {
        let id =
            if anchor.starts_with("user-content-") { anchor.to_string() } else { format!("user-content-{anchor}") };
        self.state.borrow_mut().pending_anchor = Some(id);
        cx.notify();
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.state.borrow().doc.is_some()
    }

    /// Its first blocks have been laid out for a frame.
    pub(crate) fn is_painted(&self) -> bool {
        let st = self.state.borrow();
        st.too_large || st.doc.as_ref().is_some_and(|d| d.tops.first().is_none_or(|t| t.measured))
    }

    /// The reading size or the line height changed: its boxes anew, what it scrolled to where it was.
    pub(crate) fn set_params(
        &mut self,
        params: Params,
        reading_font: Option<String>,
        measure_ch: Option<f32>,
        cx: &mut Context<Self>,
    ) {
        let mut st = self.state.borrow_mut();
        if st.opts.params == params && st.opts.reading_font == reading_font && st.opts.measure_ch == measure_ch {
            return;
        }
        st.opts.params = params;
        st.opts.reading_font = reading_font;
        st.opts.measure_ch = measure_ch;
        if st.too_large
            && let Some(built) = st.plain_body()
        {
            st.adopt(built);
        } else if let Some(dom) = st.dom.clone() {
            let share = if st.max_scroll() > 0. { st.scroll / st.max_scroll() } else { 0. };
            let built = boxes::build(&dom, params, st.opts.base.clone());
            let colours = st.doc.as_mut().map(|d| std::mem::take(&mut d.colours));
            let images: Vec<SlotState> =
                st.doc.as_mut().map(|d| d.slots.drain(..).map(|s| s.state).collect()).unwrap_or_default();
            st.adopt(built);
            if let Some(d) = st.doc.as_mut() {
                if let Some(c) = colours {
                    d.colours = c;
                }
                for (s, state) in d.slots.iter_mut().zip(images) {
                    s.asked = !matches!(state, SlotState::Loading);
                    s.state = state;
                }
            }
            st.scroll = share * st.max_scroll();
        }
        drop(st);
        self.draw_mermaid(0, cx);
        cx.notify();
    }

    /// Each fenced block's colours, off the UI thread: the near ones show first as they're all done in a blink.
    fn colour(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let (rt, stop, generation, jobs) = {
            let st = self.state.borrow();
            let Some(d) = st.doc.as_ref() else { return };
            let jobs: Vec<(usize, &'static str, String)> = d
                .built
                .codes
                .iter()
                .enumerate()
                .filter_map(|(i, (lang, range))| {
                    if lang.is_empty() || range.len() > HIGHLIGHT_MAX_CHARS {
                        return None;
                    }
                    let id = crate::diff::language::by_fence(lang)?;
                    let text = d.built.stream.get(range.clone())?.strip_suffix('\n').unwrap_or_default().to_string();
                    Some((i, id, text))
                })
                .collect();
            (st.rt.clone(), st.stop.clone(), st.generation, jobs)
        };
        if jobs.is_empty() {
            return;
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        rt.spawn_blocking(move || {
            for (i, id, text) in jobs {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let lines: Vec<&str> = text.split('\n').collect();
                if let Some(mut t) = Tokenizer::new(id)
                    && let Some(spans) = t.lines(&lines)
                    && tx.send((i, spans)).is_err()
                {
                    return;
                }
            }
        });
        cx.spawn(async move |this, cx| {
            while let Some((i, spans)) = rx.recv().await {
                // What's ready together lands together: a frame for them all.
                let mut batch = vec![(i, spans)];
                while let Ok(more) = rx.try_recv() {
                    batch.push(more);
                }
                let live = this.update(cx, |this, cx| {
                    let mut st = this.state.borrow_mut();
                    if st.generation != generation {
                        return false;
                    }
                    let Some(d) = st.doc.as_mut() else { return false };
                    for (i, spans) in batch {
                        // Bold or italic take their own fonts, so its lines are shaped again: its block's alone.
                        let restyled = spans.iter().flatten().any(|s| s.font & (FONT_BOLD | FONT_ITALIC) != 0);
                        d.colours[i] = Some(Arc::new(spans));
                        if restyled {
                            for (t, node) in d.tops.iter_mut().zip(&d.built.tops) {
                                if contains_code(node, i as u32) {
                                    t.laid = None;
                                }
                            }
                        }
                    }
                    drop(st);
                    cx.notify();
                    true
                });
                if !matches!(live, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }

    fn open_external(&self, url: String, cx: &mut Context<Self>) {
        let (api, rt) = {
            let st = self.state.borrow();
            (st.api.clone(), st.rt.clone())
        };
        let job = rt.spawn(async move { api.dispatch(Request::OpenUrl { url }).await });
        cx.spawn(async move |_, cx| {
            if let Ok(Err(e)) = job.await {
                cx.update(|cx| {
                    crate::ui::toast::show_with(
                        e.message,
                        crate::ui::toast::Options { error: true, ..Default::default() },
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    fn browser_url(&self, link: u32) -> Option<String> {
        let st = self.state.borrow();
        let d = st.doc.as_ref()?;
        let old = matches!(
            d.built.links.get(link as usize)?,
            LinkSrc::Href { old_side: true, .. } | LinkSrc::Ref { old_side: true, .. }
        );
        browser_url_for(&st.opts.env, st.link_env_side(old), d.targets.get(link as usize)?)
    }

    /// A plain click on a link (`openLinkTarget`). Nothing here navigates by itself.
    fn activate(&mut self, link: u32, modifiers: Modifiers, cx: &mut Context<Self>) {
        if modifiers.control || modifiers.platform {
            if let Some(url) = self.browser_url(link) {
                self.open_external(url, cx);
            }
            return;
        }
        let (target, ctx) = {
            let st = self.state.borrow();
            let Some(t) = st.doc.as_ref().and_then(|d| d.targets.get(link as usize)).cloned() else { return };
            (t, st.opts.ctx.clone())
        };
        match target {
            LinkTarget::Inert => {}
            LinkTarget::Anchor { id } => {
                self.state.borrow_mut().pending_anchor = Some(id);
                cx.notify();
            }
            LinkTarget::External { url } => self.open_external(url, cx),
            LinkTarget::Mr { number, web_url } => cx.emit(MdEvent::OpenMr { number, web_url }),
            LinkTarget::Commit { sha, web_url } => match web_url {
                Some(url) => self.open_external(url, cx),
                None => cx.emit(MdEvent::ShowCommit { sha }),
            },
            LinkTarget::File { path, commit, anchor } => match &ctx {
                MdContext::File { path: here, .. } if *here == path => {
                    if let Some(a) = anchor {
                        self.state.borrow_mut().pending_anchor =
                            Some(if a.starts_with("user-content-") { a } else { format!("user-content-{a}") });
                        cx.notify();
                    }
                }
                MdContext::File { .. } => cx.emit(MdEvent::OpenFile { path, commit, anchor }),
                MdContext::Forge { .. } => {
                    if let Some(url) = self.browser_url(link) {
                        self.open_external(url, cx);
                    }
                }
            },
        }
    }

    fn toggle_details(&mut self, id: u32, cx: &mut Context<Self>) {
        let mut st = self.state.borrow_mut();
        let Some(d) = st.doc.as_mut() else { return };
        let Some(i) = d.built.tops.iter().position(|t| contains_id(t, id)) else { return };
        toggle_in(&mut d.built.tops[i], id);
        d.tops[i].laid = None;
        d.focusables.clear();
        for t in &d.built.tops {
            walk_focus(t, &mut d.focusables);
        }
        let targets = d.targets.clone();
        let slots = &d.slots;
        d.focusables.retain(|(f, _)| {
            !matches!(f, Focus::Link(l) if targets.get(*l as usize) == Some(&LinkTarget::Inert))
                && !matches!(f, Focus::Image(s) if slots.get(*s as usize).is_some_and(|s| s.src.mermaid))
        });
        drop(st);
        cx.notify();
    }

    fn copy_text(text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        crate::ui::toast::show("Copied", cx);
    }

    fn copy_code(&mut self, index: u32, cx: &mut Context<Self>) {
        let text = {
            let st = self.state.borrow();
            let Some(d) = st.doc.as_ref() else { return };
            fn find(n: &BoxNode, index: u32) -> Option<String> {
                match &n.kind {
                    BoxKind::Code(c) if c.index == index => Some(c.copied.clone()),
                    BoxKind::Flow(k) => k.iter().find_map(|x| find(x, index)),
                    BoxKind::Details { summary, body, .. } => {
                        find(summary, index).or_else(|| body.iter().find_map(|x| find(x, index)))
                    }
                    BoxKind::Table(t) => t.rows.iter().flat_map(|r| &r.cells).find_map(|c| find(&c.content, index)),
                    BoxKind::Columns { cols, .. } => cols.iter().find_map(|x| find(x, index)),
                    _ => None,
                }
            }
            d.built.tops.iter().find_map(|t| find(t, index))
        };
        if let Some(t) = text {
            Self::copy_text(t, cx);
        }
    }
}

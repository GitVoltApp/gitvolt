//! The text's element (`text_area`) and how it paints: numbers, signs, coloured text, inline changes, folds and Split.

use super::data::{DiffData, Highlight, ViewKind};
use super::layout::Layout;
use super::mouse::{on_mouse_down, on_mouse_move, on_text_menu, selection_settled};
use super::state::{DiffState, Drag, HPane, MONACO_WHEEL, Selection, TextPos};
use super::{COLOUR_CHUNK, FOLD_W, FONT, SCROLLBAR_W, SIGN_W, SPLIT_LEFT_MARGIN, edit_keys_of, message};
use crate::app::GitVolt;
use crate::diff::model::{Line, Row, RowKind};
use crate::diff::textmate::{FONT_BOLD, FONT_ITALIC, FONT_UNDERLINE, Span};
use crate::theme;
use crate::ui::scrollbar::{pointer_on, thumb_colour};
use gpui::prelude::*;
use gpui::*;
use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

/// Monaco's line number column: five characters' room, a pixel over.
pub(crate) fn num_w() -> f32 {
    (crate::metrics::advance() * 5.).floor()
}

pub(crate) fn mono() -> Font {
    let style = crate::metrics::editor_style();
    let family =
        crate::settings::fonts::families_of(&style.family).into_iter().next().unwrap_or_else(|| FONT.to_string());
    Font {
        family: family.into(),
        features: if style.ligatures { FontFeatures::default() } else { FontFeatures::disable_ligatures() },
        fallbacks: Some(FontFallbacks::from_fonts(vec![FONT.into(), "Noto Sans Mono".into(), "monospace".into()])),
        weight: FontWeight::NORMAL,
        style: FontStyle::Normal,
    }
}

fn run(len: usize, base: &Font, color: Hsla, flags: u8) -> TextRun {
    let font = Font {
        weight: if flags & FONT_BOLD != 0 { FontWeight::BOLD } else { FontWeight::NORMAL },
        style: if flags & FONT_ITALIC != 0 { FontStyle::Italic } else { FontStyle::Normal },
        ..base.clone()
    };
    let underline = (flags & FONT_UNDERLINE != 0).then(|| UnderlineStyle { thickness: px(1.), ..Default::default() });
    TextRun { len, font, color, background_color: None, underline, strikethrough: None }
}

/// A line's text runs from its colour spans. The spans can be a frame stale (colours catch up after the text changes: a
/// stage, a keystroke), so each boundary goes to a character boundary and overlaps are dropped: a run ending inside a
/// character panicked the text system.
pub(crate) fn runs(text: &str, spans: &[Span], base: &Font) -> Vec<TextRun> {
    use crate::diff::model::floor_boundary;
    let text_color = theme::editor().foreground;
    let mut out = Vec::with_capacity(spans.len() + 1);
    let mut at = 0usize;
    for s in spans {
        let start = floor_boundary(text, s.start as usize).max(at);
        let end = floor_boundary(text, s.end as usize);
        if start > at {
            out.push(run(start - at, base, text_color, 0));
        }
        if end > start {
            out.push(run(end - start, base, crate::theme::c(s.color), s.font));
        }
        at = at.max(end);
    }
    if at < text.len() {
        out.push(run(text.len() - at, base, text_color, 0));
    }
    out
}

/// The caret to draw, and its side in Split.
type Caret = (TextPos, Option<bool>);

/// What every row of a frame shares.
struct Painter {
    data: Arc<DiffData>,
    highlight: Arc<Highlight>,
    view: ViewKind,
    split: bool,
    /// How far each side's pane shows scrolled sideways, old and new: Inline's are the same.
    hscroll: (f32, f32),
    selection: Option<Selection>,
    cursor: usize,
    font: Font,
    layout: Rc<Layout>,
    /// Where the text's first row would be drawn, unsnapped: the hatching's grid, the same for every row (a row's own
    /// bounds are snapped to device pixels, its offset isn't, so anchoring on them moved the stripes a fraction per row).
    hatch_top: f32,
    /// File View: the chevrons show while the pointer's over the gutter, a folded one always.
    fold_hover: bool,
    folded: HashSet<u32>,
    fold_ends: Rc<Vec<Option<u32>>>,
    hover: Option<usize>,
    /// Find's marks, and the one it's on.
    found: Rc<Vec<crate::find::TextMatch>>,
    found_at: Option<usize>,
    /// The word under the caret's occurrences and the selection's, and whether the text has the keyboard.
    occurrences: Rc<super::occurrences::Occurrences>,
    focused: bool,
    /// The caret while the text has the keyboard, and its side in Split (the editor's is the new side's).
    caret: Rc<Cell<Option<Caret>>>,
}

impl Painter {
    fn hscroll(&self, old_side: bool) -> Pixels {
        px(if old_side { self.hscroll.0 } else { self.hscroll.1 })
    }
}

fn shape(line: &Line, spans: &[Span], font: &Font, window: &Window) -> ShapedLine {
    window.text_system().shape_line(
        line.text.clone(),
        px(crate::metrics::editor_font_size()),
        &runs(&line.text, spans, font),
        None,
    )
}

/// A visual line: bytes `from..to` of a line that wraps.
pub(super) fn shape_part(
    text: &str,
    from: usize,
    to: usize,
    spans: &[Span],
    font: &Font,
    window: &Window,
) -> ShapedLine {
    let part = &text[from..to];
    let clipped: Vec<Span> = spans
        .iter()
        .filter(|s| (s.start as usize) < to && (s.end as usize) > from)
        .map(|s| Span {
            start: (s.start as usize).saturating_sub(from) as u32,
            end: ((s.end as usize).min(to) - from) as u32,
            ..*s
        })
        .collect();
    window.text_system().shape_line(
        part.to_string().into(),
        px(crate::metrics::editor_font_size()),
        &runs(part, &clipped, font),
        None,
    )
}

fn paint_number(n: u32, right: Pixels, y: Pixels, color: Hsla, p: &Painter, window: &mut Window, cx: &mut App) {
    super::timed("rows/numbers", || paint_number_of(n, right, y, color, p, window, cx))
}

fn paint_number_of(n: u32, right: Pixels, y: Pixels, color: Hsla, p: &Painter, window: &mut Window, cx: &mut App) {
    let text: SharedString = (n + 1).to_string().into();
    let line = window.text_system().shape_line(
        text.clone(),
        px(crate::metrics::editor_font_size()),
        &[TextRun {
            len: text.len(),
            font: p.font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }],
        None,
    );
    line.paint(point(right - line.width, y), px(crate::metrics::line_h()), TextAlign::Left, None, window, cx).ok();
}

/// How far into the sign's column its nine-pixel glyph starts: where Monaco's codicon sits, about centred between the
/// number's last pixel and the margin's edge (measured against CEF 1.8.1 at 125 %: 1 px left it two device pixels short).
const SIGN_INSET: f32 = 3.;

fn paint_sign(glyph: &'static str, x: Pixels, y: Pixels, color: Hsla, _: &Painter, window: &mut Window, _: &mut App) {
    // Monaco's diff glyphs: strokes of a pixel, nine across, centred in the sign's column (its codicon's box), at
    // `.insert-sign`'s opacity.
    // A stroke is one device pixel, whatever the zoom: one of 1.2 snapped to one or two pixels row by row.
    let color = Hsla { a: color.a * 0.7, ..color };
    let hair = px(1. / window.scale_factor());
    let (left, mid) = (x + px(SIGN_INSET), y + px((crate::metrics::line_h() / 2.).floor()));
    window.paint_quad(fill(Bounds::new(point(left, mid), size(px(9.), hair)), color));
    if glyph == "+" {
        window.paint_quad(fill(Bounds::new(point(left + px(4.), mid - px(4.)), size(hair, px(9.))), color));
    }
}

/// A visual line's colour swatches (`crate::diff::swatch`): each one's byte and colour. Each pushes what follows it right by
/// `gap` (Monaco's injected text before the value).
pub(super) struct Inlays {
    at: Vec<(usize, Rgba)>,
    gap: Pixels,
}

impl Inlays {
    /// `zone`: a removed line Inline or in Hunk, which Monaco draws in a view zone, without the model's decorations.
    pub(super) fn of(line: &Line, from: usize, to: usize, zone: bool) -> Self {
        let at = line
            .swatches
            .iter()
            .filter(|_| !zone)
            .map(|&(b, c)| (b as usize, c))
            .filter(|(b, _)| *b >= from && *b < to)
            .collect();
        Self {
            at,
            gap: px(crate::metrics::editor_font_size()
                * (crate::diff::swatch::INNER_EM + 2. * crate::diff::swatch::MARGIN_EM)),
        }
    }

    /// How far right byte `i` starts: the swatches at or before it.
    fn lead(&self, i: usize) -> Pixels {
        self.gap * self.at.iter().filter(|(b, _)| *b <= i).count() as f32
    }

    /// How far right a range ending at byte `i` ends: the swatches before it.
    fn trail(&self, i: usize) -> Pixels {
        self.gap * self.at.iter().filter(|(b, _)| *b < i).count() as f32
    }

    /// `x` across the drawn line as across its text alone (`shaped`, from byte `from`): a point on a swatch is the value's
    /// start.
    pub(super) fn text_x(&self, shaped: &ShapedLine, from: usize, x: Pixels) -> Pixels {
        let mut shift = px(0.);
        for &(b, _) in &self.at {
            let left = shaped.x_for_index(b - from) + shift;
            if x < left {
                break;
            }
            if x < left + self.gap {
                return shaped.x_for_index(b - from);
            }
            shift += self.gap;
        }
        x - shift
    }

    /// Monaco's `.colorpicker-color-decoration`: 0.8 em square, a 0.1 em border (#eee on a dark theme, black on a light
    /// one), 0.2 em into its slot and standing on the baseline (measured against CEF 1.8.1).
    fn paint(&self, shaped: &ShapedLine, from: usize, start: Pixels, y: Pixels, window: &mut Window) {
        let em = crate::metrics::editor_font_size();
        let baseline = y + (px(crate::metrics::line_h()) - shaped.ascent - shaped.descent) / 2. + shaped.ascent;
        let border = if theme::app_bg().l < 0.5 { rgb(0xeeeeee) } else { rgb(0x000000) };
        let side = px(em * crate::diff::swatch::INNER_EM);
        for (k, &(b, colour)) in self.at.iter().enumerate() {
            let left =
                start + shaped.x_for_index(b - from) + self.gap * k as f32 + px(em * crate::diff::swatch::MARGIN_EM);
            window.paint_quad(
                fill(Bounds::new(point(left, baseline - side), size(side, side)), colour)
                    .border_widths(px(em * 0.1))
                    .border_color(border),
            );
        }
    }
}

/// The bytes of row `ix` the selection holds, on this side.
pub(super) fn selected_bytes(sel: Option<Selection>, ix: usize, old_side: bool, split: bool) -> Option<(usize, usize)> {
    let (a, b) = sel.filter(|s| !split || s.old_side == old_side)?.range();
    (a.row <= ix && ix <= b.row)
        .then_some((if ix == a.row { a.byte } else { 0 }, if ix == b.row { b.byte } else { usize::MAX }))
}

/// A tab's arrow across its spaces, `left` to `right`, centred on `mid`, as quads on whole device pixels (crisp at any
/// zoom, as the dots): a line a little in from each end and a chevron at its end. One a column wide is short, but shows.
pub(super) fn tab_arrow(left: f32, right: f32, mid: f32, advance: f32, scale: f32) -> Vec<Bounds<Pixels>> {
    let stroke = scale.round().max(1.);
    let pad = (advance * 0.15 * scale).round().max(1.);
    let (x0, x1) = ((left * scale).round() + pad, (right * scale).round() - pad);
    let top = (mid * scale - stroke / 2.).round();
    let head = (advance * 0.3 * scale).round().max(2.).min(x1 - x0 - stroke);
    let quad = |x: f32, y: f32, w: f32| {
        Bounds::new(point(px(x / scale), px(y / scale)), size(px(w / scale), px(stroke / scale)))
    };
    let mut out = vec![quad(x0, top, x1 - x0)];
    for k in 1..=head as i32 {
        let (x, k) = (x1 - stroke - k as f32, k as f32);
        out.extend([quad(x, top - k, stroke), quad(x, top + k, stroke)]);
    }
    out
}

/// What `paint_text` drew, in order, for tests: a row's selection, and its whitespace marks (dots, arrows).
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Painted {
    Selection(usize),
    Whitespace(usize, Vec<usize>, Vec<usize>),
    /// A row's occurrence, its bytes, and whether it's the word's (else the selection's).
    Occurrence(usize, usize, usize, bool),
    /// The minimap's mark of a row's occurrence, and its bytes.
    MinimapMark(usize, usize, usize),
    /// A pane's horizontal scrollbar thumb: Split's old pane's (`true`), or the new or only one's.
    HThumb(bool, Bounds<Pixels>),
}

#[cfg(test)]
thread_local! {
    pub(super) static PAINTED: std::cell::RefCell<Vec<Painted>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// One pane's text from `x`, clipped to `clip`: each visual line with its guides, word marks and
/// selection under it.
#[allow(clippy::too_many_arguments)]
fn paint_text(
    ix: usize,
    n: u32,
    line: &Line,
    spans: &[Span],
    old_side: bool,
    mark: Hsla,
    x: Pixels,
    y: Pixels,
    clip: Bounds<Pixels>,
    p: &Painter,
    window: &mut Window,
    cx: &mut App,
) {
    let breaks = p.layout.breaks(old_side, n);
    let text = line.text.as_ref();
    let indent = text.bytes().take_while(|b| *b == b' ').count() as f32 * crate::metrics::advance();
    window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
        for part in 0..=breaks.len() {
            let from = if part == 0 { 0 } else { breaks[part - 1] as usize };
            let to = breaks.get(part).map_or(text.len(), |b| *b as usize);
            let y = y + px(part as f32 * crate::metrics::line_h());
            let start = x - p.hscroll(old_side) + if part == 0 { px(0.) } else { px(indent) };
            let shaped = super::timed("rows/shape", || {
                if breaks.is_empty() {
                    shape(line, spans, &p.font, window)
                } else {
                    shape_part(text, from, to, spans, &p.font, window)
                }
            });
            // Where byte `i` starts, and where a range ending at it ends, past the swatches before it.
            let inlays = Inlays::of(line, from, to, old_side && !p.split && p.view != ViewKind::File);
            let xs = |i: usize| shaped.x_for_index(i - from) + inlays.lead(i);
            let xe = |i: usize| shaped.x_for_index(i - from) + inlays.trail(i);
            for level in 1..=line.guides {
                let gx = x - p.hscroll(old_side)
                    + px(crate::metrics::advance() * ((usize::from(level) - 1) * crate::metrics::tab_size()) as f32);
                window.paint_quad(fill(
                    Bounds::new(point(gx, y), size(px(1.), px(crate::metrics::line_h()))),
                    theme::editor().indent_guide,
                ));
            }
            for &(a, b) in line.marks.iter().filter(|_| p.view != ViewKind::File) {
                let (a, b) = ((a as usize).max(from), (b as usize).min(to));
                if b > a {
                    let (l, r) = (xs(a), xe(b));
                    window.paint_quad(fill(
                        Bounds::from_corners(point(start + l, y), point(start + r, y + px(crate::metrics::line_h()))),
                        mark,
                    ));
                }
            }
            if let Some(a) =
                line.to_end.filter(|_| p.view != ViewKind::File).map(|a| (a as usize).max(from)).filter(|a| *a <= to)
            {
                // Inline, Monaco draws a removed line in a zone of its own, whose tint ends with the text.
                let left = if a == 0 { x - p.hscroll(old_side) } else { start + xs(a) };
                let right = if old_side && !p.split { start + xe(to) } else { clip.right() };
                if right > left {
                    window.paint_quad(fill(
                        Bounds::from_corners(point(left, y), point(right, y + px(crate::metrics::line_h()))),
                        mark,
                    ));
                }
            }
            // Monaco's colours for a match and the current one.
            let first = p.found.partition_point(|m| m.row < ix);
            for (k, m) in p.found.iter().enumerate().skip(first).take_while(|(_, m)| m.row == ix) {
                if m.old_side == old_side || !p.split {
                    let (a, b) = (m.from.max(from), m.to.min(to));
                    if b > a {
                        let (l, r) = (xs(a), xe(b));
                        let color = if p.found_at == Some(k) {
                            theme::editor().find_match
                        } else {
                            theme::editor().find_highlight
                        };
                        window.paint_quad(fill(
                            Bounds::from_corners(
                                point(start + l, y),
                                point(start + r, y + px(crate::metrics::line_h())),
                            ),
                            color,
                        ));
                    }
                }
            }
            if let Some(sel) = p.selection.filter(|s| !p.split || s.old_side == old_side) {
                let (a, b) = sel.range();
                if a.row <= ix && ix <= b.row {
                    let l = if ix == a.row { a.byte.clamp(from, to) } else { from };
                    let last = part == breaks.len();
                    let r = if ix == b.row { b.byte.clamp(from, to) } else { to };
                    let (lx, mut rx) = (xs(l), xe(r));
                    // A selected line's end shows, as a sliver past its text.
                    if ix != b.row && last {
                        rx += px(crate::metrics::advance());
                    }
                    if rx > lx {
                        window.paint_quad(fill(
                            Bounds::from_corners(
                                point(start + lx, y),
                                point(start + rx, y + px(crate::metrics::line_h())),
                            ),
                            theme::selection_bg(),
                        ));
                        #[cfg(test)]
                        PAINTED.with_borrow_mut(|p| p.push(Painted::Selection(ix)));
                    }
                }
            }
            // The occurrences over the selection, as Monaco's decorations are over its selections: the selection's text's,
            // then the word's, as their class names sort. Unfocused, the selection's are at half strength, without a border.
            if p.occurrences.old_side == old_side {
                let e = theme::editor();
                let scale = window.scale_factor();
                let snap = |v: Pixels| px((v.as_f32() * scale).round() / scale);
                let border_w = px(scale.floor().max(1.) / scale);
                let selected = if p.focused {
                    (e.selection_highlight, e.selection_highlight_border)
                } else {
                    (Hsla { a: e.selection_highlight.a * 0.5, ..e.selection_highlight }, None)
                };
                let lists = [
                    (&p.occurrences.selected, selected, false),
                    (&p.occurrences.words, (e.word_highlight, e.word_highlight_border), true),
                ];
                for (list, (colour, border), _word) in lists {
                    for &(_, a, b) in super::occurrences::on_line(list, n) {
                        let (a, b) = (a.max(from), b.min(to));
                        if b <= a {
                            continue;
                        }
                        let at = Bounds::from_corners(
                            point(snap(start + xs(a)), snap(y)),
                            point(snap(start + xe(b)), snap(y + px(crate::metrics::line_h()))),
                        );
                        let q = fill(at, colour);
                        window.paint_quad(match border {
                            Some(c) => q.border_widths(border_w).border_color(c),
                            None => q,
                        });
                        #[cfg(test)]
                        PAINTED.with_borrow_mut(|p| p.push(Painted::Occurrence(ix, a, b, _word)));
                    }
                }
            }
            // Over the selection and find marks, as Monaco draws them with the text: under one, they'd be hidden.
            let mode = crate::metrics::whitespace_mode();
            if mode != crate::metrics::Whitespace::None {
                let (dots, arrows) = crate::diff::model::whitespace_marks(
                    text,
                    &line.tab_spans,
                    from,
                    to,
                    mode,
                    selected_bytes(p.selection, ix, old_side, p.split),
                );
                #[cfg(test)]
                PAINTED.with_borrow_mut(|p| {
                    p.push(Painted::Whitespace(ix, dots.clone(), arrows.iter().map(|a| a.0).collect()))
                });
                let c = theme::editor().whitespace;
                // Each dot on whole device pixels, all the same size (as the graph's dotted lines): at a fractional
                // place antialiasing drew some bigger, some fainter.
                let scale = window.scale_factor();
                let snap = |v: f32| (v * scale).round() / scale;
                let d = (2. * scale).round().max(1.) / scale;
                let dot_y = snap(y.as_f32() + crate::metrics::line_h() / 2. - d / 2.);
                for i in dots {
                    let centre = (start + xs(i)).as_f32() + crate::metrics::advance() / 2.;
                    window.paint_quad(fill(
                        Bounds::new(point(px(snap(centre - d / 2.)), px(dot_y)), size(px(d), px(d))),
                        c,
                    ));
                }
                let mid = y.as_f32() + crate::metrics::line_h() / 2.;
                for (a, b) in arrows {
                    let (left, right) = ((start + xs(a)).as_f32(), (start + xe(b.min(to))).as_f32());
                    for q in tab_arrow(left, right, mid, crate::metrics::advance(), scale) {
                        window.paint_quad(fill(q, c));
                    }
                }
            }
            if to > from && inlays.at.is_empty() {
                super::timed("rows/glyphs", || {
                    shaped.paint(point(start, y), px(crate::metrics::line_h()), TextAlign::Left, None, window, cx).ok()
                });
            } else if to > from {
                // In pieces between the swatches, each where the whole line has it, pushed past the swatches before it.
                inlays.paint(&shaped, from, start, y, window);
                let cuts: Vec<usize> =
                    std::iter::once(from).chain(inlays.at.iter().map(|s| s.0)).chain(std::iter::once(to)).collect();
                for w in cuts.windows(2).filter(|w| w[1] > w[0]) {
                    let piece = shape_part(text, w[0], w[1], spans, &p.font, window);
                    piece
                        .paint(
                            point(start + xs(w[0]), y),
                            px(crate::metrics::line_h()),
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        )
                        .ok();
                }
            }
            if let Some((at, _)) = p.caret.get().filter(|(c, side)| {
                side.is_none_or(|s| s == old_side)
                    && c.row == ix
                    && c.byte >= from
                    && (c.byte < to || part == breaks.len())
            }) {
                window.paint_quad(fill(
                    Bounds::new(point(start + xs(at.byte), y), size(px(2.), px(crate::metrics::line_h()))),
                    theme::editor().cursor,
                ));
            }
        }
    });
}

pub(super) fn spans_of(pieces: &[Arc<Vec<Vec<Span>>>], n: u32) -> &[Span] {
    let n = n as usize;
    pieces.get(n / COLOUR_CHUNK).and_then(|p| p.get(n % COLOUR_CHUNK)).map_or(&[], Vec::as_slice)
}

/// Monaco's current line in a diff: 2 px above and below it, across the text.
fn paint_current_line(left: Pixels, right: Pixels, y: Pixels, window: &mut Window) {
    let Some(border) = theme::editor().line_highlight_border else { return };
    let h = px(crate::metrics::line_h());
    for at in [y, y + h - px(2.)] {
        window.paint_quad(fill(Bounds::from_corners(point(left, at), point(right, at + px(2.))), border));
    }
}

fn paint_inline(b: Bounds<Pixels>, ix: usize, r: &Row, p: &Painter, window: &mut Window, cx: &mut App) {
    let y = b.origin.y;
    let bottom = y + b.size.height;
    let num = if ix == p.cursor && r.kind != RowKind::Removed {
        theme::editor().line_number_active
    } else {
        theme::editor().line_number
    };
    let (old_right, new_right) = (b.origin.x + px(num_w() - 1.), b.origin.x + px(2. * num_w() - 1.));
    let sign_x = b.origin.x + px(2. * num_w());
    let text_x = sign_x + px(SIGN_W);
    let clip = Bounds::from_corners(point(text_x, y), point(b.origin.x + b.size.width, bottom));
    let hl = &p.highlight;
    match r.kind {
        RowKind::Removed => {
            window.paint_quad(fill(b, theme::diff_removed_line()));
            if let Some(n) = r.old {
                paint_number(n, old_right, y, num, p, window, cx);
                paint_sign("−", sign_x, y, theme::status_deleted(), p, window, cx);
                paint_text(
                    ix,
                    n,
                    &p.data.old.lines[n as usize],
                    spans_of(&hl.old, n),
                    true,
                    theme::diff_removed_text(),
                    text_x,
                    y,
                    clip,
                    p,
                    window,
                    cx,
                );
            }
        }
        RowKind::Added => {
            // Monaco's old numbers' strip, an editor behind the new one's, keeps the removed tint beside an added line.
            window.paint_quad(fill(
                Bounds::from_corners(b.origin, point(b.origin.x + px(num_w()), bottom)),
                theme::diff_removed_line(),
            ));
            window.paint_quad(fill(
                Bounds::from_corners(point(b.origin.x + px(num_w()), y), point(b.origin.x + b.size.width, bottom)),
                theme::diff_inserted_line(),
            ));
            if ix == p.cursor {
                paint_current_line(text_x, b.origin.x + b.size.width, y, window);
            }
            if let Some(n) = r.new {
                paint_number(n, new_right, y, num, p, window, cx);
                paint_sign("+", sign_x, y, theme::status_added(), p, window, cx);
                paint_text(
                    ix,
                    n,
                    &p.data.new.lines[n as usize],
                    spans_of(&hl.new, n),
                    false,
                    theme::diff_inserted_text(),
                    text_x,
                    y,
                    clip,
                    p,
                    window,
                    cx,
                );
            }
        }
        _ if p.view == ViewKind::File => {
            let right = b.origin.x + px(num_w() - 1.);
            let at = b.origin.x + px(num_w() + FOLD_W);
            let clip = Bounds::from_corners(point(at, y), point(b.origin.x + b.size.width, bottom));
            // Monaco's current line.
            if ix == p.cursor
                && let Some(band) = theme::editor().line_highlight
            {
                window.paint_quad(fill(clip, band));
            }
            let (n, old_side) = match (r.new, r.old) {
                (Some(n), _) => (n, false),
                (None, Some(n)) => (n, true),
                _ => return,
            };
            paint_number(n, right, y, num, p, window, cx);
            let folded = p.folded.contains(&n);
            if folded || (p.fold_hover && p.fold_ends.get(n as usize).copied().flatten().is_some()) {
                let chevron = Bounds::new(point(b.origin.x + px(num_w() + 6.), y + px(2.)), size(px(14.), px(14.)));
                window
                    .paint_svg(
                        chevron,
                        if folded { "icons/chevron-right.svg" } else { "icons/chevron-down.svg" }.into(),
                        None,
                        TransformationMatrix::unit(),
                        theme::editor().fold_icon,
                        cx,
                    )
                    .ok();
            }
            let (line, spans, mark) = if old_side {
                (&p.data.old.lines[n as usize], spans_of(&hl.old, n), theme::diff_removed_text())
            } else {
                (&p.data.new.lines[n as usize], spans_of(&hl.new, n), theme::diff_inserted_text())
            };
            paint_text(ix, n, line, spans, old_side, mark, at, y, clip, p, window, cx);
            if folded {
                let x =
                    at - p.hscroll(old_side) + px(line.text.chars().count() as f32 * crate::metrics::advance() + 6.);
                window.paint_quad(quad(
                    Bounds::new(point(x, y + px(3.)), size(px(22.), px(12.))),
                    px(2.),
                    theme::control_hover_bg(),
                    px(0.),
                    transparent_black(),
                    BorderStyle::default(),
                ));
            }
        }
        _ => {
            if ix == p.cursor {
                paint_current_line(text_x, b.origin.x + b.size.width, y, window);
            }
            if let Some(n) = r.old {
                paint_number(n, old_right, y, num, p, window, cx);
            }
            if let Some(n) = r.new {
                paint_number(n, new_right, y, num, p, window, cx);
                paint_text(
                    ix,
                    n,
                    &p.data.new.lines[n as usize],
                    spans_of(&hl.new, n),
                    false,
                    theme::diff_inserted_text(),
                    text_x,
                    y,
                    clip,
                    p,
                    window,
                    cx,
                );
            }
        }
    }
}

/// A hunk mode region's row: in the gutter what opens it, at the text how many lines it holds.
fn paint_hidden(
    b: Bounds<Pixels>,
    ix: usize,
    count: u32,
    p: &Painter,
    body: &Hitbox,
    window: &mut Window,
    cx: &mut App,
) {
    // Monaco's unchanged region has no ground of its own: a shadow fades in from its top and bottom, 3 px.
    for (i, alpha) in [0.15, 0.08, 0.04].into_iter().enumerate() {
        let shade = Hsla { a: alpha, ..black() };
        window.paint_quad(fill(
            Bounds::new(point(b.origin.x, b.origin.y + px(i as f32)), size(b.size.width, px(1.))),
            shade,
        ));
        window.paint_quad(fill(
            Bounds::new(point(b.origin.x, b.origin.y + b.size.height - px(i as f32 + 1.)), size(b.size.width, px(1.))),
            shade,
        ));
    }
    let hovered = p.hover == Some(ix);
    // On the body's hitbox: a move over the body repaints when the row it's over changes, one off it may not.
    if hovered {
        crate::ui::cursor::over(window, CursorStyle::PointingHand, body);
    }
    let color = if hovered { theme::text_selected() } else { theme::text_normal() };
    let icon_at = Bounds::new(point(b.origin.x + px(2. * num_w() - 16.), b.origin.y + px(5.)), size(px(14.), px(14.)));
    window.paint_svg(icon_at, "icons/chevrons-up-down.svg".into(), None, TransformationMatrix::unit(), color, cx).ok();
    let text: SharedString = format!("{count} hidden lines").into();
    let run = TextRun {
        len: text.len(),
        font: window.text_style().font(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(text, px(12.), &[run], None);
    line.paint(
        point(b.origin.x + px(2. * num_w() + SIGN_W), b.origin.y),
        b.size.height,
        TextAlign::Left,
        None,
        window,
        cx,
    )
    .ok();
}

fn paint_split(b: Bounds<Pixels>, ix: usize, r: &Row, p: &Painter, window: &mut Window, cx: &mut App) {
    let y = b.origin.y;
    let height = b.size.height;
    let half = b.size.width / 2.;
    let hl = &p.highlight;
    let change = r.kind == RowKind::Change;
    // Each pane has its own current line, as Monaco's two editors: the one the selection's in shows it.
    let current = ix == p.cursor;
    let current_old = p.selection.is_some_and(|s| s.old_side);
    let pane = |left: Pixels, n: Option<u32>, old_side: bool, window: &mut Window, cx: &mut App| {
        let area = Bounds::new(point(left, y), size(half, height));
        let margin = if old_side { SPLIT_LEFT_MARGIN } else { 0. };
        let text_at = px(margin + num_w() + SIGN_W);
        let Some(n) = n else {
            let hatch = Bounds::from_corners(point(left + text_at, y), area.bottom_right());
            crate::ui::paint_hatch(hatch, point(left + text_at, px(p.hatch_top)), window);
            return;
        };
        if change {
            window.paint_quad(fill(
                area,
                if old_side { theme::diff_removed_line() } else { theme::diff_inserted_line() },
            ));
        }
        if current && old_side == current_old {
            paint_current_line(left + text_at, area.right(), y, window);
        }
        let (side, spans, mark) = if old_side {
            (&p.data.old, spans_of(&hl.old, n), theme::diff_removed_text())
        } else {
            (&p.data.new, spans_of(&hl.new, n), theme::diff_inserted_text())
        };
        paint_number(
            n,
            left + px(margin + num_w() - 1.),
            y,
            if current && old_side == current_old {
                theme::editor().line_number_active
            } else {
                theme::editor().line_number
            },
            p,
            window,
            cx,
        );
        if change {
            let (glyph, color) = if old_side { ("−", theme::status_deleted()) } else { ("+", theme::status_added()) };
            paint_sign(glyph, left + px(margin + num_w()), y, color, p, window, cx);
        }
        let text_x = left + px(margin + num_w() + SIGN_W);
        let clip = Bounds::from_corners(point(text_x, y), point(left + half, y + height));
        paint_text(ix, n, &side.lines[n as usize], spans, old_side, mark, text_x, y, clip, p, window, cx);
    };
    pane(b.origin.x, r.old, true, window, cx);
    pane(b.origin.x + half, r.new, false, window, cx);
    window.paint_quad(fill(Bounds::new(point(b.origin.x + half, y), size(px(1.), height)), theme::section_border()));
}

/// A pane's horizontal bar that shows: how far it's scrolled, and its track along the pane's bottom.
#[derive(Clone, Copy)]
struct HBar {
    old_side: bool,
    pane: HPane,
    at: f32,
    track: Bounds<Pixels>,
}

/// Each pane's own, at its bottom, sized by its widest line: Split's two are Monaco's two editors'. As Monaco's, only while
/// the pointer is over its text, or it's scrolled.
#[allow(clippy::too_many_arguments)]
fn hbars(
    bounds: Bounds<Pixels>,
    split: bool,
    gutter: f32,
    widest: (usize, usize),
    wrap: bool,
    hscroll: f32,
    held: Option<bool>,
    mouse: Point<Pixels>,
) -> Vec<HBar> {
    let sides = if split { &[true, false][..] } else { &[false][..] };
    sides
        .iter()
        .filter_map(|&old_side| {
            let pane = super::state::hpane(split, gutter, widest, bounds.size.width.as_f32(), old_side);
            let at = if wrap { 0. } else { hscroll.min(pane.reach()) };
            let over = if split {
                let half = bounds.size.width / 2.;
                let left = if old_side { bounds.origin.x } else { bounds.origin.x + half };
                Bounds::new(point(left, bounds.origin.y), size(half, bounds.size.height))
            } else {
                bounds
            };
            if wrap || pane.max() <= 0. || !(at > 0. || held == Some(old_side) || over.contains(&mouse)) {
                return None;
            }
            let bottom = bounds.origin.y + bounds.size.height - px(SCROLLBAR_W);
            let track =
                Bounds::new(point(bounds.origin.x + px(pane.left), bottom), size(px(pane.room), px(SCROLLBAR_W)));
            Some(HBar { old_side, pane, at, track })
        })
        .collect()
}

pub(super) fn text_area(diff: &DiffState, cx: &mut Context<GitVolt>) -> AnyElement {
    let Some(data) = diff.data.clone() else {
        return message(diff, cx).into_any_element();
    };
    let mut staging = crate::forge::review::zones::range_marks(diff);
    staging.extend(crate::forge::review::zones::drag_marks(diff));
    staging.extend(crate::diff::staging::overlays(diff, cx));
    staging.extend(crate::forge::review::zones::overlays(diff, cx));
    let split = diff.split();
    let hover_row = diff
        .hover
        .and_then(|(r, _)| matches!(diff.rows.get(r).map(|x| x.kind), Some(RowKind::Hidden { .. })).then_some(r));
    super::occurrences::watch(diff, cx);
    // The word's occurrences in its side's editor's own overview ruler: the strip beside Inline's and Hunk's ruler, and
    // the right edge of Split's pane.
    let ruler_rows = (diff.view == ViewKind::Diff)
        .then(|| (diff.occurrences.word_rows(&diff.rows), split && diff.occurrences.marks().old_side));
    let p = Painter {
        occurrences: diff.occurrences.marks(),
        focused: diff.has_keys.get(),
        found: diff.found.clone(),
        found_at: diff.found_at,
        data: data.clone(),
        highlight: diff.highlight.clone(),
        view: diff.view,
        split,
        hscroll: (0., 0.),
        selection: diff.selection,
        cursor: diff.cursor,
        font: mono(),
        layout: diff.layout.clone(),
        hatch_top: diff.body.get().origin.y.as_f32() - diff.scroll,
        fold_hover: diff.hover.is_some_and(|h| h.1),
        folded: diff.folded.clone(),
        // Only File View folds; Diff View has the scopes for sticky scroll alone.
        fold_ends: if diff.view == ViewKind::File { diff.fold_ends.clone() } else { Rc::new(Vec::new()) },
        hover: hover_row,
        caret: Rc::new(Cell::new(None)),
    };
    let caret_cell = p.caret.clone();
    let sticky = super::timed("sticky", || diff.sticky_rows());
    let caret_at = diff.caret;
    // A read-only side's, while the diff has the keyboard and the editor hasn't: Monaco draws a focused editor's.
    let read_only_caret = diff.selection.filter(|_| diff.has_keys.get()).map(|s| (s.head, split.then_some(s.old_side)));
    let editor = diff.edit.as_ref().map(|e| e.focus.clone());
    let input_entity = cx.entity();
    let rows = diff.rows.clone();
    let body_cell = diff.body.clone();
    let has_zones = !diff.zones.is_empty();
    let scroll = diff.scroll;
    let (gutter, wrap, widest) = (diff.gutter(), diff.wrap, data.widest);
    let (hscroll, hbar_held) = (
        diff.hscroll,
        match diff.drag {
            Drag::Horizontal(side) => Some(side),
            _ => None,
        },
    );
    let entity = cx.entity().downgrade();
    let body = div().id("diff-body");
    let body = match diff.edit.as_ref() {
        Some(e) => edit_keys_of(body.track_focus(&e.focus), cx),
        None => body,
    };
    body.relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_hidden()
        .cursor(CursorStyle::IBeam)
        .on_mouse_down(MouseButton::Left, cx.listener(on_mouse_down))
        .on_mouse_down(MouseButton::Right, cx.listener(on_text_menu))
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(|this, e: &MouseDownEvent, window, cx| {
                // X's primary selection, at the place pressed, as Monaco's.
                if !this.tabs.get(this.active).and_then(|t| t.diff.as_ref()).is_some_and(|d| d.edit.is_some()) {
                    return;
                }
                on_mouse_down(this, e, window, cx);
                this.with_diff_quiet(|d| d.drag = Drag::None);
                if let Some(text) = crate::ui::read_primary(cx) {
                    this.paste_text(&text, cx);
                }
            }),
        )
        .on_mouse_move(cx.listener(on_mouse_move))
        .on_mouse_up(MouseButton::Left, cx.listener(selection_settled))
        .on_mouse_up_out(MouseButton::Left, cx.listener(selection_settled))
        .child(
            canvas(
                move |bounds, window, _| {
                    let body = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                    let bars = hbars(bounds, split, gutter, widest, wrap, hscroll, hbar_held, window.mouse_position());
                    let bars: Vec<_> =
                        bars.into_iter().map(|b| (b, window.insert_hitbox(b.track, HitboxBehavior::Normal))).collect();
                    (body, bars)
                },
                move |bounds, (hitbox, bars), window, cx| {
                    // Review cards are placed by the body's last width: a width that changed under them (a panel opened
                    // or closed beside, a mode's switch) draws again, so none stays as narrow as the body was.
                    if body_cell.replace(bounds).size.width != bounds.size.width && has_zones {
                        window.refresh();
                    }
                    let pane =
                        |old_side| super::state::hpane(split, gutter, widest, bounds.size.width.as_f32(), old_side);
                    let shown = |old_side| if wrap { 0. } else { hscroll.min(pane(old_side).reach()) };
                    let p = Painter { hscroll: (shown(true), shown(false)), ..p };
                    let typing = editor.as_ref().is_some_and(|f| f.is_focused(window));
                    caret_cell.set(if typing { caret_at.map(|c| (c, Some(false))) } else { read_only_caret });
                    if let Some(focus) = &editor {
                        window.handle_input(focus, ElementInputHandler::new(bounds, input_entity.clone()), cx);
                    }
                    window.with_content_mask(Some(ContentMask { bounds }), |window| {
                        if !rows.is_empty() {
                            let first = p.layout.row_at(scroll);
                            super::timed("rows", || {
                                for ix in first..rows.len() {
                                    let (top, end) = (p.layout.offsets[ix], p.layout.offsets[ix + 1]);
                                    if top - scroll >= bounds.size.height.as_f32() {
                                        break;
                                    }
                                    let b = Bounds::new(
                                        point(bounds.origin.x, bounds.origin.y + px(top - scroll)),
                                        size(bounds.size.width, px(end - top)),
                                    );
                                    match rows[ix].kind {
                                        RowKind::Hidden { count, .. } => {
                                            paint_hidden(b, ix, count, &p, &hitbox, window, cx)
                                        }
                                        RowKind::HunkHeader { .. } | RowKind::Zone { .. } => {}
                                        _ if p.split => paint_split(b, ix, &rows[ix], &p, window, cx),
                                        _ => paint_inline(b, ix, &rows[ix], &p, window, cx),
                                    }
                                }
                            });
                            let h = crate::metrics::line_h();
                            super::timed("sticky", || {
                                for (k, ix) in sticky.iter().enumerate() {
                                    let b = Bounds::new(
                                        point(bounds.origin.x, bounds.origin.y + px(k as f32 * h)),
                                        size(bounds.size.width, px(h)),
                                    );
                                    window.paint_quad(fill(b, theme::app_bg()));
                                    if p.split {
                                        paint_split(b, *ix, &rows[*ix], &p, window, cx);
                                    } else {
                                        paint_inline(b, *ix, &rows[*ix], &p, window, cx);
                                    }
                                }
                            });
                            if !sticky.is_empty() {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(bounds.origin.x, bounds.origin.y + px(sticky.len() as f32 * h)),
                                        size(bounds.size.width, px(1.)),
                                    ),
                                    theme::section_border(),
                                ));
                            }
                        }
                    });
                    if let Some((rows, old_pane)) = ruler_rows.clone() {
                        let right = if old_pane { bounds.origin.x + bounds.size.width / 2. } else { bounds.right() };
                        let strip = Bounds::new(
                            point(right - px(SCROLLBAR_W), bounds.origin.y),
                            size(px(SCROLLBAR_W), bounds.size.height),
                        );
                        super::timed("ruler", || super::occurrences::paint_ruler_marks(rows, &p.layout, strip, window));
                    }
                    for (bar, track) in &bars {
                        let held = hbar_held == Some(bar.old_side);
                        let (len, start) = bar.pane.thumb(bar.at);
                        let thumb = Bounds::new(
                            point(bounds.origin.x + px(bar.pane.left + start), bar.track.origin.y),
                            size(px(len), px(SCROLLBAR_W)),
                        );
                        // Over the bar, or holding it, the pointer is the arrow, as over the app's other scrollbars.
                        if held {
                            crate::ui::cursor::held(window, CursorStyle::Arrow);
                        } else {
                            crate::ui::cursor::over(window, CursorStyle::Arrow, track);
                        }
                        #[cfg(test)]
                        PAINTED.with_borrow_mut(|p| p.push(Painted::HThumb(bar.old_side, thumb)));
                        let colour = thumb_colour(pointer_on(thumb, window), held);
                        window.paint_quad(fill(thumb, colour));
                    }
                    let entity = entity.clone();
                    window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
                        if phase != DispatchPhase::Capture || !hitbox.should_handle_scroll(window) {
                            return;
                        }
                        cx.stop_propagation();
                        super::caret::hide_read_only_hint(cx);
                        let delta = e.delta.pixel_delta(window.line_height());
                        // Ctrl+wheel sizes the code instead, and doesn't scroll.
                        if e.modifiers.control {
                            let lines = matches!(e.delta, ScrollDelta::Lines(_));
                            entity.update(cx, |this, cx| this.code_wheel(delta.y.as_f32(), lines, cx)).ok();
                            return;
                        }
                        let (dx, dy) = (delta.x * MONACO_WHEEL, delta.y * MONACO_WHEEL);
                        // Sideways, the pane under the pointer scrolls from where it shows, and the other follows.
                        let old_side = split && e.position.x < bounds.origin.x + bounds.size.width / 2.;
                        entity
                            .update(cx, |this, cx| {
                                this.with_diff(cx, |d| {
                                    d.scroll_by(-dy.as_f32());
                                    if !d.wrap && dx != px(0.) {
                                        d.set_hscroll(old_side, d.hscroll_of(old_side) - dx.as_f32());
                                    }
                                });
                            })
                            .ok();
                    });
                },
            )
            .size_full(),
        )
        .children(staging)
        .children(super::strip::pane_strips(diff, cx))
        .into_any_element()
}

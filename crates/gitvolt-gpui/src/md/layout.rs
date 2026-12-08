//! Lays boxes out at a width, as the browser does: margins that collapse, line boxes with half-leading, the table's
//! auto layout, advances rounded to whole pixels as Chromium's are here. Each top-level block is laid out on its own,
//! when it's near the view, so a long document costs what's on screen.

use super::ast::Align;
use super::boxes::*;
use gpui::{FontId, GlyphId};

/// Chromium's `LayoutUnit`: sizes floor to a 64th of a pixel.
pub(super) fn lu(x: f32) -> f32 {
    (x * 64.).floor() / 64.
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Glyph {
    pub(super) id: GlyphId,
    pub(super) font: FontId,
    /// Its byte in the shaped text.
    pub(super) index: u32,
    pub(super) x: f32,
    pub(super) emoji: bool,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Shaped {
    pub(super) glyphs: Vec<Glyph>,
    pub(super) width: f32,
}

impl Shaped {
    pub(super) fn x_at_byte(&self, byte: usize) -> f32 {
        let i = self.glyphs.partition_point(|g| (g.index as usize) < byte);
        self.glyphs.get(i).map_or(self.width, |g| g.x)
    }

    fn glyph_at_byte(&self, byte: usize) -> usize {
        self.glyphs.partition_point(|g| (g.index as usize) < byte)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct FontM {
    pub(super) ascent: f32,
    pub(super) descent: f32,
    pub(super) gap: f32,
    pub(super) x_height: f32,
}

/// What layout needs of the text system: `view.rs` has the window's, a test a fake.
pub(super) trait Shaper {
    fn shape(&mut self, text: &str, style: &TextStyle) -> Shaped;
    fn metrics(&mut self, style: &TextStyle) -> FontM;
    /// An image's size, once it's decoded; what its box shows otherwise.
    fn image(&mut self, slot: u32) -> ImageState;
    /// A line of code, with its colours' fonts when they have any of their own.
    fn code_line(&mut self, _block: u32, _line: usize, text: &str, style: &TextStyle) -> Shaped {
        self.shape(text, style)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum ImageState {
    /// What it reserves while it loads, fails or waits: the box's room, by what it says.
    Boxed {
        w: f32,
        h: f32,
    },
    Shown {
        w: f32,
        h: f32,
    },
}

#[derive(Debug, Clone, Default)]
pub(super) struct Frag {
    pub(super) item: u32,
    /// The glyphs it shows, of its item.
    pub(super) from: u32,
    pub(super) to: u32,
    pub(super) x: f32,
    pub(super) w: f32,
    /// A box item's height and how far its top is above the baseline.
    pub(super) above: f32,
    pub(super) h: f32,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Line {
    pub(super) y: f32,
    pub(super) h: f32,
    pub(super) baseline: f32,
    pub(super) x: f32,
    w: f32,
    pub(super) frags: Vec<Frag>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct LaidInline {
    pub(super) shaped: Vec<Shaped>,
    pub(super) lines: Vec<Line>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct LaidCode {
    pub(super) lines: Vec<Shaped>,
    pub(super) line_h: f32,
    pub(super) baseline: f32,
    pub(super) width: f32,
    /// Room for its scrollbar, when it scrolls.
    pub(super) overflow: bool,
    view_w: f32,
}

#[derive(Debug, Clone, Default)]
pub(super) struct LaidRow {
    pub(super) y: f32,
    pub(super) h: f32,
    pub(super) cells: Vec<Placed>,
    /// Each cell's x and width.
    pub(super) boxes: Vec<(f32, f32)>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct LaidTable {
    pub(super) caption: Option<Box<Placed>>,
    pub(super) rows: Vec<LaidRow>,
    pub(super) width: f32,
    pub(super) top: f32,
    pub(super) overflow: bool,
    pub(super) view_w: f32,
}

#[derive(Debug, Clone, Default)]
pub(super) enum LaidKind {
    #[default]
    Empty,
    Flow(Vec<Placed>),
    Inline(LaidInline),
    Code(LaidCode),
    Table(LaidTable),
}

/// A box at a width: its size, and the margins that collapse out of it.
#[derive(Debug, Clone, Default)]
pub(super) struct Laid {
    pub(super) w: f32,
    pub(super) h: f32,
    pub(super) mt: f32,
    pub(super) mb: f32,
    pub(super) kind: LaidKind,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Placed {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) laid: Laid,
}

impl Laid {
    /// The glyphs it holds, its children's with them.
    pub(super) fn glyphs(&self) -> usize {
        match &self.kind {
            LaidKind::Empty => 0,
            LaidKind::Flow(kids) => kids.iter().map(|k| k.laid.glyphs()).sum(),
            LaidKind::Inline(l) => l.shaped.iter().map(|s| s.glyphs.len()).sum(),
            LaidKind::Code(c) => c.lines.iter().map(|s| s.glyphs.len()).sum(),
            LaidKind::Table(t) => {
                t.caption.as_ref().map_or(0, |c| c.laid.glyphs())
                    + t.rows.iter().flat_map(|r| &r.cells).map(|c| c.laid.glyphs()).sum::<usize>()
            }
        }
    }
}

/// Collapsing margins: the largest positive and the most negative.
fn collapse(a: f32, b: f32) -> f32 {
    if a >= 0. && b >= 0. {
        a.max(b)
    } else if a < 0. && b < 0. {
        a.min(b)
    } else {
        a + b
    }
}

/// Above and below the baseline, with half-leading: `FontHeight::AddLeading`'s rounding.
pub(super) fn text_box(style: &TextStyle, m: FontM) -> (f32, f32) {
    let lh = match style.line {
        LineH::Num(k) => lu(style.size * k),
        LineH::Normal => m.ascent + m.descent + m.gap,
        LineH::Zero => 0.,
    };
    let half = ((lh - (m.ascent + m.descent)) / 2.).floor();
    let above = m.ascent + half;
    (above, lh - above)
}

/// Blink's `vertical-align: super` and `sub`, from the parent's size.
fn raise(style: &TextStyle) -> f32 {
    match style.valign {
        VAlign::Base => 0.,
        VAlign::Super => (style.size * 1.2 / 3. + 1.).floor(),
        VAlign::Sub => -((style.size * 1.2 / 5. + 1.).floor()),
    }
}

struct Seg {
    /// Item, from byte, to byte in that item's own text. Pads and boxes: 0..0.
    pieces: Vec<(usize, usize, usize)>,
    width: f32,
    /// Without its trailing spaces.
    fit: f32,
    forced: bool,
}

fn item_text<'a>(item: &Item, stream: &'a str) -> &'a str {
    match item {
        Item::Text { range, .. } => &stream[range.clone()],
        _ => "",
    }
}

/// `true`: a box item's width is what the line takes, not its glyphs'.
fn box_size(item: &Item, shaped: &Shaped, s: &mut dyn Shaper, stream: &str, max_w: f32) -> Option<(f32, f32, f32)> {
    match item {
        Item::Image { slot, style } => {
            // A changed word's picture sits in half the room, beside the other side's.
            let max_w = if style.word.is_some() { (max_w * 0.5 - 4.).max(1.) } else { max_w };
            let (w, h) = match s.image(*slot) {
                ImageState::Shown { w, h } => {
                    let scale = if w > max_w && max_w > 0. { max_w / w } else { 1. };
                    (w * scale, h * scale)
                }
                ImageState::Boxed { w, h } => (w.min(max_w), h),
            };
            let m = s.metrics(style);
            // `vertical-align: middle`: its middle on the parent's baseline plus half an x-height.
            let above = h / 2. + m.x_height / 2.;
            Some((w, above, h))
        }
        Item::Kbd { range, style } => {
            let m = s.metrics(style);
            let _ = &stream[range.clone()];
            // Padding 1px 5px, a border of 1px with 2 along the bottom.
            let lh = m.ascent + m.descent + m.gap;
            Some((shaped.width + 12., 2. + m.ascent, lh + 5.))
        }
        Item::Task { style, .. } => {
            let m = s.metrics(style);
            Some((13., 13. / 2. + m.x_height / 2., 13.))
        }
        _ => None,
    }
}

/// `ib`'s lines at `width`. `nowrap`: one line, however long.
pub(super) fn layout_inline(ib: &InlineBlock, width: f32, stream: &str, s: &mut dyn Shaper) -> LaidInline {
    let (shaped, segs) = segments(ib, width, stream, s);
    place_lines(ib, width, stream, s, shaped, &segs)
}

/// Each item shaped, and the pieces of the line between one place it may break and the next.
fn segments(ib: &InlineBlock, width: f32, stream: &str, s: &mut dyn Shaper) -> (Vec<Shaped>, Vec<Seg>) {
    let n = ib.items.len();
    let mut shaped: Vec<Shaped> = Vec::with_capacity(n);
    let mut para = String::new();
    let mut at: Vec<usize> = Vec::with_capacity(n);
    for item in &ib.items {
        at.push(para.len());
        match item {
            Item::Text { range, style } => {
                let text = &stream[range.clone()];
                shaped.push(s.shape(text, style));
                para.push_str(text);
            }
            Item::Kbd { range, style } => {
                shaped.push(s.shape(&stream[range.clone()], style));
                para.push('\u{fffc}');
            }
            Item::Image { .. } | Item::Task { .. } => {
                shaped.push(Shaped::default());
                para.push('\u{fffc}');
            }
            Item::Pad { .. } => shaped.push(Shaped::default()),
            Item::Break => {
                shaped.push(Shaped::default());
                para.push('\n');
            }
        }
    }
    // The line boxes' pieces: what fits between one place a line may break and the next.
    let mut breaks: Vec<(usize, bool)> = unicode_linebreak::linebreaks(&para)
        .map(|(i, o)| (i, o == unicode_linebreak::BreakOpportunity::Mandatory))
        .collect();
    if breaks.last().map(|b| b.0) != Some(para.len()) {
        breaks.push((para.len(), true));
    }
    let bytes = para.as_bytes();
    let mut segs: Vec<Seg> = Vec::with_capacity(breaks.len());
    let mut from = 0;
    let mut i = 0;
    for &(to, forced) in &breaks {
        let mut seg = Seg {
            pieces: Vec::new(),
            width: 0.,
            fit: 0.,
            forced: forced && to > 0 && bytes.get(to - 1) == Some(&b'\n'),
        };
        while i < n {
            let start = at[i];
            let end = at.get(i + 1).copied().unwrap_or(para.len());
            match &ib.items[i] {
                Item::Pad { px, end: closes, .. } => {
                    let inside = if *closes { start <= to } else { start < to || to == para.len() };
                    if !inside {
                        break;
                    }
                    seg.pieces.push((i, 0, 0));
                    seg.width += *px;
                    seg.fit = seg.width;
                    i += 1;
                    continue;
                }
                Item::Text { .. } => {
                    if start >= to {
                        break;
                    }
                    let a = from.max(start) - start;
                    let b = to.min(end) - start;
                    let text = item_text(&ib.items[i], stream);
                    let sh = &shaped[i];
                    let w = sh.x_at_byte(b) - sh.x_at_byte(a);
                    let trimmed = text[a..b].trim_end_matches(' ');
                    let fit_w = sh.x_at_byte(a + trimmed.len()) - sh.x_at_byte(a);
                    seg.fit = if trimmed.is_empty() { seg.fit.max(seg.width) } else { seg.width + fit_w };
                    seg.width += w;
                    seg.pieces.push((i, a, b));
                    if end > to {
                        break;
                    }
                    i += 1;
                }
                Item::Break => {
                    if start >= to {
                        break;
                    }
                    i += 1;
                }
                other => {
                    if start >= to {
                        break;
                    }
                    let (w, ..) = box_size(other, &shaped[i], s, stream, width).unwrap_or((0., 0., 0.));
                    seg.pieces.push((i, 0, 0));
                    seg.width += w;
                    seg.fit = seg.width;
                    i += 1;
                }
            }
        }
        // A pad that opens right before this break belongs with what comes after it.
        segs.push(seg);
        from = to;
    }
    (shaped, segs)
}

fn place_lines(
    ib: &InlineBlock,
    width: f32,
    stream: &str,
    s: &mut dyn Shaper,
    shaped: Vec<Shaped>,
    segs: &[Seg],
) -> LaidInline {
    // Item, its bytes, x and width.
    type Placing = (usize, usize, usize, f32, f32);
    let mut lines: Vec<Vec<Placing>> = vec![Vec::new()];
    let mut x = 0.;
    let wrap = !ib.nowrap;
    for seg in segs {
        if wrap && x > 0. && x + seg.fit > width + 0.001 {
            lines.push(Vec::new());
            x = 0.;
        }
        let too_long = wrap && seg.fit > width && width > 0.;
        for &(item, a, b) in &seg.pieces {
            let it = &ib.items[item];
            match it {
                Item::Text { .. } if too_long => {
                    // `overflow-wrap: anywhere`: it breaks at a character.
                    let sh = &shaped[item];
                    let text = item_text(it, stream);
                    let mut start = a;
                    for (k, c) in text[a..b].char_indices() {
                        let pos = a + k;
                        let w = sh.x_at_byte(pos + c.len_utf8()) - sh.x_at_byte(start);
                        if x + w > width && x + (sh.x_at_byte(pos) - sh.x_at_byte(start)) > 0. {
                            let done = sh.x_at_byte(pos) - sh.x_at_byte(start);
                            if pos > start {
                                lines.last_mut().expect("a line").push((item, start, pos, x, done));
                            }
                            lines.push(Vec::new());
                            x = 0.;
                            start = pos;
                        }
                    }
                    if b > start {
                        let w = sh.x_at_byte(b) - sh.x_at_byte(start);
                        lines.last_mut().expect("a line").push((item, start, b, x, w));
                        x += w;
                    }
                }
                Item::Text { .. } => {
                    let sh = &shaped[item];
                    let w = sh.x_at_byte(b) - sh.x_at_byte(a);
                    lines.last_mut().expect("a line").push((item, a, b, x, w));
                    x += w;
                }
                Item::Pad { px, .. } => {
                    lines.last_mut().expect("a line").push((item, 0, 0, x, *px));
                    x += *px;
                }
                other => {
                    let (w, ..) = box_size(other, &shaped[item], s, stream, width).unwrap_or((0., 0., 0.));
                    lines.last_mut().expect("a line").push((item, 0, 0, x, w));
                    x += w;
                }
            }
        }
        if seg.forced {
            lines.push(Vec::new());
            x = 0.;
        }
    }
    // A forced break at the very end makes no line of its own.
    if lines.len() > 1 && lines.last().is_some_and(Vec::is_empty) {
        lines.pop();
    }
    let strut = s.metrics(&ib.strut);
    let (strut_above, strut_below) = text_box(&ib.strut, strut);
    let mut out = Vec::with_capacity(lines.len());
    let mut y = 0.;
    for list in lines {
        let (mut above, mut below) = (strut_above, strut_below);
        let mut top_aligned: f32 = 0.;
        let mut frags = Vec::with_capacity(list.len());
        let mut right: f32 = 0.;
        for (item, a, b, fx, w) in list {
            let it = &ib.items[item];
            let mut frag = Frag { item: item as u32, x: fx, w, ..Default::default() };
            match it {
                Item::Text { style, .. } => {
                    let sh = &shaped[item];
                    frag.from = sh.glyph_at_byte(a) as u32;
                    frag.to = sh.glyph_at_byte(b) as u32;
                    let (ta, tb) = text_box(style, s.metrics(style));
                    let up = raise(style);
                    above = above.max(ta + up);
                    below = below.max(tb - up);
                    // Trailing spaces hang: they don't move a centred line.
                    let text = item_text(it, stream);
                    let kept = text[a..b].trim_end_matches(' ').len();
                    if kept > 0 {
                        right = right.max(fx + sh.x_at_byte(a + kept) - sh.x_at_byte(a));
                    }
                }
                Item::Pad { .. } => right = right.max(fx + w),
                other => {
                    let (_, ab, h) = box_size(other, &shaped[item], s, stream, width).unwrap_or((0., 0., 0.));
                    frag.above = ab;
                    frag.h = h;
                    if matches!(other, Item::Image { style, .. } if style.word.is_some()) {
                        // `vertical-align: top`: it doesn't move the baseline, and makes the line as tall.
                        top_aligned = top_aligned.max(h);
                    } else {
                        above = above.max(ab);
                        below = below.max(h - ab);
                    }
                    right = right.max(fx + w);
                }
            }
            frags.push(frag);
        }
        below = below.max(top_aligned - above);
        for f in &mut frags {
            if matches!(&ib.items[f.item as usize], Item::Image { style, .. } if style.word.is_some()) {
                f.above = above;
            }
        }
        let h = above + below;
        let offset = match ib.align {
            Align::Center => ((width - right) / 2.).max(0.),
            Align::Right => (width - right).max(0.),
            _ => 0.,
        };
        out.push(Line { y, h, baseline: above, x: offset, w: right, frags });
        y += h;
    }
    LaidInline { shaped, lines: out }
}

/// The least and the most an inline block can take. The least is its widest piece a line can't break, as the lines
/// measure it: a word with the code span's padding around it, or across the items it's styled in.
pub(super) fn inline_widths(ib: &InlineBlock, stream: &str, s: &mut dyn Shaper) -> (f32, f32) {
    let wide = f32::MAX / 4.;
    let (shaped, segs) = segments(ib, wide, stream, s);
    let min = segs.iter().map(|g| g.fit).fold(0., f32::max);
    let laid = place_lines(ib, wide, stream, s, shaped, &segs);
    let max = laid.lines.iter().map(|l| l.w).fold(0., f32::max);
    if ib.nowrap { (max, max) } else { (min, max) }
}

/// A box's least and most widths, its padding and margins with it.
fn intrinsic(node: &BoxNode, stream: &str, s: &mut dyn Shaper) -> (f32, f32) {
    let extra = node.margin.left
        + node.margin.right
        + node.padding.left
        + node.padding.right
        + node.border.left
        + node.border.right;
    let (min, max) = match &node.kind {
        BoxKind::Inline(ib) => inline_widths(ib, stream, s),
        BoxKind::Flow(kids) => {
            kids.iter().map(|k| intrinsic(k, stream, s)).fold((0_f32, 0_f32), |a, b| (a.0.max(b.0), a.1.max(b.1)))
        }
        BoxKind::Details { summary, body, .. } => {
            let mut w = intrinsic(summary, stream, s);
            for k in body {
                let x = intrinsic(k, stream, s);
                w = (w.0.max(x.0), w.1.max(x.1));
            }
            w
        }
        BoxKind::Code(c) => {
            let w = c.lines.iter().map(|r| s.shape(&stream[r.clone()], &c.style).width).fold(0., f32::max);
            (w.min(100.), w)
        }
        BoxKind::Table(t) => {
            let (_, min, max) = table_columns(t, stream, s);
            (min.iter().sum::<f32>() + 1., max.iter().sum::<f32>() + 1.)
        }
        BoxKind::Columns { cols, gap, .. } => {
            let list: Vec<(f32, f32)> = cols.iter().map(|k| intrinsic(k, stream, s)).collect();
            (list.iter().map(|x| x.0).sum::<f32>() + gap, list.iter().map(|x| x.1).sum::<f32>() + gap)
        }
        _ => (0., 0.),
    };
    (min + extra, max + extra)
}

/// The most columns a table has: past it, a row's cells are left out. `colspan` multiplies a cell into up to a thousand.
const MAX_COLUMNS: usize = 1024;

/// Each column's least and most, a cell's half borders in them.
fn table_columns(t: &TableBox, stream: &str, s: &mut dyn Shaper) -> (usize, Vec<f32>, Vec<f32>) {
    let cols = t
        .rows
        .iter()
        .map(|r| r.cells.iter().map(|c| c.span as usize).sum::<usize>())
        .max()
        .unwrap_or(0)
        .min(MAX_COLUMNS);
    let (mut min, mut max) = (vec![0_f32; cols], vec![0_f32; cols]);
    // Each cell's asked once: asked again per pass, tables in tables with spans cost two to their depth.
    let mut spanning = Vec::new();
    for r in &t.rows {
        let mut at = 0;
        for c in &r.cells {
            if at >= cols {
                break;
            }
            let span = (c.span as usize).min(cols - at);
            let (a, b) = intrinsic(&c.content, stream, s);
            if span == 1 {
                let (a, b) = (if c.nowrap { b } else { a }, b);
                min[at] = min[at].max(a + 1.);
                max[at] = max[at].max(b + 1.);
            } else {
                spanning.push((at, span, a, b));
            }
            at += span;
        }
    }
    // A spanning cell's room goes to its columns evenly.
    {
        for (at, span, a, b) in spanning {
            {
                let (have_min, have_max): (f32, f32) =
                    (min[at..at + span].iter().sum(), max[at..at + span].iter().sum());
                let (add_min, add_max) =
                    ((a + 1. - have_min).max(0.) / span as f32, (b + 1. - have_max).max(0.) / span as f32);
                for k in at..at + span {
                    min[k] += add_min;
                    max[k] += add_max;
                }
            }
        }
    }
    (cols, min, max)
}

/// Whole pixels, as a table's columns are. Where every column has its widest (`fits`), each is rounded up when the room
/// holds that: rounded down, a column a fraction short of its widest cell wrapped it ("East room" under "Main hall").
/// Otherwise down, and what rounding leaves goes to the last one; but never under a column's least (`min`): a fraction
/// short of its widest word, the word broke ("Require" over "d"), so what that takes comes back from the columns over
/// theirs, the last first.
fn whole_columns(widths: &[f32], min: &[f32], room: f32, fits: bool) -> Vec<f32> {
    let up: Vec<f32> = widths.iter().map(|w| w.ceil()).collect();
    if fits && up.iter().sum::<f32>() <= room.max(widths.iter().sum::<f32>()).ceil() {
        return up;
    }
    let least = |k: usize| min.get(k).map_or(0., |m| m.ceil());
    let sum: f32 = widths.iter().sum();
    let mut rounded: Vec<f32> = widths.iter().enumerate().map(|(k, w)| w.floor().max(least(k))).collect();
    let mut left = (sum - rounded.iter().sum::<f32>()).round();
    if left >= 0. {
        if let Some(last) = rounded.last_mut() {
            *last += left;
        }
        return rounded;
    }
    for k in (0..rounded.len()).rev() {
        let give = (rounded[k] - least(k)).min(-left).max(0.);
        rounded[k] -= give;
        left += give;
        if left >= 0. {
            break;
        }
    }
    rounded
}

fn layout_table(t: &TableBox, avail: f32, stream: &str, s: &mut dyn Shaper) -> (LaidTable, f32) {
    #[cfg(test)]
    let started = std::time::Instant::now();
    let (cols, min, max) = table_columns(t, stream, s);
    #[cfg(test)]
    super::view::count_work(|w| w.columns += started.elapsed());
    let (sum_min, sum_max): (f32, f32) = (min.iter().sum(), max.iter().sum());
    let room = (avail - 1.).max(0.);
    let mut widths: Vec<f32>;
    if t.full {
        // The front matter's: keys at their width, values in the rest.
        widths = max.clone();
        if cols == 2 {
            widths[1] = (room - widths[0]).max(min[1]);
        }
    } else if sum_max <= room {
        widths = max.clone();
    } else if sum_min >= room {
        widths = min.clone();
    } else {
        let k = (room - sum_min) / (sum_max - sum_min);
        widths = min.iter().zip(&max).map(|(a, b)| a + (b - a) * k).collect();
    }
    widths = whole_columns(&widths, &min, room, t.full || sum_max <= room);
    if t.full {
        // Rounded up, the values' column could end a pixel past a room of a fraction (a split pane at 120 %), and scroll:
        // `width: 100%` never does for that. It gives the pixel back, down to its least.
        let over = widths.iter().sum::<f32>() - room.floor();
        if let (true, Some(last), Some(least)) = (over > 0., widths.last_mut(), min.last()) {
            *last = (*last - over).max(least.ceil());
        }
    }
    let total: f32 = widths.iter().sum::<f32>() + 1.;
    let mut y = 0.;
    let caption = t.caption.as_ref().map(|c| {
        let laid = layout_box(c, total.max(if t.full { avail } else { 0. }), stream, s);
        let p = Placed { x: 0., y: 0., laid };
        y = p.laid.h;
        Box::new(p)
    });
    let top = y;
    let mut rows = Vec::with_capacity(t.rows.len());
    // Half of the outer border.
    let mut ry = y + 0.5;
    for r in &t.rows {
        let mut at = 0;
        let mut x = 0.5;
        let mut cells = Vec::with_capacity(r.cells.len());
        let mut boxes = Vec::with_capacity(r.cells.len());
        let mut h: f32 = 0.;
        for c in &r.cells {
            if at >= cols {
                break;
            }
            let span = (c.span as usize).min(cols - at);
            let w: f32 = widths[at..at + span].iter().sum();
            let laid = layout_box(&c.content, (w - 1.).max(0.), stream, s);
            h = h.max(laid.h + laid.mt + laid.mb);
            cells.push(Placed { x: x + 0.5, y: 0.5 + laid.mt, laid });
            boxes.push((x, w));
            x += w;
            at += span;
        }
        let h = lu(h + 1.);
        for (p, c) in cells.iter_mut().zip(&r.cells) {
            if !c.top {
                p.y += ((h - 1. - p.laid.h - p.laid.mt - p.laid.mb) / 2.).max(0.);
            }
        }
        rows.push(LaidRow { y: ry, h, cells, boxes });
        ry += h;
    }
    let width = if t.full { total.max(avail) } else { total };
    let overflow = width > avail + 0.5;
    let h = ry + 0.5 + if overflow { 10. } else { 0. };
    (LaidTable { caption, rows, width, top, overflow, view_w: avail }, h)
}

fn layout_code(c: &CodeBox, view_w: f32, stream: &str, s: &mut dyn Shaper) -> LaidCode {
    let m = s.metrics(&c.style);
    let (above, _) = text_box(&c.style, m);
    let line_h = match c.style.line {
        LineH::Num(k) => lu(c.style.size * k),
        _ => m.ascent + m.descent,
    };
    let lines: Vec<Shaped> =
        c.lines.iter().enumerate().map(|(i, r)| s.code_line(c.index, i, &stream[r.clone()], &c.style)).collect();
    let sign_w = if c.signs { (c.style.size * 0.6).round() * 2. } else { 0. };
    let width = lines.iter().map(|l| l.width).fold(0., f32::max) + sign_w;
    LaidCode { lines, line_h, baseline: above, width, overflow: width > view_w + 0.5, view_w }
}

/// `node` at `avail`: its margins and collapsing with its first and last children.
pub(super) fn layout_box(node: &BoxNode, avail: f32, stream: &str, s: &mut dyn Shaper) -> Laid {
    let w = (avail - node.margin.left - node.margin.right).max(0.);
    let (pad_x, pad_top, pad_bottom) = (
        node.padding.left + node.padding.right + node.border.left + node.border.right,
        node.padding.top + node.border.top,
        node.padding.bottom + node.border.bottom,
    );
    let content_w = (w - pad_x).max(0.);
    let inner_x = node.padding.left + node.border.left;
    let mut laid = Laid { w, h: 0., mt: node.margin.top, mb: node.margin.bottom, kind: LaidKind::Empty };
    match &node.kind {
        BoxKind::Inline(ib) => {
            let inline = layout_inline(ib, content_w, stream, s);
            let h: f32 = inline.lines.iter().map(|l| l.h).sum();
            laid.h = h + pad_top + pad_bottom;
            laid.kind = LaidKind::Inline(inline);
        }
        BoxKind::Code(c) => {
            let code = layout_code(c, content_w, stream, s);
            let body = code.line_h * code.lines.len() as f32;
            laid.h = body + pad_top + pad_bottom + if code.overflow { 10. } else { 0. };
            laid.kind = LaidKind::Code(code);
        }
        BoxKind::Table(t) => {
            let (table, h) = layout_table(t, content_w, stream, s);
            laid.h = h + pad_top + pad_bottom;
            laid.kind = LaidKind::Table(table);
        }
        BoxKind::Rule => laid.h = 2.,
        BoxKind::Hatch => {
            laid.h = 0.;
            laid.kind = LaidKind::Empty;
        }
        BoxKind::Empty => {}
        BoxKind::Flow(kids) => flow(kids.iter(), &mut laid, node, content_w, inner_x, pad_top, pad_bottom, stream, s),
        BoxKind::Details { summary, body, open } => {
            let list: Vec<&BoxNode> =
                if *open { std::iter::once(&**summary).chain(body.iter()).collect() } else { vec![&**summary] };
            flow(list.into_iter(), &mut laid, node, content_w, inner_x, pad_top, pad_bottom, stream, s);
        }
        BoxKind::Columns { cols, gap, .. } => {
            let n = cols.len().max(1) as f32;
            let col_w = ((content_w - gap * (n - 1.)) / n).max(0.);
            let mut placed = Vec::with_capacity(cols.len());
            let mut h: f32 = 0.;
            for (i, c) in cols.iter().enumerate() {
                let l = layout_box(c, col_w, stream, s);
                h = h.max(l.h + l.mt + l.mb);
                placed.push(Placed { x: inner_x + i as f32 * (col_w + gap), y: pad_top + l.mt, laid: l });
            }
            // A side with nothing here: its placeholder fills the row, less its margin.
            for (p, c) in placed.iter_mut().zip(cols) {
                if matches!(c.kind, BoxKind::Hatch) {
                    p.laid.h = (h - c.margin.bottom).max(0.);
                }
            }
            laid.h = h + pad_top + pad_bottom;
            laid.kind = LaidKind::Flow(placed);
        }
    }
    laid
}

#[allow(clippy::too_many_arguments)]
fn flow<'a>(
    kids: impl Iterator<Item = &'a BoxNode>,
    laid: &mut Laid,
    node: &BoxNode,
    content_w: f32,
    inner_x: f32,
    pad_top: f32,
    pad_bottom: f32,
    stream: &str,
    s: &mut dyn Shaper,
) {
    let mut placed = Vec::new();
    let mut y = pad_top;
    let mut pending: Option<f32> = None;
    let mut first = true;
    for k in kids {
        let c = layout_box(k, content_w, stream, s);
        let through = c.h == 0. && !matches!(k.kind, BoxKind::Rule);
        let x = inner_x + k.margin.left;
        if through {
            // An empty box: its margins collapse through it.
            let m = collapse(c.mt, c.mb);
            pending = Some(pending.map_or(m, |p| collapse(p, m)));
            placed.push(Placed { x, y, laid: c });
            continue;
        }
        let m = pending.map_or(c.mt, |p| collapse(p, c.mt));
        if first && pad_top == 0. {
            // Its top margin goes out through ours.
            laid.mt = collapse(laid.mt, m);
        } else {
            y += m;
        }
        first = false;
        let (h, mb) = (c.h, c.mb);
        placed.push(Placed { x, y, laid: c });
        y += h;
        pending = Some(mb);
    }
    if pad_bottom == 0. && !placed.is_empty() {
        laid.mb = pending.map_or(node.margin.bottom, |p| collapse(node.margin.bottom, p));
        laid.h = y;
    } else {
        laid.h = y + pending.unwrap_or(0.) + pad_bottom;
    }
    laid.kind = LaidKind::Flow(placed);
}

// Its measuring stand-in lays out the rendered view's tests too.
#[cfg(test)]
pub(super) mod tests;

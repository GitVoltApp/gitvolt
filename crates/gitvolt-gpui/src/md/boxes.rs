//! The sanitized tree as boxes: `markdown.css`, the browser's own sheet for what it leaves to it, and what `render.tsx`
//! maps to components, as plain data. No colours (tokens, read when painting) and no shaping: this runs off the UI thread.

use super::ast::{Align, Mark, RefNode};
use super::safe::Dom;
use crate::theme;
use gpui::Hsla;
use std::collections::HashMap;
use std::ops::Range;

mod block;
mod inline;
mod special;
mod table;

/// The longest block coloured (`HIGHLIGHT_MAX_CHARS`).
pub(super) const HIGHLIGHT_MAX_CHARS: usize = 16_384;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tok {
    TextNormal,
    TextSelected,
    TextSecondary,
    Link,
    SectionBorder,
    PanelBg1,
    AppBg,
    ControlBg,
    InsBlock,
    DelBlock,
    Red,
}

impl Tok {
    pub(super) fn color(self) -> Hsla {
        match self {
            Tok::TextNormal => theme::text_normal(),
            Tok::TextSelected => theme::text_selected(),
            Tok::TextSecondary => theme::text_secondary(),
            Tok::Link => theme::link(),
            Tok::SectionBorder => theme::section_border(),
            Tok::PanelBg1 => theme::panel_bg1(),
            Tok::AppBg => theme::app_bg(),
            Tok::ControlBg => theme::control_bg(),
            Tok::InsBlock => theme::md_diff_ins_block(),
            Tok::DelBlock => theme::md_diff_del_block(),
            Tok::Red => theme::red(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Family {
    /// `--reading-font`, else the UI's.
    Reading,
    /// `--md-code-font`: the editor's in a pane, else the app's monospace.
    Code,
    /// `--font-mono`.
    Mono,
    Ui,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum LineH {
    /// A multiple of the size.
    Num(f32),
    /// The font's own.
    Normal,
    Zero,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VAlign {
    Base,
    Super,
    Sub,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct TextStyle {
    pub(super) family: Family,
    pub(super) size: f32,
    pub(super) weight: u16,
    pub(super) italic: bool,
    pub(super) color: Tok,
    pub(super) line: LineH,
    pub(super) valign: VAlign,
    /// An index into the document's links.
    pub(super) link: Option<u32>,
    pub(super) strike: bool,
    pub(super) underline: bool,
    /// Inline code's ground and its room.
    pub(super) code: bool,
    /// A rendered diff's changed words: added, or removed.
    pub(super) word: Option<bool>,
    /// An added or removed block's tint over its code's ground.
    pub(super) tint: Option<Tok>,
}

#[derive(Debug, Clone)]
pub(super) enum Item {
    Text {
        range: Range<usize>,
        style: TextStyle,
    },
    /// Inline padding; `end`: it closes what's before it.
    Pad {
        px: f32,
        end: bool,
        style: TextStyle,
    },
    Image {
        slot: u32,
        style: TextStyle,
    },
    Kbd {
        range: Range<usize>,
        style: TextStyle,
    },
    Task {
        checked: bool,
        style: TextStyle,
    },
    Break,
}

#[derive(Debug, Clone)]
pub(super) struct InlineBlock {
    pub(super) items: Vec<Item>,
    pub(super) align: Align,
    pub(super) strut: TextStyle,
    pub(super) nowrap: bool,
    /// Where its text starts and ends in the stream.
    pub(super) range: Range<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum MarkerKind {
    Disc,
    Circle,
    Square,
}

#[derive(Debug, Clone)]
pub(super) enum Marker {
    Bullet(MarkerKind),
    Number(String),
}

#[derive(Debug, Clone)]
pub(super) struct CodeBox {
    /// The document's code-block index: where its colours land.
    pub(super) index: u32,
    lang: Option<String>,
    pub(super) lines: Vec<Range<usize>>,
    /// One of ' ', '-', '+' per line.
    pub(super) marks: Option<Vec<u8>>,
    /// Per line, its changed words.
    pub(super) words: Option<Vec<Vec<(usize, usize)>>>,
    pub(super) signs: bool,
    pub(super) style: TextStyle,
    /// The Copy control's text.
    pub(super) copied: String,
    pub(super) copy_button: bool,
}

#[derive(Debug, Clone)]
pub(super) struct CellBox {
    pub(super) content: BoxNode,
    align: Align,
    pub(super) top: bool,
    pub(super) span: u32,
    pub(super) nowrap: bool,
    th: bool,
}

#[derive(Debug, Clone)]
pub(super) struct RowBox {
    pub(super) cells: Vec<CellBox>,
    pub(super) bg: Option<Tok>,
    pub(super) mark: Option<Mark>,
    pub(super) empty: bool,
}

#[derive(Debug, Clone)]
pub(super) struct TableBox {
    pub(super) caption: Option<Box<BoxNode>>,
    pub(super) rows: Vec<RowBox>,
    pub(super) full: bool,
    pub(super) bg: Option<Tok>,
}

#[derive(Debug, Clone)]
pub(super) enum BoxKind {
    Flow(Vec<BoxNode>),
    Inline(InlineBlock),
    Code(CodeBox),
    Table(TableBox),
    Rule,
    Details {
        summary: Box<BoxNode>,
        body: Vec<BoxNode>,
        open: bool,
    },
    /// A split row's (`split`) or a changed diagram's two columns.
    Columns {
        cols: Vec<BoxNode>,
        gap: f32,
        split: bool,
    },
    /// A block only the other side has: hatched.
    Hatch,
    /// A note under a mermaid block and the like: nothing to lay out but its text.
    Empty,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Edges {
    pub(super) top: f32,
    pub(super) right: f32,
    pub(super) bottom: f32,
    pub(super) left: f32,
}

impl Edges {
    pub(crate) fn new(top: f32, right: f32, bottom: f32, left: f32) -> Self {
        Self { top, right, bottom, left }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum BarAt {
    /// A block's bar, in the margin.
    Block,
    /// A list item's, left of its marker.
    Item,
}

#[derive(Debug, Clone)]
pub(super) struct BoxNode {
    pub(super) id: u32,
    pub(super) margin: Edges,
    pub(super) padding: Edges,
    pub(super) border: Edges,
    pub(super) border_tok: Tok,
    pub(super) bg: Option<Tok>,
    pub(super) radius: f32,
    pub(super) kind: BoxKind,
    pub(super) marker: Option<Marker>,
    pub(super) marker_style: Option<TextStyle>,
    /// A rendered diff's mark: the bar, and the tint unless `tinted` is off.
    pub(super) mark: Option<Mark>,
    pub(super) bar: Option<BarAt>,
    pub(super) tinted: bool,
    /// The list's indent, for an item's bar.
    pub(super) list_indent: f32,
    /// Where it starts in the stream.
    pub(super) start: usize,
}

impl BoxNode {
    fn new(id: u32, kind: BoxKind, start: usize) -> Self {
        Self {
            id,
            margin: Edges::default(),
            padding: Edges::default(),
            border: Edges::default(),
            border_tok: Tok::SectionBorder,
            bg: None,
            radius: 0.,
            kind,
            marker: None,
            marker_style: None,
            mark: None,
            bar: None,
            tinted: false,
            list_indent: 0.,
            start,
        }
    }
}

/// A link, as the views ask for its target (`links.rs`) on the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum LinkSrc {
    Href { href: String, title: Option<String>, old_side: bool },
    Ref { node: RefNode, old_side: bool },
}

#[derive(Debug, Clone)]
pub(super) struct ImageSrc {
    pub(super) src: String,
    pub(super) alt: String,
    pub(super) width: Option<f32>,
    pub(super) height: Option<f32>,
    in_link: bool,
    pub(super) video: bool,
    pub(super) old_side: bool,
    /// A changed word's picture: what it's outlined in, added or removed.
    pub(super) word: Option<bool>,
    /// A diagram's, drawn from the block's source.
    pub(super) mermaid: bool,
}

/// A ```mermaid block, in the tree as its source until it's drawn.
#[derive(Debug, Clone)]
pub(super) struct MermaidBox {
    /// The box in the tree, that takes these.
    pub(super) id: u32,
    pub(super) slot: u32,
    pub(super) source: String,
    pub(super) code: BoxNode,
    pub(super) drawn: BoxNode,
}

/// What a body is shown with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Params {
    /// `--md-font-size`: the pane's; elsewhere the reading size less 1.
    pub(super) font_px: f32,
    pub(super) line_height: f32,
    /// Its code in the editor's font: File View's and the diff's panes.
    pub(super) editor_code: bool,
}

impl Default for Params {
    fn default() -> Self {
        Self { font_px: 12., line_height: 1.55, editor_code: false }
    }
}

/// A body's boxes and what they point at.
#[derive(Debug, Default)]
pub(super) struct Built {
    pub(super) tops: Vec<BoxNode>,
    /// All its text, in document order: what a selection takes.
    pub(super) stream: String,
    pub(super) links: Vec<LinkSrc>,
    pub(super) images: Vec<ImageSrc>,
    pub(super) mermaids: Vec<MermaidBox>,
    /// A slot's or a block's id and the stream's offset an anchor goes to.
    pub(super) anchors: HashMap<String, usize>,
    /// The fenced blocks, as colouring asks for them: language, stream range.
    pub(super) codes: Vec<(String, Range<usize>)>,
    /// The suggestion blocks' boxes, in document order: their owner's Apply goes in each one's header.
    pub(super) suggestions: Vec<u32>,
    next_id: u32,
}

struct Build {
    out: Built,
    params: Params,
    /// What a suggestion replaces, when the caller knows it.
    base: Option<super::SuggestionBase>,
    /// The last split row continues into the next.
    joined_before: bool,
}

#[derive(Clone, Copy)]
struct Ctx {
    style: TextStyle,
    align: Align,
    list_depth: u32,
    pre: bool,
    pre_line: bool,
    nowrap: bool,
    old_side: bool,
    in_link: bool,
    /// Block tint for code inside an added or removed block.
    tint: Option<Tok>,
}

struct Flow {
    boxes: Vec<BoxNode>,
    run: Vec<Item>,
    /// The last thing in the run ended in a collapsible space.
    spaced: bool,
    start: usize,
}

impl Flow {
    fn new(start: usize) -> Self {
        Self { boxes: Vec::new(), run: Vec::new(), spaced: true, start }
    }
}

fn is_block(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "ul"
            | "ol"
            | "li"
            | "blockquote"
            | "pre"
            | "hr"
            | "table"
            | "details"
            | "summary"
            | "section"
            | "dl"
            | "dt"
            | "dd"
            | "caption"
            | "tr"
            | "td"
            | "th"
            | "thead"
            | "tbody"
            | "tfoot"
    )
}

impl Build {
    fn id(&mut self) -> u32 {
        self.out.next_id += 1;
        self.out.next_id
    }

    fn sep(&mut self, newlines: usize) {
        let s = &mut self.out.stream;
        if s.is_empty() {
            return;
        }
        let have = s.bytes().rev().take_while(|b| *b == b'\n').count();
        for _ in have..newlines {
            s.push('\n');
        }
    }

    fn walk(&mut self, kids: &[Dom], ctx: &Ctx, flow: &mut Flow) {
        for k in kids {
            match k {
                Dom::Text(t) => self.push_text(flow, t, ctx),
                Dom::El(el) => self.element(el, ctx, flow),
            }
        }
    }

    fn link_index(&mut self, src: LinkSrc) -> u32 {
        self.out.links.push(src);
        self.out.links.len() as u32 - 1
    }
}

fn drop_last_margin(n: &mut BoxNode) {
    if let BoxKind::Flow(kids) = &mut n.kind
        && let Some(last) = kids.last_mut()
        && last.padding.left > 0.
    {
        last.margin.bottom = 0.;
    }
}

fn root_strut(ctx: &Ctx) -> TextStyle {
    TextStyle {
        link: None,
        strike: false,
        underline: false,
        code: false,
        word: None,
        tint: None,
        valign: VAlign::Base,
        ..ctx.style
    }
}

fn dom_text(kids: &[Dom]) -> String {
    let mut s = String::new();
    for k in kids {
        match k {
            Dom::Text(t) => s.push_str(t),
            Dom::El(e) => s.push_str(&dom_text(&e.kids)),
        }
    }
    s
}

/// A line's word ranges (`start-end`, `,` between them), sorted; malformed ones dropped (`rangesOf`).
fn ranges_of(entry: &str) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = entry
        .split(',')
        .filter_map(|r| {
            let (a, b) = r.split_once('-')?;
            let (a, b): (usize, usize) = (a.parse().ok()?, b.parse().ok()?);
            (b > a).then_some((a, b))
        })
        .collect();
    out.sort();
    out
}

/// A body as written (`PlainBody`): a block a line, so a long one lays out as it's reached, and `note` under it.
pub(super) fn plain(text: &str, params: Params, note: Option<&str>) -> Built {
    let mut out = Built::default();
    let style = TextStyle {
        family: Family::Reading,
        size: params.font_px,
        weight: 400,
        italic: false,
        color: Tok::TextNormal,
        line: LineH::Num(params.line_height),
        valign: VAlign::Base,
        link: None,
        strike: false,
        underline: false,
        code: false,
        word: None,
        tint: None,
    };
    let push = |out: &mut Built, line: &str, style: TextStyle| {
        let start = out.stream.len();
        out.stream.push_str(line);
        let end = out.stream.len();
        out.stream.push('\n');
        let items = if end > start { vec![Item::Text { range: start..end, style }] } else { Vec::new() };
        out.next_id += 1;
        let ib = InlineBlock { items, align: Align::None, strut: style, nowrap: false, range: start..end };
        let mut n = BoxNode::new(out.next_id, BoxKind::Inline(ib), start);
        if end == start {
            // An empty line still takes its height.
            n.padding.bottom = (params.font_px * params.line_height * 64.).floor() / 64.;
        }
        out.tops.push(n);
    };
    for line in text.split('\n') {
        push(&mut out, line.trim_end_matches('\r'), style);
    }
    if let Some(note) = note {
        let small = TextStyle { size: 11., color: Tok::TextSecondary, ..style };
        push(&mut out, note, small);
    }
    out
}

/// The tree's boxes.
pub(super) fn build(dom: &[Dom], params: Params, base: Option<super::SuggestionBase>) -> Built {
    let mut b = Build { out: Built::default(), params, base, joined_before: false };
    let root = TextStyle {
        family: Family::Reading,
        size: params.font_px,
        weight: 400,
        italic: false,
        color: Tok::TextNormal,
        line: LineH::Num(params.line_height),
        valign: VAlign::Base,
        link: None,
        strike: false,
        underline: false,
        code: false,
        word: None,
        tint: None,
    };
    let ctx = Ctx {
        style: root,
        align: Align::None,
        list_depth: 0,
        pre: false,
        pre_line: false,
        nowrap: false,
        old_side: false,
        in_link: false,
        tint: None,
    };
    let mut tops = b.children(dom, &ctx);
    // `.md > :first-child`, `.md > :last-child`.
    if let Some(first) = tops.first_mut() {
        first.margin.top = 0.;
        // `.md > .md-split-row:first-child > .md-split-cell > :first-child`.
        if let BoxKind::Columns { cols, .. } = &mut first.kind {
            for col in cols {
                if let BoxKind::Flow(kids) = &mut col.kind
                    && let Some(k) = kids.first_mut()
                {
                    k.margin.top = 0.;
                }
            }
        }
    }
    if let Some(last) = tops.last_mut() {
        last.margin.bottom = 0.;
    }
    let _ = b.params;
    b.out.tops = tops;
    b.out
}

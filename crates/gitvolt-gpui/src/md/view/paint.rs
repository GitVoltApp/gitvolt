//! Painting the laid-out boxes glyph by glyph: text, images, code, tables, markers, the selection and the change bars.

use super::{BAR, COPY_SIZE, Drag, Focus, PaintCx, SlotState, device_snap};
use crate::diff::textmate::Span;
use crate::md::ast::Mark;
use crate::md::boxes::{
    BarAt, BoxKind, BoxNode, CodeBox, ImageSrc, InlineBlock, Item, Marker, MarkerKind, TableBox, TextStyle, Tok, VAlign,
};
use crate::md::layout::{Frag, Laid, LaidCode, LaidInline, LaidKind, LaidTable, Shaped};
use crate::md::links::LinkTarget;
use crate::theme;
use crate::ui::scrollbar;
use gpui::Edges;
use gpui::*;

fn q(window: &mut Window, x: f32, y: f32, w: f32, h: f32, color: Hsla) {
    window.paint_quad(fill(Bounds::new(point(px(x), px(y)), size(px(w), px(h))), color));
}

pub(super) fn rq(window: &mut Window, x: f32, y: f32, w: f32, h: f32, r: f32, color: Hsla) {
    window.paint_quad(fill(Bounds::new(point(px(x), px(y)), size(px(w), px(h))), color).corner_radii(px(r)));
}

fn border_box(window: &mut Window, x: f32, y: f32, w: f32, h: f32, r: f32, bg: Hsla, border: Hsla, style: BorderStyle) {
    window.paint_quad(PaintQuad {
        bounds: Bounds::new(point(px(x), px(y)), size(px(w), px(h))),
        corner_radii: Corners::all(px(r)),
        background: bg.into(),
        border_widths: Edges::all(px(1.)),
        border_color: border,
        border_style: style,
    });
}

fn paint_small_text(
    text: &str,
    x: f32,
    baseline: f32,
    color: Hsla,
    size_px: f32,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    let font = window.text_style().font();
    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(text.to_string().into(), px(size_px), &[run], None);
    let id = window.text_system().resolve_font(&font);
    let asc = window.text_system().ascent(id, px(size_px));
    line.paint(point(px(x), px(baseline) - asc), px(size_px * 1.3), TextAlign::Left, None, window, cx).ok();
    line.width.as_f32()
}

fn paint_shaped(
    sh: &Shaped,
    from: usize,
    to: usize,
    x: f32,
    baseline: f32,
    size_px: f32,
    color: &mut dyn FnMut(usize) -> Hsla,
    window: &mut Window,
    cx: &mut App,
) {
    let base = sh.glyphs.get(from).map_or(0., |g| g.x);
    // On the screen's pixels, as Skia draws a glyph: whole logical pixels at a scale of 125 % are steps of 1.25, and a
    // word's letters came out unevenly spaced, a bold one's touching ("tit le").
    let snap = device_snap(window.scale_factor());
    let y = snap(baseline);
    let size_px = px(size_px);
    let mask = window.content_mask().bounds;
    let (left, right) = (mask.origin.x.as_f32() - 40., (mask.origin.x + mask.size.width).as_f32() + 40.);
    for g in &sh.glyphs[from..to] {
        let gx = snap(x + g.x - base);
        if gx < left {
            continue;
        }
        if gx > right {
            break;
        }
        let origin = point(px(gx), px(y));
        if g.emoji {
            window.paint_emoji(origin, g.font, g.id, size_px).ok();
        } else {
            window.paint_glyph(origin, g.font, g.id, size_px, color(g.index as usize)).ok();
        }
    }
    let _ = cx;
}

fn sel_bg() -> Hsla {
    theme::selection_bg()
}

impl PaintCx<'_> {
    /// A code block's or a table's sideways thumb is being dragged.
    fn bar_held(&self, id: u32) -> bool {
        matches!(self.st.drag, Drag::Bar { id: held, .. } if held == id)
    }

    fn target(&self, link: u32) -> Option<&LinkTarget> {
        self.d.targets.get(link as usize).filter(|t| **t != LinkTarget::Inert)
    }

    fn text_color(&self, style: &TextStyle) -> Hsla {
        if style.link.is_some_and(|l| self.target(l).is_some()) { theme::link() } else { style.color.color() }
    }

    fn paint_inline(
        &self,
        node: &BoxNode,
        ib: &InlineBlock,
        l: &LaidInline,
        ox: f32,
        oy: f32,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (x0, y0) = (ox + node.padding.left + node.border.left, oy + node.padding.top + node.border.top);
        for line in &l.lines {
            let top = y0 + line.y;
            if top + line.h < self.band.0 || top > self.band.1 {
                continue;
            }
            #[cfg(test)]
            super::count_work(|w| w.painted += 1);
            let lx = x0 + line.x;
            let base = top + line.baseline;
            // Grounds first: inline code's and a changed word's, then the selection, then the text.
            for (k, f) in line.frags.iter().enumerate() {
                let it = &ib.items[f.item as usize];
                let (Item::Text { style, .. } | Item::Pad { style, .. }) = it else { continue };
                if style.code || style.word.is_some() {
                    let m = code_metrics(style, l, f);
                    let (asc, desc, pad) = m;
                    let next_same = line.frags.get(k + 1).is_some_and(|n| matches!(&ib.items[n.item as usize], Item::Text { style: s, .. } | Item::Pad { style: s, .. } if s.code == style.code && s.word == style.word));
                    let prev_same = k > 0
                        && matches!(&ib.items[line.frags[k - 1].item as usize], Item::Text { style: s, .. } | Item::Pad { style: s, .. } if s.code == style.code && s.word == style.word);
                    let radii = Corners {
                        top_left: if prev_same { px(0.) } else { px(if style.code { 4. } else { 2. }) },
                        bottom_left: if prev_same { px(0.) } else { px(if style.code { 4. } else { 2. }) },
                        top_right: if next_same { px(0.) } else { px(if style.code { 4. } else { 2. }) },
                        bottom_right: if next_same { px(0.) } else { px(if style.code { 4. } else { 2. }) },
                    };
                    let b = Bounds::new(
                        point(px(lx + f.x), px(base - asc - pad)),
                        size(px(f.w.max(0.)), px(asc + desc + 2. * pad)),
                    );
                    if style.code {
                        window.paint_quad(fill(b, Tok::AppBg.color()).corner_radii(radii));
                        if let Some(t) = style.tint {
                            window.paint_quad(fill(b, t.color()).corner_radii(radii));
                        }
                    }
                    if let Some(ins) = style.word {
                        let tint = if ins { theme::md_diff_ins_text() } else { theme::md_diff_del_text() };
                        window.paint_quad(fill(b, tint).corner_radii(radii));
                    }
                }
            }
            if let Some((a, b)) = self.selection {
                for f in &line.frags {
                    let it = &ib.items[f.item as usize];
                    let range = match it {
                        Item::Text { range, .. } | Item::Kbd { range, .. } => range,
                        _ => continue,
                    };
                    let sh = &l.shaped[f.item as usize];
                    let at = |g: u32| {
                        sh.glyphs.get(g as usize).map_or(range.end - range.start, |x| x.index as usize) + range.start
                    };
                    let (fa, fb) = (at(f.from), at(f.to));
                    if fb <= a || fa >= b || fa >= fb {
                        continue;
                    }
                    let base_x = sh.glyphs.get(f.from as usize).map_or(0., |g| g.x);
                    let (ra, rb) = (a.max(fa), b.min(fb));
                    let sa = sh.x_at_byte(ra - range.start) - base_x;
                    let sb = sh.x_at_byte(rb - range.start) - base_x;
                    // A selection running on past this line shows its end.
                    let extra = if b > fb && f.item as usize + 1 >= ib.items.len() { 4. } else { 0. };
                    q(window, lx + f.x + sa, top, sb - sa + extra, line.h, sel_bg());
                }
            }
            for f in &line.frags {
                let it = &ib.items[f.item as usize];
                match it {
                    Item::Text { style, .. } => {
                        let sh = &l.shaped[f.item as usize];
                        let color = self.text_color(style);
                        let up = match style.valign {
                            VAlign::Base => 0.,
                            VAlign::Super => (style.size * 1.2 / 3. + 1.).floor(),
                            VAlign::Sub => -((style.size * 1.2 / 5. + 1.).floor()),
                        };
                        let by = base - up;
                        paint_shaped(
                            sh,
                            f.from as usize,
                            f.to as usize,
                            lx + f.x,
                            by,
                            style.size,
                            &mut |_| color,
                            window,
                            cx,
                        );
                        let hovered = style.link.is_some()
                            && style.link == self.st.hover_link
                            && self.target(style.link.unwrap_or(0)).is_some();
                        if style.strike {
                            q(
                                window,
                                lx + f.x,
                                by.round() - (style.size * 0.29).round(),
                                f.w,
                                (style.size / 13.).max(1.).round(),
                                color,
                            );
                        }
                        if style.underline || hovered {
                            q(
                                window,
                                lx + f.x,
                                by.round() + (style.size * 0.12).round().max(1.),
                                f.w,
                                (style.size / 13.).max(1.).round(),
                                color,
                            );
                        }
                        if let (Some(Focus::Link(fl)), Some(sl)) = (self.st.focused, style.link)
                            && fl == sl
                        {
                            let fm = (style.size * 1.1).round();
                            window.paint_quad(PaintQuad {
                                bounds: Bounds::new(
                                    point(px(lx + f.x - 2.), px(by - fm - 1.)),
                                    size(px(f.w + 4.), px(fm + 6.)),
                                ),
                                corner_radii: Corners::all(px(2.)),
                                background: gpui::transparent_black().into(),
                                border_widths: Edges::all(px(1.)),
                                border_color: theme::focus_outline(),
                                border_style: BorderStyle::Solid,
                            });
                        }
                    }
                    Item::Kbd { style, .. } => {
                        let (bx, by) = (lx + f.x, base - f.above);
                        rq(window, bx, by, f.w, f.h, 4., theme::section_border());
                        window.paint_quad(
                            fill(
                                Bounds::new(point(px(bx + 1.), px(by + 1.)), size(px(f.w - 2.), px(f.h - 3.))),
                                theme::panel_bg1(),
                            )
                            .corner_radii(px(3.)),
                        );
                        let color = style.color.color();
                        let sh = &l.shaped[f.item as usize];
                        paint_shaped(sh, 0, sh.glyphs.len(), bx + 6., base, style.size, &mut |_| color, window, cx);
                    }
                    Item::Task { checked, .. } => paint_task(lx + f.x, base - f.above, *checked, window, cx),
                    Item::Image { slot, style } => {
                        self.paint_image(*slot, style, lx + f.x, base - f.above, f.w, f.h, window, cx)
                    }
                    _ => {}
                }
            }
        }
    }

    fn paint_image(
        &self,
        slot: u32,
        style: &TextStyle,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(s) = self.d.slots.get(slot as usize) else { return };
        let _ = style;
        let dashed = |window: &mut Window, bg: Hsla| {
            border_box(window, x, y, w, h, 4., bg, theme::section_border(), BorderStyle::Dashed)
        };
        match &s.state {
            SlotState::Shown { image, thumb, .. } => {
                let b = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
                crate::bordered::paint(window, b, b, thumb.as_ref().unwrap_or(image).clone());
                if let Some(ins) = s.src.word {
                    // An outline: outside the picture.
                    window.paint_quad(PaintQuad {
                        bounds: b.dilate(px(2.)),
                        corner_radii: Corners::default(),
                        background: gpui::transparent_black().into(),
                        border_widths: Edges::all(px(2.)),
                        border_color: if ins { theme::status_added() } else { theme::status_deleted() },
                        border_style: BorderStyle::Solid,
                    });
                }
                if self.st.focused == Some(Focus::Image(slot)) {
                    window.paint_quad(PaintQuad {
                        bounds: b.dilate(px(4.)),
                        corner_radii: Corners::default(),
                        background: gpui::transparent_black().into(),
                        border_widths: Edges::all(px(2.)),
                        border_color: theme::blue(),
                        border_style: BorderStyle::Solid,
                    });
                }
            }
            SlotState::Video { sized: true, .. } => {
                // Under the player, which is laid over it: `.md-video-el`'s background.
                q(window, x, y, w, h, theme::app_bg());
            }
            SlotState::Loading | SlotState::Video { .. } => {
                dashed(window, theme::panel_bg1());
                if s.src.video {
                    let name = video_name(&s.src);
                    let cy = y + h / 2.;
                    let tw = paint_small_text("", 0., 0., theme::text_secondary(), 11., window, cx);
                    let _ = tw;
                    window
                        .paint_svg(
                            Bounds::new(point(px(x + 9.), px(cy - 7.)), size(px(14.), px(14.))),
                            "icons/play.svg".into(),
                            None,
                            TransformationMatrix::unit(),
                            theme::text_secondary(),
                            cx,
                        )
                        .ok();
                    paint_small_text(&name, x + 29., cy + 4., theme::text_secondary(), 11., window, cx);
                }
            }
            SlotState::Ask { host } => {
                dashed(window, gpui::transparent_black());
                let what = if s.src.video { "video" } else { "image" };
                let base = y + (h + 8.) / 2.;
                let mut bx = x + 9.;
                if !s.src.alt.is_empty() {
                    let tw = paint_small_text(&s.src.alt, bx, base, theme::text_secondary(), 11., window, cx);
                    bx += tw + 6.;
                }
                let label = format!("Load {what} from {host}");
                let bh = h - 10.;
                let run_w = {
                    let font = window.text_style().font();
                    let run = TextRun {
                        len: label.len(),
                        font,
                        color: theme::text_normal(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    window.text_system().shape_line(label.clone().into(), px(11.), &[run], None).width.as_f32()
                };
                let hovered = self.st.hover_load == Some(slot);
                border_box(
                    window,
                    bx,
                    y + 5.,
                    run_w + 18.,
                    bh,
                    4.,
                    if hovered { theme::control_hover_bg() } else { theme::control_bg() },
                    theme::section_border(),
                    BorderStyle::Solid,
                );
                paint_small_text(&label, bx + 9., base, theme::text_normal(), 11., window, cx);
                if self.st.focused == Some(Focus::Image(slot)) {
                    // The Load button's `:focus-visible`: 2 px, a pixel off it.
                    window.paint_quad(PaintQuad {
                        bounds: Bounds::new(point(px(bx), px(y + 5.)), size(px(run_w + 18.), px(bh))).dilate(px(3.)),
                        corner_radii: Corners::all(px(7.)),
                        background: gpui::transparent_black().into(),
                        border_widths: Edges::all(px(2.)),
                        border_color: theme::focus_outline(),
                        border_style: BorderStyle::Solid,
                    });
                }
            }
            SlotState::Broken { why } if s.src.mermaid => {
                paint_small_text(
                    &format!("Couldn't draw the diagram: {why}"),
                    x,
                    y + 13.,
                    theme::red(),
                    11.,
                    window,
                    cx,
                );
            }
            SlotState::Broken { .. } => {
                dashed(window, gpui::transparent_black());
                window
                    .paint_svg(
                        Bounds::new(point(px(x + 9.), px(y + (h - 14.) / 2.)), size(px(14.), px(14.))),
                        "icons/image-off.svg".into(),
                        None,
                        TransformationMatrix::unit(),
                        theme::text_secondary(),
                        cx,
                    )
                    .ok();
                if !s.src.alt.is_empty() {
                    paint_small_text(&s.src.alt, x + 29., y + h / 2. + 4., theme::text_secondary(), 11., window, cx);
                }
            }
            // What can be done with it is laid over it.
            SlotState::Unplayable { .. } => dashed(window, gpui::transparent_black()),
        }
    }

    fn paint_code(
        &self,
        node: &BoxNode,
        c: &CodeBox,
        l: &LaidCode,
        ox: f32,
        oy: f32,
        w: f32,
        h: f32,
        window: &mut Window,
        cx: &mut App,
    ) {
        let scroll = self.st.hscroll.get(&node.id).copied().unwrap_or(0.).clamp(0., (l.width + 20. - w).max(0.));
        let (ix, iy) = (ox + node.padding.left, oy + node.padding.top);
        let colours = self.d.colours.get(c.index as usize).and_then(Option::as_ref);
        let clip = Bounds::new(point(px(ox), px(oy)), size(px(w), px(h)));
        let hl = window.content_mask().bounds.intersect(&clip);
        let default = if colours.is_some() { self.editor_fg } else { c.style.color.color() };
        window.with_content_mask(Some(ContentMask { bounds: hl }), |window| {
            for (i, sh) in l.lines.iter().enumerate() {
                let y = iy + i as f32 * l.line_h;
                if y + l.line_h < self.band.0 || y > self.band.1 {
                    continue;
                }
                #[cfg(test)]
                super::count_work(|w| w.painted += 1);
                let mark = c.marks.as_ref().and_then(|m| m.get(i)).copied().unwrap_or(b' ');
                let tx = ix - scroll;
                if mark == b'+' {
                    q(window, ox, y, w.max(l.width + 20.), l.line_h, theme::md_diff_ins_block());
                } else if mark == b'-' {
                    q(window, ox, y, w.max(l.width + 20.), l.line_h, theme::md_diff_del_block());
                }
                let sign_w = if c.signs { (c.style.size * 0.6).round() * 2. } else { 0. };
                let text_x = tx + sign_w;
                if let Some(ranges) = c.words.as_ref().and_then(|w| w.get(i)).filter(|_| mark != b' ') {
                    let line_text = &self.d.built.stream[c.lines[i].clone()];
                    let tint = if mark == b'+' { theme::md_diff_ins_text() } else { theme::md_diff_del_text() };
                    for &(a, b) in ranges {
                        // Ranges are in UTF-16 units there, and a line's mostly ASCII here.
                        let (ba, bb) = (utf16_to_byte(line_text, a), utf16_to_byte(line_text, b));
                        rq(
                            window,
                            text_x + sh.x_at_byte(ba),
                            y,
                            sh.x_at_byte(bb) - sh.x_at_byte(ba),
                            l.line_h,
                            2.,
                            tint,
                        );
                    }
                }
                if let Some((a, b)) = self.selection {
                    let r = &c.lines[i];
                    if r.end >= a && r.start < b {
                        let (ra, rb) = (a.max(r.start), b.min(r.end));
                        let (sa, sb) = (sh.x_at_byte(ra - r.start), sh.x_at_byte(rb - r.start));
                        let extra = if b > r.end { 6. } else { 0. };
                        q(window, text_x + sa, y, sb - sa + extra, l.line_h, sel_bg());
                    }
                }
                if c.signs {
                    let sign = match mark {
                        b'+' => "+",
                        b'-' => "-",
                        _ => "",
                    };
                    if !sign.is_empty() {
                        paint_small_text(sign, tx, y + l.baseline, theme::text_secondary(), c.style.size, window, cx);
                    }
                }
                let spans: &[Span] = colours.and_then(|p| p.get(i)).map_or(&[], Vec::as_slice);
                let mut at = 0;
                let mut color = |byte: usize| -> Hsla {
                    while at < spans.len() && (spans[at].end as usize) <= byte {
                        at += 1;
                    }
                    match spans.get(at) {
                        Some(s) if (s.start as usize) <= byte => theme::c(s.color),
                        _ => default,
                    }
                };
                paint_shaped(sh, 0, sh.glyphs.len(), text_x, y + l.baseline, c.style.size, &mut color, window, cx);
            }
        });
        if l.overflow {
            let by = oy + h - BAR;
            paint_hbar(ox, by, w, l.width + 20., scroll, self.bar_held(node.id), window);
        }
        // Copy, over the block, on hover or with the keyboard on it.
        let hovered = self.st.hover_code == Some(c.index);
        let focused = self.st.focused == Some(Focus::Copy(c.index));
        if c.copy_button && (hovered || focused) {
            let (bx, by) = (ox + w - 4. - COPY_SIZE, oy + 4.);
            let over = self.st.hover_copy == Some(c.index);
            border_box(
                window,
                bx,
                by,
                COPY_SIZE,
                COPY_SIZE,
                4.,
                if over { theme::control_hover_bg() } else { theme::control_bg() },
                if focused { theme::focus_outline() } else { theme::section_border() },
                BorderStyle::Solid,
            );
            window
                .paint_svg(
                    Bounds::new(point(px(bx + 4.), px(by + 4.)), size(px(12.), px(12.))),
                    "icons/copy.svg".into(),
                    None,
                    TransformationMatrix::unit(),
                    if over { theme::text_normal() } else { theme::text_secondary() },
                    cx,
                )
                .ok();
        }
    }

    fn paint_table(
        &self,
        node: &BoxNode,
        t: &TableBox,
        l: &LaidTable,
        ox: f32,
        oy: f32,
        w: f32,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (ix, iy) = (ox + node.padding.left + node.border.left, oy + node.padding.top + node.border.top);
        if let (Some(cap), Some(p)) = (t.caption.as_deref(), l.caption.as_deref()) {
            self.paint_node(cap, &p.laid, ix + p.x, iy + p.y, window, cx);
        }
        let scroll = self.st.hscroll.get(&node.id).copied().unwrap_or(0.).clamp(0., (l.width - l.view_w).max(0.));
        let clip = Bounds::new(point(px(ix), px(iy)), size(px(l.view_w.max(1.)), px(1e6)));
        let mask = window.content_mask().bounds.intersect(&clip);
        window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
            let tx = ix - scroll;
            let (table_top, table_bottom) = (iy + l.top, iy + l.rows.last().map_or(l.top, |r| r.y + r.h));
            if let Some(bg) = t.bg {
                q(window, tx, table_top, l.width, table_bottom - table_top + 0.5, bg.color());
            }
            for (rb, row) in t.rows.iter().zip(&l.rows) {
                let ry = iy + row.y;
                if ry + row.h < self.band.0 || ry > self.band.1 {
                    continue;
                }
                #[cfg(test)]
                super::count_work(|w| w.painted += 1);
                let row_x = tx + 0.5;
                let row_w = l.width - 1.;
                // An added or removed row's tint takes the zebra's place.
                if let Some(bg) = rb.bg.filter(|_| !matches!(rb.mark, Some(Mark::Added | Mark::Removed))) {
                    q(window, row_x, ry, row_w, row.h, bg.color());
                }
                if let Some(m) = rb.mark {
                    match m {
                        Mark::Added => q(window, row_x, ry, row_w, row.h, theme::md_diff_ins_block()),
                        Mark::Removed => q(window, row_x, ry, row_w, row.h, theme::md_diff_del_block()),
                        Mark::Changed => {}
                    }
                }
                if rb.empty {
                    let area = Bounds::new(point(px(row_x), px(ry)), size(px(row_w), px(row.h)));
                    crate::ui::paint_hatch(area, point(px(ox), px(oy)), window);
                }
                let first_row = std::ptr::eq(row, &l.rows[0]);
                let color = theme::section_border();
                // Collapsed: each line once, its colour has an alpha. Chromium's snap to whole device pixels, a 1 px
                // border a whole device pixel thick: snapped in logical pixels, at 120 % a line could fall between two
                // device pixels at some scroll positions and fade out.
                let scale = window.scale_factor();
                let snap = |v: f32| (v * scale).round() / scale;
                let hair = scale.floor().max(1.) / scale;
                let (line_top, line_bottom) = (snap(ry - 0.5), snap(ry + row.h - 0.5));
                for (k, ((cell, placed), (cx_, cw))) in rb.cells.iter().zip(&row.cells).zip(&row.boxes).enumerate() {
                    self.paint_node(&cell.content, &placed.laid, tx + placed.x, ry + placed.y, window, cx);
                    let (bx, right) = (snap(tx + cx_ - 0.5), snap(tx + cx_ + cw - 0.5));
                    if first_row {
                        q(window, bx, line_top, right - bx + hair, hair, color);
                    }
                    q(window, bx, line_bottom, right - bx + hair, hair, color);
                    let (from, to) = (line_top + hair, line_bottom);
                    if k == 0 {
                        q(window, bx, from, hair, to - from, color);
                    }
                    q(window, right, from, hair, to - from, color);
                }
                if let Some(m) = rb.mark {
                    let c = mark_color(m);
                    q(window, row_x, ry, 3., row.h, c);
                }
            }
        });
        if l.overflow {
            paint_hbar(
                ix,
                oy + node.padding.top + l.rows.last().map_or(0., |r| r.y + r.h) + 0.5,
                l.view_w.min(w),
                l.width,
                scroll,
                self.bar_held(node.id),
                window,
            );
        }
    }

    fn paint_marker(&self, node: &BoxNode, laid: &Laid, ox: f32, oy: f32, window: &mut Window, cx: &mut App) {
        let (Some(marker), Some(style)) = (&node.marker, &node.marker_style) else { return };
        let Some(base) = first_baseline(node, laid) else { return };
        let y = (oy + base).round();
        let color = style.color.color();
        match marker {
            Marker::Bullet(kind) => {
                // Blink's bullet: a third of the ascent and a pixel across, two thirds of the ascent and two more from the text.
                let ascent = (style.size * 14. / 13.).round();
                let d = ((ascent * 2. / 3. + 1.) / 2.).floor();
                let (x, top) = ((ox - (ascent * 2. / 3.).floor() - d - 2.).round(), y - (ascent / 2.).round());
                match kind {
                    MarkerKind::Disc => rq(window, x, top, d, d, d / 2., color),
                    MarkerKind::Circle => window.paint_quad(PaintQuad {
                        bounds: Bounds::new(point(px(x), px(top)), size(px(d), px(d))),
                        corner_radii: Corners::all(px(d / 2.)),
                        background: gpui::transparent_black().into(),
                        border_widths: Edges::all(px(1.)),
                        border_color: color,
                        border_style: BorderStyle::Solid,
                    }),
                    MarkerKind::Square => q(window, x, top, d, d, color),
                }
            }
            Marker::Number(text) => {
                let font = window.text_style().font();
                let run = TextRun {
                    len: text.len(),
                    font: font.clone(),
                    color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window.text_system().shape_line(text.clone().into(), px(style.size), &[run], None);
                let id = window.text_system().resolve_font(&font);
                let asc = window.text_system().ascent(id, px(style.size));
                let (mut w, mut prev) = (0., 0.);
                for g in line.runs.iter().flat_map(|r| &r.glyphs) {
                    w += (g.position.x.as_f32() - prev).round();
                    prev = g.position.x.as_f32();
                }
                w += (line.width.as_f32() - prev).round();
                line.paint(
                    point(px((ox - w).round()), px(y) - asc),
                    px(style.size * 1.3),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .ok();
            }
        }
    }

    pub(super) fn paint_node(&self, node: &BoxNode, laid: &Laid, ox: f32, oy: f32, window: &mut Window, cx: &mut App) {
        let (w, h) = (laid.w, laid.h);
        if oy > self.band.1 || oy + h < self.band.0 {
            return;
        }
        if let Some(bg) = node.bg {
            if node.radius > 0. {
                rq(window, ox, oy, w, h, node.radius, bg.color());
            } else if matches!(node.kind, BoxKind::Rule) {
                q(window, ox, oy, w, 2., bg.color());
            } else {
                q(window, ox, oy, w, h, bg.color());
            }
        }
        if node.tinted
            && let Some(m) = node.mark
        {
            let tint = if m == Mark::Added { theme::md_diff_ins_block() } else { theme::md_diff_del_block() };
            q(window, ox, oy, w, h, tint);
        }
        if let (Some(bar), Some(m)) = (node.bar, node.mark) {
            let x = match bar {
                BarAt::Block => ox - 12.,
                BarAt::Item => ox - node.list_indent - 12.,
            };
            rq(window, x, oy, 3., h, 2., mark_color(m));
        }
        let border = node.border_tok.color();
        if node.border.top > 0. && node.border.left > 0. && node.border.right > 0. && node.border.bottom > 0. {
            border_box(window, ox, oy, w, h, node.radius, gpui::transparent_black(), border, BorderStyle::Solid);
        } else {
            if node.border.bottom > 0. {
                q(window, ox, oy + h - node.border.bottom, w, node.border.bottom, border);
            }
            if node.border.top > 0. {
                q(window, ox, oy, w, node.border.top, border);
            }
            if node.border.left > 0. {
                q(window, ox, oy, node.border.left, h, border);
            }
        }
        self.paint_marker(node, laid, ox, oy, window, cx);
        match (&node.kind, &laid.kind) {
            (BoxKind::Inline(ib), LaidKind::Inline(l)) => self.paint_inline(node, ib, l, ox, oy, window, cx),
            (BoxKind::Flow(kids), LaidKind::Flow(p)) => {
                for (k, pl) in kids.iter().zip(p) {
                    self.paint_node(k, &pl.laid, ox + pl.x, oy + pl.y, window, cx);
                }
            }
            (BoxKind::Columns { cols, gap, .. }, LaidKind::Flow(p)) => {
                for (i, (k, pl)) in cols.iter().zip(p).enumerate() {
                    self.paint_node(k, &pl.laid, ox + pl.x, oy + pl.y, window, cx);
                    // A changed diagram's two sides have their frames; a split row's old cell is on the left.
                    if *gap == 8. {
                        let c = if i == 0 { theme::status_deleted() } else { theme::status_added() };
                        window.paint_quad(PaintQuad {
                            bounds: Bounds::new(
                                point(px(ox + pl.x), px(oy + pl.y)),
                                size(px(pl.laid.w), px(pl.laid.h)),
                            ),
                            corner_radii: Corners::all(px(6.)),
                            background: gpui::transparent_black().into(),
                            border_widths: Edges::all(px(2.)),
                            border_color: c,
                            border_style: BorderStyle::Solid,
                        });
                    }
                }
                // A split row draws no bar of its own (`.md-split-row` has none): its blocks, items and table rows
                // carry theirs, so a changed table showed two, its rows' and the row's.
            }
            (BoxKind::Details { summary, body, open }, LaidKind::Flow(p)) => {
                let list: Vec<&BoxNode> =
                    if *open { std::iter::once(&**summary).chain(body.iter()).collect() } else { vec![&**summary] };
                for (k, pl) in list.into_iter().zip(p) {
                    self.paint_node(k, &pl.laid, ox + pl.x, oy + pl.y, window, cx);
                }
                if let (Some(pl), Some(style)) = (p.first(), inline_style(summary)) {
                    paint_triangle(
                        ox,
                        oy + pl.y,
                        first_baseline(summary, &pl.laid).unwrap_or(0.),
                        style.size,
                        *open,
                        style.color.color(),
                        window,
                    );
                }
                if self.st.focused == Some(Focus::Summary(node.id))
                    && let Some(pl) = p.first()
                {
                    window.paint_quad(PaintQuad {
                        bounds: Bounds::new(point(px(ox), px(oy + pl.y)), size(px(w), px(pl.laid.h))),
                        corner_radii: Corners::all(px(2.)),
                        background: gpui::transparent_black().into(),
                        border_widths: Edges::all(px(1.)),
                        border_color: theme::focus_outline(),
                        border_style: BorderStyle::Solid,
                    });
                }
            }
            (BoxKind::Code(c), LaidKind::Code(l)) => self.paint_code(node, c, l, ox, oy, w, h, window, cx),
            (BoxKind::Table(t), LaidKind::Table(l)) => self.paint_table(node, t, l, ox, oy, w, window, cx),
            (BoxKind::Hatch, _) => {
                crate::ui::paint_hatch(
                    Bounds::new(point(px(ox), px(oy)), size(px(w), px(h.max(1.)))),
                    point(px(ox), px(oy)),
                    window,
                );
            }
            _ => {}
        }
    }
}

fn mark_color(m: Mark) -> Hsla {
    match m {
        Mark::Added => theme::status_added(),
        Mark::Removed => theme::status_deleted(),
        Mark::Changed => theme::status_modified(),
    }
}

/// A character range from JavaScript: UTF-16 units to this line's bytes.
fn utf16_to_byte(line: &str, units: usize) -> usize {
    let mut n = 0;
    for (i, c) in line.char_indices() {
        if n >= units {
            return i;
        }
        n += c.len_utf16();
    }
    line.len()
}

fn video_name(src: &ImageSrc) -> String {
    let path = src.src.split(['?', '#']).next().unwrap_or("");
    let name = path.rsplit('/').next().unwrap_or("");
    if name.is_empty() { "Video".to_string() } else { name.to_string() }
}

/// Inline code's ascent, descent and vertical padding: a font of its own, on the line's baseline.
fn code_metrics(style: &TextStyle, _l: &LaidInline, _f: &Frag) -> (f32, f32, f32) {
    let (asc, desc) = ((style.size * 1.02).round(), (style.size * 0.3).round());
    (asc, desc, if style.code { 0.15 * style.size } else { 0. })
}

fn inline_style(node: &BoxNode) -> Option<&TextStyle> {
    if let BoxKind::Inline(ib) = &node.kind { Some(&ib.strut) } else { None }
}

/// The first line's baseline in a box.
fn first_baseline(node: &BoxNode, laid: &Laid) -> Option<f32> {
    let pad = node.padding.top + node.border.top;
    match (&node.kind, &laid.kind) {
        (BoxKind::Inline(_), LaidKind::Inline(l)) => l.lines.first().map(|line| pad + line.y + line.baseline),
        (BoxKind::Flow(kids), LaidKind::Flow(p)) => {
            kids.iter().zip(p).find_map(|(k, pl)| first_baseline(k, &pl.laid).map(|b| b + pl.y))
        }
        (BoxKind::Code(_), LaidKind::Code(l)) => Some(pad + l.baseline),
        (BoxKind::Table(_), LaidKind::Table(l)) => l.rows.first().and_then(|r| r.cells.first()).map(|_| pad + 15.),
        (BoxKind::Details { summary, .. }, LaidKind::Flow(p)) => {
            p.first().and_then(|pl| first_baseline(summary, &pl.laid).map(|b| b + pl.y))
        }
        _ => None,
    }
}

fn paint_triangle(x: f32, y: f32, baseline: f32, size_px: f32, open: bool, color: Hsla, window: &mut Window) {
    // Blink's disclosure triangles, in its marker's box left of the text.
    let (w, h) = (size_px * 0.68, size_px * 0.68);
    let top = y + baseline - size_px * 0.8;
    let left = x;
    let mut path = PathBuilder::fill();
    path.move_to(if open { point(px(left), px(top + h * 0.12)) } else { point(px(left), px(top)) });
    if open {
        path.line_to(point(px(left + w), px(top + h * 0.12)));
        path.line_to(point(px(left + w / 2.), px(top + h)));
    } else {
        path.line_to(point(px(left + w * 0.88), px(top + h / 2.)));
        path.line_to(point(px(left), px(top + h)));
    }
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn paint_task(x: f32, y: f32, checked: bool, window: &mut Window, cx: &mut App) {
    // A disabled checkbox on Chromium's dark controls.
    let (x, y) = (x.round(), y.round());
    let ground = theme::text_secondary();
    if checked {
        rq(window, x, y, 13., 13., 2.5, Hsla { a: ground.a * 0.8, ..ground });
        window
            .paint_svg(
                Bounds::new(point(px(x + 1.), px(y + 1.)), size(px(11.), px(11.))),
                "icons/check.svg".into(),
                None,
                TransformationMatrix::unit(),
                theme::app_bg(),
                cx,
            )
            .ok();
    } else {
        window.paint_quad(PaintQuad {
            bounds: Bounds::new(point(px(x), px(y)), size(px(13.), px(13.))),
            corner_radii: Corners::all(px(2.5)),
            background: Hsla { a: 0.05, ..ground }.into(),
            border_widths: Edges::all(px(1.)),
            border_color: Hsla { a: ground.a * 0.7, ..ground },
            border_style: BorderStyle::Solid,
        });
    }
}

/// The app's scrollbar along the bottom of what scrolls: ten pixels with a six pixel thumb, rounded.
fn paint_hbar(x: f32, y: f32, track: f32, content: f32, scroll: f32, held: bool, window: &mut Window) {
    let thumb = (track * track / content.max(1.)).max(24.);
    let max = (content - track).max(1.);
    let tx = x + (track - thumb) * (scroll / max).clamp(0., 1.);
    let at = Bounds::new(point(px(tx + 2.), px(y + 2.)), size(px(thumb - 4.), px(BAR - 4.)));
    let colour = scrollbar::thumb_colour(scrollbar::pointer_on(at, window), held);
    rq(window, tx + 2., y + 2., thumb - 4., BAR - 4., 3., colour);
}

//! Inline content: text into runs with its collapsible spaces, the inline elements, links and images.

use super::{
    BoxKind, BoxNode, Build, Ctx, Family, Flow, ImageSrc, InlineBlock, Item, LineH, LinkSrc, Tok, VAlign, dom_text,
    is_block, root_strut,
};
use crate::md::links::is_video_src;
use crate::md::safe::{El, Special};

impl Build {
    pub(super) fn push_text(&mut self, flow: &mut Flow, text: &str, ctx: &Ctx) {
        let start = self.out.stream.len();
        if ctx.pre {
            self.out.stream.push_str(text);
        } else if ctx.pre_line {
            // Lines stay; spaces collapse.
            let mut first = true;
            for line in text.split('\n') {
                if !first {
                    let at = self.out.stream.len();
                    self.out.stream.push('\n');
                    if at > start {
                        flow.run.push(Item::Text { range: start..at, style: ctx.style });
                    }
                    flow.run.push(Item::Break);
                }
                first = false;
                let mut prev_space = false;
                for c in line.chars() {
                    if c == ' ' || c == '\t' {
                        if !prev_space {
                            self.out.stream.push(' ');
                        }
                        prev_space = true;
                    } else {
                        self.out.stream.push(c);
                        prev_space = false;
                    }
                }
            }
        } else {
            let mut spaced = flow.spaced;
            for c in text.chars() {
                if matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}') {
                    if !spaced {
                        self.out.stream.push(' ');
                    }
                    spaced = true;
                } else {
                    self.out.stream.push(c);
                    spaced = false;
                }
            }
            flow.spaced = spaced;
        }
        let end = self.out.stream.len();
        if end > start {
            // A run after a pre-line's break starts past the last line's newline.
            let from = if ctx.pre_line {
                self.out.stream[..end].rfind('\n').filter(|n| *n >= start).map_or(start, |n| n + 1)
            } else {
                start
            };
            if end > from {
                flow.run.push(Item::Text { range: from..end, style: ctx.style });
            }
        }
    }

    /// Ends the inline run: an anonymous block, unless it's nothing but a space.
    pub(super) fn flush(&mut self, flow: &mut Flow, ctx: &Ctx) {
        // A trailing collapsible space goes.
        while let Some(Item::Text { range, .. }) = flow.run.last_mut() {
            if !ctx.pre && self.out.stream[range.clone()].ends_with(' ') {
                range.end -= 1;
                self.out.stream.truncate(range.end);
                if range.start >= range.end {
                    flow.run.pop();
                    continue;
                }
            }
            break;
        }
        if flow.run.iter().all(|i| matches!(i, Item::Pad { .. })) {
            flow.run.clear();
            flow.spaced = true;
            flow.start = self.out.stream.len();
            return;
        }
        let items = std::mem::take(&mut flow.run);
        let end = self.out.stream.len();
        let id = self.id();
        let start = items.iter().find_map(|i| match i {
            Item::Text { range, .. } | Item::Kbd { range, .. } => Some(range.start),
            _ => None,
        });
        let ib = InlineBlock {
            items,
            align: ctx.align,
            strut: root_strut(ctx),
            nowrap: ctx.nowrap,
            range: start.unwrap_or(end)..end,
        };
        flow.boxes.push(BoxNode::new(id, BoxKind::Inline(ib), start.unwrap_or(end)));
        flow.spaced = true;
        flow.start = end;
    }

    pub(super) fn anchor(&mut self, el: &El) {
        for name in ["id", "name"] {
            if let Some(v) = el.attr(name) {
                let at = self.out.stream.len();
                self.out.anchors.entry(v.to_string()).or_insert(at);
            }
        }
    }

    pub(super) fn element(&mut self, el: &El, ctx: &Ctx, flow: &mut Flow) {
        self.anchor(el);
        if let Some(s) = el.special.as_deref() {
            match s {
                Special::Reference(r) => {
                    let mut c = *ctx;
                    c.style.link = Some(self.link_index(LinkSrc::Ref { node: r.clone(), old_side: ctx.old_side }));
                    c.style.weight = 500;
                    self.push_text(flow, &r.value, &c);
                    return;
                }
                Special::Task(checked) => {
                    flow.run.push(Item::Pad { px: -1.4 * ctx.style.size, end: false, style: ctx.style });
                    flow.run.push(Item::Task { checked: *checked, style: ctx.style });
                    flow.run.push(Item::Pad { px: 6., end: true, style: ctx.style });
                    flow.spaced = false;
                    return;
                }
                Special::DiffIns | Special::DiffDel => {
                    let ins = matches!(s, Special::DiffIns);
                    let mut c = *ctx;
                    c.style.word = Some(ins);
                    c.style.color = Tok::TextSelected;
                    c.old_side = c.old_side || !ins;
                    c.style.strike = !ins || c.style.strike;
                    self.walk(&el.kids, &c, flow);
                    return;
                }
                _ => {
                    self.flush(flow, ctx);
                    if let Some(node) = self.special_block(el, s, ctx) {
                        flow.boxes.extend(node);
                    }
                    flow.start = self.out.stream.len();
                    return;
                }
            }
        }
        let tag = el.tag.as_str();
        if is_block(tag) {
            self.flush(flow, ctx);
            let node = self.block(el, ctx);
            flow.boxes.extend(node);
            flow.start = self.out.stream.len();
            return;
        }
        let mut c = *ctx;
        match tag {
            "strong" | "b" => c.style.weight = if c.style.weight >= 600 { 900 } else { 700 },
            "em" | "i" | "var" => c.style.italic = true,
            "del" => {
                c.style.strike = true;
                c.style.color = Tok::TextSecondary;
            }
            "s" | "strike" => c.style.strike = true,
            "ins" => c.style.underline = true,
            "code" | "tt" | "samp" if tag == "code" => {
                c.style.family = Family::Code;
                c.style.size *= 0.92;
                c.style.line = LineH::Normal;
                c.style.code = true;
                c.style.tint = ctx.tint;
                c.style.weight = 400;
                c.style.italic = false;
                let pad = 0.35 * c.style.size;
                flow.run.push(Item::Pad { px: pad, end: false, style: c.style });
                self.walk(&el.kids, &c, flow);
                flow.run.push(Item::Pad { px: pad, end: true, style: c.style });
                flow.spaced = false;
                return;
            }
            "tt" | "samp" => {
                c.style.family = Family::Mono;
                c.style.size *= 13. / 16.;
            }
            "kbd" => {
                let mut kc = c;
                kc.style.family = Family::Mono;
                kc.style.size *= 0.85;
                kc.style.line = LineH::Normal;
                kc.style.weight = 400;
                kc.style.italic = false;
                let start = self.out.stream.len();
                let text = dom_text(&el.kids);
                let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                self.out.stream.push_str(&text);
                flow.run.push(Item::Kbd { range: start..self.out.stream.len(), style: kc.style });
                flow.spaced = false;
                return;
            }
            "q" => {
                self.push_text(flow, "\u{201c}", &c);
                self.walk(&el.kids, &c, flow);
                self.push_text(flow, "\u{201d}", &c);
                return;
            }
            "sub" | "sup" => {
                c.style.size /= 1.2;
                c.style.line = LineH::Zero;
                c.style.valign = if tag == "sup" { VAlign::Super } else { VAlign::Sub };
            }
            "rp" => return,
            "rt" => c.style.size /= 2.,
            "a" => {
                if let Some(href) = el.attr("href") {
                    let src = LinkSrc::Href {
                        href: href.to_string(),
                        title: el.attr("title").map(str::to_string),
                        old_side: ctx.old_side,
                    };
                    c.style.link = Some(self.link_index(src));
                    c.in_link = true;
                }
            }
            "img" => {
                self.image(el, ctx, flow);
                return;
            }
            "br" => {
                flow.run.push(Item::Break);
                self.out.stream.push('\n');
                flow.spaced = true;
                return;
            }
            "source" => return,
            _ => {}
        }
        self.walk(&el.kids, &c, flow);
    }

    fn image(&mut self, el: &El, ctx: &Ctx, flow: &mut Flow) {
        let size = |name: &str| el.attr(name).and_then(|v| v.parse::<f32>().ok()).filter(|n| *n > 0. && *n <= 10_000.);
        let src = el.attr("src").unwrap_or_default().to_string();
        let video = is_video_src(&src);
        let word = ctx.style.word;
        self.out.images.push(ImageSrc {
            src,
            alt: el.attr("alt").unwrap_or_default().to_string(),
            width: size("width"),
            height: size("height"),
            in_link: ctx.in_link,
            video,
            old_side: ctx.old_side,
            word,
            mermaid: false,
        });
        flow.run.push(Item::Image { slot: self.out.images.len() as u32 - 1, style: ctx.style });
        flow.spaced = false;
    }
}

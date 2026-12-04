//! Block content: a node's children, paragraphs, headings, quotes and rules, lists and `<details>`.

use super::{BarAt, BoxKind, BoxNode, Build, Ctx, Edges, Flow, LineH, Marker, MarkerKind, Tok, dom_text};
use crate::md::ast::{Align, Mark};
use crate::md::safe::{Dom, El, Special};

impl Build {
    /// `kids` as boxes, inside an element whose text starts afresh.
    pub(super) fn children(&mut self, kids: &[Dom], ctx: &Ctx) -> Vec<BoxNode> {
        let mut flow = Flow::new(self.out.stream.len());
        self.walk(kids, ctx, &mut flow);
        self.flush(&mut flow, ctx);
        flow.boxes
    }

    pub(super) fn node_of(&mut self, kids: Vec<BoxNode>, start: usize) -> BoxNode {
        let id = self.id();
        BoxNode::new(id, BoxKind::Flow(kids), start)
    }

    /// One anonymous inline block as the box's own content.
    pub(super) fn content(&mut self, kids: &[Dom], ctx: &Ctx, start: usize) -> BoxNode {
        let mut list = self.children(kids, ctx);
        if list.len() == 1 && matches!(list[0].kind, BoxKind::Inline(_)) && list[0].margin.top == 0. {
            let mut only = list.remove(0);
            only.start = start;
            return only;
        }
        self.node_of(list, start)
    }

    pub(super) fn block(&mut self, el: &El, ctx: &Ctx) -> Vec<BoxNode> {
        let start = self.out.stream.len();
        let tag = el.tag.as_str();
        let mut c = *ctx;
        if let Some(a) = el.attr("align") {
            c.align = match a.to_ascii_lowercase().as_str() {
                "center" | "middle" => Align::Center,
                "right" => Align::Right,
                "left" => Align::Left,
                _ => c.align,
            };
        }
        let size = ctx.style.size;
        let node = match tag {
            "p" => {
                let mut n = self.content(&el.kids, &c, start);
                n.margin.bottom = 10.;
                self.sep(2);
                n
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let (em, border) = match tag {
                    "h1" => (1.6, true),
                    "h2" => (1.3, true),
                    "h3" => (1.15, false),
                    "h4" => (1., false),
                    "h5" => (0.9, false),
                    _ => (0.85, false),
                };
                c.style.size = size * em;
                c.style.weight = 600;
                c.style.line = LineH::Num(1.25);
                c.style.color = if tag == "h6" { Tok::TextSecondary } else { Tok::TextSelected };
                let mut n = self.content(&el.kids, &c, start);
                n.margin = Edges::new(16., 0., 8., 0.);
                if border {
                    n.padding.bottom = 0.3 * c.style.size;
                    n.border.bottom = 1.;
                }
                self.sep(2);
                n
            }
            "hr" => {
                let id = self.id();
                let mut n = BoxNode::new(id, BoxKind::Rule, start);
                n.margin = Edges::new(16., 0., 16., 0.);
                n.bg = Some(Tok::SectionBorder);
                self.sep(2);
                n
            }
            "blockquote" => {
                c.style.color = Tok::TextSecondary;
                let kids = self.children(&el.kids, &c);
                let mut n = self.node_of(kids, start);
                n.margin.bottom = 10.;
                n.padding = Edges::new(0., size, 0., size);
                n.border.left = 3.;
                self.sep(2);
                n
            }
            "ul" | "ol" => return self.list(el, &c, start),
            "li" => {
                // An item out of any list: a block with a bullet.
                let kids = self.children(&el.kids, &c);
                self.node_of(kids, start)
            }
            "pre" => {
                let text = dom_text(&el.kids);
                let code = Special::Code {
                    lang: None,
                    value: text.strip_suffix('\n').unwrap_or(&text).to_string(),
                    marks: None,
                    words: None,
                };
                return self.special_block(el, &code, &c).unwrap_or_default();
            }
            "details" => return self.details(el, &c, start),
            "summary" => {
                let mut n = self.content(&el.kids, &c, start);
                n.padding.left = 0.;
                n
            }
            "section" if el.has("data-footnotes") => {
                c.style.size = size * 0.9;
                c.style.color = Tok::TextSecondary;
                let kids = self.children(&el.kids, &c);
                let mut n = self.node_of(kids, start);
                n.margin.top = 16.;
                n.padding.top = 8.;
                n.border.top = 1.;
                n
            }
            "dl" => {
                let kids = self.children(&el.kids, &c);
                let mut n = self.node_of(kids, start);
                n.margin = Edges::new(size, 0., size, 0.);
                n
            }
            "dd" => {
                let kids = self.children(&el.kids, &c);
                let mut n = self.node_of(kids, start);
                n.margin.left = 40.;
                self.sep(1);
                n
            }
            "dt" => {
                let n = self.content(&el.kids, &c, start);
                self.sep(1);
                n
            }
            "table" => return self.table(el, &c, start),
            // A table's part out of place: a plain block.
            _ => {
                let kids = self.children(&el.kids, &c);
                let n = self.node_of(kids, start);
                self.sep(1);
                n
            }
        };
        vec![node]
    }

    fn list(&mut self, el: &El, ctx: &Ctx, start: usize) -> Vec<BoxNode> {
        let ordered = el.tag == "ol";
        let size = ctx.style.size;
        let indent = 2. * size;
        let bullet = match ctx.list_depth {
            0 => MarkerKind::Disc,
            1 => MarkerKind::Circle,
            _ => MarkerKind::Square,
        };
        let mut c = *ctx;
        c.list_depth += 1;
        let mut number = el.attr("start").and_then(|s| s.parse::<i64>().ok()).unwrap_or(1);
        let mut items = Vec::new();
        for k in &el.kids {
            let Dom::El(li) = k else {
                // Text in a list that isn't a space: a block of its own.
                if let Dom::Text(t) = k
                    && !t.trim().is_empty()
                {
                    items.extend(self.children(std::slice::from_ref(k), &c));
                }
                continue;
            };
            if li.tag != "li" {
                items.extend(self.children(std::slice::from_ref(k), &c));
                continue;
            }
            if let Some(v) = li.attr("value").and_then(|s| s.parse::<i64>().ok()) {
                number = v;
            }
            self.anchor(li);
            let at = self.out.stream.len();
            let mark = match li.special.as_deref() {
                Some(Special::Marked(m)) => Some(*m),
                _ => None,
            };
            let mut ic = c;
            if mark == Some(Mark::Removed) {
                ic.old_side = true;
            }
            ic.tint = match mark {
                Some(Mark::Added) => Some(Tok::InsBlock),
                Some(Mark::Removed) => Some(Tok::DelBlock),
                _ => ic.tint,
            };
            let task =
                matches!(li.kids.first(), Some(Dom::El(e)) if matches!(e.special.as_deref(), Some(Special::Task(_))));
            let kids = self.children(&li.kids, &ic);
            let mut n = self.node_of(kids, at);
            if !items.is_empty() {
                n.margin.top = 2.;
            }
            if !task {
                n.marker = Some(if ordered { Marker::Number(format!("{number}. ")) } else { Marker::Bullet(bullet) });
                n.marker_style = Some(ic.style);
            }
            if let Some(m) = mark {
                n.mark = Some(m);
                n.bar = Some(BarAt::Item);
                n.tinted = m != Mark::Changed;
                n.list_indent = indent;
            }
            number = number.saturating_add(1);
            self.sep(1);
            items.push(n);
        }
        let mut n = self.node_of(items, start);
        n.margin.bottom = if ctx.list_depth > 0 { 0. } else { 10. };
        if ctx.list_depth > 0 {
            // `.md li > ul`: only directly in an item; a list in a quote in an item keeps its own.
            n.margin.top = 2.;
        }
        n.padding.left = indent;
        vec![n]
    }

    fn details(&mut self, el: &El, ctx: &Ctx, start: usize) -> Vec<BoxNode> {
        let open = el.has("open");
        let summary_el = el.kids.iter().find_map(|k| match k {
            Dom::El(e) if e.tag == "summary" => Some(e),
            _ => None,
        });
        let id = self.id();
        let mut summary = match summary_el {
            Some(s) => self.content(&s.kids, ctx, start),
            None => {
                let d = [Dom::Text("Details".into())];
                self.content(&d, ctx, start)
            }
        };
        self.sep(1);
        summary.padding.left = ctx.style.size + 1.;
        // No copy of what's left: details in details would cost the square of their depth.
        let mut body_flow = Flow::new(self.out.stream.len());
        for k in &el.kids {
            if !matches!(k, Dom::El(e) if e.tag == "summary") {
                self.walk(std::slice::from_ref(k), ctx, &mut body_flow);
            }
        }
        self.flush(&mut body_flow, ctx);
        let body = body_flow.boxes;
        self.sep(2);
        let mut n = BoxNode::new(id, BoxKind::Details { summary: Box::new(summary), body, open }, start);
        n.margin.bottom = 10.;
        vec![n]
    }
}

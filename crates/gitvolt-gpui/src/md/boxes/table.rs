//! Tables, front matter's among them: the caption, the rows and their cells.

use super::{BoxKind, BoxNode, Build, CellBox, Ctx, Edges, RowBox, TableBox, Tok};
use crate::md::ast::{Align, Mark};
use crate::md::safe::{Dom, El, Special};

impl Build {
    pub(super) fn table(&mut self, el: &El, ctx: &Ctx, start: usize) -> Vec<BoxNode> {
        let front = matches!(el.special.as_deref(), Some(Special::Frontmatter(_)));
        let mut c = *ctx;
        if front {
            c.style.size = ctx.style.size * 0.92;
        }
        let mut caption = None;
        let mut rows = Vec::new();
        if front {
            let mut cap = c;
            cap.style.size = c.style.size * 0.85;
            cap.style.color = Tok::TextSecondary;
            let d = [Dom::Text("Front matter".into())];
            let mut n = self.content(&d, &cap, start);
            n.padding.bottom = 2.;
            caption = Some(Box::new(n));
            self.sep(1);
        }
        let row_of = |this: &mut Self, tr: &El, nth: usize, rows: &mut Vec<RowBox>| {
            this.anchor(tr);
            let mark = match tr.special.as_deref() {
                Some(Special::Marked(m)) => Some(*m),
                _ => None,
            };
            let empty = matches!(tr.special.as_deref(), Some(Special::EmptyRow));
            let mut cells = Vec::new();
            for k in &tr.kids {
                let Dom::El(td) = k else { continue };
                if td.tag != "td" && td.tag != "th" {
                    continue;
                }
                this.anchor(td);
                let th = td.tag == "th";
                let mut cc = c;
                if mark == Some(Mark::Removed) {
                    cc.old_side = true;
                }
                if th {
                    cc.style.weight = 600;
                }
                let align = match td.attr("align").map(str::to_ascii_lowercase).as_deref() {
                    Some("center") => Align::Center,
                    Some("right") => Align::Right,
                    Some("left") => Align::Left,
                    _ if th && !front => Align::Center,
                    _ => Align::Left,
                };
                cc.align = align;
                if front && th {
                    cc.style.color = Tok::TextSecondary;
                    cc.nowrap = true;
                }
                if front && !th {
                    cc.pre_line = true;
                }
                let at = this.out.stream.len();
                let mut content = this.content(&td.kids, &cc, at);
                content.padding = Edges::new(4., 10., 4., 10.);
                content.border = Edges::default();
                let span = td
                    .attr("colspan")
                    .and_then(|s| s.parse::<u32>().ok())
                    .filter(|n| *n >= 1 && *n <= 1000)
                    .unwrap_or(1);
                cells.push(CellBox { content, align, top: front && th, span, nowrap: front && th, th });
                this.out.stream.push('\t');
            }
            // The last tab of a row is the row's end.
            if this.out.stream.ends_with('\t') {
                this.out.stream.pop();
            }
            this.out.stream.push('\n');
            let bg = (!front && nth % 2 == 1).then_some(Tok::PanelBg1);
            rows.push(RowBox { cells, bg, mark, empty });
        };
        let mut loose = 0;
        for k in &el.kids {
            let Dom::El(part) = k else { continue };
            match part.tag.as_str() {
                "tr" => {
                    row_of(self, part, loose, &mut rows);
                    loose += 1;
                }
                "thead" | "tbody" | "tfoot" => {
                    let mut nth = 0;
                    for r in &part.kids {
                        if let Dom::El(tr) = r
                            && tr.tag == "tr"
                        {
                            row_of(self, tr, nth, &mut rows);
                            nth += 1;
                        }
                    }
                }
                "caption" => {
                    let at = self.out.stream.len();
                    let mut cap = c;
                    cap.align = Align::Center;
                    caption = Some(Box::new(self.content(&part.kids, &cap, at)));
                    self.sep(1);
                }
                _ => {}
            }
        }
        self.sep(2);
        let id = self.id();
        let mut n = BoxNode::new(
            id,
            BoxKind::Table(TableBox { caption, rows, full: front, bg: front.then_some(Tok::PanelBg1) }),
            start,
        );
        n.margin.bottom = 10.;
        vec![n]
    }
}

//! What `render.tsx` gives its own component: code blocks and their colours, Mermaid, suggestions and the other special blocks.

use super::{
    BarAt, BoxKind, BoxNode, Build, CodeBox, Ctx, Edges, Family, LineH, MermaidBox, TextStyle, Tok, drop_last_margin,
    ranges_of,
};
use crate::md::ast::Mark;
use crate::md::safe::{Dom, El, Special, suggestion_lang};

impl Build {
    pub(super) fn special_block(&mut self, el: &El, s: &Special, ctx: &Ctx) -> Option<Vec<BoxNode>> {
        let start = self.out.stream.len();
        match s {
            Special::Code { lang, value, marks, words } => {
                if lang.as_deref() == Some("mermaid") {
                    return Some(self.mermaid(value, ctx));
                }
                if lang.as_deref().is_some_and(suggestion_lang) {
                    return Some(self.suggestion(lang.as_deref().unwrap_or_default(), value, ctx));
                }
                Some(vec![self.code(lang.clone(), value, marks.as_deref(), words.as_deref(), false, ctx)])
            }
            Special::Frontmatter(_) => Some(self.table(el, ctx, start)),
            Special::DiffBlock { mark, note } => {
                let mut c = *ctx;
                if *mark == Mark::Removed {
                    c.old_side = true;
                }
                c.tint = match mark {
                    Mark::Added => Some(Tok::InsBlock),
                    Mark::Removed => Some(Tok::DelBlock),
                    Mark::Changed => c.tint,
                };
                let mut kids = Vec::new();
                if let Some(text) = note {
                    let mut nc = c;
                    nc.style.size = ctx.style.size * 0.92;
                    nc.style.italic = true;
                    nc.style.color = Tok::TextSecondary;
                    let d = [Dom::Text(text.clone())];
                    let mut n = self.content(&d, &nc, start);
                    n.margin.bottom = 4.;
                    kids.push(n);
                    self.sep(1);
                }
                kids.extend(self.children(&el.kids, &c));
                let mut n = self.node_of(kids, start);
                n.mark = Some(*mark);
                n.bar = Some(BarAt::Block);
                n.tinted = *mark != Mark::Changed;
                Some(vec![n])
            }
            Special::DiffPair => {
                let mut cols = Vec::new();
                for k in &el.kids {
                    if let Dom::El(b) = k
                        && let Some(sp) = b.special.as_deref()
                        && let Some(mut list) = self.special_block(b, sp, ctx)
                    {
                        for n in &mut list {
                            n.bar = None;
                            n.tinted = false;
                        }
                        let at = self.out.stream.len();
                        cols.push(self.node_of(list, at));
                    }
                }
                let id = self.id();
                let mut n = BoxNode::new(id, BoxKind::Columns { cols, gap: 8., split: false }, start);
                n.margin.bottom = 10.;
                n.mark = Some(Mark::Changed);
                Some(vec![n])
            }
            Special::SplitRow { mark, joined } => {
                let mut cols = Vec::new();
                for k in &el.kids {
                    let Dom::El(cell) = k else { continue };
                    match cell.special.as_deref() {
                        Some(Special::SplitCell { old }) => {
                            let mut c = *ctx;
                            c.old_side = *old;
                            let at = self.out.stream.len();
                            let kids = self.children(&cell.kids, &c);
                            let mut n = self.node_of(kids, at);
                            if *joined {
                                drop_last_margin(&mut n);
                            }
                            cols.push(n);
                        }
                        _ => {
                            let id = self.id();
                            let mut n = BoxNode::new(id, BoxKind::Hatch, self.out.stream.len());
                            n.margin.bottom = 10.;
                            cols.push(n);
                        }
                    }
                }
                // `.md-split-joined + .md-split-row`: a list split into rows keeps its items' gap.
                if std::mem::replace(&mut self.joined_before, *joined) {
                    for col in &mut cols {
                        if let BoxKind::Flow(kids) = &mut col.kind
                            && let Some(BoxNode { kind: BoxKind::Flow(items), padding, .. }) = kids.first_mut()
                            && padding.left > 0.
                            && let Some(first) = items.first_mut()
                        {
                            first.margin.top = 2.;
                        }
                    }
                }
                let id = self.id();
                let mut n = BoxNode::new(id, BoxKind::Columns { cols, gap: 24., split: true }, start);
                n.mark = *mark;
                Some(vec![n])
            }
            _ => None,
        }
    }

    fn code_style(&self, ctx: &Ctx) -> TextStyle {
        let mut s = ctx.style;
        s.family = Family::Code;
        s.size *= 0.92;
        s.line = LineH::Num(1.45);
        s.weight = 400;
        s.italic = false;
        s.code = false;
        s.link = None;
        s.word = None;
        s.strike = false;
        s
    }

    fn code(
        &mut self,
        lang: Option<String>,
        value: &str,
        marks: Option<&str>,
        words: Option<&str>,
        signs: bool,
        ctx: &Ctx,
    ) -> BoxNode {
        let start = self.out.stream.len();
        let mut lines = Vec::new();
        for line in value.split('\n') {
            let at = self.out.stream.len();
            self.out.stream.push_str(line);
            lines.push(at..self.out.stream.len());
            self.out.stream.push('\n');
        }
        let end = self.out.stream.len();
        // A changed block copies its new code: the lines that aren't removed; in the split view's old column, the old.
        let drop = if ctx.old_side { b'+' } else { b'-' };
        let copied = match marks {
            None => value.to_string(),
            Some(m) => value
                .split('\n')
                .enumerate()
                .filter(|(i, _)| m.as_bytes().get(*i) != Some(&drop))
                .map(|(_, l)| l)
                .collect::<Vec<_>>()
                .join("\n"),
        };
        let words = marks.and(words).map(|w| w.split(';').map(ranges_of).collect());
        let index = self.out.codes.len() as u32;
        self.out.codes.push((lang.clone().unwrap_or_default(), start..end));
        let id = self.id();
        let style = self.code_style(ctx);
        let cb = CodeBox {
            index,
            lang,
            lines,
            marks: marks.map(|m| m.as_bytes().to_vec()),
            words,
            signs,
            style,
            copied,
            copy_button: true,
        };
        let mut n = BoxNode::new(id, BoxKind::Code(cb), start);
        n.padding = Edges::new(8., 10., 8., 10.);
        n.margin.bottom = 10.;
        n.bg = Some(Tok::AppBg);
        n.radius = 6.;
        self.sep(2);
        n
    }

    /// Its source until it's drawn (`mermaid.rs`); a picture of it, or its source and why not, after (web: `MdMermaid`).
    fn mermaid(&mut self, value: &str, ctx: &Ctx) -> Vec<BoxNode> {
        let start = self.out.stream.len();
        let mut code = self.code(Some("mermaid".into()), value, None, None, false, ctx);
        code.margin.bottom = 0.;
        let at = self.out.stream.len();
        let mut c = *ctx;
        c.style.size = 11.;
        c.style.color = Tok::TextSecondary;
        // A block of its own: a picture with no line around it, as `display: block`.
        c.style.line = LineH::Zero;
        let d = [Dom::El(El { tag: "img".into(), attrs: Vec::new(), kids: Vec::new(), special: None })];
        let drawn = self.content(&d, &c, at);
        let slot = self.out.images.len() as u32 - 1;
        if let Some(i) = self.out.images.last_mut() {
            i.mermaid = true;
        }
        let id = self.id();
        let mut n = BoxNode::new(id, BoxKind::Flow(vec![code.clone()]), start);
        n.margin.bottom = 10.;
        self.out.mermaids.push(MermaidBox { id, slot, source: value.to_string(), code, drawn });
        vec![n]
    }

    /// A diff of the lines it replaces and the lines it puts in (web: `MdSuggestion`).
    fn suggestion(&mut self, lang: &str, code: &str, ctx: &Ctx) -> Vec<BoxNode> {
        let start = self.out.stream.len();
        let mut c = *ctx;
        c.style.size = 11.;
        c.style.color = Tok::TextSecondary;
        let d = [Dom::Text("Suggested change".into())];
        let mut caption = self.content(&d, &c, start);
        caption.padding = Edges::new(3., 8., 3., 8.);
        caption.border.bottom = 1.;
        self.sep(1);
        let replaced = self.base.as_ref().and_then(|b| b.replaced(lang));
        let file_lang = self.base.as_ref().and_then(|b| b.language.clone());
        let body = match replaced {
            None if code.is_empty() => None,
            None => Some((code.to_string(), "+".repeat(code.split('\n').count()), None)),
            Some(lines) if code.is_empty() => {
                let v = lines.join("\n");
                let n = lines.len();
                Some((v, "-".repeat(n), None))
            }
            Some(lines) => {
                let old = lines.join("\n");
                match crate::md::diff::code_lines(&old, code, None) {
                    Some(m) => Some((m.value, m.marks, m.words)),
                    // Past its time, all of it out and the suggestion in, rather than an empty box (the web's has no
                    // deadline, on a thread it holds).
                    None => Some((
                        format!("{old}\n{code}"),
                        format!("{}{}", "-".repeat(lines.len()), "+".repeat(code.split('\n').count())),
                        None,
                    )),
                }
            }
        };
        let mut kids = vec![caption];
        match body {
            Some((value, marks, words)) => {
                let mut n = self.code(file_lang, &value, Some(&marks), words.as_deref(), true, ctx);
                n.margin.bottom = 0.;
                n.radius = 0.;
                if let BoxKind::Code(cb) = &mut n.kind {
                    cb.signs = true;
                }
                kids.push(n);
            }
            None => {
                let mut nc = *ctx;
                nc.style.italic = true;
                nc.style.color = Tok::TextSecondary;
                let d = [Dom::Text("Removes these lines".into())];
                let at = self.out.stream.len();
                let mut n = self.content(&d, &nc, at);
                n.padding = Edges::new(4., 8., 4., 8.);
                kids.push(n);
            }
        }
        let mut n = self.node_of(kids, start);
        n.margin.bottom = 8.;
        n.border = Edges::new(1., 1., 1., 1.);
        n.radius = 6.;
        self.out.suggestions.push(n.id);
        self.sep(2);
        vec![n]
    }
}

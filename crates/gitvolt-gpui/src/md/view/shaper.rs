//! Shaping on the window's text system for the layout (`Shaper`), and preparing a body off the UI thread.

use super::{Content, Prep, SlotState, WinShaper, utf8_over};
use crate::diff::textmate::{FONT_BOLD, FONT_ITALIC};
use crate::md::boxes::{Built, Family, LineH, TextStyle, Tok, VAlign};
use crate::md::layout::{FontM, Glyph, ImageState, Shaped, Shaper, lu};
use crate::md::{ast, boxes, safe};
use gpui::*;
use std::sync::Arc;

/// `--font-ui`'s end: the emoji fonts, in its order.
fn emoji_fallbacks(mut names: Vec<String>) -> Option<FontFallbacks> {
    names.push("Noto Sans".into());
    names.push("Segoe UI Emoji".into());
    names.push("Noto Color Emoji".into());
    Some(FontFallbacks::from_fonts(names))
}

impl WinShaper<'_> {
    fn font_of(&mut self, style: &TextStyle) -> (Font, FontM) {
        let key = (style.family, style.size.to_bits(), style.weight, style.italic);
        if let Some(hit) = self.metrics.get(&key) {
            return hit.clone();
        }
        let mut f = match style.family {
            Family::Reading => match self.reading {
                Some(name) => Font {
                    family: name.to_string().into(),
                    fallbacks: emoji_fallbacks(vec![self.base.family.to_string()]),
                    ..self.base.clone()
                },
                None => Font { fallbacks: emoji_fallbacks(Vec::new()), ..self.base.clone() },
            },
            Family::Ui => self.base.clone(),
            Family::Code => self.code_font.clone(),
            Family::Mono => Font {
                family: "Noto Sans Mono".into(),
                fallbacks: emoji_fallbacks(vec!["monospace".into()]),
                features: FontFeatures::default(),
                weight: FontWeight::NORMAL,
                style: FontStyle::Normal,
            },
        };
        f.weight = FontWeight(style.weight as f32);
        f.style = if style.italic { FontStyle::Italic } else { FontStyle::Normal };
        let id = self.sys.resolve_font(&f);
        let size = px(style.size);
        // Chromium rounds them.
        let m = FontM {
            ascent: self.sys.ascent(id, size).as_f32().round(),
            descent: self.sys.descent(id, size).as_f32().abs().round(),
            gap: 0.,
            x_height: self.sys.x_height(id, size).as_f32(),
        };
        self.metrics.insert(key, (f.clone(), m));
        (f, m)
    }

    fn flatten(layout: &LineLayout) -> Shaped {
        let mut glyphs = Vec::with_capacity(layout.runs.iter().map(|r| r.glyphs.len()).sum());
        for r in &layout.runs {
            for g in &r.glyphs {
                glyphs.push(Glyph {
                    id: g.id,
                    font: r.font_id,
                    index: g.index as u32,
                    x: g.position.x.as_f32(),
                    emoji: g.is_emoji,
                });
            }
        }
        Shaped { glyphs, width: layout.width.as_f32() }
    }

    fn image_box(&mut self, slot: u32) -> ImageState {
        /// A line of the boxes' 11 px text.
        const LINE: f32 = 17.;
        let Some(s) = self.slots.get_mut(slot as usize) else { return ImageState::Boxed { w: 18., h: 24. } };
        if !s.asked {
            s.asked = true;
            self.wanted.push(slot);
        }
        let (aw, ah) = (s.src.width, s.src.height);
        let boxed = |w: f32, h: f32| {
            let w = aw.unwrap_or(w);
            let h = match (aw, ah) {
                (Some(a), Some(b)) => (w * b / a).max(24.),
                _ => h,
            };
            ImageState::Boxed { w, h }
        };
        match &s.state {
            SlotState::Shown { w, h, .. } => {
                let width = aw.unwrap_or(*w);
                let height = if *w > 0. { width * *h / *w } else { *h };
                ImageState::Shown { w: width, h: height }
            }
            SlotState::Broken { why } if s.src.mermaid => {
                let text = format!("Couldn't draw the diagram: {why}");
                let w = self.small_width(&text);
                ImageState::Boxed { w, h: 17. }
            }
            // `.md-video-box`'s `min-height` loses to `.md-img-box`'s, after it: 240 wide, a row high.
            SlotState::Loading if s.src.video => boxed(240., 24.),
            SlotState::Loading => boxed(18., 24.),
            SlotState::Ask { host } => {
                let what = if s.src.video { "video" } else { "image" };
                let alt = if s.src.alt.is_empty() { None } else { Some(s.src.alt.clone()) };
                let label = format!("Load {what} from {host}");
                let (w, h) = self.ask_size(alt.as_deref(), &label);
                boxed(w, h)
            }
            SlotState::Broken { .. } => {
                let alt = s.src.alt.clone();
                let w = if alt.is_empty() { 14. } else { 14. + 6. + self.small_width(&alt) };
                boxed(w + 18., 26_f32.max(24.))
            }
            SlotState::Video { video, sized: true, .. } => match video.state().size {
                Some(natural) => {
                    let (w, h) = super::videos::video_size(natural, aw);
                    ImageState::Shown { w, h }
                }
                None => boxed(240., 24.),
            },
            SlotState::Video { .. } => boxed(240., 24.),
            SlotState::Unplayable { note, missing, .. } => {
                // As wide as its widest row (`.md-img-box` grows to its content): the note, the two buttons, and
                // without libmpv the advice's sentence (it wraps past its width) and its command row.
                let (note, missing) = (note.clone(), *missing);
                let mut w = self.small_width(&note).max(
                    self.small_width("Open in browser") + self.small_width("Open with default app") + 2. * 18. + 6.,
                );
                if missing {
                    let a = crate::media::install::advice();
                    let mut row = self.small_width("Check again");
                    if let Some(c) = a.command {
                        // Its monospace runs wider than the text's face.
                        row += 1.35 * self.small_width(c) + 14. + 6. + self.small_width("Copy") + 6.;
                    }
                    if let Some((label, _)) = a.link {
                        row += self.small_width(label) + 6.;
                    }
                    w = w.max(self.small_width(a.text).min(crate::media::install::MAX_W)).max(row);
                }
                let w = (w + 18.).max(240.);
                // As tall as its rows: the border and padding, the note, 6 px, the buttons (`.md-img-load`, 2 px
                // padding and a border); the advice's sentence by its lines, 4 px, its command row.
                let mut h = 2. + 8. + LINE + 6. + LINE + 6.;
                if missing {
                    let text = self.small_width(crate::media::install::advice().text);
                    let lines = (text / (w - 18.).min(crate::media::install::MAX_W)).ceil().max(1.);
                    h += 6. + lines * LINE + 4. + LINE + 2.;
                }
                boxed(w, h)
            }
        }
    }

    fn small_style(&self) -> TextStyle {
        TextStyle {
            family: Family::Reading,
            size: 11.,
            weight: 400,
            italic: false,
            color: Tok::TextSecondary,
            line: LineH::Num(1.55),
            valign: VAlign::Base,
            link: None,
            strike: false,
            underline: false,
            code: false,
            word: None,
            tint: None,
        }
    }

    fn small_width(&mut self, text: &str) -> f32 {
        let st = self.small_style();
        self.shape(text, &st).width
    }

    fn ask_size(&mut self, alt: Option<&str>, label: &str) -> (f32, f32) {
        let lh = lu(11. * self.line_height());
        let button = self.small_width(label) + 18.;
        let w = alt.map_or(0., |a| self.small_width(a) + 6.) + button + 18.;
        (w, lh + 6. + 10.)
    }

    fn line_height(&self) -> f32 {
        1.55
    }
}

impl Shaper for WinShaper<'_> {
    fn shape(&mut self, text: &str, style: &TextStyle) -> Shaped {
        if text.is_empty() {
            return Shaped::default();
        }
        #[cfg(test)]
        let _timed = Timed(std::time::Instant::now());
        let (font, _) = self.font_of(style);
        let run = TextRun {
            len: text.len(),
            font,
            color: black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let layout = self.sys.layout_line(text, px(style.size), &[run], None);
        Self::flatten(&layout)
    }

    fn metrics(&mut self, style: &TextStyle) -> FontM {
        self.font_of(style).1
    }

    fn image(&mut self, slot: u32) -> ImageState {
        let _ = self.font_px;
        self.image_box(slot)
    }

    fn code_line(&mut self, block: u32, line: usize, text: &str, style: &TextStyle) -> Shaped {
        let spans = self.colours.get(block as usize).and_then(Option::as_ref).and_then(|c| c.get(line));
        let Some(spans) = spans.filter(|s| s.iter().any(|x| x.font & (FONT_BOLD | FONT_ITALIC) != 0)) else {
            return self.shape(text, style);
        };
        if text.is_empty() {
            return Shaped::default();
        }
        let (font, _) = self.font_of(style);
        let mut runs = Vec::with_capacity(spans.len() * 2 + 1);
        let mut at = 0usize;
        for s in spans {
            let (a, b) = ((s.start as usize).min(text.len()), (s.end as usize).min(text.len()));
            if a > at {
                runs.push(TextRun {
                    len: a - at,
                    font: font.clone(),
                    color: black(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
            }
            if b > a {
                let f = Font {
                    weight: if s.font & FONT_BOLD != 0 { FontWeight::BOLD } else { font.weight },
                    style: if s.font & FONT_ITALIC != 0 { FontStyle::Italic } else { font.style },
                    ..font.clone()
                };
                runs.push(TextRun {
                    len: b - a,
                    font: f,
                    color: black(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
            }
            at = at.max(b);
        }
        if at < text.len() {
            runs.push(TextRun {
                len: text.len() - at,
                font,
                color: black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
        let layout = self.sys.layout_line(text, px(style.size), &runs, None);
        Self::flatten(&layout)
    }
}

/// Adds the shaping's time when it ends.
#[cfg(test)]
struct Timed(std::time::Instant);

#[cfg(test)]
impl Drop for Timed {
    fn drop(&mut self) {
        let took = self.0.elapsed();
        super::count_work(|w| w.shaping += took);
    }
}

/// In a SHA-1 repository, a run of digits longer than its ids (a checksum) is no commit.
fn to_dom(mut root: Vec<ast::Node>, sha256: bool) -> Vec<safe::Dom> {
    if !sha256 {
        ast::drop_long_ids(&mut root);
    }
    safe::to_dom(&root)
}

/// Parse to boxes, off the UI thread when it's long.
pub(super) fn prepare(content: &Content, opts: &Prep) -> Result<(Arc<Vec<safe::Dom>>, Built), bool> {
    let dom = match content {
        Content::Text(text) => {
            if utf8_over(text, opts.max_bytes) {
                return Err(true);
            }
            let parsed = ast::parse(text, opts.flavor, opts.frontmatter);
            if parsed.too_large {
                return Err(true);
            }
            to_dom(parsed.root, opts.sha256)
        }
        Content::Diff { old, new, split } => {
            if utf8_over(old, opts.max_bytes) || utf8_over(new, opts.max_bytes) {
                return Err(true);
            }
            let result = crate::md::diff::diff_markdown(old, new, opts.flavor);
            if result.gave_up {
                return Err(true);
            }
            let root = if *split { crate::md::diff::split_tree(result.root) } else { result.root };
            to_dom(root, opts.sha256)
        }
    };
    let built = boxes::build(&dom, opts.params, opts.base.clone());
    Ok((Arc::new(dom), built))
}

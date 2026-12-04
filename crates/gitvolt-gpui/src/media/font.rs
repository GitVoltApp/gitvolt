//! A font drawn from its own outlines: its name tables (WOFF and WOFF2 too), the sample's glyphs and layout.

use super::sniff::u32_be;
use super::{
    GAP, GUTTER, LABEL_W, LINE_HEIGHT, MAX_FONT_TABLE, MAX_NAME_BYTES, MAX_NAME_TABLE, MAX_OUTLINE_BYTES,
    MAX_SAMPLE_PX, PAD, PANGRAM, SAMPLE_SIZES,
};
use gpui::*;
use std::io::Read;
use std::sync::Arc;

/// `name` table name ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FontName {
    pub(super) family: String,
    pub(super) style: String,
}

fn be16(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]) as usize)
}

pub(super) fn inflate(data: &[u8], limit: u64) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(data).take(limit + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 <= limit).then_some(out)
}

/// Unicode and Windows names are UTF-16BE; Macintosh Roman, read as Latin-1.
fn decode_name(platform: usize, raw: &[u8]) -> String {
    if platform == 1 {
        return raw.iter().map(|b| *b as char).collect();
    }
    let units: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
    String::from_utf16_lossy(&units)
}

/// Ids 16 and 17 over 1 and 2; Windows English over the rest.
pub(super) fn read_names(t: &[u8]) -> Option<FontName> {
    let (count, strings) = (be16(t, 2)?, be16(t, 4)?);
    let mut best: [Option<(u8, String)>; 4] = Default::default();
    let mut seen = std::collections::HashSet::new();
    for i in 0..count {
        let at = 6 + i * 12;
        if at + 12 > t.len() {
            break;
        }
        let (platform, language, id, length, offset) =
            (be16(t, at)?, be16(t, at + 4)?, be16(t, at + 6)?, be16(t, at + 8)?, be16(t, at + 10)?);
        let slot = match id {
            1 => 0,
            2 => 1,
            16 => 2,
            17 => 3,
            _ => continue,
        };
        if !matches!(platform, 0 | 1 | 3) || length > MAX_NAME_BYTES {
            continue;
        }
        let Some(raw) = t.get(strings + offset..strings + offset + length) else { continue };
        let rank = if platform == 3 {
            u8::from(language != 0x409)
        } else if platform == 0 {
            2
        } else {
            3
        };
        // Each once, even when it came out empty: 65,535 records of a blank string cost one decode.
        if !seen.insert((slot, rank)) {
            continue;
        }
        if best[slot].as_ref().is_none_or(|b| rank < b.0) {
            let text = decode_name(platform, raw).trim().to_string();
            if !text.is_empty() {
                best[slot] = Some((rank, text));
            }
        }
    }
    let pick = |a: usize, b: usize| best[a].as_ref().or(best[b].as_ref()).map(|x| x.1.clone());
    Some(FontName { family: pick(2, 0)?, style: pick(3, 1).unwrap_or_default() })
}

/// Its sfnt: a TrueType or OpenType file as it is, a WOFF rebuilt from its packed tables. WOFF2 packs all its tables in
/// one Brotli stream with transforms of their own: `None`.
pub(super) fn sfnt_of(bytes: &[u8]) -> Option<std::borrow::Cow<'_, [u8]>> {
    match bytes.get(..4)? {
        b"wOFF" => {}
        b"OTTO" | b"true" | [0, 1, 0, 0] => return Some(bytes.into()),
        _ => return None,
    }
    let n = be16(bytes, 12)?;
    let mut tables: Vec<([u8; 4], u32, Vec<u8>)> = Vec::with_capacity(n.min(256));
    let mut total = 0u64;
    for i in 0..n {
        let at = 44 + i * 20;
        let tag: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
        let (offset, comp, orig, sum) = (
            u32_be(bytes, at + 4)? as usize,
            u32_be(bytes, at + 8)? as usize,
            u32_be(bytes, at + 12)? as u64,
            u32_be(bytes, at + 16)?,
        );
        let raw = bytes.get(offset..offset.checked_add(comp)?)?;
        total += orig;
        if total > MAX_FONT_TABLE {
            return None;
        }
        let data = if (comp as u64) < orig { inflate(raw, orig)? } else { raw.to_vec() };
        tables.push((tag, sum, data));
    }
    let flavour = bytes.get(4..8)?;
    let mut out = flavour.to_vec();
    let count = tables.len() as u16;
    let (mut power, mut log) = (1u16, 0u16);
    while power.saturating_mul(2) <= count {
        power *= 2;
        log += 1;
    }
    // Hints for a binary search, in u16s: a font of 4096 tables or more wraps them, and nothing reads them.
    for v in [count, power.wrapping_mul(16), log, count.wrapping_sub(power).wrapping_mul(16)] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    let mut offset = 12 + tables.len() as u32 * 16;
    tables.sort_by_key(|t| t.0);
    for (tag, sum, data) in &tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&sum.to_be_bytes());
        out.extend_from_slice(&offset.to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        offset += (data.len() as u32 + 3) & !3;
    }
    for (_, _, data) in &tables {
        out.extend_from_slice(data);
        out.resize((out.len() + 3) & !3, 0);
    }
    Some(out.into())
}

/// The `name` table's family and style.
pub(super) fn font_name(sfnt: &[u8]) -> Option<FontName> {
    let n = be16(sfnt, 4)?;
    for i in 0..n {
        let at = 12 + i * 16;
        if sfnt.get(at..at + 4)? == b"name" {
            let (offset, length) = (u32_be(sfnt, at + 8)? as usize, u32_be(sfnt, at + 12)? as u64);
            if length > MAX_NAME_TABLE {
                return None;
            }
            return read_names(sfnt.get(offset..offset + length as usize)?);
        }
    }
    None
}

struct Outline<'a> {
    d: &'a mut String,
    x: f32,
    y: f32,
    k: f32,
}

impl ttf_parser::OutlineBuilder for Outline<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.d.push_str(&format!("M{:.2} {:.2}", self.x + x * self.k, self.y - y * self.k));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.d.push_str(&format!("L{:.2} {:.2}", self.x + x * self.k, self.y - y * self.k));
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.d.push_str(&format!(
            "Q{:.2} {:.2} {:.2} {:.2}",
            self.x + a * self.k,
            self.y - b * self.k,
            self.x + x * self.k,
            self.y - y * self.k
        ));
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.d.push_str(&format!(
            "C{:.2} {:.2} {:.2} {:.2} {:.2} {:.2}",
            self.x + a * self.k,
            self.y - b * self.k,
            self.x + c * self.k,
            self.y - d * self.k,
            self.x + x * self.k,
            self.y - y * self.k
        ));
    }
    fn close(&mut self) {
        self.d.push('Z');
    }
}

/// The face a sample draws a character it lacks in: the system's default sans-serif, as Chromium falls back for a web
/// font's missing character (the font preview names no other family), else the bundled editor font: fontconfig says
/// which, so Windows and macOS take the bundled one.
pub(super) fn fallback_face() -> Option<ttf_parser::Face<'static>> {
    static SYSTEM: std::sync::OnceLock<Option<(Vec<u8>, u32)>> = std::sync::OnceLock::new();
    let system = SYSTEM.get_or_init(|| {
        if cfg!(test) || !cfg!(any(target_os = "linux", target_os = "freebsd")) {
            return None;
        }
        let o = std::process::Command::new("fc-match").args(["-f", "%{file}\n%{index}", "sans-serif"]).output().ok()?;
        let text = String::from_utf8_lossy(&o.stdout).into_owned();
        let mut lines = text.lines();
        let (file, index) = (lines.next()?, lines.next().and_then(|i| i.trim().parse().ok()).unwrap_or(0));
        let bytes = std::fs::read(file).ok().filter(|b| b.len() < 64 << 20)?;
        ttf_parser::Face::parse(&bytes, index).is_ok().then_some((bytes, index))
    });
    match system {
        Some((bytes, index)) => ttf_parser::Face::parse(bytes, *index).ok(),
        None => ttf_parser::Face::parse(include_bytes!("../../assets/fonts/JetBrainsMono-Latin-400.ttf"), 0).ok(),
    }
}

/// The first of `faces` that has `c`, and its glyph.
pub(super) fn glyph_in<'a>(
    faces: &[&'a ttf_parser::Face<'a>],
    c: char,
) -> Option<(&'a ttf_parser::Face<'a>, ttf_parser::GlyphId)> {
    faces.iter().find_map(|f| f.glyph_index(c).map(|id| (*f, id)))
}

/// `text`'s outlines at `size`, from x and baseline y, into SVG path data; the width it took. A character the first face
/// lacks comes from the next.
pub(super) fn text_path(faces: &[&ttf_parser::Face], text: &str, size: f32, x: f32, y: f32, d: &mut String) -> f32 {
    let mut at = x;
    for c in text.chars() {
        let Some((face, id)) = glyph_in(faces, c) else {
            at += size * 0.5;
            continue;
        };
        let k = size / face.units_per_em() as f32;
        if d.len() < MAX_OUTLINE_BYTES {
            face.outline_glyph(id, &mut Outline { d, x: at, y, k });
        }
        at += face.glyph_hor_advance(id).unwrap_or(0) as f32 * k;
    }
    at - x
}

/// Each line's size and baseline; the grid's top; the grid's top, cell width and height, and columns; the height.
type SampleLayout = (Vec<(f32, f32)>, f32, (f32, f32, f32, usize), f32);

/// Each sample's line box and the glyphs' grid, for `width` of content.
pub(super) fn sample_layout(asc: f32, desc: f32, width: f32) -> SampleLayout {
    let mut y = 0.;
    let mut lines = Vec::new();
    for size in SAMPLE_SIZES {
        let lh = size * LINE_HEIGHT;
        lines.push((size, y + (lh - (asc + desc) * size) / 2. + asc * size));
        y += lh + GAP;
    }
    // `repeat(auto-fill, minmax(2.2em, 1fr))` at 22 px, a 2 px gap; a box 1.8em tall and its border. The gap, and 8 more.
    let grid_top = y + 8.;
    let (cell_min, gap, cell_h) = (22. * 2.2, 2., 22. * 1.8 + 2.);
    let per = ((width + gap) / (cell_min + gap)).floor().max(1.) as usize;
    let cell_w = (width - (per as f32 - 1.) * gap) / per as f32;
    let rows = 94usize.div_ceil(per);
    let h = grid_top + rows as f32 * (cell_h + gap) - gap;
    (lines, grid_top, (grid_top, cell_w, cell_h, per), h)
}

/// A pangram at each size, and Basic Latin's glyphs, as an image in `color`. The sizes are the UI's text, drawn apart.
pub(super) struct FontSample {
    pub(super) image: Arc<RenderImage>,
    /// The picture's size: the widest sample line can pass the pane's width, and the pane scrolls to it.
    pub(super) w: f32,
    pub(super) h: f32,
    /// Each sample line's size and baseline, for its label; and the glyph grid's top, cell width, height and columns.
    pub(super) lines: Vec<(f32, f32)>,
    pub(super) grid: (f32, f32, f32, usize),
    /// The pane's room for it, with a gutter taken when it's taller than the pane.
    pub(super) content_w: f32,
}

/// Draws the samples for a pane `width` wide, under `above` of what's over them, in a view `view_h` tall. `None`: no
/// outlines to draw.
pub(super) fn font_sample(
    sfnt: &[u8],
    width: f32,
    above: f32,
    view_h: f32,
    color: &Rgba,
    svg: &crate::svg::Svg,
) -> Option<FontSample> {
    let face = ttf_parser::Face::parse(sfnt, 0).ok()?;
    let em = (face.units_per_em() as f32).max(1.);
    let (asc, desc) = (face.ascender() as f32 / em, -(face.descender() as f32) / em);
    let mut content_w = width;
    let mut laid = sample_layout(asc, desc, content_w);
    // The gutter's there only when the pane scrolls, and taking it can add a row.
    if above + laid.3 + PAD > view_h {
        content_w = width - GUTTER;
        laid = sample_layout(asc, desc, content_w);
    }
    let (lines, grid_top, grid, content_h) = laid;
    let (_, cell_w, cell_h, per) = grid;
    let mut d = String::new();
    let mut widest = content_w;
    let fallback = fallback_face();
    let faces: Vec<&ttf_parser::Face> = std::iter::once(&face).chain(fallback.as_ref()).collect();
    for (size, base) in &lines {
        widest = widest.max(LABEL_W + text_path(&faces, PANGRAM, *size, LABEL_W, *base, &mut d));
    }
    // A glyph's line box, centred in its box.
    let base = 1. + (cell_h - 2.) / 2. - (asc + desc) * 11. + asc * 22.;
    for (i, c) in ('\u{21}'..='\u{7e}').enumerate() {
        let (x, y) = ((i % per) as f32 * (cell_w + 2.), (i / per) as f32 * (cell_h + 2.) + grid_top);
        // One the font lacks is drawn in a fallback, as the web's grid shows it.
        let Some((face, id)) = glyph_in(&faces, c) else { continue };
        let k = 22. / (face.units_per_em() as f32).max(1.);
        let adv = face.glyph_hor_advance(id).unwrap_or(0) as f32 * k;
        if d.len() < MAX_OUTLINE_BYTES {
            face.outline_glyph(id, &mut Outline { d: &mut d, x: x + (cell_w - adv) / 2., y: y + base, k });
        }
    }
    let (w, h) = (widest.min(MAX_SAMPLE_PX).ceil(), content_h.min(MAX_SAMPLE_PX).ceil());
    let fill = format!(
        "#{:02x}{:02x}{:02x}",
        (color.r * 255.).round() as u8,
        (color.g * 255.).round() as u8,
        (color.b * 255.).round() as u8
    );
    let doc = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\"><path fill=\"{fill}\" fill-opacity=\"{}\" d=\"{d}\"/></svg>",
        color.a
    );
    let image = svg.render(doc.as_bytes(), 1.).ok()?;
    Some(FontSample { image, w, h, lines, grid, content_w })
}

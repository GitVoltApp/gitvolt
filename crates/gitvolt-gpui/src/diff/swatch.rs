//! The colour swatches Monaco draws before a colour value in any file (its default document colour provider,
//! `defaultDocumentColorsComputer.ts`, on for every language): `#rgb`, `#rgba`, `#rrggbb` and `#rrggbbaa` at a line's start
//! or after a quote or a space, and `rgb()`, `rgba()`, `hsl()`, `hsla()` with valid values. Each is a box 0.8 em square,
//! 0.2 em either side, inserted before the value (`ColorDetector`), at most 500 a file (`colorDecoratorsLimit`).

use gpui::*;
use regex::Regex;
use std::sync::LazyLock;

/// A file's most swatches (`colorDecoratorsLimit`).
pub(crate) const LIMIT: usize = 500;
/// The swatch's width and the margin on each side, in ems (`colorDecoratorInnerWidthInEm`, `…MarginInEm`).
pub(crate) const INNER_EM: f32 = 0.8;
pub(crate) const MARGIN_EM: f32 = 0.2;

const N: &str = r"(25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9][0-9]|[0-9])";
const HUE: &str = r"((?:360(?:\.0+)?|(?:36[0]|3[0-5][0-9]|[12][0-9][0-9]|[1-9]?[0-9])(?:\.\d+)?))";
const PCT: &str = r"(100(?:\.0+)?|\d{1,2}[.]\d*|\d{1,2})%";

static FUNCTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(rgb|rgba|hsl|hsla)(\([0-9\s,.%/]*\))").expect("valid"));
static RGB: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^\(\s*{N}\s*[\s,]\s*{N}\s*[\s,]\s*{N}\s*\)$")).expect("valid"));
static RGBA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^\(\s*{N}\s*[\s,]\s*{N}\s*[\s,]\s*{N}\s*(?:[\s,]|[\s]*/)\s*(0[.][0-9]+|[.][0-9]+|[01][.]|[01])\s*\)$"
    ))
    .expect("valid")
});
static HSL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^\(\s*{HUE}\s*[\s,]\s*{PCT}\s*[\s,]\s*{PCT}\s*\)$")).expect("valid"));
static HSLA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^\(\s*{HUE}\s*[\s,]\s*{PCT}\s*[\s,]\s*{PCT}\s*(?:[\s,]|[\s]*/)\s*(0[.][0-9]+|[.][0-9]+|[01][.]0*|[01])\s*\)$"
    ))
    .expect("valid")
});

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// A `#` colour's value: `digits` hex digits, 3, 4, 6 or 8 (`Color.Format.CSS.parseHex`).
fn hex(digits: &str) -> Option<Rgba> {
    let v: Vec<f32> = digits.chars().map(|c| c.to_digit(16).map(|d| d as f32)).collect::<Option<_>>()?;
    let (r, g, b, a) = match v.len() {
        3 => (v[0] * 17., v[1] * 17., v[2] * 17., 255.),
        4 => (v[0] * 17., v[1] * 17., v[2] * 17., v[3] * 17.),
        6 => (v[0] * 16. + v[1], v[2] * 16. + v[3], v[4] * 16. + v[5], 255.),
        8 => (v[0] * 16. + v[1], v[2] * 16. + v[3], v[4] * 16. + v[5], v[6] * 16. + v[7]),
        _ => return None,
    };
    Some(Rgba { r: r / 255., g: g / 255., b: b / 255., a: a / 255. })
}

/// HSL to RGB, as Monaco's `HSLA.toRGBA`, its channels rounded to whole values of 255.
fn hsl(h: f32, s: f32, l: f32, a: f32) -> Rgba {
    let channel = |p: f32, q: f32, mut t: f32| {
        if t < 0. {
            t += 1.;
        }
        if t > 1. {
            t -= 1.;
        }
        if t < 1. / 6. {
            p + (q - p) * 6. * t
        } else if t < 0.5 {
            q
        } else if t < 2. / 3. {
            p + (q - p) * (2. / 3. - t) * 6.
        } else {
            p
        }
    };
    let h = h / 360.;
    let (r, g, b) = if s == 0. {
        (l, l, l)
    } else {
        let q = if l < 0.5 { l * (1. + s) } else { l + s - l * s };
        let p = 2. * l - q;
        (channel(p, q, h + 1. / 3.), channel(p, q, h), channel(p, q, h - 1. / 3.))
    };
    let round = |v: f32| (v * 255.).round() / 255.;
    Rgba { r: round(r), g: round(g), b: round(b), a }
}

/// A function's colour from its parentheses (`rgb(…)` etc.).
fn function(name: &str, params: &str) -> Option<Rgba> {
    let nums = |re: &Regex| -> Option<Vec<f32>> {
        re.captures(params).map(|c| c.iter().skip(1).flatten().filter_map(|m| m.as_str().parse().ok()).collect())
    };
    match name {
        "rgb" => nums(&RGB).map(|v| Rgba { r: v[0] / 255., g: v[1] / 255., b: v[2] / 255., a: 1. }),
        "rgba" => nums(&RGBA).map(|v| Rgba { r: v[0] / 255., g: v[1] / 255., b: v[2] / 255., a: v[3] }),
        "hsl" => nums(&HSL).map(|v| hsl(v[0], v[1] / 100., v[2] / 100., 1.)),
        "hsla" => nums(&HSLA).map(|v| hsl(v[0], v[1] / 100., v[2] / 100., v[3])),
        _ => None,
    }
}

/// The colours in a line: each one's first byte and its value, in order.
pub(crate) fn swatches(line: &str) -> Vec<(u32, Rgba)> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    if line.contains('#') {
        for (at, _) in line.match_indices('#') {
            if line[..at].chars().next_back().is_some_and(|c| !matches!(c, '\'' | '"') && !c.is_whitespace()) {
                continue;
            }
            let digits = bytes[at + 1..].iter().take_while(|b| b.is_ascii_hexdigit()).count();
            let end = at + 1 + digits;
            if matches!(digits, 3 | 4 | 6 | 8)
                && !bytes.get(end).is_some_and(|b| is_word(*b))
                && let Some(c) = hex(&line[at + 1..end])
            {
                out.push((at as u32, c));
            }
        }
    }
    if line.contains("rgb") || line.contains("hsl") {
        for c in FUNCTION.captures_iter(line) {
            let (Some(whole), Some(name), Some(params)) = (c.get(0), c.get(1), c.get(2)) else { continue };
            if let Some(colour) = function(name.as_str(), params.as_str()) {
                out.push((whole.start() as u32, colour));
            }
        }
        out.sort_by_key(|s| s.0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn at(line: &str) -> Vec<u32> {
        swatches(line).into_iter().map(|s| s.0).collect()
    }

    #[test]
    fn hex_colours_after_a_space_a_quote_or_at_the_start() {
        assert_eq!(at("body { background: #0f172a; color: #e2e8f0; }"), [19, 35]);
        assert_eq!(at("<circle fill=\"#2f6fde\"/>"), [14]);
        assert_eq!(at("#fff"), [0]);
        assert_eq!(at("a:#fff; b(#fff) c#fff"), Vec::<u32>::new(), "only after a space or a quote");
        assert_eq!(at("x #abcd #abcde #abcdefg #12345678"), [2, 24]);
        assert_eq!(at("à#fff\u{a0}#fff"), [8], "the character before, not its last byte");
        let c = swatches("#ffd23f")[0].1;
        assert_eq!((c.r, c.g, c.b, c.a), (1., 210. / 255., 63. / 255., 1.));
        assert_eq!(swatches("'#0008'")[0].1.a, 136. / 255.);
    }

    #[test]
    fn functions_with_valid_values() {
        assert_eq!(at("color: rgb(255, 0, 0); x: rgba(0 0 0 / 0.5)"), [7, 26]);
        assert_eq!(at("rgb(256, 0, 0) rgb(1, 2) argb(1, 2, 3)"), Vec::<u32>::new());
        let c = swatches("hsl(120, 100%, 50%)")[0].1;
        assert_eq!((c.r, c.g, c.b), (0., 1., 0.));
        assert_eq!(swatches("hsla(0, 0%, 50%, .25)")[0].1.a, 0.25);
        assert_eq!(at("#000 rgb(1,2,3) #fff"), [0, 5, 16]);
    }
}

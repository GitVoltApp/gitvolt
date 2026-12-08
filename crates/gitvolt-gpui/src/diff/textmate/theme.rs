//! Editor themes: their token rules and editor colours, the embedded set, and the one new tokenizers colour with.

use super::{FONT_BOLD, FONT_ITALIC, FONT_UNDERLINE, Scope, ScopeId};
use serde_json::Value;
use std::sync::OnceLock;

/// A TextMate theme's token colours, resolved as `vscode-textmate` does: the longest dotted prefix
/// of a scope, the rule with the most specific parents, and a later rule over an earlier one.
pub(crate) struct Theme {
    rules: Vec<ThemeRule>,
    pub(super) default: (u32, u8),
    pub(crate) editor: EditorColors,
}

/// What an editor draws with besides its tokens: the theme's own, or Monaco's defaults (`assets/generate.mjs`).
pub(crate) struct EditorColors {
    pub(crate) foreground: crate::theme::Col,
    pub(crate) line_number: crate::theme::Col,
    pub(crate) line_number_active: crate::theme::Col,
    pub(crate) indent_guide: crate::theme::Col,
    pub(crate) whitespace: crate::theme::Col,
    pub(crate) cursor: crate::theme::Col,
    pub(crate) find_match: crate::theme::Col,
    pub(crate) find_highlight: crate::theme::Col,
    pub(crate) fold_icon: crate::theme::Col,
    pub(crate) line_highlight: Option<crate::theme::Col>,
    pub(crate) line_highlight_border: Option<crate::theme::Col>,
    /// The word under the caret's occurrences, and their border.
    pub(crate) word_highlight: crate::theme::Col,
    pub(crate) word_highlight_border: Option<crate::theme::Col>,
    /// The selection's occurrences: the theme's own, else Monaco's from the selection (`theme::Palette::of`).
    pub(crate) selection_highlight: Option<crate::theme::Col>,
    pub(crate) selection_highlight_border: Option<crate::theme::Col>,
    /// The occurrences' marks in the minimap (else the selection highlight's colour) and the overview ruler.
    pub(crate) minimap_occurrence: Option<crate::theme::Col>,
    /// The selection's lines and characters in the minimap: the theme's own, else the app's selection.
    pub(crate) minimap_selection: Option<crate::theme::Col>,
    pub(crate) ruler_word_highlight: crate::theme::Col,
}

struct ThemeRule {
    scope: String,
    parents: Vec<String>,
    color: Option<u32>,
    font: Option<u8>,
}

pub(super) fn scope_matches(scope: &str, pattern: &str) -> bool {
    scope == pattern
        || (scope.len() > pattern.len() && scope.starts_with(pattern) && scope.as_bytes()[pattern.len()] == b'.')
}

pub(super) fn parse_color(c: &str) -> Option<u32> {
    let hex = c.strip_prefix('#')?;
    u32::from_str_radix(hex.get(..6)?, 16).ok()
}

impl Theme {
    fn parse(json: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(json).ok()?;
        let e = &v["editor"];
        let col = |k: &str| e[k].as_str().and_then(crate::theme::Col::parse);
        let editor = EditorColors {
            foreground: col("foreground")?,
            line_number: col("lineNumber")?,
            line_number_active: col("lineNumberActive")?,
            indent_guide: col("indentGuide")?,
            whitespace: col("whitespace")?,
            cursor: col("cursor")?,
            find_match: col("findMatch")?,
            find_highlight: col("findMatchHighlight")?,
            fold_icon: col("foldIcon")?,
            line_highlight: col("lineHighlight"),
            line_highlight_border: col("lineHighlightBorder"),
            word_highlight: col("wordHighlight")?,
            word_highlight_border: col("wordHighlightBorder"),
            selection_highlight: col("selectionHighlight"),
            selection_highlight_border: col("selectionHighlightBorder"),
            minimap_occurrence: col("minimapOccurrence"),
            minimap_selection: col("minimapSelection"),
            ruler_word_highlight: col("rulerWordHighlight")?,
        };
        let mut rules = Vec::new();
        let mut default = (parse_color(v["foreground"].as_str()?)?, 0u8);
        for entry in v["tokenColors"].as_array()? {
            let color = entry["settings"]["foreground"].as_str().and_then(parse_color);
            let font = entry["settings"]["fontStyle"].as_str().map(|s| {
                s.split_ascii_whitespace().fold(0u8, |f, w| match w {
                    "italic" => f | FONT_ITALIC,
                    "bold" => f | FONT_BOLD,
                    "underline" => f | FONT_UNDERLINE,
                    _ => f,
                })
            });
            let scopes: Vec<String> = match &entry["scope"] {
                Value::String(s) => s.split(',').map(|x| x.trim().to_string()).collect(),
                Value::Array(a) => a.iter().filter_map(|x| x.as_str()).map(|x| x.trim().to_string()).collect(),
                _ => {
                    default = (color.unwrap_or(default.0), font.unwrap_or(default.1));
                    continue;
                }
            };
            for scope in scopes {
                let mut parts: Vec<String> = scope.split_ascii_whitespace().map(str::to_string).collect();
                let Some(leaf) = parts.pop() else { continue };
                parts.reverse();
                rules.push(ThemeRule { scope: leaf, parents: parts, color, font });
            }
        }
        Some(Self { rules, default, editor })
    }

    fn parents_match(scopes: &[Scope], from: Option<ScopeId>, parents: &[String]) -> bool {
        let mut at = from;
        for p in parents {
            loop {
                let Some(i) = at else { return false };
                at = scopes[i].parent;
                if scope_matches(&scopes[i].name, p) {
                    break;
                }
            }
        }
        true
    }

    /// `scope`'s style: `inherited`, with what the best rules set over it, attribute by attribute.
    pub(super) fn style_of(&self, scopes: &[Scope], scope: ScopeId, inherited: (u32, u8)) -> (u32, u8) {
        let name = &scopes[scope].name;
        let parent = scopes[scope].parent;
        // (dotted depth, parents' depth total, parents' count, order): the highest wins.
        let mut color: Option<(usize, usize, u32)> = None;
        let mut font: Option<(usize, usize, u8)> = None;
        for (order, r) in self.rules.iter().enumerate() {
            let _ = order;
            if !scope_matches(name, &r.scope) || !Self::parents_match(scopes, parent, &r.parents) {
                continue;
            }
            let rank = (r.scope.len(), r.parents.len());
            if let Some(c) = r.color
                && color.is_none_or(|(a, b, _)| rank >= (a, b))
            {
                color = Some((rank.0, rank.1, c));
            }
            if let Some(f) = r.font
                && font.is_none_or(|(a, b, _)| rank >= (a, b))
            {
                font = Some((rank.0, rank.1, f));
            }
        }
        (color.map_or(inherited.0, |c| c.2), font.map_or(inherited.1, |f| f.2))
    }
}

/// The editor themes the app themes name, as `assets/generate.mjs` writes them.
const EDITOR_THEMES: [(&str, &str); 10] = [
    ("dark-plus", include_str!("../../../assets/editor-themes/dark-plus.json")),
    ("light-plus", include_str!("../../../assets/editor-themes/light-plus.json")),
    ("monokai", include_str!("../../../assets/editor-themes/monokai.json")),
    ("darcula", include_str!("../../../assets/editor-themes/darcula.json")),
    ("dracula", include_str!("../../../assets/editor-themes/dracula.json")),
    ("one-dark-pro", include_str!("../../../assets/editor-themes/one-dark-pro.json")),
    ("solarized-dark", include_str!("../../../assets/editor-themes/solarized-dark.json")),
    ("solarized-light", include_str!("../../../assets/editor-themes/solarized-light.json")),
    ("github-dark-default", include_str!("../../../assets/editor-themes/github-dark-default.json")),
    ("nord", include_str!("../../../assets/editor-themes/nord.json")),
];

/// An editor theme, parsed once; an unknown name is Dark+.
pub(crate) fn theme_named(name: &str) -> &'static Theme {
    static THEMES: [OnceLock<Theme>; 10] = [const { OnceLock::new() }; 10];
    let i = EDITOR_THEMES.iter().position(|(n, _)| *n == name).unwrap_or(0);
    THEMES[i].get_or_init(|| Theme::parse(EDITOR_THEMES[i].1).expect("the embedded theme parses"))
}

/// The editor theme new tokenizers colour with: a worker reads it, so it isn't on the UI thread's palette.
static TOKEN_THEME: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(crate) fn set_token_theme(name: &str) {
    let i = EDITOR_THEMES.iter().position(|(n, _)| *n == name).unwrap_or(0);
    TOKEN_THEME.store(i, std::sync::atomic::Ordering::Relaxed);
}

/// The theme's default foreground: the colour of the text no token covers.
pub(super) fn token_theme() -> &'static Theme {
    theme_named(EDITOR_THEMES[TOKEN_THEME.load(std::sync::atomic::Ordering::Relaxed)].0)
}

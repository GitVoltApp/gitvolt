//! Rendered Markdown (`ui/src/markdown/`). `ast` is the tree (remark and its plugins), `safe` what's let through
//! (rehype-raw and rehype-sanitize), `boxes` its boxes (`markdown.css`), `layout` their places, `view` the element that
//! paints them and takes the mouse and the keyboard. `diff` is the rendered diff and `field` the comment box.

// Ported whole from the web UI's Markdown: not every part of it has a caller here yet.
#![allow(dead_code)]

pub(crate) mod ast;
pub(crate) mod attachments;
mod boxes;
pub(crate) mod complete;
mod diff;
pub(crate) mod emoji;
mod excerpt;
pub(crate) mod field;
pub(crate) mod files;
mod frontmatter;
mod layout;
pub(crate) mod links;
mod mermaid;
pub(crate) mod safe;
#[cfg(test)]
pub(crate) mod sample;
pub(crate) mod view;

/// What a suggestion replaces (`MdSuggestionBase`), from whoever renders the note.
#[derive(Clone)]
pub(crate) struct SuggestionBase {
    pub(crate) flavor: ast::Flavor,
    pub(crate) path: Option<String>,
    /// The language of the commented file.
    pub(crate) language: Option<String>,
    /// How many lines the comment's range has above its last one.
    pub(crate) span: u32,
    /// The comment's last line, 1-based.
    pub(crate) line: u32,
    pub(crate) lines: std::sync::Arc<dyn Fn(u32, u32) -> Option<Vec<String>> + Send + Sync>,
}

impl std::fmt::Debug for SuggestionBase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SuggestionBase({:?}:{})", self.path, self.line)
    }
}

impl SuggestionBase {
    /// GitLab's `suggestion:-N+M`; a plain one on GitHub and Forgejo the commented lines, on GitLab
    /// the last one alone (web: `suggestionOffset`).
    fn offset(&self, lang: &str) -> (u32, u32) {
        if let Some((a, b)) = lang.strip_prefix("suggestion:-").and_then(|r| r.split_once('+'))
            && let (Ok(a), Ok(b)) = (a.parse(), b.parse())
        {
            return (a, b);
        }
        (if self.flavor == ast::Flavor::Gitlab { 0 } else { self.span }, 0)
    }

    pub(crate) fn replaced(&self, lang: &str) -> Option<Vec<String>> {
        let (above, below) = self.offset(lang);
        let (from, to) = (self.line.checked_sub(above).filter(|f| *f >= 1)?, self.line + below);
        (self.lines)(from, to).filter(|l| l.len() as u32 == to - from + 1)
    }

    pub(crate) fn start(&self, lang: &str) -> u32 {
        self.line.saturating_sub(self.offset(lang).0)
    }
}

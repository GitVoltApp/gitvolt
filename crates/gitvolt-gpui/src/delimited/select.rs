//! Selecting the table's text (`TableGrid.tsx`'s `onCopy` and `selectedCells`): a press in a cell and a drag select text
//! in reading order across cells and rows, Shift+press extends it, a double press takes a word and a triple one the cell.
//! A copy across cells takes them tab-separated (quoted as spreadsheets expect), a row a line, from the parsed cells, so a
//! cell cut off by its column copies whole; within one cell, the text selected, its line breaks real ones.

use gpui::*;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// A place in the grid: its row (-1 the header), its column, and a character of the cell's shown text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Place {
    pub(crate) r: isize,
    pub(crate) c: usize,
    pub(crate) ch: usize,
}

/// The table's selection: where a press started it, where it's got to, and whether a drag is on.
#[derive(Debug, Default)]
pub(crate) struct TableSelection {
    anchor: Option<Place>,
    head: Option<Place>,
    dragging: bool,
}

impl TableSelection {
    /// Its ends in reading order; `None` when nothing is selected.
    fn range(&self) -> Option<(Place, Place)> {
        let (a, b) = (self.anchor?, self.head?);
        (a != b).then(|| if a <= b { (a, b) } else { (b, a) })
    }

    /// A press at `at`: `clicks` two a word, three or more the cell (`word` its text's word bounds), Shift extends.
    pub(crate) fn press(
        &mut self,
        at: Place,
        clicks: usize,
        shift: bool,
        word: impl FnOnce() -> Range<usize>,
        len: usize,
    ) {
        match clicks {
            2 => {
                let w = word();
                self.anchor = Some(Place { ch: w.start, ..at });
                self.head = Some(Place { ch: w.end, ..at });
            }
            n if n >= 3 => {
                self.anchor = Some(Place { ch: 0, ..at });
                self.head = Some(Place { ch: len, ..at });
            }
            _ if shift && self.anchor.is_some() => self.head = Some(at),
            _ => {
                self.anchor = Some(at);
                self.head = Some(at);
            }
        }
        self.dragging = clicks < 2;
    }

    /// The pointer over `at`: a drag goes on there, or ends if the button's up. Whether the selection changed.
    pub(crate) fn drag(&mut self, at: Place, pressed: bool) -> bool {
        if !self.dragging {
            return false;
        }
        if !pressed {
            self.dragging = false;
            return false;
        }
        let moved = self.head != Some(at);
        self.head = Some(at);
        moved
    }

    /// The characters of cell (`r`, `c`) the selection covers, its shown text `len` characters long.
    pub(crate) fn cell_chars(&self, r: isize, c: usize, len: usize) -> Option<Range<usize>> {
        let (a, b) = self.range()?;
        let (here, from, to) = ((r, c), (a.r, a.c), (b.r, b.c));
        if here < from || here > to {
            return None;
        }
        let start = if here == from { a.ch.min(len) } else { 0 };
        let end = if here == to { b.ch.min(len) } else { len };
        (start < end).then_some(start..end)
    }

    /// What a copy takes (`selectedCells`), the rows' cells by row (-1 the header). `None`: nothing selected.
    pub(crate) fn text<'a>(&self, cells: impl Fn(isize) -> &'a [String]) -> Option<String> {
        let (a, b) = self.range()?;
        // A selection that ends at a cell's very start leaves that cell out (the previous one, or the row before, ends it).
        let end: (isize, Option<usize>) = if b.ch > 0 {
            (b.r, Some(b.c))
        } else if b.c > 0 {
            (b.r, Some(b.c - 1))
        } else {
            (b.r - 1, None)
        };
        if end.0 < a.r {
            return None;
        }
        if end.0 == a.r && end.1.is_some_and(|c| c <= a.c) {
            if end.1 != Some(a.c) {
                return None;
            }
            let cell = cells(a.r).get(a.c).map_or("", String::as_str);
            return Some(cell_slice(cell, a.ch, b.ch));
        }
        let mut lines = Vec::new();
        for r in a.r..=end.0 {
            let row = cells(r);
            let from = if r == a.r { a.c } else { 0 };
            let to = match end {
                (er, Some(c)) if er == r => c,
                _ => row.len().saturating_sub(1),
            };
            lines.push(
                (from..=to).map(|c| copy_cell(row.get(c).map_or("", String::as_str))).collect::<Vec<_>>().join("\t"),
            );
        }
        Some(lines.join("\n"))
    }
}

/// A cell as a spreadsheet takes it: quoted (its quotes doubled) when it holds a tab, a line break or a quote (`copyCell`).
fn copy_cell(cell: &str) -> String {
    if cell.contains(['\t', '\n', '\r', '"']) { format!("\"{}\"", cell.replace('"', "\"\"")) } else { cell.to_string() }
}

/// The part of `cell` between two characters of its shown text (each line break one ↵), with its real line breaks
/// (`cellSlice`).
fn cell_slice(cell: &str, from: usize, to: usize) -> String {
    let mut out = String::new();
    let mut rest = cell;
    let mut shown = 0;
    while let Some(ch) = rest.chars().next() {
        let len = if rest.starts_with("\r\n") { 2 } else { ch.len_utf8() };
        if shown >= from && shown < to {
            out.push_str(&rest[..len]);
        }
        rest = &rest[len..];
        shown += 1;
    }
    out
}

/// The word around character `ch` of `text`, in characters.
pub(crate) fn word_at(text: &str, ch: usize) -> Range<usize> {
    let mut start = 0;
    for w in text.split_word_bounds() {
        let n = w.chars().count();
        if ch < start + n || start + n == text.chars().count() {
            return start..start + n;
        }
        start += n;
    }
    start..start
}

/// The character of `text` (laid out in `layout`) at `position`: the pointer's height counts as the text's line.
pub(crate) fn char_at(layout: &TextLayout, text: &str, position: Point<Pixels>) -> usize {
    let b = layout.bounds();
    let at = point(position.x, b.center().y);
    let byte = layout.index_for_position(at).unwrap_or_else(|i| i).min(text.len());
    text[..text.floor_char_boundary(byte)].chars().count()
}

/// A range of characters of `text` as bytes.
pub(crate) fn char_bytes(text: &str, chars: Range<usize>) -> Range<usize> {
    let byte = |n: usize| text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
    byte(chars.start)..byte(chars.end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn rows() -> Vec<Vec<String>> {
        let s = |v: &[&str]| v.iter().map(|c| c.to_string()).collect::<Vec<_>>();
        vec![s(&["a", "b"]), s(&["1", "2", "3"]), s(&["4", "5", "6"]), s(&["x\ty", "line 1\nline 2", "say \"hi\""])]
    }

    fn sel(a: (isize, usize, usize), b: (isize, usize, usize)) -> TableSelection {
        let p = |(r, c, ch): (isize, usize, usize)| Place { r, c, ch };
        TableSelection { anchor: Some(p(a)), head: Some(p(b)), dragging: false }
    }

    fn copy(s: &TableSelection) -> Option<String> {
        let rows = rows();
        s.text(|r| rows.get((r + 1) as usize).map_or(&[][..], |v| v.as_slice()))
    }

    #[test]
    fn a_selection_across_cells_copies_them_tab_separated_a_row_a_line() {
        assert_eq!(copy(&sel((0, 0, 0), (0, 2, 1))).as_deref(), Some("1\t2\t3"));
        // Backwards, from the third cell of the second row to the middle of the first row's second.
        assert_eq!(copy(&sel((1, 2, 1), (0, 1, 0))).as_deref(), Some("2\t3\n4\t5\t6"));
        assert_eq!(copy(&sel((-1, 1, 0), (0, 0, 1))).as_deref(), Some("b\n1"));
    }

    #[test]
    fn it_leaves_out_the_cell_or_row_a_selection_ends_at_the_very_start_of() {
        assert_eq!(copy(&sel((0, 0, 0), (0, 2, 0))).as_deref(), Some("1\t2"));
        assert_eq!(copy(&sel((0, 1, 0), (1, 0, 0))).as_deref(), Some("2\t3"));
    }

    #[test]
    fn cells_with_tabs_breaks_or_quotes_are_quoted() {
        assert_eq!(
            copy(&sel((2, 0, 0), (2, 2, 3))).as_deref(),
            Some("\"x\ty\"\t\"line 1\nline 2\"\t\"say \"\"hi\"\"\"")
        );
    }

    #[test]
    fn within_one_cell_the_text_selected_with_its_real_breaks() {
        assert_eq!(copy(&sel((0, 1, 0), (0, 1, 1))).as_deref(), Some("2"));
        // "line 1↵line 2": the ↵ is the line break.
        assert_eq!(copy(&sel((2, 1, 5), (2, 1, 8))).as_deref(), Some("1\nl"));
        assert_eq!(copy(&sel((0, 1, 0), (0, 1, 0))), None);
    }

    #[test]
    fn a_cell_shows_the_part_selected() {
        let s = sel((0, 1, 1), (1, 0, 2));
        assert_eq!(s.cell_chars(0, 0, 3), None);
        assert_eq!(s.cell_chars(0, 1, 3), Some(1..3));
        assert_eq!(s.cell_chars(0, 2, 3), Some(0..3));
        assert_eq!(s.cell_chars(1, 0, 3), Some(0..2));
        assert_eq!(s.cell_chars(1, 1, 3), None);
    }

    #[test]
    fn a_double_press_takes_a_word_and_a_drag_extends() {
        assert_eq!(word_at("one two", 5), 4..7);
        assert_eq!(word_at("one two", 1), 0..3);
        let mut s = TableSelection::default();
        let at = |ch| Place { r: 0, c: 0, ch };
        s.press(at(1), 1, false, || 0..0, 7);
        assert!(s.drag(at(4), true));
        assert_eq!(s.cell_chars(0, 0, 7), Some(1..4));
        assert!(!s.drag(at(6), false), "the button's up: the drag is over");
        assert!(!s.drag(at(6), true));
        s.press(at(5), 1, true, || 0..0, 7);
        assert_eq!(s.cell_chars(0, 0, 7), Some(1..5));
        s.press(at(5), 3, false, || 0..0, 7);
        assert_eq!(s.cell_chars(0, 0, 7), Some(0..7));
    }
}

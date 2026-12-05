//! A CSV or TSV file as a table (`ui/src/table/`): File View's table, Diff View's table diff with its rows lined up, and
//! the toolbar's `Source | Table`, a pick of its own kept app-wide (`tableView`). The first row is the header; every row is
//! one line (a cell's line breaks show as ↵, a long cell is cut with an ellipsis), only the rows in view are drawn, and a
//! file past the limits shows its source, the toggle saying why.

use crate::app::GitVolt;
use crate::details::{FileChange, segment, segmented};
use crate::diff::model::{RulerCache, Same};
use crate::diff::view::{DiffState, ViewKind};
use crate::theme;
use crate::ui::scrollbar::{self, OneAxis};
use crate::ui::tooltip::tip;
use gpui::prelude::*;
use gpui::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

mod select;

/// Over this many characters (UTF-16 units, as the web counts; about 8 MB), a file shows its source rather than a table (`TABLE_MAX_CHARS`).
const TABLE_MAX_CHARS: usize = 8 * 1024 * 1024;
const TABLE_TOO_LARGE: &str = "Over 8 MB: the source shows instead of the table";
/// Over this many columns, the source shows instead: every row draws all its cells.
const MAX_COLUMNS: usize = 500;
const TOO_MANY_COLUMNS: &str = "Over 500 columns: the source shows instead of the table";
/// Over this many rows a side, Diff View shows the source diff instead of the table diff.
const TABLE_DIFF_MAX_ROWS: usize = 50_000;
const TABLE_DIFF_TOO_LARGE: &str = "Over 50,000 rows: the source diff shows instead";
/// Lining rows up that takes longer than this gives up, for the source diff.
const TABLE_DIFF_BUDGET: Duration = Duration::from_millis(750);
const TABLE_DIFF_GAVE_UP: &str = "Too many changes to line up by row: the source diff shows instead";
/// Why the text-diff tools are off while a table diff shows (`DiffToolbar`'s).
pub(crate) const TABLE_MODE_TIP: &str =
    "The table diff lines rows up in one column: pick Source for Hunk, Inline or Split";
pub(crate) const TABLE_WHITESPACE_TIP: &str = "The table diff compares cells exactly";
pub(crate) const TABLE_WRAP_TIP: &str = "Table cells stay on one line";
/// A column's width in characters: at least, at most (a longer cell is cut off with an ellipsis).
const MIN_CH: f32 = 3.;
const MAX_CH: f32 = 40.;
/// Rows looked at for widths and alignment: the first ones, and as many from the end.
const SAMPLE_ROWS: usize = 500;
/// A cell's padding, both sides, and its right border (`CELL_PAD`).
const CELL_PAD: f32 = 17.;

thread_local! {
    /// Source picked over Table, app-wide (the web's `diffPrefs.tableView`), for each file opened.
    static SOURCE_PICKED: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn source_picked() -> bool {
    SOURCE_PICKED.with(Cell::get)
}

/// From the layout file's `prefs`.
pub(crate) fn load_pick(prefs: &serde_json::Value) {
    SOURCE_PICKED.with(|c| c.set(prefs["tableView"] == "source"));
}

/// A `.csv` or `.tsv` path's delimiter; `None` for any other file.
pub(crate) fn delimiter_of(path: &str) -> Option<u8> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    match ext.to_ascii_lowercase().as_str() {
        "csv" => Some(b','),
        "tsv" => Some(b'\t'),
        _ => None,
    }
}

/// A diff's delimiter: the new path's, else the old one's (a rename to or from a table name). File View: the path's.
pub(crate) fn delimiter_for(file: &FileChange, view: ViewKind) -> Option<u8> {
    delimiter_of(&file.path)
        .or_else(|| if view == ViewKind::Diff { file.old_path.as_deref().and_then(delimiter_of) } else { None })
}

/// RFC 4180, leniently, as `parseDelimited`: a quoted field holds delimiters, line breaks and doubled quotes; rows end at
/// CRLF, LF or a lone CR; a leading BOM is dropped; rows may have any number of cells; a quote inside an unquoted field is
/// text; text after a closing quote joins the field; an unclosed quote runs to the end; a final line break starts no row.
/// It stops after `max_rows` rows.
fn parse_delimited(text: &str, delimiter: u8, max_rows: usize) -> Vec<Vec<String>> {
    let b = text.as_bytes();
    let n = b.len();
    let mut rows = Vec::new();
    let mut i = if text.starts_with('\u{feff}') { 3 } else { 0 };
    if i >= n {
        return rows;
    }
    let field_end = |mut i: usize| {
        while i < n && b[i] != delimiter && b[i] != b'\n' && b[i] != b'\r' {
            i += 1;
        }
        i
    };
    let mut row = Vec::new();
    loop {
        // A delimiter that ends the text leaves an empty last field.
        let field = if i >= n {
            String::new()
        } else if b[i] == b'"' {
            let mut out = String::new();
            i += 1;
            let mut from = i;
            loop {
                match memchr::memchr(b'"', &b[i..]).map(|q| q + i) {
                    None => {
                        out.push_str(&text[from..]);
                        i = n;
                        break;
                    }
                    Some(q) if b.get(q + 1) == Some(&b'"') => {
                        out.push_str(&text[from..=q]);
                        i = q + 2;
                        from = i;
                    }
                    Some(q) => {
                        out.push_str(&text[from..q]);
                        i = q + 1;
                        break;
                    }
                }
            }
            // Anything up to the next delimiter or line break joins the field.
            let end = field_end(i);
            out.push_str(&text[i..end]);
            i = end;
            out
        } else {
            let end = field_end(i);
            let f = text[i..end].to_string();
            i = end;
            f
        };
        row.push(field);
        if i >= n {
            rows.push(row);
            break;
        }
        if b[i] == delimiter {
            i += 1;
            continue;
        }
        rows.push(std::mem::take(&mut row));
        if rows.len() >= max_rows {
            break;
        }
        i += if b[i] == b'\r' && b.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
        if i >= n {
            break;
        }
    }
    rows
}

/// A cell that reads as a number: an integer, a decimal, an exponent, a sign, thousands separators, a trailing percent.
fn is_numeric(cell: &str) -> bool {
    static NUMBER: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    NUMBER
        .get_or_init(|| {
            regex::Regex::new(r"^[-+]?(?:(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d*)?|\.\d+)(?:[eE][-+]?\d+)?%?$")
                .expect("a pattern")
        })
        .is_match(cell.trim())
}

/// A parsed file: its header (the first row) and the rows under it. `truncated`: more rows than asked for.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Table {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    truncated: bool,
}

fn parse_table(text: &str, delimiter: u8, max_rows: usize) -> Table {
    let mut cells = parse_delimited(text, delimiter, max_rows.saturating_add(2));
    let header = if cells.is_empty() { Vec::new() } else { cells.remove(0) };
    let truncated = cells.len() > max_rows;
    cells.truncate(max_rows);
    Table { header, rows: cells, truncated }
}

fn column_count<'a>(header: &[String], rows: impl IntoIterator<Item = &'a Vec<String>>) -> usize {
    rows.into_iter().map(Vec::len).fold(header.len(), usize::max)
}

/// A cell's text on its one line: each line break is a ↵.
fn display_cell(cell: &str) -> String {
    cell.replace("\r\n", "↵").replace(['\r', '\n'], "↵")
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Column {
    /// Width in characters of the table's text.
    ch: f32,
    /// Every sampled cell that isn't empty is a number: right-aligned, monospace.
    numeric: bool,
}

/// The most cells of a column measured, the longest first (by characters): bounds the work on a wide sample.
const MEASURED_CELLS: usize = 100;

/// A text's width on its one line, in characters of the table's text (its "0"): `bold` the header, `mono` a numeric
/// column. One a character without a font (`char_measure`).
type Measure<'a> = &'a dyn Fn(&str, bool, bool) -> f32;

fn char_measure(text: &str, _: bool, _: bool) -> f32 {
    text.chars().count() as f32
}

/// Each column's width and alignment from the header and a sample of rows (`measureColumns`): the header and the
/// longest cells measured, up to a tenth.
fn measure_columns(header: &[String], rows: &[&Vec<String>], measure: Measure) -> Vec<Column> {
    let some: Vec<&Vec<String>> = if rows.len() <= SAMPLE_ROWS * 2 {
        rows.to_vec()
    } else {
        rows[..SAMPLE_ROWS].iter().chain(&rows[rows.len() - SAMPLE_ROWS..]).copied().collect()
    };
    let count = column_count(header, some.iter().copied()).max(column_count(header, rows.iter().copied()));
    (0..count)
        .map(|c| {
            let (mut numbers, mut text) = (0, 0);
            let mut cells: Vec<(usize, &str)> = Vec::new();
            for r in &some {
                let cell = r.get(c).map_or("", String::as_str);
                if cell.is_empty() {
                    continue;
                }
                if is_numeric(cell) {
                    numbers += 1
                } else {
                    text += 1
                }
                cells.push((cell.chars().count(), cell));
            }
            let numeric = numbers > 0 && text == 0;
            cells.sort_by_key(|c| std::cmp::Reverse(c.0));
            cells.dedup_by(|a, b| a.1 == b.1);
            let head = header.get(c).map_or(0., |h| {
                measure(&display_cell(h).chars().take(2 * MAX_CH as usize).collect::<String>(), true, numeric)
            });
            let widest = cells
                .iter()
                .take(MEASURED_CELLS)
                .map(|(_, cell)| {
                    measure(&display_cell(cell).chars().take(2 * MAX_CH as usize).collect::<String>(), false, numeric)
                })
                .fold(0., f32::max);
            Column { ch: ((widest.max(head) * 10. - 1e-4).ceil() / 10.).clamp(MIN_CH, MAX_CH), numeric }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowKind {
    Same,
    Added,
    Removed,
}

/// One row of the table diff: its 1-based row numbers on each side (the header isn't counted); on a removed row and the
/// added row it became, which cells differ; `header`: the old header, removed.
#[derive(Debug, Clone, PartialEq)]
struct DiffRow {
    kind: RowKind,
    cells: Vec<String>,
    old: Option<usize>,
    new: Option<usize>,
    changed: Option<Vec<bool>>,
    header: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TableDiff {
    header: Vec<String>,
    /// The header's cells that differ from the old header's; `None` when it didn't change.
    header_changed: Option<Vec<bool>>,
    rows: Vec<DiffRow>,
    /// Where each change starts: the index in `rows` of each run of changes' first row.
    pub(crate) changes: Vec<usize>,
}

fn changed_cells(a: &[String], b: &[String]) -> Vec<bool> {
    (0..a.len().max(b.len()))
        .map(|i| a.get(i).map_or("", String::as_str) != b.get(i).map_or("", String::as_str))
        .collect()
}

/// A removed and an added row are the same row changed (a pair, its changed cells marked): never a one-cell row; a wider
/// one when a cell that isn't empty is the same in both.
fn same_row(a: &[String], b: &[String]) -> bool {
    a.len().max(b.len()) >= 2 && a.iter().zip(b).any(|(x, y)| !x.is_empty() && x == y)
}

/// `old`'s rows lined up with `new`'s, the header apart. `None` when lining up took over its budget (web: `diffTables`).
fn diff_tables(old: &Table, new: &Table, budget: Duration) -> Option<TableDiff> {
    let has_new = !new.header.is_empty() || !new.rows.is_empty();
    let header = if has_new { new.header.clone() } else { old.header.clone() };
    let mut rows = Vec::new();
    let mut header_changed = None;
    if has_new && !old.header.is_empty() && old.header != new.header {
        let changed = changed_cells(&old.header, &new.header);
        rows.push(DiffRow {
            kind: RowKind::Removed,
            cells: old.header.clone(),
            old: None,
            new: None,
            changed: Some(changed.clone()),
            header: true,
        });
        header_changed = Some(changed);
    }
    let (a, b) = row_ids(&old.rows, &new.rows);
    let started = Instant::now();
    let ops = similar::capture_diff_slices_deadline(similar::Algorithm::Myers, &a, &b, Some(started + budget));
    if started.elapsed() > budget {
        return None;
    }
    let (mut removed, mut added): (Vec<usize>, Vec<usize>) = (Vec::new(), Vec::new());
    let flush = |removed: &mut Vec<usize>, added: &mut Vec<usize>, rows: &mut Vec<DiffRow>| {
        for i in 0..removed.len().max(added.len()) {
            let (r, a) = (removed.get(i).copied(), added.get(i).copied());
            let pair = matches!((r, a), (Some(r), Some(a)) if same_row(&old.rows[r], &new.rows[a]));
            let changed = if pair {
                Some(changed_cells(&old.rows[r.expect("paired")], &new.rows[a.expect("paired")]))
            } else {
                None
            };
            if let Some(r) = r {
                rows.push(DiffRow {
                    kind: RowKind::Removed,
                    cells: old.rows[r].clone(),
                    old: Some(r + 1),
                    new: None,
                    changed: changed.clone(),
                    header: false,
                });
            }
            if let Some(a) = a {
                rows.push(DiffRow {
                    kind: RowKind::Added,
                    cells: new.rows[a].clone(),
                    old: None,
                    new: Some(a + 1),
                    changed: changed.clone(),
                    header: false,
                });
            }
        }
        removed.clear();
        added.clear();
    };
    for op in ops {
        match op {
            similar::DiffOp::Equal { old_index, new_index, len } => {
                flush(&mut removed, &mut added, &mut rows);
                for k in 0..len {
                    rows.push(DiffRow {
                        kind: RowKind::Same,
                        cells: new.rows[new_index + k].clone(),
                        old: Some(old_index + k + 1),
                        new: Some(new_index + k + 1),
                        changed: None,
                        header: false,
                    });
                }
            }
            similar::DiffOp::Delete { old_index, old_len, .. } => removed.extend(old_index..old_index + old_len),
            similar::DiffOp::Insert { new_index, new_len, .. } => added.extend(new_index..new_index + new_len),
            similar::DiffOp::Replace { old_index, old_len, new_index, new_len } => {
                removed.extend(old_index..old_index + old_len);
                added.extend(new_index..new_index + new_len);
            }
        }
    }
    flush(&mut removed, &mut added, &mut rows);
    let changes = (0..rows.len())
        .filter(|&i| rows[i].kind != RowKind::Same && (i == 0 || rows[i - 1].kind == RowKind::Same))
        .collect();
    Some(TableDiff { header, header_changed, rows, changes })
}

/// Rows as numbers, one per distinct row, which compare faster than their text.
fn row_ids<'a>(a: &'a [Vec<String>], b: &'a [Vec<String>]) -> (Vec<usize>, Vec<usize>) {
    let mut ids: std::collections::HashMap<&'a Vec<String>, usize> = std::collections::HashMap::new();
    let mut id_of = |r: &'a Vec<String>| {
        let next = ids.len();
        *ids.entry(r).or_insert(next)
    };
    let left: Vec<usize> = a.iter().map(&mut id_of).collect();
    let right: Vec<usize> = b.iter().map(&mut id_of).collect();
    (left, right)
}

/// File View's table of `text`, or why its source shows instead.
fn file_table(text: &str, delimiter: u8) -> Result<Table, &'static str> {
    if crate::format::longer_than_utf16(text, TABLE_MAX_CHARS) {
        return Err(TABLE_TOO_LARGE);
    }
    let table = parse_table(text, delimiter, usize::MAX - 2);
    if column_count(&table.header, &table.rows) > MAX_COLUMNS {
        return Err(TOO_MANY_COLUMNS);
    }
    Ok(table)
}

/// The table diff of two texts, or why the source diff shows instead.
fn table_diff_of(old: &str, new: &str, delimiter: u8) -> Result<TableDiff, &'static str> {
    if crate::format::longer_than_utf16(old, TABLE_MAX_CHARS) || crate::format::longer_than_utf16(new, TABLE_MAX_CHARS)
    {
        return Err(TABLE_TOO_LARGE);
    }
    let (a, b) = (parse_table(old, delimiter, TABLE_DIFF_MAX_ROWS), parse_table(new, delimiter, TABLE_DIFF_MAX_ROWS));
    if a.truncated || b.truncated {
        return Err(TABLE_DIFF_TOO_LARGE);
    }
    if column_count(&a.header, &a.rows) > MAX_COLUMNS || column_count(&b.header, &b.rows) > MAX_COLUMNS {
        return Err(TOO_MANY_COLUMNS);
    }
    diff_tables(&a, &b, TABLE_DIFF_BUDGET).ok_or(TABLE_DIFF_GAVE_UP)
}

/// What a CSV or TSV body shows: its table, its table diff, or why it's the source.
pub(crate) enum Shown {
    File(Table),
    Diff(TableDiff),
    Note(&'static str),
}

/// The parse of what's shown, kept while the same text and view are (`DiffState::table`).
pub(crate) struct Cached {
    /// The texts it was parsed from, held so that a new text can't be taken for them at their address.
    key: ((std::sync::Arc<str>, std::sync::Arc<str>), ViewKind),
    shown: Rc<Shown>,
    /// Measured in the UI font when first drawn, under that font's "0" width: another font or size measures them again.
    columns: Option<(u32, Rc<Vec<Column>>)>,
}

pub(crate) type TableCache = RefCell<Option<Cached>>;

impl DiffState {
    /// The table this file shows, worked out once per text and view. `None`: not a table file, or not loaded as text.
    pub(crate) fn table_shown(&self) -> Option<Rc<Shown>> {
        let delimiter = delimiter_for(&self.file, self.view)?;
        let data = self.data.as_ref()?;
        let (old, new) = data.raw.clone()?;
        if self.hex.is_some() || self.image.is_some() || self.notice.is_some() {
            return None;
        }
        if let Some(c) = self.table.borrow_mut().as_mut().filter(|c| c.key.1 == self.view) {
            let ((o, n), _) = &c.key;
            let same = std::sync::Arc::ptr_eq(o, &old) && std::sync::Arc::ptr_eq(n, &new);
            // The same texts read again or built anew (the source under the table): the parse stays.
            if same || (**o == *old && **n == *new) {
                c.key.0 = (old, new);
                return Some(c.shown.clone());
            }
        }
        let key = ((old.clone(), new.clone()), self.view);
        let shown = if self.view == ViewKind::File {
            let text = if new.is_empty() && !old.is_empty() { old } else { new };
            file_table(&text, delimiter).map_or_else(Shown::Note, Shown::File)
        } else {
            table_diff_of(&old, &new, delimiter).map_or_else(Shown::Note, Shown::Diff)
        };
        let shown = Rc::new(shown);
        *self.table.borrow_mut() = Some(Cached { key, shown: shown.clone(), columns: None });
        Some(shown)
    }

    /// The shown table's columns, measured once in the UI font (`measure`) while its "0" is `unit` wide.
    fn table_columns(&self, measure: Measure, unit: f32) -> Rc<Vec<Column>> {
        let mut cache = self.table.borrow_mut();
        let Some(c) = cache.as_mut() else { return Rc::default() };
        if let Some((_, cols)) = c.columns.as_ref().filter(|(u, _)| *u == unit.to_bits()) {
            return cols.clone();
        }
        let cols = Rc::new(match &*c.shown {
            Shown::File(t) => measure_columns(&t.header, &t.rows.iter().collect::<Vec<_>>(), measure),
            Shown::Diff(d) => measure_columns(&d.header, &d.rows.iter().map(|r| &r.cells).collect::<Vec<_>>(), measure),
            Shown::Note(_) => Vec::new(),
        });
        c.columns = Some((unit.to_bits(), cols.clone()));
        cols
    }

    /// What a copy takes of the table's selection; `None` when no table shows or nothing of it is selected.
    pub(crate) fn table_selected_text(&self) -> Option<String> {
        if !self.shows_table() {
            return None;
        }
        let shown = self.table_shown()?;
        let sel = self.table_view.sel.borrow();
        match &*shown {
            Shown::File(t) => {
                sel.text(|r| if r < 0 { &t.header } else { t.rows.get(r as usize).map_or(&[][..], Vec::as_slice) })
            }
            Shown::Diff(d) => sel.text(|r| {
                if r < 0 { &d.header } else { d.rows.get(r as usize).map_or(&[][..], |row| row.cells.as_slice()) }
            }),
            Shown::Note(_) => None,
        }
    }

    /// The table shows in the editor's place: Table picked, and nothing kept it from being one.
    pub(crate) fn shows_table(&self) -> bool {
        !self.table_source && self.table_shown().is_some_and(|s| !matches!(*s, Shown::Note(_)))
    }

    /// For the benchmark: the table's rows scrolled to `y`. `None` when no table shows, else whether that's their end.
    pub(crate) fn scroll_table_to(&self, y: f32) -> Option<bool> {
        if !self.shows_table() {
            return None;
        }
        let handle = self.table_view.scroll.0.borrow().base_handle.clone();
        handle.set_offset(point(px(0.), px(-y)));
        Some(px(y) >= handle.max_offset().y)
    }
}

impl GitVolt {
    pub(crate) fn pick_table(&mut self, source: bool, cx: &mut Context<Self>) {
        crate::md::files::end_source_for(None);
        SOURCE_PICKED.with(|c| c.set(source));
        if !self.prefs.is_object() {
            self.prefs = serde_json::json!({});
        }
        self.prefs["tableView"] = serde_json::json!(if source { "source" } else { "rendered" });
        self.save_layout();
        self.with_diff(cx, |d| d.table_source = source);
    }
}

/// `Source | Table`, Markdown's control with its own pick; a file that can't be a table is Source, and Table says why.
pub(crate) fn view_toggle(diff: &DiffState, cx: &mut Context<GitVolt>) -> AnyElement {
    let note = diff.table_shown().and_then(|s| if let Shown::Note(n) = *s { Some(n) } else { None });
    let source = diff.table_source || note.is_some();
    let table = segment("table-rendered", "Table", !source, note.is_none())
        .when(note.is_none(), |d| d.on_click(cx.listener(|this, _, _, cx| this.pick_table(false, cx))));
    let table = match note {
        Some(n) => tip(n, table).into_any_element(),
        None => table.into_any_element(),
    };
    segmented(vec![
        segment("table-source", "Source", source, true)
            .on_click(cx.listener(|this, _, _, cx| this.pick_table(true, cx)))
            .into_any_element(),
        table,
    ])
    .into_any_element()
}

/// The table's text size: the editor's, as the web's `CsvTable` takes it (`useEditorFontPx`).
fn font_px() -> f32 {
    crate::metrics::editor_font_size()
}

/// One line and its padding (web: `rowHeight`).
fn row_h() -> f32 {
    (font_px() * 1.75).ceil()
}

thread_local! {
    /// The table's `ch`: its "0" in the UI font at the table's size, measured as it's drawn; and the monospace one's.
    static CH: Cell<(f32, f32)> = const { Cell::new((7., 8.)) };
}

fn ch_px() -> f32 {
    CH.with(Cell::get).0
}

fn mono_ch() -> f32 {
    CH.with(Cell::get).1
}

/// The gutter's width: its numbers' characters in the monospace font, 8 px a number and 8 more (`gutterPx`).
fn gutter_w(gutter: &[usize]) -> f32 {
    gutter.iter().map(|d| *d as f32 * mono_ch()).sum::<f32>() + gutter.len() as f32 * 8. + 8.
}

/// The grid's tracks as CSS lays out `minmax(calc(Nch + 17px), Nfr)` in `width` (the gutter's track fixed): each column
/// at least its content, and a pane wider than that shared out by the columns' widths. Then whole pixels.
fn track_widths(columns: &[Column], unit: f32, gutter: f32, width: f32) -> Vec<f32> {
    let mins: Vec<f32> = columns.iter().map(|c| c.ch * unit + CELL_PAD).collect();
    let mut flexible: Vec<bool> = vec![true; columns.len()];
    let room = (width - gutter).max(0.);
    // A track whose minimum beats its share is sized at its minimum, and the share worked out again without it.
    loop {
        let fixed: f32 = mins.iter().zip(&flexible).filter(|(_, f)| !**f).map(|(m, _)| m).sum();
        let flex: f32 = columns.iter().zip(&flexible).filter(|(_, f)| **f).map(|(c, _)| c.ch).sum();
        if flex <= 0. {
            break;
        }
        let fr = (room - fixed).max(0.) / flex;
        let mut changed = false;
        for (i, c) in columns.iter().enumerate() {
            if flexible[i] && mins[i] > c.ch * fr {
                flexible[i] = false;
                changed = true;
            }
        }
        if !changed {
            return columns
                .iter()
                .enumerate()
                .map(|(i, c)| if flexible[i] { (c.ch * fr).floor() } else { mins[i].ceil() })
                .collect();
        }
    }
    mins.iter().map(|m| m.ceil()).collect()
}

/// A row of the grid: its numbers in the gutter, its cells, and in a diff how it changed.
struct GridRow<'a> {
    nums: [Option<usize>; 2],
    cells: &'a [String],
    kind: RowKind,
    changed: Option<&'a [bool]>,
    old_head: bool,
    /// Its index (-1 the header), where its cells' text selects (`select`).
    at: isize,
}

/// `.csv-row`: the gutter (`.csv-gutter`) and the cells (`.csv-cell`), tinted as a diff's row; the header row's
/// (`.csv-head`) on the panel's background, its cells semibold.
fn grid_row(
    r: &GridRow,
    columns: &[Column],
    tracks: &[f32],
    gutter: &[usize],
    width: f32,
    head: bool,
    sel: &Rc<RefCell<select::TableSelection>>,
) -> AnyElement {
    let at = r.at;
    let tint = match r.kind {
        RowKind::Added => Some(theme::diff_inserted_line()),
        RowKind::Removed => Some(theme::diff_removed_line()),
        RowKind::Same => None,
    };
    let bright = if r.kind == RowKind::Removed { theme::md_diff_del_text() } else { theme::md_diff_ins_text() };
    let base = if head { theme::panel_bg() } else { theme::app_bg() };
    let bold = head || r.old_head;
    let gutter_el = div()
        .flex()
        .flex_none()
        .gap(px(8.))
        .pl(px(8.))
        .pr(px(4.))
        .h_full()
        .items_center()
        .bg(base)
        .when_some(tint, |d, t| d.bg(t))
        .border_r_1()
        .border_color(theme::section_border())
        .text_color(theme::text_disabled())
        .font_family(crate::diff::view::FONT)
        .children(gutter.iter().enumerate().map(|(i, digits)| {
            let n = if head { String::new() } else { r.nums[i].map_or(String::new(), |n| n.to_string()) };
            div().flex_none().w(px(*digits as f32 * mono_ch())).flex().justify_end().child(n)
        }));
    div()
        .flex()
        .flex_none()
        .w(px(width))
        .h(px(row_h()))
        .bg(base)
        .when_some(tint, |d, t| d.bg(t))
        .border_b_1()
        .border_color(theme::section_border())
        .text_color(if head { theme::text_selected() } else { theme::text_normal() })
        .child(gutter_el)
        .children(columns.iter().zip(tracks).enumerate().map(|(i, (col, w))| {
            let cell = r.cells.get(i).map_or(String::new(), |c| display_cell(c));
            let changed = r.changed.is_some_and(|c| c.get(i) == Some(&true)) && (r.kind != RowKind::Same || head);
            let len = cell.chars().count();
            let picked = sel.borrow().cell_chars(at, i, len).map(|chars| select::char_bytes(&cell, chars));
            let text =
                StyledText::new(cell.clone()).with_highlights(picked.map(|b| {
                    (b, HighlightStyle { background_color: Some(theme::selection_bg()), ..Default::default() })
                }));
            let layout = text.layout().clone();
            let (down_sel, move_sel, down_layout, move_text) = (sel.clone(), sel.clone(), layout.clone(), cell.clone());
            div()
                .flex_none()
                .w(px(*w))
                .h_full()
                .px(px(8.))
                .flex()
                .items_center()
                .when(col.numeric, |d| d.justify_end().font_family(crate::diff::view::FONT))
                .when(bold, |d| d.font_weight(FontWeight::SEMIBOLD))
                .when(changed, |d| d.bg(if head { theme::md_diff_ins_text() } else { bright }))
                .border_r_1()
                .border_color(theme::section_border())
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, move |e, window, _| {
                    let ch = select::char_at(&down_layout, &cell, e.position);
                    down_sel.borrow_mut().press(
                        select::Place { r: at, c: i, ch },
                        e.click_count,
                        e.modifiers.shift,
                        || select::word_at(&cell, ch),
                        len,
                    );
                    window.refresh();
                })
                .on_mouse_move(move |e, window, _| {
                    let ch = select::char_at(&layout, &move_text, e.position);
                    if move_sel.borrow_mut().drag(
                        select::Place { r: at, c: i, ch },
                        e.pressed_button == Some(MouseButton::Left),
                        || select::word_at(&move_text, ch),
                        move_text.chars().count(),
                    ) {
                        window.refresh();
                    }
                })
                .child(div().min_w_0().truncate().cursor(CursorStyle::IBeam).child(text))
        }))
        .into_any_element()
}

/// A run of changed rows on the ruler: its first row, how many, and how they changed.
pub(crate) type RulerMark = (usize, usize, crate::md::ast::Mark);

/// The overview ruler's marks (`rulerMarks`), in rows below the header: each change's first row, its rows, and its kind.
pub(crate) fn ruler_marks(d: &TableDiff) -> Vec<RulerMark> {
    use crate::md::ast::Mark;
    d.changes
        .iter()
        .map(|&start| {
            let end =
                (start..d.rows.len()).find(|&i| d.rows[i].kind == RowKind::Same).unwrap_or(d.rows.len()).max(start + 1);
            let kinds: Vec<RowKind> = d.rows[start..end].iter().map(|r| r.kind).collect();
            let kind = match (kinds.contains(&RowKind::Added), kinds.contains(&RowKind::Removed)) {
                (true, true) => Mark::Changed,
                (true, false) => Mark::Added,
                _ => Mark::Removed,
            };
            (start, end - start, kind)
        })
        .collect()
}

impl DiffState {
    /// Whether the table has the keyboard.
    pub(crate) fn table_focused(&self, window: &Window) -> bool {
        self.table_view.focus.borrow().as_ref().is_some_and(|f| f.is_focused(window))
    }
}

/// The table's scroll and its last step, kept with the diff (`DiffState::table_view`).
#[derive(Default)]
pub(crate) struct TableView {
    scroll: UniformListScrollHandle,
    /// Its scroll across.
    across: ScrollHandle,
    /// A Tab stop (`role="table" tabIndex={0}`): the arrows, Page Up/Down, Space and Home/End scroll it.
    focus: RefCell<Option<FocusHandle>>,
    /// The change the last step went to, where that left the view and how many there were: the next goes on from there
    /// while the view hasn't moved (`stepTarget`'s `current`).
    stepped: Cell<Option<(usize, f32, usize)>>,
    /// It opened at its first change (the ruler's first paint, once the rows' height is known).
    opened: Rc<Cell<bool>>,
    /// What's selected of its text.
    sel: Rc<RefCell<select::TableSelection>>,
    ruler: Rc<RefCell<RulerCache<RulerKey>>>,
    /// The ruler's slider is held: the point of it the press took, a share of its height.
    ruler_grab: Rc<Cell<Option<f32>>>,
}

/// What a table's ruler's pieces were worked out from: the table shown, the strip's height, the row's, the colours.
type RulerKey = (Same<Shown>, f32, f32, [Hsla; 3]);

impl DiffState {
    /// F7 and Previous/Next change over a table diff, as the other diffs step (`stepTarget`): from the change the last
    /// step went to while the view is still there, else from the view's centre; wrapping at the ends, centred.
    /// `false`: no table diff shows.
    pub(crate) fn step_table(&self, forward: bool) -> bool {
        if !self.shows_table() {
            return false;
        }
        let Some(shown) = self.table_shown() else { return false };
        let Shown::Diff(d) = &*shown else { return false };
        let boxes = change_boxes(d, row_h());
        let handle = self.table_view.scroll.0.borrow().base_handle.clone();
        let (top, height) = (-handle.offset().y.as_f32(), handle.bounds().size.height.as_f32().max(row_h()));
        let current =
            self.table_view.stepped.get().filter(|s| s.2 == boxes.len() && (top - s.1).abs() <= 1.).map(|s| s.0);
        let Some(i) = step_target(&boxes, top, height, forward, current) else { return true };
        let to = reveal_top(boxes[i], height).min(handle.max_offset().y.as_f32().max(0.));
        handle.set_offset(point(handle.offset().x, px(-to)));
        self.table_view.stepped.set(Some((i, to, boxes.len())));
        true
    }
}

/// `STEP_MARGIN`: what a change taller than the view keeps above it.
const STEP_MARGIN: f32 = 16.;

/// Each run of changes' top and bottom, in px of the rows (`changeBoxes`).
fn change_boxes(d: &TableDiff, rh: f32) -> Vec<(f32, f32)> {
    d.changes
        .iter()
        .map(|&start| {
            let end = (start..d.rows.len()).find(|&i| d.rows[i].kind == RowKind::Same).unwrap_or(d.rows.len());
            (start as f32 * rh, end.max(start + 1) as f32 * rh)
        })
        .collect()
}

/// The change a step goes to (`changeNav.ts`'s `stepTarget`): on from `current`, else the first past the view's centre
/// (the last before it, going back), wrapping.
fn step_target(boxes: &[(f32, f32)], top: f32, height: f32, forward: bool, current: Option<usize>) -> Option<usize> {
    const SLACK: f32 = 2.;
    let n = boxes.len();
    if n == 0 {
        return None;
    }
    if let Some(c) = current.filter(|c| *c < n) {
        return Some(if forward { (c + 1) % n } else { (c + n - 1) % n });
    }
    let centre = top + height / 2.;
    Some(if forward {
        boxes.iter().position(|b| b.0 > centre + SLACK).unwrap_or(0)
    } else {
        boxes.iter().rposition(|b| b.1 < centre - SLACK).unwrap_or(n - 1)
    })
}

/// The scroll that centres a change (`revealTop`); one taller than the view starts `STEP_MARGIN` below its top.
fn reveal_top(b: (f32, f32), height: f32) -> f32 {
    let top = if b.1 - b.0 > height - 2. * STEP_MARGIN { b.0 - STEP_MARGIN } else { (b.0 + b.1) / 2. - height / 2. };
    top.max(0.)
}

/// Where a table diff opens (`openTop`): at the top when its first change shows there whole, else that change revealed.
fn open_top(first: (f32, f32), height: f32) -> f32 {
    if first.1 <= height { 0. } else { reveal_top(first, height) }
}

/// The ruler beside a table diff (`RulerFrame`): its changes' marks over the rows' height, the view's slider, a press
/// that goes there and drags on (`bindRulerPointer`): on the slider holding the point grabbed, else from its middle.
fn table_ruler(
    shown: Rc<Shown>,
    rows: usize,
    scroll: UniformListScrollHandle,
    cache: Rc<RefCell<RulerCache<RulerKey>>>,
    opened: Rc<Cell<bool>>,
    grab: Rc<Cell<Option<f32>>>,
) -> AnyElement {
    let rh = row_h();
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .w(px(crate::diff::view::RULER_W))
        .border_l_1()
        .border_color(theme::section_border())
        .child(
            canvas(
                |_, _, _| {},
                move |b, _, window, _| {
                    let strip = b.size.height.as_f32();
                    // The header row, then the rows.
                    let content = (rows as f32 + 1.) * rh;
                    if strip <= 0. || content <= 0. {
                        return;
                    }
                    // The open: the strip is the header and the rows' view, known from the first layout on.
                    if !opened.replace(true)
                        && let Shown::Diff(d) = &*shown
                        && let Some(first) = change_boxes(d, rh).first()
                    {
                        let to = open_top(*first, strip - rh);
                        if to > 0. {
                            scroll.0.borrow().base_handle.set_offset(point(px(0.), px(-to)));
                            window.refresh();
                        }
                    }
                    let ratio = (strip / content).min(1.);
                    let added = theme::ruler_added();
                    let tints = [added, theme::ruler_removed(), Hsla { a: added.a, ..theme::status_modified() }];
                    let pieces = cache.borrow_mut().pieces((Same(shown.clone()), strip, rh, tints), || {
                        let Shown::Diff(d) = &*shown else { return Vec::new() };
                        let mut marks = ruler_marks(d);
                        marks.sort_by_key(|m| m.2.ruler_layer());
                        marks
                            .into_iter()
                            .map(|(start, n, kind)| {
                                let (y1, y2) = (
                                    ((start as f32 + 1.) * rh * ratio).floor(),
                                    (((start + n) as f32 + 1.) * rh * ratio).floor(),
                                );
                                let half = ((y2 - y1) / 2.).max(1.);
                                let centre = ((y1 + y2) / 2.).max(half).min(strip - half);
                                let tint = match kind {
                                    crate::md::ast::Mark::Added => tints[0],
                                    crate::md::ast::Mark::Removed => tints[1],
                                    crate::md::ast::Mark::Changed => tints[2],
                                };
                                (0, centre - half, 2. * half, tint)
                            })
                            .collect()
                    });
                    for p in pieces.iter() {
                        window.paint_quad(fill(
                            Bounds::new(point(b.origin.x, b.origin.y + px(p.top)), size(b.size.width, px(p.height))),
                            p.colour,
                        ));
                    }
                    let handle = scroll.0.borrow().base_handle.clone();
                    let offset = -handle.offset().y.as_f32();
                    let visible = strip;
                    let h = (visible * ratio).max(10.);
                    let top = (offset * ratio).clamp(0., strip - h);
                    if content > visible {
                        let at = Bounds::new(point(b.origin.x, b.origin.y + px(top)), size(b.size.width, px(h)));
                        let colour = scrollbar::thumb_colour(scrollbar::pointer_on(at, window), grab.get().is_some());
                        window.paint_quad(fill(at, colour));
                    }
                    // Where the held point of the slider goes under the pointer.
                    let follow = move |handle: &ScrollHandle, y: Pixels, at: f32| {
                        let max = handle.max_offset().y.as_f32().max(0.);
                        let to = (((y - b.origin.y).as_f32() - at * h) / ratio).clamp(0., max);
                        handle.set_offset(point(handle.offset().x, px(-to)));
                    };
                    let (s, down) = (scroll.clone(), grab.clone());
                    window.on_mouse_event(move |e: &MouseDownEvent, phase, window, _| {
                        if phase == DispatchPhase::Bubble && b.contains(&e.position) && e.button == MouseButton::Left {
                            let y = (e.position.y - b.origin.y).as_f32();
                            if content > visible && y >= top && y < top + h {
                                down.set(Some((y - top) / h));
                            } else {
                                let frac = (y / strip).clamp(0., 1.);
                                let row =
                                    ((frac * content / rh) as usize).saturating_sub(1).min(rows.saturating_sub(1));
                                s.scroll_to_item(row, ScrollStrategy::Center);
                                down.set((content > visible).then_some(0.5));
                            }
                            window.refresh();
                        }
                    });
                    let held = grab.clone();
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                        let Some(at) = held.get().filter(|_| phase == DispatchPhase::Capture) else { return };
                        if e.pressed_button == Some(MouseButton::Left) {
                            follow(&handle, e.position.y, at);
                            cx.stop_propagation();
                        } else {
                            held.set(None);
                        }
                        window.refresh();
                    });
                    let up = grab.clone();
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, window, _| {
                        if phase == DispatchPhase::Capture && e.button == MouseButton::Left && up.take().is_some() {
                            window.refresh();
                        }
                    });
                },
            )
            .size_full(),
        )
        .into_any_element()
}

/// A table's header, its changed header cells, its row count, its gutters' digits and whether it has a ruler.
type TableParts = (Vec<String>, Option<Vec<bool>>, usize, Vec<usize>, bool);

/// The grid: the header row on top, the rows under it with only those in view drawn, sideways all of it scrolling; a
/// diff's ruler beside it. `width`: the editor's.
pub(crate) fn table_body(diff: &DiffState, width: f32, cx: &mut Context<GitVolt>) -> Option<AnyElement> {
    if diff.table_source {
        return None;
    }
    let shown = diff.table_shown()?;
    let fpx = font_px();
    // The UI font's widths, in its "0"s, as the web's canvas measures them: the header semibold, numbers monospace.
    let unit = crate::ui::text_width("0000000000", fpx * 10., FontWeight::NORMAL, cx) / 100.;
    if unit > 0. {
        CH.with(|c| c.set((unit, fpx * 0.6)));
    }
    let measure = |text: &str, bold: bool, mono: bool| {
        if mono {
            text.chars().count() as f32 * mono_ch() / ch_px()
        } else {
            crate::ui::text_width(text, fpx * 10., if bold { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }, cx)
                / 10.
                / ch_px()
        }
    };
    // Before the first frame there's no font to measure with: characters, until then.
    let columns = if unit > 0. { diff.table_columns(&measure, unit) } else { diff.table_columns(&char_measure, unit) };
    let digits = |n: usize| n.to_string().len().max(2);
    let (header, header_changed, count, gutter, ruled): TableParts = match &*shown {
        Shown::Note(_) => return None,
        Shown::File(t) => (t.header.clone(), None, t.rows.len(), vec![digits(t.rows.len())], false),
        Shown::Diff(d) => {
            let most = d.rows.iter().map(|r| r.old.unwrap_or(0).max(r.new.unwrap_or(0))).max().unwrap_or(0);
            (d.header.clone(), d.header_changed.clone(), d.rows.len(), vec![digits(most), digits(most)], true)
        }
    };
    let view = &diff.table_view;
    let pane = (width - if ruled { crate::diff::view::RULER_W } else { 0. }).max(0.);
    let gw = gutter_w(&gutter);
    let tracks = track_widths(&columns, ch_px(), gw, pane);
    let total = gw + tracks.iter().sum::<f32>();
    let row_w = total.max(pane);
    let head = GridRow {
        nums: [None, None],
        cells: &header,
        kind: RowKind::Same,
        changed: header_changed.as_deref(),
        old_head: false,
        at: -1,
    };
    let head_el = grid_row(&head, &columns, &tracks, &gutter, row_w, true, &view.sel);
    let (rows_shown, cols, gut, tr, sel) =
        (shown.clone(), columns.clone(), gutter.clone(), tracks.clone(), view.sel.clone());
    let list = uniform_list("table-rows", count, move |range, _, _| {
        range
            .map(|i| {
                let r = match &*rows_shown {
                    Shown::File(t) => GridRow {
                        nums: [Some(i + 1), None],
                        cells: &t.rows[i],
                        kind: RowKind::Same,
                        changed: None,
                        old_head: false,
                        at: i as isize,
                    },
                    Shown::Diff(d) => {
                        let row = &d.rows[i];
                        GridRow {
                            nums: [row.old, row.new],
                            cells: &row.cells,
                            kind: row.kind,
                            changed: row.changed.as_deref(),
                            old_head: row.header,
                            at: i as isize,
                        }
                    }
                    Shown::Note(_) => return div().into_any_element(),
                };
                grid_row(&r, &cols, &tr, &gut, row_w, false, &sel)
            })
            .collect()
    })
    .track_scroll(&view.scroll)
    .one_axis()
    .flex_1()
    .min_h_0()
    .w(px(row_w));
    let focus = view.focus.borrow_mut().get_or_insert_with(|| cx.focus_handle().tab_stop(true)).clone();
    let (down, across) = (view.scroll.0.borrow().base_handle.clone(), view.across.clone());
    // ↑, ↓ and the Page keys are the app's actions before they're keys.
    let by_action = |key: &'static str| {
        let down = down.clone();
        move |_: &dyn std::any::Any, window: &mut Window, _: &mut App| {
            crate::ui::scroll_by_key(&down, &Keystroke::parse(key).expect("a key"));
            window.refresh();
        }
    };
    let (next, prev, page_down, page_up) =
        (by_action("down"), by_action("up"), by_action("pagedown"), by_action("pageup"));
    let grid = div()
        .id("table-view")
        .role(Role::Table)
        .track_focus(&focus)
        .on_key_down(move |e: &KeyDownEvent, window, cx| {
            // ← at its left edge goes on: back to the file list (`DiffPanel.tsx`).
            if e.keystroke.key == "left" && across.offset().x >= px(0.) {
                return;
            }
            if crate::ui::scroll_by_key(&down, &e.keystroke) || crate::ui::scroll_across_by_key(&across, &e.keystroke) {
                cx.stop_propagation();
                window.refresh();
            }
        })
        .on_action(move |a: &crate::app::SelectNext, window, cx| next(a, window, cx))
        .on_action(move |a: &crate::app::SelectPrevious, window, cx| prev(a, window, cx))
        .on_action(move |a: &crate::app::PageDown, window, cx| page_down(a, window, cx))
        .on_action(move |a: &crate::app::PageUp, window, cx| page_up(a, window, cx))
        .track_scroll(&view.across)
        .flex()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .h_full()
        // Down for the rows, across for this: a sideways wheel never scrolls the rows.
        .overflow_x_scroll()
        .restrict_scroll_to_axis()
        .child(div().flex().flex_col().flex_none().h_full().child(head_el).child(list));
    Some(
        div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(theme::app_bg())
            .text_size(px(fpx))
            .when(ruled, |d| d.pr(px(crate::diff::view::RULER_W)))
            .child(grid)
            .when(ruled, |d| {
                d.child(table_ruler(
                    shown.clone(),
                    count,
                    view.scroll.clone(),
                    view.ruler.clone(),
                    view.opened.clone(),
                    view.ruler_grab.clone(),
                ))
            })
            .child(zoom_wheel(cx))
            .into_any_element(),
    )
}

/// Ctrl+wheel over the table sizes its text, as over the source (`[data-font-zoom]`), and doesn't scroll it.
fn zoom_wheel(cx: &mut Context<GitVolt>) -> impl IntoElement {
    let entity = cx.entity().downgrade();
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let entity = entity.clone();
            window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture || !e.modifiers.control || !hitbox.should_handle_scroll(window) {
                    return;
                }
                cx.stop_propagation();
                let lines = matches!(e.delta, ScrollDelta::Lines(_));
                let dy = e.delta.pixel_delta(window.line_height()).y.as_f32();
                entity.update(cx, |this, cx| this.code_wheel(dy, lines, cx)).ok();
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_table_diff_opens_and_steps_as_the_other_diffs() {
        // Changes at rows 2, 10 and 40, 20 px rows, a 300 px view.
        let boxes = [(40., 60.), (200., 220.), (800., 840.)];
        assert_eq!(open_top(boxes[0], 300.), 0., "the first change fits the first screen: no scroll");
        assert_eq!(open_top((400., 420.), 300.), 260., "else it's centred");
        assert_eq!(step_target(&boxes, 0., 300., true, None), Some(1), "past the view's centre");
        assert_eq!(step_target(&boxes, 0., 300., true, Some(0)), Some(1), "on from the last step");
        assert_eq!(step_target(&boxes, 700., 300., true, None), Some(0), "wrapping");
        assert_eq!(step_target(&boxes, 700., 300., false, None), Some(2), "the last above the centre");
        assert_eq!(step_target(&[], 0., 300., true, None), None);
        assert_eq!(reveal_top((800., 1400.), 300.), 784., "a change taller than the view starts below the margin");
    }

    fn cells(text: &str, d: u8) -> Vec<Vec<String>> {
        parse_delimited(text, d, usize::MAX)
    }

    #[test]
    fn quotes_hold_delimiters_breaks_and_doubled_quotes() {
        assert_eq!(
            cells("a,\"b,c\",\"say \"\"hi\"\"\"\r\n1,\"x\ny\",3\n", b','),
            [vec!["a", "b,c", "say \"hi\""], vec!["1", "x\ny", "3"]]
        );
        assert_eq!(
            cells("\u{feff}a\tb\rc\td", b'\t'),
            [vec!["a", "b"], vec!["c", "d"]],
            "a BOM dropped, a lone CR ends a row"
        );
        assert_eq!(cells("a,b\"c,\"d\"e", b','), [vec!["a", "b\"c", "de"]], "lenient where real files are");
        assert_eq!(cells("\"open", b','), [vec!["open"]], "an unclosed quote runs to the end");
        assert_eq!(cells("a,b,", b','), [vec!["a", "b", ""]], "a delimiter at the very end is an empty cell");
        assert_eq!(cells(",", b','), [vec!["", ""]]);
        assert_eq!(cells("a\t\"b\"\t", b'\t'), [vec!["a", "b", ""]]);
        assert!(cells("", b',').is_empty());
        assert_eq!(parse_delimited("1\n2\n3\n", b',', 2).len(), 2, "stops at its rows");
    }

    #[test]
    fn a_csv_or_tsv_path_has_its_delimiter() {
        assert_eq!(delimiter_of("data/Rooms.CSV"), Some(b','));
        assert_eq!(delimiter_of("a.tsv"), Some(b'\t'));
        assert_eq!(delimiter_of(".csv"), None);
        assert_eq!(delimiter_of("notes.md"), None);
    }

    #[test]
    fn numbers_right_align_and_widths_fit_their_text() {
        assert!(
            is_numeric("1,234.5")
                && is_numeric(" -3e4 ")
                && is_numeric("12%")
                && !is_numeric("12a")
                && !is_numeric("1,23")
        );
        let t = parse_table(
            "Room,Seats,Note\nMain hall,120,\nEast room,40,After dark until late at night and then some more words\n",
            b',',
            usize::MAX,
        );
        let cols = measure_columns(&t.header, &t.rows.iter().collect::<Vec<_>>(), &char_measure);
        assert_eq!(
            cols,
            [Column { ch: 9., numeric: false }, Column { ch: 5., numeric: true }, Column { ch: 40., numeric: false }]
        );
        // A numeric column's header is drawn in mono too, so it's measured in mono.
        let wide_mono = |text: &str, _: bool, mono: bool| text.chars().count() as f32 * if mono { 2. } else { 1. };
        let cols = measure_columns(&t.header, &t.rows.iter().collect::<Vec<_>>(), &wide_mono);
        assert_eq!(cols[1], Column { ch: 10., numeric: true }, "Seats, in mono");
        assert_eq!(display_cell("a\r\nb\nc"), "a↵b↵c");
    }

    #[test]
    fn a_changed_row_pairs_with_what_it_became_and_its_cells_are_marked() {
        let old = parse_table("Room,Theme\nMain hall,Dawn\nEast room,Dusk\nAnnex,Spare\n", b',', usize::MAX);
        let new = parse_table("Room,Theme\nMain hall,Dawn\nEast room,After dark\nGarden,Night\n", b',', usize::MAX);
        let d = diff_tables(&old, &new, Duration::from_secs(5)).unwrap();
        let kinds: Vec<(RowKind, Option<usize>, Option<usize>)> =
            d.rows.iter().map(|r| (r.kind, r.old, r.new)).collect();
        assert_eq!(
            kinds,
            [
                (RowKind::Same, Some(1), Some(1)),
                (RowKind::Removed, Some(2), None),
                (RowKind::Added, None, Some(2)),
                (RowKind::Removed, Some(3), None),
                (RowKind::Added, None, Some(3))
            ]
        );
        assert_eq!(d.rows[1].changed.as_deref(), Some(&[false, true][..]), "East room: its theme changed");
        assert_eq!(d.rows[3].changed, None, "Annex and Garden share nothing: not a pair");
        assert_eq!(d.changes, [1]);
        assert!(d.header_changed.is_none());
        let renamed = parse_table("Hall,Theme\nMain hall,Dawn\n", b',', usize::MAX);
        let d = diff_tables(&old, &renamed, Duration::from_secs(5)).unwrap();
        assert_eq!(d.header_changed.as_deref(), Some(&[true, false][..]));
        assert!(d.rows[0].header && d.rows[0].kind == RowKind::Removed, "the old header shows removed");
    }

    #[test]
    fn columns_fill_the_pane_by_their_widths_as_css_grid_shares_fr() {
        let col = |ch: f32| Column { ch, numeric: false };
        // 5ch, 11ch, 3ch at 8 px a ch: minimums 57, 105, 41 (+17 each). 700 px of room past a 60 px gutter: 640 / 19ch.
        let w = track_widths(&[col(5.), col(11.), col(3.)], 8., 60., 700.);
        assert_eq!(w, [(5. * 640. / 19_f32).floor(), (11. * 640. / 19_f32).floor(), (3. * 640. / 19_f32).floor()]);
        // A narrow pane: each at its minimum, and the grid scrolls sideways.
        assert_eq!(track_widths(&[col(5.), col(11.)], 8., 60., 100.), [57., 105.]);
        // A short column's minimum beats its share: it keeps its minimum and the rest share what's left.
        let w = track_widths(&[col(3.), col(40.)], 8., 0., 400.);
        assert_eq!(w[0], 41.);
        assert_eq!(w[1], 359.);
    }

    #[test]
    fn the_rulers_marks_are_each_runs_rows_and_kind() {
        use crate::md::ast::Mark;
        let old = parse_table("a,b\n1,x\n2,y\n3,z\n", b',', usize::MAX);
        let new = parse_table("a,b\n1,x\n2,Y\n3,z\n4,w\n", b',', usize::MAX);
        let d = diff_tables(&old, &new, Duration::from_secs(5)).unwrap();
        assert_eq!(ruler_marks(&d), [(1, 2, Mark::Changed), (4, 1, Mark::Added)]);
    }

    #[test]
    fn past_the_limits_the_source_shows_and_says_why() {
        let wide = (0..=MAX_COLUMNS).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        assert_eq!(file_table(&wide, b','), Err(TOO_MANY_COLUMNS));
        let long: String = (0..=TABLE_DIFF_MAX_ROWS + 1).map(|i| format!("{i}\n")).collect();
        assert_eq!(table_diff_of("a\n", &long, b',').err(), Some(TABLE_DIFF_TOO_LARGE));
        assert!(file_table(&long, b',').is_ok(), "File View has no row cap: only what's in view is drawn");
    }
}

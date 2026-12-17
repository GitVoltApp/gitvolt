//! The open file of a tab (`DiffState`) and the small types it holds: notices, the selection, the drag.

use super::data::{DiffData, Highlight, Texts, ViewKind};
use super::layout::Layout;
use super::paint::num_w;
use super::{FOLD_W, SAVED_PREFS, SIGN_W, SPLIT_LEFT_MARGIN};
use crate::details::{FileChange, UNCHANGED};
use crate::diff::hex::{HexData, HexView};
use crate::diff::image::{Background, ImageView, Side as ImageSide};
use crate::diff::model::{Mode, Row};
use gpui::*;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// What shows instead of text.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Notice {
    Loading,
    Failed(SharedString),
    /// Held back for its size: each side's, and whether a forced read still was (over `FORCED_CEILING`).
    TooLarge {
        old: Option<u64>,
        new: Option<u64>,
        forced: bool,
    },
    /// File History: the row's commit deleted the file.
    Deleted,
    /// A remote repository's preview (an image, a PDF, a video) past Settings' limit: its size, until "Load".
    Held(u64),
    /// An LFS file that isn't downloaded: its sides.
    Lfs(Vec<crate::lfs::LfsSide>),
}

pub(super) enum Binary {
    Hex(Arc<HexData>),
    /// A raster image, or an SVG with its text's diff for its Source toggle.
    Image {
        old: ImageSide,
        new: ImageSide,
        svg: Option<(Arc<DiffData>, Texts)>,
    },
    /// A PDF's bytes and sizes, by side.
    Pdf {
        old: Option<(Arc<Vec<u8>>, u64)>,
        new: Option<(Arc<Vec<u8>>, u64)>,
        binary: bool,
        encoding: SharedString,
    },
    /// Audio, video or a font, by side.
    Media(Box<(Option<crate::media::MediaSide>, Option<crate::media::MediaSide>)>),
}

/// A position in the text: a row, and a byte of what it shows on `new` (or the old side).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct TextPos {
    pub(crate) row: usize,
    pub(crate) byte: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Selection {
    pub(crate) anchor: TextPos,
    pub(crate) head: TextPos,
    /// Which side, in Split; otherwise each row's own.
    pub(crate) old_side: bool,
}

impl Selection {
    pub(crate) fn range(&self) -> (TextPos, TextPos) {
        if self.anchor <= self.head { (self.anchor, self.head) } else { (self.head, self.anchor) }
    }
}

/// What a change of mode or a toggle keeps in place (`scrollAnchor.ts`): the first change the open showed, the top or the bottom
/// when it's scrolled to one, or the line at the viewport's centre.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ScrollAnchor {
    First,
    Top,
    Bottom,
    Line { new: Option<u32>, old: Option<u32>, fraction: f32 },
}

/// Monaco's own step: 50 px a notch, where the page's is 53 (`zoom::wheel_delta`).
pub(crate) const MONACO_WHEEL: f32 = 50. / 53.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Drag {
    None,
    Text,
    Ruler,
    /// A pane's horizontal scrollbar: Split's old one (`true`), or the new or only one.
    Horizontal(bool),
}

/// A pane's sideways scroll, in px from the body's left: where its text starts, the text's room, and its widest line.
/// Split's panes are Monaco's two editors, each with its own scroll width and scrollbar; their scrollLeft is synced
/// (`diffEditorViewZones.ts`), each editor clamping it to its own range. One shared `hscroll`, each pane showing it as
/// far as it reaches, is that.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct HPane {
    pub(crate) left: f32,
    pub(crate) room: f32,
    pub(crate) content: f32,
}

impl HPane {
    /// How far the wheel and the bar scroll it.
    pub(crate) fn max(&self) -> f32 {
        (self.content - self.room).max(0.)
    }

    /// How far it shows scrolled: a caret revealed at its widest line's end takes a column more.
    pub(crate) fn reach(&self) -> f32 {
        (self.content + crate::metrics::advance() - self.room).max(0.)
    }

    /// Its thumb's length and its start along the track (from `left`) at a scroll of `at`: the thumb and the text
    /// move together, so a drag moves the thumb exactly as far as the pointer.
    pub(crate) fn thumb(&self, at: f32) -> (f32, f32) {
        let len = (self.room * self.room / self.content.max(1.)).max(24.).min(self.room);
        (len, (self.room - len) * (at / self.max().max(1.)).clamp(0., 1.))
    }

    /// The scroll that puts the thumb's start at `start` along the track.
    pub(crate) fn scroll_for(&self, start: f32) -> f32 {
        let len = self.thumb(0.).0;
        (start / (self.room - len).max(1.) * self.max()).clamp(0., self.max())
    }

    /// The scroll that brings the px `from..to` of its text into its room from `at`, no further than it takes, as Monaco
    /// reveals a match; `None` when it's in view.
    pub(crate) fn reveal(&self, at: f32, from: f32, to: f32) -> Option<f32> {
        let (room, at) = (self.room.max(crate::metrics::advance()), at.min(self.reach()));
        if from < at {
            Some(from)
        } else if to > at + room - crate::metrics::advance() {
            Some((to - room + crate::metrics::advance()).min(from))
        } else {
            None
        }
    }
}

/// The pane of a side in a body `width` wide (`DiffState::hpane`): Split's old (`true`) or new, else the one pane.
pub(super) fn hpane(split: bool, gutter: f32, widest: (usize, usize), width: f32, old_side: bool) -> HPane {
    let px_of = |n: usize| n as f32 * crate::metrics::advance();
    if !split {
        return HPane { left: gutter, room: width - gutter, content: px_of(widest.0.max(widest.1)) };
    }
    let half = width / 2.;
    if old_side {
        HPane { left: gutter, room: half - gutter, content: px_of(widest.0) }
    } else {
        HPane { left: half + num_w() + SIGN_W, room: half - num_w() - SIGN_W, content: px_of(widest.1) }
    }
}

/// The open file of a tab.
/// What review mode's gutter and the frame need of the session.
pub(crate) struct ReviewState {
    pub(crate) old: std::collections::HashSet<u32>,
    pub(crate) new: std::collections::HashSet<u32>,
    pub(crate) icons: HashMap<(bool, u32), Vec<gitvolt_core::forge::types::ForgeDiscussion>>,
    /// Where a folded thread's range starts, by its icon.
    pub(crate) icon_starts: HashMap<(bool, u32), u32>,
    pub(crate) banner: Option<String>,
    /// The banner's Compare again: the MR's head moved past the Compare's.
    pub(crate) compare_again: bool,
    pub(crate) tab: u32,
}

pub(crate) struct DiffState {
    /// File History, and the file it showed, waiting under this file: one with no history, opened while it was open.
    pub(crate) history_under: Option<Box<(crate::history::FileHistory, Option<DiffState>)>>,
    /// The place `set_mode` and the toggles keep (`setDiffPrefs`), until the next layout.
    pub(super) pending_anchor: Option<ScrollAnchor>,
    /// Where the open's reveal of the first change left it: while it's still there, a change of mode reveals it again.
    pub(super) first_change_at: Option<f32>,
    /// The change row the last Next or Previous went to, and the scroll it left.
    pub(super) last_step: Option<(usize, f32)>,
    /// Review mode: its cards' places among the rows, what they measured, and the elements built for this frame.
    pub(crate) zones: Vec<crate::forge::review::zones::ZoneSlot>,
    pub(crate) zone_heights: Rc<std::cell::RefCell<HashMap<String, f32>>>,
    pub(crate) zone_elements: Rc<std::cell::RefCell<Vec<(String, AnyElement)>>>,
    /// Tab stops drawn over the lines (a folded thread's icon, which F9 reaches; a blame group), by key.
    pub(crate) stops: std::cell::RefCell<HashMap<String, FocusHandle>>,
    pub(crate) review: Option<ReviewState>,
    pub(crate) review_drag: Option<(bool, u32, u32)>,
    /// A folded thread's icon under the pointer: its side and line, whose range shows.
    pub(crate) review_icon_hover: Option<(bool, u32)>,
    /// The strip that's held (`Drag::Ruler`), the slider's point the press took, and whether it's the minimap's.
    pub(super) strip_held: Option<(Bounds<Pixels>, f32, bool)>,
    pub(crate) file: FileChange,
    pub(crate) view: ViewKind,
    pub(crate) mode: Mode,
    pub(crate) ignore_whitespace: bool,
    pub(crate) notice: Option<Notice>,
    /// Still loading past `BUSY_DELAY_MS` (the header's line), and past `STALE_MS` (the body's Loading…).
    pub(crate) slow: (bool, bool),
    /// Stored with Git LFS: its lines are its pointer's to git, so it has no blame.
    pub(crate) lfs: bool,
    /// "Load" was clicked on a remote repository's preview past the limit (`Notice::Held`): its reads take it whole.
    pub(crate) load_held: bool,
    /// A Ctrl+wheel's travel toward the next step of the code size.
    pub(crate) zoom_travel: f32,
    /// An LFS file's Show pointer, and its Download running.
    pub(crate) lfs_pointer: bool,
    pub(crate) lfs_busy: bool,
    pub(super) lfs_no_git: bool,
    pub(crate) data: Option<Arc<DiffData>>,
    /// The source diff `data` held back is being built (`GitVolt::build_source`).
    pub(crate) source_building: bool,
    pub(super) highlight: Arc<Highlight>,
    /// The first colours arrived, or there are none to come.
    pub(crate) coloured: bool,
    /// Tells the colouring under way to stop: this file closed, or is being read again.
    pub(crate) stop_colours: Arc<AtomicBool>,
    pub(crate) rows: Rc<Vec<Row>>,
    pub(crate) expanded: HashSet<u32>,
    pub(crate) changes: Vec<usize>,
    pub(super) ruler: Rc<Vec<(usize, usize, bool)>>,
    pub(super) ruler_cache: Rc<std::cell::RefCell<crate::diff::model::RulerCache<super::strip::RulerKey>>>,
    /// File View's minimap text, drawn in bands that are kept.
    pub(super) minimap_bands: Rc<std::cell::RefCell<super::bands::Bands>>,
    pub(crate) scroll: f32,
    pub(crate) layout: Rc<Layout>,
    pub(crate) wrap: bool,
    /// File View's folded lines, and where each line's fold ends.
    pub(crate) folded: HashSet<u32>,
    pub(crate) fold_ends: Rc<Vec<Option<u32>>>,
    /// The folds open at each line, from `fold_ends`: sticky scroll's.
    pub(crate) scopes: Rc<crate::diff::model::Scopes>,
    /// Each row's nearest line at or above it, kept with the rows: sticky scroll's top line, looked up every frame.
    pub(crate) above: Rc<super::layout::Above>,
    /// Scroll to the first change once the rows' layout is known.
    pub(super) reveal_first: bool,
    /// The row under the pointer, and whether it's over the gutter: what hovering shows.
    pub(crate) hover: Option<(usize, bool)>,
    pub(crate) hscroll: f32,
    pub(crate) selection: Option<Selection>,
    /// A press on a removed line in Inline or Hunk, and whether Shift was down: its release copies the line, or the block.
    pub(super) removed_press: Option<(usize, bool)>,
    /// A double- or triple-click's word or line (its start, its end, and whether it's the line): a drag from it goes by
    /// words or lines and keeps it selected, as Monaco does.
    pub(super) drag_unit: Option<(TextPos, TextPos, bool)>,
    /// A CSV or TSV file shows its source, not its table (`delimited`); and its table, worked out once per text.
    pub(crate) table_source: bool,
    pub(crate) table: crate::delimited::TableCache,
    pub(crate) table_view: crate::delimited::TableView,
    /// A line to go to, once the file's there (a pasted `path:12`), 0-based.
    pub(crate) pending_line: Option<u32>,
    /// With it, the last of the lines to select from it (a pasted `path:12-20`; one line: the same).
    pub(crate) pending_select_to: Option<u32>,
    /// The pointer's over File View's minimap: its slider shows.
    pub(super) minimap_hover: bool,
    /// Find's marks in the file, and the one it's on.
    pub(crate) found: Rc<Vec<crate::find::TextMatch>>,
    /// The word under the caret's occurrences, and the selection's.
    pub(crate) occurrences: super::occurrences::OccurrenceState,
    pub(crate) found_at: Option<usize>,
    pub(crate) cursor: usize,
    pub(crate) drag: Drag,
    /// Where in a horizontal thumb it was taken, while `Drag::Horizontal`.
    pub(super) hgrab: f32,
    /// The text area, as last painted, for the mouse.
    pub(crate) body: Rc<Cell<Bounds<Pixels>>>,
    /// A newer read replaces what an older one was going to show.
    pub(crate) generation: u64,
    /// File History's File: an image shows as hex there, as any binary.
    pub(crate) history_file: bool,
    /// A binary's hex view.
    pub(crate) hex: Option<HexView>,
    /// An image's diff.
    pub(crate) image: Option<ImageView>,
    /// A PDF's pages.
    pub(crate) pdf: Option<crate::pdf::PdfView>,
    /// Audio, video or a font.
    pub(crate) media: Option<crate::media::MediaView>,
    /// The picks that hold from image to image, and "Match sizes" per file for the session.
    pub(crate) background: Background,
    pub(crate) match_picks: Rc<std::cell::RefCell<HashMap<String, bool>>>,
    /// Coming back from File History: the same file, where it was.
    pub(super) restored: bool,
    /// A WIP file's hunks, read with its text.
    pub(crate) hunks: Option<crate::diff::staging::WipHunks>,
    /// The selection's bar: what its Stage and Discard take.
    pub(crate) bar_counts: Option<crate::diff::staging::BarCounts>,
    /// A commit of the worktree is queued: staging waits.
    pub(crate) commit_held: bool,
    /// The working copy, when this file's new side can be edited.
    pub(crate) edit: Option<crate::diff::edit::EditState>,
    /// Where the editor's caret is drawn.
    pub(crate) caret: Option<TextPos>,
    /// Bring the caret into view at the next layout.
    pub(crate) reveal_caret: bool,
    /// A read-only caret to bring into view at the next layout.
    pub(crate) reveal_pos: Option<TextPos>,
    /// The column ↑ and ↓ keep, as drawn, while they move a read-only caret.
    pub(crate) want_col: Option<usize>,
    /// The tab's keyboard is on the diff, as of its last frame: its caret shows.
    pub(crate) has_keys: Cell<bool>,
    /// A Markdown file: its view switch and what shows it.
    pub(crate) markdown: crate::md::files::MdPick,
    pub(crate) md: Option<crate::md::files::MdPane>,
    /// A heading to go to, once the rendered view has it.
    pub(crate) md_anchor: Option<String>,
    /// How wide the body last was.
    pub(crate) md_width: Option<f32>,
    /// Back/Forward's scroll for the rendered view once it's made.
    pub(crate) md_scroll: Option<f32>,
}

/// Which bar `toolbar` draws.
pub(crate) enum ToolbarKind {
    /// The diff panel's; whether the file has a history to show.
    Panel { has_history: bool, open_in: Option<AnyElement>, staging: Option<AnyElement> },
    /// File History's: its `File | Changes` in File View / Diff View's place, and no Blame or History.
    History(AnyElement),
}

impl DiffState {
    /// The stop under `key`, the same one each frame.
    pub(crate) fn stop(&self, key: &str, cx: &mut App) -> FocusHandle {
        self.stops.borrow_mut().entry(key.to_string()).or_insert_with(|| cx.focus_handle().tab_stop(true)).clone()
    }
}

impl DiffState {
    pub(crate) fn new(file: FileChange) -> Self {
        let table_source = crate::delimited::source_picked() || crate::md::files::source_for(&file.path);
        Self {
            history_under: None,
            file,
            lfs: false,
            load_held: false,
            zoom_travel: 0.,
            lfs_pointer: false,
            lfs_busy: false,
            lfs_no_git: false,
            view: ViewKind::Diff,
            mode: Mode::Inline,
            ignore_whitespace: false,
            notice: Some(Notice::Loading),
            slow: (false, false),
            data: None,
            source_building: false,
            highlight: Arc::default(),
            coloured: false,
            stop_colours: Arc::default(),
            rows: Rc::new(Vec::new()),
            expanded: HashSet::new(),
            changes: Vec::new(),
            ruler: Rc::new(Vec::new()),
            ruler_cache: Rc::default(),
            minimap_bands: Rc::default(),
            scroll: 0.,
            layout: Rc::new(Layout::default()),
            wrap: false,
            folded: HashSet::new(),
            fold_ends: Rc::new(Vec::new()),
            scopes: Default::default(),
            above: Default::default(),
            reveal_first: false,
            pending_anchor: None,
            first_change_at: None,
            last_step: None,
            hover: None,
            hscroll: 0.,
            selection: None,
            removed_press: None,
            drag_unit: None,
            table_source,
            table: Default::default(),
            table_view: Default::default(),
            zones: Vec::new(),
            zone_heights: Default::default(),
            zone_elements: Default::default(),
            stops: Default::default(),
            review: None,
            review_drag: None,
            review_icon_hover: None,
            pending_line: None,
            pending_select_to: None,
            found: Rc::new(Vec::new()),
            found_at: None,
            occurrences: Default::default(),
            minimap_hover: false,
            strip_held: None,
            cursor: 0,
            drag: Drag::None,
            hgrab: 0.,
            body: Rc::new(Cell::new(Bounds::default())),
            generation: 0,
            history_file: false,
            hex: None,
            image: None,
            pdf: None,
            media: None,
            background: Background::Checker,
            match_picks: Rc::default(),
            restored: false,
            hunks: None,
            bar_counts: None,
            commit_held: false,
            edit: None,
            caret: None,
            reveal_caret: false,
            reveal_pos: None,
            want_col: None,
            has_keys: Cell::new(false),
            markdown: crate::md::files::MdPick::Rendered,
            md: None,
            md_anchor: None,
            md_width: None,
            md_scroll: None,
        }
    }

    /// A file opened from another: the view's choices carry from file to file.
    pub(crate) fn carrying(file: FileChange, from: Option<&DiffState>) -> Self {
        let unchanged = file.status == UNCHANGED;
        let mut state = Self::new(file);
        if let Some(d) = from {
            // An unchanged file only has File View; the next one's as it was.
            state.view = if d.file.status == UNCHANGED { ViewKind::Diff } else { d.view };
            state.take_prefs(d);
            state.generation = d.generation + 1;
        } else {
            // The first diff since one closed: the last pick, app-wide (the web's `diffPrefs`).
            (state.mode, state.ignore_whitespace, state.wrap) = SAVED_PREFS.with(Cell::get);
        }
        if unchanged {
            state.view = ViewKind::File;
        }
        state
    }

    /// What's the web UI's global prefs.
    pub(crate) fn take_prefs(&mut self, from: &DiffState) {
        (self.mode, self.ignore_whitespace, self.wrap, self.background, self.markdown) =
            (from.mode, from.ignore_whitespace, from.wrap, from.background, from.markdown);
        // The pick's, not the file's: a just-made file's Source was its own (`md::files::source_for`).
        self.table_source = crate::delimited::source_picked() || crate::md::files::source_for(&self.file.path);
        self.match_picks = from.match_picks.clone();
    }

    /// There's typing in it that's not saved.
    pub(crate) fn editing_dirty(&self) -> bool {
        self.edit.as_ref().is_some_and(crate::diff::edit::EditState::dirty)
    }

    /// The next read is the same file again: it stays where it is.
    pub(crate) fn keep_scroll(&mut self) {
        self.restored = true;
    }

    /// A Back/Forward place shown again: where it was read, in its rendered view or its source.
    pub(crate) fn restore_scroll(&mut self, scroll: f32, rendered: bool) {
        if rendered {
            self.md_scroll = Some(scroll);
        } else {
            self.scroll = scroll;
            self.restored = true;
        }
    }

    /// Code shows, as text or a table, which the zoom keys and Ctrl+wheel size (the web's `[data-font-zoom]` boxes).
    pub(crate) fn shows_code_text(&self) -> bool {
        self.data.is_some()
            && self.notice.as_ref().is_none_or(|n| *n == Notice::Loading)
            && self.hex.is_none()
            && self.pdf.is_none()
            && self.media.is_none()
            && self.image.as_ref().is_none_or(|i| i.svg && i.source_on)
    }

    /// A binary is shown, not lines: it has no blame.
    pub(crate) fn shows_binary(&self) -> bool {
        self.hex.is_some()
            || self.image.as_ref().is_some_and(|i| !i.svg)
            || self.pdf.as_ref().is_some_and(|p| p.binary)
            || self.media.is_some()
    }

    pub(super) fn split(&self) -> bool {
        self.mode == Mode::Split && self.view == ViewKind::Diff
    }

    /// The text's left edge in the body, the left pane's in a split.
    pub(super) fn gutter(&self) -> f32 {
        match (self.view, self.split()) {
            (ViewKind::File, _) => num_w() + FOLD_W,
            (_, true) => SPLIT_LEFT_MARGIN + num_w() + SIGN_W,
            (_, false) => 2. * num_w() + SIGN_W,
        }
    }

    /// A side's pane in a body `width` wide; outside Split, the one pane whatever the side.
    pub(super) fn hpane(&self, width: f32, old_side: bool) -> HPane {
        let widest = self.data.as_ref().map_or((0, 0), |d| d.widest);
        hpane(self.split(), self.gutter(), widest, width, old_side)
    }

    /// How far a side's pane shows scrolled sideways.
    pub(crate) fn hscroll_of(&self, old_side: bool) -> f32 {
        if self.wrap { 0. } else { self.hscroll.min(self.hpane(self.body.get().size.width.as_f32(), old_side).reach()) }
    }

    /// A side's pane scrolled sideways to `x`, within its own range, as Monaco's `setScrollLeft` on that editor: the other
    /// pane follows.
    pub(super) fn set_hscroll(&mut self, old_side: bool, x: f32) {
        self.hscroll = x.clamp(0., self.hpane(self.body.get().size.width.as_f32(), old_side).max());
    }

    /// The px `from..to` of a side's line into its pane's room sideways, from where it shows scrolled (`width`: the body's).
    pub(super) fn reveal_x(&mut self, width: f32, old_side: bool, from: f32, to: f32) {
        if self.wrap {
            return;
        }
        let pane = self.hpane(width, old_side);
        if let Some(to) = pane.reveal(self.hscroll, from, to) {
            self.hscroll = to;
        }
    }

    /// Find's match `from..to` (bytes) of a side's line into view sideways, as Monaco reveals one: both panes go.
    pub(crate) fn reveal_match(&mut self, old_side: bool, from: usize, to: usize) {
        let advance = crate::metrics::advance();
        self.reveal_x(self.body.get().size.width.as_f32(), old_side, from as f32 * advance, to as f32 * advance);
    }

    pub(crate) fn split_shown(&self) -> bool {
        self.split()
    }

    pub(crate) fn gutter_w(&self) -> f32 {
        self.gutter()
    }
}

impl Drop for DiffState {
    fn drop(&mut self) {
        self.stop_colours.store(true, Ordering::Relaxed);
    }
}

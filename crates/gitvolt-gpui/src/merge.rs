//! The merge tool (`ui/src/conflicts/`): Current and Incoming side by side, the output below. A conflicted WIP
//! file opens it in place of the diff. The panes show each side's whole file with its regions tinted; a tick
//! rebuilds only its region in the output, an undoable edit that takes the ticks back too; hand edits elsewhere
//! stay. The work lives in `Tab::merge` while its file is open: every way of leaving it asks first
//! (`GitVolt::ask_unsaved`), and a hidden tab keeps it. Saving marks the file resolved.

mod actions;
pub(crate) mod align;
mod find;
pub(crate) mod model;
pub(crate) mod view;

use crate::app::Tab;
use crate::details::{FileChange, Origin};
use crate::diff::edit::EditState;
use crate::diff::model::{Side as Lines, Slider, scroll_held, slider_grab, slider_of};
use crate::diff::textmate::Span as TmSpan;
use crate::diff::view::HPane;
use crate::ui::arm::Origin as ArmOrigin;
use crate::write::WriteCtx;
use gpui::*;
use model::*;
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

const COLOUR_CHUNK: usize = 128;
/// A switch keeps the previous file up this long while the next one is read.
const SWITCH_WAIT: Duration = Duration::from_millis(200);
/// The merge tool's unsaved work on a file would be replaced: its row's actions wait.
pub(crate) const MERGE_SAVE_FIRST: &str = "Save the merge first";

/// What the panes' header and the output's bar take of the height.
const BAR_H: f32 = 29.;
/// Each editor's strip at its right edge: where its conflicts and changes are, and its viewport; as wide as the diff's
/// overview ruler.
const STRIP_W: f32 = crate::diff::view::RULER_W;
/// The panes' gutter: the hunk column, the numbers, the line buttons' lane.
const HUNK_W: f32 = 18.;
const LANE_W: f32 = 22.;
fn pane_gutter() -> f32 {
    HUNK_W + crate::diff::view::num_w() + LANE_W
}
fn out_gutter() -> f32 {
    crate::diff::view::num_w() + 10.
}
/// The conflict's file, whichever side of the worktree shows it.
pub(crate) fn is_conflict(file: &FileChange) -> bool {
    file.status == 'U' && matches!(file.origin, Origin::Wip { .. })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaneDrag {
    None,
    Text,
    /// The strip's slider.
    Strip,
    Horizontal,
}

/// One of the three editors' view of its text.
pub(crate) struct TextView {
    lines: Arc<Lines>,
    colours: Vec<Arc<Vec<Vec<TmSpan>>>>,
    pub(crate) scroll: f32,
    hscroll: f32,
    height: f32,
    width: f32,
    widest: usize,
    /// The editor, as last painted, for the mouse.
    pub(crate) body: Rc<Cell<Bounds<Pixels>>>,
    hover: Option<usize>,
    pointer_in: bool,
    pub(crate) drag: PaneDrag,
    /// The held slider's point: a share of the strip's slider, or px into the sideways thumb.
    grab: f32,
    focus: FocusHandle,
}

impl TextView {
    fn new(text: &str, cx: &mut App) -> Self {
        let lines = Lines::new(Some(text));
        let widest = lines.lines.iter().map(|l| l.text.len()).max().unwrap_or(0);
        Self {
            lines: Arc::new(lines),
            colours: Vec::new(),
            scroll: 0.,
            hscroll: 0.,
            height: 0.,
            width: 0.,
            widest,
            body: Rc::default(),
            hover: None,
            pointer_in: false,
            drag: PaneDrag::None,
            grab: 0.,
            focus: cx.focus_handle(),
        }
    }

    fn set_text(&mut self, text: &str) {
        let lines = Lines::new(Some(text));
        self.widest = lines.lines.iter().map(|l| l.text.len()).max().unwrap_or(0);
        self.lines = Arc::new(lines);
    }

    fn line_count(&self) -> usize {
        self.lines.lines.len().max(1)
    }

    pub(crate) fn height(&self) -> f32 {
        self.height
    }

    /// Ctrl+↑/↓'s line.
    pub(crate) fn scroll_by(&mut self, by: f32) {
        self.scroll = (self.scroll + by).clamp(0., self.max_scroll());
    }

    fn content(&self) -> f32 {
        self.line_count() as f32 * crate::metrics::line_h()
    }

    fn max_scroll(&self) -> f32 {
        (self.content() - self.height).max(0.)
    }

    /// Where line `n` (0-based) goes to stand in the middle.
    fn centre_on(&self, n: usize) -> f32 {
        (n as f32 * crate::metrics::line_h() - (self.height - crate::metrics::line_h()) / 2.)
            .clamp(0., self.max_scroll())
    }

    /// The line at `y` px from the editor's top.
    fn line_at(&self, y: f32) -> usize {
        (((y + self.scroll) / crate::metrics::line_h()).max(0.) as usize).min(self.line_count() - 1)
    }

    /// The strip's slider, on a strip `strip` tall: Monaco's scrollbar's (the diff's overview ruler's).
    fn strip_slider(&self, strip: f32) -> Option<Slider> {
        slider_of(self.height, self.content(), self.scroll, strip)
    }

    /// A press at `y` on the strip, `strip` tall: on its slider it holds the point it's on and nothing moves; off it the view
    /// jumps so the slider centres there, as Monaco's scrollbar with `scrollByPage` off. The held point then stays under the
    /// pointer.
    fn press_strip(&mut self, y: f32, strip: f32) {
        let Some(s) = self.strip_slider(strip) else { return };
        self.grab = slider_grab(y, self.height, self.content(), self.scroll, strip);
        self.scroll = scroll_held(&s, y, self.grab, self.max_scroll());
    }

    /// The held slider follows the pointer, at `y`: it moves exactly as far.
    fn drag_strip(&mut self, y: f32, strip: f32) {
        if let Some(s) = self.strip_slider(strip) {
            self.scroll = scroll_held(&s, y, self.grab, self.max_scroll());
        }
    }

    /// The text's sideways room and reach, its gutter `gutter` wide: Split's panes' (`HPane`).
    fn hpane(&self, gutter: f32) -> HPane {
        HPane {
            left: gutter,
            room: self.width - STRIP_W - gutter,
            content: self.widest as f32 * crate::metrics::advance(),
        }
    }
}

/// A double or triple click's ends, (line, byte) as shown, and whether it took the line.
type DragUnit = ((usize, usize), (usize, usize), bool);

/// A read-only side: a caret and a selection, in display bytes.
struct SidePane {
    pub(crate) side: Side,
    view: TextView,
    pub(crate) data: PaneData,
    /// Its own changes besides its conflicts, lines from 0 (an empty range: lines it removed, before its start).
    changes: Vec<Range<usize>>,
    caret: (usize, usize),
    anchor: Option<(usize, usize)>,
    want_col: Option<usize>,
}

impl SidePane {
    fn selected_text(&self) -> Option<String> {
        let a = self.anchor.filter(|a| *a != self.caret)?;
        let (from, to) = if a < self.caret { (a, self.caret) } else { (self.caret, a) };
        let lines = &self.view.lines.lines;
        let mut out = String::new();
        for n in from.0..=to.0 {
            let line = lines.get(n)?;
            let len = line.text.len();
            let a = if n == from.0 { from.1.min(len) } else { 0 };
            let b = if n == to.0 { to.1.min(len) } else { len };
            out.push_str(&line.raw_text(a, b));
            if n != to.0 {
                out.push('\n');
            }
        }
        Some(out)
    }

    /// Copy with nothing selected: the caret's line and its break.
    fn caret_line(&self) -> Option<String> {
        let line = self.view.lines.lines.get(self.caret.0)?;
        Some(format!("{}\n", line.raw_text(0, line.text.len())))
    }

    /// The caret goes to `at`; `select` keeps or starts a selection.
    fn caret_to(&mut self, at: (usize, usize), select: bool) {
        if select {
            self.anchor = self.anchor.or(Some(self.caret));
        } else {
            self.anchor = None;
        }
        self.caret = at;
        let n = at.0 as f32 * crate::metrics::line_h();
        if n < self.view.scroll {
            self.view.scroll = n;
        } else if n + crate::metrics::line_h() > self.view.scroll + self.view.height {
            self.view.scroll = n + crate::metrics::line_h() - self.view.height;
        }
    }
}

/// The output's marks as of an edit: what an undo or redo brings back with its text.
#[derive(Debug, Clone, PartialEq)]
struct Marks {
    picks: Picks,
    spans: Vec<Span>,
    edited: BTreeSet<u32>,
    typed: bool,
}

pub(crate) struct Output {
    pub(crate) view: TextView,
    pub(crate) edit: EditState,
    pub(crate) spans: Vec<Span>,
    pub(crate) edited: BTreeSet<u32>,
    typed: bool,
    pub(crate) regions: Vec<OutRegion>,
    marks: HashMap<u64, Marks>,
    /// The output's length, and whether it ends without a line break, as of the last change.
    last_len: usize,
    last_open_end: bool,
    version_seen: u64,
    recolour: u64,
}

impl Output {
    fn relayout(&mut self) {
        let text = self.edit.buffer.flat();
        self.regions = self.spans.iter().map(|s| region_of(text, s)).collect();
        self.view.set_text(text);
    }

    fn remember(&mut self) {
        let text = &self.edit.buffer.text;
        self.last_len = text.len_bytes();
        self.last_open_end = text.len_bytes() > 0 && text.byte(text.len_bytes() - 1) != b'\n';
    }

    fn caret_line(&self) -> usize {
        self.edit.line_col(self.edit.buffer.caret()).0
    }

    /// Buffer offset `at`, as (line, byte) of the lines shown.
    fn shown(&self, at: usize) -> (usize, usize) {
        let (n, col) = self.edit.line_col(at);
        (n, self.view.lines.lines.get(n).map_or(col, |l| l.display(col as u32) as usize))
    }

    /// Each region's place, top to bottom.
    pub(crate) fn regions_sorted(&self) -> Vec<OutRegion> {
        let mut r = self.regions.clone();
        r.sort_by_key(|x| x.start);
        r
    }

    /// What Save sends: an output nobody typed in goes out as built, so a mixed-EOL file keeps each line's own.
    fn text_to_save(&self, built: &str) -> String {
        if normalized(self.edit.buffer.flat()) == normalized(built) {
            built.to_string()
        } else {
            self.edit.text_to_save()
        }
    }

    fn caret_to(&mut self, at: usize) {
        self.edit.buffer.move_to(at);
        self.edit.want_col = None;
    }

    pub(crate) fn show_caret(&mut self) {
        let n = self.caret_line() as f32 * crate::metrics::line_h();
        if n < self.view.scroll {
            self.view.scroll = n;
        } else if n + crate::metrics::line_h() > self.view.scroll + self.view.height {
            self.view.scroll = (n + crate::metrics::line_h() - self.view.height).min(self.view.max_scroll());
        }
    }
}

enum Loaded {
    Loading,
    Failed(String),
    /// `None`: the file isn't conflicted any more.
    Ready(Option<Rc<ConflictFile>>),
}

pub(crate) struct MergeTool {
    /// The editor a press last went into: what Ctrl+C copies from.
    last_pressed: usize,
    /// A double or triple click's word or line, as (line, byte) ends, and whether it's the line: a drag from it goes by
    /// words or lines, as Monaco's.
    drag_unit: Option<DragUnit>,
    worktree: String,
    pub(crate) path: String,
    loaded: Loaded,
    pub(crate) picks: Picks,
    panes: Vec<SidePane>,
    pub(crate) output: Option<Output>,
    saving: bool,
    /// A non-text conflict's write is on its way.
    busy: bool,
    /// Where it opens, once it's been given its size.
    pending_reveal: Option<u32>,
    /// The file the header names while this one's still up.
    generation: u64,
    /// The base as the work started from it; `None` with a file means no file on disk.
    pub(crate) base: Option<String>,
    /// While the conflict's read again: what was there, to keep its ticks if the conflict is the same.
    kept: Option<(Rc<ConflictFile>, Picks, bool)>,
    aligned: Aligned,
}

/// How the editors' lines correspond (`align`): Current's against Incoming's, each pane's against the output as of the
/// output's version, and each editor's scroll as the last sync left it.
#[derive(Default)]
struct Aligned {
    panes: align::LineMap,
    output: Option<(u64, [align::LineMap; 2])>,
    at: [f32; 3],
}

impl MergeTool {
    fn loading(worktree: String, path: String) -> Self {
        Self {
            last_pressed: 2,
            drag_unit: None,
            worktree,
            path,
            loaded: Loaded::Loading,
            picks: Picks::new(),
            panes: Vec::new(),
            output: None,
            saving: false,
            busy: false,
            pending_reveal: None,
            generation: 0,
            base: None,
            kept: None,
            aligned: Aligned::default(),
        }
    }

    pub(crate) fn file(&self) -> Option<&Rc<ConflictFile>> {
        match &self.loaded {
            Loaded::Ready(f) => f.as_ref(),
            _ => None,
        }
    }

    /// Nothing to keep: no tick, no hand edit.
    pub(crate) fn dirty(&self) -> bool {
        self.output.as_ref().is_some_and(|o| o.typed || !o.edited.is_empty()) || any_picked(&self.picks)
    }

    pub(crate) fn textual(&self) -> bool {
        self.file().is_some_and(|f| f.textual())
    }

    fn build(
        file: Rc<ConflictFile>,
        picks: Picks,
        base: Option<String>,
        generation: u64,
        worktree: String,
        cx: &mut App,
    ) -> Self {
        let path = file.path.clone();
        let mut tool = Self::loading(worktree.clone(), path);
        tool.generation = generation;
        tool.base = base.clone();
        if file.textual() {
            let eol = eol_text(&file.eol);
            let (text, _) = build_output(&file.segments, &picks, eol);
            let mut panes = Vec::new();
            let texts = [Side::Current, Side::Incoming].map(|s| file.pane(s).map_or(String::new(), |p| p.text.clone()));
            let lines = [align::lines_of(&texts[0]), align::lines_of(&texts[1])];
            for side in [Side::Current, Side::Incoming] {
                let data = file.pane(side).cloned().unwrap_or_default();
                let (i, o) = (side.index(), 1 - side.index());
                let taken = align::taken_from(&file.segments, if o == 0 { Side::Current } else { Side::Incoming });
                let changes = align::own_changes(&lines[i], &lines[o], &align::lines_of(&taken));
                panes.push(SidePane {
                    side,
                    view: TextView::new(&data.text, cx),
                    data,
                    changes,
                    caret: (0, 0),
                    anchor: None,
                    want_col: None,
                });
            }
            tool.aligned.panes = align::LineMap::of(&lines[0], &lines[1]);
            let edit = EditState::new(&text, None, base.unwrap_or_default(), worktree, cx);
            let view = TextView::new(edit.buffer.flat(), cx);
            let spans = spans_of_built(&file.segments, &picks, eol);
            let mut output = Output {
                view,
                edit,
                spans,
                edited: BTreeSet::new(),
                typed: false,
                regions: Vec::new(),
                marks: HashMap::new(),
                last_len: 0,
                last_open_end: false,
                version_seen: 0,
                recolour: 0,
            };
            output.relayout();
            output.remember();
            output.marks.insert(
                output.edit.buffer.version(),
                Marks { picks: picks.clone(), spans: output.spans.clone(), edited: BTreeSet::new(), typed: false },
            );
            output.version_seen = output.edit.buffer.version();
            tool.panes = panes;
            tool.output = Some(output);
            tool.pending_reveal = opening_region(&file.segments, &picks, &BTreeSet::new());
        }
        tool.picks = picks;
        tool.loaded = Loaded::Ready(Some(file));
        tool
    }

    /// The panel's room for it: `width` by `height` under the file's header.
    pub(crate) fn set_size(&mut self, width: f32, height: f32) {
        let editor = ((height - 1.) / 2. - BAR_H).floor().max(0.);
        let half = (width / 2.).floor();
        for (i, p) in self.panes.iter_mut().enumerate() {
            p.view.height = editor;
            p.view.width = if i == 0 { half } else { width - half - 1. };
            p.view.scroll = p.view.scroll.clamp(0., p.view.max_scroll());
        }
        if let Some(o) = self.output.as_mut() {
            o.view.height = (height - 1. - editor - BAR_H - BAR_H).max(0.);
            o.view.width = width;
            o.view.scroll = o.view.scroll.clamp(0., o.view.max_scroll());
        }
        if editor > 0.
            && let Some(id) = self.pending_reveal.take()
        {
            self.reveal(id);
        }
    }

    /// Region `id` in view in all three, with the output's caret at its start.
    fn reveal(&mut self, id: u32) {
        for p in &mut self.panes {
            if let Some(r) = p.data.regions.iter().find(|g| g.id == id) {
                p.view.scroll = p.view.centre_on(r.start.saturating_sub(1));
            }
        }
        let Some(o) = self.output.as_mut() else { return };
        let Some(s) = o.spans.iter().find(|s| s.id == id).copied() else { return };
        o.caret_to(s.from);
        let line = o.caret_line();
        o.view.scroll = o.view.centre_on(line);
    }

    /// The others follow one that scrolled. Down, by their lines' correspondence (`align`), so corresponding lines stay
    /// level whatever scrolled it: the panes by their own, so as the output scrolls, Incoming follows Current; and only once
    /// it's scrolled down, so a sideways scroll or a caret that stays in view moves nothing down. Sideways, to the same px,
    /// as far as each goes.
    pub(crate) fn sync_scroll(&mut self, from: usize) {
        let (top, left) = {
            let v = self.view(from);
            (v.scroll, v.hscroll)
        };
        let count = self.editor_count();
        let down = count == 3 && top != self.aligned.at[from];
        for to in 0..count {
            if to == from {
                continue;
            }
            if down {
                let via = if from == 2 && to == 1 { 0 } else { from };
                let at = self.project(via, to, self.view(via).scroll);
                let v = self.view_mut(to);
                v.scroll = at.clamp(0., v.max_scroll());
            }
            let gutter = if to < self.panes.len() { pane_gutter() } else { out_gutter() };
            let v = self.view_mut(to);
            // No further than its own text goes, as each Monaco clamps the scroll it's given.
            v.hscroll = left.min(v.hpane(gutter).max());
        }
        for i in 0..count {
            self.aligned.at[i] = self.view(i).scroll;
        }
    }

    /// Where editor `to` scrolls to as editor `from` scrolls to `top`.
    fn project(&mut self, from: usize, to: usize, top: f32) -> f32 {
        let h = crate::metrics::line_h();
        if from < 2 && to < 2 {
            return self.aligned.panes.project(top, h, from == 1);
        }
        let Some(o) = self.output.as_ref() else { return top };
        let version = o.edit.buffer.version();
        if self.aligned.output.as_ref().is_none_or(|(v, _)| *v != version) {
            let out = align::lines_of(o.edit.buffer.flat());
            let map = |p: &SidePane| align::LineMap::of(&align::lines_of(&p.data.text), &out);
            self.aligned.output = Some((version, [map(&self.panes[0]), map(&self.panes[1])]));
        }
        let maps = &self.aligned.output.as_ref().expect("just made").1;
        if to == 2 { maps[from].project(top, h, false) } else { maps[to].project(top, h, true) }
    }

    pub(crate) fn editor_count(&self) -> usize {
        self.panes.len() + usize::from(self.output.is_some())
    }

    /// 0 and 1: the panes; 2: the output.
    pub(crate) fn view(&self, i: usize) -> &TextView {
        if i < self.panes.len() { &self.panes[i].view } else { &self.output.as_ref().expect("an output").view }
    }

    fn view_mut(&mut self, i: usize) -> &mut TextView {
        if i < self.panes.len() { &mut self.panes[i].view } else { &mut self.output.as_mut().expect("an output").view }
    }

    /// `next` becomes the picks; the regions it changes are rebuilt in the output, as one edit.
    pub(crate) fn apply(&mut self, next: Picks) -> bool {
        let Some(file) = self.file().cloned() else { return false };
        let eol = eol_text(&file.eol);
        let prev = std::mem::replace(&mut self.picks, next);
        let Some(o) = self.output.as_mut() else { return false };
        let list: Vec<(u32, String)> = conflicts(&file.segments)
            .filter_map(|s| {
                let lines = region_lines(s, self.picks.get(&s.id));
                let same = prev.get(&s.id).is_some_and(|p| region_lines(s, Some(p)) == lines);
                (!same).then(|| (s.id, normalized(&region_text(&lines, eol))))
            })
            .collect();
        if list.is_empty() {
            o.marks.insert(
                o.edit.buffer.version(),
                Marks { picks: self.picks.clone(), spans: o.spans.clone(), edited: o.edited.clone(), typed: o.typed },
            );
            return false;
        }
        // Later regions first: earlier ones' offsets stay good. Each span's place is worked out as it goes.
        let mut spans = o.spans.clone();
        spans.sort_by_key(|s| s.from);
        let mut ops = Vec::new();
        let mut next_spans = Vec::new();
        let mut delta: isize = 0;
        for s in &spans {
            let from = (s.from as isize + delta) as usize;
            match list.iter().find(|(id, _)| *id == s.id) {
                Some((_, t)) => {
                    ops.push((s.from..s.to, t.clone()));
                    next_spans.push(Span { id: s.id, from, to: from + t.len() });
                    delta += t.len() as isize - (s.to - s.from) as isize;
                }
                None => next_spans.push(Span { id: s.id, from, to: (s.to as isize + delta) as usize }),
            }
        }
        o.edit.buffer.apply_ops(&ops);
        o.spans = next_spans;
        for (id, _) in &list {
            o.edited.remove(id);
        }
        o.version_seen = o.edit.buffer.version();
        o.marks.insert(
            o.version_seen,
            Marks { picks: self.picks.clone(), spans: o.spans.clone(), edited: o.edited.clone(), typed: o.typed },
        );
        o.relayout();
        o.remember();
        true
    }

    /// The output's text changed through the editor: its marks follow, or an undo or redo brings them back.
    pub(crate) fn after_output_edit(&mut self) {
        let Some(o) = self.output.as_mut() else { return };
        let version = o.edit.buffer.version();
        if version == o.version_seen {
            return;
        }
        o.version_seen = version;
        match o.edit.buffer.take_change() {
            None => {
                if let Some(m) = o.marks.get(&version).cloned() {
                    o.spans = m.spans;
                    o.edited = m.edited;
                    o.typed = m.typed;
                    self.picks = m.picks;
                }
            }
            Some((start, removed, inserted)) => {
                o.typed = true;
                let before = o.spans.clone();
                let mut tracked = track_spans(&before, start, removed, inserted);
                for (s, now) in before.iter().zip(tracked.iter_mut()) {
                    let open_end = s.from < s.to && s.to == o.last_len && o.last_open_end;
                    if !change_hits(start, removed, inserted, s.from, s.to, open_end) {
                        continue;
                    }
                    o.edited.insert(s.id);
                    // Typing into an empty region, or at the end of one that ends the file unterminated,
                    // extends it: those edges don't grow by themselves.
                    if (s.from == s.to && start == s.from) || (open_end && start == s.to) {
                        now.from = s.from;
                        now.to = s.to + inserted;
                    }
                }
                o.spans = tracked;
                let marks = Marks {
                    picks: self.picks.clone(),
                    spans: o.spans.clone(),
                    edited: o.edited.clone(),
                    typed: o.typed,
                };
                o.marks.insert(version, marks);
            }
        }
        o.relayout();
        o.remember();
        o.show_caret();
    }

    /// A pane's Space or click: its region's line, or the whole hunk.
    pub(crate) fn toggle(&mut self, id: u32, side: Side, line: Option<usize>) -> bool {
        let Some(file) = self.file().cloned() else { return false };
        let Some(seg) = file.conflict(id) else { return false };
        let next = match line {
            Some(i) => toggle_line(&self.picks, id, side, i),
            None => toggle_hunk(&self.picks, seg, side),
        };
        self.apply(next);
        true
    }

    /// The count over the arrows: "Conflict 1 of 2", or "2 conflicts".
    pub(crate) fn count_text(&self) -> String {
        let Some(o) = self.output.as_ref() else { return String::new() };
        let regions = o.regions_sorted();
        if regions.is_empty() {
            return String::new();
        }
        let line = o.caret_line() + 1;
        match regions.iter().position(|r| line >= r.start && line < r.start + r.lines.max(1)) {
            Some(at) => format!("Conflict {} of {}", at + 1, regions.len()),
            None => format!("{} {}", regions.len(), if regions.len() == 1 { "conflict" } else { "conflicts" }),
        }
    }

    /// F7 and Shift+F7.
    fn step(&mut self, forward: bool) -> bool {
        let Some(o) = self.output.as_ref() else { return false };
        let Some(r) = next_region(&o.regions, o.caret_line() + 1, forward) else { return false };
        self.reveal(r.id);
        true
    }
}

/// Where the reader was in a file's tool: each editor's scroll and caret (web: `MergeView`), for the conflict it was in.
pub(crate) struct MergeView {
    file: Rc<ConflictFile>,
    panes: Vec<(f32, f32, (usize, usize))>,
    output: (f32, f32, usize),
}

impl MergeTool {
    pub(crate) fn key(&self) -> (String, String) {
        (self.worktree.clone(), self.path.clone())
    }

    /// `None` until a text conflict's editors are built.
    fn view_state(&self) -> Option<MergeView> {
        let file = self.file().filter(|f| f.textual())?.clone();
        let o = self.output.as_ref()?;
        Some(MergeView {
            file,
            panes: self.panes.iter().map(|p| (p.view.scroll, p.view.hscroll, p.caret)).collect(),
            output: (o.view.scroll, o.view.hscroll, o.edit.buffer.caret()),
        })
    }

    /// Opens where `v` was, rather than at the first conflict, if its conflict is this one.
    fn restore_view(&mut self, v: &MergeView) {
        if self.file().is_none_or(|f| f.segments != v.file.segments) || self.panes.len() != v.panes.len() {
            return;
        }
        for (p, &(scroll, hscroll, caret)) in self.panes.iter_mut().zip(&v.panes) {
            (p.view.scroll, p.view.hscroll, p.caret, p.anchor) = (scroll, hscroll, caret, None);
        }
        if let Some(o) = self.output.as_mut() {
            (o.view.scroll, o.view.hscroll) = (v.output.0, v.output.1);
            let at = v.output.2;
            if at <= o.edit.buffer.len() && o.edit.buffer.flat().is_char_boundary(at) {
                o.caret_to(at);
            }
        }
        self.pending_reveal = None;
    }
}

impl Tab {
    /// The merge tool shown, or none. The one going keeps where the reader was for its file's next build (another file
    /// and back, a re-read), which opens there while its conflict is the same (web: `MergeTool`'s `views`).
    pub(crate) fn put_merge(&mut self, tool: Option<MergeTool>) {
        if let Some(old) = self.merge.take()
            && let Some(v) = old.view_state()
        {
            self.merge_views.insert(old.key(), v);
        }
        self.merge = tool.map(|mut t| {
            if let Some(v) = self.merge_views.get(&t.key()) {
                t.restore_view(v);
            }
            t
        });
    }

    /// The merge tool, while it's what the open file shows.
    pub(crate) fn merge_shown(&self) -> Option<&MergeTool> {
        self.diff.as_ref().filter(|d| is_conflict(&d.file) && self.history.is_none())?;
        self.merge.as_ref()
    }

    pub(crate) fn merge_shown_mut(&mut self) -> Option<&mut MergeTool> {
        self.diff.as_ref().filter(|d| is_conflict(&d.file) && self.history.is_none())?;
        self.merge.as_mut()
    }

    /// Unsaved merge work, in this tab.
    pub(crate) fn merge_dirty(&self) -> bool {
        self.merge_shown().is_some_and(MergeTool::dirty)
    }

    /// Unsaved edits to its open file, or an unsaved merge: closing the tab or GitVolt asks first.
    pub(crate) fn unsaved(&self) -> bool {
        self.diff.as_ref().is_some_and(|d| d.editing_dirty()) || self.merge_dirty()
    }

    /// Unsaved merge work on this file (the WIP row's actions wait for it).
    pub(crate) fn merge_dirty_on(&self, path: &str) -> bool {
        self.merge_shown().is_some_and(|m| m.path == path && m.dirty())
    }
}

/// Each side's name for the worktree's operation, as its pane titles name them (web: `sidesIn`).
pub(crate) fn sides_of(tab: &Tab, worktree: &str, target: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(g) = tab.graph.as_ref() else { return (None, None) };
    let branch = g.worktree_branch(worktree).map(|b| b.trim_start_matches("refs/heads/").to_string());
    let short = |s: &str| s.chars().take(7).collect::<String>();
    let name_at = |sha: &str| {
        let row = g.by_sha.get(sha).and_then(|i| g.rows.get(*i))?;
        let chips: Vec<_> = row.chips.iter().filter(|c| !c.tag).collect();
        chips.iter().find(|c| c.local).map(|c| c.name.to_string()).or_else(|| {
            chips
                .iter()
                .flat_map(|c| c.remotes.first())
                .next()
                .map(|r| r.1.trim_start_matches("refs/remotes/").to_string())
        })
    };
    use gitvolt_graph::InProgress as P;
    match g.in_progress.get(worktree) {
        Some(P::Merge { merge_head, message, .. }) => (
            branch,
            Some(
                target
                    .map(str::to_string)
                    .or_else(|| crate::commit_box::merged_name(message))
                    .unwrap_or_else(|| short(merge_head)),
            ),
        ),
        Some(P::Rebase { onto, head_name, stopped_at, .. }) => (
            Some(target.map(str::to_string).or_else(|| name_at(onto)).unwrap_or_else(|| short(onto))),
            if !head_name.is_empty() {
                Some(head_name.trim_start_matches("refs/heads/").to_string())
            } else {
                stopped_at.as_deref().map(short)
            },
        ),
        Some(P::CherryPick { head, .. }) => (branch, head.as_deref().map(short)),
        Some(P::Revert { head, .. }) => (branch, head.as_deref().map(|h| format!("revert of {}", short(h)))),
        _ => (None, None),
    }
}

impl crate::app::GitVolt {
    /// A conflicted file's conflict in a sentence, its sides named as the merge tool's panes name them (`ConflictTip`).
    pub(crate) fn conflict_tip(&self, tab: &Tab, worktree: &str, kind: &str) -> String {
        let target = self.ops.journal(tab.id, worktree).and_then(|j| j.paused.as_ref()).map(|p| p.target.clone());
        let (current, incoming) = sides_of(tab, worktree, target.as_deref());
        model::conflict_sentence(kind, current.as_deref(), incoming.as_deref())
    }
}

#[cfg(test)]
mod tests;

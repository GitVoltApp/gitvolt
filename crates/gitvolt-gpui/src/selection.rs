//! Selecting rows of the graph (`ui/src/repo/store.ts`' `selectRow` and `pick`; `details/CompareHeader.tsx`,
//! `details/MultiSummary.tsx`; the `selection` menu): a click selects a row, Ctrl+click toggles one, Shift+click and
//! Shift+arrows take a range from the anchor. Two rows are a compare, the first picked as FROM; three or more a
//! multi-selection, with nothing to load. A reveal panel's rows take the same clicks: the commits a branch preset hides
//! join a selection by id, where the graph's order has them.

use crate::app::{GitVolt, KeyArea, Tab, icon};
use crate::details::{Files, Origin, avatar, file_changes};
use crate::model::{RowView, SHORT_SHA};
use crate::theme;
use crate::ui::menu::{MenuRow, Variant, grouped};
use crate::ui::scrollbar::OneAxis;
use crate::ui::tooltip::{Anchor, tip};
use gitvolt_core::api::Request;
use gitvolt_graph::NodeKind;
use gpui::prelude::*;
use gpui::*;
use std::collections::HashMap;
use std::rc::Rc;

/// A picked row: a graph row, or a commit a branch preset hides (a reveal panel's row), by id (web: `Spot`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Spot {
    Row(usize),
    Hidden(SharedString),
}

impl Spot {
    pub(crate) fn row(&self) -> Option<usize> {
        match self {
            Spot::Row(i) => Some(*i),
            Spot::Hidden(_) => None,
        }
    }
}

/// A commit a branch preset hides, as a reveal panel showed it (web: `HiddenPick`): its row (the panel's `rows[ix]`), its
/// place in graph order, the `k`th after graph row `after` (by id: a commit's, or its run's ⋮ row's), and its panel's
/// (the id of the row that opens it).
#[derive(Clone)]
pub(crate) struct HiddenPick {
    rows: Rc<Vec<RowView>>,
    ix: usize,
    after: SharedString,
    k: usize,
    panel: SharedString,
}

impl HiddenPick {
    pub(crate) fn row(&self) -> &RowView {
        &self.rows[self.ix]
    }
}

/// A reveal panel's commits that have no graph row, each with its place in graph order: after the nearest of the panel's
/// rows above it that is a graph row, else after the row it opens on (its ⋮ row, or its folded merge, whose commits all
/// come after it). Web: `hiddenOf`.
pub(crate) fn hidden_of(
    g: &crate::model::GraphView,
    rows: &Rc<Vec<RowView>>,
    at: usize,
) -> Vec<(SharedString, HiddenPick)> {
    let panel = g.rows.get(at).map(|r| r.id.clone()).unwrap_or_default();
    let (mut after, mut k) = (panel.clone(), 0);
    let mut out = Vec::new();
    for (ix, row) in rows.iter().enumerate() {
        if g.by_sha.contains_key(row.id.as_ref()) {
            after = row.id.clone();
            k = 0;
        } else {
            k += 1;
            out.push((
                row.id.clone(),
                HiddenPick { rows: rows.clone(), ix, after: after.clone(), k, panel: panel.clone() },
            ));
        }
    }
    out
}

/// The rows of a compare or a multi-selection, in the order they were picked; a compare's FROM is the first, its TO the
/// second. Empty for a single selection. `cursor` is the keyboard's row, `anchor` where a Shift range starts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Picks {
    pub(crate) rows: Vec<Spot>,
    anchor: Option<Spot>,
    cursor: Option<Spot>,
}

impl Picks {
    /// The keyboard's row, when it's a graph row.
    pub(crate) fn cursor_row(&self) -> Option<usize> {
        self.cursor.as_ref().and_then(Spot::row)
    }

    /// The keyboard's commit, when it's one a preset hides.
    pub(crate) fn hidden_cursor(&self) -> Option<&str> {
        match &self.cursor {
            Some(Spot::Hidden(id)) => Some(id),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SelectMods {
    pub(crate) ctrl: bool,
    pub(crate) shift: bool,
}

impl From<Modifiers> for SelectMods {
    fn from(m: Modifiers) -> Self {
        Self { ctrl: m.control || m.platform, shift: m.shift }
    }
}

/// What a compare has on its TO side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompareTo {
    Commit(String),
    Worktree(String),
}

impl CompareTo {
    /// The commit it names, unless it's the worktree's files.
    pub(crate) fn sha(&self) -> Option<&str> {
        match self {
            CompareTo::Commit(s) => Some(s),
            CompareTo::Worktree(_) => None,
        }
    }
}

/// A compare in the details panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Compare {
    pub(crate) from: String,
    pub(crate) to: CompareTo,
}

/// What a press comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    Nothing,
    One(Spot),
    Pick { rows: Vec<Spot>, anchor: Option<Spot>, cursor: Spot },
}

/// What `rows` (pick order) are, by their kinds.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Shape {
    One(Spot),
    Compare(Spot, Spot),
    /// A commit's row and a WIP row's, in that order.
    Worktree(Spot, Spot),
    Multi(Vec<Spot>),
}

/// What a press and a pick go by: each row's kind (a hidden commit's, a commit's even when no panel placed it; `None`:
/// no such row), and a Shift range from one to another (web: `spanOf`).
trait Order {
    fn kind(&self, spot: &Spot) -> Option<NodeKind>;
    /// From `from` out to `to`, in graph order; `None` when a hidden end's place isn't known.
    fn span(&self, from: &Spot, to: &Spot) -> Option<Vec<Spot>>;
}

/// The tab's rows and the hidden commits its panels showed.
struct TabOrder<'a> {
    g: &'a crate::model::GraphView,
    hidden: &'a HashMap<SharedString, HiddenPick>,
}

impl TabOrder<'_> {
    /// Where `spot` sits in graph order: a graph row at `(row, 0)`, a hidden commit `k` places after the row it follows.
    fn place(&self, spot: &Spot) -> Option<(usize, usize)> {
        match spot {
            Spot::Row(i) => Some((*i, 0)),
            Spot::Hidden(id) => {
                let h = self.hidden.get(id)?;
                Some((*self.g.by_sha.get(h.after.as_ref())?, h.k))
            }
        }
    }

    /// `spots` newest first; one with no place known, last.
    fn sorted(&self, spots: &[Spot]) -> Vec<Spot> {
        let mut out = spots.to_vec();
        out.sort_by_key(|p| self.place(p).unwrap_or((usize::MAX, 0)));
        out
    }

    fn row<'b>(&'b self, spot: &Spot) -> Option<&'b RowView> {
        match spot {
            Spot::Row(i) => self.g.rows.get(*i),
            Spot::Hidden(id) => self.hidden.get(id).map(HiddenPick::row),
        }
    }

    fn id(&self, spot: &Spot) -> Option<String> {
        match spot {
            Spot::Row(i) => self.g.rows.get(*i).map(|r| r.id.to_string()),
            Spot::Hidden(id) => Some(id.to_string()),
        }
    }
}

impl Order for TabOrder<'_> {
    fn kind(&self, spot: &Spot) -> Option<NodeKind> {
        match spot {
            Spot::Row(i) => self.g.rows.get(*i).map(|r| r.kind),
            Spot::Hidden(_) => Some(self.row(spot).map_or(NodeKind::Commit, |r| r.kind)),
        }
    }

    /// The graph rows between them, and the hidden commits between them of the panels either end is in.
    fn span(&self, from: &Spot, to: &Spot) -> Option<Vec<Spot>> {
        let (a, b) = (self.place(from)?, self.place(to)?);
        let (lo, hi) = (a.min(b), a.max(b));
        let mut spots: Vec<Spot> = (lo.0..=hi.0).filter(|i| (*i, 0) >= lo && (*i, 0) <= hi).map(Spot::Row).collect();
        let panel = |p: &Spot| match p {
            Spot::Hidden(id) => self.hidden.get(id).map(|h| h.panel.clone()),
            Spot::Row(_) => None,
        };
        let panels = [panel(from), panel(to)];
        for (id, h) in self.hidden {
            let spot = Spot::Hidden(id.clone());
            if panels.contains(&Some(h.panel.clone())) && self.place(&spot).is_some_and(|p| p >= lo && p <= hi) {
                spots.push(spot);
            }
        }
        let mut sorted = self.sorted(&spots);
        if b < a {
            sorted.reverse();
        }
        Some(sorted)
    }
}

/// `pick`: a ⋮ row never joins. One row is a single selection; two are a compare, a commit with a WIP row against that
/// working tree, and two WIP rows can't be compared, so the cursor's is selected alone.
fn shape_of(picked: &[Spot], cursor: &Spot, order: &dyn Order) -> Shape {
    let rows: Vec<Spot> = picked.iter().filter(|p| order.kind(p) != Some(NodeKind::Collapsed)).cloned().collect();
    match rows.as_slice() {
        [] => Shape::One(cursor.clone()),
        [one] => Shape::One(one.clone()),
        [a, b] => {
            let wip = |p: &Spot| order.kind(p) == Some(NodeKind::Wip);
            match (wip(a), wip(b)) {
                (false, false) => Shape::Compare(a.clone(), b.clone()),
                (true, true) => Shape::One(cursor.clone()),
                (false, true) => Shape::Worktree(a.clone(), b.clone()),
                (true, false) => Shape::Worktree(b.clone(), a.clone()),
            }
        }
        _ => Shape::Multi(rows),
    }
}

/// From the selection as it is (`selected`: a single selection's row, a hidden commit's too), what a press on `index` with
/// `mods` does (web: `press`).
fn step(selected: Option<Spot>, picks: &Picks, order: &dyn Order, index: Spot, mods: SelectMods) -> Step {
    let Some(here) = order.kind(&index) else { return Step::Nothing };
    if here == NodeKind::Collapsed && !mods.shift {
        return Step::One(index);
    }
    let current: Vec<Spot> =
        if picks.rows.is_empty() { selected.clone().into_iter().collect() } else { picks.rows.clone() };
    let anchor = if picks.rows.is_empty() { selected } else { picks.anchor.clone().or(picks.cursor.clone()) };
    if mods.shift {
        let Some((from, span)) = anchor.and_then(|from| Some((from.clone(), order.span(&from, &index)?))) else {
            return Step::One(index);
        };
        let rows = if mods.ctrl {
            let mut rows = current.clone();
            rows.extend(span.into_iter().filter(|i| !current.contains(i)));
            rows
        } else {
            span
        };
        return Step::Pick { rows, anchor: Some(from), cursor: index };
    }
    if mods.ctrl && current.contains(&index) {
        if current.len() == 1 {
            return Step::Nothing;
        }
        let rows: Vec<Spot> = current.into_iter().filter(|i| *i != index).collect();
        let last = rows.last().cloned().unwrap_or_else(|| index.clone());
        let cursor = match &picks.cursor {
            Some(c) if *c != index => c.clone(),
            _ => last.clone(),
        };
        let anchor = if anchor.as_ref() == Some(&index) { last } else { anchor.unwrap_or(last) };
        return Step::Pick { rows, anchor: Some(anchor), cursor };
    }
    if mods.ctrl && !current.is_empty() {
        let mut rows = current;
        rows.push(index.clone());
        return Step::Pick { rows, anchor: Some(index.clone()), cursor: index };
    }
    Step::One(index)
}

/// `CommitRef`: one selected commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommitRef {
    pub(crate) oid: String,
    pub(crate) summary: String,
    pub(crate) merge: bool,
}

/// The rows a selection's menu goes by: commits only (no WIP, no stash), newest first.
fn commit_refs(spots: &[Spot], order: &TabOrder) -> Vec<CommitRef> {
    order
        .sorted(spots)
        .iter()
        .filter_map(|p| order.row(p))
        .filter(|r| matches!(r.kind, NodeKind::Commit | NodeKind::Merge))
        .map(|r| CommitRef { oid: r.id.to_string(), summary: r.summary.to_string(), merge: r.parents.len() > 1 })
        .collect()
}

impl Tab {
    /// The selected rows as a set, for painting.
    pub(crate) fn picked(&self) -> Rc<std::collections::HashSet<usize>> {
        Rc::new(self.picks.rows.iter().filter_map(Spot::row).collect())
    }

    /// Every selected commit by id, hidden ones too: what a reveal panel's rows show.
    pub(crate) fn selected_ids(&self) -> std::collections::HashSet<String> {
        let Some(g) = self.graph.as_deref() else { return Default::default() };
        let order = TabOrder { g, hidden: &self.hidden_picks };
        self.selected_spots().iter().filter_map(|p| order.id(p)).collect()
    }

    /// A single selection's row (a hidden commit's too), else the picks.
    fn selected_spots(&self) -> Vec<Spot> {
        if !self.picks.rows.is_empty() {
            return self.picks.rows.clone();
        }
        self.single().into_iter().collect()
    }

    /// A single selection's row: a hidden commit's, or a graph row's.
    fn single(&self) -> Option<Spot> {
        match &self.revealed {
            Some(id) => Some(Spot::Hidden(id.clone().into())),
            None => self.selected.map(Spot::Row),
        }
    }

    /// A multi-selection's commits, newest first: more than a compare holds.
    pub(crate) fn multi_ids(&self) -> Option<Vec<Spot>> {
        if self.picks.rows.len() < 3 {
            return None;
        }
        let g = self.graph.as_deref()?;
        Some(TabOrder { g, hidden: &self.hidden_picks }.sorted(&self.picks.rows))
    }

    /// The selected commits, however many: a single commit's, a compare's two, a multi-selection's.
    fn selected_commits(&self) -> Vec<CommitRef> {
        let Some(g) = self.graph.as_deref() else { return Vec::new() };
        commit_refs(&self.selected_spots(), &TabOrder { g, hidden: &self.hidden_picks })
    }

    /// Whether the row belongs to a selection of two or more commits: its right-click is the selection's.
    fn in_commit_selection(&self, spot: &Spot) -> bool {
        self.picks.rows.contains(spot) && self.selected_commits().len() >= 2
    }

    /// The spot of commit `id`: its graph row, or itself, hidden.
    pub(crate) fn spot_of(&self, id: &str) -> Spot {
        match self.graph.as_ref().and_then(|g| g.by_sha.get(id)) {
            Some(i) => Spot::Row(*i),
            None => Spot::Hidden(SharedString::from(id.to_string())),
        }
    }
}

impl GitVolt {
    /// A press on a graph row, or a keyboard move with `mods`.
    pub(crate) fn select_row(&mut self, index: usize, mods: SelectMods, cx: &mut Context<Self>) {
        self.press(Spot::Row(index), mods, cx);
    }

    /// A press on a graph row or a reveal panel's (web: `press`).
    pub(crate) fn press(&mut self, spot: Spot, mods: SelectMods, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(g) = tab.graph.clone() else { return };
        let order = TabOrder { g: &g, hidden: &tab.hidden_picks };
        match step(tab.single(), &tab.picks, &order, spot, mods) {
            Step::Nothing => {}
            // A press on what's already selected alone changes nothing.
            Step::One(p) if tab.single().as_ref() == Some(&p) && tab.picks.rows.is_empty() && tab.compare.is_none() => {
            }
            Step::One(p) => self.select_spot(p, cx),
            Step::Pick { rows, anchor, cursor } => self.pick(rows, anchor, cursor, cx),
        }
    }

    /// Selects `spot` alone: a graph row, or a hidden commit, in the details panel alone.
    fn select_spot(&mut self, spot: Spot, cx: &mut Context<Self>) {
        match spot {
            Spot::Row(i) => self.select(i, cx),
            Spot::Hidden(id) => self.show_hidden(id.to_string(), cx),
        }
    }

    /// The graph's own keys: Home, End, → and Enter on the first changed file, the menu key and Shift+F10 on the row.
    pub(crate) fn graph_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.tabs.get(self.active) else { return false };
        if tab.keys != KeyArea::Graph || tab.diff.is_some() || tab.history.is_some() || tab.rebase_shown().is_some() {
            return false;
        }
        let Some(g) = tab.graph.clone() else { return false };
        let m = k.modifiers;
        if m.control || m.alt || m.platform {
            return false;
        }
        match k.key.as_str() {
            "enter" | "space" if tab.older_focus && g.truncated => {
                if !tab.loading {
                    self.load_older(tab.id, cx);
                }
            }
            "home" if !g.rows.is_empty() => self.select(0, cx),
            "end" if !g.rows.is_empty() => self.select(g.rows.len() - 1, cx),
            // Shift too, as the web's (it checks Ctrl, Alt and Meta only).
            "enter" if tab.selected.and_then(|i| g.rows.get(i)).is_some_and(|r| !r.ghosts.is_empty()) => {
                let Some(ix) = tab.selected else { return false };
                let ghosts = g.rows[ix].ghosts.clone();
                let handle = tab.list.0.borrow().base_handle.clone();
                let at = handle.bounds().origin
                    + point(px(300.), handle.offset().y + px(ix as f32 * crate::metrics::row_h()));
                let opener = format!("ghosts:{ix}").into();
                self.open_ghosts(ghosts, Bounds::new(at, size(px(8.), px(8.))), opener, true, window, cx);
            }
            "enter"
                if !m.shift
                    && tab
                        .selected
                        .and_then(|i| g.rows.get(i))
                        .is_some_and(|r| r.collapsed.is_some() || r.fold.is_some()) =>
            {
                let Some(ix) = tab.selected else { return false };
                self.open_reveal(ix, true, cx);
            }
            "right" | "enter" if !m.shift => {
                let first = tab.files.as_ref().and_then(|f| {
                    f.rows.iter().find_map(|r| {
                        if let crate::details::ListRow::File { index, .. } = r { Some(*index) } else { None }
                    })
                });
                let Some(first) = first else { return k.key == "right" };
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    tab.keys = KeyArea::Files;
                }
                self.open_file(first, cx);
            }
            "menu" | "f10" if crate::menus::is_menu_key(k) => {
                let Some(ix) = tab.selected else { return self.reveal_menu_key(window, cx) };
                let Some(row) = g.rows.get(ix) else { return false };
                if matches!(row.kind, NodeKind::Wip | NodeKind::Collapsed) {
                    return false;
                }
                let (list, offset) =
                    (tab.list.0.borrow().base_handle.bounds(), tab.list.0.borrow().base_handle.offset().y);
                let row_h = px(crate::metrics::row_h());
                let at = Bounds::new(
                    point(list.origin.x, list.origin.y + offset + row_h * ix as f32),
                    size(list.size.width, row_h),
                );
                let weak = cx.weak_entity();
                let rows = self.row_menu(ix, &weak);
                crate::menus::open_for_row(crate::menus::row_target(&row.id), rows, at, px(0.), window, cx);
            }
            _ => return false,
        }
        true
    }

    /// The commit under the pointer shows its branch's dimmed chip. Nothing re-renders crossing rows without one.
    pub(crate) fn hover_row(&mut self, ix: usize, entered: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let Some(g) = tab.graph.as_ref() else { return };
        let Some(row) = g.rows.get(ix) else { return };
        let opens = row.collapsed.is_some() && g.view.is_some();
        let target = (entered && g.membership.get(ix).is_some_and(Option::is_some)).then(|| row.id.clone());
        if opens {
            if entered {
                self.hover_reveal(ix, true, cx);
            } else {
                self.hover_reveal(ix, false, cx);
                self.leave_reveal(cx);
            }
            return;
        }
        // Its chip's float covers it: the leave waits for the float to go.
        if let Some(f) = tab.chip_hover.float.as_mut().filter(|f| f.row == ix && f.id == row.id) {
            f.row_in = entered;
            if !entered {
                return;
            }
        }
        if !entered && tab.hover_chip.as_ref() != Some(&row.id) {
            return;
        }
        if tab.hover_chip != target {
            tab.hover_chip = target;
            cx.notify();
        }
    }

    /// A wheel moved the rows under a pointer that stayed: the commit it's over now shows its chip in the frame that shows
    /// the rows moved. `on_hover` finds the new row only as that frame paints, and its `hover_row` then asked for a second
    /// frame a notch; it now finds the chip already there. A row that reveals on hover is left to `on_hover`.
    pub(crate) fn wheel_hover(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let Some(g) = tab.graph.as_ref() else { return };
        let handle = tab.list.0.borrow().base_handle.clone();
        let Some(ix) =
            row_under(position, handle.bounds(), handle.offset().y, handle.max_offset().y, crate::metrics::row_h())
        else {
            return;
        };
        if g.rows.get(ix).is_some_and(|r| r.collapsed.is_some() && g.view.is_some()) {
            return;
        }
        let target = g.membership.get(ix).is_some_and(Option::is_some).then(|| g.rows[ix].id.clone());
        if tab.hover_chip != target {
            tab.hover_chip = target;
            cx.notify();
        }
    }

    /// A right-click on a row: in a selection of two or more commits, the selection's menu (the row's own when none of
    /// its rows applies); elsewhere its commit's. A ⋮ row has none.
    pub(crate) fn row_menu(&self, ix: usize, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let row = self.tabs.get(self.active).and_then(|t| t.graph.as_ref()).and_then(|g| g.rows.get(ix));
        row.map_or_else(Vec::new, |row| self.spot_menu(&Spot::Row(ix), row, this))
    }

    /// `row_menu` for any row, a reveal panel's too: `row` is `spot`'s.
    pub(crate) fn spot_menu(&self, spot: &Spot, row: &RowView, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        if row.kind == NodeKind::Collapsed {
            return Vec::new();
        }
        if tab.in_commit_selection(spot) {
            let rows = self.selection_rows(this);
            if !rows.is_empty() {
                return rows;
            }
        }
        self.commit_rows_of(row, None, this)
    }

    /// A left press on a row, the graph's or a reveal panel's: it selects with its modifiers, a double click's second press
    /// too (`GraphRow`), and a double click does what it does on that row. True for a first press.
    pub(crate) fn row_press(&mut self, spot: Spot, e: &MouseDownEvent, cx: &mut Context<Self>) -> bool {
        let m = e.modifiers;
        if e.click_count != 2 {
            self.press(spot, m.into(), cx);
            return true;
        }
        if m.control || m.shift || m.platform {
            self.press(spot.clone(), m.into(), cx);
        }
        self.double_click(&spot, cx);
        false
    }

    /// A double click on a row: another worktree's WIP row becomes the active one. A hidden commit is no WIP row.
    fn double_click(&mut self, spot: &Spot, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(row) = spot.row().and_then(|ix| tab.graph.as_ref()?.rows.get(ix)) else { return };
        if row.kind == NodeKind::Wip
            && let Some(w) = row.worktree.clone().filter(|w| *w != tab.worktree)
        {
            self.switch_worktree(w, cx);
        }
    }

    /// `pick`: the rows, shown as selected, and what they come to.
    fn pick(&mut self, rows: Vec<Spot>, anchor: Option<Spot>, cursor: Spot, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(g) = tab.graph.clone() else { return };
        let (hidden, moves) = (tab.hidden_picks.clone(), tab.single().as_ref() != Some(&cursor));
        let again = rows.clone();
        let (again_anchor, again_cursor) = (anchor.clone(), cursor.clone());
        if moves
            && self.ask_unsaved(move |v, cx| v.pick(again.clone(), again_anchor.clone(), again_cursor.clone(), cx), cx)
        {
            return;
        }
        let order = TabOrder { g: &g, hidden: &hidden };
        let shape = shape_of(&rows, &cursor, &order);
        let kept: Vec<Spot> = rows.into_iter().filter(|p| order.kind(p) != Some(NodeKind::Collapsed)).collect();
        let picks = Picks { rows: kept, anchor, cursor: Some(cursor.clone()) };
        let id = |p: &Spot| order.id(p).unwrap_or_default();
        match shape {
            Shape::One(p) => self.select_spot(p, cx),
            Shape::Compare(a, b) => {
                let compare = Compare { from: id(&a), to: CompareTo::Commit(id(&b)) };
                self.start_compare(compare, picks, None, cx);
            }
            Shape::Worktree(commit, wip) => {
                let worktree = order.row(&wip).and_then(|r| r.worktree.clone()).unwrap_or_default();
                let compare = Compare { from: id(&commit), to: CompareTo::Worktree(worktree) };
                self.start_compare(compare, picks, None, cx);
            }
            Shape::Multi(_) => {
                let Some(tab) = self.tabs.get_mut(self.active) else { return };
                tab.selected = cursor.row();
                tab.revealed = None;
                tab.picks = picks;
                tab.compare = None;
                tab.keys = KeyArea::Graph;
                tab.commit = None;
                tab.files = None;
                tab.diff = None;
                tab.history = None;
                if let Some(c) = cursor.row() {
                    tab.list.scroll_to_item(c, ScrollStrategy::Nearest);
                }
                cx.notify();
            }
        }
    }

    /// Selects `picks` and reads the compare. `reopen`: the file open before a swap, which moves to the same file in the
    /// reversed list, or closes.
    fn start_compare(
        &mut self,
        compare: Compare,
        picks: Picks,
        reopen: Option<(String, Option<String>)>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let repo = tab.id;
        tab.selected = picks.cursor_row();
        if let Some(c) = picks.cursor_row() {
            tab.list.scroll_to_item(c, ScrollStrategy::Nearest);
        }
        tab.revealed = None;
        tab.picks = picks;
        tab.history = None;
        if reopen.is_none() {
            tab.diff = None;
        }
        tab.keys = KeyArea::Graph;
        tab.commit = None;
        tab.files = None;
        let spec = match &compare.to {
            CompareTo::Commit(to) => {
                gitvolt_core::diff::DiffSpec::Compare { from: compare.from.clone(), to: to.clone() }
            }
            CompareTo::Worktree(worktree) => {
                gitvolt_core::diff::DiffSpec::Worktree { from: compare.from.clone(), worktree: worktree.clone() }
            }
        };
        tab.compare = Some(compare);
        tab.files_error = None;
        let key = tab.panel_key();
        cx.notify();
        if cfg!(test) {
            return;
        }
        let api = self.api.clone();
        let done = self
            .rt
            .spawn(async move { api.dispatch(Request::FileList { repo: crate::app::core_repo(repo), spec }).await });
        cx.spawn(async move |this, cx| {
            let answer = done.await;
            this.update(cx, |this, cx| {
                let prefs = this.list_prefs();
                // Another compare since: its own read shows it.
                let Some(tab) =
                    this.tabs.iter_mut().find(|t| t.id == repo).filter(|t| t.compare.is_some() && t.panel_key() == key)
                else {
                    return;
                };
                let files = match crate::app::answer(answer) {
                    Ok(files) => files,
                    Err(error) => {
                        if reopen.is_some() {
                            tab.diff = None;
                        }
                        tab.files_error = key.map(|k| (k, error));
                        return cx.notify();
                    }
                };
                let count = |k: &str| files[k].as_u64().unwrap_or(0) as u32;
                let mut list = Files::new(
                    file_changes(&files, &Origin::Commit { id: String::new() }),
                    count("added"),
                    count("deleted"),
                );
                list.follow_prefs(prefs);
                list.recall_folders(this.folder_memory.get(&tab.repo_path));
                if let Some(Compare { to: CompareTo::Commit(to), .. }) = &tab.compare {
                    list.commit = Some(to.clone());
                }
                let at = reopen.as_ref().and_then(|(path, old)| {
                    list.changes.iter().position(|f| {
                        f.path.as_ref() == path.as_str()
                            || (old.as_deref() == Some(f.path.as_ref()) && f.old_path.as_deref() == Some(path.as_str()))
                    })
                });
                tab.files = Some(list);
                if let Some((path, line)) = tab.forge.note_after_compare.take() {
                    let repo_tab = tab.id;
                    this.open_compare_file_at(repo_tab, &path, line, cx);
                    return cx.notify();
                }
                let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo) else { return };
                if reopen.is_some() {
                    tab.diff = None;
                }
                if let Some(at) = at {
                    this.open_file(at, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// `from` → `to` in the details panel; Esc or the × leaves it.
    pub(crate) fn compare_commits(&mut self, from: String, to: String, cx: &mut Context<Self>) {
        let Some(g) = self.tabs.get(self.active).and_then(|t| t.graph.clone()) else { return };
        let (i, j) = (g.by_sha.get(&from).copied(), g.by_sha.get(&to).copied());
        if let (Some(i), Some(j)) = (i, j) {
            return self.pick(vec![Spot::Row(i), Spot::Row(j)], Some(Spot::Row(i)), Spot::Row(i), cx);
        }
        self.start_compare(Compare { from, to: CompareTo::Commit(to) }, Picks::default(), None, cx);
    }

    /// A commit against the open worktree's files on disk; its WIP row, if it has one, is selected too.
    pub(crate) fn compare_with_worktree(&mut self, from: String, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let worktree = tab.worktree.clone();
        let commit = tab.graph.as_ref().and_then(|g| g.by_sha.get(&from).copied());
        let wip = tab
            .graph
            .as_ref()
            .and_then(|g| g.rows.iter().position(|r| r.worktree.as_deref() == Some(worktree.as_str())));
        let rows: Vec<Spot> = [commit, wip].into_iter().flatten().map(Spot::Row).collect();
        let at = commit.map(Spot::Row);
        self.start_compare(
            Compare { from, to: CompareTo::Worktree(worktree) },
            Picks { rows, anchor: at.clone(), cursor: at },
            None,
            cx,
        );
    }

    /// Reverses a two-commit compare, keeping the open file if the reversed list has it.
    fn swap_compare(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(Compare { from, to: CompareTo::Commit(to) }) = tab.compare.clone() else { return };
        let reopen =
            tab.diff.as_ref().map(|d| (d.file.path.to_string(), d.file.old_path.as_ref().map(|p| p.to_string())));
        let mut picks = tab.picks.clone();
        picks.rows.reverse();
        self.start_compare(Compare { from: to, to: CompareTo::Commit(from) }, picks, reopen, cx);
    }

    /// Leaves a compare or multi-selection for its anchor row alone. False: there was none to leave.
    pub(crate) fn exit_compare(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.tabs.get_mut(self.active) else { return false };
        if tab.compare.is_none() && tab.picks.rows.is_empty() {
            return false;
        }
        let target = tab.picks.anchor.clone().or(tab.picks.rows.last().cloned());
        tab.compare = None;
        tab.picks = Picks::default();
        tab.keys = KeyArea::Graph;
        tab.files = None;
        tab.diff = None;
        match target {
            Some(p) => {
                tab.selected = None;
                self.select_spot(p, cx);
            }
            None => {
                tab.selected = None;
                tab.commit = None;
                cx.notify();
            }
        }
        true
    }

    /// A new graph: the picked rows follow their commits; those gone leave, so two left are a compare and one a single
    /// selection. A hidden commit takes its row once it has one, and stays while a preset is on. `before`: the old rows'
    /// ids.
    pub(crate) fn remap_picks(&mut self, repo: u32, before: &[SharedString], cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        let Some(g) = tab.graph.clone() else { return };
        if g.view.is_none() {
            tab.hidden_picks.clear();
        }
        if tab.picks.rows.is_empty() {
            return;
        }
        let at = |p: &Spot| -> Option<Spot> {
            let id = match p {
                Spot::Row(i) => before.get(*i)?.clone(),
                Spot::Hidden(id) => id.clone(),
            };
            match g.by_sha.get(id.as_ref()) {
                Some(i) => Some(Spot::Row(*i)),
                None => matches!(p, Spot::Hidden(_)).then_some(p.clone()).filter(|_| g.view.is_some()),
            }
        };
        let was = tab.picks.rows.len();
        let rows: Vec<Spot> = tab.picks.rows.iter().filter_map(at).collect();
        let (anchor, cursor) = (tab.picks.anchor.as_ref().and_then(at), tab.picks.cursor.as_ref().and_then(at));
        let last = rows.last().cloned();
        tab.picks = Picks { rows: rows.clone(), anchor: anchor.clone(), cursor: cursor.clone() };
        if rows.len() == was {
            if let Some(c) = &cursor {
                tab.selected = c.row();
            }
            return;
        }
        let Some(last) = last else {
            tab.picks = Picks::default();
            tab.compare = None;
            tab.selected = None;
            tab.commit = None;
            tab.files = None;
            tab.diff = None;
            return cx.notify();
        };
        if self.tabs.get(self.active).is_some_and(|t| t.id == repo) {
            self.pick(rows, anchor.or(Some(last.clone())), cursor.unwrap_or(last), cx);
        }
    }

    /// A right-click in a selection of two or more commits: its own rows.
    fn selection_rows(&self, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let commits = tab.selected_commits();
        grouped(vec![
            self.squash_rows(&commits, this),
            self.pick_rows(&commits, this),
            self.selection_from_here_rows(&commits, this),
        ])
    }

    /// Cherry-pick and Revert for `commits`, newest first (web: `pickRows`).
    pub(crate) fn pick_rows(&self, commits: &[CommitRef], this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        if commits.is_empty() || commits.iter().any(|c| c.merge) {
            return Vec::new();
        }
        let head = tab.head_branch();
        let head_sha = tab.head_sha();
        let branch = head.clone().unwrap_or_else(|| "HEAD".to_string());
        let conflicted = tab
            .graph
            .as_ref()
            .and_then(|g| g.rows.iter().find(|r| r.worktree.as_deref() == Some(tab.worktree.as_str())))
            .and_then(|r| r.wip.as_ref())
            .is_some_and(|w| w.conflicted > 0);
        let busy = tab
            .busy_reason()
            .or_else(|| conflicted.then(|| "Resolve conflicts first".to_string()))
            .or_else(|| head.is_none().then(|| "Check out a branch first".to_string()))
            .or_else(|| head_sha.is_none().then(|| "Make a first commit first".to_string()));
        let g = tab.graph.as_deref();
        let in_head =
            |c: &CommitRef| head_sha.as_deref().and_then(|h| g.and_then(|g| crate::refs::is_ancestor(g, &c.oid, h)));
        let short = |s: &str| s.chars().take(SHORT_SHA).collect::<String>();
        let name_of = |cs: &[CommitRef]| {
            if let [one] = cs {
                format!("{} {}", short(&one.oid), one.summary).trim().to_string()
            } else {
                format!("the {} commits", cs.len())
            }
        };
        let go = |pick: bool, cs: Vec<CommitRef>, no_commit: bool| -> crate::ui::Action {
            let (weak, branch) = (this.clone(), head.clone());
            Rc::new(move |_: &mut Window, cx: &mut App| {
                let (cs, branch) = (cs.clone(), branch.clone());
                if let Some(branch) = branch {
                    weak.update(cx, |v, cx| v.start_sequence(pick, cs, no_commit, branch, cx)).ok();
                }
            })
        };
        let mut rows = Vec::new();
        let fresh: Vec<CommitRef> = commits.iter().filter(|c| in_head(c) != Some(true)).cloned().collect();
        let again = fresh.is_empty() && !commits.iter().any(|c| Some(c.oid.as_str()) == head_sha.as_deref());
        let picks: Vec<CommitRef> = if again { commits.to_vec() } else { fresh };
        if !picks.is_empty() {
            let named = name_of(&picks);
            let what = if picks.len() == 1 {
                "Cherry-pick".to_string()
            } else {
                format!("Cherry-pick {} commits", picks.len())
            };
            let tooltip = if picks.len() == 1 {
                format!("Apply {named} on top of {branch}")
            } else {
                format!("Apply {named} on top of {branch}, oldest first")
            };
            let run = go(true, picks.clone(), false);
            rows.push(
                MenuRow::action(
                    "commit.cherryPick",
                    format!("{what} onto {branch}"),
                    "cherry",
                    tooltip,
                    move |w, cx| run(w, cx),
                )
                .variants(
                    vec![Variant {
                        id: "noCommit".into(),
                        label: Some("No commit".into()),
                        icon: None,
                        tooltip: format!("Apply the changes to {branch}'s files and stage them, without committing")
                            .into(),
                        run: go(true, picks, true),
                        disabled: busy.clone().map(Into::into),
                    }],
                    None,
                )
                .disabled_if(busy.clone()),
            );
        }
        if !commits.iter().any(|c| in_head(c) == Some(false)) {
            let named = name_of(commits);
            let one = commits.len() == 1;
            let label =
                if one { "Revert this commit".to_string() } else { format!("Revert {} commits", commits.len()) };
            let tooltip = if one {
                format!("Make a commit on {branch} that undoes {named}")
            } else {
                format!("Make a commit on {branch} undoing each of {named}, newest first")
            };
            let run = go(false, commits.to_vec(), false);
            rows.push(
                MenuRow::action("commit.revert", label, "undo-2", tooltip, move |w, cx| run(w, cx))
                    .variants(
                        vec![Variant {
                            id: "noCommit".into(),
                            label: Some("No commit".into()),
                            icon: None,
                            tooltip: format!("Undo the changes in {branch}'s files and stage that, without committing")
                                .into(),
                            run: go(false, commits.to_vec(), true),
                            disabled: busy.clone().map(Into::into),
                        }],
                        None,
                    )
                    .disabled_if(busy),
            );
        }
        rows
    }
}

/// One compared or multi-selected commit: its author's avatar, its one line and its date, from its graph row; outside the
/// loaded graph, its short id.
fn compare_commit(id: &str, row: Option<&RowView>) -> AnyElement {
    let Some(row) = row else {
        return div()
            .flex()
            .flex_none()
            .h(px(28.))
            .items_center()
            .child(
                div()
                    .font_family("JetBrains Mono")
                    .text_color(theme::text_selected())
                    .child(id.chars().take(SHORT_SHA).collect::<String>()),
            )
            .into_any_element();
    };
    let (title, who) = (row.summary.clone(), crate::details::person_label(&row.author, &row.email));
    let summary = div().flex_1().min_w_0().truncate().text_color(theme::text_selected()).child(row.summary.clone());
    let card = Anchor::new(summary).card(format!("compare:{id}"), move |_, _| {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(2.))
            .px(px(8.))
            .py(px(5.))
            .rounded(px(4.))
            .border_1()
            .border_color(theme::section_border())
            .bg(theme::panel_bg1())
            .whitespace_nowrap()
            .shadow(crate::ui::shadow(theme::shadow_tooltip(), 2., 8.))
            .child(div().text_color(theme::text_selected()).font_weight(FontWeight::SEMIBOLD).child(title.clone()))
            .child(who.clone())
            .into_any_element()
    });
    div()
        .flex()
        .flex_none()
        .h(px(28.))
        .items_center()
        .gap(px(8.))
        .min_w_0()
        .child(avatar(&row.author, &row.email, 20.))
        .child(card)
        .child(
            div().flex_none().text_size(px(12.)).line_height(px(16.8)).text_color(theme::text_normal()).child(
                if row.time > 0 { SharedString::from(crate::model::date_cell(row.time)) } else { row.date.clone() },
            ),
        )
        .into_any_element()
}

/// The compared (or multi-selected) working tree, as the WIP header names it.
fn compare_worktree(row: Option<&RowView>) -> AnyElement {
    let name = row.and_then(|r| r.wip.as_ref()).and_then(|w| w.name.clone()).unwrap_or_else(|| "Working tree".into());
    let counts = row.and_then(|r| r.wip.as_ref()).map(crate::model::wip_counts_text);
    div()
        .flex()
        .flex_none()
        .h(px(28.))
        .items_center()
        .gap(px(8.))
        .min_w_0()
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(div().flex_none().italic().text_color(theme::text_secondary()).child("// WIP"))
                .child(div().min_w_0().truncate().text_color(theme::text_selected()).child(name)),
        )
        .children(counts.map(|c| div().flex_none().text_size(px(12.)).text_color(theme::text_disabled()).child(c)))
        .into_any_element()
}

/// The bar `Comparing a1b2c3 → e4f5g6 [⇄] [×]`, then the two sides (web: `CompareHeader`).
pub(crate) fn compare_header(tab: &Tab, c: &Compare, cx: &mut Context<GitVolt>) -> AnyElement {
    let g = tab.graph.as_deref();
    // A hidden commit's from the panel it was picked in.
    let row_of = |id: &str| {
        g.and_then(|g| g.by_sha.get(id).and_then(|i| g.rows.get(*i)))
            .or_else(|| tab.hidden_picks.get(id).map(HiddenPick::row))
    };
    let code = |t: String| div().flex_none().font_family("JetBrains Mono").text_color(theme::text_selected()).child(t);
    let short = |s: &str| s.chars().take(SHORT_SHA).collect::<String>();
    let to_text: AnyElement = match &c.to {
        CompareTo::Commit(to) => code(short(to)).into_any_element(),
        CompareTo::Worktree(_) => div().flex_none().child("working tree").into_any_element(),
    };
    let swap = matches!(c.to, CompareTo::Commit(_));
    let to_row: AnyElement = match &c.to {
        CompareTo::Commit(to) => compare_commit(to, row_of(to)),
        CompareTo::Worktree(w) => {
            compare_worktree(g.and_then(|g| g.rows.iter().find(|r| r.worktree.as_deref() == Some(w.as_str()))))
        }
    };
    div()
        .flex()
        .flex_col()
        .flex_none()
        .px(px(12.))
        .pb(px(6.))
        .border_b_1()
        .border_color(theme::section_border())
        .child(
            div()
                .flex()
                .flex_none()
                .h(px(37.))
                .mx(px(-12.))
                .pl(px(12.))
                .pr(px(8.))
                .items_center()
                .gap(px(6.))
                .border_b_1()
                .border_color(theme::section_border())
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .gap(px(4.))
                        .child(div().flex_none().child("Comparing"))
                        .child(code(short(&c.from)))
                        .child(div().flex_none().child(icon("arrow-right", 12., theme::text_normal())))
                        .child(to_text),
                )
                .when(swap, |d| {
                    d.child(tip(
                        "Swap from and to",
                        crate::ui::anchor(
                            "compare-swap",
                            div()
                                .id("compare-swap")
                                .flex()
                                .flex_none()
                                .size(px(22.))
                                .items_center()
                                .justify_center()
                                .rounded(px(3.))
                                .cursor_pointer()
                                .hover(|d| d.bg(theme::hover_row()))
                                .on_click(cx.listener(|this, _, _, cx| this.swap_compare(cx)))
                                .child(icon("arrow-left-right", 14., theme::text_secondary())),
                        ),
                    ))
                })
                .child(tip(
                    "Exit compare (Esc)",
                    div()
                        .id("compare-close")
                        .flex()
                        .flex_none()
                        .size(px(22.))
                        .items_center()
                        .justify_center()
                        .rounded(px(3.))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::hover_row()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.exit_compare(cx);
                        }))
                        .child(icon("x", 14., theme::text_secondary())),
                )),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .gap(px(2.))
                .pt(px(4.))
                .child(compare_commit(&c.from, row_of(&c.from)))
                .child(to_row),
        )
        .into_any_element()
}

/// Three or more selected rows: the bar, then one row per commit, newest first. No diff and no file list (web: `MultiSummary`).
pub(crate) fn multi_summary(tab: &Tab, rows: Vec<Spot>, cx: &mut Context<GitVolt>) -> AnyElement {
    const ROW_H: f32 = 30.;
    let Some(g) = tab.graph.clone() else { return div().into_any_element() };
    let hidden = tab.hidden_picks.clone();
    let count = rows.len();
    let list = uniform_list(
        "multi-commits",
        count,
        cx.processor(move |_, range: std::ops::Range<usize>, _, _| {
            range
                .map(|i| {
                    let order = TabOrder { g: &g, hidden: &hidden };
                    let inner = match (order.row(&rows[i]), &rows[i]) {
                        (Some(r), _) if r.kind == NodeKind::Wip => compare_worktree(Some(r)),
                        (Some(r), _) => compare_commit(&r.id, Some(r)),
                        (None, Spot::Hidden(id)) => compare_commit(id, None),
                        (None, Spot::Row(_)) => div().into_any_element(),
                    };
                    div().h(px(ROW_H)).min_w_0().child(inner).into_any_element()
                })
                .collect()
        }),
    )
    .one_axis()
    .flex_1()
    .min_h_0()
    .px(px(12.))
    .pt(px(4.))
    .pb(px(6.));
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(
            div()
                .flex()
                .flex_none()
                .h(px(37.))
                .pl(px(12.))
                .pr(px(8.))
                .items_center()
                .gap(px(6.))
                .border_b_1()
                .border_color(theme::section_border())
                .child(div().flex_1().min_w_0().truncate().child(format!("{count} commits selected")))
                .child(tip(
                    "Exit multi-selection (Esc)",
                    div()
                        .id("multi-close")
                        .flex()
                        .flex_none()
                        .size(px(22.))
                        .items_center()
                        .justify_center()
                        .rounded(px(3.))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::hover_row()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.exit_compare(cx);
                        }))
                        .child(icon("x", 14., theme::text_secondary())),
                )),
        )
        .child(list)
        .into_any_element()
}

/// The list's row under `position`, with the list scrolled to `offset` (the wheel's, not yet held to the list's ends).
fn row_under(
    position: Point<Pixels>,
    bounds: Bounds<Pixels>,
    offset: Pixels,
    max_offset: Pixels,
    row_h: f32,
) -> Option<usize> {
    if !bounds.contains(&position) || row_h <= 0. {
        return None;
    }
    let offset = offset.clamp(-max_offset.max(px(0.)), px(0.));
    Some(((position.y - bounds.origin.y - offset).as_f32() / row_h).floor().max(0.) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    /// Graph rows only: their kinds, and a range by row.
    struct Kinds(&'static [usize], &'static [usize]);

    impl Order for Kinds {
        fn kind(&self, spot: &Spot) -> Option<NodeKind> {
            let i = spot.row()?;
            (i < 100).then(|| {
                if self.0.contains(&i) {
                    NodeKind::Wip
                } else if self.1.contains(&i) {
                    NodeKind::Collapsed
                } else {
                    NodeKind::Commit
                }
            })
        }

        fn span(&self, from: &Spot, to: &Spot) -> Option<Vec<Spot>> {
            let (a, b) = (from.row()?, to.row()?);
            let rows: Vec<usize> = if b >= a { (a..=b).collect() } else { (b..=a).rev().collect() };
            Some(rows.into_iter().map(Spot::Row).collect())
        }
    }

    fn kinds(wip: &'static [usize], collapsed: &'static [usize]) -> Kinds {
        Kinds(wip, collapsed)
    }
    fn r(i: usize) -> Spot {
        Spot::Row(i)
    }
    fn rs(rows: &[usize]) -> Vec<Spot> {
        rows.iter().copied().map(Spot::Row).collect()
    }
    fn picks(rows: &[usize], anchor: usize, cursor: usize) -> Picks {
        Picks { rows: rs(rows), anchor: Some(r(anchor)), cursor: Some(r(cursor)) }
    }
    fn picked(rows: &[usize], anchor: usize, cursor: usize) -> Step {
        Step::Pick { rows: rs(rows), anchor: Some(r(anchor)), cursor: r(cursor) }
    }
    const SHIFT: SelectMods = SelectMods { ctrl: false, shift: true };
    const CTRL: SelectMods = SelectMods { ctrl: true, shift: false };

    #[test]
    fn a_plain_press_selects_one_row() {
        assert_eq!(
            step(Some(r(3)), &picks(&[1, 2, 3], 1, 3), &kinds(&[], &[]), r(7), SelectMods::default()),
            Step::One(r(7))
        );
    }

    #[test]
    fn ctrl_adds_a_row_and_takes_it_out_but_never_the_only_one() {
        let k = kinds(&[], &[]);
        assert_eq!(step(Some(r(2)), &Picks::default(), &k, r(5), CTRL), picked(&[2, 5], 5, 5));
        assert_eq!(step(Some(r(2)), &Picks::default(), &k, r(2), CTRL), Step::Nothing);
        let p = picks(&[2, 5, 7], 7, 7);
        assert_eq!(step(Some(r(7)), &p, &k, r(7), CTRL), picked(&[2, 5], 5, 5));
        assert_eq!(step(Some(r(7)), &p, &k, r(2), CTRL), picked(&[5, 7], 7, 7));
    }

    #[test]
    fn shift_takes_the_range_from_the_anchor_out() {
        let k = kinds(&[], &[]);
        assert_eq!(step(Some(r(4)), &Picks::default(), &k, r(7), SHIFT), picked(&[4, 5, 6, 7], 4, 7));
        assert_eq!(step(Some(r(4)), &Picks::default(), &k, r(2), SHIFT), picked(&[4, 3, 2], 4, 2));
        assert_eq!(step(None, &Picks::default(), &k, r(2), SHIFT), Step::One(r(2)));
        // Ctrl with it: the range joins what's selected.
        let p = picks(&[1, 2], 2, 2);
        assert_eq!(step(Some(r(2)), &p, &k, r(4), SelectMods { ctrl: true, shift: true }), picked(&[1, 2, 3, 4], 2, 4));
    }

    #[test]
    fn a_collapsed_row_stands_alone_and_a_range_goes_around_it() {
        let k = kinds(&[], &[3]);
        assert_eq!(step(Some(r(1)), &Picks::default(), &k, r(3), CTRL), Step::One(r(3)));
        assert_eq!(shape_of(&rs(&[2, 3, 4]), &r(4), &k), Shape::Compare(r(2), r(4)));
    }

    #[test]
    fn what_rows_come_to() {
        let k = kinds(&[0, 9], &[]);
        assert_eq!(shape_of(&rs(&[5]), &r(5), &k), Shape::One(r(5)));
        assert_eq!(shape_of(&rs(&[3, 5]), &r(5), &k), Shape::Compare(r(3), r(5)));
        assert_eq!(shape_of(&rs(&[0, 5]), &r(5), &k), Shape::Worktree(r(5), r(0)));
        assert_eq!(shape_of(&rs(&[5, 0]), &r(0), &k), Shape::Worktree(r(5), r(0)));
        assert_eq!(shape_of(&rs(&[0, 9]), &r(9), &k), Shape::One(r(9)));
        assert_eq!(shape_of(&rs(&[1, 2, 3]), &r(3), &k), Shape::Multi(rs(&[1, 2, 3])));
    }

    #[test]
    fn the_row_a_wheel_brings_under_the_pointer() {
        let b = Bounds::new(point(px(0.), px(100.)), size(px(800.), px(560.)));
        let at = |y: f32, offset: f32| row_under(point(px(400.), px(y)), b, px(offset), px(2000.), 28.);
        assert_eq!(at(100., 0.), Some(0));
        assert_eq!(at(127.9, 0.), Some(0));
        assert_eq!(at(128., 0.), Some(1));
        assert_eq!(at(100., -56.), Some(2), "two rows scrolled away");
        assert_eq!(at(100., -2500.), Some(2000 / 28), "the wheel's offset past the end is held to it");
        assert_eq!(at(100., 40.), Some(0), "and before the start");
        assert_eq!(at(90., 0.), None, "above the list");
    }
}

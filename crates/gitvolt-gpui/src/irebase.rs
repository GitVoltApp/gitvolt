//! The interactive rebase (`ui/src/irebase/`): the editor in the graph's place, its menu rows and the palette's entry.
//! One session per tab: it outlives the view, since Start closes the view and a RefMoved answer brings it back with the
//! plan as it was. Writes go through `Request::InteractiveRebase`, so the core's todo rules, journal and hooks apply.

mod actions;
mod entry;
pub(crate) mod model;
pub(crate) mod view;

use crate::app::Tab;
use crate::ui::arm::Origin;
use crate::ui::input::{InputEvent, TextInput};
use crate::ui::menu::MenuRow;
use crate::write::WriteCtx;
use gpui::prelude::*;
use gpui::*;
use model::*;
use serde_json::Value;
use std::collections::HashMap;

/// How many plan changes Undo goes back.
const UNDO_LIMIT: usize = 200;
/// Pointer travel before a press becomes a drag: less is a click.
const DRAG_THRESHOLD: f32 = 4.;

fn short(oid: &str) -> String {
    oid.chars().take(7).collect()
}

/// Conflict prediction as the editor shows it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct PredictionView {
    pending: bool,
    /// Each conflicting row's paths.
    pub(crate) by_row: HashMap<String, Vec<String>>,
    /// "Prediction is off for ranges over 300 commits", "Couldn't predict conflicts", ..
    note: Option<String>,
}

/// The core's answer (web: `predictionView`).
fn prediction_view(v: &Value) -> PredictionView {
    if let Some(off) = v["off"].as_str() {
        return PredictionView { pending: false, by_row: HashMap::new(), note: Some(off.to_string()) };
    }
    let mut by_row = HashMap::new();
    for r in v["rows"].as_array().map_or(&[][..], Vec::as_slice) {
        let conflicts: Vec<String> = r["conflicts"]
            .as_array()
            .map_or(Vec::new(), |c| c.iter().filter_map(|s| s.as_str().map(str::to_string)).collect());
        if !conflicts.is_empty() {
            by_row.insert(r["oid"].as_str().unwrap_or_default().to_string(), conflicts);
        }
    }
    PredictionView { pending: false, by_row, note: None }
}

/// A row drag: the group it carries and where it would land.
struct RowDrag {
    from: usize,
    group: Vec<usize>,
    oids: Vec<String>,
    home: usize,
    to: usize,
    dy: f32,
    heights: Vec<f32>,
    start: Point<Pixels>,
    active: bool,
    /// The pressed row and the keys held: a release without a drag is a click.
    oid: String,
    shift: bool,
    ctrl: bool,
}

/// A chip dragged to another row.
struct ChipDrag {
    branch: String,
    start: Point<Pixels>,
    at: Point<Pixels>,
    over: Option<String>,
    active: bool,
}

struct AddBranch {
    row: String,
    input: Entity<TextInput>,
    error: Option<String>,
}

pub(crate) struct RebaseSession {
    ctx: WriteCtx,
    pub(crate) opened: OpenRebase,
    pub(crate) state: EditorState,
    pub(crate) prediction: PredictionView,
    predicted_key: String,
    predict_seq: u64,
    /// RefMoved on Start: the ref that moved; the editor offers Reload.
    pub(crate) moved: Option<String>,
    /// The row whose message is open for editing.
    pub(crate) editing: Option<String>,
    summary: Entity<TextInput>,
    description: Entity<TextInput>,
    /// Start's write is running, the view closed: an entry point must not bring the editor back over it.
    pub(crate) running: bool,
    pub(crate) view_open: bool,
    /// Each branch's lane colour index in the graph when the editor opened.
    colors: HashMap<String, usize>,
    pub(crate) past: Vec<Plan>,
    pub(crate) future: Vec<Plan>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    row_drag: Option<RowDrag>,
    chip_drag: Option<ChipDrag>,
    add_branch: Option<AddBranch>,
    /// A chip's full name, while the pointer's on it, and the "+N" list.
    expanded: Option<String>,
    more_open: Option<String>,
    /// The chips' ×, "+N" and "+" Tab stops, by their element's key.
    stops: std::cell::RefCell<HashMap<String, FocusHandle>>,
    /// The graph's selection to put back on close, and a merge's parent its files were against.
    restore: Option<(String, usize)>,
}

impl RebaseSession {
    fn chip_color(&self, branch: &str) -> Option<Hsla> {
        self.colors.get(branch).map(|c| crate::theme::lane(*c))
    }

    /// The Tab stop of the control `key`.
    fn stop(&self, key: &str, cx: &mut App) -> FocusHandle {
        self.stops.borrow_mut().entry(key.to_string()).or_insert_with(|| cx.focus_handle().tab_stop(true)).clone()
    }

    /// Edits the plan. A change to it (not the selection alone) is one Undo step, and clears Redo.
    pub(crate) fn edit(&mut self, f: impl FnOnce(&mut EditorState)) {
        let before = Plan {
            rows: self.state.rows.clone(),
            chips: self.state.chips.clone(),
            move_stacked: self.state.move_stacked,
        };
        f(&mut self.state);
        if before.rows != self.state.rows
            || before.chips != self.state.chips
            || before.move_stacked != self.state.move_stacked
        {
            self.past.push(before);
            if self.past.len() > UNDO_LIMIT {
                self.past.remove(0);
            }
            self.future.clear();
        }
    }

    /// Undo or Redo of the last plan change; the selection stays. False: nothing to do, or a message editor is open
    /// (its draft is never dropped: finish it first).
    fn step(&mut self, back: bool) -> bool {
        if self.editing.is_some() {
            return false;
        }
        let from = if back { &mut self.past } else { &mut self.future };
        let Some(to) = from.pop() else { return false };
        let now = Plan {
            rows: std::mem::replace(&mut self.state.rows, to.rows),
            chips: std::mem::replace(&mut self.state.chips, to.chips),
            move_stacked: std::mem::replace(&mut self.state.move_stacked, to.move_stacked),
        };
        if back {
            self.future.push(now)
        } else {
            self.past.push(now)
        }
        true
    }
}

const FINISH_MESSAGE: &str = "Finish editing the message first";

fn flatten_warning(n: u32) -> String {
    format!("{n} merge {} will be flattened into a straight line", if n == 1 { "commit" } else { "commits" })
}

impl Tab {
    /// The editor's open, on screen or under a file: the sidebar's away, and there's no graph to go back to.
    pub(crate) fn rebase_open(&self) -> bool {
        self.rebase.as_ref().is_some_and(|s| s.view_open)
    }

    /// The editor, while it's on screen. Opening it closes the open file, so a file or File History there is now came
    /// later and is on top (`centerViewOnTop`); the editor's back when that closes.
    pub(crate) fn rebase_shown(&self) -> Option<&RebaseSession> {
        self.rebase.as_ref().filter(|s| s.view_open && self.diff.is_none() && self.history.is_none())
    }

    fn rebase_shown_mut(&mut self) -> Option<&mut RebaseSession> {
        let covered = self.diff.is_some() || self.history.is_some();
        self.rebase.as_mut().filter(|s| s.view_open && !covered)
    }

    /// The keyboard's still in the editor, now under a file.
    pub(crate) fn rebase_covered_with_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.rebase_open()
            && self.rebase_shown().is_none()
            && self.rebase.as_ref().is_some_and(|s| s.focus.contains_focused(window, cx))
    }

    /// The editor's keyboard focus, while it's on screen.
    pub(crate) fn rebase_focus(&self) -> Option<FocusHandle> {
        self.rebase_shown().map(|s| s.focus.clone())
    }

    /// Brings the editor back on top, closing the file over it; one with unsaved edits stays until it's closed.
    fn raise_rebase(&mut self) -> Option<FocusHandle> {
        self.rebase.as_mut()?.view_open = true;
        if !self.merge_dirty() && !self.diff.as_ref().is_some_and(|d| d.editing_dirty()) {
            self.diff = None;
            self.put_merge(None);
            self.history = None;
        }
        self.rebase_focus()
    }

    /// HEAD's branch once queued writes ran, and its upstream (`origin/main`). `None` on a detached HEAD.
    pub(crate) fn rebase_head(&self) -> Option<(String, Option<String>)> {
        let branch = self.head_branch()?;
        let upstream = self
            .local_branch(&branch)
            .filter(|b| !b.gone)
            .and_then(|b| b.upstream.map(|u| u.trim_start_matches("refs/remotes/").to_string()));
        Some((branch, upstream))
    }

    /// The operation in progress in the tab's worktree, by git's name.
    pub(crate) fn rebase_op(&self) -> Option<String> {
        self.busy_reason()
    }

    fn lane_colors(&self) -> HashMap<String, usize> {
        let mut out = HashMap::new();
        let Some(g) = self.graph.as_ref() else { return out };
        for r in &g.rows {
            for c in r.chips.iter().filter(|c| !c.tag) {
                if c.local {
                    out.entry(c.name.to_string()).or_insert(r.color as usize);
                }
                for (_, full) in &c.remotes {
                    out.entry(full.trim_start_matches("refs/remotes/").to_string()).or_insert(r.color as usize);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests;

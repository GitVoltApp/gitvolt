//! The review's handlers on `GitVolt`: comment boxes, edits and drafts, picking lines, stepping, syncing, the line drag and Submit.

use super::view::{comment_box, draft_card, thread_card};
use super::{
    Entry, FIRST_H, Mode, NO_DRAFTS, NOT_COMMENTABLE, OpenBox, TOO_LARGE, UNSENT, ZoneSlot, box_key, compare_stale,
    entries, review_mode,
};
use crate::app::{GitVolt, core_repo};
use crate::diff::model::RowKind;
use crate::diff::view::ViewKind;
use crate::forge::mrview::{flavor_of, link_env};
use crate::forge::review::{anchor_for, anchor_span, place_review};
use crate::forge::text::{forge_name, mr_ref};
use crate::md::field::{FieldEvent, FieldOptions, MarkdownField};
use crate::ui::arm::{self, ArmRequest, Origin};
use gitvolt_core::forge::types::{DiffSide, ForgeDiscussion, ReviewAnchor};
use gpui::prelude::*;
use gpui::*;
use std::collections::HashMap;

impl GitVolt {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn review_field(
        &mut self,
        tab: u32,
        key: &str,
        label: &'static str,
        placeholder: &'static str,
        grow: bool,
        submit: impl Fn(&mut GitVolt, &mut Context<GitVolt>) + 'static,
        cx: &mut Context<Self>,
    ) -> Option<Entity<MarkdownField>> {
        let t = self.tabs.iter().find(|t| t.id == tab)?;
        if let Some(f) = t.forge.review_ui.fields.get(key) {
            return Some(f.clone());
        }
        let kind = t.forge.kind?;
        let number = t.forge.review.as_ref()?.number;
        let md = self.comment_md(core_repo(tab), link_env(t), flavor_of(kind));
        let people = self.mr_people_source(tab, number);
        let opts = FieldOptions {
            md,
            label: label.into(),
            placeholder: placeholder.into(),
            rows: 4,
            grow_preview: grow,
            people: Some(people),
        };
        let (api, rt, retired) = (self.api.clone(), self.rt.clone(), self.retired_images.clone());
        let field = cx.new(|cx| MarkdownField::new(opts, api, rt, retired, cx));
        cx.subscribe(&field, move |v, _, e: &FieldEvent, cx| match e {
            FieldEvent::Submit { .. } => submit(v, cx),
            FieldEvent::Changed => cx.notify(),
            FieldEvent::Blurred => {}
        })
        .detach();
        let t = self.tabs.iter_mut().find(|t| t.id == tab)?;
        t.forge.review_ui.fields.insert(key.to_string(), field.clone());
        Some(field)
    }

    /// Opens a box under `anchor` (the one already there, if any), and gives it the keyboard.
    fn review_open_box(&mut self, tab: u32, anchor: ReviewAnchor, suggestion: Option<String>, cx: &mut Context<Self>) {
        let key = box_key(&anchor);
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) else { return };
        if !t.forge.review_ui.boxes.iter().any(|b| b.key == key) {
            t.forge.review_ui.boxes.push(OpenBox { key: key.clone(), anchor, suggestion });
        }
        t.forge.review_ui.stop = Some(format!("b:{key}"));
        cx.notify();
    }

    pub(super) fn review_send_box(&mut self, tab: u32, key: String, now: bool, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let Some(b) = t.forge.review_ui.boxes.iter().find(|b| b.key == key).cloned() else { return };
        let Some(field) = t.forge.review_ui.fields.get(&format!("b:{key}")).cloned() else { return };
        let can_draft = t.forge.review.as_ref().is_none_or(|s| s.can_draft);
        let stale = t.forge.review.as_ref().is_some_and(compare_stale);
        let text = field.read(cx).text(cx);
        if text.trim().is_empty() || t.forge.review_ui.busy.is_some() || stale {
            return;
        }
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) else { return };
        if !now && !can_draft {
            t.forge.review_ui.errors.insert(key, NO_DRAFTS.to_string());
            cx.notify();
            return;
        }
        t.forge.review_ui.busy = Some(key.clone());
        t.forge.review_ui.errors.remove(&key);
        cx.notify();
        let done = move |v: &mut GitVolt, out: Result<(), String>, cx: &mut Context<GitVolt>| {
            let Some(t) = v.tabs.iter_mut().find(|t| t.id == tab) else { return };
            t.forge.review_ui.busy = None;
            match out {
                Err(e) => {
                    t.forge.review_ui.errors.insert(key.clone(), e);
                }
                Ok(()) => {
                    t.forge.review_ui.boxes.retain(|b| b.key != key);
                    t.forge.review_ui.fields.remove(&format!("b:{key}"));
                    v.focus_next_frame = Some(v.focus.clone());
                }
            }
            cx.notify();
        };
        if now {
            self.review_comment_now(tab, b.anchor, text, cx, done);
        } else {
            self.review_add_draft(tab, b.anchor, text, cx, done);
        }
    }

    fn review_close_box(&mut self, tab: u32, key: &str, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) {
            t.forge.review_ui.boxes.retain(|b| b.key != key);
            t.forge.review_ui.fields.remove(&format!("b:{key}"));
            t.forge.review_ui.errors.remove(key);
        }
        self.focus_next_frame = Some(self.focus.clone());
        cx.notify();
    }

    /// Cancel: arms first when there's text.
    pub(super) fn review_cancel_box(&mut self, tab: u32, key: String, window: &mut Window, cx: &mut Context<Self>) {
        let empty = self
            .tabs
            .iter()
            .find(|t| t.id == tab)
            .and_then(|t| t.forge.review_ui.fields.get(&format!("b:{key}")))
            .is_none_or(|f| f.read(cx).text(cx).trim().is_empty());
        if empty {
            return self.review_close_box(tab, &key, cx);
        }
        let weak = cx.weak_entity();
        let req = ArmRequest::danger("Click again to discard the comment", "Discard this comment?", "Discard");
        arm::request(
            req,
            Origin::control(format!("rv-cancel:{key}")),
            move |answer, _, cx| {
                if answer.ok {
                    weak.update(cx, |v, cx| v.review_close_box(tab, &key, cx)).ok();
                }
            },
            window,
            cx,
        );
    }

    pub(super) fn review_start_edit(
        &mut self,
        tab: u32,
        id: String,
        body: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = format!("e:{id}");
        let (i2, k2) = (id.clone(), key.clone());
        let Some(f) = self.review_field(
            tab,
            &key,
            "Edit pending comment",
            "",
            false,
            move |v, cx| v.review_save_edit(tab, i2.clone(), k2.clone(), cx),
            cx,
        ) else {
            return;
        };
        f.update(cx, |f, cx| {
            f.set_text(&body, cx);
            f.focus(window, cx);
        });
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) {
            t.forge.review_ui.errors.remove(&key);
        }
        cx.notify();
    }

    pub(super) fn review_save_edit(&mut self, tab: u32, id: String, key: String, cx: &mut Context<Self>) {
        let Some(f) = self.tabs.iter().find(|t| t.id == tab).and_then(|t| t.forge.review_ui.fields.get(&key).cloned())
        else {
            return;
        };
        let body = f.read(cx).text(cx);
        if body.trim().is_empty() {
            return;
        }
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) {
            t.forge.review_ui.busy = Some(key.clone());
        }
        self.review_edit_draft(tab, id, body, cx, move |v, out, cx| {
            let Some(t) = v.tabs.iter_mut().find(|t| t.id == tab) else { return };
            t.forge.review_ui.busy = None;
            match out {
                Ok(()) => {
                    t.forge.review_ui.fields.remove(&key);
                    t.forge.review_ui.errors.remove(&key);
                }
                Err(e) => {
                    t.forge.review_ui.errors.insert(key.clone(), e);
                }
            }
            cx.notify();
        });
    }

    pub(super) fn review_remove_draft(&mut self, tab: u32, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        let req =
            ArmRequest::danger("Click again to delete the pending comment", "Delete this pending comment?", "Delete");
        arm::request(
            req,
            Origin::control(format!("rv-delete:{id}")),
            move |answer, _, cx| {
                if answer.ok {
                    weak.update(cx, |v, cx| v.review_delete_draft(tab, id.clone(), cx)).ok();
                }
            },
            window,
            cx,
        );
    }

    /// The diff's lines under a comment, from the shown file: what Suggest change puts in.
    fn review_new_lines(&self, tab: u32, from: u32, to: u32) -> Option<Vec<String>> {
        let d = self.tabs.iter().find(|t| t.id == tab)?.diff.as_ref()?.data.as_ref()?.clone();
        let lines = &d.new.lines;
        let (a, b) = (from.checked_sub(1)? as usize, to.checked_sub(1)? as usize);
        (a <= b && b < lines.len()).then(|| lines[a..=b].iter().map(|l| l.text.to_string()).collect())
    }

    /// A click or a drag from the "+".
    fn review_pick(&mut self, tab: u32, new_side: bool, from: u32, to: u32, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let Some(path) = t.diff.as_ref().map(|d| d.file.path.to_string()) else { return };
        let Some(file) = t.forge.review.as_ref().and_then(|s| s.files.get(&path)).cloned() else { return };
        let side = if new_side { DiffSide::New } else { DiffSide::Old };
        let Some(anchor) = anchor_for(&file, side, from, to) else {
            return crate::ui::toast::show(NOT_COMMENTABLE, cx);
        };
        let (s, a, b) = anchor_span(&file, &anchor);
        let suggestion = if s == DiffSide::New { self.review_new_lines(tab, a, b).map(|l| l.join("\n")) } else { None };
        self.review_open_box(tab, anchor, suggestion, cx);
    }

    /// A stale review banner's Compare again: the MR's Compare, from its head now (web: `StaleBanner`).
    pub(crate) fn review_compare_again(&mut self, tab: u32, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let (Some(s), Some(kind)) = (t.forge.review.as_ref(), t.forge.kind) else { return };
        let number = s.number;
        let Some(mr) = t.forge.known_mr(number).cloned() else { return };
        let detail = t.forge.details.get(&number).cloned();
        self.mr_comparing(tab, number, true);
        self.mr_compare(tab, kind, mr, detail, cx);
    }

    /// Mod+Alt+C: a comment on the selected lines, or the caret's.
    pub(crate) fn review_comment_key(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let tab = t.id;
        let Some(d) = t.diff.as_ref() else { return };
        let Some(r) = d.rows.get(d.cursor) else { return };
        let (new_side, line) = match (r.new, r.old) {
            (Some(n), _) => (true, n + 1),
            (None, Some(n)) => (false, n + 1),
            _ => return,
        };
        let (a, b) = d.selection_lines(new_side).unwrap_or((line, line));
        self.review_pick(tab, new_side, a, b, cx);
    }

    /// F9, Shift+F9: between the threads and pending comments of the file, and the folded threads' icons, which take the
    /// keyboard (`reviewZones.ts`'s `goTo`).
    pub(crate) fn review_step(&mut self, next: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let Some(d) = t.diff.as_mut() else { return };
        let mut stops: Vec<(usize, String)> = d
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| match r.kind {
                RowKind::Zone { zone } => {
                    d.zones.get(zone as usize).filter(|z| !z.key.starts_with("b:")).map(|z| (i, z.key.clone()))
                }
                _ => None,
            })
            .collect();
        for &(new_side, line) in d.review.as_ref().map(|r| r.icons.keys()).into_iter().flatten() {
            if let Some(row) = d.icon_row(new_side, line) {
                stops.push((row, icon_key(new_side, line)));
            }
        }
        stops.sort();
        if stops.is_empty() {
            return;
        }
        let top = d.layout.row_at(d.scroll);
        let current = t.forge.review_ui.stop.clone();
        let at = current.as_ref().and_then(|c| stops.iter().position(|s| &s.1 == c));
        let to = match (at, next) {
            (Some(i), true) => (i + 1) % stops.len(),
            (Some(i), false) => (i + stops.len() - 1) % stops.len(),
            (None, true) => stops.iter().position(|s| s.0 >= top).unwrap_or(0),
            (None, false) => stops.iter().rposition(|s| s.0 < top).unwrap_or(stops.len() - 1),
        };
        let (row, key) = stops[to].clone();
        d.center_on(row);
        let icon = d.review.as_ref().and_then(|r| r.icons.keys().find(|(s, l)| icon_key(*s, *l) == key)).copied();
        let focus = icon.map(|_| d.stop(&key, cx));
        t.forge.review_ui.stop = Some(key);
        window.focus(focus.as_ref().unwrap_or(&self.focus), cx);
        cx.notify();
    }

    /// Before the frame: the open diff's zones from the session, and its cards built, the view being free to read here.
    pub(crate) fn review_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let tab = t.id;
        let Some(diff) = t.diff.as_ref() else { return };
        let path = diff.file.path.to_string();
        let compare = t.compare.as_ref().and_then(|c| Some((c.from.as_str(), c.to.sha()?)));
        let session = t.forge.review.as_ref();
        let head = session
            .and_then(|s| t.forge.details.get(&s.number).map(|d| &d.mr).or_else(|| t.forge.known_mr(s.number)))
            .and_then(|m| m.head_sha.as_deref());
        let mode = review_mode(session, compare, &path, diff.view == ViewKind::Diff, head);
        let Mode::On { stale, updating, too_large, unsent, file } = mode else {
            if !diff.zones.is_empty() || diff.review.is_some() {
                let Some(d) = self.tabs.get_mut(self.active).and_then(|t| t.diff.as_mut()) else { return };
                d.zones.clear();
                d.review = None;
                d.relayout();
            }
            return;
        };
        let Some(s) = session.cloned() else { return };
        let number = s.number;
        let kind = s.kind;
        let threads = t.forge.discussions.get(&number).cloned().unwrap_or_default();
        let placed = if stale { Default::default() } else { place_review(&s, &threads) };
        // Why nothing can be sent while the Compare is stale (web: `blockedNote`).
        let blocked = stale.then(|| {
            let r = mr_ref(kind, number);
            if updating {
                format!("{} is still updating {r}'s changes", forge_name(kind))
            } else {
                format!("{r} has new commits since this compare: compare again to comment on them")
            }
        });
        let boxes: Vec<OpenBox> = t.forge.review_ui.boxes.iter().filter(|b| b.anchor.path == path).cloned().collect();
        let list = entries(placed.by_path.get(&path).map_or(&[][..], Vec::as_slice), &boxes);
        let folds = t.forge.review_ui.folds.clone();
        // A folded thread (a resolved one starts folded) takes no room among the lines: it's an icon in the gutter.
        let open_of = |id: &str, resolved: bool| folds.get(id).copied().unwrap_or(!resolved);
        let heights = diff.zone_heights.borrow().clone();
        let mut slots = Vec::new();
        let mut shown = Vec::new();
        let mut icons: HashMap<(bool, u32), Vec<ForgeDiscussion>> = HashMap::new();
        let mut icon_starts: HashMap<(bool, u32), u32> = HashMap::new();
        for (key, new_side, line, start_line, e) in list {
            if let Entry::Thread { thread, .. } = &e
                && !open_of(&thread.id, thread.resolved)
            {
                icons.entry((new_side, line)).or_default().push(thread.clone());
                if let Some(start) = start_line {
                    icon_starts.entry((new_side, line)).and_modify(|s| *s = start.min(*s)).or_insert(start);
                }
                continue;
            }
            slots.push(ZoneSlot {
                height: heights.get(&key).copied().unwrap_or(FIRST_H),
                key: key.clone(),
                new_side,
                line,
                start_line,
            });
            shown.push((key, e));
        }
        let review = crate::diff::view::ReviewState {
            old: file.as_ref().map_or(Default::default(), |f| f.old.keys().copied().collect()),
            new: file.as_ref().map_or(Default::default(), |f| f.new.keys().copied().collect()),
            icons,
            icon_starts,
            banner: blocked
                .clone()
                .or(too_large.then(|| TOO_LARGE.to_string()))
                .or(unsent.then(|| UNSENT.to_string()))
                .or_else(|| {
                    let reason = s.error.as_deref().filter(|_| file.is_none())?;
                    Some(format!("Couldn't read {}'s changes: {reason}", mr_ref(kind, number)))
                }),
            compare_again: stale && !updating,
            tab,
        };
        let Some(d) = self.tabs.get_mut(self.active).and_then(|t| t.diff.as_mut()) else { return };
        let same_set = d.zones.len() == slots.len()
            && d.zones.iter().zip(&slots).all(|(a, b)| {
                a.start_line == b.start_line && a.key == b.key && a.new_side == b.new_side && a.line == b.line
            });
        d.review = Some(review);
        if !same_set {
            d.zones = slots;
            d.relayout();
        } else if d.zones.iter().zip(&slots).any(|(a, b)| a.height != b.height) {
            // Cards above the view that change height keep the lines in view where they are.
            let mut shift = 0.;
            for (ix, r) in d.rows.iter().enumerate() {
                if let RowKind::Zone { zone } = r.kind
                    && let (Some(a), Some(b)) = (d.zones.get(zone as usize), slots.get(zone as usize))
                    && d.layout.offsets.get(ix).is_some_and(|top| top + a.height <= d.scroll)
                {
                    shift += b.height - a.height;
                }
            }
            d.zones = slots;
            d.scroll += shift;
            d.layout_again();
        }
        // The cards.
        let mut built = Vec::new();
        for (key, e) in shown {
            let el = match e {
                Entry::Thread { thread, outdated } => thread_card(self, tab, kind, number, &thread, outdated, cx),
                Entry::Draft { draft, outdated } => draft_card(self, tab, kind, &draft, outdated, cx),
                Entry::Box(b) => comment_box(self, tab, kind, &b, blocked.clone(), window, cx),
            };
            built.push((key, el));
        }
        let Some(d) = self.tabs.get_mut(self.active).and_then(|t| t.diff.as_mut()) else { return };
        *d.zone_elements.borrow_mut() = built;
    }
}

impl GitVolt {
    pub(super) fn review_press(&mut self, new_side: bool, line: u32, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        t.forge.review_ui.drag = Some((new_side, line, line));
        if let Some(d) = t.diff.as_mut() {
            d.review_drag = Some((new_side, line, line));
        }
        cx.notify();
    }

    pub(super) fn review_release(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let tab = t.id;
        let Some((new_side, a, b)) = t.forge.review_ui.drag.take() else { return };
        if let Some(d) = t.diff.as_mut() {
            d.review_drag = None;
        }
        self.review_pick(tab, new_side, a, b, cx);
    }

    /// Esc in a drag from the "+": it ends without picking (`reviewGutter.ts`).
    pub(crate) fn cancel_review_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(t) = self.tabs.get_mut(self.active) else { return false };
        if t.forge.review_ui.drag.take().is_none() {
            return false;
        }
        if let Some(d) = t.diff.as_mut() {
            d.review_drag = None;
        }
        cx.notify();
        true
    }

    /// The pointer moved with a press from the "+": the lines it's gone over; or it was let go anywhere.
    pub(crate) fn review_drag_move(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) -> bool {
        let Some(t) = self.tabs.get_mut(self.active) else { return false };
        let Some((new_side, from, _)) = t.forge.review_ui.drag else { return false };
        if e.pressed_button != Some(MouseButton::Left) {
            self.review_release(cx);
            return true;
        }
        let Some(d) = t.diff.as_mut() else { return false };
        let b = d.body.get();
        let row = d.layout.row_at((e.position.y - b.origin.y).as_f32() + d.scroll);
        let line = d.rows.get(row).and_then(|r| if new_side { r.new } else { r.old }).map(|n| n + 1);
        if let Some(line) = line {
            t.forge.review_ui.drag = Some((new_side, from, line));
            d.review_drag = Some((new_side, from, line));
            cx.notify();
        }
        true
    }
}

impl GitVolt {
    /// Mod+Alt+R, and the chip's Submit review…: again, it closes.
    pub(crate) fn review_toggle_submit(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let Some(n) = t.forge.review.as_ref().map(|s| s.number) else { return };
        t.forge.review_ui.submit_open = if t.forge.review_ui.submit_open.is_some() { None } else { Some(n) };
        let tab = t.id;
        t.mr_views.entry(n).or_default();
        if self.tabs.iter().find(|t| t.id == tab).is_some_and(|t| t.forge.review_ui.submit_open.is_some()) {
            let (input, _) = self.mr_composer(tab, n, cx);
            self.focus_next_frame = Some(input.read(cx).focus.clone());
        }
        cx.notify();
    }
}

/// A folded thread's icon as an F9 stop, and its key among the diff's stops.
pub(crate) fn icon_key(new_side: bool, line: u32) -> String {
    format!("icon:{new_side}:{line}")
}

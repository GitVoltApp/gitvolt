//! The strip's handlers: press, drag, release and cancel, a group's collapse, Rename, a chip's hover.

use super::drop::{DragBox, Kind, TabDrop, tab_drag_range, tab_drop_at};
use super::model::{Place, Strip};
use super::{LEAVE_GRACE, LIST_DELAY, Plan, Preview, Slide, StripDrag, THRESHOLD, edge_scroll_step};
use crate::app::GitVolt;
use crate::ui::input::{InputEvent, TextInput};
use crate::ui::lift::{slide_to, target_index, unit_range};
use gpui::prelude::*;
use gpui::*;
use serde_json::json;
use std::collections::HashMap;

fn offsets(
    order: &[String],
    lefts: &HashMap<String, f32>,
    widths: &HashMap<String, f32>,
    start: f32,
) -> HashMap<String, f32> {
    let mut out = HashMap::new();
    let mut x = start;
    for k in order {
        let (Some(l), Some(w)) = (lefts.get(k), widths.get(k)) else { continue };
        out.insert(k.clone(), x - l);
        x += w;
    }
    out
}

impl GitVolt {
    pub(super) fn strip(&self) -> Strip {
        Strip {
            tabs: self.tabs.iter().map(|t| t.state_id.clone()).collect(),
            groups: self.profile["tabGroups"].as_array().cloned().unwrap_or_default(),
        }
    }

    /// A press on a tab (`click`: its index) or a chip: a drag if it goes on past the threshold.
    pub(super) fn strip_press(&mut self, key: String, click: Option<usize>, x: f32) {
        self.strip_ui.drag = Some(StripDrag {
            key: key.clone(),
            moving: vec![key],
            press_x: x,
            pointer_x: x,
            scroll0: 0.,
            active: false,
            dx: 0.,
            range: (0., 0.),
            strip: self.strip(),
            plan: None,
            lefts: HashMap::new(),
            widths: HashMap::new(),
            start: 0.,
            held: None,
            preview: None,
            slides: HashMap::new(),
            settle: None,
            click,
        });
    }

    /// What the strip is when a drag starts, measured from where it was last drawn.
    fn strip_begin(&mut self, cx: &mut Context<Self>) -> bool {
        let active_id = self.tabs.get(self.active).map(|t| t.state_id.clone());
        let ui = crate::ui::Ui::get(cx);
        let (scroll0, overflow) =
            (-self.strip_ui.handle.offset().x.as_f32(), self.strip_ui.handle.max_offset().x.as_f32());
        let Some(d) = self.strip_ui.drag.as_mut() else { return false };
        d.scroll0 = scroll0;
        let items = d.strip.items(active_id.as_deref());
        for k in &items {
            let Some(b) = ui.anchor(&format!("strip:{k}")) else { return false };
            d.lefts.insert(k.clone(), b.left().as_f32());
            d.widths.insert(k.clone(), b.size.width.as_f32());
        }
        d.start = items.first().and_then(|k| d.lefts.get(k)).copied().unwrap_or(0.);
        let Some(view) = ui.anchor("strip-view") else { return false };
        // The content's edges, as it lies now: past the visible ones by what's scrolled out of view.
        let (strip_left, strip_right) = (view.left().as_f32() - scroll0, view.right().as_f32() + overflow - scroll0);
        let content_right = items.last().map_or(strip_right, |k| d.lefts[k] + d.widths[k]);
        let group_tab = |s: &Strip, t: &str| s.group_of(t).map(|g| g["id"].as_str().unwrap_or_default().to_string());
        if let Some(gid) = d.key.strip_prefix("chip:").map(String::from) {
            let mut units: Vec<Vec<String>> = Vec::new();
            let mut firsts = Vec::new();
            let mut from = 0;
            for t in &d.strip.tabs {
                let key = format!("tab:{t}");
                match group_tab(&d.strip, t) {
                    Some(g) => {
                        let tabs = d.strip.members(&g);
                        if tabs.first() != Some(t) {
                            if items.contains(&key)
                                && let Some(u) = units.last_mut()
                            {
                                u.push(key);
                            }
                            continue;
                        }
                        if g == gid {
                            from = units.len();
                        }
                        let mut unit = vec![format!("chip:{g}")];
                        if items.contains(&key) {
                            unit.push(key);
                        }
                        units.push(unit);
                        firsts.push((t.clone(), tabs.last().cloned().unwrap_or_else(|| t.clone())));
                    }
                    None => {
                        units.push(vec![key]);
                        firsts.push((t.clone(), t.clone()));
                    }
                }
            }
            let lefts: Vec<f32> = units.iter().map(|u| d.lefts[&u[0]]).collect();
            let widths: Vec<f32> = units.iter().map(|u| u.iter().map(|k| d.widths[k]).sum()).collect();
            d.range = unit_range(&lefts, &widths, from, (strip_left, strip_right));
            d.moving = units[from].clone();
            d.plan = Some(Plan::Group { id: gid, firsts, from, lefts, widths });
            return true;
        }
        let Some(tab_id) = d.key.strip_prefix("tab:").map(String::from) else { return false };
        let own = group_tab(&d.strip, &tab_id);
        let mut entries: Vec<(Vec<String>, Kind, Option<String>)> = Vec::new();
        for k in &items {
            if let Some(g) = k.strip_prefix("chip:") {
                let collapsed = d.strip.group(g).is_some_and(|x| x["collapsed"] == true);
                let whole = collapsed && own.as_deref() != Some(g);
                entries.push((vec![k.clone()], if whole { Kind::Block } else { Kind::Chip(g.to_string()) }, None));
            } else if let Some(t) = k.strip_prefix("tab:") {
                let g = group_tab(&d.strip, t);
                let whole =
                    g.as_ref().is_some_and(|x| d.strip.group(x).is_some_and(|x| x["collapsed"] == true)) && g != own;
                if whole {
                    if let Some(e) = entries.last_mut() {
                        e.0.push(k.clone());
                    }
                } else {
                    entries.push((vec![k.clone()], Kind::Tab(g), Some(t.to_string())));
                }
            }
        }
        let Some(from) = entries.iter().position(|e| e.2.as_deref() == Some(&tab_id)) else { return false };
        let boxes: Vec<DragBox> = entries
            .iter()
            .map(|(keys, kind, _)| DragBox {
                kind: kind.clone(),
                left: d.lefts[&keys[0]],
                width: keys.iter().map(|k| d.widths[k]).sum(),
            })
            .collect();
        d.range = tab_drag_range(&boxes, from, strip_left, strip_right.max(content_right));
        let plan_entries = entries
            .iter()
            .map(|(_, kind, tab)| {
                (
                    tab.clone(),
                    match kind {
                        Kind::Tab(g) => g.clone(),
                        Kind::Chip(g) => Some(g.clone()),
                        Kind::Block => None,
                    },
                )
            })
            .collect();
        d.plan = Some(Plan::Tab { id: tab_id, boxes, from, entries: plan_entries });
        true
    }

    pub(crate) fn on_strip_move(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(d) = self.strip_ui.drag.as_ref() else { return };
        if d.settle.is_some() {
            return;
        }
        if e.pressed_button != Some(MouseButton::Left) {
            self.strip_ui.drag = None;
            cx.notify();
            return;
        }
        let dx = e.position.x.as_f32() - d.press_x;
        if !d.active {
            if dx.abs() < THRESHOLD {
                return;
            }
            if !self.strip_begin(cx) {
                self.strip_ui.drag = None;
                return;
            }
        }
        if let Some(d) = self.strip_ui.drag.as_mut() {
            d.pointer_x = e.position.x.as_f32();
        }
        self.strip_follow(cx);
    }

    /// The unit under the pointer, in the strip's content: its scroll since the press added (`follow`).
    fn strip_follow(&mut self, cx: &mut Context<Self>) {
        let scrolled = -self.strip_ui.handle.offset().x.as_f32();
        let active_id = self.tabs.get(self.active).map(|t| t.state_id.clone());
        let new_group = (crate::tabs::new_tab_state_id(), self.next_group_color().to_string());
        let Some(d) = self.strip_ui.drag.as_mut() else { return };
        d.active = true;
        d.dx = (d.pointer_x - d.press_x + scrolled - d.scroll0).clamp(d.range.0, d.range.1);
        let preview = d.locate(active_id.as_deref(), &new_group);
        let changed = d.preview.as_ref().is_none_or(|p| p.order != preview.order);
        if changed {
            d.slides = slide_to(&d.slides, offsets(&preview.order, &d.lefts, &d.widths, d.start), cx);
        }
        d.preview = Some(preview);
        cx.notify();
    }

    /// A drag near the strip's visible edge: a frame's scroll that way, and the drag follows; true while it goes on, until
    /// the pointer leaves the zone or the strip's end is reached (`edgeScroll`).
    pub(super) fn strip_edge_scroll(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(d) = self.strip_ui.drag.as_ref().filter(|d| d.active && d.settle.is_none()) else { return false };
        let Some(view) = crate::ui::Ui::get(cx).anchor("strip-view") else { return false };
        let step = edge_scroll_step(d.pointer_x, view.left().as_f32(), view.right().as_f32());
        let h = &self.strip_ui.handle;
        let before = -h.offset().x.as_f32();
        let after = (before + step).clamp(0., h.max_offset().x.as_f32());
        if after == before {
            return false;
        }
        h.set_offset(point(px(-after), h.offset().y));
        self.strip_follow(cx);
        true
    }

    /// Esc during a drag that's begun: everything slides back.
    pub(crate) fn cancel_strip_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(d) = self.strip_ui.drag.as_mut() else { return false };
        if !d.active || d.settle.is_some() {
            return false;
        }
        d.slides = slide_to(&d.slides, d.slides.keys().map(|k| (k.clone(), 0.)), cx);
        d.settle = Some((Slide::new(d.dx, 0., cx), None));
        d.preview = None;
        cx.notify();
        true
    }

    /// The release: a click on what wasn't dragged; what's dragged slides into its slot, and the strip takes the order after that.
    pub(crate) fn on_strip_release(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.strip_ui.drag.as_mut() else { return };
        if d.settle.is_some() {
            return;
        }
        if !d.active {
            let (click, key) = (d.click, d.key.clone());
            self.strip_ui.drag = None;
            match click {
                Some(i) => {
                    self.active = i;
                    self.save_tabs(cx);
                }
                None => {
                    if let Some(id) = key.strip_prefix("chip:") {
                        self.toggle_tab_group(id, cx);
                    }
                }
            }
            cx.notify();
            return;
        }
        let order_offset =
            d.preview.as_ref().map(|p| offsets(&p.order, &d.lefts, &d.widths, d.start)).unwrap_or_default();
        let to = order_offset.get(&d.key).copied().unwrap_or(0.);
        let result = d.preview.as_ref().and_then(|p| p.result.clone());
        d.settle = Some((Slide::new(d.dx, to, cx), result));
        cx.notify();
    }

    pub(super) fn finish_strip_drag(&mut self, result: Option<Strip>, cx: &mut Context<Self>) {
        self.strip_ui.drag = None;
        let Some(s) = result else { return };
        let shown = self.tabs.get(self.active).map(|t| t.id);
        self.tabs.sort_by_key(|t| s.tabs.iter().position(|x| *x == t.state_id));
        self.active = shown.and_then(|id| self.tabs.iter().position(|t| t.id == id)).unwrap_or(self.active);
        let groups = s.groups;
        self.update_profile(move |p| p["tabGroups"] = json!(groups), cx);
        self.save_tabs(cx);
        cx.notify();
    }

    /// A click on `id`'s chip: it collapses or expands; a group of repositories', the tab groups of those in it too.
    /// Expanding, one of those collapsed by its own chip, or with another of them, stays so (web: `toggleGroupCollapsed`).
    pub(in crate::tabs) fn toggle_tab_group(&mut self, id: &str, cx: &mut Context<Self>) {
        let along = self.with_groups_inside(id);
        self.edit_groups(
            |g| {
                let to = g.iter().any(|x| x["id"] == id && x["collapsed"] != true);
                for x in g.iter_mut().filter(|x| x["id"].as_str().is_some_and(|x| along.contains(x))) {
                    let own = x["id"] == id;
                    let follows = to || x["collapsedBy"].as_str().is_some_and(|by| by == id || !along.contains(by));
                    if !own && (x["collapsed"] == to || !follows) {
                        continue;
                    }
                    x["collapsed"] = json!(to);
                    if to && !own {
                        x["collapsedBy"] = json!(id);
                    } else if let Some(x) = x.as_object_mut() {
                        x.remove("collapsedBy");
                    }
                }
            },
            cx,
        );
    }

    /// Tab group `id` and, a group of repositories', the tab groups of those in it.
    fn with_groups_inside(&self, id: &str) -> std::collections::HashSet<String> {
        crate::open::group_tree(&crate::open::groups_of(&self.profile), id)
    }

    /// A middle click on `id`'s chip: it's saved and closed, with those a click folds along with it.
    pub(super) fn close_tab_group(&mut self, id: &str, cx: &mut Context<Self>) {
        self.strip_ui.list = None;
        self.strip_ui.list_keys = None;
        self.strip_ui.list_gen += 1;
        let along = self.with_groups_inside(id);
        let ids = self.groups().into_iter().filter_map(|g| g["id"].as_str().map(String::from));
        self.save_and_close_groups(ids.filter(|g| along.contains(g)).collect(), cx);
        cx.notify();
    }

    /// Rename, in place: `RenameInput`.
    pub(crate) fn start_tab_rename(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(ix) else { return };
        let id = tab.id;
        let alias = tab.alias.clone().unwrap_or_default();
        let input = cx.new(|cx| {
            let mut i = TextInput::new(cx).claim_escape().spell_check(true);
            i.set_text(&alias, cx);
            i
        });
        input.update(cx, |i, cx| i.select_all_text(cx));
        cx.subscribe(&input, move |this, input, e: &InputEvent, cx| match e {
            InputEvent::Submit { .. } | InputEvent::Blurred => {
                this.end_tab_rename(id, Some(input.read(cx).text().to_string()), cx)
            }
            InputEvent::Escape => this.end_tab_rename(id, None, cx),
            _ => {}
        })
        .detach();
        window.focus(&input.read(cx).focus_handle(cx), cx);
        self.strip_ui.renaming = Some((id, input));
        cx.notify();
    }

    fn end_tab_rename(&mut self, id: u32, value: Option<String>, cx: &mut Context<Self>) {
        if self.strip_ui.renaming.as_ref().is_none_or(|(r, _)| *r != id) {
            return;
        }
        self.strip_ui.renaming = None;
        self.focus_next_frame = Some(self.focus.clone());
        if let (Some(value), Some(tab)) = (value, self.tabs.iter_mut().find(|t| t.id == id)) {
            let name = value.trim().to_string();
            tab.alias = (!name.is_empty()).then(|| name.clone());
            tab.relabel();
            self.save_tabs(cx);
        }
        cx.notify();
    }

    pub(super) fn chip_hover(&mut self, id: String, on: bool, cx: &mut Context<Self>) {
        self.strip_ui.list_gen += 1;
        let at = self.strip_ui.list_gen;
        let wait = if on { LIST_DELAY } else { LEAVE_GRACE };
        if on && self.strip_ui.list.as_deref() == Some(id.as_str()) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| {
                if this.strip_ui.list_gen != at {
                    return;
                }
                if on {
                    if this.strip_ui.drag.is_none() {
                        this.strip_ui.list = Some(id);
                        this.strip_ui.list_keys = None;
                    }
                } else {
                    this.strip_ui.list = None;
                    this.strip_ui.list_keys = None;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl StripDrag {
    fn locate(&mut self, active: Option<&str>, new_group: &(String, String)) -> Preview {
        let keys = |s: &Strip| s.items(active);
        let color_of = |s: &Strip, t: &str| s.group_of(t).and_then(|g| g["color"].as_str().map(String::from));
        let group_of = |s: &Strip, t: &str| s.group_of(t).and_then(|g| g["id"].as_str().map(String::from));
        let strip = self.strip.clone();
        match self.plan.clone() {
            Some(Plan::Tab { id, boxes, from, entries }) => {
                let drop = tab_drop_at(&boxes, from, self.dx, self.held.as_ref());
                self.held = Some(drop.clone());
                match drop {
                    TabDrop::Onto(j) => {
                        let target = entries[j].0.clone().unwrap_or_default();
                        let q = strip.group_onto(&id, &target, &new_group.0, &new_group.1);
                        Preview {
                            order: keys(&q),
                            color: color_of(&q, &id),
                            onto: Some(format!("tab:{target}")),
                            result: Some(q),
                        }
                    }
                    TabDrop::Gap { gap, group } => {
                        let own = group_of(&strip, &id);
                        if gap == from && group == own {
                            return Preview {
                                order: keys(&strip),
                                color: color_of(&strip, &id),
                                onto: None,
                                result: None,
                            };
                        }
                        let others: Vec<&(Option<String>, Option<String>)> =
                            entries.iter().enumerate().filter(|(i, _)| *i != from).map(|(_, e)| e).collect();
                        let prev = gap.checked_sub(1).and_then(|p| others.get(p));
                        let next = others.get(gap);
                        let members = |g: &str| strip.members(g).into_iter().filter(|t| *t != id).collect::<Vec<_>>();
                        let at = if group.is_some() {
                            match (prev.and_then(|p| p.0.clone()), next.and_then(|n| n.0.clone())) {
                                (Some(p), _) => Some(Place::After(p)),
                                (None, Some(n)) => Some(Place::Before(n)),
                                _ => None,
                            }
                        } else if let Some(g) = prev.and_then(|p| p.1.clone()) {
                            members(&g).last().cloned().map(Place::After)
                        } else if let Some(p) = prev.and_then(|p| p.0.clone()) {
                            Some(Place::After(p))
                        } else {
                            next.and_then(|n| {
                                n.0.clone().or_else(|| n.1.as_ref().and_then(|g| members(g).first().cloned()))
                            })
                            .map(Place::Before)
                        };
                        let q = strip.place_tab(&id, at.as_ref(), group.as_deref());
                        Preview { order: keys(&q), color: color_of(&q, &id), onto: None, result: Some(q) }
                    }
                }
            }
            Some(Plan::Group { id, firsts, from, lefts, widths }) => {
                let to = target_index(&lefts, &widths, from, self.dx, None);
                let color = strip.group(&id).and_then(|g| g["color"].as_str().map(String::from));
                if to == from {
                    return Preview { order: keys(&strip), color, onto: None, result: None };
                }
                let place =
                    if to > from { Place::After(firsts[to].1.clone()) } else { Place::Before(firsts[to].0.clone()) };
                let q = strip.move_group(&id, &place);
                Preview { order: keys(&q), color, onto: None, result: Some(q) }
            }
            None => Preview { order: keys(&strip), color: None, onto: None, result: None },
        }
    }
}

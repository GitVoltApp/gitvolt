//! The mouse and the keyboard: press, drag-select and release, the wheel, focus keys, and the link's context menu.

use super::hit::Hit;
use super::{BAR, Doc, Drag, Focus, MdEvent, MdState, MdView, SlotState, focus};
use crate::md::boxes::{BoxKind, BoxNode, Item, LinkSrc};
use crate::md::links::{ImageSource, LinkTarget, MdContext, browser_url_for, link_tooltip};
use crate::ui::menu::MenuRow;
use crate::ui::{menu, tooltip};
use gpui::prelude::*;
use gpui::*;

impl MdView {
    pub(super) fn on_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let hit = {
            let st = self.state.borrow();
            let (bx, by) = (st.bounds.origin.x, st.bounds.origin.y);
            let _ = by;
            let w = st.bounds.size.width.as_f32();
            let x = (e.position.x - bx).as_f32();
            if st.opts.pane && !st.opts.ruled && x >= w - BAR && st.max_scroll() > 0. {
                drop(st);
                self.pane_bar_press(e.position.y, cx);
                return;
            }
            st.hit(e.position)
        };
        let mut st = self.state.borrow_mut();
        st.press_hit = Some(hit.clone());
        st.press_at = e.position;
        st.focused = None;
        if let Some((id, scroll, track, content)) = hit.bar {
            let ratio = (content - track).max(1.) / (track - (track * track / content.max(1.)).max(24.)).max(1.);
            st.drag = Drag::Bar { id, start_x: e.position.x.as_f32(), start: scroll, ratio };
            st.press_hit = None;
            drop(st);
            cx.notify();
            return;
        }
        if hit.copy.is_some() || hit.load {
            drop(st);
            cx.notify();
            return;
        }
        if let Some(at) = hit.offset {
            // Chromium's page selection: a double click's word, a triple click's paragraph, a drag or a Shift+click after
            // them by the same unit, the clicked one kept.
            let shift = e.modifiers.shift && st.selection.is_some();
            let unit = if shift { st.sel_unit } else { e.click_count.clamp(1, 3) as u8 };
            if shift && unit == 1 {
                st.selection = st.selection.map(|s| (s.0, at));
            } else if shift {
                let (a, b) = st.selection.unwrap_or((at, at));
                st.sel_origin = (a.min(b), a.max(b));
                st.sel_unit = unit;
                st.extend_to(at);
            } else {
                let (a, b) = if unit == 1 { (at, at) } else { st.unit_at(unit, at) };
                st.selection = Some((a, b));
                st.sel_origin = (a, b);
                st.sel_unit = unit;
            }
            st.drag = Drag::Text;
        } else {
            st.selection = None;
        }
        drop(st);
        cx.notify();
    }

    fn pane_bar_press(&mut self, y: Pixels, cx: &mut Context<Self>) {
        let mut st = self.state.borrow_mut();
        let (h, total) = (st.view_h, st.max_scroll() + st.view_h);
        let thumb = (h * h / total.max(1.)).max(24.);
        let top = (h - thumb) * (st.scroll / st.max_scroll().max(1.));
        let at = (y - st.bounds.origin.y).as_f32();
        let grab = if at >= top && at < top + thumb { at - top } else { thumb / 2. };
        st.drag = Drag::Pane { grab };
        let share = ((at - grab) / (h - thumb).max(1.)).clamp(0., 1.);
        st.scroll = share * st.max_scroll();
        drop(st);
        cx.notify();
    }

    pub(super) fn on_up(&mut self, e: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (hit, moved, collapsed, selected) = {
            let mut st = self.state.borrow_mut();
            // Only this view's own press: every view hears a release outside it.
            let selected = matches!(st.drag, Drag::Text).then(|| st.selected_text()).flatten();
            st.drag = Drag::None;
            let moved = (e.position.x - st.press_at.x).abs() > px(3.) || (e.position.y - st.press_at.y).abs() > px(3.);
            let collapsed = st.selection.is_none_or(|(a, b)| a == b);
            (st.press_hit.take(), moved, collapsed, selected)
        };
        if let Some(text) = selected {
            crate::ui::write_primary(text, cx);
        }
        let Some(hit) = hit else {
            cx.notify();
            return;
        };
        if moved || !collapsed {
            cx.notify();
            return;
        }
        if let Some(index) = hit.copy {
            self.copy_code(index, cx);
        } else if hit.load {
            if let Some(slot) = hit.slot {
                self.load_asked(slot, cx);
            }
        } else if let Some(link) = hit.link {
            self.activate(link, e.modifiers, cx);
        } else if let Some(slot) = hit.slot {
            self.open_slot(slot, e.modifiers, window, cx);
        } else if let Some(id) = hit.summary {
            self.toggle_details(id, cx);
        }
        cx.notify();
    }

    /// The pointer left the view: what it hovered (a link, its tooltip or card, a copy or load button) lets go, as a
    /// move outside it would.
    pub(crate) fn pointer_left(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let away = point(px(f32::MIN / 2.), px(f32::MIN / 2.));
        self.on_move(
            &MouseMoveEvent { position: away, pressed_button: None, modifiers: Modifiers::default() },
            window,
            cx,
        );
    }

    pub(crate) fn on_move(&mut self, e: &MouseMoveEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let mut st = self.state.borrow_mut();
        let pressed = e.pressed_button == Some(MouseButton::Left);
        match st.drag {
            Drag::Text if pressed => {
                let (b, y) = (st.bounds, e.position.y);
                if st.opts.pane {
                    let above = (b.origin.y - y).as_f32();
                    let below = (y - b.origin.y - b.size.height).as_f32();
                    if above > 0. {
                        st.scroll_by(-above.min(54.));
                    } else if below > 0. {
                        st.scroll_by(below.min(54.));
                    }
                }
                if let Some(at) = st.hit(e.position).offset {
                    st.extend_to(at);
                }
                drop(st);
                cx.notify();
                return;
            }
            Drag::Pane { grab } if pressed => {
                let at = (e.position.y - st.bounds.origin.y).as_f32();
                let (h, total) = (st.view_h, st.max_scroll() + st.view_h);
                let thumb = (h * h / total.max(1.)).max(24.);
                let share = ((at - grab) / (h - thumb).max(1.)).clamp(0., 1.);
                st.scroll = share * st.max_scroll();
                drop(st);
                cx.notify();
                return;
            }
            Drag::Bar { id, start_x, start, ratio } if pressed => {
                st.hscroll.insert(id, (start + (e.position.x.as_f32() - start_x) * ratio).max(0.));
                drop(st);
                cx.notify();
                return;
            }
            _ => {}
        }
        let inside = st.bounds.contains(&e.position);
        let hit = if inside { st.hit(e.position) } else { Hit::default() };
        let (link, code, copy, load) = (
            hit.link.filter(|l| {
                st.doc.as_ref().is_some_and(|d| d.targets.get(*l as usize).is_some_and(|t| *t != LinkTarget::Inert))
            }),
            hit.code,
            hit.copy,
            hit.load.then_some(hit.slot).flatten(),
        );
        let changed = link != st.hover_link || code != st.hover_code || copy != st.hover_copy || load != st.hover_load;
        let link_changed = link != st.hover_link;
        let copy_changed = copy != st.hover_copy;
        st.hover_link = link;
        st.hover_code = code;
        st.hover_copy = copy;
        st.hover_load = load;
        // An image that opens in the lightbox: the web's zoom-in, which GPUI has no cursor for (`.md-img-zoomable`).
        let zoomable = hit
            .slot
            .and_then(|s| st.doc.as_ref()?.slots.get(s as usize))
            .is_some_and(|s| !s.src.mermaid && matches!(s.state, SlotState::Shown { .. }));
        let was = st.cursor;
        st.cursor = if link.is_some() || copy.is_some() || load.is_some() || hit.summary.is_some() || zoomable {
            CursorStyle::PointingHand
        } else if hit.slot.is_some() {
            CursorStyle::Arrow
        } else if hit.text {
            CursorStyle::IBeam
        } else {
            CursorStyle::Arrow
        };
        let tip = link.and_then(|l| {
            let d = st.doc.as_ref()?;
            let old = matches!(
                d.built.links.get(l as usize)?,
                LinkSrc::Href { old_side: true, .. } | LinkSrc::Ref { old_side: true, .. }
            );
            link_tooltip(&st.opts.env, st.link_env_side(old), d.targets.get(l as usize)?)
        });
        let broken = hit
            .slot
            .and_then(|s| st.doc.as_ref()?.slots.get(s as usize))
            .and_then(|s| if let SlotState::Broken { why } = &s.state { Some(why.clone()) } else { None });
        let mention = link.and_then(|l| match st.doc.as_ref()?.built.links.get(l as usize)? {
            LinkSrc::Ref { node, .. } => node.user.clone().zip(st.opts.env.users.clone()),
            _ => None,
        });
        let left_broken = std::mem::replace(&mut st.hover_broken, broken.is_some()) && broken.is_none();
        let core = (st.api.clone(), st.rt.clone());
        drop(st);
        if left_broken && link.is_none() && copy.is_none() {
            tooltip::hide(cx);
        }
        if link_changed && let Some((user, env)) = mention {
            crate::forge::card::show_user_card(
                env,
                user,
                Bounds::new(e.position, size(px(1.), px(14.))),
                core.0,
                core.1,
                cx,
            );
        } else if link_changed {
            match tip {
                Some(text) => tooltip::show_at(
                    text,
                    Bounds::new(e.position, size(px(1.), px(14.))),
                    tooltip::Placement::Below,
                    cx,
                ),
                None => tooltip::hide(cx),
            }
        }
        // The code block's Copy, under it (`MdCode.tsx`'s tooltip).
        if copy_changed {
            match copy {
                Some(_) => {
                    let corner = e.position - point(px(hit.copy_at.0), px(hit.copy_at.1));
                    let b = Bounds::new(corner, size(px(super::COPY_SIZE), px(super::COPY_SIZE)));
                    tooltip::show_at("Copy", b, tooltip::Placement::Below, cx);
                }
                None if link.is_none() => tooltip::hide(cx),
                None => {}
            }
        }
        if let Some(why) = broken {
            tooltip::show_at(why, Bounds::new(e.position, size(px(1.), px(14.))), tooltip::Placement::Below, cx);
        }
        // The cursor is set as it paints: a new one needs a frame.
        if changed || self.state.borrow().cursor != was {
            cx.notify();
        }
    }

    pub(super) fn on_wheel(&mut self, e: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.modifiers.control {
            let (dy, lines) =
                (e.delta.pixel_delta(window.line_height()).y.as_f32(), matches!(e.delta, ScrollDelta::Lines(_)));
            let step = crate::settings::code_wheel_step(&mut self.zoom_travel, dy, lines);
            if step != 0 {
                cx.emit(MdEvent::Zoom(step));
            }
            cx.stop_propagation();
            return;
        }
        self.zoom_travel = 0.;
        let delta = e.delta.pixel_delta(window.line_height());
        let (dx, dy) = (delta.x, delta.y);
        let mut st = self.state.borrow_mut();
        if dx.as_f32() != 0.
            && let Some(block) = st.hit(e.position).hblock
        {
            let now = st.hscroll.get(&block.0).copied().unwrap_or(0.);
            st.hscroll.insert(block.0, (now - dx.as_f32()).clamp(0., block.1));
            drop(st);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if st.opts.pane {
            st.scroll_by(-dy.as_f32());
            drop(st);
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// Load image/video from <host>: its host allowed, and it loads. Whether the slot was asking.
    fn load_asked(&mut self, slot: u32, cx: &mut Context<Self>) -> bool {
        let st = self.state.borrow();
        let Some(s) = st.doc.as_ref().and_then(|d| d.slots.get(slot as usize)) else { return false };
        if !matches!(s.state, SlotState::Ask { .. }) {
            return false;
        }
        if let ImageSource::Remote { url, .. } | ImageSource::Forge { url } = &s.source {
            super::consent(url.clone());
        }
        drop(st);
        self.set_slot(slot, SlotState::Loading, cx);
        self.load_image(slot, true, cx);
        true
    }

    /// Tab and Shift+Tab, among what's focusable; Enter or Space on it.
    fn move_focus(&mut self, back: bool, cx: &mut Context<Self>) -> bool {
        let mut st = self.state.borrow_mut();
        let Some(d) = st.doc.as_ref() else { return false };
        // The stops as the slots stand now, each with the walk's place it comes from.
        let stops: Vec<(Focus, usize, usize)> = d
            .focusables
            .iter()
            .enumerate()
            .flat_map(|(i, &(f, offset))| {
                let here = match f {
                    Focus::Image(s) => d.slots.get(s as usize).map_or(Vec::new(), |slot| focus::slot_stops(s, slot)),
                    f => vec![f],
                };
                here.into_iter().map(move |f| (f, offset, i))
            })
            .collect();
        if stops.is_empty() {
            return false;
        }
        // The keyboard's stop; one gone (a picture loading since) goes on from its place.
        let at = st.focused.and_then(|f| stops.iter().position(|(x, _, _)| *x == f));
        let from = st.focused.and_then(|f| d.focusables.iter().position(|(x, _)| *x == focus::owner(f)));
        let next = match (at, from, back) {
            (Some(i), _, false) => Some(i + 1).filter(|n| *n < stops.len()),
            (Some(i), _, true) => i.checked_sub(1),
            (None, Some(b), false) => stops.iter().position(|s| s.2 > b),
            (None, Some(b), true) => stops.iter().rposition(|s| s.2 < b),
            (None, None, false) => Some(0),
            (None, None, true) => Some(stops.len() - 1),
        };
        let Some(next) = next else {
            st.focused = None;
            drop(st);
            cx.notify();
            return false;
        };
        let (f, offset, _) = stops[next];
        st.focused = Some(f);
        if let Some(d) = st.doc.as_ref()
            && let Some((_, y)) = MdState::y_of_offset(d, offset)
        {
            let (scroll, h, pad) = (st.scroll, st.view_h, st.pad_top());
            if y + pad < scroll || y + pad + 40. > scroll + h {
                st.scroll = (y + pad - h / 3.).clamp(0., st.max_scroll());
            }
        }
        drop(st);
        cx.notify();
        true
    }

    fn activate_focused(&mut self, modifiers: Modifiers, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let f = self.state.borrow().focused;
        match f {
            Some(Focus::Link(l)) => self.activate(l, modifiers, cx),
            Some(Focus::Image(s)) => {
                if !self.load_asked(s, cx) && !self.activate_video(s, cx) {
                    self.open_slot(s, modifiers, window, cx);
                }
            }
            Some(Focus::Browser(s)) => {
                if let Some(url) = self.slot_url(s) {
                    self.open_external(url, cx);
                }
            }
            Some(Focus::Advice(_, a)) => crate::media::install::run_advice(a, cx),
            Some(Focus::Summary(id)) => self.toggle_details(id, cx),
            Some(Focus::Copy(i)) => self.copy_code(i, cx),
            None => return false,
        }
        true
    }

    pub(super) fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let plain = !k.modifiers.control && !k.modifiers.alt && !k.modifiers.platform;
        match k.key.as_str() {
            "tab" if plain => {
                if self.move_focus(k.modifiers.shift, cx) {
                    cx.stop_propagation();
                }
            }
            "enter" | "space" if plain && !k.modifiers.shift => {
                // A link, as an `<a>`, opens on Enter only; images, summaries and buttons take Space too.
                let link = matches!(self.state.borrow().focused, Some(Focus::Link(_)));
                if (k.key == "enter" || !link) && self.activate_focused(k.modifiers, window, cx) {
                    cx.stop_propagation();
                }
            }
            "home" | "end" if plain && self.state.borrow().opts.pane => {
                let mut st = self.state.borrow_mut();
                st.scroll = if k.key == "home" { 0. } else { st.max_scroll() };
                drop(st);
                cx.stop_propagation();
                cx.notify();
            }
            _ => {}
        }
    }

    /// Ctrl+C (Cmd+C): the selection here, as a page's copy; the root's Copy knows only the file preview's and a diff's.
    pub(super) fn on_copy(&mut self, _: &crate::app::Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.state.borrow().selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Ctrl+A (Cmd+A): all of this view's text, which Linux's primary selection takes as a page's does.
    pub(super) fn on_select_all(&mut self, _: &crate::app::SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        let text = {
            let mut st = self.state.borrow_mut();
            st.select_all();
            st.selected_text()
        };
        if let Some(text) = text {
            crate::ui::write_primary(text, cx);
        }
        cx.notify();
    }

    pub(super) fn on_right(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let entity = cx.entity();
        let (hit, selected) = {
            let st = self.state.borrow();
            (st.hit(e.position), st.selected_text())
        };
        let mut rows = Vec::new();
        if let Some(l) = hit.link {
            rows = self.link_menu(l, &hit, cx);
        }
        if let Some(text) = selected {
            if !rows.is_empty() {
                rows.push(MenuRow::Separator);
            }
            rows.push(MenuRow::action("md.copySelection", "Copy", "copy", "Copy the selected text", move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            }));
        }
        let _ = entity;
        if !rows.is_empty() {
            menu::open_context(rows, e.position, window, cx);
            cx.stop_propagation();
        }
    }

    /// The `link` menu (`linkMenu.ts`).
    fn link_menu(&self, link: u32, hit: &Hit, cx: &mut Context<Self>) -> Vec<MenuRow> {
        let entity = cx.entity();
        let st = self.state.borrow();
        let Some(d) = st.doc.as_ref() else { return Vec::new() };
        let Some(target) = d.targets.get(link as usize).cloned() else { return Vec::new() };
        let src = d.built.links.get(link as usize);
        let old = matches!(src, Some(LinkSrc::Href { old_side: true, .. } | LinkSrc::Ref { old_side: true, .. }));
        let ctx = st.link_env_side(old).clone();
        let in_app = match &target {
            LinkTarget::Mr { .. } => true,
            LinkTarget::Commit { web_url, .. } => web_url.is_none(),
            LinkTarget::File { .. } => matches!(ctx, MdContext::File { .. }),
            _ => false,
        };
        let mut open = Vec::new();
        if in_app {
            let icon = match &target {
                LinkTarget::Commit { .. } => "git-commit-horizontal",
                LinkTarget::File { .. } => "file-text",
                _ => "git-pull-request",
            };
            let tip = link_tooltip(&st.opts.env, &ctx, &target).unwrap_or_else(|| "Open in GitVolt".into());
            let e = entity.clone();
            open.push(MenuRow::action("link.openInApp", "Open in GitVolt", icon, tip, move |_, cx| {
                e.update(cx, |v, cx| v.activate(link, Modifiers::default(), cx));
            }));
        }
        let url = browser_url_for(&st.opts.env, &ctx, &target);
        if let Some(u) = url.clone() {
            let e = entity.clone();
            let u2 = u.clone();
            open.push(MenuRow::action("link.openInBrowser", "Open in browser", "globe", u, move |_, cx| {
                let u = u2.clone();
                e.update(cx, |v, cx| v.open_external(u, cx));
            }));
        }
        let href = match src {
            Some(LinkSrc::Href { href, .. }) => href.trim().to_string(),
            _ => String::new(),
        };
        let link_text = url.or(Some(href).filter(|h| !h.is_empty()));
        let shown = hit.offset.map_or(String::new(), |at| link_text_at(d, link, at));
        let mut copy = Vec::new();
        if let Some(l) = link_text {
            let tip = format!("Copy {l}");
            copy.push(MenuRow::action("link.copyLink", "Copy link", "link-2", tip, move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(l.clone()));
                crate::ui::toast::show("Copied", cx);
            }));
        }
        let tip = format!("Copy “{shown}”");
        copy.push(MenuRow::action("link.copyText", "Copy text", "copy", tip, move |_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(shown.clone()));
            crate::ui::toast::show("Copied", cx);
        }));
        menu::grouped(vec![open, copy])
    }
}

/// A link's whole text: its items, around where it was pressed.
fn link_text_at(d: &Doc, link: u32, at: usize) -> String {
    fn walk(n: &BoxNode, link: u32, stream: &str, out: &mut String) {
        match &n.kind {
            BoxKind::Inline(ib) => {
                for it in &ib.items {
                    if let Item::Text { range, style } = it
                        && style.link == Some(link)
                    {
                        out.push_str(&stream[range.clone()]);
                    }
                }
            }
            BoxKind::Flow(k) => k.iter().for_each(|x| walk(x, link, stream, out)),
            BoxKind::Details { summary, body, .. } => {
                walk(summary, link, stream, out);
                body.iter().for_each(|x| walk(x, link, stream, out));
            }
            BoxKind::Table(t) => t.rows.iter().flat_map(|r| &r.cells).for_each(|c| walk(&c.content, link, stream, out)),
            BoxKind::Columns { cols, .. } => cols.iter().for_each(|x| walk(x, link, stream, out)),
            _ => {}
        }
    }
    let i = d.built.tops.partition_point(|t| t.start <= at).saturating_sub(1);
    let mut out = String::new();
    if let Some(t) = d.built.tops.get(i) {
        walk(t, link, &d.built.stream, &mut out);
    }
    out
}

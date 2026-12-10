//! The GPUI element `MdView` renders as: its layout request, prepaint and paint, and the state's teardown.

use super::paint::rq;
use super::{BAR, Drag, MdState, MdView, PaintCx, SlotState};
use crate::theme;
use crate::ui::scrollbar;
use gpui::prelude::*;
use gpui::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::Ordering;

/// The element: lays out in its prepaint, as tall as its content when it isn't a pane.
struct MdElement {
    view: Entity<MdView>,
    state: Rc<RefCell<MdState>>,
}

impl IntoElement for MdElement {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for MdElement {
    type RequestLayoutState = ();
    /// Where the pointer's over the text, for its cursor.
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let pane = self.state.borrow().opts.pane;
        self.state.borrow_mut().font = Some(window.text_style().font());
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        if pane {
            style.size.height = relative(1.).into();
            return (window.request_layout(style, [], cx), ());
        }
        let state = self.state.clone();
        let id = window.request_measured_layout(style, move |known, available, window, _| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(w) => w,
                _ => px(600.),
            });
            let mut st = state.borrow_mut();
            let b = Bounds::new(point(px(0.), px(0.)), size(width, px(0.)));
            st.ensure(b, window);
            size(width, px(st.content_h()))
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        #[cfg(test)]
        let started = std::time::Instant::now();
        let more = self.state.borrow_mut().ensure(bounds, window);
        #[cfg(test)]
        super::count_work(|w| w.ensure += started.elapsed());
        let (diagrams, reshrink) = {
            let mut st = self.state.borrow_mut();
            let ready = st.doc.as_ref().is_some_and(|d| d.width > 0.);
            (ready && std::mem::take(&mut st.mermaid_waits), ready && std::mem::take(&mut st.reshrink))
        };
        if diagrams {
            self.view.update(cx, |v, cx| v.draw_mermaid(0, cx));
        }
        if reshrink {
            self.view.update(cx, |v, cx| v.shrink_images(cx));
        }
        let want = !self.state.borrow().pending_load.is_empty();
        if want {
            self.view.update(cx, |v, cx| v.load_images(cx));
        }
        // A suggestion's header control goes where its block is laid out: once the layout moves one, render again.
        let moved = {
            let st = self.state.borrow();
            (st.doc.as_ref().is_some_and(|d| !d.built.suggestions.is_empty()) && st.suggestion_boxes() != st.heads_at)
                || st.video_boxes() != st.videos_at
        };
        if more || moved {
            // The rest's heights, a slice a frame, until they're known: it ends by itself.
            let view = self.view.clone();
            window.on_next_frame(move |_, cx| view.update(cx, |_, cx| cx.notify()));
        }
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        #[cfg(test)]
        let _timed = Timed(std::time::Instant::now());
        let st = self.state.borrow();
        let Some(d) = st.doc.as_ref() else { return };
        let (left, _) = st.column(bounds.size.width.as_f32());
        let origin_x = bounds.origin.x.as_f32() + left;
        let origin_y = bounds.origin.y.as_f32() + st.pad_top() - st.scroll;
        let mask =
            if st.opts.pane { bounds.intersect(&window.content_mask().bounds) } else { window.content_mask().bounds };
        let band = (mask.origin.y.as_f32() - 8., (mask.origin.y + mask.size.height).as_f32() + 8.);
        let pc = PaintCx {
            st: &st,
            d,
            band,
            origin: bounds.origin,
            selection: st.selection.map(|(a, b)| (a.min(b), a.max(b))).filter(|(a, b)| a != b),
            editor_fg: theme::editor().foreground,
        };
        let _ = pc.origin;
        window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
            if d.tops.is_empty() {
                return;
            }
            let first = MdState::top_at(d, band.0 - origin_y);
            for i in first..d.tops.len() {
                let y = origin_y + d.offsets[i];
                if y > band.1 {
                    break;
                }
                if let Some(laid) = d.tops[i].laid.as_ref() {
                    pc.paint_node(&d.built.tops[i], laid, origin_x, y, window, cx);
                }
            }
            if st.opts.pane && !st.opts.ruled && st.max_scroll() > 0. {
                let (h, total) = (st.view_h, st.max_scroll() + st.view_h);
                let thumb = (h * h / total.max(1.)).max(24.);
                let top = (h - thumb) * (st.scroll / st.max_scroll().max(1.));
                let x = (bounds.origin.x + bounds.size.width).as_f32() - BAR + 2.;
                let at = Bounds::new(point(px(x), bounds.origin.y + px(top + 2.)), size(px(BAR - 4.), px(thumb - 4.)));
                let colour =
                    scrollbar::thumb_colour(scrollbar::pointer_on(at, window), matches!(st.drag, Drag::Pane { .. }));
                rq(window, x, bounds.origin.y.as_f32() + top + 2., BAR - 4., thumb - 4., 3., colour);
            }
            // A drag's follows the pointer out of the text; it ends with a frame (`on_up`).
            if st.drag == Drag::None {
                crate::ui::cursor::over(window, st.cursor, hitbox);
            } else {
                crate::ui::cursor::held(window, st.cursor);
            }
        });
    }
}

/// Adds the paint's time when it ends, however it returns.
#[cfg(test)]
struct Timed(std::time::Instant);

#[cfg(test)]
impl Drop for Timed {
    fn drop(&mut self) {
        let took = self.0.elapsed();
        super::count_work(|w| w.paint += took);
    }
}

impl Render for MdView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A theme switch: the code's colours again, by the new editor theme.
        let stale = {
            let mut st = self.state.borrow_mut();
            let stale = st.theme_version != theme::version();
            st.theme_version = theme::version();
            stale
        };
        if stale {
            self.colour(cx);
            self.draw_mermaid(0, cx);
        }
        self.settle_videos(cx);
        let (pane, inset) = (self.state.borrow().opts.pane, self.state.borrow().opts.inset.is_some());
        div()
            .id("md-view")
            .key_context("Markdown")
            .track_focus(&self.focus)
            .relative()
            .w_full()
            .when(pane, |d| d.h_full().flex_1().min_h_0().min_w_0().overflow_hidden())
            .when(pane && !inset, |d| d.bg(theme::app_bg()))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right))
            .on_mouse_move(cx.listener(Self::on_move))
            // Moves reach `on_move` only over the view: leaving it (to something that doesn't repaint, as the MR
            // panel's header above a first-line link) would keep a link's hover and tooltip.
            .on_hover(cx.listener(|this, hovered: &bool, window, cx| {
                if !*hovered {
                    this.pointer_left(window, cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_up))
            .on_scroll(cx.listener(Self::on_wheel))
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_select_all))
            .child(MdElement { view: cx.entity(), state: self.state.clone() })
            .children(self.heads(window, cx))
            .children(self.videos(cx))
    }
}

impl MdView {
    /// Each suggestion's header control, at the end of its caption (`.md-suggestion > figcaption`'s 3 px 8 px padding,
    /// `.md-suggestion-apply`'s -2 px margins), where the last layout put the block; a press on it starts no selection.
    fn heads(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let at = self.state.borrow().suggestion_boxes();
        self.state.borrow_mut().heads_at = at.clone();
        let Some(f) = self.heads.clone() else { return Vec::new() };
        at.iter()
            .enumerate()
            .filter_map(|(i, b)| {
                let (x, y, w) = (*b)?;
                let el = f(i, window, cx)?;
                Some(
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px(y + 2.))
                        .w(px((w - 9.).max(0.)))
                        .flex()
                        .justify_end()
                        .child(div().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(el))
                        .into_any_element(),
                )
            })
            .collect()
    }
}

impl Drop for MdState {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(d) = self.doc.as_ref() {
            let mut retired = self.retired.borrow_mut();
            for s in &d.slots {
                match &s.state {
                    SlotState::Shown { image, thumb, .. } => {
                        retired.push(image.clone());
                        retired.extend(thumb.clone());
                    }
                    SlotState::Video { video, .. } => {
                        retired.extend(video.frame());
                        retired.extend(video.take_retired());
                    }
                    _ => {}
                }
            }
        }
    }
}

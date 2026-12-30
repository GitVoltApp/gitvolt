//! A form at what was clicked (web: `ui/FormPanel.tsx`): a dialog without a shade, under its control or in the place of
//! the menu it was chosen from. Its keys are a dialog's. A press outside closes it only while nothing's typed in it, and
//! never reaches what's under it; one on its control always closes it. One at a time.

use super::super::{Ui, place};
use super::{CloseModal, FocusNext, FocusPrev, close, close_top, step_focus};
use crate::theme;
use gpui::prelude::*;
use gpui::*;
use std::cell::Cell;
use std::rc::Rc;

/// The gap to the window's edges.
const EDGE: f32 = 8.;

/// Where a form's panel opens.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PanelAt {
    /// Under this control (a `ui::anchor` key), whether it was clicked or its command ran from the palette; not on screen,
    /// centred near the top, as the palette.
    Control(SharedString),
    /// Where the menu it was chosen from stood.
    Menu(Bounds<Pixels>),
    /// Asked from the keyboard, of nothing on screen: centred near the top.
    Top,
}

impl PanelAt {
    /// The place of the menu whose row is running.
    pub(crate) fn menu(cx: &App) -> Self {
        PanelAt::Menu(super::super::picker::in_menus_place(cx))
    }
}

#[derive(Clone)]
pub(crate) struct Panel {
    at: PanelAt,
    title: Rc<dyn Fn() -> SharedString>,
    typed: Rc<dyn Fn(&App) -> bool>,
    placed: Rc<Cell<Placed>>,
    /// The tab it opened over; set on its first frame.
    tab: Rc<Cell<Option<Option<u32>>>>,
}

#[derive(Clone, Copy, Default)]
struct Placed {
    /// What it hangs from, as last seen, once it's been drawn.
    anchor: Option<Option<place::Rect>>,
    /// The side it opened on: an error line that makes it taller doesn't flip it.
    above: Option<bool>,
    window: (f32, f32),
}

impl Panel {
    pub(super) fn new(
        at: PanelAt,
        title: impl Fn() -> SharedString + 'static,
        typed: impl Fn(&App) -> bool + 'static,
    ) -> Self {
        Self { at, title: Rc::new(title), typed: Rc::new(typed), placed: Rc::default(), tab: Rc::default() }
    }

    fn on_its_control(&self, at: Point<Pixels>, cx: &App) -> bool {
        matches!(&self.at, PanelAt::Control(key) if Ui::get(cx).anchor(key).is_some_and(|b| b.contains(&at)))
    }

    fn origin(&self, size: Size<Pixels>, window: Size<Pixels>, cx: &App) -> Point<Pixels> {
        let (vw, vh) = (window.width.as_f32(), window.height.as_f32());
        let mut p = self.placed.get();
        if p.window != (vw, vh) {
            (p.window, p.above) = ((vw, vh), None);
        }
        let anchor = match &self.at {
            PanelAt::Menu(b) => Some(place::Rect::of(*b)),
            PanelAt::Top => None,
            PanelAt::Control(key) => {
                let now = Ui::get(cx)
                    .anchor(key)
                    .map(place::Rect::of)
                    .filter(|r| r.left >= 0. && r.top >= 0. && r.right <= vw && r.bottom <= vh);
                match p.anchor {
                    None => now,
                    Some(None) => None,
                    Some(was) => now.or(was),
                }
            }
        };
        p.anchor = Some(anchor);
        let (x, y, above) = place::place_panel(anchor, size.width.as_f32(), size.height.as_f32(), vw, vh, p.above);
        p.above = Some(above);
        self.placed.set(p);
        point(px(x), px(y))
    }
}

/// Another tab came up under the open panel (a second launch's repository): it closes, as its form is the first one's.
pub(crate) fn watch_tab(active: Option<u32>, window: &mut Window, cx: &mut App) {
    let Some((id, tab)) =
        Ui::get(cx).modals.iter().find_map(|m| m.panel.as_ref().map(|p| (m.id.clone(), p.tab.clone())))
    else {
        return;
    };
    match tab.get() {
        None => tab.set(Some(active)),
        Some(was) if was != active => window.defer(cx, move |window, cx| close(&id, window, cx)),
        Some(_) => {}
    }
}

pub(super) fn element(
    id: SharedString,
    width: f32,
    panel: Panel,
    content: AnyElement,
    focus: FocusHandle,
    trap: FocusHandle,
    window: &Window,
) -> AnyElement {
    let named = |part: &str| ElementId::Name(SharedString::from(format!("{id}-{part}")));
    let (vw, vh) = (window.viewport_size().width.as_f32(), window.viewport_size().height.as_f32());
    let title = (panel.title)();
    let body = div()
        .id(named("dialog"))
        .role(Role::Dialog)
        .aria_label(title.clone())
        .track_focus(&trap)
        .occlude()
        .child(crate::ui::spin::cover())
        .flex()
        .flex_col()
        .w(px(width.min(vw - 2. * EDGE)))
        .max_h(px(vh - 2. * EDGE))
        .bg(theme::panel_bg1())
        .border_1()
        .border_color(theme::section_border())
        .rounded(px(8.))
        .shadow(super::super::shadow(theme::shadow_modal(), 10., 32.))
        .text_color(theme::text_normal())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .id(named("scroll"))
                .flex()
                .flex_col()
                .min_h_0()
                .overflow_y_scroll()
                .gap(px(10.))
                .px(px(14.))
                .py(px(12.))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text_selected())
                        .child(title),
                )
                .child(div().flex_none().child(content)),
        );
    let (next, prev) = (trap.clone(), trap);
    let (placing, shut) = (panel.clone(), id.clone());
    div()
        .id(named("backdrop"))
        .debug_selector(|| format!("{id}-backdrop"))
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .occlude()
        .child(crate::ui::spin::cover())
        .key_context("Modal")
        .track_focus(&focus)
        .on_action(|_: &CloseModal, window, cx| close_top(window, cx))
        .on_action(move |_: &FocusNext, window, cx| step_focus(&next, false, window, cx))
        .on_action(move |_: &FocusPrev, window, cx| step_focus(&prev, true, window, cx))
        .on_mouse_down(MouseButton::Left, move |e, window, cx| {
            // The keyboard stays in the field it's in.
            window.prevent_default();
            if !(panel.typed)(cx) || panel.on_its_control(e.position, cx) {
                close(&shut, window, cx);
            }
        })
        .child(place::placed(crate::ui::anchor("form-panel", body), move |size, viewport, cx| {
            placing.origin(size, viewport, cx)
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests;

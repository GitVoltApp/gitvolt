//! The one toast (`ui/Toast.tsx`, `toastStore.ts`): plain notices for 4 s at the bottom; a warning or
//! anything with links for 8 s at the top, below the toolbar; sticky until dismissed. Hovering pauses
//! its countdown.
//!
//! `toast::show("Copied", cx)`, or `toast::show_with("Couldn't", Options { error: true, detail, actions, .. }, cx)`.

use super::Ui;
use crate::theme;
use gpui::prelude::*;
use gpui::*;
use std::time::{Duration, Instant};

const TOAST: Duration = Duration::from_millis(4000);
const LONG_TOAST: Duration = Duration::from_millis(8000);
/// Below the title bar, tabs and toolbar, where a top toast sits.
const TOP: f32 = 30. + 34. + 44. + 8.;
/// What a flyout's title bar registers as (`.flyout-head`): a top toast keeps clear of it.
pub(crate) const FLYOUT_HEAD: &str = "flyout-head:";

#[derive(Clone)]
pub(crate) struct ToastAction {
    pub(crate) label: SharedString,
    pub(crate) run: super::Action,
}

#[derive(Clone, Default)]
pub(crate) struct Options {
    pub(crate) actions: Vec<ToastAction>,
    pub(crate) sticky: bool,
    pub(crate) warning: bool,
    pub(crate) error: bool,
    pub(crate) detail: Option<SharedString>,
}

/// The one duration policy: no caller passes a duration.
fn duration(o: &Options) -> Option<Duration> {
    if o.sticky {
        None
    } else if o.error || o.warning || !o.actions.is_empty() {
        Some(LONG_TOAST)
    } else {
        Some(TOAST)
    }
}

#[derive(Default)]
pub(crate) struct ToastState {
    message: Option<SharedString>,
    options: Options,
    generation: u64,
    left: Option<Duration>,
    started: Option<Instant>,
    held: bool,
}

pub(crate) fn show(message: impl Into<SharedString>, cx: &mut App) {
    show_with(message, Options::default(), cx);
}

/// A toast that says something failed.
pub(crate) fn show_error(message: impl Into<SharedString>, cx: &mut App) {
    show_with(message, Options { error: true, ..Default::default() }, cx);
}

pub(crate) fn show_with(message: impl Into<SharedString>, options: Options, cx: &mut App) {
    let left = duration(&options);
    let t = &mut Ui::get_mut(cx).toast;
    t.message = Some(message.into());
    t.options = options;
    t.held = false;
    run_timer(left, cx);
    cx.refresh_windows();
}

fn run_timer(left: Option<Duration>, cx: &mut App) {
    let t = &mut Ui::get_mut(cx).toast;
    t.generation += 1;
    t.left = left;
    t.started = Some(Instant::now());
    let Some(left) = left else { return };
    let generation = t.generation;
    let timer = cx.background_executor().timer(left);
    cx.spawn(async move |cx| {
        timer.await;
        cx.update(|cx| {
            if Ui::get(cx).toast.generation == generation {
                dismiss(cx);
            }
        });
    })
    .detach();
}

fn dismiss(cx: &mut App) {
    let t = &mut Ui::get_mut(cx).toast;
    t.generation += 1;
    t.left = None;
    if t.message.take().is_some() {
        t.options = Options::default();
        cx.refresh_windows();
    }
}

/// Esc on a sticky toast. Whether there was one.
pub(super) fn dismiss_sticky(cx: &mut App) -> bool {
    let t = &Ui::get(cx).toast;
    if t.message.is_some() && t.options.sticky {
        dismiss(cx);
        return true;
    }
    false
}

fn hold(hovered: bool, cx: &mut App) {
    let t = &mut Ui::get_mut(cx).toast;
    if t.left.is_none() || t.message.is_none() || t.held == hovered {
        return;
    }
    t.held = hovered;
    if hovered {
        t.generation += 1;
        let spent = t.started.map_or(Duration::ZERO, |s| s.elapsed());
        t.left = t.left.map(|l| l.saturating_sub(spent));
    } else {
        let left = t.left;
        run_timer(left, cx);
    }
}

/// The toast shown now, to say it again with more.
pub(crate) fn current(cx: &App) -> Option<(SharedString, Options)> {
    let t = &Ui::get(cx).toast;
    t.message.clone().map(|m| (m, t.options.clone()))
}

pub(crate) fn message(cx: &App) -> Option<SharedString> {
    Ui::get(cx).toast.message.clone()
}

/// Where a top toast spanning `left..right` goes clear of the flyout title bars it would cover: below the lowest, 8 px
/// apart; `TOP` when it covers none (`belowFlyoutHeads`).
fn below_flyout_heads(left: f32, right: f32, heads: &[Bounds<Pixels>]) -> f32 {
    heads
        .iter()
        .filter(|h| h.size.height > px(0.) && h.left().as_f32() < right && h.right().as_f32() > left)
        .map(|h| h.bottom().as_f32() + 8.)
        .fold(TOP, f32::max)
}

pub(super) fn element(window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let t = &Ui::get(cx).toast;
    let message = t.message.clone()?;
    let o = t.options.clone();
    let warning = o.warning;
    // Warnings and anything that invites input show at the top; plain notices at the bottom.
    let top = warning || !o.actions.is_empty();
    let has_detail = o.detail.is_some();
    let body = div()
        .id("toast")
        .occlude()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .max_w(px(720.))
        .px(px(12.))
        .py(px(6.))
        .rounded(px(4.))
        .bg(theme::panel_bg1())
        .border_1()
        .border_color(if warning { theme::orange() } else { theme::section_border() })
        .text_color(theme::text_selected())
        .on_hover(|hovered, _, cx| hold(*hovered, cx))
        .child(message)
        .children(o.actions.iter().enumerate().map(|(i, a)| {
            let run = a.run.clone();
            let key = format!("toast-action:{}", a.label);
            crate::ui::anchor(
                key,
                div()
                    .id(("toast-action", i))
                    .text_color(theme::link())
                    .cursor_pointer()
                    .hover(|d| d.underline())
                    .on_click(move |_, window, cx| {
                        dismiss(cx);
                        run(window, cx);
                    })
                    .child(a.label.clone()),
            )
        }))
        .when(o.sticky, |d| {
            d.child(
                div()
                    .id("toast-dismiss")
                    .flex()
                    .items_center()
                    .rounded(px(3.))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::hover_row()))
                    .on_click(|_, _, cx| dismiss(cx))
                    .child(crate::app::icon("x", 14., theme::text_secondary())),
            )
        })
        .when_some(o.detail, |d, text| {
            d.child(div().w_full().text_size(px(12.)).text_color(theme::text_secondary()).child(text))
        });
    if !top {
        let row = div().absolute().left_0().right_0().bottom(px(24.)).flex().justify_center().child(body);
        return Some(row.into_any_element());
    }
    // Centred, as the bottom one; its place known once it's measured, against the title bars as they're laid out. With a
    // detail line it's as wide as it may be: a box sized to its content measured its wrapped rows as one, and the
    // detail and the actions after a wrap drew past its bottom.
    let widest = px(720f32.min(window.viewport_size().width.as_f32()));
    let body = if has_detail { body.w(widest) } else { body.max_w(widest) };
    let placed = super::place::placed(body, |size, viewport, cx| {
        let (w, vw) = (size.width.as_f32(), viewport.width.as_f32());
        let left = ((vw - w) / 2.).max(0.);
        let heads: Vec<Bounds<Pixels>> =
            Ui::get(cx).anchors_starting(&[FLYOUT_HEAD]).into_iter().map(|(_, b)| b).collect();
        point(px(left), px(below_flyout_heads(left, left + w, &heads)))
    });
    Some(div().absolute().top_0().left_0().size_full().child(placed).into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn the_duration_follows_what_it_says() {
        assert_eq!(duration(&Options::default()), Some(TOAST));
        assert_eq!(duration(&Options { error: true, ..Options::default() }), Some(LONG_TOAST));
        assert_eq!(duration(&Options { warning: true, ..Options::default() }), Some(LONG_TOAST));
        assert_eq!(duration(&Options { sticky: true, ..Options::default() }), None);
    }

    #[test]
    fn a_top_toast_goes_below_a_flyout_title_bar_it_would_cover() {
        let head = Bounds::new(point(px(240.), px(78.)), size(px(560.), px(40.)));
        assert_eq!(below_flyout_heads(550., 850., &[head]), 126.);
        // Clear of it sideways (a narrow flyout): it stays where it was.
        let narrow = Bounds::new(point(px(240.), px(78.)), size(px(200.), px(40.)));
        assert_eq!(below_flyout_heads(550., 850., &[narrow]), TOP);
        assert_eq!(below_flyout_heads(550., 850., &[]), TOP);
    }

    #[gpui::test]
    fn it_goes_when_its_time_is_up(cx: &mut TestAppContext) {
        cx.update(super::super::init);
        cx.update(|cx| show("Copied", cx));
        assert!(cx.update(|cx| message(cx)).is_some());
        cx.executor().advance_clock(TOAST + Duration::from_millis(1));
        cx.run_until_parked();
        assert!(cx.update(|cx| message(cx)).is_none());
    }
}

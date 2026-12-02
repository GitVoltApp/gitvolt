//! The window's own chrome: `ui/src/chrome/` (`TitleBar.tsx`, `dragRegion.ts`, `windowChrome.ts`) and the app's `chrome.rs`. Settings ›
//! Appearance › Title bar is read when the window is built, so what's drawn is [`WindowChrome`], and a change waits for a restart
//! ([`GitVolt::restart_app`]). On top of `GitVolt::settings`' two switches: System wins over Combined, and an X11 session has System.

use crate::app::{GitVolt, TITLE_H, icon};
use crate::theme;
use crate::ui::popover::{self, Choice, ChoiceRequest};
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};

/// `dragRegion.ts`'s `DRAG_THRESHOLD`: a click stays a click, and a double click's second press doesn't start a move.
const DRAG_THRESHOLD: f32 = 4.;

/// What the window was built with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WindowChrome {
    /// GitVolt draws the title bar, not the system.
    pub(crate) custom: bool,
    /// Combined: no title bar row, the tab bar is the title bar. Only with `custom`.
    pub(crate) compact: bool,
    /// The system's frame whatever the setting says: an X11 session.
    pub(crate) system_only: bool,
}

impl Default for WindowChrome {
    fn default() -> Self {
        Self { custom: true, compact: false, system_only: false }
    }
}

impl WindowChrome {
    /// `custom_frame_on`, `with_compact` and `system_only` in the app's `chrome.rs`. On Linux, a Wayland session is `WAYLAND_DISPLAY`, or
    /// what the session says it is: this build may run through Xwayland inside one, where `WAYLAND_DISPLAY` is off so that GPUI takes X11.
    pub(crate) fn at_start(
        system_title_bar: bool,
        compact_title_bar: bool,
        wayland_display: Option<&str>,
        session_type: Option<&str>,
    ) -> Self {
        let own = !cfg!(target_os = "linux")
            || wayland_display.is_some_and(|d| !d.is_empty())
            || session_type == Some("wayland");
        let custom = own && !system_title_bar;
        Self { custom, compact: custom && compact_title_bar, system_only: !own }
    }

    /// The choice the window was built with (web: `runningChoice`).
    pub(crate) fn choice(self) -> &'static str {
        if !self.custom {
            "system"
        } else if self.compact {
            "combined"
        } else {
            "separate"
        }
    }

    /// The title bar row's height.
    pub(crate) fn title_h(self) -> f32 {
        if self.custom && !self.compact { TITLE_H } else { 0. }
    }

    /// `.tab-bar-btn`'s width: a little narrower where the tab bar is the title bar.
    pub(crate) fn bar_button_w(self) -> f32 {
        if self.compact { 28. } else { 34. }
    }

    /// `.tab`'s minimum width, its padding and border on top of the CSS's.
    pub(crate) fn tab_min_w(self) -> f32 {
        if self.compact { 91. } else { 109. }
    }

    /// The space before ☰: gone in full screen and, but on macOS (its traffic lights are on the left), maximized, since nothing's on the
    /// left here and the screen's top edge moves the window then.
    pub(crate) fn lead_space(self, maximized: bool, fullscreen: bool) -> bool {
        self.compact && !fullscreen && (cfg!(target_os = "macos") || !maximized)
    }
}

/// The width of macOS' traffic lights' slot at the start of GitVolt's own title bar, which moves the window as a title bar does (web:
/// `.title-bar-lights`).
const LIGHTS_W: f32 = 78.;

/// The system's title bar. Linux: none, the frame being the window manager's or GitVolt's (`window_decorations`). Windows: hidden under
/// GitVolt's own, kept for System. macOS: the frame stays (resizable, its traffic lights), the title bar see-through over GitVolt's own,
/// the lights centred in its row (`traffic_lights` in the app's `chrome.rs`).
pub(crate) fn titlebar(chrome: WindowChrome) -> Option<TitlebarOptions> {
    if cfg!(any(target_os = "linux", target_os = "freebsd")) {
        return None;
    }
    let row = if chrome.compact { crate::app::TAB_H } else { TITLE_H };
    Some(TitlebarOptions {
        title: Some(crate::APP_NAME.into()),
        appears_transparent: chrome.custom,
        traffic_light_position: (cfg!(target_os = "macos") && chrome.custom)
            .then(|| point(px(12.), px((row - 14.) / 2.))),
    })
}

/// macOS' traffic lights' slot, in GitVolt's own title bar (or the tab bar in Combined); none in full screen, which hides them.
pub(crate) fn lights_slot(
    id: &'static str,
    chrome: WindowChrome,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> Option<Stateful<Div>> {
    (cfg!(target_os = "macos") && chrome.custom && !window.is_fullscreen())
        .then(|| drag_space(div().id(id), cx).flex_none().w(px(LIGHTS_W)).h_full())
}

/// The choice the two stored switches make, System winning (web: `titleBarChoice`).
pub(crate) fn stored_choice(settings: &Value) -> &'static str {
    if settings["systemTitleBar"] == true {
        "system"
    } else if settings["compactTitleBar"] == true {
        "combined"
    } else {
        "separate"
    }
}

/// `TitleBarControl`'s `restartShown`: the choice isn't what the window was built with.
pub(crate) fn restart_shown(chrome: WindowChrome, settings: &Value) -> bool {
    !chrome.system_only && stored_choice(settings) != chrome.choice()
}

/// A press that may become a window move, on the title bar's empty space or a button that also moves the window (`beginWindowDrag`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WindowPress {
    at: (f32, f32),
    /// Still down, and not moved far enough yet.
    waiting: bool,
    /// It moved the window: its click doesn't run. Cleared by the next press: the window manager may keep this one's release.
    dragged: bool,
}

impl WindowPress {
    pub(crate) fn new(at: Point<Pixels>) -> Self {
        Self { at: (at.x.as_f32(), at.y.as_f32()), waiting: true, dragged: false }
    }

    /// The pointer moved with the button down: whether the window moves now.
    fn moved(&mut self, to: Point<Pixels>) -> bool {
        if !self.waiting || (to.x.as_f32() - self.at.0).hypot(to.y.as_f32() - self.at.1) < DRAG_THRESHOLD {
            return false;
        }
        self.waiting = false;
        self.dragged = true;
        true
    }
}

impl GitVolt {
    /// A left press on what can move the window, under GitVolt's own title bar only.
    pub(crate) fn window_press(&mut self, e: &MouseDownEvent) {
        self.window_press = self.chrome.custom.then(|| WindowPress::new(e.position));
    }

    /// Whether this click is the end of a window move, or a click to run (web: `guardClick`).
    pub(crate) fn press_moved_window(&mut self) -> bool {
        self.window_press.take().is_some_and(|p| p.dragged)
    }

    /// Any move of the pointer, wherever it is: the press's button may be up by now, and it may have left what it pressed.
    pub(crate) fn window_press_moved(&mut self, e: &MouseMoveEvent, window: &mut Window) {
        let Some(press) = self.window_press.as_mut() else { return };
        if e.pressed_button != Some(MouseButton::Left) {
            press.waiting = false;
        } else if press.moved(e.position) {
            // A window manager doesn't move a full screen window: out of it first, so the title bar is never stuck.
            if leaves_fullscreen(window.is_fullscreen()) {
                window.toggle_fullscreen();
            }
            window.start_window_move();
        }
    }

    /// Unsaved edits or an unsaved merge, in any tab (`anyDirty`).
    pub(crate) fn any_unsaved(&self) -> bool {
        self.tabs.iter().any(|t| t.diff.as_ref().is_some_and(|d| d.editing_dirty()) || t.merge_dirty())
    }

    /// Before GitVolt goes, unsaved edits ask, under `anchor` if it was asked from a control; `go` runs if nothing's
    /// unsaved or they're to be discarded. Nothing's taken back here: what's left unsaved goes with the process (web: `confirmDiscardUnsaved`).
    pub(crate) fn confirm_discard_unsaved(
        &mut self,
        anchor: Option<&'static str>,
        go: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if !self.any_unsaved() {
            return go(self, cx);
        }
        let this = cx.weak_entity();
        let req = ChoiceRequest {
            title: "Discard unsaved changes?".into(),
            body: None,
            note: None,
            choices: vec![Choice {
                id: "discard".into(),
                label: "Discard edits".into(),
                danger: true,
                ..Default::default()
            }],
        };
        self.with_window(cx, move |window, cx| {
            let bounds = anchor.and_then(|k| crate::ui::Ui::get(cx).anchor(k));
            popover::ask_choice(
                req,
                bounds,
                move |pick, _, cx| {
                    if pick.as_deref() == Some("discard") {
                        this.update(cx, |v, cx| go(v, cx)).ok();
                    }
                },
                window,
                cx,
            );
        });
    }

    /// Restart GitVolt (Settings › Appearance › Title bar, the update dialog): unsaved edits ask first, the settings, tabs and drafts are saved
    /// before this process goes. The core starts the new process once this one has gone; `req` says which of its two ways.
    pub(crate) fn restart_app(&mut self, req: fn() -> Request, anchor: &'static str, cx: &mut Context<Self>) {
        self.confirm_discard_unsaved(Some(anchor), move |v, cx| v.restart_now(req, cx), cx);
    }

    pub(crate) fn restart_now(&mut self, req: fn() -> Request, cx: &mut Context<Self>) {
        self.flush_drafts();
        self.save_layout();
        self.save_tabs(cx);
        let (settings, profile) = (
            crate::write::call("saveSettings", json!({ "settings": self.settings })),
            crate::write::call("saveProfile", json!({ "profile": self.profile })),
        );
        if cfg!(test) {
            let restart = json!({ "method": if matches!(req(), Request::UpdateRestart) { "updateRestart" } else { "relaunchApp" } });
            self.sent.borrow_mut().extend([settings, profile, restart]);
            return;
        }
        let api = self.api.clone();
        let job = self.rt.spawn(async move {
            // In order, so what the next process reads is here before this one goes.
            for body in [settings, profile] {
                api.dispatch(crate::write::request_of(body)?).await?;
            }
            api.dispatch(req()).await
        });
        cx.spawn(async move |_, cx| {
            let answer = job.await;
            cx.update(|cx| match answer {
                // The core's started what waits for this process to end.
                Ok(Ok(_)) => cx.quit(),
                Ok(Err(e)) => crate::ui::toast::show(e.message, cx),
                Err(e) => crate::ui::toast::show(e.to_string(), cx),
            })
        })
        .detach();
    }
}

/// Maximise or restore, except that a full screen window leaves full screen instead, since a window
/// manager won't maximise, restore or move one (web: `toggleMaximizeOf`).
pub(crate) fn toggle_maximize(window: &mut Window) {
    if leaves_fullscreen(window.is_fullscreen()) {
        window.toggle_fullscreen();
    } else {
        window.zoom_window();
    }
}

/// Not on macOS, whose full screen has its own way out.
fn leaves_fullscreen(fullscreen: bool) -> bool {
    fullscreen && !cfg!(target_os = "macos")
}

/// `WHOLE_MONITOR_FILL`: of a monitor's width and height, the most a window GitVolt sizes itself takes when it would
/// otherwise cover all of it.
const WHOLE_MONITOR_FILL: f32 = 0.9;

/// `fit_size`: `size` no larger than the monitor's work area, and never all of the monitor (`covers_monitor`): then
/// 90 % of it. mutter takes an undecorated X11 window that asks for exactly a monitor's rect for an old app going full
/// screen; and a size saved while the window filled a monitor with no panel would otherwise come back as all of it.
pub(crate) fn fit_size(size: Size<Pixels>, monitor: Size<Pixels>, work: Size<Pixels>) -> Size<Pixels> {
    if monitor.width <= px(0.) || monitor.height <= px(0.) {
        return size;
    }
    let fitted = Size { width: size.width.min(work.width), height: size.height.min(work.height) };
    const EPS: f32 = 0.5;
    if fitted.width.as_f32() < monitor.width.as_f32() - EPS || fitted.height.as_f32() < monitor.height.as_f32() - EPS {
        return fitted;
    }
    Size {
        width: px((monitor.width.as_f32() * WHOLE_MONITOR_FILL).floor()),
        height: px((monitor.height.as_f32() * WHOLE_MONITOR_FILL).floor()),
    }
}

/// `MIN_VISIBLE`: less of the window than this on screen (of its area, over all work areas) and it's centred instead.
const MIN_VISIBLE: f32 = 0.5;

/// Where the window opens, as the web's `placement` has it: at its saved place while at least half of it is on the work
/// areas present now; `None` (centred) without a saved place, or where the window can't place itself. That is Wayland:
/// xdg-shell gives a window no say in where it goes. The web app runs through Xwayland (its CEF forces `GDK_BACKEND=x11`),
/// so there it comes back where it was; this build runs on Wayland itself, and only the size comes back.
pub(crate) fn saved_origin(
    x: Option<f64>,
    y: Option<f64>,
    size: Size<Pixels>,
    work_areas: &[Bounds<Pixels>],
    can_place: bool,
) -> Option<Point<Pixels>> {
    let (x, y) = (x?, y?);
    if !can_place || !x.is_finite() || !y.is_finite() {
        return None;
    }
    let rect = Bounds::new(point(px(x as f32), px(y as f32)), size);
    let area = |b: &Bounds<Pixels>| b.size.width.as_f32().max(0.) * b.size.height.as_f32().max(0.);
    let shown: f32 = work_areas.iter().map(|w| area(&w.intersect(&rect))).sum();
    (area(&rect) > 0. && shown >= area(&rect) * MIN_VISIBLE).then_some(rect.origin)
}

thread_local! {
    /// The next window opens at a place of its own (`saved_origin`), which an X11 window manager must keep.
    static HOLD_PLACE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn hold_place(on: bool) {
    HOLD_PLACE.set(on);
}

/// Before an X11 window is first shown: what it was created at is the user's own place (ICCCM's `USPosition`), its own
/// top-left rather than its frame's (static gravity), so a window manager doesn't put it where it likes (mutter, under
/// Xwayland too, places a window that says nothing). Neither GPUI nor X11 says it unless asked; elsewhere nothing to do.
#[cfg(target_os = "linux")]
pub(crate) fn hold_x11_position(window: &dyn raw_window_handle::HasWindowHandle) {
    use raw_window_handle::RawWindowHandle;
    use x11rb::connection::Connection;
    use x11rb::properties::{WmSizeHints, WmSizeHintsSpecification};
    use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt, Gravity};
    if !HOLD_PLACE.take() {
        return;
    }
    let id = match window.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Xcb(h)) => h.window.get(),
        Ok(RawWindowHandle::Xlib(h)) => h.window as u32,
        _ => return,
    };
    let held = (|| -> Option<()> {
        let (conn, _) = x11rb::connect(None).ok()?;
        let at = conn.get_geometry(id).ok()?.reply().ok()?;
        // GPUI creates an X11 window 2 device pixels right of where it's asked (its fix for a window at the default
        // place): without this, each launch would put it 2 px further right.
        let x = i32::from(at.x) - 2;
        conn.configure_window(id, &ConfigureWindowAux::new().x(x)).ok()?;
        let mut hints = WmSizeHints::get_normal_hints(&conn, id).ok()?.reply().ok().flatten().unwrap_or_default();
        hints.position = Some((WmSizeHintsSpecification::UserSpecified, x, at.y.into()));
        hints.win_gravity = Some(Gravity::STATIC);
        hints.set_normal_hints(&conn, id).ok()?;
        conn.flush().ok()
    })();
    if held.is_none() {
        eprintln!("Couldn't keep the window's place on X11: it opens where the window manager puts it");
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn hold_x11_position(_: &dyn raw_window_handle::HasWindowHandle) {
    HOLD_PLACE.set(false);
}

/// `titleBarMouse`, on an empty space: dragged, it moves the window; a double click does what a title bar's does, a right click shows the window menu.
/// Windows has no call to start a move: there the space is the window's caption, and the system does all three. It has
/// nothing that takes a click: a press on it would be the caption's too.
pub(crate) fn drag_space(el: Stateful<Div>, cx: &mut Context<GitVolt>) -> Stateful<Div> {
    el.window_control_area(WindowControlArea::Drag)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, e: &MouseDownEvent, window, _| {
                if e.click_count == 2 {
                    this.window_press = None;
                    toggle_maximize(window);
                } else {
                    this.window_press(e);
                }
            }),
        )
        .on_mouse_down(MouseButton::Right, |e, window, _| window.show_window_menu(e.position))
}

/// A tab bar's or a window's button that also moves the window: a press that moves first moves it, a press and release in place runs `run` (web: `useDragOrClick`).
pub(crate) fn drag_or_click(
    el: Stateful<Div>,
    run: impl Fn(&mut GitVolt, &mut Window, &mut Context<GitVolt>) + 'static,
    cx: &mut Context<GitVolt>,
) -> Stateful<Div> {
    el.on_mouse_down(
        MouseButton::Left,
        cx.listener(|this, e: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            this.window_press(e);
        }),
    )
    .on_click(cx.listener(move |this, _, window, cx| {
        if !this.press_moved_window() {
            run(this, window, cx);
        }
    }))
}

fn wm_button(id: &'static str, name: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(id)
        .group(id)
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .size(px(24.))
        .rounded_full()
        .bg(theme::control_bg())
        .hover(|d| d.bg(theme::control_hover_bg()))
        .child(icon(name, 10., theme::text_normal()).group_hover(id, |d| d.text_color(theme::text_selected())))
}

/// Minimise, maximise and close, in the title bar or the tab bar; none on macOS, whose traffic lights they are (web: `WindowButtons`).
pub(crate) fn window_buttons(window: &Window, cx: &mut Context<GitVolt>) -> Option<impl IntoElement + use<>> {
    if cfg!(target_os = "macos") {
        return None;
    }
    let buttons = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .px(px(6.))
        .child(crate::ui::anchor(
            "win-minimize",
            drag_or_click(wm_button("minimize", "wm-minimize"), |_, window, _| window.minimize_window(), cx),
        ))
        .child(crate::ui::anchor(
            "win-maximize",
            drag_or_click(
                wm_button("maximize", if window.is_maximized() { "wm-restore" } else { "wm-maximize" }),
                |_, window, _| toggle_maximize(window),
                cx,
            ),
        ))
        .child(crate::ui::anchor(
            "win-close",
            drag_or_click(wm_button("close", "wm-close"), |this, _, cx| this.close_window(cx), cx),
        ));
    Some(buttons)
}

/// `TitleBar`'s row, under Separate.
pub(crate) fn title_bar(this: &GitVolt, window: &Window, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
    let name = this
        .tabs
        .get(this.active)
        .map(|t| format!("{} — {}", crate::APP_NAME, t.name))
        .unwrap_or_else(|| crate::APP_NAME.into());
    div()
        .id("title-bar")
        .flex()
        .flex_none()
        .h(px(TITLE_H))
        .bg(theme::tab_bar_bg())
        .text_color(theme::text_secondary())
        .children(lights_slot("title-bar-lights", this.chrome, window, cx))
        .child(crate::app::hamburger(34., cx))
        .child(
            drag_space(div().id("title-bar-drag"), cx)
                .flex()
                .flex_1()
                .h_full()
                .min_w_0()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .child(name),
        )
        .children(window_buttons(window, cx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    // Web: crates/gitvolt-app/src/window_state.rs, a_window_never_comes_back_as_all_of_a_monitor_with_no_panel.
    #[test]
    fn a_window_never_opens_as_all_of_a_monitor() {
        let sz = |w: f32, h: f32| size(px(w), px(h));
        let bare = sz(1280., 800.);
        assert_eq!(
            fit_size(sz(1280., 800.), bare, bare),
            sz(1152., 720.),
            "all of a monitor with no panel: 90 % of it"
        );
        assert_eq!(fit_size(sz(1500., 900.), bare, bare), sz(1152., 720.), "bigger than it: the same");
        assert_eq!(
            fit_size(sz(1280., 799.), bare, bare),
            sz(1280., 799.),
            "anything that leaves some of it out is kept"
        );
        assert_eq!(
            fit_size(sz(1920., 1200.), sz(1920., 1200.), sz(1920., 1168.)),
            sz(1920., 1168.),
            "all of a work area a panel makes smaller"
        );
        assert_eq!(fit_size(sz(1600., 900.), sz(0., 0.), sz(0., 0.)), sz(1600., 900.), "no monitor known: as saved");
    }

    #[test]
    fn a_window_comes_back_where_it_was_while_it_is_mostly_on_screen() {
        let size = size(px(1000.), px(600.));
        let screens = [
            Bounds::new(point(px(0.), px(32.)), size_of(1920., 1048.)),
            Bounds::new(point(px(1920.), px(0.)), size_of(2560., 1440.)),
        ];
        assert_eq!(
            saved_origin(Some(2100.), Some(120.), size, &screens, true),
            Some(point(px(2100.), px(120.))),
            "on the second monitor"
        );
        assert_eq!(
            saved_origin(Some(1500.), Some(100.), size, &screens, true),
            Some(point(px(1500.), px(100.))),
            "across both"
        );
        assert_eq!(
            saved_origin(Some(4200.), Some(100.), size, &screens, true),
            None,
            "mostly off every screen: centred"
        );
        assert_eq!(
            saved_origin(Some(100.), Some(100.), size, &screens[..1], false),
            None,
            "Wayland: the compositor places it"
        );
        assert_eq!(saved_origin(None, None, size, &screens, true), None, "never saved");
    }

    fn size_of(w: f32, h: f32) -> Size<Pixels> {
        size(px(w), px(h))
    }

    #[test]
    fn a_full_screen_window_leaves_full_screen_where_it_would_maximise() {
        assert_eq!(leaves_fullscreen(true), !cfg!(target_os = "macos"));
        assert!(!leaves_fullscreen(false));
    }

    fn on_wayland(system: bool, compact: bool) -> WindowChrome {
        WindowChrome::at_start(system, compact, Some("wayland-1"), None)
    }

    #[test]
    fn the_two_switches_are_one_choice_system_winning() {
        assert_eq!(stored_choice(&json!({ "systemTitleBar": false, "compactTitleBar": false })), "separate");
        assert_eq!(stored_choice(&json!({ "systemTitleBar": false, "compactTitleBar": true })), "combined");
        assert_eq!(stored_choice(&json!({ "systemTitleBar": true, "compactTitleBar": false })), "system");
        assert_eq!(stored_choice(&json!({ "systemTitleBar": true, "compactTitleBar": true })), "system");
        assert_eq!(on_wayland(false, false).choice(), "separate");
        assert_eq!(on_wayland(false, true).choice(), "combined");
        assert_eq!(on_wayland(true, true).choice(), "system");
        assert!(!on_wayland(true, true).compact, "there's no row of the system's to fold away");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn an_x11_session_has_the_system_title_bar_whatever_the_setting() {
        for session in [None, Some("x11"), Some("tty")] {
            let c = WindowChrome::at_start(false, true, None, session);
            assert_eq!((c.custom, c.compact, c.system_only), (false, false, true), "{session:?}");
            assert_eq!(WindowChrome::at_start(false, true, Some(""), session), c, "an empty WAYLAND_DISPLAY isn't one");
        }
        // This build through Xwayland in a Wayland session: GPUI wants WAYLAND_DISPLAY off to take X11.
        let c = WindowChrome::at_start(false, true, None, Some("wayland"));
        assert_eq!((c.custom, c.compact, c.system_only), (true, true, false));
        assert!(!WindowChrome::at_start(true, false, None, Some("wayland")).custom);
    }

    #[test]
    fn restart_is_offered_once_the_choice_isnt_what_the_window_was_built_with() {
        let separate = on_wayland(false, false);
        assert!(!restart_shown(separate, &json!({})));
        assert!(restart_shown(separate, &json!({ "compactTitleBar": true })));
        assert!(restart_shown(separate, &json!({ "systemTitleBar": true })));
        let combined = on_wayland(false, true);
        assert!(!restart_shown(combined, &json!({ "compactTitleBar": true })));
        assert!(restart_shown(combined, &json!({})), "back to Separate needs one too");
        let x11 = WindowChrome { custom: false, compact: false, system_only: true };
        assert!(!restart_shown(x11, &json!({ "compactTitleBar": true })), "nothing can change there");
    }

    #[test]
    fn combined_has_no_title_bar_row_and_a_tighter_tab_bar() {
        let (separate, combined, system) = (on_wayland(false, false), on_wayland(false, true), on_wayland(true, false));
        assert_eq!((separate.title_h(), combined.title_h(), system.title_h()), (30., 0., 0.));
        assert_eq!((separate.bar_button_w(), combined.bar_button_w(), system.bar_button_w()), (34., 28., 34.));
        assert_eq!((separate.tab_min_w(), combined.tab_min_w()), (109., 91.));
        assert!(combined.lead_space(false, false));
        assert_eq!(
            combined.lead_space(true, false),
            cfg!(target_os = "macos"),
            "maximized: the screen's top edge moves it, but for macOS' lights"
        );
        assert!(!combined.lead_space(false, true));
        assert!(!separate.lead_space(false, false));
    }

    #[gpui::test]
    fn restart_saves_the_settings_and_tabs_before_it_goes(cx: &mut TestAppContext) {
        let (handle, mut vcx, _rt) = crate::app::tests::with_rows(cx, 3);
        handle
            .update(&mut vcx, |v, _, cx| {
                v.settings = json!({ "compactTitleBar": true });
                v.profile = json!({ "id": "default", "tabs": [] });
                v.restart_app(|| Request::RelaunchApp, "setting:titleBarRestart", cx);
                let sent = v.sent.borrow();
                let methods: Vec<&str> = sent.iter().filter_map(|b| b["method"].as_str()).collect();
                assert_eq!(methods.last(), Some(&"relaunchApp"), "{methods:?}");
                let settings = methods.iter().rposition(|m| *m == "saveSettings").unwrap();
                let profile = methods.iter().rposition(|m| *m == "saveProfile").unwrap();
                assert!(settings < methods.len() - 1 && profile < methods.len() - 1);
                assert!(!crate::ui::Ui::get(cx).popover.is_some(), "nothing unsaved: no question");
            })
            .unwrap();
    }

    #[test]
    fn a_press_moves_the_window_only_past_the_threshold_and_only_once() {
        let mut p = WindowPress::new(point(px(100.), px(10.)));
        assert!(!p.moved(point(px(102.), px(11.))));
        assert!(!p.dragged);
        assert!(p.moved(point(px(104.), px(10.))));
        assert!(p.dragged);
        assert!(!p.moved(point(px(200.), px(10.))), "the window manager has it now");
        assert!(p.dragged);
    }
}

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

/// The system's title bar. Linux: only the window's title, GitVolt as 1.x's (its page's title stayed in its own title
/// bar), for task bars and the window manager's frame, the frame being its or GitVolt's
/// (`window_decorations`). Windows: hidden under GitVolt's own, kept for System. macOS: the frame stays
/// (resizable, its traffic lights), the title bar see-through over GitVolt's own, the lights centred in its row
/// (`traffic_lights` in the app's `chrome.rs`).
pub(crate) fn titlebar(chrome: WindowChrome) -> Option<TitlebarOptions> {
    let row = if chrome.compact { crate::app::TAB_H } else { TITLE_H };
    Some(TitlebarOptions {
        title: Some(crate::APP_NAME.into()),
        appears_transparent: chrome.custom && !cfg!(any(target_os = "linux", target_os = "freebsd")),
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
            start_move(window);
        }
    }

    /// Unsaved edits or an unsaved merge, in any tab (`anyDirty`).
    pub(crate) fn any_unsaved(&self) -> bool {
        self.tabs.iter().any(crate::app::Tab::unsaved)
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

    /// File › Quit, and ⌘Q on macOS: unsaved edits ask first; the settings, tabs and drafts are saved before it goes.
    pub(crate) fn quit_app(&mut self, cx: &mut Context<Self>) {
        self.confirm_discard_unsaved(None, |v, cx| v.save_and_quit(None, cx), cx);
    }

    pub(crate) fn restart_now(&mut self, req: fn() -> Request, cx: &mut Context<Self>) {
        self.save_and_quit(Some(req), cx);
    }

    /// A Windows installer started (`InstallOutcome::Quitting`) and waits for GitVolt's files: the settings, tabs and drafts are
    /// saved, and GitVolt quits. The installer starts the new version.
    pub(crate) fn quit_for_installer(&mut self, cx: &mut Context<Self>) {
        self.save_and_quit(None, cx);
    }

    /// Saves what the next process reads, then sends `req` (which starts it once this one has gone), and quits on its answer.
    fn save_and_quit(&mut self, req: Option<fn() -> Request>, cx: &mut Context<Self>) {
        self.flush_drafts();
        self.save_layout();
        self.save_tabs(cx);
        let (settings, profile) = (
            crate::write::call("saveSettings", json!({ "settings": self.settings })),
            crate::write::call("saveProfile", json!({ "profile": self.profile })),
        );
        if cfg!(test) {
            let method = match req.map(|r| r()) {
                Some(Request::UpdateRestart) => "updateRestart",
                Some(_) => "relaunchApp",
                None => "quit",
            };
            self.sent.borrow_mut().extend([settings, profile, json!({ "method": method })]);
            return;
        }
        // The update's restart failing is the update dialog's to say.
        let updating = matches!(req.map(|r| r()), Some(Request::UpdateRestart));
        let api = self.api.clone();
        let job = self.rt.spawn(async move {
            // In order, so what the next process reads is here before this one goes.
            for body in [settings, profile] {
                api.dispatch(crate::write::request_of(body)?).await?;
            }
            match req {
                Some(req) => api.dispatch(req()).await.map(|_| ()),
                None => Ok(()),
            }
        });
        cx.spawn(async move |this, cx| {
            let answer = job.await;
            let message = match answer {
                // The core's started what waits for this process to end.
                Ok(Ok(())) => {
                    cx.update(|cx| cx.quit());
                    return;
                }
                Ok(Err(e)) => e.message,
                Err(e) => e.to_string(),
            };
            this.update(cx, |v, cx| {
                if updating {
                    v.update_failed(message, cx);
                } else {
                    crate::ui::toast::show(message, cx);
                }
            })
            .ok();
        })
        .detach();
    }
}

/// Maximise or restore, except that a full screen window leaves full screen instead, since a window
/// manager won't maximise, restore or move one (web: `toggleMaximizeOf`).
pub(crate) fn toggle_maximize(window: &mut Window) {
    if leaves_fullscreen(window.is_fullscreen()) {
        return window.toggle_fullscreen();
    }
    // GPUI's `zoom_window` only maximises there.
    #[cfg(target_os = "windows")]
    if window.is_maximized() {
        return win::restore(window);
    }
    window.zoom_window();
}

/// The window follows the pointer until the button's let go. GPUI's Windows backend has no `start_window_move`: there
/// GitVolt's own title bar is the system's caption (`drag_space`), and this is only for what moves the window without
/// being one (Combined's tab strip, a button dragged, a title bar in full screen).
fn start_move(window: &mut Window) {
    #[cfg(target_os = "windows")]
    win::start_move(window);
    #[cfg(not(target_os = "windows"))]
    window.start_window_move();
}

/// Windows: the system's caption is GitVolt's title bar but in full screen, where GPUI doesn't answer `WM_NCHITTEST`.
/// There the system moves the window and maximises or restores it on a double click; a right click's menu is
/// `win::system_menu`.
fn system_caption(window: &Window) -> bool {
    cfg!(target_os = "windows") && !window.is_fullscreen()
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

/// What a double, middle and right click on the title bar do, in GNOME's `action-*-click-titlebar` terms (web: the
/// `WindowChrome`'s `doubleClick`, `middleClick` and `rightClick`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TitleClicks {
    pub(crate) double: String,
    pub(crate) middle: String,
    pub(crate) right: String,
}

/// Where the desktop doesn't say (1.x's `chrome_on`): a double click maximising, a middle click lowering the window
/// (nothing on Windows) and a right click showing the window menu; on macOS nothing on a middle or right click.
impl Default for TitleClicks {
    fn default() -> Self {
        let (middle, right) = if cfg!(target_os = "macos") {
            ("none", "none")
        } else if cfg!(target_os = "windows") {
            ("none", "menu")
        } else {
            ("lower", "menu")
        };
        Self { double: "toggle-maximize".into(), middle: middle.into(), right: right.into() }
    }
}

static TITLE_CLICKS: std::sync::Mutex<Option<TitleClicks>> = std::sync::Mutex::new(None);

/// The title bar's clicks as last read.
pub(crate) fn title_clicks() -> TitleClicks {
    TITLE_CLICKS.lock().ok().and_then(|c| c.clone()).unwrap_or_default()
}

/// Reads GNOME's title bar settings again, off the UI thread: at the start and whenever the window comes to the front,
/// so a change in Tweaks applies without a restart. Elsewhere `org.gnome.desktop.wm.preferences` may be installed but
/// isn't what the window manager reads (1.x's `is_gnome`).
pub(crate) fn read_title_clicks() {
    #[cfg(target_os = "linux")]
    {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        if !desktop.split(':').any(|d| d.trim().eq_ignore_ascii_case("gnome")) {
            return;
        }
        std::thread::spawn(|| {
            let Ok(o) = std::process::Command::new("gsettings")
                .args(["list-recursively", "org.gnome.desktop.wm.preferences"])
                .output()
            else {
                return;
            };
            if o.status.success()
                && let Ok(mut c) = TITLE_CLICKS.lock()
            {
                *c = Some(gnome_clicks(&String::from_utf8_lossy(&o.stdout)));
            }
        });
    }
}

/// `gsettings list-recursively`'s lines (`schema key value`): the three clicks, the defaults where one's missing.
#[cfg(any(target_os = "linux", test))]
fn gnome_clicks(text: &str) -> TitleClicks {
    let mut c = TitleClicks::default();
    for line in text.lines() {
        let mut parts = line.splitn(3, ' ');
        let (Some(_), Some(key), Some(value)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let value = value.trim().trim_matches('\'').to_string();
        match key {
            "action-double-click-titlebar" => c.double = value,
            "action-middle-click-titlebar" => c.middle = value,
            "action-right-click-titlebar" => c.right = value,
            _ => {}
        }
    }
    c
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TitleAction {
    Maximize,
    Minimize,
    Menu,
}

/// `runTitleBarAction`: horizontal and vertical maximising count as maximising. `lower` does nothing here (GPUI has no
/// way to lower a window, and Wayland no request for it), nor do `toggle-shade`, `none` and anything else.
fn title_action(action: &str) -> Option<TitleAction> {
    match action {
        "toggle-maximize" | "toggle-maximize-horizontally" | "toggle-maximize-vertically" => {
            Some(TitleAction::Maximize)
        }
        "minimize" => Some(TitleAction::Minimize),
        "menu" => Some(TitleAction::Menu),
        _ => None,
    }
}

fn run_title_action(action: &str, at: Point<Pixels>, window: &mut Window) {
    match title_action(action) {
        Some(TitleAction::Maximize) => toggle_maximize(window),
        Some(TitleAction::Minimize) => window.minimize_window(),
        Some(TitleAction::Menu) => window.show_window_menu(at),
        None => {}
    }
}

/// A double click on the title bar: what the desktop says, on macOS what System Settings says (AppKit reads it).
pub(crate) fn title_double_click(at: Point<Pixels>, window: &mut Window) {
    if cfg!(target_os = "macos") {
        return window.titlebar_double_click();
    }
    run_title_action(&title_clicks().double, at, window);
}

/// `titleBarMouse`, on an empty space: dragged, it moves the window; a double, middle or right click does what the desktop
/// says a title bar's does (`TitleClicks`). On Windows the space is the window's caption, and the system moves and
/// maximises (`system_caption`); the menu is GitVolt's to show. It has nothing that takes a click: a press on it would be
/// the caption's too.
pub(crate) fn drag_space(el: Stateful<Div>, cx: &mut Context<GitVolt>) -> Stateful<Div> {
    let el = el
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, e: &MouseDownEvent, window, _| {
                if system_caption(window) {
                    // Its double click too would maximise and restore at once.
                    return;
                }
                if e.click_count == 2 {
                    this.window_press = None;
                    title_double_click(e.position, window);
                } else {
                    this.window_press(e);
                }
            }),
        )
        // `onAuxClick`: on the release.
        .on_mouse_up(MouseButton::Middle, |e, window, _| {
            if !system_caption(window) {
                run_title_action(&title_clicks().middle, e.position, window);
            }
        })
        .on_mouse_down(MouseButton::Right, |e, window, cx| {
            if system_caption(window) {
                // Else the system keeps the release, for a menu it doesn't show.
                cx.stop_propagation();
            } else {
                run_title_action(&title_clicks().right, e.position, window);
            }
        });
    #[cfg(target_os = "windows")]
    let el = el.on_mouse_up(MouseButton::Right, |_, window, cx| {
        if system_caption(window) {
            win::system_menu(window, cx);
        }
    });
    el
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

fn wm_button(id: &'static str, label: &'static str, name: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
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

/// Windows 11's caption buttons (web: `.platform-windows .wm-btn`): flat, 46 px wide and the bar's height, the system's
/// own glyphs, close in its red. Each is the system's caption button too (`WindowControlArea`): GPUI answers
/// `WM_NCHITTEST` with `HTMAXBUTTON` and the like, so hovering maximise shows Snap Layouts. The clicks stay GitVolt's,
/// so close still asks about unsaved edits, and maximise leaves full screen.
fn caption_button(
    id: &'static str,
    label: &'static str,
    area: WindowControlArea,
    glyph: &'static str,
    font: &'static str,
) -> Stateful<Div> {
    let red: Hsla = rgb(0xc42b1c).into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .flex()
        .flex_none()
        .w(px(46.))
        .h_full()
        .items_center()
        .justify_center()
        .window_control_area(area)
        .font_family(font)
        .text_size(px(10.))
        .text_color(theme::text_normal())
        .map(|d| match area {
            WindowControlArea::Close => d
                .hover(|d| d.bg(red).text_color(white()))
                .active(|d| d.bg(red.opacity(0.9)).text_color(white().opacity(0.7))),
            _ => d
                .hover(|d| d.bg(theme::control_hover_bg()).text_color(theme::text_selected()))
                .active(|d| d.bg(theme::control_bg()).text_color(theme::text_normal())),
        })
        .child(glyph)
}

/// The caption glyphs' font: Segoe Fluent Icons comes with Windows 11, Segoe MDL2 Assets before it.
fn caption_font(cx: &App) -> &'static str {
    static FLUENT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let fluent = *FLUENT.get_or_init(|| cx.text_system().all_font_names().iter().any(|f| f == "Segoe Fluent Icons"));
    if fluent { "Segoe Fluent Icons" } else { "Segoe MDL2 Assets" }
}

/// Minimise, maximise and close, in the title bar or the tab bar; none on macOS, whose traffic lights they are (web: `WindowButtons`).
pub(crate) fn window_buttons(window: &Window, cx: &mut Context<GitVolt>) -> Option<impl IntoElement + use<>> {
    if cfg!(target_os = "macos") {
        return None;
    }
    let maximized = window.is_maximized();
    let windows = cfg!(target_os = "windows");
    let font = if windows { caption_font(cx) } else { "" };
    let button = |id, label, area, glyph, icon| {
        if windows { caption_button(id, label, area, glyph, font) } else { wm_button(id, label, icon) }
    };
    let (max_glyph, max_icon) = if maximized { ("\u{e923}", "wm-restore") } else { ("\u{e922}", "wm-maximize") };
    let buttons = div()
        .flex()
        .flex_none()
        .map(|d| if windows { d.h_full() } else { d.items_center().gap(px(8.)).px(px(6.)) })
        .child(crate::ui::anchor(
            "win-minimize",
            drag_or_click(
                button("minimize", "Minimize", WindowControlArea::Min, "\u{e921}", "wm-minimize"),
                |_, window, _| window.minimize_window(),
                cx,
            ),
        ))
        .child(crate::ui::anchor(
            "win-maximize",
            drag_or_click(
                button(
                    "maximize",
                    if maximized { "Restore" } else { "Maximize" },
                    WindowControlArea::Max,
                    max_glyph,
                    max_icon,
                ),
                |_, window, _| toggle_maximize(window),
                cx,
            ),
        ))
        .child(crate::ui::anchor(
            "win-close",
            drag_or_click(
                button("close", "Close", WindowControlArea::Close, "\u{e8bb}", "wm-close"),
                |this, _, cx| this.close_window(cx),
                cx,
            ),
        ));
    Some(buttons)
}

/// The title bar's text under Separate, the web's `document.title`: GitVolt and the active tab's repository.
fn title_text(this: &GitVolt) -> String {
    let tab = this.tabs.get(this.active);
    let name = tab.and_then(|t| tab_title(t.is_open_tab(), &t.repo_name, &t.worktree, &t.repo_path));
    if let Some(waiting) = tab.and_then(|t| t.waiting_title()) {
        return title_of(Some(waiting));
    }
    // A remote tab's machine before it (`host:name`).
    title_of(name.map(|n| match tab.and_then(|t| t.remote.as_ref()) {
        Some(host) => format!("{host}:{n}"),
        None => n,
    }))
}

/// A tab's part of the title, the web's `tabLabel` without the alias: a linked worktree's folder, else the repository's
/// name; none for the Open Repository screen, or a repository not open yet.
fn tab_title(open_screen: bool, repo_name: &str, worktree: &str, repo_path: &str) -> Option<String> {
    if open_screen {
        return None;
    }
    crate::app::worktree_label(repo_name, worktree, repo_path)
}

fn title_of(tab: Option<String>) -> String {
    tab.map_or_else(|| crate::APP_NAME.into(), |name| format!("{} — {name}", crate::APP_NAME))
}

/// `TitleBar`'s row, under Separate.
pub(crate) fn title_bar(this: &GitVolt, window: &Window, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
    let name = title_text(this);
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

/// What GPUI's Windows backend leaves out, on the window's `HWND`.
#[cfg(target_os = "windows")]
mod win {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreatePopupMenu, DestroyMenu, GetCursorPos, GetMenuItemCount, GetMenuItemInfoW, GetSystemMenu, HTCAPTION,
        InsertMenuItemW, MENUITEMINFOW, MFS_DEFAULT, MFS_ENABLED, MFS_GRAYED, MIIM_BITMAP, MIIM_FTYPE, MIIM_ID,
        MIIM_STATE, MIIM_STRING, PostMessageW, SC_CLOSE, SC_MAXIMIZE, SC_MOVE, SC_RESTORE, SC_SIZE, SW_RESTORE,
        ShowWindowAsync, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WM_SYSCOMMAND,
    };
    use windows::core::PWSTR;

    fn hwnd(window: &gpui::Window) -> Option<HWND> {
        match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as _)),
            _ => None,
        }
    }

    /// Posted, so each runs once this event's handlers have: the system's move loop runs until the button's let go, and
    /// GPUI's window is borrowed until then.
    fn post(window: &gpui::Window, command: u32) {
        if let Some(h) = hwnd(window) {
            // SAFETY: the window is GPUI's, alive while `window` is; posting to it has no other effect.
            let _ = unsafe { PostMessageW(Some(h), WM_SYSCOMMAND, WPARAM(command as usize), LPARAM(0)) };
        }
    }

    /// The way GPUI's `zoom_window` maximises: a posted `SC_RESTORE` is dropped while a press holds the pointer (a double
    /// click on Combined's strip).
    pub(super) fn restore(window: &gpui::Window) {
        if let Some(h) = hwnd(window) {
            // SAFETY: as `post`.
            let _ = unsafe { ShowWindowAsync(h, SW_RESTORE) };
        }
    }

    /// `SC_MOVE | HTCAPTION`: what a press on the caption starts, the window following the pointer from where it is,
    /// snapping to the screen's edges. GPUI's capture would keep the pointer's moves from it.
    pub(super) fn start_move(window: &gpui::Window) {
        // SAFETY: no arguments; it only lets go of this thread's capture.
        let _ = unsafe { ReleaseCapture() };
        post(window, SC_MOVE | HTCAPTION);
    }

    /// The window menu at the pointer, as a right click on a caption shows it: GPUI's window has no `WS_CAPTION`, so the
    /// system doesn't, and won't track its menu for it either. A copy of it then, its items greyed as the system greys
    /// them, and what's picked posted as the system posts it. The menu's loop runs in a task, once this event's
    /// handlers have.
    pub(super) fn system_menu(window: &gpui::Window, cx: &mut gpui::App) {
        let Some(h) = hwnd(window) else { return };
        let maximized = window.is_maximized();
        cx.spawn(async move |_| {
            // SAFETY: `h` is GPUI's window, alive while the app runs; each item is read into `text` before it's copied.
            unsafe {
                let system = GetSystemMenu(h, false);
                let Ok(menu) = CreatePopupMenu() else { return };
                for i in 0..GetMenuItemCount(Some(system)).max(0) as u32 {
                    let mut text = [0u16; 128];
                    let mut item = MENUITEMINFOW {
                        cbSize: size_of::<MENUITEMINFOW>() as u32,
                        fMask: MIIM_ID | MIIM_STRING | MIIM_FTYPE | MIIM_BITMAP,
                        dwTypeData: PWSTR(text.as_mut_ptr()),
                        cch: text.len() as u32,
                        ..Default::default()
                    };
                    if GetMenuItemInfoW(system, i, true, &mut item).is_err() {
                        continue;
                    }
                    let on = match item.wID {
                        SC_RESTORE => maximized,
                        SC_MOVE | SC_SIZE | SC_MAXIMIZE => !maximized,
                        _ => true,
                    };
                    item.fMask |= MIIM_STATE;
                    item.fState = if !on {
                        MFS_GRAYED
                    } else if item.wID == SC_CLOSE {
                        MFS_DEFAULT
                    } else {
                        MFS_ENABLED
                    };
                    let _ = InsertMenuItemW(menu, i, true, &item);
                }
                let mut at = POINT::default();
                let picked = if GetCursorPos(&mut at).is_ok() {
                    TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, h, None).0
                } else {
                    0
                };
                let _ = DestroyMenu(menu);
                if picked != 0 {
                    let _ = PostMessageW(Some(h), WM_SYSCOMMAND, WPARAM(picked as usize), LPARAM(0));
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    // 1.x's window_state.rs had the same test: a_window_never_comes_back_as_all_of_a_monitor_with_no_panel.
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

    /// Quit with nothing unsaved saves the settings and the profile (its tabs), then quits.
    #[gpui::test]
    fn quit_saves_the_settings_and_tabs_then_quits(cx: &mut TestAppContext) {
        let (handle, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
        handle
            .update(&mut vcx, |v, _, cx| {
                v.quit_app(cx);
                let sent = v.sent.borrow();
                let methods: Vec<&str> = sent.iter().filter_map(|b| b["method"].as_str()).collect();
                assert!(methods.ends_with(&["saveSettings", "saveProfile", "quit"]), "{methods:?}");
            })
            .unwrap();
    }

    /// Quit with an unsaved edit asks, and sends nothing until it's discarded.
    #[gpui::test]
    fn quit_with_unsaved_edits_asks_first(cx: &mut TestAppContext) {
        let (handle, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
        let quits = |v: &GitVolt| v.sent.borrow().iter().filter(|b| b["method"] == "quit").count();
        handle
            .update(&mut vcx, |v, _, cx| {
                v.tabs[0].diff = Some(crate::app::tests::unsaved_file(cx));
                v.quit_app(cx);
                assert_eq!(quits(v), 0);
            })
            .unwrap();
        vcx.run_until_parked();
        assert!(vcx.update(|_, cx| crate::ui::popover::is_open(cx)), "it asks");
        for _ in 0..2 {
            vcx.update(|_, cx| crate::ui::popover::age_for_test(cx));
            let discard = vcx.update(|_, cx| crate::ui::Ui::get(cx).anchor("popover:discard")).expect("Discard edits");
            vcx.simulate_click(discard.center(), Modifiers::none());
            vcx.run_until_parked();
        }
        assert_eq!(handle.read_with(&vcx, |v, _| quits(v)).unwrap(), 1, "discarded, it quits");
    }

    #[test]
    fn the_title_bar_says_gitvolt_and_the_tabs_repository_as_the_webs() {
        let name = crate::APP_NAME;
        assert_eq!(title_of(tab_title(false, "harbor", "/src/harbor", "/src/harbor")), format!("{name} — harbor"));
        assert_eq!(
            title_of(tab_title(false, "harbor", "/src/harbor-hotfix", "/src/harbor")),
            format!("{name} — harbor-hotfix"),
            "a linked worktree: its folder"
        );
        assert_eq!(title_of(tab_title(true, "", "", "")), name, "the Open Repository screen");
        assert_eq!(title_of(None), name, "no tab");
    }

    #[test]
    fn the_title_bar_clicks_follow_gnomes_settings() {
        let listed = "org.gnome.desktop.wm.preferences action-double-click-titlebar 'minimize'\n\
                      org.gnome.desktop.wm.preferences action-middle-click-titlebar 'none'\n\
                      org.gnome.desktop.wm.preferences button-layout 'appmenu:close'\n";
        let c = gnome_clicks(listed);
        assert_eq!((c.double.as_str(), c.middle.as_str()), ("minimize", "none"));
        assert_eq!(c.right, TitleClicks::default().right, "a missing key keeps its default");
        assert_eq!(title_action(&c.double), Some(TitleAction::Minimize));
        assert_eq!(title_action("toggle-maximize-vertically"), Some(TitleAction::Maximize));
        assert_eq!(title_action("menu"), Some(TitleAction::Menu));
        assert_eq!(title_action("lower"), None);
        assert_eq!(title_action("toggle-shade"), None);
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

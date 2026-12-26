//! The shared UI (`ui/src/ui`): what every feature builds on. `init` once, `begin_frame` at the top of the root's
//! `render`, `overlays` as the root's last children. State that floats over the window lives in the
//! `Ui` global, so any view (or a menu row's closure) can open or close it without a handle.
//!
//! - `input`: a text field and a textarea.
//! - `tooltip`: `tip(text, child)`, hover cards.
//! - `menu`: context and dropdown menus.
//! - `arm`: arm in place; `popover`: confirm and choice; `modal`: dialogs, `prompt`.
//! - `controls`: buttons, select, switch, checkbox, keycaps.
//! - `toast`, `banner`.
//! - `fuzzy`: `fuzzysort`'s ranking.

// Ported whole from the web UI's shared parts: not every one has a caller here yet.
#![allow(dead_code)]

pub(crate) mod arm;
pub(crate) mod banner;
pub(crate) mod colour;
pub(crate) mod controls;
pub(crate) mod cursor;
pub(crate) mod ease;
pub(crate) mod fuzzy;
pub(crate) mod input;
pub(crate) mod lift;
pub(crate) mod menu;
pub(crate) mod modal;
pub(crate) mod picker;
mod place;
pub(crate) mod popover;
pub(crate) mod scrollbar;
pub(crate) mod spin;
pub(crate) mod toast;
pub(crate) mod tooltip;
pub(crate) mod wheel;

use gpui::prelude::*;
use gpui::*;
use std::collections::HashMap;

/// What a row, a link or a dialog runs.
pub(crate) type Action = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

type AppKeys = std::rc::Rc<dyn Fn(&Keystroke, &mut Window, &mut App) -> bool>;
/// Runs a context-menu row's action, by its id and label: the app records it (`setMenuRowRunner`).
type RowRunner = std::rc::Rc<dyn Fn(&str, &str, &Action, &mut Window, &mut App)>;

/// The floating state of the window.
#[derive(Default)]
pub(crate) struct Ui {
    pub(crate) tips: tooltip::Tips,
    pub(crate) menu: Option<menu::MenuState>,
    menu_seq: u64,
    last_menu_at: Point<Pixels>,
    pub(crate) arm: arm::ArmState,
    pub(crate) popover: Option<popover::Popover>,
    pub(crate) picker: Option<picker::Picker>,
    pub(crate) modals: Vec<modal::Modal>,
    /// The colour picker's popover.
    pub(crate) colour: Option<Box<colour::PickerState>>,
    /// The image viewer.
    pub(crate) lightbox: Option<Box<crate::lightbox::State>>,
    pub(crate) toast: toast::ToastState,
    /// Where the anchors (`anchor`, `tip`) are this frame and were last frame.
    anchors: HashMap<SharedString, Bounds<Pixels>>,
    last_anchors: HashMap<SharedString, Bounds<Pixels>>,
    /// When the last press went down: a confirm must be a fresh one (`arm`).
    last_press: Option<std::time::Instant>,
    /// The mouse press in progress: where, and whether it's the right button.
    held: Option<((f32, f32), bool)>,
    /// A press on this menu's opener closed it: its own handler mustn't reopen it.
    swallow_anchor: Option<SharedString>,
    /// A right press where the context menu opened closed it: the right-click handler under it mustn't reopen it.
    swallow_context: bool,
    /// The UI font, for sizing what floats before it's laid out.
    font: Option<Font>,
    measurer: Option<std::rc::Rc<WindowTextSystem>>,
    /// What `measure` found, by size and weight: a graph row's chips and a folder's name are measured each frame. Gone
    /// with the font or the glyph grid (`forget_widths`).
    widths: std::cell::RefCell<HashMap<(u32, u32), HashMap<String, f32>>>,
    /// Each window's size and focus as its last frame had them: a change hides a tooltip, a blur disarms.
    windows: HashMap<WindowId, (Size<Pixels>, bool)>,
    /// The app layer's shortcuts: whether it took the key. Set by the app's view.
    pub(crate) app_keys: Option<AppKeys>,
    /// Runs a menu row: set by the app's view, which logs it.
    pub(crate) row_runner: Option<RowRunner>,
    /// Ends the keystroke interceptor with the app.
    _keys: Option<Subscription>,
}

impl Global for Ui {}

impl Ui {
    pub(crate) fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    pub(crate) fn get_mut(cx: &mut App) -> &mut Self {
        cx.global_mut::<Self>()
    }

    pub(crate) fn held_press(&self) -> Option<((f32, f32), bool)> {
        self.held
    }

    /// The width of `text` in the UI font.
    fn measure(&self, text: &str, size: f32, weight: FontWeight) -> f32 {
        if self.measurer.is_none() {
            return self.advance(text, size, weight).ceil();
        }
        let key = (size.to_bits(), weight.0.to_bits());
        if let Some(w) = self.widths.borrow().get(&key).and_then(|m| m.get(text)) {
            return *w;
        }
        let w = self.advance(text, size, weight).ceil();
        let mut widths = self.widths.borrow_mut();
        // Bounded: names come and go with the repositories shown.
        if widths.values().map(HashMap::len).sum::<usize>() > 50_000 {
            widths.clear();
        }
        widths.entry(key).or_default().insert(text.to_string(), w);
        w
    }

    /// `measure` unrounded: where text set word by word must place each word, as one line of it would.
    pub(crate) fn advance(&self, text: &str, size: f32, weight: FontWeight) -> f32 {
        self.measurer.as_ref().map_or(text.chars().count() as f32 * size * 0.6, |m| {
            let mut font = self.font.clone().unwrap_or_else(|| gpui::font(".SystemUIFont"));
            font.weight = weight;
            let run = TextRun {
                len: text.len(),
                font,
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            m.shape_line(SharedString::from(text.to_string()), px(size), &[run], None).width.as_f32()
        })
    }

    /// Where an anchor was last painted.
    /// For a script: an anchor by the end of its key.
    pub(crate) fn anchor_ending(&self, end: &str) -> Option<Bounds<Pixels>> {
        self.anchors.iter().chain(self.last_anchors.iter()).find(|(k, _)| k.ends_with(end)).map(|(_, b)| *b)
    }

    /// The anchors under these prefixes, as they stand.
    pub(crate) fn anchors_starting(&self, prefixes: &[&str]) -> Vec<(String, Bounds<Pixels>)> {
        let current = if self.anchors.is_empty() { &self.last_anchors } else { &self.anchors };
        current
            .iter()
            .filter(|(k, _)| prefixes.iter().any(|p| k.starts_with(p)))
            .map(|(k, b)| (k.to_string(), *b))
            .collect()
    }

    /// For the real-input flows: every anchor that's shown.
    pub(crate) fn all_anchors(&self) -> Vec<(String, Bounds<Pixels>)> {
        let current = if self.anchors.is_empty() { &self.last_anchors } else { &self.anchors };
        current.iter().map(|(k, b)| (k.to_string(), *b)).collect()
    }

    pub(crate) fn anchor(&self, key: &str) -> Option<Bounds<Pixels>> {
        self.anchors.get(key).or_else(|| self.last_anchors.get(key)).copied()
    }

    /// Whether the last frame drew `key`: `anchor` falls back to the one before.
    pub(crate) fn drawn(&self, key: &str) -> bool {
        self.anchors.contains_key(key)
    }

    /// Something floats that wants the keyboard: the app's shortcuts stay out of it.
    pub(crate) fn captures_keys(&self) -> bool {
        self.menu.is_some()
            || self.popover.is_some()
            || self.picker.is_some()
            || self.colour.is_some()
            || !self.modals.is_empty()
    }
}

pub(crate) fn init(cx: &mut App) {
    input::bind_keys(cx);
    crate::diff::edit::bind_keys(cx);
    modal::bind_keys(cx);
    cx.set_global(Ui::default());
    let keys = cx.intercept_keystrokes(|e, window, cx| route_key(&e.keystroke, window, cx));
    Ui::get_mut(cx)._keys = Some(keys);
}

/// The key router's layers (`ui/keyRouter.ts`): an open menu takes every key but zoom; then an armed
/// control's Esc; a popover; a shown tooltip's Esc; a sticky toast's Esc. Below that, the view's own.
fn route_key(k: &Keystroke, window: &mut Window, cx: &mut App) {
    if is_zoom(k) {
        if let Some(keys) = Ui::get(cx).app_keys.clone()
            && keys(k, window, cx)
        {
            cx.stop_propagation();
        }
        return;
    }
    if Ui::get(cx).menu.is_some() {
        menu::on_key(k, window, cx);
        cx.stop_propagation();
        return;
    }
    // A picker owns the keyboard: every key goes on to its search box, none to the app behind it.
    if Ui::get(cx).picker.is_some() || Ui::get(cx).colour.is_some() {
        return;
    }
    let plain_esc = k.key == "escape" && !k.modifiers.modified();
    if plain_esc && arm::is_armed_in_place(cx) {
        arm::disarm(window, cx);
        cx.stop_propagation();
        return;
    }
    if Ui::get(cx).popover.is_some() {
        if popover::on_key(k, window, cx) {
            cx.stop_propagation();
        }
        return;
    }
    if plain_esc && Ui::get(cx).tips.shown() {
        tooltip::hide(cx);
        cx.stop_propagation();
        return;
    }
    if !Ui::get(cx).modals.is_empty() {
        if let Some(combo) = crate::commands::combo_of(k)
            && (modal::toggle_key(&combo, window, cx) || modal::chord_key(&combo, window, cx))
        {
            cx.stop_propagation();
        } else if modal::submit_key(k, window, cx) {
            cx.stop_propagation();
        }
        return;
    }
    if plain_esc && toast::dismiss_sticky(cx) {
        cx.stop_propagation();
        return;
    }
    if let Some(keys) = Ui::get(cx).app_keys.clone()
        && keys(k, window, cx)
    {
        cx.stop_propagation();
    }
}

/// The 1 px blue outline a row wears while its menu is open, over it: nothing moves. Its parent is
/// `relative`.
pub(crate) fn outline() -> Div {
    div().absolute().top_0().left_0().size_full().border_1().border_color(crate::theme::blue())
}

/// ↑/↓, Page Up/Down, Space and Home/End scroll a focused box, as a browser's. Whether the key was one of them.
pub(crate) fn scroll_by_key(scroll: &ScrollHandle, k: &Keystroke) -> bool {
    let m = &k.modifiers;
    if m.control || m.alt || m.platform {
        return false;
    }
    let (y, max, page) = (scroll.offset().y, scroll.max_offset().y, scroll.bounds().size.height);
    let page = (page * 0.875).max(px(40.));
    let to = match k.key.as_str() {
        "up" if !m.shift => y + px(40.),
        "down" if !m.shift => y - px(40.),
        "pageup" => y + page,
        "space" if m.shift => y + page,
        "pagedown" | "space" => y - page,
        "home" => px(0.),
        "end" => -max,
        _ => return false,
    };
    scroll.set_offset(point(scroll.offset().x, to.clamp(-max, px(0.))));
    true
}

/// ←/→ scroll a focused box across, as a browser's. Whether the key was one of them.
pub(crate) fn scroll_across_by_key(scroll: &ScrollHandle, k: &Keystroke) -> bool {
    let m = &k.modifiers;
    if m.modified() {
        return false;
    }
    let (x, max) = (scroll.offset().x, scroll.max_offset().x);
    let to = match k.key.as_str() {
        "left" => x + px(40.),
        "right" => x - px(40.),
        _ => return false,
    };
    scroll.set_offset(point(to.clamp(-max, px(0.)), scroll.offset().y));
    true
}

/// A box shadow: `0 y blur color`.
pub(crate) fn shadow(color: Hsla, y: f32, blur: f32) -> Vec<BoxShadow> {
    vec![BoxShadow { color, offset: point(px(0.), px(y)), blur_radius: px(blur), spread_radius: px(0.), inset: false }]
}

/// `.flyout::after`: a flyout's shadow on its right edge only, a strip just outside it (its own box would darken the
/// flyout under the blur) clipped to the flyout's height, so it never spills up over the toolbar. `width` is the
/// flyout's, border included; the flyout must be `relative()`.
pub(crate) fn flyout_shadow(width: f32) -> Div {
    div().absolute().top_0().bottom_0().left(px(width)).w(px(32.)).overflow_hidden().child(
        div().absolute().top_0().bottom_0().left(px(-24.)).w(px(24.)).shadow(vec![BoxShadow {
            color: crate::theme::shadow_popup(),
            offset: point(px(4.), px(0.)),
            blur_radius: px(16.),
            spread_radius: px(0.),
            inset: false,
        }]),
    )
}

/// Ctrl+= / - / 0, Cmd on macOS (web: `zoomDirection`).
fn is_zoom(k: &Keystroke) -> bool {
    let m = &k.modifiers;
    (if cfg!(target_os = "macos") { m.platform } else { m.control })
        && !m.alt
        && matches!(k.key.as_str(), "=" | "+" | "-" | "0")
}

/// X's primary selection: what was last selected, pasted with a middle click. Only X11 and Wayland have one; elsewhere
/// there's nothing to read and a selection goes nowhere, as in the system's other apps.
pub(crate) fn read_primary(cx: &App) -> Option<String> {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    return cx.read_from_primary().and_then(|i| i.text());
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        let _ = cx;
        None
    }
}

pub(crate) fn write_primary(text: String, cx: &App) {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    cx.write_to_primary(ClipboardItem::new_string(text));
    #[cfg(all(test, not(any(target_os = "linux", target_os = "freebsd"))))]
    TEST_PRIMARY.with(|p| *p.borrow_mut() = Some(text.clone()));
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    let _ = (text, cx);
}

#[cfg(all(test, not(any(target_os = "linux", target_os = "freebsd"))))]
thread_local! {
    static TEST_PRIMARY: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// What was last written to the primary selection, for a test on any system: the platform's on Linux, else a stand-in
/// that `read_primary` doesn't paste from.
#[cfg(test)]
pub(crate) fn written_primary(cx: &App) -> Option<String> {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    return read_primary(cx);
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        let _ = cx;
        TEST_PRIMARY.with(|p| p.borrow().clone())
    }
}

/// The UI font's family, for what's sized before it's laid out.
pub(crate) fn set_font(family: SharedString, cx: &mut App) {
    crate::glyphs::set_ui_family(family.clone());
    Ui::get_mut(cx).font = Some(gpui::font(family));
    forget_widths(cx);
}

/// Text measures another width: the font or the glyph grid changed.
pub(crate) fn forget_widths(cx: &App) {
    if cx.has_global::<Ui>() {
        Ui::get(cx).widths.borrow_mut().clear();
    }
}

/// The next frame's anchors begin here; what armed control or tooltip lost its anchor goes.
pub(crate) fn begin_frame(window: &mut Window, cx: &mut App) {
    spin::begin_frame();
    let ui = Ui::get_mut(cx);
    if ui.measurer.is_none() {
        ui.measurer = Some(window.text_system().clone());
    }
    ui.last_anchors = std::mem::take(&mut ui.anchors);
    arm::check_anchor(window, cx);
    arm::check_focus(window, cx);
    tooltip::check_anchor(cx);
    watch_window(window, cx);
}

/// A resize or the window losing focus hides a tooltip (`HoverTooltip.tsx`, `windowLeave.ts`); the blur also disarms an
/// armed control once it lasts (`ArmLayer.tsx`). A window activating or resizing draws a frame, so this sees it.
fn watch_window(window: &mut Window, cx: &mut App) {
    let now = (window.viewport_size(), window.is_window_active());
    let Some(was) = Ui::get_mut(cx).windows.insert(window.window_handle().window_id(), now) else { return };
    let blurred = was.1 && !now.1;
    if was.0 != now.0 || blurred {
        tooltip::hide(cx);
    }
    if blurred {
        arm::on_blur(window, cx);
    }
}

/// Registers `key`'s bounds this frame.
fn set_anchor(key: SharedString, bounds: Bounds<Pixels>, cx: &mut App) {
    Ui::get_mut(cx).anchors.insert(key, bounds);
}

/// Everything that floats, in the web UI's z-order: the toast, dialogs (800), menus (900), tooltips
/// and cards (1000), the armed overlay (1010). Goes last in the root.
/// For a wrapped text: GPUI counts a line's trailing space towards its width, where a browser lets it hang past the edge, so a
/// last word within a space of the edge went to the next line. A space's room past the edge gives the browser's breaks.
pub(crate) fn hanging(el: Div) -> Div {
    el.mr(px(-3.))
}

/// Right-aligned text that wraps as a browser's `text-align: right`: GPUI aligns a wrapped line with the space it broke at,
/// so that line stopped a space short of the edge. Here each word is its own box in a wrapping row, a space apart: boxes
/// of the words' unrounded advances, as a text box rounded up to the pixel widened every space by up to one.
pub(crate) fn right_aligned(text: &str, size: f32, cx: &App) -> Div {
    let ui = Ui::get(cx);
    let space = ui.advance(" ", size, FontWeight::NORMAL);
    let words = text.split(' ').filter(|w| !w.is_empty()).map(|w| {
        div().flex_none().w(px(ui.advance(w, size, FontWeight::NORMAL))).whitespace_nowrap().child(w.to_string())
    });
    div().flex().flex_wrap().justify_end().gap_x(px(space)).text_size(px(size)).children(words)
}

/// The floating layers' paint priority: above every deferred element the views use.
const OVERLAY_PRIORITY: usize = 100;

pub(crate) fn overlays(window: &mut Window, cx: &mut App) -> Vec<AnyElement> {
    // A menu and a tooltip or card go above every deferred layer of the app (the reveal panel, review zones, threads,
    // inline pickers - priorities up to 5): in the tree's order, a menu opened from one of those drew behind it.
    let above = |el: AnyElement| deferred(el).with_priority(OVERLAY_PRIORITY).into_any_element();
    let mut out = Vec::new();
    out.extend(toast::element(window, cx));
    out.extend(modal::elements(window, cx));
    out.extend(popover::element(window, cx));
    out.extend(picker::element(window, cx));
    out.extend(colour::element(window, cx));
    out.extend(menu::element(window, cx).map(above));
    out.extend(crate::lightbox::element(window, cx));
    out.extend(tooltip::element(window, cx).map(above));
    out.extend(arm::element(window, cx));
    out.push(
        canvas(|_, _, _| {}, |_, _, window, _| listen(window)).absolute().top_0().left_0().size_0().into_any_element(),
    );
    out
}

/// The window-wide listeners that go before every target's capture phase, painted first: a wheel hides the tooltip
/// even where a view keeps it to itself (`HoverTooltip`'s scroll capture), as what's under a still pointer moves, and
/// outside an open menu it moves nothing, not even a view that takes its wheel in the capture phase.
pub(crate) fn first_listeners() -> AnyElement {
    canvas(
        |_, _, _| {},
        |_, _, window, _| {
            window.on_mouse_event(|e: &ScrollEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    tooltip::hide(cx);
                    menu::on_wheel(e, window, cx);
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_0()
    .into_any_element()
}

/// The window-wide listeners, painted last so their capture phase runs after every target's.
fn listen(window: &mut Window) {
    window.on_mouse_event(|e: &MouseMoveEvent, phase, window, cx| {
        if phase == DispatchPhase::Capture {
            tooltip::after_move(e.position, window, cx);
            menu::on_move(e, window, cx);
        }
    });
    window.on_mouse_event(|e: &MouseDownEvent, phase, window, cx| {
        if phase == DispatchPhase::Capture {
            Ui::get_mut(cx).last_press = Some(std::time::Instant::now());
            tooltip::on_press(cx);
            arm::on_press(e, window, cx);
            popover::on_press(e, window, cx);
            // Before the picker's: it forgets the last press's opener, which the picker's then names.
            menu::on_press(e, window, cx);
            picker::on_press(e, window, cx);
        }
    });
    window.on_mouse_event(|e: &MouseUpEvent, phase, window, cx| {
        if phase == DispatchPhase::Capture {
            menu::on_release(e, window, cx);
        }
    });
    window.on_mouse_event(|_: &ScrollEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            tooltip::hide(cx);
        }
    });
    window.on_mouse_event(|_: &MouseExitEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            tooltip::hide(cx);
        }
    });
}

/// A wrapper that registers its child's bounds under a name, for `Ui::anchor`: what a menu drops
/// from, an armed control covers, a tooltip sits against. No layout of its own.
pub(crate) fn anchor(key: impl Into<SharedString>, child: impl IntoElement) -> tooltip::Anchor {
    tooltip::Anchor::new(child).key(key)
}

/// The width of `text` in the UI font at `size` px.
pub(crate) fn text_width(text: &str, size: f32, weight: FontWeight, cx: &App) -> f32 {
    Ui::get(cx).measure(text, size, weight)
}

/// The wrapped rows `text` makes in `width`, as a tooltip's box needs them.
fn text_size(text: &str, font_size: f32, line_h: f32, max_w: f32, window: &Window, cx: &App) -> (f32, f32) {
    let font = Ui::get(cx).font.clone().unwrap_or_else(|| window.text_style().font());
    let run = TextRun {
        len: text.len(),
        font,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let lines = window
        .text_system()
        .shape_text(SharedString::from(text.to_string()), px(font_size), &[run], Some(px(max_w)), None)
        .unwrap_or_default();
    let (mut w, mut h) = (0f32, 0f32);
    for line in &lines {
        let size = line.size(px(line_h));
        w = w.max(size.width.as_f32());
        h += size.height.as_f32();
    }
    (w.ceil().min(max_w), h.max(line_h))
}

/// The diff's diagonal hatching over `area`, its stripes on one grid that `anchor` (a point that moves with the content)
/// fixes. GPUI's `pattern_slash` starts its stripes at the quad's origin, so a quad per row broke them at every row; the
/// quad starts on that grid instead (the stripes repeat every 8 device px along either axis), left of the area by its
/// height so the shader's distance never goes negative (that drew a solid triangle), and is clipped to the area. The area
/// is rounded to device pixels first: GPUI widens a mask to whole pixels (floor, ceil), so at 120 %, where a row ends
/// mid-pixel, two rows' masks both took that pixel and its stripes were painted twice (a brighter dotted seam). Each edge
/// is a hundredth of a pixel inside its pixel boundary, so float error can't widen it again.
pub(crate) fn paint_hatch(area: Bounds<Pixels>, anchor: Point<Pixels>, window: &mut Window) {
    let scale = window.scale_factor();
    let device = |v: Pixels, inward: f32| px(((v.as_f32() * scale).round() + inward) / scale);
    let area = Bounds::from_corners(
        point(device(area.origin.x, 0.01), device(area.origin.y, 0.01)),
        point(device(area.right(), -0.01), device(area.bottom(), -0.01)),
    );
    let period = 8. / scale;
    let snap = |v: Pixels, a: Pixels| a.as_f32() + ((v - a).as_f32() / period).floor() * period;
    let lead = (area.size.height.as_f32() / period).ceil() * period;
    let x = snap(area.origin.x, anchor.x) - lead;
    let y = snap(area.origin.y, anchor.y);
    let quad = Bounds::from_corners(point(px(x), px(y)), area.bottom_right());
    window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
        window.paint_quad(fill(quad, pattern_slash(crate::theme::diff_diagonal(), 2., 6.)));
    });
}

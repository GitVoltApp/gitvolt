//! Font settings: `FontSetting.tsx` and `FontPicker.tsx`: the picker, the box for a hand-written CSS list, the preview under
//! the label. `fontStack.ts`: what a setting's text means.

use super::frame::input_box;
use super::pages::Def;
use crate::app::{GitVolt, icon};
use crate::theme;
use crate::ui::input::{InputEvent, TextInput};
use crate::ui::scrollbar::OneAxis;
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};
use std::rc::Rc;

const MIXED_SCRIPTS: &str = "Café, naïve, Straße, Tiếng Việt, Ελληνικά, Кириллица, 日本語";
const CODE_SAMPLE: [&str; 6] = [
    "// Café, naïve, Straße, Tiếng Việt, Ελληνικά, Кириллица, 日本語",
    "function scale(values: number[], factor = 1.5): number[] {",
    "  const label = \"The quick brown fox 0O 1lI\"; // -> label",
    "  if (values.length >= 10 && factor !== 0) return values;",
    "  return values.map((v) => (v === 42 ? v : v * factor));",
    "}",
];

/// CSS's generic families (web: `GENERIC_FAMILY`).
const GENERIC: [&str; 13] = [
    "monospace",
    "ui-monospace",
    "serif",
    "sans-serif",
    "ui-serif",
    "ui-sans-serif",
    "ui-rounded",
    "system-ui",
    "cursive",
    "fantasy",
    "math",
    "emoji",
    "fangsong",
];

fn is_generic(name: &str) -> bool {
    GENERIC.iter().any(|g| g.eq_ignore_ascii_case(name))
}

/// The one family a setting names, unquoted; `None` for none, a list or a generic name (web: `singleFamily`).
fn single_family(s: &str) -> Option<String> {
    match families_of(s).as_slice() {
        [one] if !is_generic(one) => Some(one.clone()),
        _ => None,
    }
}

/// A CSS font-family list's names, unquoted: a comma inside quotes doesn't split (web: `parseFamilyList`).
pub(crate) fn families_of(list: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut cur, mut quote, mut quoted) = (String::new(), None::<char>, false);
    let mut push = |cur: &mut String, quoted: &mut bool| {
        let name = if *quoted { cur.clone() } else { cur.split_whitespace().collect::<Vec<_>>().join(" ") };
        if !name.trim().is_empty() {
            out.push(name);
        }
        cur.clear();
        *quoted = false;
    };
    let mut chars = list.chars();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c == '\\' {
                cur.extend(chars.next());
            } else if c == q {
                quote = None;
            } else {
                cur.push(c);
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
            quoted = true;
            cur.clear();
        } else if c == ',' {
            push(&mut cur, &mut quoted);
        } else if !quoted {
            cur.push(c);
        }
    }
    push(&mut cur, &mut quoted);
    out
}

/// What the picker stores for a family: its bare name, quoted only when it holds a comma or a quote (web: `storedFamily`).
fn stored_family(name: &str) -> String {
    if name.contains([',', '"', '\'', '\\']) {
        format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        name.to_string()
    }
}

/// What `system-ui` and other generic names are here: fontconfig says on Linux, Chromium's defaults elsewhere, but for
/// `system-ui`, which is the desktop's UI font (`system_ui`). Once a run for each name: on Linux they're answered by
/// `gsettings` and `fc-match`, which a settings change mustn't wait for again.
fn resolve_generic(name: &str) -> Option<String> {
    thread_local! {
        static RESOLVED: std::cell::RefCell<std::collections::HashMap<String, Option<String>>> = Default::default();
    }
    if let Some(known) = RESOLVED.with_borrow(|r| r.get(name).cloned()) {
        return known;
    }
    let found = if name == "system-ui" { system_ui() } else { generic_family(name) };
    RESOLVED.with_borrow_mut(|r| r.insert(name.to_string(), found.clone()));
    found
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn generic_family(name: &str) -> Option<String> {
    fc_match(name)
}

/// Chromium's default families for the generic names (its Settings › Appearance › Fonts).
#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
fn generic_family(name: &str) -> Option<String> {
    let (sans, serif, mono) =
        if cfg!(windows) { ("Arial", "Times New Roman", "Consolas") } else { ("Helvetica", "Times", "Courier") };
    match name {
        "sans-serif" | "ui-sans-serif" => Some(sans.into()),
        "serif" => Some(serif.into()),
        "monospace" | "ui-monospace" => Some(mono.into()),
        _ => None,
    }
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn fc_match(name: &str) -> Option<String> {
    let o = std::process::Command::new("fc-match").args(["-f", "%{family[0]}", name]).output().ok()?;
    (o.status.success() && !o.stdout.is_empty()).then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// `system-ui` as Chromium has it on Linux: the family of GTK's `gtk-font-name` (GNOME's `font-name` setting, or
/// `settings.ini` elsewhere, as KDE writes it), and fontconfig's `system-ui` only without one. Fontconfig alone gave Noto
/// Sans where the web UI drew Ubuntu, 4% narrower. `None` on Windows and macOS: GPUI's `.SystemUIFont` is the system's
/// there (Windows' icon-title font, Segoe UI by default; macOS' San Francisco), as Chromium's `system-ui`.
pub(crate) fn system_ui() -> Option<String> {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.to_uppercase().contains("KDE"));
        let gsettings = || {
            let o = std::process::Command::new("gsettings")
                .args(["get", "org.gnome.desktop.interface", "font-name"])
                .output()
                .ok()?;
            o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().trim_matches('\'').to_string())
        };
        let ini = || {
            let home = std::env::var_os("XDG_CONFIG_HOME")
                .map(std::path::PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".config")))?;
            let text = std::fs::read_to_string(home.join("gtk-3.0/settings.ini")).ok()?;
            text.lines().find_map(|l| {
                l.trim()
                    .strip_prefix("gtk-font-name")?
                    .trim_start()
                    .strip_prefix('=')
                    .map(|v| v.trim().trim_matches('"').to_string())
            })
        };
        let gtk = if kde { ini().or_else(gsettings) } else { gsettings().or_else(ini) };
        gtk.as_deref().and_then(pango_family).or_else(|| fc_match("system-ui"))
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    None
}

#[cfg(any(target_os = "linux", target_os = "freebsd", test))]
/// A Pango font description's family (`Ubuntu Light 11`: `Ubuntu`): the size, then the style words, come off the end.
fn pango_family(desc: &str) -> Option<String> {
    const STYLES: &[&str] = &[
        "normal",
        "roman",
        "regular",
        "book",
        "oblique",
        "italic",
        "small-caps",
        "thin",
        "ultra-light",
        "extra-light",
        "light",
        "semi-light",
        "demi-light",
        "medium",
        "semi-bold",
        "demi-bold",
        "bold",
        "ultra-bold",
        "extra-bold",
        "heavy",
        "black",
        "ultra-black",
        "extra-black",
        "ultra-condensed",
        "extra-condensed",
        "condensed",
        "semi-condensed",
        "semi-expanded",
        "expanded",
        "extra-expanded",
        "ultra-expanded",
    ];
    let mut words: Vec<&str> = desc.split_whitespace().collect();
    if words.last().is_some_and(|w| w.trim_end_matches("px").parse::<f32>().is_ok()) {
        words.pop();
    }
    while words.len() > 1
        && words.last().is_some_and(|w| STYLES.contains(&w.trim_end_matches(',').to_lowercase().as_str()))
    {
        words.pop();
    }
    let family = words.join(" ");
    let family = family.trim().trim_end_matches(',').trim();
    (!family.is_empty()).then(|| family.split(',').next().unwrap_or(family).trim().to_string())
}

/// The UI font a setting gives: its first family, generic names resolved; empty is the platform's.
pub(crate) fn ui_family(setting: &str, default: &str) -> SharedString {
    let Some(first) = families_of(setting).into_iter().next() else { return default.to_string().into() };
    if is_generic(&first) {
        return resolve_generic(&first).unwrap_or_else(|| default.to_string()).into();
    }
    first.into()
}

/// The editor's stack after a family (web: `DEFAULT_EDITOR_FONT_FAMILY`, the generic name left out).
const EDITOR_STACK: [&str; 4] = [crate::diff::view::FONT, "Noto Sans Mono", "Ubuntu Sans Mono", "Liberation Mono"];

/// What follows a family where a role's picker draws it (web: `FontRole.fallback`): the editor's stack, else the UI font's
/// (`DEFAULT_UI_FONT`: the desktop's font, the bundled UI font, then the emoji fonts).
fn role_fallbacks(role: &str, base_font: &str) -> Vec<String> {
    if role == "editorFontFamily" {
        return EDITOR_STACK.iter().map(|f| f.to_string()).collect();
    }
    [
        base_font,
        "Segoe UI",
        "Ubuntu",
        "Cantarell",
        crate::glyphs::UI_FONT,
        "Apple Color Emoji",
        "Segoe UI Emoji",
        "Noto Color Emoji",
    ]
    .iter()
    .map(|f| f.to_string())
    .collect()
}

/// `name` first, then `fallbacks` without another mention of it (web: `withFallbacks`).
fn stack_font(name: &str, fallbacks: Vec<String>) -> Font {
    let rest = fallbacks.into_iter().filter(|f| !f.eq_ignore_ascii_case(name)).collect();
    Font {
        family: name.to_string().into(),
        features: FontFeatures::default(),
        fallbacks: Some(FontFallbacks::from_fonts(rest)),
        weight: FontWeight::NORMAL,
        style: FontStyle::Normal,
    }
}

/// What draws "Default" in a role's picker (web: `FontRole.defaultStack`): the editor's font, else the UI font.
fn default_font(role: &str, base_font: &str) -> Font {
    stack_font(
        if role == "editorFontFamily" { crate::diff::view::FONT } else { base_font },
        role_fallbacks(role, base_font),
    )
}

fn role_of(id: &str) -> (&'static str, &'static str, bool, &'static str) {
    match id {
        "uiFontFamily" => ("UI", "system UI font", false, "\"Inter\", sans-serif"),
        "readingFontFamily" => ("reading", "the UI font", false, "\"Literata\", Georgia, serif"),
        _ => ("editor", "JetBrains Mono", true, "\"Fira Code\", monospace"),
    }
}

/// The fonts GitVolt bundles, and whether each is monospace: the editors' and the UI's (web: `BUNDLED`).
const BUNDLED: [(&str, bool); 2] = [(crate::diff::view::FONT, true), (crate::glyphs::UI_FONT, false)];

fn bundled_name(name: &str) -> Option<&'static str> {
    BUNDLED.iter().map(|b| b.0).find(|b| b.eq_ignore_ascii_case(name))
}

/// `value`'s family as the list spells it (or a bundled font's name), if it's there (web: `installedName`).
fn installed_name(value: &str, list: &[Value]) -> Option<String> {
    let one = single_family(value)?;
    if let Some(b) = bundled_name(&one) {
        return Some(b.to_string());
    }
    list.iter().filter_map(|f| f["name"].as_str()).find(|n| n.eq_ignore_ascii_case(&one)).map(str::to_string)
}

#[derive(Clone, PartialEq)]
pub(crate) enum Item {
    Default,
    /// A bundled or set font not in the list, or an installed one.
    Family(String),
    Custom,
}

pub(crate) struct FontPicker {
    role: &'static str,
    all: bool,
    query: Entity<TextInput>,
    cursor: usize,
    scroll: UniformListScrollHandle,
    return_to: Option<FocusHandle>,
    /// Whether the page was scrolled, once, to make room under the button.
    made_room: bool,
    _sub: Subscription,
}

/// The list's entries (web: `fontItems`): Default, the bundled fonts (the role's own first), a set font that isn't
/// installed, the installed families (monospace ones only for the editor unless `all`, but for the set one), then "Custom
/// font list…".
fn items_for(this: &GitVolt, role: &str, all: bool, q: &str) -> Vec<Item> {
    let value = this.settings[role].as_str().unwrap_or_default();
    let list = this.settings_ui.fonts.clone();
    let monospace = role == "editorFontFamily";
    let one = single_family(value);
    let current = one.as_ref().map(|o| o.to_lowercase());
    let shows = |name: &str, mono: bool| !monospace || all || mono || current.as_deref() == Some(&name.to_lowercase());
    let mut items = vec![Item::Default];
    let mut bundled = BUNDLED;
    if !monospace {
        bundled.reverse();
    }
    items.extend(bundled.iter().filter(|b| shows(b.0, b.1)).map(|b| Item::Family(b.0.into())));
    if let Some(one) = &one
        && list.is_some()
        && installed_name(value, list.as_deref().map_or(&[], |l| l.as_slice())).is_none()
    {
        items.push(Item::Family(one.clone()));
    }
    for f in list.iter().flat_map(|l| l.iter()) {
        let n = f["name"].as_str().unwrap_or_default();
        if bundled_name(n).is_some() || !shows(n, f["monospace"] == true) {
            continue;
        }
        items.push(Item::Family(n.to_string()));
    }
    let q = q.trim().to_lowercase();
    let (default_name, list) = (role_of(role).1, list.as_deref().map_or(&[][..], |l| l.as_slice()));
    let mut out: Vec<Item> = items
        .into_iter()
        .filter(|i| {
            q.is_empty()
                || format!("{} {}", item_label(i), item_detail(i, default_name, list).unwrap_or_default())
                    .to_lowercase()
                    .contains(&q)
        })
        .collect();
    out.push(Item::Custom);
    out
}

fn item_label(item: &Item) -> String {
    match item {
        Item::Default => "Default".into(),
        Item::Family(n) => n.clone(),
        Item::Custom => "Custom font list…".into(),
    }
}

/// The grey note at a row's end: the default's font, "bundled", or "not installed".
fn item_detail(item: &Item, default_name: &str, list: &[Value]) -> Option<String> {
    match item {
        Item::Default => Some(format!("({default_name})")),
        Item::Family(n) if bundled_name(n) == Some(n.as_str()) => Some("bundled".into()),
        Item::Family(n) if !list.is_empty() && installed_name(n, list).is_none() => Some("not installed".into()),
        _ => None,
    }
}

impl GitVolt {
    /// The list, once a picker is on screen; reading every font's header isn't for the start (web: `loadFontFamilies`).
    fn load_fonts(&mut self, refresh: bool, cx: &mut Context<Self>) {
        if cfg!(test) || self.settings_ui.fonts_loading || (self.settings_ui.fonts.is_some() && !refresh) {
            return;
        }
        self.settings_ui.fonts_loading = true;
        let api = self.api.clone();
        let read =
            self.rt.spawn(async move { api.dispatch(gitvolt_core::api::Request::FontFamilies { refresh }).await });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            this.update(cx, |v, cx| {
                v.settings_ui.fonts_loading = false;
                v.settings_ui.fonts_failed = !matches!(answer, Ok(Ok(_)));
                if let Ok(Ok(list)) = answer {
                    v.settings_ui.fonts = Some(Rc::new(list.as_array().cloned().unwrap_or_default()));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens role's list, its search started with `seed` (a key typed on the button).
    fn open_font_picker(&mut self, role: &'static str, seed: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.load_fonts(false, cx);
        let query = cx.new(|cx| {
            let mut i = TextInput::new(cx).placeholder("Search fonts").claim_arrows().claim_escape().enter_submits();
            i.set_text(seed, cx);
            i
        });
        let sub = cx.subscribe(&query, move |this, input, e: &InputEvent, cx| match e {
            InputEvent::Changed => {
                if let Some(p) = this.settings_ui.font_picker.as_mut() {
                    p.cursor = 0;
                }
                let _ = input;
                cx.notify();
            }
            InputEvent::Arrow { down, .. } => this.font_step(if *down { 1 } else { -1 }, cx),
            InputEvent::Submit { .. } => this.font_pick_cursor(cx),
            InputEvent::Escape => this.font_close(cx),
            _ => {}
        });
        let list = self.settings_ui.fonts.clone().unwrap_or_default();
        let items = items_for(self, role, false, seed);
        let value = self.settings[role].as_str().unwrap_or_default().to_string();
        let cursor = items.iter().position(|i| is_current(i, &value, &list)).unwrap_or(0);
        let return_to = window.focused(cx);
        let f = query.read(cx).focus.clone();
        window.focus(&f, cx);
        self.settings_ui.font_preview = None;
        self.settings_ui.font_picker = Some(FontPicker {
            role,
            all: false,
            query,
            cursor,
            scroll: UniformListScrollHandle::new(),
            return_to,
            made_room: false,
            _sub: sub,
        });
        cx.notify();
    }

    fn font_close(&mut self, cx: &mut Context<Self>) {
        // "Custom font list…" puts the keyboard in its box instead (`FontSetting.tsx`).
        if let Some(p) = self.settings_ui.font_picker.take()
            && let Some(back) = p.return_to
            && self.settings_ui.font_custom_focus != Some(p.role)
        {
            self.focus_next_frame = Some(back);
        }
        self.settings_ui.font_preview = None;
        cx.notify();
    }

    /// ↑/↓ a row, Page Up/Down ten.
    fn font_step(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(p) = self.settings_ui.font_picker.as_ref() else { return };
        let (role, all, q) = (p.role, p.all, p.query.read(cx).text().to_string());
        let items = items_for(self, role, all, &q);
        let Some(p) = self.settings_ui.font_picker.as_mut() else { return };
        if items.is_empty() {
            return;
        }
        p.cursor = p.cursor.saturating_add_signed(by).min(items.len() - 1);
        p.scroll.scroll_to_item(p.cursor, ScrollStrategy::Nearest);
        self.settings_ui.font_preview = match &items[self.settings_ui.font_picker.as_ref().map_or(0, |p| p.cursor)] {
            Item::Default => Some(String::new()),
            Item::Family(n) => Some(n.clone()),
            Item::Custom => None,
        };
        cx.notify();
    }

    fn font_pick_cursor(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.settings_ui.font_picker.as_ref() else { return };
        let (role, all, q, cursor) = (p.role, p.all, p.query.read(cx).text().to_string(), p.cursor);
        let items = items_for(self, role, all, &q);
        if let Some(item) = items.get(cursor).cloned() {
            self.font_pick(role, item, cx);
        }
    }

    fn font_pick(&mut self, role: &'static str, item: Item, cx: &mut Context<Self>) {
        match item {
            Item::Custom => {
                self.settings_ui.font_asked.insert(role.to_string());
                self.settings_ui.font_custom_focus = Some(role);
            }
            Item::Default => {
                self.settings_ui.font_asked.remove(role);
                self.set_settings(|s| s[role] = json!(""), cx);
            }
            Item::Family(n) => {
                self.settings_ui.font_asked.remove(role);
                let n = stored_family(&n);
                self.set_settings(move |s| s[role] = json!(n), cx);
            }
        }
        self.font_close(cx);
    }
}

fn is_current(item: &Item, value: &str, list: &[Value]) -> bool {
    match item {
        Item::Default => value.trim().is_empty(),
        Item::Family(n) => {
            installed_name(value, list).as_deref() == Some(n.as_str())
                || single_family(value).as_deref() == Some(n.as_str())
        }
        Item::Custom => false,
    }
}

/// The control: the picker's button, and the box for a hand-written list.
pub(crate) fn font_control(
    this: &mut GitVolt,
    def: &'static Def,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let role = def.id;
    let value = this.settings[role].as_str().unwrap_or_default().to_string();
    let list = this.settings_ui.fonts.clone().unwrap_or_default();
    let custom = this.settings_ui.font_asked.contains(role) || (!value.is_empty() && single_family(&value).is_none());
    let (_, default_name, _, placeholder) = role_of(role);
    let open = this.settings_ui.font_picker.as_ref().is_some_and(|p| p.role == role);
    // Web: `fontChoice`. Before the list loads, a family counts as installed.
    let one = single_family(&value);
    let known = one.as_ref().and_then(|o| {
        if o.eq_ignore_ascii_case(crate::diff::view::FONT) {
            Some(crate::diff::view::FONT.to_string())
        } else {
            installed_name(&value, &list)
        }
    });
    let installed = known.is_some() || this.settings_ui.fonts.is_none();
    let shown: (String, Option<String>) = if value.is_empty() {
        ("Default".into(), Some(format!("({default_name})")))
    } else if custom {
        ("Custom font list…".into(), None)
    } else {
        (known.or(one).unwrap_or_default(), (!installed).then(|| "not installed".into()))
    };
    // Its name in its font and the role's stack (web: `withFallbacks`); the stack alone for the default or a missing font.
    let label_font = if value.is_empty() || !installed {
        default_font(role, &this.base_font)
    } else {
        stack_font(&shown.0, role_fallbacks(role, &this.base_font))
    };
    // A Tab stop: Enter, Space, ↓ or ↑ opens it, and so does typing, the key starting the search.
    let focus = this.settings_stop(&format!("input-{role}"), cx);
    let focused = focus.is_focused(window);
    let weak = cx.weak_entity();
    let button = crate::ui::anchor(
        format!("setting:{role}"),
        div()
            .id(ElementId::Name(format!("input-{role}").into()))
            .role(Role::ComboBox)
            .aria_label(def.label)
            .track_focus(&focus)
            .on_key_down(move |e: &KeyDownEvent, window, cx| {
                let k = &e.keystroke;
                if k.modifiers.control || k.modifiers.alt || k.modifiers.platform {
                    return;
                }
                let typed = k.key_char.as_deref().filter(|c| c.chars().count() == 1 && *c != " ");
                if !matches!(k.key.as_str(), "down" | "up" | "enter" | "space") && typed.is_none() {
                    return;
                }
                cx.stop_propagation();
                let seed = typed.unwrap_or_default().to_string();
                weak.update(cx, |this, cx| this.open_font_picker(role, &seed, window, cx)).ok();
            })
            // ↑ and ↓ are the app's actions before they're keys.
            .on_action(cx.listener(move |this, _: &crate::app::SelectNext, window, cx| {
                this.open_font_picker(role, "", window, cx)
            }))
            .on_action(cx.listener(move |this, _: &crate::app::SelectPrevious, window, cx| {
                this.open_font_picker(role, "", window, cx)
            }))
            .flex()
            .flex_none()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .pl(px(8.))
            .pr(px(10.))
            .py(px(5.))
            .text_color(theme::text_selected())
            .bg(theme::app_bg())
            .border_1()
            .border_color(if open || focused { theme::blue() } else { theme::section_border() })
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|d| d.bg(theme::hover_row()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_font_picker(role, "", window, cx);
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_baseline()
                    .gap(px(6.))
                    .child(div().min_w_0().truncate().when(!custom, |d| d.font(label_font)).child(shown.0))
                    .children(shown.1.map(|d| {
                        div()
                            .flex_none()
                            .font_family(this.base_font.clone())
                            .text_size(px(11.))
                            .text_color(theme::text_secondary())
                            .child(d)
                    })),
            )
            .child(icon("chevron-down", 14., theme::text_secondary())),
    );
    let mut col = div().flex().flex_col().items_end().gap(px(6.)).w_full().min_w_0().child(button);
    if custom {
        let key = format!("{role}-custom");
        let input = this.settings_field(
            &key,
            &value,
            placeholder,
            Rc::new(move |v, text, cx| {
                let t = text.trim().to_string();
                v.settings_ui.font_draft.remove(role);
                if v.settings[role].as_str() != Some(t.as_str()) {
                    v.set_settings(move |s| s[role] = json!(t), cx);
                }
            }),
            Some(Rc::new(move |v, text, cx| {
                v.settings_ui.font_draft.insert(role.to_string(), text.to_string());
                cx.notify();
            })),
            window,
            cx,
        );
        if this.settings_ui.font_custom_focus == Some(role) {
            this.settings_ui.font_custom_focus = None;
            this.focus_next_frame = Some(input.read(cx).focus.clone());
            cx.notify();
        }
        col = col.child(input_box(ElementId::Name(key.into()), input, false, window, cx).w_full());
    }
    col.into_any_element()
}

fn preview_panel(this: &GitVolt, role: &str, window: &Window, cx: &App) -> AnyElement {
    let open = this.settings_ui.font_picker.as_ref().is_some_and(|p| p.role == role);
    let hover = open.then(|| this.settings_ui.font_preview.clone()).flatten();
    let family = hover
        .or_else(|| this.settings_ui.font_draft.get(role).cloned())
        .unwrap_or_else(|| this.settings[role].as_str().unwrap_or_default().to_string());
    let frame = div()
        .overflow_hidden()
        .rounded(px(4.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::app_bg())
        .text_color(theme::text_selected());
    let _ = (window, cx);
    let body = match role {
        "editorFontFamily" => {
            let size = this.settings["editorFontSize"].as_f64().unwrap_or(13.).clamp(8., 32.) as f32;
            let set = this.settings["editorLineHeight"].as_f64().unwrap_or(0.) as f32;
            let line = if set > 0. { set.max(size) } else { crate::settings::auto_line_height(size) };
            let first = families_of(&family).into_iter().next().unwrap_or_else(|| crate::diff::view::FONT.to_string());
            let spans = code_sample_spans();
            let font = Font {
                features: if this.settings["editorFontLigatures"] == true {
                    FontFeatures::default()
                } else {
                    FontFeatures::disable_ligatures()
                },
                ..stack_font(&first, role_fallbacks(role, &this.base_font))
            };
            let lines = CODE_SAMPLE.iter().zip(spans.iter()).map(|(l, s)| {
                let runs = crate::diff::view::runs(l, s, &font);
                div()
                    .h(px(line))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(StyledText::new(l.to_string()).with_runs(runs))
            });
            frame
                .px(px(12.))
                .py(px(8.))
                .h(px(CODE_SAMPLE.len() as f32 * line + 18.))
                .text_size(px(size))
                .line_height(px(line))
                .children(lines)
                .into_any_element()
        }
        "readingFontFamily" => {
            let size = this.settings["readingFontSize"].as_f64().unwrap_or(13.).clamp(8., 32.) as f32;
            let lh = this.settings["readingLineHeight"].as_f64().unwrap_or(1.55).clamp(1.2, 2.4) as f32;
            let first = families_of(&family).into_iter().next().unwrap_or_else(|| this.font.to_string());
            // `.font-preview-prose code`: the editor font at 0.92em, padded, on the panel colour.
            let mono = families_of(this.settings["editorFontFamily"].as_str().unwrap_or_default())
                .into_iter()
                .next()
                .unwrap_or_else(|| crate::diff::view::FONT.to_string());
            let ligatures = this.settings["editorFontLigatures"] == true;
            let code = div()
                .flex_none()
                .font_family(SharedString::from(mono))
                .when(!ligatures, |d| d.font_features(FontFeatures::disable_ligatures()))
                .text_size(px(size * 0.92))
                .line_height(px(size * 0.92 * 1.3))
                .px(px(size * 0.92 * 0.35))
                .py(px(size * 0.92 * 0.1))
                .rounded(px(3.))
                .bg(theme::panel_bg1())
                .child("scale(values, 1.5)");
            let call = div()
                .mt(px(size * 0.4))
                .flex()
                .flex_wrap()
                .items_center()
                .child("Call\u{a0}")
                .child(code)
                .child("\u{a0}to resize every value.");
            frame.p(px(12.)).h(px((16. + size * (1.3 * 1.25 + 0.3) + size * lh * 5. + size * 0.4 * 3.).round())).font(stack_font(&first, role_fallbacks(role, &this.base_font))).text_size(px(size)).line_height(relative(lh)).child(div().text_size(px(size * 1.25)).font_weight(FontWeight::SEMIBOLD).child("Release notes")).child(div().mt(px(size * 0.4)).child("The quick brown fox jumps over the lazy dog. READMEs, descriptions and comments show in this font, wherever Markdown is rendered.")).child(call).child(div().mt(px(size * 0.4)).child(MIXED_SCRIPTS)).into_any_element()
        }
        _ => {
            let first = families_of(&family).into_iter().next().unwrap_or_else(|| this.base_font.to_string());
            frame
                .flex()
                .flex_col()
                .gap(px(3.))
                .px(px(12.))
                .py(px(8.))
                .font(stack_font(&first, role_fallbacks(role, &this.base_font)))
                .text_size(px(13.))
                .text_color(theme::text_normal())
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text_selected())
                        .child("Sphinx of black quartz, judge my vow"),
                )
                .child("The quick brown fox jumps over the lazy dog. 0123456789")
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme::text_secondary())
                        .child("How vexingly quick daft zebras jump"),
                )
                .child(MIXED_SCRIPTS)
                .into_any_element()
        }
    };
    div()
        .min_w_0()
        .child(
            div()
                .mb(px(4.))
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_secondary())
                .child("PREVIEW"),
        )
        .child(body)
        .into_any_element()
}

/// A font row's parts: the label's column takes the preview, the control's its picker.
/// `placeList`: the list at its button's width, under it, else above it, wherever all of it fits without covering the preview; with room
/// for neither, the larger side that keeps clear, scrolling more rows. `(left, top, rows' height)`.
fn place_list(
    anchor: (f32, f32, f32, f32),
    chrome: f32,
    rows: f32,
    row: f32,
    avoid: Option<(f32, f32, f32, f32)>,
    bounds: (f32, f32, f32, f32),
) -> (f32, f32, f32) {
    const EDGE: f32 = 8.;
    const GAP: f32 = 4.;
    let width = anchor.2 - anchor.0;
    let left = (bounds.0 + EDGE).max(anchor.0.min(bounds.2 - EDGE - width));
    let clear = |top: f32, height: f32| {
        avoid.is_none_or(|a| left >= a.2 || left + width <= a.0 || top >= a.3 || top + height <= a.1)
    };
    let height = chrome + rows;
    let (room_below, room_above) = (bounds.3 - EDGE - anchor.3 - GAP, anchor.1 - GAP - EDGE - bounds.1);
    let below = |h: f32| (left, anchor.3 + GAP, h - chrome);
    let above = |h: f32| (left, anchor.1 - GAP - h, h - chrome);
    if height <= room_below && clear(anchor.3 + GAP, height) {
        return below(height);
    }
    if height <= room_above && clear(anchor.1 - GAP - height, height) {
        return above(height);
    }
    let (ok_below, ok_above) = (clear(anchor.3 + GAP, room_below), clear(anchor.1 - GAP - room_above, room_above));
    let fit = |room: f32| (chrome + row).max(height.min(room));
    if ok_above && (!ok_below || room_above > room_below) { above(fit(room_above)) } else { below(fit(room_below)) }
}

pub(crate) fn font_row_parts(
    this: &mut GitVolt,
    def: &'static Def,
    text: Div,
    control: AnyElement,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> (Div, AnyElement, AnyElement) {
    // Asked for as the rows show, so the picker's list is usually there by its first open (`FontPicker.tsx`).
    if !this.settings_ui.fonts_failed {
        this.load_fonts(false, cx);
    }
    (
        text,
        crate::ui::anchor(format!("font-preview:{}", def.id), div().child(preview_panel(this, def.id, window, cx)))
            .into_any_element(),
        control,
    )
}

fn code_sample_spans() -> Vec<Vec<crate::diff::textmate::Span>> {
    // Coloured when the theme's tokens are known: the engine's fast on six lines, and the frame's the settings'.
    crate::diff::textmate::Tokenizer::new("typescript")
        .and_then(|mut t| t.lines(&CODE_SAMPLE))
        .unwrap_or_else(|| vec![Vec::new(); CODE_SAMPLE.len()])
}

/// The open list, beside the preview.
pub(crate) fn font_picker_overlay(
    this: &mut GitVolt,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> Option<AnyElement> {
    let p = this.settings_ui.font_picker.as_ref()?;
    let (role, all, query, cursor, scroll) = (p.role, p.all, p.query.clone(), p.cursor, p.scroll.clone());
    let q = query.read(cx).text().to_string();
    let items = Rc::new(items_for(this, role, all, &q));
    let (_, _, monospace, _) = role_of(role);
    let value = this.settings[role].as_str().unwrap_or_default().to_string();
    let list = this.settings_ui.fonts.clone().unwrap_or_default();
    let anchor = crate::ui::Ui::get(cx).anchor(&format!("setting:{role}"));
    let vp = window.viewport_size();
    const ROW: f32 = 26.;
    // `.picker-empty` under the list: only "Custom font list…" is left.
    let empty =
        (items.len() == 1).then(|| if this.settings_ui.fonts.is_none() { "Listing the fonts…" } else { "No matches" });
    let chrome = 40. + if monospace { 26. } else { 0. } + 4. + if empty.is_some() { 30. } else { 0. };
    let rows = (items.len() as f32 * ROW).min(312.);
    let width = anchor.map_or(320., |a| a.size.width.as_f32());
    let edges = |b: Bounds<Pixels>| (b.left().as_f32(), b.top().as_f32(), b.right().as_f32(), b.bottom().as_f32());
    let avoid = crate::ui::Ui::get(cx).anchor(&format!("font-preview:{role}")).map(edges);
    let (left, top, view) = match anchor {
        Some(a) => place_list(edges(a), chrome, rows, ROW, avoid, (0., 0., vp.width.as_f32(), vp.height.as_f32())),
        None => (100., 100., rows),
    };
    // Squeezed below the button, it first scrolls the page up to make room for five rows, as far as the preview stays
    // in view; the next frame places it again.
    if let (Some(a), Some(p)) = (anchor, this.settings_ui.font_picker.as_mut())
        && !p.made_room
    {
        p.made_room = true;
        let (a, want) = (edges(a), rows.min(5. * ROW));
        if top >= a.3 && view < want {
            let lack = a.3 + 4. + chrome + want + 8. - vp.height.as_f32();
            let page = &this.settings_ui.scroll;
            let keep = a.1.min(avoid.map_or(f32::INFINITY, |v| v.1)) - page.bounds().top().as_f32();
            let by = lack.min(keep).max(0.);
            if by > 0. {
                let at = page.offset();
                page.set_offset(point(at.x, (at.y - px(by)).max(-page.max_offset().y)));
                cx.notify();
            }
        }
    }
    let weak = cx.weak_entity();
    let base_font = this.base_font.clone();
    let default_name = role_of(role).1;
    let body = uniform_list("font-list", items.len(), {
        let (items, weak, value, list, base_font) =
            (items.clone(), weak.clone(), value.clone(), list.clone(), base_font.clone());
        move |range, _, _| {
            range
                .map(|i| {
                    let item = items[i].clone();
                    let selected = i == cursor;
                    let current = is_current(&item, &value, &list);
                    let label = item_label(&item);
                    let detail = item_detail(&item, default_name, &list);
                    // Each family in its own font, then the role's stack; one that isn't installed in the stack alone.
                    let font = match &item {
                        Item::Default => Some(default_font(role, &base_font)),
                        Item::Family(_) if detail.as_deref() == Some("not installed") => {
                            Some(default_font(role, &base_font))
                        }
                        Item::Family(n) => Some(stack_font(n, role_fallbacks(role, &base_font))),
                        Item::Custom => None,
                    };
                    let is_custom = item == Item::Custom;
                    let (w, w2, it) = (weak.clone(), weak.clone(), item.clone());
                    let preview: Option<String> = match &item {
                        Item::Default => Some(String::new()),
                        Item::Family(n) => Some(n.clone()),
                        Item::Custom => None,
                    };
                    div()
                        .id(("font-row", i))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .h(px(ROW))
                        .px(px(10.))
                        .cursor_pointer()
                        .whitespace_nowrap()
                        .when(!is_custom, |d| d.text_size(px(14.)))
                        .when(selected, |d| d.bg(theme::selected_row()).text_color(theme::text_selected()))
                        .when(is_custom, |d| {
                            d.text_size(px(13.))
                                .text_color(theme::link())
                                .border_t_1()
                                .border_color(theme::section_border())
                        })
                        .on_mouse_move(move |_, _, cx| {
                            let preview = preview.clone();
                            w.update(cx, |v, cx| {
                                if let Some(p) = v.settings_ui.font_picker.as_mut()
                                    && p.cursor != i
                                {
                                    p.cursor = i;
                                    v.settings_ui.font_preview = preview;
                                    cx.notify();
                                }
                            })
                            .ok();
                        })
                        .on_click(move |_, _, cx| {
                            let it = it.clone();
                            w2.update(cx, |v, cx| v.font_pick(role, it, cx)).ok();
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .when_some(font, |d, f| d.font(f))
                                .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
                                .child(label),
                        )
                        .children(detail.map(|t| {
                            div()
                                .flex_none()
                                .font_family(base_font.clone())
                                .text_size(px(11.))
                                .text_color(theme::text_secondary())
                                .child(t)
                        }))
                })
                .collect()
        }
    })
    .track_scroll(&scroll)
    .one_axis()
    .h(px(view));
    let w = weak.clone();
    let refresh = weak.clone();
    let panel = div()
        .id("font-picker")
        .occlude()
        .absolute()
        .left(px(left))
        .top(px(top))
        .flex()
        .flex_col()
        .w(px(width))
        .bg(theme::panel_bg1())
        .border_1()
        .border_color(theme::section_border())
        .rounded(px(6.))
        .shadow(crate::ui::shadow(theme::shadow_popup(), 8., 24.))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        // The search box lets Page Up/Down go on: ten rows.
        .on_key_down({
            let weak = weak.clone();
            move |e: &KeyDownEvent, _, cx| {
                let by = match e.keystroke.key.as_str() {
                    "pagedown" => 10,
                    "pageup" => -10,
                    _ => return,
                };
                if e.keystroke.modifiers.modified() {
                    return;
                }
                cx.stop_propagation();
                weak.update(cx, |v, cx| v.font_step(by, cx)).ok();
            }
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .m(px(6.))
                .child(crate::ui::controls::clearable("font-search", &query, |_, _| {}, window, cx))
                .child(crate::ui::tooltip::tip(
                    "List the fonts again",
                    div()
                        .id("font-refresh")
                        .flex()
                        .flex_none()
                        .size(px(24.))
                        .items_center()
                        .justify_center()
                        .rounded(px(3.))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::hover_row()))
                        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                        .on_click(move |_, _, cx| {
                            refresh.update(cx, |v, cx| v.load_fonts(true, cx)).ok();
                        })
                        .child(icon("refresh-cw", 13., theme::text_secondary())),
                )),
        )
        .when(monospace, |d| {
            d.child(
                div()
                    .id("font-all")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .mx(px(10.))
                    .mb(px(6.))
                    .text_size(px(12.))
                    .text_color(theme::text_secondary())
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        w.update(cx, |v, cx| {
                            if let Some(p) = v.settings_ui.font_picker.as_mut() {
                                p.all = !p.all;
                                p.cursor = 0;
                            }
                            cx.notify();
                        })
                        .ok();
                    })
                    .child(crate::ui::controls::check_box(all, 13.).mt_0())
                    .child("Show all fonts"),
            )
        })
        .child(body)
        .children(empty.map(|t| div().px(px(10.)).py(px(6.)).text_color(theme::text_disabled()).child(t)));
    Some(
        div()
            .id("font-layer")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.font_close(cx)))
            .child(panel)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::test_support::{focus_stop, open_on};
    use gpui::{TestAppContext, VisualTestContext};
    use std::prelude::v1::test;

    fn picker(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) -> Option<(usize, String)> {
        window
            .read_with(cx, |v, cx| {
                v.settings_ui.font_picker.as_ref().map(|p| (p.cursor, p.query.read(cx).text().to_string()))
            })
            .unwrap()
    }

    #[gpui::test]
    fn the_picker_button_opens_on_an_arrow_or_a_typed_letter(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = open_on("appearance", json!({}), json!({}), cx);
        focus_stop(&window, "input-uiFontFamily", &mut cx);
        cx.simulate_keystrokes("down");
        assert!(picker(&window, &mut cx).is_some(), "↓ opens it");
        cx.simulate_keystrokes("escape");
        assert!(picker(&window, &mut cx).is_none());
        focus_stop(&window, "input-uiFontFamily", &mut cx);
        cx.simulate_keystrokes("j");
        assert_eq!(picker(&window, &mut cx).map(|p| p.1).as_deref(), Some("j"), "the letter starts the search");
    }

    #[gpui::test]
    fn page_down_and_up_go_ten_rows(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = open_on("appearance", json!({}), json!({}), cx);
        let fonts: Vec<Value> = (0..30).map(|i| json!({ "name": format!("Family {i:02}") })).collect();
        window.update(&mut cx, |v, _, _| v.settings_ui.fonts = Some(Rc::new(fonts))).unwrap();
        focus_stop(&window, "input-uiFontFamily", &mut cx);
        cx.simulate_keystrokes("down");
        assert_eq!(picker(&window, &mut cx).map(|p| p.0), Some(0), "on Default, the font set");
        cx.simulate_keystrokes("pagedown pagedown");
        assert_eq!(picker(&window, &mut cx).map(|p| p.0), Some(20));
        cx.simulate_keystrokes("pageup");
        assert_eq!(picker(&window, &mut cx).map(|p| p.0), Some(10));
    }

    #[gpui::test]
    fn the_bundled_ui_font_is_a_choice_that_stays_and_applies(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = open_on("appearance", json!({}), json!({}), cx);
        let fonts = vec![json!({ "name": "Atlas Sans" }), json!({ "name": "Ubuntu Sans" })];
        window.update(&mut cx, |v, _, _| v.settings_ui.fonts = Some(Rc::new(fonts))).unwrap();
        let rows = |cx: &mut VisualTestContext| {
            window
                .read_with(cx, |v, _| {
                    let list = v.settings_ui.fonts.clone().unwrap_or_default();
                    items_for(v, "uiFontFamily", false, "")
                        .iter()
                        .map(|i| format!("{} {}", item_label(i), item_detail(i, "x", &list).unwrap_or_default()))
                        .collect::<Vec<_>>()
                })
                .unwrap()
        };
        // The UI's own bundled font first, listed once though it's installed too.
        assert_eq!(
            rows(&mut cx),
            ["Default (x)", "Ubuntu Sans bundled", "JetBrains Mono bundled", "Atlas Sans ", "Custom font list… "]
        );
        focus_stop(&window, "input-uiFontFamily", &mut cx);
        cx.simulate_keystrokes("down down enter");
        cx.run_until_parked();
        let (stored, applied) =
            window.read_with(&cx, |v, _| (v.settings["uiFontFamily"].clone(), v.font.to_string())).unwrap();
        assert_eq!(stored, json!("Ubuntu Sans"));
        assert_eq!(applied, "Ubuntu Sans");
        // Opened again, the list is on it.
        focus_stop(&window, "input-uiFontFamily", &mut cx);
        cx.simulate_keystrokes("down");
        assert_eq!(picker(&window, &mut cx).map(|p| p.0), Some(1));
        // The editor's list has its own bundled font only, unless all fonts show.
        let editor = window.read_with(&cx, |v, _| items_for(v, "editorFontFamily", false, "").len()).unwrap();
        let all = window.read_with(&cx, |v, _| items_for(v, "editorFontFamily", true, "").len()).unwrap();
        assert_eq!((editor, all), (3, 5));
    }

    #[gpui::test]
    fn custom_font_list_puts_the_keyboard_in_its_box(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = open_on("appearance", json!({}), json!({}), cx);
        focus_stop(&window, "input-uiFontFamily", &mut cx);
        cx.simulate_keystrokes("down pagedown");
        assert_eq!(picker(&window, &mut cx).map(|p| p.0), Some(3), "on Custom font list…");
        cx.simulate_keystrokes("enter");
        assert!(picker(&window, &mut cx).is_none(), "picked");
        assert!(window.read_with(&cx, |v, _| v.settings_ui.font_asked.contains("uiFontFamily")).unwrap());
        cx.run_until_parked();
        let input = crate::settings::test_support::field(&window, "uiFontFamily-custom", &mut cx);
        assert!(window.update(&mut cx, |_, window, cx| input.read(cx).is_focused(window)).unwrap());
    }

    #[test]
    fn a_pango_description_gives_its_family() {
        assert_eq!(pango_family("Ubuntu Light 11").as_deref(), Some("Ubuntu"));
        assert_eq!(pango_family("Ubuntu Sans 11").as_deref(), Some("Ubuntu Sans"));
        assert_eq!(pango_family("Noto Sans Semi-Bold Italic 10.5").as_deref(), Some("Noto Sans"));
        assert_eq!(pango_family("Cantarell, 11").as_deref(), Some("Cantarell"));
        assert_eq!(pango_family("Bold 11").as_deref(), Some("Bold"), "a lone word is a family");
        assert_eq!(pango_family(" "), None);
    }

    #[test]
    fn one_family_or_a_list() {
        assert_eq!(single_family("Inter").as_deref(), Some("Inter"));
        assert_eq!(single_family("\"Fira Code\"").as_deref(), Some("Fira Code"));
        assert_eq!(single_family("Inter, sans-serif"), None);
        assert_eq!(families_of("\"Inter\", 'Noto Sans', sans-serif"), ["Inter", "Noto Sans", "sans-serif"]);
        assert_eq!(
            families_of("\"Foo, Bar\",  Noto   Sans ,"),
            ["Foo, Bar", "Noto Sans"],
            "a quoted comma doesn't split"
        );
        assert_eq!(single_family("ui-serif"), None, "a generic name isn't a family");
        assert_eq!(single_family("\"Foo, Bar\"").as_deref(), Some("Foo, Bar"));
        assert_eq!(stored_family("Foo, Bar"), "\"Foo, Bar\"");
        assert_eq!(stored_family("Inter"), "Inter");
        assert_eq!(single_family(&stored_family("A \"B\\ C")).as_deref(), Some("A \"B\\ C"), "back as it was");
    }

    #[test]
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    fn system_ui_is_gpuis_and_the_generic_names_chromiums() {
        assert_eq!(ui_family("system-ui, sans-serif", ".SystemUIFont").as_ref(), ".SystemUIFont");
        assert_eq!(
            ui_family("sans-serif", ".SystemUIFont").as_ref(),
            if cfg!(windows) { "Arial" } else { "Helvetica" }
        );
        assert_eq!(
            ui_family("monospace", ".SystemUIFont").as_ref(),
            if cfg!(windows) { "Consolas" } else { "Courier" }
        );
        assert_eq!(ui_family("Inter", ".SystemUIFont").as_ref(), "Inter");
    }
}

#[cfg(test)]
mod place_tests {
    use super::place_list;
    use std::prelude::v1::test;

    #[test]
    fn the_list_goes_under_else_above_and_keeps_off_the_preview() {
        let bounds = (0., 0., 1000., 800.);
        let button = (600., 300., 900., 330.);
        assert_eq!(place_list(button, 40., 200., 26., None, bounds), (600., 334., 200.));
        // Under it would cover the preview; above it fits.
        assert_eq!(place_list(button, 40., 200., 26., Some((500., 340., 950., 500.)), bounds), (600., 56., 200.));
        // No room for all of it anywhere: the larger clear side, scrolling.
        let low = (600., 700., 900., 730.);
        let (_, top, view) = place_list(low, 40., 900., 26., None, bounds);
        assert_eq!((top, view), (8., 648.));
    }
}

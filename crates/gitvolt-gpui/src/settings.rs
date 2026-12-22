//! Settings (`ui/src/settings/`): a large overlay with the registry's pages in a nav, a search over every setting, and the
//! shown page. `GitVolt::settings` holds what the core says (`AppSettings`); `set_settings` changes and saves it, and
//! `settings_changed` makes each change take effect.

mod effects;
pub(crate) mod fonts;
pub(crate) mod frame;
mod network;
pub(crate) mod pages;
mod remote;
pub(crate) mod search;
pub(crate) mod themes;

use crate::app::GitVolt;
use crate::theme;
use crate::ui::input::{InputEvent, TextInput};
pub(crate) use effects::code_wheel_step;
use gpui::*;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

pub(crate) type Commit = Rc<dyn Fn(&mut GitVolt, &str, &mut Context<GitVolt>)>;
pub(crate) type Cancel = Rc<dyn Fn(&mut GitVolt, &mut Context<GitVolt>)>;

/// A text box that applies on Enter or blur (`fields.tsx` `TextField`, `NumberField`).
struct Field {
    input: Entity<TextInput>,
    commit: Commit,
    /// Each keystroke's text: a live preview.
    draft: Option<Commit>,
    shown: String,
    /// A page's own field (`FieldInput`): Esc puts `shown` back, then this.
    cancel: Option<Cancel>,
    /// A form's box: only Enter commits, not leaving it.
    enter_only: bool,
    /// Its setting was restored: it shows the value at the next frame, focused or not.
    restored: bool,
}

/// `useSettingsUi`, with what each page keeps while it's on screen.
pub(crate) struct SettingsUi {
    pub(crate) open: bool,
    pub(crate) page: String,
    /// A setting to flash (deep link).
    flash: Option<String>,
    /// A deep link's setting, until its row's drawn: then it's scrolled to the middle and its control takes the keyboard.
    reveal: Option<String>,
    /// The page and whether it was a search, as last drawn: a change starts the body at the top.
    shown: Option<(&'static str, bool)>,
    /// The floating theme editor instead of the overlay.
    pub(crate) floating: bool,
    float_at: (f32, f32),
    float_drag: Option<(Point<Pixels>, (f32, f32))>,
    float_filter: Option<Entity<TextInput>>,
    /// The floating editor's own Tab ring: what it holds.
    float_root: Option<FocusHandle>,
    search: Option<Entity<TextInput>>,
    fields: HashMap<String, Field>,
    pub(crate) focus: Option<FocusHandle>,
    return_to: Option<FocusHandle>,
    scroll: ScrollHandle,
    nav_cursor: Option<usize>,
    /// All colours, by hand; `None` follows the filter.
    all_colours: Option<bool>,
    float_all: Option<bool>,
    /// A −/+ button held: the press its repeats belong to.
    hold: u64,
    /// A focused number box's wheel travel toward its next step.
    wheel_travel: f32,
    /// A lane being dragged: its index, and where the pointer is over.
    lane_drag: Option<(usize, bool, Point<Pixels>)>,
    /// A row of Graph › Column order being dragged.
    pub(crate) order_drag: Option<crate::table::OrderDrag>,
    /// The theme card the arrows are on (the radio group's roving stop), by its theme's id.
    card_cursor: Option<String>,
    /// `custom-<hex>` counter for a test; a new id's randomness otherwise.
    fonts: Option<Rc<Vec<Value>>>,
    fonts_loading: bool,
    /// The last load failed: a row on screen doesn't ask again each frame; a picker opened does.
    fonts_failed: bool,
    pub(crate) font_picker: Option<fonts::FontPicker>,
    font_preview: Option<String>,
    /// The Tab stops of a page's switches and selects.
    stops: HashMap<&'static str, FocusHandle>,
    /// The Tab stops of a page's own controls, by a key of the page's (a grip, a lane, an option's switch).
    pub(crate) item_stops: HashMap<String, FocusHandle>,
    font_draft: HashMap<String, String>,
    font_asked: HashSet<String>,
    /// "Custom font list…" was picked: its box takes the keyboard once it's drawn.
    font_custom_focus: Option<&'static str>,
    /// Editor pickers' custom command: what's being typed, its error.
    editor_custom: HashMap<String, (bool, Option<String>)>,
    editor_seq: u64,
    /// Git identity's last read: the shown tab's.
    identity: Option<Value>,
    identity_for: Option<(u32, String)>,
    /// Network's last status read (`networkStatus`), what it was read for, and its rows' own errors
    /// (a proxy password the core refused), by setting id.
    pub(crate) network: Option<Value>,
    network_for: Option<String>,
    pub(crate) network_errors: HashMap<&'static str, String>,
    /// A preset page's and the file colours page's own state.
    pub(crate) presets: crate::presets::settings_page::PageState,
    pub(crate) file_colours: crate::filecolours::settings_page::PageState,
    /// Hosts' "Add a host" kind.
    host_kind: String,
    pub(crate) keyboard_filter: Option<Entity<TextInput>>,
    pub(crate) accounts: crate::forge::accounts::AccountsUi,
    /// The settings waiting to be saved, and whether a save is on its way.
    saves: Arc<Mutex<(Option<Value>, bool)>>,
}

impl Default for SettingsUi {
    fn default() -> Self {
        Self {
            open: false,
            page: "general".into(),
            flash: None,
            reveal: None,
            shown: None,
            floating: false,
            float_at: (0., 0.),
            float_drag: None,
            float_filter: None,
            saves: Default::default(),
            float_root: None,
            search: None,
            fields: HashMap::new(),
            focus: None,
            return_to: None,
            scroll: ScrollHandle::new(),
            nav_cursor: None,
            all_colours: None,
            float_all: None,
            hold: 0,
            wheel_travel: 0.,
            lane_drag: None,
            order_drag: None,
            card_cursor: None,
            fonts: None,
            fonts_loading: false,
            fonts_failed: false,
            font_picker: None,
            font_preview: None,
            stops: Default::default(),
            item_stops: HashMap::new(),
            font_draft: HashMap::new(),
            font_asked: HashSet::new(),
            font_custom_focus: None,
            editor_custom: HashMap::new(),
            editor_seq: 0,
            identity: None,
            identity_for: None,
            network: None,
            network_for: None,
            network_errors: HashMap::new(),
            presets: Default::default(),
            file_colours: Default::default(),
            host_kind: "gitlab".into(),
            keyboard_filter: None,
            accounts: Default::default(),
        }
    }
}

/// The list at `v` in the settings or a profile, made an empty one first if it isn't a list.
pub(crate) fn array_at(v: &mut Value) -> &mut Vec<Value> {
    if !v.is_array() {
        *v = json!([]);
    }
    match v {
        Value::Array(list) => list,
        _ => unreachable!("just made a list"),
    }
}

/// The map at `v` in the settings or a profile, made an empty one first if it isn't a map.
pub(crate) fn object_at(v: &mut Value) -> &mut serde_json::Map<String, Value> {
    if !v.is_object() {
        *v = json!({});
    }
    match v {
        Value::Object(map) => map,
        _ => unreachable!("just made a map"),
    }
}

/// The editor's automatic line height for a font size: Monaco's ratio, 1.5 on macOS, else 1.35 (`autoLineHeight`).
pub(crate) fn auto_line_height(font_size: f32) -> f32 {
    (font_size * if cfg!(target_os = "macos") { 1.5 } else { 1.35 }).round()
}

/// The clipboard's text for a page's Paste button; with none to read, a toast says so and it's `None` (`readClipboardText`
/// failing).
pub(crate) fn clipboard_text(cx: &mut App) -> Option<String> {
    let Some(item) = cx.read_from_clipboard() else {
        crate::ui::toast::show("Couldn't read the clipboard", cx);
        return None;
    };
    Some(item.text().unwrap_or_default())
}

impl GitVolt {
    /// `show`: opens Settings, on the page of setting `focus` if it's given, its row flashing.
    pub(crate) fn show_settings(&mut self, focus: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_ui.accounts.repo_asked = None;
        let ui = &mut self.settings_ui;
        let handle = ui.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        ui.return_to = if ui.open { ui.return_to.take() } else { window.focused(cx) };
        ui.open = true;
        ui.floating = false;
        ui.flash = focus.map(str::to_string);
        ui.reveal = focus.map(str::to_string);
        ui.nav_cursor = None;
        ui.accounts.asked = false;
        if let Some(page) = focus.and_then(pages::def).map(|d| d.page) {
            ui.page = page.to_string();
        }
        if self.settings_ui.page != "theme" {
            self.leave_theme_page(cx);
        }
        let search = self.settings_search(cx);
        search.update(cx, |i, cx| i.set_text("", cx));
        if focus.is_some() {
            self.scroll_to_flash(cx);
            window.focus(&handle, cx);
        } else {
            let f = search.read(cx).focus.clone();
            window.focus(&f, cx);
        }
        cx.notify();
    }

    fn scroll_to_flash(&mut self, cx: &mut Context<Self>) {
        // The flash ends by itself: nothing runs after it.
        let timer = cx.background_executor().timer(std::time::Duration::from_millis(1500));
        cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |v, cx| {
                v.settings_ui.flash = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Settings › Theme's mode tab lasts while the page is open (its floating editor too): then the system's mode again.
    pub(crate) fn leave_theme_page(&mut self, cx: &mut Context<Self>) {
        if theme::set_page_dark(None) {
            self.sync_theme(cx);
        }
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_theme_page(cx);
        let ui = &mut self.settings_ui;
        ui.open = false;
        ui.floating = false;
        ui.flash = None;
        ui.reveal = None;
        ui.shown = None;
        ui.font_picker = None;
        ui.fields.clear();
        // What the next open shows is read again, and a page's own state starts over, as the web's pages mounting do.
        ui.identity_for = None;
        ui.editor_custom.clear();
        ui.all_colours = None;
        ui.float_all = None;
        if let Some(back) = ui.return_to.take() {
            window.focus(&back, cx);
        }
        self.settings_commit_all(cx);
        cx.notify();
    }

    /// The search box.
    fn settings_search(&mut self, cx: &mut Context<Self>) -> Entity<TextInput> {
        if let Some(s) = &self.settings_ui.search {
            return s.clone();
        }
        let input = cx.new(|cx| TextInput::new(cx).placeholder("Search settings").claim_escape_with_text());
        cx.subscribe(&input, |_, input, e: &InputEvent, cx| match e {
            InputEvent::Changed => cx.notify(),
            InputEvent::Escape => {
                input.update(cx, |i, cx| i.set_text("", cx));
                cx.notify();
            }
            _ => {}
        })
        .detach();
        self.settings_ui.search = Some(input.clone());
        input
    }

    fn settings_query(&self, cx: &App) -> String {
        self.settings_ui.search.as_ref().map_or(String::new(), |s| s.read(cx).text().to_string())
    }

    /// A field by id, made once; its `commit` and `value` follow the frame that draws it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn settings_field(
        &mut self,
        id: &str,
        value: &str,
        placeholder: &str,
        commit: Commit,
        draft: Option<Commit>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        if !self.settings_ui.fields.contains_key(id) {
            let placeholder = SharedString::from(placeholder.to_string());
            let input = cx.new(|cx| {
                let mut i = TextInput::new(cx).placeholder(placeholder).enter_submits();
                i.set_text(value, cx);
                i
            });
            let key = id.to_string();
            cx.subscribe(&input, move |this, input, e: &InputEvent, cx| match e {
                InputEvent::Submit { .. } | InputEvent::Blurred => {
                    let text = input.read(cx).text().to_string();
                    let Some(f) = this.settings_ui.fields.get(&key) else { return };
                    if f.enter_only && matches!(e, InputEvent::Blurred) {
                        return;
                    }
                    let c = f.commit.clone();
                    c(this, &text, cx);
                }
                InputEvent::Changed => {
                    let text = input.read(cx).text().to_string();
                    if let Some(d) = this.settings_ui.fields.get(&key).and_then(|f| f.draft.clone()) {
                        d(this, &text, cx);
                    }
                }
                // Only a reverting field claims it.
                InputEvent::Escape => {
                    let Some(f) = this.settings_ui.fields.get(&key) else { return };
                    let (shown, cancel) = (f.shown.clone(), f.cancel.clone());
                    input.update(cx, |i, cx| i.set_text(&shown, cx));
                    if let Some(c) = cancel {
                        c(this, cx);
                    }
                    cx.notify();
                }
                _ => {}
            })
            .detach();
            self.settings_ui.fields.insert(
                id.to_string(),
                Field {
                    input,
                    commit: commit.clone(),
                    draft: draft.clone(),
                    shown: value.to_string(),
                    cancel: None,
                    enter_only: false,
                    restored: false,
                },
            );
        }
        let f = self.settings_ui.fields.get_mut(id).expect("just made");
        f.commit = commit;
        f.draft = draft;
        let input = f.input.clone();
        if f.shown != value && (f.restored || !input.read(cx).is_focused(window)) {
            f.restored = false;
            f.shown = value.to_string();
            input.update(cx, |i, cx| i.set_text(value, cx));
        }
        input
    }

    /// `settings_field` as a page's own (`FieldInput`): Esc puts back what it shows and keeps Settings open, then
    /// `cancel` runs.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn settings_field_reverting(
        &mut self,
        id: &str,
        value: &str,
        placeholder: &str,
        commit: Commit,
        cancel: Option<Cancel>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        let input = self.settings_field(id, value, placeholder, commit, None, window, cx);
        let f = self.settings_ui.fields.get_mut(id).expect("just made");
        if f.cancel.is_none() {
            input.update(cx, |i, _| i.set_claim_escape());
        }
        f.cancel = Some(cancel.unwrap_or_else(|| Rc::new(|_, _| {})));
        input
    }

    /// `settings_field` as a form's box: Enter commits it, as its button does; leaving it doesn't.
    pub(crate) fn settings_form_field(
        &mut self,
        id: &str,
        placeholder: &str,
        submit: Commit,
        draft: Option<Commit>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        let input = self.settings_field(id, "", placeholder, submit, draft, window, cx);
        self.settings_ui.fields.get_mut(id).expect("just made").enter_only = true;
        input
    }

    /// Another profile's settings are shown: an editor picker's Custom being typed was the last one's.
    pub(crate) fn settings_profile_switched(&mut self) {
        for id in self.settings_ui.editor_custom.drain().map(|(id, _)| id).collect::<Vec<_>>() {
            self.settings_ui.fields.remove(&format!("{id}-custom"));
        }
    }

    /// The field shows its value again at the next frame it isn't focused, whatever it was given last.
    pub(crate) fn settings_forget_shown(&mut self, id: &str) {
        if let Some(f) = self.settings_ui.fields.get_mut(id) {
            f.shown = "\0".into();
        }
    }

    /// A page's own Tab stop, by its key: the same one each frame.
    pub(crate) fn settings_stop(&mut self, key: &str, cx: &mut Context<Self>) -> FocusHandle {
        if let Some(f) = self.settings_ui.item_stops.get(key) {
            return f.clone();
        }
        let f = cx.focus_handle().tab_stop(true);
        self.settings_ui.item_stops.insert(key.to_string(), f.clone());
        f
    }

    /// Changes the settings, saves them through the core, and applies what changed (web: `setSettings`).
    pub(crate) fn set_settings(&mut self, change: impl FnOnce(&mut Value), cx: &mut Context<Self>) {
        if self.settings.is_null() {
            return;
        }
        change(&mut self.settings);
        if !cfg!(test) {
            self.save_settings();
        }
        self.settings_changed(cx);
        cx.notify();
    }

    /// One save at a time, the latest waiting for it (web: debounced): two on their way at once could land in either
    /// order, and the core keeps whichever lands last.
    fn save_settings(&mut self) {
        let saves = self.settings_ui.saves.clone();
        {
            let mut s = saves.lock().unwrap_or_else(|e| e.into_inner());
            s.0 = Some(self.settings.clone());
            if s.1 {
                return;
            }
            s.1 = true;
        }
        let api = self.api.clone();
        self.rt.spawn(async move {
            loop {
                let next = {
                    let mut s = saves.lock().unwrap_or_else(|e| e.into_inner());
                    let next = s.0.take();
                    s.1 = next.is_some();
                    next
                };
                let Some(settings) = next else { break };
                if let Ok(req) =
                    crate::write::request_of(crate::write::call("saveSettings", json!({ "settings": settings })))
                {
                    api.dispatch(req).await.ok();
                }
            }
        });
    }

    /// Fields that a close takes along: nothing to do beyond what their blur did.
    fn settings_commit_all(&mut self, _cx: &mut Context<Self>) {}

    /// What the settings say now, applied.
    pub(crate) fn settings_changed(&mut self, cx: &mut Context<Self>) {
        self.sync_theme(cx);
        self.sync_effects(cx);
        self.sync_remote_enabled();
    }

    /// The theme the settings name for the system's mode now (or Settings › Theme's mode tab's, while it's open), resolved
    /// against the custom ones (web: `bindThemeToSettings`).
    pub(crate) fn sync_theme(&mut self, cx: &mut Context<Self>) {
        let id = theme::shown_theme_id(&self.settings, theme::page_dark());
        let def = theme::theme_def(id, &self.settings["customThemes"]);
        let editor_before = theme::applied().editor_theme.clone();
        if theme::apply(def) {
            self.theme_shown(editor_before != theme::applied().editor_theme, cx);
        }
    }

    /// The colours on screen changed: everything redraws, and what's built from colours is built again.
    fn theme_shown(&mut self, recolour_files: bool, cx: &mut Context<Self>) {
        self.colours_cache.borrow_mut().clear();
        if recolour_files {
            self.recolour_open_files(cx);
        }
        cx.refresh_windows();
    }

    /// The token colours of what's open come from the theme: each open file's read again, keeping what's unsaved.
    fn recolour_open_files(&mut self, cx: &mut Context<Self>) {
        let repos: Vec<u32> = self.tabs.iter().filter(|t| !t.is_open_tab()).map(|t| t.id).collect();
        for repo in repos {
            self.recolour_file(repo, cx);
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// The app of three rows with Settings open on `page`, its settings and profile these.
    pub(crate) fn open_on(
        page: &str,
        settings: Value,
        profile: Value,
        cx: &mut TestAppContext,
    ) -> (WindowHandle<GitVolt>, VisualTestContext, tokio::runtime::Runtime) {
        let (window, mut cx, runtime) = crate::app::tests::with_rows(cx, 3);
        let page = page.to_string();
        window
            .update(&mut cx, |v, window, cx| {
                v.settings = settings;
                v.profile = profile;
                v.tabs[0].info = json!({ "commonDir": "/fixture/.git" });
                v.show_settings(None, window, cx);
                v.settings_ui.page = page;
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        (window, cx, runtime)
    }

    /// Gives the keyboard to a page's own stop.
    pub(crate) fn focus_stop(window: &WindowHandle<GitVolt>, key: &str, cx: &mut VisualTestContext) {
        window
            .update(cx, |v, window, cx| {
                let f = v.settings_stop(key, cx);
                window.focus(&f, cx);
            })
            .unwrap();
        cx.run_until_parked();
    }

    pub(crate) fn stop_focused(window: &WindowHandle<GitVolt>, key: &str, cx: &mut VisualTestContext) -> bool {
        window.update(cx, |v, window, cx| v.settings_stop(key, cx).is_focused(window)).unwrap()
    }

    /// A field of the page, by its id.
    pub(crate) fn field(window: &WindowHandle<GitVolt>, id: &str, cx: &mut VisualTestContext) -> Entity<TextInput> {
        window.read_with(cx, |v, _| v.settings_ui.fields[id].input.clone()).unwrap()
    }
}

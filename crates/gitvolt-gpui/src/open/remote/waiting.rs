//! A tab on a repository of another machine that isn't connected (`Tab::reconnect`): one a start or a profile brought back,
//! or whose connecting failed or was cancelled. It's an Open tab with a page of its own, which says what the tab is and
//! waits for Connect: until then nothing contacts the machine, whether the tab's shown, clicked or in the background.

use super::super::view::{error_text, heading, open_btn, section_box};
use super::view::{no_exec_ask, remote_section};
use super::{connection_key, machine_of, optin, place_of};
use crate::app::{GitVolt, Tab, icon};
use crate::theme;
use crate::ui::controls::tabbable;
use crate::ui::tooltip::tip;
use gitvolt_core::settings::RemoteTransport;
use gpui::prelude::*;
use gpui::*;
use serde_json::Value;

pub(crate) const NOT_CONNECTED: &str = "Not connected";
pub(crate) const CONNECT: &str = "Connect";
pub(crate) const EDIT: &str = "Edit connection…";

impl Tab {
    /// Waiting for Connect: its repository's place, `host:path`.
    pub(crate) fn waiting_place(&self) -> Option<String> {
        self.reconnect.as_ref().map(place_of)
    }

    /// Its repository's path on the machine it isn't connected to.
    pub(crate) fn waiting_path(&self) -> Option<&str> {
        self.reconnect.as_ref()?["path"].as_str()
    }

    /// `host:name`, for the title.
    pub(crate) fn waiting_title(&self) -> Option<String> {
        let c = self.reconnect.as_ref()?;
        Some(format!("{}:{}", machine_of(c), crate::os_path::basename(self.waiting_path()?)))
    }

    /// Its start in progress, if any, stops: its ssh or docker ends with it.
    pub(crate) fn stop_connecting(&self) {
        if let Some(task) = self.open_screen.as_ref().and_then(|s| s.remote.task.as_ref()) {
            task.abort();
        }
    }

    /// Waiting no more: Connect was pressed, here or on another tab of its machine.
    pub(crate) fn connecting(&self) -> bool {
        self.reconnect.is_some() && self.open_screen.as_ref().is_some_and(|s| s.remote.busy.is_some())
    }
}

impl GitVolt {
    /// A tab on the repository `saved` (`RemoteConnection`) says, not connected and not in the strip yet.
    pub(crate) fn new_waiting_tab(&mut self, saved: Value, alias: Option<String>, cx: &mut Context<Self>) -> Tab {
        let id = self.next_open_id();
        let mut tab = Tab::new(id, SharedString::default(), cx);
        tab.open_screen = Some(Box::new(crate::open::OpenScreen::new(id, cx)));
        tab.alias = alias;
        tab.reconnect = Some(saved);
        tab.relabel();
        tab
    }

    /// Connect: the tab becomes its repository, and the others waiting for the same machine theirs.
    pub(crate) fn connect_waiting(&mut self, id: u32, cx: &mut Context<Self>) {
        let saved = self.tabs.iter().find(|t| t.id == id && !t.connecting()).and_then(|t| t.reconnect.clone());
        let Some(saved) = saved else { return };
        self.open_saved_connection(id, saved, cx);
        let windows = self.api.windows_remotes();
        if let Some(f) = self.remote_form_mut(id).filter(|f| f.busy.is_none() && f.error.is_none()) {
            // It didn't start: what's saved can't be used by this version.
            f.error = f.fields(windows, cx).problem();
        }
    }

    /// The user just allowed the machine `key` is: the other tabs waiting for it open through the same connection, each in
    /// its place. Not one whose connection is being edited.
    pub(super) fn connect_others(&mut self, key: &str, cx: &mut Context<Self>) {
        let waiting = |t: &&Tab| !t.connecting() && t.open_screen.as_ref().is_some_and(|s| !s.remote.editing);
        let others: Vec<(u32, Value)> = self
            .tabs
            .iter()
            .filter(waiting)
            .filter_map(|t| Some((t.id, t.reconnect.clone()?)))
            .filter(|(_, c)| connection_key(c).as_deref() == Some(key))
            .collect();
        let how = self.reached.get(key).cloned();
        for (id, mut saved) in others {
            // The agent's folder that worked, rather than one that asks again at the next start.
            if let Some(how) = &how {
                saved["folder"] = how["folder"].clone();
                saved["keep"] = how["keep"].clone();
            }
            self.fill_remote(id, &saved, cx);
            if let Some(f) = self.remote_form_mut(id) {
                f.follows = true;
            }
            self.start_remote(id, false, cx);
        }
    }

    /// "Edit connection…": the Remote box's form, filled in, under what the tab is; and back.
    pub(crate) fn edit_waiting(&mut self, id: u32, on: bool, cx: &mut Context<Self>) {
        let Some(saved) = self.tabs.iter().find(|t| t.id == id).and_then(|t| t.reconnect.clone()) else { return };
        let Some(f) = self.remote_form_mut(id) else { return };
        f.editing = on;
        if f.busy.is_none() {
            self.fill_remote(id, &saved, cx);
        }
        if on {
            self.load_ssh_hosts(id, cx);
            let field = self.remote_form_mut(id).map(|f| match f.transport {
                RemoteTransport::Ssh => f.host.clone(),
                _ => f.container.clone(),
            });
            self.focus_next_frame = field.map(|i| i.read(cx).focus.clone());
        }
        cx.notify();
    }

    /// Each frame: the keyboard goes to Connect as a waiting tab comes up, so Enter connects, and back to the app from a
    /// Connect that went.
    pub(crate) fn waiting_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let enabled = self.remote_enabled();
        let tab = self.tabs.get_mut(self.active).filter(|t| enabled && t.reconnect.is_some());
        let now = tab.and_then(|t| {
            let f = &mut t.open_screen.as_mut()?.remote;
            (!f.editing).then(|| (t.id, f.stop("connect", cx)))
        });
        if now.as_ref().map(|n| n.0) == self.waiting_shown.as_ref().map(|w| w.0) {
            return;
        }
        // Theirs until they close: this runs again then.
        let taken = self.settings_ui.open
            || self.strip_ui.renaming.is_some()
            || crate::ui::menu::is_open(cx)
            || !crate::ui::modal::ids(cx).is_empty();
        if now.is_some() && taken {
            return;
        }
        let was = std::mem::replace(&mut self.waiting_shown, now.clone());
        if let Some((_, connect)) = now {
            self.strip_keys_off();
            window.focus(&connect, cx);
        } else if was.is_some_and(|(_, connect)| connect.is_focused(window)) {
            window.focus(&self.focus, cx);
        }
    }
}

/// The page of Open tab `id`, waiting to be connected.
pub(crate) fn page(this: &mut GitVolt, id: u32, window: &Window, cx: &mut Context<GitVolt>) -> AnyElement {
    let enabled = this.remote_enabled();
    let Some(tab) = this.tabs.iter().find(|t| t.id == id) else { return div().into_any_element() };
    let Some(saved) = tab.reconnect.clone() else { return div().into_any_element() };
    let name = tab.name.clone();
    let editing = tab.open_screen.as_ref().is_some_and(|s| s.remote.editing);
    let plain = enabled && !editing;
    // The boxes under it have a caption and a (?) of their own.
    let caption = plain.then(|| heading(optin::CAPTION).child(optin::help(this, id, window, cx)));
    let busy = this.remote_form_mut(id).and_then(|f| f.busy.clone()).filter(|_| plain);
    let state = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .min_h(px(20.))
        .text_color(theme::text_secondary())
        .children(busy.is_some().then(|| crate::commit_box::spinner("waiting-spin", 14., theme::text_secondary())))
        .child(div().flex_1().min_w_0().child(busy.clone().unwrap_or_else(|| NOT_CONNECTED.into())));
    let glyph = if saved["transport"] == "docker" || saved["transport"] == "podman" { "boxes" } else { "server" };
    let what = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(12.))
        .child(icon(glyph, 24., theme::text_secondary()).flex_none())
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(div().truncate().text_size(px(16.)).text_color(theme::text_selected()).child(name))
                .child(div().text_color(theme::text_secondary()).child(place_of(&saved))),
        );
    let card = section_box("waiting-box")
        .flex_none()
        .pt(px(12.))
        .gap(px(8.))
        .children(caption)
        .child(crate::ui::anchor("waiting-what", what))
        .child(crate::ui::anchor("waiting-state", state))
        .when(plain, |d| d.child(actions(this, id, &saved, cx)).children(trouble(this, id, window, cx)))
        .when(enabled && editing, |d| d.child(back(this, id, cx)));
    let below = (!plain).then(|| remote_section(this, id, window, cx));
    div()
        .id("waiting-page")
        .key_context("OpenScreen")
        .on_action(|_: &crate::ui::modal::FocusNext, window, cx| window.focus_next(cx))
        .on_action(|_: &crate::ui::modal::FocusPrev, window, cx| window.focus_prev(cx))
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(28.))
        // As high whatever's in the page, so nothing moves as it connects.
        .pt(px(if plain { 96. } else { 20. }))
        .pb(px(20.))
        .bg(theme::app_bg())
        .child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .w_full()
                .max_w(px(560.))
                .mx_auto()
                .gap(px(16.))
                .child(card)
                .children(below),
        )
        .into_any_element()
}

/// Connect (Cancel in its place while it does) and "Edit connection…".
fn actions(this: &mut GitVolt, id: u32, saved: &Value, cx: &mut Context<GitVolt>) -> Div {
    let key = connection_key(saved);
    let others = this
        .tabs
        .iter()
        .filter(|t| t.id != id && t.reconnect.as_ref().is_some_and(|c| connection_key(c) == key))
        .count();
    let machine = machine_of(saved);
    let more = match others {
        0 => String::new(),
        1 => ", and the other tab waiting for it".into(),
        n => format!(", and the {n} other tabs waiting for it"),
    };
    let Some(f) = this.remote_form_mut(id) else { return div() };
    let (idle, asking) = (f.busy.is_none(), f.no_exec.is_some());
    let (connect_focus, edit_focus) = (f.stop("connect", cx), f.stop("edit", cx));
    let press = move |this: &mut GitVolt, cx: &mut Context<GitVolt>| match idle {
        true => this.connect_waiting(id, cx),
        false => this.cancel_remote(id, cx),
    };
    let (w, enabled) = (cx.weak_entity(), !asking);
    let connect = open_btn("waiting-connect", idle, enabled)
        .min_w(px(84.))
        .justify_center()
        .child(if idle { CONNECT } else { "Cancel" })
        .when(enabled, |d| d.on_click(cx.listener(move |this, _, _, cx| press(this, cx))));
    let connect = tabbable(connect, &connect_focus, move |_, cx| {
        // An Enter still held from what brought the tab up (the palette, the strip) isn't a press here.
        if enabled && !crate::zoom::key_held() {
            w.update(cx, |this, cx| press(this, cx)).ok();
        }
    });
    let said =
        if idle { format!("Connect to {machine}: opens this repository{more}") } else { "Stop connecting".into() };
    let w = cx.weak_entity();
    let edit = open_btn("waiting-edit", false, idle)
        .child(EDIT)
        .when(idle, |d| d.on_click(cx.listener(move |this, _, _, cx| this.edit_waiting(id, true, cx))));
    let edit = tabbable(edit, &edit_focus, move |_, cx| {
        if idle {
            w.update(cx, |this, cx| this.edit_waiting(id, true, cx)).ok();
        }
    });
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .mt(px(4.))
        .child(crate::ui::anchor("waiting-connect", tip(said, connect)))
        .child(crate::ui::anchor("waiting-edit", tip("Change the machine, the path or the agent's options", edit)))
}

/// Under the buttons, which stay where they are: why it isn't connected, or the `noexec` question.
fn trouble(this: &mut GitVolt, id: u32, window: &Window, cx: &mut Context<GitVolt>) -> Vec<AnyElement> {
    let Some(f) = this.remote_form_mut(id) else { return Vec::new() };
    let error = f.error.clone();
    let ask = f.no_exec.clone().map(|folder| no_exec_ask(f, folder, id, window, cx).into_any_element());
    ask.into_iter().chain(error.map(|e| crate::ui::anchor("waiting-error", error_text(e)).into_any_element())).collect()
}

/// From the form back to the page: what's typed and not connected goes.
fn back(this: &mut GitVolt, id: u32, cx: &mut Context<GitVolt>) -> Div {
    let Some(f) = this.remote_form_mut(id) else { return div() };
    let focus = f.stop("back", cx);
    let w = cx.weak_entity();
    let button = open_btn("waiting-back", false, true)
        .child(icon("arrow-left", 14., theme::text_selected()))
        .child("Back")
        .on_click(cx.listener(move |this, _, _, cx| this.edit_waiting(id, false, cx)));
    let button = tabbable(button, &focus, move |_, cx| {
        w.update(cx, |this, cx| this.edit_waiting(id, false, cx)).ok();
    });
    let back = crate::ui::anchor("waiting-back", tip("Leave the connection as it was", button));
    div().flex().flex_none().child(back)
}

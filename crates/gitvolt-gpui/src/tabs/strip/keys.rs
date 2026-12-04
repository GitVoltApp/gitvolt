//! The strip's keyboard (`TabBar.tsx`'s roving focus): a press on a tab or a chip gives it the keyboard; ←/→ (wrapping),
//! Home and End move it among the tabs and chips without switching tabs, Enter or Space switches to the tab or folds the
//! group, the menu key and Shift+F10 open its menu. Ctrl+Tab and the like stay global.

use crate::app::GitVolt;
use gpui::*;

/// `nextTabFocus`: where ←, →, Home or End go from `from` of `count` stops, wrapping; `None` for another key.
pub(super) fn next_stop(count: usize, from: usize, key: &str) -> Option<usize> {
    if count == 0 {
        return None;
    }
    match key {
        "right" => Some((from + 1) % count),
        "left" => Some((from + count - 1) % count),
        "home" => Some(0),
        "end" => Some(count - 1),
        _ => None,
    }
}

impl GitVolt {
    /// The strip's stop with the keyboard (`tab:<state id>` or `chip:<group id>`), for its ring.
    pub(crate) fn strip_keys(&self) -> Option<&str> {
        self.strip_ui.keys.as_deref()
    }

    /// The keyboard leaves the strip: a press elsewhere, or another area taking it.
    pub(crate) fn strip_keys_off(&mut self) {
        self.strip_ui.keys = None;
    }

    /// A key the app's actions have first (↑, ↓, Esc): the strip's while it has the keyboard.
    pub(crate) fn strip_takes(&mut self, key: &'static str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.strip_ui.keys.is_some() && Keystroke::parse(key).is_ok_and(|k| self.strip_key(&k, window, cx))
    }

    /// A key while a tab or a chip has the keyboard. Whether it took it.
    pub(crate) fn strip_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(at) = self.strip_ui.keys.clone() else { return false };
        if self.strip_ui.renaming.is_some() || self.strip_ui.drag.is_some() {
            return false;
        }
        if self.strip_ui.list_keys.is_some() {
            return self.group_list_key(k, cx);
        }
        // ↓ on a chip opens its list, the keyboard on the first row (`GroupChip.tsx`).
        if let Some(id) = at.strip_prefix("chip:")
            && k.key == "down"
            && !k.modifiers.modified()
        {
            self.strip_ui.list = Some(id.to_string());
            self.strip_ui.list_gen += 1;
            self.strip_ui.list_keys = Some(0);
            cx.notify();
            return true;
        }
        let active = self.tabs.get(self.active).map(|t| t.state_id.clone());
        let stops = self.strip().items(active.as_deref());
        let Some(from) = stops.iter().position(|s| *s == at) else {
            self.strip_ui.keys = None;
            return false;
        };
        let tab = at.strip_prefix("tab:").and_then(|s| self.tabs.iter().position(|t| t.state_id == s));
        if crate::menus::is_menu_key(k) {
            match (at.strip_prefix("chip:"), tab) {
                (Some(id), _) => self.open_group_menu(id.to_string(), format!("tab-group:{id}").into(), window, cx),
                (None, Some(i)) => {
                    let Some(bounds) = crate::ui::Ui::get(cx).anchor(&format!("tabx:{i}")) else { return true };
                    let weak = cx.weak_entity();
                    let rows = self.tab_rows(i, &weak);
                    let target = format!("tab:{}", self.tabs[i].id);
                    crate::menus::open_for_row(target, rows, bounds, px(0.), window, cx);
                }
                _ => {}
            }
            return true;
        }
        // The arrows, Home and End move with a modifier too (`rove` reads the key alone); a shortcut took its own first.
        if let Some(to) = next_stop(stops.len(), from, &k.key) {
            self.strip_ui.keys = Some(stops[to].clone());
            self.strip_show(&stops[to], cx);
            cx.notify();
            return true;
        }
        if k.modifiers.modified() {
            return false;
        }
        match k.key.as_str() {
            "enter" | "space" => match (at.strip_prefix("chip:"), tab) {
                (Some(id), _) => self.toggle_tab_group(id, cx),
                (None, Some(i)) => {
                    self.active = i;
                    self.save_tabs(cx);
                    cx.notify();
                }
                _ => {}
            },
            // Tab leaves the strip, as it leaves the tab that had the focus.
            "tab" => {
                self.strip_ui.keys = None;
                cx.notify();
                return false;
            }
            _ => return false,
        }
        true
    }

    /// A key while the chip's list has the keyboard (`GroupTabList`): ↑/↓ wrap, Home and End, Enter or Space switches to the
    /// row's tab, Esc and Tab go back to the chip. Every key is the list's.
    fn group_list_key(&mut self, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(at) = self.strip_ui.list_keys else { return false };
        let rows = self.group_list_tabs();
        let n = rows.len();
        let back = |this: &mut Self| {
            this.strip_ui.list = None;
            this.strip_ui.list_keys = None;
        };
        match k.key.as_str() {
            _ if n == 0 => back(self),
            "down" => self.strip_ui.list_keys = Some((at + 1) % n),
            "up" => self.strip_ui.list_keys = Some((at + n - 1) % n),
            "home" => self.strip_ui.list_keys = Some(0),
            "end" => self.strip_ui.list_keys = Some(n - 1),
            "enter" | "space" => {
                back(self);
                self.active = rows[at.min(n - 1)];
                self.save_tabs(cx);
            }
            "escape" | "tab" => back(self),
            _ => {}
        }
        cx.notify();
        true
    }

    /// The tabs of the group whose list shows, by index, in its order.
    pub(super) fn group_list_tabs(&self) -> Vec<usize> {
        let Some(id) = self.strip_ui.list.as_deref() else { return Vec::new() };
        let groups = self.profile["tabGroups"].as_array().into_iter().flatten();
        let Some(g) = groups.into_iter().find(|g| g["id"] == id) else { return Vec::new() };
        g["tabs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| self.tabs.iter().position(|x| t == x.state_id.as_str()))
            .collect()
    }

    /// Scrolls the strip so `key`'s stop is in view, as a focused tab is.
    fn strip_show(&mut self, key: &str, cx: &mut Context<Self>) {
        let ui = crate::ui::Ui::get(cx);
        let (Some(view), Some(item)) = (ui.anchor("strip-view"), ui.anchor(&format!("strip:{key}"))) else { return };
        let handle = &self.strip_ui.handle;
        let mut offset = handle.offset();
        if item.left() < view.left() {
            offset.x += view.left() - item.left();
        } else if item.right() > view.right() {
            offset.x -= item.right() - view.right();
        } else {
            return;
        }
        handle.set_offset(offset);
    }
}

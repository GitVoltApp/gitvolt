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

    /// A key while a tab or a chip has the keyboard. Whether it took it.
    pub(crate) fn strip_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(at) = self.strip_ui.keys.clone() else { return false };
        if self.strip_ui.renaming.is_some() || self.strip_ui.drag.is_some() {
            return false;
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
        if k.modifiers.modified() {
            return false;
        }
        if let Some(to) = next_stop(stops.len(), from, &k.key) {
            self.strip_ui.keys = Some(stops[to].clone());
            self.strip_show(&stops[to], cx);
            cx.notify();
            return true;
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

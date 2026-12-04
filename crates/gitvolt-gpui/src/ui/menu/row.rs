//! A menu's rows (`ui/src/menu/types.ts`): actions with their variants, submenus, headers and notes, and stepping over them.

use super::{NOTE_LINE_H, NOTE_PAD_Y, ROW_H, Run, SEP_H};
use gpui::*;
use std::rc::Rc;

/// An icon-only or short-label button at a row's right end.
#[derive(Clone)]
pub(crate) struct Variant {
    pub(crate) id: SharedString,
    pub(crate) label: Option<SharedString>,
    pub(crate) icon: Option<&'static str>,
    pub(crate) tooltip: SharedString,
    pub(crate) run: Run,
    pub(crate) disabled: Option<SharedString>,
}

#[derive(Clone)]
pub(crate) struct ActionRow {
    pub(crate) id: SharedString,
    pub(crate) label: SharedString,
    pub(super) icon: &'static str,
    pub(crate) tooltip: SharedString,
    pub(crate) run: Run,
    pub(crate) variants: Vec<Variant>,
    /// The variant the row itself runs: lit while the row's body has the pointer or the keyboard.
    pub(crate) default_variant: Option<SharedString>,
    /// Why it can't be used: greyed, with this as its tooltip.
    pub(crate) disabled: Option<SharedString>,
    pub(super) shortcut: Option<SharedString>,
    pub(super) swatch: Option<Hsla>,
    pub(super) dot: Option<(Hsla, bool)>,
    /// A choice among its siblings: a radio instead of the icon, green when it's the one.
    pub(super) radio: Option<bool>,
    /// In its own colour, in bold, with no icon's place: a dropdown's named options.
    pub(super) tint: Option<Hsla>,
}

#[derive(Clone)]
pub(crate) enum MenuRow {
    Action(ActionRow),
    Submenu {
        id: SharedString,
        label: SharedString,
        icon: &'static str,
        tooltip: SharedString,
        rows: Rc<Vec<MenuRow>>,
        initial: Option<SharedString>,
    },
    /// Names what the menu is about; not focusable.
    Header {
        id: SharedString,
        label: SharedString,
        detail: Option<SharedString>,
        swatch: Option<Hsla>,
    },
    /// A line or `lines` of small text on what the rows below choose.
    Note {
        label: SharedString,
        lines: u8,
    },
    Separator,
}

/// The reason a row not ported yet stays disabled.
pub(crate) const NOT_YET: &str = "Not in this build yet";

impl MenuRow {
    pub(crate) fn action(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        icon: &'static str,
        tooltip: impl Into<SharedString>,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        MenuRow::Action(ActionRow {
            id: id.into(),
            label: label.into(),
            icon,
            tooltip: tooltip.into(),
            run: Rc::new(run),
            variants: Vec::new(),
            default_variant: None,
            disabled: None,
            shortcut: None,
            swatch: None,
            dot: None,
            radio: None,
            tint: None,
        })
    }

    /// In its place, greyed: its action needs what isn't ported yet.
    pub(crate) fn pending(id: impl Into<SharedString>, label: impl Into<SharedString>, icon: &'static str) -> Self {
        MenuRow::action(id, label, icon, SharedString::default(), |_, _| {}).disabled(NOT_YET)
    }

    pub(crate) fn submenu(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        icon: &'static str,
        tooltip: impl Into<SharedString>,
        rows: Vec<MenuRow>,
    ) -> Self {
        MenuRow::Submenu {
            id: id.into(),
            label: label.into(),
            icon,
            tooltip: tooltip.into(),
            rows: Rc::new(rows),
            initial: None,
        }
    }

    pub(crate) fn header(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        MenuRow::Header { id: id.into(), label: label.into(), detail: None, swatch: None }
    }

    pub(crate) fn note(label: impl Into<SharedString>, lines: u8) -> Self {
        MenuRow::Note { label: label.into(), lines }
    }

    pub(crate) fn radio(mut self, on: bool) -> Self {
        if let MenuRow::Action(a) = &mut self {
            a.radio = Some(on);
        }
        self
    }

    pub(crate) fn disabled(mut self, why: impl Into<SharedString>) -> Self {
        if let MenuRow::Action(a) = &mut self {
            a.disabled = Some(why.into());
        }
        self
    }

    pub(crate) fn disabled_if(self, why: Option<impl Into<SharedString>>) -> Self {
        match why {
            Some(w) => self.disabled(w),
            None => self,
        }
    }

    pub(crate) fn shortcut(mut self, chord: impl Into<SharedString>) -> Self {
        if let MenuRow::Action(a) = &mut self {
            a.shortcut = Some(chord.into());
        }
        self
    }

    pub(crate) fn tint(mut self, color: Hsla) -> Self {
        if let MenuRow::Action(a) = &mut self {
            a.tint = Some(color);
        }
        self
    }

    /// The row's icon is this colour's dot, ringed when it's the current one.
    pub(crate) fn dot(mut self, color: Hsla, current: bool) -> Self {
        if let MenuRow::Action(a) = &mut self {
            a.dot = Some((color, current));
        }
        self
    }

    pub(crate) fn swatch(mut self, color: Hsla) -> Self {
        match &mut self {
            MenuRow::Action(a) => a.swatch = Some(color),
            MenuRow::Header { swatch, .. } => *swatch = Some(color),
            _ => {}
        }
        self
    }

    /// A header's secondary text, at its end.
    pub(crate) fn detail(mut self, text: impl Into<SharedString>) -> Self {
        if let MenuRow::Header { detail, .. } = &mut self {
            *detail = Some(text.into());
        }
        self
    }

    pub(crate) fn variants(mut self, variants: Vec<Variant>, default_variant: Option<&str>) -> Self {
        if let MenuRow::Action(a) = &mut self {
            a.variants = variants;
            a.default_variant = default_variant.map(|d| SharedString::from(d.to_string()));
        }
        self
    }

    pub(super) fn id(&self) -> Option<&SharedString> {
        match self {
            MenuRow::Action(a) => Some(&a.id),
            MenuRow::Submenu { id, .. } | MenuRow::Header { id, .. } => Some(id),
            MenuRow::Note { .. } | MenuRow::Separator => None,
        }
    }

    pub(super) fn enabled(&self) -> bool {
        match self {
            MenuRow::Action(a) => a.disabled.is_none(),
            MenuRow::Submenu { .. } => true,
            MenuRow::Header { .. } | MenuRow::Note { .. } | MenuRow::Separator => false,
        }
    }

    pub(super) fn interactive(&self) -> bool {
        matches!(self, MenuRow::Action(_) | MenuRow::Submenu { .. })
    }

    pub(super) fn tip(&self) -> SharedString {
        match self {
            MenuRow::Action(a) => a.disabled.clone().unwrap_or_else(|| a.tooltip.clone()),
            MenuRow::Submenu { tooltip, .. } => tooltip.clone(),
            _ => SharedString::default(),
        }
    }

    pub(super) fn height(&self) -> f32 {
        match self {
            MenuRow::Separator => SEP_H,
            MenuRow::Note { lines, .. } => NOTE_PAD_Y + *lines as f32 * NOTE_LINE_H,
            _ => ROW_H,
        }
    }
}

pub(super) fn first_enabled(rows: &[MenuRow]) -> usize {
    rows.iter().position(MenuRow::enabled).unwrap_or(0)
}

pub(super) fn start_index(rows: &[MenuRow], initial: Option<&str>) -> usize {
    let at = initial.and_then(|i| rows.iter().position(|r| r.id().is_some_and(|id| id.as_ref() == i)));
    match at {
        Some(i) if rows[i].enabled() => i,
        // Of a choice's rows, the one that's chosen.
        _ => rows
            .iter()
            .position(|r| matches!(r, MenuRow::Action(a) if a.radio == Some(true)))
            .unwrap_or_else(|| first_enabled(rows)),
    }
}

pub(super) fn step(rows: &[MenuRow], from: usize, down: bool) -> usize {
    let n = rows.len();
    for i in 1..=n {
        let j = if down { (from + i) % n } else { (from + n - i % n) % n };
        if rows[j].enabled() {
            return j;
        }
    }
    from
}

/// A menu as a test reads it (web: the tests' `labels`): each action's label, with `[why]` when it's greyed.
#[cfg(test)]
pub(crate) fn labels(rows: &[MenuRow]) -> Vec<String> {
    rows.iter()
        .filter_map(|r| match r {
            MenuRow::Action(a) => Some(match &a.disabled {
                Some(why) => format!("{} [{why}]", a.label),
                None => a.label.to_string(),
            }),
            _ => None,
        })
        .collect()
}

/// The action row `id`, for a test to read or run.
#[cfg(test)]
pub(crate) fn action<'a>(rows: &'a [MenuRow], id: &str) -> Option<&'a ActionRow> {
    rows.iter().find_map(|r| match r {
        MenuRow::Action(a) if a.id.as_ref() == id => Some(a),
        _ => None,
    })
}

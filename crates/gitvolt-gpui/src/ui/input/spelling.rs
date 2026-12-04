//! A field's spell check (`TextInput::spell_check`): which words on its visible lines are misspelled, the squiggle under
//! them, and the right-click menu, which a field without spell check has too.

use super::buffer::EditKind;
use super::{Laid, TextInput};
use crate::spell::{self, words};
use crate::ui::menu::{self, MenuRow};
use gpui::*;
use ropey::Rope;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

/// Chromium's spelling squiggle, measured on 1.8.1 at 120 %: red, a wave 7 device pixels long and 3 high, its middle 3.25
/// below the baseline, its line 1.5 wide.
const WAVE_PERIOD: f32 = 7. / 1.2;
const WAVE_HEIGHT: f32 = 3. / 1.2;
const WAVE_BELOW: f32 = 3.25 / 1.2;
const WAVE_COLOR: u32 = 0xff0000;
const WAVE_WIDTH: f32 = 1.5 / 1.2;

#[derive(Default)]
pub(super) struct Spelling {
    /// What `misspelled` was worked out for: the text's version, the visible lines, the user's words' version.
    key: Option<(u64, Range<usize>, u64)>,
    /// Each visible line's misspelled words, by its text and whether it's code: an edit re-checks its own line only, a
    /// scroll the lines it brings in.
    lines: HashMap<(bool, String), Rc<[Range<usize>]>>,
    /// The misspelled words on the visible lines, in the text's bytes.
    pub(super) misspelled: Vec<Range<usize>>,
    /// The last change was typed (or deleted) at the caret: the word there isn't marked until the caret leaves it, as
    /// Chromium waits for a word to be finished.
    pub(super) typing: bool,
}

impl Spelling {
    /// Works out the misspelled words on lines `visible` (logical lines, by index) of `text`, unless that's done.
    pub(super) fn refresh(
        &mut self,
        text: &Rope,
        version: u64,
        visible: Range<usize>,
        words_version: u64,
        check: &dyn Fn(&str) -> bool,
    ) {
        let key = (version, visible.clone(), words_version);
        if self.key.as_ref() == Some(&key) {
            return;
        }
        if self.key.as_ref().is_some_and(|k| k.2 != words_version) {
            self.lines.clear();
        }
        self.key = Some(key);
        let mut fence = false;
        for line in text.lines().take(visible.start) {
            if words::starts_fence(line.chars()) {
                fence = !fence;
            }
        }
        let mut lines = HashMap::with_capacity(visible.len());
        self.misspelled.clear();
        for n in visible.start..visible.end.min(text.len_lines()) {
            let mut line = text.line(n).to_string();
            if line.ends_with('\n') {
                line.pop();
            }
            let fence_line = words::is_fence(&line);
            let code = fence || fence_line;
            if fence_line {
                fence = !fence;
            }
            let start = text.line_to_byte(n);
            let key = (code, line);
            let found = self.lines.get(&key).cloned().unwrap_or_else(|| {
                if code {
                    Rc::from([])
                } else {
                    words::words(&key.1).into_iter().filter(|r| !check(&key.1[r.clone()])).collect()
                }
            });
            self.misspelled.extend(found.iter().map(|r| start + r.start..start + r.end));
            lines.insert(key, found);
        }
        self.lines = lines;
    }

    /// The marked words: all the misspelled ones but the one being typed.
    pub(super) fn shown(&self, caret: usize, focused: bool) -> impl Iterator<Item = &Range<usize>> {
        let typing = focused && self.typing;
        self.misspelled.iter().filter(move |r| !(typing && r.start <= caret && caret <= r.end))
    }

    /// The marked word at `index`: the one being typed has no squiggle, so no suggestions either.
    fn shown_at(&self, index: usize, caret: usize, focused: bool) -> Option<Range<usize>> {
        self.shown(caret, focused).find(|r| r.start <= index && index <= r.end).cloned()
    }
}

/// One squiggle: where it starts on its row's baseline, and how long it is.
pub(super) struct Squiggle {
    pub(super) start: Point<Pixels>,
    pub(super) width: Pixels,
}

/// The logical lines on screen: those between `scroll` and `scroll + height`.
pub(super) fn visible_lines(lines: &[Laid], line_h: Pixels, scroll: Pixels, height: Pixels) -> Range<usize> {
    let first = lines.iter().position(|l| l.y + l.line.size(line_h).height > scroll).unwrap_or(lines.len());
    let end = lines.iter().rposition(|l| l.y < scroll + height).map_or(first, |i| i + 1);
    first..end.max(first)
}

/// The squiggles under `ranges`, a piece for each visual row a word spans, in the text's own space (before scrolling).
pub(super) fn squiggles<'a>(
    lines: &[Laid],
    line_h: Pixels,
    ranges: impl Iterator<Item = &'a Range<usize>>,
) -> Vec<Squiggle> {
    let mut out = Vec::new();
    for r in ranges {
        let Some(l) = lines.iter().rev().find(|l| l.start <= r.start) else { continue };
        let layout = &l.line.unwrapped_layout;
        // As GPUI centres a line's glyphs in its height.
        let baseline = (line_h - layout.ascent - layout.descent) / 2. + layout.ascent;
        for (ix, row) in super::element::rows_of(&l.line).into_iter().enumerate() {
            let (a, b) = (r.start.max(l.start + row.start), r.end.min(l.start + row.end));
            if a >= b {
                continue;
            }
            let x0 = layout.x_for_index(row.start);
            let x_a = layout.x_for_index(a - l.start) - x0;
            let x_b = layout.x_for_index(b - l.start) - x0;
            out.push(Squiggle { start: point(x_a, l.y + line_h * ix as f32 + baseline), width: x_b - x_a });
        }
    }
    out
}

/// Chromium's wave under a word, from `start` on the baseline.
pub(super) fn paint_squiggle(start: Point<Pixels>, width: Pixels, window: &mut Window) {
    let mut path = PathBuilder::stroke(px(WAVE_WIDTH));
    let mid = start.y + px(WAVE_BELOW);
    let steps = ((width.as_f32() / WAVE_PERIOD) * 8.).ceil().max(2.) as usize;
    for i in 0..=steps {
        let x = width.as_f32() * i as f32 / steps as f32;
        let y = -(x / WAVE_PERIOD * std::f32::consts::TAU).cos() * WAVE_HEIGHT / 2.;
        let p = point(start.x + px(x), mid + px(y));
        if i == 0 { path.move_to(p) } else { path.line_to(p) }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, Hsla::from(rgb(WAVE_COLOR)));
    }
}

impl TextInput {
    /// Checks the field's text where it's on screen, after a layout: what the squiggles are under.
    pub(super) fn spell_refresh(&mut self, visible: Range<usize>, cx: &mut App) {
        if !self.spell_check || self.secret || self.read_only || self.disabled || self.buffer.is_empty() {
            self.spelling.misspelled.clear();
            return;
        }
        let Some(speller) = spell::speller(cx) else { return };
        self.spelling
            .refresh(&self.buffer.text, self.buffer.version(), visible, speller.version(), &|w| speller.check(w));
    }

    /// A right press: the word under the pointer is selected, unless it's in the selection, and the field's menu opens.
    pub(super) fn on_right_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        cx.stop_propagation();
        let focused = self.focus.is_focused(window);
        window.focus(&self.focus, cx);
        let at = self.index_at(e.position);
        let caret = self.buffer.caret();
        let misspelled = self.spell_check.then(|| self.spelling.shown_at(at, caret, focused)).flatten();
        let sel = self.buffer.sel.clone();
        if let Some(r) = misspelled.clone() {
            self.buffer.sel = r;
            self.buffer.reversed = false;
        } else if sel.is_empty() || at < sel.start || at > sel.end {
            let w = super::words::word_at(&self.buffer, at);
            if self.buffer.slice(w.clone()).chars().any(char::is_alphanumeric) {
                self.buffer.sel = w;
                self.buffer.reversed = false;
            } else {
                self.buffer.move_to(at);
            }
        }
        self.moved(cx);
        let rows = self.menu_rows(misspelled, cx);
        menu::open_context(rows, e.position, window, cx);
    }

    /// Chromium's menu for a field, as the CEF build keeps it: a misspelled word's suggestions and "Add to dictionary", then
    /// Cut, Copy, Paste and Select all.
    pub(super) fn menu_rows(&self, misspelled: Option<Range<usize>>, cx: &Context<Self>) -> Vec<MenuRow> {
        let weak = cx.entity().downgrade();
        let mut rows = Vec::new();
        let speller = spell::loaded().filter(|_| self.spell_check);
        if let (Some(r), Some(speller)) = (misspelled, speller) {
            let word = self.buffer.slice(r.clone()).to_string();
            let suggestions = speller.suggest(&word);
            for (i, s) in suggestions.iter().enumerate() {
                let (weak, r, s) = (weak.clone(), r.clone(), s.clone());
                rows.push(MenuRow::action(format!("spell.suggestion.{i}"), s.clone(), "", "", move |_, cx| {
                    weak.update(cx, |i, cx| i.edit(Some(r.clone()), &s, EditKind::Other, cx)).ok();
                }));
            }
            if !suggestions.is_empty() {
                rows.push(MenuRow::Separator);
            }
            rows.push(MenuRow::action("spell.add", "Add to dictionary", "", "", move |_, cx| {
                speller.add(&word);
                cx.refresh_windows();
            }));
            rows.push(MenuRow::Separator);
        } else if let Some(speller) = speller {
            let sel = self.buffer.selected().to_string();
            if speller.is_added(&sel) {
                rows.push(MenuRow::action("spell.remove", "Remove from dictionary", "", "", move |_, cx| {
                    speller.remove(&sel);
                    cx.refresh_windows();
                }));
                rows.push(MenuRow::Separator);
            }
        }
        let selected = !self.buffer.sel.is_empty() && !self.secret;
        let editable = !self.read_only;
        let pasteable = editable && cx.read_from_clipboard().and_then(|c| c.text()).is_some();
        let run = |f: fn(&mut TextInput, &mut Context<TextInput>)| {
            let weak = weak.clone();
            move |_: &mut Window, cx: &mut App| {
                weak.update(cx, f).ok();
            }
        };
        let read_only = (!editable).then_some("This field is read-only");
        let no_selection = (!selected).then_some("No text selected");
        // A page's text: Copy and Select all, as Chromium's menu on a page's selection has no Cut or Paste.
        if !self.plain {
            rows.push(
                MenuRow::action("edit.cut", "Cut", "", "", run(Self::cut))
                    .shortcut(crate::commands::display_chord("Mod+X"))
                    .disabled_if(read_only.or(no_selection)),
            );
        }
        rows.push(
            MenuRow::action("edit.copy", "Copy", "", "", run(Self::copy))
                .shortcut(crate::commands::display_chord("Mod+C"))
                .disabled_if(no_selection),
        );
        if !self.plain {
            rows.push(
                MenuRow::action("edit.paste", "Paste", "", "", run(Self::paste))
                    .shortcut(crate::commands::display_chord("Mod+V"))
                    .disabled_if(read_only.or((!pasteable).then_some("Nothing to paste"))),
            );
        }
        rows.push(
            MenuRow::action("edit.selectAll", "Select all", "", "", run(Self::select_everything))
                .shortcut(crate::commands::display_chord("Mod+A"))
                .disabled_if(self.buffer.is_empty().then_some("No text")),
        );
        rows
    }
}

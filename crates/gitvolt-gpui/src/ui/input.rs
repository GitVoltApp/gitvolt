//! A text field and a textarea: caret, selection, mouse and keyboard editing, word movement,
//! clipboard, undo, placeholder and IME through GPUI's `InputHandler` (`<input>` and `<textarea>` as
//! the web UI uses them). No caret blink: an idle app costs nothing.
//!
//! ```ignore
//! let input = cx.new(|cx| TextInput::new(cx).placeholder("Filter"));
//! cx.subscribe(&input, |this: &mut GitVolt, _, e: &InputEvent, cx| { .. }).detach();
//! div().child(input.clone())
//! ```
//!
//! `Buffer` is the editing model, pure and tested; `TextInput` is the entity that draws it and takes
//! the keys. Up, Down and Esc go on to the parent unless the owner claims them.

use crate::md::complete::{EmojiHit, Trigger};
use gpui::prelude::*;
use gpui::*;
use std::ops::Range;

mod buffer;
mod element;
mod emoji;
mod handler;
mod mouse;
mod spelling;
pub(crate) mod words;

pub(crate) use buffer::{Buffer, EditKind};

actions!(
    text_input,
    [
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteWordRight,
        DeleteToStart,
        DeleteToEnd,
        DeleteToParagraphEnd,
        Left,
        Right,
        Up,
        Down,
        WordLeft,
        WordRight,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectWordLeft,
        SelectWordRight,
        SelectAll,
        Home,
        End,
        ParagraphStart,
        ParagraphEnd,
        SelectHome,
        SelectEnd,
        DocStart,
        DocEnd,
        SelectDocStart,
        SelectDocEnd,
        PageUp,
        PageDown,
        SelectPageUp,
        SelectPageDown,
        Paste,
        Cut,
        Copy,
        Undo,
        Redo,
        Enter,
        ShiftEnter,
        CtrlEnter,
        CtrlShiftEnter,
        Escape,
    ]
);

pub(super) fn bind_keys(cx: &mut App) {
    bind_keys_on(cx, cfg!(target_os = "macos"));
}

/// A browser's text keys, Chromium's: Ctrl on Linux and Windows; on macOS Cmd for the clipboard, undo and the line's and
/// the text's ends, Alt for words, and Ctrl for the Emacs-style keys every Cocoa text view has.
pub(super) fn bind_keys_on(cx: &mut App, mac: bool) {
    let c = Some("TextInput");
    macro_rules! m {
        ($key:literal) => {
            if mac { concat!("cmd-", $key) } else { concat!("ctrl-", $key) }
        };
    }
    macro_rules! w {
        ($key:literal) => {
            if mac { concat!("alt-", $key) } else { concat!("ctrl-", $key) }
        };
    }
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("shift-backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new(w!("backspace"), DeleteWordLeft, c),
        KeyBinding::new(w!("delete"), DeleteWordRight, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new(w!("left"), WordLeft, c),
        KeyBinding::new(w!("right"), WordRight, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new(w!("shift-left"), SelectWordLeft, c),
        KeyBinding::new(w!("shift-right"), SelectWordRight, c),
        KeyBinding::new(m!("a"), SelectAll, c),
        KeyBinding::new("home", Home, c),
        KeyBinding::new("end", End, c),
        KeyBinding::new("shift-home", SelectHome, c),
        KeyBinding::new("shift-end", SelectEnd, c),
        KeyBinding::new(m!("v"), Paste, c),
        KeyBinding::new(m!("x"), Cut, c),
        KeyBinding::new(m!("c"), Copy, c),
        KeyBinding::new(m!("z"), Undo, c),
        KeyBinding::new(m!("shift-z"), Redo, c),
        KeyBinding::new("enter", Enter, c),
        KeyBinding::new("shift-enter", ShiftEnter, c),
        // Mod+Enter, which the web takes with Ctrl or Cmd (`ctrlKey || metaKey`) on any platform.
        KeyBinding::new("ctrl-enter", CtrlEnter, c),
        KeyBinding::new("cmd-enter", CtrlEnter, c),
        KeyBinding::new("ctrl-shift-enter", CtrlShiftEnter, c),
        KeyBinding::new("cmd-shift-enter", CtrlShiftEnter, c),
        KeyBinding::new("escape", Escape, c),
        // A page's text takes Copy only: the rest is the app's.
        KeyBinding::new(m!("c"), Copy, Some("PlainText")),
    ]);
    // A field's, not the editors' (Monaco scrolls on Ctrl+↑ and indents on Tab).
    let f = Some("TextField");
    cx.bind_keys([
        KeyBinding::new("pageup", PageUp, f),
        KeyBinding::new("pagedown", PageDown, f),
        KeyBinding::new("shift-pageup", SelectPageUp, f),
        KeyBinding::new("shift-pagedown", SelectPageDown, f),
        KeyBinding::new("tab", crate::ui::modal::FocusNext, f),
        KeyBinding::new("shift-tab", crate::ui::modal::FocusPrev, f),
    ]);
    if mac {
        cx.bind_keys([
            KeyBinding::new("cmd-left", Home, c),
            KeyBinding::new("cmd-right", End, c),
            KeyBinding::new("cmd-shift-left", SelectHome, c),
            KeyBinding::new("cmd-shift-right", SelectEnd, c),
            KeyBinding::new("cmd-up", DocStart, c),
            KeyBinding::new("cmd-down", DocEnd, c),
            KeyBinding::new("cmd-shift-up", SelectDocStart, c),
            KeyBinding::new("cmd-shift-down", SelectDocEnd, c),
            KeyBinding::new("cmd-backspace", DeleteToStart, c),
            KeyBinding::new("cmd-delete", DeleteToEnd, c),
            // Cocoa's, which Chromium's fields keep: Ctrl+A and Ctrl+E the line's ends, not Select all.
            KeyBinding::new("ctrl-a", ParagraphStart, c),
            KeyBinding::new("ctrl-e", ParagraphEnd, c),
            KeyBinding::new("ctrl-b", Left, c),
            KeyBinding::new("ctrl-f", Right, c),
            KeyBinding::new("ctrl-p", Up, c),
            KeyBinding::new("ctrl-n", Down, c),
            KeyBinding::new("ctrl-h", Backspace, c),
            KeyBinding::new("ctrl-d", Delete, c),
            KeyBinding::new("ctrl-k", DeleteToParagraphEnd, c),
        ]);
    } else {
        cx.bind_keys([
            KeyBinding::new("ctrl-home", DocStart, c),
            KeyBinding::new("ctrl-end", DocEnd, c),
            KeyBinding::new("ctrl-shift-home", SelectDocStart, c),
            KeyBinding::new("ctrl-shift-end", SelectDocEnd, c),
            KeyBinding::new("ctrl-y", Redo, c),
            // Chromium's on Linux, and Monaco's.
            KeyBinding::new("shift-insert", Paste, c),
            KeyBinding::new("shift-delete", Cut, c),
            KeyBinding::new("ctrl-insert", Copy, c),
            KeyBinding::new("ctrl-insert", Copy, Some("PlainText")),
            KeyBinding::new("ctrl-up", Up, f),
            KeyBinding::new("ctrl-down", Down, f),
            KeyBinding::new("ctrl-shift-up", SelectUp, f),
            KeyBinding::new("ctrl-shift-down", SelectDown, f),
        ]);
    }
}

/// Whether a field or an editor has the keyboard: the keys that mean something to text are its.
pub(crate) fn is_typing(window: &Window) -> bool {
    window.context_stack().iter().any(|c| c.contains("TextInput") || c.contains(crate::diff::edit::CONTEXT))
}

/// Whether a text field has the keyboard, not an editor: the app's Esc and list keys leave its keys alone, as the web's do
/// a text box's (`isEditableTarget`).
pub(crate) fn in_field(window: &Window) -> bool {
    window.context_stack().iter().any(|c| c.contains("TextField"))
}

/// What a `TextInput` tells its owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputEvent {
    /// The text changed, by the user.
    Changed,
    /// Enter (a field), or Ctrl+Enter. `shift`: Shift+Enter in a field, or Ctrl+Shift+Enter.
    Submit {
        shift: bool,
        ctrl: bool,
    },
    /// Esc, when the owner claims it.
    Escape,
    /// ↑ or ↓, when the owner claims them.
    Arrow {
        down: bool,
        shift: bool,
    },
    Focused,
    Blurred,
}

/// One shaped logical line and where it starts, in the text and on the element.
struct Laid {
    start: usize,
    y: Pixels,
    line: WrappedLine,
}

pub(crate) struct TextInput {
    enter_submits: bool,
    pub(crate) focus: FocusHandle,
    pub(crate) buffer: Buffer,
    placeholder: SharedString,
    multiline: bool,
    claim_escape: Claim,
    claim_arrows: bool,
    /// A popup of the owner's is open: ↑, ↓, Enter and Esc are all its.
    popup_keys: bool,
    was_focused: bool,
    /// A monospace field, a size or colour other than what it inherits.
    text_color: Option<Hsla>,
    placeholder_color: Option<Hsla>,
    disabled: bool,
    /// Selectable and copyable, not editable: a form's `readonly`.
    read_only: bool,
    /// A page's text, not a field (`plain`): no caret, not a stop for Tab, as tall as its wrapped lines, and the app's keys go
    /// on past it but Copy.
    plain: bool,
    selecting: bool,
    /// The press's granularity while it drags: a double click extends by words, a triple by lines.
    drag_unit: u8,
    /// The last press's granularity, which a Shift+click extends by, until the keyboard moves the caret.
    sel_unit: u8,
    /// A press on the selection: a drag moves the text, a release where it was puts the caret there.
    drag_text: Option<DragText>,
    /// Up and Down's column, kept through a run of them (and the page keys), as Chromium's.
    goal_x: Option<Pixels>,
    drag_origin: Range<usize>,
    /// The pointer while a press selects, wherever it is: held past the text's edge, the text scrolls on (`drag_scroll`).
    drag_pos: Option<Point<Pixels>>,
    drag_scrolling: bool,
    /// Scrolled so the caret stays in view: x in a field, y in a textarea.
    scroll: Pixels,
    laid: Vec<Laid>,
    origin: Point<Pixels>,
    line_h: Pixels,
    viewport: Size<Pixels>,
    last_caret: usize,
    follow_caret: bool,
    /// The caret's blink: off in a blink's dark half; running only for a while after the caret moved.
    blink_off: std::rc::Rc<std::cell::Cell<bool>>,
    blink_epoch: u64,
    blink_seen: (usize, bool),
    secret: bool,
    /// `:` completes emojis here (`emoji_completion`): what a pick inserts.
    emoji: Option<EmojiPick>,
    emoji_ui: EmojiPopup,
    /// The buffer's version right after a paste: a paste doesn't open the emoji popup, only typing does.
    pasted: Option<u64>,
    /// The same, kept for the owner's popup (`pasted_now`).
    last_paste: Option<u64>,
    /// Misspelled words are marked (`spellCheck` in the web UI, where Chromium checks the field).
    spell_check: bool,
    spelling: spelling::Spelling,
    /// The most it takes, in UTF-16 units as `maxLength` counts: typing and pasting stop there.
    max_len: Option<usize>,
}

/// A selection being dragged: what it was, where the press was, and where it would go now.
#[derive(Debug, Clone)]
struct DragText {
    from: Range<usize>,
    press: Point<Pixels>,
    drop: Option<usize>,
}

/// What an emoji pick inserts: the `:shortcode:` in Markdown (the forges render it), the emoji itself in a commit message
/// (`git log` reads the same).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EmojiPick {
    Shortcode,
    Glyph,
}

/// The emoji popup's state (`useCompletion.tsx`): what this frame offers, which row is active, where it was closed.
#[derive(Default)]
struct EmojiPopup {
    hits: Vec<EmojiHit>,
    trigger: Option<Trigger>,
    open: bool,
    active: usize,
    closed_at: Option<usize>,
    tag: String,
    /// The pointer's last place over the list: a row is picked by the pointer only when it moves, not when the list
    /// scrolls under it.
    pointer: Option<Point<Pixels>>,
    scroll: ScrollHandle,
}

/// Whether Esc is the owner's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Claim {
    Never,
    Always,
    /// While there's text to clear; an empty field's Esc goes on.
    WhenText,
}

impl EventEmitter<InputEvent> for TextInput {}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TextInput {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self::with_lines(false, cx)
    }

    pub(crate) fn multiline(cx: &mut Context<Self>) -> Self {
        Self::with_lines(true, cx)
    }

    fn with_lines(multiline: bool, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        Self {
            focus,
            buffer: Buffer::new(multiline),
            placeholder: SharedString::default(),
            enter_submits: false,
            multiline,
            claim_escape: Claim::Never,
            claim_arrows: false,
            popup_keys: false,
            was_focused: false,
            text_color: None,
            placeholder_color: None,
            disabled: false,
            read_only: false,
            plain: false,
            selecting: false,
            drag_unit: 1,
            sel_unit: 1,
            drag_text: None,
            goal_x: None,
            drag_origin: 0..0,
            drag_pos: None,
            drag_scrolling: false,
            scroll: px(0.),
            laid: Vec::new(),
            origin: Point::default(),
            line_h: px(18.),
            viewport: Size::default(),
            last_caret: 0,
            blink_off: Default::default(),
            blink_epoch: 0,
            blink_seen: (0, false),
            follow_caret: true,
            secret: false,
            emoji: None,
            emoji_ui: EmojiPopup::default(),
            pasted: None,
            last_paste: None,
            spell_check: false,
            spelling: spelling::Spelling::default(),
            max_len: None,
        }
    }

    pub(crate) fn placeholder(mut self, text: impl Into<SharedString>) -> Self {
        self.placeholder = text.into();
        self
    }

    pub(crate) fn set_placeholder(&mut self, text: impl Into<SharedString>) {
        self.placeholder = text.into();
    }

    pub(super) fn set_text_color(&mut self, color: Option<Hsla>) {
        self.text_color = color;
    }

    pub(crate) fn placeholder_color(mut self, color: Hsla) -> Self {
        self.placeholder_color = Some(color);
        self
    }

    pub(crate) fn text_color(mut self, color: Hsla) -> Self {
        self.text_color = Some(color);
        self
    }

    /// Esc is the owner's: `InputEvent::Escape`, and nothing behind the field sees it.
    /// A password's field: each byte shows as a star, so the caret's offsets hold.
    pub(crate) fn secret(mut self, on: bool) -> Self {
        self.secret = on;
        self
    }

    pub(crate) fn set_secret(&mut self, on: bool) {
        self.secret = on;
    }

    /// Misspelled words get Chromium's red squiggle, and the right-click menu their suggestions: where the web UI's field has
    /// `spellCheck` (Chromium's default for a text field), not where it turns it off.
    pub(crate) fn spell_check(mut self, on: bool) -> Self {
        self.spell_check = on;
        self
    }

    pub(crate) fn claim_escape(mut self) -> Self {
        self.claim_escape = Claim::Always;
        self
    }

    /// `claim_escape` on a field that's made.
    pub(crate) fn set_claim_escape(&mut self) {
        self.claim_escape = Claim::Always;
    }

    /// Esc is the owner's while there's text (to clear); an empty field's goes on behind it.
    pub(crate) fn claim_escape_with_text(mut self) -> Self {
        self.claim_escape = Claim::WhenText;
        self
    }

    /// ↑ and ↓ are the owner's in a field: `InputEvent::Arrow`.
    /// A textarea whose Enter submits; Shift+Enter is its new line.
    pub(crate) fn enter_submits(mut self) -> Self {
        self.enter_submits = true;
        self
    }

    pub(crate) fn set_max_len(&mut self, max: usize) {
        self.max_len = Some(max);
    }

    pub(crate) fn claim_arrows(mut self) -> Self {
        self.claim_arrows = true;
        self
    }

    pub(crate) fn set_popup_keys(&mut self, on: bool) {
        self.popup_keys = on;
    }

    /// Where a byte of the text is on screen: its line's left and top, and the line's height.
    pub(crate) fn point_of(&self, at: usize) -> Option<(Point<Pixels>, Pixels)> {
        let l = self.laid.iter().rev().find(|l| l.start <= at)?;
        let p = l.line.position_for_index(at - l.start, self.line_h)?;
        Some((self.origin + point(p.x, l.y + p.y), self.line_h))
    }

    /// Text and caret together, as an insertion by the app is: an undoable edit, the caret after it.
    pub(crate) fn set_text_caret(&mut self, text: &str, caret: usize, cx: &mut Context<Self>) {
        let len = self.buffer.len();
        self.buffer.replace(Some(0..len), text, EditKind::Other);
        self.buffer.move_to(caret.min(text.len()));
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    /// Up in a field whose owner claims it but has no use for it there: Chromium's, the text's start.
    pub(crate) fn arrow_home(&mut self, select: bool, cx: &mut Context<Self>) {
        self.jump(select, 0, cx);
    }

    /// Shift+↑ or Shift+↓ in a field whose owner leaves them to it: the selection to the text's start or end.
    pub(crate) fn arrow_select(&mut self, down: bool, cx: &mut Context<Self>) {
        self.jump(true, if down { self.buffer.len() } else { 0 }, cx);
    }

    /// A disabled field, as a browser's: Tab passes it, and it neither edits nor submits.
    pub(crate) fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        self.disabled = disabled;
        self.focus = self.focus.clone().tab_stop(!disabled && !self.plain);
        cx.notify();
    }

    pub(crate) fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// A page's selectable text, as Chromium selects one: a double click's word, a triple click's paragraph, the drags and
    /// Shift+clicks after them, Ctrl+C. A multiline one is as tall as its wrapped lines.
    pub(crate) fn plain(mut self) -> Self {
        self.plain = true;
        self.read_only = true;
        self.focus = self.focus.tab_stop(false);
        self
    }

    pub(crate) fn set_read_only(&mut self, on: bool) {
        self.read_only = on;
    }

    /// A multiline field's rows as it last laid its text out, wrapped at its width; `None` before then, or empty.
    pub(crate) fn wrapped_lines(&self) -> Option<usize> {
        let total = self.laid.last().map(|l| l.y + l.line.size(self.line_h).height)?;
        self.multiline.then(|| (total / self.line_h).round() as usize)
    }

    pub(crate) fn text(&self) -> &str {
        self.buffer.flat()
    }

    /// Sets the text, the caret after it. No `Changed`: the owner knows.
    pub(crate) fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.buffer.text != text {
            self.buffer.set(text);
            self.follow_caret = true;
            cx.notify();
        }
    }

    pub(crate) fn select_all_text(&mut self, cx: &mut Context<Self>) {
        self.buffer.select_all();
        cx.notify();
    }

    pub(crate) fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    fn moved(&mut self, cx: &mut Context<Self>) {
        self.follow_caret = true;
        self.goal_x = None;
        self.spelling.typing = false;
        if !self.buffer.sel.is_empty() {
            crate::ui::write_primary(self.buffer.selected().to_string(), cx);
        }
        cx.notify();
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        self.follow_caret = true;
        self.goal_x = None;
        self.sel_unit = 1;
        self.spelling.typing = false;
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn edit(&mut self, range: Option<Range<usize>>, new: &str, kind: EditKind, cx: &mut Context<Self>) {
        if self.disabled || self.read_only {
            return;
        }
        let new = match self.max_len {
            Some(max) => {
                let gone =
                    range.clone().or_else(|| self.buffer.marked.clone()).unwrap_or_else(|| self.buffer.sel.clone());
                let room = max.saturating_sub(self.buffer.len_utf16() - self.buffer.range_to_utf16(&gone).len());
                let mut units = 0;
                let end = new
                    .char_indices()
                    .find(|(_, c)| {
                        units += c.len_utf16();
                        units > room
                    })
                    .map_or(new.len(), |(i, _)| i);
                &new[..end]
            }
            None => new,
        };
        let before = self.buffer.len();
        let had = self.buffer.sel.len();
        self.buffer.replace(range, new, kind);
        if before != self.buffer.len() || had > 0 || !new.is_empty() {
            self.edited(cx);
        }
        self.spelling.typing = kind != EditKind::Other;
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if !self.buffer.sel.is_empty() && !self.secret {
            cx.write_to_clipboard(ClipboardItem::new_string(self.buffer.selected().to_string()));
        } else if self.plain {
            cx.propagate();
        }
    }

    fn cut(&mut self, cx: &mut Context<Self>) {
        // A read-only field's Cut does nothing, as a browser's.
        if !self.buffer.sel.is_empty() && !self.secret && !self.read_only && !self.disabled {
            cx.write_to_clipboard(ClipboardItem::new_string(self.buffer.selected().to_string()));
            self.edit(None, "", EditKind::Other, cx);
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
            self.edit(None, &text, EditKind::Other, cx);
            self.pasted = Some(self.buffer.version());
            self.last_paste = self.pasted;
        }
    }

    /// Whether the text is as a paste left it: an owner's popup doesn't open for a paste.
    pub(crate) fn pasted_now(&self) -> bool {
        self.last_paste == Some(self.buffer.version())
    }

    fn select_everything(&mut self, cx: &mut Context<Self>) {
        self.buffer.select_all();
        self.moved(cx);
    }

    fn collapse_or(&mut self, to_end: bool, step: impl FnOnce(&Buffer, usize) -> usize, cx: &mut Context<Self>) {
        let at = if self.buffer.sel.is_empty() {
            step(&self.buffer, self.buffer.caret())
        } else if to_end {
            self.buffer.sel.end
        } else {
            self.buffer.sel.start
        };
        self.buffer.move_to(at);
        self.sel_unit = 1;
        self.moved(cx);
    }

    fn jump(&mut self, select: bool, at: usize, cx: &mut Context<Self>) {
        if select {
            self.buffer.select_to(at);
        } else {
            self.buffer.move_to(at);
        }
        self.sel_unit = 1;
        self.moved(cx);
    }

    fn delete_back(&mut self, to: impl FnOnce(&Buffer, usize) -> usize, kind: EditKind, cx: &mut Context<Self>) {
        if self.buffer.sel.is_empty() {
            let caret = self.buffer.caret();
            let from = to(&self.buffer, caret);
            self.edit(Some(from..caret), "", kind, cx);
        } else {
            self.edit(None, "", kind, cx);
        }
    }

    fn delete_forward(&mut self, to: impl FnOnce(&Buffer, usize) -> usize, kind: EditKind, cx: &mut Context<Self>) {
        if self.buffer.sel.is_empty() {
            let caret = self.buffer.caret();
            let until = to(&self.buffer, caret);
            self.edit(Some(caret..until), "", kind, cx);
        } else {
            self.edit(None, "", kind, cx);
        }
    }

    /// The visual row of `at` and its x, from the last layout.
    fn position_of(&self, at: usize) -> Point<Pixels> {
        for l in self.laid.iter().rev() {
            if at >= l.start {
                let p = l.line.position_for_index(at - l.start, self.line_h).unwrap_or_default();
                return point(p.x, l.y + p.y);
            }
        }
        Point::default()
    }

    /// The index under a point in the text's own space (scrolled).
    fn index_at_local(&self, p: Point<Pixels>) -> usize {
        for (i, l) in self.laid.iter().enumerate() {
            let bottom = l.y + l.line.size(self.line_h).height;
            if p.y < bottom || i + 1 == self.laid.len() {
                let local =
                    point(p.x.max(px(0.)), (p.y - l.y).max(px(0.)).min(l.line.size(self.line_h).height - px(1.)));
                let index = match l.line.closest_index_for_position(local, self.line_h) {
                    Ok(i) | Err(i) => i,
                };
                return l.start + index.min(l.line.len());
            }
        }
        0
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        let p = position - self.origin;
        if self.multiline {
            self.index_at_local(point(p.x, p.y + self.scroll))
        } else {
            self.index_at_local(point(p.x + self.scroll, self.line_h / 2.))
        }
    }

    /// The caret `by` down (or up), at the goal column; past the ends, the text's ends.
    fn vertical(&self, by: Pixels, x: Pixels) -> usize {
        let p = self.position_of(self.buffer.caret());
        let y = p.y + by;
        if y < px(0.) {
            return 0;
        }
        let total = self.laid.last().map_or(px(0.), |l| l.y + l.line.size(self.line_h).height);
        if y >= total {
            return self.buffer.len();
        }
        self.index_at_local(point(x, y))
    }

    /// Up, Down and the page keys in a textarea: `by` from the caret, at the column the run of them started at.
    fn step_rows(&mut self, by: Pixels, select: bool, cx: &mut Context<Self>) {
        let x = self.goal_x.unwrap_or_else(|| self.position_of(self.buffer.caret()).x);
        let at = self.vertical(by, x);
        self.jump(select, at, cx);
        self.goal_x = Some(x);
    }

    /// PageUp and PageDown: a textarea's caret and view go a page (Blink's step, seven eighths of the view), a field's
    /// keys go on.
    fn page(&mut self, down: bool, select: bool, cx: &mut Context<Self>) {
        if !self.multiline {
            return cx.propagate();
        }
        let step = (self.viewport.height * 0.875).max(self.line_h);
        let total = self.laid.last().map_or(px(0.), |l| l.y + l.line.size(self.line_h).height);
        let max = (total - self.viewport.height).max(px(0.));
        self.scroll = (self.scroll + if down { step } else { -step }).clamp(px(0.), max);
        self.step_rows(if down { step } else { -step }, select, cx);
    }

    /// Tab: the active emoji, else the next field or control, as a browser moves the focus; a dialog keeps it in itself.
    fn tab(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.emoji_ui.open && self.buffer.marked.is_none() {
            self.emoji_insert(self.emoji_ui.active, cx);
        } else if window
            .context_stack()
            .iter()
            .any(|c| c.contains("Modal") || c.contains("OpenScreen") || c.contains("Colour"))
        {
            cx.propagate();
        } else if back {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
    }

    /// Home and End: the visual row's ends in a textarea, the text's in a field.
    fn row_end(&self, end: bool) -> usize {
        if !self.multiline {
            return if end { self.buffer.len() } else { 0 };
        }
        let caret = self.buffer.caret();
        let p = self.position_of(caret);
        let at = self.index_at_local(point(if end { px(1_000_000.) } else { px(0.) }, p.y));
        let line = self.buffer.line_at(caret);
        at.clamp(line.start, line.end)
    }

    fn escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        // Esc ends a composition first, as a browser does.
        if self.buffer.marked.take().is_some() {
            window.notify_text_input_changed(&self.focus);
            cx.notify();
        } else if self.emoji_ui.open {
            self.emoji_ui.closed_at = self.emoji_ui.trigger.as_ref().map(|t| t.start);
            cx.notify();
        } else if self.popup_keys
            || self.claim_escape == Claim::Always
            || (self.claim_escape == Claim::WhenText && !self.buffer.is_empty())
        {
            cx.emit(InputEvent::Escape);
        } else {
            cx.propagate();
        }
    }

    fn arrow(&mut self, down: bool, shift: bool, cx: &mut Context<Self>) {
        if self.emoji_ui.open {
            self.emoji_move(down, cx);
            return;
        }
        if self.popup_keys {
            cx.emit(InputEvent::Arrow { down, shift });
            return;
        }
        // A textarea's first line: Up leaves it, for an owner that has a field above it.
        // Shift too, as `CommitFields.tsx`.
        if self.multiline
            && self.claim_arrows
            && !down
            && self.buffer.sel.is_empty()
            && self.buffer.text.byte_to_line(self.buffer.caret()) == 0
        {
            cx.emit(InputEvent::Arrow { down, shift });
        } else if self.multiline {
            self.step_rows(if down { self.line_h } else { -self.line_h }, shift, cx);
        } else if self.claim_arrows {
            cx.emit(InputEvent::Arrow { down, shift });
        } else {
            // Chromium's field: the text's start or end. The key goes on, as a browser's keydown does to the page's
            // handlers; the app's list keys leave a field's alone (`in_field`).
            self.jump(shift, if down { self.buffer.len() } else { 0 }, cx);
            cx.propagate();
        }
    }

    fn enter(&mut self, shift: bool, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        // An input method's Enter is the composition's own.
        // A popup's pick, Shift or not (`useCompletion.tsx`).
        if self.emoji_ui.open && self.buffer.marked.is_none() {
            self.emoji_insert(self.emoji_ui.active, cx);
            return;
        }
        if self.popup_keys && self.buffer.marked.is_none() {
            cx.emit(InputEvent::Submit { shift: false, ctrl: false });
            return;
        }
        if self.multiline && (shift || !self.enter_submits) {
            self.edit(None, "\n", EditKind::Typing, cx);
        } else if self.multiline {
            cx.emit(InputEvent::Submit { shift: false, ctrl: false });
        } else {
            cx.emit(InputEvent::Submit { shift, ctrl: false });
        }
    }

    /// A disabled field has no keys of its own: the app's (Commit's Mod+Enter) take it, as a browser's page would.
    fn ctrl_enter(&mut self, shift: bool, cx: &mut Context<Self>) {
        if self.disabled {
            cx.propagate();
        } else {
            cx.emit(InputEvent::Submit { shift, ctrl: true });
        }
    }
}

struct InputElement {
    input: Entity<TextInput>,
}

struct Prepainted {
    lines: Vec<Laid>,
    placeholder: bool,
    selection: Vec<Bounds<Pixels>>,
    caret: Option<Bounds<Pixels>>,
    scroll: Pixels,
    line_h: Pixels,
    squiggles: Vec<spelling::Squiggle>,
}

/// How many blinks a caret gives after it moved or the field took the keyboard, then it stays lit, so an idle app costs
/// nothing, where Chromium's goes on for as long as the field has the focus.
const BLINKS: u32 = 10;
const BLINK: std::time::Duration = std::time::Duration::from_millis(530);

impl TextInput {
    /// The caret just moved or came: lit, and a few blinks from now on.
    fn restart_blink(&mut self, focused: bool, cx: &mut Context<Self>) {
        let now = (self.buffer.caret(), focused);
        if now == self.blink_seen {
            return;
        }
        self.blink_seen = now;
        self.blink_off.set(false);
        self.blink_epoch += 1;
        if !focused || self.plain || cfg!(test) || crate::hook("GITVOLT_BENCH").is_some() {
            return;
        }
        let epoch = self.blink_epoch;
        cx.spawn(async move |this, cx| {
            for i in 0..BLINKS * 2 {
                cx.background_executor().timer(BLINK).await;
                let live = this.update(cx, |input, cx| {
                    if input.blink_epoch != epoch {
                        return false;
                    }
                    input.blink_off.set(i % 2 == 0 && i + 1 < BLINKS * 2);
                    // The caret is the layer's to draw (`spin::caret`): only it draws again.
                    if !crate::ui::spin::redraw(cx) {
                        cx.notify();
                    }
                    true
                });
                if !matches!(live, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused_now = self.focus.is_focused(window);
        self.restart_blink(focused_now, cx);
        let multiline = self.multiline;
        let focused = self.focus.is_focused(window);
        if focused != self.was_focused {
            self.was_focused = focused;
            if !focused {
                self.selecting = false;
            }
            cx.emit(if focused { InputEvent::Focused } else { InputEvent::Blurred });
        }
        let emoji = self.emoji_frame(focused, window, cx);
        div()
            .id("text-input")
            .key_context(if self.plain { "PlainText" } else { "TextInput TextField" })
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &crate::ui::modal::FocusNext, window, cx| this.tab(false, window, cx)))
            .on_action(cx.listener(|this, _: &crate::ui::modal::FocusPrev, window, cx| this.tab(true, window, cx)))
            .size_full()
            .flex()
            .items_center()
            .overflow_hidden()
            .when(!self.disabled, |d| d.cursor(CursorStyle::IBeam))
            .on_action(cx.listener(|this, _: &Backspace, _, cx| {
                this.delete_back(words::backspace_from, EditKind::Backspace, cx)
            }))
            .on_action(cx.listener(|this, _: &Delete, _, cx| {
                this.delete_forward(Buffer::next_grapheme, EditKind::ForwardDelete, cx)
            }))
            .on_action(
                cx.listener(|this, _: &DeleteWordLeft, _, cx| {
                    this.delete_back(words::word_left, EditKind::WordBack, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &DeleteWordRight, _, cx| {
                this.delete_forward(words::delete_word_right, EditKind::WordForward, cx)
            }))
            .on_action(cx.listener(|this, _: &DeleteToStart, _, cx| {
                let start = this.row_end(false);
                this.delete_back(|_, _| start, EditKind::Other, cx)
            }))
            .on_action(cx.listener(|this, _: &DeleteToEnd, _, cx| {
                let end = this.row_end(true);
                this.delete_forward(|_, _| end, EditKind::Other, cx)
            }))
            // Cocoa's kill: to the line's end, or its break when there already.
            .on_action(cx.listener(|this, _: &DeleteToParagraphEnd, _, cx| {
                this.delete_forward(
                    |b, at| Some(b.line_at(at).end).filter(|&end| end > at).unwrap_or_else(|| b.next_grapheme(at)),
                    EditKind::Other,
                    cx,
                )
            }))
            .on_action(cx.listener(|this, _: &Left, _, cx| this.collapse_or(false, Buffer::prev_grapheme, cx)))
            .on_action(cx.listener(|this, _: &Right, _, cx| this.collapse_or(true, Buffer::next_grapheme, cx)))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.arrow(false, false, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.arrow(true, false, cx)))
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.arrow(false, true, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.arrow(true, true, cx)))
            .on_action(cx.listener(|this, _: &WordLeft, _, cx| {
                this.jump(false, words::word_left(&this.buffer, this.buffer.caret()), cx)
            }))
            .on_action(cx.listener(|this, _: &WordRight, _, cx| {
                this.jump(false, words::word_right(&this.buffer, this.buffer.caret()), cx)
            }))
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| {
                this.jump(true, this.buffer.prev_grapheme(this.buffer.caret()), cx)
            }))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| {
                this.jump(true, this.buffer.next_grapheme(this.buffer.caret()), cx)
            }))
            .on_action(cx.listener(|this, _: &SelectWordLeft, _, cx| {
                this.jump(true, words::word_left(&this.buffer, this.buffer.caret()), cx)
            }))
            .on_action(cx.listener(|this, _: &SelectWordRight, _, cx| {
                this.jump(true, words::word_right(&this.buffer, this.buffer.caret()), cx)
            }))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.page(false, false, cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.page(true, false, cx)))
            .on_action(cx.listener(|this, _: &SelectPageUp, _, cx| this.page(false, true, cx)))
            .on_action(cx.listener(|this, _: &SelectPageDown, _, cx| this.page(true, true, cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_everything(cx)))
            .on_action(cx.listener(|this, _: &Home, _, cx| this.jump(false, this.row_end(false), cx)))
            .on_action(cx.listener(|this, _: &End, _, cx| this.jump(false, this.row_end(true), cx)))
            .on_action(cx.listener(|this, _: &SelectHome, _, cx| this.jump(true, this.row_end(false), cx)))
            .on_action(cx.listener(|this, _: &SelectEnd, _, cx| this.jump(true, this.row_end(true), cx)))
            .on_action(cx.listener(|this, _: &ParagraphStart, _, cx| {
                this.jump(false, this.buffer.line_at(this.buffer.caret()).start, cx)
            }))
            .on_action(cx.listener(|this, _: &ParagraphEnd, _, cx| {
                this.jump(false, this.buffer.line_at(this.buffer.caret()).end, cx)
            }))
            .on_action(cx.listener(|this, _: &DocStart, _, cx| this.jump(false, 0, cx)))
            .on_action(cx.listener(|this, _: &DocEnd, _, cx| this.jump(false, this.buffer.len(), cx)))
            .on_action(cx.listener(|this, _: &SelectDocStart, _, cx| this.jump(true, 0, cx)))
            .on_action(cx.listener(|this, _: &SelectDocEnd, _, cx| this.jump(true, this.buffer.len(), cx)))
            .on_action(cx.listener(|this, _: &Paste, _, cx| this.paste(cx)))
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &Cut, _, cx| this.cut(cx)))
            .on_action(cx.listener(|this, _: &Undo, _, cx| {
                if !this.read_only && this.buffer.undo() {
                    this.edited(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Redo, _, cx| {
                if !this.read_only && this.buffer.redo() {
                    this.edited(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Enter, _, cx| this.enter(false, cx)))
            .on_action(cx.listener(|this, _: &ShiftEnter, _, cx| this.enter(true, cx)))
            .on_action(cx.listener(|this, _: &CtrlEnter, _, cx| this.ctrl_enter(false, cx)))
            .on_action(cx.listener(|this, _: &CtrlShiftEnter, _, cx| this.ctrl_enter(true, cx)))
            .on_action(cx.listener(Self::escape))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_middle_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    // A selection dropped outside its field stays where it was.
                    this.selecting = false;
                    if this.drag_text.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .when(multiline, |d| {
                d.on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                    let total = this.laid.last().map_or(px(0.), |l| l.y + l.line.size(this.line_h).height);
                    let dy = e.delta.pixel_delta(this.line_h).y;
                    this.scroll = (this.scroll - dy).clamp(px(0.), (total - this.viewport.height).max(px(0.)));
                    cx.notify();
                }))
            })
            .child(InputElement { input: cx.entity() })
            .children(emoji)
    }
}

#[cfg(test)]
mod tests;

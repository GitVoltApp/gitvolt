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
        SelectHome,
        SelectEnd,
        DocStart,
        DocEnd,
        SelectDocStart,
        SelectDocEnd,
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
    let c = Some("TextInput");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("shift-backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("ctrl-backspace", DeleteWordLeft, c),
        KeyBinding::new("ctrl-delete", DeleteWordRight, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("ctrl-left", WordLeft, c),
        KeyBinding::new("ctrl-right", WordRight, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, c),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, c),
        KeyBinding::new("ctrl-a", SelectAll, c),
        KeyBinding::new("home", Home, c),
        KeyBinding::new("end", End, c),
        KeyBinding::new("shift-home", SelectHome, c),
        KeyBinding::new("shift-end", SelectEnd, c),
        KeyBinding::new("ctrl-home", DocStart, c),
        KeyBinding::new("ctrl-end", DocEnd, c),
        KeyBinding::new("ctrl-shift-home", SelectDocStart, c),
        KeyBinding::new("ctrl-shift-end", SelectDocEnd, c),
        KeyBinding::new("ctrl-v", Paste, c),
        KeyBinding::new("shift-insert", Paste, c),
        KeyBinding::new("ctrl-x", Cut, c),
        KeyBinding::new("ctrl-c", Copy, c),
        KeyBinding::new("ctrl-z", Undo, c),
        KeyBinding::new("ctrl-shift-z", Redo, c),
        KeyBinding::new("ctrl-y", Redo, c),
        KeyBinding::new("enter", Enter, c),
        KeyBinding::new("shift-enter", ShiftEnter, c),
        KeyBinding::new("ctrl-enter", CtrlEnter, c),
        KeyBinding::new("ctrl-shift-enter", CtrlShiftEnter, c),
        KeyBinding::new("escape", Escape, c),
    ]);
}

/// Whether a field or an editor has the keyboard: the keys that mean something to text are its.
pub(crate) fn is_typing(window: &Window) -> bool {
    window.context_stack().iter().any(|c| c.contains("TextInput") || c.contains(crate::diff::edit::CONTEXT))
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
    selecting: bool,
    /// The press's granularity while it drags: a double click extends by words, a triple by lines.
    drag_unit: u8,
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
    blink_off: bool,
    blink_epoch: u64,
    blink_seen: (usize, bool),
    secret: bool,
    /// `:` completes emojis here (`emoji_completion`): what a pick inserts.
    emoji: Option<EmojiPick>,
    emoji_ui: EmojiPopup,
    /// The buffer's version right after a paste: a paste doesn't open the emoji popup, only typing does.
    pasted: Option<u64>,
    /// Misspelled words are marked (`spellCheck` in the web UI, where Chromium checks the field).
    spell_check: bool,
    spelling: spelling::Spelling,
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
            selecting: false,
            drag_unit: 1,
            drag_origin: 0..0,
            drag_pos: None,
            drag_scrolling: false,
            scroll: px(0.),
            laid: Vec::new(),
            origin: Point::default(),
            line_h: px(18.),
            viewport: Size::default(),
            last_caret: 0,
            blink_off: false,
            blink_epoch: 0,
            blink_seen: (0, false),
            follow_caret: true,
            secret: false,
            emoji: None,
            emoji_ui: EmojiPopup::default(),
            pasted: None,
            spell_check: false,
            spelling: spelling::Spelling::default(),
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

    pub(crate) fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        self.disabled = disabled;
        cx.notify();
    }

    pub(crate) fn set_read_only(&mut self, on: bool) {
        self.read_only = on;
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
        self.spelling.typing = false;
        if !self.buffer.sel.is_empty() {
            crate::ui::write_primary(self.buffer.selected().to_string(), cx);
        }
        cx.notify();
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        self.follow_caret = true;
        self.spelling.typing = false;
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn edit(&mut self, range: Option<Range<usize>>, new: &str, kind: EditKind, cx: &mut Context<Self>) {
        if self.disabled || self.read_only {
            return;
        }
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
        }
    }

    fn cut(&mut self, cx: &mut Context<Self>) {
        if !self.buffer.sel.is_empty() && !self.secret {
            cx.write_to_clipboard(ClipboardItem::new_string(self.buffer.selected().to_string()));
            self.edit(None, "", EditKind::Other, cx);
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
            self.edit(None, &text, EditKind::Other, cx);
            self.pasted = Some(self.buffer.version());
        }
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
        self.moved(cx);
    }

    fn jump(&mut self, select: bool, at: usize, cx: &mut Context<Self>) {
        if select {
            self.buffer.select_to(at);
        } else {
            self.buffer.move_to(at);
        }
        self.moved(cx);
    }

    fn delete_back(&mut self, to: impl FnOnce(&Buffer, usize) -> usize, cx: &mut Context<Self>) {
        if self.buffer.sel.is_empty() {
            let caret = self.buffer.caret();
            let from = to(&self.buffer, caret);
            self.edit(Some(from..caret), "", EditKind::Deleting, cx);
        } else {
            self.edit(None, "", EditKind::Deleting, cx);
        }
    }

    fn delete_forward(&mut self, to: impl FnOnce(&Buffer, usize) -> usize, cx: &mut Context<Self>) {
        if self.buffer.sel.is_empty() {
            let caret = self.buffer.caret();
            let until = to(&self.buffer, caret);
            self.edit(Some(caret..until), "", EditKind::Deleting, cx);
        } else {
            self.edit(None, "", EditKind::Deleting, cx);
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

    /// The caret one visual row up or down, its x kept; past the ends, the text's ends.
    fn vertical(&self, down: bool) -> usize {
        let p = self.position_of(self.buffer.caret());
        let y = if down { p.y + self.line_h } else { p.y - self.line_h };
        if y < px(0.) {
            return 0;
        }
        let total = self.laid.last().map_or(px(0.), |l| l.y + l.line.size(self.line_h).height);
        if y >= total {
            return self.buffer.len();
        }
        self.index_at_local(point(p.x, y))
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
        if self.emoji_ui.open && !shift {
            self.emoji_move(down, cx);
            return;
        }
        if self.popup_keys {
            cx.emit(InputEvent::Arrow { down, shift });
            return;
        }
        // A textarea's first line: Up leaves it, for an owner that has a field above it.
        if self.multiline
            && self.claim_arrows
            && !down
            && !shift
            && self.buffer.sel.is_empty()
            && self.buffer.text.byte_to_line(self.buffer.caret()) == 0
        {
            cx.emit(InputEvent::Arrow { down, shift });
        } else if self.multiline {
            let at = self.vertical(down);
            self.jump(shift, at, cx);
        } else if self.claim_arrows {
            cx.emit(InputEvent::Arrow { down, shift });
        } else {
            cx.propagate();
        }
    }

    fn enter(&mut self, shift: bool, cx: &mut Context<Self>) {
        // An input method's Enter is the composition's own.
        if self.emoji_ui.open && !shift && self.buffer.marked.is_none() {
            self.emoji_insert(self.emoji_ui.active, cx);
            return;
        }
        if self.popup_keys && !shift {
            cx.emit(InputEvent::Submit { shift: false, ctrl: false });
            return;
        }
        if self.multiline && (shift || !self.enter_submits) {
            self.edit(None, "\n", EditKind::Other, cx);
        } else if self.multiline {
            cx.emit(InputEvent::Submit { shift: false, ctrl: false });
        } else {
            cx.emit(InputEvent::Submit { shift, ctrl: false });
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
        self.blink_off = false;
        self.blink_epoch += 1;
        if !focused || cfg!(test) || crate::hook("GITVOLT_BENCH").is_some() {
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
                    input.blink_off = i % 2 == 0 && i + 1 < BLINKS * 2;
                    cx.notify();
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
            .key_context("TextInput")
            .track_focus(&self.focus)
            // Tab takes the active emoji, before it would move the keyboard on.
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                let m = e.keystroke.modifiers;
                if this.emoji_ui.open && e.keystroke.key == "tab" && !m.modified() {
                    this.emoji_insert(this.emoji_ui.active, cx);
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .flex()
            .items_center()
            .overflow_hidden()
            .when(!self.disabled, |d| d.cursor(CursorStyle::IBeam))
            .on_action(cx.listener(|this, _: &Backspace, _, cx| this.delete_back(Buffer::prev_grapheme, cx)))
            .on_action(cx.listener(|this, _: &Delete, _, cx| this.delete_forward(Buffer::next_grapheme, cx)))
            .on_action(cx.listener(|this, _: &DeleteWordLeft, _, cx| this.delete_back(Buffer::word_left, cx)))
            .on_action(cx.listener(|this, _: &DeleteWordRight, _, cx| this.delete_forward(Buffer::word_right, cx)))
            .on_action(cx.listener(|this, _: &DeleteToStart, _, cx| this.delete_back(|_, _| 0, cx)))
            .on_action(cx.listener(|this, _: &DeleteToEnd, _, cx| this.delete_forward(|b, _| b.len(), cx)))
            .on_action(cx.listener(|this, _: &Left, _, cx| this.collapse_or(false, Buffer::prev_grapheme, cx)))
            .on_action(cx.listener(|this, _: &Right, _, cx| this.collapse_or(true, Buffer::next_grapheme, cx)))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.arrow(false, false, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.arrow(true, false, cx)))
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.arrow(false, true, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.arrow(true, true, cx)))
            .on_action(
                cx.listener(|this, _: &WordLeft, _, cx| {
                    this.jump(false, this.buffer.word_left(this.buffer.caret()), cx)
                }),
            )
            .on_action(cx.listener(|this, _: &WordRight, _, cx| {
                this.jump(false, this.buffer.word_right(this.buffer.caret()), cx)
            }))
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| {
                this.jump(true, this.buffer.prev_grapheme(this.buffer.caret()), cx)
            }))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| {
                this.jump(true, this.buffer.next_grapheme(this.buffer.caret()), cx)
            }))
            .on_action(cx.listener(|this, _: &SelectWordLeft, _, cx| {
                this.jump(true, this.buffer.word_left(this.buffer.caret()), cx)
            }))
            .on_action(cx.listener(|this, _: &SelectWordRight, _, cx| {
                this.jump(true, this.buffer.word_right(this.buffer.caret()), cx)
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_everything(cx)))
            .on_action(cx.listener(|this, _: &Home, _, cx| this.jump(false, this.row_end(false), cx)))
            .on_action(cx.listener(|this, _: &End, _, cx| this.jump(false, this.row_end(true), cx)))
            .on_action(cx.listener(|this, _: &SelectHome, _, cx| this.jump(true, this.row_end(false), cx)))
            .on_action(cx.listener(|this, _: &SelectEnd, _, cx| this.jump(true, this.row_end(true), cx)))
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
            .on_action(cx.listener(|_, _: &CtrlEnter, _, cx| cx.emit(InputEvent::Submit { shift: false, ctrl: true })))
            .on_action(
                cx.listener(|_, _: &CtrlShiftEnter, _, cx| cx.emit(InputEvent::Submit { shift: true, ctrl: true })),
            )
            .on_action(cx.listener(Self::escape))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_middle_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_down))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, _| this.selecting = false))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, _| this.selecting = false))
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

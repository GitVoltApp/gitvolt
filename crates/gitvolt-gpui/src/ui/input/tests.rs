use super::*;
use crate::Opened as _;
use crate::app::tests::by_os;
use std::prelude::v1::test;

fn buf(text: &str) -> Buffer {
    let mut b = Buffer::new(false);
    b.set(text);
    b
}

#[test]
fn typing_replaces_the_selection_and_runs_together_for_undo() {
    let mut b = buf("hello");
    b.select_all();
    b.replace(None, "a", EditKind::Typing);
    b.replace(None, "b", EditKind::Typing);
    assert_eq!(b.text, "ab");
    assert_eq!(b.caret(), 2);
    assert!(b.undo());
    assert_eq!(b.text, "hello");
    assert_eq!(b.sel, 0..5, "the selection comes back with it");
    assert!(b.redo());
    assert_eq!(b.text, "ab");
}

#[test]
fn a_caret_move_ends_the_undo_run() {
    let mut b = buf("");
    b.replace(None, "a", EditKind::Typing);
    b.move_to(0);
    b.replace(None, "b", EditKind::Typing);
    assert_eq!(b.text, "ba");
    b.undo();
    assert_eq!(b.text, "a");
    b.undo();
    assert_eq!(b.text, "");
    assert!(!b.undo());
}

#[test]
fn a_field_takes_one_line_a_textarea_keeps_them() {
    let mut b = buf("");
    b.replace(None, "a\r\nb\n\nc\r\n", EditKind::Other);
    assert_eq!(b.text, "a b  c", "Chromium's: each break a space, the ones at the end gone");
    let mut t = Buffer::new(true);
    t.replace(None, "a\r\nb", EditKind::Other);
    assert_eq!(t.text, "a\nb");
}

#[test]
fn words_move_as_in_a_browser_on_linux() {
    let b = buf("foo-bar  baz");
    assert_eq!(b.word_right(0), 3);
    assert_eq!(b.word_right(3), 7);
    assert_eq!(b.word_right(7), 12);
    assert_eq!(b.word_left(12), 9);
    assert_eq!(b.word_left(9), 4);
    assert_eq!(b.word_left(4), 0);
    assert_eq!(b.word_left(0), 0);
    assert_eq!(b.word_right(12), 12);
}

#[test]
fn a_double_click_takes_the_word_the_spaces_or_the_mark() {
    let b = buf("foo-bar  baz");
    assert_eq!(b.word_at(1), 0..3);
    assert_eq!(b.word_at(3), 3..4);
    assert_eq!(b.word_at(8), 7..9);
    assert_eq!(b.word_at(12), 9..12, "at the end, the word before it");
}

#[test]
fn graphemes_and_utf16_are_counted_right() {
    let b = buf("a\u{1F600}e\u{301}");
    assert_eq!(b.next_grapheme(0), 1);
    assert_eq!(b.next_grapheme(1), 5);
    assert_eq!(b.next_grapheme(5), 8);
    assert_eq!(b.prev_grapheme(8), 5);
    assert_eq!(b.prev_grapheme(5), 1);
    assert_eq!(b.to_utf16(5), 3);
    assert_eq!(b.utf8_of(3), 5);
}

#[test]
fn a_composition_stands_marked_and_commits_on_replace() {
    let mut b = buf("x");
    b.replace_marked(None, "ka", None);
    assert_eq!(b.marked, Some(1..3));
    b.replace_marked(None, "か", None);
    assert_eq!(b.text, "xか");
    assert_eq!(b.marked, Some(1..4));
    b.replace(None, "火", EditKind::Typing);
    assert_eq!(b.text, "x火");
    assert_eq!(b.marked, None);
    assert_eq!(b.caret(), 4);
    b.undo();
    assert_eq!(b.text, "x", "one undo takes the whole composition");
}

#[test]
fn selecting_past_the_anchor_turns_it_around() {
    let mut b = buf("abcdef");
    b.move_to(3);
    b.select_to(5);
    assert_eq!((b.sel.clone(), b.reversed), (3..5, false));
    b.select_to(1);
    assert_eq!((b.sel.clone(), b.reversed), (1..3, true));
    assert_eq!(b.caret(), 1);
    assert_eq!(b.selected(), "bc");
}

struct Host {
    input: Entity<TextInput>,
    events: Vec<InputEvent>,
}
impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(300.)).h(px(40.)).text_size(px(13.)).line_height(px(18.)).child(self.input.clone())
    }
}

fn host(cx: &mut TestAppContext, multi: bool) -> (Entity<Host>, VisualTestContext) {
    cx.update(bind_keys);
    let window = cx
        .update(|cx| {
            cx.open_window(WindowOptions::default(), move |window, cx| {
                let input =
                    cx.new(|cx| if multi { TextInput::multiline(cx) } else { TextInput::new(cx).claim_escape() });
                window.focus(&input.read(cx).focus.clone(), cx);
                cx.new(|cx| {
                    cx.subscribe(&input, |this: &mut Host, _, e: &InputEvent, _| this.events.push(*e)).detach();
                    Host { input, events: Vec::new() }
                })
            })
        })
        .opened(cx);
    let view = window.root(cx).unwrap();
    let visual = VisualTestContext::from_window(window.into(), cx);
    (view, visual)
}

#[gpui::test]
fn keys_edit_the_field(cx: &mut TestAppContext) {
    let (view, mut cx) = host(cx, false);
    let text = |view: &Entity<Host>, cx: &mut VisualTestContext| {
        view.read_with(cx, |h, cx| h.input.read(cx).text().to_string())
    };
    cx.simulate_input("hello world");
    assert_eq!(text(&view, &mut cx), "hello world");
    cx.simulate_keystrokes(by_os("alt-backspace", "ctrl-backspace"));
    assert_eq!(text(&view, &mut cx), "hello ");
    cx.simulate_keystrokes("secondary-a backspace");
    assert_eq!(text(&view, &mut cx), "");
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(text(&view, &mut cx), "hello ");
    cx.simulate_keystrokes("home delete");
    assert_eq!(text(&view, &mut cx), "ello ");
    cx.simulate_keystrokes("enter escape");
    cx.run_until_parked();
    let events = view.read_with(&cx, |h, _| h.events.clone());
    assert!(events.contains(&InputEvent::Changed));
    assert!(events.contains(&InputEvent::Submit { shift: false, ctrl: false }));
    assert!(events.contains(&InputEvent::Escape));
}

#[gpui::test]
fn a_capped_field_takes_typing_and_pastes_up_to_its_length(cx: &mut TestAppContext) {
    let (view, mut cx) = host(cx, false);
    view.update(&mut cx, |h, cx| h.input.update(cx, |i, _| i.set_max_len(5)));
    let text = |cx: &mut VisualTestContext| view.read_with(cx, |h, cx| h.input.read(cx).text().to_string());
    cx.simulate_input("abcdefg");
    assert_eq!(text(&mut cx), "abcde");
    cx.write_to_clipboard(ClipboardItem::new_string("xyz".into()));
    cx.simulate_keystrokes("home shift-right secondary-v");
    assert_eq!(text(&mut cx), "xbcde", "a paste fills what the selection frees");
}

#[gpui::test]
fn a_textarea_breaks_lines_and_moves_between_them(cx: &mut TestAppContext) {
    let (view, mut cx) = host(cx, true);
    cx.simulate_input("ab");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("cd");
    cx.run_until_parked();
    view.read_with(&cx, |h, cx| assert_eq!(h.input.read(cx).text(), "ab\ncd"));
    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    view.read_with(&cx, |h, cx| assert!(h.input.read(cx).buffer.caret() <= 2));
    cx.simulate_keystrokes(by_os("cmd-down", "ctrl-end"));
    view.read_with(&cx, |h, cx| assert_eq!(h.input.read(cx).buffer.caret(), 5));
}

#[gpui::test]
fn a_click_places_the_caret_and_a_drag_selects(cx: &mut TestAppContext) {
    let (view, mut cx) = host(cx, false);
    cx.simulate_input("abcdefghij");
    cx.run_until_parked();
    let y = px(10.);
    cx.simulate_mouse_down(point(px(0.), y), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(point(px(0.), y), MouseButton::Left, Modifiers::none());
    view.read_with(&cx, |h, cx| assert_eq!(h.input.read(cx).buffer.caret(), 0));
    cx.simulate_mouse_down(point(px(0.), y), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(point(px(280.), y), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(point(px(280.), y), MouseButton::Left, Modifiers::none());
    view.read_with(&cx, |h, cx| assert_eq!(h.input.read(cx).buffer.sel, 0..10));
}

#[gpui::test]
fn ctrl_shift_enter_submits_with_shift(cx: &mut TestAppContext) {
    let (view, mut cx) = host(cx, true);
    cx.simulate_keystrokes("ctrl-enter ctrl-shift-enter");
    cx.run_until_parked();
    let events = view.read_with(&cx, |h, _| h.events.clone());
    assert!(events.contains(&InputEvent::Submit { shift: false, ctrl: true }));
    assert!(events.contains(&InputEvent::Submit { shift: true, ctrl: true }), "reply and resolve's key");
    view.update(&mut cx, |h, _| h.events.clear());
    cx.simulate_keystrokes("cmd-enter cmd-shift-enter");
    cx.run_until_parked();
    let events: Vec<_> = view
        .read_with(&cx, |h, _| h.events.iter().copied().filter(|e| matches!(e, InputEvent::Submit { .. })).collect());
    assert_eq!(
        events,
        [InputEvent::Submit { shift: false, ctrl: true }, InputEvent::Submit { shift: true, ctrl: true }],
        "Mod+Enter on macOS"
    );
}

#[gpui::test]
fn a_read_only_field_selects_and_copies_but_takes_no_edit(cx: &mut TestAppContext) {
    let (view, mut cx) = host(cx, false);
    view.update(&mut cx, |h, cx| {
        h.input.update(cx, |i, cx| {
            i.set_text("1.0", cx);
            i.set_read_only(true);
        })
    });
    cx.simulate_input("x");
    cx.simulate_keystrokes("backspace secondary-z secondary-a secondary-x");
    cx.run_until_parked();
    view.read_with(&cx, |h, cx| assert_eq!(h.input.read(cx).text(), "1.0"));
    cx.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("1.0"));
}

#[gpui::test]
fn a_read_only_fields_cut_leaves_the_clipboard(cx: &mut TestAppContext) {
    let (view, mut cx) = host(cx, false);
    view.update(&mut cx, |h, cx| {
        h.input.update(cx, |i, cx| {
            i.set_text("1.0", cx);
            i.set_read_only(true);
        })
    });
    cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
    cx.simulate_keystrokes("secondary-a secondary-x");
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("before"));
}

#[gpui::test]
fn a_disabled_field_is_no_tab_stop_and_doesnt_submit(cx: &mut TestAppContext) {
    let (view, mut cx) = host(cx, false);
    view.update(&mut cx, |h, cx| h.input.update(cx, |i, cx| i.set_disabled(true, cx)));
    cx.simulate_keystrokes("enter ctrl-enter");
    assert!(view.read_with(&cx, |h, _| h.events.iter().all(|e| !matches!(e, InputEvent::Submit { .. }))));
    let focus = view.read_with(&cx, |h, cx| h.input.read(cx).focus.clone());
    let reached = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.blur(cx);
            window.focus_next(cx);
            focus.is_focused(window)
        })
    };
    assert!(!reached(&mut cx), "Tab passes it");
    view.update(&mut cx, |h, cx| h.input.update(cx, |i, cx| i.set_disabled(false, cx)));
    cx.run_until_parked();
    assert!(reached(&mut cx), "a stop again");
}

/// A textarea with one platform's keys, and a run of keys from a text and a caret: the text, the selection, after.
fn keys_on(cx: &mut TestAppContext, mac: bool) -> impl FnMut(&str, usize, &str) -> (String, Range<usize>) {
    let (view, mut cx) = host(cx, true);
    cx.update(|_, cx| {
        cx.clear_key_bindings();
        bind_keys_on(cx, mac);
    });
    move |text, caret, keys| {
        view.update(&mut cx, |h, cx| h.input.update(cx, |i, cx| i.set_text_caret(text, caret, cx)));
        cx.run_until_parked();
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        view.read_with(&cx, |h, cx| (h.input.read(cx).text().to_string(), h.input.read(cx).buffer.sel.clone()))
    }
}

const TWO: &str = "one two\nthree four";

#[gpui::test]
fn on_macos_a_field_takes_cocoas_keys(cx: &mut TestAppContext) {
    let mut run = keys_on(cx, true);
    let at = |n: usize| (TWO.to_string(), n..n);
    assert_eq!(run(TWO, 18, "alt-left"), at(14), "Option+← a word");
    assert_eq!(run(TWO, 14, "alt-right"), at(18));
    assert_eq!(run(TWO, 18, "alt-shift-left").1, 14..18);
    assert_eq!(run(TWO, 18, "ctrl-left"), at(18), "Ctrl+← isn't a word on a Mac");
    assert_eq!(run(TWO, 12, "cmd-left"), at(8), "Cmd+← the line's start");
    assert_eq!(run(TWO, 12, "cmd-right"), at(18));
    assert_eq!(run(TWO, 12, "cmd-shift-left").1, 8..12);
    assert_eq!(run(TWO, 12, "cmd-up"), at(0), "Cmd+↑ the text's start");
    assert_eq!(run(TWO, 2, "cmd-down"), at(18));
    assert_eq!(run(TWO, 12, "ctrl-a"), at(8), "Ctrl+A the line's start, not Select all");
    assert_eq!(run(TWO, 2, "ctrl-e"), at(7));
    assert_eq!(run(TWO, 12, "ctrl-b ctrl-b ctrl-f"), at(11));
    assert!(run(TWO, 12, "ctrl-p").1.end < 8, "Ctrl+P a line up");
    assert!(run(TWO, 2, "ctrl-n").1.start > 8, "Ctrl+N a line down");
    assert_eq!(run(TWO, 18, "alt-backspace").0, "one two\nthree ");
    assert_eq!(run(TWO, 8, "alt-delete").0, "one two\n four");
    assert_eq!(run(TWO, 14, "cmd-backspace").0, "one two\nfour", "Cmd+Backspace to the line's start");
    assert_eq!(run(TWO, 10, "cmd-delete").0, "one two\nth");
    assert_eq!(run(TWO, 9, "ctrl-h ctrl-d").0, "one two\nree four");
    assert_eq!(run(TWO, 10, "ctrl-k").0, "one two\nth", "Ctrl+K to the line's end");
    assert_eq!(run(TWO, 7, "ctrl-k").0, "one twothree four", "and at its end, its break");
    assert_eq!(run(TWO, 12, "cmd-a").1, 0..18);
    assert_eq!(run(TWO, 0, "alt-shift-right cmd-c cmd-x").0, " two\nthree four");
    assert_eq!(run(TWO, 18, "cmd-v").0, "one two\nthree fourone", "Cmd+C copied, Cmd+V pastes");
    assert_eq!(run(TWO, 18, "cmd-v cmd-z").0, TWO);
    assert_eq!(run(TWO, 18, "cmd-v cmd-z cmd-shift-z").0, "one two\nthree fourone");
}

#[gpui::test]
fn off_macos_a_fields_keys_are_chromiums_on_linux(cx: &mut TestAppContext) {
    let mut run = keys_on(cx, false);
    let at = |n: usize| (TWO.to_string(), n..n);
    assert_eq!(run(TWO, 18, "ctrl-left"), at(14));
    assert_eq!(run(TWO, 18, "alt-left"), at(18));
    assert_eq!(run(TWO, 12, "ctrl-a").1, 0..18, "Ctrl+A selects all");
    assert_eq!(run(TWO, 12, "ctrl-home"), at(0));
    assert_eq!(run(TWO, 2, "ctrl-end"), at(18));
    assert_eq!(run(TWO, 12, "cmd-left ctrl-e ctrl-k cmd-backspace").0, TWO, "macOS' keys do nothing");
    assert_eq!(run(TWO, 18, "ctrl-backspace").0, "one two\nthree ");
    assert_eq!(run(TWO, 0, "ctrl-shift-right ctrl-insert ctrl-x").0, " two\nthree four");
    assert_eq!(run(TWO, 18, "shift-insert ctrl-z ctrl-y").0, "one two\nthree fourone");
}

/// The string-based moves the rope's replaced, as they were.
mod by_string {
    use unicode_segmentation::UnicodeSegmentation;

    fn is_word(c: char) -> bool {
        c.is_alphanumeric() || c == '_'
    }

    pub(super) fn prev_grapheme(t: &str, at: usize) -> usize {
        t[..at].grapheme_indices(true).next_back().map_or(0, |(i, _)| i)
    }

    pub(super) fn next_grapheme(t: &str, at: usize) -> usize {
        t[at..].grapheme_indices(true).nth(1).map_or(t.len(), |(i, _)| at + i)
    }

    pub(super) fn word_left(t: &str, at: usize) -> usize {
        let mut chars = t[..at].char_indices().rev().peekable();
        while chars.peek().is_some_and(|(_, c)| !is_word(*c)) {
            chars.next();
        }
        let mut start = chars.peek().map_or(0, |(i, _)| *i);
        for (i, c) in chars {
            if !is_word(c) {
                break;
            }
            start = i;
        }
        start
    }

    pub(super) fn word_right(t: &str, at: usize) -> usize {
        let mut chars = t[at..].char_indices().peekable();
        while chars.peek().is_some_and(|(_, c)| !is_word(*c)) {
            chars.next();
        }
        for (i, c) in chars {
            if !is_word(c) {
                return at + i;
            }
        }
        t.len()
    }

    pub(super) fn line_at(t: &str, at: usize) -> std::ops::Range<usize> {
        let start = t[..at].rfind('\n').map_or(0, |i| i + 1);
        start..t[at..].find('\n').map_or(t.len(), |i| at + i)
    }
}

#[test]
fn a_big_texts_moves_are_a_strings_across_the_ropes_chunks() {
    // Graphemes of several chunks' worth, some of them split where a chunk ends: combining marks, a flag, a family.
    let text: String =
        (0..120).map(|i| format!("añ_{i} 漢字 e\u{301}\u{302} 🇨🇦 👨‍👩‍👧 x-y\t{}\n", "z".repeat(i % 7))).collect();
    let mut b = Buffer::new(true);
    b.set(&text);
    assert!(b.text.chunks().count() > 4, "spread over chunks");
    let t = text.as_str();
    for (at, _) in t.char_indices().chain([(t.len(), ' ')]) {
        assert_eq!(b.prev_grapheme(at), by_string::prev_grapheme(t, at), "prev grapheme from {at}");
        if at < t.len() {
            assert_eq!(b.next_grapheme(at), by_string::next_grapheme(t, at), "next grapheme from {at}");
        }
        assert_eq!(b.word_left(at), by_string::word_left(t, at), "word left from {at}");
        assert_eq!(b.word_right(at), by_string::word_right(t, at), "word right from {at}");
        assert_eq!(b.line_at(at), by_string::line_at(t, at), "line at {at}");
        let u = t[..at].encode_utf16().count();
        assert_eq!((b.to_utf16(at), b.utf8_of(u)), (u, at), "UTF-16 at {at}");
    }
    assert_eq!(b.len_utf16(), t.encode_utf16().count());
}

#[test]
fn multi_byte_text_is_edited_and_selected_by_its_bytes() {
    let mut b = buf("añ漢😀z");
    b.move_to(3);
    b.replace(None, "ü", EditKind::Typing);
    assert_eq!(b.text, "añü漢😀z");
    b.sel = 5..12;
    assert_eq!(b.selected(), "漢😀");
    b.replace(None, "é", EditKind::Typing);
    assert_eq!((b.flat(), b.caret()), ("añüéz", 7));
    assert_eq!(b.word_at(3), 0..8, "letters of two bytes are a word's");
    assert!(b.undo());
    assert_eq!(b.flat(), "añ漢😀z", "one run of typing, one undo; the flat text follows it");
}

#[test]
fn a_textarea_breaks_lines_at_lf_alone() {
    let mut t = Buffer::new(true);
    t.set("one\r\ntwo\rthree\n");
    assert_eq!(t.text, "one\ntwo\nthree\n");
    assert_eq!(t.line_at(5), 4..7);
    assert_eq!(t.line_at(t.len()), t.len()..t.len(), "the empty line after the last break");
    // An input method's text isn't cleaned: a lone CR, a line or paragraph separator or a form feed is no line break,
    // as `split('\n')` sees it and the diff cuts it.
    t.move_to(0);
    t.replace_marked(None, "a\rb\u{2028}c\u{2029}d\u{c}e", None);
    assert_eq!(t.line_at(2), 0..16);
    assert_eq!(t.text.len_lines(), 4);
}

#[test]
fn an_emojis_utf16_ranges_round_out_of_its_surrogates() {
    let mut b = buf("a😀b");
    assert_eq!(b.len_utf16(), 4);
    assert_eq!(b.range_to_utf16(&(1..5)), 1..3);
    assert_eq!(b.utf8_of(2), 5, "inside the surrogate pair: after the emoji");
    assert_eq!(b.utf8_of(99), b.len(), "past the end: the end");
    assert_eq!(b.range_from_utf16(&(3..4)), 5..6);
    // A composition over the emoji, as an input method sends it: in UTF-16.
    let r = b.range_from_utf16(&(1..3));
    b.replace_marked(Some(r), "👍🏽", Some(0..8));
    assert_eq!(b.text, "a👍🏽b");
    assert_eq!(b.marked.as_ref().map(|m| b.range_to_utf16(m)), Some(1..5));
    assert_eq!(b.range_to_utf16(&b.sel), 1..5);
    b.replace(None, "🎉", EditKind::Typing);
    assert_eq!((b.flat(), b.to_utf16(b.caret())), ("a🎉b", 3));
}

#[test]
fn undo_and_redo_walk_back_and_forth_through_a_thousand_edits() {
    let mut b = Buffer::new(true);
    b.set("start\n");
    let mut seen = vec![b.flat().to_string()];
    for i in 0..1000 {
        let at = b.text.char_to_byte(b.text.byte_to_char(i * 7 % (b.len() + 1)));
        b.move_to(at);
        match i % 4 {
            0 => b.replace(None, "ж\n", EditKind::Typing),
            1 => b.replace(None, "😀", EditKind::Other),
            2 if at > 0 => b.replace(Some(b.prev_grapheme(at)..at), "", EditKind::Deleting),
            _ => b.replace(None, "x", EditKind::Typing),
        }
        seen.push(b.flat().to_string());
    }
    for want in seen.iter().rev().skip(1) {
        assert!(b.undo());
        assert_eq!(b.text, want.as_str());
    }
    assert!(!b.undo());
    for want in seen.iter().skip(1) {
        assert!(b.redo());
        assert_eq!(b.flat(), want);
    }
    assert!(!b.redo());
}

fn pairs(ranges: &[Range<usize>]) -> Vec<(usize, usize)> {
    ranges.iter().map(|r| (r.start, r.end)).collect()
}

#[test]
fn spelling_checks_the_visible_lines_and_each_changed_line_once() {
    use super::spelling::Spelling;
    use ropey::Rope;
    use std::cell::Cell;
    let calls = Cell::new(0);
    let check = |w: &str| {
        calls.set(calls.get() + 1);
        w != "teh"
    };
    let mut s = Spelling::default();
    let text = Rope::from_str("teh one\nok two\n```\nteh code\n```\nteh three");
    s.refresh(&text, 1, 0..6, 0, &check);
    assert_eq!(s.misspelled, [0..3, 32..35], "not in the fenced block");
    assert_eq!(calls.get(), 6);
    s.refresh(&text, 1, 0..6, 0, &check);
    assert_eq!(calls.get(), 6, "nothing changed: nothing checked");
    // An edit on one line: that line only.
    let text = Rope::from_str("teh one\nok twoo\n```\nteh code\n```\nteh three");
    s.refresh(&text, 2, 0..6, 0, &check);
    assert_eq!((calls.get(), pairs(&s.misspelled)), (8, vec![(0, 3), (33, 36)]));
    // Scrolled: only what's on screen, from the cache.
    s.refresh(&text, 2, 5..6, 0, &check);
    assert_eq!((calls.get(), pairs(&s.misspelled)), (8, vec![(33, 36)]));
    // The user's words changed: checked again.
    s.refresh(&text, 2, 5..6, 1, &check);
    assert_eq!(calls.get(), 10);
    // The word being typed isn't marked until the caret leaves it, or the field the keyboard.
    s.typing = true;
    assert_eq!(s.shown(36, true).count(), 0);
    assert_eq!(s.shown(36, false).count(), 1);
    assert_eq!(s.shown(38, true).count(), 1);
}

fn spell_host(cx: &mut TestAppContext) -> (Entity<Host>, VisualTestContext) {
    cx.update(crate::ui::init);
    crate::spell::load_for_test();
    let window = cx
        .update(|cx| {
            cx.open_window(WindowOptions::default(), move |window, cx| {
                let input = cx.new(|cx| TextInput::multiline(cx).spell_check(true));
                window.focus(&input.read(cx).focus.clone(), cx);
                cx.new(|cx| {
                    cx.subscribe(&input, |this: &mut Host, _, e: &InputEvent, _| this.events.push(*e)).detach();
                    Host { input, events: Vec::new() }
                })
            })
        })
        .opened(cx);
    let view = window.root(cx).unwrap();
    (view, VisualTestContext::from_window(window.into(), cx))
}

#[gpui::test]
fn a_misspelled_words_menu_offers_suggestions_and_a_pick_is_one_undo_step(cx: &mut TestAppContext) {
    let (view, mut cx) = spell_host(cx);
    cx.simulate_input("fix teh bug");
    cx.run_until_parked();
    let input = view.read_with(&cx, |h, _| h.input.clone());
    input.read_with(&cx, |i, _| assert_eq!(pairs(&i.spelling.misspelled), [(4, 7)]));
    let (at, h) = input.read_with(&cx, |i, _| i.point_of(5).unwrap());
    let at = at + point(px(1.), h / 2.);
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    let rows = cx.update(|_, cx| crate::ui::menu::shown(cx));
    let labels: Vec<&str> = rows[0].iter().map(|r| r.trim_start_matches('*')).collect();
    let add = labels.iter().position(|l| *l == "Add to dictionary").unwrap();
    assert!(add >= 2 && labels[add - 1] == "-" && labels[..add - 1].contains(&"the"), "{labels:?}");
    assert_eq!(labels[add + 1..], ["-", "Cut", "Copy", "Paste", "Select all"]);
    input.read_with(&cx, |i, _| assert_eq!(i.buffer.selected(), "teh", "the word is selected, as Chromium does"));
    // The first row is active: Enter picks it.
    let first = labels[0].to_string();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    input.read_with(&cx, |i, _| assert_eq!(i.text(), format!("fix {first} bug")));
    cx.simulate_keystrokes("secondary-z");
    input.read_with(&cx, |i, _| assert_eq!(i.text(), "fix teh bug"));
}

#[gpui::test]
fn add_to_dictionary_unmarks_the_word_and_remove_brings_it_back(cx: &mut TestAppContext) {
    let (view, mut cx) = spell_host(cx);
    cx.simulate_input("the xyzzyq ");
    cx.run_until_parked();
    let input = view.read_with(&cx, |h, _| h.input.clone());
    let misspelled = input.read_with(&cx, |i, _| i.spelling.misspelled.clone());
    assert_eq!(pairs(&misspelled), [(4, 10)]);
    let rows = input.update(&mut cx, |i, cx| i.menu_rows(Some(4..10), cx));
    assert_eq!(crate::ui::menu::labels(&rows)[0], "Add to dictionary", "no suggestions: no rows for them");
    let add = crate::ui::menu::action(&rows, "spell.add").unwrap().run.clone();
    cx.update(|window, cx| add(window, cx));
    cx.run_until_parked();
    input.read_with(&cx, |i, _| assert!(i.spelling.misspelled.is_empty()));
    input.update(&mut cx, |i, _| i.buffer.sel = 4..10);
    let rows = input.update(&mut cx, |i, cx| i.menu_rows(None, cx));
    let remove = crate::ui::menu::action(&rows, "spell.remove").expect("an added word can be removed").run.clone();
    cx.update(|window, cx| remove(window, cx));
    cx.run_until_parked();
    input.read_with(&cx, |i, _| assert_eq!(pairs(&i.spelling.misspelled), [(4, 10)]));
}

#[gpui::test]
fn a_field_without_spell_check_has_the_edit_rows_only(cx: &mut TestAppContext) {
    cx.update(crate::ui::init);
    let (view, mut cx) = host(cx, false);
    cx.simulate_input("teh");
    cx.run_until_parked();
    let input = view.read_with(&cx, |h, _| h.input.clone());
    input.read_with(&cx, |i, _| assert!(i.spelling.misspelled.is_empty()));
    let rows = input.update(&mut cx, |i, cx| i.menu_rows(None, cx));
    assert_eq!(
        crate::ui::menu::labels(&rows),
        ["Cut [No text selected]", "Copy [No text selected]", "Paste [Nothing to paste]", "Select all"]
    );
}

/// Ctrl+→ and Ctrl+← from each end of `text` as far as they go, in UTF-16 offsets (what Chromium's `selectionStart` says).
fn stops(text: &str) -> (Vec<usize>, Vec<usize>) {
    let b = buf(text);
    let walk = |step: &dyn Fn(&Buffer, usize) -> usize, from: usize| {
        let (mut at, mut out) = (from, Vec::new());
        loop {
            let next = step(&b, at);
            if next == at {
                return out;
            }
            at = next;
            out.push(b.to_utf16(at));
        }
    };
    (walk(&words::word_right, 0), walk(&words::word_left, text.len()))
}

#[test]
fn words_move_as_chromiums_do_on_linux() {
    // Measured in Chromium 153's `<input>`, Ctrl+→ from the start and Ctrl+← from the end.
    let cases: &[(&str, &[usize], &[usize])] = &[
        ("foo-bar  baz", &[3, 4, 7, 12], &[9, 4, 3, 0]),
        ("hello, world.", &[5, 6, 12, 13], &[12, 7, 5, 0]),
        ("a_b c.d/e", &[3, 5, 6, 7, 8, 9], &[8, 7, 6, 5, 4, 0]),
        ("foo...bar", &[3, 6, 9], &[6, 3, 0]),
        ("x = y(1, 2);", &[1, 3, 5, 6, 7, 8, 10, 12], &[10, 9, 7, 6, 5, 4, 2, 0]),
        ("日本語のテキストです", &[10], &[0]),
        ("中文分词测试", &[6], &[0]),
        ("abc 😀 def", &[3, 6, 10], &[7, 4, 0]),
        ("ab😀😀cd", &[2, 6, 8], &[6, 2, 0]),
        ("ab 👩‍👩‍👧 cd", &[2, 11, 14], &[12, 3, 0]),
        ("don't stop", &[5, 10], &[6, 0]),
        ("crates/gitvolt-gpui/src", &[6, 7, 14, 15, 19, 20, 23], &[20, 19, 15, 14, 7, 6, 0]),
        ("  lead", &[6], &[2, 0]),
        ("v1.2.3 ok", &[6, 9], &[7, 0]),
        ("a==b", &[1, 3, 4], &[3, 1, 0]),
        ("a::b", &[1, 3, 4], &[3, 1, 0]),
        ("__init__ x", &[8, 10], &[9, 0]),
        ("#123 fix", &[1, 4, 8], &[5, 1, 0]),
        ("x\u{a0}y", &[1, 3], &[2, 0]),
        ("é—è", &[1, 2, 3], &[2, 1, 0]),
        ("привет мир", &[6, 10], &[7, 0]),
        ("한국어 문장", &[3, 6], &[4, 0]),
        ("กรุงเทพมหานคร", &[13], &[0]),
    ];
    for (text, right, left) in cases {
        assert_eq!(stops(text), (right.to_vec(), left.to_vec()), "{text}");
    }
}

#[test]
fn ctrl_arrows_cross_lines_and_ctrl_backspace_joins_them() {
    let mut b = Buffer::new(true);
    b.set("ab cd\nef gh\n\nij");
    let mut at = 0;
    let mut right = Vec::new();
    while words::word_right(&b, at) != at {
        at = words::word_right(&b, at);
        right.push(at);
    }
    assert_eq!(right, [2, 5, 6, 8, 11, 12, 13, 15], "Chromium's: a line's start, an empty line, each a stop");
    b.set("ab  \n  cd");
    assert_eq!(words::word_right(&b, 2), 4, "a line's end");
    assert_eq!(words::word_right(&b, 4), 9, "past the next line's spaces, to its word's end");
    // Chromium 153's caret doesn't move here; its Ctrl+Backspace deletes the line break, and so does the caret go over it.
    b.set("ab cd\nef");
    assert_eq!(words::word_left(&b, 6), 5);
    b.set("ab\ncd");
    assert_eq!((words::word_left(&b, 3), words::delete_word_right(&b, 2)), (2, 3), "only the line break goes");
}

#[test]
fn ctrl_backspace_and_ctrl_delete_take_chromiums_words() {
    // (text, caret, after Ctrl+Backspace, after Ctrl+Delete), measured in Chromium 153.
    let cases = [
        ("foo-bar  baz", 9, "foo-baz", "foo-bar  "),
        ("foo-bar  baz", 7, "foo-  baz", "foo-bar"),
        ("foo-bar  baz", 4, "foobar  baz", "foo-  baz"),
        ("hello, world", 7, "helloworld", "hello, "),
    ];
    for (text, at, back, forward) in cases {
        let mut b = buf(text);
        b.replace(Some(words::word_left(&b, at)..at), "", EditKind::WordBack);
        assert_eq!(b.text, back, "{text} at {at}");
        let mut b = buf(text);
        b.replace(Some(at..words::delete_word_right(&b, at)), "", EditKind::WordForward);
        assert_eq!(b.text, forward, "{text} at {at}");
    }
}

#[test]
fn a_double_click_takes_icus_word_a_triple_click_the_paragraph() {
    let word = |text: &str, at: usize| {
        let b = buf(text);
        b.slice(words::word_at(&b, at)).into_owned()
    };
    assert_eq!(word("foo-bar  baz", 1), "foo");
    assert_eq!(word("foo-bar  baz", 4), "bar", "on a break, the word after it");
    assert_eq!(word("foo-bar  baz", 8), "  ");
    assert_eq!(word("foo-bar  baz", 12), "baz", "at the end, the word before it");
    assert_eq!(word("日本語のテキストです", 3), "日本語のテキストです");
    assert_eq!(word("a_b.c d", 0), "a_b", "a full stop splits letters, as Chromium's ICU does");
    assert_eq!(word("don't", 1), "don't");
    assert_eq!(word("12.5 kg", 1), "12.5");
    let mut b = Buffer::new(true);
    b.set("ab cd\nef gh ij kl\nmn");
    assert_eq!(words::paragraph_at(&b, 8), 6..18, "its line break with it");
    assert_eq!(words::paragraph_at(&b, 19), 18..20);
    b.set("ab\n\ncd");
    assert_eq!(words::paragraph_at(&b, 3), 3..4);
}

#[test]
fn backspace_takes_an_emoji_whole_and_one_code_point_of_anything_else() {
    // (text, what Backspace leaves), Chromium 153's.
    let cases = [
        ("a😀", "a"),
        ("a👩‍👩‍👧", "a"),
        ("a🇨🇦", "a"),
        ("a1\u{FE0F}\u{20E3}", "a"),
        ("a👍🏽", "a"),
        ("ae\u{301}", "ae"),
        ("a\u{1100}\u{1161}\u{11A8}", "a\u{1100}\u{1161}"),
        ("aक्षि", "aक्ष"),
        ("aกำ", "aก"),
    ];
    for (text, left) in cases {
        let b = buf(text);
        assert_eq!(&text[..words::backspace_from(&b, text.len())], left, "{text}");
        assert_eq!(b.next_grapheme(1), text.len(), "Delete takes {text}'s cluster whole");
    }
}

/// The texts one Ctrl+Z after another walks back through.
fn undo_steps(b: &mut Buffer) -> Vec<String> {
    let mut out = vec![b.text.to_string()];
    while b.undo() {
        out.push(b.text.to_string());
    }
    out
}

#[test]
fn undo_steps_are_chromiums() {
    let type_ = |b: &mut Buffer, t: &str| b.replace(None, t, EditKind::Typing);
    let back = |b: &mut Buffer, kind| {
        let at = b.caret();
        let from = if kind == EditKind::WordBack { words::word_left(b, at) } else { words::backspace_from(b, at) };
        b.replace(Some(from..at), "", kind);
    };
    let mut b = buf("");
    type_(&mut b, "abc");
    back(&mut b, EditKind::Backspace);
    type_(&mut b, "d");
    back(&mut b, EditKind::Backspace);
    type_(&mut b, "e");
    assert_eq!(
        undo_steps(&mut b),
        ["abe", "abd", "abc", ""],
        "a Backspace after typing starts a step, typing goes on it"
    );
    let mut b = buf("");
    type_(&mut b, "ab cd ef");
    back(&mut b, EditKind::WordBack);
    back(&mut b, EditKind::WordBack);
    assert_eq!(undo_steps(&mut b), ["ab ", "ab cd ", "ab cd ef", ""], "each word deleted is a step");
    let mut b = buf("abcdef");
    b.move_to(4);
    back(&mut b, EditKind::Backspace);
    b.replace(Some(3..4), "", EditKind::ForwardDelete);
    assert_eq!(undo_steps(&mut b), ["abcf", "abcef", "abcdef"], "Delete after Backspace is a step of its own");
    let mut b = Buffer::new(true);
    type_(&mut b, "ab");
    type_(&mut b, "\n");
    type_(&mut b, "cd");
    assert_eq!(undo_steps(&mut b), ["ab\ncd", ""], "Enter goes on the typing");
}

/// A field over another, `height` tall: for the page keys, Tab, and the pointer.
struct Pair {
    input: Entity<TextInput>,
    other: Entity<TextInput>,
    events: Vec<InputEvent>,
    height: Pixels,
}
impl Render for Pair {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .text_size(px(13.))
            .line_height(px(18.))
            .child(div().w(px(300.)).h(self.height).child(self.input.clone()))
            .child(div().w(px(300.)).h(px(20.)).child(self.other.clone()))
    }
}

fn pair(cx: &mut TestAppContext, multi: bool, height: f32, text: &str) -> (Entity<Pair>, VisualTestContext) {
    cx.update(bind_keys);
    let text = text.to_string();
    let window = cx
        .update(|cx| {
            cx.open_window(WindowOptions::default(), move |window, cx| {
                let input = cx.new(|cx| {
                    let mut i = if multi { TextInput::multiline(cx) } else { TextInput::new(cx) };
                    i.set_text(&text, cx);
                    i
                });
                let other = cx.new(TextInput::new);
                window.focus(&input.read(cx).focus.clone(), cx);
                cx.new(|cx| {
                    cx.subscribe(&input, |this: &mut Pair, _, e: &InputEvent, _| this.events.push(*e)).detach();
                    Pair { input, other, events: Vec::new(), height: px(height) }
                })
            })
        })
        .opened(cx);
    let view = window.root(cx).unwrap();
    let visual = VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    (view, visual)
}

fn input_of(view: &Entity<Pair>, cx: &VisualTestContext) -> Entity<TextInput> {
    view.read_with(cx, |p, _| p.input.clone())
}

fn caret_to(input: &Entity<TextInput>, at: usize, cx: &mut VisualTestContext) {
    input.update(cx, |i, cx| {
        i.buffer.move_to(at);
        cx.notify();
    });
    cx.run_until_parked();
}

fn sel(input: &Entity<TextInput>, cx: &VisualTestContext) -> (Range<usize>, bool) {
    input.read_with(cx, |i, _| (i.buffer.sel.clone(), i.buffer.reversed))
}

/// Where the text's byte `at` is drawn, on its row's middle.
fn spot(input: &Entity<TextInput>, at: usize, cx: &VisualTestContext) -> Point<Pixels> {
    input.read_with(cx, |i, _| {
        let (p, h) = i.point_of(at).expect("laid out");
        point(p.x + px(1.), p.y + h / 2.)
    })
}

fn press(cx: &mut VisualTestContext, at: Point<Pixels>, clicks: usize, modifiers: Modifiers) {
    cx.simulate_event(MouseDownEvent {
        position: at,
        button: MouseButton::Left,
        modifiers,
        click_count: clicks,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent { position: at, button: MouseButton::Left, modifiers, click_count: clicks });
}

#[gpui::test]
fn up_and_down_keep_their_column_as_chromiums(cx: &mut TestAppContext) {
    let (view, mut cx) = pair(cx, true, 80., "abcdefgh\nab\nabcdefgh\nxyz");
    let input = input_of(&view, &cx);
    caret_to(&input, 6, &mut cx);
    let mut seen = Vec::new();
    for key in ["down", "down", "down", "down", "up", "up", "up", "up"] {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        seen.push(input.read_with(&cx, |i, _| i.buffer.caret()));
    }
    // Chromium 153: down through a short line and back to the column; the last line's Down goes to the end, the first's
    // Up to the start.
    assert_eq!(seen, [11, 18, 24, 24, 18, 11, 6, 0]);
    caret_to(&input, 6, &mut cx);
    cx.simulate_keystrokes("down shift-down");
    assert_eq!(sel(&input, &cx), (11..18, false), "Shift keeps the column too");
}

#[gpui::test]
fn the_page_keys_move_a_textarea_a_page(cx: &mut TestAppContext) {
    let text = (0..12).map(|i| format!("line{i:02}")).collect::<Vec<_>>().join("\n");
    // Four rows on screen: Chromium goes three, seven eighths of the view.
    let (view, mut cx) = pair(cx, true, 72., &text);
    let input = input_of(&view, &cx);
    caret_to(&input, 2, &mut cx);
    let mut seen = Vec::new();
    for _ in 0..4 {
        cx.simulate_keystrokes("pagedown");
        cx.run_until_parked();
        seen.push(input.read_with(&cx, |i, _| i.buffer.caret()));
    }
    assert_eq!(seen, [23, 44, 65, 83], "Chromium 153's, the last page to the end");
    cx.simulate_keystrokes("pageup pageup pageup pageup");
    cx.run_until_parked();
    assert_eq!(input.read_with(&cx, |i, _| i.buffer.caret()), 0);
    cx.simulate_keystrokes("shift-pagedown");
    assert_eq!(sel(&input, &cx), (0..23, false), "the column kept through the run");
}

#[gpui::test]
fn a_fields_up_and_down_go_to_its_ends(cx: &mut TestAppContext) {
    let (view, mut cx) = pair(cx, false, 20., "hello world");
    let input = input_of(&view, &cx);
    caret_to(&input, 4, &mut cx);
    cx.simulate_keystrokes("up");
    assert_eq!(sel(&input, &cx), (0..0, false));
    cx.simulate_keystrokes("down");
    assert_eq!(sel(&input, &cx), (11..11, false));
    cx.simulate_keystrokes("shift-up");
    assert_eq!(sel(&input, &cx), (0..11, true));
    cx.simulate_keystrokes(by_os("cmd-down", "ctrl-down"));
    assert_eq!(sel(&input, &cx), (11..11, false));
}

#[gpui::test]
fn typing_after_backspace_is_one_undo_step(cx: &mut TestAppContext) {
    let (view, mut cx) = pair(cx, false, 20., "");
    let input = input_of(&view, &cx);
    cx.simulate_input("abc");
    cx.simulate_keystrokes("backspace");
    cx.simulate_input("de");
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(input.read_with(&cx, |i, _| i.text().to_string()), "abc");
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(input.read_with(&cx, |i, _| i.text().to_string()), "");
}

/// Linux's and Windows' keys: a Mac's keyboard has no Insert.
#[gpui::test]
fn shift_delete_cuts_and_ctrl_insert_copies(cx: &mut TestAppContext) {
    let (view, mut cx) = pair(cx, false, 20., "hello");
    cx.update(|_, cx| {
        cx.clear_key_bindings();
        bind_keys_on(cx, false);
    });
    let input = input_of(&view, &cx);
    input.update(&mut cx, |i, _| i.buffer.sel = 1..4);
    cx.simulate_keystrokes("ctrl-insert");
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("ell"));
    cx.write_to_clipboard(ClipboardItem::new_string("QQ".into()));
    cx.simulate_keystrokes("shift-delete");
    assert_eq!(input.read_with(&cx, |i, _| i.text().to_string()), "ho");
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("ell"));
}

#[gpui::test]
fn tab_moves_the_keyboard_to_the_next_field(cx: &mut TestAppContext) {
    let (view, mut cx) = pair(cx, true, 40., "ab");
    let (input, other) = view.read_with(&cx, |p, _| (p.input.clone(), p.other.clone()));
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    assert_eq!(input.read_with(&cx, |i, _| i.text().to_string()), "ab", "no tab typed");
    assert!(cx.update(|window, cx| other.read(cx).is_focused(window)));
    cx.simulate_keystrokes("shift-tab");
    cx.run_until_parked();
    assert!(cx.update(|window, cx| input.read(cx).is_focused(window)));
}

#[gpui::test]
fn a_shift_click_after_a_double_click_extends_by_words(cx: &mut TestAppContext) {
    let (view, mut cx) = pair(cx, false, 20., "alpha beta gamma");
    let input = input_of(&view, &cx);
    let (beta, gam) = (spot(&input, 7, &cx), spot(&input, 13, &cx));
    press(&mut cx, beta, 1, Modifiers::none());
    press(&mut cx, beta, 2, Modifiers::none());
    assert_eq!(sel(&input, &cx), (6..10, false));
    press(&mut cx, gam, 1, Modifiers::shift());
    assert_eq!(sel(&input, &cx).0, 6..16, "Chromium 153: to gamma's end");
    let a = spot(&input, 2, &cx);
    press(&mut cx, a, 1, Modifiers::none());
    press(&mut cx, gam, 1, Modifiers::shift());
    assert_eq!(sel(&input, &cx).0, 2..13, "a single click's by characters");
}

#[gpui::test]
fn a_triple_click_takes_the_paragraph_and_its_line_break(cx: &mut TestAppContext) {
    let (view, mut cx) = pair(cx, true, 80., "ab cd\nef gh\nmn");
    let input = input_of(&view, &cx);
    let at = spot(&input, 8, &cx);
    press(&mut cx, at, 1, Modifiers::none());
    press(&mut cx, at, 2, Modifiers::none());
    press(&mut cx, at, 3, Modifiers::none());
    assert_eq!(sel(&input, &cx).0, 6..12);
    cx.simulate_input("x");
    assert_eq!(input.read_with(&cx, |i, _| i.text().to_string()), "ab cd\nxmn");
}

#[gpui::test]
fn a_dragged_selection_moves_in_one_undo_step(cx: &mut TestAppContext) {
    let (view, mut cx) = pair(cx, false, 20., "alpha beta gamma");
    let input = input_of(&view, &cx);
    input.update(&mut cx, |i, cx| {
        i.buffer.sel = 6..10;
        cx.notify();
    });
    cx.run_until_parked();
    let (from, to) = (spot(&input, 7, &cx), spot(&input, 16, &cx) + point(px(20.), px(0.)));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    assert_eq!(input.read_with(&cx, |i, _| i.text().to_string()), "alpha  gammabeta", "Chromium 153's");
    assert_eq!(sel(&input, &cx).0, 12..16, "the moved text selected");
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(input.read_with(&cx, |i, _| i.text().to_string()), "alpha beta gamma");
    // A press on the selection and no drag: the caret there.
    input.update(&mut cx, |i, _| i.buffer.sel = 2..12);
    let at = spot(&input, 6, &cx) - point(px(1.), px(0.));
    press(&mut cx, at, 1, Modifiers::none());
    assert_eq!(sel(&input, &cx).0, 6..6);
}

/// A page's text over nothing else: as tall as its lines.
struct Page {
    text: Entity<TextInput>,
}
impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(300.))
            .text_size(px(13.))
            .line_height(px(18.))
            .child(div().child(self.text.clone()))
            .child(div().h(px(18.)).child("after"))
    }
}

#[gpui::test]
fn a_pages_text_selects_as_chromiums_and_takes_only_copy(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let window = cx
        .update(|cx| {
            cx.open_window(WindowOptions::default(), move |_, cx| {
                let text = cx.new(|cx| {
                    let mut i = TextInput::multiline(cx).plain();
                    i.set_text("Fix the ferry times\n\nThe timetable's late boats.", cx);
                    i
                });
                cx.new(|_| Page { text })
            })
        })
        .opened(cx);
    let input = window.read_with(cx, |p, _| p.text.clone()).unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    assert_eq!(input.read_with(&cx, |i, _| i.viewport.height), px(54.), "three lines tall, as the divs were");
    let at = spot(&input, 6, &cx);
    press(&mut cx, at, 1, Modifiers::none());
    press(&mut cx, at, 2, Modifiers::none());
    assert_eq!(sel(&input, &cx).0, 4..7);
    press(&mut cx, at, 3, Modifiers::none());
    assert_eq!(sel(&input, &cx).0, 0..20, "the paragraph and its line break");
    cx.simulate_keystrokes("secondary-c");
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("Fix the ferry times\n"));
    cx.simulate_keystrokes("x backspace up");
    assert_eq!(input.read_with(&cx, |i, _| i.text().to_string()), "Fix the ferry times\n\nThe timetable's late boats.");
    assert_eq!(sel(&input, &cx).0, 0..20, "keys other than Copy aren't its");
    assert!(
        !cx.update(|window, cx| { input.read(cx).focus.is_focused(window) && crate::ui::input::is_typing(window) })
    );
}

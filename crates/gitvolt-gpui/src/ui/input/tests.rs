use super::*;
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
    b.replace(None, "a\r\nb\n\nc", EditKind::Other);
    assert_eq!(b.text, "a b c");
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
            cx.open_window(WindowOptions::default(), |window, cx| {
                let input =
                    cx.new(|cx| if multi { TextInput::multiline(cx) } else { TextInput::new(cx).claim_escape() });
                window.focus(&input.read(cx).focus.clone(), cx);
                cx.new(|cx| {
                    cx.subscribe(&input, |this: &mut Host, _, e: &InputEvent, _| this.events.push(*e)).detach();
                    Host { input, events: Vec::new() }
                })
            })
        })
        .unwrap();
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
    cx.simulate_keystrokes("ctrl-backspace");
    assert_eq!(text(&view, &mut cx), "hello ");
    cx.simulate_keystrokes("ctrl-a backspace");
    assert_eq!(text(&view, &mut cx), "");
    cx.simulate_keystrokes("ctrl-z");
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
    cx.simulate_keystrokes("ctrl-end");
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
    cx.simulate_keystrokes("backspace ctrl-z ctrl-a ctrl-x");
    cx.run_until_parked();
    view.read_with(&cx, |h, cx| assert_eq!(h.input.read(cx).text(), "1.0"));
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("1.0"));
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
            cx.open_window(WindowOptions::default(), |window, cx| {
                let input = cx.new(|cx| TextInput::multiline(cx).spell_check(true));
                window.focus(&input.read(cx).focus.clone(), cx);
                cx.new(|cx| {
                    cx.subscribe(&input, |this: &mut Host, _, e: &InputEvent, _| this.events.push(*e)).detach();
                    Host { input, events: Vec::new() }
                })
            })
        })
        .unwrap();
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
    cx.simulate_keystrokes("ctrl-z");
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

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

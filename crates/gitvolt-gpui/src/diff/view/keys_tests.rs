//! The text's keys and clicks in a window, as Monaco's: the read-only caret, the editor's keys, and the drags after a
//! double or a triple click.

use super::*;
use crate::app::tests::by_os;
use crate::details::{FileChange, Origin};
use crate::diff::edit::EditState;
use serde_json::json;
use std::prelude::v1::test;
use std::sync::Arc;

pub(super) fn file(editable: bool) -> FileChange {
    FileChange {
        path: "src/harbour.rs".into(),
        old_path: None,
        status: 'M',
        additions: None,
        deletions: None,
        old: json!({ "kind": "head" }),
        new: if editable { json!({ "kind": "worktree", "worktree": "/w" }) } else { json!({ "kind": "commit" }) },
        conflict: None,
        submodule: None,
        origin: if editable {
            Origin::Wip { worktree: "/w".into(), staged: false }
        } else {
            Origin::Commit { id: "c0ffee".into() }
        },
    }
}

pub(super) struct Fx {
    pub(super) window: WindowHandle<GitVolt>,
    pub(super) cx: VisualTestContext,
    _rt: tokio::runtime::Runtime,
}

pub(super) fn open(cx: &mut TestAppContext, old: &str, new: &str, mode: Mode, editable: bool) -> Fx {
    let (window, mut vcx, rt) = crate::app::tests::with_rows(cx, 1);
    window
        .update(&mut vcx, |v, _, cx| {
            let mut d = DiffState::new(file(editable));
            d.view = ViewKind::Diff;
            d.mode = mode;
            d.set_data(Arc::new(DiffData::build(Some(old), Some(new), false, SharedString::default(), None)));
            if editable {
                d.edit = Some(EditState::new(new, Some(old.into()), "h".into(), "/w".into(), cx));
            }
            v.tabs[0].diff = Some(d);
            cx.notify();
        })
        .unwrap();
    vcx.run_until_parked();
    Fx { window, cx: vcx, _rt: rt }
}

impl Fx {
    pub(super) fn diff<R>(&mut self, f: impl FnOnce(&DiffState) -> R) -> R {
        self.window.read_with(&self.cx, |v, _| f(v.tabs[0].diff.as_ref().unwrap())).unwrap()
    }

    /// The row of a side's line `n` (0-based).
    pub(super) fn row(&mut self, old_side: bool, n: u32) -> usize {
        self.diff(|d| d.rows.iter().position(|r| if old_side { r.old == Some(n) } else { r.new == Some(n) }).unwrap())
    }

    /// The middle of the left half of character `byte` on `row`, on a side in Split.
    pub(super) fn point(&mut self, row: usize, byte: usize, old_side: bool) -> Point<Pixels> {
        self.diff(|d| {
            let b = d.body.get();
            let gutter =
                if d.split() && !old_side { b.size.width.as_f32() / 2. + num_w() + SIGN_W } else { d.gutter() };
            let y = d.layout.offsets[row] - d.scroll + crate::metrics::line_h() / 2.;
            point(b.origin.x + px(gutter + (byte as f32 + 0.3) * crate::metrics::advance()), b.origin.y + px(y))
        })
    }

    pub(super) fn press(&mut self, at: Point<Pixels>, clicks: usize) {
        self.cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::none(),
            click_count: clicks,
            first_mouse: false,
        });
    }

    pub(super) fn release(&mut self, at: Point<Pixels>) {
        self.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        self.cx.run_until_parked();
    }

    pub(super) fn click(&mut self, row: usize, byte: usize, old_side: bool) {
        let at = self.point(row, byte, old_side);
        self.press(at, 1);
        self.release(at);
    }

    pub(super) fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
    }

    pub(super) fn sel(&mut self) -> Selection {
        self.diff(|d| d.selection.unwrap())
    }

    /// The selection's anchor and head as (row, byte).
    pub(super) fn ends(&mut self) -> ((usize, usize), (usize, usize)) {
        let s = self.sel();
        ((s.anchor.row, s.anchor.byte), (s.head.row, s.head.byte))
    }

    pub(super) fn clipboard(&mut self) -> Option<String> {
        self.cx.read_from_clipboard().and_then(|i| i.text())
    }

    pub(super) fn edit_text(&mut self) -> String {
        self.diff(|d| d.edit.as_ref().unwrap().buffer.text.to_string())
    }
}

const OLD: &str = "let alpha = 1;\nlet beta = 2;\n    gamma.delta();\nend\n";
const NEW: &str = "let alpha = 1;\nlet beta = 3;\n    gamma.delta();\nend\n";

#[gpui::test]
fn the_read_only_caret_moves_by_monacos_keys_past_removed_lines(cx: &mut TestAppContext) {
    let mut f = open(cx, OLD, NEW, Mode::Inline, false);
    let (first, beta, gamma) = (f.row(false, 0), f.row(false, 1), f.row(false, 2));
    assert!(f.diff(|d| d.rows[beta - 1].kind == RowKind::Removed), "the removed line is between");
    f.click(first, 4, false);
    assert_eq!(f.ends(), ((first, 4), (first, 4)), "a press puts the caret there");
    assert!(f.window.read_with(&f.cx, |v, _| v.diff_text_keys()).unwrap());
    f.keys("down");
    assert_eq!(f.ends().1, (beta, 4), "↓ goes to the next line, not the removed one");
    f.keys("down home");
    assert_eq!(f.ends().1, (gamma, 0), "Home at the first character goes to the line's start");
    f.keys("home");
    assert_eq!(f.ends().1, (gamma, 4), "then back to the first character");
    f.keys(by_os("alt-right", "ctrl-right"));
    assert_eq!(f.ends().1, (gamma, 9), "the end of `gamma`");
    f.keys(by_os("alt-right", "ctrl-right"));
    assert_eq!(f.ends().1, (gamma, 15), "past the lone `.`, the end of `delta`");
    // Shift+↑ selects in the text (no change is stepped to), keeping the column it can.
    f.keys("shift-up");
    assert_eq!(f.ends(), ((gamma, 15), (beta, 13)));
    assert_eq!(f.diff(DiffState::selected_text).as_deref(), Some("\n    gamma.delta"));
    f.keys("secondary-c");
    assert_eq!(f.clipboard().as_deref(), Some("\n    gamma.delta"));
    f.keys("left");
    assert_eq!(f.ends(), ((beta, 13), (beta, 13)), "← with a selection goes to its start");
    f.keys("secondary-c");
    assert_eq!(f.clipboard().as_deref(), Some("let beta = 3;\n"), "nothing selected: the line and its break");
    f.keys(by_os("cmd-up", "ctrl-home"));
    assert_eq!(f.ends().1, (first, 0));
    f.keys(by_os("cmd-shift-down shift-left", "ctrl-shift-end shift-left"));
    assert_eq!(f.ends().0, (first, 0), "the anchor stays");
    // Read-only: typing and the editing keys change nothing, and say so near the caret, as Monaco does.
    let before = f.diff(|d| d.data.as_ref().unwrap().new.lines.len());
    let hint = |f: &mut Fx| f.cx.update(|_, cx| crate::ui::tooltip::shown_from_code(cx)).map(|t| t.to_string());
    f.keys("x");
    assert_eq!(hint(&mut f).as_deref(), Some(super::caret::READ_ONLY_EDIT));
    f.keys("right");
    assert_eq!(hint(&mut f), None, "gone once the caret moves");
    f.keys("delete");
    assert_eq!(hint(&mut f).as_deref(), Some(super::caret::READ_ONLY_EDIT));
    f.cx.executor().advance_clock(std::time::Duration::from_secs(3));
    f.cx.run_until_parked();
    assert_eq!(hint(&mut f), None, "and after 3 s");
    f.keys("backspace enter tab alt-up secondary-shift-k");
    assert_eq!(f.diff(|d| d.data.as_ref().unwrap().new.lines.len()), before);
    assert_eq!(f.diff(|d| d.data.as_ref().unwrap().new.lines[0].text.to_string()), "let alpha = 1;");
}

#[gpui::test]
fn a_tab_is_one_character_to_the_pointer_and_the_keys(cx: &mut TestAppContext) {
    // "a\tb" shows as "a   b": the tab's spaces are bytes 1..4.
    let text = "a\tb\nwxyz\n";
    let mut f = open(cx, text, text, Mode::Inline, false);
    let (r0, r1) = (f.row(false, 0), f.row(false, 1));
    f.click(r0, 2, false);
    assert_eq!(f.ends(), ((r0, 1), (r0, 1)), "a press in a tab's first half: its start");
    f.click(r0, 3, false);
    assert_eq!(f.ends(), ((r0, 4), (r0, 4)), "in its second half: its end");
    // A drag into part of the tab takes all of it, or none.
    let (at, half, most) = (f.point(r0, 0, false), f.point(r0, 2, false), f.point(r0, 3, false));
    f.press(at, 1);
    f.cx.simulate_mouse_move(most, Some(MouseButton::Left), Modifiers::none());
    assert_eq!(f.ends(), ((r0, 0), (r0, 4)));
    assert_eq!(f.diff(DiffState::selected_text).as_deref(), Some("a\t"));
    f.cx.simulate_mouse_move(half, Some(MouseButton::Left), Modifiers::none());
    f.release(half);
    assert_eq!(f.ends(), ((r0, 0), (r0, 1)));
    // The arrows go over it in one step; ↑ into it, to its nearer edge.
    f.click(r0, 1, false);
    f.keys("shift-right");
    assert_eq!(f.ends(), ((r0, 1), (r0, 4)));
    assert_eq!(f.diff(DiffState::selected_text).as_deref(), Some("\t"));
    f.keys("shift-left");
    assert_eq!(f.ends(), ((r0, 1), (r0, 1)));
    f.click(r1, 3, false);
    f.keys("up");
    assert_eq!(f.ends().1, (r0, 4));
    // The editor's caret too: after the tab.
    let mut f = open(cx, text, text, Mode::Inline, true);
    let r0 = f.row(false, 0);
    f.click(r0, 3, false);
    assert_eq!(f.diff(|d| d.edit.as_ref().unwrap().buffer.sel.clone()), 2..2);
}

#[gpui::test]
fn ctrl_shift_k_in_a_read_only_editor_isnt_push(cx: &mut TestAppContext) {
    let mut f = open(cx, OLD, NEW, Mode::Inline, false);
    let first = f.row(false, 0);
    let ran = |f: &mut Fx, key: &'static str| {
        let k = Keystroke::parse(key).unwrap();
        f.window.update(&mut f.cx, |v, window, cx| v.app_key(&k, window, cx)).unwrap()
    };
    // As the web's `isTypingOrEditor`: Push, Pull and Go to the clipboard's yield to any editor's text.
    let has = |f: &mut Fx| f.window.read_with(&f.cx, |v, _| v.editor_has_keys()).unwrap();
    assert!(!has(&mut f), "before a press in the text, the keys are the app's");
    f.click(first, 0, false);
    assert!(has(&mut f));
    assert!(!ran(&mut f, by_os("cmd-shift-k", "ctrl-shift-k")));
    assert!(!ran(&mut f, by_os("cmd-v", "ctrl-v")));
}

#[gpui::test]
fn split_keys_move_the_caret_of_the_side_pressed(cx: &mut TestAppContext) {
    let mut f = open(cx, OLD, NEW, Mode::Split, false);
    let beta = f.row(true, 1);
    f.click(beta, 2, true);
    f.keys("end");
    assert!(f.sel().old_side);
    assert_eq!(f.ends().1, (beta, 13));
    f.keys("shift-down");
    assert_eq!(f.diff(DiffState::selected_text).as_deref(), Some("\n    gamma.del"), "the old side's lines");
    f.click(beta, 2, false);
    f.keys("secondary-a");
    assert!(!f.sel().old_side, "a press on the new side: its keys, its Select all");
    assert!(f.diff(DiffState::selected_text).unwrap().contains("let beta = 3;"));
}

#[gpui::test]
fn hunk_modes_caret_steps_over_hidden_lines(cx: &mut TestAppContext) {
    let old: String = (0..20).map(|i| format!("line {i}\n")).collect();
    let new = old.replace("line 3\n", "line three\n").replace("line 16\n", "line sixteen\n");
    let mut f = open(cx, &old, &new, Mode::Hunk, false);
    assert!(f.diff(|d| d.rows.iter().any(|r| matches!(r.kind, RowKind::Hidden { .. }))));
    let six = f.row(false, 6);
    f.click(six, 2, false);
    f.keys("down");
    let after = f.diff(|d| d.selection.unwrap().head.row);
    assert!(f.diff(|d| matches!(d.rows[after - 1].kind, RowKind::Hidden { .. })), "the line after the hidden ones");
    assert_eq!(f.diff(|d| d.rows[after].new), Some(13));
}

#[gpui::test]
fn a_drag_after_a_double_or_triple_click_goes_by_words_or_lines(cx: &mut TestAppContext) {
    let text = "one two three\nfour five six\nseven eight\n";
    for editable in [false, true] {
        let mut f = open(cx, text, text, Mode::Inline, editable);
        let (r0, r1, r2) = (f.row(false, 0), f.row(false, 1), f.row(false, 2));
        // A double click on `two`, then a drag into `five`: from `two`'s start to `five`'s end.
        let at = f.point(r0, 5, false);
        f.press(at, 1);
        f.release(at);
        f.press(at, 2);
        assert_eq!(f.ends(), ((r0, 4), (r0, 7)), "editable {editable}: the word");
        let to = f.point(r1, 6, false);
        f.cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        assert_eq!(f.ends(), ((r0, 4), (r1, 9)), "editable {editable}: by words");
        // Back over `one`: the clicked word stays selected, from its end.
        let back = f.point(r0, 1, false);
        f.cx.simulate_mouse_move(back, Some(MouseButton::Left), Modifiers::none());
        f.release(back);
        assert_eq!(f.ends(), ((r0, 7), (r0, 0)), "editable {editable}: up, from the word's end");
        // A triple click takes the line and its break; a drag up keeps it and takes whole lines.
        let at = f.point(r1, 2, false);
        f.press(at, 3);
        assert_eq!(f.ends(), ((r1, 0), (r2, 0)), "editable {editable}: the line through the next one's start");
        let up = f.point(r0, 8, false);
        f.cx.simulate_mouse_move(up, Some(MouseButton::Left), Modifiers::none());
        f.release(up);
        assert_eq!(f.ends(), ((r2, 0), (r0, 0)), "editable {editable}: by lines");
        assert_eq!(f.diff(DiffState::selected_text).as_deref(), Some("one two three\nfour five six\n"));
        if editable {
            let sel = f.diff(|d| d.edit.as_ref().unwrap().buffer.selected().to_string());
            assert_eq!(sel, "one two three\nfour five six\n", "the editor's own selection is the same");
        }
    }
}

#[gpui::test]
fn the_editor_takes_monacos_keys(cx: &mut TestAppContext) {
    let old = "fn go() {\n    let a = 1;\n    let b = 2;\n}\n";
    let mut f = open(cx, old, old, Mode::Inline, true);
    let (a, b) = (f.row(false, 1), f.row(false, 2));
    f.click(a, 9, false);
    f.keys("home");
    f.cx.simulate_input("x");
    f.cx.run_until_parked();
    assert_eq!(f.edit_text(), "fn go() {\n    xlet a = 1;\n    let b = 2;\n}\n", "Home: the first character");
    f.keys("secondary-z");
    assert_eq!(f.edit_text(), old);
    f.keys("secondary-shift-z secondary-z");
    assert_eq!(f.edit_text(), old, "Ctrl+Shift+Z redoes, Ctrl+Z undoes again");
    f.keys("alt-down");
    assert_eq!(f.edit_text(), "fn go() {\n    let b = 2;\n    let a = 1;\n}\n", "Alt+↓ moves the line");
    f.keys(by_os("cmd-z cmd-shift-z", "ctrl-z ctrl-y"));
    assert_eq!(f.edit_text(), "fn go() {\n    let b = 2;\n    let a = 1;\n}\n", "Ctrl+Y redoes");
    f.keys("secondary-z");
    // Copy with nothing selected, then a paste: the whole line, above the caret's.
    f.click(b, 6, false);
    f.keys("secondary-c");
    assert_eq!(f.clipboard().as_deref(), Some("    let b = 2;\n"));
    f.keys("up secondary-v");
    assert_eq!(f.edit_text(), "fn go() {\n    let b = 2;\n    let a = 1;\n    let b = 2;\n}\n");
    f.keys("secondary-z secondary-shift-k");
    assert_eq!(f.edit_text(), "fn go() {\n    let b = 2;\n}\n", "Ctrl+Shift+K deletes the line, not Push");
    f.keys("secondary-z end enter");
    f.cx.simulate_input("c");
    f.cx.run_until_parked();
    assert_eq!(f.edit_text(), "fn go() {\n    let a = 1;\n    c\n    let b = 2;\n}\n", "Enter keeps the indent");
    f.keys("secondary-z secondary-z secondary-l secondary-l tab");
    assert_eq!(
        f.edit_text(),
        "fn go() {\n        let a = 1;\n        let b = 2;\n}\n",
        "Ctrl+L twice, then Tab indents both"
    );
    f.keys("shift-tab");
    assert_eq!(f.edit_text(), old, "Shift+Tab outdents them again");
}

#[gpui::test]
fn on_macos_the_editor_takes_monacos_ctrl_keys(cx: &mut TestAppContext) {
    let old = "fn go() {\n    let a = 1;\n}\n";
    let mut f = open(cx, old, old, Mode::Inline, true);
    f.cx.update(|_, cx| {
        cx.clear_key_bindings();
        crate::app::bind_keys(cx);
        crate::diff::edit::bind_keys_on(cx, true);
        // The app's Mod chords are Cmd's on macOS; here they'd take Ctrl+F, Ctrl+P and Ctrl+B first.
        crate::ui::Ui::get_mut(cx).app_keys = None;
    });
    let a = f.row(false, 1);
    f.click(a, 9, false);
    f.keys("ctrl-a");
    f.cx.simulate_input("x");
    f.cx.run_until_parked();
    assert_eq!(f.edit_text(), "fn go() {\nx    let a = 1;\n}\n", "Ctrl+A: the line's start, not the whole diff");
    f.keys("ctrl-e ctrl-b ctrl-d");
    assert_eq!(f.edit_text(), "fn go() {\nx    let a = 1\n}\n", "Ctrl+E, Ctrl+B, then Ctrl+D deletes forward");
    f.keys("ctrl-h ctrl-p ctrl-a");
    f.cx.simulate_input("y");
    f.cx.run_until_parked();
    assert_eq!(f.edit_text(), "yfn go() {\nx    let a = \n}\n", "Ctrl+H deletes back, Ctrl+P goes up");
    f.keys("ctrl-n ctrl-shift-e");
    f.cx.simulate_input("z");
    f.cx.run_until_parked();
    assert_eq!(f.edit_text(), "yfn go() {\nxz\n}\n", "Ctrl+N goes down, Ctrl+Shift+E selects to the end");
    f.keys("cmd-a");
    f.cx.simulate_input("q");
    f.cx.run_until_parked();
    assert_eq!(f.edit_text(), "q", "Cmd+A selects the whole file");
}

fn alt_page_keys_scroll_a_page_and_leave_the_caret(cx: &mut TestAppContext, editable: bool) {
    let text: String = (0..300).map(|n| format!("line {n}\n")).collect();
    let mut f = open(cx, &text, &text, Mode::Inline, editable);
    f.click(0, 2, false);
    let caret = |f: &mut Fx| {
        f.diff(|d| if editable { (0, d.edit.as_ref().unwrap().head()) } else { (d.selection.unwrap().head.row, 0) })
    };
    let before = caret(&mut f);
    f.keys(by_os("cmd-pagedown", "alt-pagedown"));
    let (scroll, page) = f.diff(|d| (d.scroll, d.layout.height));
    assert!(scroll > page / 2., "a page down: {scroll} of a {page} px view");
    assert_eq!(caret(&mut f), before, "the caret stays");
    f.keys(by_os("cmd-pageup", "alt-pageup"));
    assert_eq!(f.diff(|d| d.scroll), 0.);
    assert_eq!(caret(&mut f), before);
}

#[gpui::test]
fn alt_page_keys_scroll_the_editor_a_page(cx: &mut TestAppContext) {
    alt_page_keys_scroll_a_page_and_leave_the_caret(cx, true);
}

#[gpui::test]
fn alt_page_keys_scroll_a_read_only_side_a_page(cx: &mut TestAppContext) {
    alt_page_keys_scroll_a_page_and_leave_the_caret(cx, false);
}

#[gpui::test]
fn the_line_bar_follows_any_selection_and_a_scroll_hides_the_gutters_button(cx: &mut TestAppContext) {
    let text: String = (0..80).map(|n| format!("line {n}\n")).collect();
    let mut f = open(cx, &(OLD.to_string() + &text), &(NEW.to_string() + &text), Mode::Inline, false);
    f.window
        .update(&mut f.cx, |v, _, cx| {
            let d = v.tabs[0].diff.as_mut().unwrap();
            d.file.origin = Origin::Wip { worktree: "/w".into(), staged: false };
            let hunk = json!({ "oldStart": 2, "oldLines": 1, "newStart": 2, "newLines": 1, "del": [2], "add": [2] });
            d.hunks = Some(crate::diff::staging::WipHunks::of(&json!({ "hunks": [hunk] })));
            cx.notify();
        })
        .unwrap();
    f.cx.run_until_parked();
    let lines = |f: &mut Fx| f.diff(|d| d.bar_counts.as_ref().map(|c| (c.lines.clone(), c.apply)));
    let first = f.row(false, 0);
    f.click(first, 0, false);
    f.keys("shift-down");
    assert_eq!(lines(&mut f), Some(((vec![2], vec![]), 1)), "Shift+↓: the removed line");
    f.keys("shift-down");
    assert_eq!(lines(&mut f), Some(((vec![2], vec![2]), 2)), "the counts are read again for the new selection");
    f.keys("shift-up shift-up");
    assert_eq!(lines(&mut f), None, "nothing to stage: no bar");
    f.keys("secondary-a");
    assert_eq!(lines(&mut f), Some(((vec![2], vec![2]), 2)), "Ctrl+A");
    let gamma = f.row(false, 2);
    let at = f.point(gamma, 2, false);
    f.cx.simulate_mouse_move(at, None, Modifiers::none());
    assert!(f.diff(|d| d.hover.is_some()));
    f.cx.simulate_event(ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(0.), px(-60.))),
        ..Default::default()
    });
    f.cx.run_until_parked();
    assert!(f.diff(|d| d.scroll > 0. && d.hover.is_none()), "the wheel hides the hovered line's button");
}

#[gpui::test]
fn a_wheel_over_a_dialog_scrolls_the_dialog_not_the_diff_behind(cx: &mut TestAppContext) {
    let text: String = (0..300).map(|n| format!("line {n}\n")).collect();
    let mut f = open(cx, &text, &text, Mode::Inline, false);
    let at = point(px(800.), px(450.));
    let wheel = |f: &mut Fx| {
        f.cx.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.), px(-60.))),
            ..Default::default()
        });
        f.cx.run_until_parked();
    };
    wheel(&mut f);
    let behind = f.diff(|d| d.scroll);
    assert!(behind > 0., "the diff is under the point");
    // Every release since 1.0: notes long enough to scroll, whatever the current version's own section holds.
    let range = crate::whats_new::Range {
        version: crate::whats_new::current_version().to_string(),
        since: Some("1.0.0".into()),
    };
    f.window.update(&mut f.cx, |v, window, cx| v.open_whats_new(range, window, cx)).unwrap();
    f.cx.run_until_parked();
    wheel(&mut f);
    assert_eq!(f.diff(|d| d.scroll), behind, "nothing behind the dialog moves");
    let notes = f.window.read_with(&f.cx, |v, _| v.whats_new.scroll.offset().y).unwrap();
    assert_eq!(notes, px(-60.), "the dialog's notes take the wheel");

    // A smooth notch's glide goes where the notch was taken: into the dialog too.
    use crate::ui::wheel;
    use std::time::Instant;
    f.window
        .update(&mut f.cx, |v, _, cx| {
            v.settings["smoothScrolling"] = json!(true);
            v.settings_changed(cx);
        })
        .unwrap();
    let t0 = Instant::now();
    wheel::set_now(t0);
    crate::zoom::set_wheel_lines(Some(point(0., -3.)));
    wheel(&mut f);
    assert!(wheel::gliding());
    wheel::set_now(t0 + wheel::GLIDE);
    f.cx.update(|window, cx| window.simulate_next_frame(cx));
    f.cx.run_until_parked();
    crate::zoom::set_wheel_lines(None);
    assert!(!wheel::gliding());
    assert_eq!(f.diff(|d| d.scroll), behind, "nor with a glide");
    let notes = f.window.read_with(&f.cx, |v, _| v.whats_new.scroll.offset().y).unwrap();
    assert_eq!(notes, px(-120.), "the glide's whole way");
}

#[gpui::test]
fn a_copy_gives_the_files_tabs(cx: &mut TestAppContext) {
    let text = "\tif x {\n\t\tgo();\n\t}\n";
    let mut f = open(cx, text, text, Mode::Inline, false);
    let r = f.row(false, 1);
    f.click(r, 0, false);
    f.keys("secondary-c");
    assert_eq!(f.clipboard().as_deref(), Some("\t\tgo();\n"));
    f.keys("shift-end secondary-c");
    assert_eq!(f.clipboard().as_deref(), Some("\t\tgo();"));
}

#[gpui::test]
fn a_drag_past_the_bottom_brings_the_text_to_the_pointer(cx: &mut TestAppContext) {
    let text: String = (0..300).map(|i| format!("line {i}\n")).collect();
    let mut f = open(cx, &text, &text, Mode::Inline, false);
    let r0 = f.row(false, 0);
    let at = f.point(r0, 1, false);
    f.press(at, 1);
    let (below, shown) = f.diff(|d| {
        let b = d.body.get();
        (
            point(b.origin.x + px(200.), b.origin.y + b.size.height + px(40.)),
            b.size.height.as_f32() / crate::metrics::line_h(),
        )
    });
    f.cx.simulate_mouse_move(below, Some(MouseButton::Left), Modifiers::none());
    f.cx.run_until_parked();
    let (scroll, head, anchor) = f.diff(|d| (d.scroll, d.selection.unwrap().head.row, d.selection.unwrap().anchor));
    assert!(scroll > 0., "the text scrolled");
    assert!(head as f32 >= shown, "the selection goes past what showed: {head} rows, {shown} shown");
    assert_eq!(anchor, TextPos { row: r0, byte: 1 });
    f.release(below);
}

#[test]
fn a_read_only_sides_keys_are_monacos_on_each_platform() {
    let key = |s: &'static str, mac: bool| text_key(&Keystroke::parse(s).unwrap(), mac);
    let to = |m: CaretMove| Some(TextKey::Move(m));
    for (k, linux, mac) in [
        ("ctrl-left", to(CaretMove::WordLeft), None),
        ("alt-left", None, to(CaretMove::WordLeft)),
        ("alt-shift-right", None, to(CaretMove::WordRight)),
        ("ctrl-home", to(CaretMove::DocStart), None),
        ("cmd-up", None, to(CaretMove::DocStart)),
        ("cmd-down", None, to(CaretMove::DocEnd)),
        ("cmd-left", None, to(CaretMove::Home)),
        ("cmd-shift-right", None, to(CaretMove::End)),
        ("ctrl-a", None, to(CaretMove::LineStart)),
        ("ctrl-shift-e", None, to(CaretMove::End)),
        ("ctrl-b", None, to(CaretMove::Left)),
        ("ctrl-f", None, to(CaretMove::Right)),
        ("ctrl-p", None, to(CaretMove::Up)),
        ("ctrl-n", None, to(CaretMove::Down)),
        ("ctrl-down", Some(TextKey::Lines(1.)), None),
        ("alt-pagedown", Some(TextKey::Pages(1.)), None),
        ("cmd-pageup", None, Some(TextKey::Pages(-1.))),
        ("home", to(CaretMove::Home), to(CaretMove::Home)),
        ("shift-pagedown", to(CaretMove::PageDown), to(CaretMove::PageDown)),
    ] {
        assert_eq!(key(k, false), linux, "{k} off macOS");
        assert_eq!(key(k, true), mac, "{k} on macOS");
    }
}

const KITES_OLD: &str = "a\nb\nc\nd\ne\nf\ng\nkite kite\nend\n";
const KITES_NEW: &str = "a\nb\nc\nd\ne\nf\ng\nkite\nend\n";

impl Fx {
    fn find(&mut self, q: &str) {
        self.window
            .update(&mut self.cx, |v, window, cx| {
                v.open_find(window, cx);
                v.set_find_text(q, cx);
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    fn step_find(&mut self) {
        self.window.update(&mut self.cx, |v, _, cx| v.step_find(1, cx)).unwrap();
    }

    /// Find's matches, how many are on the old side, and the current one.
    fn found(&mut self) -> (usize, usize, Option<usize>) {
        self.window
            .read_with(&self.cx, |v, _| {
                let f = &v.tabs[0].find;
                (f.text_matches.len(), f.text_matches.iter().filter(|m| m.old_side).count(), f.text_index)
            })
            .unwrap()
    }
}

/// Ctrl+F seeds the box as Monaco's widget does: a selection on one line, else the caret's word; one across lines
/// seeds nothing.
#[gpui::test]
fn ctrl_f_seeds_the_box_from_the_selection_or_the_caret_word(cx: &mut TestAppContext) {
    let mut f = open(cx, KITES_OLD, KITES_NEW, Mode::Inline, false);
    let row = f.row(false, 7);
    f.click(row, 1, false);
    f.keys("secondary-f");
    let query = |f: &mut Fx| {
        f.window.read_with(&f.cx, |v, cx| v.tabs[v.active].find.input.read(cx).text().to_string()).unwrap()
    };
    assert_eq!(query(&mut f), "kite", "the caret's word");
    assert!(f.found().0 >= 1, "and its search ran");
}

#[gpui::test]
fn split_find_searches_the_side_with_the_caret(cx: &mut TestAppContext) {
    let mut f = open(cx, KITES_OLD, KITES_NEW, Mode::Split, false);
    f.find("kite");
    assert_eq!(f.found(), (1, 0, Some(0)), "the new side, before a press");
    f.step_find();
    assert_eq!(f.found(), (1, 0, Some(0)), "Enter steps through the new side's one match");
    let kites = f.row(true, 7);
    f.click(kites, 0, true);
    assert_eq!(f.found(), (2, 2, Some(0)), "a press on the old side moves the search there");
    assert_eq!(f.diff(|d| d.found.iter().filter(|m| m.old_side).count()), 2, "and its marks");
    f.step_find();
    assert_eq!(f.found(), (2, 2, Some(1)));
    let kite = f.row(false, 7);
    f.click(kite, 0, false);
    assert_eq!(f.found(), (1, 0, Some(0)), "and back");
}

#[gpui::test]
fn inline_find_searches_the_one_text(cx: &mut TestAppContext) {
    let mut f = open(cx, KITES_OLD, KITES_NEW, Mode::Inline, false);
    f.find("kite");
    assert_eq!(f.found().0, 3, "the removed line's two and the added line's one");
}

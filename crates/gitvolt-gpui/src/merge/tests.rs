use super::*;
use crate::write::call;
use gitvolt_core::error::GbErrorKind;
use serde_json::json;
use std::prelude::v1::test;

fn file() -> ConflictFile {
    let conflict = |id: u32, a: &str, b: &str| {
        Segment::Conflict(ConflictSegment { id, current: vec![a.to_string()], incoming: vec![b.to_string()] })
    };
    ConflictFile {
        path: "a.rs".into(),
        kind: "bothModified".into(),
        text: true,
        segments: vec![
            Segment::Common("top\n".into()),
            conflict(1, "one\n", "uno\n"),
            Segment::Common("mid\n".into()),
            conflict(2, "two\n", "dos\n"),
            Segment::Common("end\n".into()),
        ],
        current: Some(PaneData {
            text: "top\none\nmid\ntwo\nend\n".into(),
            regions: vec![PaneRegion { id: 1, start: 2, lines: 1 }, PaneRegion { id: 2, start: 4, lines: 1 }],
        }),
        incoming: Some(PaneData {
            text: "top\nuno\nmid\ndos\nend\n".into(),
            regions: vec![PaneRegion { id: 1, start: 2, lines: 1 }, PaneRegion { id: 2, start: 4, lines: 1 }],
        }),
        label_current: "main".into(),
        label_incoming: "topic".into(),
        eol: "lf".into(),
        base: Some("h".into()),
    }
}

fn tool(cx: &mut App) -> MergeTool {
    let f = file();
    let picks = empty_picks(&f.segments);
    let mut t = MergeTool::build(Rc::new(f), picks, Some("h".into()), 1, "/w".into(), cx);
    t.set_size(1158., 733.);
    t
}

fn text(t: &MergeTool) -> &str {
    t.output.as_ref().unwrap().edit.buffer.flat()
}

#[gpui::test]
fn it_opens_at_the_first_region_to_resolve_with_nothing_kept(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let t = tool(cx);
        assert_eq!(text(&t), "top\nmid\nend\n");
        assert!(!t.dirty());
        assert_eq!(t.count_text(), "Conflict 1 of 2", "the caret's on the first region");
        assert_eq!(t.view(2).height, 337., "the sizes the web UI's layout gives");
        assert_eq!(t.view(0).height, 337.);
        assert_eq!(t.view(0).width, 579.);
    });
}

#[gpui::test]
fn a_tick_rebuilds_only_its_region_and_hand_edits_elsewhere_stay(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let mut t = tool(cx);
        // A hand edit in the common part.
        let o = t.output.as_mut().unwrap();
        o.edit.buffer.move_to(0);
        o.edit.buffer.replace(None, "x", crate::ui::input::EditKind::Typing);
        t.after_output_edit();
        assert_eq!(text(&t), "xtop\nmid\nend\n");
        assert!(t.output.as_ref().unwrap().edited.is_empty(), "typed outside the regions");
        assert!(t.output.as_ref().unwrap().typed);
        t.toggle(2, Side::Incoming, None);
        assert_eq!(text(&t), "xtop\nmid\ndos\nend\n");
        t.toggle(1, Side::Current, Some(0));
        assert_eq!(text(&t), "xtop\none\nmid\ndos\nend\n");
        assert_eq!(
            t.output.as_ref().unwrap().spans,
            [Span { id: 1, from: 5, to: 9 }, Span { id: 2, from: 13, to: 17 }]
        );
    });
}

#[gpui::test]
fn undo_takes_a_tick_back_with_its_text_and_redo_returns_it(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let mut t = tool(cx);
        t.toggle(1, Side::Current, None);
        assert!(t.dirty());
        t.output.as_mut().unwrap().edit.buffer.undo();
        t.after_output_edit();
        assert_eq!(text(&t), "top\nmid\nend\n");
        assert!(!any_picked(&t.picks), "the tick went with it");
        assert!(!t.dirty());
        t.output.as_mut().unwrap().edit.buffer.redo();
        t.after_output_edit();
        assert_eq!(text(&t), "top\none\nmid\nend\n");
        assert!(any_picked(&t.picks));
    });
}

#[gpui::test]
fn typing_in_a_region_marks_it_edited_until_a_tick_rebuilds_it(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let mut t = tool(cx);
        t.toggle(1, Side::Current, None);
        let o = t.output.as_mut().unwrap();
        let at = o.spans[0].from + 1;
        o.edit.buffer.move_to(at);
        o.edit.buffer.replace(None, "Z", crate::ui::input::EditKind::Typing);
        t.after_output_edit();
        assert_eq!(text(&t), "top\noZne\nmid\nend\n");
        assert!(t.output.as_ref().unwrap().edited.contains(&1));
        t.toggle(1, Side::Incoming, None);
        assert_eq!(text(&t), "top\none\nuno\nmid\nend\n", "its text is the ticks' again");
        assert!(!t.output.as_ref().unwrap().edited.contains(&1));
    });
}

#[gpui::test]
fn typing_into_an_empty_region_fills_it(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let mut t = tool(cx);
        let o = t.output.as_mut().unwrap();
        let at = o.spans[0].from;
        o.edit.buffer.move_to(at);
        o.edit.buffer.replace(None, "new\n", crate::ui::input::EditKind::Other);
        t.after_output_edit();
        let o = t.output.as_ref().unwrap();
        assert_eq!(o.spans[0], Span { id: 1, from: 4, to: 8 });
        assert_eq!(o.spans[1], Span { id: 2, from: 12, to: 12 }, "the next one moved on");
        assert!(o.edited.contains(&1));
    });
}

#[gpui::test]
fn take_all_and_the_steps_go_through_the_regions(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let mut t = tool(cx);
        let f = t.file().unwrap().clone();
        let next = take_all(&t.picks, &f.segments, Side::Incoming, true);
        t.apply(next);
        assert_eq!(text(&t), "top\nuno\nmid\ndos\nend\n");
        assert_eq!(unpicked_count(&f.segments, &t.picks, &t.output.as_ref().unwrap().edited), 0);
        assert!(t.step(true));
        assert_eq!(t.count_text(), "Conflict 2 of 2");
        assert!(t.step(true));
        assert_eq!(t.count_text(), "Conflict 1 of 2");
        assert!(t.step(false));
        assert_eq!(t.count_text(), "Conflict 2 of 2");
    });
}

#[gpui::test]
fn a_crlf_file_nobody_typed_in_goes_out_as_built(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let f = ConflictFile {
            eol: "crlf".into(),
            segments: vec![
                Segment::Common("top\r\n".into()),
                Segment::Conflict(ConflictSegment {
                    id: 1,
                    current: vec!["one\r\n".into()],
                    incoming: vec!["uno\r\n".into()],
                }),
            ],
            current: Some(PaneData {
                text: "top\r\none\r\n".into(),
                regions: vec![PaneRegion { id: 1, start: 2, lines: 1 }],
            }),
            incoming: Some(PaneData {
                text: "top\r\nuno\r\n".into(),
                regions: vec![PaneRegion { id: 1, start: 2, lines: 1 }],
            }),
            ..file()
        };
        let segs = f.segments.clone();
        let picks = empty_picks(&segs);
        let mut t = MergeTool::build(Rc::new(f), picks, Some("h".into()), 1, "/w".into(), cx);
        t.toggle(1, Side::Current, None);
        let built = build_output(&segs, &t.picks, "\r\n").0;
        assert_eq!(built, "top\r\none\r\n");
        assert_eq!(t.output.as_ref().unwrap().text_to_save(&built), built);
        let o = t.output.as_mut().unwrap();
        o.edit.buffer.move_to(0);
        o.edit.buffer.replace(None, "x", crate::ui::input::EditKind::Typing);
        assert_eq!(t.output.as_ref().unwrap().text_to_save(&built), "xtop\r\none\r\n");
    });
}

#[tokio::test]
async fn the_core_resolves_a_real_conflict_from_a_saved_merge_and_refuses_a_stale_one() {
    use crate::write::testing::Fixture;
    let f = Fixture::new().await;
    f.git(&["checkout", "-q", "-b", "topic"]);
    f.write("a.txt", "topic\n");
    f.git(&["commit", "-qam", "Topic"]);
    f.git(&["checkout", "-q", "main"]);
    f.write("a.txt", "main\n");
    f.git(&["commit", "-qam", "Main"]);
    let out = std::process::Command::new("git")
        .args(["merge", "--no-edit", "topic"])
        .current_dir(&f.path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let body =
        call("conflictFile", json!({ "repo": crate::app::core_repo(f.repo), "worktree": f.worktree, "path": "a.txt" }));
    let v = f.ok(body).await;
    let file = ConflictFile::of(&v).unwrap();
    assert!(file.textual());
    assert_eq!(file.pane(Side::Incoming).unwrap().text, "topic\n");
    let picks = take_all(&empty_picks(&file.segments), &file.segments, Side::Incoming, true);
    let (text, _) = build_output(&file.segments, &picks, eol_text(&file.eol));
    assert_eq!(text, "topic\n");
    let save = |text: &str, base: Option<&str>| {
        call(
            "resolveFile",
            json!({ "repo": crate::app::core_repo(f.repo), "worktree": f.worktree, "path": "a.txt", "resolution": { "kind": "text", "text": text }, "base": base, "confirmMarkers": false, "confirmDiscard": false }),
        )
    };
    let stale = f.send(save(&text, Some("not-the-hash"))).await.unwrap_err();
    assert_eq!(stale.kind, GbErrorKind::Stale);
    f.ok(save(&text, file.base.as_deref())).await;
    assert_eq!(f.read("a.txt"), "topic\n");
    assert_eq!(f.git(&["status", "--porcelain"]), "M  a.txt");
}

/// A pane's keys and clicks in a window, as a read-only Monaco's: Home, End, the words, Shift+↓ selecting (not stepping
/// to the next conflict), Copy with nothing selected, and a drag after a double click going by words.
#[gpui::test]
fn a_panes_caret_takes_monacos_keys_and_clicks(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, VisualTestContext, point, px};
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
    window
        .update(&mut cx, |v, _, cx| {
            let file = crate::details::FileChange {
                path: "a.rs".into(),
                old_path: None,
                status: 'U',
                additions: None,
                deletions: None,
                old: serde_json::Value::Null,
                new: serde_json::Value::Null,
                conflict: None,
                submodule: None,
                origin: Origin::Wip { worktree: "/w".into(), staged: false },
            };
            v.tabs[0].diff = Some(crate::diff::view::DiffState::new(file));
            v.tabs[0].merge = Some(tool(cx));
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    let at = |cx: &mut VisualTestContext, line: usize, byte: usize| {
        window
            .read_with(cx, |v, _| {
                let b = v.tabs[0].merge.as_ref().unwrap().view(0).body.get();
                let y = line as f32 * crate::metrics::line_h() + crate::metrics::line_h() / 2.;
                point(
                    b.origin.x + px(pane_gutter() + (byte as f32 + 0.3) * crate::metrics::advance()),
                    b.origin.y + px(y),
                )
            })
            .unwrap()
    };
    let caret = |cx: &mut VisualTestContext| {
        window
            .read_with(cx, |v, _| {
                let p = &v.tabs[0].merge.as_ref().unwrap().panes[0];
                (p.anchor, p.caret)
            })
            .unwrap()
    };
    let press = |cx: &mut VisualTestContext, p, clicks| {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: p,
            modifiers: Modifiers::none(),
            click_count: clicks,
            first_mouse: false,
        });
    };
    // The pane's text: "top\none\nmid\ntwo\nend\n".
    let p = at(&mut cx, 2, 1);
    press(&mut cx, p, 1);
    cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(caret(&mut cx), (None, (2, 1)));
    cx.simulate_keystrokes("end");
    assert_eq!(caret(&mut cx).1, (2, 3));
    cx.simulate_keystrokes("home shift-down");
    assert_eq!(caret(&mut cx), (Some((2, 0)), (3, 0)), "Shift+↓ selects");
    cx.simulate_keystrokes(crate::app::tests::by_os("alt-right", "ctrl-right"));
    assert_eq!(caret(&mut cx), (None, (3, 3)), "the end of the next word");
    cx.simulate_keystrokes("secondary-c");
    assert_eq!(cx.read_from_clipboard().and_then(|i| i.text()).as_deref(), Some("two\n"), "the caret's line");
    cx.simulate_keystrokes(crate::app::tests::by_os("cmd-shift-up", "ctrl-shift-home"));
    assert_eq!(caret(&mut cx), (Some((3, 3)), (0, 0)));
    // A double click on `mid`, dragged into `end`: by words, from `mid`'s start.
    let p = at(&mut cx, 2, 1);
    press(&mut cx, p, 2);
    let q = at(&mut cx, 4, 1);
    cx.simulate_mouse_move(q, Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(q, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(caret(&mut cx), (Some((2, 0)), (4, 3)));
    // macOS' keys: Ctrl+A/E the line's ends, Alt the words, Cmd the line's and the text's ends, and Copy.
    cx.update(|_, cx| {
        cx.clear_key_bindings();
        crate::app::bind_keys_on(cx, true);
    });
    let p = at(&mut cx, 2, 1);
    press(&mut cx, p, 1);
    cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let mut mac = |key: &'static str| {
        let k = gpui::Keystroke::parse(key).unwrap();
        window.update(&mut cx, |v, _, cx| assert!(v.merge_pane_chord_on(0, &k, true, cx), "{key}")).unwrap();
        caret(&mut cx)
    };
    assert_eq!(mac("ctrl-e"), (None, (2, 3)));
    assert_eq!(mac("ctrl-a"), (None, (2, 0)));
    assert_eq!(mac("alt-right"), (None, (2, 3)));
    assert_eq!(mac("cmd-left"), (None, (2, 0)));
    assert_eq!(mac("ctrl-n"), (None, (3, 0)));
    assert_eq!(mac("cmd-shift-up"), (Some((3, 0)), (0, 0)));
    assert!(mac("cmd-down").1.0 > 3);
    let p = at(&mut cx, 2, 1);
    press(&mut cx, p, 1);
    cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::none());
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
    cx.simulate_keystrokes("ctrl-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
        Some("before"),
        "Ctrl+C isn't Copy on a Mac"
    );
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(cx.read_from_clipboard().and_then(|i| i.text()).as_deref(), Some("mid\n"), "Cmd+C is");
}

/// A press on the strip holds its slider (its thumb stays bright), until it's let go.
#[gpui::test]
fn a_press_on_the_strip_holds_its_slider_until_let_go(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, point, px};
    let (window, mut cx, _rt) = shown(cx, file());
    let b = window.read_with(&cx, |v, _| v.tabs[0].merge.as_ref().unwrap().view(0).body.get()).unwrap();
    let drag = |cx: &mut gpui::VisualTestContext| {
        window.read_with(cx, |v, _| v.tabs[0].merge.as_ref().unwrap().view(0).drag).unwrap()
    };
    let at = point(b.right() - px(STRIP_W / 2.), b.origin.y + px(20.));
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    assert_eq!(drag(&mut cx), PaneDrag::Strip);
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    assert_eq!(drag(&mut cx), PaneDrag::None);
}

/// Delete file, in the prompt for a conflict that isn't text, arms in place first: nothing's sent on the first click.
#[gpui::test]
fn delete_file_arms_before_it_resolves(cx: &mut TestAppContext) {
    use gpui::Modifiers;
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
    window
        .update(&mut cx, |v, _, cx| {
            let change = crate::details::FileChange {
                path: "a.bin".into(),
                old_path: None,
                status: 'U',
                additions: None,
                deletions: None,
                old: serde_json::Value::Null,
                new: serde_json::Value::Null,
                conflict: None,
                submodule: None,
                origin: Origin::Wip { worktree: "/w".into(), staged: false },
            };
            let f = ConflictFile {
                path: "a.bin".into(),
                kind: "deletedByUs".into(),
                text: false,
                segments: Vec::new(),
                current: None,
                incoming: None,
                ..file()
            };
            v.tabs[0].diff = Some(crate::diff::view::DiffState::new(change));
            v.tabs[0].merge =
                Some(MergeTool::build(Rc::new(f), Picks::default(), Some("h".into()), 1, "/w".into(), cx));
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    let at = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor("merge-delete-file")).expect("the prompt's Delete file");
    cx.simulate_click(at.center(), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(cx.update(|_, cx| crate::ui::arm::armed_control(cx)).as_deref(), Some("merge-delete-file"));
    assert!(!window.read_with(&cx, |v, _| v.tabs[0].merge.as_ref().unwrap().busy).unwrap(), "nothing sent yet");
}

/// Another file and back (or a re-read): the tool opens where the reader was, not at the first conflict, while the conflict
/// is the same one (`MergeTool`'s `views`).
#[gpui::test]
fn another_file_and_back_opens_where_the_reader_was(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
    window
        .update(&mut cx, |v, _, cx| {
            let fresh = |f: ConflictFile, cx: &mut App| {
                let picks = empty_picks(&f.segments);
                MergeTool::build(Rc::new(f), picks, Some("h".into()), 1, "/w".into(), cx)
            };
            let output_caret = |t: &MergeTool| t.output.as_ref().unwrap().edit.buffer.caret();
            let tab = &mut v.tabs[0];
            let mut a = tool(cx);
            assert_eq!(output_caret(&a), 4, "the first conflict");
            a.panes[0].caret = (3, 1);
            a.output.as_mut().unwrap().caret_to(8);
            tab.put_merge(Some(a));
            tab.put_merge(Some(fresh(ConflictFile { path: "b.rs".into(), ..file() }, cx)));
            tab.put_merge(Some(fresh(file(), cx)));
            let back = tab.merge.as_mut().unwrap();
            back.set_size(1158., 733.);
            assert_eq!((back.panes[0].caret, output_caret(back)), ((3, 1), 8));
            // Its conflict changed: at the first one again.
            let mut changed = file();
            changed.segments.pop();
            tab.put_merge(Some(fresh(changed, cx)));
            let t = tab.merge.as_mut().unwrap();
            t.set_size(1158., 733.);
            assert_eq!(output_caret(t), 4);
        })
        .unwrap();
}

fn conflicted(path: &str) -> crate::details::FileChange {
    crate::details::FileChange {
        path: path.into(),
        old_path: None,
        status: 'U',
        additions: None,
        deletions: None,
        old: serde_json::Value::Null,
        new: serde_json::Value::Null,
        conflict: None,
        submodule: None,
        origin: Origin::Wip { worktree: "/w".into(), staged: false },
    }
}

type Shown = (gpui::WindowHandle<crate::app::GitVolt>, gpui::VisualTestContext, tokio::runtime::Runtime);

/// The tool on `f`, open in a window.
fn shown(cx: &mut TestAppContext, f: ConflictFile) -> Shown {
    let (window, mut cx, rt) = crate::app::tests::with_rows(cx, 1);
    window
        .update(&mut cx, |v, _, cx| {
            v.tabs[0].diff = Some(crate::diff::view::DiffState::new(conflicted(&f.path)));
            let picks = empty_picks(&f.segments);
            let mut t = MergeTool::build(Rc::new(f), picks, Some("h".into()), 1, "/w".into(), cx);
            t.set_size(1158., 733.);
            v.tabs[0].merge = Some(t);
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    (window, cx, rt)
}

/// Current has `kite` three times, Incoming twice (once far along its line), the output none until a side's taken.
fn kites() -> ConflictFile {
    let conflict = |id: u32, a: &str, b: &str| {
        Segment::Conflict(ConflictSegment { id, current: vec![a.to_string()], incoming: vec![b.to_string()] })
    };
    let far = format!("dos{}kite\n", " ".repeat(300));
    let regions = vec![PaneRegion { id: 1, start: 2, lines: 1 }, PaneRegion { id: 2, start: 4, lines: 1 }];
    ConflictFile {
        segments: vec![
            Segment::Common("top\n".into()),
            conflict(1, "kite kite kite\n", "kite\n"),
            Segment::Common("mid\n".into()),
            conflict(2, "two\n", &far),
            Segment::Common("end\n".into()),
        ],
        current: Some(PaneData { text: "top\nkite kite kite\nmid\ntwo\nend\n".into(), regions: regions.clone() }),
        incoming: Some(PaneData { text: format!("top\nkite\nmid\n{far}end\n"), regions }),
        ..file()
    }
}

/// A click on editor `i`'s line `line` at `byte`.
fn click_in(
    window: &gpui::WindowHandle<crate::app::GitVolt>,
    cx: &mut gpui::VisualTestContext,
    i: usize,
    at: (usize, usize),
) {
    use gpui::{Modifiers, MouseButton, point, px};
    let p = window
        .read_with(cx, |v, _| {
            let v = v.tabs[0].merge.as_ref().unwrap().view(i);
            let b = v.body.get();
            let gutter = if i < 2 { pane_gutter() } else { out_gutter() };
            let y = (at.0 as f32 + 0.5) * crate::metrics::line_h() - v.scroll;
            let x = gutter + (at.1 as f32 + 0.3) * crate::metrics::advance() - v.hscroll;
            point(b.origin.x + px(x), b.origin.y + px(y))
        })
        .unwrap();
    cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
}

/// Ctrl+F in each editor searches its own text only, from its selection or the caret's word; Enter steps and reveals;
/// a press in another editor moves the search there; the output's count follows its edits; Esc closes and gives the
/// keyboard back to the editor.
#[gpui::test]
fn ctrl_f_searches_the_editor_with_the_keyboard(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = shown(cx, kites());
    let found = |cx: &mut gpui::VisualTestContext| {
        window
            .read_with(cx, |v, cx| {
                let f = &v.tabs[0].find;
                (f.open, f.merge_editor, f.text_matches.len(), f.text_index, f.input.read(cx).text().to_string())
            })
            .unwrap()
    };
    let merge = |cx: &mut gpui::VisualTestContext, f: fn(&MergeTool) -> (usize, usize)| {
        window.read_with(cx, |v, _| f(v.tabs[0].merge.as_ref().unwrap())).unwrap()
    };
    let focused = |cx: &mut gpui::VisualTestContext, i: usize| {
        window
            .update(cx, |v, window, _| v.tabs[0].merge.as_ref().unwrap().editor_focus(i).unwrap().is_focused(window))
            .unwrap()
    };
    // The caret in Current's second `kite`: its word seeds the box, and Current's three are found.
    click_in(&window, &mut cx, 0, (1, 6));
    cx.simulate_keystrokes("secondary-f");
    assert_eq!(found(&mut cx), (true, 0, 3, Some(0), "kite".into()));
    assert_eq!(merge(&mut cx, |m| m.panes[0].caret), (1, 0), "the first, from the top, is current");
    cx.simulate_keystrokes("enter");
    assert_eq!(found(&mut cx).3, Some(1));
    assert_eq!(merge(&mut cx, |m| m.panes[0].caret), (1, 5), "Enter steps to the next");
    // A press in Incoming: the search moves there, to its two.
    click_in(&window, &mut cx, 1, (0, 1));
    assert_eq!(found(&mut cx), (true, 1, 2, Some(0), "kite".into()));
    window.update(&mut cx, |v, _, cx| v.step_find(1, cx)).unwrap();
    let (caret, hscroll) = window
        .read_with(&cx, |v, _| {
            let m = v.tabs[0].merge.as_ref().unwrap();
            (m.panes[1].caret, m.view(1).hscroll)
        })
        .unwrap();
    assert_eq!(caret, (3, 303), "the one far along its line");
    assert!(hscroll > 0., "revealed sideways");
    // The output: nothing, until Current's side is taken, then typed in.
    click_in(&window, &mut cx, 2, (0, 0));
    let f = found(&mut cx);
    assert_eq!((f.1, f.2, f.3), (2, 0, None));
    window.update(&mut cx, |v, _, cx| v.merge_toggle(1, Side::Current, None, cx)).unwrap();
    assert_eq!(found(&mut cx).2, 3, "a tick's text counts");
    click_in(&window, &mut cx, 2, (0, 3));
    cx.simulate_input(" kite");
    cx.run_until_parked();
    assert_eq!(found(&mut cx).2, 4, "and what's typed");
    // Esc in the output closes the box; the output keeps the keyboard.
    cx.simulate_keystrokes("escape");
    assert!(!found(&mut cx).0);
    assert!(window.read_with(&cx, |v, _| v.tabs[0].diff.is_some()).unwrap(), "the file stays");
    assert!(focused(&mut cx, 2));
    // Esc in the box gives the keyboard back to the pane it searched.
    click_in(&window, &mut cx, 0, (3, 1));
    cx.simulate_keystrokes("secondary-f");
    assert_eq!(found(&mut cx), (true, 0, 1, Some(0), "two".into()));
    assert!(!focused(&mut cx, 0), "the box has it");
    cx.simulate_keystrokes("escape");
    assert!(!found(&mut cx).0);
    assert!(focused(&mut cx, 0));
}

/// A selection on one line seeds the box; one across lines doesn't, and Ctrl+F from the box keeps its editor.
#[gpui::test]
fn ctrl_f_in_a_pane_seeds_the_box_from_its_selection(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = shown(cx, kites());
    click_in(&window, &mut cx, 0, (1, 0));
    cx.simulate_keystrokes("shift-end secondary-f");
    let query = |cx: &mut gpui::VisualTestContext| {
        window
            .read_with(cx, |v, cx| {
                (v.tabs[0].find.input.read(cx).text().to_string(), v.tabs[0].find.text_matches.len())
            })
            .unwrap()
    };
    assert_eq!(query(&mut cx), ("kite kite kite".into(), 1));
    cx.simulate_keystrokes("secondary-f");
    assert_eq!(query(&mut cx), ("kite kite kite".into(), 1), "from the box, the same search");
}

/// `f` with 3000 more lines in common at its end.
fn long(mut f: ConflictFile) -> ConflictFile {
    let long: String = (0..3000).map(|i| format!("line {i}\n")).collect();
    match f.segments.last_mut() {
        Some(Segment::Common(t)) => t.push_str(&long),
        _ => f.segments.push(Segment::Common(long.clone())),
    }
    for p in [f.current.as_mut(), f.incoming.as_mut()].into_iter().flatten() {
        p.text.push_str(&long);
    }
    f
}

/// A press on the strip's track jumps there, the slider centred on the press, as Monaco's scrollbar with `scrollByPage`
/// off; a press on the slider moves nothing. Held, the slider moves exactly as far as the pointer, step by step, on a
/// long file, the point pressed staying under it.
#[gpui::test]
fn the_strip_jumps_to_a_press_and_its_held_slider_follows_the_pointer(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, point, px};
    let (window, mut cx, _rt) = shown(cx, long(file()));
    let b = window.read_with(&cx, |v, _| v.tabs[0].merge.as_ref().unwrap().view(0).body.get()).unwrap();
    let strip = b.size.height.as_f32();
    let x = b.right() - px(STRIP_W / 2.);
    // The slider's top and height on the window, and the view's scroll.
    let slider = |cx: &mut gpui::VisualTestContext| {
        window
            .read_with(cx, |v, _| {
                let v = v.tabs[0].merge.as_ref().unwrap().view(0);
                let s = v.strip_slider(strip).unwrap();
                (b.origin.y.as_f32() + s.top, s.height, v.scroll)
            })
            .unwrap()
    };
    let (_, height, scroll) = slider(&mut cx);
    assert_eq!(scroll, 0.);
    // Three quarters down the track, far below the slider.
    let mut y = b.origin.y + px(strip * 0.75);
    cx.simulate_mouse_down(point(x, y), MouseButton::Left, Modifiers::none());
    let (top2, _, scroll) = slider(&mut cx);
    assert!(scroll > 0., "it jumped");
    assert!((top2 + height / 2. - y.as_f32()).abs() <= 0.5, "the slider's centred on the press: {top2} + {height} / 2");
    let grab = y.as_f32() - top2;
    for dy in [7., 13., -5., 40., 3., -60., -200.] {
        y += px(dy);
        cx.simulate_mouse_move(point(x, y), Some(MouseButton::Left), Modifiers::none());
        let (top, ..) = slider(&mut cx);
        assert!(
            (y.as_f32() - top - grab).abs() < 0.01,
            "{dy} px on, the slider's {} px over the pointer, not {grab}",
            y.as_f32() - top
        );
    }
    cx.simulate_mouse_up(point(x, y), MouseButton::Left, Modifiers::none());
    // On the slider: nothing moves until it's dragged, then it follows from the point pressed.
    let (top, height, scroll) = slider(&mut cx);
    let mut y = px(top + height / 4.);
    cx.simulate_mouse_down(point(x, y), MouseButton::Left, Modifiers::none());
    assert_eq!(slider(&mut cx).2, scroll, "a press on the slider moves nothing");
    for dy in [5., 11., -3.] {
        y += px(dy);
        cx.simulate_mouse_move(point(x, y), Some(MouseButton::Left), Modifiers::none());
        let (now, ..) = slider(&mut cx);
        assert!((y.as_f32() - now - height / 4.).abs() < 0.5, "{dy}: the point pressed stays under the pointer");
    }
    cx.simulate_mouse_up(point(x, y), MouseButton::Left, Modifiers::none());
}

/// A piece of a conflicted file, as `git merge-file` would see it: in both sides, one side's own change (in that side and
/// in the merged text), or a conflict.
enum Piece {
    Both(String),
    Ours(String),
    Theirs(String),
    /// Current keeps the base's line, Incoming changes it.
    TheirsFor(String, String),
    Clash(Vec<String>, Vec<String>),
}

/// The core's payload for `pieces`: each side's text, the merged segments and each region's place in each pane.
fn conflict_of(pieces: Vec<Piece>) -> ConflictFile {
    let (mut cur, mut inc, mut common) = (String::new(), String::new(), String::new());
    let (mut segments, mut cur_regions, mut inc_regions) = (Vec::new(), Vec::new(), Vec::new());
    let line = |t: &str| t.matches('\n').count() + 1;
    for (id, p) in pieces.into_iter().enumerate() {
        match p {
            Piece::Both(l) => {
                cur.push_str(&l);
                inc.push_str(&l);
                common.push_str(&l);
            }
            Piece::Ours(l) => {
                cur.push_str(&l);
                common.push_str(&l);
            }
            Piece::Theirs(l) => {
                inc.push_str(&l);
                common.push_str(&l);
            }
            Piece::TheirsFor(b, n) => {
                cur.push_str(&b);
                inc.push_str(&n);
                common.push_str(&n);
            }
            Piece::Clash(c, i) => {
                if !common.is_empty() {
                    segments.push(Segment::Common(std::mem::take(&mut common)));
                }
                let id = id as u32;
                cur_regions.push(PaneRegion { id, start: line(&cur), lines: c.len() });
                inc_regions.push(PaneRegion { id, start: line(&inc), lines: i.len() });
                cur.push_str(&c.concat());
                inc.push_str(&i.concat());
                segments.push(Segment::Conflict(ConflictSegment { id, current: c, incoming: i }));
            }
        }
    }
    if !common.is_empty() {
        segments.push(Segment::Common(common));
    }
    ConflictFile {
        segments,
        current: Some(PaneData { text: cur, regions: cur_regions }),
        incoming: Some(PaneData { text: inc, regions: inc_regions }),
        ..file()
    }
}

/// A file with a change of each side's own besides its two conflicts, Incoming's inserting lines, and a long line.
fn fuel() -> ConflictFile {
    use Piece::*;
    let l = |s: &str| format!("{s}\n");
    let mut p: Vec<Piece> = (0..8).map(|i| Both(l(&format!("fn gauge_{i}() {{}}")))).collect();
    p.insert(4, Ours(l("// ours: retry the pump")));
    p[7] = TheirsFor(l("fn gauge_6() {}"), l("fn gauge_6() -> u8 { 6 }"));
    p.push(Clash(vec![l("let fuel = 10;"), l("let gauge = 2;")], vec![l("let fuel = 12;")]));
    for i in 0..30 {
        p.push(Both(l(&format!("    step({i});"))));
        if i == 5 {
            p.extend((0..3).map(|k| Theirs(l(&format!("    log({k}); // theirs")))));
        }
    }
    let wide = format!("return fuel * gauge; // {}", "wide ".repeat(60));
    p.push(Clash(vec![l("return fuel;")], vec![l(&wide)]));
    p.extend((0..40).map(|i| Both(l(&format!("// tail {i}")))));
    conflict_of(p)
}

/// The merge view: Current and Incoming over the output, each with its strip of marks.
#[cfg(target_os = "linux")]
#[gpui::test]
#[ignore = "pixels: just visual"]
fn golden_the_merge_view(cx: &mut TestAppContext) {
    use crate::visual::pixels::{assert_golden, at_scale, region, shot, with_renderer};
    with_renderer(cx, |cx| {
        let (window, mut cx, _rt) = shown(cx, fuel());
        at_scale(&mut cx);
        let (pane, out) = window
            .read_with(&cx, |v, _| {
                let m = v.tabs[0].merge.as_ref().unwrap();
                (m.view(0).body.get(), m.view(2).body.get())
            })
            .unwrap();
        let (x, y) = (pane.origin.x.as_f32(), pane.origin.y.as_f32() - BAR_H);
        let (w, h) = (out.size.width.as_f32(), out.bottom().as_f32() - y);
        assert_golden("merge-view", &region(&shot(&mut cx), (x, y, w, h)));
    });
}

/// Each side's own changes besides its conflicts: tinted in its pane as the diff tints an added line, and marked in its
/// strip's right lane, its conflicts in the left; the output's strip has its regions.
#[gpui::test]
fn each_sides_own_changes_are_tinted_and_marked_beside_its_conflicts(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = shown(cx, fuel());
    view::paint::PAINTED.take();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    window
        .read_with(&cx, |v, _| {
            let m = v.tabs[0].merge.as_ref().unwrap();
            assert_eq!(m.panes[0].changes, [Range { start: 4, end: 5 }], "Current's inserted comment");
            assert_eq!(m.panes[1].changes, [6..7, 15..18], "Incoming's changed line and its three logs");
            let added = crate::theme::diff_inserted_line();
            let tint = |i: usize, n: usize| view::pane_decos(m, &m.panes[i]).get(&n).and_then(|d| d.tint);
            assert_eq!(tint(0, 4), Some(added));
            assert_eq!(tint(1, 16), Some(added));
            assert_eq!(tint(0, 5), None, "a line both sides have as the base had it");
            assert_ne!(tint(0, 9), Some(added), "a conflict's line is its side's colour");
            let lanes =
                |i: usize| view::pane_marks(&m.panes[i]).iter().map(|k| (k.first, k.lines, k.lane)).collect::<Vec<_>>();
            assert_eq!(lanes(0), [(9, 2, 0), (41, 1, 0), (4, 1, 1)]);
            assert_eq!(lanes(1), [(8, 1, 0), (42, 1, 0), (6, 1, 1), (15, 3, 1)]);
            let out = view::output_marks(m, m.output.as_ref().unwrap());
            assert_eq!(out.iter().map(|k| (k.first, k.lines, k.lane)).collect::<Vec<_>>(), [(9, 0, 0), (42, 0, 0)]);
        })
        .unwrap();
    // Painted: a pane's changes in the right half of its strip, its conflicts in the left; the output's across it.
    let painted = view::paint::PAINTED.take();
    let b = window.read_with(&cx, |v, _| v.tabs[0].merge.as_ref().unwrap().view(0).body.get()).unwrap();
    let left = b.right() - gpui::px(STRIP_W);
    let lane_x = |i: usize, lane: usize| {
        painted.iter().find(|(e, k, _)| *e == i && k.lane == lane).map(|(_, _, at)| (at.origin.x, at.size.width))
    };
    assert_eq!(lane_x(0, 0), Some((left, gpui::px(STRIP_W / 2.))));
    assert_eq!(lane_x(0, 1), Some((left + gpui::px(STRIP_W / 2.), gpui::px(STRIP_W / 2.))));
    assert_eq!(lane_x(2, 0).map(|x| x.1), Some(gpui::px(STRIP_W)));
}

/// The pointer over each of an editor's areas: the strip's and the sideways bar's arrow, the text's I-beam, the hand
/// over the hunk column and the line buttons' lane on a region's lines, the numbers' arrow; none sticks once it's left.
#[gpui::test]
fn each_area_of_an_editor_has_its_own_pointer(cx: &mut TestAppContext) {
    use crate::ui::cursor::{forget, shown_at};
    use gpui::{CursorStyle, Modifiers, point, px};
    let (window, mut cx, _rt) = shown(cx, kites());
    let b = window.read_with(&cx, |v, _| v.tabs[0].merge.as_ref().unwrap().view(1).body.get()).unwrap();
    let line = |n: usize| b.origin.y + px((n as f32 + 0.5) * crate::metrics::line_h());
    let cursor_at = |at: gpui::Point<gpui::Pixels>, cx: &mut gpui::VisualTestContext| {
        cx.simulate_mouse_move(at, None, Modifiers::none());
        forget();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.update(|window, _| shown_at(at, window))
    };
    let text_mid = b.origin.x + px(pane_gutter() + 100.);
    let cases = [
        (point(b.right() - px(STRIP_W / 2.), line(2)), Some(CursorStyle::Arrow), "the strip"),
        (point(text_mid, line(2)), Some(CursorStyle::IBeam), "the text"),
        (
            point(text_mid, b.bottom() - px(4.)),
            Some(CursorStyle::Arrow),
            "the sideways bar, Incoming's line being wide",
        ),
        (point(b.origin.x + px(HUNK_W / 2.), line(1)), Some(CursorStyle::PointingHand), "a region's hunk column"),
        (
            point(b.origin.x + px(pane_gutter() - LANE_W / 2.), line(3)),
            Some(CursorStyle::PointingHand),
            "its line button",
        ),
        (point(b.origin.x + px(HUNK_W / 2.), line(0)), None, "the hunk column off a region"),
        (point(b.origin.x + px(HUNK_W + 10.), line(2)), None, "the numbers"),
    ];
    for (at, want, what) in cases {
        assert_eq!(cursor_at(at, &mut cx), want, "{what}");
    }
    cursor_at(point(b.right() - px(STRIP_W / 2.), line(2)), &mut cx);
    assert_eq!(
        cx.update(|window, _| shown_at(point(px(800.), px(6.)), window)),
        None,
        "left for the top bar: none sticks"
    );
}

/// Corresponding lines stay level whatever scrolls (the wheel on a pane or the output, a pane's strip), across lines one
/// side inserted that shift the other: each editor's top line is the same line of the file, as far into it.
#[gpui::test]
fn the_editors_keep_corresponding_lines_level(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, ScrollDelta, ScrollEvent, point, px};
    let (window, mut cx, _rt) = shown(cx, long(fuel()));
    let body = |cx: &mut gpui::VisualTestContext, i: usize| {
        window.read_with(cx, |v, _| v.tabs[0].merge.as_ref().unwrap().view(i).body.get()).unwrap()
    };
    // Each editor's top line's text and how far into it the top is.
    let tops = |cx: &mut gpui::VisualTestContext| {
        window
            .read_with(cx, |v, _| {
                let m = v.tabs[0].merge.as_ref().unwrap();
                (0..3)
                    .map(|i| {
                        let v = m.view(i);
                        let n = (v.scroll / crate::metrics::line_h()) as usize;
                        let into = v.scroll - n as f32 * crate::metrics::line_h();
                        (v.lines.lines[n].text.to_string(), (into * 100.).round() / 100.)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap()
    };
    let wheel = |cx: &mut gpui::VisualTestContext, i: usize, dy: f32| {
        let b = body(cx, i);
        let at = point(b.origin.x + px(200.), b.origin.y + px(40.));
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.), px(-dy))),
            ..Default::default()
        });
        cx.run_until_parked();
    };
    for (i, dy) in [(0, 900.), (0, 37.), (1, 211.), (2, 3000.), (1, -1300.)] {
        wheel(&mut cx, i, dy);
        let t = tops(&mut cx);
        assert!(t[0].0.starts_with("line ") || t[0].0.starts_with("// tail"), "{i} {dy}: past the changes: {t:?}");
        assert_eq!(t[0], t[1], "{i} {dy}: the panes are level");
        assert_eq!(t[0], t[2], "{i} {dy}: and the output");
    }
    // Incoming's strip, pressed and dragged.
    let b = body(&mut cx, 1);
    let x = b.right() - px(STRIP_W / 2.);
    cx.simulate_mouse_down(point(x, b.origin.y + px(200.)), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(point(x, b.origin.y + px(230.)), Some(MouseButton::Left), Modifiers::none());
    let t = tops(&mut cx);
    assert_eq!((&t[0], &t[1]), (&t[2], &t[0]), "by the strip");
    cx.simulate_mouse_up(point(x, b.origin.y + px(230.)), MouseButton::Left, Modifiers::none());
    // Near the top, Incoming's three logs: while Current has nothing for them, it waits at the line after them.
    window
        .update(&mut cx, |v, _, cx| {
            v.with_merge(cx, |m, _| {
                m.panes[1].view.scroll = 16. * crate::metrics::line_h();
                m.sync_scroll(1);
            })
        })
        .unwrap();
    let t = tops(&mut cx);
    assert_eq!(t[1].0, "    log(1); // theirs");
    assert_eq!(t[0].0, "    step(6);", "Current at the line after Incoming's insertion");
}

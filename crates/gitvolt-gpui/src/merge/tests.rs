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
    cx.simulate_keystrokes("ctrl-right");
    assert_eq!(caret(&mut cx), (None, (3, 3)), "the end of the next word");
    cx.simulate_keystrokes("ctrl-c");
    assert_eq!(cx.read_from_clipboard().and_then(|i| i.text()).as_deref(), Some("two\n"), "the caret's line");
    cx.simulate_keystrokes("ctrl-shift-home");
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

/// A press on the ruler or the minimap holds that one's slider (its thumb stays bright), until it's let go.
#[gpui::test]
fn a_press_on_the_ruler_or_the_minimap_holds_its_slider_until_let_go(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, point, px};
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
    let b = window.read_with(&cx, |v, _| v.tabs[0].merge.as_ref().unwrap().view(0).body.get()).unwrap();
    let drag = |cx: &mut gpui::VisualTestContext| {
        window.read_with(cx, |v, _| v.tabs[0].merge.as_ref().unwrap().view(0).drag).unwrap()
    };
    let y = b.origin.y + px(20.);
    for (x, held) in [
        (b.origin.x + b.size.width - px(RULER_W / 2.), PaneDrag::Strip { minimap: false }),
        (b.origin.x + b.size.width - px(RULER_W + 4.), PaneDrag::Strip { minimap: true }),
    ] {
        cx.simulate_mouse_down(point(x, y), MouseButton::Left, Modifiers::none());
        assert_eq!(drag(&mut cx), held);
        cx.simulate_mouse_up(point(x, y), MouseButton::Left, Modifiers::none());
        assert_eq!(drag(&mut cx), PaneDrag::None);
    }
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

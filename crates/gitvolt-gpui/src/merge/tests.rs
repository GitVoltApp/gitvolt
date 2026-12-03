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

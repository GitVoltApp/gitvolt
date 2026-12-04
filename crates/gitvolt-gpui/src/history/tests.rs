use super::blame::{BlameCommit, color_index, group_blame, visible_groups};
use super::*;
use crate::app::tests::with_rows;
use crate::diff::view::DiffData;
use std::collections::HashMap;
use std::prelude::v1::test;
use std::sync::Arc;

/// A strip's top: title bar, tab bar, toolbar, the history's header.
const BODY_TOP: f32 = 30. + 34. + 44. + HISTORY_H;

fn opened(v: &mut GitVolt, cx: &mut Context<GitVolt>, blame: bool) {
    let mut h = FileHistory::new(
        start(),
        blame,
        HistoryView::File,
        Some(DiffState::new(FileChange {
            path: "open.rs".into(),
            old_path: None,
            status: 'M',
            additions: None,
            deletions: None,
            old: Value::Null,
            new: Value::Null,
            conflict: None,
            submodule: None,
            origin: Origin::Commit { id: "c".into() },
        })),
    );
    h.with_page(vec![row("aa", "M"), row("bb", "M"), row("cc", "A")], false);
    let tab = &mut v.tabs[0];
    tab.history = Some(h);
    tab.keys = KeyArea::History;
    v.show_history_row(cx);
    cx.notify();
}

#[gpui::test]
fn a_click_or_an_arrow_picks_a_commit_and_esc_gives_back_the_open_file(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = with_rows(cx, 1);
    window.update(&mut cx, |v, _, cx| opened(v, cx, false)).unwrap();
    cx.run_until_parked();
    let shown = |window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext| {
        window
            .read_with(cx, |v, _| {
                (
                    v.tabs[0].history.as_ref().and_then(|h| h.selected.clone()),
                    v.tabs[0].diff.as_ref().map(|d| d.file.new["commit"].as_str().unwrap_or_default().to_string()),
                )
            })
            .unwrap()
    };
    assert_eq!(shown(&window, &mut cx), (Some("aa".into()), Some("aa".into())));
    cx.simulate_click(point(px(150.), px(BODY_TOP + ROW_H * 1.5)), Modifiers::none());
    assert_eq!(shown(&window, &mut cx), (Some("bb".into()), Some("bb".into())));
    cx.simulate_keystrokes("down");
    assert_eq!(shown(&window, &mut cx), (Some("cc".into()), Some("cc".into())));
    cx.simulate_keystrokes("up");
    assert_eq!(shown(&window, &mut cx).0, Some("bb".into()));
    cx.simulate_keystrokes("escape");
    window
        .read_with(&cx, |v, _| {
            assert!(v.tabs[0].history.is_none());
            assert_eq!(v.tabs[0].diff.as_ref().unwrap().file.path.as_ref(), "open.rs");
            // Its walk stops with it.
            let s = start();
            assert_eq!(
                v.sent.borrow().last().unwrap(),
                &crate::write::call(
                    "fileHistoryClose",
                    json!({ "repo": 1, "worktree": s.worktree, "path": s.path, "rev": s.rev })
                )
            );
        })
        .unwrap();
}

#[gpui::test]
fn a_page_that_lands_after_a_row_was_picked_is_kept(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = with_rows(cx, 1);
    window
        .update(&mut cx, |v, _, cx| {
            opened(v, cx, false);
            let h = v.tabs[0].history.as_mut().unwrap();
            (h.more, h.loading, h.page) = (true, true, 7);
            v.step_history(true, cx);
            v.history_page_in(
                v.tabs[0].id,
                7,
                Ok(json!({ "rows": [{ "sha": "dd", "status": "M" }], "more": true })),
                cx,
            );
            let h = v.tabs[0].history.as_ref().unwrap();
            assert_eq!((h.rows.len(), h.loading), (4, false));
            assert_eq!(h.selected.as_deref(), Some("bb"));
        })
        .unwrap();
}

#[gpui::test]
fn a_click_on_a_blame_group_picks_its_commit_and_the_toggle_hides_the_strip(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = with_rows(cx, 1);
    window
        .update(&mut cx, |v, _, cx| {
            opened(v, cx, true);
            let tab = &mut v.tabs[0];
            tab.diff.as_mut().unwrap().set_data(Arc::new(DiffData::build(
                None,
                Some("one\ntwo\nthree\nfour"),
                false,
                "UTF-8".into(),
                None,
            )));
            let commit = |s: &str| {
                (
                    SharedString::from(s.to_string()),
                    BlameCommit { author: "Ada".into(), email: String::new(), time: 0, summary: "s".into() },
                )
            };
            tab.history.as_mut().unwrap().blame = BlameState::Ready(Rc::new(BlameData {
                groups: group_blame(vec![("aa".into(), 1, 2), ("bb".into(), 3, 2)]),
                commits: HashMap::from([commit("aa"), commit("bb")]),
            }));
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    // The third line, 33 px of toolbar under the header, is the second group's.
    let group = point(px(41. + LIST_W + 60.), px(BODY_TOP + 33. + 18. * 2.5));
    cx.simulate_click(group, Modifiers::none());
    window
        .read_with(&cx, |v, _| assert_eq!(v.tabs[0].history.as_ref().unwrap().selected.as_deref(), Some("bb")))
        .unwrap();
    window
        .read_with(&cx, |v, _| {
            assert_eq!(v.tabs[0].history.as_ref().unwrap().margin(v.tabs[0].diff.as_ref(), 800.), 200.)
        })
        .unwrap();
    window.update(&mut cx, |v, _, cx| v.toggle_blame(cx)).unwrap();
    window
        .read_with(&cx, |v, _| {
            assert_eq!(v.tabs[0].history.as_ref().unwrap().margin(v.tabs[0].diff.as_ref(), 800.), 0.)
        })
        .unwrap();
}

fn row(sha: &str, status: &str) -> HistoryRow {
    HistoryRow {
        sha: sha.to_string().into(),
        parents: vec!["p".into()],
        author: "Ada".into(),
        email: String::new(),
        time: 0,
        summary: "s".into(),
        path: "a.rs".into(),
        status: status.into(),
        old_path: None,
    }
}

fn start() -> HistoryStart {
    HistoryStart { path: "a.rs".into(), rev: None, worktree: "/w".into() }
}

#[test]
fn a_page_appends_skips_what_is_there_and_selects_the_first() {
    let mut h = FileHistory::new(start(), false, HistoryView::File, None);
    h.with_page(vec![row("a", "M"), row("b", "M")], true);
    assert_eq!(h.selected.as_deref(), Some("a"));
    h.selected = Some("b".into());
    h.with_page(vec![row("b", "M"), row("c", "A")], false);
    assert_eq!(h.rows.iter().map(|r| r.sha.as_ref()).collect::<Vec<_>>(), ["a", "b", "c"]);
    assert_eq!(h.selected.as_deref(), Some("b"));
    assert_eq!(h.end(), Some(Some("c".into())));
}

#[test]
fn the_arrows_step_and_stop_at_the_ends() {
    let mut h = FileHistory::new(start(), false, HistoryView::File, None);
    h.with_page(vec![row("a", "M"), row("b", "M")], false);
    assert!(h.step(true));
    assert_eq!(h.selected.as_deref(), Some("b"));
    assert!(!h.step(true));
    assert!(h.step(false));
    assert!(!h.step(false));
    assert_eq!(h.end(), Some(None), "the oldest row didn't add the file");
}

#[test]
fn the_end_waits_for_the_last_page() {
    let mut h = FileHistory::new(start(), false, HistoryView::File, None);
    assert_eq!(h.end(), None);
    h.with_page(vec![], false);
    assert_eq!(h.end(), Some(None));
}

#[test]
fn blame_groups_merge_what_runs_on_and_search_by_line() {
    let g = group_blame(vec![("b".into(), 3, 1), ("a".into(), 1, 2), ("b".into(), 4, 2), ("a".into(), 7, 1)]);
    assert_eq!(
        g.iter().map(|g| (g.sha.as_ref(), g.start, g.lines)).collect::<Vec<_>>(),
        [("a", 1, 2), ("b", 3, 3), ("a", 7, 1)]
    );
    assert_eq!(visible_groups(&g, 2, 3), 0..2);
    assert_eq!(visible_groups(&g, 6, 6), 2..2, "a line in no group");
    assert_eq!(visible_groups(&g, 7, 100), 2..3);
    assert_eq!(visible_groups(&g, 5, 2), 0..0);
}

#[test]
fn a_commits_colour_is_fnv_of_its_sha() {
    // FNV-1a of "a" is 0xe40c292c, as `blame.test.ts` has it.
    assert_eq!(color_index("a", 1 << 16), 0xe40c292c_usize % (1 << 16));
    assert_eq!(color_index("a", 10), 0xe40c292c_usize % 10);
}

#[test]
fn changes_are_against_the_first_parent_with_an_add_or_delete_one_sided() {
    let m = changes_target(&row("c", "M"), None);
    assert_eq!((m.old["commit"].as_str(), m.new["commit"].as_str(), m.status), (Some("p"), Some("c"), 'M'));
    let a = changes_target(&row("c", "A"), None);
    assert_eq!(a.old["kind"].as_str(), Some("absent"));
    let d = changes_target(&row("c", "D"), None);
    assert_eq!(d.new["kind"].as_str(), Some("absent"));
}

#[test]
fn a_rename_takes_its_sides_from_the_commits_list() {
    let mut r = row("c", "R");
    r.old_path = Some("b.rs".into());
    assert!(needs_file_list(&r));
    assert_eq!(changes_target(&r, None).old["kind"].as_str(), Some("absent"), "no list: it shows as added");
    let entry = FileChange {
        path: "a.rs".into(),
        old_path: Some("b.rs".into()),
        status: 'R',
        additions: None,
        deletions: None,
        old: json!({"kind": "atCommit", "commit": "p"}),
        new: at_commit("c"),
        conflict: None,
        submodule: None,
        origin: Origin::Commit { id: "c".into() },
    };
    let t = changes_target(&r, Some(&[entry]));
    assert_eq!((t.old_path.as_deref(), t.status), (Some("b.rs"), 'R'));
    assert!(needs_file_list(&row("c", "")), "a merge");
    assert!(!needs_file_list(&row("c", "M")));
}

#[test]
fn history_starts_at_the_commit_the_parent_or_head() {
    let file = |status: char, new: Value, origin: Origin| FileChange {
        path: "n.rs".into(),
        old_path: Some("o.rs".into()),
        status,
        additions: None,
        deletions: None,
        old: Value::Null,
        new,
        conflict: None,
        submodule: None,
        origin,
    };
    let commit = Origin::Commit { id: "c".into() };
    let at = history_start(&file('M', at_commit("c"), commit.clone()), None, "/w").unwrap();
    assert_eq!((at.path.as_str(), at.rev.as_deref()), ("n.rs", Some("c")));
    let gone = history_start(&file('D', ABSENT(), commit.clone()), Some("p".into()), "/w").unwrap();
    assert_eq!((gone.path.as_str(), gone.rev.as_deref()), ("o.rs", Some("p")));
    assert_eq!(history_start(&file('D', ABSENT(), commit), None, "/w"), None, "a root commit has nothing");
    let wip = Origin::Wip { worktree: "/x".into(), staged: false };
    let head = history_start(&file('M', Value::Null, wip.clone()), None, "/w").unwrap();
    assert_eq!((head.path.as_str(), head.rev, head.worktree.as_str()), ("o.rs", None, "/x"));
    assert_eq!(history_start(&file('A', Value::Null, wip), None, "/w"), None, "new in the WIP");
}

#[gpui::test]
fn the_lists_dragged_width_is_kept_for_the_next_file_history(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = with_rows(cx, 1);
    window.update(&mut cx, |v, _, cx| opened(v, cx, false)).unwrap();
    cx.run_until_parked();
    let (from, to) = (point(px(41. + LIST_W), px(BODY_TOP + 200.)), point(px(41. + LIST_W + 60.), px(BODY_TOP + 200.)));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    window
        .update(&mut cx, |v, _, cx| {
            assert_eq!(v.prefs["historyListWidth"], LIST_W as f64 + 60.);
            v.close_history(cx);
            v.open_history_at("other.rs", None, "/w", false, cx);
            assert_eq!(v.tabs[0].history.as_ref().unwrap().list_w, LIST_W + 60.);
        })
        .unwrap();
}

#[gpui::test]
fn the_list_edge_takes_the_arrows_home_end_and_enter_and_keeps_its_width(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = with_rows(cx, 1);
    window.update(&mut cx, |v, _, cx| opened(v, cx, false)).unwrap();
    cx.run_until_parked();
    window.update(&mut cx, |v, window, cx| window.focus(&v.edge_focus[5], cx)).unwrap();
    cx.run_until_parked();
    let width = |cx: &mut VisualTestContext| {
        window
            .read_with(cx, |v, _| (v.tabs[0].history.as_ref().unwrap().list_w, v.prefs["historyListWidth"].clone()))
            .unwrap()
    };
    cx.simulate_keystrokes("right");
    assert_eq!(width(&mut cx), (LIST_W + 16., json!(LIST_W + 16.)), "16 px, kept for the next File History");
    cx.simulate_keystrokes("left left");
    assert_eq!(width(&mut cx).0, LIST_W - 16.);
    cx.simulate_keystrokes("home");
    assert_eq!(width(&mut cx).0, LIST_MIN);
    cx.simulate_keystrokes("end");
    assert_eq!(width(&mut cx).0, LIST_MAX);
    cx.simulate_keystrokes("enter");
    assert_eq!(width(&mut cx).0, LIST_W);
    window.read_with(&cx, |v, _| assert!(v.tabs[0].history.as_ref().unwrap().selected.is_some())).unwrap();
}

#[gpui::test]
fn a_file_with_no_history_opens_over_file_history_which_comes_back_when_it_closes(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = with_rows(cx, 1);
    window.update(&mut cx, |v, _, cx| opened(v, cx, false)).unwrap();
    cx.run_until_parked();
    let shown = |cx: &mut VisualTestContext| {
        window
            .read_with(cx, |v, _| {
                let t = &v.tabs[0];
                (t.history.as_ref().map(|h| h.path.to_string()), t.diff.as_ref().map(|d| d.file.path.to_string()))
            })
            .unwrap()
    };
    let inner = shown(&mut cx).1;
    window
        .update(&mut cx, |v, _, cx| {
            let tab = &mut v.tabs[0];
            let added = FileChange {
                path: "new.rs".into(),
                old_path: None,
                status: 'A',
                additions: None,
                deletions: None,
                old: Value::Null,
                new: Value::Null,
                conflict: None,
                submodule: None,
                origin: Origin::Wip { worktree: "/w".into(), staged: false },
            };
            assert!(start_of(tab, &added).is_none(), "new in the working tree: no history");
            let over = tab.over_history(added);
            tab.diff = Some(over);
            tab.keys = KeyArea::Diff;
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(shown(&mut cx), (None, Some("new.rs".into())), "the file on top");
    cx.simulate_keystrokes("escape");
    assert_eq!(shown(&mut cx), (Some("a.rs".into()), inner), "File History back, as it was");
    window.read_with(&cx, |v, _| assert_eq!(v.tabs[0].keys, KeyArea::History)).unwrap();
    cx.simulate_keystrokes("escape");
    assert_eq!(shown(&mut cx), (None, Some("open.rs".into())), "then its own Esc, back to the file it was opened from");
}

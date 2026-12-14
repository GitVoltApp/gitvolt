use super::commit::commit_of;
use super::rows::{list_rows, listed_files};
use super::*;
use crate::app::{GitVolt, KeyArea};
use gpui::*;
use serde_json::Value;
use std::collections::HashSet;
use std::prelude::v1::test;
use std::rc::Rc;

#[test]
fn view_all_merges_the_tree_keeping_the_changed_and_filters_by_path() {
    let changed = [change("b/x.rs")];
    let tree = ["a.txt".to_string(), "b/x.rs".to_string(), "b/y.rs".to_string()];
    let all = listed_files(&changed, Some((&tree, "c1")), "", false);
    assert_eq!(
        all.iter().map(|f| (f.path.as_ref(), f.status)).collect::<Vec<_>>(),
        [("a.txt", UNCHANGED), ("b/x.rs", 'M'), ("b/y.rs", UNCHANGED)]
    );
    assert_eq!(all[0].new["commit"].as_str(), Some("c1"));
    assert_eq!(all[0].old["kind"].as_str(), Some("absent"));
    let some = listed_files(&changed, Some((&tree, "c1")), "y", false);
    assert_eq!(some.len(), 1);
    assert_eq!(some[0].path.as_ref(), "b/y.rs");
}

#[test]
fn sorting_by_status_keeps_the_unchanged_last() {
    let mut a = change("a");
    a.status = 'D';
    let mut b = change("b");
    b.status = 'A';
    let order = listed_files(&[a, b, change("c")], Some((&["d".to_string()], "c1")), "", true);
    assert_eq!(order.iter().map(|f| f.path.as_ref()).collect::<Vec<_>>(), ["b", "c", "a", "d"]);
}

fn files(paths: &[&str]) -> Files {
    Files::new(paths.iter().map(|p| change(p)).collect(), 0, 0)
}

#[test]
fn the_arrows_walk_the_files_into_collapsed_folders_and_wrap() {
    let mut f = files(&["a/one", "a/two", "z"]);
    assert_eq!(f.step_file(true), Some(0), "no cursor: the first");
    assert_eq!(f.step_file(false), Some(2), "or the last");
    f.cursor = Some(Cursor::File(1));
    assert_eq!(f.step_file(true), Some(2));
    f.cursor = Some(Cursor::File(2));
    assert_eq!(f.step_file(true), Some(0), "past the end it wraps");
    f.toggle_folder("a");
    assert_eq!(f.rows.len(), 2);
    f.cursor = Some(Cursor::File(2));
    assert_eq!(f.step_file(false), Some(1), "into the collapsed folder");
    f.reveal(1);
    assert!(f.collapsed.is_empty(), "which opens");
    // From a folder: its first file if it's open, past it if it's collapsed.
    f.cursor = Some(Cursor::Folder("a".into()));
    assert_eq!(f.step_file(true), Some(0));
    f.toggle_folder("a");
    assert_eq!(f.step_file(true), Some(2));
}

#[test]
fn expand_all_reads_the_folders_the_filter_shows() {
    let mut f = files(&["a/x.rs", "b/y.rs"]);
    f.toggle_folder("a");
    f.filter = "y".into();
    f.rebuild();
    assert!(f.all_expanded(None), "a is hidden: every folder shown is open");
    f.toggle_all();
    assert!(f.collapsed.contains("a") && f.collapsed.contains("b"));
    f.toggle_all();
    assert!(f.collapsed.contains("a") && !f.collapsed.contains("b"), "Expand all opens what's shown");
}

#[test]
fn next_changed_file_steps_on_from_a_file_hidden_in_a_folder() {
    let mut f = files(&["a/x.rs", "a/y.rs", "b/z.rs"]);
    f.cursor = Some(Cursor::File(0));
    f.toggle_folder("a");
    assert_eq!(f.jump_changed(true), Some(2), "past its folder");
    assert_eq!(f.jump_changed(false), Some(2), "wrapping around");
}

#[test]
fn a_revealed_folder_opens_with_the_folders_above_it_and_takes_the_cursor() {
    let mut f = files(&["a/b/c.rs", "a/b/d.rs", "z/y.rs", "z/w/x.rs"]);
    f.toggle_all();
    assert!(f.reveal_folder("z/w"));
    assert_eq!(f.cursor, Some(Cursor::Folder("z/w".into())));
    assert!(!f.collapsed.contains("z") && !f.collapsed.contains("z/w"));
    assert!(f.collapsed.contains("a/b"), "the others stay closed");
    // A folder whose only child is a folder shares its row.
    assert!(f.reveal_folder("a"));
    assert_eq!(f.cursor, Some(Cursor::Folder("a/b".into())));
    assert!(!f.reveal_folder("q"));
    assert!(!f.reveal_folder("z/y.rs"), "a file isn't one");
}

#[gpui::test]
fn a_pasted_folder_shows_every_file_as_a_tree_and_opens_there(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
    window
        .update(&mut cx, |v, _, cx| {
            v.prefs = serde_json::json!({ "fileListMode": "path" });
            let prefs = v.list_prefs();
            let tab = &mut v.tabs[0];
            let g = Rc::get_mut(tab.graph.as_mut().unwrap()).unwrap();
            let id = g.rows[0].id.to_string();
            g.rows[0].sha = g.rows[0].id.clone();
            g.head_sha = Some(id.clone());
            tab.selected = Some(0);
            let mut list = files(&["src/app/main.rs"]);
            list.commit = Some(id.clone());
            list.follow_prefs(prefs);
            tab.files = Some(list);
            v.reveal_pasted_folder("src/app", cx);
            assert!(v.tabs[0].all_files, "every file");
            assert_eq!(v.tabs[0].files.as_ref().unwrap().mode, ListMode::Tree, "as a tree");
            assert_eq!(v.prefs["fileListMode"].as_str(), Some("path"), "for the session only");
            assert!(v.tabs[0].pending_reveal.is_some(), "waiting for the tree");
            // The tree comes in.
            let f = v.tabs[0].files.as_mut().unwrap();
            f.tree = Some(["README", "src/app/main.rs", "src/app/view.rs", "src/lib.rs"].map(String::from).to_vec());
            f.rebuild();
            f.collapsed.insert("src".into());
            f.relist();
            v.take_reveal(v.tabs[0].id);
            let tab = &v.tabs[0];
            let f = tab.files.as_ref().unwrap();
            assert_eq!(f.cursor, Some(Cursor::Folder("src/app".into())));
            assert!(f.collapsed.is_empty());
            assert_eq!((tab.keys, tab.pending_reveal.is_none()), (KeyArea::Files, true));
            // Path picked again: Tree no longer holds.
            v.set_list_prefs(Some(ListMode::Path), None, cx);
            assert_eq!(v.tabs[0].files.as_ref().unwrap().mode, ListMode::Path);
        })
        .unwrap();
}

#[test]
fn the_filter_keeps_the_cursor_on_its_file() {
    let mut f = files(&["a", "b", "c"]);
    f.cursor = Some(Cursor::File(2));
    f.filter = "c".into();
    f.rebuild();
    assert_eq!(f.changes.len(), 1);
    assert_eq!(f.cursor, Some(Cursor::File(0)));
    f.filter = "a".into();
    f.rebuild();
    assert_eq!(f.cursor, None, "filtered out");
}

#[test]
fn the_changed_file_jumps_skip_the_unchanged_and_wrap() {
    let mut f = files(&["a", "c"]);
    f.commit = Some("c1".into());
    f.tree = Some(vec!["a".into(), "b".into(), "c".into()]);
    f.rebuild();
    f.cursor = Some(Cursor::File(0));
    assert_eq!(f.jump_changed(true), Some(2), "past b");
    f.cursor = Some(Cursor::File(2));
    assert_eq!(f.jump_changed(true), Some(0), "wrapping");
    assert_eq!(f.jump_changed(false), Some(0));
    f.cursor = None;
    assert_eq!(f.jump_changed(false), Some(2));
}

#[gpui::test]
fn view_all_shows_the_filter_row_and_typing_narrows_the_list(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
    window
        .update(&mut cx, |v, _, cx| {
            let tab = &mut v.tabs[0];
            tab.selected = Some(0);
            let mut list = files(&["src/a.rs"]);
            list.commit = Some("c1".into());
            tab.files = Some(list);
            v.toggle_all_files(cx);
            assert!(v.tabs[0].all_files);
            let list = v.tabs[0].files.as_mut().unwrap();
            list.tree = Some(vec!["README".into(), "src/a.rs".into(), "src/b.rs".into()]);
            list.rebuild();
            v.tabs[0].keys = KeyArea::Files;
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    window.update(&mut cx, |v, window, cx| window.focus(&v.tabs[0].file_filter.read(cx).focus.clone(), cx)).unwrap();
    cx.run_until_parked();
    window.read_with(&cx, |v, _| assert_eq!(v.tabs[0].files.as_ref().unwrap().changes.len(), 3)).unwrap();
    cx.simulate_input("b");
    cx.run_until_parked();
    window
        .read_with(&cx, |v, _| {
            let f = v.tabs[0].files.as_ref().unwrap();
            assert_eq!(f.filter, "b");
            assert_eq!(f.changes.iter().map(|c| c.path.as_ref()).collect::<Vec<_>>(), ["src/b.rs"]);
        })
        .unwrap();
    // Esc clears it first; empty, the app's Esc goes on.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    window
        .read_with(&cx, |v, _| {
            let f = v.tabs[0].files.as_ref().unwrap();
            assert_eq!(f.filter, "");
            assert_eq!(f.changes.len(), 3);
        })
        .unwrap();
    // Off: the filter and the tree go.
    window.update(&mut cx, |v, _, cx| v.toggle_all_files(cx)).unwrap();
    window.read_with(&cx, |v, _| assert_eq!(v.tabs[0].files.as_ref().unwrap().changes.len(), 1)).unwrap();
}

/// The ruler's slider is read when it renders and again when it paints; a scroll between them costs one frame more, not
/// one a frame.
#[gpui::test]
fn the_ruler_asks_for_no_more_frames_once_its_list_stops(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
    let paths: Vec<String> = (0..300).map(|i| format!("f{i:03}.rs")).collect();
    window
        .update(&mut cx, |v, _, cx| {
            let tab = &mut v.tabs[0];
            tab.selected = Some(0);
            let mut list = files(&["f000.rs"]);
            list.commit = Some("c1".into());
            tab.files = Some(list);
            v.toggle_all_files(cx);
            let list = v.tabs[0].files.as_mut().unwrap();
            list.tree = Some(paths.clone());
            list.rebuild();
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |v, _, cx| {
            let list = &v.tabs[0].files.as_ref().unwrap().list;
            list.0.borrow().base_handle.set_offset(point(px(0.), px(-900.)));
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    let frames: Vec<usize> = (0..4)
        .map(|_| {
            let n = cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
            n
        })
        .collect();
    assert_eq!(frames[2..], [0, 0], "{frames:?}");
}

#[gpui::test]
fn the_keyboard_moves_in_the_file_list_after_a_click_there(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
    window
        .update(&mut cx, |v, _, cx| {
            let tab = &mut v.tabs[0];
            tab.selected = Some(0);
            tab.files = Some(files(&["a/one", "a/two", "z"]));
            tab.keys = KeyArea::Files;
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    let open = |window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext| {
        window.read_with(cx, |v, _| v.tabs[0].diff.as_ref().map(|d| d.file.path.to_string())).unwrap()
    };
    cx.simulate_keystrokes("down");
    assert_eq!(open(&window, &mut cx).as_deref(), Some("a/one"));
    cx.simulate_keystrokes("down down");
    assert_eq!(open(&window, &mut cx).as_deref(), Some("z"));
    cx.simulate_keystrokes("home");
    assert_eq!(open(&window, &mut cx).as_deref(), Some("a/one"));
    cx.simulate_keystrokes("end");
    assert_eq!(open(&window, &mut cx).as_deref(), Some("z"));
    cx.simulate_keystrokes("enter");
    assert_eq!(open(&window, &mut cx), None, "enter on the open file closes it");
}

#[test]
fn a_commit_lists_every_parent_whole() {
    let c = commit_of(
        &serde_json::json!({ "id": "abcdef123", "parents": ["111111111", "222222222"], "author": { "name": "A" }, "committer": { "time": 0 } }),
        &serde_json::json!({ "summary": "s" }),
    );
    assert_eq!(c.parents, [SharedString::from("111111111"), SharedString::from("222222222")]);
    assert_eq!(c.id.as_ref(), "abcdef");
}

#[test]
fn a_co_author_keeps_its_email_for_its_avatar_and_tooltip() {
    let c = commit_of(
        &serde_json::json!({ "id": "abcdef123", "parents": [], "author": { "name": "A" }, "committer": { "time": 0 },
            "coAuthors": [{ "name": "Ada Example", "email": "ada@example.test" }, { "name": "Nobody", "email": "" }] }),
        &serde_json::json!({ "summary": "s" }),
    );
    let labels: Vec<String> = c.co_authors.iter().map(|(n, e)| person_label(n, e)).collect();
    assert_eq!(labels, ["Ada Example <ada@example.test>", "Nobody"]);
}

fn change(path: &str) -> FileChange {
    FileChange {
        path: path.to_string().into(),
        old_path: None,
        status: 'M',
        additions: Some(1),
        deletions: None,
        old: Value::Null,
        new: Value::Null,
        conflict: None,
        submodule: None,
        origin: Origin::Commit { id: "c".into() },
    }
}

fn shown(rows: &[ListRow]) -> Vec<(String, u8)> {
    rows.iter()
        .map(|r| match r {
            ListRow::Folder { name, depth, .. } => (format!("{name}/"), *depth),
            ListRow::File { name, depth, .. } => (name.to_string(), *depth),
        })
        .collect()
}

#[test]
fn the_tree_puts_folders_first_and_merges_a_folder_of_one_folder() {
    let files = [
        change("z.txt"),
        change("crates/app/caps/default.json"),
        change("crates/core/src/a.rs"),
        change("crates/core/b.rs"),
    ];
    let rows = list_rows(&files, ListMode::Tree, &HashSet::new());
    assert_eq!(
        shown(&rows),
        [
            ("crates/".to_string(), 0),
            ("app/caps/".to_string(), 1),
            ("default.json".to_string(), 2),
            ("core/".to_string(), 1),
            ("src/".to_string(), 2),
            ("a.rs".to_string(), 3),
            ("b.rs".to_string(), 2),
            ("z.txt".to_string(), 0),
        ]
    );
}

#[test]
fn a_tree_deeper_than_255_folders_stops_indenting() {
    let files: Vec<FileChange> = (0..300).map(|i| change(&format!("{}f", "d/".repeat(i)))).collect();
    let rows = list_rows(&files, ListMode::Tree, &HashSet::new());
    assert_eq!(shown(&rows).iter().map(|r| r.1).max(), Some(u8::MAX));
}

#[test]
fn a_collapsed_folder_hides_what_is_under_it() {
    let files = [change("a/b/c.txt"), change("d.txt")];
    let closed = HashSet::from(["a/b".to_string()]);
    assert_eq!(shown(&list_rows(&files, ListMode::Tree, &closed)), [("a/b/".to_string(), 0), ("d.txt".to_string(), 0)]);
    assert_eq!(all_folders(&files), closed);
}

#[test]
fn a_collapsed_folder_counts_its_changes_and_every_folder_totals_its_lines() {
    let mut added = change("src/new.rs");
    (added.status, added.additions, added.deletions) = ('A', Some(5), Some(0));
    let mut binary = change("src/deep/logo.png");
    binary.additions = None;
    let mut same = change("src/same.rs");
    same.status = UNCHANGED;
    let files = [change("src/a.rs"), binary, added, same];
    let folder = |rows: &[ListRow]| match &rows[0] {
        ListRow::Folder { counts, lines, .. } => (*counts, *lines),
        ListRow::File { .. } => panic!("a folder first"),
    };
    let open = list_rows(&files, ListMode::Tree, &HashSet::new());
    assert_eq!(folder(&open), (None, Some((6, 0))), "counts only while collapsed; the binary's lines don't count");
    let closed = list_rows(&files, ListMode::Tree, &HashSet::from(["src".to_string()]));
    assert_eq!(folder(&closed).0, Some([2, 1, 0, 0, 0]), "the unchanged one isn't a change");
}

#[test]
fn a_submodule_row_says_what_changed_in_it() {
    let list = |state: Value| {
        let f = serde_json::json!({ "path": "vendor/lib", "status": "M", "additions": null, "deletions": null, "old": {}, "new": {}, "submodule": true, "submoduleState": state });
        file_changes(&serde_json::json!({ "files": [f] }), &Origin::Commit { id: "c".into() })[0].submodule.clone()
    };
    assert_eq!(list(Value::Null).as_deref(), Some("submodule"));
    assert_eq!(
        list(serde_json::json!({ "newCommits": true, "modifiedContent": true })).as_deref(),
        Some("submodule: new commits")
    );
    assert_eq!(
        list(serde_json::json!({ "modifiedContent": true, "untrackedContent": true })).as_deref(),
        Some("submodule: modified content, untracked content")
    );
    assert_eq!(list(serde_json::json!({ "uninitialized": true })).as_deref(), Some("submodule: not initialised"));
}

#[test]
fn the_path_list_keeps_the_order_and_names_each_dir() {
    let rows = list_rows(&[change("b/x.rs"), change("a.rs")], ListMode::Path, &HashSet::new());
    assert_eq!(rows[0], ListRow::File { index: 0, name: "x.rs".into(), dir: "b".into(), depth: 0 });
    assert_eq!(rows[1], ListRow::File { index: 1, name: "a.rs".into(), dir: "".into(), depth: 0 });
}

#[test]
fn a_file_list_reads_the_camel_case_payload() {
    let list = file_changes(
        &serde_json::json!({"files": [{"path": "a", "oldPath": "b", "status": "R100", "additions": 2, "old": {"kind": "absent"}}]}),
        &Origin::Commit { id: "c".into() },
    );
    assert_eq!(
        (list[0].status, list[0].old_path.as_deref(), list[0].additions, list[0].deletions),
        ('R', Some("b"), Some(2), None)
    );
}

#[test]
fn each_status_has_its_glyph_and_colour() {
    assert_eq!(status_icon('A').0, "status-added");
    assert_eq!(status_icon('C').0, "status-added");
    assert_eq!(status_icon('T').0, "status-modified");
    assert_eq!(status_icon('U').0, "status-conflicted");
}

#[test]
fn a_rename_marks_what_changed_by_whole_words() {
    let (old, new) = super::rows::rename_highlight("src/Dspn_3uo.js", "src/DYuKwOSt.js");
    assert_eq!(old, ["src/", "Dspn_3uo", ".js"].map(String::from));
    assert_eq!(new, ["src/", "DYuKwOSt", ".js"].map(String::from));
    let (old, new) = super::rows::rename_highlight("a/x", "a/b/x");
    assert_eq!(old, ["a/", "", "x"].map(String::from), "a side can be empty");
    assert_eq!(new, ["a/", "b/", "x"].map(String::from));
    assert_eq!(super::rows::format_change("shots/a.png", "shots/a.webp").as_deref(), Some("PNG → WebP"));
    assert_eq!(super::rows::format_change("a.png", "b.PNG"), None);
    assert_eq!(super::rows::format_change("a.txt", "a.png"), None);
}

/// A window with the commit's `paths` in its list, the keyboard there, the cursor on `cursor`.
fn list_window(
    cx: &mut TestAppContext,
    list: Files,
) -> (WindowHandle<GitVolt>, VisualTestContext, tokio::runtime::Runtime) {
    let (window, mut cx, rt) = crate::app::tests::with_rows(cx, 1);
    window
        .update(&mut cx, |v, _, cx| {
            let tab = &mut v.tabs[0];
            tab.selected = Some(0);
            tab.files = Some(list);
            tab.keys = KeyArea::Files;
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    // Again: what's cut off is measured on the frame before.
    window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
    cx.run_until_parked();
    (window, cx, rt)
}

fn tip_text(cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|_, cx| crate::ui::Ui::get(cx).tips.text().map(|t| t.to_string()))
}

#[gpui::test]
fn a_renamed_row_tips_both_paths_and_a_folder_its_path_only_when_cut_off(cx: &mut TestAppContext) {
    let long = "a_folder_whose_name_is_far_too_long_for_the_panel_to_show_it_whole_at_four_hundred_px";
    let mut renamed = change("src/new.rs");
    renamed.old_path = Some("src/old.rs".into());
    let mut list = Files::new(vec![change(&format!("{long}/f")), change("short/g"), renamed], 0, 0);
    list.cursor = Some(Cursor::File(2));
    let (_window, mut cx, _rt) = list_window(cx, list);
    let at = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor(super::view::MENU_AT)).expect("the cursor's row is drawn");
    cx.simulate_mouse_move(at.origin + point(px(20.), px(-5.)), None, Modifiers::none());
    assert_eq!(tip_text(&mut cx).as_deref(), Some("filetip:src/old.rs\0src/new.rs\0"), "a card of both paths");
    let name = |cx: &mut VisualTestContext, key: &str| {
        cx.update(|_, cx| crate::ui::Ui::get(cx).anchor(&format!("file-list:name:{key}"))).expect("drawn").center()
    };
    let short = name(&mut cx, "short");
    cx.simulate_mouse_move(short, None, Modifiers::none());
    assert_eq!(tip_text(&mut cx), None, "a name that fits has none");
    let cut = name(&mut cx, long);
    cx.simulate_mouse_move(cut, None, Modifiers::none());
    assert_eq!(tip_text(&mut cx).as_deref(), Some(long));
}

#[gpui::test]
fn the_menu_key_opens_the_cursor_rows_menu(cx: &mut TestAppContext) {
    let mut list = files(&["a/one", "z"]);
    list.cursor = Some(Cursor::File(1));
    let (window, mut cx, _rt) = list_window(cx, list);
    cx.simulate_keystrokes("shift-f10");
    window.update(&mut cx, |_, _, cx| assert!(crate::ui::menu::is_target("file:z", cx))).unwrap();
    cx.simulate_keystrokes("escape");
    window
        .update(&mut cx, |v, _, cx| {
            v.with_files(cx, |f| f.cursor = Some(Cursor::Folder("a".into())));
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_keystrokes("menu");
    window.update(&mut cx, |_, _, cx| assert!(crate::ui::menu::is_target("folder:a", cx))).unwrap();
}

#[gpui::test]
fn view_all_keeps_the_list_until_the_tree_is_in_and_says_when_it_is_slow(cx: &mut TestAppContext) {
    let mut list = files(&["src/a.rs"]);
    list.commit = Some("c1".into());
    let (window, mut cx, _rt) = list_window(cx, list);
    window.update(&mut cx, |v, _, cx| v.toggle_all_files(cx)).unwrap();
    cx.run_until_parked();
    let slow =
        |cx: &mut VisualTestContext| window.read_with(cx, |v, _| v.tabs[0].files.as_ref().unwrap().tree_slow).unwrap();
    assert!(!slow(&mut cx));
    cx.executor().advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    assert!(slow(&mut cx), "the line, once it's taken 150 ms");
    window.update(&mut cx, |v, _, cx| v.toggle_all_files(cx)).unwrap();
    assert!(!slow(&mut cx), "off at once");
}

#[gpui::test]
fn a_file_slow_to_load_gets_the_headers_line_then_loading(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = list_window(cx, files(&["src/a.rs", "src/b.rs"]));
    window.update(&mut cx, |v, _, cx| v.open_file(0, cx)).unwrap();
    cx.run_until_parked();
    let slow = |cx: &mut VisualTestContext| window.read_with(cx, |v, _| v.tabs[0].diff.as_ref().unwrap().slow).unwrap();
    assert_eq!(slow(&mut cx), (false, false));
    cx.executor().advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    assert_eq!(slow(&mut cx), (true, false), "the line after 150 ms");
    cx.executor().advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();
    assert_eq!(slow(&mut cx), (true, true), "Loading… after 300 ms");
    // One that's in before then says nothing.
    window.update(&mut cx, |v, _, cx| v.open_file(1, cx)).unwrap();
    window.update(&mut cx, |v, _, cx| v.with_diff(cx, |d| d.notice = None)).unwrap();
    cx.executor().advance_clock(std::time::Duration::from_millis(400));
    cx.run_until_parked();
    assert_eq!(slow(&mut cx), (false, false));
}

fn with_status(path: &str, status: char) -> FileChange {
    FileChange { status, ..change(path) }
}

/// The fixture of `fileRuler.test.ts`: six changes among eleven files, narrowed by `query`.
fn ruler_files_matching(query: &str) -> Vec<FileChange> {
    let changed = [
        with_status("src/b.php", 'M'),
        with_status("src/c.php", 'T'),
        with_status("a.txt", 'A'),
        with_status("docs/new.txt", 'R'),
        with_status("docs/gone.txt", 'D'),
        with_status("lib/x.c", 'U'),
    ];
    let tree: Vec<String> = [
        "a.txt",
        "b.txt",
        "docs/gone.txt",
        "docs/new.txt",
        "docs/same.txt",
        "lib/x.c",
        "lib/y.c",
        "src/a.php",
        "src/b.php",
        "src/c.php",
        "z.txt",
    ]
    .map(str::to_string)
    .to_vec();
    listed_files(&changed, Some((&tree, "c1")), query, false)
}

fn ruler_files() -> Vec<FileChange> {
    ruler_files_matching("")
}

#[test]
fn the_ruler_marks_each_change_in_its_status_and_joins_neighbours() {
    use super::ruler::file_marks;
    let all = ruler_files();
    let rows = list_rows(&all, ListMode::Path, &HashSet::new());
    // a.txt b.txt docs/gone docs/new docs/same lib/x lib/y src/a src/b src/c z.txt; M and T both modified.
    assert_eq!(
        file_marks(&rows, &all, 0..all.len()),
        [(0, 1, 'A'), (2, 1, 'D'), (3, 1, 'R'), (5, 1, 'U'), (8, 2, 'M')]
    );
    // A filter: only the rows it leaves.
    // docs/gone.txt docs/new.txt docs/same.txt
    let some = ruler_files_matching("docs/");
    let rows = list_rows(&some, ListMode::Path, &HashSet::new());
    assert_eq!(file_marks(&rows, &some, 0..some.len()), [(0, 1, 'D'), (1, 1, 'R')]);
    let none = ruler_files_matching("same");
    assert!(file_marks(&list_rows(&none, ListMode::Path, &HashSet::new()), &none, 0..none.len()).is_empty());
}

#[test]
fn a_collapsed_folder_is_one_mark_mixed_is_modified_unless_conflicted() {
    use super::ruler::file_marks;
    let all = ruler_files();
    let collapsed: HashSet<String> = ["src", "lib"].map(str::to_string).into();
    let rows = list_rows(&all, ListMode::Tree, &collapsed);
    let at = |name: &str| {
        rows.iter()
            .position(|r| match r {
                ListRow::Folder { name: n, .. } | ListRow::File { name: n, .. } => n.as_ref() == name,
            })
            .unwrap()
    };
    let marks = file_marks(&rows, &all, 0..all.len());
    assert!(marks.contains(&(at("src"), 1, 'M')));
    assert!(marks.contains(&(at("lib"), 1, 'U')));
    assert!(marks.contains(&(at("gone.txt"), 1, 'D')), "an expanded folder leaves it to its rows");
    assert!(!marks.iter().any(|m| m.0 == at("docs")));
    let rows = list_rows(&all, ListMode::Tree, &["docs".to_string()].into());
    let docs = rows.iter().position(|r| matches!(r, ListRow::Folder { name, .. } if name.as_ref() == "docs")).unwrap();
    assert!(file_marks(&rows, &all, 0..all.len()).contains(&(docs, 1, 'M')), "deleted and renamed: modified");
    // A WIP section's folders go by its own files only: lib/y.c alone, not lib/x.c before it.
    let rows = list_rows_in(&all[6..7], ListMode::Tree, &collapsed, "", 6);
    assert!(file_marks(&rows, &all, 6..7).is_empty());
    let rows = list_rows_in(&all[5..7], ListMode::Tree, &collapsed, "", 5);
    assert_eq!(file_marks(&rows, &all, 5..7), [(0, 1, 'U')]);
}

#[test]
fn the_ruler_scales_its_marks_to_the_strip_and_is_worked_out_once_per_rows() {
    use super::ruler::{cached_pieces, strip_marks};
    let all = Rc::new(ruler_files());
    let rows = Rc::new(list_rows(&all, ListMode::Path, &HashSet::new()));
    // 11 rows of 10 px on a 55 px strip: half. Conflicted is drawn last.
    let marks = strip_marks(&rows, &all, 0..all.len(), 55., 10.);
    assert_eq!(
        marks.iter().map(|m| (m.1, m.2)).collect::<Vec<_>>(),
        [(40., 10.), (15., 5.), (0., 5.), (10., 5.), (25., 5.)]
    );
    assert_eq!(marks.last().unwrap().3, status_icon('U').1);
    // A list shorter than the strip: the rows where they are.
    assert_eq!(strip_marks(&rows, &all, 0..all.len(), 500., 10.)[0].1, 80.);
    let cache = super::FilesRuler::default();
    let first = cached_pieces(&cache, &rows, &all, 0..all.len(), 300.);
    assert!(!first.is_empty());
    assert!(Rc::ptr_eq(&first, &cached_pieces(&cache, &rows, &all, 0..all.len(), 300.)), "a scroll or a frame: kept");
    let relisted = Rc::new((*rows).clone());
    assert!(!Rc::ptr_eq(&first, &cached_pieces(&cache, &relisted, &all, 0..all.len(), 300.)), "new rows: again");
    let again = cached_pieces(&cache, &relisted, &all, 0..all.len(), 300.);
    assert!(!Rc::ptr_eq(&again, &cached_pieces(&cache, &relisted, &all, 0..all.len(), 200.)), "a new height: again");
}

#[test]
fn ordinals_read_as_the_webs() {
    let got: Vec<String> = [1, 2, 3, 4, 11, 12, 13, 21, 22, 101, 111].into_iter().map(view::ordinal).collect();
    assert_eq!(got, ["1st", "2nd", "3rd", "4th", "11th", "12th", "13th", "21st", "22nd", "101st", "111th"]);
}

#[gpui::test]
fn a_merge_diffs_against_the_parent_picked_until_another_commit_is_selected(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 2);
    let merge = serde_json::json!({ "id": "m1", "parents": ["p1", "p2"], "author": { "name": "A" }, "committer": { "time": 0 } });
    window
        .update(&mut cx, |v, _, cx| {
            let tab = &mut v.tabs[0];
            tab.selected = Some(0);
            tab.commit = Some(commit_of(&merge, &serde_json::json!({ "summary": "Merge" })));
            let mut list = files(&["a.txt"]);
            list.commit = Some("m1".into());
            tab.files = Some(list);
            tab.keys = KeyArea::Files;
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    window
        .update(&mut cx, |v, _, cx| {
            assert!(v.tabs[0].diff.is_some());
            assert_eq!(v.tabs[0].merge_shown_id(1).as_deref(), Some("m1"), "the picker shows");
            assert_eq!(v.tabs[0].old_commit_of("m1").as_deref(), Some("p1"));
            v.pick_parent(1, cx);
            let tab = &v.tabs[0];
            assert!(tab.diff.is_none(), "the open file closes at once");
            assert_eq!(
                (tab.parent, tab.files.as_ref().unwrap().parent),
                (1, 0),
                "the list shown stays until the new one"
            );
            v.show_commit_files(1, &serde_json::json!({ "files": [], "added": 0, "deleted": 0 }), "m1".into(), 1, cx);
            assert_eq!(v.tabs[0].files.as_ref().unwrap().parent, 1);
            assert_eq!(v.tabs[0].old_commit_of("m1").as_deref(), Some("p2"), "its old side is the 2nd parent's");
            assert_eq!(v.tabs[0].old_commit_of("other").as_deref(), None, "another commit goes by its own first");
            v.pick_parent(2, cx);
            assert_eq!(v.tabs[0].parent, 1, "there's no 3rd parent");
            v.select(1, cx);
            assert_eq!(v.tabs[0].parent, 0, "a new selection starts at the 1st parent");
        })
        .unwrap();
    let single =
        serde_json::json!({ "id": "c1", "parents": ["p1"], "author": { "name": "A" }, "committer": { "time": 0 } });
    window
        .update(&mut cx, |v, _, _| {
            let tab = &mut v.tabs[0];
            tab.commit = Some(commit_of(&single, &serde_json::json!({ "summary": "One" })));
            let mut list = files(&["a.txt"]);
            list.commit = Some("c1".into());
            tab.files = Some(list);
            assert_eq!(tab.merge_shown_id(0), None, "one parent: no picker");
        })
        .unwrap();
}

#[gpui::test]
fn another_row_closes_the_open_file_and_the_same_row_keeps_it(cx: &mut TestAppContext) {
    use crate::diff::view::DiffState;
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 3);
    window
        .update(&mut cx, |v, _, cx| {
            v.select(0, cx);
            v.tabs[0].diff = Some(DiffState::new(change("a.txt")));
            v.select(0, cx);
            assert!(v.tabs[0].diff.is_some(), "the same row: it stays");
            v.select(1, cx);
            assert!(v.tabs[0].diff.is_none(), "another row: it closes (`showCommit`)");
        })
        .unwrap();
}

#[gpui::test]
fn path_tree_and_the_sort_are_the_apps_and_the_next_list_starts_so(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
    window
        .update(&mut cx, |v, _, cx| {
            v.tabs[0].files = Some(files(&["b/x", "a"]));
            v.set_list_prefs(Some(ListMode::Path), Some(true), cx);
            assert_eq!(
                (v.prefs["fileListMode"].as_str(), v.prefs["fileListSort"].as_str()),
                (Some("path"), Some("status"))
            );
            let shown = v.tabs[0].files.as_ref().unwrap();
            assert_eq!((shown.mode, shown.by_status), (ListMode::Path, true));
            let mut next = files(&["c"]);
            next.follow_prefs(v.list_prefs());
            assert_eq!((next.mode, next.by_status), (ListMode::Path, true));
        })
        .unwrap();
}

/// `carryToCommit`: the WIP's open file, kept while the commit that took the WIP row's place lists its files, then the
/// same file there, by either path of a rename, in the same view and place; one the commit doesn't change closes.
#[gpui::test]
fn the_wips_open_file_moves_into_the_commit_that_took_its_place(cx: &mut TestAppContext) {
    use crate::diff::view::{DiffState, ViewKind};
    let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 2);
    let wip = |path: &str| {
        let mut f = change(path);
        f.origin = Origin::Wip { worktree: "/fixture".into(), staged: true };
        f
    };
    window
        .update(&mut cx, |v, _, cx| {
            let id = v.tabs[0].graph.as_ref().unwrap().rows[1].id.to_string();
            v.select(1, cx);
            let mut open = DiffState::new(wip("old.rs"));
            open.view = ViewKind::File;
            open.scroll = 120.;
            let mut renamed = change("new.rs");
            renamed.old_path = Some("old.rs".into());
            renamed.origin = Origin::Commit { id: id.clone() };
            let mut list = Files::new(vec![change("other.rs"), renamed], 0, 0);
            list.commit = Some(id.clone());
            let tab = &mut v.tabs[0];
            tab.files = Some(list);
            tab.diff = Some(open);
            tab.carry = Some(id.clone());
            v.settle_carry(1, &id, cx);
            let tab = &v.tabs[0];
            let d = tab.diff.as_ref().expect("still open");
            assert_eq!((d.file.path.as_ref(), &d.file.origin), ("new.rs", &Origin::Commit { id: id.clone() }));
            assert_eq!((d.view, d.scroll), (ViewKind::File, 120.), "same view, same place");
            assert!(tab.carry.is_none());

            let tab = &mut v.tabs[0];
            tab.diff = Some(DiffState::new(wip("gone.rs")));
            tab.carry = Some(id.clone());
            v.settle_carry(1, &id, cx);
            assert!(v.tabs[0].diff.is_none(), "not in the commit: it closes");
        })
        .unwrap();
}

#[gpui::test]
fn folders_opened_or_closed_by_hand_stay_so_in_the_next_list(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
    window
        .update(&mut cx, |v, _, cx| {
            v.tabs[0].files = Some(files(&["a/x", "b/y", "c/z"]));
            v.with_files(cx, |f| f.toggle_folder("a"));
            v.with_files(cx, |f| f.toggle_folder("b"));
            v.with_files(cx, |f| f.toggle_folder("b"));
            // The next commit's: `b` and `c` start collapsed (a file colour's), `b` was opened by hand.
            let mut next = files(&["a/q", "b/r", "c/s"]);
            next.collapsed.extend(["b".to_string(), "c".to_string()]);
            next.recall_folders(v.folder_memory.get(&v.tabs[0].repo_path));
            let mut closed: Vec<&str> = next.collapsed.iter().map(String::as_str).collect();
            closed.sort();
            assert_eq!(closed, ["a", "c"]);
        })
        .unwrap();
}

#[gpui::test]
fn page_down_from_a_folder_row_goes_a_page_from_it(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
    let paths: Vec<String> =
        (0..60).map(|i| format!("a/f{i:02}")).chain((0..60).map(|i| format!("b/g{i:02}"))).collect();
    window
        .update(&mut cx, |v, _, cx| {
            let tab = &mut v.tabs[0];
            tab.selected = Some(0);
            let mut list = files(&paths.iter().map(String::as_str).collect::<Vec<_>>());
            list.cursor = Some(Cursor::Folder("b".into()));
            tab.files = Some(list);
            tab.keys = KeyArea::Files;
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_keystrokes("pagedown");
    let open = window.read_with(&cx, |v, _| v.tabs[0].diff.as_ref().map(|d| d.file.path.to_string())).unwrap();
    assert!(open.as_deref().is_some_and(|p| p.starts_with("b/g")), "{open:?}");
}

#[test]
fn the_details_panel_leaves_the_centre_its_room() {
    assert_eq!(details_max(1358.), DETAILS_MAX);
    assert_eq!(details_max(800.), 480.);
    assert_eq!(details_max(500.), DETAILS_MIN);
}

#[test]
fn reword_keeps_off_what_origins_default_branch_has_first() {
    use crate::model::{Chip, GraphView, RowView};
    let row = |id: &str, parent: &str, chips: Vec<Chip>| RowView {
        id: id.to_string().into(),
        kind: gitvolt_graph::NodeKind::Commit,
        parents: [parent].iter().filter(|p| !p.is_empty()).map(|p| p.to_string()).collect(),
        chips,
        ..crate::app::tests::row(0)
    };
    let local = |name: &str, remote: Option<&str>| Chip {
        name: name.to_string().into(),
        local: true,
        remotes: remote.map(|r| ("origin".to_string(), r.to_string())).into_iter().collect(),
        ..Default::default()
    };
    let rows = vec![
        row("c", "b", vec![local("topic", None)]),
        row("b", "a", vec![local("develop", Some("refs/remotes/origin/develop"))]),
        row("a", "m", Vec::new()),
        row("m", "", vec![local("main", None)]),
    ];
    let by_sha = rows.iter().enumerate().map(|(i, r)| (r.id.to_string(), i)).collect();
    let g = GraphView {
        reword: Default::default(),
        rows,
        max_lanes: 1,
        head_row: Some(0),
        head_branch: "topic".into(),
        truncated: false,
        by_sha,
        head_sha: Some("c".into()),
        worktrees: Vec::new(),
        in_progress: Default::default(),
        membership: Vec::new(),
        pinned_refs: Vec::new(),
        open_worktree: None,
        view: None,
        fork: None,
    };
    assert!(super::commit::rewordable_older(&g, None, "b"), "main's the trunk: b is the branch's");
    assert!(
        !super::commit::rewordable_older(&g, Some("refs/remotes/origin/develop"), "b"),
        "develop's: b is the trunk's"
    );
    assert!(
        super::commit::rewordable_older(&g, Some("refs/remotes/origin/gone"), "b"),
        "a default not loaded: main again"
    );
    // HEAD's upstream has b but not c: rewording b needs a force push, and the note names it (`rewordable.ts`'s
    // `pushed`).
    let pushed = |up: Option<&str>, id: &str| super::commit::pushed_on(&g, up, id);
    assert_eq!(pushed(Some("refs/remotes/origin/develop"), "a").as_deref(), Some("origin/develop"));
    assert_eq!(pushed(Some("refs/remotes/origin/develop"), "c"), None);
    assert_eq!(pushed(Some("refs/remotes/origin/gone"), "a"), None);
    assert_eq!(pushed(None, "a"), None);
    // Selecting b reads c and a ahead whole, and m's people and signature.
    let near = super::commit::near_ids(&g, "b");
    assert_eq!(near, (vec!["c".to_string(), "a".to_string()], vec!["m".to_string()]));
}

#[test]
fn a_splits_keys_step_go_to_the_bounds_and_enter_resets() {
    let key = |k: &'static str, now: f32| split_key(now, (0.2, 0.7), 0.05, 0.5, &Keystroke::parse(k).unwrap());
    let near = |got: Option<f32>, want: f32| got.is_some_and(|g| (g - want).abs() < 1e-5);
    assert!(near(key("down", 0.4), 0.45));
    assert!(near(key("up", 0.4), 0.35));
    assert!(near(key("down", 0.69), 0.7), "within the bounds");
    assert!(near(key("home", 0.4), 0.2));
    assert!(near(key("end", 0.4), 0.7));
    assert!(near(key("enter", 0.3), 0.5));
    assert_eq!(key("ctrl-down", 0.4), None, "a chord isn't the split's");
    assert_eq!(key("left", 0.4), None);
}

#[gpui::test]
fn tab_moves_on_from_a_panel_edge_and_shift_tab_comes_back(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 2);
    let one =
        serde_json::json!({ "id": "c1", "parents": ["p1"], "author": { "name": "A" }, "committer": { "time": 0 } });
    window
        .update(&mut cx, |v, _, cx| {
            let tab = &mut v.tabs[0];
            tab.selected = Some(0);
            tab.commit = Some(commit_of(&one, &serde_json::json!({ "summary": "One" })));
            let mut list = files(&["a.txt"]);
            list.commit = Some("c1".into());
            tab.files = Some(list);
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    window.update(&mut cx, |v, window, cx| window.focus(&v.edge_focus[3], cx)).unwrap();
    cx.run_until_parked();
    // On the split between the message and the files: whether it, the window's own focus, or anything has the keyboard.
    let focus = |cx: &mut VisualTestContext| {
        window
            .update(cx, |v, window, cx| {
                (v.edge_focus[3].is_focused(window), v.focus.is_focused(window), window.focused(cx).is_some())
            })
            .unwrap()
    };
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    assert_eq!(focus(&mut cx), (false, false, true), "on to the next stop, as a browser's Tab");
    cx.simulate_keystrokes("shift-tab");
    cx.run_until_parked();
    assert_eq!(focus(&mut cx), (true, false, true), "back to the split");
    cx.simulate_keystrokes("shift-tab");
    cx.run_until_parked();
    assert_eq!(focus(&mut cx), (false, false, true), "and on back from it");
}

/// HEAD's branch `topic`, one commit over the next, HEAD the first.
fn chain(ids: &[&str]) -> crate::model::GraphView {
    use crate::model::{GraphView, RowView};
    let rows: Vec<RowView> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| RowView {
            id: id.to_string().into(),
            kind: gitvolt_graph::NodeKind::Commit,
            parents: ids.get(i + 1).map(|p| p.to_string()).into_iter().collect(),
            ..crate::app::tests::row(0)
        })
        .collect();
    let by_sha = rows.iter().enumerate().map(|(i, r)| (r.id.to_string(), i)).collect();
    GraphView {
        reword: Default::default(),
        rows,
        max_lanes: 1,
        head_row: Some(0),
        head_branch: "topic".into(),
        truncated: false,
        by_sha,
        head_sha: ids.first().map(|h| h.to_string()),
        worktrees: Vec::new(),
        in_progress: Default::default(),
        membership: Vec::new(),
        pinned_refs: Vec::new(),
        open_worktree: None,
        view: None,
        fork: None,
    }
}

/// A tab on `topic` with HEAD at `c` over `b` and `a`, in worktree `/w`, the commit `id` selected and shown.
fn reword_window(
    cx: &mut TestAppContext,
    id: &str,
) -> (WindowHandle<GitVolt>, VisualTestContext, tokio::runtime::Runtime) {
    let (window, mut cx, rt) = crate::app::tests::with_rows(cx, 0);
    let g = chain(&["c", "b", "a"]);
    let at = g.by_sha[id];
    let details = serde_json::json!({ "id": id, "parents": [], "author": { "name": "A" }, "committer": { "time": 0 } });
    window
        .update(&mut cx, |v, _, cx| {
            let tab = &mut v.tabs[0];
            tab.worktree = "/w".into();
            tab.graph = Some(Rc::new(g));
            tab.selected = Some(at);
            tab.commit = Some(commit_of(&details, &serde_json::json!({ "summary": format!("Old {id}") })));
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    (window, cx, rt)
}

fn click_anchor(cx: &mut VisualTestContext, key: &str) {
    let at = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor(key)).unwrap_or_else(|| panic!("{key} is drawn"));
    cx.simulate_click(at.center(), Modifiers::none());
    cx.run_until_parked();
}

/// Save sends the edit for the tab's worktree: the selected row is the commit, not the WIP row, so it once sent nothing.
#[gpui::test]
fn heads_message_saves_from_the_button_and_its_failure_shows(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = reword_window(cx, "c");
    click_anchor(&mut cx, "message-edit");
    window
        .update(&mut cx, |v, _, cx| {
            let e = v.tabs[0].message_edit.as_ref().expect("the editor opens");
            e.summary.update(cx, |i, cx| i.set_text("Reworded", cx));
            e.body.update(cx, |i, cx| i.set_text("Line one\nLine two", cx));
        })
        .unwrap();
    cx.run_until_parked();
    click_anchor(&mut cx, "message-save");
    let sent = window.read_with(&cx, |v, _| v.sent.borrow().clone()).unwrap();
    let edit = sent.iter().find(|b| b["method"] == "editHeadMessage").expect("Save sends the edit");
    assert_eq!(edit["params"]["worktree"], "/w");
    assert_eq!(edit["params"]["message"], "Reworded\n\nLine one\nLine two");
    assert_eq!(edit["params"]["expect"]["head"], "c");
    use gitvolt_core::error::{ErrorDetail, GbError, GbErrorKind};
    let hook = GbError {
        kind: GbErrorKind::HookFailed,
        message: "commit-msg hook failed".into(),
        command_id: None,
        stderr: None,
        detail: Some(ErrorDetail::Hook { hook: "commit-msg".into() }),
    };
    window.update(&mut cx, |v, _, cx| v.answer_write(Err(hook), cx)).unwrap();
    cx.run_until_parked();
    let toast = cx.update(|_, cx| crate::ui::toast::current(cx)).map(|t| t.0.to_string());
    assert!(toast.is_some_and(|t| t.contains("commit-msg")), "the failure shows");
    window
        .read_with(&cx, |v, cx| {
            let e = v.tabs[0].message_edit.as_ref().expect("the edit stays open to retry");
            assert_eq!(e.summary.read(cx).text(), "Reworded");
        })
        .unwrap();
}

/// An older commit's, unchanged, from Ctrl+Enter: a reword through the tab's worktree, expecting HEAD where it is.
#[gpui::test]
fn an_older_commits_message_saves_from_ctrl_enter(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = reword_window(cx, "b");
    click_anchor(&mut cx, "message-edit");
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    let sent = window.read_with(&cx, |v, _| v.sent.borrow().clone()).unwrap();
    let reword = sent.iter().find(|b| b["method"] == "rewordCommit").expect("Ctrl+Enter sends the reword");
    assert_eq!(reword["params"]["worktree"], "/w");
    assert_eq!(reword["params"]["oid"], "b");
    assert_eq!(reword["params"]["message"], "Old b");
    assert_eq!(reword["params"]["expect"]["head"], "c");
}

/// An older commit below stacked branches: Rebase's checkbox once the plan at its parent says which (web:
/// HeadMessageEditor.test.tsx), ticked by default; unticked, the reword leaves them where they are.
#[gpui::test]
fn an_older_commits_reword_can_leave_the_stacked_branches_where_they_are(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = reword_window(cx, "b");
    click_anchor(&mut cx, "message-edit");
    assert!(cx.update(|_, cx| crate::ui::Ui::get(cx).anchor("message-stacked")).is_none(), "not before the plan");
    let plan = serde_json::json!({ "chips": [{ "branch": "lower", "at": "b", "locked": null }, { "branch": "away", "at": "b", "locked": "checked out in /x" }], "updateRefsDefault": true });
    window
        .update(&mut cx, |v, _, cx| {
            let repo = v.tabs[0].id;
            v.message_edit_planned(repo, "b", &plan, cx);
            let e = v.tabs[0].message_edit.as_ref().unwrap();
            assert_eq!(e.stacked, Some((vec!["lower".to_string()], true)), "the locked one isn't listed");
        })
        .unwrap();
    cx.run_until_parked();
    click_anchor(&mut cx, "message-stacked");
    click_anchor(&mut cx, "message-save");
    let sent = window.read_with(&cx, |v, _| v.sent.borrow().clone()).unwrap();
    let reword = sent.iter().find(|b| b["method"] == "rewordCommit").expect("sent");
    assert_eq!(reword["params"]["updateRefs"], false);
}

/// The graph read after an edit, landing: the old commit's gone (the selection with it, as a read drops it) and the
/// rewritten one is in. The test's core has no repository, so the read the edit sends fails; what follows a read that
/// lands still runs, on this graph.
fn graph_lands(v: &mut GitVolt, ids: &[&str], cx: &mut Context<GitVolt>) {
    let tab = &mut v.tabs[0];
    tab.graph = Some(Rc::new(chain(ids)));
    tab.selected = None;
    cx.notify();
}

/// Edits commit `id`'s message from Save, the write answering `outcome` and the graph `after` landing, in that order
/// or (`graph_first`) the other; then the selected commit and the toast.
fn edit_and_land(
    cx: &mut TestAppContext,
    id: &str,
    outcome: Value,
    after: &[&str],
    graph_first: bool,
) -> (Option<String>, Option<String>) {
    let (window, mut cx, _rt) = reword_window(cx, id);
    click_anchor(&mut cx, "message-edit");
    window
        .update(&mut cx, |v, _, cx| {
            let e = v.tabs[0].message_edit.as_ref().expect("the editor opens");
            e.summary.update(cx, |i, cx| i.set_text("Reworded", cx));
        })
        .unwrap();
    cx.run_until_parked();
    click_anchor(&mut cx, "message-save");
    if graph_first {
        window.update(&mut cx, |v, _, cx| graph_lands(v, after, cx)).unwrap();
        cx.run_until_parked();
    }
    window
        .update(&mut cx, |v, _, cx| {
            v.answer_write(Ok(serde_json::json!({ "outcome": outcome })), cx);
            if !graph_first {
                graph_lands(v, after, cx);
            }
        })
        .unwrap();
    cx.run_until_parked();
    let selected = window
        .read_with(&cx, |v, _| {
            let tab = &v.tabs[0];
            assert!(tab.message_edit.is_none(), "the editor closes");
            tab.selected.and_then(|i| tab.graph.as_ref()?.rows.get(i)).map(|r| r.id.to_string())
        })
        .unwrap();
    let toast = cx.update(|_, cx| crate::ui::toast::message(cx)).map(|t| t.to_string());
    (selected, toast)
}

/// HEAD's message saved: the new HEAD is selected once the graph holds it, and nothing says it isn't loaded. It once
/// went to the new id at once, on the graph from before the edit (fails without the fix).
#[gpui::test]
fn an_edited_heads_new_commit_is_selected_once_the_graph_has_it(cx: &mut TestAppContext) {
    let (selected, toast) = edit_and_land(cx, "c", serde_json::json!({ "oid": "c2" }), &["c2", "b", "a"], false);
    assert_eq!(selected.as_deref(), Some("c2"));
    assert_eq!(toast, None, "no \"Not in the loaded history\"");
}

/// The graph that holds it landing before the write's answer: the same.
#[gpui::test]
fn an_edited_heads_new_commit_is_selected_when_the_graph_came_first(cx: &mut TestAppContext) {
    let (selected, toast) = edit_and_land(cx, "c", serde_json::json!({ "oid": "c2" }), &["c2", "b", "a"], true);
    assert_eq!(selected.as_deref(), Some("c2"));
    assert_eq!(toast, None);
}

/// An older commit reworded: its rewritten commit, the same way (fails without the fix).
#[gpui::test]
fn a_reworded_older_commit_is_selected_once_the_graph_has_it(cx: &mut TestAppContext) {
    let done = serde_json::json!({ "status": "done", "rewritten": "b2" });
    let (selected, toast) = edit_and_land(cx, "b", done, &["c2", "b2", "a"], false);
    assert_eq!(selected.as_deref(), Some("b2"));
    assert_eq!(toast, None);
}

/// A commit that genuinely isn't loaded still says so.
#[gpui::test]
fn going_to_a_commit_not_loaded_still_says_so(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = reword_window(cx, "c");
    window.update(&mut cx, |v, _, cx| v.go_to_sha("f00d", cx)).unwrap();
    cx.run_until_parked();
    let toast = cx.update(|_, cx| crate::ui::toast::message(cx)).map(|t| t.to_string());
    assert_eq!(toast.as_deref(), Some("Not in the loaded history"));
}

/// With no stacked branch to move: no checkbox, and the request leaves `updateRefs` out.
#[test]
fn a_plan_with_no_free_chip_has_no_stacked_checkbox() {
    assert_eq!(super::commit::plan_stacked(&serde_json::json!({ "chips": [], "updateRefsDefault": true })), None);
    let locked = serde_json::json!({ "chips": [{ "branch": "away", "at": "b", "locked": "checked out in /x" }] });
    assert_eq!(super::commit::plan_stacked(&locked), None);
    let off =
        serde_json::json!({ "chips": [{ "branch": "lower", "at": "b", "locked": null }], "updateRefsDefault": false });
    assert_eq!(super::commit::plan_stacked(&off), Some((vec!["lower".to_string()], false)));
}

use super::*;
use crate::app::tests::with_rows;
use crate::details::ListMode;
use crate::diff::view::DiffState;
use crate::model::{GraphView, RowView};
use crate::ui::arm::Origin as ArmOrigin;
use gitvolt_graph::NodeKind;
use gpui::*;
use serde_json::Value;
use serde_json::json;
use std::prelude::v1::test;
use std::rc::Rc;

fn payload(files: &[(&str, &str)]) -> Value {
    let list: Vec<Value> = files.iter().map(|(p, s)| json!({ "path": p, "status": s, "additions": 1, "deletions": 0, "old": {"kind": "absent"}, "new": {"kind": "worktree", "worktree": "/w"} })).collect();
    json!({ "files": list, "added": files.len(), "deleted": 0 })
}

fn wip_row() -> RowView {
    RowView {
        id: "wip".into(),
        kind: NodeKind::Wip,
        lane: 0,
        color: 0,
        segments: Vec::new(),
        summary: SharedString::default(),
        author: SharedString::default(),
        date: SharedString::default(),
        time: 0,
        author_time: 0,
        sha: SharedString::default(),
        initials: SharedString::default(),
        avatar: 0,
        chips: Vec::new(),
        worktree: Some("/w".into()),
        email: String::new(),
        parents: vec!["abc".into()],
        stash_branch: None,
        mr_refs: Vec::new(),
        body: SharedString::default(),
        wip: Some(Default::default()),
        collapsed: None,
        fold: None,
        ghosts: Vec::new(),
    }
}

/// A window with the WIP row selected and its lists in.
fn wip_window(
    cx: &mut TestAppContext,
    unstaged: &[(&str, &str)],
    staged: &[(&str, &str)],
) -> (WindowHandle<GitVolt>, VisualTestContext, tokio::runtime::Runtime) {
    let (window, mut cx, rt) = with_rows(cx, 0);
    let (u, s) = (payload(unstaged), payload(staged));
    window
        .update(&mut cx, |v, _, cx| {
            let by_sha = std::collections::HashMap::new();
            v.tabs[0].worktree = "/w".into();
            v.tabs[0].graph = Some(Rc::new(GraphView {
                reword: Default::default(),
                rows: vec![wip_row()],
                max_lanes: 1,
                head_row: None,
                head_branch: "main".into(),
                truncated: false,
                by_sha,
                head_sha: Some("abc".into()),
                worktrees: Vec::new(),
                in_progress: Default::default(),
                membership: Vec::new(),
                pinned_refs: Vec::new(),
                open_worktree: None,
                view: None,
                fork: None,
            }));
            v.tabs[0].selected = Some(0);
            v.put_wip(1, "/w".into(), &u, &s, cx);
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    (window, cx, rt)
}

fn sent(window: &WindowHandle<GitVolt>, cx: &VisualTestContext) -> Vec<Value> {
    window.read_with(cx, |v, _| v.sent.borrow().clone()).unwrap()
}

#[gpui::test]
fn the_activity_log_opens_with_its_entries_and_commands(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = wip_window(cx, &[("a.txt", "M")], &[]);
    window
        .update(&mut cx, |v, window, cx| {
            std::rc::Rc::make_mut(&mut v.ops.activity).push(crate::ops::ActivityEntry {
                op: 1,
                at_ms: 0,
                kind: gitvolt_core::events::OpKind::Fetch,
                label: "fetch origin".into(),
                background: false,
                duration_ms: 10,
                outcome: gitvolt_core::events::OpOutcome::Failed,
                message: Some("no route".into()),
                command: None,
                output: Vec::new(),
                remote: Vec::new(),
            });
            v.activity.commands = vec![json!({ "id": 1, "args": ["fetch"], "ok": false, "stderr": "no route" })];
            v.open_activity(None, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |v, _, cx| {
            assert_eq!(v.activity_shown.borrow().ops.activity.len(), 1, "it drew from what it was given");
            v.activity.commands_view = true;
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    window.read_with(&cx, |v, _| assert!(v.activity_shown.borrow().activity.commands_view)).unwrap();
}

#[gpui::test]
fn stage_all_sends_the_core_its_request_and_the_answer_moves_the_lists(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = wip_window(cx, &[("a.txt", "M"), ("b.txt", "A")], &[]);
    window.update(&mut cx, |v, window, cx| crate::commands::invoke("stage.all", v, window, cx)).unwrap();
    assert_eq!(sent(&window, &cx)[0], json!({ "method": "stageAll", "params": { "repo": 1, "worktree": "/w" } }));
    // The commit button holds off until it's answered.
    window
        .read_with(&cx, |v, cx| assert_eq!(commit_view_of(&v.tabs[0], cx).reason.as_deref(), Some(STAGING_BUSY)))
        .unwrap();
    let answer = json!({ "outcome": null, "journal": { "undo": null, "redo": null, "undoBlocked": null, "redoBlocked": null, "banners": [], "paused": null }, "staging": { "undo": "stage all", "redo": null, "off": null }, "wip": { "worktree": "/w", "unstaged": payload(&[]), "staged": payload(&[("a.txt", "M"), ("b.txt", "A")]), "version": "1" } });
    window.update(&mut cx, |v, _, cx| v.answer_write(Ok(answer), cx)).unwrap();
    window
        .read_with(&cx, |v, _| {
            let f = v.tabs[0].files.as_ref().unwrap();
            assert_eq!(f.counts(), (2, 0, 0));
            assert_eq!(v.ops.staging(1, "/w").unwrap().undo.as_deref(), Some("stage all"));
            assert_eq!(v.tabs[0].wip.staging, 0);
        })
        .unwrap();
}

#[gpui::test]
fn a_click_on_a_rows_stage_button_stages_that_file(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = wip_window(cx, &[("a.txt", "M")], &[]);
    window.update(&mut cx, |v, _, cx| v.set_list_prefs(Some(ListMode::Path), None, cx)).unwrap();
    cx.run_until_parked();
    // The first row of the Unstaged list, its Stage File at the panel's right edge. The panel's top:
    // bars 108 + header 37 + the view bar ~36 + the head 26 + the tool line 25.
    let (w, y) = (1600., 108. + 37. + 36. + 26. + 25. + 13.);
    cx.simulate_mouse_move(point(px(w - 200.), px(y)), None, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_click(point(px(w - 40.), px(y)), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        sent(&window, &cx).first().map(|s| s["method"].clone()),
        Some(json!("stage")),
        "{:?}",
        sent(&window, &cx)
    );
    assert_eq!(sent(&window, &cx)[0]["params"]["paths"], json!(["a.txt"]));
}

#[gpui::test]
fn discard_all_arms_first_and_a_second_click_sends_what_it_confirmed(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = wip_window(cx, &[("a.txt", "M")], &[("c.txt", "A")]);
    // The header's trash, at the panel's left edge.
    let at = point(px(1600. - 400. + 12. + 11.), px(108. + 18.));
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.update(|_, cx| crate::ui::arm::is_armed(cx)));
    assert!(sent(&window, &cx).is_empty(), "nothing yet");
    cx.update(|_, cx| crate::ui::arm::age_for_test(cx));
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    let s = sent(&window, &cx);
    assert_eq!(s[0]["params"]["scope"]["kind"], "all");
    assert_eq!(s[0]["params"]["scope"]["confirmed"], json!(["a.txt", "c.txt"]));
}

#[gpui::test]
fn an_armed_discard_all_disarms_when_the_lists_change(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = wip_window(cx, &[("a.txt", "M")], &[("c.txt", "A")]);
    let at = point(px(1600. - 400. + 12. + 11.), px(108. + 18.));
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.update(|_, cx| crate::ui::arm::is_armed(cx)));
    window
        .update(&mut cx, |v, _, cx| {
            let (u, s) = (payload(&[("a.txt", "M")]), payload(&[("c.txt", "A")]));
            v.put_wip(1, "/w".into(), &u, &s, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.update(|_, cx| crate::ui::arm::is_armed(cx)), "the same lists: still armed");
    window
        .update(&mut cx, |v, _, cx| {
            let (u, s) = (payload(&[("a.txt", "M"), ("b.txt", "A")]), payload(&[("c.txt", "A")]));
            v.put_wip(1, "/w".into(), &u, &s, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(!cx.update(|_, cx| crate::ui::arm::is_armed(cx)), "a new file: the label no longer says what it'd do");
}

#[gpui::test]
fn a_files_discard_runs_once_until_its_answer(cx: &mut TestAppContext) {
    use gitvolt_core::error::{GbError, GbErrorKind};
    let (window, mut cx, _rt) = wip_window(cx, &[("a.txt", "M")], &[]);
    let sent = |window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext| {
        window
            .update(cx, |v, _, cx| {
                let ctx = v.tabs[v.active].wip_ctx().unwrap();
                v.discard_paths(&ctx, vec!["a.txt".into()], cx);
                v.discard_paths(&ctx, vec!["a.txt".into()], cx);
                (v.tabs[v.active].wip.staging, v.tabs[v.active].wip.discarding_any(&["a.txt".to_string()]))
            })
            .unwrap()
    };
    assert_eq!(sent(&window, &mut cx), (1, true), "the second click found it running");
    let e = GbError { kind: GbErrorKind::Io, message: "no".into(), command_id: None, stderr: None, detail: None };
    window.update(&mut cx, |v, _, cx| v.answer_write(Err(e), cx)).unwrap();
    cx.run_until_parked();
    let free = window
        .read_with(&cx, |v, _| {
            (v.tabs[v.active].wip.staging, v.tabs[v.active].wip.discarding_any(&["a.txt".to_string()]))
        })
        .unwrap();
    assert_eq!(free, (0, false), "the answer frees it");
}

#[gpui::test]
fn a_failed_write_says_so_and_a_question_arms_before_it_sends_again(cx: &mut TestAppContext) {
    use gitvolt_core::error::{ErrorDetail, GbError, GbErrorKind};
    let (window, mut cx, _rt) = wip_window(cx, &[("a.txt", "M")], &[]);
    window.update(&mut cx, |v, _, cx| v.reset_to("abc".into(), "hard", ArmOrigin::None, cx)).unwrap();
    let e = GbError {
        kind: GbErrorKind::DirtyWorktree,
        message: "Reset main?".into(),
        command_id: None,
        stderr: None,
        detail: Some(ErrorDetail::ResetDiscards { branch: "main".into(), to: "abc".into(), files: 2 }),
    };
    window.update(&mut cx, |v, _, cx| v.answer_write(Err(e), cx)).unwrap();
    cx.run_until_parked();
    assert!(cx.update(|_, cx| crate::ui::popover::is_open(cx)), "no control to arm: it asks in a popover");
    cx.update(|_, cx| crate::ui::popover::age_for_test(cx));
    // Cancel first, the risky answer's a step away.
    cx.simulate_keystrokes("right enter");
    cx.run_until_parked();
    let s = sent(&window, &cx);
    assert_eq!(s.len(), 2, "sent again: {s:?}");
    assert_eq!(s[1]["params"]["discard"], json!(true));
    // A failure that's no question goes to the toast, with its kind's word.
    let e =
        GbError { kind: GbErrorKind::Other, message: "It broke".into(), command_id: None, stderr: None, detail: None };
    window.update(&mut cx, |v, _, cx| v.answer_write(Err(e), cx)).unwrap();
    assert_eq!(
        cx.update(|_, cx| crate::ui::toast::message(cx)).map(|m| m.to_string()).as_deref(),
        Some("Something went wrong: It broke")
    );
}

#[gpui::test]
fn an_actions_failure_is_in_the_actions_tab_and_its_details_open_there(cx: &mut TestAppContext) {
    use gitvolt_core::error::{GbError, GbErrorKind};
    let (window, mut cx, _rt) = wip_window(cx, &[("a.txt", "M")], &[]);
    window.update(&mut cx, |v, window, cx| crate::commands::invoke("stage.all", v, window, cx)).unwrap();
    let e =
        GbError { kind: GbErrorKind::Other, message: "It broke".into(), command_id: None, stderr: None, detail: None };
    window.update(&mut cx, |v, _, cx| v.answer_write(Err(e), cx)).unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |v, _| {
            let a = v.activity.actions.last().unwrap();
            assert_eq!((a.id.as_str(), a.ok, a.error.as_deref()), ("stage.all", false, Some("It broke")));
        })
        .unwrap();
    // A context-menu row that runs a registered action is recorded as that action alone.
    window
        .update(&mut cx, |v, _, _| {
            let row = v.begin_action("menu.row", "A row", true);
            let inner = v.begin_action("view.zoomIn", "Zoom in", false);
            v.end_action(inner);
            v.end_action(row);
            let row = v.begin_action("copy.sha", "Copy SHA", true);
            v.end_action(row);
            let ids: Vec<_> = v.activity.actions.iter().map(|a| a.id.as_str()).collect();
            assert_eq!(ids, ["stage.all", "view.zoomIn", "copy.sha"]);
        })
        .unwrap();
    // No git command is linked to it: Details opens the Actions tab.
    let details = cx
        .update(|_, cx| crate::ui::toast::current(cx))
        .and_then(|(_, o)| o.actions.into_iter().find(|a| a.label.as_ref() == "Details"))
        .unwrap();
    cx.update(|window, cx| (details.run)(window, cx));
    cx.run_until_parked();
    window
        .read_with(&cx, |v, cx| {
            assert!(v.activity_open(cx));
            assert_eq!(v.activity_shown.borrow().activity.extra_view, Some("actions"));
        })
        .unwrap();
}

#[gpui::test]
fn typing_in_either_box_is_the_same_draft_and_commit_needs_a_summary(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = wip_window(cx, &[("a.txt", "M")], &[]);
    window.update(&mut cx, |v, _, cx| v.sync_row_drafts(1, cx)).unwrap();
    let focus = window.read_with(&cx, |v, cx| v.tabs[0].wip.summary.read(cx).focus.clone()).unwrap();
    window.update(&mut cx, |_, window, cx| window.focus(&focus, cx)).unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |v, cx| {
            assert_eq!(commit_view_of(&v.tabs[0], cx).reason.as_deref(), Some("Write a commit summary"))
        })
        .unwrap();
    cx.simulate_input("Fix");
    cx.run_until_parked();
    window
        .read_with(&cx, |v, cx| {
            assert_eq!(v.drafts["/w"].summary, "Fix");
            assert_eq!(v.tabs[0].row_drafts["/w"].read(cx).text(), "Fix", "the row's box shows it");
            assert_eq!(
                commit_view_of(&v.tabs[0], cx),
                CommitView { label: "Stage all & commit".into(), reason: None, stage_all: true }
            );
        })
        .unwrap();
    // Enter moves to the description; Ctrl+Enter commits from there.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_input("Body");
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    let s = sent(&window, &cx);
    assert_eq!(s[0]["method"], "commit");
    assert_eq!(
        (
            s[0]["params"]["summary"].as_str(),
            s[0]["params"]["description"].as_str(),
            s[0]["params"]["stageAll"].as_bool()
        ),
        (Some("Fix"), Some("Body"), Some(true))
    );
    assert_eq!(s[0]["params"]["expect"]["head"], "abc");
    // While it runs, the fields wait; the answer clears the draft.
    window.read_with(&cx, |v, _| assert!(v.tabs[0].wip.committing)).unwrap();
    let answer = json!({ "outcome": { "oid": "def" }, "journal": null, "staging": null, "wip": null });
    window.update(&mut cx, |v, _, cx| v.answer_write(Ok(answer), cx)).unwrap();
    window
        .read_with(&cx, |v, cx| {
            assert!(!v.tabs[0].wip.committing);
            assert!(!v.drafts.contains_key("/w"));
            assert_eq!(v.tabs[0].wip.summary.read(cx).text(), "");
        })
        .unwrap();
}

#[gpui::test]
fn amend_puts_the_draft_aside_and_a_head_move_ends_it(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = wip_window(cx, &[("a.txt", "M")], &[]);
    window
        .update(&mut cx, |v, _, cx| {
            v.drafts.insert("/w".into(), Draft { summary: "Mine".into(), description: String::new() });
            v.show_draft(1, cx);
            v.start_amend(1, Draft { summary: "Head's".into(), description: "x".into() }, "abc".into(), cx);
        })
        .unwrap();
    window
        .read_with(&cx, |v, cx| {
            assert_eq!(v.tabs[0].wip.summary.read(cx).text(), "Head's");
            assert_eq!(commit_view_of(&v.tabs[0], cx).label, "Amend previous commit");
        })
        .unwrap();
    window
        .update(&mut cx, |v, _, cx| {
            let g = Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
            g.rows[0].parents = vec!["moved".into()];
            v.check_amend(1, cx);
        })
        .unwrap();
    window
        .read_with(&cx, |v, cx| {
            assert!(v.tabs[0].wip.amend.is_none());
            assert_eq!(v.tabs[0].wip.summary.read(cx).text(), "Mine");
        })
        .unwrap();
}

#[gpui::test]
fn leaving_a_dirty_file_asks_and_discard_goes_on(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = wip_window(cx, &[("a.txt", "M"), ("b.txt", "M")], &[]);
    window
        .update(&mut cx, |v, _, cx| {
            let file = v.tabs[0].files.as_ref().unwrap().changes[0].clone();
            let mut d = DiffState::new(file);
            d.edit = Some(crate::diff::edit::EditState::new("x\n", None, "h".into(), "/w".into(), cx));
            d.edit.as_mut().unwrap().buffer.replace(None, "typed", crate::ui::input::EditKind::Typing);
            v.tabs[0].diff = Some(d);
            v.close_file(cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.update(|_, cx| crate::ui::popover::is_open(cx)), "it asks");
    window.read_with(&cx, |v, _| assert!(v.tabs[0].diff.is_some(), "still there")).unwrap();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    window.read_with(&cx, |v, _| assert!(v.tabs[0].diff.is_some(), "Cancel keeps it")).unwrap();
}

/// The rows a WIP file's and folder's menus have, and a run of one: what it sends.
fn stash_rows(
    window: &WindowHandle<GitVolt>,
    cx: &mut VisualTestContext,
    path: &str,
    which: Which,
    folder: bool,
) -> Vec<crate::ui::menu::MenuRow> {
    window
        .update(cx, |v, _, cx| {
            let weak = cx.weak_entity();
            if folder {
                return v.file_folder_rows(path, Some(which), &weak);
            }
            let file = v.tabs[0]
                .files
                .as_ref()
                .unwrap()
                .section_files(which)
                .into_iter()
                .find(|f| f.path.as_ref() == path)
                .unwrap();
            v.file_rows(&file, &weak)
        })
        .unwrap()
}

fn run_row(rows: &[crate::ui::menu::MenuRow], id: &str, cx: &mut VisualTestContext) {
    let run = crate::ui::menu::action(rows, id).unwrap_or_else(|| panic!("no {id}")).run.clone();
    cx.update(|window, cx| run(window, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn a_wip_files_stash_takes_its_lists_part_and_add_joins_the_latest_stash(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = wip_window(cx, &[("src/a.txt", "M"), ("src/new.txt", "?")], &[("b.txt", "M")]);
    // No stash yet: Stash only, in the Stage group (after Stage and Discard).
    let rows = stash_rows(&window, &mut cx, "src/a.txt", Which::Unstaged, false);
    let labels = crate::ui::menu::labels(&rows);
    let at = |l: &str| labels.iter().position(|x| x == l).unwrap_or_else(|| panic!("{l} in {labels:?}"));
    assert!(at("Discard changes…") < at("Stash unstaged changes"));
    assert!(!labels.iter().any(|l| l.starts_with("Add ")));
    run_row(&rows, "file.stash", &mut cx);
    assert_eq!(
        sent(&window, &cx).last().unwrap(),
        &json!({ "method": "stashPush", "params": { "repo": 1, "worktree": "/w", "message": "", "paths": ["src/a.txt"], "part": "unstaged" } })
    );
    // With a stash: Add, named by its message without git's prefix, into its oid.
    window.update(&mut cx, |v, _, _| v.tabs[0].sidebar = Rc::new(json!({ "stashes": [{ "id": "5ad", "message": "On main: A rather long experiment with the harbour lights" }] }))).unwrap();
    let rows = stash_rows(&window, &mut cx, "b.txt", Which::Staged, false);
    assert_eq!(
        crate::ui::menu::labels(&rows)[..3],
        ["Unstage", "Stash staged changes", "Add staged changes to \"A rather long experiment with t…\""]
    );
    run_row(&rows, "file.stashAdd", &mut cx);
    assert_eq!(
        sent(&window, &cx).last().unwrap()["params"],
        json!({ "repo": 1, "worktree": "/w", "message": "", "paths": ["b.txt"], "part": "staged", "into": "5ad" })
    );
    // A folder's: its path, and the untracked files with the unstaged part.
    let rows = stash_rows(&window, &mut cx, "src", Which::Unstaged, true);
    assert_eq!(crate::ui::menu::labels(&rows)[..2], ["Stage src/", "Discard changes in src/…"]);
    let a = crate::ui::menu::action(&rows, "folder.stash").unwrap();
    assert!(a.tooltip.contains("unstaged changes and untracked files in src/"), "{}", a.tooltip);
    assert!(crate::ui::menu::action(&rows, "folder.stashAdd").is_some());
    run_row(&rows, "folder.stash", &mut cx);
    assert_eq!(sent(&window, &cx).last().unwrap()["params"]["paths"], json!(["src"]));
    // A queued commit greys them, as Stage's.
    window.update(&mut cx, |v, _, _| v.tabs[0].wip.committing = true).unwrap();
    let rows = stash_rows(&window, &mut cx, "src/a.txt", Which::Unstaged, false);
    assert_eq!(crate::ui::menu::action(&rows, "file.stash").unwrap().disabled.as_deref(), Some(COMMIT_QUEUED));
}

#[gpui::test]
fn ctrl_alt_shift_s_stashes_the_open_files_part(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = wip_window(cx, &[("a.txt", "M")], &[("b.txt", "M")]);
    window
        .update(&mut cx, |v, _, _| {
            let file = v.tabs[0].files.as_ref().unwrap().section_files(Which::Staged)[0].clone();
            v.tabs[0].diff = Some(DiffState::new(file));
        })
        .unwrap();
    window.update(&mut cx, |v, window, cx| crate::commands::invoke("stash.file", v, window, cx)).unwrap();
    assert_eq!(
        sent(&window, &cx).last().unwrap()["params"],
        json!({ "repo": 1, "worktree": "/w", "message": "", "paths": ["b.txt"], "part": "staged" })
    );
}

#[gpui::test]
fn an_applied_stash_opens_the_first_file_it_brought_back(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = wip_window(cx, &[("a.txt", "M"), ("b.txt", "M")], &[]);
    let restored = |v: &mut GitVolt, paths: Option<&[&str]>, until: std::time::Instant| {
        let paths = paths.map(|p| std::sync::Arc::new(p.iter().map(|s| s.to_string()).collect()));
        v.tabs[0].diff = None;
        v.tabs[0].keys = crate::app::KeyArea::Graph;
        v.tabs[0].open_restored = Some((paths, until));
    };
    let opened = |window: &WindowHandle<GitVolt>, cx: &VisualTestContext| {
        window.read_with(cx, |v, _| (v.tabs[0].diff.as_ref().map(|d| d.file.path.to_string()), v.tabs[0].keys)).unwrap()
    };
    let later = std::time::Instant::now() + std::time::Duration::from_secs(60);
    window
        .update(&mut cx, |v, _, cx| {
            restored(v, Some(&["b.txt", "elsewhere.txt"]), later);
            v.open_restored(1, cx);
        })
        .unwrap();
    assert_eq!(opened(&window, &cx), (Some("b.txt".into()), crate::app::KeyArea::Files));
    // None of its files in the lists yet: they're waited for, then the first file opens.
    window
        .update(&mut cx, |v, _, cx| {
            restored(v, Some(&["c.txt"]), later);
            v.open_restored(1, cx);
        })
        .unwrap();
    assert_eq!(opened(&window, &cx).0, None);
    window
        .update(&mut cx, |v, _, cx| {
            v.tabs[0].open_restored.as_mut().unwrap().1 = std::time::Instant::now();
            v.open_restored(1, cx);
        })
        .unwrap();
    assert_eq!(opened(&window, &cx).0.as_deref(), Some("a.txt"));
    // Not over a file already open.
    window
        .update(&mut cx, |v, _, cx| {
            restored(v, None, later);
            let file = v.tabs[0].files.as_ref().unwrap().changes[1].clone();
            v.tabs[0].diff = Some(DiffState::new(file));
            v.open_restored(1, cx);
            assert!(v.tabs[0].open_restored.is_none());
        })
        .unwrap();
    assert_eq!(opened(&window, &cx).0.as_deref(), Some("b.txt"));
}

#[gpui::test]
fn the_message_is_off_while_an_operation_runs_and_for_one_gitvolt_has_no_control_for(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = wip_window(cx, &[], &[("a.txt", "M")]);
    let off = |window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext| {
        cx.run_until_parked();
        window
            .read_with(cx, |v, cx| {
                let w = &v.tabs[0].wip;
                (w.summary.read(cx).is_disabled(), w.description.read(cx).is_disabled())
            })
            .unwrap()
    };
    assert_eq!(off(&window, &mut cx), (false, false));
    // Continue, Skip or Abort running.
    window
        .update(&mut cx, |v, _, cx| {
            v.tabs[0].wip.committing = true;
            cx.notify();
        })
        .unwrap();
    assert_eq!(off(&window, &mut cx), (true, true));
    window
        .update(&mut cx, |v, _, cx| {
            v.tabs[0].wip.committing = false;
            cx.notify();
        })
        .unwrap();
    assert_eq!(off(&window, &mut cx), (false, false));
    // `git am`, started in a terminal: no control here, so no message to write.
    window
        .update(&mut cx, |v, _, cx| {
            v.tabs[0].graph = Some(Rc::new(GraphView {
                reword: Default::default(),
                rows: vec![wip_row()],
                max_lanes: 1,
                head_row: None,
                head_branch: "main".into(),
                truncated: false,
                by_sha: Default::default(),
                head_sha: Some("abc".into()),
                worktrees: Vec::new(),
                in_progress: [("/w".to_string(), gitvolt_graph::InProgress::Other { what: "am".into() })].into(),
                membership: Vec::new(),
                pinned_refs: Vec::new(),
                open_worktree: None,
                view: None,
                fork: None,
            }));
            cx.notify();
        })
        .unwrap();
    assert_eq!(off(&window, &mut cx), (true, true));
}

#[gpui::test]
fn go_to_wip_keeps_an_open_file_the_wip_changes_on_its_side_and_closes_any_other(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = wip_window(cx, &[("a.txt", "M")], &[]);
    let (u, s) = (payload(&[("a.txt", "M")]), payload(&[]));
    window
        .update(&mut cx, |v, _, cx| {
            let g = Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
            g.rows.push(RowView { id: "c1".into(), kind: NodeKind::Commit, worktree: None, wip: None, ..wip_row() });
            for (path, kept) in [("a.txt", true), ("b.txt", false)] {
                v.select(1, cx);
                let mut open = DiffState::carrying(crate::details::file_in_worktree(path, "/w"), None);
                open.view = crate::diff::view::ViewKind::File;
                v.tabs[0].diff = Some(open);
                v.go_to_wip(cx);
                assert_eq!(v.tabs[0].selected, Some(0));
                assert!(v.tabs[0].diff.is_none(), "until the WIP's lists are in");
                v.put_wip(1, "/w".into(), &u, &s, cx);
                let tab = &v.tabs[0];
                let shown = tab.diff.as_ref().map(|d| (d.file.path.to_string(), d.file.origin.clone(), d.view));
                if kept {
                    let wip = Origin::Wip { worktree: "/w".into(), staged: false };
                    assert_eq!(shown, Some(("a.txt".into(), wip, crate::diff::view::ViewKind::File)));
                    assert_eq!(tab.keys, crate::app::KeyArea::Files);
                    v.go_to_wip(cx);
                    assert!(v.tabs[0].diff.is_some(), "with the WIP selected, nothing happens");
                } else {
                    assert_eq!(shown, None, "the WIP doesn't change it");
                    assert_eq!(tab.keys, crate::app::KeyArea::Graph);
                }
            }
        })
        .unwrap();
}

#[gpui::test]
fn a_created_file_the_lists_dont_show_opens_from_the_working_tree(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = wip_window(cx, &[("a.txt", "M")], &[]);
    window
        .update(&mut cx, |v, _, cx| {
            v.tabs[0].open_after_wip = Some("build/out.log".into());
            let (u, s) = (payload(&[("a.txt", "M")]), payload(&[]));
            v.put_wip(1, "/w".into(), &u, &s, cx);
            let tab = &v.tabs[0];
            assert!(tab.open_after_wip.is_none());
            let d = tab.diff.as_ref().expect("opened");
            assert_eq!((d.file.path.as_ref(), d.file.new["kind"].as_str()), ("build/out.log", Some("worktree")));
        })
        .unwrap();
}

#[gpui::test]
fn a_gone_worktrees_draft_is_dropped_and_the_others_stay(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = with_rows(cx, 0);
    window
        .update(&mut cx, |v, _, _| {
            for w in ["/repo", "/repo-side"] {
                v.drafts
                    .insert(w.into(), super::commit::Draft { summary: format!("for {w}"), description: String::new() });
            }
            v.prune_drafts(&["/repo-side".to_string()]);
            assert_eq!(v.drafts.keys().collect::<Vec<_>>(), ["/repo"]);
        })
        .unwrap();
}

/// The palette's Create file…: on the WIP's Unstaged list, its row selected first; a box of its own once that's folded or
/// an open file has edits to lose.
#[gpui::test]
fn create_file_from_the_palette_is_on_the_unstaged_list(cx: &mut TestAppContext) {
    let (window, mut cx, _rt) = wip_window(cx, &[("a.txt", "M")], &[]);
    let place = |cx: &VisualTestContext| {
        window
            .read_with(cx, |v, _| (v.tabs[0].create_file.as_ref().map(|c| c.section), v.tabs[0].name_box.is_some()))
            .unwrap()
    };
    let create = |cx: &mut VisualTestContext| {
        window.update(cx, |v, window, cx| crate::commands::invoke("file.create", v, window, cx)).unwrap();
        cx.run_until_parked();
    };
    window
        .update(&mut cx, |v, _, cx| {
            let g = Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
            g.open_worktree = Some("/w".into());
            g.rows.push(RowView { id: "c1".into(), kind: NodeKind::Commit, worktree: None, wip: None, ..wip_row() });
            v.select(1, cx);
        })
        .unwrap();
    create(&mut cx);
    assert_eq!(place(&cx), (Some(Some(Which::Unstaged)), false));
    assert_eq!(window.read_with(&cx, |v, _| v.tabs[0].selected).unwrap(), Some(0));
    window.update(&mut cx, |v, _, cx| v.toggle_wip_section(Which::Unstaged, cx)).unwrap();
    create(&mut cx);
    assert_eq!(place(&cx), (None, true), "folded");
    window
        .update(&mut cx, |v, _, cx| {
            v.toggle_wip_section(Which::Unstaged, cx);
            v.select(1, cx);
            v.tabs[0].diff = Some(crate::app::tests::unsaved_file(cx));
        })
        .unwrap();
    create(&mut cx);
    assert_eq!(place(&cx), (None, true), "the edits stay as they are");
    assert_eq!(window.read_with(&cx, |v, _| v.tabs[0].selected).unwrap(), Some(1));
}

/// Wherever the handle between them is, Staged's list ends where the panel's space does: Unstaged has its share, Staged the
/// rest.
#[gpui::test]
fn staged_has_all_the_height_unstaged_leaves(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..60).map(|i| format!("f{i:02}.txt")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "M")).collect();
    let (window, mut cx, _rt) = wip_window(cx, &files, &files);
    for ratio in [0.3, 0.5, 0.7] {
        // The second frame has the panel's height from the first.
        for _ in 0..2 {
            window
                .update(&mut cx, |v, _, cx| {
                    v.wip_ratio = ratio;
                    cx.notify();
                })
                .unwrap();
            cx.run_until_parked();
        }
        let (panel, unstaged, staged) = window
            .update(&mut cx, |v, _, cx| {
                let wip = v.tabs[0].files.as_ref().unwrap().wip.as_ref().unwrap();
                let list = |which| wip.section(which).list.0.borrow().base_handle.bounds();
                let panel = crate::ui::Ui::get(cx).anchor("wip-split").unwrap();
                (panel, list(Which::Unstaged), list(Which::Staged))
            })
            .unwrap();
        let near = |a: Pixels, b: Pixels| (a - b).abs() <= px(1.);
        assert!(near(unstaged.bottom(), panel.top() + panel.size.height * ratio), "{ratio}: {unstaged:?} in {panel:?}");
        assert!(near(staged.bottom(), panel.bottom()), "{ratio}: {staged:?} in {panel:?}");
    }
}

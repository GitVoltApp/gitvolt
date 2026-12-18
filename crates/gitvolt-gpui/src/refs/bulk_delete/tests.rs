use super::*;
use std::prelude::v1::test;

/// feature/a, feature/b (merged), old/x (2 commits not in main), main (checked out); origin/feature/a, origin/main (default).
fn plan_json() -> Value {
    json!({
        "locals": [
            {"branch": "feature/a", "oid": "a1", "check": {"status": "ok"}},
            {"branch": "feature/b", "oid": "b1", "check": {"status": "ok"}},
            {"branch": "old/x", "oid": "c1", "check": {"status": "unmerged", "into": "main", "commits": 2}},
            {"branch": "main", "oid": "d1", "check": {"status": "skipped", "why": "checked out"}},
        ],
        "remotes": [
            {"remote": "origin", "branch": "feature/a", "lease": "e1", "check": {"status": "ok"}},
            {"remote": "origin", "branch": "main", "lease": "f1", "check": {"status": "skipped", "why": "default branch"}},
        ],
    })
}

#[test]
fn the_button_names_the_exact_action_as_the_boxes_change() {
    let plan = BulkPlan::of(&plan_json());
    assert!(!plan.only_remote);
    let none = BTreeSet::new();
    let origin = BTreeSet::from(["origin".to_string()]);
    assert_eq!(plan.button(false, &none), "Delete 2 branches");
    assert_eq!(plan.button(true, &none), "Delete 3 branches");
    assert_eq!(plan.button(true, &origin), "Delete 3 branches and 1 on origin");
    assert_eq!(bulk_counts(&plan), "3 local branches, 1 on origin · 1 unmerged · 2 skipped");
    assert_eq!(bulk_label(0, &[("origin".into(), 2)]), "Delete 2 branches on origin");
    assert_eq!(bulk_label(0, &[("origin".into(), 1), ("fork".into(), 3)]), "Delete 1 branch on origin and 3 on fork");
    assert_eq!(
        bulk_label(7, &[("origin".into(), 2), ("fork".into(), 1)]),
        "Delete 7 branches, 2 on origin and 1 on fork"
    );
    assert_eq!(bulk_label(1, &[]), "Delete 1 branch");
    assert_eq!(bulk_label(0, &[]), "Nothing to delete");
    let only = BulkPlan::of(&json!({"locals": [], "remotes": plan_json()["remotes"]}));
    assert!(only.only_remote, "only remote branches picked: their boxes start ticked");
}

#[test]
fn a_partial_failure_says_what_failed_and_why() {
    let all = [json!({"branch": "a", "remote": null, "status": "deleted", "message": null})];
    assert_eq!(bulk_summary(&all), None, "everything went: no toast");
    let some = [
        json!({"branch": "a", "remote": null, "status": "deleted", "message": null}),
        json!({"branch": "feature/x", "remote": "origin", "status": "failed", "message": "hook declined"}),
        json!({"branch": "old/b", "remote": null, "status": "skipped", "message": "not merged: 2 commits not in main"}),
    ];
    assert_eq!(
        bulk_summary(&some).as_deref(),
        Some(
            "Deleted 1 of 3 branches. Failed: origin/feature/x (hook declined). Left: old/b (not merged: 2 commits not in main)."
        )
    );
}

fn open_dialog(
    cx: &mut gpui::TestAppContext,
    plan: Value,
) -> (gpui::WindowHandle<GitVolt>, gpui::VisualTestContext, tokio::runtime::Runtime) {
    let (window, mut cx, rt) = crate::app::tests::with_rows(cx, 3);
    window
        .update(&mut cx, |v, window, cx| {
            v.sent.borrow_mut().clear();
            let ctx = v.tabs[0].write_target();
            show_bulk_delete(cx.weak_entity(), ctx, BulkPlan::of(&plan), window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    (window, cx, rt)
}

fn sent(window: gpui::WindowHandle<GitVolt>, cx: &mut gpui::VisualTestContext) -> Vec<Value> {
    window.read_with(cx, |v, _| v.sent.borrow().clone()).unwrap()
}

#[gpui::test]
fn the_keyboard_starts_on_cancel_and_enter_or_esc_deletes_nothing(cx: &mut gpui::TestAppContext) {
    let (window, mut cx, _rt) = open_dialog(cx, plan_json());
    assert!(cx.update(|_, cx| modal::is_open(DIALOG, cx)));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!cx.update(|_, cx| modal::is_open(DIALOG, cx)), "Enter on Cancel closes it");
    assert!(sent(window, &mut cx).is_empty());
    window
        .update(&mut cx, |v, window, cx| {
            let ctx = v.tabs[0].write_target();
            show_bulk_delete(cx.weak_entity(), ctx, BulkPlan::of(&plan_json()), window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    assert!(!cx.update(|_, cx| modal::is_open(DIALOG, cx)), "Esc cancels");
    assert!(sent(window, &mut cx).is_empty());
}

#[gpui::test]
fn the_boxes_decide_what_the_delete_sends_and_a_partial_failure_toasts(cx: &mut gpui::TestAppContext) {
    let (window, mut cx, _rt) = open_dialog(cx, plan_json());
    // Focus on Cancel; Shift+Tab back to the remote's box, then the unmerged one.
    cx.simulate_keystrokes("shift-tab");
    crate::ui::controls::press_space(&mut cx);
    cx.simulate_keystrokes("shift-tab");
    crate::ui::controls::press_space(&mut cx);
    cx.simulate_keystrokes("tab tab tab enter");
    cx.run_until_parked();
    assert!(!cx.update(|_, cx| modal::is_open(DIALOG, cx)));
    let s = sent(window, &mut cx);
    assert_eq!(s.len(), 1, "{s:?}");
    assert_eq!(s[0]["method"], "deleteBranches");
    let p = &s[0]["params"];
    assert_eq!(
        p["locals"],
        json!([{"branch": "feature/a", "oid": "a1"}, {"branch": "feature/b", "oid": "b1"}, {"branch": "old/x", "oid": "c1"}])
    );
    assert_eq!(p["remotes"], json!([{"remote": "origin", "branch": "feature/a", "lease": "e1"}]));
    assert_eq!(p["unmerged"], true);
    window
        .update(&mut cx, |v, _, cx| {
            let results = json!([
                {"branch": "feature/a", "remote": "origin", "status": "failed", "message": "hook declined"},
                {"branch": "feature/a", "remote": null, "status": "deleted", "message": null},
            ]);
            v.answer_write(Ok(json!({ "outcome": { "results": results } })), cx);
        })
        .unwrap();
    cx.run_until_parked();
    let toast = cx.update(|_, cx| crate::ui::toast::message(cx)).map(|t| t.to_string());
    assert_eq!(toast.as_deref(), Some("Deleted 1 of 2 branches. Failed: origin/feature/a (hook declined)."));
}

#[gpui::test]
fn with_the_boxes_off_only_the_merged_local_branches_go(cx: &mut gpui::TestAppContext) {
    let (window, mut cx, _rt) = open_dialog(cx, plan_json());
    cx.simulate_keystrokes("tab enter");
    cx.run_until_parked();
    let s = sent(window, &mut cx);
    assert_eq!(
        s[0]["params"]["locals"],
        json!([{"branch": "feature/a", "oid": "a1"}, {"branch": "feature/b", "oid": "b1"}])
    );
    assert_eq!(s[0]["params"]["remotes"], json!([]));
    assert_eq!(s[0]["params"]["unmerged"], false);
}

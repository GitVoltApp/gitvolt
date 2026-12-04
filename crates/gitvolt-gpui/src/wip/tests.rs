use super::commit::{CommitState, commit_button, with_merge_message};
use super::drafts::{ASIDES_KEY, asides_json, asides_of, drafts_json, drafts_of};
use super::staging::{AdvanceFrom, advance_target, follow_target};
use super::*;
use crate::details::{Files, ListRow};
use crate::write::call;
use crate::write::testing::Fixture;
use serde_json::Value;
use serde_json::json;
use std::prelude::v1::test;

fn payload(files: &[(&str, &str)]) -> Value {
    let list: Vec<Value> = files.iter().map(|(p, s)| json!({ "path": p, "status": s, "additions": 1, "deletions": 2, "old": {"kind": "absent"}, "new": {"kind": "absent"} })).collect();
    json!({ "files": list, "added": files.len(), "deleted": 2 * files.len() })
}

fn lists() -> Files {
    Files::wip(
        "/w".into(),
        &payload(&[("src/a", "M"), ("b", "A"), ("c", "U")]),
        &payload(&[("src/a", "M"), ("d", "D")]),
    )
}

fn paths(f: &Files, w: Which) -> Vec<String> {
    f.section_files(w).iter().map(|x| x.path.to_string()).collect()
}

#[test]
fn a_merge_message_joins_the_draft_and_never_replaces_it() {
    let msg = "Merge branch 'x'\n\nBody\n# Conflicts:\n#\tREADME\n";
    assert_eq!(
        with_merge_message(&Draft::default(), msg),
        Draft { summary: "Merge branch 'x'".into(), description: "Body".into() }
    );
    let typed = Draft { summary: "Mine".into(), description: "Why".into() };
    assert_eq!(
        with_merge_message(&typed, msg),
        Draft { summary: "Mine".into(), description: "Why\n\nMerge branch 'x'\n\nBody".into() }
    );
}

#[test]
fn a_stops_box_sends_a_message_only_when_it_was_edited() {
    let text = Draft { summary: "Git's".into(), description: String::new() };
    let mut stop = StopBox { key: "k".into(), original: text.clone(), text };
    assert_eq!(stop.edited_message(), None);
    stop.text.summary = "Mine".into();
    assert_eq!(stop.edited_message().as_deref(), Some("Mine"));
    stop.text.summary = "  ".into();
    assert_eq!(stop.edited_message(), None, "an emptied box: git's own");
}

#[test]
fn asides_keep_their_place_in_the_drafts_file() {
    let mut all = drafts_json(
        &[("/w".to_string(), Draft { summary: "s".into(), description: String::new() })].into_iter().collect(),
    );
    let aside = MergeAside {
        head: "h".into(),
        draft: Draft::default(),
        applied: Draft { summary: "m".into(), description: String::new() },
    };
    all[ASIDES_KEY] = asides_json(&[("/w".to_string(), aside.clone())].into_iter().collect());
    assert_eq!(drafts_of(&all).len(), 1, "the asides aren't a worktree's draft");
    assert_eq!(asides_of(&all)["/w"], aside);
}

#[test]
fn a_conflicted_file_leaves_the_other_sections() {
    let f = lists();
    assert_eq!(paths(&f, Which::Conflicted), ["c"]);
    assert_eq!(paths(&f, Which::Unstaged), ["src/a", "b"]);
    assert_eq!(paths(&f, Which::Staged), ["src/a", "d"]);
    assert_eq!(f.counts(), (2, 2, 1));
    // A file in two lists counts once.
    assert_eq!(f.discard_scope().0, 4);
}

#[test]
fn the_filter_narrows_every_section_and_the_totals_follow() {
    let mut f = lists();
    f.filter = "src".into();
    f.rebuild();
    assert_eq!(paths(&f, Which::Unstaged), ["src/a"]);
    let s = f.wip.as_ref().unwrap().section(Which::Unstaged);
    assert_eq!((s.total, s.count, s.added, s.deleted), (2, 1, 1, 2));
}

#[test]
fn folders_of_the_same_name_collapse_section_by_section() {
    let mut f = lists();
    let key = |f: &Files, w: Which| {
        f.wip
            .as_ref()
            .unwrap()
            .section(w)
            .rows
            .iter()
            .find_map(|r| if let ListRow::Folder { key, .. } = r { Some(key.clone()) } else { None })
            .unwrap()
    };
    let k = key(&f, Which::Unstaged);
    f.toggle_folder(&k);
    let open = |f: &Files, w: Which| {
        f.wip
            .as_ref()
            .unwrap()
            .section(w)
            .rows
            .iter()
            .any(|r| matches!(r, ListRow::File { name, .. } if name.as_ref() == "a"))
    };
    assert!(!open(&f, Which::Unstaged));
    assert!(open(&f, Which::Staged), "Staged's src stays open");
}

#[test]
fn collapse_all_folds_its_own_sections_folders() {
    let mut f = Files::wip("/w".into(), &payload(&[("src/a", "M"), ("lib/b", "M")]), &payload(&[("doc/c", "M")]));
    assert!(f.all_expanded(Some(Which::Unstaged)) && f.all_expanded(Some(Which::Staged)));
    f.toggle_all_in(Some(Which::Unstaged));
    assert!(!f.all_expanded(Some(Which::Unstaged)), "Unstaged reads Expand all");
    assert!(f.all_expanded(Some(Which::Staged)), "Staged's folders stay open, and its button reads Collapse all");
    f.toggle_all_in(Some(Which::Unstaged));
    assert!(f.collapsed.is_empty());
}

#[test]
fn the_arrows_run_on_through_the_sections_skipping_a_collapsed_one() {
    let mut f = lists();
    let order = |f: &Files| {
        f.wip_order()
            .iter()
            .map(|i| {
                format!(
                    "{}{}",
                    if matches!(f.changes[*i].origin, Origin::Wip { staged: true, .. }) { "s:" } else { "u:" },
                    f.changes[*i].path
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(order(&f), ["u:c", "u:src/a", "u:b", "s:src/a", "s:d"]);
    f.wip.as_mut().unwrap().closed[1] = true;
    assert_eq!(order(&f), ["u:c", "s:src/a", "s:d"]);
}

#[test]
fn the_open_file_follows_where_it_went() {
    let f = lists();
    let open = FileChange {
        origin: Origin::Wip { worktree: "/w".into(), staged: false },
        ..f.section_files(Which::Unstaged)[1].clone()
    };
    // Still in its section: it stays.
    assert_eq!(follow_target(&open, &f).unwrap().path.as_ref(), "b");
    // Staged whole: it shows where it went.
    let moved = Files::wip("/w".into(), &payload(&[]), &payload(&[("b", "A")]));
    assert_eq!(follow_target(&open, &moved).unwrap().origin, Origin::Wip { worktree: "/w".into(), staged: true });
    // Discarded: nothing.
    let gone = Files::wip("/w".into(), &payload(&[]), &payload(&[]));
    assert_eq!(follow_target(&open, &gone), None);
}

#[test]
fn after_a_stage_the_view_moves_to_the_next_file_or_the_one_above() {
    let from = AdvanceFrom { staged: false, path: "b".into(), order: vec!["a".into(), "b".into(), "c".into()] };
    let f = Files::wip("/w".into(), &payload(&[("a", "M"), ("c", "M")]), &payload(&[("b", "M")]));
    assert_eq!(advance_target(&from, &f).unwrap().unwrap().path.as_ref(), "c");
    let last = AdvanceFrom { path: "c".into(), ..from.clone() };
    let f = Files::wip("/w".into(), &payload(&[("a", "M")]), &payload(&[("c", "M")]));
    assert_eq!(advance_target(&last, &f).unwrap().unwrap().path.as_ref(), "a");
    // The section emptied by a stage: it follows the file. By a discard: the other section's first.
    let only = AdvanceFrom { path: "b".into(), staged: false, order: vec!["b".into()] };
    let f = Files::wip("/w".into(), &payload(&[]), &payload(&[("b", "M")]));
    assert_eq!(advance_target(&only, &f), None);
    let f = Files::wip("/w".into(), &payload(&[]), &payload(&[("z", "M")]));
    assert_eq!(advance_target(&only, &f).unwrap().unwrap().path.as_ref(), "z");
    // Still there: a partial write.
    let f = Files::wip("/w".into(), &payload(&[("b", "M")]), &payload(&[("b", "M")]));
    assert_eq!(advance_target(&only, &f), None);
}

#[test]
fn the_commit_button_says_what_it_does_and_why_it_cant() {
    let base = CommitState {
        staged: 0,
        unstaged: 0,
        conflicted: 0,
        amend: false,
        in_merge: false,
        summary: "",
        staging: false,
    };
    assert_eq!(commit_button(&base).reason.as_deref(), Some("Nothing to commit"));
    assert_eq!(commit_button(&base).label, TYPE_A_MESSAGE);
    let staged = CommitState { staged: 2, summary: "s", ..base };
    assert_eq!(
        commit_button(&staged),
        CommitView { label: "Commit changes to 2 files".into(), reason: None, stage_all: false }
    );
    let all = CommitState { unstaged: 3, summary: "s", ..base };
    assert_eq!(commit_button(&all), CommitView { label: "Stage all & commit".into(), reason: None, stage_all: true });
    assert_eq!(commit_button(&CommitState { amend: true, summary: "s", ..base }).label, "Amend previous commit");
    assert_eq!(commit_button(&CommitState { in_merge: true, summary: "s", ..base }).label, "Commit and merge");
    assert_eq!(
        commit_button(&CommitState { staged: 1, conflicted: 2, summary: "s", ..base }).reason.as_deref(),
        Some("Resolve 2 conflicted files first")
    );
    assert_eq!(
        commit_button(&CommitState { staged: 1, summary: "s", staging: true, ..base }).reason.as_deref(),
        Some(STAGING_BUSY)
    );
}

#[test]
fn a_message_splits_into_the_two_fields() {
    assert_eq!(Draft::of_message("one\r\n\r\n\r\nbody\n"), Draft { summary: "one".into(), description: "body".into() });
    assert_eq!(Draft { summary: "s".into(), description: "d".into() }.message(), "s\n\nd");
    assert_eq!(Draft { summary: "s".into(), description: " ".into() }.message(), "s");
}

#[test]
fn drafts_read_back_and_empty_ones_go() {
    let mut d = std::collections::HashMap::new();
    d.insert("/w".to_string(), Draft { summary: "s".into(), description: "d".into() });
    d.insert("/e".to_string(), Draft::default());
    let back = drafts_of(&drafts_json(&d));
    assert_eq!(back.len(), 1);
    assert_eq!(back["/w"].description, "d");
}

fn status(f: &Fixture) -> String {
    f.git(&["status", "--porcelain"])
}

#[tokio::test]
async fn stage_unstage_and_discard_reach_the_repository() {
    let f = Fixture::new().await;
    f.write("a.txt", "changed\n");
    f.write("new.txt", "new\n");
    let (repo, worktree) = (f.repo, f.worktree.clone());
    let r = f
        .ok(call("stage", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "paths": ["a.txt"] })))
        .await;
    assert!(status(&f).contains("M  a.txt"), "{}", status(&f));
    assert_eq!(r["wip"]["staged"]["files"][0]["path"], "a.txt", "the answer carries the fresh lists");
    assert!(r["staging"]["undo"].as_str().is_some(), "and the staging log");
    f.ok(call(
        "unstage",
        json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "paths": ["a.txt"], "oldPaths": [] }),
    ))
    .await;
    assert!(status(&f).contains(" M a.txt"), "{}", status(&f));
    f.ok(call("stageAll", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree }))).await;
    assert!(status(&f).contains("A  new.txt"));
    f.ok(call("stagingUndo", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree }))).await;
    assert!(status(&f).contains("?? new.txt"), "{}", status(&f));
    f.ok(call("stagingRedo", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree }))).await;
    assert!(status(&f).contains("A  new.txt"));
    f.ok(call("unstageAll", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree }))).await;
    f.ok(call("discard", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "scope": { "kind": "paths", "paths": ["a.txt"] } }))).await;
    assert!(!status(&f).contains("a.txt"));
    f.ok(call(
        "discard",
        json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "scope": { "kind": "unstaged" } }),
    ))
    .await;
    assert_eq!(status(&f), "", "the untracked file goes too");
}

#[tokio::test]
async fn discard_all_is_undoable_and_takes_no_more_than_was_confirmed() {
    let f = Fixture::new().await;
    f.write("a.txt", "changed\n");
    f.git(&["add", "a.txt"]);
    f.write("b.txt", "other\n");
    let (repo, worktree) = (f.repo, f.worktree.clone());
    // A change it didn't confirm refuses it.
    let e = f.send(call("discard", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "scope": { "kind": "all", "confirmed": ["a.txt"] } }))).await.unwrap_err();
    assert_eq!(e.kind, gitvolt_core::error::GbErrorKind::Stale);
    let r = f.ok(call("discard", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "scope": { "kind": "all", "confirmed": ["a.txt", "b.txt"] } }))).await;
    assert_eq!(status(&f), "");
    let entry = r["journal"]["undo"]["entry"].as_u64().unwrap();
    f.ok(call("undo", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "entry": entry }))).await;
    assert!(status(&f).contains("a.txt") && status(&f).contains("b.txt"), "{}", status(&f));
}

#[tokio::test]
async fn a_commit_runs_with_its_message_and_a_stale_head_refuses() {
    let f = Fixture::new().await;
    f.write("a.txt", "changed\n");
    let head = f.git(&["rev-parse", "HEAD"]);
    let (repo, worktree) = (f.repo, f.worktree.clone());
    let body = |h: &str, amend: bool, stage_all: bool, summary: &str| {
        call(
            "commit",
            json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "summary": summary, "description": "body", "amend": amend, "stageAll": stage_all, "expect": { "head": h, "refs": {} } }),
        )
    };
    let wrong = f.send(body("0000000000000000000000000000000000000000", false, true, "x")).await;
    assert!(wrong.is_err());
    let r = f.ok(body(&head, false, true, "A commit")).await;
    assert_eq!(f.git(&["log", "-1", "--format=%B"]), "A commit\n\nbody");
    assert_eq!(r["outcome"]["oid"].as_str().unwrap(), f.git(&["rev-parse", "HEAD"]));
    // Amend replaces it, and the author is the repository's own.
    let head = f.git(&["rev-parse", "HEAD"]);
    f.ok(body(&head, true, false, "Amended")).await;
    assert_eq!(f.git(&["log", "-1", "--format=%s %an"]), "Amended Ada Fixture");
    assert_eq!(f.git(&["rev-list", "--count", "HEAD"]), "3");
}

#[tokio::test]
async fn a_failing_hook_keeps_the_commit_from_happening_and_names_itself() {
    let f = Fixture::new().await;
    f.write("a.txt", "changed\n");
    let hook = f.path.join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho nope >&2\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let head = f.git(&["rev-parse", "HEAD"]);
    let e = f.send(call("commit", json!({ "repo": crate::app::core_repo(f.repo), "worktree": f.worktree, "summary": "s", "description": "", "amend": false, "stageAll": true, "expect": { "head": head, "refs": {} } }))).await.unwrap_err();
    assert_eq!(e.kind, gitvolt_core::error::GbErrorKind::HookFailed);
    assert_eq!(crate::write::describe_error(&e).unwrap().0, "pre-commit hook failed");
    assert_eq!(f.git(&["rev-parse", "HEAD"]), head);
}

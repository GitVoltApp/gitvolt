//! The description and the activity (`Thread.tsx`, `NoteActions.tsx`, `noteActionsStore.ts`, `ReplyBox.tsx`): tabs over a vertical timeline of forge events and comment-thread cards.

use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::types::{DiffPosition, ForgeDiscussion, ForgeNote, ForgeReaction, ForgeReview, ReviewState};
use gpui::*;

mod actions;
mod view;

pub(crate) use actions::ReactWrite;
pub(crate) use view::{activity, description, rel_time, reply_box, thread_in_diff};

/// A body over this renders as plain text.
const MR_BODY_MAX_BYTES: usize = 1_000_000;

const GITHUB_REACTIONS: [(&str, &str); 8] = [
    ("+1", "👍"),
    ("-1", "👎"),
    ("laugh", "😄"),
    ("hooray", "🎉"),
    ("confused", "😕"),
    ("heart", "❤️"),
    ("rocket", "🚀"),
    ("eyes", "👀"),
];
const GITLAB_COMMON: [(&str, &str); 8] = [
    ("thumbsup", "👍"),
    ("thumbsdown", "👎"),
    ("smile", "😄"),
    ("tada", "🎉"),
    ("confused", "😕"),
    ("heart", "❤️"),
    ("rocket", "🚀"),
    ("eyes", "👀"),
];

fn known_glyph(kind: ForgeKind, name: &str) -> Option<&'static str> {
    let set = if kind == ForgeKind::GitLab { &GITLAB_COMMON } else { &GITHUB_REACTIONS };
    set.iter().find(|(n, _)| *n == name).map(|(_, g)| *g)
}

/// A comment's web address: GitHub's and Forgejo's own, GitLab's MR address + `#note_<id>`.
fn note_permalink(kind: ForgeKind, mr_url: &str, n: &ForgeNote) -> Option<String> {
    if kind != ForgeKind::GitLab {
        return n.web_url.clone();
    }
    (!mr_url.is_empty() && !n.id.is_empty() && n.id.bytes().all(|b| b.is_ascii_digit()))
        .then(|| format!("{mr_url}#note_{}", n.id))
}

/// GitHub's and Forgejo's review summaries take no reactions and can't be changed here.
fn changeable_thread(kind: ForgeKind, d: &ForgeDiscussion) -> bool {
    !(kind != ForgeKind::GitLab && d.id.starts_with("review-"))
}

/// Forgejo deletes conversation comments only, not a review's code comments.
fn deletable_note(kind: ForgeKind, d: &ForgeDiscussion) -> bool {
    kind != ForgeKind::Forgejo || d.id.starts_with("issue-")
}

/// `list` with the user's `name` reaction added (`on`) or taken away.
fn toggled(list: &[ForgeReaction], name: &str, on: bool, who: Option<&str>) -> Vec<ForgeReaction> {
    let at = list.iter().position(|r| r.name == name);
    let mut out = list.to_vec();
    if on {
        match at {
            None => out.push(ForgeReaction {
                name: name.to_string(),
                count: 1,
                mine: true,
                users: who.map(str::to_string).into_iter().collect(),
            }),
            Some(i) if !out[i].mine => {
                out[i].count += 1;
                out[i].mine = true;
                if let Some(w) = who {
                    out[i].users.push(w.to_string());
                }
            }
            _ => {}
        }
    } else if let Some(i) = at.filter(|i| out[*i].mine) {
        if out[i].count <= 1 {
            out.remove(i);
        } else {
            out[i].count -= 1;
            out[i].mine = false;
            if let Some(w) = who {
                out[i].users.retain(|u| u != w);
            }
        }
    }
    out
}

/// The note in its discussion (a new one at the end), as the forge answered it.
fn append_note(list: &mut Vec<ForgeDiscussion>, discussion: Option<&str>, note: ForgeNote) {
    if let Some(d) = discussion.and_then(|id| list.iter_mut().find(|d| d.id == id)) {
        d.notes.push(note);
        return;
    }
    list.push(ForgeDiscussion {
        id: format!("new-{}", note.id),
        notes: vec![note],
        resolvable: false,
        resolved: false,
        resolved_by: None,
        resolved_at: None,
    });
}

/// `list` with a note removed, and its discussion with it once no comment is left.
fn without_note(list: &mut Vec<ForgeDiscussion>, discussion: &str, id: &str) {
    if let Some(i) = list.iter().position(|d| d.id == discussion) {
        list[i].notes.retain(|n| n.id != id);
        if !list[i].notes.iter().any(|n| !n.system) {
            list.remove(i);
        }
    }
}

/// Quote reply's text: the comment as a Markdown quote, after what's there.
fn quoted(now: &str, body: &str) -> String {
    let quote = body
        .trim_end()
        .split('\n')
        .map(|l| if l.is_empty() { ">".to_string() } else { format!("> {l}") })
        .collect::<Vec<_>>()
        .join("\n");
    if now.is_empty() { format!("{quote}\n\n") } else { format!("{}\n\n{quote}\n\n", now.trim_end()) }
}

/// Where a note opens the diff: its new line, else its old one; a range's lines, from its first, when that has a number on the same side.
fn note_line(pos: &DiffPosition) -> Option<(bool, u32, Option<u32>)> {
    let (new_side, start, end) = match (pos.line, pos.old_line) {
        (Some(l), _) => (true, pos.start_line, l),
        (None, l) => (false, pos.start_old_line, l?),
    };
    Some(match start.filter(|s| *s < end) {
        Some(s) => (new_side, s, Some(end)),
        None => (new_side, end, None),
    })
}

/// A note's `path:line`, or `path:start-end`.
pub(crate) fn note_where(pos: &DiffPosition) -> String {
    match note_line(pos) {
        Some((_, l, Some(e))) => format!("{}:{l}-{e}", pos.path),
        Some((_, l, None)) => format!("{}:{l}", pos.path),
        None => pos.path.clone(),
    }
}

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
enum Entry {
    System(ForgeNote),
    Thread(ForgeDiscussion),
    Review(ForgeReview, i64),
}

/// The timeline's entries by time; a thread sits at its first comment's time. GitHub's and Forgejo's reviews are events too (web: `entriesOf`).
fn entries_of(discussions: &[ForgeDiscussion], reviews: &[ForgeReview]) -> Vec<Entry> {
    let mut out: Vec<(i64, Entry)> = Vec::new();
    for d in discussions {
        if !d.notes.is_empty() && d.notes.iter().all(|n| n.system) {
            out.extend(d.notes.iter().map(|n| (n.created_at, Entry::System(n.clone()))));
        } else if let Some(first) = d.notes.iter().find(|n| !n.system) {
            out.push((first.created_at, Entry::Thread(d.clone())));
        }
    }
    for r in reviews {
        if let Some(at) = r.submitted_at.filter(|_| {
            matches!(r.state, ReviewState::Approved | ReviewState::ChangesRequested | ReviewState::Commented)
        }) {
            out.push((at, Entry::Review(r.clone(), at)));
        }
    }
    out.sort_by_key(|e| e.0);
    out.into_iter().map(|e| e.1).collect()
}

/// Where the reaction picker is open.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PickerAt {
    discussion: String,
    note: String,
}

/// A note's Add reaction button (the smiley), by its anchor.
fn smiley_key(note: &str) -> String {
    format!("mr-note:{note}:react")
}

thread_local! {
    /// The picker's search; one picker's open at a time.
    static STATE_SEARCH: std::cell::RefCell<Option<Entity<crate::ui::input::TextInput>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::mrview::FieldKey;
    use std::prelude::v1::test;

    fn pos(line: Option<u32>, start: Option<u32>, old: Option<u32>, start_old: Option<u32>) -> DiffPosition {
        DiffPosition {
            path: "a.rs".into(),
            old_path: None,
            line,
            old_line: old,
            snippet: None,
            start_line: start,
            start_old_line: start_old,
            head_sha: None,
            outdated: false,
        }
    }

    #[test]
    fn a_note_says_where_it_is() {
        assert_eq!(note_where(&pos(Some(5), None, None, None)), "a.rs:5");
        assert_eq!(note_where(&pos(Some(7), Some(5), None, None)), "a.rs:5-7");
        assert_eq!(note_where(&pos(None, None, Some(3), None)), "a.rs:3");
        assert_eq!(note_where(&pos(None, None, None, None)), "a.rs");
        // A range from a removed line to an added one is its last line alone.
        assert_eq!(note_line(&pos(Some(7), None, Some(2), Some(1))), Some((true, 7, None)));
    }

    #[test]
    fn a_reaction_toggles_on_and_off() {
        let mine = toggled(&[], "heart", true, Some("ada"));
        assert_eq!(mine[0].count, 1);
        assert!(mine[0].mine);
        assert!(toggled(&mine, "heart", false, Some("ada")).is_empty());
        let others =
            vec![ForgeReaction { name: "heart".into(), count: 2, mine: false, users: vec!["x".into(), "y".into()] }];
        let two = toggled(&others, "heart", true, Some("ada"));
        assert_eq!(two[0].count, 3);
        let back = toggled(&two, "heart", false, Some("ada"));
        assert_eq!(back, others);
    }

    #[gpui::test]
    fn the_smiley_toggles_its_picker_whose_first_control_takes_the_keys(cx: &mut gpui::TestAppContext) {
        let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
        let open = |v: &crate::app::GitVolt| v.tabs[0].mr_views[&7].reaction_picker.as_ref().map(|p| p.note.clone());
        let at = |note: &str| PickerAt { discussion: "d1".into(), note: note.into() };
        window
            .update(&mut vcx, |v, window, cx| {
                v.tabs[0].mr_views.insert(7, Default::default());
                // From the keyboard (the ring on the smiley): the ring moves to the first emoji.
                v.flyout_kb = Some(smiley_key("n1"));
                v.mr_toggle_reaction_picker(1, 7, ForgeKind::GitHub, at("n1"), window, cx);
                assert_eq!(open(v).as_deref(), Some("n1"));
                assert_eq!(v.flyout_kb.as_deref(), Some("mr-pick:+1"));
                v.mr_toggle_reaction_picker(1, 7, ForgeKind::GitHub, at("n1"), window, cx);
                assert_eq!(open(v), None, "a second press closes it");
                // A pointer's press leaves the ring where it is.
                v.flyout_kb = None;
                v.mr_toggle_reaction_picker(1, 7, ForgeKind::GitHub, at("n1"), window, cx);
                assert_eq!(v.flyout_kb, None);
                // GitLab's search takes the keys; another note's smiley moves the picker there.
                v.mr_toggle_reaction_picker(1, 7, ForgeKind::GitLab, at("n2"), window, cx);
                assert_eq!(open(v).as_deref(), Some("n2"));
                let search = STATE_SEARCH.with_borrow(|s| s.clone()).expect("its search");
                assert!(search.read(cx).focus.is_focused(window));
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_notes_reaction_writes_go_one_after_the_other(cx: &mut gpui::TestAppContext) {
        let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
        let thread: ForgeDiscussion = serde_json::from_value(serde_json::json!({
            "id": "d1", "resolvable": false, "resolved": false,
            "notes": [{ "id": "n1", "author": { "id": 1, "username": "ada", "name": "Ada" }, "body": "hi",
                        "createdAt": 0, "system": false, "position": null }],
        }))
        .unwrap();
        window
            .update(&mut vcx, |v, _, cx| {
                v.tabs[0].forge.me = Some("ada".into());
                std::rc::Rc::make_mut(&mut v.tabs[0].forge.discussions).insert(7, vec![thread]);
                let mine = |v: &crate::app::GitVolt| v.tabs[0].forge.discussions[&7][0].notes[0].reactions.clone();
                let queued =
                    |v: &crate::app::GitVolt| v.tabs[0].forge.react_queues.get(&(7, "n1".into())).map(|q| q.len());
                v.mr_toggle_reaction(1, 7, "d1".into(), "n1".into(), "heart".into(), cx);
                v.mr_toggle_reaction(1, 7, "d1".into(), "n1".into(), "heart".into(), cx);
                assert!(mine(v).is_empty(), "both shown at once");
                assert_eq!(queued(v), Some(2), "the second waits for the first's answer");
                let first = v.tabs[0].forge.react_queues[&(7, "n1".into())][0].clone();
                let heart = toggled(&[], "heart", true, Some("ada"));
                v.mr_reacted(1, 7, "n1", &first, Ok(heart.clone()), cx);
                assert_eq!(mine(v), heart, "the forge's answer goes in");
                assert_eq!(queued(v), Some(1));
                let second = v.tabs[0].forge.react_queues[&(7, "n1".into())][0].clone();
                v.mr_reacted(1, 7, "n1", &second, Err("no".into()), cx);
                assert_eq!(mine(v), heart, "refused: that change alone is undone");
                assert_eq!(queued(v), None);
            })
            .unwrap();
    }

    #[gpui::test]
    fn each_reply_box_sends_on_its_own_and_an_unchanged_edit_doesnt_save(cx: &mut gpui::TestAppContext) {
        let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
        let thread = |id: &str| -> ForgeDiscussion {
            serde_json::from_value(serde_json::json!({
                "id": id, "resolvable": true, "resolved": false,
                "notes": [{ "id": format!("n-{id}"), "author": { "id": 1, "username": "ada", "name": "Ada" }, "body": "hi",
                            "createdAt": 0, "system": false, "position": null }],
            }))
            .unwrap()
        };
        window
            .update(&mut vcx, |v, _, cx| {
                v.tabs[0].forge.kind = Some(ForgeKind::GitLab);
                std::rc::Rc::make_mut(&mut v.tabs[0].forge.discussions).insert(7, vec![thread("d1"), thread("d2")]);
                v.tabs[0].mr_views.insert(7, Default::default());
                for d in ["d1", "d2"] {
                    let f = v.mr_field(1, 7, FieldKey::Reply(d.into()), cx).unwrap();
                    f.update(cx, |f, cx| f.set_text("ok", cx));
                }
                v.mr_send_reply(1, 7, Some("d1".into()), true, cx);
                v.mr_send_reply(1, 7, Some("d2".into()), false, cx);
                let busy = &v.mr_ui(1, 7).unwrap().reply_busy;
                assert_eq!(busy.get("d1"), Some(&true), "Reply and resolve's own Sending…");
                assert_eq!(busy.get("d2"), Some(&false), "another thread's send doesn't wait");
                let f = v.mr_field(1, 7, FieldKey::NoteEdit("n-d1".into()), cx).unwrap();
                f.update(cx, |f, cx| f.set_text("hi", cx));
                v.mr_field_submit(1, 7, &FieldKey::NoteEdit("n-d1".into()), false, cx);
                assert_eq!(v.mr_ui(1, 7).unwrap().note_busy, None, "Ctrl+Enter keeps Save's guards");
                f.update(cx, |f, cx| f.set_text("hi there", cx));
                v.mr_field_submit(1, 7, &FieldKey::NoteEdit("n-d1".into()), false, cx);
                assert_eq!(v.mr_ui(1, 7).unwrap().note_busy.as_deref(), Some("n-d1"));
            })
            .unwrap();
    }

    #[test]
    fn a_quote_goes_after_whats_there() {
        assert_eq!(quoted("", "a\n\nb\n"), "> a\n>\n> b\n\n");
        assert_eq!(quoted("hi\n", "a"), "hi\n\n> a\n\n");
    }

    #[test]
    fn only_what_can_change_says_so() {
        let d = |id: &str| ForgeDiscussion {
            id: id.into(),
            notes: vec![],
            resolvable: false,
            resolved: false,
            resolved_by: None,
            resolved_at: None,
        };
        assert!(!changeable_thread(ForgeKind::GitHub, &d("review-1")));
        assert!(changeable_thread(ForgeKind::GitLab, &d("review-1")));
        assert!(deletable_note(ForgeKind::Forgejo, &d("issue-1")));
        assert!(!deletable_note(ForgeKind::Forgejo, &d("thread-1")));
    }

    /// A system note's `!56`, `#1234` and a loaded commit's id are links Tab's ring stops on: the commit's selects it in
    /// the graph, the MR's opens !56's view (the issue's would open the browser: not pressed here).
    #[gpui::test]
    fn a_system_notes_references_are_links_the_keyboard_reaches(cx: &mut gpui::TestAppContext) {
        let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 3);
        let sha = format!("{:040}", 2);
        let detail: gitvolt_core::forge::types::ForgeMrDetail = serde_json::from_value(serde_json::json!({
            "mr": {
                "number": 7, "title": "T", "state": "open", "sourceBranch": "x", "targetBranch": "main", "sourceProject": "g/p", "targetProject": "g/p",
                "author": {"id": 1, "username": "ada", "name": "Ada"},
                "webUrl": "https://gitlab.example.com/g/p/-/merge_requests/7", "updatedAt": 0, "createdAt": 0, "labels": [], "labelColors": {},
                "headSha": null, "review": {"decision": "none", "approvals": 0, "approvalsRequired": null, "reviews": []}, "pipeline": null, "conflicts": null,
            },
            "description": "", "reviewers": [], "assignees": [],
            "mergeStatus": {"kind": "mergeable"}, "squash": null, "deleteSourceBranch": null,
        }))
        .unwrap();
        let project: gitvolt_core::forge::types::ForgeProject = serde_json::from_value(serde_json::json!({
            "kind": "gitlab", "id": 42, "host": "gitlab.example.com", "path": "g/p", "name": "p", "owner": "g",
            "webUrl": "https://gitlab.example.com/g/p", "defaultBranch": "main", "cloneHttps": "", "cloneSsh": "", "forkOf": null,
            "updatedAt": null, "archived": false,
        }))
        .unwrap();
        let sys = |id: &str, body: &str| -> ForgeDiscussion {
            serde_json::from_value(serde_json::json!({
                "id": id, "resolvable": false, "resolved": false,
                "notes": [{ "id": id, "author": { "id": 2, "username": "bo", "name": "Bo" }, "body": body, "createdAt": 0,
                            "system": true, "position": null }],
            }))
            .unwrap()
        };
        let notes = vec![
            sys("s1", "mentioned in merge request !56"),
            sys("s2", "mentioned in issue #1234"),
            sys("s3", &format!("added 1 commit <ul><li>{sha} - Fix the callback</li></ul>")),
        ];
        window
            .update(&mut vcx, |v, _, cx| {
                let t = &mut v.tabs[0];
                t.forge.kind = Some(ForgeKind::GitLab);
                t.forge.remote = Some("origin".into());
                t.forge.settings_asked.insert("origin".into(), t.forge.updated_at);
                t.forge.project = Some(project);
                std::rc::Rc::make_mut(&mut t.forge.details).insert(7, detail);
                std::rc::Rc::make_mut(&mut t.forge.discussions).insert(7, notes);
                t.forge.open_mr = Some(7);
                t.mr_views.insert(7, Default::default());
                cx.notify();
            })
            .unwrap();
        let (mr, issue, commit) = ("mr-sys:s1:ref:0:1", "mr-sys:s2:ref:0:1", "mr-sys:s3:sha:1:0");
        let at = |vcx: &mut VisualTestContext, key: &str| vcx.update(|_, cx| crate::ui::Ui::get(cx).anchor(key));
        for _ in 0..50 {
            vcx.run_until_parked();
            if at(&mut vcx, commit).is_some() {
                break;
            }
            window.update(&mut vcx, |_, _, cx| cx.notify()).unwrap();
        }
        for key in [mr, issue, commit] {
            let found = window
                .update(&mut vcx, |v, window, cx| {
                    let tab = gpui::Keystroke::parse("tab").unwrap();
                    (0..40).any(|_| v.flyout_key(&tab, window, cx) && v.flyout_kb.as_deref() == Some(key))
                })
                .unwrap();
            assert!(found, "{key}: a stop of Tab's ring");
        }
        let press = |vcx: &mut VisualTestContext, key: &str| {
            let c = at(vcx, key).expect(key).center();
            vcx.simulate_mouse_down(c, MouseButton::Left, Modifiers::none());
            vcx.simulate_mouse_up(c, MouseButton::Left, Modifiers::none());
            vcx.run_until_parked();
        };
        press(&mut vcx, commit);
        assert_eq!(window.update(&mut vcx, |v, _, _| v.tabs[0].selected).unwrap(), Some(2), "selected in the graph");
        window
            .update(&mut vcx, |v, _, cx| {
                v.tabs[0].forge.open_mr = Some(7);
                cx.notify();
            })
            .unwrap();
        vcx.run_until_parked();
        press(&mut vcx, mr);
        assert_eq!(window.update(&mut vcx, |v, _, _| v.tabs[0].forge.open_mr).unwrap(), Some(56), "!56's view");
    }
}

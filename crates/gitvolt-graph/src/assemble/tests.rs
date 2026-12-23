use super::*;
use crate::NodeKind;
use crate::input::{GraphInput, GraphRequest, HeadIn, RefIn, RefKind, RefsIn, StashIn, WorktreeIn};
use crate::payload::{HostKind, WipCounts};

fn id(n: u8) -> Oid {
    Oid::Sha1([n; 20])
}

fn commit(n: u8, parents: &[u8], time: i64, message: &str) -> CommitMeta {
    CommitMeta::from_message(
        id(n),
        parents.iter().map(|&p| id(p)).collect(),
        "Mara Quill".into(),
        "mara@example.com".into(),
        time,
        time,
        message,
    )
}

fn local(name: &str, n: u8) -> RefIn {
    RefIn {
        full_name: format!("refs/heads/{name}"),
        short_name: name.into(),
        kind: RefKind::Local,
        target: id(n),
        upstream: None,
        upstream_mismatch: None,
        annotation: None,
    }
}

fn worktree(path: &str, head: u8, branch: &str, is_main: bool) -> WorktreeIn {
    WorktreeIn {
        path: path.into(),
        canonical: path.into(),
        head: Some(id(head)),
        branch: Some(format!("refs/heads/{branch}")),
        is_main,
        bare: false,
        prunable: false,
        locked: false,
    }
}

fn detached(path: &str, head: u8, is_main: bool) -> WorktreeIn {
    WorktreeIn { branch: None, ..worktree(path, head, "", is_main) }
}

/// A detached-HEAD chip: (row, name, is_head, worktree, checked_out).
type Chip<'a> = (u32, &'a str, bool, Option<&'a str>, Option<&'a str>);

/// The detached-HEAD chips, in label order.
fn detached_chips(g: &GraphPayload) -> Vec<Chip<'_>> {
    g.labels
        .iter()
        .filter(|l| l.local.is_none() && !l.tag && l.remotes.is_empty())
        .map(|l| (l.row, l.name.as_str(), l.is_head, l.worktree.as_deref(), l.checked_out.as_deref()))
        .collect()
}

/// main: 1 ← 2 ← 4 (merging 3); feature: 1 ← 3.
fn history() -> (GraphRequest, HashMap<Oid, CommitMeta>) {
    let commits = [
        commit(1, &[], 100, "Initial commit"),
        commit(2, &[1], 200, "Fix typo"),
        commit(3, &[1], 300, "Login form"),
        commit(4, &[2, 3], 400, "Merge branch 'feature'\n\nSee !12"),
    ];
    let input = GraphInput {
        refs: RefsIn {
            head: HeadIn {
                branch: Some("refs/heads/main".into()),
                target: Some(id(4)),
                detached: false,
                unborn: false,
            },
            refs: vec![local("feature", 3), local("main", 4)],
            ..Default::default()
        },
        worktrees: vec![worktree("/demo/x", 4, "main", true)],
        workdir: "/demo/x".into(),
        ..Default::default()
    };
    (GraphRequest { input, limit: 100 }, commits.into_iter().map(|c| (c.id, c)).collect())
}

fn summaries(g: &GraphPayload) -> Vec<&str> {
    g.rows.iter().map(|r| r.summary.as_str()).collect()
}

#[test]
fn rows_children_first_with_the_local_main_pinned_at_the_left() {
    let (req, commits) = history();
    let g = build(&req, &commits).unwrap();
    assert_eq!(summaries(&g), ["Merge branch 'feature'", "Login form", "Fix typo", "Initial commit"]);
    assert_eq!(g.pinned_refs, ["refs/heads/main"]);
    assert_eq!(g.rows.iter().map(|r| r.lane).collect::<Vec<_>>(), [0, 1, 0, 0]);
    assert_eq!(g.rows[0].kind, NodeKind::Merge);
    assert_eq!((g.rows[0].body_first_line.as_str(), g.rows[0].mr_refs.clone()), ("See !12", vec!["!12".to_string()]));
    assert_eq!(g.rows[0].parents, [id(2).to_string(), id(3).to_string()]);
    assert!(!g.truncated);
    assert_eq!(g.head.branch.as_deref(), Some("refs/heads/main"));
    assert_eq!(g.open_worktree.as_deref(), Some("/demo/x"));
    let main = g.labels.iter().find(|l| l.name == "main").unwrap();
    assert_eq!((main.row, main.is_head), (0, true));
    assert_eq!(g.labels.iter().find(|l| l.name == "feature").unwrap().row, 1);
}

#[test]
fn a_dirty_open_worktree_gets_the_top_row() {
    let (mut req, commits) = history();
    req.input.wip = vec![(0, WipCounts { modified: 2, ..Default::default() })];
    let g = build(&req, &commits).unwrap();
    let w = &g.rows[0];
    assert_eq!((w.id.as_str(), w.kind, w.summary.as_str()), ("wip:/demo/x", NodeKind::Wip, "// WIP"));
    let p = w.wip.as_ref().unwrap();
    assert_eq!((p.worktree_path.as_str(), p.worktree_name.clone(), p.modified), ("/demo/x", None, 2));
    assert_eq!(w.parents, [id(4).to_string()]);
    assert_eq!(g.labels.iter().find(|l| l.name == "main").unwrap().row, 1, "labels follow their commit down a row");
}

#[test]
fn the_limit_truncates() {
    let (mut req, commits) = history();
    req.limit = 2;
    let g = build(&req, &commits).unwrap();
    assert_eq!(g.rows.len(), 2);
    assert!(g.truncated);
}

#[test]
fn the_active_worktree_takes_head_and_the_open_worktree() {
    let (mut req, commits) = history();
    req.input.worktrees.push(worktree("/demo/.extra/x/wt", 3, "feature", false));
    req.input.active = Some("/demo/.extra/x/wt".into());
    let g = build(&req, &commits).unwrap();
    assert_eq!(g.head.branch.as_deref(), Some("refs/heads/feature"));
    assert_eq!(g.open_worktree.as_deref(), Some("/demo/.extra/x/wt"));
    let feature = g.labels.iter().find(|l| l.name == "feature").unwrap();
    assert!(feature.is_head);
    assert_eq!(
        g.labels.iter().find(|l| l.name == "main").unwrap().worktree.as_deref(),
        Some("/demo/x"),
        "main is checked out elsewhere"
    );
    assert_eq!(g.worktrees.len(), 2);
}

#[test]
fn a_lone_detached_main_worktree_is_plain_head() {
    let (mut req, commits) = history();
    req.input.worktrees = vec![detached("/demo/x", 2, true)];
    req.input.refs.head = HeadIn { target: Some(id(2)), detached: true, ..Default::default() };
    let g = build(&req, &commits).unwrap();
    assert_eq!(detached_chips(&g), [(2, "HEAD", true, None, None)]);
}

#[test]
fn a_detached_main_worktree_beside_a_linked_one_gets_a_chip_named_by_its_folder() {
    let (mut req, commits) = history();
    req.input.worktrees = vec![detached("/demo/x", 2, true), worktree("/demo/wt", 3, "feature", false)];
    req.input.refs.head = HeadIn { target: Some(id(2)), detached: true, ..Default::default() };
    let g = build(&req, &commits).unwrap();
    assert_eq!(detached_chips(&g), [(2, "x", true, None, Some("/demo/x"))], "no plain HEAD chip as well");
    // Seen from the linked worktree, the main one's chip isn't HEAD's, and says where it is.
    req.input.active = Some("/demo/wt".into());
    let g = build(&req, &commits).unwrap();
    assert_eq!(detached_chips(&g), [(2, "x", false, Some("/demo/x"), Some("/demo/x"))]);
    assert!(g.labels.iter().find(|l| l.name == "feature").unwrap().is_head);
}

#[test]
fn a_detached_linked_worktree_gets_a_chip_after_the_branches_and_its_commits_stay() {
    let (mut req, mut commits) = history();
    // 5 is reachable from the linked worktree's HEAD alone.
    commits.insert(id(5), commit(5, &[3], 500, "Spike"));
    req.input.worktrees.push(detached("/demo/wt-spike", 5, false));
    let g = build(&req, &commits).unwrap();
    assert_eq!(summaries(&g)[0], "Spike");
    assert_eq!(detached_chips(&g), [(0, "wt-spike", false, Some("/demo/wt-spike"), Some("/demo/wt-spike"))]);
    // On a branch's commit, it comes after the branch.
    req.input.worktrees[1] = detached("/demo/wt-spike", 3, false);
    let g = build(&req, &commits).unwrap();
    let at_feature: Vec<&str> = g.labels.iter().filter(|l| l.row == 1).map(|l| l.name.as_str()).collect();
    assert_eq!(at_feature, ["feature", "wt-spike"]);
    // A bare or prunable one has none.
    req.input.worktrees[1].prunable = true;
    assert!(detached_chips(&build(&req, &commits).unwrap()).is_empty());
}

#[test]
fn two_worktrees_detached_on_one_commit_get_a_chip_each() {
    let (mut req, commits) = history();
    req.input.worktrees =
        vec![detached("/demo/x", 3, true), detached("/demo/wt-a", 3, false), detached("/demo/wt-b", 3, false)];
    req.input.active = Some("/demo/wt-b".into());
    let g = build(&req, &commits).unwrap();
    assert_eq!(
        detached_chips(&g),
        [
            (1, "wt-b", true, None, Some("/demo/wt-b")),
            (1, "x", false, Some("/demo/x"), Some("/demo/x")),
            (1, "wt-a", false, Some("/demo/wt-a"), Some("/demo/wt-a"))
        ],
        "the open one's first, as HEAD's"
    );
    let at_feature: Vec<&str> = g.labels.iter().filter(|l| l.row == 1).map(|l| l.name.as_str()).collect();
    assert_eq!(at_feature, ["wt-b", "feature", "x", "wt-a"], "the branch before other worktrees' chips");
}

#[test]
fn pin_off_pins_nothing_and_an_explicit_pin_pins_that_ref() {
    let (mut req, commits) = history();
    req.input.no_pin = true;
    assert!(build(&req, &commits).unwrap().pinned_refs.is_empty());
    req.input.no_pin = false;
    req.input.pinned_ref = Some("refs/heads/feature".into());
    let g = build(&req, &commits).unwrap();
    assert_eq!(g.pinned_refs, ["refs/heads/feature"]);
    assert_eq!(g.rows[1].lane, 0, "Login form leads lane 0");
}

#[test]
fn a_stash_is_a_stash_row_whose_other_parents_are_hidden() {
    let (mut req, mut commits) = history();
    for c in [commit(5, &[4], 450, "index on main: Merge"), commit(6, &[4, 5], 500, "On main: Experiment")] {
        commits.insert(c.id, c);
    }
    req.input.refs.stashes = vec![StashIn { index: 0, id: id(6), message: "On main: Experiment".into(), time: 500 }];
    let g = build(&req, &commits).unwrap();
    assert_eq!(g.rows[0].kind, NodeKind::Stash);
    assert!(!summaries(&g).contains(&"index on main: Merge"));
}

#[test]
fn a_worktrees_operation_in_progress_is_named_by_its_path() {
    let (mut req, commits) = history();
    req.input.worktrees.push(worktree("/demo/.extra/x/wt", 3, "feature", false));
    let rebase = InProgress::Rebase {
        onto: id(1).to_string(),
        head_name: "refs/heads/feature".into(),
        step: 1,
        total: 2,
        stopped_at: Some(id(3).to_string()),
        edit_stop: None,
        edit_base: None,
        edit_added: vec![],
        edit_changed: false,
        edit_conflict: false,
        message_failed: None,
        gitvolt: false,
        conflicted: 1,
        message: "Login form".into(),
    };
    req.input.in_progress = [("/demo/.extra/x/wt".to_string(), rebase.clone())].into();
    let g = build(&req, &commits).unwrap();
    let kinds: Vec<(&str, Option<&str>)> =
        g.worktrees.iter().map(|w| (w.path.as_str(), w.in_progress.as_deref())).collect();
    assert_eq!(kinds, [("/demo/x", None), ("/demo/.extra/x/wt", Some("rebase"))]);
    assert_eq!(g.in_progress.get("/demo/.extra/x/wt"), Some(&rebase), "the map is the payload's as given");
}

#[test]
fn tips_are_head_refs_worktrees_stashes_then_compare_heads_once_each() {
    let refs = RefsIn {
        head: HeadIn { target: Some(id(4)), ..Default::default() },
        refs: vec![local("feature", 3), local("main", 4)],
        stashes: vec![StashIn { index: 0, id: id(6), message: String::new(), time: 0 }],
        compare_heads: vec![id(7), id(3)],
        ..Default::default()
    };
    assert_eq!(
        graph_tips(&refs, &[worktree("/demo/.extra/x/wt", 5, "wt", false)]),
        [id(4), id(3), id(5), id(6), id(7)]
    );
}

#[test]
fn a_view_showing_everything_keeps_the_rows() {
    let (mut req, commits) = history();
    let plain = build(&req, &commits).unwrap();
    req.input.view = Some(crate::ViewSpec::default());
    let viewed = build(&req, &commits).unwrap();
    assert_eq!(viewed.rows, plain.rows);
    assert_eq!(build_reveal(&req, &commits, "branch:no-such-branch", false), None, "a stale key reveals nothing");
    assert_eq!(build_hidden_owner(&req, &commits, &id(4).to_string()), None, "a row has no hidden owner");
}

#[test]
fn walk_order_is_the_collection_order_not_the_layouts() {
    // C2's clock is behind M's: collected after M, laid out before it.
    let cs = [commit(1, &[], 2_000, "M"), commit(2, &[1], 3_000, "C1"), commit(3, &[1], 1_000, "C2")];
    let input = GraphInput {
        refs: RefsIn { refs: vec![local("b1", 2), local("b2", 3)], ..Default::default() },
        workdir: "/demo/x".into(),
        ..Default::default()
    };
    let req = GraphRequest { input, limit: 10 };
    let commits: HashMap<Oid, CommitMeta> = cs.into_iter().map(|c| (c.id, c)).collect();
    assert_eq!(walk_order(&req, &commits), [id(2), id(1), id(3)]);
    assert_eq!(summaries(&build(&req, &commits).unwrap()), ["C1", "C2", "M"]);
}

/// A tag chip's remotes: none until a remote's tags are known; then each known (and still
/// configured) remote, by name, with the tag at the same commit, another, or missing.
#[test]
fn a_tag_chip_says_where_its_tag_is_once_a_remotes_tags_are_known() {
    use crate::payload::{TagRemoteLabel, TagRemoteState};
    let (mut req, commits) = history();
    let tag = |name: &str, n: u8| RefIn {
        full_name: format!("refs/tags/{name}"),
        short_name: name.into(),
        kind: RefKind::Tag,
        ..local(name, n)
    };
    req.input.refs.refs.extend([tag("v1", 2), tag("v2", 4)]);
    let chips =
        |g: &GraphPayload, name: &str| g.labels.iter().find(|l| l.tag && l.name == name).unwrap().tag_remotes.clone();
    let g = build(&req, &commits).unwrap();
    assert_eq!(chips(&g, "v1"), None, "no remote's tags known: unknown");
    assert!(g.labels.iter().all(|l| l.tag_remotes.is_none()), "never on a branch chip");

    let refs = &mut req.input.refs;
    refs.remote_hosts =
        HashMap::from([("origin".to_string(), HostKind::GitLab), ("fork".to_string(), HostKind::Generic)]);
    refs.remote_host_names = HashMap::from([("origin".to_string(), "gitlab.example.com".to_string())]);
    refs.remote_tags = HashMap::from([
        ("origin".to_string(), HashMap::from([("v1".to_string(), id(2)), ("v2".to_string(), id(3))])),
        ("fork".to_string(), HashMap::new()),
        ("gone".to_string(), HashMap::from([("v1".to_string(), id(2))])),
    ]);
    let g = build(&req, &commits).unwrap();
    let on = |remote: &str, state, commit: Option<String>| TagRemoteLabel {
        remote: remote.into(),
        host: (remote == "origin").then(|| "gitlab.example.com".into()),
        host_kind: if remote == "origin" { HostKind::GitLab } else { HostKind::Generic },
        state,
        commit,
    };
    assert_eq!(
        chips(&g, "v1"),
        Some(vec![on("fork", TagRemoteState::Missing, None), on("origin", TagRemoteState::Same, None)]),
        "a remote no longer configured is left out"
    );
    assert_eq!(
        chips(&g, "v2"),
        Some(vec![
            on("fork", TagRemoteState::Missing, None),
            on("origin", TagRemoteState::Other, Some(id(3).to_string()))
        ])
    );
}

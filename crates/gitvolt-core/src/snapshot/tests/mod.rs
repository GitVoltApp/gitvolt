use super::*;
use crate::graph::NodeKind;
use crate::log::CommandLog;
use crate::payload::{ForkDetection, ForkPayload, RefLabel, RowPayload};
use crate::remotes::HostKind;
use crate::testing::{TestRepo, fixtures, isolated_git_env};
use gitvolt_graph::{Author, BranchState, Matcher, PresetAction, Rule};
use std::sync::Arc;

mod forks;
mod presets;
mod rows;
mod trunk;
mod wip_cache;
mod wip_rows;

fn cli() -> GitCli {
    GitCli::new(Arc::new(CommandLog::new(100))).with_env(isolated_git_env())
}

async fn build(r: &TestRepo, opts: BuildOptions) -> GraphPayload {
    let repo = gix::ThreadSafeRepository::open(r.path()).unwrap();
    build_graph(repo, r.path().to_path_buf(), cli(), opts).await.unwrap()
}

fn rule(action: PresetAction, matcher: Matcher) -> Rule {
    Rule { action, matcher }
}

/// Mine: the trunk, checked-out branches and my branches shown, everything else hidden.
fn mine_view() -> ViewSpec {
    let rules = vec![
        rule(PresetAction::Show, Matcher::Trunk),
        rule(PresetAction::Show, Matcher::CheckedOut),
        rule(PresetAction::Show, Matcher::CommitsBy { author: Author::Me }),
    ];
    ViewSpec {
        rules,
        otherwise: PresetAction::Hide,
        ghost_lines: true,
        me: vec!["you@example.com".into()],
        ..Default::default()
    }
}

/// All, collapsed: the trunk and checked-out branches shown, everything else collapsed.
fn all_collapsed_view() -> ViewSpec {
    ViewSpec {
        rules: vec![rule(PresetAction::Show, Matcher::Trunk), rule(PresetAction::Show, Matcher::CheckedOut)],
        otherwise: PresetAction::Collapse,
        ghost_lines: true,
        ..Default::default()
    }
}

/// Everything shown, merged branches folded into their merges.
fn fold_view() -> ViewSpec {
    ViewSpec { otherwise: PresetAction::Show, fold_merged: true, ..Default::default() }
}

/// A repo with `main` published to origin and origin/HEAD set to it.
fn published_main(r: &TestRepo) {
    r.commit("base");
    r.add_origin();
    r.push("main");
    r.git(&["remote", "set-head", "origin", "main"]);
}

/// The pinned refs a build reports.
async fn pins(r: &TestRepo, opts: BuildOptions) -> Vec<String> {
    build(r, opts).await.pinned_refs
}

fn pin(name: &str) -> BuildOptions {
    BuildOptions { pinned_ref: Some(name.into()), ..Default::default() }
}

/// The forge's cached data: each remote → the remote its project forks.
fn parents(pairs: &[(&str, &str)]) -> BuildOptions {
    BuildOptions {
        forks: ForkFacts {
            parents: pairs.iter().map(|(r, p)| (r.to_string(), p.to_string())).collect(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn unpacked(row: &RowPayload) -> Vec<crate::graph::Segment> {
    row.segments.iter().map(|&s| crate::graph::Segment::unpack(s)).collect()
}

/// `v` with every object's keys sorted, as serde_json writes them unless a crate in the same build
/// turns on its `preserve_order` (gpui does, in a workspace build): the vectors stay the same
/// either way.
fn sorted_keys(v: serde_json::Value) -> serde_json::Value {
    match v {
        serde_json::Value::Object(m) => {
            let mut entries: Vec<_> = m.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            serde_json::Value::Object(entries.into_iter().map(|(k, v)| (k, sorted_keys(v))).collect())
        }
        serde_json::Value::Array(a) => serde_json::Value::Array(a.into_iter().map(sorted_keys).collect()),
        v => v,
    }
}

/// Real layouts for the UI's branch-membership tests (`ui/src/graph/membership.test.ts`).
/// Each case builds a repo and runs the actual `build_graph`, so `default_pair`
/// pinning and `layout.rs` lane assignment are the real ones, then reduces the payload to rows
/// keyed by commit summary, plus the labels. Pinned in `testdata/graph-membership.json`;
/// regenerate with `GITVOLT_UPDATE_TESTDATA=1 cargo test -p gitvolt-core membership_vectors`.
#[tokio::test]
async fn membership_vectors() {
    #[derive(serde::Serialize)]
    struct Row {
        id: String,
        kind: NodeKind,
        lane: u16,
        color: u8,
        parents: Vec<String>,
    }
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Case {
        name: &'static str,
        rows: Vec<Row>,
        labels: Vec<RefLabel>,
        pinned_refs: Vec<String>,
    }
    fn with_origin(r: &TestRepo) {
        r.commit("base");
        r.add_origin();
    }
    fn publish_main(r: &TestRepo) {
        r.push("main");
        r.git(&["remote", "set-head", "origin", "main"]);
    }
    type Build = fn(&TestRepo);
    let cases: [(&'static str, Build); 14] = [
        ("main behind origin/main, feature off origin/main", |r| {
            with_origin(r);
            r.commit("M");
            r.commit("O1");
            r.commit("O2");
            publish_main(r);
            r.git(&["reset", "-q", "--hard", "HEAD~2"]);
            r.git(&["switch", "-q", "-c", "feature", "origin/main"]);
            r.commit("F");
            r.switch("main");
        }),
        ("main diverged from origin/main, feature off origin/main", |r| {
            // main's M (lane 0) and origin/main's O1, O2 (lane 1) both stay left of feature.
            with_origin(r);
            r.commit("O1");
            r.commit("O2");
            publish_main(r);
            r.git(&["reset", "-q", "--hard", "HEAD~2"]);
            r.commit("M");
            r.git(&["switch", "-q", "-c", "feature", "origin/main"]);
            r.commit("F");
            r.switch("main");
        }),
        ("stale fast-forwarded branch left on the trunk", |r| {
            with_origin(r);
            r.git(&["branch", "old"]);
            r.commit("O");
            publish_main(r);
        }),
        ("hotfix from origin/main committed after main's unpushed M1", |r| {
            // H (newest) takes lane 1, so M1 opens lane 2: the lane order says nothing here.
            with_origin(r);
            r.commit("O");
            publish_main(r);
            r.commit("M1");
            r.git(&["switch", "-q", "-c", "hotfix", "origin/main"]);
            r.commit("H");
            r.switch("main");
        }),
        ("upstream/main one commit ahead (fork workflow)", |r| {
            with_origin(r);
            r.commit("M");
            publish_main(r);
            r.git(&["remote", "add", "upstream", r.root().join("upstream.git").to_str().unwrap()]);
            r.switch_new("tmp");
            r.commit("U");
            r.git(&["update-ref", "refs/remotes/upstream/main", "tmp"]);
            r.switch("main");
            r.git(&["branch", "-q", "-D", "tmp"]);
        }),
        ("local-only repo (no remote) pins main: hotfix off main's tip, main checked out", |r| {
            r.commit("base");
            r.commit("M");
            r.switch_new("hotfix");
            r.commit("H");
            r.switch("main");
        }),
        ("unpinned repo (no remote, no main): hotfix off work's tip, work checked out", |r| {
            r.commit("base");
            r.git(&["branch", "-q", "-m", "main", "work"]);
            r.commit("W");
            r.switch_new("hotfix");
            r.commit("H");
            r.switch("work");
        }),
        ("feature/main off pinned main's tip", |r| {
            with_origin(r);
            r.commit("M");
            publish_main(r);
            r.switch_new("feature/main");
            r.commit("FM");
            r.push("feature/main");
            r.switch("main");
        }),
        ("feature tip on its own lane after main merged its pushed part", |r| {
            // feat@F3 is committed before main merges origin/feat (F2): M's second-parent
            // line takes lane 1 first, so F2 lands there and F3 opens lane 2.
            with_origin(r);
            r.switch_new("feat");
            r.commit("F1");
            r.commit("F2");
            r.push("feat");
            r.commit("F3");
            r.switch("main");
            r.merge("origin/feat", "M");
            publish_main(r);
        }),
        ("main ahead of pinned origin/main", |r| {
            with_origin(r);
            r.commit("O");
            publish_main(r);
            r.commit("M1");
        }),
        ("feature tip merged back, then continued", |r| {
            with_origin(r);
            r.switch_new("feat");
            r.commit("F1");
            r.commit("F2");
            r.push("feat");
            r.switch("main");
            r.commit("A");
            r.merge("feat", "M");
            publish_main(r);
            r.switch("feat");
            r.commit("F3");
            r.switch("main");
        }),
        ("hotfix off pinned main's tip", |r| {
            with_origin(r);
            r.commit("M");
            publish_main(r);
            r.switch_new("hotfix");
            r.commit("H");
            r.switch("main");
        }),
        ("remote-only branch off pinned main's tip", |r| {
            with_origin(r);
            r.commit("M");
            publish_main(r);
            r.switch_new("topic");
            r.commit("T");
            r.push("topic");
            r.switch("main");
            r.git(&["branch", "-q", "-D", "topic"]);
        }),
        ("dirty feature checked out, older than pinned main", |r| {
            // The WIP is row 0 ("now") above the newer M, its dashed lane down to F.
            with_origin(r);
            r.switch_new("feature");
            r.commit("F");
            r.switch("main");
            r.commit("M");
            publish_main(r);
            r.switch("feature");
            r.write("file_0.txt", "dirty\n");
        }),
    ];
    let mut out = Vec::new();
    for (name, make) in cases {
        let r = TestRepo::new();
        make(&r);
        let g = build(&r, BuildOptions::default()).await;
        // The local main with the origin/main it tracks; in the fork workflow, upstream/main
        // first, with main though it tracks origin; alone without a remote; nothing where
        // there's no trunk at all.
        let pins: &[&str] = if name.starts_with("unpinned") {
            &[]
        } else if name.starts_with("local-only") {
            &["refs/heads/main"]
        } else if name.contains("fork workflow") {
            &["refs/remotes/upstream/main", "refs/heads/main"]
        } else {
            &["refs/heads/main", "refs/remotes/origin/main"]
        };
        assert_eq!(g.pinned_refs, pins, "{name}: trunk pinning");
        let summary: HashMap<&str, &str> = g.rows.iter().map(|row| (row.id.as_str(), row.summary.as_str())).collect();
        let rows = g
            .rows
            .iter()
            .map(|row| Row {
                id: row.summary.clone(),
                kind: row.kind,
                lane: row.lane,
                color: row.color,
                parents: row
                    .parents
                    .iter()
                    .map(|p| summary.get(p.as_str()).expect("parent in window").to_string())
                    .collect(),
            })
            .collect();
        // `checked_out` names a temp dir: left out, so the vectors stay byte-stable.
        let labels = g.labels.iter().cloned().map(|l| RefLabel { checked_out: None, ..l }).collect();
        out.push(Case { name, rows, labels, pinned_refs: g.pinned_refs.clone() });
    }
    let json = serde_json::to_string_pretty(&sorted_keys(serde_json::json!({
        "_comment": "Generated by gitvolt-core snapshot::tests::membership_vectors (real build_graph layouts). Regenerate: GITVOLT_UPDATE_TESTDATA=1 cargo test -p gitvolt-core membership_vectors",
        "cases": out,
    })))
    .unwrap()
        + "\n";
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/graph-membership.json");
    if std::env::var_os("GITVOLT_UPDATE_TESTDATA").is_some() {
        std::fs::write(&path, &json).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(&path).unwrap_or_default(),
        json,
        "testdata/graph-membership.json is stale: regenerate it (see this test's doc comment)"
    );
}

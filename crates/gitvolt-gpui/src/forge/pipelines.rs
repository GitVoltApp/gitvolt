//! The graph's Pipeline status column (`forge/pipelines.ts`): which rows have one, when the forge is asked, and what a
//! click and the commit's menu open. Only commits the forge has are asked about, only those on screen, once the scrolling
//! has settled; following a running one is the poller's (`poll.rs`). The core answers the rest from what it kept.

use super::poll::live;
use super::store::{TabForge, put};
use super::text::host_name;
use crate::app::{GitVolt, Tab, core_repo};
use crate::model::{Col, GraphView};
use crate::ui::menu::MenuRow;
use gitvolt_core::api::Request;
use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::types::{CommitPipeline, MrState, PipelineAsk, PipelineStatus, RateLimitState};
use gitvolt_graph::NodeKind;
use gpui::*;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

/// How long the rows on screen stay the same before they're asked about.
const SETTLE: Duration = Duration::from_millis(250);

/// `pipelineColumn`: which commits the column asks about.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    Off,
    #[default]
    BranchTips,
    All,
}

/// The setting's values, their row in the column header's menu and its tooltip.
pub(crate) const MODES: [(Mode, &str, &str, &str); 3] = [
    (
        Mode::Off,
        "off",
        "No pipeline status",
        "Hide the Pipeline status column everywhere and never ask the forge for it",
    ),
    (
        Mode::BranchTips,
        "branchTips",
        "Pipeline status of branch tips",
        "Ask the forge about the pushed branch tips on screen",
    ),
    (
        Mode::All,
        "all",
        "Pipeline status of all visible commits",
        "Ask the forge about every pushed commit on screen (on Forgejo, branch tips only)",
    ),
];

pub(crate) fn mode(settings: &serde_json::Value) -> Mode {
    let set = settings["pipelineColumn"].as_str();
    MODES.iter().find(|m| Some(m.1) == set).map_or(Mode::default(), |m| m.0)
}

/// `CommitPipelines`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CommitPipelines {
    pipelines: HashMap<String, CommitPipeline>,
    error: Option<String>,
    rate_limit: Option<RateLimitState>,
}

/// A tab's column: the pipelines read, and the rows it asks about.
#[derive(Default)]
pub(crate) struct Pipelines {
    /// By commit; shared with a frame's rows.
    pub(crate) known: Rc<HashMap<String, CommitPipeline>>,
    /// What `known` was read for: another project's is dropped.
    project: Option<(ForgeKind, u64)>,
    /// The graph, the setting and `forge_list_changed`'s count that `rows` was worked out for.
    rows_for: Option<(std::rc::Weak<GraphView>, Mode, u64)>,
    /// Each graph row's: whether the column shows its status.
    rows: Rc<Vec<bool>>,
    /// Grows whenever the MRs/PRs, the remotes or the project may have changed.
    changes: u64,
    /// The commits on screen, as last seen.
    wanted: Vec<String>,
    /// Whether this frame drew the graph, and the one before: under an open file, nothing of it is on screen.
    drawn: bool,
    was_drawn: bool,
    settle: Option<Task<()>>,
    /// What was asked (a test's window asks no forge).
    #[cfg(test)]
    pub(crate) asked: Vec<(PipelineAsk, Vec<String>)>,
}

impl Pipelines {
    pub(crate) fn changed(&mut self) {
        self.changes += 1;
    }

    /// Whether row `ix` shows its commit's status.
    pub(crate) fn shows(&self) -> Rc<Vec<bool>> {
        self.rows.clone()
    }

    fn on_screen(&self) -> &[String] {
        if self.drawn { &self.wanted } else { &[] }
    }

    /// The commits on screen whose pipeline runs or waits (`<sha>`…): worth a fast poll.
    pub(super) fn running(&self) -> Vec<String> {
        let going = |p: &CommitPipeline| matches!(p.status, PipelineStatus::Running | PipelineStatus::Pending);
        self.on_screen().iter().filter(|s| self.known.get(*s).is_some_and(going)).map(|s| format!("c:{s}")).collect()
    }
}

/// Which rows of `g` have a status: commits on the forge, that is, reachable from a branch of one of its remotes
/// (`mapped`) or an open MR's/PR's head (`heads`). `all`: every one; else the branch tips and those heads.
fn status_rows(g: &GraphView, mapped: &[String], heads: &HashSet<&str>, all: bool) -> Vec<bool> {
    // Children come before their parents.
    let mut pushed: HashSet<&str> = HashSet::new();
    g.rows
        .iter()
        .map(|r| {
            if !matches!(r.kind, NodeKind::Commit | NodeKind::Merge) {
                return false;
            }
            let id = r.id.as_ref();
            let head = heads.contains(id);
            let mut branches = r.chips.iter().filter(|c| !c.tag);
            let on = pushed.contains(id)
                || head
                || branches.clone().any(|c| c.remotes.iter().any(|(remote, _)| mapped.contains(remote)));
            if on {
                pushed.extend(r.parents.iter().map(String::as_str));
            }
            on && (all || head || branches.any(|c| c.local || !c.remotes.is_empty()))
        })
        .collect()
}

/// Whether the tab has the column at all: its forge project was read with an account. Before the first poll says so, a
/// remote on an account's host does, so the columns needn't move once it has.
pub(crate) fn offered(tab: &Tab, profile: &serde_json::Value) -> bool {
    let f = &tab.forge;
    if f.confirm.is_some() {
        return false;
    }
    if f.updated_at.is_some() || f.project.is_some() {
        return f.kind.is_some() && f.project.is_some();
    }
    let hosts = |v: &serde_json::Value| -> Vec<String> {
        v.as_array().into_iter().flatten().filter_map(|x| x["host"].as_str().map(host_name)).collect()
    };
    let accounts = hosts(&profile["forgeAccounts"]);
    tab.conn.is_none() && hosts(&tab.info["remotes"]).iter().any(|h| accounts.contains(h))
}

/// The tab's hidden columns, the Pipeline status one too when there's nothing to show in it.
pub(crate) fn hidden_columns(tab: &Tab, profile: &serde_json::Value, settings: &serde_json::Value) -> HashSet<Col> {
    let mut hidden = tab.hidden_columns.clone();
    if mode(settings) == Mode::Off || !offered(tab, profile) {
        hidden.insert(Col::Pipeline);
    }
    hidden
}

impl GitVolt {
    /// Which rows have a status, worked out again when the graph, the MRs/PRs or the setting changed. Before the rows
    /// are drawn.
    pub(crate) fn pipelines_rows(&mut self) {
        let mode = mode(&self.settings);
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let f = &mut tab.forge;
        f.pipelines.was_drawn = std::mem::take(&mut f.pipelines.drawn);
        let (Some(kind), Some(project), Some(g)) = (f.kind, f.project.as_ref().map(|p| p.id), &tab.graph) else {
            return;
        };
        if f.pipelines.project != Some((kind, project)) {
            f.pipelines.project = Some((kind, project));
            f.pipelines.known = Rc::default();
        }
        let current = f.pipelines.rows_for.as_ref().is_some_and(|(of, m, n)| {
            std::ptr::eq(of.as_ptr(), Rc::as_ptr(g)) && *m == mode && *n == f.pipelines.changes
        });
        if !current {
            // Forgejo's API has a request per commit: the tips, whatever the setting.
            let all = mode == Mode::All && kind != ForgeKind::Forgejo;
            f.pipelines.rows = Rc::new(status_rows(g, &f.mapped, &open_heads(f), all));
            f.pipelines.rows_for = Some((Rc::downgrade(g), mode, f.pipelines.changes));
        }
    }

    /// Once the graph's list is laid out, where it's scrolled to being known; cheap while nothing moved. The commits on
    /// screen that may have a status are asked about once they've been the same ones for `SETTLE`. A hidden column asks
    /// nothing.
    pub(crate) fn pipelines_watch(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        if tab.forge.project.is_none() || hidden_columns(tab, &self.profile, &self.settings).contains(&Col::Pipeline) {
            return self.pipelines_stop();
        }
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let Some(g) = &tab.graph else { return };
        let handle = tab.list.0.borrow().base_handle.clone();
        let (top, height, row) =
            (-handle.offset().y.as_f32(), handle.bounds().size.height.as_f32(), crate::metrics::row_h());
        let last = (((top + height) / row).ceil().max(0.) as usize).min(g.rows.len());
        let first = ((top / row).floor().max(0.) as usize).min(last);
        let p = &mut tab.forge.pipelines;
        p.drawn = true;
        if !p.was_drawn {
            // Back from under a file: a running one is followed again.
            p.wanted.clear();
        }
        let shown = p.rows.clone();
        let on_screen = || (first..last).filter(|ix| shown.get(*ix) == Some(&true)).map(|ix| g.rows[ix].id.as_ref());
        if on_screen().eq(p.wanted.iter().map(String::as_str)) {
            return;
        }
        p.wanted = on_screen().map(str::to_string).collect();
        let repo = tab.id;
        p.settle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            this.update(cx, |v, cx| v.pipelines_ask(repo, PipelineAsk::Due, cx)).ok();
        }));
    }

    /// No column: nothing on screen to ask about, or to follow.
    fn pipelines_stop(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        tab.forge.pipelines.wanted.clear();
        tab.forge.pipelines.settle = None;
    }

    pub(super) fn pipelines_ask(&mut self, repo: u32, ask: PipelineAsk, cx: &mut Context<Self>) {
        let shown = self.tabs.get(self.active).is_some_and(|t| t.id == repo);
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        if !shown {
            // Asked once the tab's shown again.
            return tab.forge.pipelines.wanted.clear();
        }
        let shas = tab.forge.pipelines.wanted.clone();
        if shas.is_empty() {
            return;
        }
        #[cfg(test)]
        tab.forge.pipelines.asked.push((ask, shas.clone()));
        let project = tab.forge.pipelines.project;
        let req = Request::ForgeCommitPipelines { repo: core_repo(repo), shas: shas.clone(), ask };
        self.forge_ask::<CommitPipelines>(req, cx, move |v, answer, cx| {
            let Ok(answer) = answer else { return };
            v.pipelines_put(repo, project, &shas, answer, cx);
            v.forge_saw_pipelines(repo, cx);
        });
    }

    /// An answer about `shas` into the tab. One that couldn't ask says nothing of the commits it has nothing for.
    fn pipelines_put(
        &mut self,
        repo: u32,
        project: Option<(ForgeKind, u64)>,
        shas: &[String],
        answer: CommitPipelines,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        let p = &mut tab.forge.pipelines;
        if p.project != project {
            return;
        }
        let mut known = (*p.known).clone();
        // What's no longer in the graph goes, once there's a lot of it.
        if known.len() > 4 * gitvolt_core::forge::mrs::PIPELINE_SHAS
            && let Some(g) = &tab.graph
        {
            known.retain(|sha, _| g.by_sha.contains_key(sha));
        }
        for sha in shas {
            match answer.pipelines.get(sha) {
                Some(new) => known.insert(sha.clone(), new.clone()),
                None if answer.error.is_none() => known.remove(sha),
                None => None,
            };
        }
        if put(&mut p.known, Rc::new(known)) {
            cx.notify();
        }
    }

    /// The pipeline of a commit whose row shows it, when it has a page.
    pub(crate) fn pipeline_url(&self, sha: &str) -> Option<String> {
        let tab = self.tabs.get(self.active)?;
        if hidden_columns(tab, &self.profile, &self.settings).contains(&Col::Pipeline) {
            return None;
        }
        let ix = *tab.graph.as_ref()?.by_sha.get(sha)?;
        tab.forge.pipelines.rows.get(ix).filter(|on| **on)?;
        tab.forge.pipelines.known.get(sha)?.web_url.clone()
    }

    /// The selected commit's (`commit.openPipeline`).
    pub(crate) fn selected_pipeline_url(&self) -> Option<String> {
        let tab = self.tabs.get(self.active)?;
        let row = tab.graph.as_ref()?.rows.get(tab.selected?)?;
        self.pipeline_url(row.id.as_ref())
    }

    /// The commit menu's Open pipeline, for a commit whose status shows.
    pub(crate) fn pipeline_row(&self, sha: &str, this: &WeakEntity<GitVolt>) -> Option<MenuRow> {
        let (url, w) = (self.pipeline_url(sha)?, this.clone());
        Some(MenuRow::action("commit.openPipeline", "Open pipeline", "workflow", OPEN_TIP, move |_, cx| {
            let url = url.clone();
            w.update(cx, |v, _| v.forge_open_url(url)).ok();
        }))
    }

    /// The column menu's rows for `pipelineColumn`, the chosen one checked; none without the column. Choosing what to
    /// show shows a hidden column too.
    pub(crate) fn pipeline_mode_rows(&self, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        if !self.tabs.get(self.active).is_some_and(|t| offered(t, &self.profile)) {
            return Vec::new();
        }
        let now = mode(&self.settings);
        MODES
            .into_iter()
            .map(|(m, name, label, tip)| {
                let weak = this.clone();
                let glyph = if m == now { "check" } else { "workflow" };
                MenuRow::action(format!("column.pipeline.{name}"), label, glyph, tip, move |_, cx| {
                    weak.update(cx, |v, cx| {
                        if m != Mode::Off {
                            v.show_column(Col::Pipeline, cx);
                        }
                        v.set_settings(|s| s["pipelineColumn"] = name.into(), cx);
                    })
                    .ok();
                })
            })
            .collect()
    }
}

pub(crate) const OPEN_TIP: &str = "Open the commit's pipeline or checks on its forge in the browser";

/// The open MRs'/PRs' heads the tab knows of.
fn open_heads(f: &TabForge) -> HashSet<&str> {
    let listed = f.list.iter().flat_map(|l| &l.mrs);
    f.by_ref
        .values()
        .chain(listed)
        .filter(|m| matches!(m.state, MrState::Open | MrState::Draft))
        .filter_map(|m| m.head_sha.as_deref())
        .collect()
}

/// A poll's part for the column: the commits on screen, by `ask`. The budget the answer came out of; `None`: nothing was
/// asked, or it failed.
pub(super) async fn poll(
    this: &WeakEntity<GitVolt>,
    tab: u32,
    ask: PipelineAsk,
    stops: bool,
    cx: &mut AsyncApp,
) -> Option<RateLimitState> {
    live(this, cx, tab, stops)?;
    let (api, rt, shas, project) = this
        .update(cx, |v, _| {
            let f = &v.tabs.iter().find(|t| t.id == tab)?.forge;
            Some((v.api.clone(), v.rt.clone(), f.pipelines.on_screen().to_vec(), f.pipelines.project))
        })
        .ok()??;
    if shas.is_empty() {
        return None;
    }
    let req = Request::ForgeCommitPipelines { repo: core_repo(tab), shas: shas.clone(), ask };
    let answer = super::ask::<CommitPipelines>(api, rt, req).await.ok()?;
    let rate = answer.rate_limit.clone();
    this.update(cx, |v, cx| v.pipelines_put(tab, project, &shas, answer, cx)).ok()?;
    rate
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{row, with_rows};
    use crate::model::{Chip, PIPELINE_W};
    use crate::ui::menu;
    use serde_json::json;
    use std::prelude::v1::test;

    const HEADER_Y: f32 = 30. + 34. + 44. + 8.;

    fn id(i: usize) -> String {
        format!("{i:040}")
    }

    fn found(status: PipelineStatus) -> CommitPipeline {
        CommitPipeline {
            status,
            web_url: Some("https://gitlab.example.com/group/project/-/pipelines/7".into()),
            name: Some("Nightly".into()),
            source: Some("schedule".into()),
            at: None,
            checks: None,
        }
    }

    fn remote_chip(name: &str, remote: &str, local: bool) -> Chip {
        let full = format!("refs/remotes/{remote}/{name}");
        Chip {
            name: name.to_string().into(),
            local,
            remote: true,
            remotes: vec![(remote.into(), full)],
            ..Default::default()
        }
    }

    /// 60 commits in a line: an unpushed local tip (0, 1), then `main` pushed to origin at 2 and `dev` at 20, a tag at
    /// 30; `upstream`, on another host, at 40.
    fn graph(v: &mut GitVolt) {
        let g = Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
        for (i, r) in g.rows.iter_mut().enumerate() {
            r.kind = NodeKind::Commit;
            r.parents = vec![id(i + 1)];
        }
        g.rows[0].chips = vec![Chip { name: "topic".into(), local: true, head: true, ..Default::default() }];
        g.rows[2].chips = vec![remote_chip("main", "origin", true)];
        g.rows[20].chips = vec![remote_chip("dev", "origin", false)];
        g.rows[30].chips = vec![Chip { name: "v1".into(), tag: true, ..Default::default() }];
        g.rows[40].chips = vec![remote_chip("main", "elsewhere", false)];
    }

    fn on_a_forge(v: &mut GitVolt, kind: &str) {
        let f = &mut v.tabs[0].forge;
        f.kind = serde_json::from_value(json!(kind)).unwrap();
        f.project = serde_json::from_value(json!({
            "kind": kind, "id": 42, "host": "gitlab.example.com", "path": "group/project", "name": "project",
            "owner": "group", "webUrl": "https://gitlab.example.com/group/project", "defaultBranch": "main",
            "cloneHttps": "", "cloneSsh": "", "forkOf": null, "updatedAt": null, "archived": false
        }))
        .unwrap();
        f.mapped = vec!["origin".into()];
        f.updated_at = Some(1);
        f.pipelines.changed();
    }

    type Fixture = (WindowHandle<GitVolt>, VisualTestContext, tokio::runtime::Runtime);

    fn fixture(cx: &mut TestAppContext, kind: &str) -> Fixture {
        let (window, mut cx, runtime) = with_rows(cx, 60);
        window
            .update(&mut cx, |v, _, cx| {
                graph(v);
                v.settings = json!({});
                on_a_forge(v, kind);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        (window, cx, runtime)
    }

    fn settle(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.executor().advance_clock(SETTLE);
        cx.run_until_parked();
    }

    fn asked(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) -> Vec<(PipelineAsk, Vec<String>)> {
        window.update(cx, |v, _, _| std::mem::take(&mut v.tabs[0].forge.pipelines.asked)).unwrap()
    }

    fn set_mode(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext, mode: &str) {
        window
            .update(cx, |v, _, cx| {
                v.settings["pipelineColumn"] = json!(mode);
                cx.notify();
            })
            .unwrap();
    }

    fn anchored(cx: &mut VisualTestContext, key: &str) -> Option<Bounds<Pixels>> {
        cx.update(|_, cx| {
            let ui = crate::ui::Ui::get(cx);
            ui.drawn(key).then(|| ui.anchor(key)).flatten()
        })
    }

    #[test]
    fn only_commits_a_forges_remote_has_are_asked_about() {
        let rows: Vec<_> = (0..6)
            .map(|i| crate::model::RowView { kind: NodeKind::Commit, parents: vec![id(i + 1)], ..row(i) })
            .collect();
        let mut g = crate::app::tests::graph_of(rows);
        let mapped = vec!["origin".to_string()];
        g.rows[0].kind = NodeKind::Wip;
        g.rows[1].chips = vec![Chip { name: "topic".into(), local: true, ..Default::default() }];
        g.rows[3].chips = vec![remote_chip("main", "origin", false)];
        g.rows[4].chips = vec![Chip { name: "old".into(), local: true, ..Default::default() }];
        let of = |heads: &[&str], all| status_rows(&g, &mapped, &heads.iter().copied().collect(), all);
        assert_eq!(of(&[], true), [false, false, false, true, true, true], "nothing above the remote's tip");
        assert_eq!(of(&[], false), [false, false, false, true, true, false], "a local branch at a pushed commit too");
        let head = id(2);
        assert_eq!(of(&[&head], false), [false, false, true, true, true, false], "an MR's head the forge named");
        assert_eq!(status_rows(&g, &["fork".to_string()], &HashSet::new(), true), [false; 6], "another host's remote");
    }

    #[gpui::test]
    fn the_rows_on_screen_are_asked_about_once_the_scrolling_settles(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = fixture(cx, "gitlab");
        assert!(asked(&window, &mut cx).is_empty(), "not at once");
        settle(&mut cx);
        assert_eq!(asked(&window, &mut cx), [(PipelineAsk::Due, vec![id(2), id(20)])]);
        for _ in 0..3 {
            window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
            settle(&mut cx);
        }
        assert!(asked(&window, &mut cx).is_empty(), "the same rows: nothing more");
        // Every commit; scrolled down and up again before it settles, then down.
        set_mode(&window, &mut cx, "all");
        settle(&mut cx);
        let first = asked(&window, &mut cx);
        assert_eq!((first.len(), first[0].1.first()), (1, Some(&id(2))), "the two unpushed ones aren't asked about");
        let to = |cx: &mut VisualTestContext, ix: usize| {
            window
                .update(cx, |v, _, cx| {
                    v.tabs[0].list.scroll_to_item_strict(ix, ScrollStrategy::Top);
                    cx.notify();
                })
                .unwrap();
            cx.run_until_parked();
        };
        to(&mut cx, 20);
        to(&mut cx, 5);
        to(&mut cx, 25);
        assert!(asked(&window, &mut cx).is_empty(), "still scrolling");
        settle(&mut cx);
        let down = asked(&window, &mut cx);
        assert_eq!(down.len(), 1);
        assert_eq!(down[0].1.first(), Some(&id(25)), "only what's on screen");
    }

    #[gpui::test]
    fn off_hidden_or_without_a_forge_nothing_is_asked_and_there_is_no_column(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = fixture(cx, "gitlab");
        settle(&mut cx);
        asked(&window, &mut cx);
        let no_column = |cx: &mut VisualTestContext| {
            window
                .read_with(cx, |v, _| hidden_columns(&v.tabs[0], &v.profile, &v.settings).contains(&Col::Pipeline))
                .unwrap()
        };
        assert!(!no_column(&mut cx));
        set_mode(&window, &mut cx, "off");
        settle(&mut cx);
        assert!(no_column(&mut cx) && asked(&window, &mut cx).is_empty());
        set_mode(&window, &mut cx, "all");
        window
            .update(&mut cx, |v, _, cx| {
                v.tabs[0].hidden_columns.insert(Col::Pipeline);
                cx.notify();
            })
            .unwrap();
        settle(&mut cx);
        assert!(no_column(&mut cx) && asked(&window, &mut cx).is_empty());
        window
            .update(&mut cx, |v, _, cx| {
                v.tabs[0].hidden_columns.clear();
                v.tabs[0].forge.project = None;
                cx.notify();
            })
            .unwrap();
        settle(&mut cx);
        assert!(no_column(&mut cx) && asked(&window, &mut cx).is_empty(), "its project can't be read");
    }

    /// Before the first poll, a remote on an account's host is enough; a remote machine's repository waits for its answer.
    #[gpui::test]
    fn the_column_is_there_before_the_forge_has_answered(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = with_rows(cx, 3);
        window
            .update(&mut cx, |v, _, _| {
                v.tabs[0].info = json!({ "remotes": [{ "name": "origin", "host": "gitlab.example.com" }] });
                assert!(!offered(&v.tabs[0], &json!({ "forgeAccounts": [{ "host": "github.com" }] })));
                let profile = json!({ "forgeAccounts": [{ "host": "gitlab.example.com:8443" }] });
                assert!(offered(&v.tabs[0], &profile));
                v.tabs[0].forge.updated_at = Some(1);
                assert!(!offered(&v.tabs[0], &profile), "the poll found no project");
            })
            .unwrap();
    }

    #[gpui::test]
    fn forgejo_is_asked_about_branch_tips_whatever_the_setting(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = fixture(cx, "forgejo");
        set_mode(&window, &mut cx, "all");
        settle(&mut cx);
        assert_eq!(asked(&window, &mut cx).last(), Some(&(PipelineAsk::Due, vec![id(2), id(20)])));
    }

    #[gpui::test]
    fn a_status_arrives_in_its_cell_and_nothing_moves(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = fixture(cx, "gitlab");
        settle(&mut cx);
        let key = format!("pipeline:{}", id(2));
        assert_eq!(anchored(&mut cx, &key), None, "blank until it's known");
        let before = anchored(&mut cx, "graph-pin");
        window
            .update(&mut cx, |v, _, cx| {
                let shas = vec![id(2), id(20)];
                let pipelines = HashMap::from([(id(2), found(PipelineStatus::Success))]);
                let answer = CommitPipelines { pipelines, error: None, rate_limit: None };
                let project = v.tabs[0].forge.pipelines.project;
                v.pipelines_put(1, project, &shas, answer, cx);
                // Another project's answer, late.
                let other = HashMap::from([(id(20), found(PipelineStatus::Failed))]);
                let answer = CommitPipelines { pipelines: other, error: None, rate_limit: None };
                v.pipelines_put(1, Some((ForgeKind::GitLab, 7)), &shas, answer, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let mark = anchored(&mut cx, &key).expect("its icon");
        assert!(mark.size.width <= px(PIPELINE_W) && anchored(&mut cx, "graph-pin") == before);
        assert_eq!(anchored(&mut cx, &format!("pipeline:{}", id(20))), None);
        // A press opens it: the row isn't selected. Its text is the tooltip's.
        cx.simulate_mouse_move(mark.center(), None, Modifiers::none());
        cx.simulate_mouse_down(mark.center(), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(mark.center(), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        window.read_with(&cx, |v, _| assert_eq!(v.tabs[0].selected, None)).unwrap();
        // A failed ask leaves what's shown; one that worked says the commit has none.
        let put = |cx: &mut VisualTestContext, error: Option<String>| {
            window
                .update(cx, |v, _, cx| {
                    let project = v.tabs[0].forge.pipelines.project;
                    let answer = CommitPipelines { pipelines: HashMap::new(), error, rate_limit: None };
                    v.pipelines_put(1, project, &[id(2)], answer, cx);
                    v.tabs[0].forge.pipelines.known.contains_key(&id(2))
                })
                .unwrap()
        };
        assert!(put(&mut cx, Some("offline".into())));
        assert!(!put(&mut cx, None));
    }

    #[gpui::test]
    fn the_menu_and_the_palette_open_the_selected_commits_pipeline(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = fixture(cx, "gitlab");
        settle(&mut cx);
        window
            .update(&mut cx, |v, _, cx| {
                let p = &mut v.tabs[0].forge.pipelines;
                p.known = Rc::new(HashMap::from([(id(2), found(PipelineStatus::Failed))]));
                let weak = cx.weak_entity();
                assert!(v.pipeline_row(&id(2), &weak).is_some() && v.pipeline_row(&id(20), &weak).is_none());
                assert_eq!(v.selected_pipeline_url(), None);
                v.tabs[0].selected = Some(2);
                assert!(v.selected_pipeline_url().unwrap().ends_with("/-/pipelines/7"));
                v.settings["pipelineColumn"] = json!("off");
                assert_eq!(v.selected_pipeline_url(), None, "no column, no row");
            })
            .unwrap();
    }

    #[gpui::test]
    fn the_header_menu_chooses_the_commits_and_shows_a_hidden_column(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = fixture(cx, "gitlab");
        window.update(&mut cx, |v, _, _| v.tabs[0].hidden_columns.insert(Col::Pipeline)).unwrap();
        cx.run_until_parked();
        let at = point(px(1100.), px(HEADER_Y));
        let open = |cx: &mut VisualTestContext| {
            cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
            cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
            let rows = cx.update(|_, cx| menu::shown(cx));
            rows[0].iter().map(|r| r.trim_start_matches('*').to_string()).collect::<Vec<_>>()
        };
        let rows = open(&mut cx);
        assert_eq!(rows[2..4], ["Hide Commit date / time", "Show Pipeline status"], "in the columns' order");
        assert_eq!(rows[rows.len() - 3..], MODES.map(|m| m.2.to_string()));
        // Up from the first row: the last, All visible commits.
        cx.simulate_keystrokes("up enter");
        cx.run_until_parked();
        window
            .read_with(&cx, |v, _| {
                assert_eq!(mode(&v.settings), Mode::All);
                assert!(!v.tabs[0].hidden_columns.contains(&Col::Pipeline));
            })
            .unwrap();
        assert_eq!(open(&mut cx)[3], "Hide Pipeline status");
        cx.simulate_keystrokes("up up up enter");
        cx.run_until_parked();
        window.read_with(&cx, |v, _| assert_eq!(mode(&v.settings), Mode::Off)).unwrap();
        assert!(!open(&mut cx).iter().any(|r| r.ends_with("Hide Pipeline status")), "off: no column to hide");
    }

    #[gpui::test]
    fn a_running_one_on_screen_is_what_the_poller_follows(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = fixture(cx, "gitlab");
        settle(&mut cx);
        window
            .update(&mut cx, |v, _, _| {
                let p = &mut v.tabs[0].forge.pipelines;
                assert!(p.running().is_empty());
                p.known = Rc::new(HashMap::from([
                    (id(2), found(PipelineStatus::Success)),
                    (id(20), found(PipelineStatus::Pending)),
                    (id(50), found(PipelineStatus::Running)),
                ]));
                assert_eq!(p.running(), [format!("c:{}", id(20))], "not one that isn't on screen");
            })
            .unwrap();
        // Under an open file nothing of the graph is on screen; back from it, its rows are asked about again.
        asked(&window, &mut cx);
        let open = |cx: &mut VisualTestContext, on: bool| {
            window
                .update(cx, |v, _, cx| {
                    v.tabs[0].diff = on.then(|| crate::app::tests::unsaved_file(cx));
                    cx.notify();
                })
                .unwrap();
            settle(cx);
            window.read_with(cx, |v, _| v.tabs[0].forge.pipelines.running().len()).unwrap()
        };
        assert_eq!((open(&mut cx, true), asked(&window, &mut cx).len()), (0, 0));
        assert_eq!((open(&mut cx, false), asked(&window, &mut cx).len()), (1, 1));
        set_mode(&window, &mut cx, "off");
        cx.run_until_parked();
        window.read_with(&cx, |v, _| assert!(v.tabs[0].forge.pipelines.running().is_empty())).unwrap();
    }

    /// Two unpushed commits, then each status in turn and a commit without a pipeline, the third row selected.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    #[ignore = "pixels: just visual"]
    fn golden_the_pipeline_status_column(cx: &mut TestAppContext) {
        use crate::visual::pixels::{assert_golden, at_scale, region, shot, with_renderer};
        with_renderer(cx, |cx| {
            let (window, mut cx, _runtime) = fixture(cx, "gitlab");
            set_mode(&window, &mut cx, "all");
            window
                .update(&mut cx, |v, _, _| {
                    use PipelineStatus::*;
                    let each = [Success, Failed, Running, Pending, Manual, Canceled];
                    let known = each.into_iter().enumerate().map(|(i, s)| (id(i + 2), found(s))).collect();
                    v.tabs[0].forge.pipelines.known = Rc::new(known);
                    v.tabs[0].selected = Some(2);
                })
                .unwrap();
            at_scale(&mut cx);
            let list = window.read_with(&cx, |v, _| v.tabs[0].list.0.borrow().base_handle.bounds()).unwrap();
            let (x, y) = (list.origin.x.as_f32(), list.origin.y.as_f32() - crate::table::HEADER_H);
            let h = crate::table::HEADER_H + crate::metrics::row_h() * 9.;
            assert_golden("pipeline-column", &region(&shot(&mut cx), (x, y, list.size.width.as_f32(), h)));
        });
    }

    /// Pipeline status first and SHA before the message: the header, the labels' lines to their nodes, a selected row's
    /// ground on both sides of the graph, a WIP row and a ⋮ row.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    #[ignore = "pixels: just visual"]
    fn golden_the_columns_in_another_order(cx: &mut TestAppContext) {
        use crate::visual::pixels::{assert_golden, at_scale, region, shot, with_renderer};
        with_renderer(cx, |cx| {
            let (window, mut cx, _runtime) = fixture(cx, "gitlab");
            window
                .update(&mut cx, |v, _, cx| {
                    // Its weak hold on the graph.
                    v.tabs[0].forge.pipelines.rows_for = None;
                    let g = Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
                    g.rows[1].kind = NodeKind::Wip;
                    g.rows[1].wip = Some(crate::model::WipCounts { modified: 2, added: 1, ..Default::default() });
                    g.rows[4].kind = NodeKind::Collapsed;
                    let (key, branch) = (String::new(), "dev".to_string());
                    g.rows[4].collapsed = Some(crate::model::Collapsed { key, branch, count: 4, authors: 2 });
                    let passed = HashMap::from([(id(2), found(PipelineStatus::Success))]);
                    v.tabs[0].forge.pipelines.known = Rc::new(passed);
                    v.tabs[0].selected = Some(2);
                    // Not through the settings, whose effects (the editors' font) would outlast this test.
                    let order = json!(["pipeline", "labels", "graph", "sha", "author", "message", "date"]);
                    v.column_order = crate::model::ColumnOrder::read(&order);
                    cx.notify();
                })
                .unwrap();
            at_scale(&mut cx);
            let list = window.read_with(&cx, |v, _| v.tabs[0].list.0.borrow().base_handle.bounds()).unwrap();
            let (x, y) = (list.origin.x.as_f32(), list.origin.y.as_f32() - crate::table::HEADER_H);
            let h = crate::table::HEADER_H + crate::metrics::row_h() * 7.;
            assert_golden("column-order", &region(&shot(&mut cx), (x, y, list.size.width.as_f32(), h)));
        });
    }
}

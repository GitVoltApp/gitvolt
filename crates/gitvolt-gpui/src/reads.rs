//! The core reads a tab or a panel needs together, asked together: on a remote repository each one waits a round trip
//! (docs/decisions/remote-agent.md), so one after another they add up. Each read keeps its own answer and failure; the
//! callers drop what lands for a tab or a row no longer shown, as before.

use futures::future::BoxFuture;
use gitvolt_core::api::{Api, GraphAnswer, Request};
use gitvolt_core::diff::DiffSpec;
use gitvolt_core::error::GbError;
use gitvolt_core::settings::PinSetting;
use gitvolt_graph::{GraphPayload, ViewSpec, apply_delta};
use serde_json::Value;
use std::sync::Arc;

/// What the reads ask: the in-process `Api`, or a test's fake.
pub(crate) trait Core: Send + Sync + 'static {
    fn dispatch(&self, req: Request) -> BoxFuture<'_, Result<Value, GbError>>;
    fn graph(&self, ask: GraphAsk) -> BoxFuture<'_, Result<GraphAnswer, GbError>>;
}

impl Core for Api {
    fn dispatch(&self, req: Request) -> BoxFuture<'_, Result<Value, GbError>> {
        Box::pin(Api::dispatch(self, req))
    }

    fn graph(&self, a: GraphAsk) -> BoxFuture<'_, Result<GraphAnswer, GbError>> {
        Box::pin(self.graph_since(a.repo, Some(a.limit), a.pin, a.active, a.view, a.shown, a.since))
    }
}

/// A tab's graph read (`Api::graph_since`).
#[derive(Clone, Debug)]
pub(crate) struct GraphAsk {
    pub(crate) repo: u32,
    pub(crate) limit: u32,
    pub(crate) pin: Option<PinSetting>,
    pub(crate) active: Option<String>,
    pub(crate) view: Option<ViewSpec>,
    pub(crate) shown: bool,
    pub(crate) since: u32,
}

/// The graph payload a tab holds and its version, the `since` of its next read (0: none the core knows of).
pub(crate) type Held = (u32, Arc<GraphPayload>);

/// Opening `path`: the repository, then its watch, which runs on its own: the tab's first graph waits for the watch's
/// first status anyway (`watch_settled`), so the tab reads at once. `then` runs before the watch is asked, with the
/// repository's id and worktree. A watch that fails leaves the tab read unwatched, as a restored tab's (`watch_one`).
pub(crate) async fn open<C: Core>(core: &Arc<C>, path: String, then: impl FnOnce(u32, &str)) -> Result<Value, GbError> {
    let v = core.dispatch(Request::OpenRepo { path }).await?;
    let repo = crate::app::core_repo(v["id"].as_u64().unwrap_or(0) as u32);
    then(repo, v["worktree"].as_str().unwrap_or_default());
    let watch = core.clone();
    tokio::spawn(async move {
        if let Err(e) = watch.dispatch(Request::WatchRepo { repo }).await {
            eprintln!("Couldn't watch repository {repo}: {}", e.message);
        }
    });
    Ok(v)
}

/// A tab's reload: its graph (`graph`) and, unless the last one does (`cached`), its sidebar. The sidebar comes back
/// with whether it's a fresh read.
pub(crate) async fn tab<C: Core + ?Sized>(
    core: &C,
    ask: GraphAsk,
    held: Option<Held>,
    cached: Option<Value>,
) -> Result<(Held, Value, Option<Value>), GbError> {
    let repo = ask.repo;
    let sidebar = async {
        match cached {
            Some(s) => Ok((s, None)),
            None => core.dispatch(Request::Sidebar { repo }).await.map(|s| (s.clone(), Some(s))),
        }
    };
    let (graph, sidebar) = futures::join!(graph(core, ask, held), sidebar);
    let (sidebar, fresh) = sidebar?;
    Ok((graph?, sidebar, fresh))
}

/// The graph, as only what changed since the payload `held` when the core still keeps it (`readGraph` in
/// `ui/src/app/runtime.ts`).
pub(crate) async fn graph<C: Core + ?Sized>(core: &C, ask: GraphAsk, held: Option<Held>) -> Result<Held, GbError> {
    let since = held.as_ref().map_or(0, |h| h.0);
    if let Some(got) = of_answer(core.graph(GraphAsk { since, ..ask.clone() }).await?, held.as_ref()) {
        return Ok(got);
    }
    // A delta that doesn't fit what's held (from a version another read replaced meanwhile): the whole graph.
    of_answer(core.graph(GraphAsk { since: 0, ..ask }).await?, None)
        .ok_or_else(|| GbError::other("a graph read holding no version was answered with a delta"))
}

/// The payload an answer stands for, given the one held: the whole one, or `held` changed by the delta. `None`: a
/// delta that doesn't fit `held`.
pub(crate) fn of_answer(answer: GraphAnswer, held: Option<&Held>) -> Option<Held> {
    match answer {
        GraphAnswer::Full { version, graph } => Some((version, graph)),
        GraphAnswer::Delta(d) => {
            let (_, old) = held.filter(|(v, _)| *v == d.since)?;
            Some((d.version, Arc::new(apply_delta(old, &d)?)))
        }
    }
}

/// The WIP panel's lists for `worktree` (unstaged, staged), the staging tools' state and the commit identity. A list's
/// failure is the read's; the other two leave theirs out.
pub(crate) async fn wip<C: Core + ?Sized>(
    core: &C,
    repo: u32,
    worktree: &str,
) -> Result<(Value, Value, Option<Value>, Option<Value>), GbError> {
    let list =
        |staged| core.dispatch(Request::FileList { repo, spec: DiffSpec::Wip { worktree: worktree.into(), staged } });
    let (unstaged, staged, staging, identity) = futures::join!(
        list(false),
        list(true),
        core.dispatch(Request::StagingState { repo, worktree: worktree.into() }),
        core.dispatch(Request::CommitIdentity { repo, worktree: worktree.into() }),
    );
    Ok((unstaged?, staged?, staging.ok(), identity.ok()))
}

/// The commit panel's: commit `id`'s details and message (one failing fails both), and its files against `parent`.
pub(crate) async fn commit<C: Core + ?Sized>(
    core: &C,
    repo: u32,
    id: &str,
    parent: u32,
) -> (Result<(Value, Value), GbError>, Result<Value, GbError>) {
    let (details, message, files) = futures::join!(
        core.dispatch(Request::CommitDetails { repo, id: id.into() }),
        core.dispatch(Request::CommitMessage { repo, id: id.into() }),
        core.dispatch(Request::FileList { repo, spec: DiffSpec::Commit { id: id.into(), parent } }),
    );
    (details.and_then(|d| Ok((d, message?))), files)
}

/// A neighbour's read ahead: its details, and its signature checked once they say it's signed (the core keeps the
/// answer); `whole`, its message and files too. `None` if a read failed.
pub(crate) async fn near<C: Core + ?Sized>(
    core: &C,
    repo: u32,
    id: &str,
    whole: bool,
) -> Option<(Value, Option<(Value, Value)>)> {
    let details = async {
        let details = core.dispatch(Request::CommitDetails { repo, id: id.into() }).await.ok()?;
        if details["signed"] == true {
            let _ = core.dispatch(Request::Signature { repo, id: id.into() }).await;
        }
        Some(details)
    };
    if !whole {
        return details.await.map(|d| (d, None));
    }
    let (details, message, files) = futures::join!(
        details,
        core.dispatch(Request::CommitMessage { repo, id: id.into() }),
        core.dispatch(Request::FileList { repo, spec: DiffSpec::Commit { id: id.into(), parent: 0 } }),
    );
    Some((details?, Some((message.ok()?, files.ok()?))))
}

#[cfg(test)]
mod tests;

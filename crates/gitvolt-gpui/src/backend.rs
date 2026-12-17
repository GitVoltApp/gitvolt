//! Where a tab's requests go (docs/decisions/remote-agent.md, "Where the boundary is"): the core in this process, or a
//! remote agent over its pipe (`gitvolt_remote::AgentClient`). `Backends` is what the views ask, as they asked the `Api`:
//! a request about a repository goes to that repository's backend, its id put in the agent's numbering on the way out
//! and the agent's events' put back in the app's on the way in; everything else (settings, the forge, openers, updates)
//! stays here. The forge's requests on a remote repository run here too, reading its remotes and refs through the agent
//! (`gitvolt_core::api::RepoFacts`).

use crate::reads::{Core, GraphAsk};
use futures::future::BoxFuture;
use gitvolt_core::api::{Api, FactsAsk, GraphAnswer, Reply, RepoFacts, Request};
use gitvolt_core::error::GbError;
use gitvolt_core::events::AppEvent;
use gitvolt_remote::{AgentClient, AgentSettings, Call, CallHandler, Control};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::broadcast;

/// The app's ids for remote repositories start here, within a tab id's core bits (`app::CORE_BITS`): the core in this
/// process numbers its own from 1, and never gets near.
pub(crate) const REMOTE_REPOS: u32 = 1 << 19;
/// A connection's ops and credential prompts, which its agent numbers from 1 as the core here does, carry the
/// connection's number from this bit up.
const OP_BITS: u32 = 40;

/// What starts a remote agent and connects to it, given the welcome's settings and the app's answers to the agent's
/// calls: its client, and the process to keep (`ssh`'s, `docker exec`'s). The connection form's is
/// `gitvolt_remote::bootstrap::start(…)`'s `Remote`; `spawn_connector` starts a command that is the agent.
pub(crate) type Connector = Box<
    dyn FnOnce(
            AgentSettings,
            CallHandler,
        ) -> BoxFuture<'static, Result<(AgentClient, Option<tokio::process::Child>), GbError>>
        + Send,
>;

/// A `Connector` for a command whose stdin and stdout are the agent's (`AgentClient::spawn`): the built agent in tests.
#[cfg_attr(not(all(test, unix)), allow(dead_code, reason = "the agent-over-a-pipe test's; the app's is the bootstrap"))]
pub(crate) fn spawn_connector(mut cmd: tokio::process::Command) -> Connector {
    Box::new(move |settings, calls| {
        Box::pin(async move {
            let (client, child) = AgentClient::spawn(&mut cmd, settings, calls).await?;
            Ok((client, Some(child)))
        })
    })
}

/// Every backend the tabs have: the core here, and the agents connected.
pub(crate) struct Backends {
    local: Arc<Api>,
    remote: RwLock<Remotes>,
    /// The agents' events, in the app's ids (`Backends::remote_events`).
    events: broadcast::Sender<AppEvent>,
}

#[derive(Default)]
struct Remotes {
    /// By connection number.
    conns: HashMap<u32, Arc<Connection>>,
    /// The app's id for a remote repository: its connection, and the agent's id.
    repos: HashMap<u32, (Arc<Connection>, u32)>,
    next_repo: u32,
    next_conn: u32,
}

/// One agent, and what the app knows of it.
pub(crate) struct Connection {
    number: u32,
    /// The machine it runs on, as the tab says it before the path (`host:path`).
    pub(crate) label: String,
    client: AgentClient,
    /// The agent's process (`ssh …`, the built agent in tests): dropping it ends the agent.
    _child: Mutex<Option<tokio::process::Child>>,
    /// The agent's repository ids, to the app's.
    to_app: Mutex<HashMap<u32, u32>>,
}

/// A tab's backend: the core here, or an agent and the repository's id there.
#[derive(Clone)]
pub(crate) enum Backend {
    Local(Arc<Api>),
    Remote(Arc<Connection>, u32),
}

impl Backends {
    pub(crate) fn new(local: Arc<Api>) -> Self {
        Self { local, remote: RwLock::new(Remotes::default()), events: broadcast::channel(1024).0 }
    }

    fn remotes(&self) -> std::sync::RwLockReadGuard<'_, Remotes> {
        self.remote.read().unwrap_or_else(|e| e.into_inner())
    }

    fn remotes_mut(&self) -> std::sync::RwLockWriteGuard<'_, Remotes> {
        self.remote.write().unwrap_or_else(|e| e.into_inner())
    }

    /// The backend of the repository the app knows by `repo` (a core id, `app::core_repo`).
    pub(crate) fn of(&self, repo: u32) -> Backend {
        match self.remotes().repos.get(&repo) {
            Some((conn, id)) => Backend::Remote(conn.clone(), *id),
            None => Backend::Local(self.local.clone()),
        }
    }

    /// The machine a remote repository is on (`Connection::label`); `None` for one here.
    pub(crate) fn remote_label(&self, repo: u32) -> Option<String> {
        self.remotes().repos.get(&repo).map(|(c, _)| c.label.clone())
    }

    /// How large a remote repository's preview (an image, a PDF, a video) comes by itself, in bytes (Settings'
    /// `remotePreviewKb`); past it, it waits for a click. `None` for a repository here.
    pub(crate) fn preview_limit(&self, repo: u32) -> Option<u64> {
        self.remote_label(repo)?;
        Some(u64::from(self.local.store().with_settings(|s| s.remote_preview_kb)) * 1024)
    }

    /// `Api::dispatch`, wherever the request's repository is.
    pub(crate) async fn dispatch(&self, req: Request) -> Result<Value, GbError> {
        match self.route(req)? {
            Routed::Local(req) => {
                // What the agents' cores read of the settings and the profile (`AgentSettings`) may have changed.
                let resend = matches!(
                    req,
                    Request::SaveSettings { .. }
                        | Request::SaveProfile { .. }
                        | Request::SwitchProfile { .. }
                        | Request::AddForgeAccount { .. }
                        | Request::RemoveForgeAccount { .. }
                ) && !self.remotes().conns.is_empty();
                let answer = self.local.dispatch(req).await;
                if resend && answer.is_ok() {
                    self.settings_changed();
                }
                answer
            }
            Routed::Remote(conn, json) => conn.dispatch(&json).await,
            Routed::All(req) => {
                let conns: Vec<_> = self.remotes().conns.values().cloned().collect();
                for conn in conns {
                    if let Err(e) = conn.client.dispatch(&req).await {
                        eprintln!("{} on {}: {}", method_of(&req), conn.label, e.message);
                    }
                }
                self.local.dispatch(req).await
            }
        }
    }

    /// `Api::call`: a reply of bytes too (`blobBytes`).
    pub(crate) async fn call(&self, req: Request) -> Result<Reply, GbError> {
        match self.route(req)? {
            Routed::Local(req) | Routed::All(req) => self.local.call(req).await,
            Routed::Remote(conn, json) => match conn.client.call(&json).await? {
                Reply::Json(mut v) => {
                    conn.ops_in_reply(&mut v);
                    Ok(Reply::Json(v))
                }
                bytes => Ok(bytes),
            },
        }
    }

    /// `Api::show_worktree`: on a remote repository, a control to its agent.
    pub(crate) fn show_worktree(&self, repo: u32, worktree: &str) {
        match self.of(repo) {
            Backend::Local(api) => api.show_worktree(repo, worktree),
            Backend::Remote(conn, id) => {
                if let Err(e) = conn.client.control(&Control::ShowWorktree { repo: id, worktree: worktree.into() }) {
                    eprintln!("showWorktree on {}: {}", conn.label, e.message);
                }
            }
        }
    }

    /// The core's events here (`Api::subscribe`); the agents' are `remote_events`.
    pub(crate) fn subscribe(&self) -> broadcast::Receiver<AppEvent> {
        self.local.subscribe()
    }

    /// Every agent's events, their repositories, ops and prompts in the app's ids.
    pub(crate) fn remote_events(&self) -> broadcast::Receiver<AppEvent> {
        self.events.subscribe()
    }

    /// Where `req` goes, as it goes there. Without a connection, everything is the core's here, as it was.
    fn route(&self, mut req: Request) -> Result<Routed, GbError> {
        let remotes = self.remotes();
        if remotes.conns.is_empty() || req.desktop_only() {
            return Ok(Routed::Local(req));
        }
        match &mut req {
            Request::UnwatchAll | Request::ReleaseAll | Request::ReleaseRepo { .. } => return Ok(Routed::All(req)),
            Request::CancelOp { op: id }
            | Request::AuthAnswer { prompt: id, .. }
            | Request::AuthUseSsh { prompt: id } => {
                let conn = (*id >> OP_BITS) as u32;
                return Ok(match remotes.conns.get(&conn) {
                    Some(c) if conn != 0 => {
                        *id &= (1 << OP_BITS) - 1;
                        Routed::Remote(c.clone(), serde_json::to_value(&req).map_err(json_err)?)
                    }
                    _ => Routed::Local(req),
                });
            }
            _ => {}
        }
        let mut json = serde_json::to_value(&req).map_err(json_err)?;
        let repo = json["params"]["repo"].as_u64().and_then(|r| u32::try_from(r).ok());
        match repo.and_then(|r| remotes.repos.get(&r)) {
            Some((conn, id)) => {
                json["params"]["repo"] = (*id).into();
                Ok(Routed::Remote(conn.clone(), json))
            }
            None => Ok(Routed::Local(req)),
        }
    }

    /// The connection to the machine `label` names: the one already open to it, else what `connect` starts (the
    /// bootstrap; the built agent in tests). Its tabs share it, as a machine's agent watches and queues for all of them.
    pub(crate) async fn connect(&self, label: &str, connect: Connector) -> Result<Arc<Connection>, GbError> {
        if let Some(c) = self.remotes().conns.values().find(|c| c.label == label) {
            return Ok(c.clone());
        }
        let (client, child) = connect(self.agent_settings(), self.calls()).await?;
        Ok(self.adopt(label, client, child))
    }

    /// A connected agent's client, as a connection of the app's (`connect`; a test's fake agent over a pipe).
    pub(crate) fn adopt(
        &self,
        label: &str,
        client: AgentClient,
        child: Option<tokio::process::Child>,
    ) -> Arc<Connection> {
        let conn = {
            let mut remotes = self.remotes_mut();
            remotes.next_conn += 1;
            let conn = Arc::new(Connection {
                number: remotes.next_conn,
                label: label.into(),
                client,
                _child: Mutex::new(child),
                to_app: Mutex::new(HashMap::new()),
            });
            remotes.conns.insert(conn.number, conn.clone());
            conn
        };
        let (events, mut rx) = (self.events.clone(), conn.client.subscribe());
        let pump = Arc::downgrade(&conn);
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(e) => {
                        let Some(conn) = pump.upgrade() else { return };
                        if let Some(e) = conn.event_in(e) {
                            let _ = events.send(e);
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        conn
    }

    /// Opens `path` on `conn`'s machine, as `openRepo` does here: the answer's `id` is the app's for it, the same each
    /// time, and the forge's requests on it read it through the agent.
    pub(crate) async fn open_remote(&self, conn: &Arc<Connection>, path: String) -> Result<Value, GbError> {
        let mut v = conn.client.dispatch(&Request::OpenRepo { path }).await?;
        let id =
            v["id"].as_u64().and_then(|i| u32::try_from(i).ok()).ok_or_else(|| GbError::other("openRepo: no id"))?;
        // Under the lock: two tabs opening the same repository at once get the same id.
        let (app, new) = {
            let mut remotes = self.remotes_mut();
            let mut to_app = conn.to_app.lock().unwrap_or_else(|e| e.into_inner());
            match to_app.get(&id) {
                Some(app) => (*app, false),
                None => {
                    let app = REMOTE_REPOS + remotes.next_repo;
                    remotes.next_repo += 1;
                    remotes.repos.insert(app, (conn.clone(), id));
                    to_app.insert(id, app);
                    (app, true)
                }
            }
        };
        if new {
            let key = format!("{}:{}", conn.label, v["path"].as_str().unwrap_or_default());
            self.local.set_repo_facts(app, Some(Arc::new(AgentFacts { conn: conn.clone(), repo: id, key })));
        }
        v["id"] = app.into();
        Ok(v)
    }

    /// The settings the agents' cores read, from the profile and settings here.
    fn agent_settings(&self) -> AgentSettings {
        let store = self.local.store();
        AgentSettings::of(&store.with_settings(Clone::clone), &store.with_profile(Clone::clone))
    }

    /// Settings › Git or the profile's accounts changed: every agent gets them, for its next request.
    pub(crate) fn settings_changed(&self) {
        let settings = self.agent_settings();
        for conn in self.remotes().conns.values() {
            if let Err(e) = conn.client.set_settings(settings.clone()) {
                eprintln!("settings to {}: {}", conn.label, e.message);
            }
        }
    }

    /// What the agents ask the app: an HTTPS prompt's "Use SSH instead" asks the forge here for the project's SSH URL.
    fn calls(&self) -> CallHandler {
        let local = self.local.clone();
        Arc::new(move |call| {
            let local = local.clone();
            Box::pin(async move {
                match call {
                    Call::ForgeSshUrl { url } => Ok(local.forge_ssh_url(&url).await.map_or(Value::Null, Value::from)),
                }
            })
        })
    }
}

enum Routed {
    Local(Request),
    /// To this agent, as JSON with its ids.
    Remote(Arc<Connection>, Value),
    /// To every backend; the answer is the core's here.
    All(Request),
}

fn json_err(e: serde_json::Error) -> GbError {
    GbError::other(format!("a request for the remote agent: {e}"))
}

fn method_of(req: &Request) -> String {
    serde_json::to_value(req).ok().and_then(|v| v["method"].as_str().map(str::to_string)).unwrap_or_default()
}

impl Connection {
    async fn dispatch(&self, json: &Value) -> Result<Value, GbError> {
        let mut v = self.client.dispatch(json).await?;
        self.ops_in_reply(&mut v);
        Ok(v)
    }

    /// An op id of this agent's, in the app's numbering.
    fn op_in(&self, op: u64) -> u64 {
        op | (u64::from(self.number) << OP_BITS)
    }

    /// The ops a reply names (a push's, a pull's, the queue's), in the app's numbering.
    fn ops_in_reply(&self, v: &mut Value) {
        let mut shift = |o: &mut Value| {
            if let Some(op) = o.get("op").and_then(Value::as_u64) {
                o["op"] = self.op_in(op).into();
            }
        };
        shift(v);
        if let Some(running) = v.get_mut("running").filter(|r| r.is_object()) {
            shift(running);
        }
        if let Some(queued) = v.get_mut("queued").and_then(Value::as_array_mut) {
            queued.iter_mut().for_each(&mut shift);
        }
    }

    /// An event of this agent's, in the app's ids; `None` for a repository no tab opened through the app.
    fn event_in(&self, mut e: AppEvent) -> Option<AppEvent> {
        let to_app = self.to_app.lock().unwrap_or_else(|e| e.into_inner());
        let repo = |r: &mut u32| -> Option<()> {
            *r = *to_app.get(r)?;
            Some(())
        };
        let some_repo = |r: &mut Option<u32>| -> Option<()> {
            match r {
                Some(id) => {
                    *id = *to_app.get(id)?;
                    Some(())
                }
                None => Some(()),
            }
        };
        match &mut e {
            AppEvent::RepoChanged { repo: r, .. }
            | AppEvent::RefsUpdated { repo: r }
            | AppEvent::JournalChanged { repo: r, .. } => repo(r)?,
            AppEvent::QueueChanged { repo: r, running, queued, .. } => {
                repo(r)?;
                for item in running.iter_mut().chain(queued.iter_mut()) {
                    item.op = self.op_in(item.op);
                }
            }
            AppEvent::OpStarted { op, repo: r, .. } | AppEvent::OpFinished { op, repo: r, .. } => {
                some_repo(r)?;
                *op = self.op_in(*op);
            }
            AppEvent::OpProgress { op, .. }
            | AppEvent::OpRemote { op, .. }
            | AppEvent::OpOutput { op, .. }
            | AppEvent::OpStashStep { op, .. } => *op = self.op_in(*op),
            AppEvent::AuthWaiting { prompt, op, repo: r, .. } => {
                some_repo(r)?;
                *prompt = self.op_in(*prompt);
                *op = self.op_in(*op);
            }
            AppEvent::AuthResolved { prompt } => *prompt = self.op_in(*prompt),
            // The app's alone: an agent has no launches or updates.
            AppEvent::OpenRequested { .. } | AppEvent::UpdateChanged { .. } => return None,
        }
        Some(e)
    }
}

impl Backend {
    fn agent_graph(id: u32, ask: GraphAsk) -> Request {
        Request::Graph {
            repo: id,
            limit: Some(ask.limit),
            pin: ask.pin,
            rescan: None,
            active: ask.active,
            view: ask.view,
            since: Some(ask.since),
        }
    }
}

impl Core for Backend {
    fn dispatch(&self, req: Request) -> BoxFuture<'_, Result<Value, GbError>> {
        match self {
            Backend::Local(api) => Box::pin(api.dispatch(req)),
            Backend::Remote(conn, id) => Box::pin(async move {
                let mut json = serde_json::to_value(&req).map_err(json_err)?;
                if json["params"].get("repo").is_some() {
                    json["params"]["repo"] = (*id).into();
                }
                conn.dispatch(&json).await
            }),
        }
    }

    fn graph(&self, ask: GraphAsk) -> BoxFuture<'_, Result<GraphAnswer, GbError>> {
        match self {
            Backend::Local(api) => Core::graph(&**api, ask),
            // Always the versioned read: after the first, a reload is only what changed.
            Backend::Remote(conn, id) => Box::pin(async move {
                let v = conn.client.dispatch(&Self::agent_graph(*id, ask)).await?;
                let reply: gitvolt_graph::GraphReply = serde_json::from_value(v)
                    .map_err(|e| GbError::other(format!("the remote agent's graph isn't readable: {e}")))?;
                Ok(reply.into())
            }),
        }
    }
}

impl Core for Backends {
    fn dispatch(&self, req: Request) -> BoxFuture<'_, Result<Value, GbError>> {
        Box::pin(Backends::dispatch(self, req))
    }

    fn graph(&self, ask: GraphAsk) -> BoxFuture<'_, Result<GraphAnswer, GbError>> {
        let backend = self.of(ask.repo);
        Box::pin(async move { backend.graph(ask).await })
    }
}

/// A remote repository's facts, for the forge here: its agent answers them.
struct AgentFacts {
    conn: Arc<Connection>,
    repo: u32,
    /// `host:path`, where the profile keeps its settings.
    key: String,
}

impl RepoFacts for AgentFacts {
    fn key(&self) -> String {
        self.key.clone()
    }

    fn ask(&self, ask: FactsAsk) -> BoxFuture<'_, Result<Value, GbError>> {
        Box::pin(async move { self.conn.client.dispatch(&Request::ForgeFacts { repo: self.repo, ask }).await })
    }
}

#[cfg(test)]
mod tests;

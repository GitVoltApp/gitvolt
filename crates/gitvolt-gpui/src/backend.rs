//! Where a tab's requests go (docs/decisions/remote-agent.md, "Where the boundary is"): the core in this process, or a
//! remote agent over its pipe (`gitvolt_remote::AgentClient`). `Backends` is what the views ask, as they asked the `Api`:
//! a request about a repository goes to that repository's backend, its id put in the agent's numbering on the way out
//! and the agent's events' put back in the app's on the way in; everything else (settings, the forge, openers, updates)
//! stays here. The forge's requests on a remote repository run here too, reading its remotes and refs through the agent
//! (`gitvolt_core::api::RepoFacts`).
//!
//! A connection whose pipe drops (the link, the agent's crash) connects again by itself, with a growing pause between
//! tries, and opens its repositories again under the same app ids: the tabs keep their state and read again. After a few
//! failed tries it waits for "Reconnect" (`ConnState`).

use crate::reads::{Core, GraphAsk};
use futures::future::BoxFuture;
use gitvolt_core::api::{Api, FactsAsk, GraphAnswer, Reply, RepoFacts, Request};
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::events::{AppEvent, ChangeKind};
use gitvolt_remote::bootstrap::{AgentSource, BootError, BootOptions, Progress, Transport};
use gitvolt_remote::{AgentClient, AgentSettings, Call, CallHandler, Control};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;
use tokio::sync::broadcast;

/// The app's ids for remote repositories start here, within a tab id's core bits (`app::CORE_BITS`): the core in this
/// process numbers its own from 1, and never gets near.
pub(crate) const REMOTE_REPOS: u32 = 1 << 19;
/// A connection's ops and credential prompts, which its agent numbers from 1 as the core here does, carry the
/// connection's number from this bit up.
const OP_BITS: u32 = 40;

/// The tries a dropped connection makes by itself before it waits for "Reconnect", and the pause before each.
#[cfg(not(test))]
const RETRY_PAUSES: &[Duration] = &[
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
];
#[cfg(test)]
const RETRY_PAUSES: &[Duration] = &[Duration::from_millis(10), Duration::from_millis(20), Duration::from_millis(40)];
/// How long a closed connection's agent has to exit (and remove itself, when it isn't kept).
const CLOSE_WAIT: Duration = Duration::from_secs(5);

/// What starts a remote agent and connects to it, given the welcome's settings and the app's answers to the agent's
/// calls: its client, and the process to keep (`ssh`'s, `docker exec`'s). Run again to reconnect. The remote form's is
/// `Backends::boot_connector` (the bootstrap); `spawn_connector` starts a command that is the agent.
pub(crate) type Connector = Arc<
    dyn Fn(
            AgentSettings,
            CallHandler,
        ) -> BoxFuture<'static, Result<(AgentClient, Option<tokio::process::Child>), GbError>>
        + Send
        + Sync,
>;

/// A `Connector` for a command whose stdin and stdout are the agent's (`AgentClient::spawn`): the built agent in tests.
#[cfg_attr(not(all(test, unix)), allow(dead_code, reason = "the agent-over-a-pipe test's; the app's is the bootstrap"))]
pub(crate) fn spawn_connector(cmd: impl Fn() -> tokio::process::Command + Send + Sync + 'static) -> Connector {
    let cmd = Arc::new(cmd);
    Arc::new(move |settings, calls| {
        let cmd = cmd.clone();
        Box::pin(async move {
            let (client, child) = AgentClient::spawn(&mut cmd(), settings, calls).await?;
            Ok((client, Some(child)))
        })
    })
}

/// What the remote form asks for: how to reach the machine, and the agent's options there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConnectSpec {
    pub(crate) transport: Transport,
    pub(crate) options: BootOptions,
}

/// Where a failed start's typed error is left, for the form to offer what it can (`BootError::NoExec`'s fallback).
pub(crate) type BootFailure = Arc<Mutex<Option<BootError>>>;

/// Makes the `Connector` for a spec: the bootstrap's, or a test's.
pub(crate) type ConnectorFactory = Arc<dyn Fn(ConnectSpec, Progress, BootFailure) -> Connector + Send + Sync>;

/// A connection as its tabs show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConnState {
    Connected,
    /// The pipe dropped (`why`): trying again, the `attempt`th time.
    Reconnecting {
        attempt: usize,
        why: String,
    },
    /// The tries failed: waiting for "Reconnect".
    Lost {
        why: String,
    },
}

/// Every backend the tabs have: the core here, and the agents connected.
pub(crate) struct Backends {
    local: Arc<Api>,
    remote: RwLock<Remotes>,
    /// The agents' events, in the app's ids (`Backends::remote_events`).
    events: broadcast::Sender<AppEvent>,
    /// A connection's state changed, or one closed (`Backends::state_changes`).
    changes: broadcast::Sender<()>,
    /// Where the agent comes from: the release's download, or `GITVOLT_AGENT_BINARY`'s build. Made once at startup.
    agent_source: OnceLock<Arc<dyn AgentSource>>,
    /// A test's connectors in the bootstrap's place.
    factory: OnceLock<ConnectorFactory>,
}

#[derive(Default)]
struct Remotes {
    /// By connection number.
    conns: HashMap<u32, Arc<Connection>>,
    /// The app's id for a remote repository: its connection (which has the agent's id for it).
    repos: HashMap<u32, Arc<Connection>>,
    next_repo: u32,
    next_conn: u32,
}

/// One agent, and what the app knows of it.
pub(crate) struct Connection {
    number: u32,
    /// The machine it runs on, as the tab says it before the path (`host:path`).
    pub(crate) label: String,
    /// Swapped for a new one when it reconnects.
    client: RwLock<AgentClient>,
    /// The agent's process (`ssh …`, the built agent in tests): dropping it ends the agent.
    child: Mutex<Option<tokio::process::Child>>,
    /// What started it, to start it again; none for a test's agent adopted as it is.
    connector: Option<Connector>,
    ids: Mutex<Ids>,
    state: Mutex<ConnState>,
    /// Closed by the app: a dropped pipe is then the end, not a reason to reconnect.
    closing: AtomicBool,
    /// "Reconnect", once the tries have failed.
    retry: tokio::sync::Notify,
}

/// A connection's repositories: the agent's ids and the app's, and what reopens them after a reconnect.
#[derive(Default)]
struct Ids {
    to_app: HashMap<u32, u32>,
    to_agent: HashMap<u32, u32>,
    /// By the app's id: the path opened, the worktree shown, and whether it's watched.
    opened: HashMap<u32, Reopen>,
}

#[derive(Default, Clone)]
struct Reopen {
    path: String,
    shown: Option<String>,
    watched: bool,
}

/// A tab's backend: the core here, or an agent and the repository's id in the app.
#[derive(Clone)]
pub(crate) enum Backend {
    Local(Arc<Api>),
    Remote(Arc<Connection>, u32),
}

impl Backends {
    pub(crate) fn new(local: Arc<Api>) -> Self {
        Self {
            local,
            remote: RwLock::new(Remotes::default()),
            events: broadcast::channel(1024).0,
            changes: broadcast::channel(64).0,
            agent_source: OnceLock::new(),
            factory: OnceLock::new(),
        }
    }

    /// The agent the remote form sends: set once, at startup.
    pub(crate) fn set_agent_source(&self, source: Arc<dyn AgentSource>) {
        let _ = self.agent_source.set(source);
    }

    /// A test's connectors in the bootstrap's place.
    #[cfg_attr(not(test), allow(dead_code, reason = "tests' fake agents"))]
    pub(crate) fn set_connector_factory(&self, factory: ConnectorFactory) {
        let _ = self.factory.set(factory);
    }

    /// The `Connector` for a spec from the remote form: `progress` hears the start's steps, and a failed start leaves
    /// its typed error in `failed`.
    pub(crate) fn connector(&self, spec: ConnectSpec, progress: Progress, failed: BootFailure) -> Connector {
        match self.factory.get() {
            Some(f) => f(spec, progress, failed),
            None => self.boot_connector(spec, progress, failed),
        }
    }

    /// The bootstrap through the system's `ssh` (or `docker exec`, `podman exec`), the agent from `agent_source`. ssh's
    /// prompts (a key's passphrase, a password) come to the app's credential prompt through askpass, as git's do.
    fn boot_connector(&self, spec: ConnectSpec, progress: Progress, failed: BootFailure) -> Connector {
        let (source, local) = (self.agent_source.get().cloned(), self.local.clone());
        Arc::new(move |settings, calls| {
            let (spec, source, local, progress, failed) =
                (spec.clone(), source.clone(), local.clone(), progress.clone(), failed.clone());
            Box::pin(async move {
                let Some(source) = source else {
                    return Err(GbError::new(GbErrorKind::NotFound, "This build of GitVolt has no remote agent"));
                };
                let fail = |e: BootError| {
                    *failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.clone());
                    GbError::from(e)
                };
                let mut cmd =
                    gitvolt_remote::bootstrap::command(&spec.transport, &spec.options, &*source).map_err(fail)?;
                // Held until the agent answers: a prompt after that has no op to come to.
                let prompts =
                    matches!(spec.transport, Transport::Ssh { .. }).then(|| local.connect_prompts()).flatten();
                if let Some((_, env)) = &prompts {
                    cmd.envs(env.iter().map(|(k, v)| (k, v)));
                }
                let started =
                    gitvolt_remote::bootstrap::start_command_with(cmd, &*source, settings, calls, progress).await;
                drop(prompts);
                let remote = started.map_err(fail)?;
                Ok((remote.client, Some(remote.child)))
            })
        })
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
            Some(conn) => Backend::Remote(conn.clone(), repo),
            None => Backend::Local(self.local.clone()),
        }
    }

    /// The machine a remote repository is on (`Connection::label`); `None` for one here.
    pub(crate) fn remote_label(&self, repo: u32) -> Option<String> {
        self.remotes().repos.get(&repo).map(|c| c.label.clone())
    }

    /// The state of the connection to `label`; `None` when there's none.
    pub(crate) fn state(&self, label: &str) -> Option<ConnState> {
        self.remotes().conns.values().find(|c| c.label == label).map(|c| c.state())
    }

    /// The machines connected.
    pub(crate) fn labels(&self) -> Vec<String> {
        self.remotes().conns.values().map(|c| c.label.clone()).collect()
    }

    /// Told when a connection's state changes, or one closes.
    pub(crate) fn state_changes(&self) -> broadcast::Receiver<()> {
        self.changes.subscribe()
    }

    /// "Reconnect" on a lost connection: it tries again.
    pub(crate) fn reconnect(&self, label: &str) {
        if let Some(c) = self.remotes().conns.values().find(|c| c.label == label) {
            c.retry.notify_one();
        }
    }

    /// Ends the connection to `label`: the agent cancels what runs, lets go of its watchers and exits, removing itself
    /// from the machine unless the connection keeps it. Its repositories are forgotten; the caller closed their tabs.
    pub(crate) async fn close(&self, label: &str) {
        let conn = {
            let mut remotes = self.remotes_mut();
            let Some(number) = remotes.conns.values().find(|c| c.label == label).map(|c| c.number) else { return };
            let conn = remotes.conns.remove(&number).expect("found above");
            remotes.repos.retain(|_, c| c.number != number);
            conn
        };
        let apps: Vec<u32> = conn.ids().opened.keys().copied().collect();
        for app in apps {
            self.local.set_repo_facts(app, None);
        }
        conn.closing.store(true, Ordering::SeqCst);
        conn.retry.notify_one();
        conn.client().close();
        let child = conn.child.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut child) = child {
            let _ = tokio::time::timeout(CLOSE_WAIT, child.wait()).await;
        }
        let _ = self.changes.send(());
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
                    if let Err(e) = conn.client().dispatch(&req).await {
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
            Routed::Remote(conn, json) => match conn.client().call(&json).await? {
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
            Backend::Remote(conn, app) => {
                let Some(id) = conn.note(app, |r| r.shown = Some(worktree.to_string())) else { return };
                if let Err(e) = conn.client().control(&Control::ShowWorktree { repo: id, worktree: worktree.into() }) {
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
        match repo.and_then(|r| Some((r, remotes.repos.get(&r)?))) {
            Some((app, conn)) => {
                // What a reconnect asks again.
                let watch = match req {
                    Request::WatchRepo { .. } => Some(true),
                    Request::UnwatchRepo { .. } => Some(false),
                    _ => None,
                };
                let id = match watch {
                    Some(w) => conn.note(app, |r| r.watched = w),
                    None => conn.agent_id(app),
                };
                json["params"]["repo"] = id.ok_or_else(|| conn.gone())?.into();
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
        Ok(self.adopt_with(label, client, child, Some(connect)))
    }

    /// A connected agent's client, as a connection of the app's (a test's fake agent over a pipe): with nothing to
    /// start it again, a dropped pipe is lost.
    #[cfg_attr(not(test), allow(dead_code, reason = "tests' fake agents"))]
    pub(crate) fn adopt(
        &self,
        label: &str,
        client: AgentClient,
        child: Option<tokio::process::Child>,
    ) -> Arc<Connection> {
        self.adopt_with(label, client, child, None)
    }

    fn adopt_with(
        &self,
        label: &str,
        client: AgentClient,
        child: Option<tokio::process::Child>,
        connector: Option<Connector>,
    ) -> Arc<Connection> {
        let conn = {
            let mut remotes = self.remotes_mut();
            remotes.next_conn += 1;
            let conn = Arc::new(Connection {
                number: remotes.next_conn,
                label: label.into(),
                client: RwLock::new(client),
                child: Mutex::new(child),
                connector,
                ids: Mutex::new(Ids::default()),
                state: Mutex::new(ConnState::Connected),
                closing: AtomicBool::new(false),
                retry: tokio::sync::Notify::new(),
            });
            remotes.conns.insert(conn.number, conn.clone());
            conn
        };
        conn.pump(self.events.clone());
        tokio::spawn(supervise(Arc::downgrade(&conn), self.local.clone(), self.events.clone(), self.changes.clone()));
        conn
    }

    /// Opens `path` on `conn`'s machine, as `openRepo` does here: the answer's `id` is the app's for it, the same each
    /// time, and the forge's requests on it read it through the agent.
    pub(crate) async fn open_remote(&self, conn: &Arc<Connection>, path: String) -> Result<Value, GbError> {
        let mut v = conn.client().dispatch(&Request::OpenRepo { path }).await?;
        let id =
            v["id"].as_u64().and_then(|i| u32::try_from(i).ok()).ok_or_else(|| GbError::other("openRepo: no id"))?;
        // Under the lock: two tabs opening the same repository at once get the same id.
        let (app, new) = {
            let mut remotes = self.remotes_mut();
            let mut ids = conn.ids();
            match ids.to_app.get(&id) {
                Some(app) => (*app, false),
                None => {
                    let app = REMOTE_REPOS + remotes.next_repo;
                    remotes.next_repo += 1;
                    remotes.repos.insert(app, conn.clone());
                    ids.to_app.insert(id, app);
                    ids.to_agent.insert(app, id);
                    let path = v["path"].as_str().unwrap_or_default().to_string();
                    ids.opened.insert(app, Reopen { path, ..Default::default() });
                    (app, true)
                }
            }
        };
        if new {
            let key = format!("{}:{}", conn.label, v["path"].as_str().unwrap_or_default());
            self.local.set_repo_facts(app, Some(Arc::new(AgentFacts { conn: conn.clone(), app, key })));
        }
        v["id"] = app.into();
        Ok(v)
    }

    /// A folder's subfolders on `conn`'s machine (`listFolders`): the remote form's folder browser.
    pub(crate) async fn list_folders(&self, conn: &Arc<Connection>, path: String) -> Result<Value, GbError> {
        conn.client().dispatch(&Request::ListFolders { path }).await
    }

    /// The connection to `label`, if there's one.
    pub(crate) fn connection(&self, label: &str) -> Option<Arc<Connection>> {
        self.remotes().conns.values().find(|c| c.label == label).cloned()
    }

    /// The settings the agents' cores read, from the profile and settings here.
    fn agent_settings(&self) -> AgentSettings {
        agent_settings(&self.local)
    }

    /// Settings › Git or the profile's accounts changed: every agent gets them, for its next request.
    pub(crate) fn settings_changed(&self) {
        let settings = self.agent_settings();
        for conn in self.remotes().conns.values() {
            if let Err(e) = conn.client().set_settings(settings.clone()) {
                eprintln!("settings to {}: {}", conn.label, e.message);
            }
        }
    }

    fn calls(&self) -> CallHandler {
        calls(&self.local)
    }
}

fn agent_settings(local: &Api) -> AgentSettings {
    let store = local.store();
    AgentSettings::of(&store.with_settings(Clone::clone), &store.with_profile(Clone::clone))
}

/// What the agents ask the app: an HTTPS prompt's "Use SSH instead" asks the forge here for the project's SSH URL.
fn calls(local: &Arc<Api>) -> CallHandler {
    let local = local.clone();
    Arc::new(move |call| {
        let local = local.clone();
        Box::pin(async move {
            match call {
                Call::ForgeSshUrl { url } => Ok(local.forge_ssh_url(&url).await.map_or(Value::Null, Value::from)),
            }
        })
    })
}

/// Watches a connection's pipe: when it drops without the app closing it, connects again (`RETRY_PAUSES`), then waits
/// for "Reconnect" and tries again.
async fn supervise(
    conn: std::sync::Weak<Connection>,
    local: Arc<Api>,
    events: broadcast::Sender<AppEvent>,
    changes: broadcast::Sender<()>,
) {
    loop {
        let client = match conn.upgrade() {
            Some(c) => c.client(),
            None => return,
        };
        let why = client.disconnected().await;
        drop(client);
        let Some(c) = conn.upgrade() else { return };
        if c.closing.load(Ordering::SeqCst) {
            return;
        }
        // A crash's is the agent's own last line (`AgentClient::disconnected`).
        let mut why = why.message;
        let Some(connector) = c.connector.clone() else {
            c.set_state(ConnState::Lost { why }, &changes);
            return;
        };
        let mut attempt = 0;
        loop {
            if attempt == RETRY_PAUSES.len() {
                c.set_state(ConnState::Lost { why: why.clone() }, &changes);
                c.retry.notified().await;
                if c.closing.load(Ordering::SeqCst) {
                    return;
                }
                attempt = 0;
            }
            c.set_state(ConnState::Reconnecting { attempt: attempt + 1, why: why.clone() }, &changes);
            tokio::select! {
                _ = tokio::time::sleep(RETRY_PAUSES[attempt]) => {}
                _ = c.retry.notified() => {}
            }
            if c.closing.load(Ordering::SeqCst) {
                return;
            }
            attempt += 1;
            let started = connector(agent_settings(&local), calls(&local)).await;
            let resumed = match started {
                Ok((client, child)) => c.resume(client, child, &events).await,
                Err(e) => Err(e),
            };
            match resumed {
                // Closed meanwhile: the new agent goes too.
                Ok(()) if c.closing.load(Ordering::SeqCst) => {
                    c.client().close();
                    return;
                }
                Ok(()) => {
                    c.set_state(ConnState::Connected, &changes);
                    break;
                }
                Err(e) => why = e.message,
            }
        }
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
    fn client(&self) -> AgentClient {
        self.client.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn ids(&self) -> std::sync::MutexGuard<'_, Ids> {
        self.ids.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn state(&self) -> ConnState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_state(&self, state: ConnState, changes: &broadcast::Sender<()>) {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = state;
        let _ = changes.send(());
    }

    /// The agent's id for the app's repository `app`.
    fn agent_id(&self, app: u32) -> Option<u32> {
        self.ids().to_agent.get(&app).copied()
    }

    /// Notes what a reconnect asks again of `app`; its agent id.
    fn note(&self, app: u32, change: impl FnOnce(&mut Reopen)) -> Option<u32> {
        let mut ids = self.ids();
        change(ids.opened.get_mut(&app)?);
        ids.to_agent.get(&app).copied()
    }

    fn gone(&self) -> GbError {
        GbError::new(GbErrorKind::NotFound, format!("The repository isn't open on {} any more", self.label))
    }

    /// The agent's events, onto the app's stream in the app's ids, until its client goes.
    fn pump(self: &Arc<Self>, events: broadcast::Sender<AppEvent>) {
        let mut rx = self.client().subscribe();
        let pump = Arc::downgrade(self);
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
    }

    /// Connected again: the repositories opened anew under their app ids, their worktrees shown and watchers started as
    /// before, then each tab told to read again.
    async fn resume(
        self: &Arc<Self>,
        client: AgentClient,
        child: Option<tokio::process::Child>,
        events: &broadcast::Sender<AppEvent>,
    ) -> Result<(), GbError> {
        let opened: Vec<(u32, Reopen)> = self.ids().opened.iter().map(|(a, r)| (*a, r.clone())).collect();
        let mut fresh = Vec::new();
        for (app, r) in &opened {
            let v = client.dispatch(&Request::OpenRepo { path: r.path.clone() }).await?;
            let id = v["id"]
                .as_u64()
                .and_then(|i| u32::try_from(i).ok())
                .ok_or_else(|| GbError::other("openRepo: no id"))?;
            fresh.push((*app, id));
        }
        {
            let mut ids = self.ids();
            ids.to_app = fresh.iter().map(|(a, i)| (*i, *a)).collect();
            ids.to_agent = fresh.iter().copied().collect();
        }
        *self.client.write().unwrap_or_else(|e| e.into_inner()) = client.clone();
        *self.child.lock().unwrap_or_else(|e| e.into_inner()) = child;
        self.pump(events.clone());
        for ((app, r), (_, id)) in opened.iter().zip(&fresh) {
            if let Some(w) = &r.shown {
                let _ = client.control(&Control::ShowWorktree { repo: *id, worktree: w.clone() });
            }
            if r.watched {
                let (client, id) = (client.clone(), *id);
                tokio::spawn(async move { client.dispatch(&Request::WatchRepo { repo: id }).await });
            }
            let _ = events.send(AppEvent::RefsUpdated { repo: *app });
            let _ = events.send(AppEvent::RepoChanged {
                repo: *app,
                kinds: vec![ChangeKind::Worktree, ChangeKind::Index, ChangeKind::Head],
                worktrees: r.shown.iter().cloned().collect(),
                versions: Default::default(),
            });
        }
        Ok(())
    }

    async fn dispatch(&self, json: &Value) -> Result<Value, GbError> {
        let mut v = self.client().dispatch(json).await?;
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
        let ids = self.ids();
        let to_app = &ids.to_app;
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
            Backend::Remote(conn, app) => Box::pin(async move {
                let mut json = serde_json::to_value(&req).map_err(json_err)?;
                if json["params"].get("repo").is_some() {
                    json["params"]["repo"] = conn.agent_id(*app).ok_or_else(|| conn.gone())?.into();
                }
                conn.dispatch(&json).await
            }),
        }
    }

    fn graph(&self, ask: GraphAsk) -> BoxFuture<'_, Result<GraphAnswer, GbError>> {
        match self {
            Backend::Local(api) => Core::graph(&**api, ask),
            // Always the versioned read: after the first, a reload is only what changed.
            Backend::Remote(conn, app) => Box::pin(async move {
                let id = conn.agent_id(*app).ok_or_else(|| conn.gone())?;
                let v = conn.client().dispatch(&Self::agent_graph(id, ask)).await?;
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
    /// The app's id: the agent's may change when it reconnects.
    app: u32,
    /// `host:path`, where the profile keeps its settings.
    key: String,
}

impl RepoFacts for AgentFacts {
    fn key(&self) -> String {
        self.key.clone()
    }

    fn ask(&self, ask: FactsAsk) -> BoxFuture<'_, Result<Value, GbError>> {
        Box::pin(async move {
            let repo = self.conn.agent_id(self.app).ok_or_else(|| self.conn.gone())?;
            self.conn.client().dispatch(&Request::ForgeFacts { repo, ask }).await
        })
    }
}

#[cfg(test)]
pub(crate) mod tests;

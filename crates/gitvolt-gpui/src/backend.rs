//! Where a tab's requests go (docs/decisions/remote-agent.md, "Where the boundary is"): the core in this process, or a
//! remote agent over its pipe (`gitvolt_remote::AgentClient`). `Backends` is what the views ask, as they asked the `Api`:
//! a request about a repository goes to that repository's backend, its id put in the agent's numbering on the way out
//! and the agent's events' put back in the app's on the way in; everything else (settings, the forge, openers, updates)
//! stays here. The forge's requests on a remote repository run here too, reading its remotes and refs through the agent
//! (`gitvolt_core::api::RepoFacts`).
//!
//! A connection whose pipe drops (the link, the agent's crash) connects again by itself, with a growing pause between
//! tries, and opens its repositories again under the same app ids: the tabs keep their state and read again. After a few
//! failed tries it waits for "Reconnect" (`ConnState`); a try by itself never asks for a password, so one that needs it
//! waits for Reconnect too.
//!
//! The app doesn't trust an agent: what it sends is bounded (`gitvolt_remote::client`), and its events are taken only
//! about what the app opened through it and the ops it saw start there. A credential prompt shows only for an op the
//! agent said runs for one of the user's requests the app sent it (a fetch, a push, a write…) that's still waiting for
//! its reply, a few ops per request, and says the machine; its one call into the app (`forgeSshUrl`) is answered only
//! while such an op runs, a few per request. Within that the agent is believed: it can prompt for the user's push as
//! the push's own git would, and no more.

use crate::reads::{Core, GraphAsk};
use futures::future::BoxFuture;
use gitvolt_core::api::{Api, FactsAsk, GraphAnswer, Reply, RepoFacts, Request};
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::events::{AppEvent, ChangeKind};
use gitvolt_remote::bootstrap::{AgentSource, BootError, BootOptions, Progress, Transport};
use gitvolt_remote::{AgentClient, AgentEvent, AgentSettings, Call, CallHandler, Control};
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
/// connection's number from this bit up. An agent's own id past it is refused.
const OP_BITS: u32 = 40;
const OP_MASK: u64 = (1 << OP_BITS) - 1;
/// The ops of an agent's the app follows at once; past it, the ones of no request still waiting are let go (an
/// `opFinished` missed), then a new one's events are dropped.
const MAX_OPS: usize = 256;
/// Its credential prompts waiting at once (git asks one at a time per op); past it, a new one is dropped.
const MAX_PROMPTS: usize = 16;
/// The ops an agent may say run for one of the user's requests (a write runs one; an autostash's, a second).
const OPS_PER_REQUEST: u32 = 4;
/// The `forgeSshUrl` calls an agent may make for each of the user's requests (a username's and a password's
/// prompts, each asking once).
const SSH_URLS_PER_REQUEST: u32 = 3;
/// How long a request every backend gets (`unwatchAll`, `releaseAll`) waits for an agent.
#[cfg(not(test))]
const ALL_WAIT: Duration = Duration::from_secs(3);
#[cfg(test)]
const ALL_WAIT: Duration = Duration::from_millis(200);
/// Why an automatic reconnect stopped: it would have had to ask for a password or a key's passphrase.
pub(crate) const NEEDS_CREDENTIAL: &str = "connecting again needs your password or your key's passphrase";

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
/// The first agent that opens SHA-256 repositories.
const SHA256_AGENT: &str = "0.3.0";
/// How long a closed connection's agent has to exit (and remove itself, when it isn't kept).
const CLOSE_WAIT: Duration = Duration::from_secs(5);

/// What starts a remote agent and connects to it, given the welcome's settings, the app's answers to the agent's
/// calls and whether the user asked for this start (else a credential prompt is refused, and the start fails with
/// `AuthFailed`): its client, and the process to keep (`ssh`'s, `docker exec`'s). Run again to reconnect. The remote
/// form's is `Backends::boot_connector` (the bootstrap); `spawn_connector` starts a command that is the agent.
pub(crate) type Connector = Arc<
    dyn Fn(
            AgentSettings,
            CallHandler,
            bool,
        ) -> BoxFuture<'static, Result<(AgentClient, Option<tokio::process::Child>), GbError>>
        + Send
        + Sync,
>;

/// A `Connector` for a command whose stdin and stdout are the agent's (`AgentClient::spawn`): the built agent in tests.
#[cfg_attr(not(all(test, unix)), allow(dead_code, reason = "the agent-over-a-pipe test's; the app's is the bootstrap"))]
pub(crate) fn spawn_connector(cmd: impl Fn() -> tokio::process::Command + Send + Sync + 'static) -> Connector {
    let cmd = Arc::new(cmd);
    Arc::new(move |settings, calls, _| {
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
    /// This version's release agents and whether a local build stands in for them: what the remote opt-in downloads,
    /// and Settings lists and removes.
    agents: OnceLock<Agents>,
    /// A test's connectors in the bootstrap's place.
    factory: OnceLock<ConnectorFactory>,
    /// A machine being connected to, by its key: a second connect to it waits, and shares the connection.
    connecting: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

#[derive(Default)]
struct Remotes {
    /// By connection number.
    conns: HashMap<u32, Arc<Connection>>,
    /// The app's id for a remote repository: its connection (which has the agent's id for it).
    repos: HashMap<u32, Arc<Connection>>,
    next_repo: u32,
    next_conn: u32,
    /// `open_remote`'s answers so far (`Reopen::opens`).
    opens: u64,
}

/// The agents the remote form can send, as the opt-in and Settings see them.
pub(crate) struct Agents {
    /// This version's, from its GitHub release: downloaded on "Download and enable", kept, removed from Settings.
    pub(crate) downloads: Arc<gitvolt_core::updates::agent::AgentDownloads>,
    /// `GITVOLT_AGENT_BINARY`'s build, sent instead (a build from source only): nothing to download.
    pub(crate) local: Option<std::path::PathBuf>,
}

/// One agent, and what the app knows of it.
pub(crate) struct Connection {
    number: u32,
    /// Which machine, as a transport reaches it (`Transport::key`: `ssh://ada@build-01`, `docker://web`): what tells
    /// connections apart, and what the profile remembers per machine.
    pub(crate) key: String,
    /// The machine it runs on, as the tab says it before the path (`host:path`): for showing only.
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
    seen: Arc<Mutex<Seen>>,
}

/// What the app saw of an agent: the user's requests waiting for its replies, the ops it started (a credential prompt
/// is only for one of a request's), and the `forgeSshUrl` calls it may still answer.
#[derive(Default)]
pub(crate) struct Seen {
    /// The user's requests sent to the agent and waiting for their replies (`Connection::dispatch_as`), by the
    /// client's id: the ops the agent said run for each, and the calls left for them.
    asked: HashMap<u32, Asked>,
    /// The agent's ops running, by its id: the user's request it runs for, while that one waits.
    running: HashMap<u64, Option<u32>>,
    /// Its credential prompts waiting, by its id: their op's.
    prompts: HashMap<u64, u64>,
    /// A `forgeSshUrl` call is being answered.
    asking: bool,
    /// Counts the agents a reconnect replaced: a request of the last one's ending doesn't touch the next one's.
    generation: u64,
}

#[derive(Default)]
struct Asked {
    ops: u32,
    ssh_urls: u32,
}

impl Seen {
    /// A new agent: nothing of the last one's runs.
    fn reset(&mut self) {
        let generation = self.generation + 1;
        *self = Seen { generation, ..Seen::default() };
    }

    /// Lets go of the ops of no request still waiting, and their prompts: an `opFinished` or an `authResolved` the
    /// app missed (its events fell behind) would hold their places until the next reconnect.
    fn expire(&mut self) {
        self.running.retain(|_, r| r.is_some());
        let running = &self.running;
        self.prompts.retain(|_, op| running.contains_key(op));
    }

    /// The user's request `op` runs for, while it waits.
    fn users(&self, op: u64) -> Option<u32> {
        self.running.get(&op).copied().flatten().filter(|r| self.asked.contains_key(r))
    }
}

/// One of the user's requests waiting for the agent's reply: its place in `Seen::asked`, until it's answered (or its
/// caller gave up).
struct Asking {
    seen: Arc<Mutex<Seen>>,
    id: u32,
    generation: u64,
}

impl Drop for Asking {
    fn drop(&mut self) {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        if seen.generation != self.generation {
            return;
        }
        seen.asked.remove(&self.id);
        // Its ops' prompts are refused from now on; their events still come, to their end.
        for r in seen.running.values_mut().filter(|r| **r == Some(self.id)) {
            *r = None;
        }
    }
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
    /// `Remotes::opens` when it was last opened: a close that saw an older one doesn't forget it.
    opens: u64,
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
            events: broadcast::channel(256).0,
            changes: broadcast::channel(64).0,
            agent_source: OnceLock::new(),
            agents: OnceLock::new(),
            factory: OnceLock::new(),
            connecting: Mutex::default(),
        }
    }

    /// The agent the remote form sends: set once, at startup.
    pub(crate) fn set_agent_source(&self, source: Arc<dyn AgentSource>) {
        let _ = self.agent_source.set(source);
    }

    /// Whether Windows machines can be remotes: the agent this app sends (the pinned one) has a Windows build.
    pub(crate) fn windows_remotes(&self) -> bool {
        self.agent_source.get().is_some_and(|s| gitvolt_remote::bootstrap::has_windows(&**s))
    }

    /// The release's agents (and `GITVOLT_AGENT_BINARY`'s build, in a build from source): set once, at startup.
    pub(crate) fn set_agents(&self, agents: Agents) {
        let _ = self.agents.set(agents);
    }

    pub(crate) fn agents(&self) -> Option<&Agents> {
        self.agents.get()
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

    fn boot_connector(&self, spec: ConnectSpec, progress: Progress, failed: BootFailure) -> Connector {
        boot_connector(self.agent_source.get().cloned(), self.local.clone(), spec, progress, failed)
    }

    /// The core here: a test's askpass.
    #[cfg(test)]
    pub(crate) fn local(&self) -> &Arc<Api> {
        &self.local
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

    /// The connection a remote repository is reached through (`Connection::key`); `None` for one here.
    pub(crate) fn remote_key(&self, repo: u32) -> Option<String> {
        self.remotes().repos.get(&repo).map(|c| c.key.clone())
    }

    /// The machine a credential prompt comes from: a remote agent's (its id carries the connection), else `None`.
    pub(crate) fn prompt_host(&self, prompt: u64) -> Option<String> {
        let number = u32::try_from(prompt >> OP_BITS).ok().filter(|n| *n != 0)?;
        self.remotes().conns.get(&number).map(|c| c.label.clone())
    }

    /// The state of the connection `key` names; `None` when there's none.
    pub(crate) fn state(&self, key: &str) -> Option<ConnState> {
        self.connection(key).map(|c| c.state())
    }

    /// The connections open, by key.
    pub(crate) fn keys(&self) -> Vec<String> {
        self.remotes().conns.values().map(|c| c.key.clone()).collect()
    }

    /// Told when a connection's state changes, or one closes.
    pub(crate) fn state_changes(&self) -> broadcast::Receiver<()> {
        self.changes.subscribe()
    }

    /// "Reconnect" on a lost connection: it tries again, and may ask for a password.
    pub(crate) fn reconnect(&self, key: &str) {
        if let Some(c) = self.connection(key) {
            c.retry.notify_one();
        }
    }

    /// How many times the remote repository `repo` was opened (`open_remote`): what its last tab's close notes, for
    /// `forget_remote`. `None` for one here.
    pub(crate) fn remote_opens(&self, repo: u32) -> Option<u64> {
        let conn = self.remotes().repos.get(&repo).cloned()?;
        conn.ids().opened.get(&repo).map(|r| r.opens)
    }

    /// No tab shows the remote repository `repo` any more (its watcher let go): a reconnect doesn't open it again, and
    /// the forge here stops reading it. Unless it was opened again since its last tab closed (`opens`, from
    /// `remote_opens` then): a tab opening it meanwhile keeps it, `false`. Nothing for one here.
    pub(crate) fn forget_remote(&self, repo: u32, opens: Option<u64>) -> bool {
        // Under the lock `open_remote` takes: an open lands wholly before or after.
        let mut remotes = self.remotes_mut();
        let Some(conn) = remotes.repos.get(&repo).cloned() else { return true };
        let mut ids = conn.ids();
        if ids.opened.get(&repo).map(|r| r.opens) != opens {
            return false;
        }
        remotes.repos.remove(&repo);
        ids.opened.remove(&repo);
        if let Some(agent) = ids.to_agent.remove(&repo) {
            ids.to_app.remove(&agent);
        }
        drop((ids, remotes));
        self.local.set_repo_facts(repo, None);
        true
    }

    /// Ends the connection `key` names: the agent cancels what runs, lets go of its watchers and exits, removing
    /// itself from the machine unless the connection keeps it. Its repositories are forgotten; the caller closed their
    /// tabs.
    pub(crate) async fn close(&self, key: &str) {
        let conn = {
            let mut remotes = self.remotes_mut();
            let Some(number) = remotes.conns.values().find(|c| c.key == key).map(|c| c.number) else { return };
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
            Routed::Remote(conn, json, user) => conn.dispatch_as(&json, user).await,
            // Here first, then every agent at once, each given a moment: a stalled link holds up nothing.
            Routed::All(req) => {
                let json = serde_json::to_value(&req).map_err(json_err)?;
                let answer = self.local.dispatch(req).await;
                let conns: Vec<_> = self.remotes().conns.values().cloned().collect();
                let json = &json;
                futures::future::join_all(conns.into_iter().map(|conn| async move {
                    let method = json["method"].as_str().unwrap_or_default();
                    match tokio::time::timeout(ALL_WAIT, conn.client().dispatch(json)).await {
                        Ok(Ok(_)) => {}
                        Ok(Err(e)) => eprintln!("{method} on {}: {}", conn.label, e.message),
                        Err(_) => eprintln!("{method} on {}: no answer", conn.label),
                    }
                }))
                .await;
                answer
            }
        }
    }

    /// `Api::call`: a reply of bytes too (`blobBytes`).
    pub(crate) async fn call(&self, req: Request) -> Result<Reply, GbError> {
        match self.route(req)? {
            Routed::Local(req) | Routed::All(req) => self.local.call(req).await,
            Routed::Remote(conn, json, _) => match conn.client().call(&json).await? {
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
                let conn = u32::try_from(*id >> OP_BITS).unwrap_or(0);
                return Ok(match remotes.conns.get(&conn) {
                    Some(c) if conn != 0 => {
                        *id &= OP_MASK;
                        Routed::Remote(c.clone(), serde_json::to_value(&req).map_err(json_err)?, false)
                    }
                    _ => Routed::Local(req),
                });
            }
            _ => {}
        }
        let mut json = serde_json::to_value(&req).map_err(json_err)?;
        let user = users(&req);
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
                Ok(Routed::Remote(conn.clone(), json, user))
            }
            None => Ok(Routed::Local(req)),
        }
    }

    /// The connection to the machine `key` names (`Transport::key`; `label` is how tabs show it): the one already open
    /// to it, else what `connect` starts (the bootstrap; the built agent in tests). Its tabs share it, as a machine's
    /// agent watches and queues for all of them; two connects at once to the same machine share one start.
    pub(crate) async fn connect(&self, key: &str, label: &str, connect: Connector) -> Result<Arc<Connection>, GbError> {
        let gate =
            self.connecting.lock().unwrap_or_else(|e| e.into_inner()).entry(key.to_string()).or_default().clone();
        let _one = gate.lock().await;
        if let Some(c) = self.connection(key) {
            return Ok(c);
        }
        let seen = Arc::new(Mutex::new(Seen::default()));
        let (client, child) = connect(self.agent_settings(), calls(&self.local, seen.clone()), true).await?;
        Ok(self.adopt_with(key, label, client, child, Some(connect), seen))
    }

    /// A connected agent's client, as a connection of the app's (a test's fake agent over a pipe, its calls answered
    /// by `calls_for(seen)`): with nothing to start it again, a dropped pipe is lost.
    #[cfg_attr(not(test), allow(dead_code, reason = "tests' fake agents"))]
    pub(crate) fn adopt(
        &self,
        key: &str,
        client: AgentClient,
        child: Option<tokio::process::Child>,
        seen: Arc<Mutex<Seen>>,
    ) -> Arc<Connection> {
        self.adopt_with(key, key, client, child, None, seen)
    }

    /// The handler for an agent's calls, and what it reads of the connection's ops: a test's, for `adopt`.
    #[cfg_attr(not(test), allow(dead_code, reason = "tests' fake agents"))]
    pub(crate) fn calls_for(&self) -> (CallHandler, Arc<Mutex<Seen>>) {
        let seen = Arc::new(Mutex::new(Seen::default()));
        (calls(&self.local, seen.clone()), seen)
    }

    fn adopt_with(
        &self,
        key: &str,
        label: &str,
        client: AgentClient,
        child: Option<tokio::process::Child>,
        connector: Option<Connector>,
        seen: Arc<Mutex<Seen>>,
    ) -> Arc<Connection> {
        let conn = {
            let mut remotes = self.remotes_mut();
            remotes.next_conn += 1;
            let conn = Arc::new(Connection {
                number: remotes.next_conn,
                key: key.into(),
                label: label.into(),
                client: RwLock::new(client),
                child: Mutex::new(child),
                connector,
                ids: Mutex::new(Ids::default()),
                state: Mutex::new(ConnState::Connected),
                closing: AtomicBool::new(false),
                retry: tokio::sync::Notify::new(),
                seen,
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
        let mut v = match conn.client().dispatch(&Request::OpenRepo { path: path.clone() }).await {
            Ok(v) => v,
            Err(e) if e.kind == GbErrorKind::NotFound => return Err(conn.too_old_for(&path).await.unwrap_or(e)),
            Err(e) => return Err(e),
        };
        let id =
            v["id"].as_u64().and_then(|i| u32::try_from(i).ok()).ok_or_else(|| GbError::other("openRepo: no id"))?;
        // Under the lock: two tabs opening the same repository at once get the same id, and a last tab's close
        // (`forget_remote`) lands wholly before or after.
        let (app, new) = {
            let mut remotes = self.remotes_mut();
            remotes.opens += 1;
            let opens = remotes.opens;
            let mut ids = conn.ids();
            match ids.to_app.get(&id).copied() {
                Some(app) => {
                    if let Some(r) = ids.opened.get_mut(&app) {
                        r.opens = opens;
                    }
                    (app, false)
                }
                None => {
                    let app = REMOTE_REPOS + remotes.next_repo;
                    remotes.next_repo += 1;
                    remotes.repos.insert(app, conn.clone());
                    ids.to_app.insert(id, app);
                    ids.to_agent.insert(app, id);
                    let path = v["path"].as_str().unwrap_or_default().to_string();
                    ids.opened.insert(app, Reopen { path, opens, ..Default::default() });
                    (app, true)
                }
            }
        };
        if new {
            let key = profile_key(&conn.key, v["path"].as_str().unwrap_or_default());
            self.local.set_repo_facts(app, Some(Arc::new(AgentFacts { conn: conn.clone(), app, key })));
        }
        v["id"] = app.into();
        Ok(v)
    }

    /// Opens `path` where the repository `from` (a tab's) is: on its machine, through its connection, for a remote
    /// one (a worktree or a submodule of it is a path there), else here. As `reads::open`: `then` hears the id and the
    /// worktree before the watch is asked.
    pub(crate) async fn open_beside(
        self: &Arc<Self>,
        from: Option<u32>,
        path: String,
        then: impl FnOnce(u32, &str),
    ) -> Result<Value, GbError> {
        let Some(conn) = from.and_then(|r| self.remotes().repos.get(&r).cloned()) else {
            return crate::reads::open(self, path, then).await;
        };
        let v = self.open_remote(&conn, path).await?;
        let repo = v["id"].as_u64().and_then(|i| u32::try_from(i).ok()).unwrap_or(0);
        then(repo, v["worktree"].as_str().unwrap_or_default());
        let watch = self.clone();
        tokio::spawn(async move {
            if let Err(e) = watch.dispatch(Request::WatchRepo { repo }).await {
                eprintln!("Couldn't watch remote repository {repo}: {}", e.message);
            }
        });
        Ok(v)
    }

    /// `peekRepo` where the repository `from` is, as `open_beside`.
    pub(crate) async fn peek_beside(&self, from: Option<u32>, path: String) -> Result<Value, GbError> {
        match from.and_then(|r| self.remotes().repos.get(&r).cloned()) {
            Some(conn) => conn.client().dispatch(&Request::PeekRepo { path }).await,
            None => self.local.dispatch(Request::PeekRepo { path }).await,
        }
    }

    /// A folder's subfolders on `conn`'s machine (`listFolders`): the remote form's folder browser.
    pub(crate) async fn list_folders(&self, conn: &Arc<Connection>, path: String) -> Result<Value, GbError> {
        conn.client().dispatch(&Request::ListFolders { path }).await
    }

    /// The connection `key` names, if there's one.
    pub(crate) fn connection(&self, key: &str) -> Option<Arc<Connection>> {
        self.remotes().conns.values().find(|c| c.key == key).cloned()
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
}

/// The bootstrap through the system's `ssh` (or `docker exec`, `podman exec`), the agent from `source`. ssh's prompts (a
/// key's passphrase, a password) come to the app's credential prompt through askpass, as git's do.
pub(crate) fn boot_connector(
    source: Option<Arc<dyn AgentSource>>,
    local: Arc<Api>,
    spec: ConnectSpec,
    progress: Progress,
    failed: BootFailure,
) -> Connector {
    // The same each time it reconnects, and after the app restarts: an agent of this connection still running there is
    // stopped by the next.
    let session = session_for(&local, &spec.transport.key());
    Arc::new(move |settings, calls, asked| {
        let (spec, source, local, progress, failed, session) =
            (spec.clone(), source.clone(), local.clone(), progress.clone(), failed.clone(), session.clone());
        Box::pin(async move {
            let Some(source) = source else {
                return Err(GbError::new(GbErrorKind::NotFound, "This build of GitVolt has no remote agent"));
            };
            let fail = |e: BootError| {
                *failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.clone());
                GbError::from(e)
            };
            let mut cmd =
                gitvolt_remote::bootstrap::command_for(&spec.transport, &spec.options, &*source, Some(&session))
                    .map_err(fail)?;
            // Held until the agent answers: a prompt after that has no op to come to. A start no one asked for
            // (a reconnect by itself) refuses one.
            let prompts =
                matches!(spec.transport, Transport::Ssh { .. }).then(|| local.connect_prompts(asked)).flatten();
            if let Some((_, env)) = &prompts {
                cmd.cmd.envs(env.iter().map(|(k, v)| (k, v)));
            }
            let started = gitvolt_remote::bootstrap::start_command_with(cmd, &*source, settings, calls, progress).await;
            let denied = prompts.as_ref().is_some_and(|(op, _)| op.auth_denied());
            drop(prompts);
            match started {
                Err(_) if denied && !asked => Err(GbError::new(GbErrorKind::AuthFailed, NEEDS_CREDENTIAL)),
                Err(e) => Err(fail(e)),
                Ok(remote) => Ok((remote.client, Some(remote.child))),
            }
        })
    })
}

fn agent_settings(local: &Api) -> AgentSettings {
    let store = local.store();
    AgentSettings::of(&store.with_settings(Clone::clone), &store.with_profile(Clone::clone))
}

/// What an agent asks the app: an HTTPS prompt's "Use SSH instead" asks the forge here for the project's SSH URL. It
/// asks just before the prompt it's for, so only while an op of one of the user's requests runs (`Seen::users`), one
/// call at a time, a few for each request: an agent can't make the forge answer for whatever project it names whenever
/// it likes.
fn calls(local: &Arc<Api>, seen: Arc<Mutex<Seen>>) -> CallHandler {
    let local = local.clone();
    Arc::new(move |call| {
        let (local, seen) = (local.clone(), seen.clone());
        Box::pin(async move {
            match call {
                Call::ForgeSshUrl { url } => {
                    let refused = || {
                        GbError::new(
                            GbErrorKind::InvalidInput,
                            "No credential prompt of an operation you started there is waiting",
                        )
                    };
                    // Before taking one of the request's few: a refused URL mustn't hold the turn.
                    if !url.starts_with("https://") {
                        return Err(refused());
                    }
                    let allowed = {
                        let mut s = seen.lock().unwrap_or_else(|e| e.into_inner());
                        let request = (!s.asking)
                            .then(|| {
                                s.running
                                    .keys()
                                    .filter_map(|op| s.users(*op))
                                    .find(|r| s.asked.get(r).is_some_and(|a| a.ssh_urls > 0))
                            })
                            .flatten();
                        if let Some(asked) = request.and_then(|r| s.asked.get_mut(&r)) {
                            asked.ssh_urls -= 1;
                            s.asking = true;
                        }
                        request.is_some()
                    };
                    if !allowed {
                        return Err(refused());
                    }
                    let answer = local.forge_ssh_url(&url).await;
                    seen.lock().unwrap_or_else(|e| e.into_inner()).asking = false;
                    Ok(answer.map_or(Value::Null, Value::from))
                }
            }
        })
    })
}

/// The sessions kept, by connection key, in the app's data folder.
const SESSIONS: &str = "remote-sessions.json";
const MAX_SESSIONS: usize = 64;

/// A connection's own name for the agents it starts (`--session`), by its key: the same across its reconnects and the
/// app's restarts (kept in the data folder's `remote-sessions.json`), so an agent of it still running there, which a
/// link dropping without the remote noticing leaves, is stopped by the next one.
pub(crate) fn session_for(local: &Api, key: &str) -> String {
    static WRITING: Mutex<()> = Mutex::new(());
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let file = local.data_dir().join(SESSIONS);
    let mut all: std::collections::BTreeMap<String, String> =
        std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let fine = |s: &String| !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_hexdigit());
    if let Some(s) = all.get(key).filter(|s| fine(s)) {
        return s.clone();
    }
    let session = session_id();
    if all.len() >= MAX_SESSIONS {
        all.clear();
    }
    all.insert(key.to_string(), session.clone());
    let written = std::fs::create_dir_all(local.data_dir()).and_then(|()| {
        let next = file.with_extension("json.next");
        std::fs::write(&next, serde_json::to_vec(&all).unwrap_or_default())?;
        std::fs::rename(&next, &file)
    });
    if let Err(e) = written {
        eprintln!("Couldn't keep the remote session for {key}: {e}");
    }
    session
}

/// A new session's name.
fn session_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(NEXT.fetch_add(1, Ordering::Relaxed));
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    h.write_u32(std::process::id());
    format!("{:016x}", h.finish())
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
        // The user's Reconnect: that try may ask for a password; one by itself never does.
        let mut asked = false;
        loop {
            if attempt == RETRY_PAUSES.len() {
                c.set_state(ConnState::Lost { why: why.clone() }, &changes);
                c.retry.notified().await;
                if c.closing.load(Ordering::SeqCst) {
                    return;
                }
                (attempt, asked) = (0, true);
            }
            c.set_state(ConnState::Reconnecting { attempt: attempt + 1, why: why.clone() }, &changes);
            if !asked {
                tokio::select! {
                    _ = tokio::time::sleep(RETRY_PAUSES[attempt]) => {}
                    _ = c.retry.notified() => asked = true,
                }
            }
            if c.closing.load(Ordering::SeqCst) {
                return;
            }
            attempt += 1;
            let started = connector(agent_settings(&local), calls(&local, c.seen.clone()), asked).await;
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
                // It would have asked: no more tries by themselves, Reconnect asks.
                Err(e) if e.kind == GbErrorKind::AuthFailed && !asked => {
                    why = e.message;
                    attempt = RETRY_PAUSES.len();
                }
                Err(e) => why = e.message,
            }
            asked = false;
        }
    }
}

enum Routed {
    Local(Request),
    /// To this agent, as JSON with its ids; whether it's one of the user's requests (`users`).
    Remote(Arc<Connection>, Value, bool),
    /// To every backend; the answer is the core's here.
    All(Request),
}

/// Whether `req` is one of the user's that may start an op whose credential prompts show: a write (a push, a pull, a
/// commit's hook…) or a fetch the user asked for, not GitVolt's own background one.
fn users(req: &Request) -> bool {
    req.is_write() && !matches!(req, Request::Fetch { background: true, .. })
}

/// Where the profile keeps a remote repository's settings (`Profile::repos`): its connection's key and its path there,
/// `ssh://ada@build-01/srv/shop`, never a path of this machine's.
pub(crate) fn profile_key(conn: &str, path: &str) -> String {
    format!("{conn}/{}", path.trim_start_matches('/'))
}

fn json_err(e: serde_json::Error) -> GbError {
    GbError::other(format!("a request for the remote agent: {e}"))
}

impl Connection {
    fn client(&self) -> AgentClient {
        self.client.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// An agent before `SHA256_AGENT` answers for a SHA-256 repository as for a folder without one: what to say
    /// instead, when `path` holds a repository all the same.
    async fn too_old_for(&self, path: &str) -> Option<GbError> {
        use gitvolt_core::updates::version::Version;
        let client = self.client();
        let agent = client.hello().agent_version.clone();
        if Version::parse(&agent)? >= Version::parse(SHA256_AGENT)? {
            return None;
        }
        // A listing marks the folders that hold a repository: this one, in its parent's.
        let list = async |path: String| client.dispatch(&Request::ListFolders { path }).await.ok();
        let own = list(path.to_string()).await?;
        let beside = list(own["parent"].as_str()?.to_string()).await?;
        let repo = beside["folders"].as_array()?.iter().any(|f| f["path"] == own["path"] && f["repo"] == true);
        repo.then(|| {
            GbError::new(
                GbErrorKind::InvalidInput,
                format!(
                    "The GitVolt agent on {} ({agent}) can't open {path}. If it's a SHA-256 repository, it needs agent {SHA256_AGENT} or newer.",
                    self.label
                ),
            )
        })
    }

    fn ids(&self) -> std::sync::MutexGuard<'_, Ids> {
        self.ids.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn seen(&self) -> std::sync::MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner())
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
                    // An op's end may be among the events missed.
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let Some(conn) = pump.upgrade() else { return };
                        conn.seen().expire();
                    }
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
        // Each on its own: one that's gone (moved, deleted) leaves its tabs saying so, and the others reopen.
        let mut fresh = Vec::new();
        for (app, r) in &opened {
            let open = client.dispatch(&Request::OpenRepo { path: r.path.clone() }).await;
            match open.map(|v| v["id"].as_u64().and_then(|i| u32::try_from(i).ok())) {
                Ok(Some(id)) => fresh.push((*app, id, r.clone())),
                Ok(None) => eprintln!("{} on {}: openRepo answered no id", r.path, self.label),
                Err(e) => eprintln!("{} on {} didn't open again: {}", r.path, self.label, e.message),
            }
        }
        {
            let mut ids = self.ids();
            ids.to_app = fresh.iter().map(|(a, i, _)| (*i, *a)).collect();
            ids.to_agent = fresh.iter().map(|(a, i, _)| (*a, *i)).collect();
        }
        // The ops the last agent ran ended with it.
        self.seen().reset();
        *self.client.write().unwrap_or_else(|e| e.into_inner()) = client.clone();
        *self.child.lock().unwrap_or_else(|e| e.into_inner()) = child;
        self.pump(events.clone());
        for (app, id, r) in &fresh {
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

    /// A request to the agent; `user`: one of the user's (`users`), whose ops' prompts show while it waits.
    async fn dispatch_as(&self, json: &Value, user: bool) -> Result<Value, GbError> {
        let client = self.client();
        let mut v = match user {
            false => client.dispatch(json).await?,
            true => {
                let mut asking = None;
                let reply = client
                    .dispatch_noting(json, |id| {
                        let mut seen = self.seen();
                        seen.asked.insert(id, Asked { ops: 0, ssh_urls: SSH_URLS_PER_REQUEST });
                        asking = Some(Asking { seen: self.seen.clone(), id, generation: seen.generation });
                    })
                    .await;
                drop(asking);
                reply?
            }
        };
        self.ops_in_reply(&mut v);
        Ok(v)
    }

    /// An op id of this agent's, in the app's numbering; `None` for one past its bits (another connection's).
    fn op_in(&self, op: u64) -> Option<u64> {
        (op & !OP_MASK == 0).then(|| op | (u64::from(self.number) << OP_BITS))
    }

    /// The ops a reply names (a push's, a pull's, the queue's), in the app's numbering.
    fn ops_in_reply(&self, v: &mut Value) {
        let mut shift = |o: &mut Value| {
            if let Some(op) = o.get("op").and_then(Value::as_u64) {
                o["op"] = self.op_in(op).map_or(Value::Null, Value::from);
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

    /// An event of this agent's, in the app's ids; `None` for a repository no tab opened through the app, an op the
    /// app didn't see start there (or past `MAX_OPS` of them), an id past its bits, or a credential prompt for no op of
    /// the user's requests waiting (`Seen::users`).
    fn event_in(&self, AgentEvent { event: mut e, request }: AgentEvent) -> Option<AppEvent> {
        let ids = self.ids();
        let mut seen = self.seen();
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
                    item.op = self.op_in(item.op)?;
                }
            }
            AppEvent::OpStarted { op, repo: r, .. } => {
                some_repo(r)?;
                let theirs = *op;
                *op = self.op_in(theirs)?;
                if !seen.running.contains_key(&theirs) && seen.running.len() >= MAX_OPS {
                    seen.expire();
                    if seen.running.len() >= MAX_OPS {
                        return None;
                    }
                }
                // The agent's word for which request it runs for, taken only for one of the user's still waiting, a
                // few ops each.
                let user = seen.asked.get_mut(&request).filter(|a| a.ops < OPS_PER_REQUEST).map(|a| {
                    a.ops += 1;
                    request
                });
                seen.running.insert(theirs, user);
            }
            AppEvent::OpFinished { op, repo: r, .. } => {
                some_repo(r)?;
                seen.running.remove(op)?;
                *op = self.op_in(*op)?;
            }
            AppEvent::OpProgress { op, .. }
            | AppEvent::OpRemote { op, .. }
            | AppEvent::OpOutput { op, .. }
            | AppEvent::OpStashStep { op, .. } => {
                seen.running.contains_key(op).then_some(())?;
                *op = self.op_in(*op)?;
            }
            // Only for an op of one of the user's requests, while it waits: a prompt the agent makes up otherwise never
            // shows. The prompt then says which machine asks.
            AppEvent::AuthWaiting { prompt, op, repo: r, .. } => {
                some_repo(r)?;
                seen.users(*op)?;
                let (theirs, their_op) = (*prompt, *op);
                *prompt = self.op_in(theirs)?;
                *op = self.op_in(their_op)?;
                if !seen.prompts.contains_key(&theirs) && seen.prompts.len() >= MAX_PROMPTS {
                    return None;
                }
                seen.prompts.insert(theirs, their_op);
            }
            AppEvent::AuthResolved { prompt } => {
                seen.prompts.remove(prompt);
                *prompt = self.op_in(*prompt)?;
            }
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
                conn.dispatch_as(&json, users(&req)).await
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
    /// Where the profile keeps its settings (`profile_key`).
    key: String,
}

impl RepoFacts for AgentFacts {
    fn key(&self) -> String {
        self.key.clone()
    }

    fn machine(&self) -> Option<String> {
        Some(self.conn.key.clone())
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

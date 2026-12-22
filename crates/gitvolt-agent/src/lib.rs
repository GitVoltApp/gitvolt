//! The remote agent's end of the pipe (docs/decisions/remote-agent.md): the core's own
//! Request/answer API, served over a byte stream (`gitvolt-agent --stdio`: ssh's or
//! `docker exec -i`'s stdin and stdout). The frames, the hello and the client are `gitvolt-remote`'s.
//!
//! [`serve`] says hello, reads the app's welcome, then runs each request as its own task, so
//! replies go out in the order they finish; controls are applied in the order they come, before the
//! next message is read. The core's events go out as they happen, an op's progress coalesced when
//! the pipe falls behind; an `opStarted` carries the id of the app's request the op runs for, as the
//! app takes credential prompts only for ops of the requests it sent. An error or an event past what
//! the app reads of one is cut to fit first, not lost. When the app hangs up, the agent cancels its
//! operations (no one can answer their prompts), lets go of its watchers and returns.

pub mod folder;

use gitvolt_core::api::{Api, Reply, Request};
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::events::AppEvent;
use gitvolt_remote::frame::{Inbox, Kind, read_frame};
use gitvolt_remote::outbox::Outbox;
use gitvolt_remote::{AgentSettings, Call, Control, Hello, PROTOCOL, RemoteFacts, Welcome};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{broadcast, oneshot};
use tokio_util::task::TaskTracker;

/// What an error or an event may take on the pipe: the app drops one past `MAX_SMALL` (a hook's megabyte of stderr
/// would have lost the real error), so a long one's text is cut to fit, with room for the rest of it.
const SMALL: usize = gitvolt_remote::client::MAX_SMALL - 4096;
/// A long text's share before cutting it smaller still: an error's stderr, an op's message or output line.
const TEXT: usize = 64 << 10;

/// Once the app hung up: how long the requests still running get to end (their ops cancelled),
/// and the replies still queued to go out.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(5);

/// The agent's version, as the hello and `--version` say it: its own `Cargo.toml`'s, never the app's.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Where the agent writes: an async stream (a test's), or a blocking one on a thread of its own
/// (stdout: tokio's would buffer megabytes ahead of the pipe, `Outbox::run_blocking`).
pub enum Writer {
    Async(Box<dyn AsyncWrite + Unpin + Send>),
    Blocking(Box<dyn std::io::Write + Send>),
}

/// Serves one pipe until the app closes it. `Err` when the app was refused (its welcome missing or
/// of another protocol): the agent then exits with the message on its stderr.
pub async fn serve<R>(api: Arc<Api>, reader: R, writer: Writer, facts: RemoteFacts) -> Result<(), GbError>
where
    R: AsyncRead + Unpin + Send + 'static,
{
    serve_until(api, reader, writer, facts, std::future::pending()).await
}

/// [`serve`], ending as if the app hung up once `stop` is ready (a newer agent of the same connection took over).
pub async fn serve_until<R>(
    api: Arc<Api>,
    mut reader: R,
    writer: Writer,
    facts: RemoteFacts,
    stop: impl std::future::Future<Output = ()>,
) -> Result<(), GbError>
where
    R: AsyncRead + Unpin + Send + 'static,
{
    let outbox = Outbox::new();
    let writing = match writer {
        Writer::Async(w) => tokio::spawn(outbox.clone().run(w)),
        Writer::Blocking(w) => {
            let outbox = outbox.clone();
            tokio::task::spawn_blocking(move || outbox.run_blocking(w))
        }
    };
    let hello = Hello { protocol: PROTOCOL, agent_version: version().into(), facts };
    outbox.send(Kind::Hello, 0, json(&hello));
    let mut inbox = Inbox::default();
    let mut stop = std::pin::pin!(stop);
    let welcome = tokio::select! {
        w = read_welcome(&mut reader, &mut inbox) => w,
        // The link froze before the app answered.
        () = &mut stop => {
            tracing::info!("stopped before the welcome: a newer agent of this connection took over");
            outbox.close();
            let _ = tokio::time::timeout(SHUTDOWN_WAIT, writing).await;
            return Ok(());
        }
    };
    let welcome = welcome.and_then(|w| match w.protocol == PROTOCOL {
        true => Ok(w),
        false => Err(GbError::new(
            GbErrorKind::InvalidInput,
            format!("This agent ({}) speaks protocol {PROTOCOL}, and the app {}", version(), w.protocol),
        )),
    });
    let welcome = match welcome {
        Ok(w) => w,
        Err(e) => {
            // The refusal is the last thing the app reads.
            outbox.send(Kind::Error, 0, json(&e));
            outbox.close();
            let _ = tokio::time::timeout(SHUTDOWN_WAIT, writing).await;
            return Err(e);
        }
    };
    apply_settings(&api, &welcome.settings);
    let calls = Arc::new(Calls {
        outbox: outbox.clone(),
        next_id: AtomicU32::new(1),
        waiting: Mutex::new(Some(HashMap::new())),
    });
    if let Some(askpass) = api.askpass() {
        let calls = calls.clone();
        askpass.set_forge_ssh_url(Arc::new(move |url: String| {
            let calls = calls.clone();
            Box::pin(async move {
                match calls.call(Call::ForgeSshUrl { url }).await {
                    Ok(v) => v.as_str().map(str::to_string),
                    Err(e) => {
                        tracing::info!("the app had no SSH URL: {}", e.message);
                        None
                    }
                }
            })
        }));
    }
    let events = tokio::spawn(forward_events(api.clone(), api.subscribe(), outbox.clone()));
    let tasks = TaskTracker::new();
    let end = loop {
        let frame = tokio::select! {
            f = read_frame(&mut reader) => f,
            () = &mut stop => {
                tracing::info!("stopped: a newer agent of this connection took over");
                break Ok(());
            }
        };
        let frame = match frame {
            Ok(Some(frame)) => frame,
            Ok(None) => break Ok(()),
            Err(e) => break Err(e),
        };
        let msg = match inbox.push(frame) {
            Ok(Some(msg)) => msg,
            Ok(None) => continue,
            Err(e) => break Err(e),
        };
        match msg.kind {
            Kind::Request => {
                tasks.spawn(answer(api.clone(), outbox.clone(), msg.id, msg.payload));
            }
            Kind::Control => match serde_json::from_slice::<Control>(&msg.payload) {
                Ok(Control::ShowWorktree { repo, worktree }) => api.show_worktree(repo, &worktree),
                Ok(Control::Settings(s)) => apply_settings(&api, &s),
                Err(e) => tracing::warn!("an unknown control: {e}"),
            },
            Kind::CallJson => {
                let answer = serde_json::from_slice(&msg.payload).map_err(|e| GbError::other(e.to_string()));
                calls.answer(msg.id, answer);
            }
            Kind::CallError => calls.answer(msg.id, Err(decode_error(&msg.payload))),
            other => tracing::warn!("the app sent {other:?}, which only the agent sends"),
        }
    };
    if let Err(e) = end {
        tracing::warn!("the pipe broke: {e}");
    }
    // The app hung up: nobody can answer an op's prompts or see its end.
    for op in api.ops().running() {
        api.ops().cancel(op.id);
    }
    let _ = api.dispatch(Request::UnwatchAll).await;
    let _ = api.dispatch(Request::ReleaseAll).await;
    calls.fail_all();
    tasks.close();
    let _ = tokio::time::timeout(SHUTDOWN_WAIT, tasks.wait()).await;
    events.abort();
    outbox.close();
    let _ = tokio::time::timeout(SHUTDOWN_WAIT, writing).await;
    Ok(())
}

async fn read_welcome<R: AsyncRead + Unpin>(reader: &mut R, inbox: &mut Inbox) -> Result<Welcome, GbError> {
    let refused = |m: String| GbError::new(GbErrorKind::InvalidInput, m);
    loop {
        let frame = read_frame(reader).await.map_err(|e| refused(format!("The pipe broke before the welcome: {e}")))?;
        let Some(frame) = frame else { return Err(refused("The app closed the pipe before its welcome".into())) };
        let Some(msg) = inbox.push(frame).map_err(|e| refused(e.to_string()))? else { continue };
        if msg.kind != Kind::Welcome {
            return Err(refused(format!("The app began with {:?}, not its welcome", msg.kind)));
        }
        // A welcome from another protocol may not read as this one's: its version alone first.
        let v: serde_json::Value =
            serde_json::from_slice(&msg.payload).map_err(|e| refused(format!("An unreadable welcome: {e}")))?;
        let protocol = v.get("protocol").and_then(|p| p.as_u64()).unwrap_or(0) as u32;
        if protocol != PROTOCOL {
            return Ok(Welcome { protocol, settings: AgentSettings::default() });
        }
        return serde_json::from_value(v).map_err(|e| refused(format!("An unreadable welcome: {e}")));
    }
}

/// One request: its reply, or its error, with its id. The ops it begins name it (`ops::for_request`).
async fn answer(api: Arc<Api>, outbox: Arc<Outbox>, id: u32, payload: Vec<u8>) {
    let answer = match serde_json::from_slice::<Request>(&payload) {
        Ok(req) => gitvolt_core::ops::for_request(id, api.call(req)).await,
        Err(e) => Err(GbError::new(GbErrorKind::InvalidInput, format!("not a request this agent knows: {e}"))),
    };
    match answer {
        Ok(Reply::Json(v)) => outbox.send(Kind::Json, id, json(&v)),
        Ok(Reply::Bytes(b)) => outbox.send(Kind::Bytes, id, b),
        Err(e) => outbox.send(Kind::Error, id, error_json(&e)),
    }
}

/// The core's events, each a frame; an op's progress replaces its last one still queued. An `opStarted`'s frame has
/// the id of the app's request it runs for (0: none, a background one's).
async fn forward_events(api: Arc<Api>, mut events: broadcast::Receiver<AppEvent>, outbox: Arc<Outbox>) {
    use broadcast::error::RecvError;
    loop {
        match events.recv().await {
            Ok(ev) => {
                let Some(payload) = event_json(&ev) else {
                    tracing::warn!("an event too large for the app was dropped");
                    continue;
                };
                match ev {
                    AppEvent::OpProgress { op, .. } => outbox.send_latest(Kind::Event, 0, payload, op),
                    AppEvent::OpStarted { op, .. } => {
                        let request = api.ops().get(op).and_then(|o| o.request).unwrap_or(0);
                        outbox.send(Kind::Event, request, payload)
                    }
                    _ => outbox.send(Kind::Event, 0, payload),
                }
            }
            Err(RecvError::Lagged(n)) => tracing::warn!("{n} events lost before the pipe"),
            Err(RecvError::Closed) => break,
        }
    }
}

/// `s`, at most about `max` bytes of it: its head, and with `tail` its tail too, around a note of what was left out.
pub fn cut(s: &str, max: usize, tail: bool) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let head = s.floor_char_boundary(if tail { max / 2 } else { max });
    let rest = if tail { s.ceil_char_boundary(s.len() - max / 2) } else { s.len() };
    let left_out = rest - head;
    match tail {
        true => format!("{}\n… ({left_out} more bytes) …\n{}", &s[..head], &s[rest..]),
        false => format!("{}… ({left_out} more bytes)", &s[..head]),
    }
}

/// An error as the app reads it, within [`SMALL`]: its stderr cut to its head and tail, its message to its head.
pub fn error_json(e: &GbError) -> Vec<u8> {
    let out = json(e);
    if out.len() <= SMALL {
        return out;
    }
    let mut max = TEXT;
    loop {
        let mut e = e.clone();
        e.message = cut(&e.message, max / 4, false);
        e.stderr = e.stderr.as_deref().map(|s| cut(s, max, true));
        if max < 1024 {
            e.detail = None;
        }
        let out = json(&e);
        if out.len() <= SMALL || max < 1024 {
            return out;
        }
        max /= 4;
    }
}

/// An event as the app reads it, within [`SMALL`]: an op's message, output line or prompt cut to fit; `None` for one
/// that can't be.
pub fn event_json(ev: &AppEvent) -> Option<Vec<u8>> {
    let out = json(ev);
    if out.len() <= SMALL {
        return Some(out);
    }
    let mut max = TEXT;
    while max >= 256 {
        let mut ev = ev.clone();
        match &mut ev {
            AppEvent::OpFinished { message, command, .. } => {
                *message = message.as_deref().map(|m| cut(m, max, true));
                *command = command.as_deref().map(|c| cut(c, max / 4, false));
            }
            AppEvent::OpOutput { line, .. } => *line = cut(line, max, false),
            AppEvent::AuthWaiting { text, .. } => *text = cut(text, max / 4, false),
            _ => return None,
        }
        let out = json(&ev);
        if out.len() <= SMALL {
            return Some(out);
        }
        max /= 4;
    }
    None
}

/// The app's settings into the core: its store (in memory) and the account emails.
pub fn apply_settings(api: &Api, s: &AgentSettings) {
    let mut settings = api.store().with_settings(|a| a.clone());
    settings.prune = s.prune;
    settings.push_follow_tags = s.push_follow_tags;
    api.store().save_settings(settings);
    api.set_account_emails(Some(s.me_emails.clone()));
}

/// The agent's calls into the app, waiting for their answers.
struct Calls {
    outbox: Arc<Outbox>,
    next_id: AtomicU32,
    /// `None` once the pipe ended: a call then fails at once.
    waiting: Mutex<Option<HashMap<u32, oneshot::Sender<CallAnswer>>>>,
}

impl Calls {
    fn waiting(&self) -> std::sync::MutexGuard<'_, Option<HashMap<u32, oneshot::Sender<CallAnswer>>>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    async fn call(&self, call: Call) -> CallAnswer {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        match self.waiting().as_mut() {
            Some(waiting) => waiting.insert(id, tx),
            None => return Err(GbError::other("the app hung up")),
        };
        self.outbox.send(Kind::Call, id, json(&call));
        rx.await.unwrap_or_else(|_| Err(GbError::other("the app hung up")))
    }

    fn answer(&self, id: u32, answer: CallAnswer) {
        if let Some(tx) = self.waiting().as_mut().and_then(|w| w.remove(&id)) {
            let _ = tx.send(answer);
        }
    }

    fn fail_all(&self) {
        self.waiting().take();
    }
}

type CallAnswer = Result<serde_json::Value, GbError>;

fn json<T: serde::Serialize + ?Sized>(v: &T) -> Vec<u8> {
    serde_json::to_vec(v).unwrap_or_else(|e| json(&GbError::other(format!("serialize: {e}"))))
}

fn decode_error(payload: &[u8]) -> GbError {
    serde_json::from_slice(payload).unwrap_or_else(|_| GbError::other(String::from_utf8_lossy(payload).into_owned()))
}

/// What the hello says about this machine. `folder`: the agent's folder, else the system's temp
/// folder (where its private one is).
pub fn facts(folder: Option<&Path>) -> RemoteFacts {
    let git_version = std::process::Command::new("git")
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let temp = std::env::temp_dir();
    let at = folder.unwrap_or(&temp);
    RemoteFacts {
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        git_version,
        folder: folder.map(|f| f.display().to_string()),
        folder_writable: tempfile::NamedTempFile::new_in(at).is_ok(),
        folder_exec: folder::runs_programs(at),
        pid: std::process::id(),
    }
}

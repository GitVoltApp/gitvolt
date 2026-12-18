//! The app's end of the pipe: requests out with their ids, replies matched back to them in
//! whatever order they come, the agent's events onto a broadcast channel, and the agent's calls
//! answered by the app's handler.

use crate::frame::{Inbox, Kind, read_frame};
use crate::outbox::Outbox;
use crate::proto::{AgentSettings, Call, Control, Hello, PROTOCOL, Welcome};
use futures_util::future::BoxFuture;
use gitvolt_core::api::Reply;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::events::AppEvent;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, BufReader};
use tokio::sync::{broadcast, oneshot, watch};

/// How long the agent has to say hello once its pipe is open (the bootstrap has already run).
pub const HELLO_WAIT: Duration = Duration::from_secs(30);
/// The agent's last stderr lines kept, for the message a crash leaves.
const STDERR_LINES: usize = 50;
/// After the pipe ends, how long its stderr may take to finish arriving.
const STDERR_GRACE: Duration = Duration::from_millis(500);
/// The panic hook's prefix (`gitvolt-agent`'s `main`): the line a crash leaves.
pub const CRASH_PREFIX: &str = "gitvolt-agent: internal error: ";
/// A line of the agent's stderr is cut here: the rest of it is read and dropped.
pub const STDERR_LINE: usize = 4096;
/// The app doesn't trust the agent, so what it reads is bounded by what it is. A `blobBytes` reply is the biggest a
/// request gets (the core's own cap on a file it reads whole), a JSON reply next (the graph); an event, a call or an
/// error is small, and an agent's event can't hold more than `EVENTS` of them in memory together.
pub const MAX_BYTES_REPLY: usize = gitvolt_core::diff::MAX_FORCED_BYTES as usize + 1024;
pub const MAX_JSON_REPLY: usize = 128 << 20;
pub const MAX_SMALL: usize = 256 << 10;
/// Messages begun and not finished, and their bytes together: only replies to requests waiting get that far.
const MAX_PARTIAL: usize = 64;
const MAX_HELD: usize = 256 << 20;
/// The agent's events waiting for the app to read them.
const EVENTS: usize = 256;

/// Answers the agent's calls (`proto::Call`) with JSON, or an error.
pub type CallHandler = Arc<dyn Fn(Call) -> BoxFuture<'static, Result<serde_json::Value, GbError>> + Send + Sync>;

/// A handler that answers every call with an error: for an app that has nothing to answer with.
pub fn refuse_calls() -> CallHandler {
    Arc::new(|call| {
        Box::pin(async move { Err(GbError::new(GbErrorKind::InvalidInput, format!("no answer for {call:?}"))) })
    })
}

/// One connected agent.
#[derive(Clone)]
pub struct AgentClient {
    inner: Arc<Inner>,
}

type Waiting = HashMap<u32, oneshot::Sender<Result<Reply, GbError>>>;

struct Inner {
    outbox: Arc<Outbox>,
    hello: Hello,
    next_id: AtomicU32,
    /// The requests waiting for their replies; `Err` once the pipe ended, with why.
    waiting: Mutex<Result<Waiting, GbError>>,
    events: broadcast::Sender<AppEvent>,
    gone: watch::Sender<Option<GbError>>,
}

/// The agent's stderr: its log lines, and the message a crash leaves.
#[derive(Default)]
pub(crate) struct Stderr {
    lines: Mutex<VecDeque<String>>,
}

/// A child's stderr as it's kept: its last lines, and whether it ended.
pub(crate) type KeptStderr = (Arc<Stderr>, watch::Receiver<bool>);

/// Reads a child's stderr as it comes: each line, cut at [`STDERR_LINE`] and redacted as every log line is, to the app's
/// log (target `gitvolt_remote::agent`), the last [`STDERR_LINES`] kept.
pub(crate) fn keep_stderr(stderr: tokio::process::ChildStderr) -> KeptStderr {
    let kept = Arc::new(Stderr::default());
    let (done_tx, done) = watch::channel(false);
    let lines = kept.clone();
    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr);
        while let Some(line) = next_line(&mut reader, STDERR_LINE).await {
            let line = gitvolt_core::redact::redact(&line);
            tracing::info!(target: "gitvolt_remote::agent", "{line}");
            let mut kept = lines.lines.lock().unwrap_or_else(|e| e.into_inner());
            if kept.len() == STDERR_LINES {
                kept.pop_front();
            }
            kept.push_back(line);
        }
        let _ = done_tx.send(true);
    });
    (kept, done)
}

/// The next line, without its end, cut at `max` bytes (the rest of it read and dropped); `None` at the end.
pub(crate) async fn next_line<R: AsyncRead + Unpin>(reader: &mut BufReader<R>, max: usize) -> Option<String> {
    let mut line = Vec::new();
    let n = (&mut *reader).take(max as u64).read_until(b'\n', &mut line).await.ok()?;
    if n == 0 {
        return None;
    }
    if line.last() != Some(&b'\n') {
        // Cut: skip to the line's end, never holding more of it.
        let mut skip = Vec::new();
        loop {
            skip.clear();
            match (&mut *reader).take(max as u64).read_until(b'\n', &mut skip).await {
                Ok(0) | Err(_) => break,
                Ok(_) if skip.last() == Some(&b'\n') => break,
                Ok(_) => {}
            }
        }
        line.extend_from_slice("…".as_bytes());
    }
    let text = String::from_utf8_lossy(&line);
    Some(text.trim_end_matches(['\n', '\r']).to_string())
}

/// What the child's stderr said last, once it ended (or [`STDERR_GRACE`] passed).
pub(crate) async fn stderr_tail((kept, done): &KeptStderr) -> String {
    let mut done = done.clone();
    let _ = tokio::time::timeout(STDERR_GRACE, done.wait_for(|d| *d)).await;
    let lines = kept.lines.lock().unwrap_or_else(|e| e.into_inner());
    lines.iter().cloned().collect::<Vec<_>>().join("\n")
}

impl AgentClient {
    /// Over any pipe: waits for the agent's hello, answers it with `settings`, then serves.
    pub async fn connect<R, W>(
        reader: R,
        writer: W,
        settings: AgentSettings,
        calls: CallHandler,
    ) -> Result<Self, GbError>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::connect_with(reader, writer, settings, calls, None).await
    }

    /// Starts `cmd` (`ssh <host> <agent> --stdio`; the built agent in tests) with its stdin and
    /// stdout as the pipe and its stderr kept, and connects. The child is the caller's, to wait
    /// for; dropping it kills the agent.
    pub async fn spawn(
        cmd: &mut tokio::process::Command,
        settings: AgentSettings,
        calls: CallHandler,
    ) -> Result<(Self, tokio::process::Child), GbError> {
        use std::process::Stdio;
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| GbError::new(GbErrorKind::Io, format!("couldn't start the remote agent: {e}")))?;
        let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let (Some(stdin), Some(stdout), Some(stderr)) = (stdin, stdout, stderr) else {
            return Err(GbError::other("the remote agent's pipes weren't opened"));
        };
        let kept = keep_stderr(stderr);
        let client = Self::connect_with(stdout, stdin, settings, calls, Some(kept)).await?;
        Ok((client, child))
    }

    /// Over a child's pipes whose stderr is already kept: the bootstrap's, once it handed over.
    pub(crate) async fn connect_kept<R, W>(
        reader: R,
        writer: W,
        settings: AgentSettings,
        calls: CallHandler,
        stderr: KeptStderr,
    ) -> Result<Self, GbError>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::connect_with(reader, writer, settings, calls, Some(stderr)).await
    }

    async fn connect_with<R, W>(
        mut reader: R,
        writer: W,
        settings: AgentSettings,
        calls: CallHandler,
        stderr: Option<KeptStderr>,
    ) -> Result<Self, GbError>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let outbox = Outbox::new();
        tokio::spawn(outbox.clone().run(writer));
        let mut inbox = Inbox::bounded(1, MAX_SMALL);
        let hello = match tokio::time::timeout(HELLO_WAIT, read_hello(&mut reader, &mut inbox)).await {
            Ok(Ok(hello)) => hello,
            Ok(Err(e)) => {
                outbox.close();
                return Err(with_stderr(e, stderr.as_ref()).await);
            }
            Err(_) => {
                outbox.close();
                return Err(GbError::new(GbErrorKind::Network, "The remote agent didn't answer"));
            }
        };
        if hello.protocol != PROTOCOL {
            outbox.close();
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!(
                    "The remote agent ({}) speaks protocol {}, and this GitVolt {PROTOCOL}",
                    hello.agent_version, hello.protocol
                ),
            ));
        }
        outbox.send(Kind::Welcome, 0, to_vec(&Welcome { protocol: PROTOCOL, settings })?);
        let (gone, _) = watch::channel(None);
        let inner = Arc::new(Inner {
            outbox,
            hello,
            next_id: AtomicU32::new(1),
            waiting: Mutex::new(Ok(HashMap::new())),
            events: broadcast::channel(EVENTS).0,
            gone,
        });
        let inbox = Inbox::bounded(MAX_PARTIAL, MAX_HELD);
        tokio::spawn(read_loop(inner.clone(), reader, inbox, calls, stderr));
        Ok(AgentClient { inner })
    }

    pub fn hello(&self) -> &Hello {
        &self.inner.hello
    }

    /// A request's reply. `request` serializes as a `Request` does: `{"method": …, "params": …}`.
    pub async fn call<T: Serialize + ?Sized>(&self, request: &T) -> Result<Reply, GbError> {
        let payload = to_vec(request)?;
        let (tx, rx) = oneshot::channel();
        let id = {
            let mut waiting = self.inner.waiting();
            let waiting = waiting.as_mut().map_err(|e| e.clone())?;
            let id = loop {
                let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
                if id != 0 && !waiting.contains_key(&id) {
                    break id;
                }
            };
            waiting.insert(id, tx);
            id
        };
        self.inner.outbox.send(Kind::Request, id, payload);
        rx.await.unwrap_or_else(|_| Err(disconnected(None)))
    }

    /// A JSON request's reply (`call`'s, refusing a bytes reply), as `Api::dispatch`.
    pub async fn dispatch<T: Serialize + ?Sized>(&self, request: &T) -> Result<serde_json::Value, GbError> {
        match self.call(request).await? {
            Reply::Json(v) => Ok(v),
            Reply::Bytes(_) => Err(GbError::new(GbErrorKind::InvalidInput, "this request's reply is bytes, not JSON")),
        }
    }

    pub fn control(&self, control: &Control) -> Result<(), GbError> {
        self.inner.outbox.send(Kind::Control, 0, to_vec(control)?);
        Ok(())
    }

    /// The settings changed: the agent uses these from the next request on.
    pub fn set_settings(&self, settings: AgentSettings) -> Result<(), GbError> {
        self.control(&Control::Settings(settings))
    }

    /// The agent's events, as the core's own bus gives them.
    pub fn subscribe(&self) -> broadcast::Receiver<AppEvent> {
        self.inner.events.subscribe()
    }

    /// Closes the pipe's app end: the agent cancels its operations, lets go of its watchers and
    /// exits. Replies already on their way still arrive.
    pub fn close(&self) {
        self.inner.outbox.close();
    }

    /// Waits until the pipe ends; why it did.
    pub async fn disconnected(&self) -> GbError {
        let mut gone = self.inner.gone.subscribe();
        match gone.wait_for(|g| g.is_some()).await {
            Ok(g) => g.clone().unwrap_or_else(|| disconnected(None)),
            Err(_) => disconnected(None),
        }
    }
}

impl Inner {
    fn waiting(&self) -> std::sync::MutexGuard<'_, Result<Waiting, GbError>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn is_waiting(&self, id: u32) -> bool {
        self.waiting().as_ref().is_ok_and(|w| w.contains_key(&id))
    }

    fn answer(&self, id: u32, reply: Result<Reply, GbError>) {
        let tx = self.waiting().as_mut().ok().and_then(|w| w.remove(&id));
        match tx {
            Some(tx) => {
                let _ = tx.send(reply);
            }
            None => tracing::warn!("the remote agent answered request {id}, which isn't waiting"),
        }
    }
}

async fn read_hello<R: AsyncRead + Unpin>(reader: &mut R, inbox: &mut Inbox) -> Result<Hello, GbError> {
    loop {
        let frame = read_frame(reader).await.map_err(|e| disconnected(Some(e.to_string())))?;
        let Some(frame) = frame else { return Err(disconnected(None)) };
        let Some(msg) = inbox.push_within(frame, MAX_SMALL).map_err(|e| disconnected(Some(e.to_string())))? else {
            continue;
        };
        return match msg.kind {
            Kind::Hello => serde_json::from_slice(&msg.payload)
                .map_err(|e| GbError::other(format!("the remote agent's hello isn't readable: {e}"))),
            Kind::Error => Err(decode_error(&msg.payload)),
            other => Err(GbError::other(format!("the remote agent began with {other:?}, not its hello"))),
        };
    }
}

async fn read_loop<R: AsyncRead + Unpin>(
    inner: Arc<Inner>,
    mut reader: R,
    mut inbox: Inbox,
    calls: CallHandler,
    stderr: Option<KeptStderr>,
) {
    let why = loop {
        let frame = match read_frame(&mut reader).await {
            Ok(Some(frame)) => frame,
            Ok(None) => break disconnected(None),
            Err(e) => break disconnected(Some(e.to_string())),
        };
        let Some(kind) = Kind::from_byte(frame.kind) else {
            break disconnected(Some(format!("unknown frame kind {}", frame.kind)));
        };
        let limit = match kind {
            // A reply no request waits for (never asked, or answered already) is dropped unread.
            Kind::Json | Kind::Bytes | Kind::Error if frame.id != 0 && !inner.is_waiting(frame.id) => {
                tracing::warn!("the remote agent answered request {}, which isn't waiting", frame.id);
                inbox.discard(kind, frame.id);
                continue;
            }
            Kind::Bytes => MAX_BYTES_REPLY,
            Kind::Json => MAX_JSON_REPLY,
            _ => MAX_SMALL,
        };
        let msg = match inbox.push_within(frame, limit) {
            Ok(Some(msg)) => msg,
            Ok(None) => continue,
            Err(e) => break disconnected(Some(e.to_string())),
        };
        match msg.kind {
            Kind::Json => {
                let reply = serde_json::from_slice(&msg.payload)
                    .map(Reply::Json)
                    .map_err(|e| GbError::other(format!("the remote agent's reply isn't readable: {e}")));
                inner.answer(msg.id, reply);
            }
            Kind::Bytes => inner.answer(msg.id, Ok(Reply::Bytes(msg.payload))),
            // Id 0: the agent refuses the connection, and closes it.
            Kind::Error if msg.id == 0 => break decode_error(&msg.payload),
            Kind::Error => inner.answer(msg.id, Err(decode_error(&msg.payload))),
            Kind::Event => match serde_json::from_slice::<AppEvent>(&msg.payload) {
                Ok(ev) => {
                    let _ = inner.events.send(ev);
                }
                Err(e) => tracing::warn!("an event from the remote agent isn't readable: {e}"),
            },
            Kind::Call => {
                let (outbox, calls) = (inner.outbox.clone(), calls.clone());
                tokio::spawn(async move {
                    let answer = match serde_json::from_slice::<Call>(&msg.payload) {
                        Ok(call) => calls(call).await,
                        Err(e) => Err(GbError::new(GbErrorKind::InvalidInput, format!("unknown call: {e}"))),
                    };
                    match answer.and_then(|v| to_vec(&v)) {
                        Ok(json) => outbox.send(Kind::CallJson, msg.id, json),
                        Err(e) => outbox.send(Kind::CallError, msg.id, to_vec(&e).unwrap_or_default()),
                    }
                });
            }
            other => tracing::warn!("the remote agent sent {other:?}, which only the app sends"),
        }
    };
    let why = with_stderr(why, stderr.as_ref()).await;
    let waiting = std::mem::replace(&mut *inner.waiting(), Err(why.clone()));
    for (_, tx) in waiting.unwrap_or_default() {
        let _ = tx.send(Err(why.clone()));
    }
    inner.outbox.close();
    inner.gone.send_replace(Some(why));
}

/// The pipe ended; `cause` when reading it failed.
fn disconnected(cause: Option<String>) -> GbError {
    let message = match cause {
        Some(c) => format!("The connection to the remote agent broke: {c}"),
        None => "The connection to the remote agent closed".to_string(),
    };
    GbError::new(GbErrorKind::Network, message)
}

/// A pipe that ended says what the agent's stderr said last: the crash's message if it left one.
async fn with_stderr(mut e: GbError, stderr: Option<&KeptStderr>) -> GbError {
    let Some((kept, done)) = stderr else { return e };
    let mut done = done.clone();
    let _ = tokio::time::timeout(STDERR_GRACE, done.wait_for(|d| *d)).await;
    let lines = kept.lines.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(crash) = lines.iter().rev().find_map(|l| l.strip_prefix(CRASH_PREFIX)) {
        e.message = format!("The remote agent stopped on an internal error: {crash}");
    }
    if !lines.is_empty() {
        e.stderr = Some(lines.iter().cloned().collect::<Vec<_>>().join("\n"));
    }
    e
}

fn decode_error(payload: &[u8]) -> GbError {
    serde_json::from_slice(payload).unwrap_or_else(|_| GbError::other(String::from_utf8_lossy(payload).into_owned()))
}

fn to_vec<T: Serialize + ?Sized>(v: &T) -> Result<Vec<u8>, GbError> {
    serde_json::to_vec(v).map_err(|e| GbError::other(format!("serialize: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{CHUNK, put_frame};
    use crate::proto::RemoteFacts;
    use tokio::io::AsyncWriteExt;

    fn hello(protocol: u32) -> Vec<u8> {
        let facts = RemoteFacts {
            os: "linux".into(),
            arch: "x86_64".into(),
            git_version: Some("git version 2.50.0".into()),
            folder: None,
            folder_writable: true,
            folder_exec: true,
            pid: 1,
        };
        let mut wire = Vec::new();
        let h = Hello { protocol, agent_version: "9.9.9".into(), facts };
        put_frame(&mut wire, Kind::Hello as u8, 0, &serde_json::to_vec(&h).unwrap());
        wire
    }

    #[tokio::test]
    async fn an_agent_of_another_protocol_is_refused() {
        let (mut agent, app) = tokio::io::duplex(1 << 16);
        agent.write_all(&hello(PROTOCOL + 1)).await.unwrap();
        let (r, w) = tokio::io::split(app);
        let err = AgentClient::connect(r, w, AgentSettings::default(), refuse_calls()).await.err().unwrap();
        assert_eq!(err.kind, GbErrorKind::InvalidInput);
        assert!(err.message.contains(&format!("speaks protocol {}", PROTOCOL + 1)), "{}", err.message);
    }

    /// A client over a fake agent's pipe, its welcome read: the agent's ends.
    async fn connected()
    -> (AgentClient, tokio::io::ReadHalf<tokio::io::DuplexStream>, tokio::io::WriteHalf<tokio::io::DuplexStream>, Inbox)
    {
        let (agent, app) = tokio::io::duplex(1 << 20);
        let (mut agent_r, mut agent_w) = tokio::io::split(agent);
        agent_w.write_all(&hello(PROTOCOL)).await.unwrap();
        let (r, w) = tokio::io::split(app);
        let client = AgentClient::connect(r, w, AgentSettings::default(), refuse_calls()).await.unwrap();
        let mut inbox = Inbox::default();
        let welcome = inbox.push(read_frame(&mut agent_r).await.unwrap().unwrap()).unwrap().unwrap();
        assert_eq!(welcome.kind, Kind::Welcome);
        (client, agent_r, agent_w, inbox)
    }

    async fn send_frame(w: &mut (impl AsyncWriteExt + Unpin), kind: u8, id: u32, payload: &[u8]) {
        let mut wire = Vec::new();
        put_frame(&mut wire, kind, id, payload);
        w.write_all(&wire).await.unwrap();
    }

    /// A hostile agent's replies to requests the app never made (or answered already), however many and however big,
    /// are dropped as they come: never held, never read as JSON. The request waiting gets its own.
    #[tokio::test]
    async fn replies_no_request_waits_for_are_dropped_unread() {
        let (client, mut agent_r, mut agent_w, mut inbox) = connected().await;
        let pending = tokio::spawn({
            let client = client.clone();
            async move { client.dispatch(&serde_json::json!({"method": "commandLog"})).await }
        });
        let req = inbox.push(read_frame(&mut agent_r).await.unwrap().unwrap()).unwrap().unwrap();
        for id in 100..300 {
            send_frame(&mut agent_w, Kind::Json as u8 | crate::frame::MORE, id, &vec![b' '; CHUNK]).await;
        }
        send_frame(&mut agent_w, Kind::Bytes as u8, req.id + 1, b"unasked").await;
        send_frame(&mut agent_w, Kind::Json as u8, req.id, b"[1]").await;
        assert_eq!(pending.await.unwrap().unwrap(), serde_json::json!([1]));
        send_frame(&mut agent_w, Kind::Json as u8, req.id, b"[2]").await;
        assert!(
            tokio::time::timeout(Duration::from_millis(100), client.disconnected()).await.is_err(),
            "still connected"
        );
    }

    /// An event that unpacks past what an event can be (a zstd bomb: 8 MB of it in one small frame) ends the pipe
    /// rather than being unpacked.
    #[tokio::test]
    async fn an_event_bomb_ends_the_pipe() {
        let (client, _agent_r, mut agent_w, _) = connected().await;
        let bomb = zstd::bulk::compress(&vec![b'a'; 8 << 20], 3).unwrap();
        send_frame(&mut agent_w, Kind::Event as u8 | crate::frame::COMPRESSED, 0, &bomb).await;
        let why = tokio::time::timeout(Duration::from_secs(5), client.disconnected()).await.expect("it ended");
        assert!(why.message.contains("once unpacked"), "{}", why.message);
    }

    /// Messages begun and never finished, each with an id of its own: past a few dozen, the pipe ends.
    #[tokio::test]
    async fn a_flood_of_messages_begun_ends_the_pipe() {
        let (client, _agent_r, mut agent_w, _) = connected().await;
        for id in 0..=MAX_PARTIAL as u32 {
            send_frame(&mut agent_w, Kind::Event as u8 | crate::frame::MORE, id, b"{").await;
        }
        let why = tokio::time::timeout(Duration::from_secs(5), client.disconnected()).await.expect("it ended");
        assert!(why.message.contains("messages begun"), "{}", why.message);
    }

    /// A line of the agent's stderr is cut, the rest of it dropped as it's read, and redacted like every log line.
    #[tokio::test]
    async fn a_long_stderr_line_is_cut_and_redacted() {
        let token = format!("glpat-{}", "a".repeat(24));
        let text = format!("{}\nfetch with {token}\nlast\n", "x".repeat(1 << 20));
        let mut reader = BufReader::new(text.as_bytes());
        let first = next_line(&mut reader, STDERR_LINE).await.unwrap();
        assert!(first.len() <= STDERR_LINE + 3 && first.ends_with('…'), "{}", first.len());
        assert_eq!(next_line(&mut reader, STDERR_LINE).await.unwrap(), format!("fetch with {token}"));
        assert_eq!(next_line(&mut reader, STDERR_LINE).await.as_deref(), Some("last"));
        assert_eq!(next_line(&mut reader, STDERR_LINE).await, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_agents_stderr_is_kept_cut_and_redacted() {
        let token = format!("glpat-{}", "b".repeat(24));
        let mut sh = tokio::process::Command::new("sh");
        sh.args(["-c", &format!("head -c 300000 /dev/zero | tr '\\0' x >&2; echo >&2; echo \"token {token}\" >&2")])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        let mut child = sh.spawn().unwrap();
        let kept = keep_stderr(child.stderr.take().unwrap());
        let _ = child.wait().await;
        let tail = stderr_tail(&kept).await;
        let lines: Vec<&str> = tail.lines().collect();
        assert_eq!(lines.len(), 2, "{}", tail.len());
        assert!(lines[0].len() <= STDERR_LINE + 3, "{}", lines[0].len());
        assert_eq!(lines[1], "token ***");
    }

    #[tokio::test]
    async fn requests_in_flight_fail_when_the_pipe_closes() {
        let (agent, app) = tokio::io::duplex(1 << 16);
        let (mut agent_r, mut agent_w) = tokio::io::split(agent);
        agent_w.write_all(&hello(PROTOCOL)).await.unwrap();
        let (r, w) = tokio::io::split(app);
        let client = AgentClient::connect(r, w, AgentSettings::default(), refuse_calls()).await.unwrap();
        let mut inbox = Inbox::default();
        let welcome = inbox.push(read_frame(&mut agent_r).await.unwrap().unwrap()).unwrap().unwrap();
        assert_eq!(welcome.kind, Kind::Welcome);
        let pending = tokio::spawn({
            let client = client.clone();
            async move { client.call(&serde_json::json!({"method": "commandLog"})).await }
        });
        let req = inbox.push(read_frame(&mut agent_r).await.unwrap().unwrap()).unwrap().unwrap();
        assert_eq!(req.kind, Kind::Request);
        drop((agent_r, agent_w));
        let err = pending.await.unwrap().unwrap_err();
        assert_eq!(err.kind, GbErrorKind::Network);
        assert_eq!(client.disconnected().await.message, err.message);
        let after = client.call(&serde_json::json!({"method": "commandLog"})).await.unwrap_err();
        assert_eq!(after.message, err.message);
    }
}

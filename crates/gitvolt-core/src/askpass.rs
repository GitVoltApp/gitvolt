//! Askpass. Git and ssh run the GitVolt binary itself as `GIT_ASKPASS`/`SSH_ASKPASS`
//! with the prompt as its argument. In that mode (`run_client_from_env`) the process connects to
//! the running app's per-session Unix socket (path and a random token in its environment), asks,
//! and prints the answer on stdout. The app shows a modal for interactive ops; GitVolt-started
//! (background) ops are denied at once, never prompting.
//!
//! Security: the socket is `0600` in `$XDG_RUNTIME_DIR` (per-user, `0700`), a connecting peer
//! must be this user (`SO_PEERCRED`), and every request must carry the session's 32-hex token
//! (compared in constant time). A request for an op that isn't running, or for op `0` (a git
//! command outside any network op), is denied without reaching the UI.
//!
//! An HTTPS username or password prompt that can be tied to one remote of its op (`ssh_offer`)
//! also offers "Use SSH for <remote> instead": the SSH URL the forge gives for the project, else
//! one derived from the HTTPS URL. Choosing it cancels the prompt and notes the switch on the op,
//! whose failure then says so (`netops::user_cancelled`); the UI switches the remote and retries.
//!
//! Windows: the "socket" is a named pipe private to this user, whose client's token user is
//! checked ([`crate::platform::ipc`]). Git for Windows runs `GIT_ASKPASS` the same way (Git
//! Credential Manager, when configured, prompts in its own window first), and OpenSSH for
//! Windows honours `SSH_ASKPASS` with `SSH_ASKPASS_REQUIRE=force`.

use crate::error::{GbError, GbErrorKind};
use crate::events::{AppEvent, EventBus};
use crate::ops::{OpEntry, OpId, OpRegistry, OpRemote};
use crate::platform::ipc;
use crate::random::random_hex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;
use ts_rs::TS;

pub const ENV_SOCKET: &str = "GITVOLT_ASKPASS_SOCKET";
pub const ENV_TOKEN: &str = "GITVOLT_ASKPASS_TOKEN";
pub const ENV_OP: &str = "GITVOLT_ASKPASS_OP";
/// The longest request line read (a prompt is one short line; this only bounds a bad client).
const MAX_LINE: u64 = 64 * 1024;

#[derive(Serialize, Deserialize)]
struct ClientRequest {
    token: String,
    op: u64,
    prompt: String,
}

#[derive(Serialize, Deserialize, Default)]
struct ServerReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    answer: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    cancel: bool,
}

/// "Use SSH for `remote` instead": the remote a credential prompt is about, and the
/// SSH URL it would get.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SshOffer {
    pub remote: String,
    pub url: String,
}

/// The forge's SSH clone URL for an https remote URL, when an account covers its host
/// (`ForgeHub::ssh_clone_url`); the app's `Api` supplies it.
pub type ForgeSshUrl = Arc<dyn Fn(String) -> futures_util::future::BoxFuture<'static, Option<String>> + Send + Sync>;

/// git's HTTPS credential prompt (`Username for 'https://host': `, `Password for
/// 'https://user@host': `): the host it's for, lowercase, with a non-default port as
/// `remotes::forge_host` writes it. `None` for anything else: ssh's passphrase, PIN and host key
/// questions, plain http.
pub fn https_prompt_origin(prompt: &str) -> Option<String> {
    let p = prompt.trim();
    let url = p.strip_prefix("Username for '").or_else(|| p.strip_prefix("Password for '"))?.strip_suffix("':")?;
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let host = rest.split('/').next()?.rsplit('@').next()?.to_ascii_lowercase();
    let host = host.strip_suffix(":443").unwrap_or(&host);
    (!host.is_empty() && !host.starts_with(':') && !host.contains('\'')).then(|| host.to_string())
}

/// The remote of an op that a prompt for `origin` is about: the first on that host over https,
/// in the order the op reaches them. `None` when that one isn't `set-url`'s to switch.
pub fn tied_remote<'a>(remotes: &'a [OpRemote], origin: &str) -> Option<&'a OpRemote> {
    let https = |u: &str| u.trim().get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://"));
    let first =
        remotes.iter().find(|r| https(&r.url) && crate::remotes::forge_host(&r.url).as_deref() == Some(origin))?;
    first.settable.then_some(first)
}

/// Username prompts and ssh yes/no questions aren't secret; passwords, passphrases, PINs are.
/// ssh asking whether to trust a host's key (or to update it): a question a one-line prompt can't show the
/// fingerprint and warnings of, as a terminal does.
pub fn is_host_key_question(prompt: &str) -> bool {
    let p = prompt.to_ascii_lowercase();
    ["continue connecting", "authenticity of host", "accept updated hostkeys", "(yes/no"].iter().any(|w| p.contains(w))
}

pub fn is_secret(prompt: &str) -> bool {
    let p = prompt.trim().to_ascii_lowercase();
    !p.starts_with("username") && ["password", "passphrase", "pin", "token"].iter().any(|w| p.contains(w))
}

/// Call first thing in `main`: `Some(exit code)` when this process was started as askpass.
pub fn run_client_from_env() -> Option<i32> {
    let socket = std::env::var_os(ENV_SOCKET)?;
    let token = std::env::var(ENV_TOKEN).unwrap_or_default();
    let op = std::env::var(ENV_OP).ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let prompt = std::env::args().nth(1).unwrap_or_default();
    let mut stdout = std::io::stdout().lock();
    Some(client(Path::new(&socket), &token, op, &prompt, &mut stdout))
}

/// One request: `0` with the answer (and a newline) on `out`, or `1` (denied, cancelled, or the
/// app isn't there), which git and ssh read as "no credentials".
fn client(socket: &Path, token: &str, op: u64, prompt: &str, out: &mut dyn Write) -> i32 {
    let run = || -> std::io::Result<Option<String>> {
        let mut stream = ipc::connect(socket)?;
        let req = serde_json::to_string(&ClientRequest { token: token.into(), op, prompt: prompt.into() })?;
        stream.write_all(req.as_bytes())?;
        stream.write_all(b"\n")?;
        let line = stream.read_line_within(None)?;
        let reply: ServerReply = serde_json::from_str(line.trim()).unwrap_or_default();
        Ok(reply.answer.filter(|_| !reply.cancel))
    };
    match run() {
        Ok(Some(answer)) => {
            let ok = writeln!(out, "{answer}").and_then(|_| out.flush());
            if ok.is_ok() { 0 } else { 1 }
        }
        _ => 1,
    }
}

/// Constant-time equality (the token must not leak through timing).
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A prompt waiting for the user.
struct Pending {
    tx: oneshot::Sender<Option<String>>,
    op: OpId,
    ssh: Option<SshOffer>,
}

pub struct AskpassServer {
    path: PathBuf,
    pub(crate) token: String,
    exe: PathBuf,
    next_prompt: AtomicU64,
    pending: Mutex<HashMap<u64, Pending>>,
    ops: Arc<OpRegistry>,
    bus: EventBus,
    accept: Mutex<Option<tokio::task::JoinHandle<()>>>,
    forge_ssh_url: OnceLock<ForgeSshUrl>,
}

impl AskpassServer {
    /// Binds `dir/gitvolt-askpass-<pid>-<rand>.sock` (mode `0600`; on Windows the pipe of that
    /// name) and starts answering it. `exe` is the binary git runs as askpass (this one, in
    /// `run_client_from_env` mode).
    pub async fn start(dir: &Path, exe: PathBuf, ops: Arc<OpRegistry>, bus: EventBus) -> std::io::Result<Arc<Self>> {
        std::fs::create_dir_all(dir)?;
        let path = ipc::endpoint(dir, &format!("gitvolt-askpass-{}-{}.sock", std::process::id(), random_hex(4)));
        ipc::remove(&path);
        let mut listener = ipc::Listener::bind(&path)?.into_async()?;
        let server = Arc::new(Self {
            path,
            token: random_hex(16),
            exe,
            next_prompt: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            ops,
            bus,
            accept: Mutex::new(None),
            forge_ssh_url: OnceLock::new(),
        });
        let weak = Arc::downgrade(&server);
        let task = tokio::spawn(async move {
            loop {
                let stream = match listener.accept().await {
                    Ok(stream) => stream,
                    Err(e) => {
                        // EMFILE and friends: back off rather than spin; the listener stays up.
                        tracing::warn!("askpass accept failed: {e}");
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                        continue;
                    }
                };
                let Some(server) = weak.upgrade() else { break };
                tokio::spawn(async move { server.handle(stream).await });
            }
        });
        *server.accept_task() = Some(task);
        Ok(server)
    }

    fn accept_task(&self) -> MutexGuard<'_, Option<tokio::task::JoinHandle<()>>> {
        self.accept.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn pending(&self) -> MutexGuard<'_, HashMap<u64, Pending>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Where an SSH offer looks for the forge's URL first (set once; later calls are ignored).
    pub fn set_forge_ssh_url(&self, f: ForgeSshUrl) {
        let _ = self.forge_ssh_url.set(f);
    }

    pub fn socket_path(&self) -> &Path {
        &self.path
    }

    /// Environment for a git command. `op` is the network op this command belongs to; a command
    /// without one (`0`) is denied if it ever prompts.
    pub fn env_for(&self, op: Option<OpId>) -> Vec<(OsString, OsString)> {
        vec![
            ("GIT_ASKPASS".into(), self.exe.clone().into_os_string()),
            ("SSH_ASKPASS".into(), self.exe.clone().into_os_string()),
            // "force" (OpenSSH 8.4+): every ssh prompt (passphrase, host key, PIN) comes here,
            // display or not. "prefer" only uses askpass when DISPLAY/WAYLAND_DISPLAY is set and
            // otherwise reads the terminal.
            ("SSH_ASKPASS_REQUIRE".into(), "force".into()),
            (ENV_SOCKET.into(), self.path.clone().into_os_string()),
            (ENV_TOKEN.into(), self.token.clone().into()),
            (ENV_OP.into(), op.unwrap_or(0).to_string().into()),
        ]
    }

    /// The user's answer to prompt `prompt` (`authAnswer`); `None` cancels it.
    pub fn answer(&self, prompt: u64, answer: Option<String>) -> Result<(), GbError> {
        let p = self.pending().remove(&prompt);
        match p {
            Some(p) => {
                let _ = p.tx.send(answer);
                Ok(())
            }
            None => Err(GbError::new(GbErrorKind::InvalidInput, format!("no pending prompt {prompt}"))),
        }
    }

    /// "Use SSH for <remote> instead" on prompt `prompt` (`authUseSsh`): its op notes the switch,
    /// then the prompt is cancelled, so the op ends as Cancelled with the switch to make.
    pub fn use_ssh(&self, prompt: u64) -> Result<(), GbError> {
        let p = {
            let mut pending = self.pending();
            match pending.get(&prompt) {
                None => return Err(GbError::new(GbErrorKind::InvalidInput, format!("no pending prompt {prompt}"))),
                Some(p) if p.ssh.is_none() => {
                    return Err(GbError::new(GbErrorKind::InvalidInput, "This prompt can't switch to SSH"));
                }
                Some(_) => pending.remove(&prompt).expect("checked above"),
            }
        };
        if let (Some(entry), Some(offer)) = (self.ops.get(p.op), p.ssh) {
            entry.note_ssh_switch(offer);
        }
        let _ = p.tx.send(None);
        Ok(())
    }

    /// What an HTTPS credential prompt offers instead: its remote's SSH URL, when the prompt's
    /// host ties it to one remote of the op (`tied_remote`). The forge's URL first (a self-hosted
    /// GitLab's SSH may be on its own host or port), given a moment; else one derived from the
    /// https URL.
    async fn ssh_offer(&self, entry: &OpEntry, text: &str) -> Option<SshOffer> {
        let origin = https_prompt_origin(text)?;
        let remote = tied_remote(&entry.remotes(), &origin)?.clone();
        let forge = match self.forge_ssh_url.get() {
            Some(f) => {
                tokio::time::timeout(std::time::Duration::from_secs(2), f(remote.url.clone())).await.ok().flatten()
            }
            None => None,
        };
        let url = forge.or_else(|| crate::remotes::ssh_url_from_https(&remote.url))?;
        Some(SshOffer { remote: remote.name, url })
    }

    /// Stops answering and removes the socket (at app exit; also on drop).
    pub fn close(&self) {
        if let Some(task) = self.accept_task().take() {
            task.abort();
        }
        ipc::remove(&self.path);
    }

    async fn handle(&self, stream: ipc::Stream) {
        if !stream.from_this_user() {
            tracing::warn!("askpass: refused a connection from another user");
            return;
        }
        let (read, mut write) = stream.into_split();
        let mut reader = tokio::io::BufReader::new(read.take(MAX_LINE));
        let mut line = String::new();
        if reader.read_line(&mut line).await.is_err() {
            return;
        }
        let answer = match serde_json::from_str::<ClientRequest>(line.trim()) {
            Ok(req) if same(&req.token, &self.token) => {
                // If the client goes away (git killed), stop waiting for the user.
                let hangup = async {
                    let mut buf = [0u8; 1];
                    let _ = reader.read(&mut buf).await;
                };
                tokio::select! {
                    a = self.prompt(req.op, req.prompt) => a,
                    _ = hangup => None,
                }
            }
            _ => None,
        };
        let reply = match answer {
            Some(a) => ServerReply { answer: Some(a), cancel: false },
            None => ServerReply { answer: None, cancel: true },
        };
        let mut text = serde_json::to_string(&reply).unwrap_or_else(|_| "{\"cancel\":true}".into());
        text.push('\n');
        let _ = write.write_all(text.as_bytes()).await;
    }

    async fn prompt(&self, op: OpId, text: String) -> Option<String> {
        let entry = self.ops.get(op)?;
        if !entry.interactive {
            entry.deny_auth();
            return None;
        }
        if entry.cancel.is_cancelled() {
            return None;
        }
        if entry.refuses_host_keys() && is_host_key_question(&text) {
            tracing::warn!("askpass: refused ssh's question about a host key; connect once with ssh in a terminal");
            entry.deny_auth();
            return None;
        }
        let ssh = self.ssh_offer(&entry, &text).await;
        let id = self.next_prompt.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending().insert(id, Pending { tx, op, ssh: ssh.clone() });
        self.bus.emit(AppEvent::AuthWaiting {
            prompt: id,
            op,
            repo: entry.repo,
            secret: is_secret(&text),
            text: crate::redact::redact(&text),
            ssh,
        });
        // Also runs if this future is dropped (the client hung up): the modal always closes.
        let _resolved = Resolved { server: self, id };
        tokio::select! {
            a = rx => {
                let a = a.ok().flatten();
                if a.is_none() {
                    entry.note_prompt_cancelled();
                }
                a
            }
            _ = entry.cancel.cancelled() => None,
        }
    }
}

/// Drop guard: forgets the pending prompt and tells the UI it's resolved.
struct Resolved<'a> {
    server: &'a AskpassServer,
    id: u64,
}

impl Drop for Resolved<'_> {
    fn drop(&mut self) {
        self.server.pending().remove(&self.id);
        self.server.bus.emit(AppEvent::AuthResolved { prompt: self.id });
    }
}

impl Drop for AskpassServer {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests;

//! Single-instance guard (two instances on one
//! config dir would each write its settings over the other's).
//!
//! One GitVolt runs per config dir. The first to start holds an exclusive `flock` on
//! `<runtime dir>/gitvolt-instance-<key>.lock` for its whole life and listens on
//! `<runtime dir>/gitvolt-instance-<key>.sock` (mode `0600`), where `<key>` is a hash of
//! [`paths::config_dir`](crate::paths::config_dir). A later launch on the same config dir finds
//! the lock taken, sends its launch path (argv or `GITVOLT_OPEN`, made absolute against its own
//! working directory) over the socket and exits 0; the first one opens that path in a tab and
//! brings its window to the front. An instance with a throwaway `XDG_CONFIG_HOME` (the askpass
//! test in `docs/dev-setup.md`, verification runs) has its own key, so it still starts.
//!
//! The kernel drops the lock when its holder dies, however it dies, so a socket file left
//! behind by a crashed instance is stale exactly when the lock is free: the next launch takes
//! the lock, removes it and binds its own. The lock file itself is never removed (removing a
//! `flock`ed file lets two processes each lock a different inode).
//!
//! `GITVOLT_MULTI_INSTANCE=1` turns the guard off. If the guard can't be set up (no runtime dir,
//! an unbindable socket, a holder that never answers) the app runs unguarded rather than not at
//! all.
//!
//! The socket is distinct from the askpass one (`gitvolt-askpass-<pid>-<rand>.sock`), and the
//! check runs after `askpass::run_client_from_env` in `main`, so git running GitVolt as its
//! askpass never reaches it.
//!
//! Windows: the "socket" is the named pipe `\\.\pipe\gitvolt-instance-<key>.sock`, private to
//! this user (see [`crate::platform::ipc`]); the lock is a `LockFileEx` lock on the same file.
//! A pipe goes away with its last handle, so a crash leaves nothing stale behind.

use crate::platform::ipc;
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};

/// Set (to anything but `0` or empty) to run without the guard.
pub const ENV_MULTI: &str = "GITVOLT_MULTI_INSTANCE";
/// How long a later launch keeps trying while the lock is held but nothing answers yet: the
/// holder is between taking the lock and binding (microseconds), or is exiting (it removes its
/// socket first, then the lock goes with the process).
const CONNECT_PATIENCE: Duration = Duration::from_secs(3);
const RETRY: Duration = Duration::from_millis(25);
/// How long a forwarding launch waits for the first instance's acknowledgement. The request is
/// already queued in the socket by then, so a slow (still starting) first instance gets it anyway.
const ACK_WAIT: Duration = Duration::from_secs(2);
/// The longest request line read (one path; this only bounds a bad client).
const MAX_LINE: u64 = 64 * 1024;
const ACCEPT_BACKOFF_MIN: Duration = Duration::from_millis(100);
const ACCEPT_BACKOFF_MAX: Duration = Duration::from_secs(5);

/// What a later launch sends: its launch path, absolute, if it had one.
#[derive(Debug, Serialize, Deserialize)]
struct OpenRequest {
    path: Option<String>,
}

/// The outcome of [`claim`].
#[derive(Debug)]
pub enum Claim {
    /// This process is the instance for its config dir: keep it for the process's life and
    /// [`Primary::serve`] it once there's an async runtime.
    Primary(Primary),
    /// The running instance has this launch's path: exit 0.
    Forwarded,
    /// Run without the guard: the escape hatch (`None`), or why the guard couldn't be set up.
    Unguarded(Option<String>),
}

/// The lock (held while this lives) and the bound socket of the first instance.
#[derive(Debug)]
pub struct Primary {
    _lock: File,
    socket: PathBuf,
    listener: Mutex<Option<ipc::Listener>>,
    accept: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

/// The lock and socket's name: `gitvolt-instance-<key>`.
const NAME: &str = "gitvolt-instance";

/// `<dir>/gitvolt-instance-<key>.lock` and `.sock`, `<key>` the 64-bit FNV-1a hash of
/// `config_dir`'s components (so `a//b/` and `a/b` are one key) as 16 hex digits. Not a
/// security boundary (the runtime dir is this user's, `0700`): only a short, stable name. On
/// Windows, whose paths are case-insensitive, ASCII case doesn't change the key either, and the
/// `.sock` is a pipe name ([`ipc::endpoint`]).
pub fn instance_paths(runtime_dir: &Path, config_dir: &Path) -> (PathBuf, PathBuf) {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for comp in config_dir.components() {
        for b in comp.as_os_str().as_encoded_bytes().iter().chain(b"/") {
            let b = if cfg!(windows) { b.to_ascii_lowercase() } else { *b };
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    let stem = format!("{NAME}-{hash:016x}");
    (runtime_dir.join(format!("{stem}.lock")), ipc::endpoint(runtime_dir, &format!("{stem}.sock")))
}

/// [`claim`] for this process: off when [`ENV_MULTI`] is set, otherwise keyed by
/// [`paths::config_dir`](crate::paths::config_dir) in [`paths::runtime_dir`](crate::paths::runtime_dir).
pub fn claim_from_env(launch: Option<&str>) -> Claim {
    guard(std::env::var_os(ENV_MULTI).as_deref(), crate::paths::runtime_dir, &crate::paths::config_dir(), launch)
}

/// The escape hatch, then [`claim`] in the runtime dir `runtime_dir()` names.
fn guard(
    multi: Option<&OsStr>,
    runtime_dir: impl FnOnce() -> std::io::Result<PathBuf>,
    config_dir: &Path,
    launch: Option<&str>,
) -> Claim {
    if multi.is_some_and(|v| !v.is_empty() && v != "0") {
        return Claim::Unguarded(None);
    }
    match runtime_dir() {
        Ok(dir) => claim(&dir, config_dir, launch),
        Err(e) => Claim::Unguarded(Some(format!("no runtime dir: {e}"))),
    }
}

/// Becomes the instance for `config_dir` (lock + socket in `runtime_dir`), or hands `launch`
/// (made absolute against this process's working directory) to the one that already is. A
/// launch "path" that looks like a flag (`-…`) isn't forwarded: that launch only focuses.
pub fn claim(runtime_dir: &Path, config_dir: &Path, launch: Option<&str>) -> Claim {
    claim_within(runtime_dir, config_dir, launch, CONNECT_PATIENCE)
}

/// [`claim`], waiting at most `patience` for a lock holder to answer.
fn claim_within(runtime_dir: &Path, config_dir: &Path, launch: Option<&str>, patience: Duration) -> Claim {
    let (lock_path, socket) = instance_paths(runtime_dir, config_dir);
    let lock = match open_lock(&lock_path) {
        Ok(f) => f,
        Err(e) => return Claim::Unguarded(Some(format!("can't open {}: {e}", lock_path.display()))),
    };
    let path = absolute_launch(launch);
    let deadline = Instant::now() + patience;
    loop {
        match lock.try_lock() {
            Ok(()) => return become_primary(lock, socket),
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(std::fs::TryLockError::Error(e)) => {
                return Claim::Unguarded(Some(format!("can't lock {}: {e}", lock_path.display())));
            }
        }
        if let Ok(stream) = ipc::connect(&socket) {
            forward(stream, &OpenRequest { path: path.clone() });
            return Claim::Forwarded;
        }
        if Instant::now() >= deadline {
            return Claim::Unguarded(Some(format!(
                "another instance holds {} but doesn't answer on {}",
                lock_path.display(),
                socket.display()
            )));
        }
        std::thread::sleep(RETRY);
    }
}

/// A launch path made absolute against this process's working directory; none for a flag (`-…`).
fn absolute_launch(launch: Option<&str>) -> Option<String> {
    launch
        .filter(|p| !p.is_empty() && !p.starts_with('-'))
        .map(|p| std::path::absolute(p).map(|a| a.to_string_lossy().into_owned()).unwrap_or_else(|_| p.to_string()))
}

fn open_lock(path: &Path) -> std::io::Result<File> {
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new("/")))?;
    crate::platform::fs::private_file(std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false))
        .open(path)
}

/// With the lock held, any socket file there is a dead instance's: replace it with ours.
fn become_primary(lock: File, socket: PathBuf) -> Claim {
    ipc::remove(&socket);
    match ipc::Listener::bind(&socket) {
        Ok(listener) => Claim::Primary(Primary {
            _lock: lock,
            socket,
            listener: Mutex::new(Some(listener)),
            accept: Mutex::new(None),
        }),
        Err(e) => Claim::Unguarded(Some(format!("can't listen on {}: {e}", socket.display()))),
    }
}

/// Sends the request and waits (briefly) for the acknowledgement. Errors are ignored: the
/// request is queued in the socket once written, and a dead peer can't be helped either way.
fn forward(mut stream: ipc::Client, req: &OpenRequest) {
    let send = || -> std::io::Result<()> {
        let mut line = serde_json::to_string(req)?;
        line.push('\n');
        stream.write_all(line.as_bytes())?;
        stream.read_line_within(Some(ACK_WAIT))?;
        Ok(())
    };
    if let Err(e) = send() {
        eprintln!("gitvolt: forwarding to the running instance: {e}");
    }
}

impl Primary {
    /// The socket later launches connect to.
    pub fn socket_path(&self) -> &Path {
        &self.socket
    }

    /// Starts answering later launches (call once, inside a tokio runtime): each one's launch
    /// path (absolute, `None` if it had none) goes to `on_request`, which runs on the runtime.
    /// Only this user's processes are answered (`SO_PEERCRED`; the socket is `0600` anyway).
    pub fn serve(&self, on_request: impl Fn(Option<String>) + Send + Sync + 'static) -> std::io::Result<()> {
        let Some(listener) = self.listener.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return Err(std::io::Error::other("already serving"));
        };
        let mut listener = listener.into_async()?;
        let on_request = std::sync::Arc::new(on_request);
        let task = tokio::spawn(async move {
            // EMFILE and friends: back off (100 ms, doubling up to 5 s) rather than spin or flood
            // the log; the listener stays up, and the first success resets it.
            let mut backoff = ACCEPT_BACKOFF_MIN;
            loop {
                let stream = match listener.accept().await {
                    Ok(stream) => {
                        backoff = ACCEPT_BACKOFF_MIN;
                        stream
                    }
                    Err(e) => {
                        tracing::warn!("instance socket accept failed: {e}; retrying in {backoff:?}");
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(ACCEPT_BACKOFF_MAX);
                        continue;
                    }
                };
                let on_request = on_request.clone();
                tokio::spawn(async move {
                    if !stream.from_this_user() {
                        tracing::warn!("instance socket: refused a connection from another user");
                        return;
                    }
                    let (read, mut write) = stream.into_split();
                    let mut line = String::new();
                    if tokio::io::BufReader::new(read.take(MAX_LINE)).read_line(&mut line).await.is_err() {
                        return;
                    }
                    match serde_json::from_str::<OpenRequest>(line.trim()) {
                        Ok(req) => {
                            on_request(req.path);
                            let _ = write.write_all(b"{\"ok\":true}\n").await;
                        }
                        Err(e) => tracing::warn!("instance socket: bad request: {e}"),
                    }
                });
            }
        });
        *self.accept.lock().unwrap_or_else(|e| e.into_inner()) = Some(task);
        Ok(())
    }

    /// Stops answering and removes the socket (at app exit; also on drop). The lock stays held
    /// until the process (or this value) goes, so a launch in between waits for it to free up
    /// and then becomes the instance itself.
    pub fn close(&self) {
        if let Some(task) = self.accept.lock().unwrap_or_else(|e| e.into_inner()).take() {
            task.abort();
        }
        self.listener.lock().unwrap_or_else(|e| e.into_inner()).take();
        ipc::remove(&self.socket);
    }
}

impl Drop for Primary {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests;

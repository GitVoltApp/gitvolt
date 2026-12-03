//! Login-shell environment capture. Apps started from the desktop menu miss what the
//! user's shell setup adds (`SSH_AUTH_SOCK`, `PATH` entries, ...). We run
//! `$SHELL -l -i -c '<script>'` once, in the background, with a 5 s timeout, and use the result
//! for every git command and every editor we launch. Output before a marker line is shell noise
//! (motd, rc echo) and is ignored.
//!
//! The app starts the shell first thing in `main` ([`ShellEnv::start`]), so a slow shell setup
//! (often half a second or more) runs while the webview starts, not after it, when the first git
//! command would wait on it; the first [`ShellEnv::get`] collects it.
//!
//! The capture shell is a child like any other (`openers::launch_command`): GitVolt's own
//! variables (`openers::PRIVATE_ENV`) are removed and the app's [`ChildEnvHook`] runs on it, so
//! the session's values of what the app changed for itself (`GDK_BACKEND`, ...) are what the
//! shell sees and what the capture returns. `PRIVATE_ENV` is also dropped from the result, in
//! case the user's shell setup exports one itself.
//!
//! macOS: an app started from Finder or the Dock gets launchd's bare `PATH` (no Homebrew), which
//! is exactly what the capture fixes; the shell is `$SHELL` (zsh by default), else the account's
//! own login shell.
//!
//! Windows has no login shell to ask: an app started from the Start menu already has the user's
//! environment, so nothing is captured and git inherits the process environment.

use crate::openers::{ChildEnvHook, PRIVATE_ENV};
use crate::platform::process::{Group, own_session};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::sync::OnceCell;

pub const ENV_MARKER: &str = "__GITVOLT_ENV_START__";
pub const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);
/// After the shell exits, how long its output may take to finish arriving.
const OUTPUT_GRACE: Duration = Duration::from_millis(300);
const SCRIPT: &str = "printf '%s\\n' __GITVOLT_ENV_START__; env -0";
const SKIP: [&[u8]; 4] = [b"PWD", b"OLDPWD", b"SHLVL", b"_"];

/// A captured environment, shared by every git command and launch that uses it.
pub type EnvVars = Arc<Vec<(OsString, OsString)>>;

pub struct ShellEnv {
    shell: Option<PathBuf>,
    timeout: Duration,
    hook: Option<ChildEnvHook>,
    /// The shell [`ShellEnv::start`] started, for the first [`ShellEnv::get`] to collect.
    started: Mutex<Option<Started>>,
    cell: OnceCell<Option<EnvVars>>,
}

/// A capture shell already started (or that failed to start), and when.
struct Started {
    child: std::io::Result<std::process::Child>,
    at: Instant,
}

impl ShellEnv {
    /// `$SHELL`, or no capture at all if it isn't set.
    pub fn from_login_shell() -> Arc<Self> {
        Self::login_shell(None)
    }

    /// [`Self::from_login_shell`], with the shell started through the app's child-env hook
    /// (`desktop::restore_child_env`), so it sees the session's environment, not CEF's.
    pub fn from_login_shell_with_hook(hook: ChildEnvHook) -> Arc<Self> {
        Self::login_shell(Some(hook))
    }

    fn login_shell(hook: Option<ChildEnvHook>) -> Arc<Self> {
        // Windows: no capture (see the module docs), even with a `SHELL` from Git Bash or MSYS.
        let shell = if cfg!(unix) { std::env::var_os("SHELL").map(PathBuf::from) } else { None };
        #[cfg(target_os = "macos")]
        let shell = shell.or_else(account_shell);
        Arc::new(Self { shell, timeout: CAPTURE_TIMEOUT, hook, started: Mutex::new(None), cell: OnceCell::new() })
    }

    pub fn with_shell(shell: PathBuf, timeout: Duration) -> Arc<Self> {
        Arc::new(Self { shell: Some(shell), timeout, hook: None, started: Mutex::new(None), cell: OnceCell::new() })
    }

    /// [`Self::with_shell`], started through `hook` (see [`Self::from_login_shell_with_hook`]).
    pub fn with_shell_and_hook(shell: PathBuf, timeout: Duration, hook: ChildEnvHook) -> Arc<Self> {
        Arc::new(Self {
            shell: Some(shell),
            timeout,
            hook: Some(hook),
            started: Mutex::new(None),
            cell: OnceCell::new(),
        })
    }

    /// An already-known environment (tests).
    pub fn fixed(vars: Vec<(OsString, OsString)>) -> Arc<Self> {
        Arc::new(Self {
            shell: None,
            timeout: CAPTURE_TIMEOUT,
            hook: None,
            started: Mutex::new(None),
            cell: OnceCell::new_with(Some(Some(Arc::new(vars)))),
        })
    }

    /// Starts the capture shell now, with `env` as its whole environment (before the hook), for
    /// the first [`Self::get`] to collect; the timeout counts from now. No thread and no async
    /// runtime: for the top of `main`, before anything changes the process environment, while
    /// nothing else can read it. Nothing without a shell, or once started or captured.
    pub fn start(&self, env: Vec<(OsString, OsString)>) {
        let Some(shell) = self.shell.as_deref() else { return };
        let mut started = self.started.lock().unwrap_or_else(|e| e.into_inner());
        if started.is_some() || self.cell.initialized() {
            return;
        }
        let mut cmd = command(shell, Some(env), self.hook.as_ref());
        *started = Some(Started { child: spawn(&mut cmd), at: Instant::now() });
    }

    /// The captured environment, or `None` (use the app's own). The first caller collects the
    /// shell [`Self::start`] started, else runs the capture; callers that arrive meanwhile wait
    /// for it (bounded by the timeout).
    pub async fn get(&self) -> Option<Arc<Vec<(OsString, OsString)>>> {
        self.cell
            .get_or_init(|| async {
                let shell = self.shell.as_deref()?;
                let early = self.started.lock().unwrap_or_else(|e| e.into_inner()).take();
                let Started { child, at } = early.unwrap_or_else(|| {
                    let mut cmd = command(shell, None, self.hook.as_ref());
                    Started { child: spawn(&mut cmd), at: Instant::now() }
                });
                let vars = match child {
                    Ok(child) => collect(child, at, self.timeout).await,
                    Err(e) => {
                        tracing::warn!("cannot run {}: {e}", shell.display());
                        None
                    }
                };
                if vars.is_some() {
                    tracing::info!(
                        "login shell environment captured {} ms after the shell started",
                        at.elapsed().as_millis()
                    );
                } else {
                    tracing::warn!("login shell environment not captured; git runs with GitVolt's own environment");
                }
                vars.map(Arc::new)
            })
            .await
            .clone()
    }

    /// The captured environment if the capture has finished, without waiting or starting it:
    /// for synchronous callers (the app's editor launcher) after something awaited [`Self::get`].
    pub fn captured(&self) -> Option<EnvVars> {
        self.cell.get().cloned().flatten()
    }

    /// Starts the capture in the background at startup.
    pub async fn warm(self: Arc<Self>) {
        let _ = self.get().await;
    }
}

/// The account's login shell (its directory record), for an app launched without `$SHELL`.
#[cfg(target_os = "macos")]
fn account_shell() -> Option<PathBuf> {
    nix::unistd::User::from_uid(nix::unistd::getuid()).ok().flatten().map(|u| u.shell).filter(|s| s.is_absolute())
}

/// The capture shell's command: `env` (else the app's own environment) without GitVolt's own
/// variables, then the hook, in a session of its own.
fn command(shell: &Path, env: Option<Vec<(OsString, OsString)>>, hook: Option<&ChildEnvHook>) -> std::process::Command {
    let mut cmd = std::process::Command::new(shell);
    cmd.args(["-l", "-i", "-c", SCRIPT]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    if let Some(env) = env {
        cmd.env_clear().envs(env);
    }
    for var in PRIVATE_ENV {
        cmd.env_remove(var);
    }
    if let Some(hook) = hook {
        hook(&mut cmd);
    }
    // A new session, not just a process group: the shell has no controlling terminal. In a
    // background group of a terminal's session (a dev run), `-i` would make it touch the tty and
    // stop on SIGTTIN/SIGTTOU until the timeout. As a session leader its pgid is its pid, so
    // killing the group reaches everything it started.
    own_session(&mut cmd);
    cmd
}

/// Kills the shell's group when dropped armed: on a timeout, or a capture abandoned midway (its
/// future dropped), nothing it started keeps running.
struct KillOnDrop(Option<Group>);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(group) = &self.0 {
            group.kill();
        }
    }
}

/// Reads the shell started at `at` until it exits (killed once `timeout` has passed since `at`),
/// then parses what it printed.
async fn collect(mut child: std::process::Child, at: Instant, timeout: Duration) -> Option<Vec<(OsString, OsString)>> {
    let mut guard = KillOnDrop(Some(Group::of_std(&child)));
    let stdout = child.stdout.take().expect("stdout is piped");
    let buf = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut reader = match tokio::process::ChildStdout::from_std(stdout) {
        Ok(mut stdout) => {
            let buf = buf.clone();
            tokio::spawn(async move {
                let mut chunk = [0u8; 8192];
                while let Ok(n @ 1..) = stdout.read(&mut chunk).await {
                    buf.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(&chunk[..n]);
                }
            })
        }
        Err(e) => {
            tracing::warn!("cannot read the login shell's output: {e}");
            tokio::spawn(async {})
        }
    };
    // Wait for the shell itself (off the async workers: a std child), then give its output a
    // short grace: a background job the rc files started may keep the pipe open long after the
    // shell (and its `env -0`) are done. After a timeout the kill ends the wait, which reaps it.
    let mut wait = tokio::task::spawn_blocking(move || child.wait());
    let waited = tokio::time::timeout(timeout.saturating_sub(at.elapsed()), &mut wait).await;
    if matches!(waited, Ok(Ok(Ok(_)))) {
        guard.0 = None;
        let _ = tokio::time::timeout(OUTPUT_GRACE, &mut reader).await;
    }
    drop(guard);
    // Dropping a JoinHandle would leave the reader running; stop it (a no-op once it's done).
    reader.abort();
    let out = std::mem::take(&mut *buf.lock().unwrap_or_else(|e| e.into_inner()));
    match waited {
        Ok(Ok(Ok(_))) => parse_env_output(&out)
            .map(|vars| vars.into_iter().filter(|(k, _)| !PRIVATE_ENV.iter().any(|p| k == p)).collect()),
        Ok(Ok(Err(e))) => {
            tracing::warn!("login shell failed: {e}");
            None
        }
        Ok(Err(e)) => {
            tracing::warn!("login shell wait failed: {e}");
            None
        }
        Err(_) => {
            tracing::warn!("login shell environment capture timed out after {timeout:?}");
            None
        }
    }
}

/// `cmd.spawn()`, retried briefly on `ETXTBSY`: a shell binary that was just written (an update
/// in progress, or a test's fake shell) stays "busy" while any other thread's fork still holds
/// the writer's descriptor, until that child execs.
fn spawn(cmd: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    let mut attempts = 0;
    loop {
        match cmd.spawn() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempts < 5 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            r => return r,
        }
    }
}

/// `env -0` output after the marker line: NUL-separated `KEY=VALUE` entries.
pub fn parse_env_output(out: &[u8]) -> Option<Vec<(OsString, OsString)>> {
    let marker = format!("{ENV_MARKER}\n");
    let start = out.windows(marker.len()).position(|w| w == marker.as_bytes())? + marker.len();
    let vars: Vec<(OsString, OsString)> = out[start..]
        .split(|b| *b == 0)
        .filter_map(|entry| {
            let eq = entry.iter().position(|b| *b == b'=')?;
            if eq == 0 || SKIP.contains(&&entry[..eq]) {
                return None;
            }
            Some((
                crate::platform::osstr::from_vec(entry[..eq].to_vec()),
                crate::platform::osstr::from_vec(entry[eq + 1..].to_vec()),
            ))
        })
        .collect();
    (!vars.is_empty()).then_some(vars)
}

#[cfg(test)]
mod tests;

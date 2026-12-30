//! The single runner for every git CLI invocation.

use crate::error::{GbError, GbErrorKind, classify_stderr};
use crate::log::{CommandLog, CommandLogEntry, STDERR_LOG_LIMIT, truncate_utf8};
use crate::platform::fs::FileId;
use crate::platform::process::{Group, KILL_LEAVES_LOCKS};
use crate::redact::redact;
use crate::shellenv::{EnvVars, ShellEnv};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc::UnboundedSender;
pub use tokio_util::sync::CancellationToken;

pub const MIN_GIT: (u32, u32, u32) = (2, 40, 0);
pub const LOCAL_TIMEOUT: Duration = Duration::from_secs(60);
/// How much of a command's stderr is kept in memory (a long clone's progress can be large).
const STDERR_KEEP: usize = 1 << 20;
/// The longest streamed stderr line: a stream with no `\r`/`\n` is flushed in pieces this size.
const PENDING_MAX: usize = 64 * 1024;
/// How long the output pipes may stay open after git exits (a background process it left
/// behind still holding them) before the run gives up on them.
const PIPE_GRACE: Duration = Duration::from_secs(2);

/// How a run that never started (the program can't be executed) begins its error message.
const SPAWN_FAILED: &str = "failed to run ";

/// The program couldn't be started at all (missing, not executable), as opposed to one that ran
/// and failed or timed out.
pub fn is_spawn_failure(e: &GbError) -> bool {
    e.kind == GbErrorKind::Io && e.message.starts_with(SPAWN_FAILED)
}

#[derive(Clone)]
pub struct GitCli {
    bin: PathBuf,
    env: Arc<Vec<(OsString, OsString)>>,
    hook: Option<CommandHook>,
    log: Arc<CommandLog>,
    shell_env: Option<Arc<ShellEnv>>,
    include: Arc<RwLock<Option<PathBuf>>>,
    /// Each bare program name's full path, as found in the `PATH` it was searched in
    /// (`platform::process::search_path`): the next command with that same `PATH` starts it
    /// without the search. Shared by every clone of this runner.
    found: Arc<Mutex<HashMap<PathBuf, (OsString, PathBuf)>>>,
    /// Windows: git didn't start without its launcher (`launcher`), so it starts with it from then on.
    launcher_only: Arc<AtomicBool>,
}

/// Adjusts every command just before it starts, after the runner's own environment: the app
/// uses it to give children the session's values of what it changed for itself. It may run
/// twice for one command (`run_bin` builds it again to start git by its full path), so it
/// only sets the command up.
pub type CommandHook = Arc<dyn Fn(&mut std::process::Command) + Send + Sync>;

pub struct GitInvocation {
    cwd: PathBuf,
    args: Vec<OsString>,
    timeout: Option<Duration>,
    cancel: Option<CancellationToken>,
    envs: Vec<(OsString, OsString)>,
    stderr_lines: Option<UnboundedSender<String>>,
    /// stdout's lines go to `stderr_lines` too (`stream_stdout_too`).
    stdout_lines: bool,
    detach: bool,
    /// Built by `GitInvocation::write`: git's normal locks (no `GIT_OPTIONAL_LOCKS=0`).
    write: bool,
    /// A read that may refresh the index's stat info (`refresh_index`): git's optional locks.
    refresh: bool,
    /// Fed to git's stdin, then closed; `None` = `/dev/null`.
    stdin: Option<Vec<u8>>,
    /// On cancel or timeout: SIGTERM, then SIGKILL after this (writes); `None` = SIGKILL at once.
    term_grace: Option<Duration>,
    /// Exit codes besides 0 that count as success (`ok_exit`).
    ok_exit: Vec<i32>,
    /// Keep at most this many bytes of stdout (`stdout_limit`).
    stdout_limit: Option<u64>,
}

/// How long a cancelled or timed-out write has to exit after SIGTERM before SIGKILL.
pub const WRITE_TERM_GRACE: Duration = Duration::from_secs(2);

impl GitInvocation {
    /// A write: no `GIT_OPTIONAL_LOCKS=0` (git's normal locks), never an editor
    /// (`GIT_EDITOR=true`, `GIT_MERGE_AUTOEDIT=no`), and a cancel that lets git clean up its
    /// `.lock` files first. Only `crate::write` can make the token.
    pub(crate) fn write<I, S>(proof: &crate::write::WriteToken, cwd: impl Into<PathBuf>, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        // `submodule.recurse=false`: with the user's `submodule.recurse=true`, a `reset --hard`,
        // a `restore` or a `switch` would run inside every submodule too, discarding its
        // uncommitted work, which no snapshot carries. GitVolt never recurses
        // on a write that moves the worktree; a read is unaffected.
        Self::writer(proof, cwd, &["-c", "submodule.recurse=false"], args)
    }

    /// A network write (a push, a remote branch delete, a pull's fetch): `write` without the
    /// `submodule.recurse=false` pin. That pin also overrides `push.recurseSubmodules`, which
    /// defaults to `submodule.recurse`, and would silently drop the user's own push guard
    /// (`check`, `on-demand`). None of these touch the worktree.
    pub(crate) fn network_write<I, S>(proof: &crate::write::WriteToken, cwd: impl Into<PathBuf>, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        Self::writer(proof, cwd, &[], args)
    }

    fn writer<I, S>(_proof: &crate::write::WriteToken, cwd: impl Into<PathBuf>, pins: &[&str], args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        // No editor can open in any write: the env beats config for the sequence editor, and
        // the `-c` pairs cover `core.editor`/`sequence.editor` from the user's config. A caller
        // that needs a real rebase todo sets its own `GIT_SEQUENCE_EDITOR` with `.env` after.
        let mut inv = Self::new(
            cwd,
            ["-c", "core.editor=true", "-c", "sequence.editor=true"].into_iter().chain(pins.iter().copied()),
        )
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env("GIT_MERGE_AUTOEDIT", "no")
        // A signing commit (`commit.gpgsign`) asks gpg-agent for the key's passphrase,
        // and the agent shows its pinentry on the terminal gpg names in `GPG_TTY` (else the
        // one the agent was started from). A TTY pinentry there waits on a terminal nobody
        // looks at, forever. `/dev/null` is no terminal: a TTY pinentry fails at once with
        // gpg's error, while a GUI one (DISPLAY, WAYLAND_DISPLAY) still asks.
        .env("GPG_TTY", "/dev/null");
        inv.args.extend(args.into_iter().map(Into::into));
        inv.write = true;
        inv.term_grace = Some(WRITE_TERM_GRACE);
        inv
    }

    /// Bytes for git's stdin (`commit -F -`, `update-index -z --index-info`, `--pathspec-from-file=-`):
    /// paths never go on argv when there can be many.
    pub fn stdin(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(bytes.into());
        self
    }

    pub fn is_write(&self) -> bool {
        self.write
    }

    /// A read that refreshes the index's stat info as it does in a terminal (`git status`
    /// writes back what it re-hashed when it can take `index.lock` at once, and skips that
    /// when it can't). Without it, a read runs with `GIT_OPTIONAL_LOCKS=0` and changes nothing.
    /// The permit proves no GitVolt write runs meanwhile.
    pub(crate) fn refresh_index(mut self, _permit: &crate::write::queue::RefreshPermit<'_>) -> Self {
        self.refresh = true;
        self
    }

    /// A write's cancel for a command that isn't a write (a fetch, a clone): SIGTERM, then
    /// SIGKILL after `grace`, so git can remove the ref locks it holds (`refs/remotes/…lock`,
    /// `packed-refs.lock`). The environment stays a read's (`GIT_OPTIONAL_LOCKS=0`).
    pub(crate) fn term_grace(mut self, grace: Duration) -> Self {
        self.term_grace = Some(grace);
        self
    }
}

impl GitInvocation {
    pub fn new<I, S>(cwd: impl Into<PathBuf>, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        Self {
            cwd: cwd.into(),
            args: args.into_iter().map(Into::into).collect(),
            timeout: Some(LOCAL_TIMEOUT),
            cancel: None,
            envs: Vec::new(),
            stderr_lines: None,
            stdout_lines: false,
            detach: false,
            write: false,
            refresh: false,
            stdin: None,
            term_grace: None,
            ok_exit: Vec::new(),
            stdout_limit: None,
        }
    }

    /// `None` = no timeout (network operations).
    pub fn timeout(mut self, t: Option<Duration>) -> Self {
        self.timeout = t;
        self
    }

    /// An exit code that counts as success besides 0 (`diff --no-index` exits 1 on a difference).
    pub fn ok_exit(mut self, code: i32) -> Self {
        self.ok_exit.push(code);
        self
    }

    /// Keeps only the first `n` bytes of stdout (the head of a large blob: a hex dump, a binary
    /// sniff). Once `n` bytes are in, git is stopped (a read: SIGKILL) and the run succeeds with
    /// them, so neither memory nor time grows with the rest of the output.
    pub fn stdout_limit(mut self, n: u64) -> Self {
        self.stdout_limit = Some(n);
        self
    }

    pub fn cancel(mut self, token: CancellationToken) -> Self {
        self.cancel = Some(token);
        self
    }

    /// An environment variable for this command only (over `with_env`, under the fixed ones).
    pub fn env(mut self, k: impl Into<OsString>, v: impl Into<OsString>) -> Self {
        self.envs.push((k.into(), v.into()));
        self
    }

    /// [`Self::env`] for several variables.
    pub fn envs(mut self, vars: impl IntoIterator<Item = (OsString, OsString)>) -> Self {
        self.envs.extend(vars);
        self
    }

    /// Streams stderr as it arrives: one redacted, trimmed, non-empty line per `\r` or `\n`
    /// (git progress rewrites its line with `\r`). The full stderr is still collected.
    pub fn stream_stderr(mut self, tx: UnboundedSender<String>) -> Self {
        self.stderr_lines = Some(tx);
        self
    }

    /// With `stream_stderr`, stdout's lines are streamed on the same channel too (git-lfs prints
    /// its progress meter on stdout). The full stdout is still collected.
    pub fn stream_stdout_too(mut self) -> Self {
        self.stdout_lines = true;
        self
    }

    /// Runs git in a new session (`setsid`), with no controlling terminal (network ops):
    /// ssh, a credential helper or git itself then can't open `/dev/tty` to prompt, so a prompt
    /// either reaches askpass or fails at once. Without this, an app started from a shell leaves
    /// its terminal to them, and a read from it (by a background process group) stops the
    /// command for good. Cancel still kills the whole group: the session leader's.
    pub fn detach_terminal(mut self) -> Self {
        self.detach = true;
        self
    }
}

#[derive(Debug)]
pub struct GitOutput {
    pub stdout: Vec<u8>,
    pub stderr: String,
    pub command_id: u64,
}

enum Outcome {
    Done(std::io::Result<std::process::ExitStatus>),
    /// `stdout_limit` bytes are in: git was stopped, and the run succeeds with them.
    Capped,
    Cancelled,
    TimedOut(Duration),
}

impl GitCli {
    pub fn new(log: Arc<CommandLog>) -> Self {
        Self {
            bin: PathBuf::from("git"),
            env: Arc::new(Vec::new()),
            hook: None,
            log,
            shell_env: None,
            include: Arc::new(RwLock::new(None)),
            found: Arc::default(),
            launcher_only: Arc::default(),
        }
    }

    /// Extra environment for every command (test isolation), over the captured login-shell env.
    pub fn with_env(mut self, env: Vec<(OsString, OsString)>) -> Self {
        self.env = Arc::new(env);
        self
    }

    /// See [`CommandHook`].
    pub fn with_command_hook(mut self, hook: CommandHook) -> Self {
        self.hook = Some(hook);
        self
    }

    /// The login-shell environment. It replaces the inherited process env for every
    /// git command (`env_clear` first); commands that start before the capture is done wait for
    /// it (bounded by its timeout). `PRIVATE_ENV` removal and the hook still apply over it.
    pub fn with_shell_env(mut self, env: Arc<ShellEnv>) -> Self {
        self.shell_env = Some(env);
        self
    }

    pub fn shell_env(&self) -> Option<&Arc<ShellEnv>> {
        self.shell_env.as_ref()
    }

    /// The environment for non-git children (editors): the captured shell env, else `None`
    /// (inherit). The app composes it with its child-env hook, which runs after it.
    pub async fn child_env(&self) -> Option<EnvVars> {
        match &self.shell_env {
            Some(s) => s.get().await,
            None => None,
        }
    }

    /// The profile's extra gitconfig, passed as `-c include.path=<p>` to every
    /// command. Shared by every clone of this runner.
    pub fn set_include_path(&self, path: Option<PathBuf>) {
        *self.include.write().unwrap_or_else(|e| e.into_inner()) = path;
    }

    pub fn include_path(&self) -> Option<PathBuf> {
        self.include.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn log(&self) -> &Arc<CommandLog> {
        &self.log
    }

    /// The command for `inv`, as `run` starts it. Environment, lowest to highest: the captured
    /// login-shell env (replacing the inherited one) or the inherited one, `with_env`, the
    /// invocation's `envs`, the fixed variables below, then `PRIVATE_ENV` removal, then the hook.
    /// A bare `git` with the login shell's `PATH` would make std fork to search it, which can
    /// hang the child for good in this process (platform::process module docs): the same command
    /// again, with the program found here. Found once per `PATH` value (`found`): later commands
    /// start by that path, checked against the `PATH` they get.
    fn command(
        &self,
        bin: &Path,
        git: bool,
        inv: &GitInvocation,
        shell_vars: Option<&EnvVars>,
        stdin: bool,
    ) -> std::process::Command {
        use crate::platform::process::{search_path, spawnable_program};
        let cleared = shell_vars.is_some();
        if cfg!(windows) && git && bin == Path::new("git") && !self.launcher_only.load(Ordering::Relaxed) {
            let std_cmd = self.command_for(bin, git, inv, shell_vars, stdin);
            let Some(direct) = launcher::skip(&std_cmd, cleared) else { return std_cmd };
            let mut std_cmd = self.command_for(&direct.program, git, inv, shell_vars, stdin);
            std_cmd.envs(direct.envs);
            return std_cmd;
        }
        let known = self.found.lock().unwrap_or_else(|e| e.into_inner()).get(bin).cloned();
        if let Some((path, found)) = known {
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut std_cmd = self.command_for(&found, git, inv, shell_vars, stdin);
            if search_path(&std_cmd, cleared).is_some_and(|p| p == path) {
                #[cfg(unix)]
                std::os::unix::process::CommandExt::arg0(&mut std_cmd, bin);
                return std_cmd;
            }
        }
        let mut std_cmd = self.command_for(bin, git, inv, shell_vars, stdin);
        if let Some(found) = spawnable_program(&std_cmd, cleared) {
            // Only a bare name's search depends on nothing but `PATH`.
            let bare = bin.components().count() == 1 && bin.is_relative();
            if let Some(path) = search_path(&std_cmd, cleared).filter(|_| bare && found.is_absolute()) {
                self.found.lock().unwrap_or_else(|e| e.into_inner()).insert(bin.to_path_buf(), (path, found.clone()));
            }
            std_cmd = self.command_for(&found, git, inv, shell_vars, stdin);
            #[cfg(unix)]
            std::os::unix::process::CommandExt::arg0(&mut std_cmd, bin);
        }
        std_cmd
    }

    /// Whether a git started now reads the configuration, the attributes and the objects this process does (gix), so
    /// that what it would say can be worked out here (`crate::rules`). `false` when its environment says otherwise.
    pub(crate) async fn reads_alike(&self) -> bool {
        let shell_vars = match &self.shell_env {
            Some(shell) => shell.get().await,
            None => None,
        };
        let inv = GitInvocation::new(".", ["version"]);
        let cmd = self.command_for(&self.bin, true, &inv, shell_vars.as_ref(), false);
        alike::reads_alike(&cmd, shell_vars.is_some())
            && self.include_path().is_none_or(|profile| alike::says_who_only(&profile))
    }

    /// `name` in the environment a git started now gets.
    pub(crate) async fn child_var(&self, name: &str) -> Option<OsString> {
        if let Some((_, v)) = self.env.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case(name)) {
            return Some(v.clone());
        }
        match &self.shell_env {
            Some(shell) if let Some(vars) = shell.get().await => {
                vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
            }
            _ => std::env::var_os(name),
        }
    }

    /// Forgets where `bin` was found: it didn't start from there (removed, moved), so the next
    /// command searches `PATH` again.
    fn lost(&self, bin: &Path) {
        self.found.lock().unwrap_or_else(|e| e.into_inner()).remove(bin);
    }

    /// `start`, and once more with git's launcher if git itself didn't start (`launcher`).
    fn start<T>(&self, git: bool, start: impl Fn() -> std::io::Result<T>) -> std::io::Result<T> {
        let first = start();
        if first.is_ok() || !cfg!(windows) || !git || self.launcher_only.swap(true, Ordering::Relaxed) {
            return first;
        }
        let again = start();
        if again.is_err() {
            // Not git's program, then (the folder is gone, say).
            self.launcher_only.store(false, Ordering::Relaxed);
        }
        again.or(first)
    }

    fn command_for(
        &self,
        program: &Path,
        git: bool,
        inv: &GitInvocation,
        shell_vars: Option<&EnvVars>,
        stdin: bool,
    ) -> std::process::Command {
        let mut cmd = std::process::Command::new(program);
        if let Some(vars) = shell_vars {
            cmd.env_clear().envs(vars.iter().map(|(k, v)| (k, v)));
        }
        // The profile include comes first, so GitVolt's fixed `-c` values after it win.
        cmd.current_dir(&inv.cwd);
        if git {
            cmd.arg("--no-pager");
            if let Some(inc) = self.include_path() {
                let mut arg = OsString::from("include.path=");
                arg.push(&inc);
                cmd.arg("-c").arg(arg);
            }
            cmd.args(["-c", "core.quotepath=false"]).args(&inv.args);
        } else {
            // `args[0]` is the program itself, there for the log.
            cmd.args(&inv.args[1..]);
        }
        cmd
            // A partial clone must never fetch missing objects behind the user's back from a
            // read (status, log, numstat, the watcher's lists). Network ops override it
            // (netops.rs), as a clone's checkout needs the lazy fetch.
            .env("GIT_NO_LAZY_FETCH", "1")
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .envs(inv.envs.iter().map(|(k, v)| (k, v)))
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C");
        if !inv.write && !inv.refresh {
            // A read without a refresh permit: no *optional* locks, so the stat refresh
            // `git status` would write back into `.git/index` stays in memory. Writes and
            // refreshing reads (`refresh_index`) take git's normal locks.
            cmd.env("GIT_OPTIONAL_LOCKS", "0");
        } else {
            // An inherited `GIT_OPTIONAL_LOCKS=0` (login-shell or process env) must not survive.
            cmd.env_remove("GIT_OPTIONAL_LOCKS");
        }
        cmd.stdin(if stdin { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
        // GitVolt's own environment (openers::PRIVATE_ENV) must never leak into a child, the
        // same guarantee `openers::launch_command` gives an opener/chooser/URL-open launch, and
        // regardless of whether a command hook is installed.
        for var in crate::openers::PRIVATE_ENV {
            cmd.env_remove(var);
        }
        if let Some(hook) = &self.hook {
            hook(&mut cmd);
        }
        cmd
    }

    /// Starts a read whose stdout is read as it comes ([`GitStream`]), with `run`'s environment,
    /// process group and command log. Its stdin is `/dev/null`; its timeout, the reader's own.
    pub async fn stream(&self, inv: GitInvocation) -> Result<GitStream, GbError> {
        debug_assert!(!inv.write && inv.stdin.is_none(), "a stream is a read with no stdin");
        let id = self.log.next_id();
        crate::log::note_command(id);
        let started = Instant::now();
        let started_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
        let shell_vars = match &self.shell_env {
            Some(shell) => shell.get().await,
            None => None,
        };
        let bin = self.bin.clone();
        let start = || {
            let mut std_cmd = self.command(&bin, true, &inv, shell_vars.as_ref(), false);
            crate::platform::process::own_group(&mut std_cmd);
            let mut cmd = tokio::process::Command::from(std_cmd);
            cmd.kill_on_drop(true);
            cmd.spawn()
        };
        let entry = CommandLogEntry {
            id,
            args: inv.args.iter().map(|a| redact(&a.to_string_lossy())).collect(),
            cwd: inv.cwd.display().to_string(),
            started_ms,
            duration_ms: 0,
            exit_code: None,
            ok: false,
            stderr: String::new(),
        };
        let mut child = match self.start(true, start) {
            Ok(c) => c,
            Err(e) => {
                self.lost(&bin);
                let msg = redact(&format!("{SPAWN_FAILED}git: {e}"));
                self.log.push(CommandLogEntry {
                    duration_ms: started.elapsed().as_millis() as u64,
                    stderr: truncate_utf8(&msg, STDERR_LOG_LIMIT).to_string(),
                    ..entry
                });
                return Err(GbError {
                    kind: GbErrorKind::Io,
                    message: msg.clone(),
                    command_id: Some(id),
                    stderr: Some(msg),
                    detail: None,
                });
            }
        };
        let group = Group::of(&child);
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = tokio::spawn(read_stderr(child.stderr.take().expect("stderr is piped"), None));
        Ok(GitStream { child, stdout, stderr: Some(stderr), group, log: self.log.clone(), entry: Some(entry), started })
    }

    pub async fn run(&self, inv: GitInvocation) -> Result<GitOutput, GbError> {
        let bin = self.bin.clone();
        self.run_bin(&bin, true, inv).await
    }

    /// Runs another program (`gpg` for a signature check) the way `run` runs git: the same
    /// environment (login shell, `with_env`, hook, no GitVolt-private variables), process group,
    /// timeout and pipes, logged in the command log with the program as its first argument. None
    /// of git's own arguments are added.
    pub async fn run_program(&self, program: &Path, mut inv: GitInvocation) -> Result<GitOutput, GbError> {
        inv.args.insert(0, program.as_os_str().to_owned());
        self.run_bin(program, false, inv).await
    }

    async fn run_bin(&self, bin: &Path, git: bool, mut inv: GitInvocation) -> Result<GitOutput, GbError> {
        let id = self.log.next_id();
        crate::log::note_command(id);
        let started = Instant::now();
        let started_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);

        let shell_vars = match &self.shell_env {
            Some(shell) => shell.get().await,
            None => None,
        };
        let input = inv.stdin.take();
        let start = || {
            let mut std_cmd = self.command(bin, git, &inv, shell_vars.as_ref(), input.is_some());
            // Its own process group (cancel kills git's children too). A detached command gets its
            // own session instead, whose group it leads (`setsid` fails in a group leader, so it's
            // one or the other). Windows: no console window; a job object holds the group.
            if inv.detach {
                crate::platform::process::own_session(&mut std_cmd);
            } else {
                crate::platform::process::own_group(&mut std_cmd);
            }
            let mut cmd = tokio::process::Command::from(std_cmd);
            // A write dropped mid-run must get SIGTERM first (git removes its locks), so its stop is
            // `DropStop`'s alone; a read may die at once.
            cmd.kill_on_drop(inv.term_grace.is_none());
            cmd.spawn()
        };
        // What a stopped write's git left behind is swept from its start on (`locks::sweep`).
        let sweep = inv.term_grace.is_some().then(|| (inv.cwd.clone(), SystemTime::now()));

        let mut child = match self.start(git, start) {
            Ok(c) => c,
            Err(e) => {
                self.lost(bin);
                let err_msg = if git {
                    format!("{SPAWN_FAILED}git: {e}")
                } else {
                    format!("{SPAWN_FAILED}{}: {e}", bin.display())
                };
                let redacted_err = redact(&err_msg);
                self.log.push(CommandLogEntry {
                    id,
                    args: inv.args.iter().map(|a| redact(&a.to_string_lossy())).collect(),
                    cwd: inv.cwd.display().to_string(),
                    started_ms,
                    duration_ms: started.elapsed().as_millis() as u64,
                    exit_code: None,
                    ok: false,
                    stderr: truncate_utf8(&redacted_err, STDERR_LOG_LIMIT).to_string(),
                });
                return Err(GbError {
                    kind: GbErrorKind::Io,
                    message: redacted_err.clone(),
                    command_id: Some(id),
                    stderr: Some(redacted_err),
                    detail: None,
                });
            }
        };

        let group = Group::of(&child);
        // If this future is dropped before the end (an app quit, an aborted task), the group
        // still stops: SIGTERM then SIGKILL for a write, SIGKILL for a read.
        let mut drop_stop = DropStop {
            group: group.clone(),
            grace: inv.term_grace,
            sweep: sweep.clone().filter(|_| KILL_LEAVES_LOCKS),
            armed: true,
        };
        let stdin_task = match (input, child.stdin.take()) {
            (Some(bytes), Some(mut pipe)) => Some(tokio::spawn(async move {
                use tokio::io::AsyncWriteExt;
                // git may exit without reading it all (an error): a closed pipe isn't our failure.
                let _ = pipe.write_all(&bytes).await;
                let _ = pipe.shutdown().await;
            })),
            _ => None,
        };
        // stdout and stderr are read concurrently with the wait, so neither pipe can fill up and
        // stall git, and stderr can stream line by line (progress) while git runs.
        let mut stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let limit = inv.stdout_limit;
        // Told when `stdout_limit` bytes are in (never sent otherwise: a dropped sender isn't "full").
        let (full_tx, mut full_rx) = tokio::sync::oneshot::channel::<()>();
        let out_lines = if inv.stdout_lines { inv.stderr_lines.clone() } else { None };
        let mut out_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            match limit {
                None if out_lines.is_some() => buf = read_lines(stdout, out_lines, usize::MAX).await,
                None => drop(stdout.read_to_end(&mut buf).await),
                Some(n) => {
                    let _ = (&mut stdout).take(n).read_to_end(&mut buf).await;
                    if buf.len() as u64 >= n {
                        let _ = full_tx.send(());
                    }
                }
            }
            buf
        });
        let mut err_task = tokio::spawn(read_stderr(stderr, inv.stderr_lines.clone()));
        let cancel = inv.cancel.clone();
        // `biased`, cancel first: once the user cancelled, report Cancelled even if git exited in
        // the same instant (e.g. askpass answered "cancel" and git bailed out with an auth error).
        let mut outcome = tokio::select! {
            biased;
            _ = async { match &cancel { Some(t) => t.cancelled().await, None => std::future::pending().await } } => Outcome::Cancelled,
            // Capped before Done: the reader closes stdout once it has enough, and git may die of
            // SIGPIPE before this select runs (macOS, often); that exit is the cap's, not a failure.
            _ = async { if (&mut full_rx).await.is_err() { std::future::pending::<()>().await } } => Outcome::Capped,
            r = child.wait() => Outcome::Done(r),
            _ = async { match inv.timeout { Some(d) => tokio::time::sleep(d).await, None => std::future::pending().await } } => Outcome::TimedOut(inv.timeout.unwrap_or_default()),
        };
        // A write stops between two of its steps (`locks`). Should git finish its work
        // meanwhile, it wasn't stopped: that's the outcome. A failure stays the stop's (askpass
        // answered the Cancel, say).
        let mut hold = None;
        if inv.write && !matches!(outcome, Outcome::Done(_)) {
            match hold_index(&inv.cwd, &mut child).await {
                Hold::Held(h) => hold = Some(h),
                Hold::Exited(status) if status.success() => outcome = Outcome::Done(Ok(status)),
                Hold::Exited(_) | Hold::Unheld => {}
            }
        }
        let mut locks_left = Vec::new();
        if !matches!(outcome, Outcome::Done(_)) {
            stop_group(&group, &mut child, inv.term_grace).await;
            if let Some((cwd, since)) = sweep {
                wait_empty(&group).await;
                drop(hold.take());
                locks_left = tokio::task::spawn_blocking(move || locks::sweep(&cwd, since, !KILL_LEAVES_LOCKS))
                    .await
                    .unwrap_or_default();
            }
        }
        drop(hold);
        if let Some(t) = stdin_task {
            t.abort();
        }
        // A background process git left behind that still holds a pipe must not hang us: one
        // shared grace, then the readers are aborted and the straggler (in git's process group)
        // is killed. Output cut short that way is never reported as a success.
        let deadline = tokio::time::Instant::now() + PIPE_GRACE;
        let stdout_bytes = tokio::time::timeout_at(deadline, &mut out_task).await;
        let stderr_bytes = tokio::time::timeout_at(deadline, &mut err_task).await;
        let pipes_closed = stdout_bytes.is_ok() && stderr_bytes.is_ok();
        if !pipes_closed {
            out_task.abort();
            err_task.abort();
            group.kill();
        }
        drop_stop.armed = false;
        let stdout_bytes = stdout_bytes.ok().and_then(Result::ok).unwrap_or_default();
        let stderr_bytes = stderr_bytes.ok().and_then(Result::ok).unwrap_or_default();

        let (exit_code, stderr_text, result) = match outcome {
            Outcome::Cancelled | Outcome::TimedOut(_) if !locks_left.is_empty() => {
                let what = if matches!(outcome, Outcome::Cancelled) { "Cancelled" } else { "Timed out" };
                let e = locks_left_error(id, what, &inv.cwd, &locks_left);
                (None, e.message.clone(), Err(e))
            }
            Outcome::Done(Ok(status))
                if (status.success() || status.code().is_some_and(|c| inv.ok_exit.contains(&c))) && !pipes_closed =>
            {
                let msg = format!(
                    "git exited, but its output stayed open for {}s (a background process holding it); output incomplete",
                    PIPE_GRACE.as_secs()
                );
                (
                    status.code(),
                    msg.clone(),
                    Err(GbError { command_id: Some(id), ..GbError::new(GbErrorKind::Io, msg) }),
                )
            }
            Outcome::Done(Ok(status)) => {
                let stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();
                let redacted_stderr = redact(&stderr);
                let code = status.code();
                if status.success() || code.is_some_and(|c| inv.ok_exit.contains(&c)) {
                    (
                        code,
                        stderr.clone(),
                        Ok(GitOutput { stdout: stdout_bytes, stderr: redacted_stderr, command_id: id }),
                    )
                } else {
                    (code, stderr.clone(), Err(exit_error(id, code, &stderr)))
                }
            }
            Outcome::Done(Err(e)) => (None, e.to_string(), Err(wait_failed(id, &e))),
            Outcome::Capped => {
                (None, String::new(), Ok(GitOutput { stdout: stdout_bytes, stderr: String::new(), command_id: id }))
            }
            Outcome::Cancelled => (
                None,
                String::new(),
                Err(GbError { command_id: Some(id), ..GbError::new(GbErrorKind::Cancelled, "Cancelled") }),
            ),
            Outcome::TimedOut(d) => (
                None,
                String::new(),
                Err(GbError {
                    command_id: Some(id),
                    ..GbError::other(format!("git timed out after {}s", d.as_secs_f32()))
                }),
            ),
        };

        self.log.push(CommandLogEntry {
            id,
            args: inv.args.iter().map(|a| redact(&a.to_string_lossy())).collect(),
            cwd: inv.cwd.display().to_string(),
            started_ms,
            duration_ms: started.elapsed().as_millis() as u64,
            exit_code,
            ok: result.is_ok(),
            stderr: truncate_utf8(&collapse_progress(&redact(&stderr_text)), STDERR_LOG_LIMIT).to_string(),
        });
        result
    }

    pub async fn check_version(&self) -> Result<(u32, u32, u32), GbError> {
        let out = self.run(GitInvocation::new(std::env::temp_dir(), ["--version"])).await?;
        let text = String::from_utf8_lossy(&out.stdout);
        let v = parse_version(&text).ok_or_else(|| GbError::other(format!("unrecognized git version: {text}")))?;
        require_min(v)
    }
}

/// A failed exit's error: its kind from stderr, its message the first line that says why.
fn exit_error(id: u64, code: Option<i32>, stderr: &str) -> GbError {
    let redacted_stderr = redact(stderr);
    let kind = classify_stderr(stderr);
    let detail = if kind == GbErrorKind::IndexLocked { index_lock_detail(stderr) } else { None };
    GbError {
        kind,
        message: signing_failure(&redacted_stderr)
            .or_else(|| first_message_line(&redacted_stderr))
            .unwrap_or_else(|| format!("git exited with status {}", code.unwrap_or(-1))),
        command_id: Some(id),
        stderr: Some(redacted_stderr),
        detail,
    }
}

/// A read started by [`GitCli::stream`]: its stdout is read as needed, so git runs ahead of the
/// reader only as far as the pipe holds, and waits there. Dropped before its end, its process
/// group is killed. It's in the command log once, when it finishes or is dropped.
pub struct GitStream {
    child: tokio::process::Child,
    stdout: tokio::process::ChildStdout,
    stderr: Option<tokio::task::JoinHandle<Vec<u8>>>,
    group: Group,
    log: Arc<CommandLog>,
    /// Logged at the end (`None` once it is).
    entry: Option<CommandLogEntry>,
    started: Instant,
}

impl GitStream {
    /// Up to `buf.len()` bytes of stdout; 0 at its end.
    pub async fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.stdout.read(buf).await
    }

    /// Once stdout has ended: git's exit, as `run` reports it (an error if it failed).
    pub async fn finish(&mut self) -> Result<(), GbError> {
        let status = match tokio::time::timeout(PIPE_GRACE, self.child.wait()).await {
            Ok(r) => r,
            Err(_) => {
                self.group.kill();
                self.child.wait().await
            }
        };
        let stderr = match self.stderr.take() {
            Some(t) => tokio::time::timeout(PIPE_GRACE, t).await.ok().and_then(Result::ok).unwrap_or_default(),
            None => Vec::new(),
        };
        let stderr = String::from_utf8_lossy(&stderr).into_owned();
        let Some(entry) = self.entry.take() else { return Ok(()) };
        let id = entry.id;
        let (code, result) = match status {
            Ok(st) if st.success() => (st.code(), Ok(())),
            Ok(st) => (st.code(), Err(exit_error(id, st.code(), &stderr))),
            Err(e) => (None, Err(wait_failed(id, &e))),
        };
        self.log.push(CommandLogEntry {
            duration_ms: self.started.elapsed().as_millis() as u64,
            exit_code: code,
            ok: result.is_ok(),
            stderr: truncate_utf8(&redact(&stderr), STDERR_LOG_LIMIT).to_string(),
            ..entry
        });
        result
    }
}

impl Drop for GitStream {
    /// Stopped before its end (its reader is done with it): not a failure.
    fn drop(&mut self) {
        let Some(entry) = self.entry.take() else { return };
        self.group.kill();
        if let Some(t) = self.stderr.take() {
            t.abort();
        }
        self.log.push(CommandLogEntry {
            duration_ms: self.started.elapsed().as_millis() as u64,
            ok: true,
            stderr: "stopped early: its reader was done".into(),
            ..entry
        });
    }
}

/// The error for a git process that started but couldn't be waited on. It carries the
/// command's log id like every other failure, so the UI can link it to the command log.
fn wait_failed(id: u64, e: &std::io::Error) -> GbError {
    GbError { command_id: Some(id), ..GbError::new(GbErrorKind::Io, redact(&format!("git failed: {e}"))) }
}

/// Stops the process group of a run whose future was dropped unfinished. A write gets SIGTERM,
/// then SIGKILL after its grace, from a detached thread (the runtime may be going away); a read
/// gets SIGKILL at once. (The group: see [`crate::platform::process`].) Windows: that thread
/// sweeps the write's locks once its processes are gone.
struct DropStop {
    group: Group,
    grace: Option<Duration>,
    /// The worktree and the command's start, for [`locks::sweep`] (Windows writes only).
    sweep: Option<(PathBuf, SystemTime)>,
    armed: bool,
}

impl Drop for DropStop {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        match self.grace {
            Some(grace) => {
                self.group.terminate();
                let group = self.group.clone();
                let sweep = self.sweep.take();
                let _ = std::thread::Builder::new().name("git-drop-stop".into()).spawn(move || {
                    let Some((cwd, since)) = sweep else {
                        std::thread::sleep(grace);
                        group.kill();
                        return;
                    };
                    let deadline = Instant::now() + STOP_WAIT;
                    while !group.is_empty() && Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    locks::sweep(&cwd, since, false);
                });
            }
            None => self.group.kill(),
        }
    }
}

/// Stops a cancelled or timed-out command's process group. A read is killed at once; a write
/// gets SIGTERM, so git removes its `.lock` files, then SIGKILL after `grace`.
async fn stop_group(group: &Group, child: &mut tokio::process::Child, grace: Option<Duration>) {
    if let Some(grace) = grace {
        group.terminate();
        if tokio::time::timeout(grace, child.wait()).await.is_ok() {
            // The leader is gone, but a TERM-ignoring straggler in its group could still hold a lock.
            group.kill();
            return;
        }
    }
    group.kill();
    let _ = child.wait().await;
}

/// How long a stopped write's processes may take to be gone before its locks are swept anyway
/// (one still running keeps its own open, and those stay).
const STOP_WAIT: Duration = Duration::from_secs(5);

/// How long a stop waits for git's current step to let go of `index.lock` before it stops git
/// mid-step anyway (a long checkout; a hook that runs with it held, as `pre-commit` does).
const INDEX_WAIT: Duration = Duration::from_secs(1);

/// What [`hold_index`] got.
enum Hold {
    /// The stop holds `index.lock`: git, still running, is between two steps.
    Held(locks::IndexHold),
    /// git ended on its own first.
    Exited(std::process::ExitStatus),
    /// No index to take (git isn't in a worktree), or the wait ran out.
    Unheld,
}

/// Takes the worktree's `index.lock` once git lets go of it ([`locks::take_index`]), within
/// [`INDEX_WAIT`].
async fn hold_index(cwd: &Path, child: &mut tokio::process::Child) -> Hold {
    let deadline = tokio::time::Instant::now() + INDEX_WAIT;
    loop {
        // Checked first: git failing on the lock the stop took isn't how it would have ended.
        if let Ok(Some(status)) = child.try_wait() {
            return Hold::Exited(status);
        }
        match locks::take_index(cwd) {
            locks::Take::Held(hold) => return Hold::Held(hold),
            locks::Take::None => return Hold::Unheld,
            locks::Take::Busy if tokio::time::Instant::now() >= deadline => return Hold::Unheld,
            locks::Take::Busy => tokio::time::sleep(Duration::from_millis(5)).await,
        }
    }
}

/// Windows: waits until every process of a stopped write is gone (none holds a file open), for
/// up to [`STOP_WAIT`].
async fn wait_empty(group: &Group) {
    let deadline = tokio::time::Instant::now() + STOP_WAIT;
    while !group.is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A stopped write whose locks couldn't all be removed (another program holds one): no quiet
/// Cancelled, as the next write would fail on it. An `index.lock` carries its detail, so Remove
/// stale lock offers to clear it.
fn locks_left_error(id: u64, what: &str, cwd: &Path, left: &[PathBuf]) -> GbError {
    let names: Vec<String> =
        left.iter().map(|p| p.strip_prefix(cwd).unwrap_or(p).to_string_lossy().replace('\\', "/")).collect();
    let detail = left.iter().find(|p| p.file_name().is_some_and(|n| n == "index.lock")).and_then(|p| {
        let mtime_ms = std::fs::metadata(p).ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64;
        let FileId { dev, ino } = FileId::of_path(p).ok()?;
        Some(crate::error::ErrorDetail::IndexLock { path: p.to_string_lossy().into(), mtime_ms, ino, dev })
    });
    GbError {
        kind: GbErrorKind::IndexLocked,
        message: format!("{what}, but git's {} couldn't be removed: another program has it open", names.join(", ")),
        command_id: Some(id),
        stderr: None,
        detail,
    }
}

/// The log's stderr with progress collapsed: `\r` counts as a line break, and a run of
/// consecutive updates of one phase (`Counting objects:  12% (3/24)`, `remote: Compressing ...`)
/// keeps only its last line. Everything else stays as it is, in order.
pub(crate) fn collapse_progress(stderr: &str) -> String {
    static PROGRESS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = PROGRESS.get_or_init(|| regex::Regex::new(r"^(.*?):\s+\d{1,3}% \(").expect("valid regex"));
    let mut out: Vec<&str> = Vec::new();
    let mut last_label: Option<&str> = None;
    for line in stderr.split(['\r', '\n']).filter(|l| !l.trim().is_empty()) {
        let label = re.captures(line).map(|c| c.get(1).map_or("", |m| m.as_str()));
        if label.is_some() && label == last_label {
            *out.last_mut().expect("a progress run has a line") = line;
        } else {
            out.push(line);
        }
        last_label = label;
    }
    let mut text = out.join("\n");
    if !out.is_empty() && stderr.ends_with(['\n', '\r']) {
        text.push('\n');
    }
    text
}

/// Collects stderr (up to `STDERR_KEEP`) and, with `lines`, streams it: see
/// [`GitInvocation::stream_stderr`].
async fn read_stderr(r: tokio::process::ChildStderr, lines: Option<UnboundedSender<String>>) -> Vec<u8> {
    read_lines(r, lines, STDERR_KEEP).await
}

/// Reads `r` to the end, keeping its first `keep` bytes and, with `lines`, streaming its lines.
async fn read_lines(
    mut r: impl tokio::io::AsyncRead + Unpin,
    lines: Option<UnboundedSender<String>>,
    keep_max: usize,
) -> Vec<u8> {
    let mut all = Vec::new();
    let mut pending = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = match r.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let keep = n.min(keep_max - all.len());
        all.extend_from_slice(&chunk[..keep]);
        if let Some(tx) = &lines {
            for &b in &chunk[..n] {
                if b == b'\r' || b == b'\n' {
                    flush_line(tx, &mut pending);
                } else {
                    pending.push(b);
                    if pending.len() >= PENDING_MAX {
                        flush_line(tx, &mut pending);
                    }
                }
            }
        }
    }
    if let Some(tx) = &lines {
        flush_line(tx, &mut pending);
    }
    all
}

fn flush_line(tx: &UnboundedSender<String>, pending: &mut Vec<u8>) {
    if pending.is_empty() {
        return;
    }
    let line = String::from_utf8_lossy(pending).trim().to_string();
    pending.clear();
    if !line.is_empty() {
        let _ = tx.send(redact(&line));
    }
}

/// git's first real message line: not a hint, and not the chatter a network command prints
/// before it fails (`is_chatter`). A warning only when there's nothing else.
fn first_message_line(stderr: &str) -> Option<String> {
    let mut lines = stderr.split(['\r', '\n']).map(str::trim).filter(|l| !l.is_empty() && !is_chatter(l)).peekable();
    let first_warning = lines.peek().copied();
    lines.find(|l| !l.starts_with("warning:")).or(first_warning).map(|l| {
        l.trim_start_matches("fatal: ").trim_start_matches("error: ").trim_start_matches("warning: ").to_string()
    })
}

/// Not a message: a hint, progress (`Fetching origin`, a `\r`-rewritten percentage, a rebase's
/// counter), a transfer count (`remote: Enumerating objects: 824, done.`, `remote: Total 824
/// (delta 412), …`), an empty `remote:` line, `From <url>`, `Cloning into …` and its `done.`, `POST
/// git-upload-pack (…)`, or a fetch's ref summary (`   a..b  dev -> origin/dev`, `* [new
/// branch] …`; a rejected ` ! …` one is kept), or ssh's `** ` banner (OpenSSH 10's post-quantum
/// warning).
fn is_chatter(l: &str) -> bool {
    let bare = l.strip_prefix("remote:").map_or(l, str::trim_start);
    bare.is_empty()
        || l.starts_with("hint:")
        || l.starts_with("From ")
        || l.starts_with("Cloning into ")
        || l == "done."
        || l.starts_with("POST git-")
        || l.starts_with("** ")
        || is_rebase_step(l)
        || crate::netops::parse_progress(l).is_some()
        || is_transfer_count(bare)
        || is_ref_summary(l)
}

/// `Enumerating objects: 824, done.`, `Total 824 (delta 412), reused …`: counts, no percentage.
fn is_transfer_count(l: &str) -> bool {
    let counted = |rest: &str| {
        let after = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        after.len() < rest.len() && (after.is_empty() || after.starts_with(',') || after.starts_with(" ("))
    };
    if let Some(rest) = l.strip_prefix("Total ") {
        return counted(rest);
    }
    l.split_once(':').is_some_and(|(phase, rest)| {
        !phase.is_empty() && phase.chars().all(|c| c.is_ascii_alphabetic() || c == ' ') && counted(rest.trim_start())
    })
}

/// A fetch's per-ref summary line, other than a rejected (`!`) one.
fn is_ref_summary(l: &str) -> bool {
    if !l.contains(" -> ") {
        return false;
    }
    let range = l.split_once(' ').is_some_and(|(r, _)| {
        r.split_once("..").is_some_and(|(a, b)| {
            !a.is_empty()
                && a.chars().all(|c| c.is_ascii_hexdigit())
                && b.trim_start_matches('.').chars().all(|c| c.is_ascii_hexdigit())
        })
    });
    range || ["* [", "+ ", "- [", "= [", "t ["].iter().any(|p| l.starts_with(p))
}

/// A rebase's `Rebasing (2/5)` counter line.
fn is_rebase_step(l: &str) -> bool {
    l.strip_prefix("Rebasing (")
        .and_then(|r| r.strip_suffix(')'))
        .and_then(|r| r.split_once('/'))
        .is_some_and(|(n, m)| n.parse::<u32>().is_ok() && m.parse::<u32>().is_ok())
}

/// A commit whose signer failed. git says `gpg failed to sign the data:`, then the
/// signer's own lines: the message is both, with the signer's last line (its reason) and without
/// gpg's `[GNUPG:]` status lines. `None`: not a signing failure.
pub(crate) fn signing_failure(stderr: &str) -> Option<String> {
    let lines: Vec<&str> = stderr.split(['\r', '\n']).map(str::trim).collect();
    let at = lines.iter().position(|l| l.trim_end_matches(':').ends_with("failed to sign the data"))?;
    let head = lines[at].trim_start_matches("error: ").trim_end_matches(':');
    let why = lines[at + 1..]
        .iter()
        .take_while(|l| !l.is_empty() && !["error:", "fatal:", "hint:"].iter().any(|p| l.starts_with(p)))
        .filter(|l| !l.starts_with("[GNUPG:]"))
        .last();
    Some(match why {
        Some(w) => format!("{head}: {w}"),
        None => head.to_string(),
    })
}

pub fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let v = s.trim().strip_prefix("git version ")?;
    let mut parts = v.split('.').map(|p| p.parse::<u32>().ok());
    let major = parts.next()??;
    let minor = parts.next()??;
    let patch = parts.next().flatten().unwrap_or(0);
    Some((major, minor, patch))
}

/// `v` against the minimum (2.40, for `update-ref` todo lines and `merge-tree
/// --write-tree --merge-base`): `GitTooOld` below it, which the UI's blocking screen shows.
pub fn require_min(v: (u32, u32, u32)) -> Result<(u32, u32, u32), GbError> {
    if v < MIN_GIT {
        return Err(GbError::new(
            GbErrorKind::GitTooOld,
            format!("git {}.{}.{} is too old; GitVolt needs {}.{} or newer", v.0, v.1, v.2, MIN_GIT.0, MIN_GIT.1),
        ));
    }
    Ok(v)
}

/// An `index.lock` failure's lock file and its mtime now, for Remove stale lock.
/// The parse relies on English stderr: every run sets `LC_ALL=C`.
/// Other locks (`HEAD.lock`, a ref's) get no detail: only the index lock is offered.
fn index_lock_detail(stderr: &str) -> Option<crate::error::ErrorDetail> {
    const START: &str = "Unable to create '";
    let at = stderr.find(START)? + START.len();
    let end = at + stderr[at..].find("': File exists")?;
    let path = &stderr[at..end];
    if !path.ends_with("/index.lock") {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    let mtime_ms = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64;
    let FileId { dev, ino } = FileId::of_path(Path::new(path)).ok()?;
    Some(crate::error::ErrorDetail::IndexLock { path: path.into(), mtime_ms, ino, dev })
}

mod alike;
mod launcher;
mod locks;
#[cfg(test)]
mod tests;

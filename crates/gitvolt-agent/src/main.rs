//! `gitvolt-agent --stdio [--root <folder>] [--remove-on-exit] [--session <hex>] [--no-login-shell]`: the core answering the app's
//! requests over stdin and stdout, at the far end of `ssh <host> …` or `docker exec -i`
//! (docs/decisions/remote-agent.md). Its log goes to stderr, which ssh carries back to the app; a
//! crash leaves one line there for the app to show (`gitvolt_remote::client::CRASH_PREFIX`).
//!
//! - `--root`: the agent's folder (the bootstrap's `/tmp/gitvolt-<uid>`, on Windows
//!   `%LOCALAPPDATA%\Temp\gitvolt-agent`): its data and askpass
//!   socket go there, and other versions' stale subfolders are removed. Without it, a private temp
//!   folder, gone when the agent exits.
//! - `--remove-on-exit`: removes its own subfolder of `--root` when it ends, unless another agent
//!   runs from it (the bootstrap's "don't keep the agent"); the folder's data stays. On Windows the bootstrap
//!   removes it, as a running program can't.
//! - `--session`: the app's connection. An agent of the same one still running in `--root` (a link that dropped
//!   without the remote noticing) is asked to stop (SIGTERM, on Windows an event; it ends as a closed stdin ends it).
//! - `--boot-lock <fd>`: the bootstrap's lock on the agent's subfolder, let go once the agent holds its own.
//! - `--no-login-shell`: git runs with the agent's own environment, not the login shell's.
//!
//! git runs this same binary as its askpass (`GIT_ASKPASS`), which asks the agent over its socket.

use gitvolt_agent::folder::{Folder, STALE_AFTER};
use gitvolt_agent::{Writer, facts, serve_until, version};
use gitvolt_core::api::Api;
use gitvolt_core::error::GbError;
use gitvolt_core::git::GitCli;
use gitvolt_core::log::CommandLog;
use gitvolt_core::shellenv::ShellEnv;
use gitvolt_remote::client::CRASH_PREFIX;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

const USAGE: &str = "usage: gitvolt-agent --stdio [--root <folder>] [--remove-on-exit] [--session <hex>] [--boot-lock <fd>] \
                     [--no-login-shell] | --version";

struct Args {
    stdio: bool,
    version: bool,
    root: Option<PathBuf>,
    remove_on_exit: bool,
    login_shell: bool,
    session: Option<String>,
    #[cfg_attr(not(unix), allow(dead_code, reason = "the bootstrap's flock is unix's"))]
    boot_lock: Option<i32>,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut out = Args {
        stdio: false,
        version: false,
        root: None,
        remove_on_exit: false,
        login_shell: true,
        session: None,
        boot_lock: None,
    };
    while let Some(a) = args.next() {
        match a.as_str() {
            "--stdio" => out.stdio = true,
            "--version" => out.version = true,
            "--no-login-shell" => out.login_shell = false,
            "--remove-on-exit" => out.remove_on_exit = true,
            "--root" => out.root = Some(args.next().ok_or("--root needs a folder")?.into()),
            "--session" => {
                let s =
                    args.next().filter(|s| !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_hexdigit()));
                out.session = Some(s.ok_or("--session needs hex digits")?);
            }
            "--boot-lock" => {
                out.boot_lock = Some(args.next().and_then(|f| f.parse().ok()).ok_or("--boot-lock needs a fd")?)
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if !out.stdio && !out.version {
        return Err("nothing to do".into());
    }
    Ok(out)
}

fn main() -> ExitCode {
    if let Some(code) = gitvolt_core::askpass::run_client_from_env() {
        return ExitCode::from(code.clamp(0, 255) as u8);
    }
    let args = match parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("gitvolt-agent: {e}\n{USAGE}");
            return ExitCode::from(64);
        }
    };
    if args.version {
        println!("gitvolt-agent {}", version());
        return ExitCode::SUCCESS;
    }
    // The agent's build aborts on a panic: one line says why, for the app's message.
    std::panic::set_hook(Box::new(|info| {
        let message = info.payload_as_str().unwrap_or("a panic");
        let at = info.location().map(|l| format!(" ({}:{})", l.file(), l.line())).unwrap_or_default();
        eprintln!("{CRASH_PREFIX}{}{at}", gitvolt_core::redact::redact(message));
    }));
    // stdout is the pipe: the log goes to stderr only.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("GITVOLT_AGENT_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("gitvolt-agent: no async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let ended = runtime.block_on(run(args));
    runtime.shutdown_timeout(std::time::Duration::from_secs(1));
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("gitvolt-agent: {}", e.message);
            ExitCode::from(2)
        }
    }
}

async fn run(args: Args) -> Result<(), GbError> {
    let exe = std::env::current_exe().ok();
    let folder = match &args.root {
        Some(root) => {
            let own = exe.as_deref().and_then(|e| Folder::own_of(root, e));
            Some(Folder::open_as(root, own.as_deref(), args.remove_on_exit)?)
        }
        None => None,
    };
    #[cfg(unix)]
    if let (Some(f), Some(fd)) = (&folder, args.boot_lock) {
        f.release_boot_lock(fd);
    }
    // Before the session's note names this agent: the next one asks through it.
    #[cfg(windows)]
    let stop = args.session.as_deref().and_then(|s| {
        gitvolt_agent::folder::Stop::new(s)
            .inspect_err(|e| tracing::warn!("a next agent of this connection can't stop this one: {e}"))
            .ok()
    });
    let earlier = folder.as_ref().zip(args.session.as_deref()).and_then(|(f, s)| {
        #[cfg(unix)]
        return f.take_session(s);
        #[cfg(windows)]
        return f.take_session(s, stop.as_ref());
    });
    if let Some(stopped) = earlier {
        tracing::info!("stopped this connection's earlier agent ({stopped})");
    }
    let mut cli = GitCli::new(Arc::new(CommandLog::new(1000)));
    if args.login_shell {
        // `ssh host cmd` runs a non-login shell: PATH additions and the like come from the login one.
        let shell = ShellEnv::from_login_shell();
        shell.start(std::env::vars_os().collect());
        cli = cli.with_shell_env(shell);
    }
    let mut api = Api::new(cli, None).with_app_version(version()).as_remote_agent();
    if let Some(f) = &folder {
        api = api.with_data_dir(f.data_dir());
    }
    let api = Arc::new(api);
    // The askpass socket: in the folder, else a private temp one kept for the session.
    let private = tempfile::tempdir();
    let socket_dir =
        folder.as_ref().map(|f| f.root().to_path_buf()).or_else(|| private.as_ref().ok().map(|t| t.path().into()));
    match (socket_dir, exe) {
        (Some(dir), Some(exe)) => {
            if let Err(e) = api.start_askpass(&dir, exe).await {
                tracing::warn!("askpass is unavailable in {}: {e}; credential prompts will fail", dir.display());
            }
        }
        _ => tracing::warn!("askpass is unavailable; credential prompts will fail"),
    }
    if let Some(f) = &folder {
        for gone in f.remove_stale(STALE_AFTER) {
            tracing::info!("removed the stale agent {}", gone.display());
        }
    }
    let facts = facts(folder.as_ref().map(Folder::root));
    #[cfg(unix)]
    let stopped = stopped();
    #[cfg(windows)]
    let stopped = stopped(stop);
    let served =
        serve_until(api, tokio::io::stdin(), Writer::Blocking(Box::new(std::io::stdout())), facts, stopped).await;
    if let (Some(f), Some(s)) = (&folder, &args.session) {
        f.end_session(s);
    }
    if let Some(f) = folder.filter(|_| args.remove_on_exit) {
        f.remove_own();
    }
    served
}

/// SIGTERM: a newer agent of this connection took over (`--session`), or the system shuts down. It ends the agent as
/// a closed stdin does.
#[cfg(unix)]
async fn stopped() {
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        term.recv().await;
        return;
    }
    std::future::pending::<()>().await
}

/// A newer agent of this connection took over (`--session`).
#[cfg(windows)]
async fn stopped(stop: Option<gitvolt_agent::folder::Stop>) {
    match stop {
        Some(stop) => stop.asked().await,
        None => std::future::pending().await,
    }
}

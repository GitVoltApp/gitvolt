//! `gitvolt-agent --stdio [--root <folder>] [--remove-on-exit] [--no-login-shell]`: the core answering the app's
//! requests over stdin and stdout, at the far end of `ssh <host> …` or `docker exec -i`
//! (docs/decisions/remote-agent.md). Its log goes to stderr, which ssh carries back to the app; a
//! crash leaves one line there for the app to show (`gitvolt_remote::client::CRASH_PREFIX`).
//!
//! - `--root`: the agent's folder (the bootstrap's `/tmp/gitvolt-<uid>`): its data and askpass
//!   socket go there, and other versions' stale subfolders are removed. Without it, a private temp
//!   folder, gone when the agent exits.
//! - `--remove-on-exit`: removes its own subfolder of `--root` when it ends, unless another agent
//!   runs from it (the bootstrap's "don't keep the agent"); the folder's data stays.
//! - `--no-login-shell`: git runs with the agent's own environment, not the login shell's.
//!
//! git runs this same binary as its askpass (`GIT_ASKPASS`), which asks the agent over its socket.

use gitvolt_agent::folder::{Folder, STALE_AFTER};
use gitvolt_agent::{Writer, facts, serve, version};
use gitvolt_core::api::Api;
use gitvolt_core::error::GbError;
use gitvolt_core::git::GitCli;
use gitvolt_core::log::CommandLog;
use gitvolt_core::shellenv::ShellEnv;
use gitvolt_remote::client::CRASH_PREFIX;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

const USAGE: &str = "usage: gitvolt-agent --stdio [--root <folder>] [--remove-on-exit] [--no-login-shell] | --version";

struct Args {
    stdio: bool,
    version: bool,
    root: Option<PathBuf>,
    remove_on_exit: bool,
    login_shell: bool,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut out = Args { stdio: false, version: false, root: None, remove_on_exit: false, login_shell: true };
    while let Some(a) = args.next() {
        match a.as_str() {
            "--stdio" => out.stdio = true,
            "--version" => out.version = true,
            "--no-login-shell" => out.login_shell = false,
            "--remove-on-exit" => out.remove_on_exit = true,
            "--root" => out.root = Some(args.next().ok_or("--root needs a folder")?.into()),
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
            Some(Folder::open(root, own.as_deref())?)
        }
        None => None,
    };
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
    let served = serve(api, tokio::io::stdin(), Writer::Blocking(Box::new(std::io::stdout())), facts).await;
    if let Some(f) = folder.filter(|_| args.remove_on_exit) {
        f.remove_own();
    }
    served
}

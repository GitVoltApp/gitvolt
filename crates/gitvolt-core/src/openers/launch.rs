//! Launching: the argv an opener's command runs as (`launch_command`: no shell, GitVolt's own
//! variables removed, then the app's hook), detached, and this OS's URL opener.

#[cfg(windows)]
use super::win32;
use super::{LaunchCommand, Launcher, find_in_path};
use crate::error::{GbError, GbErrorKind};
use crate::links::UrlOpener;
use crate::redact::Secret;
#[cfg(any(windows, test))]
use std::ffi::OsString;
#[cfg(windows)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

/// This OS's URL opener (links in the default browser), or `None` where there's none
/// yet. `hook` adjusts the launch's environment exactly as an opener's or the chooser's
/// fallback does (`ChildEnvHook`): without it, the browser would inherit whatever the app's own
/// runtime set for itself (`GDK_BACKEND=x11`, `IBUS_ENABLE_SYNC_MODE=1`), on top of
/// `CHROME_DEVEL_SANDBOX`, which `launch_command` always strips. The caller
/// (`links::validate_web_url`, run before the API ever calls the opener) has already checked
/// `url` starts with `http(s)://` (no userinfo) or `mailto:` (one plausible address), so it can
/// never be read as an `xdg-open` option.
pub fn system_url_opener(hook: ChildEnvHook) -> Option<UrlOpener> {
    #[cfg(target_os = "linux")]
    {
        let path: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).filter(|d| d.is_absolute()).collect())
            .unwrap_or_default();
        url_opener_using(&path, hook)
    }
    // Windows: the shell's `open` verb (`ShellExecuteW`), which starts the default browser or
    // mail app itself, so `hook` has no command to adjust.
    #[cfg(windows)]
    {
        let _ = hook;
        Some(Arc::new(win32::open_url))
    }
    // macOS: `open <url>`, which hands it to the default browser or mail app.
    #[cfg(target_os = "macos")]
    {
        Some(url_opener_with(PathBuf::from("/usr/bin/open"), hook))
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = hook;
        None
    }
}

/// `system_url_opener`'s pure half, so tests can inject `$PATH` instead of the real one.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) fn url_opener_using(path: &[PathBuf], hook: ChildEnvHook) -> Option<UrlOpener> {
    Some(url_opener_with(find_in_path(path, "xdg-open")?, hook))
}

/// `program <url>`, launched like an opener (`hook`, detached).
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
fn url_opener_with(program: PathBuf, hook: ChildEnvHook) -> UrlOpener {
    Arc::new(move |url: &str| {
        spawn_detached_with(&LaunchCommand { program: program.clone(), args: vec![url.into()] }, &*hook)
    })
}

/// GitVolt's own environment variables, which must not leak into any child process it starts —
/// an opener, the chooser's `xdg-open` fallback, the URL opener, or git itself (another
/// Chromium-based app, e.g. VS Code, would pick up the sandbox helper path). `launch_command`
/// strips these unconditionally (even with a no-op hook, as the harness and tests use); so does
/// `GitCli::run` (`git.rs`), the other place a child process starts.
pub const PRIVATE_ENV: &[&str] = &["CHROME_DEVEL_SANDBOX", "GITVOLT_OPEN"];

/// Where a launched app finds the token that lets it come to the front (`set_activation`):
/// Wayland's xdg-activation, and the X11 startup id, which GNOME matches to the same token for
/// an app under XWayland.
pub const ACTIVATION_ENV: &[&str] = &["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"];

/// Hands a launched app `token` (`ACTIVATION_ENV`): the one the UI asked the display server for
/// at the click, so the compositor lets the app take focus. Without one, neither variable is
/// passed on: one GitVolt itself was started with was spent on its own window.
pub fn set_activation(cmd: &mut std::process::Command, token: Option<&Secret>) {
    for var in ACTIVATION_ENV {
        match token {
            Some(token) => cmd.env(var, token.expose()),
            None => cmd.env_remove(var),
        };
    }
}

/// Adjusts a launched app's environment. The app supplies it: it restores what its runtime
/// changed for itself (the vendored CEF runtime forces `GDK_BACKEND=x11`, so a GNOME app would
/// start under XWayland). The harness and tests launch nothing real and pass a no-op.
pub type ChildEnvHook = Arc<dyn Fn(&mut std::process::Command) + Send + Sync>;

/// The command that runs `cmd`: its argv (no shell), null stdio, its own process group,
/// GitVolt's own variables and any activation token removed, then `hook`'s changes.
pub fn launch_command(cmd: &LaunchCommand, hook: &dyn Fn(&mut std::process::Command)) -> std::process::Command {
    use std::process::{Command, Stdio};
    let mut c = Command::new(&cmd.program);
    #[cfg(windows)]
    if is_explorer(&cmd.program) {
        use std::os::windows::process::CommandExt;
        for a in explorer_args(&cmd.args) {
            c.raw_arg(a);
        }
    } else {
        c.args(&cmd.args);
    }
    #[cfg(not(windows))]
    c.args(&cmd.args);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    crate::platform::process::own_group(&mut c);
    for var in PRIVATE_ENV.iter().chain(ACTIVATION_ENV) {
        c.env_remove(var);
    }
    hook(&mut c);
    c
}

/// Whether `program` is File Explorer, which parses its own command line (`explorer_args`).
#[cfg(windows)]
fn is_explorer(program: &Path) -> bool {
    program.file_name().is_some_and(|n| n.eq_ignore_ascii_case("explorer.exe"))
}

/// Explorer's arguments, as its command line holds them: a switch (`/select,`) as it is, and a
/// path always in double quotes, which a Windows path can't contain. The usual quoting would
/// leave a path without spaces bare, and Explorer splits a bare one at its commas.
#[cfg(any(windows, test))]
pub(super) fn explorer_args(args: &[OsString]) -> Vec<OsString> {
    args.iter()
        .map(|a| {
            if a.to_string_lossy().starts_with('/') {
                return a.clone();
            }
            let mut q = OsString::from("\"");
            q.push(a);
            q.push("\"");
            q
        })
        .collect()
}

/// "Open in…"'s launcher: detached, argv only, with `child_env`'s environment (so an editor
/// doesn't start under XWayland or with the app's IBus sync mode). With a captured login-shell
/// environment (`SSH_AUTH_SOCK`, `PATH` additions), the editor starts from that one
/// instead of the app's, and `child_env` still runs last but for the activation token
/// (`set_activation`). The API awaits the capture before an editor launch, so `captured()` has it
/// by then (or it failed, and the app's own env is used).
pub fn launcher(child_env: ChildEnvHook, shell_env: Option<Arc<crate::shellenv::ShellEnv>>) -> Launcher {
    Arc::new(move |c: &LaunchCommand, token: Option<&Secret>| {
        let captured = shell_env.as_ref().and_then(|s| s.captured());
        spawn_detached_with(c, &|cmd: &mut std::process::Command| {
            // The capture already left GitVolt's own variables (`PRIVATE_ENV`) out.
            if let Some(vars) = &captured {
                cmd.env_clear().envs(vars.iter().map(|(k, v)| (k, v)));
            }
            child_env(cmd);
            set_activation(cmd, token);
        })
    })
}

/// `spawn_detached_with` and no environment hook.
pub fn spawn_detached(cmd: &LaunchCommand) -> Result<(), GbError> {
    spawn_detached_with(cmd, &|_| {})
}

/// Starts `launch_command(cmd, hook)` detached, reaped by a thread so it never lingers as a
/// zombie. On Windows, the app it starts may take the foreground (`win32::allow_foreground`).
pub fn spawn_detached_with(cmd: &LaunchCommand, hook: &dyn Fn(&mut std::process::Command)) -> Result<(), GbError> {
    let mut c = launch_command(cmd, hook);
    #[cfg(windows)]
    win32::allow_foreground();
    let mut child = c
        .spawn()
        .map_err(|e| GbError::new(GbErrorKind::Io, format!("couldn't start {}: {e}", cmd.program.display())))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

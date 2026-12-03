use super::*;

#[cfg(unix)] // a #!/bin/sh fake shell
fn fake_shell(dir: &Path, body: &str) -> PathBuf {
    let p = dir.join("fake-shell");
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    crate::platform::fs::set_mode(&p, 0o755).unwrap();
    p
}

/// Windows: the login-shell environment is the process's own; nothing is captured, even
/// with a `SHELL` set (Git Bash, MSYS).
#[cfg(windows)]
#[tokio::test]
async fn windows_captures_no_login_shell() {
    let env = ShellEnv::from_login_shell();
    assert!(env.get().await.is_none());
    assert!(env.captured().is_none());
}

fn get<'a>(vars: &'a [(OsString, OsString)], k: &str) -> Option<&'a OsString> {
    vars.iter().find(|(key, _)| key == k).map(|(_, v)| v)
}

#[test]
fn parses_after_the_marker_and_drops_shell_noise() {
    let out = b"motd: welcome\nsome rc output\n__GITVOLT_ENV_START__\nA=1\0B=two\nlines\0PWD=/x\0SHLVL=3\0=bad\0";
    let vars = parse_env_output(out).unwrap();
    assert_eq!(get(&vars, "A").unwrap(), "1");
    assert_eq!(get(&vars, "B").unwrap(), "two\nlines");
    assert!(get(&vars, "PWD").is_none() && get(&vars, "SHLVL").is_none());
    assert_eq!(vars.len(), 2);
    assert!(parse_env_output(b"no marker at all").is_none());
}

#[cfg(unix)] // a #!/bin/sh fake shell
#[tokio::test]
async fn captures_from_a_shell() {
    let dir = tempfile::tempdir().unwrap();
    let shell = fake_shell(
        dir.path(),
        "echo noise\nprintf '%s\\n' __GITVOLT_ENV_START__\nprintf 'SSH_AUTH_SOCK=/run/agent.sock\\0GB_X=y\\0'",
    );
    let env = ShellEnv::with_shell(shell, Duration::from_secs(2));
    assert!(env.captured().is_none(), "nothing yet: the capture hasn't run");
    let vars = env.get().await.expect("captured");
    assert_eq!(get(&vars, "SSH_AUTH_SOCK").unwrap(), "/run/agent.sock");
    // Captured once: a second get returns the same Arc, and so does the non-waiting read.
    assert!(Arc::ptr_eq(&vars, &env.get().await.unwrap()));
    assert!(Arc::ptr_eq(&vars, &env.captured().unwrap()));
    assert!(ShellEnv::with_shell("/nonexistent/shell".into(), Duration::from_secs(1)).captured().is_none());
}

#[cfg(unix)] // a #!/bin/sh fake shell
#[tokio::test]
async fn a_hanging_shell_times_out_to_none() {
    let dir = tempfile::tempdir().unwrap();
    let shell = fake_shell(dir.path(), "sleep 5");
    let started = std::time::Instant::now();
    assert!(ShellEnv::with_shell(shell, Duration::from_millis(200)).get().await.is_none());
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn a_missing_shell_is_none() {
    assert!(ShellEnv::with_shell("/nonexistent/shell".into(), Duration::from_secs(1)).get().await.is_none());
}

/// The capture shell inherits the app's own environment, so it starts like any other child
/// (`openers::launch_command`): the app's hook runs on it (the session's `GDK_BACKEND` and
/// `IBUS_ENABLE_SYNC_MODE` back, not CEF's), and what it prints is what git and editors get.
#[cfg(unix)] // a #!/bin/sh fake shell
#[tokio::test]
async fn the_capture_shell_starts_through_the_child_env_hook() {
    let dir = tempfile::tempdir().unwrap();
    let shell = fake_shell(
        dir.path(),
        "printf '%s\\n' __GITVOLT_ENV_START__\nprintf 'GB_HOOKED=%s\\0GB_GONE=%s\\0' \"$GB_HOOKED\" \"${GB_GONE-unset}\"",
    );
    let hook: ChildEnvHook = Arc::new(|cmd: &mut std::process::Command| {
        cmd.env("GB_HOOKED", "yes").env_remove("GB_GONE");
    });
    let vars = ShellEnv::with_shell_and_hook(shell, Duration::from_secs(2), hook).get().await.expect("captured");
    assert_eq!(get(&vars, "GB_HOOKED").unwrap(), "yes");
    assert_eq!(get(&vars, "GB_GONE").unwrap(), "unset");
}

/// GitVolt's own variables (`openers::PRIVATE_ENV`) never come back through the captured
/// env, even if the user's shell setup exports them itself: the captured env is what editors
/// start with, after `launch_command` has already stripped them.
#[cfg(unix)] // a #!/bin/sh fake shell
#[tokio::test]
async fn private_app_env_is_dropped_from_the_capture() {
    let dir = tempfile::tempdir().unwrap();
    let shell = fake_shell(
        dir.path(),
        "printf '%s\\n' __GITVOLT_ENV_START__\nprintf 'CHROME_DEVEL_SANDBOX=/leak\\0GITVOLT_OPEN=/leak\\0GB_KEEP=1\\0'",
    );
    let vars = ShellEnv::with_shell(shell, Duration::from_secs(2)).get().await.expect("captured");
    assert!(get(&vars, "CHROME_DEVEL_SANDBOX").is_none() && get(&vars, "GITVOLT_OPEN").is_none());
    assert_eq!(get(&vars, "GB_KEEP").unwrap(), "1");
}

/// The capture shell has no controlling terminal. Otherwise, in a dev run from a terminal, an
/// interactive shell in a background process group gets SIGTTIN (or SIGTTOU) when it touches
/// the tty and stops, and every git command waits the full timeout. With a terminal it leads
/// a new session (its session id is its pid, `/proc/<pid>/stat` field 6); without one (CI,
/// the Dock) its own group is enough. Either way it can't open `/dev/tty`.
#[cfg(unix)]
#[tokio::test]
async fn the_capture_shell_has_no_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let shell = fake_shell(
        dir.path(),
        "printf '%s\\n' __GITVOLT_ENV_START__\nif ( : </dev/tty ) 2>/dev/null; then t=yes; else t=no; fi\nprintf 'GB_PID=%s\\0GB_SID=%s\\0GB_TTY=%s\\0' \"$$\" \"$(awk '{print $6}' /proc/$$/stat 2>/dev/null)\" \"$t\"",
    );
    let vars = ShellEnv::with_shell(shell, Duration::from_secs(2)).get().await.expect("captured");
    assert_eq!(get(&vars, "GB_TTY").and_then(|v| v.to_str()), Some("no"));
    #[cfg(target_os = "linux")]
    if crate::platform::process::detaches_by_setsid() {
        assert_eq!(get(&vars, "GB_SID").unwrap(), get(&vars, "GB_PID").unwrap());
    }
}

/// A real shell and the system's own `env -0` (BSD's on macOS): the capture parses.
#[cfg(unix)]
#[tokio::test]
async fn captures_from_the_system_shell() {
    let vars = ShellEnv::with_shell("/bin/sh".into(), Duration::from_secs(5)).get().await.expect("captured");
    assert!(get(&vars, "PATH").is_some_and(|p| !p.is_empty()), "no PATH in the captured environment");
}

/// The account's own shell stands in for a missing `$SHELL` (an app started from the Dock).
#[cfg(target_os = "macos")]
#[test]
fn the_account_shell_is_known() {
    assert!(account_shell().is_some_and(|s| s.is_file()));
}

/// A background job the rc files started that keeps the shell's stdout open doesn't stall
/// the capture: once the shell exits, its output is read with a short grace.
#[cfg(unix)] // a #!/bin/sh fake shell
#[tokio::test]
async fn a_background_job_holding_stdout_does_not_stall_the_capture() {
    let dir = tempfile::tempdir().unwrap();
    let shell = fake_shell(dir.path(), "sleep 3 &\nprintf '%s\\n' __GITVOLT_ENV_START__\nprintf 'GB_X=y\\0'");
    let started = std::time::Instant::now();
    let vars = ShellEnv::with_shell(shell, Duration::from_secs(2)).get().await.expect("captured");
    assert_eq!(get(&vars, "GB_X").unwrap(), "y");
    assert!(started.elapsed() < Duration::from_millis(1500), "{:?}", started.elapsed());
}

/// A shell started early (`start`, the top of `main`) runs with the environment it was given
/// and is what the first `get` collects: one shell, not a second one.
#[cfg(unix)] // a #!/bin/sh fake shell
#[tokio::test]
async fn a_shell_started_early_is_collected_by_the_first_get() {
    let dir = tempfile::tempdir().unwrap();
    let count = dir.path().join("runs");
    let shell = fake_shell(
        dir.path(),
        &format!(
            "echo x >> '{}'\nprintf '%s\\n' __GITVOLT_ENV_START__\nprintf 'GB_GIVEN=%s\\0GB_PRIVATE=%s\\0' \"$GB_GIVEN\" \"${{GITVOLT_OPEN-unset}}\"",
            crate::platform::fs::to_git_path(&count)
        ),
    );
    let env = ShellEnv::with_shell(shell, Duration::from_secs(2));
    let path = std::env::var_os("PATH").unwrap_or_default();
    env.start(vec![
        ("PATH".into(), path),
        ("GB_GIVEN".into(), "early".into()),
        ("GITVOLT_OPEN".into(), "/leak".into()),
    ]);
    env.start(Vec::new()); // once only
    let vars = env.get().await.expect("captured");
    assert_eq!(get(&vars, "GB_GIVEN").unwrap(), "early");
    assert_eq!(get(&vars, "GB_PRIVATE").unwrap(), "unset", "GitVolt's own variables never reach it");
    env.start(Vec::new()); // captured: nothing more starts
    assert!(Arc::ptr_eq(&vars, &env.get().await.unwrap()));
    assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 1);
}

/// An early shell's timeout counts from its start, and one that overruns it is killed.
#[cfg(unix)] // a #!/bin/sh fake shell
#[tokio::test]
async fn an_early_shell_times_out_from_its_start() {
    let dir = tempfile::tempdir().unwrap();
    let shell = fake_shell(dir.path(), "sleep 5");
    let env = ShellEnv::with_shell(shell, Duration::from_millis(300));
    env.start(vec![("PATH".into(), std::env::var_os("PATH").unwrap_or_default())]);
    tokio::time::sleep(Duration::from_millis(400)).await;
    let started = std::time::Instant::now();
    assert!(env.get().await.is_none());
    assert!(started.elapsed() < Duration::from_millis(250), "{:?}", started.elapsed());
}

/// Concurrent callers share the one capture.
#[cfg(unix)] // a #!/bin/sh fake shell
#[tokio::test]
async fn concurrent_callers_wait_for_the_one_capture() {
    let dir = tempfile::tempdir().unwrap();
    let count = dir.path().join("runs");
    let shell = fake_shell(
        dir.path(),
        &format!(
            "echo x >> '{}'\nsleep 0.2\nprintf '%s\\n' __GITVOLT_ENV_START__\nprintf 'GB_X=y\\0'",
            crate::platform::fs::to_git_path(&count)
        ),
    );
    let env = ShellEnv::with_shell(shell, Duration::from_secs(2));
    let (a, b) = tokio::join!(env.get(), env.get());
    assert!(Arc::ptr_eq(&a.unwrap(), &b.unwrap()));
    assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 1);
}

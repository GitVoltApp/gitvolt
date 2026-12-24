#[test]
fn collapse_progress_keeps_each_runs_last_line() {
    let mut s = String::new();
    for p in 0..=100 {
        s += &format!("Counting objects: {p:>3}% ({}/154)\r", p + 1);
    }
    s += "Counting objects: 100% (154/154), done.\nDelta compression using up to 16 threads\n";
    for p in 0..=100 {
        s += &format!("Compressing objects: {p:>3}% ({}/110)\n", p + 1);
    }
    s += "Compressing objects: 100% (110/110), done.\nWriting objects:  99% (109/110)\nWriting objects: 100% (110/110), 24.28 KiB | 253.00 KiB/s, done.\n";
    let want = "Counting objects: 100% (154/154), done.\nDelta compression using up to 16 threads\nCompressing objects: 100% (110/110), done.\nWriting objects: 100% (110/110), 24.28 KiB | 253.00 KiB/s, done.\n";
    assert_eq!(collapse_progress(&s), want);
}

#[test]
fn collapse_progress_keeps_an_interrupted_run_and_plain_lines() {
    let s = "To example.test:o/r.git\nWriting objects:   1% (2/110)\rWriting objects:  45% (50/110)\nerror: failed to push\nhint: pull first\n";
    assert_eq!(
        collapse_progress(s),
        "To example.test:o/r.git\nWriting objects:  45% (50/110)\nerror: failed to push\nhint: pull first\n"
    );
}

#[test]
fn collapse_progress_handles_remote_prefix() {
    let s = "remote: Counting objects:  50% (1/2)\rremote: Counting objects: 100% (2/2), done.\nremote: Resolving deltas:  10% (1/9)\nremote: Resolving deltas: 100% (9/9)\n";
    assert_eq!(
        collapse_progress(s),
        "remote: Counting objects: 100% (2/2), done.\nremote: Resolving deltas: 100% (9/9)\n"
    );
}

use super::*;
use crate::error::GbErrorKind;
use crate::testing::{TestRepo, isolated_git_env};
use crate::write::WriteToken;
use std::time::Instant;

#[test]
fn a_failed_wait_carries_the_command_id() {
    let err = wait_failed(42, &std::io::Error::other("boom"));
    assert_eq!(err.kind, GbErrorKind::Io);
    assert_eq!(err.command_id, Some(42));
    assert_eq!(err.message, "git failed: boom");
}

fn cli() -> GitCli {
    GitCli::new(Arc::new(CommandLog::new(100))).with_env(isolated_git_env())
}

#[tokio::test]
async fn runs_and_logs() {
    let r = TestRepo::new();
    let cli = cli();
    let out = cli.run(GitInvocation::new(r.path(), ["rev-parse", "--is-inside-work-tree"])).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "true");
    let log = cli.log().entries();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].exit_code, Some(0));
    assert_eq!(log[0].args, vec!["rev-parse", "--is-inside-work-tree"]);
}

#[tokio::test]
async fn failure_is_classified_and_carries_command_id() {
    let r = TestRepo::new();
    r.commit("c");
    let err = cli().run(GitInvocation::new(r.path(), ["rev-parse", "--verify", "nope^{commit}"])).await.unwrap_err();
    assert!(err.command_id.is_some());
    assert!(err.stderr.is_some());
    assert_ne!(err.kind, GbErrorKind::Cancelled);
}

/// The app's hook (`ChildEnvHook`) runs last, over the inherited
/// environment and `with_env`: it can put back or remove what the app set for itself.
#[tokio::test]
async fn the_command_hook_adjusts_every_commands_environment_last() {
    let r = TestRepo::new();
    let cli = cli()
        .with_env(vec![("GB_HOOK_SET".into(), "from with_env".into()), ("GB_HOOK_GONE".into(), "still here".into())])
        .with_command_hook(Arc::new(|cmd: &mut std::process::Command| {
            cmd.env("GB_HOOK_SET", "restored").env_remove("GB_HOOK_GONE");
        }));
    let out = cli
        .run(GitInvocation::new(
            r.path(),
            ["-c", "alias.env=!printf '%s|%s' \"$GB_HOOK_SET\" \"${GB_HOOK_GONE-unset}\"", "env"],
        ))
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "restored|unset");
}

/// `CHROME_DEVEL_SANDBOX` and `GITVOLT_OPEN` (`openers::PRIVATE_ENV`) are GitVolt's own,
/// never git's to inherit — the same guarantee `openers::launch_command` gives every opener,
/// chooser and URL-open launch. `GitCli::run` is the other place a child process starts, so
/// it must strip them too, even with no command hook installed (the app always installs one,
/// but this must not depend on that).
#[tokio::test]
async fn private_app_env_never_reaches_a_child_even_without_a_hook() {
    let r = TestRepo::new();
    let cli = GitCli::new(Arc::new(CommandLog::new(10))).with_env(vec![
        ("CHROME_DEVEL_SANDBOX".into(), "/leaked/sandbox".into()),
        ("GITVOLT_OPEN".into(), "/leaked/repo".into()),
    ]);
    let out = cli
        .run(GitInvocation::new(
            r.path(),
            ["-c", "alias.env=!printf '%s|%s' \"${CHROME_DEVEL_SANDBOX-unset}\" \"${GITVOLT_OPEN-unset}\"", "env"],
        ))
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "unset|unset");
}

#[tokio::test]
async fn sets_terminal_prompt_off_and_c_locale() {
    // No isolated env here: the runner itself must set both variables.
    let r = TestRepo::new();
    let out = GitCli::new(Arc::new(CommandLog::new(10)))
        .run(GitInvocation::new(
            r.path(),
            ["-c", "alias.env=!printf '%s %s %s' \"$GIT_TERMINAL_PROMPT\" \"$LC_ALL\" \"$GIT_OPTIONAL_LOCKS\"", "env"],
        ))
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "0 C 0");
}

/// A failed `fetch --all --progress` starts with progress ("Fetching origin", `\r`-joined
/// percentages): the message is git's (or ssh's) first real line, never a progress one.
#[test]
fn the_message_skips_progress_lines() {
    let multi = "Fetching origin\ngit@h: Permission denied (publickey).\nfatal: Could not read from remote repository.\n\nPlease make sure you have the correct access rights\nand the repository exists.\nerror: could not fetch origin\n";
    assert_eq!(first_message_line(multi).as_deref(), Some("git@h: Permission denied (publickey)."));
    let cut = "remote: Counting objects: 50% (1/2)\rremote: Counting objects: 100% (2/2), done.\nReceiving objects:  10% (1/10)\rFrom /tmp/o\nfatal: early EOF\n";
    assert_eq!(first_message_line(cut).as_deref(), Some("early EOF"));
    assert_eq!(first_message_line("Fetching origin\n"), None, "nothing but progress: the caller says what exited");
    assert_eq!(
        first_message_line("Cloning into '/tmp/x'...\nfatal: repository '/nope' does not exist\n").as_deref(),
        Some("repository '/nope' does not exist")
    );
    let submodule = "Cloning into '/tmp/x'...\ndone.\nerror: cannot add a submodule of a different hash algorithm\nfatal: adding files failed\n";
    assert_eq!(first_message_line(submodule).as_deref(), Some("cannot add a submodule of a different hash algorithm"));
    assert_eq!(first_message_line("hint: x\nerror: boom\n").as_deref(), Some("boom"));
    assert_eq!(
        first_message_line("Rebasing (1/2)\rerror: could not apply abc\n").as_deref(),
        Some("could not apply abc"),
        "a rebase's counter isn't the message"
    );
}

/// OpenSSH 10's `** WARNING: connection is not using a post-quantum key exchange algorithm.`
/// banner (three `** ` lines) comes before git's own error: it's not the message.
#[test]
fn the_message_skips_ssh_banner_lines() {
    let pq = "** WARNING: connection is not using a post-quantum key exchange algorithm.\n** This session may be vulnerable to \"store now, decrypt later\" attacks.\n** The server may need to be upgraded. See https://openssh.com/pq.html\nERROR: Repository not found.\nfatal: Could not read from remote repository.\n";
    assert_eq!(first_message_line(pq).as_deref(), Some("ERROR: Repository not found."));
    assert_eq!(
        first_message_line("** WARNING: connection is not using a post-quantum key exchange algorithm.\n"),
        None,
        "only the banner: the caller says what exited"
    );
}

/// A fetch that failed after the server began sending: its counts (`Enumerating objects:
/// 824, done.`, no percentage), the `Total` line, the ref summary and warnings aren't the
/// message; git's error is.
#[test]
fn a_failed_fetchs_message_is_its_error_never_a_transfer_count() {
    let counts = "remote: Enumerating objects: 824, done.\nremote: Counting objects: 100% (500/500), done.\nremote: Compressing objects: 100% (200/200), done.\nremote: Total 824 (delta 412), reused 300 (delta 200), pack-reused 0 (from 0)\n";
    let cut = format!(
        "{counts}Receiving objects:  13% (108/824)\rerror: RPC failed; curl 92 HTTP/2 stream 5 was not closed cleanly: CANCEL (err 8)\nerror: 5677 bytes of body are still expected\nfetch-pack: unexpected disconnect while reading sideband packet\nfatal: early EOF\nfatal: fetch-pack: invalid index-pack output\n"
    );
    assert_eq!(
        first_message_line(&cut).as_deref(),
        Some("RPC failed; curl 92 HTTP/2 stream 5 was not closed cleanly: CANCEL (err 8)")
    );
    let locked = format!(
        "{counts}Receiving objects: 100% (824/824), 1.86 MiB | 5.00 MiB/s, done.\nResolving deltas: 100% (412/412), done.\nFrom gitlab.example.com:team/app\n   e7c0919563..d79b766c1e  dev         -> origin/dev\n * [new branch]          topic       -> origin/topic\n + 1111111...2222222 forced      -> origin/forced  (forced update)\nerror: cannot lock ref 'refs/remotes/origin/integration': is at 3333 but expected 4444\n ! 4444..5555  integration -> origin/integration  (unable to update local ref)\n"
    );
    assert_eq!(
        first_message_line(&locked).as_deref(),
        Some("cannot lock ref 'refs/remotes/origin/integration': is at 3333 but expected 4444")
    );
    let rejected =
        " = [up to date]      main -> origin/main\n ! [rejected]        tag -> tag  (would clobber existing tag)\n";
    assert_eq!(
        first_message_line(rejected).as_deref(),
        Some("! [rejected]        tag -> tag  (would clobber existing tag)"),
        "a rejected ref is the message"
    );
    let redirected = "warning: redirecting to https://h/x.git/\nremote:\nremote: Enumerating objects: 3, done.\nfatal: the remote end hung up unexpectedly\n";
    assert_eq!(
        first_message_line(redirected).as_deref(),
        Some("the remote end hung up unexpectedly"),
        "a warning yields to an error"
    );
    assert_eq!(
        first_message_line("warning: only this\n").as_deref(),
        Some("only this"),
        "a warning when there's nothing else"
    );
    assert_eq!(first_message_line(counts), None, "only counts: the caller says what exited");
    assert_eq!(
        first_message_line(
            "remote: GitLab: You are not allowed to fetch\nfatal: Could not read from remote repository.\n"
        )
        .as_deref(),
        Some("remote: GitLab: You are not allowed to fetch"),
        "a server's own message is one"
    );
    assert_eq!(
        first_message_line("error: 5677 bytes of body are still expected\n").as_deref(),
        Some("5677 bytes of body are still expected"),
        "a count that's a message"
    );
}

/// A signer's failure names gpg's reason, without its status lines.
#[test]
fn a_signing_failure_says_why() {
    let gpg = "Rebasing (1/2)\rerror: gpg failed to sign the data:\ngpg: skipped \"ABC\": No secret key\n[GNUPG:] INV_SGNR 9 ABC\ngpg: signing failed: No secret key\n\nerror: failed to write commit object\nhint: Could not execute the todo command\n";
    assert_eq!(
        signing_failure(gpg).as_deref(),
        Some("gpg failed to sign the data: gpg: signing failed: No secret key")
    );
    assert_eq!(
        signing_failure("error: gpg failed to sign the data\nfatal: failed to write commit object\n").as_deref(),
        Some("gpg failed to sign the data")
    );
    assert_eq!(signing_failure("error: boom\n"), None);
}

/// A network command has no controlling terminal: ssh (or a credential helper) can't
/// open `/dev/tty`, so it can't stop on a terminal read and hang the op when GitVolt was
/// started from a shell. With a terminal (a run from a shell) that takes its own session;
/// without one (CI, the Dock) its own group. Cancel still kills the whole group.
#[cfg(unix)]
#[tokio::test]
async fn a_detached_command_has_no_terminal_and_still_cancels_as_a_group() {
    let r = TestRepo::new();
    let out = |out: GitOutput| String::from_utf8_lossy(&out.stdout).trim().to_string();
    let tty = "alias.tty=!( : </dev/tty ) 2>/dev/null && echo yes || echo no";
    assert_eq!(out(cli().run(GitInvocation::new(r.path(), ["-c", tty, "tty"]).detach_terminal()).await.unwrap()), "no");
    // The session id from /proc.
    #[cfg(target_os = "linux")]
    {
        let alias = "alias.sid=!cut -d' ' -f6 /proc/$$/stat";
        let own = nix::unistd::getsid(None).unwrap().as_raw().to_string();
        assert_eq!(
            out(cli().run(GitInvocation::new(r.path(), ["-c", alias, "sid"])).await.unwrap()),
            own,
            "a local command stays in the app's session"
        );
        if crate::platform::process::detaches_by_setsid() {
            assert_ne!(
                out(cli().run(GitInvocation::new(r.path(), ["-c", alias, "sid"]).detach_terminal()).await.unwrap()),
                own
            );
        }
    }

    let marker = r.root().join("marker-detached");
    let slow = format!("alias.slow=!sleep 1 && touch {}", crate::platform::fs::to_git_path(&marker));
    let token = CancellationToken::new();
    let t2 = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        t2.cancel();
    });
    let err = cli()
        .run(GitInvocation::new(r.path(), ["-c", slow.as_str(), "slow"]).detach_terminal().cancel(token))
        .await
        .unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Cancelled);
    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert!(!marker.exists(), "grandchild survived cancellation");
}

#[tokio::test]
async fn cancel_kills_the_whole_process_group() {
    let r = TestRepo::new();
    let marker = r.root().join("marker");
    let alias = format!("alias.slow=!sleep 1 && touch {}", crate::platform::fs::to_git_path(&marker));
    let token = CancellationToken::new();
    let t2 = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        t2.cancel();
    });
    let started = Instant::now();
    let err = cli().run(GitInvocation::new(r.path(), ["-c", alias.as_str(), "slow"]).cancel(token)).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Cancelled);
    assert!(started.elapsed() < Duration::from_millis(900));
    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert!(!marker.exists(), "grandchild survived cancellation");
}

#[tokio::test]
async fn timeout_is_reported() {
    let r = TestRepo::new();
    let err = cli()
        .run(
            GitInvocation::new(r.path(), ["-c", "alias.slow=!sleep 2", "slow"])
                .timeout(Some(Duration::from_millis(200))),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Other);
    assert!(err.message.contains("timed out"), "{}", err.message);
}

/// A failing command's message (what the toast shows), its stderr and its log entry
/// never carry a URL's password, whatever the scheme.
#[tokio::test]
async fn a_failures_message_stderr_and_log_are_redacted() {
    let r = TestRepo::new();
    let cli = cli();
    let alias = "alias.boom=!echo \"fatal: repository 'ssh://ada:hunter2@h/x' not found\" >&2; exit 128";
    let err = cli.run(GitInvocation::new(r.path(), ["-c", alias, "boom"])).await.unwrap_err();
    assert_eq!(err.message, "repository 'ssh://***@h/x' not found");
    assert!(!err.stderr.unwrap().contains("hunter2"));
    let log = cli.log().entries();
    assert!(
        log.iter().all(|e| !e.stderr.contains("hunter2") && e.args.iter().all(|a| !a.contains("hunter2"))),
        "{log:?}"
    );
}

#[tokio::test]
async fn logged_args_are_redacted() {
    let r = TestRepo::new();
    let cli = cli();
    let _ = cli
        .run(
            GitInvocation::new(r.path(), ["ls-remote", "https://u:secret@127.0.0.1:1/x.git"])
                .timeout(Some(Duration::from_secs(5))),
        )
        .await;
    assert_eq!(cli.log().entries()[0].args[1], "https://***@127.0.0.1:1/x.git");
}

#[tokio::test]
async fn spawn_failure_is_logged_with_command_id() {
    let cli = cli();
    let bad_cwd = std::path::Path::new("/nonexistent/path/that/does/not/exist");
    let err = cli.run(GitInvocation::new(bad_cwd, ["rev-parse", "HEAD"])).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Io);
    assert!(err.command_id.is_some());
    let log = cli.log().entries();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].exit_code, None);
    assert!(!log[0].stderr.is_empty());
}

#[tokio::test]
async fn successful_command_stderr_is_redacted() {
    let r = TestRepo::new();
    let cli = cli();
    let out = cli
        .run(GitInvocation::new(r.path(), ["-c", "alias.leak=!echo https://u:secret@h/x.git 1>&2", "leak"]))
        .await
        .unwrap();
    assert!(out.stderr.contains("https://***@h/x.git"), "GitOutput.stderr should be redacted");
    assert!(!out.stderr.contains("secret"), "GitOutput.stderr should not contain credentials");
    let log = cli.log().entries();
    assert_eq!(log.len(), 1);
    assert!(log[0].stderr.contains("https://***@h/x.git"), "Log stderr should also be redacted");
    assert!(!log[0].stderr.contains("secret"), "Log stderr should not contain credentials");
}

#[test]
fn parses_versions() {
    assert_eq!(parse_version("git version 2.53.0"), Some((2, 53, 0)));
    assert_eq!(parse_version("git version 2.39.2.windows.1"), Some((2, 39, 2)));
    assert_eq!(parse_version("git version 2.43"), Some((2, 43, 0)));
    assert_eq!(parse_version("nonsense"), None);
}

/// The startup check refuses git older than 2.40 (the old minimum, 2.30,
/// included) with `GitTooOld`, whose message the blocking screen shows.
#[test]
fn refuses_git_older_than_2_40() {
    let err = require_min((2, 39, 9)).unwrap_err();
    assert_eq!(err.kind, GbErrorKind::GitTooOld);
    assert_eq!(err.message, "git 2.39.9 is too old; GitVolt needs 2.40 or newer");
    assert!(require_min((2, 30, 0)).is_err(), "the old minimum is refused now");
    assert!(require_min((2, 38, 0)).is_err(), "2.38 lacks merge-tree --merge-base");
    assert_eq!(require_min((2, 40, 0)).unwrap(), (2, 40, 0));
    assert_eq!(require_min((3, 0, 0)).unwrap(), (3, 0, 0));
}

#[tokio::test]
async fn system_git_meets_minimum() {
    let v = cli().check_version().await.unwrap();
    assert!(v >= MIN_GIT);
}

#[tokio::test]
async fn per_invocation_env_reaches_git() {
    let r = TestRepo::new();
    let out = cli()
        .run(
            GitInvocation::new(r.path(), ["-c", "alias.probe=!printf '%s' \"$GB_PROBE\"", "probe"])
                .env("GB_PROBE", "hello"),
        )
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "hello");
}

#[tokio::test]
async fn streams_stdout_lines_too_when_asked() {
    let r = TestRepo::new();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let alias = "alias.prog=!printf 'Downloading LFS objects:  50%%\\rDownloading LFS objects: 100%%\\n'; printf 'Fetching reference x\\n' >&2";
    let out = cli()
        .run(GitInvocation::new(r.path(), ["-c", alias, "prog"]).stream_stderr(tx).stream_stdout_too())
        .await
        .unwrap();
    let mut lines = Vec::new();
    while let Ok(l) = rx.try_recv() {
        lines.push(l);
    }
    lines.sort();
    assert_eq!(lines, vec!["Downloading LFS objects:  50%", "Downloading LFS objects: 100%", "Fetching reference x"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("100%"), "full stdout is still collected");
}

#[tokio::test]
async fn streams_stderr_lines_split_on_cr_and_lf() {
    let r = TestRepo::new();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let alias =
        "alias.prog=!printf 'Receiving objects:  50%%\\rReceiving objects: 100%%, done.\\nhttps://u:secret@h/x\\n' >&2";
    let out = cli().run(GitInvocation::new(r.path(), ["-c", alias, "prog"]).stream_stderr(tx)).await.unwrap();
    let mut lines = Vec::new();
    while let Ok(l) = rx.try_recv() {
        lines.push(l);
    }
    assert_eq!(lines, vec!["Receiving objects:  50%", "Receiving objects: 100%, done.", "https://***@h/x"]);
    assert!(out.stderr.contains("100%"), "full stderr is still collected");
}

/// A last line with no terminator is still streamed, and a failing command's streamed lines
/// arrive too (the progress view shows what git said before it failed).
#[tokio::test]
async fn streams_an_unterminated_last_line_of_a_failing_command() {
    let r = TestRepo::new();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let alias = "alias.prog=!printf 'remote: counting\\n\\nfatal: gone' >&2; exit 3";
    let err = cli().run(GitInvocation::new(r.path(), ["-c", alias, "prog"]).stream_stderr(tx)).await.unwrap_err();
    let mut lines = Vec::new();
    while let Ok(l) = rx.try_recv() {
        lines.push(l);
    }
    assert_eq!(lines, vec!["remote: counting", "fatal: gone"]);
    assert!(err.stderr.unwrap().contains("fatal: gone"), "full stderr is still collected");
}

#[tokio::test]
async fn include_path_is_applied_to_every_clone() {
    let r = TestRepo::new();
    let inc = r.root().join("extra.gitconfig");
    std::fs::write(&inc, "[gitvolt]\n\tprobe = from-include\n").unwrap();
    let cli = cli();
    let other = cli.clone();
    cli.set_include_path(Some(inc.clone()));
    assert_eq!(other.include_path(), Some(inc));
    let out = other.run(GitInvocation::new(r.path(), ["config", "gitvolt.probe"])).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "from-include");
    cli.set_include_path(None);
    assert!(other.run(GitInvocation::new(r.path(), ["config", "gitvolt.probe"])).await.is_err());
}

#[cfg(unix)] // MSYS sh rewrites HOME to a POSIX path
#[tokio::test]
async fn captured_shell_env_replaces_the_process_env() {
    let r = TestRepo::new();
    let mut vars: Vec<(OsString, OsString)> = vec![("GB_FROM_SHELL".into(), "yes".into())];
    vars.push(("PATH".into(), std::env::var_os("PATH").unwrap()));
    vars.push(("HOME".into(), r.root().as_os_str().to_owned()));
    let cli = GitCli::new(Arc::new(CommandLog::new(10)))
        .with_shell_env(crate::shellenv::ShellEnv::fixed(vars))
        .with_env(isolated_git_env());
    let out = cli
        .run(GitInvocation::new(r.path(), ["-c", "alias.probe=!printf '%s|%s' \"$GB_FROM_SHELL\" \"$HOME\"", "probe"]))
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), format!("yes|{}", r.root().display()));
}

/// Precedence, lowest to highest: the captured shell env (which replaces the process env),
/// `with_env`, the invocation's own `envs`, the runner's fixed variables, then `PRIVATE_ENV`
/// removal, then the app's hook (the hook still runs after `env_clear`.
#[tokio::test]
async fn env_precedence_with_a_captured_shell_env_ends_with_private_env_removal_and_the_hook() {
    let r = TestRepo::new();
    let shell: Vec<(OsString, OsString)> = [
        ("PATH", std::env::var_os("PATH").unwrap().into_string().unwrap().as_str()),
        ("HOME", r.root().to_str().unwrap()),
        ("GB_A", "shell"),
        ("GB_B", "shell"),
        ("GB_C", "shell"),
        ("GB_HOOK_GONE", "shell"),
        ("LC_ALL", "en_US.UTF-8"),
        ("CHROME_DEVEL_SANDBOX", "/leaked/sandbox"),
        ("GITVOLT_OPEN", "/leaked/repo"),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v.into()))
    .collect();
    let mut extras = isolated_git_env();
    extras.extend([("GB_B".into(), "with_env".into()), ("GB_C".into(), "with_env".into())]);
    let cli = GitCli::new(Arc::new(CommandLog::new(10)))
        .with_shell_env(crate::shellenv::ShellEnv::fixed(shell))
        .with_env(extras)
        .with_command_hook(Arc::new(|cmd: &mut std::process::Command| {
            cmd.env("GB_HOOK_SET", "hook").env_remove("GB_HOOK_GONE");
        }));
    let script = "!printf '%s|%s|%s|%s|%s|%s|%s|%s' \"$GB_A\" \"$GB_B\" \"$GB_C\" \"$LC_ALL\" \"${CHROME_DEVEL_SANDBOX-unset}\" \"${GITVOLT_OPEN-unset}\" \"$GB_HOOK_SET\" \"${GB_HOOK_GONE-unset}\"";
    let out = cli
        .run(
            GitInvocation::new(r.path(), ["-c", &format!("alias.probe={script}"), "probe"])
                .env("GB_C", "invocation")
                .env("LC_ALL", "invocation"),
        )
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "shell|with_env|invocation|C|unset|unset|hook|unset");
}

/// GitVolt's fixed `-c` values come after the profile include, so the include can't undo
/// them (a later `-c` wins).
#[tokio::test]
async fn the_profile_include_cannot_override_the_fixed_config() {
    let r = TestRepo::new();
    let inc = r.root().join("extra.gitconfig");
    std::fs::write(&inc, "[core]\n\tquotepath = true\n").unwrap();
    let cli = cli();
    cli.set_include_path(Some(inc));
    let out = cli.run(GitInvocation::new(r.path(), ["config", "--bool", "core.quotepath"])).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "false");
}

/// A background process git left behind that still holds stdout: after the grace, the run
/// fails (never a silently truncated `Ok`) and the straggler, in git's group, is killed.
#[tokio::test]
async fn a_grandchild_holding_stdout_fails_the_run_after_the_grace() {
    let r = TestRepo::new();
    let marker = r.root().join("straggler-survived");
    let alias = format!("alias.bg=!printf partial; (sleep 4; touch '{}') &", crate::platform::fs::to_git_path(&marker));
    let started = Instant::now();
    let err = cli().run(GitInvocation::new(r.path(), ["-c", alias.as_str(), "bg"])).await.unwrap_err();
    assert!(started.elapsed() < Duration::from_millis(3500), "{:?}", started.elapsed());
    assert!(err.message.contains("output"), "{}", err.message);
    assert!(err.command_id.is_some());
    tokio::time::sleep(Duration::from_millis(3000)).await;
    assert!(!marker.exists(), "the straggler holding the pipe survived");
}

/// A stream with no line terminator is still cut into lines of at most `PENDING_MAX` bytes.
#[tokio::test]
async fn an_unterminated_stderr_stream_is_flushed_in_bounded_lines() {
    let r = TestRepo::new();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let alias = "alias.flood=!head -c 150000 /dev/zero | tr '\\0' a >&2";
    cli().run(GitInvocation::new(r.path(), ["-c", alias, "flood"]).stream_stderr(tx)).await.unwrap();
    let mut lines = Vec::new();
    while let Ok(l) = rx.try_recv() {
        lines.push(l);
    }
    assert_eq!(
        lines.iter().map(String::len).collect::<Vec<_>>(),
        vec![PENDING_MAX, PENDING_MAX, 150_000 - 2 * PENDING_MAX]
    );
}

#[tokio::test]
async fn collected_stderr_is_capped_at_stderr_keep() {
    let r = TestRepo::new();
    let alias = format!("alias.flood=!head -c {} /dev/zero | tr '\\0' a >&2", STDERR_KEEP + 100_000);
    let out = cli().run(GitInvocation::new(r.path(), ["-c", alias.as_str(), "flood"])).await.unwrap();
    assert_eq!(out.stderr.len(), STDERR_KEEP);
}

/// Editors and other non-git children get the captured env; with none, they inherit.
#[tokio::test]
async fn child_env_is_the_captured_shell_env() {
    let log = Arc::new(CommandLog::new(10));
    assert!(GitCli::new(log.clone()).child_env().await.is_none());
    let vars = vec![("GB_X".into(), "y".into())];
    let cli = GitCli::new(log).with_shell_env(crate::shellenv::ShellEnv::fixed(vars.clone()));
    assert!(cli.shell_env().is_some());
    assert_eq!(*cli.child_env().await.unwrap(), vars);
}

/// A write takes git's normal locks and never waits on an editor; a read keeps
/// `GIT_OPTIONAL_LOCKS=0` unless it holds a refresh permit.
#[tokio::test]
async fn a_write_takes_normal_locks_and_never_waits_on_an_editor() {
    let r = TestRepo::new();
    let alias = "alias.env=!printf '%s|%s|%s' \"${GIT_OPTIONAL_LOCKS-unset}\" \"$GIT_EDITOR\" \"$GIT_MERGE_AUTOEDIT\"";
    let out = cli().run(GitInvocation::write(&WriteToken::for_tests(), r.path(), ["-c", alias, "env"])).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "unset|true|no");
    // An inherited GIT_OPTIONAL_LOCKS=0 doesn't survive in a write.
    let inherited = GitCli::new(Arc::new(CommandLog::new(10)))
        .with_env([isolated_git_env(), vec![("GIT_OPTIONAL_LOCKS".into(), "0".into())]].concat());
    let out =
        inherited.run(GitInvocation::write(&WriteToken::for_tests(), r.path(), ["-c", alias, "env"])).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "unset|true|no");
    let read = cli().run(GitInvocation::new(r.path(), ["-c", alias, "env"])).await.unwrap();
    assert!(String::from_utf8_lossy(&read.stdout).starts_with("0|"), "reads keep GIT_OPTIONAL_LOCKS=0");
    let gate = Arc::new(tokio::sync::RwLock::new(()));
    let permit = crate::write::queue::RefreshPermit::try_read(&gate).unwrap();
    let refreshing =
        inherited.run(GitInvocation::new(r.path(), ["-c", alias, "env"]).refresh_index(&permit)).await.unwrap();
    assert!(
        String::from_utf8_lossy(&refreshing.stdout).starts_with("unset|"),
        "a refreshing read takes git's optional locks"
    );
    assert!(!GitInvocation::new(r.path(), ["status"]).refresh_index(&permit).is_write());
    assert!(GitInvocation::write(&WriteToken::for_tests(), r.path(), ["status"]).is_write());
    assert!(!GitInvocation::new(r.path(), ["status"]).is_write());
}

#[tokio::test]
async fn stdin_reaches_git() {
    let r = TestRepo::new();
    let out = cli()
        .run(
            GitInvocation::write(&WriteToken::for_tests(), r.path(), ["hash-object", "--stdin"])
                .stdin(b"hello\n".to_vec()),
        )
        .await
        .unwrap();
    let id = crate::blob::worktree_id(r.hash(), b"hello\n");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), id);
}

/// A cancelled write gets SIGTERM first, so git can remove its own `.lock` files.
/// Unix only, like the next two: Windows has no SIGTERM (a stop kills the job at once).
#[cfg(unix)]
#[tokio::test]
async fn a_cancelled_write_gets_sigterm_first() {
    let r = TestRepo::new();
    let marker = r.root().join("got-term");
    let alias = format!(
        "alias.slow=!trap 'touch {}; exit 143' TERM; sleep 5 & wait",
        crate::platform::fs::to_git_path(&marker)
    );
    let token = CancellationToken::new();
    let t2 = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        t2.cancel();
    });
    let started = Instant::now();
    let err = cli()
        .run(GitInvocation::write(&WriteToken::for_tests(), r.path(), ["-c", alias.as_str(), "slow"]).cancel(token))
        .await
        .unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Cancelled);
    assert!(marker.exists(), "the write's process group got SIGTERM");
    assert!(started.elapsed() < Duration::from_millis(1500), "{:?}", started.elapsed());
}

/// One that ignores SIGTERM is killed anyway, after the grace.
#[cfg(unix)]
#[tokio::test]
async fn a_write_that_ignores_sigterm_is_killed_after_the_grace() {
    let r = TestRepo::new();
    let marker = r.root().join("survived");
    let alias = format!("alias.stubborn=!trap '' TERM; sleep 4; touch {}", crate::platform::fs::to_git_path(&marker));
    let token = CancellationToken::new();
    let t2 = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        t2.cancel();
    });
    let started = Instant::now();
    let err = cli()
        .run(GitInvocation::write(&WriteToken::for_tests(), r.path(), ["-c", alias.as_str(), "stubborn"]).cancel(token))
        .await
        .unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Cancelled);
    let took = started.elapsed();
    assert!(took >= WRITE_TERM_GRACE && took < Duration::from_millis(3800), "{took:?}");
    tokio::time::sleep(Duration::from_millis(4200)).await;
    assert!(!marker.exists(), "SIGKILL ended the group");
}

/// A write whose future is dropped mid-run (an app quit, an aborted task) still stops its
/// whole group: SIGTERM first (git removes its locks), then SIGKILL after the grace.
#[cfg(unix)]
#[tokio::test]
async fn a_dropped_write_gets_sigterm_then_sigkill() {
    let r = TestRepo::new();
    let termed = r.root().join("got-term");
    let survived = r.root().join("survived");
    let polite = format!(
        "alias.slow=!trap 'touch {}; exit 143' TERM; sleep 5 & wait",
        crate::platform::fs::to_git_path(&termed)
    );
    let stubborn =
        format!("alias.stubborn=!trap '' TERM; sleep 4; touch {}", crate::platform::fs::to_git_path(&survived));
    let cli = cli();
    let a = cli.run(GitInvocation::write(&WriteToken::for_tests(), r.path(), ["-c", polite.as_str(), "slow"]));
    let b = cli.run(GitInvocation::write(&WriteToken::for_tests(), r.path(), ["-c", stubborn.as_str(), "stubborn"]));
    assert!(
        tokio::time::timeout(Duration::from_millis(300), async { tokio::join!(a, b) }).await.is_err(),
        "both still running"
    );
    let deadline = Instant::now() + Duration::from_secs(1);
    while !termed.exists() {
        assert!(Instant::now() < deadline, "the dropped write's group never got SIGTERM");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(4500)).await;
    assert!(!survived.exists(), "SIGKILL ended the TERM-ignoring group after the grace");
}

/// No editor in any write: `sequence.editor` / `core.editor` from the user's config (here an
/// inherited GIT_SEQUENCE_EDITOR and a repo config) can't open one.
#[tokio::test]
async fn a_write_never_opens_a_sequence_editor() {
    let r = TestRepo::new();
    let alias = "alias.seq=!printf '%s|%s' \"$GIT_SEQUENCE_EDITOR\" \"$GIT_EDITOR\"";
    let vim = GitCli::new(Arc::new(CommandLog::new(10)))
        .with_env([isolated_git_env(), vec![("GIT_SEQUENCE_EDITOR".into(), "vim".into())]].concat());
    let out = vim.run(GitInvocation::write(&WriteToken::for_tests(), r.path(), ["-c", alias, "seq"])).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "true|true");
    let out = cli()
        .run(GitInvocation::write(
            &WriteToken::for_tests(),
            r.path(),
            ["-c", "sequence.editor=vim", "config", "sequence.editor"],
        ))
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "vim",
        "a later -c still shows; the earlier pair is the default"
    );
    let out = cli()
        .run(GitInvocation::write(&WriteToken::for_tests(), r.path(), ["config", "--get-all", "sequence.editor"]))
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "true");
}

/// An IndexLocked failure carries the lock and its mtime, for Remove stale lock.
#[tokio::test]
async fn an_index_lock_failure_names_the_lock_and_its_mtime() {
    let r = TestRepo::new();
    r.commit("c");
    let lock = r.path().join(".git/index.lock");
    std::fs::write(&lock, "").unwrap();
    // A pinned mtime (a fixed past instant, whole milliseconds) rather than whatever the clock
    // gave the file: the expectation no longer depends on timing or filesystem timestamp granularity.
    let pinned = std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_700_000_000_123);
    std::fs::File::options().write(true).open(&lock).unwrap().set_modified(pinned).unwrap();
    // A write that must change the index. `update-index --refresh` needed the lock only when
    // it had something to refresh: the commit's file "racily clean" (written in the same
    // filesystem tick as the index). A slower run let a tick pass, and it then succeeded
    // without the lock (about 3 runs in 1000).
    r.write("new.txt", "new\n");
    let err =
        cli().run(GitInvocation::write(&WriteToken::for_tests(), r.path(), ["add", "new.txt"])).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::IndexLocked);
    let mtime = 1_700_000_000_123_i64;
    match err.detail {
        Some(crate::error::ErrorDetail::IndexLock { path, mtime_ms, ino, dev }) => {
            assert_eq!(FileId { dev, ino }, FileId::of_path(&lock).unwrap());
            assert_eq!(
                crate::platform::fs::canonicalize(std::path::Path::new(&*path)).unwrap(),
                crate::platform::fs::canonicalize(&lock).unwrap()
            );
            assert_eq!(mtime_ms, mtime);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn an_ok_exit_code_counts_as_success() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("x"), "x\n").unwrap();
    let args = ["diff", "--no-index", "--", "/dev/null", "x"];
    assert!(cli().run(GitInvocation::new(dir.path(), args)).await.is_err(), "exit 1 is a failure by default");
    let out = cli().run(GitInvocation::new(dir.path(), args).ok_exit(1)).await.unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("+x"));
}

#[tokio::test]
async fn the_log_marks_an_expected_exit_as_ok() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("x"), "x\n").unwrap();
    let cli = cli();
    let args = ["diff", "--no-index", "--", "/dev/null", "x"];
    cli.run(GitInvocation::new(dir.path(), args).ok_exit(1)).await.unwrap();
    let _ = cli.run(GitInvocation::new(dir.path(), args)).await;
    let _ = cli.run(GitInvocation::new(dir.path(), ["no-such-subcommand"])).await;
    let log = cli.log().entries();
    assert_eq!((log[0].exit_code, log[0].ok), (Some(1), true));
    assert_eq!((log[1].exit_code, log[1].ok), (Some(1), false));
    assert!(!log[2].ok);
}

#[cfg(unix)]
thread_local! {
    static FORKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The forks this thread has made so far (`pthread_atfork` runs `prepare` in the forking
/// thread; `posix_spawn` runs no atfork handler). A `#[tokio::test]` spawns on its own thread.
#[cfg(unix)]
fn forks_here() -> usize {
    extern "C" fn prepare() {
        FORKS.with(|n| n.set(n.get() + 1));
    }
    static REGISTER: std::sync::Once = std::sync::Once::new();
    // SAFETY: registers a handler that only bumps a thread-local counter.
    REGISTER.call_once(|| assert_eq!(unsafe { libc::pthread_atfork(Some(prepare), None, None) }, 0));
    FORKS.with(|n| n.get())
}

/// The app's git runs with the login shell's environment, `PATH` included, which made std
/// fork to search it; in the CEF runtime a forked child can hang before `exec` for good
/// (`platform::process`). Git starts with `posix_spawn`: found here, by its full path. A
/// detached command too, when the app has no terminal (CI, the Dock).
#[cfg(unix)]
#[tokio::test]
async fn git_starts_without_fork_under_the_login_shell_env() {
    let r = TestRepo::new();
    let shell =
        vec![("PATH".into(), std::env::var_os("PATH").unwrap()), ("HOME".into(), r.root().as_os_str().to_owned())];
    let cli = GitCli::new(Arc::new(CommandLog::new(10)))
        .with_shell_env(crate::shellenv::ShellEnv::fixed(shell))
        .with_env(isolated_git_env());
    let before = forks_here();
    let out = cli.run(GitInvocation::new(r.path(), ["status", "--porcelain"])).await.unwrap();
    assert!(out.stdout.is_empty());
    assert_eq!(forks_here(), before, "a read forked");
    if !crate::platform::process::detaches_by_setsid() {
        cli.run(GitInvocation::new(r.path(), ["rev-parse", "--git-dir"]).detach_terminal()).await.unwrap();
        assert_eq!(forks_here(), before, "a detached command forked");
    }
}

/// The program is found in the `PATH` the child gets, the hook's last of all.
#[cfg(unix)]
#[tokio::test]
async fn git_is_found_in_the_path_the_hook_leaves() {
    let r = TestRepo::new();
    let bin = r.root().join("fake-bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("git"), "#!/bin/sh\necho \"fake $*\"\n").unwrap();
    crate::platform::fs::set_mode(bin.join("git"), 0o755).unwrap();
    let path = bin.clone();
    let cli = cli().with_command_hook(Arc::new(move |cmd: &mut std::process::Command| {
        cmd.env("PATH", &path);
    }));
    let before = forks_here();
    let out = cli.run(GitInvocation::new(r.path(), ["status"])).await.unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout).starts_with("fake --no-pager"),
        "{:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(forks_here(), before);
}

/// Where git was found is kept per `PATH`: a command whose `PATH` differs searches it again,
/// and one whose program is gone from there searches again after the failed start.
#[cfg(unix)]
#[tokio::test]
async fn git_found_once_per_path() {
    let r = TestRepo::new();
    let bin = r.root().join("fake-bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("git"), "#!/bin/sh\necho \"fake $*\"\n").unwrap();
    crate::platform::fs::set_mode(bin.join("git"), 0o755).unwrap();
    let real = std::env::var_os("PATH").unwrap();
    let fake = std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(&real))).unwrap();
    let shell = |path: &std::ffi::OsStr| {
        cli().with_shell_env(crate::shellenv::ShellEnv::fixed(vec![
            ("PATH".into(), path.to_owned()),
            ("HOME".into(), r.root().as_os_str().to_owned()),
        ]))
    };
    let (real_cli, fake_cli) = (shell(&real), shell(&fake));
    let fake_cli = GitCli { found: real_cli.found.clone(), ..fake_cli };
    let is_fake = |out: &GitOutput| String::from_utf8_lossy(&out.stdout).starts_with("fake ");
    let run = async |cli: &GitCli| cli.run(GitInvocation::new(r.path(), ["rev-parse", "--git-dir"])).await;
    assert!(!is_fake(&run(&real_cli).await.unwrap()));
    assert!(is_fake(&run(&fake_cli).await.unwrap()), "another PATH is searched again");
    assert!(!is_fake(&run(&real_cli).await.unwrap()));
    assert!(is_fake(&run(&fake_cli).await.unwrap()));
    std::fs::remove_file(bin.join("git")).unwrap();
    assert!(run(&fake_cli).await.is_err(), "started from where it was found");
    assert!(!is_fake(&run(&fake_cli).await.unwrap()), "then searched again");
}

/// Windows: a command starts git itself, not its launcher, with what git starts as the launcher would have it
/// (`git::launcher`); one that won't start that way starts with the launcher, and so do the next.
#[cfg(windows)]
#[tokio::test]
async fn git_starts_without_its_launcher() {
    // The tests' own PATH starts with git itself (`testing::isolate_this_process`).
    let path = std::env::var_os("PATH").unwrap();
    let dirs: Vec<_> = std::env::split_paths(&path).filter(|d| !d.ends_with("mingw64/bin")).collect();
    let mut env = isolated_git_env();
    env.push(("PATH".into(), std::env::join_paths(dirs).unwrap()));
    let cli = GitCli::new(Arc::new(CommandLog::new(10))).with_env(env);
    let r = TestRepo::new();
    let inv = || GitInvocation::new(r.path(), ["-c", "alias.seen=!command -v sh; echo $MSYSTEM", "seen"]);
    let program = |cli: &GitCli| cli.command(Path::new("git"), true, &inv(), None, false).get_program().to_owned();
    if program(&cli) == "git" {
        eprintln!("skipping: this machine's git isn't Git for Windows's launcher");
        return;
    }
    assert!(Path::new(&program(&cli)).is_absolute());
    let out = String::from_utf8(cli.run(inv()).await.unwrap().stdout).unwrap();
    assert!(out.starts_with("/usr/bin/sh") || out.contains("/usr/bin/sh"), "Git's own sh: {out}");
    assert!(out.contains("MINGW") || out.contains("CLANG"), "{out}");

    let missing = || std::io::Error::from(std::io::ErrorKind::NotFound);
    assert!(cli.start(true, || Err::<(), _>(missing())).is_err());
    assert_ne!(program(&cli), "git", "the launcher failed too: it isn't git's program");
    let start = || if cli.launcher_only.load(Ordering::Relaxed) { Ok(()) } else { Err(missing()) };
    assert!(cli.start(true, start).is_ok());
    assert_eq!(program(&cli), "git");
    assert!(cli.run(inv()).await.is_ok());
}

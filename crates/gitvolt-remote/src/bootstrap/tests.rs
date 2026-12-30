use super::*;

fn args(c: &Command) -> Vec<String> {
    let c = c.as_std();
    std::iter::once(c.get_program()).chain(c.get_args()).map(|a| a.to_string_lossy().into_owned()).collect()
}

#[test]
fn ssh_targets_parse_as_the_form_takes_them() {
    let ssh = |t: &str| match Transport::ssh(t) {
        Ok(Transport::Ssh { destination, port, .. }) => Ok((destination, port)),
        Ok(other) => panic!("{other:?}"),
        Err(e) => Err(e.to_string()),
    };
    assert_eq!(ssh("devbox"), Ok(("devbox".into(), None)));
    assert_eq!(ssh(" ada@build.example "), Ok(("ada@build.example".into(), None)));
    assert_eq!(ssh("ada@build.example:2222"), Ok(("ada@build.example".into(), Some(2222))));
    assert_eq!(ssh("[fd00::7]:2200"), Ok(("fd00::7".into(), Some(2200))));
    assert_eq!(ssh("ada@[fd00::7]"), Ok(("ada@fd00::7".into(), None)));
    assert_eq!(ssh("fd00::7"), Ok(("fd00::7".into(), None)), "a bare IPv6 address has no port");
    assert_eq!(
        ssh("ada.lovelace+work@build-01.example_test"),
        Ok(("ada.lovelace+work@build-01.example_test".into(), None))
    );
    for bad in ["", "-oProxyCommand=x", "ada@-oProxyCommand=x", "@host", "host:0", "host:99999", "a b", "[fd00::7"] {
        assert!(ssh(bad).is_err(), "{bad:?}");
    }
    // What a shell, or ssh's own `%` tokens in a user's ProxyCommand, would read (CVE-2023-51385).
    for bad in
        ["host$(id)", "host;id", "ho`id`st", "host%h", "$(id)@host", "ada|x@host", "host&", "[fd00::7%eth0]", "h\\x"]
    {
        assert!(ssh(bad).is_err(), "{bad:?}");
    }
}

/// A connection's key tells machines apart by transport, user, host and port; the label is only for showing.
#[test]
fn a_connection_key_tells_transports_users_and_ports_apart() {
    let key = |t: Result<Transport, BootError>| t.unwrap().key();
    assert_eq!(key(Transport::ssh("web")), "ssh://web");
    assert_eq!(key(Transport::ssh("ada@web:2222")), "ssh://ada@web:2222");
    assert_eq!(key(Transport::docker("web", None)), "docker://web");
    assert_eq!(key(Transport::podman("web", Some("ada"))), "podman://ada@web");
    assert_ne!(key(Transport::ssh("ada@box")), key(Transport::docker("box", Some("ada"))));
    assert_ne!(key(Transport::ssh("web")), key(Transport::ssh("web:2222")));
}

#[test]
fn the_commands_run_the_script_through_ssh_docker_and_podman() {
    let mut t = Transport::ssh("ada@build.example:2222").unwrap();
    if let Transport::Ssh { options, .. } = &mut t {
        options.extend(["-o".to_string(), "ControlMaster=auto".to_string()]);
    }
    assert_eq!(t.label(), "ada@build.example:2222");
    assert_eq!(
        args(&t.command("echo hi")),
        [
            "ssh",
            "-T",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=4",
            "-o",
            "ControlMaster=auto",
            "-p",
            "2222",
            "-o",
            "StrictHostKeyChecking=yes",
            "--",
            "ada@build.example",
            &login_line("echo hi")
        ]
    );
    assert!(login_line("echo hi").contains("; sh -c 'echo hi' sh '"), "the login shell runs sh");
    let d = Transport::docker("dev-env", Some("1000")).unwrap();
    assert_eq!(args(&d.command("echo hi")), ["docker", "exec", "-i", "-u", "1000", "dev-env", "sh", "-c", "echo hi"]);
    let p = Transport::podman("3f2a9c", None).unwrap();
    assert_eq!(args(&p.command("echo hi")), ["podman", "exec", "-i", "3f2a9c", "sh", "-c", "echo hi"]);
    assert!(Transport::docker("--privileged", None).is_err());
    assert!(Transport::docker("dev", Some("-u0")).is_err());
    assert!(Transport::podman("dev env", None).is_err());
}

/// From the app, which has no console, ssh.exe or docker.exe would each get a console window of its own, open for as
/// long as the connection: the command starts them without one. PowerShell says whether it has a console; the script
/// `sh -c` would run comes after its `#`.
#[cfg(windows)]
#[tokio::test]
async fn the_commands_start_without_a_console_window() {
    const HAS_CONSOLE: &str = "Add-Type -Namespace GitVoltTest -Name Console -MemberDefinition \
        '[DllImport(\"kernel32.dll\")] public static extern System.IntPtr GetConsoleWindow();'; \
        [GitVoltTest.Console]::GetConsoleWindow() -ne [System.IntPtr]::Zero #";
    let args = ["-NoProfile", "-NonInteractive", "-Command", HAS_CONSOLE].map(String::from).to_vec();
    let t = Transport::Command { program: "powershell".into(), args: args.clone() };
    let said = |out: std::process::Output| String::from_utf8_lossy(&out.stdout).trim().to_string();
    let with = t.command("echo hi").stdin(Stdio::null()).output().await.unwrap();
    assert_eq!(said(with), "False", "started without a console");
    let plain = Command::new("powershell").args(&args).stdin(Stdio::null()).output().await.unwrap();
    assert_eq!(said(plain), "True", "a console program started as it is gets one");
}

const KEY: &str = "0123456789abcdef";

#[test]
fn the_script_is_one_line_any_login_shell_passes_on() {
    let s = script(Some("2.1.0"), &[(AgentTarget::LinuxX86_64, KEY.into())], &BootOptions::default()).unwrap();
    assert!(s.starts_with(&format!("V=\"2.1.0\"; KX=\"{KEY}\"; KA=\"\"; W=\"tmp\"; KEEP=1; SID=\"\"; set -f;")), "{s}");
    let s = script_for(None, &[], &BootOptions::default(), Some("ab12cd")).unwrap();
    assert!(s.contains("SID=\"ab12cd\";"), "{s}");
    assert!(matches!(script_for(None, &[], &BootOptions::default(), Some("ab\"; id")), Err(BootError::Invalid { .. })));
    // `\r` too: a Windows checkout's CRLF (core.autocrlf) never reaches the remote's sh.
    for c in ['\n', '\r', '\'', '\\', '!', '#'] {
        assert!(!s.contains(c), "{c:?} in the script");
    }
    let named = BootOptions { folder: AgentFolder::Named("/srv/agents/ada/".into()), keep: false };
    let s = script(None, &[], &named).unwrap();
    assert!(s.starts_with("V=\"\"; KX=\"\"; KA=\"\"; W=\"/srv/agents/ada\"; KEEP=0;"), "{s}");

    let refused = |v: Option<&str>, keys: &[(AgentTarget, String)], folder: &str| {
        let o = BootOptions { folder: AgentFolder::Named(folder.into()), keep: true };
        assert!(matches!(script(v, keys, &o), Err(BootError::Invalid { .. })), "{v:?} {keys:?} {folder:?}");
    };
    refused(Some("2.1.0\"; rm -rf ~"), &[], "/srv");
    refused(None, &[(AgentTarget::LinuxX86_64, "xyz".into())], "/srv");
    refused(None, &[], "relative/path");
    refused(None, &[], "/srv/$HOME");
    refused(None, &[], "/srv/\"quoted\"");
    refused(None, &[], "/");
}

/// What a Windows machine is sent: the app's values, none of which PowerShell could read as more than a string, and no
/// comments. Its folder is a Windows path, which a Linux one's script refuses, and the other way round.
#[test]
fn the_windows_script_takes_only_plain_values() {
    let keys = [(AgentTarget::WindowsX86_64, KEY.to_string()), (AgentTarget::LinuxX86_64, "ff".into())];
    let named = |f: &str| BootOptions { folder: AgentFolder::Named(f.into()), keep: false };
    let s = windows_script(Some("0.2.0"), &keys, &named(r"C:\Users\Zoë\my agents\"), Some("ab12")).unwrap();
    let folder = r"C:\Users\Zoë\my agents";
    let values =
        format!("$Version='0.2.0'\n$KeyX='{KEY}'\n$KeyA=''\n$Where='{folder}'\n$Keep=$false\n$Session='ab12'\n");
    assert!(s.starts_with(&values), "{s}");
    assert!(!s.lines().any(|l| l.starts_with('#')) && !s.contains('\r'));
    let s = windows_script(None, &[], &BootOptions::default(), None).unwrap();
    assert!(s.starts_with("$Version=''\n$KeyX=''\n$KeyA=''\n$Where='tmp'\n$Keep=$true\n$Session=''\n"), "{s}");

    let quotes = ["C:\\a'; calc; '", "C:\\a\u{2019}; calc", "C:\\$env:TEMP", "C:\\a\"b", "C:\\a`b", "C:\\a\nb"];
    let paths = [
        "C:\\a:b",
        "C:agents",
        "C:\\",
        "C:\\a\\..\\b",
        "C:\\a\\. \\b",
        "\\\\server\\share\\agents",
        "agents",
        "/srv/agents",
    ];
    for bad in quotes.into_iter().chain(paths) {
        let e = windows_script(None, &[], &named(bad), None);
        assert!(matches!(e, Err(BootError::Invalid { .. })), "{bad:?}: {e:?}");
    }
    let o = BootOptions::default();
    assert!(windows_script(Some("0.2'"), &[], &o, None).is_err());
    assert!(windows_script(None, &[(AgentTarget::WindowsX86_64, "x'".into())], &o, None).is_err());
    assert!(windows_script(None, &[], &o, Some("ab'")).is_err());

    let linux = script(None, &[], &named("C:\\agents")).unwrap();
    assert!(linux.starts_with("V=\"\"; KX=\"\"; KA=\"\"; W=\"\"; KEEP=0;"), "{linux}");
}

/// Windows is offered, and its script made, only when the app's agent has a build for it: the pinned 0.1.0 has none. A
/// folder of the other system is that machine's to refuse, not the start's.
#[test]
fn windows_is_offered_only_with_an_agent_for_it() {
    let agent = |target| LocalAgent {
        file: AgentFile { target, format: AgentFormat::Raw, path: "agent".into(), size: 1, sha256: "ab".repeat(32) },
    };
    let ssh = Transport::ssh("devbox").unwrap();
    let linux = agent(AgentTarget::LinuxX86_64);
    assert!(!has_windows(&linux));
    assert!(command(&ssh, &BootOptions::default(), &linux).unwrap().windows.is_none());

    let windows = agent(AgentTarget::WindowsX86_64);
    assert!(has_windows(&windows));
    let made = |folder: &str| {
        let o = BootOptions { folder: AgentFolder::Named(folder.into()), keep: true };
        command(&ssh, &o, &windows).unwrap().windows.unwrap()
    };
    assert!(made("C:\\agents").unwrap().contains(&format!("$KeyX='{}'", "ab".repeat(8))));
    assert!(matches!(made("/srv/agents"), Err(BootError::Invalid { .. })));
}

/// The ssh command's line goes through sh, cmd and PowerShell alike: the loader has nothing any of them quotes with or
/// expands, and with the longest values it fits cmd's 8,191 characters.
#[test]
fn the_login_line_suits_every_shell_and_cmds_limit() {
    for c in ['\'', '"', '%', '\\', '!', '\n'] {
        assert!(!LOADER.contains(c), "{c:?} in the loader");
    }
    let keys = [(AgentTarget::LinuxX86_64, KEY.to_string()), (AgentTarget::LinuxAarch64, KEY.to_string())];
    let o = BootOptions { folder: AgentFolder::Named(format!("/{}", "a".repeat(255))), keep: true };
    let line = login_line(&script_for(Some("10.20.30-rc.1"), &keys, &o, Some(&"a".repeat(32))).unwrap());
    assert!(line.len() < 7500, "{}", line.len());
    assert!(!line.contains('\n') && !line.contains('%'));
    assert!(WINDOWS_SCRIPT.is_ascii());
}

#[test]
fn a_programs_header_says_the_system_and_architecture() {
    let mut elf = vec![0u8; 64];
    elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
    let with = |head: &[u8], at: usize, machine: u16| {
        let mut head = head.to_vec();
        head[at..at + 2].copy_from_slice(&machine.to_le_bytes());
        program_target(&head)
    };
    assert_eq!(with(&elf, 18, 62), Some(AgentTarget::LinuxX86_64));
    assert_eq!(with(&elf, 18, 183), Some(AgentTarget::LinuxAarch64));
    assert_eq!(with(&elf, 18, 40), None, "32-bit ARM");
    elf[4] = 1;
    assert_eq!(with(&elf, 18, 62), None, "32-bit");

    let mut pe = vec![0u8; 256];
    pe[..2].copy_from_slice(b"MZ");
    pe[60] = 128;
    pe[128..132].copy_from_slice(b"PE\0\0");
    assert_eq!(with(&pe, 132, 0x8664), Some(AgentTarget::WindowsX86_64));
    assert_eq!(with(&pe, 132, 0xAA64), Some(AgentTarget::WindowsAarch64));
    assert_eq!(with(&pe, 132, 0x14C), None, "32-bit");
    pe[60] = 255;
    assert_eq!(program_target(&pe), None, "the header is past the file's end");
    assert_eq!(program_target(b"MZ"), None);
    assert_eq!(program_target(b"#!/bin/sh"), None);
}

#[test]
fn the_failures_are_typed_and_worded() {
    assert_eq!(
        BootError::from_fail("noexec /tmp/gitvolt-1000"),
        BootError::NoExec { folder: "/tmp/gitvolt-1000".into() }
    );
    let armv7 = BootError::Unsupported { uname: "Linux armv7l".into(), windows: false };
    assert_eq!(BootError::from_fail("platform Linux armv7l"), armv7);
    assert_eq!(BootError::from_fail("tool head"), BootError::MissingTool { tool: "head".into() });
    let acl = BootError::from_fail("acl /tmp/gitvolt-1000");
    assert_eq!(acl, BootError::HasAcl { folder: "/tmp/gitvolt-1000".into() });
    assert!(acl.to_string().contains("has an ACL"), "{acl}");
    assert!(matches!(BootError::from_fail("something new"), BootError::Failed { .. }));
    let e = |windows| BootError::Unsupported { uname: "Linux riscv64".into(), windows }.to_string();
    assert_eq!(e(false), "GitVolt's agent runs on 64-bit Linux (x86_64 or arm64); this machine is Linux riscv64");
    assert!(e(true).starts_with("GitVolt's agent runs on 64-bit Linux and Windows (x86_64 or arm64);"), "{}", e(true));
    let blocked = BootError::from_fail(r"blocked C:\Users\Ada E\agents|This program is blocked by group policy.");
    let (folder, message) = (r"C:\Users\Ada E\agents".into(), "This program is blocked by group policy.".into());
    assert_eq!(blocked, BootError::Blocked { folder, message });
    assert_eq!(BootError::from_fail("language"), BootError::PowerShellLimited);
    let dotnet = BootError::from_fail("dotnet _handle");
    assert_eq!(dotnet, BootError::PowerShellDotnet { missing: "_handle".into() });
    assert!(dotnet.to_string().contains("(its .NET has no _handle)"), "{dotnet}");
    assert_eq!(BootError::from_fail(r"parent D:\shared"), BootError::OpenParent { folder: r"D:\shared".into() });
    let e = GbError::from(BootError::Ssh { message: "ada@build.example: Permission denied (publickey).".into() });
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::Network, "ada@build.example: Permission denied (publickey).")
    );
    let e = GbError::from(BootError::HostKey { message: "Host key verification failed.".into() });
    assert!(e.message.contains("Connect once with ssh in a terminal"), "{}", e.message);
    assert_eq!(e.stderr.as_deref(), Some("Host key verification failed."), "ssh's own words, for the details");
    let e = GbError::from(BootError::NoSpace { folder: "/tmp/gitvolt-1000".into() });
    assert_eq!(e.message, "Not enough space in /tmp/gitvolt-1000 (needs about 17 MB)");
}

/// A Windows machine whose shell couldn't start PowerShell is told from a Unix host's failures and ssh's.
#[test]
fn a_windows_host_is_told_from_other_failures() {
    let cmd = "'true' is not recognized as an internal or external command,\noperable program or batch file.";
    assert!(windows_host(Some(255), cmd));
    assert!(windows_host(Some(255), "Der Befehl \"true\" ist entweder falsch geschrieben oder"));
    assert!(windows_host(
        Some(1),
        "true: The term 'true' is not recognized as a name of a cmdlet, function, script file"
    ));
    assert!(!windows_host(Some(127), "exec: \"sh\": executable file not found in $PATH"));
    assert!(!windows_host(Some(255), "ada@build.example: Permission denied (publickey)."));
    assert!(!windows_host(Some(1), "This account is currently not available."));

    let unsupported = "Windows machines aren't supported as remotes yet: the remote must be Linux";
    assert_eq!(BootError::Windows.to_string(), unsupported);
    let e = GbError::from(BootError::NoPowerShell { said: cmd.into() });
    assert_eq!((e.kind, e.stderr.as_deref()), (GbErrorKind::InvalidInput, Some(cmd)));
}

/// Windows PowerShell given `loader`, as ssh's line starts it there, then `script`: its first line that isn't
/// `GITVOLT-BOOT WINDOWS`.
#[cfg(windows)]
async fn first_answer(loader: &str, script: &str) -> String {
    let mut words = POWERSHELL.split(' ');
    let mut c = Command::new(words.next().unwrap());
    c.args(words).arg(loader).stdin(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true);
    let mut child = c.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(format!("{}\n{script}", script.len()).as_bytes()).await.unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let answer = async {
        loop {
            match lines.next_line().await.unwrap() {
                Some(l) if l.trim_end() == "GITVOLT-BOOT WINDOWS" => continue,
                l => return l.unwrap_or_default().trim_end().to_string(),
            }
        }
    };
    let answer = tokio::time::timeout(Duration::from_secs(60), answer).await.expect("an answer");
    // Before its input ends, which it cleans up for: a folder it made without an agent goes.
    child.kill().await.unwrap();
    drop(stdin);
    answer
}

/// A .NET without the private parts the bootstrap reaches into says which, rather than failing in PowerShell's words.
#[cfg(windows)]
#[tokio::test]
async fn a_powershell_without_the_parts_it_needs_says_so() {
    let t = tempfile::tempdir().unwrap();
    let folder = AgentFolder::Named(private(t.path()).join("agents").to_str().unwrap().into());
    let keys = AgentTarget::WINDOWS.map(|a| (a, KEY.to_string()));
    let script = windows_script(None, &keys, &BootOptions { folder, keep: true }, None).unwrap();
    assert!(first_answer(LOADER, &script).await.starts_with("GITVOLT-BOOT NEED windows-"));
    let loader = LOADER.replace("_handle", "_gone");
    assert_eq!(first_answer(&loader, &script).await, "GITVOLT-BOOT FAIL dotnet _gone");
    let script = script.replace("'SafeCreateFile'", "'NoSuchFile'");
    assert_eq!(first_answer(LOADER, &script).await, "GITVOLT-BOOT FAIL dotnet SafeCreateFile");
}

/// `dir`, only this user, the system and the administrators let in: the temp folder may let others, and hands that down.
#[cfg(windows)]
fn private(dir: &Path) -> &Path {
    let whoami = std::process::Command::new("whoami").output().unwrap();
    let user = format!("{}:(OI)(CI)F", String::from_utf8_lossy(&whoami.stdout).trim());
    let mut icacls = std::process::Command::new("icacls");
    icacls.arg(dir).args(["/inheritance:r", "/grant:r", &user, "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F"]);
    assert!(icacls.output().unwrap().status.success());
    dir
}

/// What an account that may delete in the folder's parent would do: right after the check, the folder moved away and a
/// junction to one of its own put in its place. It can't be moved, and nothing goes into the other.
#[cfg(windows)]
#[tokio::test]
async fn a_folder_isnt_swapped_once_it_was_checked() {
    let t = tempfile::tempdir().unwrap();
    let agents = private(t.path()).join("agents");
    let theirs = t.path().join("theirs");
    std::fs::create_dir(&theirs).unwrap();
    let folder = AgentFolder::Named(agents.to_str().unwrap().into());
    let keys = AgentTarget::WINDOWS.map(|a| (a, KEY.to_string()));
    let script = windows_script(None, &keys, &BootOptions { folder, keep: true }, None).unwrap();
    let swap = format!(
        "try {{ [IO.Directory]::Move($b, \"$b-moved\"); $null = cmd /c mklink /J $b '{}' }} catch {{ }}\n$name = 'dev'\n",
        theirs.display()
    );
    assert_eq!(script.matches("$name = 'dev'\n").count(), 1);
    let said = first_answer(LOADER, &script.replace("$name = 'dev'\n", &swap)).await;
    assert_eq!(std::fs::read_dir(&theirs).unwrap().count(), 0, "{said}");
    assert!(said.starts_with("GITVOLT-BOOT NEED windows-") && !t.path().join("agents-moved").exists(), "{said}");
    assert!(agents.join(format!("agent-dev-{KEY}")).is_dir());
}

/// The bootstrap run by a local shell, with a fake agent: a script that answers `--version`, then
/// says how it was started.
#[cfg(unix)]
mod local {
    use super::*;
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    fn quiet() -> Progress {
        std::sync::Arc::new(|_| {})
    }

    /// Started, it takes the bootstrap's mark away as the agent does (its pid is the bootstrap's: `exec`).
    const FAKE_AGENT: &str = "#!/bin/sh\ncase \"$1\" in --version) echo \"gitvolt-agent 9.9.9\" ;; \
                              *) rm -f \"$(dirname \"$0\")/.boot-$$\"; echo \"FAKE-AGENT $*\" ;; esac\n";

    /// What the bootstrap adds when it held the folder's lock: the remote has flock, or not.
    fn lock_arg() -> &'static str {
        match std::process::Command::new("flock").arg("--version").output().is_ok() {
            true => " --boot-lock 9",
            false => "",
        }
    }

    /// A folder's entries, the lock file left out (it outlives a failed start: another agent may hold it).
    fn entries(dir: &Path) -> Vec<std::ffi::OsString> {
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name()).filter(|n| n != ".lock").collect()
    }

    /// Serves the fake agent in `format`, when the remote can unpack it.
    struct Fake {
        version: Option<String>,
        files: HashMap<AgentFormat, AgentFile>,
        format: AgentFormat,
        _dir: tempfile::TempDir,
    }

    impl Fake {
        fn new(format: AgentFormat) -> Option<Fake> {
            let dir = tempfile::tempdir().unwrap();
            let raw = dir.path().join("gitvolt-agent");
            std::fs::write(&raw, FAKE_AGENT).unwrap();
            let mut files = HashMap::new();
            for (f, tool) in
                [(AgentFormat::Raw, None), (AgentFormat::Gzip, Some("gzip")), (AgentFormat::Xz, Some("xz"))]
            {
                let path = match tool {
                    None => raw.clone(),
                    Some(tool) => {
                        let out = std::process::Command::new(tool).arg("-c").arg(&raw).output().ok()?;
                        let path = dir.path().join(format!("agent.{tool}"));
                        std::fs::write(&path, out.stdout).unwrap();
                        path
                    }
                };
                let file = AgentFile {
                    target: AgentTarget::LinuxX86_64,
                    format: f,
                    size: std::fs::metadata(&path).unwrap().len(),
                    sha256: sha256_file(&path).unwrap(),
                    path,
                };
                files.insert(f, file);
            }
            Some(Fake { version: Some("9.9.9".into()), files, format, _dir: dir })
        }
    }

    impl AgentSource for Fake {
        fn version(&self) -> Option<String> {
            self.version.clone()
        }
        fn key(&self, _: AgentTarget) -> Option<String> {
            Some(KEY.into())
        }
        fn file<'a>(
            &'a self,
            target: AgentTarget,
            formats: &'a [AgentFormat],
        ) -> BoxFuture<'a, Result<AgentFile, GbError>> {
            let file = AgentFile { target, ..self.files[&self.format].clone() };
            let offered = formats.contains(&self.format);
            Box::pin(async move { if offered { Ok(file) } else { Err(GbError::other("not offered")) } })
        }
    }

    /// The shells to run it under: the system's sh (dash on Debian and Ubuntu), bash, busybox's ash.
    fn shells() -> Vec<Vec<&'static str>> {
        let has = |p: &str| std::process::Command::new(p).arg("--help").output().is_ok();
        let mut out = vec![vec!["sh"]];
        if has("bash") {
            out.push(vec!["bash"]);
        }
        if has("busybox") {
            out.push(vec!["busybox", "sh"]);
        }
        out
    }

    struct Remote {
        home: tempfile::TempDir,
        /// A fake `uname` comes first on PATH when set.
        uname: Option<(String, String)>,
        bin: tempfile::TempDir,
    }

    impl Remote {
        fn new() -> Remote {
            Remote { home: tempfile::tempdir().unwrap(), uname: None, bin: tempfile::tempdir().unwrap() }
        }

        fn folder(&self) -> String {
            self.home.path().join("agents").to_str().unwrap().to_string()
        }

        fn options(&self, keep: bool) -> BootOptions {
            BootOptions { folder: AgentFolder::Named(self.folder()), keep }
        }

        fn command(&self, shell: &[&str], source: &dyn AgentSource, options: &BootOptions) -> Command {
            let keys = [(AgentTarget::LinuxX86_64, KEY.to_string()), (AgentTarget::LinuxAarch64, KEY.to_string())];
            self.command_with(shell, script(source.version().as_deref(), &keys, options).unwrap())
        }

        fn command_with(&self, shell: &[&str], s: String) -> Command {
            let mut c = Command::new(shell[0]);
            // A login script's greeting comes first, as some hosts' do.
            c.args(&shell[1..]).arg("-c").arg(format!("echo Welcome to a fictional host; {s}"));
            c.env("HOME", self.home.path());
            if let Some((os, m)) = &self.uname {
                let uname = self.bin.path().join("uname");
                std::fs::write(&uname, format!("#!/bin/sh\ncase \"$1\" in -s) echo {os} ;; -m) echo {m} ;; esac\n"))
                    .unwrap();
                std::fs::set_permissions(&uname, std::fs::Permissions::from_mode(0o755)).unwrap();
                c.env("PATH", format!("{}:{}", self.bin.path().display(), std::env::var("PATH").unwrap()));
            }
            c
        }

        /// Boots, and reads what the started fake agent said.
        async fn boot(&self, shell: &[&str], source: &dyn AgentSource, options: &BootOptions) -> (Booted, String) {
            let mut s =
                boot(self.command(shell, source, options), source, &quiet()).await.unwrap_or_else(|e| panic!("{e:?}"));
            let mut line = String::new();
            s.reader.read_line(&mut line).await.unwrap();
            s.child.wait().await.unwrap();
            (s.booted, line.trim_end().to_string())
        }

        async fn fail(&self, shell: &[&str], source: &dyn AgentSource, options: &BootOptions) -> BootError {
            match boot(self.command(shell, source, options), source, &quiet()).await {
                Ok(_) => panic!("it booted"),
                Err(e) => e,
            }
        }

        fn agent_dir(&self, version: &str) -> PathBuf {
            Path::new(&self.folder()).join(format!("agent-{version}-{KEY}"))
        }
    }

    fn mode(p: &Path) -> u32 {
        std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[tokio::test]
    async fn uploads_the_agent_in_each_format_then_reuses_it() {
        for shell in shells() {
            for format in [AgentFormat::Xz, AgentFormat::Gzip, AgentFormat::Raw] {
                let Some(source) = Fake::new(format) else { continue };
                let r = Remote::new();
                let (booted, said) = r.boot(&shell, &source, &r.options(true)).await;
                assert_eq!(booted.sent, Some((AgentTarget::LinuxX86_64, format)), "{shell:?}");
                assert_eq!(booted.offered.last(), Some(&AgentFormat::Raw), "{shell:?}: raw is always offered");
                assert_eq!(booted.noise, ["Welcome to a fictional host"], "{shell:?}");
                assert_eq!(said, format!("FAKE-AGENT --stdio --root {}{}", r.folder(), lock_arg()), "{shell:?}");
                assert_eq!(mode(Path::new(&r.folder())), 0o700, "{shell:?}");
                let dir = r.agent_dir("9.9.9");
                assert_eq!(mode(&dir.join("gitvolt-agent")), 0o700);
                assert_eq!(entries(&dir), ["gitvolt-agent"], "{shell:?} {format:?}: no temp file or mark left");

                let (again, _) = r.boot(&shell, &source, &r.options(false)).await;
                assert_eq!(again.sent, None, "{shell:?}: this version is there");
                let (_, said) = r.boot(&shell, &source, &r.options(false)).await;
                assert_eq!(said, format!("FAKE-AGENT --stdio --root {} --remove-on-exit{}", r.folder(), lock_arg()));
            }
        }
    }

    #[tokio::test]
    async fn another_version_in_the_same_folder_is_sent_again() {
        let mut source = Fake::new(AgentFormat::Raw).unwrap();
        let r = Remote::new();
        r.boot(&["sh"], &source, &r.options(true)).await;
        // The folder's name is the 9.9.9 build's, its binary says 9.9.9: a 9.9.8 is sent anew.
        source.version = Some("9.9.8".into());
        let e = r.fail(&["sh"], &source, &r.options(true)).await;
        assert_eq!(e, BootError::NoStart { output: "gitvolt-agent 9.9.9".into() }, "the fake still says 9.9.9");
        assert!(!r.agent_dir("9.9.8").exists(), "nothing left behind");
        source.version = None;
        let (booted, _) = r.boot(&["sh"], &source, &r.options(true)).await;
        assert_eq!(booted.sent, Some((AgentTarget::LinuxX86_64, AgentFormat::Raw)), "a local build has its own folder");
        assert!(r.agent_dir("dev").join("gitvolt-agent").is_file());
    }

    #[tokio::test]
    async fn the_runtime_folder_is_used_when_there_is_one() {
        let source = Fake::new(AgentFormat::Raw).unwrap();
        let r = Remote::new();
        let runtime = tempfile::tempdir().unwrap();
        let o = BootOptions { folder: AgentFolder::Runtime, keep: true };
        let mut c = r.command(&["sh"], &source, &o);
        c.env("XDG_RUNTIME_DIR", runtime.path());
        let mut s = boot(c, &source, &quiet()).await.unwrap();
        let mut said = String::new();
        s.reader.read_line(&mut said).await.unwrap();
        let lock = lock_arg();
        assert_eq!(said.trim_end(), format!("FAKE-AGENT --stdio --root {}/gitvolt{lock}", runtime.path().display()));
        let o = BootOptions { folder: AgentFolder::Cache, keep: true };
        let (_, said) = r.boot(&["sh"], &source, &o).await;
        assert_eq!(said, format!("FAKE-AGENT --stdio --root {}/.cache/gitvolt-agent{lock}", r.home.path().display()));
    }

    #[tokio::test]
    async fn another_platform_or_a_missing_build_is_refused() {
        let source = Fake::new(AgentFormat::Raw).unwrap();
        for (os, m, want) in [
            ("Linux", "armv7l", BootError::Unsupported { uname: "Linux armv7l".into(), windows: true }),
            ("Darwin", "arm64", BootError::Unsupported { uname: "Darwin arm64".into(), windows: true }),
        ] {
            let mut r = Remote::new();
            r.uname = Some((os.into(), m.into()));
            assert_eq!(r.fail(&["sh"], &source, &r.options(true)).await, want);
        }
        // arm64 is aarch64: the fake has a key for it, and sends what it has.
        let mut r = Remote::new();
        r.uname = Some(("Linux".into(), "arm64".into()));
        let (booted, _) = r.boot(&["sh"], &source, &r.options(true)).await;
        assert_eq!(booted.sent, Some((AgentTarget::LinuxAarch64, AgentFormat::Raw)));

        // No key for the remote's architecture: the source says why.
        let local = LocalAgent { file: source.files[&AgentFormat::Raw].clone() };
        let s = script(None, &[(AgentTarget::LinuxX86_64, KEY.into())], &r.options(true)).unwrap();
        match boot(r.command_with(&["sh"], s), &local, &quiet()).await.err().unwrap() {
            BootError::NoAgent { arch, message } => {
                assert_eq!(arch, "aarch64");
                assert!(message.contains("is GitVolt's agent for x86_64, and the remote is aarch64"), "{message}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_folder_that_isnt_private_is_refused_and_left_alone() {
        let source = Fake::new(AgentFormat::Raw).unwrap();
        let r = Remote::new();
        std::fs::create_dir(r.folder()).unwrap();
        std::fs::set_permissions(r.folder(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let e = r.fail(&["sh"], &source, &r.options(true)).await;
        assert_eq!(e, BootError::NotPrivate { folder: r.folder() });
        assert_eq!(mode(Path::new(&r.folder())), 0o755, "never repaired");

        let r = Remote::new();
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::set_permissions(elsewhere.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), r.folder()).unwrap();
        assert_eq!(r.fail(&["sh"], &source, &r.options(true)).await, BootError::NotPrivate { folder: r.folder() });
        assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0);

        let r = Remote::new();
        let o = BootOptions { folder: AgentFolder::Named(format!("{}/missing/agents", r.folder())), keep: true };
        assert!(matches!(r.fail(&["sh"], &source, &o).await, BootError::NoFolder { .. }));
    }

    #[tokio::test]
    async fn a_damaged_upload_is_refused_and_nothing_is_left() {
        let mut source = Fake::new(AgentFormat::Gzip).unwrap();
        let file = source.files.get_mut(&AgentFormat::Gzip).unwrap();
        file.sha256 = "0".repeat(64);
        let r = Remote::new();
        let e = r.fail(&["sh"], &source, &r.options(true)).await;
        assert_eq!(e, BootError::Upload { message: "it arrived damaged (SHA-256)".into() });
        let left = entries(&r.agent_dir("9.9.9"));
        assert!(left.is_empty(), "{left:?}");
    }

    /// A folder with an ACL (`ls` shows `drwx------+`) is refused, saying so: it may let others in whatever its mode.
    #[tokio::test]
    async fn a_folder_with_an_acl_is_refused_saying_so() {
        let source = Fake::new(AgentFormat::Raw).unwrap();
        let r = Remote::new();
        std::fs::create_dir(r.folder()).unwrap();
        std::fs::set_permissions(r.folder(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let ls = r.bin.path().join("ls");
        // The real one, the next in PATH, may mark the mode itself: a `.` with SELinux.
        let script = "#!/bin/sh\nPATH=${PATH#*:}\nls \"$@\" | sed 's/^drwx------[^ ]* /drwx------+ /'\n";
        std::fs::write(&ls, script).unwrap();
        std::fs::set_permissions(&ls, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut c = r.command(&["sh"], &source, &r.options(true));
        c.env("PATH", format!("{}:{}", r.bin.path().display(), std::env::var("PATH").unwrap()));
        assert_eq!(boot(c, &source, &quiet()).await.err().unwrap(), BootError::HasAcl { folder: r.folder() });
    }

    /// The connection's session goes to the agent, which stops an earlier agent of it.
    #[tokio::test]
    async fn the_session_goes_to_the_agent() {
        let source = Fake::new(AgentFormat::Raw).unwrap();
        let r = Remote::new();
        let keys = [(AgentTarget::LinuxX86_64, KEY.to_string())];
        let s = script_for(source.version().as_deref(), &keys, &r.options(true), Some("ab12")).unwrap();
        let mut b = boot(r.command_with(&["sh"], s), &source, &quiet()).await.unwrap();
        let mut said = String::new();
        b.reader.read_line(&mut said).await.unwrap();
        assert_eq!(said.trim_end(), format!("FAKE-AGENT --stdio --root {} --session ab12{}", r.folder(), lock_arg()));
    }

    #[tokio::test]
    async fn a_remote_that_ends_without_a_word_says_why() {
        let source = Fake::new(AgentFormat::Raw).unwrap();
        let mut c = Command::new("sh");
        c.args(["-c", "echo 'sh: 1: exec: sh: not found' >&2; exit 127"]);
        match boot(c, &source, &quiet()).await.err().unwrap() {
            BootError::NoShell { message } => assert_eq!(message, "sh: 1: exec: sh: not found"),
            other => panic!("{other:?}"),
        }
        let mut c = Command::new("sh");
        c.args(["-c", "echo 'GITVOLT-BOOT NEED x86_64 raw'; read -r line; exit 9"]);
        match boot(c, &source, &quiet()).await.err().unwrap() {
            BootError::Failed { message, .. } => assert!(message.contains("exit status 9"), "{message}"),
            other => panic!("{other:?}"),
        }
        let e = boot(Command::new("/nonexistent/ssh"), &source, &quiet()).await.err().unwrap();
        assert!(matches!(e, BootError::Spawn { .. }), "{e:?}");
    }

    /// Each step is told as the start reaches it: the upload only when the agent isn't there, the download only when
    /// the source hasn't it yet.
    #[tokio::test]
    async fn the_steps_are_told_as_they_come() {
        struct Uncached(Fake);
        impl AgentSource for Uncached {
            fn version(&self) -> Option<String> {
                self.0.version()
            }
            fn key(&self, target: AgentTarget) -> Option<String> {
                self.0.key(target)
            }
            fn cached(&self, _: AgentTarget, _: &[AgentFormat]) -> bool {
                false
            }
            fn file<'a>(
                &'a self,
                target: AgentTarget,
                formats: &'a [AgentFormat],
            ) -> BoxFuture<'a, Result<AgentFile, GbError>> {
                self.0.file(target, formats)
            }
        }
        let source = Uncached(Fake::new(AgentFormat::Raw).unwrap());
        let r = Remote::new();
        let steps = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let told: Progress = {
            let steps = steps.clone();
            std::sync::Arc::new(move |s| steps.lock().unwrap().push(s))
        };
        let size = source.0.files[&AgentFormat::Raw].size;
        boot(r.command(&["sh"], &source, &r.options(true)), &source, &told).await.unwrap();
        assert_eq!(
            std::mem::take(&mut *steps.lock().unwrap()),
            [
                BootStep::Connecting,
                BootStep::Downloading { target: AgentTarget::LinuxX86_64 },
                BootStep::Uploading { target: AgentTarget::LinuxX86_64, size },
                BootStep::Starting
            ]
        );
        boot(r.command(&["sh"], &source, &r.options(true)), &source, &told).await.unwrap();
        assert_eq!(*steps.lock().unwrap(), [BootStep::Connecting, BootStep::Starting], "already there");
    }

    /// ssh refusing a host's key (unknown, as `StrictHostKeyChecking=yes` makes it, or changed) is its own failure.
    #[tokio::test]
    async fn a_host_key_ssh_refuses_says_to_connect_in_a_terminal() {
        let source = Fake::new(AgentFormat::Raw).unwrap();
        let bin = tempfile::tempdir().unwrap();
        let ssh = bin.path().join("ssh");
        std::fs::write(
            &ssh,
            "#!/bin/sh\necho 'No ED25519 host key is known for devbox and you have requested strict checking.' >&2\n\
             echo 'Host key verification failed.' >&2\nexit 255\n",
        )
        .unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        match boot(Command::new(&ssh), &source, &quiet()).await.err().unwrap() {
            BootError::HostKey { message } => assert!(message.ends_with("Host key verification failed."), "{message}"),
            other => panic!("{other:?}"),
        }
    }

    /// A Windows machine at the end of ssh: its loader answers. Without a Windows agent (0.1.0) it isn't supported yet;
    /// with one, it's sent its script. One whose shell can't start PowerShell says that, though cmd may end with 255, as
    /// ssh does when it can't connect.
    #[tokio::test]
    async fn a_windows_machine_is_told_by_its_loader() {
        let source = Fake::new(AgentFormat::Raw).unwrap();
        let bin = tempfile::tempdir().unwrap();
        let ssh = bin.path().join("ssh");
        let there = |script: &str| {
            let cmd = "echo \"'true' is not recognized as an internal or external command,\" >&2";
            std::fs::write(&ssh, format!("#!/bin/sh\n{cmd}\n{script}\n")).unwrap();
            std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        there("echo GITVOLT-BOOT WINDOWS; cat > /dev/null");
        let e = boot(Command::new(&ssh), &source, &quiet()).await.err().unwrap();
        assert_eq!(e, BootError::Windows);

        let with = |windows| BootCommand { cmd: Command::new(&ssh), windows: Some(windows) };
        there("echo GITVOLT-BOOT WINDOWS; read -r n; [ \"$(head -c $n)\" = 'its script' ] && echo GITVOLT-BOOT READY");
        assert!(boot(with(Ok("its script".into())), &source, &quiet()).await.is_ok());
        let refused = BootError::Invalid { message: "a Linux folder".into() };
        assert_eq!(boot(with(Err(refused.clone())), &source, &quiet()).await.err().unwrap(), refused);

        std::fs::write(&ssh, "#!/bin/sh\necho 'rksh: sh: not found' >&2\nexit 127\n").unwrap();
        let e = boot(Command::new(&ssh), &source, &quiet()).await.err().unwrap();
        assert_eq!(e, BootError::NoLoginSh { message: "rksh: sh: not found".into() }, "not a container");

        there("exit 255");
        let e = boot(Command::new(&ssh), &source, &quiet()).await.err().unwrap();
        assert!(matches!(e, BootError::NoPowerShell { .. }), "{e:?}");
    }

    /// The whole line ssh hands the login shell, through each shell here: `sh` takes over with the script, and what's for
    /// Windows' shells never runs (the `powershell` on this PATH would leave a mark).
    #[tokio::test]
    async fn the_login_line_starts_sh_whatever_the_login_shell() {
        let source = Fake::new(AgentFormat::Raw).unwrap();
        let mut shells = shells();
        for s in ["zsh", "tcsh", "csh", "fish", "ksh"] {
            if std::process::Command::new(s).arg("-c").arg("exit").output().is_ok() {
                shells.push(vec![s]);
            }
        }
        for shell in shells {
            let r = Remote::new();
            let ran = r.bin.path().join("ran");
            let trap = r.bin.path().join("powershell");
            std::fs::write(&trap, format!("#!/bin/sh\n: > {}\n", ran.display())).unwrap();
            std::fs::set_permissions(&trap, std::fs::Permissions::from_mode(0o755)).unwrap();
            let keys = [(AgentTarget::LinuxX86_64, KEY.to_string()), (AgentTarget::LinuxAarch64, KEY.to_string())];
            let line = login_line(&script(Some("9.9.9"), &keys, &r.options(true)).unwrap());
            let mut c = Command::new(shell[0]);
            c.args(&shell[1..]).arg("-c").arg(line).env("HOME", r.home.path());
            c.env("PATH", format!("{}:{}", r.bin.path().display(), std::env::var("PATH").unwrap()));
            let mut b = boot(c, &source, &quiet()).await.unwrap_or_else(|e| panic!("{shell:?}: {e:?}"));
            assert!(b.booted.noise.is_empty(), "{shell:?}: {:?}", b.booted.noise);
            let mut said = String::new();
            b.reader.read_line(&mut said).await.unwrap();
            assert!(said.starts_with("FAKE-AGENT --stdio"), "{shell:?}: {said}");
            assert!(b.child.wait().await.unwrap().success());
            assert!(!ran.exists(), "{shell:?} ran PowerShell");
        }
    }

    /// An account whose shell refuses `exec` (a restricted bash), one with a forced command that passes the line on, and
    /// PowerShell on Linux start the agent too.
    #[tokio::test]
    async fn the_login_line_needs_no_exec_of_the_login_shell() {
        let source = Fake::new(AgentFormat::Raw).unwrap();
        let forced = |c: &'static str| vec!["env", "sh", "-c", c];
        let mut logins = vec![
            forced("eval \"$SSH_ORIGINAL_COMMAND\""),
            forced("sh -c \"$SSH_ORIGINAL_COMMAND\""),
            forced("exec bash -c \"$SSH_ORIGINAL_COMMAND\""),
        ];
        for s in ["rbash", "pwsh"] {
            if std::process::Command::new(s).arg("-c").arg("exit").output().is_ok() {
                logins.push(vec![s]);
            }
        }
        for login in logins {
            let r = Remote::new();
            let keys = [(AgentTarget::LinuxX86_64, KEY.to_string()), (AgentTarget::LinuxAarch64, KEY.to_string())];
            let line = login_line(&script(Some("9.9.9"), &keys, &r.options(true)).unwrap());
            let mut c = Command::new(login[0]);
            c.args(&login[1..]).env("HOME", r.home.path());
            match login[0] {
                "env" => c.env("SSH_ORIGINAL_COMMAND", line),
                _ => c.arg("-c").arg(line),
            };
            let mut b = boot(c, &source, &quiet()).await.unwrap_or_else(|e| panic!("{login:?}: {e:?}"));
            let mut said = String::new();
            b.reader.read_line(&mut said).await.unwrap();
            assert!(said.starts_with("FAKE-AGENT --stdio"), "{login:?}: {said}");
            assert!(b.child.wait().await.unwrap().success(), "{login:?}");
        }
    }

    /// Git for Windows' sh, MSYS2's or Cygwin's as the login shell: the script starts PowerShell with the loader.
    #[tokio::test]
    async fn a_windows_machines_unix_shell_starts_powershell() {
        let source = Fake::new(AgentFormat::Raw).unwrap();
        let mut r = Remote::new();
        r.uname = Some(("MINGW64_NT-10.0-26100".into(), "x86_64".into()));
        let keys = [(AgentTarget::LinuxX86_64, KEY.to_string())];
        let s = script(None, &keys, &r.options(true)).unwrap();
        let e = boot(r.command_with(&["sh"], s.clone()), &source, &quiet()).await.err().unwrap();
        let uname = "MINGW64_NT-10.0-26100 x86_64".to_string();
        assert_eq!(e, BootError::Unsupported { uname, windows: true }, "not over ssh: no loader");

        let fake = r.bin.path().join("powershell");
        std::fs::write(
            &fake,
            "#!/bin/sh\nfor a; do :; done; printf %s \"$a\" > \"$0.said\"; echo GITVOLT-BOOT WINDOWS\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut c = r.command_with(&["sh"], login_line(&s));
        c.stdin(Stdio::piped());
        assert_eq!(boot(c, &source, &quiet()).await.err().unwrap(), BootError::Windows);
        assert_eq!(std::fs::read_to_string(r.bin.path().join("powershell.said")).unwrap(), LOADER);
    }

    #[test]
    fn shellcheck_finds_nothing_in_the_script() {
        let Ok(out) = std::process::Command::new("shellcheck")
            .args(["-s", "sh", concat!(env!("CARGO_MANIFEST_DIR"), "/src/bootstrap.sh")])
            .output()
        else {
            eprintln!("shellcheck isn't installed; skipped");
            return;
        };
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    }
}

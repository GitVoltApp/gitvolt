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
            "sh -c 'echo hi'"
        ]
    );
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
    let s = script(Some("2.1.0"), &[(AgentArch::X86_64, KEY.into())], &BootOptions::default()).unwrap();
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

    let refused = |v: Option<&str>, keys: &[(AgentArch, String)], folder: &str| {
        let o = BootOptions { folder: AgentFolder::Named(folder.into()), keep: true };
        assert!(matches!(script(v, keys, &o), Err(BootError::Invalid { .. })), "{v:?} {keys:?} {folder:?}");
    };
    refused(Some("2.1.0\"; rm -rf ~"), &[], "/srv");
    refused(None, &[(AgentArch::X86_64, "xyz".into())], "/srv");
    refused(None, &[], "relative/path");
    refused(None, &[], "/srv/$HOME");
    refused(None, &[], "/srv/\"quoted\"");
    refused(None, &[], "/");
}

#[test]
fn an_elf_header_says_the_architecture() {
    let mut head = [0u8; 20];
    head[..6].copy_from_slice(b"\x7fELF\x02\x01");
    head[18] = 62;
    assert_eq!(elf_arch(&head), Some(AgentArch::X86_64));
    head[18] = 183;
    assert_eq!(elf_arch(&head), Some(AgentArch::Aarch64));
    head[18] = 40; // 32-bit ARM
    assert_eq!(elf_arch(&head), None);
    head[18] = 62;
    head[4] = 1; // 32-bit
    assert_eq!(elf_arch(&head), None);
}

#[test]
fn the_failures_are_typed_and_worded() {
    assert_eq!(
        BootError::from_fail("noexec /tmp/gitvolt-1000"),
        BootError::NoExec { folder: "/tmp/gitvolt-1000".into() }
    );
    assert_eq!(BootError::from_fail("platform Linux armv7l"), BootError::Unsupported { uname: "Linux armv7l".into() });
    assert_eq!(BootError::from_fail("tool head"), BootError::MissingTool { tool: "head".into() });
    let acl = BootError::from_fail("acl /tmp/gitvolt-1000");
    assert_eq!(acl, BootError::HasAcl { folder: "/tmp/gitvolt-1000".into() });
    assert!(acl.to_string().contains("has an ACL"), "{acl}");
    assert!(matches!(BootError::from_fail("something new"), BootError::Failed { .. }));
    let e = BootError::Unsupported { uname: "Linux riscv64".into() };
    assert_eq!(e.to_string(), "GitVolt's agent runs on 64-bit Linux (x86_64 or arm64); this machine is Linux riscv64");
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

/// A Windows host's answers to the bootstrap, as its shells give them, are told from a Unix host's failures and ssh's.
#[test]
fn a_windows_host_is_told_from_other_failures() {
    let cmd =
        "The system cannot find the path specified.\n'fail' is not recognized as an internal or external command,";
    assert!(windows_host(Some(255), cmd));
    assert!(windows_host(Some(255), "Der Befehl \"fail\" ist entweder falsch geschrieben oder"));
    assert!(windows_host(Some(1), "sh: The term 'sh' is not recognized as a name of a cmdlet, function, script file"));
    assert!(!windows_host(Some(127), "exec: \"sh\": executable file not found in $PATH"));
    assert!(!windows_host(Some(255), "ada@build.example: Permission denied (publickey)."));
    assert!(!windows_host(Some(1), "This account is currently not available."));

    let e = BootError::from_fail("platform MINGW64_NT-10.0-26100 x86_64");
    assert_eq!(e, BootError::Windows { said: "MINGW64_NT-10.0-26100 x86_64".into() });
    assert_eq!(e.to_string(), "Windows machines aren't supported as remotes yet: the remote must be Linux");
    let e = GbError::from(BootError::Windows { said: cmd.into() });
    assert_eq!((e.kind, e.stderr.as_deref()), (GbErrorKind::InvalidInput, Some(cmd)));
}

/// The shells OpenSSH for Windows may start, given the line ssh hands them: each answer says it's a Windows host.
#[cfg(windows)]
#[test]
fn the_shells_of_windows_give_it_away() {
    use std::os::windows::process::CommandExt;
    let t = Transport::ssh("devbox").unwrap();
    let s = script(Some("0.1.0"), &[(AgentArch::X86_64, KEY.into())], &BootOptions::default()).unwrap();
    let line = args(&t.command(&s)).pop().unwrap();
    let system = std::env::var("SystemRoot").unwrap();
    let bare = format!("{system}\\System32;{system};{system}\\System32\\WindowsPowerShell\\v1.0");
    // With and without Git for Windows' `sh` on the PATH.
    let git = std::process::Command::new("where").arg("git").output().unwrap();
    let git = String::from_utf8_lossy(&git.stdout).lines().next().map(PathBuf::from).unwrap_or_default();
    let tools = git.ancestors().map(|p| p.join("usr").join("bin")).find(|p| p.join("sh.exe").is_file());
    let mut paths = vec![bare.clone()];
    paths.extend(tools.map(|t| format!("{bare};{}", t.display())));
    for path in paths {
        for shell in ["cmd", "powershell"] {
            let dir = tempfile::tempdir().unwrap();
            let mut c = std::process::Command::new(shell);
            match shell {
                "cmd" => c.raw_arg(format!("/c \"{line}\"")),
                _ => c.args(["-NoProfile", "-c"]).arg(&line),
            };
            let out = c.env("PATH", &path).current_dir(dir.path()).stdin(Stdio::null()).output().unwrap();
            let said = String::from_utf8_lossy(&out.stderr);
            assert!(windows_host(out.status.code(), &said), "{shell}, {path}: {:?} {said}", out.status);
        }
    }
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
                    arch: AgentArch::X86_64,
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
        fn key(&self, _: AgentArch) -> Option<String> {
            Some(KEY.into())
        }
        fn file<'a>(
            &'a self,
            arch: AgentArch,
            formats: &'a [AgentFormat],
        ) -> BoxFuture<'a, Result<AgentFile, GbError>> {
            let file = AgentFile { arch, ..self.files[&self.format].clone() };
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
            let keys = [(AgentArch::X86_64, KEY.to_string()), (AgentArch::Aarch64, KEY.to_string())];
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
                assert_eq!(booted.sent, Some((AgentArch::X86_64, format)), "{shell:?}");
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
        assert_eq!(booted.sent, Some((AgentArch::X86_64, AgentFormat::Raw)), "a local build has its own folder");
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
            ("Linux", "armv7l", BootError::Unsupported { uname: "Linux armv7l".into() }),
            ("Darwin", "arm64", BootError::Unsupported { uname: "Darwin arm64".into() }),
        ] {
            let mut r = Remote::new();
            r.uname = Some((os.into(), m.into()));
            assert_eq!(r.fail(&["sh"], &source, &r.options(true)).await, want);
        }
        // arm64 is aarch64: the fake has a key for it, and sends what it has.
        let mut r = Remote::new();
        r.uname = Some(("Linux".into(), "arm64".into()));
        let (booted, _) = r.boot(&["sh"], &source, &r.options(true)).await;
        assert_eq!(booted.sent, Some((AgentArch::Aarch64, AgentFormat::Raw)));

        // No key for the remote's architecture: the source says why.
        let local = LocalAgent { file: source.files[&AgentFormat::Raw].clone() };
        let s = script(None, &[(AgentArch::X86_64, KEY.into())], &r.options(true)).unwrap();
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
        std::fs::write(&ls, "#!/bin/sh\n/bin/ls \"$@\" | sed 's/^drwx------ /drwx------+ /'\n").unwrap();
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
        let keys = [(AgentArch::X86_64, KEY.to_string())];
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
            fn key(&self, arch: AgentArch) -> Option<String> {
                self.0.key(arch)
            }
            fn cached(&self, _: AgentArch, _: &[AgentFormat]) -> bool {
                false
            }
            fn file<'a>(
                &'a self,
                arch: AgentArch,
                formats: &'a [AgentFormat],
            ) -> BoxFuture<'a, Result<AgentFile, GbError>> {
                self.0.file(arch, formats)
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
                BootStep::Downloading { arch: AgentArch::X86_64 },
                BootStep::Uploading { arch: AgentArch::X86_64, size },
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

    /// cmd on a Windows host ends with 255, as ssh does when it can't connect: it's told as a Windows host all the same.
    #[tokio::test]
    async fn a_windows_host_says_it_isnt_supported() {
        let source = Fake::new(AgentFormat::Raw).unwrap();
        let bin = tempfile::tempdir().unwrap();
        let ssh = bin.path().join("ssh");
        std::fs::write(
            &ssh,
            "#!/bin/sh\necho \"'fail' is not recognized as an internal or external command,\" >&2\nexit 255\n",
        )
        .unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let e = boot(Command::new(&ssh), &source, &quiet()).await.err().unwrap();
        assert!(matches!(e, BootError::Windows { .. }), "{e:?}");
        assert_eq!(e.to_string(), WINDOWS_HOST);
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

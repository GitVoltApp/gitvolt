//! The bootstrap against a real remote: an Ubuntu container running sshd (`gitvolt-remote-test:1`,
//! built here once), reached through the system's `ssh` and through `docker exec`. It uploads the
//! built agent, opens a fictional repository through it, and hits the failures a real machine has:
//! a `noexec` folder, a full one, one another user made, a jump host whose key ssh doesn't know. Needs Docker, so it's
//! ignored by default:
//! `just test-remote-containers`. The container is removed at the end; the image is kept for the
//! next run (`docker rmi gitvolt-remote-test:1`).
#![cfg(target_os = "linux")]

use gitvolt_core::updates::agent::AgentFormat;
use gitvolt_remote::bootstrap::{AgentFolder, BootError, BootOptions, LocalAgent, Remote, Transport, start};
use gitvolt_remote::{AgentSettings, refuse_calls};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

const IMAGE: &str = "gitvolt-remote-test:1";
const DOCKERFILE: &str = "FROM ubuntu:26.04
RUN apt-get update -q && apt-get install -y -q --no-install-recommends openssh-server git \
    && rm -rf /var/lib/apt/lists/* && mkdir -p /run/sshd && ssh-keygen -A \
    && useradd -m -s /bin/bash ada \
    && printf 'PasswordAuthentication no\\nKbdInteractiveAuthentication no\\n' > /etc/ssh/sshd_config.d/test.conf
CMD [\"/usr/sbin/sshd\", \"-D\", \"-e\"]
";

fn docker(args: &[&str]) -> String {
    docker_in(args, None)
}

fn docker_in(args: &[&str], stdin: Option<&str>) -> String {
    let mut child = Command::new("docker")
        .args(args)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("docker runs");
    if let Some(input) = stdin {
        use std::io::Write;
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "docker {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// The container, removed when dropped.
struct Container(String);

impl Drop for Container {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", &self.0]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

fn image() {
    let have =
        Command::new("docker").args(["image", "inspect", IMAGE]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    if have.unwrap().success() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Dockerfile"), DOCKERFILE).unwrap();
    docker(&["build", "-q", "-t", IMAGE, dir.path().to_str().unwrap()]);
}

async fn started(t: &Transport, o: &BootOptions, agent: &LocalAgent) -> Result<Remote, BootError> {
    start(t, o, agent, AgentSettings::default(), refuse_calls()).await
}

async fn graph_rows(remote: &Remote) -> usize {
    let opened = json!({"method": "openRepo", "params": {"path": "/home/ada/demo"}});
    let opened = remote.client.dispatch(&opened).await.unwrap();
    let graph = json!({"method": "graph", "params": {"repo": opened["id"], "limit": 100, "since": 0}});
    remote.client.dispatch(&graph).await.unwrap()["graph"]["rows"].as_array().unwrap().len()
}

async fn end(remote: Remote) {
    remote.client.close();
    let mut child = remote.child;
    assert!(child.wait().await.unwrap().success());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker: just test-remote-containers"]
async fn the_bootstrap_through_sshd_and_docker_exec() {
    image();
    let name = format!("gitvolt-remote-test-{}", std::process::id());
    docker(&[
        "run",
        "-d",
        "--name",
        &name,
        "--cpus",
        "3",
        "--memory",
        "6g",
        "-p",
        "127.0.0.1::22",
        "--tmpfs",
        "/mnt/noexec:rw,noexec,mode=1777",
        "--tmpfs",
        "/mnt/small:rw,exec,size=8m,mode=1777",
        IMAGE,
    ]);
    let c = Container(name);
    let keys = tempfile::tempdir().unwrap();
    let key = keys.path().join("id_ed25519");
    let made = Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", ""]).arg("-f").arg(&key).status();
    assert!(made.unwrap().success());
    let public = std::fs::read_to_string(key.with_extension("pub")).unwrap();
    let auth = "install -d -m 700 -o ada -g ada /home/ada/.ssh && cat > /home/ada/.ssh/authorized_keys \
                && chown ada:ada /home/ada/.ssh/authorized_keys && chmod 600 /home/ada/.ssh/authorized_keys";
    docker_in(&["exec", "-i", &c.0, "sh", "-c", auth], Some(&public));
    let repo = "git init -q /home/ada/demo && cd /home/ada/demo && echo notes > notes.txt && git add notes.txt \
                && git commit -qm 'First commit'";
    let who = ["-e", "GIT_AUTHOR_NAME=Ada Example", "-e", "GIT_AUTHOR_EMAIL=ada@example.com"];
    let committer = ["-e", "GIT_COMMITTER_NAME=Ada Example", "-e", "GIT_COMMITTER_EMAIL=ada@example.com"];
    let mut args = vec!["exec", "-u", "ada"];
    args.extend(who);
    args.extend(committer);
    args.extend([c.0.as_str(), "sh", "-c", repo]);
    docker(&args);
    let uid = docker(&["exec", &c.0, "id", "-u", "ada"]);
    let port = docker(&["port", &c.0, "22/tcp"]);
    let port: u16 = port.lines().next().unwrap().rsplit(':').next().unwrap().parse().unwrap();

    let agent = LocalAgent::open(Path::new(env!("CARGO_BIN_EXE_gitvolt-agent"))).unwrap();
    let mut ssh = Transport::ssh(&format!("ada@127.0.0.1:{port}")).unwrap();
    if let Transport::Ssh { options, .. } = &mut ssh {
        let key = key.to_str().unwrap().to_string();
        for o in ["-F", "/dev/null", "-i", &key, "-o", "IdentitiesOnly=yes", "-o", "BatchMode=yes"] {
            options.push(o.into());
        }
        for o in ["StrictHostKeyChecking=no", "UserKnownHostsFile=/dev/null", "LogLevel=ERROR"] {
            options.extend(["-o".into(), o.into()]);
        }
    }
    let kept = BootOptions::default();

    // sshd takes a moment to listen.
    let mut tries = 0;
    let remote = loop {
        match started(&ssh, &kept, &agent).await {
            Err(BootError::Ssh { message }) if tries < 20 => {
                tries += 1;
                eprintln!("ssh isn't up yet: {message}");
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            other => break other.unwrap(),
        }
    };
    assert_eq!(remote.booted.sent, Some((agent.target(), AgentFormat::Raw)));
    let folder = format!("/tmp/gitvolt-{uid}");
    assert_eq!(remote.client.hello().facts.folder.as_deref(), Some(folder.as_str()));
    assert_eq!(graph_rows(&remote).await, 1);
    end(remote).await;

    // Kept: the next connection, through ssh or docker exec as the same user, starts it at once.
    let remote = started(&ssh, &kept, &agent).await.unwrap();
    assert_eq!(remote.booted.sent, None);
    end(remote).await;
    let exec = Transport::docker(&c.0, Some("ada")).unwrap();
    let not_kept = BootOptions { keep: false, ..BootOptions::default() };
    let remote = started(&exec, &not_kept, &agent).await.unwrap();
    assert_eq!(remote.booted.sent, None);
    assert_eq!(graph_rows(&remote).await, 1);
    end(remote).await;
    let left = docker(&["exec", &c.0, "sh", "-c", &format!("ls -A {folder} | grep -c '^agent-' || true")]);
    assert_eq!(left, "0", "removed when the connection ended");

    let named = |p: &str| BootOptions { folder: AgentFolder::Named(p.into()), keep: true };
    let e = started(&exec, &named("/mnt/noexec/gitvolt"), &agent).await.err().unwrap();
    assert_eq!(e, BootError::NoExec { folder: "/mnt/noexec/gitvolt".into() });
    let e = started(&exec, &named("/mnt/small/gitvolt"), &agent).await.err().unwrap();
    assert_eq!(e, BootError::NoSpace { folder: "/mnt/small/gitvolt".into() });
    let left = docker(&["exec", &c.0, "sh", "-c", "find /mnt/small/gitvolt -type f ! -name .lock | wc -l"]);
    assert_eq!(left, "0", "nothing left of the upload");
    docker(&["exec", &c.0, "mkdir", "-m", "700", "/mnt/small/taken"]);
    let e = started(&exec, &named("/mnt/small/taken"), &agent).await.err().unwrap();
    assert_eq!(e, BootError::NotPrivate { folder: "/mnt/small/taken".into() }, "root's, not ada's");

    // A jump host whose key ssh doesn't know: the command's `StrictHostKeyChecking=yes` reaches only the last hop, so
    // the jump's own ssh asks through askpass (it inherits `SSH_ASKPASS_REQUIRE=force`). The app's askpass refuses a
    // host key's question for a connect and never shows it: ssh then fails on the key.
    let api = gitvolt_core::api::Api::new(
        gitvolt_core::git::GitCli::new(Arc::new(gitvolt_core::log::CommandLog::new(10))),
        None,
    );
    let sockets = tempfile::tempdir().unwrap();
    api.start_askpass(sockets.path(), PathBuf::from(env!("CARGO_BIN_EXE_gitvolt-agent"))).await.unwrap();
    let mut events = api.subscribe();
    let (connecting, env) = api.connect_prompts(true).expect("askpass runs");
    let known = keys.path().join("known_hosts");
    let host_key = docker(&["exec", &c.0, "cat", "/etc/ssh/ssh_host_ed25519_key.pub"]);
    std::fs::write(&known, format!("localhost {host_key}\n")).unwrap();
    let mut jump = Transport::ssh("ada@localhost").unwrap();
    if let Transport::Ssh { options, .. } = &mut jump {
        let (key, known) = (key.to_str().unwrap().to_string(), format!("UserKnownHostsFile={}", known.display()));
        let via = format!("ada@127.0.0.1:{port}");
        for o in ["-F", "/dev/null", "-i", &key, "-o", "IdentitiesOnly=yes", "-o", &known, "-o", "LogLevel=ERROR"] {
            options.push(o.into());
        }
        options.extend(["-J".into(), via]);
    }
    let mut cmd = gitvolt_remote::bootstrap::command(&jump, &kept, &agent).unwrap();
    cmd.cmd.envs(env.iter().map(|(k, v)| (k, v)));
    let jumped = gitvolt_remote::bootstrap::start_command(cmd, &agent, AgentSettings::default(), refuse_calls());
    let e = tokio::time::timeout(Duration::from_secs(30), jumped).await.expect("never left waiting").err().unwrap();
    assert!(matches!(e, BootError::HostKey { .. }), "{e:?}");
    assert!(connecting.auth_denied(), "askpass was asked, and refused");
    while let Ok(ev) = events.try_recv() {
        assert!(!matches!(ev, gitvolt_core::events::AppEvent::AuthWaiting { .. }), "a prompt showed: {ev:?}");
    }
    drop(connecting);

    // A user the container doesn't have: docker's own error, as it is.
    let e = started(&Transport::docker(&c.0, Some("nobody-here")).unwrap(), &kept, &agent).await.err().unwrap();
    assert!(matches!(e, BootError::Failed { .. }), "{e:?}");
    drop(c);
}

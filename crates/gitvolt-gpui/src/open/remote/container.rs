//! The remote form against a real machine (`live.rs`): an Ubuntu container running sshd (`gitvolt-remote-test:1`, as
//! `gitvolt-agent`'s container test builds it), its `/tmp` mounted `noexec` so the form asks for the cache folder, reached
//! through the system's `ssh` and through `docker exec`. Needs Docker: `just test-remote-containers` (elsewhere, Docker
//! Desktop and `GITVOLT_AGENT_BINARY`). The container is removed at the end; the image is kept for the next run
//! (`docker rmi gitvolt-remote-test:1`).

use super::live::{Scratch, Target, keygen, run};
use gpui::TestAppContext;
use std::prelude::v1::test;
use std::process::{Command, Stdio};

const IMAGE: &str = "gitvolt-remote-test:1";
const DOCKERFILE: &str = "FROM ubuntu:26.04
RUN apt-get update -q && apt-get install -y -q --no-install-recommends openssh-server git \
    && rm -rf /var/lib/apt/lists/* && mkdir -p /run/sshd && ssh-keygen -A \
    && useradd -m -s /bin/bash ada \
    && printf 'PasswordAuthentication no\\nKbdInteractiveAuthentication no\\n' > /etc/ssh/sshd_config.d/test.conf
CMD [\"/usr/sbin/sshd\", \"-D\", \"-e\"]
";

fn docker(args: &[&str], stdin: Option<&str>) -> String {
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
    let dir = Scratch::new("image");
    std::fs::write(dir.path().join("Dockerfile"), DOCKERFILE).unwrap();
    docker(&["build", "-q", "-t", IMAGE, dir.path().to_str().unwrap()], None);
}

#[gpui::test]
#[ignore = "needs Docker: just test-remote-containers"]
fn the_form_opens_a_repository_through_sshd_and_docker_exec(cx: &mut TestAppContext) {
    through_the_container(cx);
}

/// `GITVOLT_AGENT_BINARY`'s, else (Linux) built here.
fn agent() -> std::path::PathBuf {
    match std::env::var_os(gitvolt_remote::bootstrap::LOCAL_AGENT_VAR).filter(|a| !a.is_empty()) {
        Some(a) => a.into(),
        #[cfg(target_os = "linux")]
        None => crate::backend::tests::agent::agent_binary(),
        #[cfg(not(target_os = "linux"))]
        None => panic!("GITVOLT_AGENT_BINARY must name the agent built for Linux"),
    }
}

fn through_the_container(cx: &mut TestAppContext) {
    image();
    let keys = Scratch::new("keys");
    let key = keys.path().join("id_ed25519");
    keygen(&key, "");
    let name = format!("gitvolt-remote-test-gpui-{}", std::process::id());
    docker(
        &[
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
            "/tmp:rw,noexec,mode=1777",
            IMAGE,
        ],
        None,
    );
    let c = Container(name);
    let public = std::fs::read_to_string(key.with_extension("pub")).unwrap();
    let auth = "install -d -m 700 -o ada -g ada /home/ada/.ssh && cat > /home/ada/.ssh/authorized_keys \
                && chown ada:ada /home/ada/.ssh/authorized_keys && chmod 600 /home/ada/.ssh/authorized_keys";
    docker(&["exec", "-i", &c.0, "sh", "-c", auth], Some(&public));
    let host_key = docker(&["exec", &c.0, "cat", "/etc/ssh/ssh_host_ed25519_key.pub"], None);
    let port = docker(&["port", &c.0, "22/tcp"], None);
    let port: u16 = port.lines().next().unwrap().rsplit(':').next().unwrap().parse().unwrap();
    // sshd takes a moment to listen.
    for _ in 0..50 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let target = Target {
        host: format!("ada@127.0.0.1:{port}"),
        host_key,
        key,
        agent: agent(),
        container: Some(format!("ada@{}", c.0)),
        noexec_tmp: true,
    };
    run(cx, &target);
    drop(c);
}

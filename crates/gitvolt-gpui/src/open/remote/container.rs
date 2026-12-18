//! The remote form against a real machine: an Ubuntu container running sshd (`gitvolt-remote-test:1`, as
//! `gitvolt-agent`'s container test builds it), reached through the form's real path: the bootstrap through the
//! system's `ssh` and through `docker exec`, the built agent sent there. A host key ssh doesn't know fails as it says,
//! a `noexec` /tmp asks for the cache folder, the repository opens in the Open tab's place and shows its commit, and
//! Close connection removes the agent that wasn't kept. Needs Docker: `just test-remote-containers`. The container is
//! removed at the end; the image is kept for the next run (`docker rmi gitvolt-remote-test:1`).

use super::*;
use crate::backend::REMOTE_REPOS;
use gitvolt_remote::bootstrap::LocalAgent;
use gpui::TestAppContext;
use std::prelude::v1::test;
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

/// A folder of the test's own, removed when dropped.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("gitvolt-remote-form-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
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

/// An `ssh` first on the PATH: the system's, with the test's key and `options` before the bootstrap's own (ssh keeps an
/// option's first value), so the form's real command runs without the user's config.
fn ssh_wrapper(bin: &std::path::Path, key: &std::path::Path, options: &str) {
    use std::os::unix::fs::PermissionsExt;
    let real = ["/usr/bin/ssh", "/bin/ssh"].into_iter().find(|p| std::path::Path::new(p).exists()).expect("ssh");
    let script = format!(
        "#!/bin/sh\nexec {real} -F /dev/null -i {} -o IdentitiesOnly=yes -o BatchMode=yes -o LogLevel=ERROR {options} \"$@\"\n",
        key.display()
    );
    let path = bin.join("ssh");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn rows(window: &gpui::WindowHandle<GitVolt>, cx: &mut gpui::VisualTestContext) -> Vec<String> {
    window
        .read_with(cx, |v, _| {
            let g = v.tabs[v.active].graph.as_ref();
            g.map_or(Vec::new(), |g| g.rows.iter().map(|r| r.summary.to_string()).collect())
        })
        .unwrap()
}

#[gpui::test]
#[ignore = "needs Docker: just test-remote-containers"]
fn the_form_opens_a_repository_through_sshd_and_docker_exec(cx: &mut TestAppContext) {
    through_the_container(cx);
}

fn through_the_container(cx: &mut TestAppContext) {
    image();
    let bin = Scratch::new("bin");
    let keys = Scratch::new("keys");
    let key = keys.path().join("id_ed25519");
    let made = Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", ""]).arg("-f").arg(&key).status();
    assert!(made.unwrap().success());
    // Before any thread starts: the bootstrap's `ssh` is the wrapper's.
    // SAFETY: nothing else runs yet in this test's own process (nextest runs each test in one).
    unsafe {
        std::env::set_var("PATH", format!("{}:{}", bin.path().display(), std::env::var("PATH").unwrap_or_default()))
    };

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
    let repo = "git init -q /home/ada/demo && cd /home/ada/demo && echo notes > notes.txt && git add notes.txt \
                && git -c user.name='Ada Example' -c user.email=ada@example.com commit -qm 'First commit'";
    docker(&["exec", "-u", "ada", &c.0, "sh", "-c", repo], None);
    let port = docker(&["port", &c.0, "22/tcp"], None);
    let port: u16 = port.lines().next().unwrap().rsplit(':').next().unwrap().parse().unwrap();
    let host = format!("ada@127.0.0.1:{port}");

    let agent = crate::backend::tests::agent::agent_binary();
    let (window, mut cx, rt) = crate::app::tests::with_rows(cx, 0);
    let id = window
        .update(&mut cx, |v, _, cx| {
            v.profile = json!({ "id": "p", "recent": [] });
            v.api.set_agent_source(Arc::new(LocalAgent::open(&agent).unwrap()));
            v.open_blank_tab(cx)
        })
        .unwrap();
    let set = |cx: &mut gpui::VisualTestContext, pick: fn(&RemoteForm) -> &Entity<TextInput>, text: &str| {
        let text = text.to_string();
        window
            .update(cx, |v, _, cx| {
                let input = pick(v.remote_form_mut(id).unwrap()).clone();
                input.update(cx, |i, cx| i.set_text(&text, cx));
            })
            .unwrap();
    };
    let form_error = |cx: &mut gpui::VisualTestContext| {
        window.update(cx, |v, _, _| v.remote_form_mut(id).and_then(|f| f.error.clone())).unwrap()
    };
    set(&mut cx, |f| &f.host, &host);
    set(&mut cx, |f| &f.path, "/home/ada/demo");

    // ssh doesn't know the container's key: the form says to connect in a terminal (sshd may take a moment to listen).
    ssh_wrapper(bin.path(), &key, "-o UserKnownHostsFile=/dev/null");
    let mut error = None;
    for _ in 0..20 {
        window.update(&mut cx, |v, _, cx| v.connect_remote(id, cx)).unwrap();
        cx.run_until_parked();
        error = form_error(&mut cx);
        if error.as_deref().is_some_and(|e| e.contains("Connect once with ssh in a terminal")) {
            break;
        }
        rt.block_on(async { tokio::time::sleep(Duration::from_millis(500)).await });
    }
    assert!(error.as_deref().is_some_and(|e| e.contains("Connect once with ssh in a terminal")), "{error:?}");

    // Accepted as a terminal would once checked: /tmp is noexec, so the form asks, and the cache folder it offers works.
    ssh_wrapper(bin.path(), &key, "-o UserKnownHostsFile=/dev/null -o StrictHostKeyChecking=no");
    window
        .update(&mut cx, |v, _, cx| {
            v.remote_form_mut(id).unwrap().keep = false;
            v.connect_remote(id, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let asked = window.update(&mut cx, |v, _, _| v.remote_form_mut(id).and_then(|f| f.no_exec.clone())).unwrap();
    assert!(asked.as_deref().is_some_and(|f| f.starts_with("/tmp/gitvolt-")), "{asked:?} {:?}", form_error(&mut cx));
    window.update(&mut cx, |v, _, cx| v.use_cache_folder(id, cx)).unwrap();
    cx.run_until_parked();
    let (active, remote) = window
        .read_with(&cx, |v, _| (v.tabs[v.active].id, v.tabs[v.active].remote.as_ref().map(|r| r.to_string())))
        .unwrap();
    assert_eq!((active, remote.as_deref()), (REMOTE_REPOS, Some(host.as_str())));
    assert_eq!(rows(&window, &mut cx), ["First commit"]);
    let cache = "/home/ada/.cache/gitvolt-agent";
    let count = |c: &str| format!("ls -A {cache} 2>/dev/null | grep -c '^{c}' || true");
    assert_eq!(docker(&["exec", &c.0, "sh", "-c", &count("agent-")], None), "1", "the agent there");

    // Close connection: the tab closes and the agent that wasn't kept goes.
    window.update(&mut cx, |v, _, cx| v.close_connection(format!("ssh://{host}"), cx)).unwrap();
    cx.run_until_parked();
    let mut left = String::new();
    for _ in 0..50 {
        left = docker(&["exec", &c.0, "sh", "-c", &count("agent-")], None);
        if left == "0" {
            break;
        }
        rt.block_on(async { tokio::time::sleep(Duration::from_millis(100)).await });
    }
    assert_eq!(left, "0", "removed when the connection closed");

    // docker exec, as ada, through the same form.
    let id = window.update(&mut cx, |v, _, cx| v.open_blank_tab(cx)).unwrap();
    window
        .update(&mut cx, |v, _, cx| {
            v.set_remote_transport(id, RemoteTransport::Docker, cx);
            let f = v.remote_form_mut(id).unwrap();
            f.fallback = Some("cache".into());
            let (container, user, path) = (f.container.clone(), f.user.clone(), f.path.clone());
            container.update(cx, |i, cx| i.set_text(&c.0, cx));
            user.update(cx, |i, cx| i.set_text("ada", cx));
            path.update(cx, |i, cx| i.set_text("/home/ada/demo", cx));
            v.connect_remote(id, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let error = window.update(&mut cx, |v, _, _| v.remote_form_mut(id).and_then(|f| f.error.clone())).unwrap();
    let remote = window.read_with(&cx, |v, _| v.tabs[v.active].remote.as_ref().map(|r| r.to_string())).unwrap();
    assert_eq!(remote.as_deref(), Some(format!("ada@{}", c.0).as_str()), "{error:?}");
    assert_eq!(rows(&window, &mut cx), ["First commit"]);
    window.update(&mut cx, |v, _, cx| v.close_connection(format!("docker://ada@{}", c.0), cx)).unwrap();
    cx.run_until_parked();
    drop(c);
}

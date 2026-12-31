//! The remote form against a real machine, through its real path: the bootstrap through the system's `ssh` (and
//! `docker exec`), the built agent sent there, on Linux, macOS or Windows as the client. The machine is `container.rs`'s
//! (Linux, Docker), or one the environment names, for a client where that container can't run:
//!
//! - `GITVOLT_REMOTE_TEST_HOST`: `user@host:port`, with sshd, `sh` and `git`;
//! - `GITVOLT_REMOTE_TEST_HOST_KEY`: its host key (`ssh-ed25519 AAAA…`), for the test's own `known_hosts`;
//! - `GITVOLT_REMOTE_TEST_KEY`: a private key without a passphrase that it takes;
//! - `GITVOLT_AGENT_BINARY`: the agent built for it;
//! - `GITVOLT_REMOTE_TEST_CONTAINER` (optional): `user@container` for `docker exec` here;
//! - `GITVOLT_REMOTE_TEST_ASKPASS` (optional): the askpass program (the app's own binary), else the harness's.
//!
//! A Windows machine ([`the_form_works_against_a_windows_machine`]) is reached as the user's own ssh does, their config,
//! key and `known_hosts` read and left alone; nothing there is changed but a repository and the agent's folder, both
//! under its temp folder, both removed at the end:
//!
//! - `GITVOLT_REMOTE_TEST_WINDOWS_HOST`: `user@host`, with Windows' sshd and `git`;
//! - `GITVOLT_REMOTE_TEST_WINDOWS_OPTIONS` (optional): ssh's `-o` values, separated by spaces;
//! - `GITVOLT_AGENT_BINARY`: a Windows agent.
//!
//! ssh runs with the test's options first (ssh keeps an option's first value): its key, its `known_hosts`, no config,
//! no agent, so neither the user's keys nor their files are used. A key with a passphrase it adds to the machine's
//! `authorized_keys` for the askpass step is removed at the end; so is the repository it makes there.

use super::*;
use crate::backend::{BootFailure, ConnState, ConnectSpec, REMOTE_REPOS, boot_connector};
use gitvolt_core::events::AppEvent;
use gitvolt_remote::bootstrap::{LocalAgent, Progress};
use gpui::{TestAppContext, VisualTestContext, WindowHandle};
use std::path::{Path, PathBuf};
use std::prelude::v1::test;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const REPO: &str = "gitvolt-remote-form-demo";
const PASSPHRASE: &str = "fictional-passphrase-7";

/// The machine, and how the test reaches it.
pub(super) struct Target {
    /// `user@host:port`, as the form takes it.
    pub(super) host: String,
    /// `ssh-ed25519 AAAA…`.
    pub(super) host_key: String,
    /// Authorized there, without a passphrase.
    pub(super) key: PathBuf,
    pub(super) agent: PathBuf,
    /// `user@container`, for `docker exec` from here.
    pub(super) container: Option<String>,
    /// Its `/tmp` is mounted `noexec`: the form asks for the cache folder.
    pub(super) noexec_tmp: bool,
}

#[gpui::test]
#[ignore = "needs a remote: GITVOLT_REMOTE_TEST_HOST, _HOST_KEY, _KEY and GITVOLT_AGENT_BINARY (see live.rs)"]
fn the_form_works_against_the_machine_the_environment_names(cx: &mut TestAppContext) {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} isn't set"));
    let target = Target {
        host: var("GITVOLT_REMOTE_TEST_HOST"),
        host_key: var("GITVOLT_REMOTE_TEST_HOST_KEY"),
        key: var("GITVOLT_REMOTE_TEST_KEY").into(),
        agent: var(gitvolt_remote::bootstrap::LOCAL_AGENT_VAR).into(),
        container: std::env::var("GITVOLT_REMOTE_TEST_CONTAINER").ok().filter(|c| !c.is_empty()),
        noexec_tmp: false,
    };
    run(cx, &target);
}

/// A folder of the test's own, removed when dropped.
pub(super) struct Scratch(PathBuf);

impl Scratch {
    pub(super) fn new(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("gitvolt-remote-form-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A new key at `path`, with `passphrase` (`""`: none).
pub(super) fn keygen(path: &Path, passphrase: &str) {
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-C", "gitvolt-test", "-N", passphrase, "-f"])
        .arg(path)
        .status();
    assert!(made.unwrap().success(), "ssh-keygen");
}

/// What the test's ssh puts before the bootstrap's options.
fn ssh_options(key: &Path, known_hosts: &Path, batch: bool) -> Vec<String> {
    let mut o = vec!["-F".into(), "none".into(), "-i".into(), key.display().to_string()];
    for opt in ["IdentitiesOnly=yes", "IdentityAgent=none", "LogLevel=ERROR", "ConnectTimeout=20"] {
        o.extend(["-o".into(), opt.into()]);
    }
    o.extend(["-o".into(), format!("UserKnownHostsFile={}", known_hosts.display())]);
    if batch {
        o.extend(["-o".into(), "BatchMode=yes".into()]);
    }
    o
}

/// `user@host:port` as `known_hosts` names it.
fn known_host(host: &str) -> String {
    let rest = host.rsplit_once('@').map_or(host, |(_, r)| r);
    match rest.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') && p != "22" => format!("[{}]:{p}", h.trim_matches(['[', ']'])),
        Some((h, _)) if !h.contains(':') => h.trim_matches(['[', ']']).to_string(),
        _ => rest.trim_matches(['[', ']']).to_string(),
    }
}

/// Runs `script` there through the test's own ssh.
fn ssh_run(target: &Target, options: &[String], script: &str) -> std::process::Output {
    eprintln!("on the remote: {script}");
    let Transport::Ssh { destination, port, .. } = Transport::ssh(&target.host).unwrap() else { unreachable!() };
    let mut c = Command::new("ssh");
    c.args(options).args(["-o", "StrictHostKeyChecking=yes"]);
    if let Some(p) = port {
        c.arg("-p").arg(p.to_string());
    }
    c.arg("--").arg(destination).arg(script).stdin(Stdio::null()).output().unwrap()
}

/// [`ssh_run`], which must succeed: its stdout.
fn on_remote(target: &Target, options: &[String], script: &str) -> String {
    let out = ssh_run(target, options, script);
    assert!(out.status.success(), "{script}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn rows(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) -> Vec<String> {
    window
        .read_with(cx, |v, _| {
            let g = v.tabs[v.active].graph.as_ref();
            g.map_or(Vec::new(), |g| g.rows.iter().map(|r| r.summary.to_string()).collect())
        })
        .unwrap()
}

fn minute<T>(rt: &tokio::runtime::Runtime, f: impl std::future::Future<Output = T>) -> T {
    rt.block_on(async { tokio::time::timeout(Duration::from_secs(60), f).await.expect("in time") })
}

/// Waits for `done` (a minute at most), letting the app and the runtime run.
fn until<T>(
    window: &WindowHandle<GitVolt>,
    cx: &mut VisualTestContext,
    rt: &tokio::runtime::Runtime,
    what: &str,
    done: impl Fn(&mut GitVolt) -> Option<T>,
) -> T {
    let started = std::time::Instant::now();
    eprintln!("waiting: {what}");
    for _ in 0..600 {
        cx.run_until_parked();
        if let Some(t) = window.update(cx, |v, _, _| done(v)).unwrap() {
            eprintln!("done: {what} ({:?})", started.elapsed());
            return t;
        }
        rt.block_on(async { tokio::time::sleep(Duration::from_millis(100)).await });
    }
    panic!("never: {what}");
}

/// Remote repositories on, `agent` the one sent, ssh given `options` first: a new Open tab's form.
fn open_form(
    window: &WindowHandle<GitVolt>,
    cx: &mut VisualTestContext,
    agent: &Path,
    options: Arc<Mutex<Vec<String>>>,
) -> (u32, Arc<crate::backend::Backends>) {
    let source: Arc<dyn gitvolt_remote::bootstrap::AgentSource> = Arc::new(LocalAgent::open(agent).unwrap());
    window
        .update(cx, |v, _, cx| {
            v.profile = json!({ "id": "p", "recent": [] });
            v.settings = json!({ "remoteRepositories": true });
            v.api.set_agent_source(source.clone());
            let local = v.api.local().clone();
            v.api.set_connector_factory(Arc::new(
                move |mut spec: ConnectSpec, progress: Progress, failed: BootFailure| {
                    if let Transport::Ssh { options: o, .. } = &mut spec.transport {
                        o.splice(0..0, options.lock().unwrap().iter().cloned());
                    }
                    boot_connector(Some(source.clone()), local.clone(), spec, progress, failed)
                },
            ));
            (v.open_blank_tab(cx), v.api.clone())
        })
        .unwrap()
}

/// `notes.txt` among the unstaged changes, once the agent there has seen it.
fn changed_notes(rt: &tokio::runtime::Runtime, api: &crate::backend::Backends, worktree: &str) -> Value {
    minute(rt, async {
        loop {
            let wip = gitvolt_core::diff::DiffSpec::Wip { worktree: worktree.to_string(), staged: false };
            let list = api.dispatch(gitvolt_core::api::Request::FileList { repo: REMOTE_REPOS, spec: wip }).await;
            if let Some(f) = list.unwrap()["files"].as_array().unwrap().iter().find(|f| f["path"] == "notes.txt") {
                return f.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
}

/// Unknown host key, then known: connect, upload, the graph, a diff, stage and commit; the agent killed and the
/// connection dropped, each reconnected; the tab back after a restart and connected again; Close connection removing the agent; a key's passphrase through askpass to
/// the app's credential prompt; and `docker exec` when there's a container.
pub(super) fn run(cx: &mut TestAppContext, target: &Target) {
    let files = Scratch::new("ssh");
    let known_hosts = files.path().join("known_hosts");
    std::fs::write(&known_hosts, format!("{} {}\n", known_host(&target.host), target.host_key.trim())).unwrap();
    let unknown = files.path().join("known_hosts_empty");
    std::fs::write(&unknown, "").unwrap();
    let plain = ssh_options(&target.key, &known_hosts, true);
    let passphrase_key = files.path().join("id_passphrase");
    keygen(&passphrase_key, PASSPHRASE);
    let public = std::fs::read_to_string(passphrase_key.with_extension("pub")).unwrap();
    on_remote(target, &plain, &format!("echo '{}' >> ~/.ssh/authorized_keys", public.trim()));
    let setup = format!(
        "rm -rf ~/{REPO} && git init -q ~/{REPO} && cd ~/{REPO} && git config user.name 'Ada Example' \
         && git config user.email ada@example.com && echo notes > notes.txt && git add notes.txt \
         && git commit -qm 'First commit'"
    );
    on_remote(target, &plain, &setup);
    let path = on_remote(target, &plain, &format!("cd ~/{REPO} && pwd"));
    let agents = "ls -d /tmp/gitvolt-$(id -u)/agent-* ~/.cache/gitvolt-agent/agent-* 2>/dev/null | wc -l";
    // The agent's process there, as the remote's user, then the sshd serving its connection.
    let agent_pid =
        "for p in /proc/[0-9]*; do [ \"$(cat $p/comm 2>/dev/null)\" = gitvolt-agent ] && a=${p#/proc/}; done";
    let kills = [
        format!("{agent_pid}; kill $a"),
        format!(
            "{agent_pid}; p=$a; while [ $p -gt 1 ]; do set -- $(cat /proc/$p/stat); p=$4; \
             case $(cat /proc/$p/comm) in sshd|sshd-session) kill $p; break;; esac; done"
        ),
    ];

    let (window, mut cx, rt) = crate::app::tests::with_rows(cx, 0);
    let options = Arc::new(Mutex::new(ssh_options(&target.key, &unknown, true)));
    let askpass = match std::env::var_os("GITVOLT_REMOTE_TEST_ASKPASS").filter(|a| !a.is_empty()) {
        Some(a) => PathBuf::from(a),
        None => crate::backend::tests::built("gitvolt-harness"),
    };
    let (id, api) = open_form(&window, &mut cx, &target.agent, options.clone());
    let runtime_dir = Scratch::new("askpass");
    rt.block_on(api.local().start_askpass(runtime_dir.path(), askpass)).unwrap();
    let set = |cx: &mut VisualTestContext, id: u32, pick: fn(&RemoteForm) -> &Entity<TextInput>, text: &str| {
        let text = text.to_string();
        window
            .update(cx, |v, _, cx| {
                let input = pick(v.remote_form_mut(id).unwrap()).clone();
                input.update(cx, |i, cx| i.set_text(&text, cx));
            })
            .unwrap();
    };
    let settled = |v: &mut GitVolt, id: u32| {
        let f = v.remote_form_mut(id)?;
        f.busy.is_none().then(|| (f.error.clone(), f.no_exec.clone()))
    };
    set(&mut cx, id, |f| &f.host, &target.host);
    set(&mut cx, id, |f| &f.path, &path);

    // ssh doesn't know the host's key: the form says to connect in a terminal, ssh's own words kept.
    window.update(&mut cx, |v, _, cx| v.connect_remote(id, cx)).unwrap();
    let (error, _) = until(&window, &mut cx, &rt, "the host key refused", |v| settled(v, id));
    assert!(error.as_deref().is_some_and(|e| e.contains("Connect once with ssh in a terminal")), "{error:?}");

    // Known: it connects, sends the agent, and the repository opens in the Open tab's place with its commit.
    *options.lock().unwrap() = plain.clone();
    window
        .update(&mut cx, |v, _, cx| {
            v.remote_form_mut(id).unwrap().keep = false;
            v.connect_remote(id, cx);
        })
        .unwrap();
    if target.noexec_tmp {
        let asked = until(&window, &mut cx, &rt, "the noexec question", |v| settled(v, id)).1;
        assert!(asked.as_deref().is_some_and(|f| f.starts_with("/tmp/gitvolt-")), "{asked:?}");
        window.update(&mut cx, |v, _, cx| v.use_cache_folder(id, cx)).unwrap();
    }
    until(&window, &mut cx, &rt, "the remote tab", |v| {
        let form = v.remote_form_mut(id).map(|f| f.error.clone());
        assert!(!matches!(form, Some(Some(_))), "{form:?}");
        (v.tabs[v.active].id == REMOTE_REPOS).then_some(())
    });
    let remote = window.read_with(&cx, |v, _| v.tabs[v.active].remote.as_ref().map(|r| r.to_string())).unwrap();
    assert_eq!(remote.as_deref(), Some(target.host.as_str()));
    until(&window, &mut cx, &rt, "the graph", |v| v.tabs[v.active].graph.is_some().then_some(()));
    assert_eq!(rows(&window, &mut cx), ["First commit"]);
    assert_eq!(on_remote(target, &plain, agents), "1", "the agent there");

    // A change there: its diff comes as the remote has it (LF), and it's staged and committed through the agent.
    on_remote(target, &plain, &format!("cd ~/{REPO} && printf 'more\\n' >> notes.txt"));
    let worktree = window.read_with(&cx, |v, _| v.tabs[v.active].worktree.clone()).unwrap();
    let changed = changed_notes(&rt, &api, &worktree);
    let side = |v: &Value| serde_json::from_value(v.clone()).unwrap();
    let diff = minute(
        &rt,
        crate::diff::read_contents(
            &api,
            REMOTE_REPOS,
            "notes.txt".into(),
            side(&changed["old"]),
            side(&changed["new"]),
            false,
            None,
            false,
        ),
    )
    .unwrap();
    assert_eq!(
        (diff.v["old"]["text"].as_str(), diff.v["new"]["text"].as_str()),
        (Some("notes\n"), Some("notes\nmore\n"))
    );
    for body in [
        json!({"method": "stage", "params": {"repo": REMOTE_REPOS, "worktree": worktree, "paths": ["notes.txt"]}}),
        json!({"method": "commit", "params": {"repo": REMOTE_REPOS, "worktree": worktree, "summary": "Remote commit"}}),
    ] {
        minute(&rt, api.dispatch(crate::write::request_of(body).unwrap())).unwrap();
    }
    assert_eq!(on_remote(target, &plain, &format!("git -C ~/{REPO} log -1 --format=%s")), "Remote commit");
    window.update(&mut cx, |v, _, cx| v.reload(REMOTE_REPOS, cx)).unwrap();
    until(&window, &mut cx, &rt, "the commit in the graph", |v| {
        let g = v.tabs[v.active].graph.as_ref()?;
        g.rows.iter().any(|r| r.summary.as_ref() == "Remote commit").then_some(())
    });

    // The agent killed, then the sshd serving the connection: each time it starts again, the same tab on its graph.
    // The connection's key: its tab shows the host as typed.
    let key = Transport::ssh(&target.host).unwrap().key();
    for (comm, kill) in ["the agent", "its sshd"].into_iter().zip(&kills) {
        let state_id = window.read_with(&cx, |v, _| v.tabs[v.active].state_id.clone()).unwrap();
        assert_eq!(window.read_with(&cx, |v, _| v.api.state(&key)).unwrap(), Some(ConnState::Connected));
        let mut changes = api.state_changes();
        on_remote(target, &plain, kill);
        let dropped = rt.block_on(async { tokio::time::timeout(Duration::from_secs(30), changes.recv()).await });
        assert!(matches!(dropped, Ok(Ok(()))), "{comm}: the connection dropped");
        until(&window, &mut cx, &rt, "reconnected", |v| {
            let s = v.api.state(&key)?;
            assert!(!matches!(s, ConnState::Lost { .. }), "{comm}: {s:?}");
            (s == ConnState::Connected).then_some(())
        });
        let same = window.read_with(&cx, |v, _| (v.tabs[v.active].id, v.tabs[v.active].state_id.clone())).unwrap();
        assert_eq!(same, (REMOTE_REPOS, state_id), "{comm}: the same tab");
        window.update(&mut cx, |v, _, cx| v.reload(REMOTE_REPOS, cx)).unwrap();
        until(&window, &mut cx, &rt, "the graph again", |v| {
            let g = v.tabs[v.active].graph.as_ref()?;
            (g.rows.len() == 2).then_some(())
        });
    }

    // The app started again (its profile read anew, as a profile switch does): the tab's there, on nothing, until Connect.
    let was = window
        .update(&mut cx, |v, _, cx| {
            v.tabs[v.active].alias = Some("Notes".into());
            v.save_tabs(cx);
            let was = v.tabs[v.active].state_id.clone();
            let state = json!({ "profile": v.profile, "settings": v.settings, "profiles": [] });
            v.adopt_state(state, cx);
            was
        })
        .unwrap();
    cx.run_until_parked();
    rt.block_on(async { tokio::time::sleep(Duration::from_secs(2)).await });
    cx.run_until_parked();
    let waiting = window
        .read_with(&cx, |v, _| {
            let t = &v.tabs[v.active];
            (t.state_id.clone(), t.name.to_string(), t.waiting_place().is_some(), v.api.keys().len())
        })
        .unwrap();
    assert_eq!(waiting, (was.clone(), "Notes".into(), true, 0), "back, and connected to nothing");
    window.update(&mut cx, |v, _, cx| v.connect_waiting(v.tabs[v.active].id, cx)).unwrap();
    until(&window, &mut cx, &rt, "connected again", |v| {
        let t = &v.tabs[v.active];
        assert_eq!(t.state_id, was);
        (t.remote.is_some() && t.graph.is_some()).then_some(())
    });
    assert_eq!(rows(&window, &mut cx), ["Remote commit", "First commit"]);

    // Close connection: the tab closes and the agent that wasn't kept goes.
    window.update(&mut cx, |v, _, cx| v.close_connection(key.clone(), cx)).unwrap();
    cx.run_until_parked();
    let mut left = String::new();
    for _ in 0..50 {
        left = on_remote(target, &plain, agents);
        if left == "0" {
            break;
        }
        rt.block_on(async { tokio::time::sleep(Duration::from_millis(200)).await });
    }
    assert_eq!(left, "0", "removed when the connection closed");
    assert!(window.read_with(&cx, |v, _| v.api.keys()).unwrap().is_empty());

    // A key with a passphrase: ssh asks through askpass, the prompt comes to the app as a secret one (what its
    // credential dialog shows), and the answer connects. A test's connect waits on the start, so it's answered from the
    // runtime, as the dialog would.
    *options.lock().unwrap() = ssh_options(&passphrase_key, &known_hosts, false);
    let id = window.update(&mut cx, |v, _, cx| v.open_blank_tab(cx)).unwrap();
    set(&mut cx, id, |f| &f.host, &target.host);
    set(&mut cx, id, |f| &f.path, &path);
    let (mut bus, local) = (api.local().subscribe(), api.local().clone());
    let answered = rt.spawn(async move {
        loop {
            if let Ok(AppEvent::AuthWaiting { prompt, op, text, secret, .. }) = bus.recv().await {
                let interactive = local.ops().get(op).is_some_and(|o| o.interactive);
                local.askpass().unwrap().answer(prompt, Some(PASSPHRASE.into())).unwrap();
                return (text, secret, interactive);
            }
        }
    });
    window
        .update(&mut cx, |v, _, cx| {
            let f = v.remote_form_mut(id).unwrap();
            f.keep = false;
            if target.noexec_tmp {
                f.fallback = Some("cache".into());
            }
            v.connect_remote(id, cx);
        })
        .unwrap();
    let (text, secret, interactive) = minute(&rt, answered).unwrap();
    assert!(text.contains("Enter passphrase for key") && secret && interactive, "{text:?} {secret} {interactive}");
    until(&window, &mut cx, &rt, "the remote tab, through the passphrase", |v| {
        if let Some((Some(e), _)) = settled(v, id) {
            panic!("{e}");
        }
        (v.tabs[v.active].remote.is_some() && v.tabs[v.active].graph.is_some()).then_some(())
    });
    assert_eq!(rows(&window, &mut cx), ["Remote commit", "First commit"]);
    window.update(&mut cx, |v, _, cx| v.close_connection(key.clone(), cx)).unwrap();
    cx.run_until_parked();

    // docker exec, as the container's user, through the same form.
    if let Some(container) = &target.container {
        let (user, name) = container.split_once('@').expect("user@container");
        let id = window.update(&mut cx, |v, _, cx| v.open_blank_tab(cx)).unwrap();
        window
            .update(&mut cx, |v, _, cx| {
                v.set_remote_transport(id, RemoteTransport::Docker, cx);
                let f = v.remote_form_mut(id).unwrap();
                f.keep = false;
                if target.noexec_tmp {
                    f.fallback = Some("cache".into());
                }
                let (c, u, p) = (f.container.clone(), f.user.clone(), f.path.clone());
                c.update(cx, |i, cx| i.set_text(name, cx));
                u.update(cx, |i, cx| i.set_text(user, cx));
                p.update(cx, |i, cx| i.set_text(&path, cx));
                v.connect_remote(id, cx);
            })
            .unwrap();
        until(&window, &mut cx, &rt, "the container's tab", |v| {
            if let Some((Some(e), _)) = settled(v, id) {
                panic!("{e}");
            }
            (v.tabs[v.active].remote.is_some() && v.tabs[v.active].graph.is_some()).then_some(())
        });
        let remote = window.read_with(&cx, |v, _| v.tabs[v.active].remote.as_ref().map(|r| r.to_string())).unwrap();
        assert_eq!(remote.as_deref(), Some(container.as_str()));
        assert_eq!(rows(&window, &mut cx), ["Remote commit", "First commit"]);
        let key = Transport::docker(name, Some(user)).unwrap().key();
        window.update(&mut cx, |v, _, cx| v.close_connection(key, cx)).unwrap();
        cx.run_until_parked();
    }

    let public = public.split_whitespace().nth(1).unwrap();
    let ak = "~/.ssh/authorized_keys";
    on_remote(
        target,
        &plain,
        &format!(
            "rm -rf ~/{REPO} && grep -vF '{public}' {ak} > {ak}.gitvolt-test; cat {ak}.gitvolt-test > {ak}; \
             rm {ak}.gitvolt-test"
        ),
    );
}

/// A Windows machine: connect by a `~` path, the graph, a diff, stage and commit; its drives and folders browsed; the
/// agent killed, reconnected; Close connection removing the agent.
#[gpui::test]
#[ignore = "needs a Windows machine: GITVOLT_REMOTE_TEST_WINDOWS_HOST and GITVOLT_AGENT_BINARY (see live.rs)"]
fn the_form_works_against_a_windows_machine(cx: &mut TestAppContext) {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} isn't set"));
    let host = var("GITVOLT_REMOTE_TEST_WINDOWS_HOST");
    let agent = PathBuf::from(var(gitvolt_remote::bootstrap::LOCAL_AGENT_VAR));
    let mut options = vec!["-o".to_string(), "BatchMode=yes".into()];
    for o in std::env::var("GITVOLT_REMOTE_TEST_WINDOWS_OPTIONS").unwrap_or_default().split_whitespace() {
        options.extend(["-o".to_string(), o.to_string()]);
    }
    // PowerShell there, whatever its sshd's shell: the script in base64, as it takes one.
    let there = |script: &str| {
        let utf16: Vec<u8> = format!("$ProgressPreference='SilentlyContinue'; $ErrorActionPreference='Stop'; {script}")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, utf16);
        eprintln!("on the machine: {script}");
        let mut c = Command::new("ssh");
        c.args(&options).arg("--").arg(&host);
        c.arg(format!("powershell -NoProfile -NonInteractive -OutputFormat Text -EncodedCommand {encoded}"));
        let out = c.stdin(Stdio::null()).output().unwrap();
        assert!(out.status.success(), "{script}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().replace('\r', "")
    };
    let temp = "$t = Join-Path $env:LOCALAPPDATA 'Temp';";
    let repo = format!("{temp} $r = Join-Path $t '{REPO}';");
    let agents =
        format!("{temp} @(Get-ChildItem \"$t\\gitvolt-agent\" -Filter 'agent-*' -ErrorAction SilentlyContinue).Count");
    assert_eq!(
        there(&format!("{repo} (Test-Path $r) -or (Test-Path \"$t\\gitvolt-agent\")")),
        "False",
        "a clean start"
    );
    there(&format!(
        "{repo} git init -q $r; Set-Location $r; git config user.name 'Ada Example'; git config user.email \
         ada@example.com; git config core.autocrlf false; [IO.File]::WriteAllText(\"$r\\notes.txt\", \"notes`n\"); \
         git add notes.txt; git commit -qm 'First commit'"
    ));
    let home = there("$HOME");

    let (window, mut cx, rt) = crate::app::tests::with_rows(cx, 0);
    let (id, api) = open_form(&window, &mut cx, &agent, Arc::new(Mutex::new(options.clone())));
    let in_home = there(&format!("{repo} $r.Substring($HOME.Length)"));
    window
        .update(&mut cx, |v, _, cx| {
            assert!(v.api.windows_remotes());
            let f = v.remote_form_mut(id).unwrap();
            f.keep = false;
            let (h, p) = (f.host.clone(), f.path.clone());
            h.update(cx, |i, cx| i.set_text(&host, cx));
            p.update(cx, |i, cx| i.set_text(&format!("~{in_home}"), cx));
            v.connect_remote(id, cx);
        })
        .unwrap();
    until(&window, &mut cx, &rt, "the remote tab", |v| {
        let form = v.remote_form_mut(id).map(|f| f.error.clone());
        assert!(!matches!(form, Some(Some(_))), "{form:?}");
        (v.tabs[v.active].id == REMOTE_REPOS).then_some(())
    });
    until(&window, &mut cx, &rt, "the graph", |v| v.tabs[v.active].graph.is_some().then_some(()));
    assert_eq!(rows(&window, &mut cx), ["First commit"]);
    assert_eq!(there(&agents), "1", "the agent there");
    let (name, worktree, saved) = window
        .read_with(&cx, |v, _| {
            let t = &v.tabs[v.active];
            (t.name.to_string(), t.worktree.clone(), v.profile["remoteConnections"][0]["path"].clone())
        })
        .unwrap();
    assert_eq!((name.as_str(), worktree.as_str()), (REPO, format!("{home}{in_home}").as_str()));
    assert_eq!(saved, json!(worktree), "remembered by its absolute path");

    // The folder browser: the home folder, up to the drive, and from it to the drives.
    let key = Transport::ssh(&host).unwrap().key();
    let conn = api.connection(&key).unwrap();
    let list = |path: &str| listing_of(&minute(&rt, api.list_folders(&conn, path.into())).unwrap());
    assert_eq!(list("~").path, home);
    let drive = list(&home[..3]);
    assert_eq!(drive.parent.as_deref(), Some("/"));
    assert!(drive.folders.iter().any(|f| f.name == "Users"), "{drive:?}");
    let drives = list("/");
    assert!(drives.drives() && drives.folders.iter().any(|f| f.path == home[..3]), "{drives:?}");

    there(&format!("{repo} [IO.File]::AppendAllText(\"$r\\notes.txt\", \"more`n\")"));
    let changed = changed_notes(&rt, &api, &worktree);
    let side = |v: &Value| serde_json::from_value(v.clone()).unwrap();
    let (old, new) = (side(&changed["old"]), side(&changed["new"]));
    let read = crate::diff::read_contents(&api, REMOTE_REPOS, "notes.txt".into(), old, new, false, None, false);
    let diff = minute(&rt, read).unwrap();
    let texts = (diff.v["old"]["text"].as_str(), diff.v["new"]["text"].as_str());
    assert_eq!(texts, (Some("notes\n"), Some("notes\nmore\n")));
    for body in [
        json!({"method": "stage", "params": {"repo": REMOTE_REPOS, "worktree": worktree, "paths": ["notes.txt"]}}),
        json!({"method": "commit", "params": {"repo": REMOTE_REPOS, "worktree": worktree, "summary": "Remote commit"}}),
    ] {
        minute(&rt, api.dispatch(crate::write::request_of(body).unwrap())).unwrap();
    }
    assert_eq!(there(&format!("{repo} git -C $r log -1 --format=%s")), "Remote commit");

    // The agent killed (this folder's alone): it starts again, the same tab on its graph.
    let mut changes = api.state_changes();
    there(&format!(
        "{temp} Get-Process gitvolt-agent | Where-Object {{ $_.Path -like \"$t\\gitvolt-agent\\*\" }} | Stop-Process -Force"
    ));
    let dropped = rt.block_on(async { tokio::time::timeout(Duration::from_secs(30), changes.recv()).await });
    assert!(matches!(dropped, Ok(Ok(()))), "the connection dropped");
    until(&window, &mut cx, &rt, "reconnected", |v| {
        let s = v.api.state(&key)?;
        assert!(!matches!(s, ConnState::Lost { .. }), "{s:?}");
        (s == ConnState::Connected).then_some(())
    });
    window.update(&mut cx, |v, _, cx| v.reload(REMOTE_REPOS, cx)).unwrap();
    until(&window, &mut cx, &rt, "the graph again", |v| {
        (v.tabs[v.active].graph.as_ref()?.rows.len() == 2).then_some(())
    });
    assert_eq!(rows(&window, &mut cx), ["Remote commit", "First commit"]);

    window.update(&mut cx, |v, _, cx| v.close_connection(key.clone(), cx)).unwrap();
    cx.run_until_parked();
    let mut left = String::new();
    for _ in 0..25 {
        left = there(&agents);
        if left == "0" {
            break;
        }
    }
    assert_eq!(left, "0", "removed when the connection closed");
    there(&format!("{repo} Remove-Item -Recurse -Force $r, \"$t\\gitvolt-agent\""));
}
